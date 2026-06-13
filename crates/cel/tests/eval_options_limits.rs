//! Evaluation options and runtime limits
//! (iteration/step/cost budgets, cancellation, deadlines, unchecked compilation).

use cel::{Activation, CancellationToken, Env, ErrorKind, EvalOptions, EvalResult, Value};
use std::time::{Duration, Instant};

#[test]
fn eval_options_bound_total_comprehension_iterations() {
    let env = Env::default();
    let program = env.compile("[1, 2, 3].map(n, n * 2)").unwrap();

    // cel-spec langdef "Performance Limits" calls out macros other than
    // has() as the avenue for exponential behavior. The first runtime control
    // exposes a deterministic total iteration budget for those macro-expanded
    // comprehensions.
    assert_eq!(
        program.eval_result_with_options(
            &Activation::new(),
            EvalOptions::new().with_max_comprehension_iterations(3),
        ),
        EvalResult::Value(Value::List(
            vec![Value::Int(2), Value::Int(4), Value::Int(6)].into()
        ))
    );

    let error = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_comprehension_iterations(2),
    );
    let EvalResult::Error(error) = error else {
        panic!("expected iteration limit error, got {error:?}");
    };
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0]
            .message()
            .contains("comprehension iteration limit"),
        "unexpected error message: {:?}",
        error.errors()[0].message()
    );

    let nested = env.compile("[1, 2].map(x, [3, 4].map(y, x + y))").unwrap();
    assert_eq!(
        nested
            .eval_with_options(
                &Activation::new(),
                EvalOptions::new().with_max_comprehension_iterations(6),
            )
            .unwrap(),
        Value::List(
            vec![
                Value::List(vec![Value::Int(4), Value::Int(5)].into()),
                Value::List(vec![Value::Int(5), Value::Int(6)].into()),
            ]
            .into()
        ),
        "nested comprehensions should share one total iteration budget"
    );
    let nested_error = nested.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_comprehension_iterations(5),
    );
    assert!(
        matches!(nested_error, EvalResult::Error(_)),
        "one budget should be shared across nested comprehensions, got {nested_error:?}"
    );
}

#[test]
fn comprehension_iteration_limit_counts_only_executed_short_circuit_iterations() {
    let env = Env::default();
    let program = env.compile("[1, 2, 3].exists(n, n == 2)").unwrap();

    assert_eq!(
        program.eval_result_with_options(
            &Activation::new(),
            EvalOptions::new().with_max_comprehension_iterations(2),
        ),
        EvalResult::Value(Value::Bool(true))
    );

    let error = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_comprehension_iterations(1),
    );
    assert!(
        matches!(error, EvalResult::Error(_)),
        "budget should be exhausted before the exists() macro can short-circuit, got {error:?}"
    );
}

#[test]
fn eval_options_bound_executed_expression_steps() {
    let env = Env::default();
    let program = env.compile("1 + 2 * 3").unwrap();

    // Step budgets are a deterministic runtime guard for the current recursive
    // evaluator. They count AST expressions that are actually evaluated, so this
    // arithmetic expression consumes the root add, the left literal, the nested
    // multiply, and its two literal operands.
    assert_eq!(
        program
            .eval_with_options(
                &Activation::new(),
                EvalOptions::new().with_max_evaluation_steps(5),
            )
            .unwrap(),
        Value::Int(7)
    );

    let error = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_steps(4),
    );
    let EvalResult::Error(error) = error else {
        panic!("expected evaluation step limit error, got {error:?}");
    };
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0]
            .message()
            .contains("evaluation step limit"),
        "unexpected error message: {:?}",
        error.errors()[0].message()
    );
}

#[test]
fn eval_options_bound_evaluation_cost() {
    let env = Env::default();
    let program = env.compile("1 + 2 * 3").unwrap();

    // Initial cost calibration: every evaluation step has weight 1, so this
    // five-node arithmetic expression spends exactly five units of budget.
    assert_eq!(
        program
            .eval_with_options(
                &Activation::new(),
                EvalOptions::new().with_max_evaluation_cost(5),
            )
            .unwrap(),
        Value::Int(7)
    );

    let error = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_cost(4),
    );
    let EvalResult::Error(error) = error else {
        panic!("expected evaluation cost limit error, got {error:?}");
    };
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0]
            .message()
            .contains("evaluation cost limit"),
        "unexpected error message: {:?}",
        error.errors()[0].message()
    );
}

#[test]
fn evaluation_step_limit_counts_only_executed_short_circuit_branches() {
    let env = Env::default();
    let program = env
        .compile("true || [1, 2, 3].map(n, n * n).exists(n, n == 4)")
        .unwrap();

    assert_eq!(
        program.eval_result_with_options(
            &Activation::new(),
            EvalOptions::new().with_max_evaluation_steps(2),
        ),
        EvalResult::Value(Value::Bool(true)),
        "short-circuiting should not spend budget on the skipped branch"
    );

    let error = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_max_evaluation_steps(1),
    );
    assert!(
        matches!(error, EvalResult::Error(_)),
        "the root logical expression and executed left branch require two steps, got {error:?}"
    );
}

#[test]
fn eval_options_cancel_before_evaluation_runs() {
    let env = Env::default();
    let program = env.compile("[1, 2, 3].map(n, n * n)").unwrap();
    let token = CancellationToken::new();
    token.cancel();

    let result = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_cancellation_token(token),
    );
    let EvalResult::Error(error) = result else {
        panic!("expected cancellation error, got {result:?}");
    };

    // CEL embedders need an interrupt hook for untrusted expressions. A
    // cancelled token must stop evaluation before any expression result is
    // produced, even when no step or comprehension budget is configured.
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0].message().contains("cancelled"),
        "unexpected cancellation error: {:?}",
        error.errors()[0].message()
    );
}

#[test]
fn eval_options_deadline_bounds_evaluation() {
    let env = Env::default();
    let program = env.compile("1 + 2").unwrap();

    let expired = program.eval_result_with_options(
        &Activation::new(),
        EvalOptions::new().with_deadline(Instant::now() - Duration::from_secs(1)),
    );
    let EvalResult::Error(error) = expired else {
        panic!("expected deadline error, got {expired:?}");
    };
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(
        error.errors()[0].message().contains("deadline"),
        "unexpected deadline error: {:?}",
        error.errors()[0].message()
    );

    assert_eq!(
        program
            .eval_with_options(
                &Activation::new(),
                EvalOptions::new().with_deadline(Instant::now() + Duration::from_secs(60)),
            )
            .unwrap(),
        Value::Int(3),
        "future deadlines should not change ordinary evaluation results"
    );
}

#[test]
fn unchecked_compile_preserves_disable_check_runtime_errors() {
    let env = Env::default();
    let parsed = env.parse("[0] < [1]").unwrap();
    let program = env.compile_unchecked_ast(parsed).unwrap();
    let error = program.eval(&Activation::new()).unwrap_err();

    assert!(
        error.errors()[0].message().contains("no_such_overload"),
        "unchecked programs should leave disable_check relation failures to runtime, got {error:?}"
    );
}
