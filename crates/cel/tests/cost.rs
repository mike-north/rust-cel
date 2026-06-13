//! Cost accounting: per-overload weights, actual-cost reporting, and the static
//! [`CostEstimator`].
//!
//! There is a single per-call weight concept: standard builtins source their
//! weight from one internal table (calibrated against cel-go's
//! `checker/cost.go`), and host/extension calls are charged against their
//! *resolved* overload's [`cel::FunctionOverload::cost_weight`]. The internal
//! builtin table is not part of the public API, so the expected values here are
//! the calibrated weights written **by hand** from the documented model:
//! regex = 10, string-traversal/set = 5, `size` = 2, default = 1.
//!
//! @see https://github.com/google/cel-go/blob/master/checker/cost.go
//! @see https://github.com/google/cel-go/blob/master/common/cost.go

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use cel::{
    Activation, CostEstimator, Env, ErrorKind, ErrorSet, EvalOptions, EvalResult, HostFunctionDecl,
    HostFunctionOverload, Type, Value, DEFAULT_OVERLOAD_COST_WEIGHT,
};

// Calibrated builtin weights, transcribed by hand from the documented cost
// model (cel-go `checker/cost.go`), so assertions never derive expectations
// from the implementation under test.
/// Regex operations — the most expensive standard operation in cel-go.
const REGEX_WEIGHT: u64 = 10;
/// String-traversal and set operations — size-scaled in cel-go.
const TRAVERSAL_WEIGHT: u64 = 5;

fn eval_cost(src: &str) -> u64 {
    let env = Env::default();
    let program = env.compile(src).unwrap();
    let (outcome, cost) = program.eval_result_with_cost(&Activation::new(), EvalOptions::new());
    assert!(
        matches!(outcome, EvalResult::Value(_)),
        "expected a value for {src:?}, got {outcome:?}"
    );
    cost
}

fn estimate(src: &str) -> cel::CostEstimate {
    let env = Env::default();
    let parsed = env.parse(src).unwrap();
    let checked = env.check(parsed).unwrap();
    CostEstimator::new().estimate(&checked)
}

/// Cost of one receiver call over a string target with a single string literal
/// argument when the method has the default weight (1): three evaluated nodes
/// (target, call, argument), each a flat step of 1. Heavier methods add their
/// `weight - 1` on top of this.
const DEFAULT_RECEIVER_CALL_COST: u64 = 3;

// ---------------------------------------------------------------------------
// Builtin weights are observable through actual cost
// ---------------------------------------------------------------------------

#[test]
fn builtin_weights_match_documented_model_through_actual_cost() {
    // The internal weight table is not public; assert the calibrated weights via
    // the cost the runtime actually charges. Each expression is one receiver
    // call over a string target plus one string-literal argument, so the
    // structural node cost is `DEFAULT_RECEIVER_CALL_COST` and the observed cost
    // is `DEFAULT_RECEIVER_CALL_COST + (weight - 1)`.
    let regex = eval_cost("\"abc\".matches(\"a\")");
    let traversal = eval_cost("\"abc\".contains(\"a\")");
    let traversal2 = eval_cost("\"abc\".startsWith(\"a\")");

    assert_eq!(
        regex,
        DEFAULT_RECEIVER_CALL_COST + (REGEX_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT),
        "matches must cost the regex weight {REGEX_WEIGHT}"
    );
    assert_eq!(
        traversal,
        DEFAULT_RECEIVER_CALL_COST + (TRAVERSAL_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT),
        "contains must cost the traversal weight {TRAVERSAL_WEIGHT}"
    );
    assert_eq!(
        traversal2, traversal,
        "startsWith and contains share the traversal weight"
    );

    // `size` carries weight 2 (aggregate traversal): a single call over a
    // three-element list literal is `size` call (1) + list node (1) + three
    // element nodes (3) + the size weight-above-default (2 - 1 = 1) = 6.
    let size_cost = eval_cost("size([1, 2, 3])");
    assert_eq!(size_cost, 1 + 1 + 3 + (2 - DEFAULT_OVERLOAD_COST_WEIGHT));

    // The membership operator is charged the flat per-node step only (it is not
    // a call-form dispatch): `1 in [1, 2, 3]` is the `in` node (1) + the two
    // operands `1` (1) and the three-element list (1 + 3) = 6, with no extra
    // call weight.
    assert_eq!(eval_cost("1 in [1, 2, 3]"), 1 + 1 + 1 + 3);

    // A default-weight builtin conversion adds nothing beyond its nodes: `int`
    // call (1) + literal (1) = 2.
    assert_eq!(eval_cost("int(1)"), 2);
}

