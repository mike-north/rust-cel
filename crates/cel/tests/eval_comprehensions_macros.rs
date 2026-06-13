//! Comprehension macros and macro-expansion behavior
//! (map/filter/exists/all, transform macros, cel.bind, cel.block, optional extension).

use cel::ast::{BinaryOp, Expr, ExprKind, UnaryOp};
use cel::{Activation, Env, MapValue, Value};

mod common;
use common::{eval, eval_error};

#[test]
fn evals_cel_spec_comprehension_macros() {
    let env = Env::default();

    // These cases mirror cel-spec macros.textproto and macros2.textproto. They
    // pin CEL's comprehension-style receiver macros before the evaluator grows
    // a canonical macro-expansion AST.
    for (source, expected) in [
        ("[1, 2, 3].exists(e, e == 2)", Value::Bool(true)),
        ("[1, 2, 3].exists(e, e > 3)", Value::Bool(false)),
        ("[1, 2, 3].all(e, e > 0)", Value::Bool(true)),
        ("[1, 2, 3].all(e, 6 / (2 - e) == 6)", Value::Bool(false)),
        ("[6, 7, 8].exists_one(foo, foo % 5 == 2)", Value::Bool(true)),
        (
            "[0, 1, 2, 3, 4].filter(x, x % 2 == 1)",
            Value::List(vec![Value::Int(1), Value::Int(3)].into()),
        ),
        (
            "[2, 4, 6].map(n, n / 2)",
            Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)].into()),
        ),
        (
            "{'John': 'smart'}.map(key, key)",
            Value::List(vec![Value::String("John".to_owned().into())].into()),
        ),
        (
            "['signer'].filter(signer, ['artifact'].all(artifact, true))",
            Value::List(vec![Value::String("signer".to_owned().into())].into()),
        ),
        (
            "[1, 2, 3].exists(i, v, i == 1 && v == 2)",
            Value::Bool(true),
        ),
        ("[1, 2, 3].all(i, v, i == 0 || v == 1)", Value::Bool(false)),
        ("[5, 7, 8].existsOne(i, v, v % 5 == i)", Value::Bool(true)),
        (
            "[2, 4, 6].transformList(i, v, v / 2 + i)",
            Value::List(vec![Value::Int(1), Value::Int(3), Value::Int(5)].into()),
        ),
        (
            "{'foo': 'bar'}.transformMap(k, v, k + v)",
            Value::Map(MapValue::from_entries(vec![(
                Value::String("foo".to_owned().into()),
                Value::String("foobar".to_owned().into()),
            )])),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    let namespaced = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::Int(42));
    activation.insert("y", Value::String("global".to_owned().into()));
    activation.insert("y.z", Value::String("global.z".to_owned().into()));
    assert_eq!(
        namespaced
            .compile("[0].exists(y, y == 0)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        namespaced
            .compile("['local'].exists(y, .y == 'global')")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        namespaced
            .compile("[{'z': 'local'}].exists(y, .y.z == 'global.z')")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );

    for source in [
        "[1, 2, 3].exists(e, e / 0 == 17)",
        "[3, 2, 1, 0].exists_one(n, 12 / n > 1)",
        "[2, 1, 0].map(n, 4 / n)",
        "[3, 2, 1, 0].filter(n, 12 / n > 4)",
        "[1, 2, 3].all(i, v, v / i != 17)",
        "{'foo': 2, 'bar': 1, 'baz': 0}.transformMap(k, v, 4 / v)",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("divide by zero"),
            "{source}: expected divide by zero, got {error:?}"
        );
    }
}

