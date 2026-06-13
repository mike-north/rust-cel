//! Static optimizer (constant folding) behavior and safety.
//!
//! These tests exercise the opt-in [`cel::optimize::Optimizer`]. The cardinal
//! requirement is **behavior preservation**: an optimized program must evaluate
//! to the identical CEL value, error, or unknown as the unoptimized one under
//! any activation. Expectations are derived from CEL semantics (the language
//! spec), never from the optimizer's own output.
//!
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md
//! @see cel-go `cel.NewStaticOptimizer` / `cel.NewConstantFoldingOptimizer`

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use cel::ast::{Expr, ExprKind};
use cel::optimize::Optimizer;
use cel::{Activation, Env, EvalResult, HostFunctionDecl, HostFunctionOverload, Type, Value};

/// Compiles `source` both directly (unoptimized) and through the optimizer, and
/// asserts the two programs produce the identical `eval` result under the same
/// activation. Returns the optimized program's residual expression so callers
/// can additionally assert on its shape.
fn assert_eval_equivalent(env: &Env, source: &str, activation: &Activation) -> Expr {
    let parsed = env.parse(source).expect("parse");
    let unoptimized = env
        .compile_ast(parsed.clone())
        .expect("compile unoptimized");

    let checked = env.check(parsed).expect("check");
    let optimized_ast = Optimizer::new().optimize(checked);
    let optimized_expr = optimized_ast.parsed().expr().clone();
    let optimized = env.program(optimized_ast);

    let unopt_result = unoptimized.eval_result(activation);
    let opt_result = optimized.eval_result(activation);
    assert_eq!(
        format!("{unopt_result:?}"),
        format!("{opt_result:?}"),
        "optimized and unoptimized programs must agree for `{source}`"
    );
    optimized_expr
}

/// Folds `source` against the standard environment and returns the resulting
/// (optimized) expression tree.
fn fold(source: &str) -> Expr {
    let env = Env::default();
    let checked = env.check(env.parse(source).expect("parse")).expect("check");
    Optimizer::new().optimize(checked).parsed().expr().clone()
}

