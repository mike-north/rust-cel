//! Comprehension macros and macro-expansion behavior
//! (map/filter/exists/all, transform macros, cel.bind, cel.block, optional extension).

use cel::ast::{BinaryOp, Expr, UnaryOp};
use cel::{Activation, Env, Type, Value};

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
            Value::List(vec![Value::Int(1), Value::Int(3)]),
        ),
        (
            "[2, 4, 6].map(n, n / 2)",
            Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
        ),
        (
            "{'John': 'smart'}.map(key, key)",
            Value::List(vec![Value::String("John".to_owned())]),
        ),
        (
            "['signer'].filter(signer, ['artifact'].all(artifact, true))",
            Value::List(vec![Value::String("signer".to_owned())]),
        ),
        (
            "[1, 2, 3].exists(i, v, i == 1 && v == 2)",
            Value::Bool(true),
        ),
        ("[1, 2, 3].all(i, v, i == 0 || v == 1)", Value::Bool(false)),
        ("[5, 7, 8].existsOne(i, v, v % 5 == i)", Value::Bool(true)),
        (
            "[2, 4, 6].transformList(i, v, v / 2 + i)",
            Value::List(vec![Value::Int(1), Value::Int(3), Value::Int(5)]),
        ),
        (
            "{'foo': 'bar'}.transformMap(k, v, k + v)",
            Value::Map(vec![(
                Value::String("foo".to_owned()),
                Value::String("foobar".to_owned()),
            )]),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    let namespaced = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::Int(42));
    activation.insert("y", Value::String("global".to_owned()));
    activation.insert("y.z", Value::String("global.z".to_owned()));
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

    let Expr::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = parsed.expr()
    else {
        panic!(
            "expected parser-owned exists macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "x");
    assert_eq!(iter_var2, &None);
    assert_eq!(accu_var, "__result__");
    assert_eq!(
        iter_range.as_ref(),
        &Expr::List(vec![
            Expr::Literal(Value::Int(1)),
            Expr::Literal(Value::Int(2)),
        ])
    );
    assert_eq!(accu_init.as_ref(), &Expr::Literal(Value::Bool(false)));
    assert_eq!(
        loop_condition.as_ref(),
        &Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(Expr::Ident("__result__".to_owned())),
        }
    );
    assert!(matches!(
        loop_step.as_ref(),
        Expr::Binary {
            op: BinaryOp::Or,
            ..
        }
    ));
    assert_eq!(result.as_ref(), &Expr::Ident("__result__".to_owned()));
}

