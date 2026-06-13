//! Cost accounting: per-overload weights, actual-cost reporting, and the static
//! [`CostEstimator`].
//!
//! The expected values here are derived from the documented cost model in
//! `crate::decls::builtin_call_cost_weight` and `crate::cost`, which is itself
//! calibrated against cel-go's `checker/cost.go` relative weights.
//!
//! @see https://github.com/google/cel-go/blob/master/checker/cost.go
//! @see https://github.com/google/cel-go/blob/master/common/cost.go

use cel::{
    builtin_call_cost_weight, Activation, CostEstimator, Env, ErrorKind, EvalOptions, EvalResult,
    Type, Value, DEFAULT_OVERLOAD_COST_WEIGHT,
};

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

// ---------------------------------------------------------------------------
// Weight table
// ---------------------------------------------------------------------------

#[test]
fn weight_table_matches_documented_model() {
    // Regex is the most expensive standard operation (cel-go scales by both
    // string and regex length).
    assert_eq!(builtin_call_cost_weight("matches"), 10);
    assert_eq!(builtin_call_cost_weight("regex.replace"), 10);
    // String-traversal operations are size-scaled.
    assert_eq!(builtin_call_cost_weight("contains"), 5);
    assert_eq!(builtin_call_cost_weight("startsWith"), 5);
    // Set operations are pairwise scans.
    assert_eq!(builtin_call_cost_weight("sets.contains"), 5);
    // Aggregate traversal.
    assert_eq!(builtin_call_cost_weight("size"), 2);
    // The membership operator is charged the flat per-node step only (it is not
    // a call-form dispatch), so it keeps the default weight in the table.
    assert_eq!(
        builtin_call_cost_weight("@in"),
        DEFAULT_OVERLOAD_COST_WEIGHT
    );
    // Everything else keeps the default weight.
    assert_eq!(
        builtin_call_cost_weight("int"),
        DEFAULT_OVERLOAD_COST_WEIGHT
    );
    assert_eq!(builtin_call_cost_weight("not_a_function"), 1);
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
    // so the cost delta must equal the weight-table delta exactly.
    let matches_cost = eval_cost("\"abc\".matches(\"a\")");
    let contains_cost = eval_cost("\"abc\".contains(\"a\")");
    let expected_delta = builtin_call_cost_weight("matches") - builtin_call_cost_weight("contains");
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