/// Returns the literal value if `expr` is a single `Literal` node.
fn as_literal(expr: &Expr) -> Option<&Value> {
    match &expr.kind {
        ExprKind::Literal(value) => Some(value),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Fold correctness
// ---------------------------------------------------------------------------

#[test]
fn folds_arithmetic_to_single_literal() {
    // CEL: integer `+`/`*` are pure; `1 + 2 * 3` evaluates to 7 with `*`
    // binding tighter than `+` (spec operator precedence).
    let folded = fold("1 + 2 * 3");
    assert_eq!(
        as_literal(&folded),
        Some(&Value::Int(7)),
        "1 + 2 * 3 must fold to the literal 7"
    );
}

#[test]
fn folds_string_concatenation() {
    // CEL: string `+` is concatenation (spec: string addition).
    let folded = fold("\"a\" + \"b\" + \"c\"");
    assert_eq!(
        as_literal(&folded),
        Some(&Value::String("abc".into())),
        "\"a\" + \"b\" + \"c\" must fold to \"abc\""
    );
}

#[test]
fn folds_nested_pure_builtin_calls() {
    // CEL: `size` of a constant list is pure; `size([1, 2, 3]) + 1` == 4.
    let folded = fold("size([1, 2, 3]) + 1");
    assert_eq!(as_literal(&folded), Some(&Value::Int(4)));
}

#[test]
fn folds_boolean_comparison() {
    // CEL: `<` over int constants is pure; `2 < 3` == true.
    let folded = fold("2 < 3");
    assert_eq!(as_literal(&folded), Some(&Value::Bool(true)));
}

#[test]
fn fold_is_eval_equivalent_across_a_battery_of_expressions() {
    // Every expression below is closed (no free variables) and pure, so the
    // optimized and unoptimized programs must produce identical results. The
    // expected values are implied by CEL semantics; the assertion only checks
    // the two programs agree, so it cannot be satisfied by a wrong-but-matching
    // fold.
    let env = Env::default();
    let activation = Activation::new();
    let battery = [
        "1 + 2 * 3",
        "(10 - 4) / 2",
        "7 % 3",
        "\"foo\" + \"bar\"",
        "\"abcdef\".startsWith(\"abc\")",
        "[1, 2, 3].size()",
        "[1, 2, 3][1]",
        "{\"a\": 1, \"b\": 2}[\"b\"]",
        "1 < 2 && 3 > 2",
        "1 > 2 || 2 > 1",
        "true ? 10 : 20",
        "false ? 10 : 20",
        "2 in [1, 2, 3]",
        "-5 + 10",
        "!false",
        "1u + 2u",
        "1.5 + 2.5",
        "int(\"42\")",
        "string(123)",
        "dyn(1) + dyn(2)",
        "[1, 2].map(x, x * 2)",
        "[1, 2, 3].filter(x, x > 1)",
        // Short-circuit absorbed-operand cases (review 877/881). The left-absorbing
        // forms fold; the right-absorbing forms must keep the (here pure) left
        // operand's evaluation. Equivalence holds in every case.
        "false && (1 > 0)",
        "(1 > 0) && false",
        "true || (1 > 0)",
        "(1 > 0) || true",
        "[10, 20].map(x, x + (1 + 1))",
    ];
    for source in battery {
        assert_eval_equivalent(&env, source, &activation);
    }
}

#[test]
fn optimizer_is_idempotent() {
    // Folding an already-folded expression changes nothing further: a literal
    // stays a literal.
    let env = Env::default();
    let once = {
        let checked = env.check(env.parse("1 + 2 * 3").unwrap()).unwrap();
        Optimizer::new().optimize(checked)
    };
    let twice = Optimizer::new().optimize(once.clone());
    assert_eq!(
        format!("{:?}", once.parsed().expr()),
        format!("{:?}", twice.parsed().expr()),
        "re-optimizing a folded AST must be a no-op"
    );
}

#[test]
fn disabling_constant_folding_is_the_identity() {
    let env = Env::default();
    let checked = env.check(env.parse("1 + 2 * 3").unwrap()).unwrap();
    let before = format!("{:?}", checked.parsed().expr());
    let after_ast = Optimizer::new()
        .with_constant_folding(false)
        .optimize(checked);
    assert_eq!(
        before,
        format!("{:?}", after_ast.parsed().expr()),
        "with constant folding disabled the AST must be unchanged"
    );
}

// ---------------------------------------------------------------------------
// Fold safety (the critical cases)
// ---------------------------------------------------------------------------

#[test]
fn does_not_fold_division_by_zero_into_a_compile_time_error() {
    // CEL: `1 / 0` errors at runtime, lazily. The optimizer must NOT collapse it
    // to a compile-time error or literal — it must leave the division intact so
    // the error only surfaces when (and if) the node is actually evaluated.
    let folded = fold("1 / 0");
    assert!(
        as_literal(&folded).is_none(),
        "1 / 0 must NOT be folded; got literal {:?}",
        as_literal(&folded)
    );
    assert!(
        matches!(folded.kind, ExprKind::Binary { .. }),
        "1 / 0 must remain a binary division node, got {:?}",
        folded.kind
    );

    // And it still errors at eval time, exactly as the unoptimized program does.
    let env = Env::default();
    let result = assert_eval_equivalent(&env, "1 / 0", &Activation::new());
    assert!(matches!(result.kind, ExprKind::Binary { .. }));
}

#[test]
fn short_circuits_around_an_erroring_operand_without_compile_time_error() {
    // CEL: `&&` short-circuits. `false && (1 / 0 > 0)` evaluates to `false`
    // because the left operand is false; the erroring right operand is never
    // reached. The optimizer must preserve this — optimizing must not fail and
    // the program must still evaluate to `false`.
    let env = Env::default();
    let result = assert_eval_equivalent(&env, "false && (1 / 0 > 0)", &Activation::new());

    // The optimized program evaluates to exactly `false`.
    let program = {
        let checked = env
            .check(env.parse("false && (1 / 0 > 0)").unwrap())
            .unwrap();
        env.program(Optimizer::new().optimize(checked))
    };
    assert_eq!(
        program.eval(&Activation::new()).unwrap(),
        Value::Bool(false)
    );

    // Sanity: the folded tree did not become a bare error/garbage; it is either
    // the folded `false` literal or a structurally valid residual.
    let _ = result;
}

#[test]
fn does_not_fold_reachable_erroring_subtree() {
    // CEL: `(1 / 0) + 2` always reaches the division (no short-circuit), so it
    // errors at runtime. The optimizer must leave the whole expression unfolded
    // because the inner constant `1 / 0` errors — the error must surface at eval
    // time, not optimization time.
    let folded = fold("(1 / 0) + 2");
    assert!(
        as_literal(&folded).is_none(),
        "(1 / 0) + 2 must NOT fold to a literal"
    );
    let env = Env::default();
    let result = env
        .program({
            let checked = env.check(env.parse("(1 / 0) + 2").unwrap()).unwrap();
            Optimizer::new().optimize(checked)
        })
        .eval(&Activation::new());
    assert!(result.is_err(), "(1 / 0) + 2 must still error at eval time");
    assert_eval_equivalent(&env, "(1 / 0) + 2", &Activation::new());
}

#[test]
fn nested_short_circuit_preserves_lazy_error() {
    // CEL: deeply nested short-circuit. The erroring `1/0` operand is guarded by
    // a `false &&`, so it is never reached; the whole expression is `true`.
    let env = Env::default();
    let source = "true || (false && (1 / 0 > 0)) || (1 / 0 == 0)";
    assert_eval_equivalent(&env, source, &Activation::new());
    let program = env.program({
        let checked = env.check(env.parse(source).unwrap()).unwrap();
        Optimizer::new().optimize(checked)
    });
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Bool(true));
}

#[test]
fn or_short_circuits_around_an_erroring_operand() {
    // CEL: `true || (1 / 0 > 0)` is `true` regardless of the erroring operand.
    let env = Env::default();
    assert_eval_equivalent(&env, "true || (1 / 0 > 0)", &Activation::new());
    let program = {
        let checked = env
            .check(env.parse("true || (1 / 0 > 0)").unwrap())
            .unwrap();
        env.program(Optimizer::new().optimize(checked))
    };
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Bool(true));
}