#[test]
fn parse_expands_standard_receiver_macros_to_comprehensions() {
    let env = Env::default();
    let parsed = env.parse("[1, 2].exists(x, x > 1)").unwrap();

    let ExprKind::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = &parsed.expr().kind
    else {
        panic!(
            "expected parser-owned exists macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "x");
    assert_eq!(iter_var2, &None);
    assert_eq!(accu_var, "__result__");
    // Structural equality ignores ids/spans (see `Expr` docs), so synthetic
    // comparison trees built with `Expr::synthetic` match the parsed nodes.
    assert_eq!(
        iter_range.as_ref(),
        &Expr::synthetic(ExprKind::List(vec![
            Expr::synthetic(ExprKind::Literal(Value::Int(1))),
            Expr::synthetic(ExprKind::Literal(Value::Int(2))),
        ]))
    );
    assert_eq!(
        accu_init.as_ref(),
        &Expr::synthetic(ExprKind::Literal(Value::Bool(false)))
    );
    assert_eq!(
        loop_condition.as_ref(),
        &Expr::synthetic(ExprKind::Unary {
            op: UnaryOp::Not,
            expr: Box::new(Expr::synthetic(ExprKind::Ident("__result__".to_owned()))),
        })
    );
    assert!(matches!(
        loop_step.as_ref().kind,
        ExprKind::Binary {
            op: BinaryOp::Or,
            ..
        }
    ));
    assert_eq!(
        result.as_ref(),
        &Expr::synthetic(ExprKind::Ident("__result__".to_owned()))
    );
}

#[test]
fn parse_expands_transform_map_to_map_insert_comprehension() {
    let env = Env::default();
    let parsed = env
        .parse("{'foo': 'bar'}.transformMap(k, v, k + v)")
        .unwrap();

    let ExprKind::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = &parsed.expr().kind
    else {
        panic!(
            "expected parser-owned transformMap macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "k");
    assert_eq!(iter_var2.as_deref(), Some("v"));
    assert_eq!(accu_var, "__result__");
    assert!(matches!(&iter_range.as_ref().kind, ExprKind::Map(entries) if entries.len() == 1));
    assert_eq!(
        accu_init.as_ref(),
        &Expr::synthetic(ExprKind::Map(Vec::new()))
    );
    assert_eq!(
        loop_condition.as_ref(),
        &Expr::synthetic(ExprKind::Literal(Value::Bool(true)))
    );
    let ExprKind::Call { name, args } = &loop_step.as_ref().kind else {
        panic!("expected transformMap loop step to call cel.@mapInsert");
    };
    assert_eq!(name, "cel.@mapInsert");
    let arg_kinds = args.iter().map(|a| &a.kind).collect::<Vec<_>>();
    assert!(matches!(
        arg_kinds.as_slice(),
        [
            ExprKind::Ident(accu),
            ExprKind::Ident(key),
            ExprKind::Binary {
                op: BinaryOp::Add,
                ..
            }
        ] if *accu == "__result__" && *key == "k"
    ));
    assert_eq!(
        result.as_ref(),
        &Expr::synthetic(ExprKind::Ident("__result__".to_owned()))
    );
}

#[test]
fn parse_expands_transform_map_entry_to_map_merge_comprehension() {
    let env = Env::default();
    let parsed = env
        .parse("{'foo': 'bar'}.transformMapEntry(k, v, {v: k})")
        .unwrap();

    let ExprKind::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = &parsed.expr().kind
    else {
        panic!(
            "expected parser-owned transformMapEntry macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "k");
    assert_eq!(iter_var2.as_deref(), Some("v"));
    assert_eq!(accu_var, "__result__");
    assert!(matches!(&iter_range.as_ref().kind, ExprKind::Map(entries) if entries.len() == 1));
    assert_eq!(
        accu_init.as_ref(),
        &Expr::synthetic(ExprKind::Map(Vec::new()))
    );
    assert_eq!(
        loop_condition.as_ref(),
        &Expr::synthetic(ExprKind::Literal(Value::Bool(true)))
    );
    let ExprKind::Call { name, args } = &loop_step.as_ref().kind else {
        panic!("expected transformMapEntry loop step to call cel.@mapInsert");
    };
    assert_eq!(name, "cel.@mapInsert");
    let arg_kinds = args.iter().map(|a| &a.kind).collect::<Vec<_>>();
    assert!(matches!(
        arg_kinds.as_slice(),
        [ExprKind::Ident(accu), ExprKind::Map(entries)] if *accu == "__result__" && entries.len() == 1
    ));
    assert_eq!(
        result.as_ref(),
        &Expr::synthetic(ExprKind::Ident("__result__".to_owned()))
    );
}

#[test]
fn parse_with_macros_disabled_preserves_source_level_macro_calls() {
    let env = Env::default();
    let parsed = env
        .parse_with_macros("[1, 2].exists(x, x > 1)", false)
        .unwrap();

    let ExprKind::ReceiverCall { target, name, args } = &parsed.expr().kind else {
        panic!(
            "expected raw parser shape for disabled receiver macros, got {:?}",
            parsed.expr()
        );
    };
    assert!(matches!(&target.as_ref().kind, ExprKind::List(elements) if elements.len() == 2));
    assert_eq!(name, "exists");
    assert_eq!(args.len(), 2);

    let parsed = env.parse_with_macros("has(msg.field)", false).unwrap();
    let ExprKind::Call { name, args } = &parsed.expr().kind else {
        panic!(
            "expected has() to remain a call when macros are disabled, got {:?}",
            parsed.expr()
        );
    };
    assert_eq!(name, "has");
    assert_eq!(args.len(), 1);
}

#[test]
fn evals_cel_spec_bindings_extension_macro() {
    let env = Env::default();

    // cel-spec bindings_ext.textproto defines cel.bind(var, init, body) as a
    // macro-like local binding. The bound name is lexical, so the first
    // argument is an identifier declaration rather than an expression to
    // evaluate.
    for (source, expected) in [
        ("cel.bind(t, true, t)", Value::Bool(true)),
        (
            r#"cel.bind(msg, "hello", msg + msg + msg)"#,
            Value::String("hellohellohello".to_owned().into()),
        ),
        (
            "cel.bind(t1, true, cel.bind(t2, true, t1 && t2))",
            Value::Bool(true),
        ),
        (
            "cel.bind(valid_elems, [1, 2, 3], [3, 4, 5].exists(e, e in valid_elems))",
            Value::Bool(true),
        ),
        (
            "cel.bind(valid_elems, [1, 2, 3], ![4, 5].exists(e, e in valid_elems))",
            Value::Bool(true),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    let mut activation = Activation::new();
    activation.insert("x", Value::Int(1));
    assert_eq!(
        env.compile("cel.bind(x, 0, x == 0)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );

    let namespaced = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.x", Value::Int(1));
    activation.insert("com.example.x.y", Value::Int(1));
    assert_eq!(
        namespaced
            .compile("cel.bind(x, 0, x == 0)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        namespaced
            .compile("cel.bind(x, {'y': 0}, x.y == 0)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn evals_cel_spec_block_extension_macro() {
    let env = Env::default();

    // cel-spec block_ext.textproto uses test-only macros to expose the
    // optimizer's cel.block form directly. cel.index(N) addresses the Nth
    // block slot, while cel.iterVar(D, U) supplies stable synthetic
    // comprehension variable names.
    for (source, expected) in [
        (
            "cel.block([1, cel.index(0) + 1, cel.index(1) + 1, cel.index(2) + 1], cel.index(3))",
            Value::Int(4),
        ),
        (
            "cel.block([[1, 2], size(cel.index(0)), 2 + cel.index(1), cel.index(2) + cel.index(1), cel.index(3) + 1], cel.index(4))",
            Value::Int(7),
        ),
        (
            r#"cel.block([{"a": 2}, cel.index(0)["a"], cel.index(1) * cel.index(1), cel.index(1) + cel.index(2)], cel.index(3))"#,
            Value::Int(6),
        ),
        (
            "cel.block([{true: false}, {\"a\": 1, 2: cel.index(0), 3: cel.index(0)}], 2 in cel.index(1))",
            Value::Bool(true),
        ),
        (
            r#"cel.block([{"a": true}, has(cel.index(0).a), cel.index(0)["a"]], cel.index(1) && cel.index(2))"#,
            Value::Bool(true),
        ),
        (
            "[1, 2].map(cel.iterVar(0, 0), [1, 2, 3].filter(cel.iterVar(1, 0), cel.iterVar(1, 0) == cel.iterVar(0, 0)))",
            Value::List(vec![
                Value::List(vec![Value::Int(1)].into()),
                Value::List(vec![Value::Int(2)].into()),
            ].into()),
        ),
        (
            "cel.block([[1].exists(cel.iterVar(0, 0), cel.iterVar(0, 0) > 0), size([cel.index(0)]), [2].exists(cel.iterVar(0, 0), cel.iterVar(0, 0) > 1), size([cel.index(2)])], cel.index(1) + cel.index(1) + cel.index(3) + cel.index(3))",
            Value::Int(4),
        ),
        (
            r#"cel.block(["h" + "e", cel.index(0) + "l", cel.index(1) + "l", cel.index(2) + "o", cel.index(3) + " world"], cel.index(4).matches(cel.index(3)))"#,
            Value::Bool(true),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert_eq!(
        eval(&env, "cel.block([1 / 0], true)"),
        Value::Bool(true),
        "cel.block slots are lazy and unused slots must not be evaluated"
    );
    let error = eval_error(&env, "cel.block([1 / 0], cel.index(0))");
    assert!(
        error.contains("divide by zero"),
        "used block slots should report their evaluation error, got {error:?}"
    );
}

#[test]
fn evals_cel_spec_block_extension_optional_cases() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert("opt_x", Value::Int(5));

    // cel-spec block_ext.textproto combines cel.block lazy slots with the CEL
    // optional extension. These four cases are the remaining block extension
    // conformance cases after message binding support.
    for (source, expected) in [
        (
            "cel.block([optional.none(), [?cel.index(0), ?optional.of(opt_x)], [5], [10, ?cel.index(0), cel.index(1), cel.index(1)], [10, cel.index(2), cel.index(2)]], cel.index(3) == cel.index(4))",
            Value::Bool(true),
        ),
        (
            "cel.block([optional.of(\"hello\"), {?\"hello\": cel.index(0)}, cel.index(1)[\"hello\"], cel.index(2) + cel.index(2)], cel.index(3) == \"hellohello\")",
            Value::Bool(true),
        ),
        (
            "cel.block([{\"key\": \"test\"}, optional.of(\"test\"), {?\"key\": cel.index(1)}, cel.index(2)[?\"bogus\"], cel.index(0)[?\"bogus\"], cel.index(3).or(cel.index(4)), cel.index(0)[\"key\"], cel.index(5).orValue(cel.index(6))], cel.index(7))",
            Value::String("test".to_owned().into()),
        ),
    ] {
        assert_eq!(
            env.compile(source).unwrap().eval(&activation).unwrap(),
            expected,
            "{source}"
        );
    }

    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();
    assert_eq!(
        proto3
            .compile("cel.block([optional.ofNonZeroValue(1), optional.of(4), TestAllTypes{?single_int64: cel.index(0), ?single_int32: cel.index(1)}, cel.index(2).single_int32, cel.index(2).single_int64, cel.index(3) + cel.index(4)], cel.index(5))")
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::Int(5)
    );
}