// ---------------------------------------------------------------------------
// Per-overload weights flow into actual cost and into the budget limit
// ---------------------------------------------------------------------------

#[test]
fn high_weight_overload_costs_more_than_a_cheap_one() {
    // Both expressions evaluate one receiver call over a literal target plus a
    // literal argument, so the structural node cost is identical; only the
    // per-call weight differs. `matches` (weight 10) must cost strictly more
    // than `endsWith` (weight 5), which in turn costs more than a plain
    // comparison (weight 1).
    let regex_cost = eval_cost("\"abc\".matches(\"a.c\")");
    let traversal_cost = eval_cost("\"abc\".endsWith(\"c\")");
    let cheap_cost = eval_cost("1 == 1");

    assert!(
        regex_cost > traversal_cost,
        "regex {regex_cost} should exceed traversal {traversal_cost}"
    );
    assert!(
        traversal_cost > cheap_cost,
        "traversal {traversal_cost} should exceed cheap {cheap_cost}"
    );
}

#[test]
fn weight_difference_equals_table_difference() {
    // The only difference between these two expressions is the receiver method,
    // so the cost delta must equal the hand-derived weight-table delta exactly.
    let matches_cost = eval_cost("\"abc\".matches(\"a\")");
    let contains_cost = eval_cost("\"abc\".contains(\"a\")");
    let expected_delta = REGEX_WEIGHT - TRAVERSAL_WEIGHT;
    assert_eq!(matches_cost - contains_cost, expected_delta);
}

#[test]
fn budget_just_below_weighted_cost_interrupts_eval() {
    let env = Env::default();
    let program = env.compile("\"abc\".matches(\"a.c\")").unwrap();

    // The full weighted cost passes when the budget covers it.
    let cost = {
        let (_outcome, cost) =
            program.eval_result_with_cost(&Activation::new(), EvalOptions::new());
        cost
    };

    let pass = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(cost),
    );
    assert!(
        matches!(pass, EvalResult::Value(_)),
        "budget at the exact cost should pass, got {pass:?}"
    );

    // One unit below the weighted cost interrupts. This proves the per-overload
    // weight flows into the limit: the same budget would comfortably evaluate a
    // cheaper expression of the same shape.
    let fail = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(cost - 1),
    );
    let EvalResult::Error(error) = fail else {
        panic!("expected cost limit error, got {fail:?}");
    };
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0]
            .message()
            .contains("evaluation cost limit"),
        "unexpected message: {:?}",
        error.errors()[0].message()
    );
}

#[test]
fn same_budget_passes_for_cheaper_expression() {
    // A budget set just below the regex cost rejects the regex but accepts a
    // structurally identical cheaper expression — directly demonstrating that
    // weights, not node count, drive the limit.
    let env = Env::default();
    let regex = env.compile("\"abc\".matches(\"a.c\")").unwrap();
    let cheap = env.compile("\"abc\".endsWith(\"c\")").unwrap();

    let (_o, regex_cost) = regex.eval_result_with_cost(&Activation::new(), EvalOptions::new());
    let budget = regex_cost - 1;

    let regex_outcome = regex.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(budget),
    );
    assert!(
        matches!(regex_outcome, EvalResult::Error(_)),
        "regex should be rejected at budget {budget}, got {regex_outcome:?}"
    );

    let cheap_outcome = cheap.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(budget),
    );
    assert!(
        matches!(cheap_outcome, EvalResult::Value(_)),
        "cheaper expression should pass at budget {budget}, got {cheap_outcome:?}"
    );
}

// ---------------------------------------------------------------------------
// Host/extension overloads: `with_cost_weight` is the single source of truth
// for host calls (it is actually read), and host calls are charged against
// their resolved overload — never the builtin weight table.
// ---------------------------------------------------------------------------

/// A weight chosen far above any builtin's so a builtin-table fallback would be
/// distinguishable from reading the host overload's own weight.
const HOST_WEIGHT: u64 = 50;