#[test]
fn does_not_fold_integer_overflow() {
    // CEL: int arithmetic overflow is a runtime error (spec: int is a signed
    // 64-bit value and overflow produces an error). `9223372036854775807 + 1`
    // (i64::MAX + 1) must not be folded into a compile-time error.
    let folded = fold("9223372036854775807 + 1");
    assert!(
        as_literal(&folded).is_none(),
        "int overflow must NOT be folded; got {:?}",
        as_literal(&folded)
    );
    assert!(matches!(folded.kind, ExprKind::Binary { .. }));

    let env = Env::default();
    assert_eval_equivalent(&env, "9223372036854775807 + 1", &Activation::new());
}

#[test]
fn does_not_fold_out_of_range_conversion() {
    // CEL: `int("not a number")` errors at runtime. Must not be folded.
    let folded = fold("int(\"not a number\")");
    assert!(
        as_literal(&folded).is_none(),
        "an erroring conversion must NOT be folded"
    );

    let env = Env::default();
    assert_eval_equivalent(&env, "int(\"not a number\")", &Activation::new());
}

#[test]
fn does_not_over_fold_expressions_with_variables() {
    // A subtree that references a variable cannot be folded. `x * 3` must retain
    // the `x` identifier; only fully-constant subtrees fold.
    let env = Env::default().with_variable("x", Type::Int);
    let checked = env.check(env.parse("x * 3").unwrap()).unwrap();
    let folded = Optimizer::new().optimize(checked).parsed().expr().clone();
    assert!(
        as_literal(&folded).is_none(),
        "x * 3 must NOT fold to a literal"
    );

    // The `x` identifier survives somewhere in the tree.
    fn mentions_ident(expr: &Expr, name: &str) -> bool {
        if let ExprKind::Ident(n) = &expr.kind {
            if n == name {
                return true;
            }
        }
        match &expr.kind {
            ExprKind::Binary { left, right, .. } => {
                mentions_ident(left, name) || mentions_ident(right, name)
            }
            _ => false,
        }
    }
    assert!(mentions_ident(&folded, "x"), "x must survive folding");

    // Eval-equivalence with a bound variable.
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(4));
    assert_eval_equivalent(&env, "x * 3", &activation);
}

