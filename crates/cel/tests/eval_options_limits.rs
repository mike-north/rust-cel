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

fn eval_with_memory_limit(source: &str, max: u64) -> EvalResult {
    Env::default()
        .compile(source)
        .unwrap_or_else(|error| panic!("{source:?} should compile: {error}"))
        .eval_result_with_options(
            &Activation::new(),
            EvalOptions::new().with_max_allocated_bytes(max),
        )
}

#[test]
fn eval_options_bound_allocated_bytes() {
    // Each expression builds a value from its operands. The generous budget is
    // far above what any of them needs and the small one is below it.
    for source in [
        "'abcdefgh' + 'abcdefgh'",
        "b'abcdefgh' + b'abcdefgh'",
        "[1, 2] + [3, 4]",
        "[1, 2, 3]",
        "{'a': 1}",
        "'abcdefgh'.replace('a', 'z')",
        "'abcdefgh'.substring(1)",
        "'abcdefgh'.upperAscii()",
        "'abcdefgh'.lowerAscii()",
        "'abcdefgh'.trim()",
        "'abcdefgh'.reverse()",
        "'abcdefgh'.split('d')",
        "'%s'.format(['abcdefgh'])",
        "'%x'.format(['abcdefgh'])",
        "['ab', 'cd'].join('-')",
        "[1, 2].reverse()",
        "[2, 1].sort()",
        "[1, 1].distinct()",
        "[[1], [2]].flatten()",
        "[1, 2, 3].slice(0, 2)",
        "lists.range(4)",
        "[1, 2].map(n, n)",
        "[1, 2].filter(n, true)",
        "{'a': 1}.transformMap(k, v, v)",
        "bytes('abcdefgh')",
        "string(b'abcdefgh')",
        "base64.encode(b'abcdefgh')",
        "base64.decode('YWJjZGVmZ2g=')",
        "strings.quote('abcdefgh')",
        "regex.replace('abcdefgh', 'a', 'z')",
        "regex.extractAll('abcdefgh', '[a-d]')",
    ] {
        let outcome = eval_with_memory_limit(source, 1 << 20);
        assert!(
            matches!(outcome, EvalResult::Value(_)),
            "{source:?} should fit a generous budget, got {outcome:?}"
        );
        let EvalResult::Error(error) = eval_with_memory_limit(source, 8) else {
            panic!("{source:?} should exceed a tiny budget");
        };
        assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
        assert!(
            error.errors()[0]
                .message()
                .contains("evaluation memory limit exceeded"),
            "unexpected message for {source:?}: {:?}",
            error.errors()[0].message()
        );
    }
}

#[test]
fn allocation_limit_does_not_charge_expressions_that_build_nothing() {
    for source in ["1 + 2 * 3", "'abc'.contains('b')", "size('abc') == 3"] {
        let outcome = eval_with_memory_limit(source, 0);
        assert!(
            matches!(outcome, EvalResult::Value(_)),
            "{source:?} allocates no values, got {outcome:?}"
        );
    }
}

#[test]
fn allocation_limit_is_cumulative_and_leaves_cost_unchanged() {
    let env = Env::default();
    let one = "size('abcdefgh' + 'abcdefgh') > 0";
    let two = format!("{one} && {one}");
    // Large enough for one concatenation but not for two, even though the first
    // result is dropped before the second is built.
    let max = 40;
    assert_eq!(
        eval_with_memory_limit(one, max),
        EvalResult::Value(Value::Bool(true))
    );
    assert!(matches!(
        eval_with_memory_limit(&two, max),
        EvalResult::Error(_)
    ));

    let program = env.compile(one).unwrap();
    let cost = |options| program.eval_result_with_cost(&Activation::new(), options).1;
    assert_eq!(
        cost(EvalOptions::new()),
        cost(EvalOptions::new().with_max_allocated_bytes(1 << 20))
    );
}

#[test]
fn allocation_limit_is_unset_by_default_and_finite_when_hardened() {
    assert_eq!(EvalOptions::new().max_allocated_bytes(), None);
    assert!(EvalOptions::hardened().max_allocated_bytes().is_some());
}

#[test]
fn accumulating_macros_account_for_every_step() {
    // The evaluator extends the accumulator of these macros in place. Their
    // step counts are those of the expanded comprehension: the comprehension
    // node, range, initial accumulator, and result, plus one pass through the
    // loop condition and loop step per element.
    for (source, steps) in [
        // Per element: condition, `+`, accumulator, `[n]`, `n`.
        ("[1, 2].map(n, n)", 1 + 3 + 1 + 1 + 2 * 5),
        // Per element: condition, `?:`, `n > 1`, `n`, `1`, then either the
        // append (`+`, accumulator, `[n]`, `n`) or the accumulator alone.
        ("[1, 2].filter(n, n > 1)", 1 + 3 + 1 + 1 + (5 + 1) + (5 + 4)),
        // Per entry: condition, insert call, accumulator, key, value.
        ("{'a': 1}.transformMap(k, v, v)", 1 + 3 + 1 + 1 + 5),
    ] {
        let program = Env::default().compile(source).unwrap();
        let run = |max| {
            program.eval_result_with_options(
                &Activation::new(),
                EvalOptions::new().with_max_evaluation_steps(max),
            )
        };
        assert!(
            matches!(run(steps), EvalResult::Value(_)),
            "{source:?} should take {steps} steps"
        );
        assert!(
            matches!(run(steps - 1), EvalResult::Error(_)),
            "{source:?} should take no fewer than {steps} steps"
        );
    }
}

#[test]
fn nested_accumulating_macros_keep_their_accumulators_apart() {
    let eval = |source: &str| {
        Env::default()
            .compile(source)
            .unwrap()
            .eval(&Activation::new())
            .unwrap()
    };
    assert_eq!(
        eval("[[1, 2], [3]].map(xs, xs.map(x, x + 1)) == [[2, 3], [4]]"),
        Value::Bool(true)
    );
    assert_eq!(
        eval("[[1, 2], [3]].filter(xs, xs.filter(x, x > 1).size() == 1) == [[1, 2], [3]]"),
        Value::Bool(true)
    );
    assert_eq!(
        eval("{'a': [1]}.transformMap(k, v, v.map(x, k)) == {'a': ['a']}"),
        Value::Bool(true)
    );
}

#[test]
fn lists_range_length_is_bounded() {
    // cel-go rejects ranges longer than 1,000,000 elements by default.
    let env = Env::default();
    let eval = |source: &str| env.compile(source).unwrap().eval(&Activation::new());
    assert_eq!(
        eval("size(lists.range(1000000))").unwrap(),
        Value::Int(1_000_000)
    );
    assert!(eval("size(lists.range(1000001))").is_err());
}