/// Builds a string-membership host function (`haystack`, `needle` -> bool) with
/// the given weight, optionally as a receiver-style instance function.
fn membership_host(weight: u64, receiver: bool) -> HostFunctionDecl {
    let mut overload = HostFunctionOverload::new(
        vec![Type::String, Type::String],
        Type::Bool,
        |args: &[Value]| match args {
            [Value::String(haystack), Value::String(needle)] => {
                EvalResult::Value(Value::Bool(haystack.contains(&**needle)))
            }
            _ => EvalResult::Error(ErrorSet::eval("expected two string arguments")),
        },
    )
    .with_cost_weight(weight);
    if receiver {
        overload = overload.with_instance_function();
    }
    HostFunctionDecl::new(vec![overload])
}

#[test]
fn weighted_host_overload_actually_affects_cost() {
    // A global host function with a high `with_cost_weight` must charge that
    // weight: the call (1) + two string-literal args (2) + the weight above the
    // default = 3 + (HOST_WEIGHT - 1). If `with_cost_weight` were dead (the
    // pre-fix #3 bug), the cost would be just 3.
    let env = Env::builder()
        .with_host_function("substr_present", membership_host(HOST_WEIGHT, false))
        .build();
    let program = env.compile("substr_present(\"abc\", \"b\")").unwrap();
    let (outcome, cost) = program.eval_result_with_cost(&Activation::new(), EvalOptions::new());
    assert_eq!(outcome, EvalResult::Value(Value::Bool(true)));
    assert_eq!(
        cost,
        3 + (HOST_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT),
        "the resolved host overload's weight must drive cost"
    );
}

#[test]
fn weighted_host_overload_budget_below_its_cost_interrupts() {
    // The host weight must flow into the budget limit, proving the weight is
    // live (#2) and read (#3): a budget one unit below the weighted cost
    // interrupts, while the exact cost passes.
    let env = Env::builder()
        .with_host_function("substr_present", membership_host(HOST_WEIGHT, false))
        .build();
    let program = env.compile("substr_present(\"abc\", \"b\")").unwrap();
    let (_o, cost) = program.eval_result_with_cost(&Activation::new(), EvalOptions::new());

    let pass = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(cost),
    );
    assert!(
        matches!(pass, EvalResult::Value(_)),
        "budget at the exact host cost should pass, got {pass:?}"
    );

    let fail = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(cost - 1),
    );
    let EvalResult::Error(error) = fail else {
        panic!("expected cost limit error, got {fail:?}");
    };
    assert!(
        error.errors()[0]
            .message()
            .contains("evaluation cost limit"),
        "unexpected message: {:?}",
        error.errors()[0].message()
    );
}

#[test]
fn host_call_named_like_a_builtin_is_charged_by_its_overload_not_the_table() {
    // `contains` is a weighted builtin (traversal weight 5) as a *receiver*, but
    // is not a builtin free function. A global host function named `contains`
    // therefore dispatches to the host and MUST be charged by its own overload
    // weight, never the builtin table's 5 (the pre-fix #1 bug). With the default
    // host weight, the cost is just the three nodes (3); if it were charged from
    // the builtin table it would be 3 + (5 - 1) = 7.
    let env = Env::builder()
        .with_host_function(
            "contains",
            membership_host(DEFAULT_OVERLOAD_COST_WEIGHT, false),
        )
        .build();
    let program = env.compile("contains(\"abc\", \"b\")").unwrap();
    let host_cost = {
        let (outcome, cost) = program.eval_result_with_cost(&Activation::new(), EvalOptions::new());
        assert_eq!(outcome, EvalResult::Value(Value::Bool(true)));
        cost
    };
    assert_eq!(
        host_cost, DEFAULT_RECEIVER_CALL_COST,
        "default-weight host `contains` must be charged its overload weight (1), not the builtin table"
    );

    // The builtin receiver `contains` over a string target IS charged the
    // traversal weight, so the two costs differ — confirming the host call did
    // not borrow the builtin table value.
    let builtin_cost = eval_cost("\"abc\".contains(\"b\")");
    assert_eq!(
        builtin_cost,
        DEFAULT_RECEIVER_CALL_COST + (TRAVERSAL_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT)
    );
    assert_ne!(
        host_cost, builtin_cost,
        "host `contains` and builtin `contains` must not be charged the same weight"
    );
}