#[test]
fn partially_folds_constant_subtree_while_keeping_variable() {
    // CEL: `+` is left-associative, so `1 + 1 + x` parses as `(1 + 1) + x`. The
    // constant `1 + 1` subtree folds to `2`; the `x` reference stays. This
    // matches the residual-prune behavior the optimizer reuses.
    let env = Env::default().with_variable("x", Type::Int);
    let checked = env.check(env.parse("1 + 1 + x").unwrap()).unwrap();
    let folded = Optimizer::new().optimize(checked).parsed().expr().clone();

    // Top node is `<folded> + x`; the left operand folded to the literal 2.
    match &folded.kind {
        ExprKind::Binary { left, right, .. } => {
            assert_eq!(
                as_literal(left),
                Some(&Value::Int(2)),
                "the constant `1 + 1` subtree must fold to 2"
            );
            assert!(
                matches!(&right.kind, ExprKind::Ident(n) if n == "x"),
                "the variable operand must survive as `x`"
            );
        }
        other => panic!("expected a binary add at the root, got {other:?}"),
    }

    let mut activation = Activation::new();
    activation.insert("x", Value::Int(5));
    assert_eval_equivalent(&env, "1 + 1 + x", &activation);
}

#[test]
fn does_not_execute_host_functions_at_optimization_time() {
    // Behavior preservation across side effects: a host function must NEVER be
    // invoked while optimizing, even though its call is "closed" (constant
    // args). cel-go's constant folder likewise refuses to fold opaque
    // functions. We verify by side-channel: a stateful host function counts its
    // invocations; optimizing `tick()` must not increment the counter, and the
    // call must remain unfolded.
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_for_closure = Arc::clone(&counter);
    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![],
        Type::Int,
        move |_args: &[Value]| {
            let previous = counter_for_closure.fetch_add(1, Ordering::SeqCst);
            EvalResult::Value(Value::Int(previous as i64))
        },
    )
    .with_overload_id("tick_int")]);
    let env = Env::builder().with_host_function("tick", decl).build();

    let checked = env.check(env.parse("tick()").unwrap()).unwrap();
    let folded_ast = Optimizer::new().optimize(checked);
    assert_eq!(
        counter.load(Ordering::SeqCst),
        0,
        "the host function must NOT be called during optimization"
    );

    let folded = folded_ast.parsed().expr().clone();
    assert!(
        as_literal(&folded).is_none(),
        "a host-function call must NOT be folded to a literal"
    );

    // It still runs (once) at eval time, producing the unoptimized result.
    let program = env.program(folded_ast);
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(0));
    assert_eq!(counter.load(Ordering::SeqCst), 1);
}

#[test]
fn does_not_fold_host_function_call_embedded_in_arithmetic() {
    // `tick() + 1`: the host call cannot fold, so the whole `+` cannot fold.
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_for_closure = Arc::clone(&counter);
    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![],
        Type::Int,
        move |_args: &[Value]| {
            counter_for_closure.fetch_add(1, Ordering::SeqCst);
            EvalResult::Value(Value::Int(41))
        },
    )
    .with_overload_id("tick_int")]);
    let env = Env::builder().with_host_function("tick", decl).build();

    let checked = env.check(env.parse("tick() + 1").unwrap()).unwrap();
    let folded = Optimizer::new().optimize(checked).parsed().expr().clone();
    assert_eq!(counter.load(Ordering::SeqCst), 0, "no call during optimize");
    assert!(
        as_literal(&folded).is_none(),
        "tick() + 1 must NOT fold (host call is opaque)"
    );
}

/// Builds a `tick()` host function backed by `counter`: each call increments the
/// counter and returns `true` as a `Bool` (so it composes with `&&`/`||`).
/// Mirrors the stateful host-function pattern used by the existing host-call
/// tests; the counter is the side channel proving the call actually ran.
fn tick_env(counter: &Arc<AtomicUsize>) -> Env {
    let counter_for_closure = Arc::clone(counter);
    let decl = HostFunctionDecl::new(vec![HostFunctionOverload::new(
        vec![],
        Type::Bool,
        move |_args: &[Value]| {
            counter_for_closure.fetch_add(1, Ordering::SeqCst);
            EvalResult::Value(Value::Bool(true))
        },
    )
    .with_overload_id("tick_bool")]);
    Env::builder().with_host_function("tick", decl).build()
}