#[test]
fn parse_expands_transform_map_to_map_insert_comprehension() {
    let env = Env::default();
    let parsed = env
        .parse("{'foo': 'bar'}.transformMap(k, v, k + v)")
        .unwrap();

    let Expr::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = parsed.expr()
    else {
        panic!(
            "expected parser-owned transformMap macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "k");
    assert_eq!(iter_var2.as_deref(), Some("v"));
    assert_eq!(accu_var, "__result__");
    assert!(matches!(iter_range.as_ref(), Expr::Map(entries) if entries.len() == 1));
    assert_eq!(accu_init.as_ref(), &Expr::Map(Vec::new()));
    assert_eq!(loop_condition.as_ref(), &Expr::Literal(Value::Bool(true)));
    let Expr::Call { name, args } = loop_step.as_ref() else {
        panic!("expected transformMap loop step to call cel.@mapInsert");
    };
    assert_eq!(name, "cel.@mapInsert");
    assert!(matches!(
        args.as_slice(),
        [
            Expr::Ident(accu),
            Expr::Ident(key),
            Expr::Binary {
                op: BinaryOp::Add,
                ..
            }
        ] if accu == "__result__" && key == "k"
    ));
    assert_eq!(result.as_ref(), &Expr::Ident("__result__".to_owned()));
}

#[test]
fn parse_expands_transform_map_entry_to_map_merge_comprehension() {
    let env = Env::default();
    let parsed = env
        .parse("{'foo': 'bar'}.transformMapEntry(k, v, {v: k})")
        .unwrap();

    let Expr::Comprehension {
        iter_var,
        iter_var2,
        iter_range,
        accu_var,
        accu_init,
        loop_condition,
        loop_step,
        result,
    } = parsed.expr()
    else {
        panic!(
            "expected parser-owned transformMapEntry macro expansion, got {:?}",
            parsed.expr()
        );
    };

    assert_eq!(iter_var, "k");
    assert_eq!(iter_var2.as_deref(), Some("v"));
    assert_eq!(accu_var, "__result__");
    assert!(matches!(iter_range.as_ref(), Expr::Map(entries) if entries.len() == 1));
    assert_eq!(accu_init.as_ref(), &Expr::Map(Vec::new()));
    assert_eq!(loop_condition.as_ref(), &Expr::Literal(Value::Bool(true)));
    let Expr::Call { name, args } = loop_step.as_ref() else {
        panic!("expected transformMapEntry loop step to call cel.@mapInsert");
    };
    assert_eq!(name, "cel.@mapInsert");
    assert!(matches!(
        args.as_slice(),
        [Expr::Ident(accu), Expr::Map(entries)] if accu == "__result__" && entries.len() == 1
    ));
    assert_eq!(result.as_ref(), &Expr::Ident("__result__".to_owned()));
}

#[test]
fn parse_with_macros_disabled_preserves_source_level_macro_calls() {
    let env = Env::default();
    let parsed = env
        .parse_with_macros("[1, 2].exists(x, x > 1)", false)
        .unwrap();

    let Expr::ReceiverCall { target, name, args } = parsed.expr() else {
        panic!(
            "expected raw parser shape for disabled receiver macros, got {:?}",
            parsed.expr()
        );
    };
    assert!(matches!(target.as_ref(), Expr::List(elements) if elements.len() == 2));
    assert_eq!(name, "exists");
    assert_eq!(args.len(), 2);

    let parsed = env.parse_with_macros("has(msg.field)", false).unwrap();
    let Expr::Call { name, args } = parsed.expr() else {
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
            Value::String("hellohellohello".to_owned()),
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
                Value::List(vec![Value::Int(1)]),
                Value::List(vec![Value::Int(2)]),
            ]),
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
fn evals_cel_spec_block_extension_message_bindings() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: vec![
                ("single_int64".to_owned(), Value::Int(3)),
                ("single_int32".to_owned(), Value::Int(5)),
                (
                    "oneof_type".to_owned(),
                    Value::Object {
                        type_name: "cel.expr.conformance.proto3.NestedTestAllTypes".to_owned(),
                        fields: vec![(
                            "payload".to_owned(),
                            Value::Object {
                                type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
                                fields: vec![
                                    ("single_int32".to_owned(), Value::Int(8)),
                                    ("single_int64".to_owned(), Value::Int(10)),
                                    (
                                        "map_int32_int64".to_owned(),
                                        Value::Map(vec![
                                            (Value::Int(0), Value::Int(1)),
                                            (Value::Int(1), Value::Int(5)),
                                            (Value::Int(2), Value::Int(2)),
                                        ]),
                                    ),
                                    (
                                        "map_string_string".to_owned(),
                                        Value::Map(vec![(
                                            Value::String("key".to_owned()),
                                            Value::String("A".to_owned()),
                                        )]),
                                    ),
                                ],
                            },
                        )],
                    },
                ),
            ],
        },
    );

    // These are the descriptor-free object-binding shapes used by
    // block_ext.textproto. The evaluator must be able to select through
    // message bindings, indexed block slots, proto3 default fields, and
    // int-keyed protobuf map fields.
    for (source, expected) in [
        (
            "cel.block([msg.single_int64, cel.index(0) + cel.index(0)], cel.index(1))",
            Value::Int(6),
        ),
        (
            "cel.block([msg.oneof_type, cel.index(0).payload, cel.index(1).single_int64, cel.index(1).single_int32, cel.index(2) + cel.index(3), cel.index(4) + cel.index(2), msg.single_int64, cel.index(5) + cel.index(6), cel.index(1).oneof_type, cel.index(8).payload, cel.index(9).single_int64, cel.index(7) + cel.index(10)], cel.index(11))",
            Value::Int(31),
        ),
        (
            "cel.block([msg.oneof_type, cel.index(0).payload, cel.index(1).map_int32_int64, cel.index(2)[1], cel.index(3) + cel.index(3), cel.index(4) + cel.index(3)], cel.index(5))",
            Value::Int(15),
        ),
        (
            "cel.block([msg.single_int64, msg.single_int32, cel.index(0) > 0, cel.index(1) > 0, cel.index(0) + cel.index(1), cel.index(3) ? cel.index(4) : 0, cel.index(2) ? cel.index(5) : 0], cel.index(6))",
            Value::Int(8),
        ),
    ] {
        assert_eq!(
            env.compile(source).unwrap().eval(&activation).unwrap(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn evals_cel_spec_optional_extension_core_forms() {
    let env = Env::default();

    // The base cases come from cel-spec optionals.textproto; the optional-list
    // helper cases extend the same suite with behavior mined from the CEL
    // reference optional-library docs and tests.
    for (source, expected) in [
        ("optional.of(null).hasValue()", Value::Bool(true)),
        (
            "optional.ofNonZeroValue(null).hasValue()",
            Value::Bool(false),
        ),
        (
            "optional.none().or(optional.none()).orValue(42)",
            Value::Int(42),
        ),
        (
            "optional.of(42).optMap(y, y + 1).value()",
            Value::Int(43),
        ),
        (
            "{'key': {'subkey': 'subvalue'}}.?key.optFlatMap(k, k.?subkey).value()",
            Value::String("subvalue".to_owned()),
        ),
        (
            "{'c': {'dashed-index': 'goodbye'}}.?c.missing.or({'c': {'dashed-index': 'goodbye'}}.?c['dashed-index']).orValue('').size()",
            Value::Int(7),
        ),
        (
            "optional.ofNonZeroValue('').or(optional.of({'c': {'dashed-index': 'goodbye'}}.c['dashed-index'])).orValue('default value')",
            Value::String("goodbye".to_owned()),
        ),
        (
            "optional.of({'c': {}}).c.missing.or(optional.none()[0]).orValue('default value')",
            Value::String("default value".to_owned()),
        ),
        (
            "{'c': {'dashed-index': 'goodbye'}}.c[?'dashed-index'].orValue('default value')",
            Value::String("goodbye".to_owned()),
        ),
        (
            "{'c': {}}.c[?'missing-index'].orValue('default value')",
            Value::String("default value".to_owned()),
        ),
        (
            "[?{}.?c, ?optional.of(42), ?optional.none()]",
            Value::List(vec![Value::Int(42)]),
        ),
        (
            "{?'nested_map': optional.ofNonZeroValue({?'map': {}.?c}), 'singleton': true}",
            Value::Map(vec![(
                Value::String("singleton".to_owned()),
                Value::Bool(true),
            )]),
        ),
        ("optional.none() == optional.none()", Value::Bool(true)),
        ("optional.none() == optional.of(1)", Value::Bool(false)),
        ("optional.of(1) != optional.none()", Value::Bool(true)),
        ("optional.of(1) == optional.of(1)", Value::Bool(true)),
        ("type(optional.none()) == optional_type", Value::Bool(true)),
        ("[].first().hasValue()", Value::Bool(false)),
        (
            "['a', 'b', 'c'].first().value()",
            Value::String("a".to_owned()),
        ),
        ("[].last().hasValue()", Value::Bool(false)),
        ("[1, 2, 3].last().value()", Value::Int(3)),
        (
            "optional.unwrap([optional.none(), optional.none()])",
            Value::List(Vec::new()),
        ),
        (
            "optional.unwrap([optional.of(42), optional.none(), optional.of('a')])",
            Value::List(vec![Value::Int(42), Value::String("a".to_owned())]),
        ),
        (
            "[optional.of(42), optional.none(), optional.of('a')].unwrapOpt()",
            Value::List(vec![Value::Int(42), Value::String("a".to_owned())]),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for (source, expected) in [
        ("has({'foo': optional.none()}.foo)", true),
        ("has({'foo': optional.none()}.foo.bar)", false),
        ("has({?'foo': optional.none()}.foo)", false),
        ("has({}.?x.y)", false),
        ("has({'x': {'y': 'z'}}.?x.y)", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    // CEL's `has()` macro is a presence test and therefore checks as bool even
    // though the selected field may have a non-bool payload type.
    assert_eq!(
        env.check(env.parse("has({'foo': 1}.foo)").unwrap())
            .unwrap()
            .output_type(),
        &Type::Bool
    );

    for source in [
        "{'null_key': dyn(null)}.?null_key.invalid.hasValue()",
        "{true: dyn(0)}[?true].absent.hasValue()",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("no such key"),
            "{source}: expected no such key, got {error:?}"
        );
    }

    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    assert_eq!(
        eval(&proto2, "TestAllTypes{}.map_string_string"),
        Value::Map(Vec::new())
    );
    assert_eq!(
        eval(
            &proto2,
            "TestAllTypes{?map_string_string: optional.ofNonZeroValue({'nested': {}}[?'nested'].orValue({}))}.map_string_string",
        ),
        Value::Map(Vec::new())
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
            Value::String("test".to_owned()),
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