#[test]
fn host_receiver_is_charged_by_its_overload_weight() {
    // A host *receiver* method is charged against its resolved overload (#1):
    // previously every receiver call was charged by the builtin name table, so a
    // custom-named receiver got the default 1 and its `with_cost_weight` was
    // silently ignored. The receiver call counts the target (1), the call (1),
    // and the argument (1), plus the weight above the default.
    let env = Env::builder()
        .with_host_function("hasSub", membership_host(HOST_WEIGHT, true))
        .build();
    let program = env.compile("\"abc\".hasSub(\"b\")").unwrap();
    let (outcome, cost) = program.eval_result_with_cost(&Activation::new(), EvalOptions::new());
    assert_eq!(outcome, EvalResult::Value(Value::Bool(true)));
    assert_eq!(
        cost,
        DEFAULT_RECEIVER_CALL_COST + (HOST_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT),
        "host receiver must be charged its overload weight"
    );
}

#[test]
fn stateful_weighted_host_function_runs_under_a_sufficient_budget() {
    // A negative companion: the weighted host function still evaluates (its side
    // effect fires) when the budget covers its cost, confirming the weight gates
    // the budget rather than the call unconditionally.
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_closure = Arc::clone(&calls);
    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![Type::Int],
        Type::Int,
        move |args: &[Value]| match args {
            [Value::Int(n)] => {
                calls_for_closure.fetch_add(1, Ordering::SeqCst);
                EvalResult::Value(Value::Int(n + 1))
            }
            _ => EvalResult::Error(ErrorSet::eval("expected one int argument")),
        },
    )
    .with_cost_weight(HOST_WEIGHT)]);
    let env = Env::builder().with_host_function("bump", decl).build();
    let program = env.compile("bump(0)").unwrap();

    // Cost: call (1) + literal (1) + weight-above-default = 2 + (HOST_WEIGHT - 1).
    let expected = 2 + (HOST_WEIGHT - DEFAULT_OVERLOAD_COST_WEIGHT);
    let outcome = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(expected),
    );
    assert_eq!(outcome, EvalResult::Value(Value::Int(1)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Actual-cost reporting (ActualCostTracker analogue)
// ---------------------------------------------------------------------------

#[test]
fn eval_with_cost_returns_value_and_cost() {
    let env = Env::default();
    let program = env.compile("1 + 2").unwrap();
    let (result, cost) = program.eval_with_cost(&Activation::new(), EvalOptions::new());
    assert_eq!(result.unwrap(), Value::Int(3));
    // Three nodes are evaluated (the `+` call and its two literal operands),
    // each charging the flat per-node step of 1.
    assert_eq!(cost, 3);
}

#[test]
fn actual_cost_increases_with_comprehension_work() {
    // A comprehension over a larger list does strictly more work, so its
    // reported cost must be larger.
    let small = eval_cost("[1, 2].map(n, n * 2)");
    let large = eval_cost("[1, 2, 3, 4, 5].map(n, n * 2)");
    assert!(
        large > small,
        "larger comprehension cost {large} should exceed smaller {small}"
    );
}

#[test]
fn actual_cost_reported_even_when_budget_exceeded() {
    let env = Env::default();
    let program = env.compile("[1, 2, 3, 4, 5].map(n, n * 2)").unwrap();
    let (outcome, cost) = program.eval_result_with_cost(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(5),
    );
    assert!(
        matches!(outcome, EvalResult::Error(_)),
        "tiny budget should interrupt, got {outcome:?}"
    );
    // The reported cost reflects the work performed before the budget tripped;
    // it must not exceed the budget that interrupted it.
    assert!(
        cost <= 5,
        "reported cost {cost} should be within the budget"
    );
    assert!(cost > 0, "some work should have been charged");
}

// ---------------------------------------------------------------------------
// Static estimator: min <= actual <= max
// ---------------------------------------------------------------------------

#[test]
fn estimator_brackets_actual_for_a_battery_of_expressions() {
    // For each expression the static estimate must bracket the cost the
    // evaluator actually charges with no activation bindings.
    for src in [
        "1 + 2",
        "1 == 1",
        "\"abc\".matches(\"a.c\")",
        "\"abc\".endsWith(\"c\")",
        "size([1, 2, 3])",
        "[1, 2, 3].map(n, n * 2)",
        "[1, 2, 3].filter(n, n > 1)",
        "true ? 1 : 2",
        "1 in [1, 2, 3]",
        "[1, 2].exists(n, n == 2)",
        "{\"a\": 1, \"b\": 2}.size()",
    ] {
        let est = estimate(src);
        let actual = eval_cost(src);
        assert!(
            est.min <= actual && actual <= est.max,
            "estimate {est:?} must bracket actual {actual} for {src:?}"
        );
    }
}

#[test]
fn estimator_is_exact_for_branchless_expressions() {
    // With no short-circuiting or comprehension, every node is always evaluated,
    // so the estimate collapses to a single exact value equal to actual cost.
    let est = estimate("1 + 2 * 3");
    assert_eq!(est.min, est.max, "branchless estimate should be exact");
    assert_eq!(est.min, eval_cost("1 + 2 * 3"));
}

#[test]
fn estimator_widens_range_for_short_circuit() {
    // `false && expensive` only evaluates the left operand at runtime, so the
    // minimum must be strictly below the maximum, and actual cost equals the
    // minimum.
    let est = estimate("false && \"abc\".matches(\"a.c\")");
    assert!(
        est.min < est.max,
        "short-circuit estimate {est:?} should be a range"
    );
    let actual = eval_cost("false && \"abc\".matches(\"a.c\")");
    assert_eq!(
        actual, est.min,
        "short-circuited eval should hit the minimum cost"
    );
}

#[test]
fn estimator_bounds_literal_comprehension_by_known_iteration_count() {
    // A comprehension over a list literal has a known maximum iteration count,
    // so the upper bound is finite (not saturated) and brackets the actual cost
    // of a non-short-circuiting `map` over all three elements. The lower bound
    // assumes zero loop iterations because the estimator cannot statically tell
    // a full-iteration `map` from a short-circuiting `exists`.
    let est = estimate("[1, 2, 3].map(n, n + 1)");
    assert!(
        !est.is_unbounded(),
        "literal-range comprehension should have a finite max: {est:?}"
    );
    let actual = eval_cost("[1, 2, 3].map(n, n + 1)");
    assert!(
        est.min <= actual && actual <= est.max,
        "estimate {est:?} must bracket actual {actual}"
    );
}

#[test]
fn interrupted_eval_can_report_cost_below_estimator_min() {
    // #4: the bracketing guarantee (`min <= actual`) is scoped to evaluations
    // that run to COMPLETION. A budget below `min` interrupts mid-evaluation and
    // reports a PARTIAL cost that is `<= budget` and therefore strictly below
    // `min`. This pins the documented scope so the lower bound is never read as
    // a guarantee for budget-truncated runs.
    let src = "[1, 2, 3, 4, 5].map(n, n * 2)";
    let est = estimate(src);
    assert!(
        est.min > 1,
        "expected a non-trivial minimum for {src:?}: {est:?}"
    );

    // Choose a budget strictly below the estimated minimum; evaluation must be
    // interrupted before completing.
    let budget = est.min - 1;
    let env = Env::default();
    let program = env.compile(src).unwrap();
    let (outcome, cost) = program.eval_result_with_cost(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(budget),
    );
    assert!(
        matches!(outcome, EvalResult::Error(_)),
        "a budget below estimator.min must interrupt, got {outcome:?}"
    );
    assert!(
        cost <= budget,
        "interrupted partial cost {cost} must stay within the budget {budget}"
    );
    assert!(
        cost < est.min,
        "interrupted partial cost {cost} is below estimator.min {} — the lower bound brackets only completed evals",
        est.min
    );
}

#[test]
fn estimator_saturates_for_unbounded_comprehension() {
    // When the range is a variable rather than a literal, the iteration count is
    // not known statically, so the maximum saturates to express "unbounded".
    let env = Env::builder()
        .with_variable("xs", Type::List(Box::new(Type::Int)))
        .build();
    let parsed = env.parse("xs.map(n, n + 1)").unwrap();
    let checked = env.check(parsed).unwrap();
    let est = CostEstimator::new().estimate(&checked);
    assert!(
        est.is_unbounded(),
        "unbounded comprehension should saturate max: {est:?}"
    );
}

// ---------------------------------------------------------------------------
// Behavior preservation: weights are inert without a budget
// ---------------------------------------------------------------------------

#[test]
fn weighted_overload_evaluates_identically_without_a_budget() {
    // With no cost budget set, a weighted overload produces exactly the same
    // value as it always has — weights only ever influence the budget limit.
    let env = Env::default();
    let program = env.compile("\"hello world\".matches(\"h.*d\")").unwrap();
    assert_eq!(
        program.eval_result(&Activation::new()),
        EvalResult::Value(Value::Bool(true))
    );
}