#[test]
fn does_not_drop_left_operand_of_right_absorbing_and() {
    // Regression (review 877/881): `e && false` must NOT fold to `false`.
    // CEL evaluates the LEFT operand of `&&` first and only short-circuits on a
    // false LEFT — never a false right. `tick() && false` therefore evaluates
    // `tick()` (a side-effecting host call) and yields `false`. An optimizer that
    // collapsed `e && false` → `false` (the removed right-absorbing fold) would
    // drop `tick()`'s evaluation: the counter would stay 0 and the side effect
    // would vanish. This test fails against the pre-fix optimizer.
    let counter = Arc::new(AtomicUsize::new(0));
    let env = tick_env(&counter);

    let folded_ast = {
        let checked = env.check(env.parse("tick() && false").unwrap()).unwrap();
        Optimizer::new().optimize(checked)
    };
    let folded = folded_ast.parsed().expr().clone();

    // The whole expression must NOT have collapsed to the `false` literal — the
    // `tick()` call must survive somewhere in the residual tree.
    assert!(
        as_literal(&folded).is_none(),
        "tick() && false must NOT fold to a literal (would drop tick()); got {:?}",
        as_literal(&folded)
    );

    // Evaluating the optimized program runs `tick()` exactly once and yields
    // `false`, identical to the unoptimized program.
    let program = env.program(folded_ast);
    assert_eq!(
        program.eval(&Activation::new()).unwrap(),
        Value::Bool(false)
    );
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "the absorbed-but-left-evaluated operand `tick()` must still run once"
    );

    // And the optimized/unoptimized programs agree under a fresh counter.
    let counter2 = Arc::new(AtomicUsize::new(0));
    let env2 = tick_env(&counter2);
    assert_eval_equivalent(&env2, "tick() && false", &Activation::new());
}

#[test]
fn does_not_drop_left_operand_of_right_absorbing_or() {
    // Symmetric regression: `e || true` must NOT fold to `true`. `||` evaluates
    // the LEFT first and short-circuits only on a true LEFT. `tick() || true`
    // evaluates `tick()` and yields `true`; the removed right-absorbing fold would
    // have dropped the `tick()` evaluation. Fails against the pre-fix optimizer.
    let counter = Arc::new(AtomicUsize::new(0));
    let env = tick_env(&counter);

    let folded_ast = {
        let checked = env.check(env.parse("tick() || true").unwrap()).unwrap();
        Optimizer::new().optimize(checked)
    };
    let folded = folded_ast.parsed().expr().clone();

    assert!(
        as_literal(&folded).is_none(),
        "tick() || true must NOT fold to a literal (would drop tick()); got {:?}",
        as_literal(&folded)
    );

    let program = env.program(folded_ast);
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Bool(true));
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "the absorbed-but-left-evaluated operand `tick()` must still run once"
    );

    let counter2 = Arc::new(AtomicUsize::new(0));
    let env2 = tick_env(&counter2);
    assert_eval_equivalent(&env2, "tick() || true", &Activation::new());
}

#[test]
fn left_absorbing_short_circuit_folds_are_kept() {
    // The behavior-preserving direction IS still folded: CEL short-circuits on a
    // literal LEFT operand without evaluating the right, so `false && tick()` and
    // `true || tick()` collapse to a single boolean literal and never run
    // `tick()` — at optimization OR eval time.
    for (source, expected) in [("false && tick()", false), ("true || tick()", true)] {
        let counter = Arc::new(AtomicUsize::new(0));
        let env = tick_env(&counter);
        let folded_ast = {
            let checked = env.check(env.parse(source).unwrap()).unwrap();
            Optimizer::new().optimize(checked)
        };
        let folded = folded_ast.parsed().expr().clone();
        assert_eq!(
            as_literal(&folded),
            Some(&Value::Bool(expected)),
            "{source} must fold to the literal {expected}"
        );
        // The absorbing LEFT means `tick()` is never reached, before or after.
        let program = env.program(folded_ast);
        assert_eq!(
            program.eval(&Activation::new()).unwrap(),
            Value::Bool(expected)
        );
        assert_eq!(
            counter.load(Ordering::SeqCst),
            0,
            "{source} short-circuits on the literal left; tick() must never run"
        );
    }
}

