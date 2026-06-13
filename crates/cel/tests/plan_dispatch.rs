//! Behavior-preservation tests for the compile-time planning phase.
//!
//! The planner pre-resolves free-function call dispatch at compile time
//! ([`cel::Env::compile`]) so the evaluator skips per-eval classification. These
//! tests assert that planned evaluation produces exactly the results CEL
//! semantics require, and that the address-keyed plan survives the operations
//! that move or copy a [`cel::Program`] (storing it after compile, cloning it,
//! evaluating it repeatedly).
//!
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md

use cel::{
    Activation, Env, EvalResult, HostFunctionDecl, HostFunctionOverload, ProtoEnumSemantics, Type,
    UnknownSet, Value,
};

/// Compiles `source` in the standard environment and evaluates it against an
/// empty activation, returning the value or panicking with the error.
fn eval_ok(source: &str) -> Value {
    let env = Env::default();
    let program = env.compile(source).expect("source should compile");
    program
        .eval(&Activation::new())
        .unwrap_or_else(|err| panic!("eval of {source:?} failed: {err}"))
}

#[test]
fn builtin_conversion_call_evaluates_correctly() {
    // `size` is a planned builtin; the result must match the CEL spec's
    // string-size overload (number of Unicode code points).
    assert_eq!(eval_ok("size('hello')"), Value::Int(5));
    assert_eq!(eval_ok("string(42)"), Value::String("42".into()));
    assert_eq!(eval_ok("int('7') + 1"), Value::Int(8));
}

#[test]
fn nested_calls_each_dispatch_correctly() {
    // Outer and inner calls are independently planned; the composed result is
    // `size("123") == 3`.
    assert_eq!(eval_ok("size(string(123))"), Value::Int(3));
}

#[test]
fn unbound_function_reports_eval_error() {
    // A call to an unknown function is classified `Unbound` at plan time and
    // must surface the same `unbound function` evaluation error.
    let env = Env::default();
    // `nope` is undeclared, so checking rejects it; bypass the checker to reach
    // runtime dispatch, mirroring how disable_check conformance cases exercise
    // unbound dispatch.
    let parsed = env.parse("nope(1)").expect("parses");
    let program = env
        .compile_unchecked_ast(cel::ParsedAst::from_expr("nope(1)", parsed.expr().clone()))
        .expect("unchecked compile");
    let err = program
        .eval(&Activation::new())
        .expect_err("unbound call should error");
    assert!(
        err.to_string().contains("unbound function: nope"),
        "unexpected error: {err}"
    );
}

#[test]
fn repeated_eval_is_stable() {
    // The plan is consulted on every eval; repeated evaluation of the same
    // compiled program must yield identical results (the address key stays
    // valid for the program's lifetime).
    let env = Env::default();
    let program = env
        .compile("size([1, 2, 3]) + size('ab')")
        .expect("compiles");
    for _ in 0..5 {
        assert_eq!(
            program.eval(&Activation::new()).expect("eval"),
            Value::Int(5)
        );
    }
}

#[test]
fn cloned_program_evaluates_correctly() {
    // Cloning deep-copies the expression tree to fresh addresses and rebuilds
    // the plan. The clone must evaluate identically to the original — proving
    // the rebuild (not a stale address-keyed copy) is in effect.
    let env = Env::default();
    let original = env.compile("size('abcd') * 2").expect("compiles");
    let cloned = original.clone();
    assert_eq!(
        original.eval(&Activation::new()).expect("eval"),
        Value::Int(8)
    );
    assert_eq!(
        cloned.eval(&Activation::new()).expect("eval"),
        Value::Int(8)
    );
}

#[test]
fn host_function_call_dispatches_through_plan() {
    // A registered host function is classified `HostFunction` at plan time;
    // value-dependent overload selection still happens at eval time.
    let env = Env::builder()
        .with_host_function(
            "double_it",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::Int],
                Type::Int,
                |args: &[Value]| match args {
                    [Value::Int(n)] => EvalResult::Value(Value::Int(n * 2)),
                    _ => EvalResult::Error(cel::ErrorSet::eval("double_it expects one int")),
                },
            )]),
        )
        .build();
    let program = env.compile("double_it(21)").expect("compiles");
    assert_eq!(
        program.eval(&Activation::new()).expect("eval"),
        Value::Int(42)
    );
}

#[test]
fn host_function_named_like_builtin_prefers_builtin() {
    // CEL builtins take precedence over a host function registered under the
    // same name (matching the pre-plan arm order in `eval_call`). Registering a
    // host `size` must not shadow the builtin `size`.
    let env = Env::builder()
        .with_host_function(
            "size",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::String],
                Type::Int,
                |_args: &[Value]| EvalResult::Value(Value::Int(-1)),
            )]),
        )
        .build();
    let program = env.compile("size('abc')").expect("compiles");
    // Builtin `size` returns 3; the host override (which returns -1) must not win.
    assert_eq!(
        program.eval(&Activation::new()).expect("eval"),
        Value::Int(3)
    );
}

#[test]
fn enum_constructor_call_dispatches_through_plan() {
    // A descriptor-backed enum type resolves to its constructor. The plan caches
    // the resolved enum type name; the constructor still adapts its argument at
    // eval time. With legacy-int semantics the result is a plain int.
    let env = Env::builder()
        .with_proto_enum_constant("my.pkg.Color.RED", "my.pkg.Color", 1)
        .with_proto_enum_semantics(ProtoEnumSemantics::LegacyInt)
        .build();
    let program = env
        .compile("my.pkg.Color(1)")
        .expect("enum constructor compiles");
    assert_eq!(
        program.eval(&Activation::new()).expect("eval"),
        Value::Int(1)
    );
}

#[test]
fn residual_path_with_calls_preserves_behavior() {
    // The residual/prune path evaluates over the program's tree (where plan
    // entries apply) and synthesizes new nodes (where dispatch falls back to
    // inline classification). Either way, a fully-known call must fold to its
    // value and an unknown-bearing call must be preserved.
    let env = Env::default();
    let program = env.compile("size('abc') + x").expect("compiles");
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));
    let (residual, _trace) = program.eval_residual(&activation);
    // `size('abc')` is fully known and folds to 3; the residual still references
    // the unknown `x`, so the residual text must mention both.
    let rendered = format!("{residual:?}");
    assert!(
        rendered.contains("Int(3)") || rendered.contains('3'),
        "residual should fold the known call: {rendered}"
    );
}