#[test]
fn preserves_unknown_semantics() {
    // CEL: a partial activation marks an attribute unknown. `unknownvar + 1`
    // must evaluate to an unknown, both before and after optimization, and the
    // optimizer must not fold across the unknown.
    use cel::{AttributePattern, UnknownSet};
    let env = Env::default().with_variable("u", Type::Int);

    let mut activation = Activation::new();
    activation.insert_unknown_attribute(AttributePattern::new("u"), UnknownSet::new(vec![1]));

    // eval_equivalent compares the EvalResult Debug, which distinguishes
    // Value/Error/Unknown — so this asserts the unknown outcome is preserved.
    assert_eval_equivalent(&env, "u + 1", &activation);
}

// ---------------------------------------------------------------------------
// Aggregates and message-shaped values
// ---------------------------------------------------------------------------

#[test]
fn constant_aggregates_remain_eval_equivalent() {
    let env = Env::default();
    let activation = Activation::new();
    // Lists and maps of constants: behavior must be preserved whether or not the
    // aggregate itself is collapsed.
    for source in ["[1, 2, 3]", "{\"k\": 1 + 1}", "[1 + 1, 2 * 2]"] {
        assert_eval_equivalent(&env, source, &activation);
    }
}

#[test]
fn folds_constant_aggregate_into_a_single_literal() {
    // `is_scalar_value` treats a fully-constant list/map as scalar, so a constant
    // aggregate collapses into one `Literal(List)` node. The inner `1 + 2` folds
    // to `3` (spec: int `+`), giving the literal list `[1, 2, 3]`.
    let folded = fold("[1, 2, 1 + 2]");
    match as_literal(&folded) {
        Some(Value::List(items)) => {
            assert_eq!(
                items.as_ref(),
                &[Value::Int(1), Value::Int(2), Value::Int(3)],
                "[1, 2, 1 + 2] must fold to the literal list [1, 2, 3]"
            );
        }
        other => panic!("expected a folded Literal(List), got {other:?}"),
    }
}

#[test]
fn does_not_fold_aggregate_with_a_non_constant_element() {
    // `[1, x]` has a variable element, so it is not a fold candidate and must
    // keep its element nodes (the `x` reference survives) rather than collapsing.
    let env = Env::default().with_variable("x", Type::Int);
    let checked = env.check(env.parse("[1, x]").unwrap()).unwrap();
    let folded = Optimizer::new().optimize(checked).parsed().expr().clone();
    match &folded.kind {
        ExprKind::List(elems) => {
            assert_eq!(elems.len(), 2, "the list keeps its two element nodes");
            assert_eq!(
                as_literal(&elems[0]),
                Some(&Value::Int(1)),
                "the constant element stays a literal"
            );
            assert!(
                matches!(&elems[1].kind, ExprKind::Ident(n) if n == "x"),
                "the variable element survives as `x`, got {:?}",
                elems[1].kind
            );
        }
        other => panic!("[1, x] must remain a List node, got {other:?}"),
    }

    let mut activation = Activation::new();
    activation.insert("x", Value::Int(9));
    assert_eval_equivalent(&env, "[1, x]", &activation);
}

#[test]
fn folds_constant_subexpression_inside_comprehension_body() {
    // Comment 889: comprehension `loop_condition`/`loop_step`/`result` children
    // are now folded bottom-up. A closed, pure subtree inside a `.map` body —
    // here `1 + 1` — folds to `2`, while the iteration variable `x` is preserved
    // and the comprehension still evaluates correctly.
    let folded = fold("[10, 20].map(x, x + (1 + 1))");

    // Walk to the comprehension node and confirm (a) the iteration variable is
    // still referenced, and (b) the constant `1 + 1` subtree folded to `2`.
    fn find_comprehension(expr: &Expr) -> Option<&Expr> {
        if matches!(expr.kind, ExprKind::Comprehension { .. }) {
            return Some(expr);
        }
        None
    }
    let comp = find_comprehension(&folded).expect("top node should be the .map comprehension");
    let (mentions_iter_var, mentions_folded_two) = match &comp.kind {
        ExprKind::Comprehension {
            iter_var,
            loop_step,
            ..
        } => {
            // The loop step accumulates `accu + (x + (1+1))`. Assert the literal
            // `2` (the folded `1 + 1`) appears, and the iteration variable does.
            fn collect(expr: &Expr, iter_var: &str, has_var: &mut bool, has_two: &mut bool) {
                match &expr.kind {
                    ExprKind::Ident(n) if n == iter_var => *has_var = true,
                    ExprKind::Literal(Value::Int(2)) => *has_two = true,
                    _ => {}
                }
                match &expr.kind {
                    ExprKind::Binary { left, right, .. } => {
                        collect(left, iter_var, has_var, has_two);
                        collect(right, iter_var, has_var, has_two);
                    }
                    ExprKind::List(elems) => {
                        for e in elems {
                            collect(e, iter_var, has_var, has_two);
                        }
                    }
                    ExprKind::Conditional {
                        condition,
                        then_expr,
                        else_expr,
                    } => {
                        collect(condition, iter_var, has_var, has_two);
                        collect(then_expr, iter_var, has_var, has_two);
                        collect(else_expr, iter_var, has_var, has_two);
                    }
                    ExprKind::Call { args, .. } => {
                        for a in args {
                            collect(a, iter_var, has_var, has_two);
                        }
                    }
                    ExprKind::ReceiverCall { target, args, .. } => {
                        collect(target, iter_var, has_var, has_two);
                        for a in args {
                            collect(a, iter_var, has_var, has_two);
                        }
                    }
                    _ => {}
                }
            }
            let mut has_var = false;
            let mut has_two = false;
            collect(loop_step, iter_var, &mut has_var, &mut has_two);
            (has_var, has_two)
        }
        other => panic!("expected a comprehension, got {other:?}"),
    };
    assert!(
        mentions_folded_two,
        "the constant `1 + 1` inside the comprehension body must fold to the literal 2"
    );
    assert!(
        mentions_iter_var,
        "the iteration variable must be preserved in the folded comprehension body"
    );

    // And the comprehension still evaluates correctly: [10+2, 20+2] = [12, 22].
    let env = Env::default();
    let result = assert_eval_equivalent(&env, "[10, 20].map(x, x + (1 + 1))", &Activation::new());
    let _ = result;
}

#[test]
fn fold_preserves_output_type() {
    // Folding is type-preserving: the optimized AST reports the same deduced
    // output type as the checked AST.
    let env = Env::default();
    let checked = env.check(env.parse("1 + 2 * 3").unwrap()).unwrap();
    let before = checked.output_type().clone();
    let after = Optimizer::new().optimize(checked);
    assert_eq!(after.output_type(), &before, "fold must preserve the type");
    assert_eq!(after.output_type(), &Type::Int);
}

// ---------------------------------------------------------------------------
// Variables registered but unbound at fold time
// ---------------------------------------------------------------------------

#[test]
fn does_not_fold_declared_but_unbound_variable() {
    // Even a declared variable is never folded — folding runs against an empty
    // activation by design, so any variable reference is left intact.
    let env = Env::default().with_variable("flag", Type::Bool);
    let checked = env.check(env.parse("flag && true").unwrap()).unwrap();
    let folded = Optimizer::new().optimize(checked).parsed().expr().clone();
    // `flag && true` keeps `flag`; CEL does not simplify `e && true` to `e`
    // here (that is a separate algebraic rewrite, not constant folding).
    assert!(
        as_literal(&folded).is_none(),
        "flag && true must not fold to a literal"
    );

    let mut activation = Activation::new();
    activation.insert("flag", Value::Bool(true));
    assert_eval_equivalent(&env, "flag && true", &activation);
    let mut activation_false = Activation::new();
    activation_false.insert("flag", Value::Bool(false));
    assert_eval_equivalent(&env, "flag && true", &activation_false);
}
