use cel::ast::{BinaryOp, Expr, UnaryOp};
use cel::{
    Activation, AttributePattern, CancellationToken, Env, EnvBuilder, ErrorKind, EvalOptions,
    EvalResult, FunctionDecl, FunctionOverload, HostFunctionDecl, HostFunctionOverload, ParsedAst,
    ProtoEnumSemantics, ResidualExpr, Type, UnknownSet, Value,
};
use std::time::{Duration, Instant};

#[test]
fn evals_integer_uint_double_bool_null_and_strings() {
    let env = Env::default();

    assert_eq!(eval(&env, "17"), Value::Int(17));
    assert_eq!(eval(&env, "0x10u"), Value::Uint(16));
    assert_eq!(eval(&env, "-2.3e+1"), Value::Double(-23.0));
    assert_eq!(eval(&env, ".99"), Value::Double(0.99));
    assert_eq!(eval(&env, "false"), Value::Bool(false));
    assert_eq!(eval(&env, "null"), Value::Null);
    assert_eq!(eval(&env, r#""\u270c""#), Value::String("✌".to_owned()));
    assert_eq!(
        eval(&env, r#""\U0001f431""#),
        Value::String("🐱".to_owned())
    );
    assert_eq!(
        eval(&env, r#""\a\b\f\n\r\t\v\"\'\\""#),
        Value::String("\u{0007}\u{0008}\u{000c}\n\r\t\u{000b}\"'\\".to_owned())
    );
    assert_eq!(eval(&env, r#""\?\`""#), Value::String("?`".to_owned()));
}

#[test]
fn evals_bytes_lists_maps_and_bound_identifiers() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(123));

    assert_eq!(
        env.compile("x").unwrap().eval(&activation).unwrap(),
        Value::Int(123)
    );
    assert_eq!(
        env.compile("b'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(vec![0, 255])
    );
    assert_eq!(
        env.compile("br'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(br"\000\xff".to_vec())
    );
    assert_eq!(
        env.compile("bR'\\000\\xff'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bytes(br"\000\xff".to_vec())
    );
    assert_eq!(
        env.compile("[17, 'pancakes']")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::List(vec![Value::Int(17), Value::String("pancakes".to_owned())])
    );
    assert_eq!(
        env.compile(r#"{"k":"v"}"#)
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Map(vec![(
            Value::String("k".to_owned()),
            Value::String("v".to_owned())
        )])
    );
}

#[test]
fn compiles_native_parsed_ast_without_source_text() {
    let env = Env::default();
    let parsed = ParsedAst::from_expr(
        "",
        Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Ident("x".to_owned())),
            right: Box::new(Expr::Literal(Value::Int(2))),
        },
    );
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(3));

    let program = env.compile_ast(parsed).unwrap();

    assert_eq!(program.eval(&activation).unwrap(), Value::Int(5));
}

#[test]
fn checks_qualified_select_prefix_declarations() {
    let env = Env::builder()
        .with_variable(
            "a.b",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .build();

    let checked = env.check(env.parse("a.b.single_int64").unwrap()).unwrap();

    // `checked.proto` treats dotted identifiers as the longest select prefix
    // that resolves to a declaration. Once `a.b` resolves, the remaining
    // `.single_int64` is ordinary field selection on that message type.
    assert_eq!(checked.output_type(), &Type::Int);
}

#[test]
fn namespace_container_lookup_prefers_container_qualified_bindings() {
    let env = Env::builder().with_container("x").build();
    let mut activation = Activation::new();
    activation.insert("x.y", Value::Bool(true));
    activation.insert("y", Value::String("false".to_owned()));

    // cel-spec namespace.self_eval_container_lookup says `y` resolves as
    // `x.y` when the environment container is `x`, even when a global `y`
    // binding is also present.
    assert_eq!(
        env.compile("y").unwrap().eval(&activation).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn namespace_container_lookup_observes_shadowing_order() {
    let env = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::Bool(true));
    activation.insert("y", Value::String("string".to_owned()));

    // cel-spec namespace_shadowing.basic covers multi-segment containers and
    // requires the container-qualified declaration to shadow the global one.
    assert_eq!(
        env.compile("y").unwrap().eval(&activation).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn absolute_namespace_identifiers_ignore_container_lookup() {
    let env = Env::builder().with_container("com.example").build();
    let mut activation = Activation::new();
    activation.insert("com.example.y", Value::String("com.example.y".to_owned()));
    activation.insert("y", Value::String("y".to_owned()));
    activation.insert(
        "com.example.y.z",
        Value::String("com.example.y.z".to_owned()),
    );
    activation.insert("y.z", Value::String("y.z".to_owned()));

    // cel-spec namespace_shadowing.disambiguation uses `.y` to force global
    // name resolution even when the environment container has `com.example.y`.
    assert_eq!(
        env.compile(".y").unwrap().eval(&activation).unwrap(),
        Value::String("y".to_owned())
    );
    // The same absolute-root marker must carry through dotted identifiers so
    // future namespace selector fixtures can resolve `.y.z` globally.
    assert_eq!(
        env.compile(".y.z").unwrap().eval(&activation).unwrap(),
        Value::String("y.z".to_owned())
    );
}

#[test]
fn unbound_identifier_is_runtime_error() {
    let env = Env::default();
    let error = env
        .compile("missing")
        .unwrap()
        .eval(&Activation::new())
        .unwrap_err();

    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(error.errors()[0].message().contains("undeclared reference"));
}

#[test]
fn evals_parentheses_unary_logic_and_conditionals() {
    let env = Env::default();

    assert_eq!(eval(&env, "((((7))))"), Value::Int(7));
    assert_eq!(
        eval(&env, "--------------------------------19"),
        Value::Int(19)
    );
    assert_eq!(eval(&env, "!!!!!!!!!!!!!!!!true"), Value::Bool(true));
    assert_eq!(eval(&env, "true ? 1 : 2"), Value::Int(1));
    assert_eq!(
        eval(&env, "false ? 'foo' : 'bar'"),
        Value::String("bar".to_owned())
    );
    assert_eq!(eval(&env, "false && missing"), Value::Bool(false));
    assert_eq!(eval(&env, "missing || true"), Value::Bool(true));
    assert_eq!(
        eval(&env, "(2 / 0 > 3 ? false : true) && false"),
        Value::Bool(false)
    );
    assert_eq!(
        eval(&env, "(2 / 0 > 3 ? false : true) || true"),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, "(1 / 0 != 0) && false"), Value::Bool(false));
    assert_eq!(eval(&env, "true || (1 / 0 != 0)"), Value::Bool(true));
}

#[test]
fn equality_with_error_operands_reports_no_matching_overload() {
    let env = Env::default();

    for source in [
        "1 / 0 != 0",
        "1 / 0 == 0",
        "0 != 1 / 0",
        "0 == 1 / 0",
        "true && 1 / 0 != 0",
        "true && 0 != 1 / 0",
        "1 / 0 != 0 && true",
        "false || 1 / 0 != 0",
        "false || 0 == 1 / 0",
        "1 / 0 != 0 || false",
    ] {
        let error = env
            .compile(source)
            .unwrap()
            .eval(&Activation::new())
            .unwrap_err();
        assert!(
            error.errors()[0].message().contains("no matching overload"),
            "{source} should report CEL overload failure, got {:?}",
            error.errors()
        );
    }
}

#[test]
fn eval_result_reports_and_combines_unknown_bindings() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));
    activation.insert_unknown("y", UnknownSet::new(vec![2]));

    assert_eq!(
        env.compile("x").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![1]))
    );
    assert_eq!(
        env.compile("x + y").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![1, 2]))
    );
    assert_eq!(
        env.compile("x == y").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![1, 2]))
    );
}

#[test]
fn eval_result_reports_attribute_pattern_unknowns_for_selects_and_indexes() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(vec![(
            Value::String("auth".to_owned()),
            Value::Map(vec![(
                Value::String("claims".to_owned()),
                Value::Map(vec![
                    (
                        Value::String("email".to_owned()),
                        Value::String("alice@example.com".to_owned()),
                    ),
                    (
                        Value::String("roles".to_owned()),
                        Value::List(vec![Value::String("admin".to_owned())]),
                    ),
                ]),
            )]),
        )]),
    );

    // cel-go and cel-java model partial activation with attribute patterns:
    // an unknown pattern that overlaps the selected attribute produces an
    // unknown result even when a concrete activation binding is present.
    activation.insert_unknown_attribute(
        AttributePattern::new("request")
            .qual_string("auth")
            .qual_string("claims")
            .qual_string("email"),
        UnknownSet::new(vec![7]),
    );
    assert_eq!(
        env.compile("request.auth.claims.email == 'alice@example.com'")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![7]))
    );

    activation.insert_unknown_attribute(
        AttributePattern::new("request")
            .qual_string("auth")
            .qual_string("claims")
            .qual_string("roles")
            .wildcard(),
        UnknownSet::new(vec![9]),
    );
    assert_eq!(
        env.compile("request.auth.claims.roles[0] == 'admin'")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![9]))
    );
}

#[test]
fn attribute_pattern_unknowns_respect_comprehension_local_shadowing() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(1));
    activation.insert_unknown_attribute(AttributePattern::new("x"), UnknownSet::new(vec![1]));

    assert_eq!(
        env.compile("x + 1").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![1]))
    );
    assert_eq!(
        env.compile("[2].map(x, x + 1)")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Value(Value::List(vec![Value::Int(3)]))
    );
}

#[test]
fn attribute_pattern_unknowns_do_not_match_sibling_paths() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(vec![(
            Value::String("auth".to_owned()),
            Value::Map(vec![
                (
                    Value::String("claims".to_owned()),
                    Value::String("hidden".to_owned()),
                ),
                (
                    Value::String("principal".to_owned()),
                    Value::String("alice".to_owned()),
                ),
            ]),
        )]),
    );

    // Attribute patterns use overlap semantics, but non-overlapping siblings
    // must still evaluate from the concrete activation value.
    activation.insert_unknown_attribute(
        AttributePattern::new("request")
            .qual_string("auth")
            .qual_string("claims"),
        UnknownSet::new(vec![3]),
    );
    assert_eq!(
        env.compile("request.auth.principal")
            .unwrap()
            .eval(&activation),
        Ok(Value::String("alice".to_owned()))
    );
    assert_eq!(
        env.compile("has(request.auth.principal)")
            .unwrap()
            .eval(&activation),
        Ok(Value::Bool(true))
    );
}

#[test]
fn attribute_pattern_unknowns_do_not_poison_sibling_indexes() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "a",
        Value::Map(vec![
            (Value::Int(0), Value::Bool(false)),
            (Value::Int(1), Value::Bool(true)),
        ]),
    );
    activation.insert_unknown_attribute(
        AttributePattern::new("a").qual_int(0),
        UnknownSet::new(vec![2]),
    );

    assert_eq!(
        env.compile("a[0]").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![2]))
    );
    assert_eq!(
        env.compile("a[1]").unwrap().eval(&activation),
        Ok(Value::Bool(true))
    );
}

#[test]
fn attribute_pattern_unknowns_support_qualified_variable_roots() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(vec![(
            Value::String("auth".to_owned()),
            Value::Map(vec![(
                Value::String("claims".to_owned()),
                Value::Map(vec![
                    (
                        Value::String("email".to_owned()),
                        Value::String("alice@example.com".to_owned()),
                    ),
                    (
                        Value::String("phone".to_owned()),
                        Value::String("+15551234567".to_owned()),
                    ),
                ]),
            )]),
        )]),
    );

    // CEL reference APIs accept dotted attribute roots for qualified variables,
    // then treat later selects/indexes as qualifiers on that root.
    activation.insert_unknown_attribute(
        AttributePattern::new("request.auth.claims").qual_string("email"),
        UnknownSet::new(vec![11]),
    );
    assert_eq!(
        env.compile("request.auth.claims.email")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![11]))
    );
    assert_eq!(
        env.compile("request.auth.claims.phone")
            .unwrap()
            .eval(&activation),
        Ok(Value::String("+15551234567".to_owned()))
    );

    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(vec![(
            Value::String("auth".to_owned()),
            Value::Map(vec![(
                Value::String("claims".to_owned()),
                Value::Map(vec![(
                    Value::String("email".to_owned()),
                    Value::String("alice@example.com".to_owned()),
                )]),
            )]),
        )]),
    );
    activation.insert_unknown_attribute(
        AttributePattern::new("request.auth.claims.email"),
        UnknownSet::new(vec![12]),
    );
    assert_eq!(
        env.compile("request.auth.claims.email")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![12]))
    );
}

#[test]
fn attribute_pattern_unknowns_resolve_dynamic_index_qualifiers() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "a",
        Value::Map(vec![
            (Value::Int(0), Value::Bool(false)),
            (Value::Int(1), Value::Bool(true)),
        ]),
    );
    activation.insert("idx", Value::Int(0));
    activation.insert_unknown_attribute(
        AttributePattern::new("a").qual_int(0),
        UnknownSet::new(vec![21]),
    );

    // CEL reference implementations resolve dynamic attribute qualifiers
    // before matching unknown patterns, so a[idx] overlaps a[0] when idx is 0.
    assert_eq!(
        env.compile("a[idx]").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![21]))
    );

    let mut activation = activation.clone();
    activation.insert("idx", Value::Int(1));
    assert_eq!(
        env.compile("a[idx]").unwrap().eval(&activation),
        Ok(Value::Bool(true))
    );

    let mut activation = Activation::new();
    activation.insert("a", Value::Map(vec![(Value::Int(0), Value::Bool(false))]));
    activation.insert_unknown_attribute(
        AttributePattern::new("a").qual_int(0),
        UnknownSet::new(vec![22]),
    );
    assert_eq!(
        env.compile("a[dyn(0u)]").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![22]))
    );
}

#[test]
fn descriptor_backed_attribute_path_unknown_propagates_through_field_select() {
    // A descriptor-backed message binding uses Value::Object (the CEL object
    // value backed by a registered message descriptor). Attribute patterns
    // must match field-select paths on Object values the same way they match
    // field-select paths on plain Map values. This test verifies that an
    // AttributePattern on `msg.status` causes `msg.status == "ok"` to return
    // EvalResult::Unknown rather than evaluating against the concrete binding.
    let env = Env::builder()
        .with_variable("msg", Type::Message("example.Status".to_owned()))
        .with_message_type_fields(
            "example.Status",
            [("status".to_owned(), Type::String)].into(),
        )
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "example.Status".to_owned(),
            fields: vec![("status".to_owned(), Value::String("ok".to_owned()))],
        },
    );

    // Without the pattern the concrete value is returned.
    assert_eq!(
        env.compile("msg.status == 'ok'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );

    // Inserting an unknown pattern on msg.status shadows the concrete value.
    activation.insert_unknown_attribute(
        AttributePattern::new("msg").qual_string("status"),
        UnknownSet::new(vec![42]),
    );
    assert_eq!(
        env.compile("msg.status == 'ok'")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![42]))
    );
}

#[test]
fn descriptor_backed_attribute_path_unknown_propagates_through_nested_select() {
    // A two-level select chain on a descriptor-backed message — `msg.nested.value` —
    // must propagate the unknown when the pattern covers the inner field. This
    // mirrors the multi-hop Map case already tested in
    // `eval_result_reports_attribute_pattern_unknowns_for_selects_and_indexes`.
    let env = Env::builder()
        .with_variable("msg", Type::Message("example.Outer".to_owned()))
        .with_message_type_fields(
            "example.Outer",
            [(
                "nested".to_owned(),
                Type::Message("example.Inner".to_owned()),
            )]
            .into(),
        )
        .with_message_type_fields("example.Inner", [("value".to_owned(), Type::String)].into())
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "example.Outer".to_owned(),
            fields: vec![(
                "nested".to_owned(),
                Value::Object {
                    type_name: "example.Inner".to_owned(),
                    fields: vec![("value".to_owned(), Value::String("hello".to_owned()))],
                },
            )],
        },
    );

    // Without the pattern the nested concrete value is accessible.
    assert_eq!(
        env.compile("msg.nested.value == 'hello'")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );

    // Pattern on the two-hop path causes the full select chain to be unknown.
    activation.insert_unknown_attribute(
        AttributePattern::new("msg")
            .qual_string("nested")
            .qual_string("value"),
        UnknownSet::new(vec![77]),
    );
    assert_eq!(
        env.compile("msg.nested.value == 'hello'")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![77]))
    );
}

#[test]
fn logical_operators_follow_cel_unknown_precedence_rules() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));
    activation.insert_unknown("y", UnknownSet::new(vec![2]));

    for source in ["false && x", "x && false"] {
        assert_eq!(
            env.compile(source).unwrap().eval_result(&activation),
            EvalResult::Value(Value::Bool(false)),
            "{source} should be determined by false"
        );
    }
    for source in ["true || x", "x || true"] {
        assert_eq!(
            env.compile(source).unwrap().eval_result(&activation),
            EvalResult::Value(Value::Bool(true)),
            "{source} should be determined by true"
        );
    }
    for source in ["x && true", "false || x"] {
        assert_eq!(
            env.compile(source).unwrap().eval_result(&activation),
            EvalResult::Unknown(UnknownSet::new(vec![1])),
            "{source} should preserve the unknown input"
        );
    }
    for source in ["x && y", "x || y"] {
        assert_eq!(
            env.compile(source).unwrap().eval_result(&activation),
            EvalResult::Unknown(UnknownSet::new(vec![1, 2])),
            "{source} should combine unknown inputs"
        );
    }
}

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
        EvalResult::Value(Value::List(vec![
            Value::Int(2),
            Value::Int(4),
            Value::Int(6)
        ]))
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
        Value::List(vec![
            Value::List(vec![Value::Int(4), Value::Int(5)]),
            Value::List(vec![Value::Int(5), Value::Int(6)]),
        ]),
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

#[test]
fn unknowns_have_logical_precedence_over_errors_only_when_cel_allows_short_circuiting() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));

    for source in ["1 / 0 && x", "x && 1 / 0", "1 / 0 || x", "x || 1 / 0"] {
        assert_eq!(
            env.compile(source).unwrap().eval_result(&activation),
            EvalResult::Unknown(UnknownSet::new(vec![1])),
            "{source} should prefer unknown over a logical error"
        );
    }
    let error = env.compile("x + 1 / 0").unwrap().eval_result(&activation);
    assert!(
        matches!(error, EvalResult::Error(_)),
        "ordinary operators should preserve the concrete error, got {error:?}"
    );
}

#[test]
fn unknown_sets_are_normalized_on_construction() {
    assert_eq!(UnknownSet::new(vec![2, 1, 2]).expr_ids(), &[1, 2]);
    assert_eq!(UnknownSet::new(vec![2, 1]), UnknownSet::new(vec![1, 2]));
}

#[test]
fn unknown_receiver_calls_still_validate_method_and_argument_shape() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));

    let unbound_method = env
        .compile("x.noSuch('a')")
        .unwrap()
        .eval_result(&activation);
    assert!(
        matches!(unbound_method, EvalResult::Error(_)),
        "unknown receiver should not hide unbound method errors, got {unbound_method:?}"
    );

    let wrong_arg_type = env
        .compile("x.matches(1)")
        .unwrap()
        .eval_result(&activation);
    assert!(
        matches!(wrong_arg_type, EvalResult::Error(_)),
        "unknown receiver should not hide concrete argument type errors, got {wrong_arg_type:?}"
    );

    assert_eq!(
        env.compile("x.matches('a')")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![1]))
    );
}

#[test]
fn field_select_on_unknown_variable_propagates_unknown() {
    // Regression gate: selecting a field from a variable marked unknown must
    // propagate the Unknown result rather than producing an error.  This covers
    // the attribute-path unknown-propagation requirement: when an activation
    // marks a root identifier as unknown, every field-select path rooted at
    // that identifier should resolve to Unknown with the same stable expr-id set.
    let env = Env::default();
    let mut activation = Activation::new();
    // Stable expr-id chosen to be distinct from other tests so any cross-test
    // contamination would be obvious.
    activation.insert_unknown("msg", UnknownSet::new(vec![5]));

    // Single-level select: msg.field_name
    assert_eq!(
        env.compile("msg.field_name")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![5])),
        "single-level select on unknown variable must propagate Unknown"
    );

    // Two-level nested select: msg.a.b
    assert_eq!(
        env.compile("msg.a.b").unwrap().eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![5])),
        "nested select chain on unknown variable must propagate Unknown"
    );

    // Unknown propagates through boolean comparison
    assert_eq!(
        env.compile("msg.field_name == 42")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![5])),
        "comparison against unknown field select must propagate Unknown"
    );
}

#[test]
fn evals_integer_math_and_division_errors() {
    let env = Env::default();

    assert_eq!(eval(&env, "3 - 3 + 3"), Value::Int(3));
    assert_eq!(eval(&env, "4 * 4 / 4"), Value::Int(4));
    assert_eq!(eval(&env, "47 % 5"), Value::Int(2));
    assert_eq!(
        eval(&env, "5 * (15 + 25) == 5 * 15 + 5 * 25"),
        Value::Bool(true)
    );
    assert!(env
        .compile("15 / 0")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("9223372036854775807 + 1")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("-9223372036854775808 % -1")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
}

#[test]
fn evals_floating_point_math_from_cel_spec() {
    let env = Env::default();

    // These cases mirror cel-spec's fp_math.textproto section and pin the
    // IEEE-754 edges that are easy to regress when broadening numeric support.
    for (source, expected) in [
        ("4.25 + 15.25", 19.5),
        ("17.75 + (-7.75)", 10.0),
        ("-4.125 + (-2.125)", -6.25),
        ("42.0 - 12.0", 30.0),
        ("42.875 - (-22.0)", 64.875),
        ("-4.875 - (-0.125)", -4.75),
        ("42.5 * 0.2", 8.5),
        ("40.75 * (-2.25)", -91.6875),
        ("-3.0 * (-2.5)", 7.5),
        ("0.0625 / 0.002", 31.25),
        ("-2.0 / 2.0", -1.0),
        ("-8.875 / (-0.0625)", 142.0),
        ("-(4.5)", -4.5),
        ("-(-1.25)", 1.25),
        ("15.75 / 0.0", f64::INFINITY),
        ("15.36 * 0.0", 0.0),
        ("0.0 + 1.75", 1.75),
        ("2.5 + 0.0", 2.5),
        ("1.0 * 45.25", 45.25),
        ("-25.25 * 1.0", -25.25),
        ("2.0 * 8.988466e+307", f64::INFINITY),
        ("2.0 * -8.988466e+307", f64::NEG_INFINITY),
        ("1e-324 / 2.0", 0.0),
    ] {
        assert_eq!(eval(&env, source), Value::Double(expected), "{source}");
    }

    assert_eq!(eval(&env, "7.5 + 1.5 == 1.5 + 7.5"), Value::Bool(true));
    assert_eq!(
        eval(&env, "5.625 + (15.75 + 2.0) == (5.625 + 15.75) + 2.0"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "1.5 * 25.875 == 25.875 * 1.5"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "1.5 * (23.625 * 0.75) == (1.5 * 23.625) * 0.75"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "5.75 * (1.5 + 2.5) == 5.75 * 1.5 + 5.75 * 2.5"),
        Value::Bool(true)
    );

    assert_double_bits(&env, "-(0.0)", -0.0);
    // Modulo is rejected at check time when both operands are statically
    // doubles; the runtime no-overload path is exercised by upstream
    // disable_check cases.
    let error = env.compile("47.5 % 5.5").unwrap_err();
    assert!(
        error.errors().iter().any(|error| error
            .message()
            .contains("found no matching overload for '_%_' applied to '(double, double)'")),
        "unexpected error set for 47.5 % 5.5: {:?}",
        error.errors()
    );
}

#[test]
fn conversion_errors_reject_out_of_range_doubles() {
    let env = Env::default();

    for source in [
        "int(1e99)",
        "int(9223372036854775807.0)",
        "int(-9223372036854775808.0)",
        "int(18446744073709551615.0)",
        "uint(1e99)",
        "uint(-1)",
        "uint(-1.0)",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("range"),
            "{source}: expected range error, got {error}"
        );
    }
}

#[test]
fn evals_numeric_conversions_from_cel_spec() {
    let env = Env::default();

    for (source, expected) in [
        ("int(1)", Value::Int(1)),
        ("uint(1u)", Value::Uint(1)),
        ("int(42u)", Value::Int(42)),
        ("int(0u)", Value::Int(0)),
        ("int(9223372036854775807u)", Value::Int(9223372036854775807)),
        ("int(-123.456)", Value::Int(-123)),
        ("int(1.9)", Value::Int(1)),
        ("int(-7.9)", Value::Int(-7)),
        ("int(11.5)", Value::Int(11)),
        ("int(-3.5)", Value::Int(-3)),
        (
            "int(double(36028797018963968))",
            Value::Int(36028797018963968),
        ),
        (
            "int(double(36028797018963969))",
            Value::Int(36028797018963968),
        ),
        ("int('987')", Value::Int(987)),
        ("uint(1729)", Value::Uint(1729)),
        (
            "uint(9223372036854775807)",
            Value::Uint(9223372036854775807),
        ),
        ("uint(3.14159265)", Value::Uint(3)),
        ("uint(1.9)", Value::Uint(1)),
        ("uint(25.5)", Value::Uint(25)),
        (
            "uint(double(36028797018963968u))",
            Value::Uint(36028797018963968),
        ),
        (
            "uint(double(36028797018963969u))",
            Value::Uint(36028797018963968),
        ),
        ("uint('300')", Value::Uint(300)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_primitive_conversions_from_cel_spec() {
    let env = Env::default();

    for (source, expected) in [
        ("bool(true)", Value::Bool(true)),
        ("bool('1')", Value::Bool(true)),
        ("bool('t')", Value::Bool(true)),
        ("bool('true')", Value::Bool(true)),
        ("bool('TRUE')", Value::Bool(true)),
        ("bool('True')", Value::Bool(true)),
        ("bool('0')", Value::Bool(false)),
        ("bool('f')", Value::Bool(false)),
        ("bool('false')", Value::Bool(false)),
        ("bool('FALSE')", Value::Bool(false)),
        ("bool('False')", Value::Bool(false)),
        ("bytes('')", Value::Bytes(Vec::new())),
        ("bytes('abc')", Value::Bytes(b"abc".to_vec())),
        ("bytes('ÿ')", Value::Bytes(vec![0xc3, 0xbf])),
        ("bytes('\\377') == b'\\377'", Value::Bool(false)),
        ("bytes(b'abc')", Value::Bytes(b"abc".to_vec())),
        ("double(0)", Value::Double(0.0)),
        ("double(1000000000000)", Value::Double(1e12)),
        ("double(-1000000000000000)", Value::Double(-1e15)),
        (
            "double(-9007199254740992)",
            Value::Double(-9.007199254740992e15),
        ),
        (
            "double(9007199254740992)",
            Value::Double(9.007199254740992e15),
        ),
        (
            "double(9223372036854775807)",
            Value::Double(9.223_372_036_854_776e18),
        ),
        ("double(0u)", Value::Double(0.0)),
        ("double(123u)", Value::Double(123.0)),
        (
            "double(9007199254740992u)",
            Value::Double(9.007199254740992e15),
        ),
        (
            "double(18446744073709551615u)",
            Value::Double(1.844_674_407_370_955_2e19),
        ),
        ("double('0')", Value::Double(0.0)),
        ("double('0.0')", Value::Double(0.0)),
        ("double('123')", Value::Double(123.0)),
        ("double('123.456')", Value::Double(123.456)),
        ("double('-987.654')", Value::Double(-987.654)),
        ("double('6.02214e23')", Value::Double(6.02214e23)),
        ("double('1.38e-23')", Value::Double(1.38e-23)),
        ("double('-84.32e7')", Value::Double(-8.432e8)),
        ("double('-5.43e-21')", Value::Double(-5.43e-21)),
        ("double(5.5)", Value::Double(5.5)),
        ("string(123)", Value::String("123".to_owned())),
        ("string(-456)", Value::String("-456".to_owned())),
        ("string(9876u)", Value::String("9876".to_owned())),
        ("string(123.456)", Value::String("123.456".to_owned())),
        ("string(-4.5e-3)", Value::String("-0.0045".to_owned())),
        ("string(true)", Value::String("true".to_owned())),
        ("string(false)", Value::String("false".to_owned())),
        ("string(b'abc')", Value::String("abc".to_owned())),
        ("string(b'\\303\\277')", Value::String("ÿ".to_owned())),
        ("string('hello')", Value::String("hello".to_owned())),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert_double_bits(&env, "double('-0.0')", -0.0);

    for source in ["bool('TrUe')", "bool('FaLsE')"] {
        assert!(
            eval_error(&env, source).contains("Type conversion error"),
            "{source}"
        );
    }
    assert!(eval_error(&env, "string(b'\\000\\xff')").contains("invalid UTF-8"));
}

#[test]
fn evals_cel_spec_base64_encoder_extension() {
    let env = Env::default();

    // These cases mirror encoders_ext.textproto and cover the extension's
    // qualified-function form rather than receiver-method dispatch.
    for (source, expected) in [
        (
            "base64.encode(b'hello')",
            Value::String("aGVsbG8=".to_owned()),
        ),
        ("base64.decode('aGVsbG8=')", Value::Bytes(b"hello".to_vec())),
        ("base64.decode('aGVsbG8')", Value::Bytes(b"hello".to_vec())),
        (
            "base64.decode(base64.encode(b'Hello World!'))",
            Value::Bytes(b"Hello World!".to_vec()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_cel_spec_type_reflection_conversions() {
    let env = Env::default();

    // These cases mirror the conversions/type section and assert CEL's
    // monomorphic runtime type values for lists and maps.
    for (source, expected) in [
        ("type(true)", Value::Type("bool".to_owned())),
        ("bool", Value::Type("bool".to_owned())),
        ("type(0)", Value::Type("int".to_owned())),
        ("int", Value::Type("int".to_owned())),
        ("type(type(7))", Value::Type("type".to_owned())),
        ("type", Value::Type("type".to_owned())),
        ("type(64u)", Value::Type("uint".to_owned())),
        ("uint", Value::Type("uint".to_owned())),
        ("type(3.14)", Value::Type("double".to_owned())),
        ("double", Value::Type("double".to_owned())),
        ("type(null)", Value::Type("null_type".to_owned())),
        ("null_type", Value::Type("null_type".to_owned())),
        ("type('foo')", Value::Type("string".to_owned())),
        ("string", Value::Type("string".to_owned())),
        ("type(b'\\xff')", Value::Type("bytes".to_owned())),
        ("bytes", Value::Type("bytes".to_owned())),
        ("type([1, 2, 3])", Value::Type("list".to_owned())),
        ("list", Value::Type("list".to_owned())),
        ("type({4: 16})", Value::Type("map".to_owned())),
        ("map", Value::Type("map".to_owned())),
        ("type(dyn([1, 'one']))", Value::Type("list".to_owned())),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "type(true) == type(false)",
        "type([1, 2, 3]) == type(['one', 'two', 'three'])",
        "type({'one': 1}) == type({1: 'one'})",
        "type(0.0) != type(0)",
        "type(type(7)) == type(type(7u))",
        "type(int) == type",
        "type(type) == type",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }

    for source in ["type(7) == type(7u)", "type(0.0) != type(-0.0)"] {
        assert_eq!(eval(&env, source), Value::Bool(false), "{source}");
    }

    // checked.proto represents CEL type values as `type<T>`, so the native
    // checker should preserve the target type instead of collapsing
    // `type(...)` calls to dyn.
    assert_eq!(
        env.check(env.parse("type(1)").unwrap())
            .unwrap()
            .output_type(),
        &Type::Type(Box::new(Type::Int))
    );
    assert_eq!(
        env.check(env.parse("type([1])").unwrap())
            .unwrap()
            .output_type(),
        &Type::Type(Box::new(Type::List(Box::new(Type::Int))))
    );
    // CEL type denotations evaluate as type values, and checked.proto carries
    // their denoted target type in the `type<T>` wrapper.
    for (source, expected) in [
        ("int", Type::Type(Box::new(Type::Int))),
        ("string", Type::Type(Box::new(Type::String))),
        (
            "list",
            Type::Type(Box::new(Type::List(Box::new(Type::Dyn)))),
        ),
        (
            "map",
            Type::Type(Box::new(Type::Map(
                Box::new(Type::Dyn),
                Box::new(Type::Dyn),
            ))),
        ),
        (
            "google.protobuf.Timestamp",
            Type::Type(Box::new(Type::WellKnown("timestamp".to_owned()))),
        ),
    ] {
        assert_eq!(
            env.check(env.parse(source).unwrap()).unwrap().output_type(),
            &expected,
            "{source}"
        );
    }
    let shadowed_int = Env::builder().with_variable("int", Type::String).build();
    assert_eq!(
        shadowed_int
            .check(shadowed_int.parse("int").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );

    assert!(eval_error(&env, "dyn").contains("unknown variable"));
}

#[test]
fn checks_cel_spec_type_deduction_literals_and_initializers() {
    let env = Env::default();
    let checked_type = |env: &Env, source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // cel-spec type_deduction.constant_literals defines the primitive and null
    // result types that the checker must report for source literals.
    for (source, expected) in [
        ("true", Type::Bool),
        ("42", Type::Int),
        ("42u", Type::Uint),
        ("0.1", Type::Double),
        (r#""test""#, Type::String),
        (r#"b"test""#, Type::Bytes),
        ("null", Type::Null),
    ] {
        assert_eq!(checked_type(&env, source), expected, "{source}");
    }

    // cel-spec type_deduction.complex_initializers covers homogeneous list
    // and map aggregate types plus descriptor-free protobuf message literals.
    assert_eq!(checked_type(&env, "[1]"), Type::List(Box::new(Type::Int)));
    assert_eq!(
        checked_type(&env, "{'abc': 123}"),
        Type::Map(Box::new(Type::String), Box::new(Type::Int))
    );
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();
    assert_eq!(
        checked_type(&proto3, "TestAllTypes{single_int64: 1}"),
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned())
    );
    let imported_proto3 = Env::builder()
        .with_type_import("cel.expr.conformance.proto3.TestAllTypes")
        .build();
    assert_eq!(
        checked_type(
            &imported_proto3,
            "TestAllTypes{single_int64: 1}.single_int64"
        ),
        Type::Int
    );

    // These first field/index/function cases use stable TestAllTypes fields
    // and standard string receiver typing, so they can be checked before the
    // full declaration and overload registry exists.
    for (source, expected) in [
        ("TestAllTypes{single_int64: 1}.single_int64", Type::Int),
        (
            "TestAllTypes{}.repeated_int64",
            Type::List(Box::new(Type::Int)),
        ),
        (
            "TestAllTypes{}.map_bool_int64",
            Type::Map(Box::new(Type::Bool), Box::new(Type::Int)),
        ),
        ("TestAllTypes{}.standalone_enum", Type::Int),
        (
            "TestAllTypes{}.repeated_nested_enum",
            Type::List(Box::new(Type::Int)),
        ),
        (
            "TestAllTypes{}.map_int32_enum",
            Type::Map(Box::new(Type::Int), Box::new(Type::Int)),
        ),
    ] {
        assert_eq!(checked_type(&proto3, source), expected, "{source}");
    }
    assert_eq!(checked_type(&env, "['foo'][0]"), Type::String);
    assert_eq!(checked_type(&env, "{'abc': 123}['abc']"), Type::Int);
    let bool_error = env.check(env.parse("bool(1)").unwrap()).unwrap_err();
    assert!(
        bool_error.errors()[0]
            .message()
            .contains("found no matching overload for 'bool' applied to '(int)'"),
        "unexpected check error for bool(1): {:?}",
        bool_error.errors()
    );
    assert_eq!(checked_type(&env, "bool(dyn(1))"), Type::Bool);
    for (source, expected) in [
        (
            "bytes(1)",
            "found no matching overload for 'bytes' applied to '(int)'",
        ),
        (
            "double(true)",
            "found no matching overload for 'double' applied to '(bool)'",
        ),
        (
            "duration(1)",
            "found no matching overload for 'duration' applied to '(int)'",
        ),
        (
            "int(true)",
            "found no matching overload for 'int' applied to '(bool)'",
        ),
        (
            "timestamp(true)",
            "found no matching overload for 'timestamp' applied to '(bool)'",
        ),
        (
            "uint(true)",
            "found no matching overload for 'uint' applied to '(bool)'",
        ),
        (
            "string([1])",
            "found no matching overload for 'string' applied to '(list<int>)'",
        ),
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0].message().contains(expected),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    for (source, expected) in [
        ("bytes(dyn(1))", Type::Bytes),
        ("double(dyn(true))", Type::Double),
        ("duration(dyn(1))", Type::WellKnown("duration".to_owned())),
        ("int(dyn(true))", Type::Int),
        (
            "timestamp(dyn(true))",
            Type::WellKnown("timestamp".to_owned()),
        ),
        ("uint(dyn(true))", Type::Uint),
        ("string(dyn([1]))", Type::String),
    ] {
        assert_eq!(checked_type(&env, source), expected, "{source}");
    }
    assert_eq!(
        checked_type(&env, "('foo' + 'bar').startsWith('foo')"),
        Type::Bool
    );
    for (source, expected) in [
        (
            "1 + true",
            "found no matching overload for '_+_' applied to '(int, bool)'",
        ),
        (
            "1 - 'x'",
            "found no matching overload for '_-_' applied to '(int, string)'",
        ),
        (
            "[0] < [1]",
            "found no matching overload for '_<_' applied to '(list<int>, list<int>)'",
        ),
        (
            "1 <= 'x'",
            "found no matching overload for '_<=_' applied to '(int, string)'",
        ),
        (
            "true > 1",
            "found no matching overload for '_>_' applied to '(bool, int)'",
        ),
        (
            "null >= null",
            "found no matching overload for '_>=_' applied to '(null_type, null_type)'",
        ),
        (
            "1 && true",
            "found no matching overload for '_&&_' applied to '(int, bool)'",
        ),
        (
            "'x' || false",
            "found no matching overload for '_||_' applied to '(string, bool)'",
        ),
        (
            "1.0 && 2.0",
            "found no matching overload for '_&&_' applied to '(double, double)'",
        ),
        (
            "null || true",
            "found no matching overload for '_||_' applied to '(null_type, bool)'",
        ),
        (
            "!1",
            "found no matching overload for '!_' applied to '(int)'",
        ),
        (
            "1.0 % 2.0",
            "found no matching overload for '_%_' applied to '(double, double)'",
        ),
        (
            "1 % 'x'",
            "found no matching overload for '_%_' applied to '(int, string)'",
        ),
        (
            "-(42u)",
            "found no matching overload for '-_' applied to '(uint)'",
        ),
        (
            "-false",
            "found no matching overload for '-_' applied to '(bool)'",
        ),
        (
            "-'x'",
            "found no matching overload for '-_' applied to '(string)'",
        ),
        (
            "1.getDate()",
            "found no matching overload for 'getDate' applied to '(int)'",
        ),
        (
            "'abc'.getFullYear()",
            "found no matching overload for 'getFullYear' applied to '(string)'",
        ),
        (
            "duration('1s').getDate()",
            "found no matching overload for 'getDate' applied to '(duration)'",
        ),
        (
            "timestamp('2024-01-01T00:00:00Z').getHours(1)",
            "found no matching overload for 'getHours' applied to '(timestamp, int)'",
        ),
        (
            "duration('1s').getHours('America/Los_Angeles')",
            "found no matching overload for 'getHours' applied to '(duration, string)'",
        ),
        (
            "1 == 'x'",
            "found no matching overload for '_==_' applied to '(int, string)'",
        ),
        (
            "true != b'b'",
            "found no matching overload for '_!=_' applied to '(bool, bytes)'",
        ),
        (
            "null == 1",
            "found no matching overload for '_==_' applied to '(null_type, int)'",
        ),
        (
            "'x' in [1, 2, 3]",
            "found no matching overload for '@in' applied to '(string, list<int>)'",
        ),
        (
            "1 in {'a': 1}",
            "found no matching overload for '@in' applied to '(int, map<string,int>)'",
        ),
        (
            "1 in 'abc'",
            "found no matching overload for '@in' applied to '(int, string)'",
        ),
        (
            "true in true",
            "found no matching overload for '@in' applied to '(bool, bool)'",
        ),
        (
            "1[0]",
            "found no matching overload for '_[_]' applied to '(int, int)'",
        ),
        (
            "[1, 2, 3]['x']",
            "found no matching overload for '_[_]' applied to '(list<int>, string)'",
        ),
        (
            "{'a': 1}[true]",
            "found no matching overload for '_[_]' applied to '(map<string,int>, bool)'",
        ),
        (
            "'x' ? 1 : 2",
            "found no matching overload for '_?_:_' applied to '(string, int, int)'",
        ),
        (
            "1 ? 'yes' : 'no'",
            "found no matching overload for '_?_:_' applied to '(int, string, string)'",
        ),
        (
            "'hello'.charAt('x')",
            "found no matching overload for 'charAt' applied to '(string, string)'",
        ),
        (
            "'hello'.substring('x')",
            "found no matching overload for 'substring' applied to '(string, string)'",
        ),
        (
            "'hello'.indexOf(1)",
            "found no matching overload for 'indexOf' applied to '(string, int)'",
        ),
        (
            "'hello'.lastIndexOf('x', 'y')",
            "found no matching overload for 'lastIndexOf' applied to '(string, string, string)'",
        ),
        (
            "'hello'.replace(1, 'x')",
            "found no matching overload for 'replace' applied to '(string, int, string)'",
        ),
        (
            "'hello'.replace('a', 'b', 'c')",
            "found no matching overload for 'replace' applied to '(string, string, string, string)'",
        ),
        (
            "'hello'.split(1)",
            "found no matching overload for 'split' applied to '(string, int)'",
        ),
        (
            "'hello'.split('a', 'b')",
            "found no matching overload for 'split' applied to '(string, string, string)'",
        ),
        (
            "'hi'.format('x')",
            "found no matching overload for 'format' applied to '(string, string)'",
        ),
        (
            "[1, 2, 3].join()",
            "found no matching overload for 'join' applied to '(list<int>)'",
        ),
        (
            "['a', 'b'].join(1)",
            "found no matching overload for 'join' applied to '(list<string>, int)'",
        ),
        (
            "'x'.slice(0, 1)",
            "found no matching overload for 'slice' applied to '(string, int, int)'",
        ),
        (
            "[1, 2, 3].slice('a', 1)",
            "found no matching overload for 'slice' applied to '(list<int>, string, int)'",
        ),
        (
            "'abc'.distinct()",
            "found no matching overload for 'distinct' applied to '(string)'",
        ),
        (
            "1.sort()",
            "found no matching overload for 'sort' applied to '(int)'",
        ),
        (
            "[1, 2, 3].flatten('depth')",
            "found no matching overload for 'flatten' applied to '(list<int>, string)'",
        ),
        (
            "math.bitAnd('a', 1)",
            "found no matching overload for 'math.bitAnd' applied to '(string, int)'",
        ),
        (
            "math.bitOr(1, 2.0)",
            "found no matching overload for 'math.bitOr' applied to '(int, double)'",
        ),
        (
            "math.bitNot(1.0)",
            "found no matching overload for 'math.bitNot' applied to '(double)'",
        ),
        (
            "math.abs('x')",
            "found no matching overload for 'math.abs' applied to '(string)'",
        ),
        (
            "math.ceil(1)",
            "found no matching overload for 'math.ceil' applied to '(int)'",
        ),
        (
            "math.isFinite('x')",
            "found no matching overload for 'math.isFinite' applied to '(string)'",
        ),
        (
            "math.sqrt(true)",
            "found no matching overload for 'math.sqrt' applied to '(bool)'",
        ),
        (
            "regex.extract(1, 'p')",
            "found no matching overload for 'regex.extract' applied to '(int, string)'",
        ),
        (
            "regex.replace('s', 'p', 1)",
            "found no matching overload for 'regex.replace' applied to '(string, string, int)'",
        ),
        (
            "sets.contains([1], 'x')",
            "found no matching overload for 'sets.contains' applied to '(list<int>, string)'",
        ),
        (
            "base64.encode('s')",
            "found no matching overload for 'base64.encode' applied to '(string)'",
        ),
        (
            "base64.decode(b'data')",
            "found no matching overload for 'base64.decode' applied to '(bytes)'",
        ),
        (
            "strings.quote(1)",
            "found no matching overload for 'strings.quote' applied to '(int)'",
        ),
        (
            "lists.range('x')",
            "found no matching overload for 'lists.range' applied to '(string)'",
        ),
        (
            "ip.isCanonical(1)",
            "found no matching overload for 'ip.isCanonical' applied to '(int)'",
        ),
        (
            "optional.of()",
            "found no matching overload for 'optional.of' applied to '()'",
        ),
        (
            "optional.of(1, 2)",
            "found no matching overload for 'optional.of' applied to '(int, int)'",
        ),
        (
            "optional.none(1)",
            "found no matching overload for 'optional.none' applied to '(int)'",
        ),
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0].message().contains(expected),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic relation operands preserve gradual typing: the checker records a
    // bool result and leaves concrete no-overload failures to runtime dispatch.
    assert_eq!(checked_type(&env, "dyn([0]) < [1]"), Type::Bool);
    // Dynamic logical operands also preserve gradual typing: the checker can
    // still infer the bool result, and runtime dispatch handles the concrete
    // short-circuit semantics.
    assert_eq!(checked_type(&env, "dyn(1) && true"), Type::Bool);
    assert_eq!(checked_type(&env, "false || dyn('x')"), Type::Bool);
    assert_eq!(checked_type(&env, "!dyn(1)"), Type::Bool);
    for source in [
        "'abc'.matches(1)",
        "'abc'.contains(1)",
        "1.matches('a')",
        "'abc'.startsWith('a', 'b')",
    ] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0]
                .message()
                .contains("found no matching overload"),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic predicate arguments preserve gradual typing: the checker can
    // still infer the predicate result for a known string receiver, and runtime
    // overload dispatch remains responsible for the concrete value check.
    assert_eq!(checked_type(&env, "'abc'.matches(dyn(1))"), Type::Bool);
    assert_eq!(checked_type(&env, "size([1, 2])"), Type::Int);
    assert_eq!(checked_type(&env, "'suite'.size()"), Type::Int);
    for source in ["size(1)", "1.size()"] {
        let error = env.check(env.parse(source).unwrap()).unwrap_err();
        assert!(
            error.errors()[0]
                .message()
                .contains("found no matching overload for 'size' applied to '(int)'"),
            "unexpected check error for {source}: {:?}",
            error.errors()
        );
    }
    // Dynamic arguments keep CEL's gradual-typing behavior: the checker cannot
    // pick a static size overload, so evaluation remains responsible for the
    // final no-overload diagnostic.
    assert_eq!(checked_type(&env, "size(dyn(1))"), Type::Int);
    assert_eq!(checked_type(&env, "strings.quote('suite')"), Type::String);
    assert_eq!(checked_type(&env, "'%s'.format(['suite'])"), Type::String);
}

#[test]
fn checks_cel_spec_network_extension_type_deduction() {
    let env = Env::default();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let net_ip = Type::Abstract {
        name: "net.IP".to_owned(),
        parameters: Vec::new(),
    };
    let net_cidr = Type::Abstract {
        name: "net.CIDR".to_owned(),
        parameters: Vec::new(),
    };

    // cel-spec network_ext asserts that IP and CIDR constructors produce
    // first-class `net.IP` and `net.CIDR` values. The checker should preserve
    // those opaque extension types rather than reporting the native subset as
    // dyn-only metadata.
    assert_eq!(checked_type("ip('192.168.0.1')"), net_ip);
    assert_eq!(checked_type("cidr('192.168.0.0/24')"), net_cidr);
    assert_eq!(
        checked_type("net.IP"),
        Type::Type(Box::new(Type::Abstract {
            name: "net.IP".to_owned(),
            parameters: Vec::new(),
        }))
    );
    assert_eq!(
        checked_type("net.CIDR"),
        Type::Type(Box::new(Type::Abstract {
            name: "net.CIDR".to_owned(),
            parameters: Vec::new(),
        }))
    );

    // The promoted network_ext cases also cover the bool/int receiver methods
    // and CIDR-to-IP/CIDR accessors used by the service checked-AST metadata.
    for source in [
        "isIP('192.168.0.1')",
        "ip.isCanonical('127.0.0.1')",
        "ip('127.0.0.1').isLoopback()",
        "cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))",
        "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/25'))",
    ] {
        assert_eq!(checked_type(source), Type::Bool, "{source}");
    }
    assert_eq!(checked_type("ip('192.168.0.1').family()"), Type::Int);
    assert_eq!(checked_type("cidr('192.168.0.0/24').ip()"), {
        Type::Abstract {
            name: "net.IP".to_owned(),
            parameters: Vec::new(),
        }
    });
    assert_eq!(checked_type("cidr('192.168.0.1/24').masked()"), {
        Type::Abstract {
            name: "net.CIDR".to_owned(),
            parameters: Vec::new(),
        }
    });
    assert_eq!(
        checked_type("cidr('192.168.0.0/24').prefixLength()"),
        Type::Int
    );
}

#[test]
fn checks_cel_spec_type_deduction_check_only_optionals_and_empty_lists() {
    let env = Env::default();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let optional_int = Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![Type::Int],
    };
    let optional_dyn = Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![Type::Dyn],
    };
    let nested_empty_list_type = (0..5).fold(Type::Dyn, |inner, _| Type::List(Box::new(inner)));

    // cel-spec type_deduction.flexible_type_parameter_assignment requires
    // empty list literals to adopt the deepest compatible list type in a
    // homogeneous aggregate.
    assert_eq!(
        checked_type("[[], [[]], [[[]]], [[[[]]]]]"),
        nested_empty_list_type
    );
    assert_eq!(
        checked_type("[[[[[]]]], [], [[[]]]]"),
        nested_empty_list_type
    );

    // The optional.none() call carries an unconstrained type variable, so list
    // and ternary unification should adopt a concrete optional parameter when
    // one is available but preserve dyn when a dyn() operand participates.
    assert_eq!(checked_type("[optional.none(), optional.of(1)]"), {
        Type::List(Box::new(optional_int.clone()))
    });
    assert_eq!(
        checked_type("[optional.of(1), optional.none()]"),
        Type::List(Box::new(optional_int.clone()))
    );
    assert_eq!(
        checked_type("[optional.of(1), optional.of(dyn(1))]"),
        Type::List(Box::new(optional_dyn.clone()))
    );
    assert_eq!(
        checked_type("[optional.of(dyn(1)), optional.of(1)]"),
        Type::List(Box::new(optional_dyn.clone()))
    );
    assert_eq!(
        checked_type("true ? optional.of(dyn(1)) : optional.of(1)"),
        optional_dyn
    );
    assert_eq!(checked_type("[optional.of(1), null][0]"), optional_int);
    assert_eq!(checked_type("([].map(x, x))[0].foo"), Type::Dyn);
    assert_eq!(
        checked_type("[?optional.of(1), ?optional.none()]"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("{?'a': optional.of(1), ?'b': optional.none()}"),
        Type::Map(Box::new(Type::String), Box::new(Type::Int))
    );

    // Reference optional libraries type `hasValue` as bool, `value` as the
    // optional payload type, and short-circuiting fallback receivers according
    // to the optional payloads they can produce.
    assert_eq!(
        checked_type("optional.ofNonZeroValue(0).hasValue()"),
        Type::Bool
    );
    assert_eq!(checked_type("optional.of(1).value()"), Type::Int);
    assert_eq!(
        checked_type("optional.none().or(optional.of(1))"),
        optional_int.clone()
    );
    assert_eq!(checked_type("optional.of(1).orValue(2)"), Type::Int);
    assert_eq!(
        checked_type("optional.of(1).optMap(x, x + 1)"),
        optional_int.clone()
    );

    // CEL optional library v2 list helpers are mined from the reference
    // implementations. `first` and `last` wrap a list element into an optional,
    // while unwrap helpers discard absent optionals and return the payload list.
    assert_eq!(checked_type("[1, 2].first()"), optional_int.clone());
    assert_eq!(checked_type("[1, 2].last()"), optional_int.clone());
    assert_eq!(
        checked_type("optional.unwrap([optional.of(1), optional.none()])"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("[optional.of(1), optional.none()].unwrapOpt()"),
        Type::List(Box::new(Type::Int))
    );
}

#[test]
fn checks_cel_spec_type_deduction_type_env_wrapper_fields() {
    let env = Env::builder()
        .with_variable(
            "msg",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let wrapper_int = Type::Wrapper(Box::new(Type::Int));

    // cel-spec type_deduction.wrappers declares msg as TestAllTypes through
    // type_env and requires wrapper fields to unify with their primitive
    // payload type without losing wrapper/null assignability.
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_int64]"),
        Type::List(Box::new(wrapper_int.clone()))
    );
    assert_eq!(
        checked_type("[msg.single_int64, msg.single_int64_wrapper]"),
        Type::List(Box::new(wrapper_int.clone()))
    );
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_int64, dyn(1)]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(
        checked_type("[dyn(1), msg.single_int64_wrapper, msg.single_int64]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(
        checked_type("[msg.single_int64_wrapper, msg.single_string_wrapper]"),
        Type::List(Box::new(Type::Dyn))
    );
    assert_eq!(checked_type("msg.single_int64_wrapper + 1"), Type::Int);
    assert_eq!(checked_type("msg.single_int64_wrapper == null"), Type::Bool);
    assert_eq!(
        checked_type("false ? msg.single_int64_wrapper : null"),
        wrapper_int
    );
    assert_eq!(
        checked_type("true ? msg.single_int64_wrapper : 42"),
        Type::Wrapper(Box::new(Type::Int))
    );
}

#[test]
fn checks_cel_spec_type_deduction_nested_message_aliasing() {
    let env = Env::builder()
        .with_variable(
            "msg",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let nested_message =
        Type::Message("cel.expr.conformance.proto3.TestAllTypes.NestedMessage".to_owned());

    // cel-spec type_deduction.flexible_type_parameter_assignment requires
    // comprehension variables and list-add overloads to preserve the nested
    // message element type long enough for the `bb` field to check as int.
    assert_eq!(
        checked_type("msg.repeated_nested_message"),
        Type::List(Box::new(nested_message.clone()))
    );
    assert_eq!(checked_type("msg.repeated_nested_message[0].bb"), Type::Int);
    assert_eq!(
        checked_type("msg.repeated_nested_message.map(x, x).map(y, y.bb)"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type("([] + msg.repeated_nested_message + [])[0].bb"),
        Type::Int
    );
}

#[test]
fn checks_descriptor_backed_message_field_types() {
    let env = Env::builder()
        .with_variable("ctx", Type::Message("example.Context".to_owned()))
        .with_message_type_fields(
            "example.Context",
            [
                ("score".to_owned(), Type::Int),
                (
                    "labels".to_owned(),
                    Type::Map(Box::new(Type::String), Box::new(Type::String)),
                ),
                (
                    "nested".to_owned(),
                    Type::Message("example.Context.Nested".to_owned()),
                ),
            ]
            .into(),
        )
        .with_message_type_fields(
            "example.Context.Nested",
            [("enabled".to_owned(), Type::Bool)].into(),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // env_config.proto message_type_extension provides descriptors for message
    // types outside the built-in conformance fixtures. The checker should use
    // descriptor-derived field metadata instead of collapsing these selects to
    // dyn.
    assert_eq!(checked_type("ctx.score + 1"), Type::Int);
    assert_eq!(checked_type("ctx.labels['tier']"), Type::String);
    assert_eq!(checked_type("ctx.nested.enabled"), Type::Bool);
}

#[test]
fn checks_size_on_json_wkt_field_types() {
    // Regression: size() was rejected by the checker when applied to fields
    // typed as WellKnown("value"), WellKnown("list_value"), or WellKnown("struct").
    // These WellKnown names are kept by the runtime decoder for dispatch, but
    // size() must accept them with their CEL semantic equivalents:
    //   WellKnown("value")      ≡ Dyn   → size() accepted (gradual typing)
    //   WellKnown("list_value") ≡ List  → size() accepted, overload size_list
    //   WellKnown("struct")     ≡ Map   → size() accepted, overload size_map
    let env = Env::builder()
        .with_variable("msg", Type::Message("example.JsonWkt".to_owned()))
        .with_message_type_fields(
            "example.JsonWkt",
            [
                ("v".to_owned(), Type::WellKnown("value".to_owned())),
                ("lv".to_owned(), Type::WellKnown("list_value".to_owned())),
                ("st".to_owned(), Type::WellKnown("struct".to_owned())),
            ]
            .into(),
        )
        .build();

    let check_passes = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap_or_else(|err| panic!("checker rejected '{source}': {:?}", err.errors()))
            .output_type()
            .clone()
    };

    // All three WKT field types must pass the size() checker gate.
    assert_eq!(check_passes("size(msg.v)"), Type::Int);
    assert_eq!(check_passes("size(msg.lv)"), Type::Int);
    assert_eq!(check_passes("size(msg.st)"), Type::Int);

    // Receiver-style is also supported.
    assert_eq!(check_passes("msg.lv.size()"), Type::Int);
    assert_eq!(check_passes("msg.st.size()"), Type::Int);
}

#[test]
fn descriptor_backed_objects_apply_proto3_presence_edges() {
    let env = Env::builder()
        .with_variable("holder", Type::Message("example.Presence".to_owned()))
        .with_message_type_fields(
            "example.Presence",
            [
                ("score".to_owned(), Type::Int),
                ("enabled".to_owned(), Type::Bool),
                ("name".to_owned(), Type::String),
                ("values".to_owned(), Type::List(Box::new(Type::Int))),
                (
                    "child".to_owned(),
                    Type::Message("example.Presence.Child".to_owned()),
                ),
            ]
            .into(),
        )
        .with_message_type_fields("example.Presence.Child", std::collections::BTreeMap::new())
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "holder",
        Value::Object {
            type_name: "example.Presence".to_owned(),
            fields: vec![
                ("score".to_owned(), Value::Int(0)),
                ("enabled".to_owned(), Value::Bool(false)),
                ("name".to_owned(), Value::String(String::new())),
                ("values".to_owned(), Value::List(Vec::new())),
                (
                    "child".to_owned(),
                    Value::Object {
                        type_name: "example.Presence.Child".to_owned(),
                        fields: Vec::new(),
                    },
                ),
            ],
        },
    );

    // Descriptor-backed proto3 scalars at their default value are absent for
    // CEL presence, and empty repeated fields are absent. Message fields still
    // have explicit presence even when the decoded message payload is empty.
    assert_eq!(
        env.compile(
            "!has(holder.score) && !has(holder.enabled) && !has(holder.name) && \
             !has(holder.values) && has(holder.child)"
        )
        .unwrap()
        .eval(&activation)
        .unwrap(),
        Value::Bool(true)
    );
}

/// Regression test for proto3 oneof has() presence with zero-value scalar member.
///
/// Before the fix: `descriptor_backed_value_has_presence` applied zero-value-absence
/// to ALL descriptor-backed scalar fields, so `has(event.count)` returned `false`
/// when `count = 0` even though `count` is an active oneof member with explicit
/// presence. The fix threads `descriptor_oneof_fields` through the evaluator so
/// `descriptor_backed_object_field_presence` can distinguish oneof members (which
/// use existence-based presence) from ordinary proto3 scalars (zero-value-absence).
#[test]
fn descriptor_backed_objects_proto3_oneof_member_at_zero_has_explicit_presence() {
    // `analytics.Event` is a proto3 message with a oneof `kind` containing two
    // members: `payload: string` (field 1) and `count: int32` (field 2).
    // When `count` is the active oneof member at value 0, `has(event.count)`
    // must return `true`.
    let mut oneof_fields = std::collections::BTreeSet::new();
    oneof_fields.insert("payload".to_owned());
    oneof_fields.insert("count".to_owned());

    let env = Env::builder()
        .with_variable("event", Type::Message("analytics.Event".to_owned()))
        .with_message_type_fields(
            "analytics.Event",
            [
                ("payload".to_owned(), Type::String),
                ("count".to_owned(), Type::Int),
            ]
            .into(),
        )
        .with_message_type_oneof_fields("analytics.Event", oneof_fields)
        .build();

    // `count` is set to 0 — a zero-value oneof member; has() must return true.
    let mut activation = Activation::new();
    activation.insert(
        "event",
        Value::Object {
            type_name: "analytics.Event".to_owned(),
            fields: vec![("count".to_owned(), Value::Int(0))],
        },
    );

    // The regression: before the fix, this returned Bool(false) because
    // descriptor_backed_value_has_presence(Int(0)) => false.
    assert_eq!(
        env.compile("has(event.count)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true),
        "zero-value oneof member must have explicit presence"
    );

    // Verify that a non-oneof proto3 scalar at zero value is still absent.
    // (This exercises that the oneof fix doesn't break non-oneof zero-value absence.)
    let env_no_oneof = Env::builder()
        .with_variable("holder", Type::Message("example.Scalar".to_owned()))
        .with_message_type_fields("example.Scalar", [("score".to_owned(), Type::Int)].into())
        // No with_message_type_oneof_fields call → score is not in a oneof
        .build();
    let mut activation2 = Activation::new();
    activation2.insert(
        "holder",
        Value::Object {
            type_name: "example.Scalar".to_owned(),
            fields: vec![("score".to_owned(), Value::Int(0))],
        },
    );
    assert_eq!(
        env_no_oneof
            .compile("has(holder.score)")
            .unwrap()
            .eval(&activation2)
            .unwrap(),
        Value::Bool(false),
        "non-oneof proto3 scalar at zero must be absent"
    );
}

#[test]
fn descriptor_backed_objects_proto2_singular_scalar_at_zero_has_explicit_presence() {
    // `example.Proto2Counter` is a proto2 message with a single int32 field
    // `score`.  In proto2 all singular fields have explicit presence, so
    // `has(holder.score)` must return `true` even when `score` is set to 0.
    //
    // Regression: before the fix, `descriptor_backed_value_has_presence`
    // returned `false` for `Value::Int(0)` without consulting the file
    // syntax, causing proto2 zero-valued fields to be treated as absent.
    let mut proto2_fields = std::collections::BTreeSet::new();
    proto2_fields.insert("score".to_owned());
    proto2_fields.insert("enabled".to_owned());

    let env = Env::builder()
        .with_variable("holder", Type::Message("example.Proto2Counter".to_owned()))
        .with_message_type_fields(
            "example.Proto2Counter",
            [
                ("score".to_owned(), Type::Int),
                ("enabled".to_owned(), Type::Bool),
            ]
            .into(),
        )
        .with_message_type_proto2_fields("example.Proto2Counter", proto2_fields)
        .build();

    // `score` is set to 0 — a zero-value proto2 singular field; has() must return true.
    let mut activation = Activation::new();
    activation.insert(
        "holder",
        Value::Object {
            type_name: "example.Proto2Counter".to_owned(),
            fields: vec![("score".to_owned(), Value::Int(0))],
        },
    );

    // The regression: before the fix, this returned Bool(false) because
    // descriptor_backed_value_has_presence(Int(0)) => false for proto2 fields.
    assert_eq!(
        env.compile("has(holder.score)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true),
        "proto2 zero-value singular field must have explicit presence"
    );

    // Verify that a bool field set to false also has presence in proto2.
    let mut activation_bool = Activation::new();
    activation_bool.insert(
        "holder",
        Value::Object {
            type_name: "example.Proto2Counter".to_owned(),
            fields: vec![("enabled".to_owned(), Value::Bool(false))],
        },
    );
    assert_eq!(
        env.compile("has(holder.enabled)")
            .unwrap()
            .eval(&activation_bool)
            .unwrap(),
        Value::Bool(true),
        "proto2 false bool singular field must have explicit presence"
    );

    // Verify that an ABSENT proto2 field is still absent (not set at all
    // means has() == false even in proto2).
    let mut activation_absent = Activation::new();
    activation_absent.insert(
        "holder",
        Value::Object {
            type_name: "example.Proto2Counter".to_owned(),
            fields: vec![],
        },
    );
    assert_eq!(
        env.compile("has(holder.score)")
            .unwrap()
            .eval(&activation_absent)
            .unwrap(),
        Value::Bool(false),
        "absent proto2 field must not have presence"
    );

    // Verify that a proto3 (non-oneof) scalar at zero is still absent.
    // (Ensures the proto2 fix doesn't accidentally affect proto3 behavior.)
    let env_proto3 = Env::builder()
        .with_variable("holder", Type::Message("example.Proto3Counter".to_owned()))
        .with_message_type_fields(
            "example.Proto3Counter",
            [("score".to_owned(), Type::Int)].into(),
        )
        // No with_message_type_proto2_fields → uses proto3 zero-value-absence
        .build();
    let mut activation_proto3 = Activation::new();
    activation_proto3.insert(
        "holder",
        Value::Object {
            type_name: "example.Proto3Counter".to_owned(),
            fields: vec![("score".to_owned(), Value::Int(0))],
        },
    );
    assert_eq!(
        env_proto3
            .compile("has(holder.score)")
            .unwrap()
            .eval(&activation_proto3)
            .unwrap(),
        Value::Bool(false),
        "proto3 non-oneof scalar at zero must remain absent"
    );
}

#[test]
fn descriptor_backed_objects_use_descriptor_defaults_for_unset_fields() {
    let env = Env::builder()
        .with_variable("holder", Type::Message("example.Presence".to_owned()))
        .with_message_type_fields(
            "example.Presence",
            [
                ("score".to_owned(), Type::Int),
                ("enabled".to_owned(), Type::Bool),
                ("name".to_owned(), Type::String),
                ("values".to_owned(), Type::List(Box::new(Type::Int))),
                (
                    "labels".to_owned(),
                    Type::Map(Box::new(Type::String), Box::new(Type::String)),
                ),
                (
                    "child".to_owned(),
                    Type::Message("example.Presence.Child".to_owned()),
                ),
            ]
            .into(),
        )
        .with_message_type_fields(
            "example.Presence.Child",
            [("bb".to_owned(), Type::Int)].into(),
        )
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "holder",
        Value::Object {
            type_name: "example.Presence".to_owned(),
            fields: Vec::new(),
        },
    );

    // cel-spec proto3 empty-field cases require unset scalar, repeated, map, and
    // message fields to read as their descriptor default values. This variant
    // proves the behavior for arbitrary descriptor-backed messages, not just the
    // conformance TestAllTypes fixture table.
    assert_eq!(
        env.compile(
            "holder.score == 0 && holder.enabled == false && holder.name == '' && \
             holder.values == [] && holder.labels == {} && holder.child.bb == 0"
        )
        .unwrap()
        .eval(&activation)
        .unwrap(),
        Value::Bool(true)
    );
    assert!(
        eval_error_with_activation(&env, "has(holder.missing)", &activation)
            .contains("no_such_field"),
        "descriptor-backed messages should reject fields absent from their descriptor"
    );
}

#[test]
fn descriptor_backed_message_literals_validate_declared_fields() {
    let env = Env::builder()
        .with_message_type_fields(
            "example.Presence",
            [
                ("score".to_owned(), Type::Int),
                (
                    "child".to_owned(),
                    Type::Message("example.Presence.Child".to_owned()),
                ),
            ]
            .into(),
        )
        .with_message_type_fields(
            "example.Presence.Child",
            [("bb".to_owned(), Type::Int)].into(),
        )
        .build();

    // env_config.proto message_type_extension supplies descriptor fields for
    // message constructors as well as field reads. Constructor validation must
    // accept declared fields, preserve nested message values, and reject fields
    // absent from the descriptor.
    assert_eq!(
        eval(
            &env,
            "example.Presence{score: 7, child: example.Presence.Child{bb: 3}}.child.bb"
        ),
        Value::Int(3)
    );
    let error = env
        .check(env.parse("example.Presence{missing: 1}").unwrap())
        .unwrap_err()
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        error.contains("no_such_field: missing"),
        "descriptor-backed message constructors should reject unknown fields, got {error:?}"
    );
}

#[test]
fn evals_descriptor_backed_enum_constants() {
    let env = Env::builder()
        .with_proto_enum_constant("example.Status.UNKNOWN", "example.Status", 0)
        .with_proto_enum_constant("example.Status.RUNNING", "example.Status", 2)
        .with_container("example")
        .build();

    // env_config.proto message_type_extension carries enum descriptors beside
    // message descriptors. Those constants should resolve through CEL's normal
    // namespace lookup instead of being hard-coded to the conformance protos.
    assert_eq!(eval(&env, "Status.RUNNING"), Value::Int(2));
    assert_eq!(eval(&env, "example.Status.RUNNING"), Value::Int(2));
    assert_eq!(
        env.check(env.parse("Status.RUNNING").unwrap())
            .unwrap()
            .output_type(),
        &Type::Int
    );

    let strong = env.with_proto_enum_semantics(ProtoEnumSemantics::Strong);
    assert_eq!(
        eval(&strong, "Status.RUNNING"),
        Value::Enum {
            type_name: "example.Status".to_owned(),
            value: 2,
        }
    );
}

#[test]
fn evals_descriptor_backed_enum_constructors() {
    let env = Env::builder()
        .with_proto_enum_constant("example.Status.UNKNOWN", "example.Status", 0)
        .with_proto_enum_constant("example.Status.RUNNING", "example.Status", 2)
        .with_container("example")
        .build();

    // CEL protobuf enum types are callable as constructors. Registered
    // descriptor-derived enum constants give the runtime enough information to
    // construct enum values without relying on TestAllTypes fixture tables.
    assert_eq!(eval(&env, "Status(2)"), Value::Int(2));
    assert_eq!(eval(&env, "Status('RUNNING')"), Value::Int(2));
    assert_eq!(
        eval(&env, "example.Status('UNKNOWN') == Status(0)"),
        Value::Bool(true)
    );
    assert!(
        eval_error(&env, "Status('MISSING')").contains("invalid enum name"),
        "unknown enum labels should be rejected"
    );
    assert!(
        eval_error(&env, "Status(5000000000)").contains("range error"),
        "enum constructors should preserve int32 range checks"
    );

    let strong = env.with_proto_enum_semantics(ProtoEnumSemantics::Strong);
    assert_eq!(
        eval(&strong, "Status(2)"),
        Value::Enum {
            type_name: "example.Status".to_owned(),
            value: 2,
        }
    );
    assert_eq!(
        eval(&strong, "Status('RUNNING')"),
        Value::Enum {
            type_name: "example.Status".to_owned(),
            value: 2,
        }
    );
    assert_eq!(
        eval(&strong, "type(Status('RUNNING'))"),
        Value::Type("example.Status".to_owned())
    );
}

#[test]
fn checks_cel_spec_type_deduction_declared_function_result_types() {
    let tuple_type = |parameters: Vec<Type>| Type::Abstract {
        name: "tuple".to_owned(),
        parameters,
    };
    let t = Type::TypeParam("T".to_owned());
    let u = Type::TypeParam("U".to_owned());
    let v = Type::TypeParam("V".to_owned());
    let env = Env::builder()
        .with_function(
            "fn",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![Type::String, Type::Int],
                Type::String,
            )]),
        )
        .with_function(
            "tuple",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![t.clone(), u.clone(), v.clone()],
                tuple_type(vec![t.clone(), u.clone(), v.clone()]),
            )]),
        )
        .with_function(
            "sort",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![tuple_type(vec![t.clone(), t.clone(), t.clone()])],
                tuple_type(vec![t.clone(), t.clone(), t.clone()]),
            )]),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };
    let tuple_dyn = tuple_type(vec![Type::Dyn, Type::Dyn, Type::Dyn]);

    // cel-spec type_deduction.functions and type_parameters declare functions
    // in type_env blocks. The checker must instantiate overload result types
    // from call arguments, including repeated flexible parameters that widen to
    // dyn when any argument is dyn.
    assert_eq!(checked_type("fn('abc', 123)"), Type::String);
    assert_eq!(
        checked_type("[tuple(1, 2u, 3.0), tuple(dyn(1), dyn(2u), dyn(3.0))][0]"),
        tuple_dyn
    );
    assert_eq!(
        checked_type("sort(tuple(dyn(1), 2u, 3.0))"),
        tuple_type(vec![Type::Dyn, Type::Dyn, Type::Dyn])
    );
    assert_eq!(
        checked_type("tuple(1, 2u, 3.0) == tuple(1, dyn(2u), dyn(3.0))"),
        Type::Bool
    );
    assert_eq!(
        checked_type("tuple(dyn(1), dyn(2u), 3.0) == tuple(1, 2u, 3.0)"),
        Type::Bool
    );

    let mismatch = env.check(env.parse("fn(123, 'abc')").unwrap()).unwrap_err();
    assert!(
        mismatch.errors()[0]
            .message()
            .contains("found no matching overload for 'fn' applied to '(int, string)'"),
        "unexpected check error: {:?}",
        mismatch.errors()
    );

    let list_env = EnvBuilder::new()
        .with_function(
            "collect",
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![Type::List(Box::new(Type::Int))],
                Type::Int,
            )
            .with_overload_id("collect_int_list")]),
        )
        .build();
    assert_eq!(
        list_env
            .check(list_env.parse("collect([])").unwrap())
            .unwrap()
            .output_type(),
        &Type::Int
    );
}

#[test]
fn host_function_dispatch_uses_declared_overload_types() {
    fn label_int(args: &[Value]) -> EvalResult {
        match args {
            [Value::Int(value)] => EvalResult::Value(Value::String(format!("int:{value}"))),
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "label_int received unexpected args: {other:?}"
            ))),
        }
    }

    fn label_string(args: &[Value]) -> EvalResult {
        match args {
            [Value::String(value)] => EvalResult::Value(Value::String(format!("string:{value}"))),
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "label_string received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_host_function(
            "label",
            HostFunctionDecl::new(vec![
                HostFunctionOverload::new(vec![Type::Int], Type::String, label_int)
                    .with_overload_id("label_int"),
                HostFunctionOverload::new(vec![Type::String], Type::String, label_string)
                    .with_overload_id("label_string"),
            ]),
        )
        .build();

    // Host functions use the same declared overload types as checked
    // type_env functions. That keeps the runtime path aligned with the
    // checker-owned overload-resolution model used by CEL conformance
    // services.
    assert_eq!(
        env.check(env.parse("label(7)").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );
    assert_eq!(
        env.compile("label(7)")
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("int:7".to_owned())
    );
    assert_eq!(
        env.compile("label('x')")
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("string:x".to_owned())
    );

    let no_overload = env.check(env.parse("label(true)").unwrap()).unwrap_err();
    assert!(
        no_overload.errors()[0]
            .message()
            .contains("found no matching overload for 'label' applied to '(bool)'"),
        "bool should not match the int or string host overloads, got {no_overload:?}"
    );

    let declared_only = env.with_function(
        "label",
        FunctionDecl::new(vec![FunctionOverload::new(vec![Type::Bool], Type::Bool)]),
    );
    assert_eq!(
        declared_only
            .check(declared_only.parse("label(true)").unwrap())
            .unwrap()
            .output_type(),
        &Type::Bool,
        "redeclaring a function should update checker metadata"
    );
    assert!(
        matches!(
            declared_only
                .compile("label(true)")
                .unwrap()
                .eval_result(&Activation::new()),
            EvalResult::Error(_)
        ),
        "a declaration without a host callback must not retain the previous runtime implementation"
    );
}

#[test]
fn host_receiver_functions_dispatch_and_preserve_unknowns() {
    fn suffix(args: &[Value]) -> EvalResult {
        match args {
            [Value::String(target), Value::String(suffix)] => {
                EvalResult::Value(Value::String(format!("{target}{suffix}")))
            }
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "suffix received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_variable("s", Type::String)
        .with_host_function(
            "suffix",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::String, Type::String],
                Type::String,
                suffix,
            )
            .with_instance_function()
            .with_overload_id("string_suffix_string")]),
        )
        .build();

    assert_eq!(
        env.check(env.parse("s.suffix('!')").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );

    let mut activation = Activation::new();
    activation.insert("s", Value::String("go".to_owned()));
    assert_eq!(
        env.compile("s.suffix('!')")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::String("go!".to_owned())
    );

    let mut partial = Activation::new();
    partial.insert_unknown("s", UnknownSet::new(vec![42]));
    assert_eq!(
        env.compile("s.suffix('!')").unwrap().eval_result(&partial),
        EvalResult::Unknown(UnknownSet::new(vec![42])),
        "unknown receiver values should propagate through host receiver calls once arity is valid"
    );
}

#[test]
fn host_function_unknown_results_propagate_with_stable_ids() {
    fn redact(args: &[Value]) -> EvalResult {
        match args {
            [Value::Int(_)] => EvalResult::Unknown(UnknownSet::new(vec![99, 77, 99])),
            other => EvalResult::Error(cel::ErrorSet::eval(format!(
                "redact received unexpected args: {other:?}"
            ))),
        }
    }

    let env = Env::builder()
        .with_variable("x", Type::Int)
        .with_host_function(
            "redact",
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::Int],
                Type::Int,
                redact,
            )
            .with_overload_id("redact_int")]),
        )
        .build();

    // CEL partial evaluation lets host functions defer work by returning an
    // unknown result. The expression ids supplied by the host must remain
    // stable and merge with other unknown contributors as evaluation proceeds.
    assert_eq!(
        env.compile("redact(1)")
            .unwrap()
            .eval_result(&Activation::new()),
        EvalResult::Unknown(UnknownSet::new(vec![77, 99]))
    );

    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![5]));
    assert_eq!(
        env.compile("redact(1) + x")
            .unwrap()
            .eval_result(&activation),
        EvalResult::Unknown(UnknownSet::new(vec![5, 77, 99]))
    );
    assert_eq!(
        env.compile("redact(1) == 0 || true")
            .unwrap()
            .eval_result(&Activation::new()),
        EvalResult::Value(Value::Bool(true)),
        "ordinary CEL logical short-circuiting may suppress a function-result unknown"
    );
}

#[test]
fn checks_cel_spec_type_deduction_legacy_nullable_message_and_time_types() {
    let env = Env::builder()
        .with_variable(
            "msg",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .build();
    let checked_type = |source: &str| {
        env.check(env.parse(source).unwrap())
            .unwrap()
            .output_type()
            .clone()
    };

    // cel-spec type_deduction.legacy_nullable_types keeps historical checker
    // behavior where message and well-known protobuf types remain nullable
    // candidates in aggregate unification.
    assert_eq!(
        checked_type("[msg, null][0]"),
        Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned())
    );
    assert_eq!(
        checked_type("[msg.single_duration, null][0]"),
        Type::WellKnown("duration".to_owned())
    );
    assert_eq!(
        checked_type("[msg.single_timestamp, null][0]"),
        Type::WellKnown("timestamp".to_owned())
    );

    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: Vec::new(),
        },
    );

    assert_eq!(
        env.compile("[msg, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: Vec::new(),
        }
    );
    assert_eq!(
        env.compile("[msg.single_duration, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Duration {
            seconds: 0,
            nanos: 0,
        }
    );
    assert_eq!(
        env.compile("[msg.single_timestamp, null][0]")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Timestamp {
            seconds: 0,
            nanos: 0,
        }
    );
}

#[test]
fn map_literals_reject_invalid_and_duplicate_keys() {
    let env = Env::default();

    assert!(env
        .compile("{1.0: 'bad'}")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("{1: 'a', 1u: 'b'}")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
}

#[test]
fn message_literals_reject_duplicate_field_names() {
    let env = Env::default();

    // CEL's aggregate literal rules reject duplicate message field names, just
    // as map literals reject duplicate keys.
    let error = eval_error(&env, "TestAllTypes{single_int64: 1, single_int64: 2}");
    assert!(
        error.contains("duplicate message field"),
        "expected duplicate field error, got {error:?}"
    );
}

#[test]
fn evals_equality_comparisons_indexing_and_size() {
    let env = Env::default();

    assert_eq!(eval(&env, "1 == 1"), Value::Bool(true));
    assert_eq!(eval(&env, "1 != 2"), Value::Bool(true));
    assert_eq!(eval(&env, "2 / 1 > 1"), Value::Bool(true));
    assert_eq!(
        eval(&env, "[1.0, 2.0, 3] == [1u, 2, 3u]"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "{'k':'v','k1':'v1'} == {'k1':'v1','k':'v'}"),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, "[0, 1, 2, 3][2]"), Value::Int(2));
    assert_eq!(
        eval(&env, "{0: 'zero', 1: 'one'}[1]"),
        Value::String("one".to_owned())
    );
    assert_eq!(eval(&env, "size([])"), Value::Int(0));
    assert_eq!(eval(&env, "size([1, 2, 3])"), Value::Int(3));
    assert_eq!(eval(&env, "size({})"), Value::Int(0));
    assert_eq!(
        eval(&env, "size({1: 'one', 2: 'two', 3: 'three'})"),
        Value::Int(3)
    );
    assert_eq!(eval(&env, "size([[[0]]])"), Value::Int(1));
    assert_eq!(eval(&env, "size({'a': 1, 'b': 2})"), Value::Int(2));
}

#[test]
fn evals_cel_spec_wrapper_equality_and_unset_fields() {
    let env = Env::default();

    // cel-spec comparisons.eq_wrapper says protobuf wrappers compare as boxed
    // primitives, while an empty wrapper has the primitive default value.
    for source in [
        "google.protobuf.BoolValue{value: true} == true",
        "google.protobuf.BoolValue{} == false",
        "google.protobuf.BytesValue{value: b'set'} == b'set'",
        "google.protobuf.BytesValue{} == b''",
        "google.protobuf.DoubleValue{value: -1.175494e-40} == -1.175494e-40",
        "google.protobuf.DoubleValue{} == 0.0",
        "google.protobuf.FloatValue{value: -1.5} == -1.5",
        "google.protobuf.Int32Value{value: 123} == 123",
        "google.protobuf.Int64Value{value: 2147483650} == 2147483650",
        "google.protobuf.StringValue{value: 'set'} == 'set'",
        "google.protobuf.UInt32Value{value: 42u} == 42u",
        "google.protobuf.UInt64Value{value: 4294967296u} == 4294967296u",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }
    assert_eq!(
        eval(&env, "google.protobuf.FloatValue{value: 1.333} == 1.333"),
        Value::Bool(false)
    );

    let protobuf = Env::builder().with_container("google.protobuf").build();
    // cel-spec proto2.literal_singular includes dynamic equality between
    // wrapper values whose boxed primitive domains differ but compare equal.
    for source in [
        "Int32Value{value: 34} == dyn(DoubleValue{value: 34.0})",
        "Int32Value{value: 1} == dyn(UInt32Value{value: 1u})",
        "FloatValue{value: 3.0} == dyn(Int64Value{value: 3})",
        "FloatValue{value: 3.0} == dyn(UInt32Value{value: 3u})",
        "UInt32Value{value: 34u} == dyn(DoubleValue{value: 34.0})",
        "UInt32Value{value: 1u} == dyn(Int32Value{value: 1})",
    ] {
        assert_eq!(eval(&protobuf, source), Value::Bool(true), "{source}");
    }

    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // The same fixture section says unset wrapper fields are null, which is
    // distinct from an explicitly constructed empty wrapper value.
    for env in [&proto2, &proto3] {
        for field in [
            "single_bool_wrapper",
            "single_bytes_wrapper",
            "single_double_wrapper",
            "single_float_wrapper",
            "single_int32_wrapper",
            "single_int64_wrapper",
            "single_string_wrapper",
            "single_uint32_wrapper",
            "single_uint64_wrapper",
        ] {
            assert_eq!(eval(env, &format!("TestAllTypes{{}}.{field}")), Value::Null);
            assert_eq!(
                eval(env, &format!("TestAllTypes{{}}.{field} == null")),
                Value::Bool(true)
            );
        }
    }
}

#[test]
fn evals_cel_spec_wrapper_json_and_null_field_semantics() {
    let env = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec wrappers.* stores wrapper messages in google.protobuf.Value as
    // JSON-shaped CEL values. Integral wrappers use a JSON number when the
    // value is exactly representable as a double and a string otherwise.
    for (source, expected) in [
        (
            "TestAllTypes{single_value: google.protobuf.Int32Value{value: 1}}.single_value",
            Value::Double(1.0),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.Int64Value{value: 1}}.single_value",
            Value::Double(1.0),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.Int64Value{value: 9223372036854775807}}.single_value",
            Value::String("9223372036854775807".to_owned()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.UInt32Value{value: 1u}}.single_value",
            Value::Double(1.0),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.UInt64Value{value: 1u}}.single_value",
            Value::Double(1.0),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.UInt64Value{value: 18446744073709551615u}}.single_value",
            Value::String("18446744073709551615".to_owned()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.BytesValue{value: b'foo'}}.single_value",
            Value::String("Zm9v".to_owned()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.FieldMask{paths: ['foo', 'bar']}}.single_value",
            Value::String("foo,bar".to_owned()),
        ),
        (
            "TestAllTypes{single_value: duration('1000000s')}.single_value",
            Value::String("1000000s".to_owned()),
        ),
        (
            "TestAllTypes{single_value: timestamp('9999-12-31T23:59:59.999999999Z')}.single_value",
            Value::String("9999-12-31T23:59:59.999999999Z".to_owned()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.Empty{}}.single_value",
            Value::Map(Vec::new()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    // Explicit null assigned to wrapper message fields is pruned, matching
    // the wrappers.* to_null cases where the object equals an unset message.
    for field in [
        "single_bool_wrapper",
        "single_bytes_wrapper",
        "single_double_wrapper",
        "single_float_wrapper",
        "single_int32_wrapper",
        "single_int64_wrapper",
        "single_string_wrapper",
        "single_uint32_wrapper",
        "single_uint64_wrapper",
    ] {
        assert_eq!(
            eval(
                &env,
                &format!("TestAllTypes{{{field}: null}} == TestAllTypes{{}}")
            ),
            Value::Bool(true),
            "{field}"
        );
    }
}

#[test]
fn evals_cel_spec_test_all_types_null_pruning() {
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec proto2/proto3 set_null prunes null for message, timestamp,
    // duration, and wrapper fields, but keeps null for Any/Value fields.
    for env in [&proto2, &proto3] {
        for source in [
            "TestAllTypes{single_nested_message: null} == TestAllTypes{}",
            "TestAllTypes{single_duration: null} == TestAllTypes{}",
            "TestAllTypes{single_timestamp: null} == TestAllTypes{}",
            "TestAllTypes{repeated_timestamp: [timestamp(1), null]}.repeated_timestamp == [timestamp(1)]",
            "TestAllTypes{repeated_duration: [duration('1s'), null]}.repeated_duration == [duration('1s')]",
            "TestAllTypes{repeated_int32_wrapper: [1, null]}.repeated_int32_wrapper == [1]",
            "TestAllTypes{map_bool_timestamp: {true: null, false: timestamp(1)}}.map_bool_timestamp == {false: timestamp(1)}",
            "TestAllTypes{map_bool_duration: {true: null, false: duration('1s')}}.map_bool_duration == {false: duration('1s')}",
            "TestAllTypes{map_bool_int32_wrapper: {true: null, false: 1}}.map_bool_int32_wrapper == {false: 1}",
            "TestAllTypes{single_any: null}.single_any == null",
            "TestAllTypes{single_value: null}.single_value == null",
            "TestAllTypes{repeated_any: [1, null]}.repeated_any == [1, null]",
            "TestAllTypes{repeated_value: [google.protobuf.Value{bool_value: true}, null]}.repeated_value == [true, null]",
            "TestAllTypes{map_bool_any: {true: null, false: 1}}.map_bool_any == {true: null, false: 1}",
            "TestAllTypes{map_bool_value: {true: null, false: google.protobuf.Value{bool_value: true}}}.map_bool_value == {true: null, false: true}",
        ] {
            assert_eq!(eval(env, source), Value::Bool(true), "{source}");
        }

        for source in [
            "TestAllTypes{single_bool: null} == TestAllTypes{}",
            "TestAllTypes{repeated_int32: null} == TestAllTypes{}",
            "TestAllTypes{map_string_string: null} == TestAllTypes{}",
            "TestAllTypes{list_value: null} == TestAllTypes{}",
            "TestAllTypes{single_struct: null} == TestAllTypes{}",
        ] {
            let error = eval_error(env, source);
            assert!(
                error.contains("unsupported field type"),
                "expected unsupported field type for {source}, got {error:?}"
            );
        }
    }
}

#[test]
fn evals_cel_spec_wrapper_literals_as_primitives() {
    let env = Env::default();

    // cel-spec dynamic.* wrapper cases evaluate wrapper message literals as
    // their boxed primitive values, including protobuf defaults for empty
    // wrapper literals and float narrowing for FloatValue.
    for (source, expected) in [
        ("google.protobuf.BoolValue{value: true}", Value::Bool(true)),
        ("google.protobuf.BoolValue{}", Value::Bool(false)),
        (
            "google.protobuf.BytesValue{value: b'foo\\123'}",
            Value::Bytes(b"fooS".to_vec()),
        ),
        ("google.protobuf.BytesValue{}", Value::Bytes(Vec::new())),
        (
            "google.protobuf.BytesValue{value: b'flambé'}",
            Value::Bytes("flambé".as_bytes().to_vec()),
        ),
        (
            "google.protobuf.DoubleValue{value: -1.5e3}",
            Value::Double(-1500.0),
        ),
        ("google.protobuf.DoubleValue{}", Value::Double(0.0)),
        (
            "google.protobuf.FloatValue{value: -1.5e3}",
            Value::Double(f64::from(-1500.0f32)),
        ),
        ("google.protobuf.FloatValue{}", Value::Double(0.0)),
        ("google.protobuf.Int32Value{value: -123}", Value::Int(-123)),
        ("google.protobuf.Int32Value{}", Value::Int(0)),
        ("google.protobuf.Int64Value{value: -123}", Value::Int(-123)),
        ("google.protobuf.Int64Value{}", Value::Int(0)),
        (
            "google.protobuf.StringValue{value: 'flambé'}",
            Value::String("flambé".to_owned()),
        ),
        (
            "google.protobuf.StringValue{}",
            Value::String(String::new()),
        ),
        ("google.protobuf.UInt32Value{value: 123u}", Value::Uint(123)),
        ("google.protobuf.UInt32Value{}", Value::Uint(0)),
        ("google.protobuf.UInt64Value{value: 123u}", Value::Uint(123)),
        ("google.protobuf.UInt64Value{}", Value::Uint(0)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert_eq!(
        eval(&env, "google.protobuf.FloatValue{value: 1.333} == 1.333"),
        Value::Bool(false)
    );

    for source in [
        "google.protobuf.Int32Value{value: -123}.value",
        "google.protobuf.UInt64Value{value: 123u}.value",
        "google.protobuf.FloatValue{value: 3.1416}.value",
        "google.protobuf.BoolValue{value: true}.value",
        "google.protobuf.StringValue{value: 'foo'}.value",
        "google.protobuf.BytesValue{value: b'foo'}.value",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("no_matching_overload"),
            "{source}: expected no_matching_overload, got {error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_wrapper_field_assignments_in_test_all_types() {
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec dynamic.* field_assign cases assign wrapper-typed protobuf
    // fields from CEL primitives. The descriptor-free TestAllTypes model keeps
    // the selected field's CEL payload, including protobuf defaults for the
    // wrapper's empty serialized form.
    for (env, type_name, cases) in [
        (
            &proto2,
            "cel.expr.conformance.proto2.TestAllTypes",
            [
                (
                    "TestAllTypes{single_int32_wrapper: 2147483647}",
                    "single_int32_wrapper",
                    Value::Int(2_147_483_647),
                ),
                (
                    "TestAllTypes{single_uint32_wrapper: 4294967295u}",
                    "single_uint32_wrapper",
                    Value::Uint(4_294_967_295),
                ),
                (
                    "TestAllTypes{single_float_wrapper: 1e-40}",
                    "single_float_wrapper",
                    Value::Double(f64::from(1e-40f32)),
                ),
                (
                    "TestAllTypes{single_float_wrapper: 1.4e55}",
                    "single_float_wrapper",
                    Value::Double(f64::INFINITY),
                ),
                (
                    "TestAllTypes{single_double_wrapper: 1.4e55}",
                    "single_double_wrapper",
                    Value::Double(1.4e55),
                ),
                (
                    "TestAllTypes{single_bool_wrapper: false}",
                    "single_bool_wrapper",
                    Value::Bool(false),
                ),
                (
                    "TestAllTypes{single_string_wrapper: ''}",
                    "single_string_wrapper",
                    Value::String(String::new()),
                ),
                (
                    "TestAllTypes{single_bytes_wrapper: b''}",
                    "single_bytes_wrapper",
                    Value::Bytes(Vec::new()),
                ),
            ],
        ),
        (
            &proto3,
            "cel.expr.conformance.proto3.TestAllTypes",
            [
                (
                    "TestAllTypes{single_int32_wrapper: -2147483648}",
                    "single_int32_wrapper",
                    Value::Int(-2_147_483_648),
                ),
                (
                    "TestAllTypes{single_uint32_wrapper: 4294967295u}",
                    "single_uint32_wrapper",
                    Value::Uint(4_294_967_295),
                ),
                (
                    "TestAllTypes{single_float_wrapper: -9.9e-100}",
                    "single_float_wrapper",
                    Value::Double(f64::from((-9.9e-100f64) as f32)),
                ),
                (
                    "TestAllTypes{single_float_wrapper: -9.9e100}",
                    "single_float_wrapper",
                    Value::Double(f64::NEG_INFINITY),
                ),
                (
                    "TestAllTypes{single_double_wrapper: -9.9e100}",
                    "single_double_wrapper",
                    Value::Double(-9.9e100),
                ),
                (
                    "TestAllTypes{single_bool_wrapper: false}",
                    "single_bool_wrapper",
                    Value::Bool(false),
                ),
                (
                    "TestAllTypes{single_string_wrapper: ''}",
                    "single_string_wrapper",
                    Value::String(String::new()),
                ),
                (
                    "TestAllTypes{single_bytes_wrapper: b''}",
                    "single_bytes_wrapper",
                    Value::Bytes(Vec::new()),
                ),
            ],
        ),
    ] {
        for (source, field, expected_value) in cases {
            assert_eq!(
                eval(env, source),
                Value::Object {
                    type_name: type_name.to_owned(),
                    fields: vec![(field.to_owned(), expected_value)],
                },
                "{source}"
            );
        }
    }

    for (env, source) in [
        (&proto2, "TestAllTypes{single_int32_wrapper: 12345678900}"),
        (
            &proto3,
            "TestAllTypes{single_int32_wrapper: -998877665544332211}",
        ),
        (&proto2, "TestAllTypes{single_uint32_wrapper: 6111222333u}"),
        (&proto3, "TestAllTypes{single_uint32_wrapper: 6111222333u}"),
    ] {
        let error = eval_error(env, source);
        assert!(
            error.contains("range error"),
            "{source}: expected range error, got {error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_well_known_json_message_literals() {
    let env = Env::default();
    let protobuf = Env::builder().with_container("google.protobuf").build();

    // cel-spec dynamic.* treats google.protobuf.Value, ListValue, and Struct
    // as their JSON-shaped CEL values rather than ordinary field bags.
    assert_eq!(eval(&env, "google.protobuf.Value{}"), Value::Null);
    assert_eq!(
        eval(&protobuf, "Value{null_value: NullValue.NULL_VALUE}"),
        Value::Null
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{number_value: 12.5}"),
        Value::Double(12.5)
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{string_value: 'foo'}"),
        Value::String("foo".to_owned())
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{bool_value: true}"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{list_value: ['a', 3.0]}"),
        Value::List(vec![Value::String("a".to_owned()), Value::Double(3.0)])
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.Value{struct_value: {'a': 1.0, 'b': 'two'}}"
        ),
        Value::Map(vec![
            (Value::String("a".to_owned()), Value::Double(1.0)),
            (
                Value::String("b".to_owned()),
                Value::String("two".to_owned())
            ),
        ])
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.ListValue{values: [3.0, 'foo', null]}"
        ),
        Value::List(vec![
            Value::Double(3.0),
            Value::String("foo".to_owned()),
            Value::Null,
        ])
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.Struct{fields: {'uno': 1.0, 'dos': 2.0}}"
        ),
        Value::Map(vec![
            (Value::String("uno".to_owned()), Value::Double(1.0)),
            (Value::String("dos".to_owned()), Value::Double(2.0)),
        ])
    );

    for source in [
        "google.protobuf.Value{number_value: 12.5}.number_value",
        "google.protobuf.ListValue{values: [3.0, 'foo', null]}.values",
        "google.protobuf.Struct{fields: {'uno': 1.0}}.fields",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("no_matching_overload"),
            "{source}: expected no_matching_overload, got {error:?}"
        );
    }

    let invalid_struct_select =
        eval_error(&env, "google.protobuf.Struct{fields: {1: 'uno'}}.fields");
    assert!(
        invalid_struct_select.contains("bad key type"),
        "field selection must still evaluate and validate the message literal first: {invalid_struct_select:?}"
    );
}

#[test]
fn evals_cel_spec_well_known_json_field_assignments_in_test_all_types() {
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec dynamic.value_* cases assign the JSON-shaped google.protobuf
    // Value payload directly to TestAllTypes.single_value.
    for (env, type_name) in [
        (&proto2, "cel.expr.conformance.proto2.TestAllTypes"),
        (&proto3, "cel.expr.conformance.proto3.TestAllTypes"),
    ] {
        for (source, expected) in [
            ("TestAllTypes{single_value: null}", Value::Null),
            ("TestAllTypes{single_value: 7e23}", Value::Double(7e23)),
            (
                "TestAllTypes{single_value: 'baz'}",
                Value::String("baz".to_owned()),
            ),
            ("TestAllTypes{single_value: true}", Value::Bool(true)),
            (
                "TestAllTypes{single_value: {'un': 1.0, 'deux': 2.0}}",
                Value::Map(vec![
                    (Value::String("un".to_owned()), Value::Double(1.0)),
                    (Value::String("deux".to_owned()), Value::Double(2.0)),
                ]),
            ),
            (
                "TestAllTypes{single_value: ['un', 1.0]}",
                Value::List(vec![Value::String("un".to_owned()), Value::Double(1.0)]),
            ),
        ] {
            assert_eq!(
                eval(env, source),
                Value::Object {
                    type_name: type_name.to_owned(),
                    fields: vec![("single_value".to_owned(), expected)],
                },
                "{source}"
            );
        }

        assert_eq!(
            eval(env, "TestAllTypes{single_struct: {'un': 1.0}}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "single_struct".to_owned(),
                    Value::Map(vec![(Value::String("un".to_owned()), Value::Double(1.0))])
                )],
            }
        );
        assert_eq!(
            eval(env, "TestAllTypes{single_struct: {'one': 1, 'two': 2}}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "single_struct".to_owned(),
                    Value::Map(vec![
                        (Value::String("one".to_owned()), Value::Double(1.0)),
                        (Value::String("two".to_owned()), Value::Double(2.0)),
                    ])
                )],
            },
            "google.protobuf.Struct numeric fields use JSON number values"
        );
        assert_eq!(
            eval(env, "TestAllTypes{list_value: [1.0, 'one']}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "list_value".to_owned(),
                    Value::List(vec![Value::Double(1.0), Value::String("one".to_owned())])
                )],
            }
        );

        let bad_key = eval_error(env, "TestAllTypes{single_struct: {1: 'uno'}}");
        assert!(
            bad_key.contains("bad key type"),
            "expected bad key type, got {bad_key:?}"
        );
    }

    assert_eq!(eval(&proto2, "TestAllTypes{}.single_value"), Value::Null);
    assert_eq!(
        eval(&proto2, "TestAllTypes{}.single_struct"),
        Value::Map(Vec::new())
    );
    assert_eq!(
        eval(&proto2, "TestAllTypes{}.list_value"),
        Value::List(Vec::new())
    );
}

#[test]
fn evals_cel_spec_any_conversion_for_dynamic_messages() {
    let env = Env::default();
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec dynamic.any requires Any literals and bindings to expose the
    // contained protobuf message value, not the Any implementation fields.
    let proto2_message = Value::Object {
        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
        fields: vec![("single_int32".to_owned(), Value::Int(150))],
    };
    assert_eq!(
        eval(
            &env,
            "google.protobuf.Any{type_url: 'type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes', value: b'\\x08\\x96\\x01'}"
        ),
        proto2_message
    );
    let field_error = eval_error(
        &env,
        "google.protobuf.Any{type_url: 'type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes', value: b'\\x08\\x96\\x01'}.type_url",
    );
    assert!(
        field_error.contains("no_matching_overload"),
        "expected Any implementation field access to be rejected, got {field_error:?}"
    );
    let empty_error = eval_error(&env, "google.protobuf.Any{}");
    assert!(
        empty_error.contains("conversion"),
        "expected empty Any conversion error, got {empty_error:?}"
    );

    let mut activation = Activation::new();
    activation.insert(
        "x",
        Value::Object {
            type_name: "google.protobuf.Any".to_owned(),
            fields: vec![
                (
                    "type_url".to_owned(),
                    Value::String(
                        "type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                    ),
                ),
                ("value".to_owned(), Value::Bytes(vec![0x08, 0x96, 0x01])),
            ],
        },
    );
    assert_eq!(
        env.compile("x")
            .unwrap()
            .eval(&activation)
            .expect("Any binding evaluates"),
        Value::Object {
            type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
            fields: vec![("single_int32".to_owned(), Value::Int(150))],
        }
    );

    for (env, type_name) in [
        (&proto2, "cel.expr.conformance.proto2.TestAllTypes"),
        (&proto3, "cel.expr.conformance.proto3.TestAllTypes"),
    ] {
        assert_eq!(
            eval(
                env,
                "TestAllTypes{single_any: TestAllTypes{single_int32: 150}}"
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "single_any".to_owned(),
                    Value::Object {
                        type_name: "google.protobuf.Any".to_owned(),
                        fields: vec![
                            (
                                "type_url".to_owned(),
                                Value::String(format!("type.googleapis.com/{type_name}")),
                            ),
                            ("value".to_owned(), Value::Bytes(vec![0x08, 0x96, 0x01])),
                        ],
                    }
                )],
            }
        );
        assert_eq!(
            eval(
                env,
                "TestAllTypes{single_any: TestAllTypes{single_int32: 150}}.single_any"
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("single_int32".to_owned(), Value::Int(150))],
            }
        );
    }
}

#[test]
fn evals_cel_spec_proto2_extension_accessors() {
    let env = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let repeated_ext = Value::List(vec![
        Value::Object {
            type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
            fields: vec![("single_int64".to_owned(), Value::Int(1))],
        },
        Value::Object {
            type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
            fields: vec![("single_bool".to_owned(), Value::Bool(true))],
        },
    ]);
    let empty_test_all_types = Value::Object {
        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
        fields: Vec::new(),
    };
    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
            fields: vec![
                (
                    "cel.expr.conformance.proto2.int32_ext".to_owned(),
                    Value::Int(42),
                ),
                (
                    "cel.expr.conformance.proto2.nested_ext".to_owned(),
                    empty_test_all_types.clone(),
                ),
                (
                    "cel.expr.conformance.proto2.test_all_types_ext".to_owned(),
                    empty_test_all_types,
                ),
                (
                    "cel.expr.conformance.proto2.nested_enum_ext".to_owned(),
                    Value::Int(1),
                ),
                (
                    "cel.expr.conformance.proto2.repeated_test_all_types".to_owned(),
                    repeated_ext.clone(),
                ),
                (
                    "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext"
                        .to_owned(),
                    Value::Int(42),
                ),
                (
                    "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext"
                        .to_owned(),
                    Value::Int(1),
                ),
                (
                    "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types"
                        .to_owned(),
                    repeated_ext,
                ),
            ],
        },
    );

    // cel-spec proto2/proto2_ext fixtures exercise both quoted direct
    // extension field selection and the proto extension helper library.
    for source in [
        "has(msg.`cel.expr.conformance.proto2.int32_ext`)",
        "msg.`cel.expr.conformance.proto2.int32_ext` == 42",
        "msg.`cel.expr.conformance.proto2.nested_enum_ext` == cel.expr.conformance.proto2.TestAllTypes.NestedEnum.BAR",
        "msg.`cel.expr.conformance.proto2.repeated_test_all_types` == [cel.expr.conformance.proto2.TestAllTypes{single_int64: 1}, cel.expr.conformance.proto2.TestAllTypes{single_bool: true}]",
        "has(msg.`cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext`)",
        "proto.hasExt(msg, cel.expr.conformance.proto2.int32_ext)",
        "proto.getExt(msg, cel.expr.conformance.proto2.int32_ext) == 42",
        "proto.getExt(msg, cel.expr.conformance.proto2.nested_ext) == cel.expr.conformance.proto2.TestAllTypes{}",
        "proto.getExt(msg, cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext) == cel.expr.conformance.proto2.TestAllTypes.NestedEnum.BAR",
        "proto.getExt(msg, cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types) == [cel.expr.conformance.proto2.TestAllTypes{single_int64: 1}, cel.expr.conformance.proto2.TestAllTypes{single_bool: true}]",
    ] {
        assert_eq!(
            env.compile(source)
                .unwrap()
                .eval(&activation)
                .expect("proto2 extension expression evaluates"),
            Value::Bool(true),
            "{source}"
        );
    }

    assert_eq!(
        env.check(
            env.parse("proto.hasExt(msg, cel.expr.conformance.proto2.int32_ext)")
                .unwrap()
        )
        .unwrap()
        .output_type(),
        &Type::Bool
    );
    assert_eq!(
        env.check(
            env.parse("proto.getExt(msg, cel.expr.conformance.proto2.int32_ext)")
                .unwrap()
        )
        .unwrap()
        .output_type(),
        &Type::Int
    );
}

#[test]
fn evals_cel_spec_protobuf_dynamic_comparison_edges() {
    let env = Env::default();

    // cel-spec comparisons.eq_literal.eq_dyn_json_null treats the default
    // google.protobuf.Value kind as CEL null when compared dynamically.
    assert_eq!(
        eval(&env, "dyn(google.protobuf.Value{}) == null"),
        Value::Bool(true)
    );

    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();
    let any_left = r#"TestAllTypes{single_any: google.protobuf.Any{type_url: 'type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes', value: b'\020\256\366\377\377\377\377\377\377\377\001r\0041234'}}"#;
    let any_right = r#"TestAllTypes{single_any: google.protobuf.Any{type_url: 'type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes', value: b'r\0041234\020\256\366\377\377\377\377\377\377\377\001'}}"#;

    // cel-spec comparisons.eq_wrapper/ne_literal Any-unpack cases use the
    // same embedded message serialized in different field orders. Equality
    // must compare the unpacked message content, not the raw byte sequence.
    for env in [&proto2, &proto3] {
        assert_eq!(
            eval(env, &format!("{any_left} == {any_right}")),
            Value::Bool(true)
        );
        assert_eq!(
            eval(env, &format!("{any_left} != {any_right}")),
            Value::Bool(false)
        );
    }
}

#[test]
fn evals_bound_comparisons_from_activation_values() {
    let env = Env::default();
    let eval_with_x = |source: &str, x: Value| {
        let mut activation = Activation::new();
        activation.insert("x", x);
        env.compile(source).unwrap().eval(&activation).unwrap()
    };

    assert_eq!(
        eval_with_x("x > b'\\x00'", Value::Bytes(vec![0])),
        Value::Bool(false)
    );
    assert_eq!(eval_with_x("123 <= x", Value::Int(124)), Value::Bool(true));
    assert_eq!(
        eval_with_x("false < x", Value::Bool(true)),
        Value::Bool(true)
    );
    assert_eq!(
        eval_with_x("x != 9.8", Value::Double(9.8)),
        Value::Bool(false)
    );
    assert_eq!(
        eval_with_x(
            "{'a':'b','c':'d'} != x",
            Value::Map(vec![
                (Value::String("c".to_owned()), Value::String("d".to_owned())),
                (Value::String("a".to_owned()), Value::String("b".to_owned())),
            ])
        ),
        Value::Bool(false)
    );
    assert_eq!(eval_with_x("x == null", Value::Null), Value::Bool(true));
    assert_eq!(
        eval_with_x(
            "[1, 2] == x",
            Value::List(vec![Value::Int(2), Value::Int(1)])
        ),
        Value::Bool(false)
    );
    assert_eq!(
        eval_with_x("'abcd' >= x", Value::String("abc".to_owned())),
        Value::Bool(true)
    );
    assert_eq!(
        eval_with_x("999u == x", Value::Uint(1000)),
        Value::Bool(false)
    );

    let mut activation = Activation::new();
    activation.insert("x", Value::Null);
    let error = env
        .compile("null < x")
        .unwrap()
        .eval(&activation)
        .unwrap_err();
    assert_eq!(error.errors()[0].kind(), ErrorKind::Eval);
    assert!(error.errors()[0].message().contains("no such overload"));
}

#[test]
fn evals_dyn_greater_than_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(2) > 1u", true),
        ("dyn(2) > 1.0", true),
        ("dyn(2u) > 1", true),
        ("dyn(2u) > 1.0", true),
        ("dyn(2.0) > 1", true),
        ("dyn(2.0) > 1u", true),
        ("dyn(1) > 1u", false),
        ("dyn(1) > 1.0", false),
        ("dyn(1u) > 1", false),
        ("dyn(1u) > 1.0", false),
        ("dyn(1.0) > 1", false),
        ("dyn(1.0) > 1u", false),
        ("dyn(1) > 9223372036854775808u", false),
        ("dyn(-1) > 0u", false),
        ("dyn(9223372036854775807) > 9223372036854775808.0", false),
        ("dyn(-9223372036854775808) > -9223372036854775809.0", false),
        ("dyn(-9223372036854775808) > -9223372036854777857.0", true),
        ("dyn(1u) > -1", true),
        ("dyn(9223372036854775808u) > 1", true),
        ("dyn(9223372036854775807u) > -1.0", true),
        ("dyn(18446744073709551615u) > 18446744073709590000.0", false),
        ("dyn(18446744073709553665.0) > 18446744073709551615u", true),
        ("dyn(9223372036854775808.0) > 9223372036854775807", false),
        ("dyn(-9223372036854775809.0) > -9223372036854775808", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_greater_than_or_equal_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(2) >= 1u", true),
        ("dyn(2) >= 1.0", true),
        ("dyn(2u) >= 1", true),
        ("dyn(2u) >= 1.0", true),
        ("dyn(2.0) >= 1", true),
        ("dyn(2.0) >= 1u", true),
        ("dyn(0) >= 1u", false),
        ("dyn(0) >= 1.0", false),
        ("dyn(0u) >= 1", false),
        ("dyn(0u) >= 1.0", false),
        ("dyn(0.0) >= 1", false),
        ("dyn(0.0) >= 1u", false),
        ("dyn(1) >= 9223372036854775808u", false),
        ("dyn(-1) >= 0u", false),
        ("dyn(9223372036854775807) >= 9223372036854775808.0", true),
        ("dyn(9223372036854775807) >= 9223372036854777857.0", false),
        ("dyn(-9223372036854775808) >= -9223372036854775809.0", true),
        ("dyn(-9223372036854775808) >= -9223372036854777857.0", true),
        ("dyn(1u) >= -1", true),
        ("dyn(9223372036854775808u) >= 1", true),
        ("dyn(9223372036854775807u) >= -1.0", true),
        (
            "dyn(18446744073709551615u) >= 18446744073709553665.0",
            false,
        ),
        ("dyn(18446744073709553665.0) >= 18446744073709551615u", true),
        ("dyn(9223372036854775808.0) >= 9223372036854775807", true),
        ("dyn(-9223372036854775809.0) >= -9223372036854775808", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_less_than_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(1) < 2u", true),
        ("dyn(1) < 2.0", true),
        ("dyn(1u) < 2", true),
        ("dyn(1u) < 2.0", true),
        ("dyn(1.0) < 2", true),
        ("dyn(1.0) < 2u", true),
        ("dyn(1) < 1u", false),
        ("dyn(1) < 1.0", false),
        ("dyn(1u) < 1", false),
        ("dyn(1u) < 1.0", false),
        ("dyn(1.0) < 1", false),
        ("dyn(1.0) < 1u", false),
        ("dyn(1) < 9223372036854775808u", true),
        ("dyn(-1) < 0u", true),
        ("dyn(9223372036854775807) < 9223372036854775808.0", false),
        ("dyn(9223372036854775807) < 9223372036854777857.0", true),
        ("dyn(9223372036854775807) < -9223372036854777857.0", false),
        ("dyn(-9223372036854775808) < -9223372036854775809.0", false),
        ("dyn(1u) < -9223372036854775808", false),
        ("dyn(9223372036854775808u) < 1", false),
        ("dyn(18446744073709551615u) < -1.0", false),
        ("dyn(18446744073709551615u) < 18446744073709590000.0", true),
        ("dyn(18446744073709553665.0) < 18446744073709551615u", false),
        ("dyn(9223372036854775808.0) < 9223372036854775807", false),
        ("dyn(-9223372036854775809.0) < -9223372036854775808", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_less_than_or_equal_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(1) <= 2u", true),
        ("dyn(1) <= 2.0", true),
        ("dyn(1u) <= 2", true),
        ("dyn(1u) <= 2.0", true),
        ("dyn(1.0) <= 2", true),
        ("dyn(1.0) <= 2u", true),
        ("dyn(2) <= 1u", false),
        ("dyn(2) <= 1.0", false),
        ("dyn(2u) <= 1", false),
        ("dyn(2u) <= 1.0", false),
        ("dyn(2.0) <= 1", false),
        ("dyn(2.0) <= 1u", false),
        ("dyn(1) <= 9223372036854775808u", true),
        ("dyn(-1) <= 0u", true),
        ("dyn(9223372036854775807) <= 9223372036854775808.0", true),
        ("dyn(-9223372036854775808) <= -9223372036854775809.0", true),
        ("dyn(-9223372036854775808) <= -9223372036854777857.0", false),
        ("dyn(1u) <= -9223372036854775808", false),
        ("dyn(9223372036854775808u) <= 1", false),
        ("dyn(18446744073709551615u) <= -1.0", false),
        ("dyn(18446744073709551615u) <= 18446744073709590000.0", true),
        (
            "dyn(18446744073709553665.0) <= 18446744073709551615u",
            false,
        ),
        ("dyn(9223372036854775808.0) <= 9223372036854775807", true),
        ("dyn(-9223372036854775809.0) <= -9223372036854775808", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_membership_selectors_and_string_receiver_methods() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "x",
        Value::Map(vec![(Value::String("name".to_owned()), Value::Int(1024))]),
    );

    assert_eq!(eval(&env, "3 in [5, 4, 3, 2, 1]"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'hawaiian' in ['meat', 'veggie']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "3.0 in {1: 1, 2: 2, 3u: 3}"), Value::Bool(true));
    assert_eq!(eval(&env, "'empty' in []"), Value::Bool(false));
    assert_eq!(
        eval(&env, "'elem' in ['elem', 'elemA', 'elemB']"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'not' in ['elem1', 'elem2', 'elem3']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'elem' in [1, 'elem', 2]"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'elem' in [1u, 'str', 2, b'bytes']"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'empty' in {}"), Value::Bool(false));
    assert_eq!(
        eval(&env, "'key' in {'key':'1', 'other':'2'}"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'key' in {'lock':1, 'gate':2}"),
        Value::Bool(false)
    );
    assert_eq!(eval(&env, "'key' in {3:3.0, 'key':2u}"), Value::Bool(true));
    assert_eq!(
        eval(&env, "'key' in {1u:'str', 2:b'bytes'}"),
        Value::Bool(false)
    );
    assert_eq!(
        env.compile("x.name").unwrap().eval(&activation).unwrap(),
        Value::Int(1024)
    );
    assert_eq!(eval(&env, "{'while': 1}.while"), Value::Int(1));
    assert_eq!(eval(&env, "'foobar'.startsWith('foo')"), Value::Bool(true));
    assert_eq!(eval(&env, "'foobar'.endsWith('foo')"), Value::Bool(false));
    assert_eq!(eval(&env, "'Straße'.contains('aß')"), Value::Bool(true));
    assert_eq!(eval(&env, "'hubba'.matches('ubb')"), Value::Bool(true));
    assert_eq!(eval(&env, "''.matches('foo|bar')"), Value::Bool(false));
    assert_eq!(eval(&env, "'cows'.matches('')"), Value::Bool(true));
    assert_eq!(eval(&env, "'grey'.matches('gr(a|e)y')"), Value::Bool(true));
    assert_eq!(eval(&env, "'mañana'.matches('a+ñ+a+')"), Value::Bool(true));
    assert_eq!(
        eval(
            &env,
            "'\\U0001F431\\U0001F600\\U0001F600'.matches('(a|\\U0001F600){2}')"
        ),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "'a' + 'ÿ' + '\\U0001F431'"),
        Value::String("aÿ🐱".to_owned())
    );
    assert_eq!(
        eval(&env, "b'abc' + b'def'"),
        Value::Bytes(b"abcdef".to_vec())
    );
}

#[test]
fn evals_map_has_and_quoted_field_selectors_from_cel_spec() {
    let env = Env::default();

    // These cases mirror cel-spec's fields.textproto map_has and
    // quoted_map_fields sections. `has` must inspect field presence without
    // turning absent map keys into ordinary evaluation errors.
    for (source, expected) in [
        ("has({'a': 1, 'b': 2}.a)", true),
        ("has({'a': 1, 'b': 2}.c)", false),
        ("has({}.a)", false),
        ("{'/api/v1': true, '/api/v2': false}.`/api/v1`", true),
        (
            "{'content-type': 'application/json', 'content-length': 145}.`content-type` == 'application/json'",
            true,
        ),
        ("has({'/api/v1': true, '/api/v2': false}.`/api/v3`)", false),
        (
            "has({'content-type': 'application/json', 'content-length': 145}.`content-type`)",
            true,
        ),
        ("has({'foo.txt': 32, 'bar.csv': 1024}.`foo.txt`)", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    assert_eq!(
        eval(&env, "{'foo.txt': 32, 'bar.csv': 1024}.`foo.txt`"),
        Value::Int(32)
    );
}

#[test]
fn evals_explicit_message_literals_and_parse_whitespace_from_cel_spec() {
    let env = Env::default();

    // cel-spec parse.repeat.message_literal selects an explicitly initialized
    // protobuf field. Descriptor-free defaults below are intentionally scoped
    // to the proto3 conformance messages used by parser/proto empty-field
    // fixtures.
    assert_eq!(
        eval(
            &env,
            "TestAllTypes{single_int32: 5, single_sint64: 30}.single_sint64",
        ),
        Value::Int(30)
    );

    // cel-spec parse.struct_field_names allows reserved identifiers as message
    // field names as long as the grammar position is a struct field.
    assert_eq!(
        eval(&env, "TestAllTypes{as: true, while: false}.as"),
        Value::Bool(true)
    );

    let namespaced = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();
    assert_eq!(
        eval(
            &namespaced,
            "TestAllTypes{single_float: 3.1416}.single_float",
        ),
        Value::Double(f64::from(f32::from_bits(0x4049_0ff9)))
    );

    // cel-spec parse.struct_field_names compares the object literal result
    // against the fully-qualified protobuf message name from the environment
    // container even when the CEL source uses an unqualified type name.
    assert_eq!(
        eval(&namespaced, "TestAllTypes{as: true}"),
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: vec![("as".to_owned(), Value::Bool(true))],
        }
    );
    let imported = Env::builder()
        .with_type_import("cel.expr.conformance.proto3.TestAllTypes")
        .build();
    assert_eq!(
        eval(&imported, "TestAllTypes{single_int64: 7}.single_int64"),
        Value::Int(7)
    );

    // cel-spec parse.nest.message_literal and parse.repeat.select exercise
    // default proto3 message/scalar selection through deeply nested message
    // literals. The explicitly initialized child payload is not selected by
    // the outer `.payload` expression, so the proto3 default int64 is returned.
    let nested_payload = "NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{child: NestedTestAllTypes{payload: TestAllTypes{single_int64: 137}}}}}}}}}}}}.payload.single_int64";
    assert_eq!(eval(&namespaced, nested_payload), Value::Int(0));
    assert_eq!(
        eval(
            &namespaced,
            "NestedTestAllTypes{}.child.child.child.child.child.child.child.child.child.child.payload.single_int32"
        ),
        Value::Int(0)
    );

    // cel-spec proto3.empty_field and dynamic.* unset-field cases define the
    // default values for the currently modeled descriptor-free proto3 fields.
    for (source, expected) in [
        ("TestAllTypes{}.single_fixed32", Value::Uint(0)),
        ("TestAllTypes{}.single_nested_message.bb", Value::Int(0)),
        ("TestAllTypes{}.repeated_int64", Value::List(Vec::new())),
        (
            "TestAllTypes{}.repeated_nested_enum",
            Value::List(Vec::new()),
        ),
        (
            "TestAllTypes{}.repeated_nested_message",
            Value::List(Vec::new()),
        ),
        ("TestAllTypes{}.map_string_string", Value::Map(Vec::new())),
        ("TestAllTypes{}.map_bool_int64", Value::Map(Vec::new())),
        ("TestAllTypes{}.map_int32_enum", Value::Map(Vec::new())),
        ("TestAllTypes{}.list_value", Value::List(Vec::new())),
        ("TestAllTypes{}.single_struct", Value::Map(Vec::new())),
        ("TestAllTypes{}.single_value", Value::Null),
    ] {
        assert_eq!(eval(&namespaced, source), expected, "{source}");
    }

    // cel-spec parse.whitespace/comments permit whitespace and line comments
    // between any tokens, including absolute type names and message literals.
    let spaced = "[ . cel. expr .conformance. proto3. TestAllTypes { single_int64 : int ( 17 ) } . single_int64 ] [ 0 ] == ( 18 - 1 ) && ! false ? 1 : 2";
    assert_eq!(eval(&env, spaced), Value::Int(1));

    let commented = "[// @\n.// @\ncel.// @\nexpr// @\n.conformance.// @\nproto3.// @\nTestAllTypes// @\n{// @\nsingle_int64// @\n:// @\nint// @\n(// @\n17// @\n)// @\n}// @\n.// @\nsingle_int64// @\n]// @\n[// @\n0// @\n]// @\n==// @\n(// @\n18// @\n-// @\n1// @\n)// @\n&&// @\n!// @\nfalse// @\n?// @\n1// @\n:// @\n2";
    assert_eq!(eval(&env, commented), Value::Int(1));
}

#[test]
fn evals_cel_spec_proto2_empty_field_defaults() {
    let env = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();

    // cel-spec proto2.empty_field defines descriptor-backed defaults for
    // absent proto2 fields. Keep these assertions limited to the conformance
    // TestAllTypes fixtures until the protobuf descriptor layer is real.
    for (source, expected) in [
        ("TestAllTypes{}.single_int32", Value::Int(-32)),
        ("TestAllTypes{}.single_fixed32", Value::Uint(0)),
        (
            "TestAllTypes{}.single_nested_message",
            Value::Object {
                type_name: "cel.expr.conformance.proto2.TestAllTypes.NestedMessage".to_owned(),
                fields: Vec::new(),
            },
        ),
        ("TestAllTypes{}.single_nested_message.bb", Value::Int(0)),
        ("TestAllTypes{}.repeated_int64", Value::List(Vec::new())),
        (
            "TestAllTypes{}.repeated_nested_message",
            Value::List(Vec::new()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_cel_spec_legacy_enum_conformance_values() {
    for (container, type_name) in [
        (
            "cel.expr.conformance.proto2",
            "cel.expr.conformance.proto2.TestAllTypes",
        ),
        (
            "cel.expr.conformance.proto3",
            "cel.expr.conformance.proto3.TestAllTypes",
        ),
    ] {
        let env = Env::builder().with_container(container).build();

        // cel-spec doc/langdef maps protobuf enum values to CEL int values in
        // the legacy conformance sections. These assertions mirror the
        // enums.legacy_proto{2,3} literal, comparison, arithmetic, and type
        // cases before they are promoted in the native runner.
        assert_eq!(eval(&env, "GlobalEnum.GAZ"), Value::Int(2));
        assert_eq!(eval(&env, "TestAllTypes.NestedEnum.BAR"), Value::Int(1));
        assert_eq!(eval(&env, "GlobalEnum.GAR == 1"), Value::Bool(true));
        assert_eq!(eval(&env, "TestAllTypes.NestedEnum.BAR + 3"), Value::Int(4));
        assert_eq!(
            eval(&env, "type(GlobalEnum.GOO)"),
            Value::Type("int".to_owned())
        );
        assert_eq!(
            eval(&env, "type(TestAllTypes.NestedEnum.BAZ)"),
            Value::Type("int".to_owned())
        );

        assert_eq!(eval(&env, "TestAllTypes{}.standalone_enum"), Value::Int(0));
        assert_eq!(
            eval(&env, "type(TestAllTypes{}.standalone_enum)"),
            Value::Type("int".to_owned())
        );
        assert_eq!(
            env.check(env.parse("GlobalEnum.GAZ").unwrap())
                .unwrap()
                .output_type(),
            &Type::Int
        );
        assert_eq!(
            env.check(env.parse("TestAllTypes.NestedEnum.BAR").unwrap())
                .unwrap()
                .output_type(),
            &Type::Int
        );
        assert_eq!(
            eval(&env, "TestAllTypes{}.repeated_nested_enum"),
            Value::List(Vec::new())
        );
        assert_eq!(
            eval(
                &env,
                "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAZ}",
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("standalone_enum".to_owned(), Value::Int(2))],
            }
        );
        assert_eq!(
            eval(&env, "TestAllTypes{standalone_enum: 1}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("standalone_enum".to_owned(), Value::Int(1))],
            }
        );
        assert_eq!(
            eval(
                &env,
                "TestAllTypes{repeated_nested_enum: [TestAllTypes.NestedEnum.FOO, TestAllTypes.NestedEnum.BAR]}",
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "repeated_nested_enum".to_owned(),
                    Value::List(vec![Value::Int(0), Value::Int(1)])
                )],
            }
        );
        assert_eq!(
            eval(
                &env,
                "0 in TestAllTypes{repeated_nested_enum: [TestAllTypes.NestedEnum.FOO, TestAllTypes.NestedEnum.BAR]}.repeated_nested_enum",
            ),
            Value::Bool(true)
        );
        assert_eq!(
            eval(
                &env,
                "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.FOO}.standalone_enum in [0]",
            ),
            Value::Bool(true)
        );

        for source in [
            "TestAllTypes{standalone_enum: 5000000000}",
            "TestAllTypes{standalone_enum: -7000000000}",
        ] {
            let error = eval_error(&env, source);
            assert!(
                error.contains("range"),
                "{container} {source}: expected enum range error, got {error:?}"
            );
        }
    }
}

#[test]
fn evals_cel_spec_strong_enum_conformance_values() {
    for (container, type_name) in [
        (
            "cel.expr.conformance.proto2",
            "cel.expr.conformance.proto2.TestAllTypes",
        ),
        (
            "cel.expr.conformance.proto3",
            "cel.expr.conformance.proto3.TestAllTypes",
        ),
    ] {
        let env = Env::builder()
            .with_container(container)
            .with_proto_enum_semantics(ProtoEnumSemantics::Strong)
            .build();
        let global_enum = format!("{container}.GlobalEnum");
        let nested_enum = format!("{container}.TestAllTypes.NestedEnum");

        // cel-spec enums.strong_proto{2,3} treats protobuf enum constants as
        // distinct enum-typed values while preserving explicit int conversion.
        assert_eq!(
            eval(&env, "GlobalEnum.GAZ"),
            Value::Enum {
                type_name: global_enum.clone(),
                value: 2,
            }
        );
        assert_eq!(
            eval(&env, "TestAllTypes.NestedEnum.BAR"),
            Value::Enum {
                type_name: nested_enum.clone(),
                value: 1,
            }
        );
        assert_eq!(
            eval(&env, "GlobalEnum.GAR == GlobalEnum.GAR"),
            Value::Bool(true)
        );
        assert_eq!(
            eval(&env, "GlobalEnum.GAR == GlobalEnum.GAZ"),
            Value::Bool(false)
        );
        assert_eq!(
            eval(&env, "type(GlobalEnum.GOO)"),
            Value::Type(global_enum.clone())
        );
        assert_eq!(
            eval(&env, "type(TestAllTypes.NestedEnum.BAZ)"),
            Value::Type(nested_enum.clone())
        );

        assert_eq!(
            eval(&env, "TestAllTypes{}.standalone_enum"),
            Value::Enum {
                type_name: nested_enum.clone(),
                value: 0,
            }
        );
        assert_eq!(
            eval(&env, "type(TestAllTypes{}.standalone_enum)"),
            Value::Type(nested_enum.clone())
        );
        assert_eq!(
            eval(
                &env,
                "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAZ}",
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "standalone_enum".to_owned(),
                    Value::Enum {
                        type_name: nested_enum.clone(),
                        value: 2,
                    }
                )],
            }
        );
        assert_eq!(eval(&env, "int(GlobalEnum.GAZ)"), Value::Int(2));
        assert_eq!(
            eval(&env, "TestAllTypes.NestedEnum(2)"),
            Value::Enum {
                type_name: nested_enum.clone(),
                value: 2,
            }
        );
        assert_eq!(
            eval(&env, "GlobalEnum(-33)"),
            Value::Enum {
                type_name: global_enum.clone(),
                value: -33,
            }
        );
        assert_eq!(
            eval(&env, "TestAllTypes.NestedEnum('BAZ')"),
            Value::Enum {
                type_name: nested_enum,
                value: 2,
            }
        );

        for source in [
            "TestAllTypes.NestedEnum(5000000000)",
            "TestAllTypes.NestedEnum(-7000000000)",
        ] {
            let error = eval_error(&env, source);
            assert!(
                error.contains("range"),
                "{container} {source}: expected enum range error, got {error:?}"
            );
        }
        let invalid = eval_error(&env, "TestAllTypes.NestedEnum('BLETCH')");
        assert!(
            invalid.contains("invalid"),
            "{container}: expected invalid enum name error, got {invalid:?}"
        );
    }
}

#[test]
fn evals_cel_spec_protobuf_has_presence_edges() {
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec proto2.has and proto3.has define protobuf presence rather than
    // raw descriptor-free object field existence. Empty repeated/map fields
    // are absent, proto2 enum fields are present when explicitly set even to
    // their default value, and proto3 scalar enum fields set to zero remain
    // absent outside oneof fields.
    let proto2_cases = [
        ("has(TestAllTypes{}.repeated_int32)", false),
        ("has(TestAllTypes{repeated_int32: []}.repeated_int32)", false),
        ("has(TestAllTypes{repeated_int32: [1]}.repeated_int32)", true),
        ("has(TestAllTypes{}.map_string_string)", false),
        ("has(TestAllTypes{map_string_string: {}}.map_string_string)", false),
        (
            "has(TestAllTypes{map_string_string: {'one': 'uno'}}.map_string_string)",
            true,
        ),
        ("has(TestAllTypes{}.standalone_enum)", false),
        (
            "has(TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAR}.standalone_enum)",
            true,
        ),
        (
            "has(TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.FOO}.standalone_enum)",
            true,
        ),
        (
            "has(TestAllTypes{single_nested_enum: TestAllTypes.NestedEnum.BAZ}.single_nested_message)",
            false,
        ),
        (
            "has(TestAllTypes{single_nested_enum: TestAllTypes.NestedEnum.FOO}.single_nested_enum)",
            true,
        ),
    ];
    let proto3_cases = [
        ("has(TestAllTypes{}.repeated_int32)", false),
        ("has(TestAllTypes{repeated_int32: []}.repeated_int32)", false),
        ("has(TestAllTypes{repeated_int32: [1]}.repeated_int32)", true),
        ("has(TestAllTypes{}.map_string_string)", false),
        ("has(TestAllTypes{map_string_string: {}}.map_string_string)", false),
        (
            "has(TestAllTypes{map_string_string: {'one': 'uno'}}.map_string_string)",
            true,
        ),
        ("has(TestAllTypes{single_int32: 16}.single_int32)", true),
        ("has(TestAllTypes{single_int32: 0}.single_int32)", false),
        ("has(TestAllTypes{}.standalone_enum)", false),
        (
            "has(TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAR}.standalone_enum)",
            true,
        ),
        (
            "has(TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.FOO}.standalone_enum)",
            false,
        ),
        (
            "has(TestAllTypes{single_nested_enum: TestAllTypes.NestedEnum.BAZ}.single_nested_message)",
            false,
        ),
        (
            "has(TestAllTypes{single_nested_enum: TestAllTypes.NestedEnum.FOO}.single_nested_enum)",
            true,
        ),
    ];

    for (env, cases) in [
        (&proto2, proto2_cases.as_slice()),
        (&proto3, proto3_cases.as_slice()),
    ] {
        for (source, expected) in cases {
            assert_eq!(eval(env, source), Value::Bool(*expected), "{source}");
        }
    }

    for env in [&proto2, &proto3] {
        let error = eval_error(env, "has(TestAllTypes{}.no_such_field)");
        assert!(
            error.contains("no_such_field"),
            "expected unknown protobuf field error, got {error:?}"
        );
    }
}

/// Confirming test for the `descriptor_metadata_extraction` slice's claim that proto2 map-field
/// presence follows non-empty-collection semantics (CEL spec: a map field is present iff its
/// collection is non-empty, regardless of proto2 singular-field presence rules).
///
/// The corpus exercises this via proto2/has/map_one, map_many, map_none_explicit, and
/// map_none_implicit (`map_string_string` field). This test localizes the same claim to this slice
/// using `map_string_int32`, confirming that both non-empty (has()=true) and absent (has()=false)
/// cases work for proto2 map fields.
///
/// The conformance schema has no proto2 `required` message-typed field (the only `required` field
/// in the schema is `required_int32: int32` in `TestRequired`), so required-field presence
/// coverage is complete for the available proto types.
#[test]
fn descriptor_metadata_extraction_proto2_map_field_presence_semantics() {
    // proto2 container: `map_string_int32` is a map<string,int32> field.
    // CEL spec presence for map fields: has() == true iff the map is non-empty.
    // This is non-empty-collection semantics, not proto2 explicit-presence semantics.
    let proto2 = Env::builder()
        .with_container("cel.expr.conformance.proto2")
        .build();

    // Non-empty map → has() returns true (CEL spec: map presence = non-empty collection).
    assert_eq!(
        eval(
            &proto2,
            r#"has(TestAllTypes{map_string_int32: {'key': 1}}.map_string_int32)"#
        ),
        Value::Bool(true),
        "proto2 non-empty map field must have presence (non-empty-collection semantics)"
    );

    // Absent map (field omitted) → has() returns false (no entries = not present).
    assert_eq!(
        eval(&proto2, "has(TestAllTypes{}.map_string_int32)"),
        Value::Bool(false),
        "proto2 absent map field must not have presence (non-empty-collection semantics)"
    );

    // Explicitly empty map → has() returns false (empty collection = not present).
    assert_eq!(
        eval(
            &proto2,
            "has(TestAllTypes{map_string_int32: {}}.map_string_int32)"
        ),
        Value::Bool(false),
        "proto2 explicitly empty map field must not have presence (non-empty-collection semantics)"
    );
}

#[test]
fn evals_qualified_identifier_resolution_from_cel_spec() {
    let env = Env::default();

    let mut namespace_qualified = Activation::new();
    namespace_qualified.insert("x.y", Value::Bool(true));
    assert_eq!(
        env.compile("x.y")
            .unwrap()
            .eval(&namespace_qualified)
            .unwrap(),
        Value::Bool(true)
    );

    let mut qualified = Activation::new();
    qualified.insert("a.b.c", Value::String("yeah".to_owned()));
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&qualified).unwrap(),
        Value::String("yeah".to_owned())
    );

    let mut map_prefix = Activation::new();
    map_prefix.insert(
        "a.b",
        Value::Map(vec![(
            Value::String("c".to_owned()),
            Value::String("yeah".to_owned()),
        )]),
    );
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&map_prefix).unwrap(),
        Value::String("yeah".to_owned())
    );

    map_prefix.insert("a.b.c", Value::String("longest".to_owned()));
    assert_eq!(
        env.compile("a.b.c").unwrap().eval(&map_prefix).unwrap(),
        Value::String("longest".to_owned())
    );

    let mut list_prefix = Activation::new();
    list_prefix.insert(
        "a.b",
        Value::List(vec![Value::String("pancakes".to_owned())]),
    );
    assert!(
        eval_error_with_activation(&env, "a.b.pancakes", &list_prefix).contains(
            "type 'list_type:<elem_type:<primitive:STRING > > ' does not support field selection"
        )
    );

    let mut int_binding = Activation::new();
    int_binding.insert("a", Value::Int(15));
    assert!(eval_error_with_activation(&env, "a.pancakes", &int_binding)
        .contains("type 'int64_type' does not support field selection"));

    assert!(eval_error(&env, "{3.3:15.15, 1.0: 5}[1.0]").contains("unsupported key type"));
    assert!(eval_error(&env, "{null:false}[null]").contains("unsupported key type"));
    assert!(eval_error(&env, "{'k':'v1', 'k':'v2'}").contains("Failed with repeated key"));
    assert!(eval_error(&env, "{1:'v1', 1u:'v2'}").contains("Failed with repeated key"));
}

#[test]
fn string_extension_type_errors_report_no_such_overload() {
    let env = Env::default();

    for source in [
        "42.charAt(2) == ''",
        "'hello'.charAt(true) == ''",
        "24.indexOf('2') == 0",
        "42.indexOf('4', 0) == 0",
        "'hello'.indexOf(true) == 1",
        "'42'.indexOf(4, 0) == 0",
        "'42'.indexOf('4', '0') == 0",
        "'42'.indexOf('4', 0, 1) == 0",
        "42.replace(2, 1) == '41'",
        "'42'.replace(2, 1) == '41'",
        "'42'.replace('2', 1) == '41'",
        "42.replace('2', '1', 1) == '41'",
        "'42'.replace(2, '1', 1) == '41'",
        "'42'.replace('2', 1, 1) == '41'",
        "'42'.replace('2', '1', '1') == '41'",
        "'42'.replace('2', '1', 1, false) == '41'",
        "42.split('2') == ['4']",
        "42.split('') == ['4', '2']",
        "42.split('2', '1') == ['4']",
        "'42'.split(2) == ['4']",
        "'42'.split(2, 1) == ['4']",
        "'42'.split('2', '1') == ['4']",
        "'42'.split('2', 1, 1) == ['4']",
        "'hello'.substring(1, 2, 3) == ''",
        "30.substring(true, 3) == ''",
        "'tacocat'.substring(true, 3) == ''",
        "'tacocat'.substring(0, false) == ''",
    ] {
        // These cases historically failed at runtime with no_such_overload;
        // checker-time validation may catch the same incompatibility earlier
        // with a "no matching overload" diagnostic. Either source of the
        // error is acceptable for this regression check.
        let error = match env.compile(source) {
            Ok(program) => program
                .eval(&Activation::new())
                .err()
                .map(|set| {
                    set.errors()
                        .iter()
                        .map(|error| error.message())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            Err(set) => set
                .errors()
                .iter()
                .map(|error| error.message())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        assert!(
            error.contains("no_such_overload") || error.contains("no matching overload"),
            "{source}: expected a no-overload diagnostic, got {error}"
        );
    }
}

#[test]
fn evals_cel_spec_string_extension_scalar_methods() {
    let env = Env::default();

    // These assertions mirror cel-spec string_ext.textproto cases for the
    // scalar string extension methods that do not require list formatting or
    // namespace libraries.
    for (source, expected) in [
        ("'tacocat'.charAt(3)", Value::String("o".to_owned())),
        ("'tacocat'.charAt(7)", Value::String(String::new())),
        (
            "'©αT'.charAt(0) == '©' && '©αT'.charAt(1) == 'α' && '©αT'.charAt(2) == 'T'",
            Value::Bool(true),
        ),
        ("'TacoCat'.lowerAscii() == 'tacocat'", Value::Bool(true)),
        ("'TacoCÆt'.lowerAscii() == 'tacocÆt'", Value::Bool(true)),
        (
            "'TacoCÆt Xii'.lowerAscii() == 'tacocÆt xii'",
            Value::Bool(true),
        ),
        ("'tacoCat'.upperAscii() == 'TACOCAT'", Value::Bool(true)),
        ("'tacoCαt'.upperAscii() == 'TACOCαT'", Value::Bool(true)),
        (
            "'TacoCÆt Xii'.upperAscii() == 'TACOCÆT XII'",
            Value::Bool(true),
        ),
        ("'tacocat'.substring(4) == 'cat'", Value::Bool(true)),
        ("'tacocat'.substring(7) == ''", Value::Bool(true)),
        ("'tacocat'.substring(0, 4) == 'taco'", Value::Bool(true)),
        ("'tacocat'.substring(4, 4) == ''", Value::Bool(true)),
        ("'ta©o©αT'.substring(2, 6) == '©o©α'", Value::Bool(true)),
        ("'ta©o©αT'.substring(7, 7) == ''", Value::Bool(true)),
        (r#"' \f\n\r\t\vtext  '.trim() == 'text'"#, Value::Bool(true)),
        (
            r#"'\u0085\u00a0\u1680text'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'text\u2000\u2001\u2002\u2003\u2004\u2004\u2006\u2007\u2008\u2009'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'\u200atext\u2028\u2029\u202F\u205F\u3000'.trim() == 'text'"#,
            Value::Bool(true),
        ),
        (
            r#"'\u180etext\u200b\u200c\u200d\u2060\ufeff'.trim() == '\u180etext\u200b\u200c\u200d\u2060\ufeff'"#,
            Value::Bool(true),
        ),
        ("''.reverse() == ''", Value::Bool(true)),
        ("'☺'.reverse() == '☺'", Value::Bool(true)),
        ("'Ta©oCαt'.reverse() == 'tαCo©aT'", Value::Bool(true)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_cel_spec_strings_quote_extension() {
    let env = Env::default();

    // These cases mirror the string_ext/quote section and pin CEL's quoted
    // literal spelling for control characters, quotes, slashes, and printable
    // Unicode.
    for (source, expected) in [
        (r#"strings.quote("first\nsecond")"#, r#""first\nsecond""#),
        (r#"strings.quote("bell\a")"#, r#""bell\a""#),
        (r#"strings.quote("\bbackspace")"#, r#""\bbackspace""#),
        (r#"strings.quote("\fform feed")"#, r#""\fform feed""#),
        (
            r#"strings.quote("carriage \r return")"#,
            r#""carriage \r return""#,
        ),
        (
            r#"strings.quote("horizontal tab\t")"#,
            r#""horizontal tab\t""#,
        ),
        (
            r#"strings.quote("vertical \v tab")"#,
            r#""vertical \v tab""#,
        ),
        (
            r#"strings.quote("double \\ slash")"#,
            r#""double \\ slash""#,
        ),
        (r#"strings.quote("ends with \\")"#, r#""ends with \\""#),
        (r#"strings.quote("\\ starts with")"#, r#""\\ starts with""#),
        (
            r#"strings.quote("mid string \" quote")"#,
            r#""mid string \" quote""#,
        ),
        (
            r#"strings.quote("printable unicode😀")"#,
            r#""printable unicode😀""#,
        ),
        (r#"strings.quote("завтра")"#, r#""завтра""#),
        (r#"strings.quote("")"#, r#""""#),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned()),
            "{source}"
        );
    }
}

#[test]
fn evals_cel_spec_string_format_extension_core_clauses() {
    let env = Env::default();

    // These cases mirror the string_ext.format conformance section. This
    // first slice covers literal templates, escaped percent signs, primitive
    // string substitution, integer formatting clauses, and CEL's fixed/science
    // floating-point spellings.
    for (source, expected) in [
        (r#""no substitution".format([])"#, "no substitution"),
        (r#""%% and also %%".format([])"#, "% and also %"),
        (
            r#""str is %s and some more".format(["filler"])"#,
            "str is filler and some more",
        ),
        (r#""%%%s%%".format(["text"])"#, "%text%"),
        (
            r#""%d %d %d, %s %s %s".format([1, 2, 3, "A", "B", "C"])"#,
            "1 2 3, A B C",
        ),
        (
            r#""this is 5 in binary: %b".format([5])"#,
            "this is 5 in binary: 101",
        ),
        (
            r#""unsigned 64 in binary: %b".format([uint(64)])"#,
            "unsigned 64 in binary: 1000000",
        ),
        (
            r#""bit set from bool: %b".format([true])"#,
            "bit set from bool: 1",
        ),
        (r#""%o".format([11])"#, "13"),
        (
            r#""%x is 20 in hexadecimal".format([30])"#,
            "1e is 20 in hexadecimal",
        ),
        (
            r#""%X is 20 in hexadecimal".format([30])"#,
            "1E is 20 in hexadecimal",
        ),
        (
            r#""%x".format(["Hello world!"])"#,
            "48656c6c6f20776f726c6421",
        ),
        (r#""%X".format([b"byte string"])"#, "6279746520737472696E67"),
        (r#""%.3f".format([1.2345])"#, "1.234"),
        (r#""%f".format([2.71828])"#, "2.718280"),
        (r#""%.0f".format([2.5])"#, "2"),
        (r#""%.5f".format([-1.2])"#, "-1.20000"),
        (r#""%.6e".format([1052.032911275])"#, "1.052033e+03"),
        (r#""%e".format([3u])"#, "3.000000e+00"),
        (r#""%s".format([type("test string")])"#, "string"),
        (r#""%s".format([null])"#, "null"),
        (r#""%d".format([double("NaN")])"#, "NaN"),
        (r#""%e".format([double("-Infinity")])"#, "-Infinity"),
        (
            r#""%s".format([[6, 4.2, "a string"]])"#,
            "[6, 4.2, a string]",
        ),
        (
            r#""%s".format([{1: "value1", uint(2): "value2", true: double("NaN")}])"#,
            "{1: value1, 2: value2, true: NaN}",
        ),
    ] {
        assert_eq!(
            eval(&env, source),
            Value::String(expected.to_owned()),
            "{source}"
        );
    }

    let mut activation = Activation::new();
    activation.insert("str_var", Value::String("%%%s%%".to_owned()));
    assert_eq!(
        env.compile(r#"str_var.format(["text"])"#)
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::String("%text%".to_owned())
    );

    assert!(eval_error(&env, r#""%a".format([1])"#).contains("unrecognized formatting clause"));
    assert!(eval_error(&env, r#""%d %d %d".format([0, 1])"#).contains("index 2 out of range"));
    assert!(
        eval_error(&env, r#""string is %b".format(["abc"])"#).contains("only integers and bools")
    );
    assert!(eval_error(&env, r#""double is %x".format([0.5])"#)
        .contains("only integers, byte buffers, and strings"));
    assert!(eval_error(
        &env,
        r#""object is %s".format([cel.expr.conformance.proto3.TestAllTypes{}])"#
    )
    .contains("cel.expr.conformance.proto3.TestAllTypes"));
}

#[test]
fn evals_cel_spec_math_extension_scalar_functions() {
    let env = Env::default();

    // These cases mirror math_ext scalar functions: rounding functions accept
    // doubles only, abs/sign preserve the numeric domain, and predicates report
    // IEEE-754 NaN/infinity/finite state.
    for (source, expected) in [
        ("math.abs(1u)", Value::Uint(1)),
        ("math.abs(-11)", Value::Int(11)),
        ("math.abs(-11.5)", Value::Double(11.5)),
        ("math.sign(100u)", Value::Uint(1)),
        ("math.sign(0u)", Value::Uint(0)),
        ("math.sign(-11)", Value::Int(-1)),
        ("math.sign(0)", Value::Int(0)),
        ("math.sign(100.5)", Value::Double(1.0)),
        ("math.sign(-32.0)", Value::Double(-1.0)),
        ("math.sign(0.0)", Value::Double(0.0)),
        ("math.ceil(-1.2)", Value::Double(-1.0)),
        ("math.ceil(1.2)", Value::Double(2.0)),
        ("math.floor(-1.2)", Value::Double(-2.0)),
        ("math.floor(1.2)", Value::Double(1.0)),
        ("math.sqrt(81)", Value::Double(9.0)),
        ("math.sqrt(81u)", Value::Double(9.0)),
        ("math.sqrt(81.0)", Value::Double(9.0)),
        ("math.round(-1.6)", Value::Double(-2.0)),
        ("math.round(-1.4)", Value::Double(-1.0)),
        ("math.round(-1.5)", Value::Double(-2.0)),
        ("math.round(1.2)", Value::Double(1.0)),
        ("math.round(1.5)", Value::Double(2.0)),
        ("math.trunc(-1.2)", Value::Double(-1.0)),
        ("math.trunc(1.2)", Value::Double(1.0)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "math.isNaN(0.0/0.0)",
        "!math.isNaN(1.0/0.0)",
        "math.isInf(1.0/0.0)",
        "!math.isInf(0.0/0.0)",
        "math.isFinite(1.0/1.5)",
        "!math.isFinite(0.0/0.0)",
        "!math.isFinite(-1.0/0.0)",
        "math.isNaN(math.round(0.0/0.0))",
        "math.isNaN(math.trunc(0.0/0.0))",
        "math.isNaN(math.sign(0.0/0.0))",
        "math.isNaN(math.sqrt(-1))",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }

    assert!(eval_error(&env, "math.abs(-9223372036854775808)").contains("overflow"));
    assert!(eval_error(&env, "math.sqrt(dyn(true))").contains("no such overload"));
    assert!(eval_error(&env, "math.ceil(dyn(1))").contains("no such overload"));
    assert!(eval_error(&env, "math.sign(dyn(true))").contains("no such overload"));
    assert!(eval_error(&env, "math.isNaN(dyn(true))").contains("no such overload"));
}

#[test]
fn evals_cel_spec_math_extension_bit_functions() {
    let env = Env::default();

    // math_ext bit functions operate on homogeneous int or uint arguments and
    // use logical right shift for signed integers, as required by the CEL
    // extension conformance fixtures.
    for (source, expected) in [
        ("math.bitAnd(1, 2)", Value::Int(0)),
        ("math.bitAnd(1, -1)", Value::Int(1)),
        ("math.bitAnd(1u, 3u)", Value::Uint(1)),
        ("math.bitOr(4, -2)", Value::Int(-2)),
        ("math.bitOr(1u, 4u)", Value::Uint(5)),
        ("math.bitXor(4, -2)", Value::Int(-6)),
        ("math.bitXor(1u, 3u)", Value::Uint(2)),
        ("math.bitNot(1)", Value::Int(-2)),
        ("math.bitNot(0u)", Value::Uint(u64::MAX)),
        ("math.bitShiftLeft(1, 2)", Value::Int(4)),
        ("math.bitShiftLeft(1, 200)", Value::Int(0)),
        ("math.bitShiftLeft(1u, 2)", Value::Uint(4)),
        ("math.bitShiftRight(1024, 2)", Value::Int(256)),
        (
            "math.bitShiftRight(-1024, 3)",
            Value::Int(2305843009213693824),
        ),
        ("math.bitShiftRight(1024u, 200)", Value::Uint(0)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert!(eval_error(&env, "math.bitShiftLeft(1u, -1)").contains("negative offset"));
    assert!(eval_error(&env, "math.bitAnd(2u, dyn(''))").contains("no such overload"));
    assert!(eval_error(&env, "math.bitNot(dyn(''))").contains("no such overload"));
}

#[test]
fn evals_cel_spec_math_extension_least_and_greatest() {
    let env = Env::default();

    // least/greatest accept either varargs or a single list, compare across CEL
    // numeric domains, and return the selected operand with its original type.
    for (source, expected) in [
        ("math.greatest(-5)", Value::Int(-5)),
        ("math.greatest(-7, 5)", Value::Int(5)),
        (
            "math.greatest(18446744073709551615u, 1u)",
            Value::Uint(u64::MAX),
        ),
        ("math.greatest([5.4, 10, 3u, -5.0, 3.5])", Value::Int(10)),
        (
            "math.greatest([dyn(5.4), dyn(10u), dyn(3u), dyn(-5.0), dyn(3.5)])",
            Value::Uint(10),
        ),
        ("math.least(5)", Value::Int(5)),
        ("math.least(5, -7)", Value::Int(-7)),
        (
            "math.least(-1.797693e308, 1.5)",
            Value::Double(-1.797693e308),
        ),
        ("math.least([5.4, 10u, 3u, 1u, 3.5])", Value::Uint(1)),
        (
            "math.least([dyn(5.4), dyn(10), dyn(3u), dyn(-5.0), dyn(3.5)])",
            Value::Double(-5.0),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "math.greatest(1, 1.0) == 1",
        "math.greatest(5.4, 10, 3u, -5.0, 9223372036854775807) == 9223372036854775807",
        "math.least(1u, 1.0, 1.0) == 1u",
        "math.least(5.4, 10, 3u, -5.0, 1.797693e308) == -5.0",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }
}

#[test]
fn evals_cel_spec_network_extension_ip_values() {
    let env = Env::builder().build();

    // These assertions mirror the `network_ext/ip_type`, `network_ext/ipv4`,
    // and `network_ext/ipv6` conformance sections. They pin the extension as a
    // runtime library until the checker grows first-class opaque type support.
    for (source, expected) in [
        ("string(ip('192.168.0.1'))", "192.168.0.1"),
        ("string(ip('2001:db8::68'))", "2001:db8::68"),
    ] {
        assert_eq!(eval(&env, source), Value::String(expected.to_owned()));
    }

    for (source, expected) in [
        ("isIP('192.168.0.1')", true),
        ("isIP('192.168.0.1.0')", false),
        ("ip.isCanonical('127.0.0.1')", true),
        ("ip.isCanonical('2001:DB8::68')", false),
        ("type(ip('192.168.0.1')) == net.IP", true),
        ("ip('127.0.0.1') == ip('127.0.0.1')", true),
        ("ip('127.0.0.1') == ip('10.0.0.1')", false),
        ("ip('::ffff:c0a8:1') == ip('192.168.0.1')", true),
        ("ip('2001:db8::1') == ip('2001:DB8::1')", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected) in [
        ("ip('192.168.0.1').family()", 4),
        ("ip('2001:db8::68').family()", 6),
    ] {
        assert_eq!(eval(&env, source), Value::Int(expected), "{source}");
    }

    for (source, expected) in [
        ("ip('0.0.0.0').isUnspecified()", true),
        ("ip('127.0.0.1').isUnspecified()", false),
        ("ip('127.0.0.1').isLoopback()", true),
        ("ip('1.2.3.4').isLoopback()", false),
        ("ip('192.168.0.1').isGlobalUnicast()", true),
        ("ip('255.255.255.255').isGlobalUnicast()", false),
        ("ip('224.0.0.1').isLinkLocalMulticast()", true),
        ("ip('224.0.1.1').isLinkLocalMulticast()", false),
        ("ip('169.254.169.254').isLinkLocalUnicast()", true),
        ("ip('192.168.0.1').isLinkLocalUnicast()", false),
        ("ip('::').isUnspecified()", true),
        ("ip('::1').isLoopback()", true),
        ("ip('2001:db8::abcd').isGlobalUnicast()", true),
        ("ip('ff00::1').isGlobalUnicast()", false),
        ("ip('ff02::1').isLinkLocalMulticast()", true),
        ("ip('fd00::1').isLinkLocalMulticast()", false),
        ("ip('fe80::1').isLinkLocalUnicast()", true),
        ("ip('fd80::1').isLinkLocalUnicast()", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected_error) in [
        (
            "ip('192.168.0.1.0')",
            "IP Address '192.168.0.1.0' parse error during conversion from string",
        ),
        (
            "ip('2001:db8:::68')",
            "IP Address '2001:db8:::68' parse error",
        ),
        (
            "ip('fe80::1%en0')",
            "IP Address with zone value is not allowed",
        ),
        (
            "ip('::ffff:192.168.0.1')",
            "IPv4-mapped IPv6 address is not allowed",
        ),
        (
            "ip.isCanonical('127.0.0.1.0')",
            "IP Address '127.0.0.1.0' parse error during conversion from string",
        ),
        (
            "isIP(cidr('192.168.0.0/24'))",
            "found no matching overload for 'isIP' applied to '(net.CIDR)'",
        ),
    ] {
        assert!(
            eval_error(&env, source).contains(expected_error),
            "{source} should contain {expected_error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_network_extension_cidr_values() {
    let env = Env::builder().build();

    // The CIDR cases come from `network_ext/cidr`: parsing, type reflection,
    // equality, IP/CIDR containment, masked network conversion, and selectors.
    for (source, expected) in [
        ("string(cidr('2001:db8::/32'))", "2001:db8::/32"),
        ("string(cidr('192.168.0.0/24'))", "192.168.0.0/24"),
    ] {
        assert_eq!(eval(&env, source), Value::String(expected.to_owned()));
    }

    for (source, expected) in [
        ("type(cidr('192.168.0.0/24')) == net.CIDR", true),
        ("cidr('127.0.0.1/24') == cidr('127.0.0.1/24')", true),
        ("cidr('192.0.0.1/32') == cidr('10.0.0.1/8')", false),
        ("cidr('2001:db8::/32') == cidr('10.0.0.1/32')", false),
        ("cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))", true),
        (
            "cidr('192.168.0.0/24').containsIP(ip('192.168.1.1'))",
            false,
        ),
        ("cidr('192.168.0.0/24').containsIP('192.168.0.1')", true),
        ("cidr('192.168.0.0/24').containsIP('192.168.1.1')", false),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/25'))",
            true,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.1/32'))",
            true,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR(cidr('192.168.0.0/23'))",
            false,
        ),
        (
            "cidr('192.168.0.0/24').containsCIDR('192.168.0.0/25')",
            true,
        ),
        ("cidr('10.0.0.0/8').containsCIDR(cidr('10.0.0.0/8'))", true),
        ("cidr('10.0.0.0/8').containsCIDR('10.0.0.0/8')", true),
        ("cidr('2001:db8::/32').containsIP(ip('192.168.1.1'))", false),
        (
            "cidr('192.168.1.1/32').containsIP(ip('2001:db8::1'))",
            false,
        ),
        ("cidr('192.168.0.0/24').ip() == ip('192.168.0.0')", true),
        (
            "cidr('192.168.0.1/24').masked() == cidr('192.168.0.0/24')",
            true,
        ),
        ("cidr('2001:db8::/32').containsIP(ip('2001:db8::1'))", true),
        (
            "cidr('2001:db8::/32').containsCIDR(cidr('2001:db8::/33'))",
            true,
        ),
        ("cidr('2001:db8::/32').ip() == ip('2001:db8::')", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }

    for (source, expected) in [
        ("cidr('192.168.0.0/24').prefixLength()", 24),
        ("cidr('2001:db8::/32').prefixLength()", 32),
    ] {
        assert_eq!(eval(&env, source), Value::Int(expected), "{source}");
    }

    for (source, expected_error) in [
        (
            "cidr('192.168.0.0/')",
            "network address parse error during conversion from string",
        ),
        (
            "cidr('fe80::1%en0/24')",
            "CIDR with zone value is not allowed",
        ),
        (
            "cidr('::ffff:192.168.0.1/24')",
            "IPv4-mapped IPv6 address is not allowed",
        ),
    ] {
        assert!(
            eval_error(&env, source).contains(expected_error),
            "{source} should contain {expected_error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_string_extension_search_replace_split_and_join() {
    let env = Env::default();

    // These cases mirror cel-spec string_ext.textproto sections for the
    // receiver functions that only depend on strings and lists of strings.
    for (source, expected) in [
        ("'tacocat'.indexOf('')", Value::Int(0)),
        ("'tacocat'.indexOf('ac')", Value::Int(1)),
        ("'tacocat'.indexOf('none') == -1", Value::Bool(true)),
        ("'tacocat'.indexOf('', 3) == 3", Value::Bool(true)),
        ("'tacocat'.indexOf('a', 3) == 5", Value::Bool(true)),
        ("'tacocat'.indexOf('at', 3) == 5", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©') == 2", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©', 3) == 4", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©αT', 3) == 4", Value::Bool(true)),
        ("'ta©o©αT'.indexOf('©α', 5) == -1", Value::Bool(true)),
        ("'ijk'.indexOf('k') == 2", Value::Bool(true)),
        (
            "'hello wello'.indexOf('hello wello') == 0",
            Value::Bool(true),
        ),
        ("'hello wello'.indexOf('ello', 6) == 7", Value::Bool(true)),
        (
            "'hello wello'.indexOf('elbo room!!') == -1",
            Value::Bool(true),
        ),
        ("''.lastIndexOf('@@') == -1", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('') == 7", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('at') == 5", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('none') == -1", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('', 3) == 3", Value::Bool(true)),
        ("'tacocat'.lastIndexOf('a', 3) == 1", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©') == 4", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©', 3) == 2", Value::Bool(true)),
        ("'ta©o©αT'.lastIndexOf('©α', 4) == 4", Value::Bool(true)),
        (
            "'hello wello'.lastIndexOf('ello', 6) == 1",
            Value::Bool(true),
        ),
        ("'hello wello'.lastIndexOf('low') == -1", Value::Bool(true)),
        (
            "'hello wello'.lastIndexOf('elbo room!!') == -1",
            Value::Bool(true),
        ),
        (
            "'hello wello'.lastIndexOf('hello wello') == 0",
            Value::Bool(true),
        ),
        (
            "'bananananana'.lastIndexOf('nana', 7) == 6",
            Value::Bool(true),
        ),
        (
            "'12 days 12 hours'.replace('{0}', '2') == '12 days 12 hours'",
            Value::Bool(true),
        ),
        (
            "'{0} days {0} hours'.replace('{0}', '2') == '2 days 2 hours'",
            Value::Bool(true),
        ),
        (
            "'{0} days {0} hours'.replace('{0}', '2', 1).replace('{0}', '23') == '2 days 23 hours'",
            Value::Bool(true),
        ),
        (
            "'1 ©αT taco'.replace('αT', 'o©α') == '1 ©o©α taco'",
            Value::Bool(true),
        ),
        (
            "'hello world'.split(' ') == ['hello', 'world']",
            Value::Bool(true),
        ),
        (
            "'hello world events!'.split(' ', 0) == []",
            Value::Bool(true),
        ),
        (
            "'hello world events!'.split(' ', 1) == ['hello world events!']",
            Value::Bool(true),
        ),
        (
            "'o©o©o©o'.split('©', -1) == ['o', 'o', 'o', 'o']",
            Value::Bool(true),
        ),
        ("['x', 'y'].join() == 'xy'", Value::Bool(true)),
        ("['x', 'y'].join('-') == 'x-y'", Value::Bool(true)),
        ("[].join() == ''", Value::Bool(true)),
        ("[].join('-') == ''", Value::Bool(true)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn string_extension_value_errors_match_cel_spec_messages() {
    let env = Env::default();

    for (source, expected) in [
        ("'tacocat'.charAt(30) == ''", "index out of range: 30"),
        ("'tacocat'.indexOf('a', 30) == -1", "index out of range: 30"),
        (
            "'tacocat'.lastIndexOf('a', -1) == -1",
            "index out of range: -1",
        ),
        (
            "'tacocat'.lastIndexOf('a', 30) == -1",
            "index out of range: 30",
        ),
        ("'tacocat'.substring(40) == 'cat'", "index out of range: 40"),
        ("'tacocat'.substring(-1) == 'cat'", "index out of range: -1"),
        (
            "'tacocat'.substring(1, 50) == 'cat'",
            "index out of range: 50",
        ),
        (
            "'tacocat'.substring(49, 50) == 'cat'",
            "index out of range: 49",
        ),
        (
            "'tacocat'.substring(4, 3) == ''",
            "invalid substring range. start: 4, end: 3",
        ),
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains(expected),
            "{source}: expected {expected:?}, got {error:?}"
        );
    }
}

#[test]
fn octal_byte_escapes_require_three_digits_and_byte_range() {
    let env = Env::default();

    assert!(env.compile(r#""\1""#).is_err());
    assert!(env.compile(r#""\12""#).is_err());
    assert!(env.compile(r#""\400""#).is_err());
    assert_eq!(
        env.compile(r#""\377""#)
            .unwrap()
            .eval(&Activation::new())
            .unwrap(),
        Value::String("\u{00ff}".to_owned())
    );
}

#[test]
fn evals_cel_spec_timestamp_duration_core_clauses() {
    let env = Env::default();

    for (source, expected) in [
        (
            "int(timestamp('2009-02-13T23:31:30Z'))",
            Value::Int(1_234_567_890),
        ),
        (
            "string(timestamp('9999-12-31T23:59:59.999999999Z'))",
            Value::String("9999-12-31T23:59:59.999999999Z".to_owned()),
        ),
        (
            "type(timestamp('2009-02-13T23:31:30Z'))",
            Value::Type("google.protobuf.Timestamp".to_owned()),
        ),
        (
            "timestamp(timestamp(1000000000)) == timestamp(1000000000)",
            Value::Bool(true),
        ),
        (
            "google.protobuf.Timestamp == type(timestamp('2009-02-13T23:31:30Z'))",
            Value::Bool(true),
        ),
        (
            "string(duration('1000000s'))",
            Value::String("1000000s".to_owned()),
        ),
        (
            "type(duration('1000000s'))",
            Value::Type("google.protobuf.Duration".to_owned()),
        ),
        (
            "google.protobuf.Duration == type(duration('1000000s'))",
            Value::Bool(true),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getDayOfMonth()",
            Value::Int(12),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getDayOfWeek('UTC')",
            Value::Int(5),
        ),
        (
            "timestamp('2009-02-13T23:31:30Z').getHours('02:00')",
            Value::Int(1),
        ),
        (
            "duration('10000s').getHours()",
            Value::Int(2),
        ),
        (
            "duration('3730s').getMinutes()",
            Value::Int(62),
        ),
        (
            "timestamp('2009-02-13T23:00:00Z') + duration('240s') == timestamp('2009-02-13T23:04:00Z')",
            Value::Bool(true),
        ),
        (
            "timestamp('2009-02-13T23:31:00Z') - timestamp('2009-02-13T23:29:00Z') == duration('120s')",
            Value::Bool(true),
        ),
        (
            "duration('200s') < duration('300s')",
            Value::Bool(true),
        ),
        (
            "duration('60s') == duration('3600s')",
            Value::Bool(false),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "timestamp('0000-01-01T00:00:00Z')",
        "timestamp('9999-12-31T23:59:59.999999999Z') + duration('1ns')",
        "timestamp('9999-12-31T23:59:59Z') - timestamp('0001-01-01T00:00:00Z')",
        "duration('320000000000s')",
        "duration('200000000000s') + duration('200000000000s')",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("range"),
            "{source}: expected range error, got {error:?}"
        );
    }
}

#[test]
fn evals_cel_spec_timestamp_duration_formatting_clauses() {
    let env = Env::default();

    for (source, expected) in [
        (
            "'%s'.format([timestamp('2023-02-03T23:31:20Z')])",
            Value::String("2023-02-03T23:31:20Z".to_owned()),
        ),
        (
            "'%s'.format([duration('6347s')])",
            Value::String("6347s".to_owned()),
        ),
        (
            "'%s'.format([[\"abc\", 3.14, null, [9, 8, 7, 6], timestamp('2023-02-03T23:31:20Z')]])",
            Value::String("[abc, 3.14, null, [9, 8, 7, 6], 2023-02-03T23:31:20Z]".to_owned()),
        ),
        (
            "'%s'.format([{'key1': 'xyz', 'key2': duration('7200s'), 'key3': 2.71828, 'key4': true, 'key5': null}])",
            Value::String("{key1: xyz, key2: 7200s, key3: 2.71828, key4: true, key5: null}".to_owned()),
        ),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    let error = eval_error(&env, "'%d'.format([duration('123s')])");
    assert!(
        error.contains("was given google.protobuf.Duration"),
        "expected duration type in format error, got {error:?}"
    );
}

#[test]
fn checks_cross_type_numeric_comparison_feature_flag() {
    let default_env = Env::default();
    assert_eq!(eval(&default_env, "1.0 < 2"), Value::Bool(true));

    let disabled_env = Env::default().with_cross_type_numeric_comparisons(false);
    assert_eq!(eval(&disabled_env, "dyn(1.0) < 2"), Value::Bool(true));

    let error = disabled_env
        .check(disabled_env.parse("1.0 < 2").unwrap())
        .unwrap_err()
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        error.contains("found no matching overload for '_<_' applied to '(double, int)'"),
        "expected static cross-type check error, got {error:?}"
    );
}

#[test]
fn unchecked_compile_preserves_disable_check_runtime_errors() {
    let env = Env::default();
    let parsed = env.parse("[0] < [1]").unwrap();
    let program = env.compile_unchecked_ast(parsed);
    let error = program.eval(&Activation::new()).unwrap_err();

    assert!(
        error.errors()[0].message().contains("no_such_overload"),
        "unchecked programs should leave disable_check relation failures to runtime, got {error:?}"
    );
}

#[test]
fn json_field_names_feature_selects_protobuf_json_names() {
    let env = Env::builder()
        .with_container("cel.expr.conformance.proto3")
        .with_variable(
            "msg",
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        )
        .with_json_field_names(true)
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "msg",
        Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
            fields: vec![
                ("single_int32".to_owned(), Value::Int(42)),
                (
                    "map_string_string".to_owned(),
                    Value::Map(vec![(
                        Value::String("key".to_owned()),
                        Value::String("value".to_owned()),
                    )]),
                ),
            ],
        },
    );

    // CEL-Go's JSONFieldNames feature lets protobuf fields be addressed by
    // their JSON lower-camel names while preserving normal proto field names.
    let program = env.compile("msg.singleInt32").unwrap();
    assert_eq!(program.output_type(), &Type::Int);
    assert_eq!(program.eval(&activation).unwrap(), Value::Int(42));
    assert_eq!(
        env.compile("msg.mapStringString['key']")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::String("value".to_owned())
    );
    assert_eq!(
        eval(
            &env,
            "TestAllTypes{singleInt32: 7}.singleInt32 == 7 && TestAllTypes{singleInt32: 7}.single_int32 == 7"
        ),
        Value::Bool(true)
    );
    assert_eq!(
        eval(
            &env,
            "TestAllTypes{mapStringString: {'key': 'value'}}.mapStringString['key']"
        ),
        Value::String("value".to_owned())
    );
    assert_eq!(
        eval(&env, "has(TestAllTypes{singleInt32: 0}.singleInt32)"),
        Value::Bool(false)
    );
}

#[test]
fn standard_builtin_overloads_expose_logical_operator_family() {
    let registry = cel::standard_builtin_function_overloads();

    let and = registry
        .get("_&&_")
        .expect("logical conjunction is registered");
    assert_eq!(
        and.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["logical_and"],
    );
    assert!(
        and.matching_overload_ids_for_call(&[Type::Int, Type::Bool], false)
            .is_empty(),
        "logical conjunction has no integer overload",
    );

    let or = registry
        .get("_||_")
        .expect("logical disjunction is registered");
    assert_eq!(
        or.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["logical_or"],
    );

    let not = registry.get("!_").expect("logical negation is registered");
    assert_eq!(
        not.matching_overload_ids_for_call(&[Type::Bool], false),
        vec!["logical_not"],
    );
    assert!(
        not.matching_overload_ids_for_call(&[Type::String], false)
            .is_empty(),
        "logical negation has no string overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_scalar_arithmetic_family() {
    let registry = cel::standard_builtin_function_overloads();

    let add = registry.get("_+_").expect("addition is registered");
    for (left, right, overload_id) in [
        (Type::Int, Type::Int, "add_int64"),
        (Type::Uint, Type::Uint, "add_uint64"),
        (Type::Double, Type::Double, "add_double"),
        (Type::String, Type::String, "add_string"),
        (Type::Bytes, Type::Bytes, "add_bytes"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&[left, right], false),
            vec![overload_id],
        );
    }
    // The list overload uses a `dyn` element type that matches any concrete
    // list element, reproducing the prior `[List(_), List(_)]` arm.
    assert_eq!(
        add.matching_overload_ids_for_call(
            &[
                Type::List(Box::new(Type::Int)),
                Type::List(Box::new(Type::String)),
            ],
            false,
        ),
        vec!["add_list"],
    );
    assert!(
        add.matching_overload_ids_for_call(&[Type::Int, Type::Double], false)
            .is_empty(),
        "addition has no mixed int/double overload",
    );

    let subtract = registry.get("_-_").expect("subtraction is registered");
    assert_eq!(
        subtract.matching_overload_ids_for_call(&[Type::Uint, Type::Uint], false),
        vec!["subtract_uint64"],
    );

    let modulo = registry.get("_%_").expect("modulo is registered");
    assert_eq!(
        modulo.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["modulo_int64"],
    );
    assert!(
        modulo
            .matching_overload_ids_for_call(&[Type::Double, Type::Double], false)
            .is_empty(),
        "modulo has no double overload",
    );

    let negate = registry.get("-_").expect("unary negation is registered");
    assert_eq!(
        negate.matching_overload_ids_for_call(&[Type::Int], false),
        vec!["negate_int64"],
    );
    assert_eq!(
        negate.matching_overload_ids_for_call(&[Type::Double], false),
        vec!["negate_double"],
    );
    assert!(
        negate
            .matching_overload_ids_for_call(&[Type::Uint], false)
            .is_empty(),
        "unary negation has no uint overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_time_arithmetic_family() {
    // Well-known types appear in two forms in the checker: `WellKnown("timestamp")`
    // (from the WellKnownType proto enum) and `Message("google.protobuf.Timestamp")`
    // (from a fully-qualified message name). Both forms must resolve to the correct
    // overload id via `match_declared_type`'s WKT dual-form equivalence.
    let registry = cel::standard_builtin_function_overloads();

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    let add = registry.get("_+_").expect("addition is registered");
    let subtract = registry.get("_-_").expect("subtraction is registered");

    // --- WellKnown form (canonical registry form) ---
    for (params, expected_id) in [
        (vec![ts_wkt(), dur_wkt()], "add_timestamp_duration"),
        (vec![dur_wkt(), ts_wkt()], "add_duration_timestamp"),
        (vec![dur_wkt(), dur_wkt()], "add_duration_duration"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_+_ WellKnown form for {expected_id}",
        );
    }
    for (params, expected_id) in [
        (vec![ts_wkt(), ts_wkt()], "subtract_timestamp_timestamp"),
        (vec![ts_wkt(), dur_wkt()], "subtract_timestamp_duration"),
        (vec![dur_wkt(), dur_wkt()], "subtract_duration_duration"),
    ] {
        assert_eq!(
            subtract.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_-_ WellKnown form for {expected_id}",
        );
    }

    // --- Message form (dual form — proves WKT-aware matching) ---
    // `match_declared_type` must treat `Message("google.protobuf.Timestamp")`
    // as equivalent to `WellKnown("timestamp")`, and similarly for duration.
    for (params, expected_id) in [
        (vec![ts_msg(), dur_msg()], "add_timestamp_duration"),
        (vec![dur_msg(), ts_msg()], "add_duration_timestamp"),
        (vec![dur_msg(), dur_msg()], "add_duration_duration"),
    ] {
        assert_eq!(
            add.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_+_ Message form for {expected_id}",
        );
    }
    for (params, expected_id) in [
        (vec![ts_msg(), ts_msg()], "subtract_timestamp_timestamp"),
        (vec![ts_msg(), dur_msg()], "subtract_timestamp_duration"),
        (vec![dur_msg(), dur_msg()], "subtract_duration_duration"),
    ] {
        assert_eq!(
            subtract.matching_overload_ids_for_call(&params, false),
            vec![expected_id],
            "_-_ Message form for {expected_id}",
        );
    }

    // --- Cross-form (WellKnown × Message) — also equivalent ---
    assert_eq!(
        add.matching_overload_ids_for_call(&[ts_wkt(), dur_msg()], false),
        vec!["add_timestamp_duration"],
        "_+_ cross-form ts_wkt + dur_msg",
    );
    assert_eq!(
        subtract.matching_overload_ids_for_call(&[ts_msg(), dur_wkt()], false),
        vec!["subtract_timestamp_duration"],
        "_-_ cross-form ts_msg - dur_wkt",
    );

    // --- Negative: no overload for unrelated pairings ---
    assert!(
        add.matching_overload_ids_for_call(&[ts_wkt(), ts_wkt()], false)
            .is_empty(),
        "_+_ has no timestamp+timestamp overload",
    );
    assert!(
        subtract
            .matching_overload_ids_for_call(&[dur_wkt(), ts_wkt()], false)
            .is_empty(),
        "_-_ has no duration-timestamp overload",
    );
}

#[test]
fn standard_builtin_overloads_expose_comparison_family() {
    // Well-known types appear in two forms: `WellKnown("timestamp")` and
    // `Message("google.protobuf.Timestamp")`. Both must resolve to the same
    // overload id via `match_declared_type`'s WKT dual-form equivalence.
    let registry = cel::standard_builtin_function_overloads();

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    // Each operator carries the same concrete type-pair matrix; ids are
    // uniformly `{prefix}_{suffix}`.
    for (function, prefix) in [
        ("_<_", "less"),
        ("_<=_", "less_equals"),
        ("_>_", "greater"),
        ("_>=_", "greater_equals"),
    ] {
        let decl = registry
            .get(function)
            .unwrap_or_else(|| panic!("{function} is registered"));
        for (left, right, suffix) in [
            (Type::Bool, Type::Bool, "bool"),
            (Type::Int, Type::Int, "int64"),
            (Type::Int, Type::Uint, "int64_uint64"),
            (Type::Int, Type::Double, "int64_double"),
            (Type::Uint, Type::Uint, "uint64"),
            (Type::Uint, Type::Int, "uint64_int64"),
            (Type::Uint, Type::Double, "uint64_double"),
            (Type::Double, Type::Double, "double"),
            (Type::Double, Type::Int, "double_int64"),
            (Type::Double, Type::Uint, "double_uint64"),
            (Type::String, Type::String, "string"),
            (Type::Bytes, Type::Bytes, "bytes"),
        ] {
            assert_eq!(
                decl.matching_overload_ids_for_call(&[left, right], false),
                vec![format!("{prefix}_{suffix}")],
                "{function}",
            );
        }

        // --- WellKnown form: timestamp and duration comparisons ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), ts_wkt()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} WellKnown timestamp pairs",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_wkt(), dur_wkt()], false),
            vec![format!("{prefix}_duration")],
            "{function} WellKnown duration pairs",
        );

        // --- Message form: proves WKT dual-form equivalence ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_msg(), ts_msg()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} Message form timestamp pairs",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_msg(), dur_msg()], false),
            vec![format!("{prefix}_duration")],
            "{function} Message form duration pairs",
        );

        // --- Cross-form (WellKnown × Message) ---
        assert_eq!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), ts_msg()], false),
            vec![format!("{prefix}_timestamp")],
            "{function} cross-form ts_wkt × ts_msg",
        );
        assert_eq!(
            decl.matching_overload_ids_for_call(&[dur_msg(), dur_wkt()], false),
            vec![format!("{prefix}_duration")],
            "{function} cross-form dur_msg × dur_wkt",
        );

        // --- Negative: mixed timestamp/duration has no overload ---
        assert!(
            decl.matching_overload_ids_for_call(&[ts_wkt(), dur_wkt()], false)
                .is_empty(),
            "{function} has no timestamp/duration mixed overload",
        );
    }
}

#[test]
fn standard_builtin_overloads_expose_conversion_family() {
    let registry = cel::standard_builtin_function_overloads();

    // bool: concrete Bool and String sources resolve through the registry.
    let bool_decl = registry.get("bool").expect("bool is registered");
    assert_eq!(
        bool_decl.matching_overload_ids_for_call(&[Type::Bool], false),
        vec!["bool_to_bool"],
    );
    assert_eq!(
        bool_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_bool"],
    );

    // bytes: concrete Bytes and String sources.
    let bytes_decl = registry.get("bytes").expect("bytes is registered");
    assert_eq!(
        bytes_decl.matching_overload_ids_for_call(&[Type::Bytes], false),
        vec!["bytes_to_bytes"],
    );
    assert_eq!(
        bytes_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_bytes"],
    );

    // double: concrete Double, Int, Uint, String sources.
    let double_decl = registry.get("double").expect("double is registered");
    for (src, id) in [
        (Type::Double, "double_to_double"),
        (Type::Int, "int64_to_double"),
        (Type::Uint, "uint64_to_double"),
        (Type::String, "string_to_double"),
    ] {
        assert_eq!(
            double_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "double({id})",
        );
    }

    let ts_wkt = || cel::Type::WellKnown("timestamp".to_owned());
    let dur_wkt = || cel::Type::WellKnown("duration".to_owned());
    let ts_msg = || cel::Type::Message("google.protobuf.Timestamp".to_owned());
    let dur_msg = || cel::Type::Message("google.protobuf.Duration".to_owned());

    // duration: String → duration and duration → duration both resolve through
    // the registry (WKT dual-form matching confirms both WellKnown and Message
    // forms resolve to duration_to_duration).
    let duration_decl = registry.get("duration").expect("duration is registered");
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_duration"],
    );
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_duration"],
        "duration(WellKnown duration)",
    );
    assert_eq!(
        duration_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_duration"],
        "duration(Message duration)",
    );

    // int: concrete Int, Uint, Double, String plus WKT timestamp and duration
    // sources — all resolve through the registry.
    let int_decl = registry.get("int").expect("int is registered");
    for (src, id) in [
        (Type::Int, "int64_to_int64"),
        (Type::Uint, "uint64_to_int64"),
        (Type::Double, "double_to_int64"),
        (Type::String, "string_to_int64"),
    ] {
        assert_eq!(
            int_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "int({id})",
        );
    }
    // WKT timestamp/duration — WellKnown and Message forms both resolve.
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_int64"],
        "int(WellKnown timestamp)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_int64"],
        "int(WellKnown duration)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_int64"],
        "int(Message timestamp)",
    );
    assert_eq!(
        int_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_int64"],
        "int(Message duration)",
    );

    // string: concrete String, Bool, Bytes, Double, Int, Uint plus WKT
    // timestamp and duration — all resolve through the registry.
    let string_decl = registry.get("string").expect("string is registered");
    for (src, id) in [
        (Type::String, "string_to_string"),
        (Type::Bool, "bool_to_string"),
        (Type::Bytes, "bytes_to_string"),
        (Type::Double, "double_to_string"),
        (Type::Int, "int64_to_string"),
        (Type::Uint, "uint64_to_string"),
    ] {
        assert_eq!(
            string_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "string({id})",
        );
    }
    // WKT timestamp/duration — WellKnown and Message forms both resolve.
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_string"],
        "string(WellKnown timestamp)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[dur_wkt()], false),
        vec!["duration_to_string"],
        "string(WellKnown duration)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_string"],
        "string(Message timestamp)",
    );
    assert_eq!(
        string_decl.matching_overload_ids_for_call(&[dur_msg()], false),
        vec!["duration_to_string"],
        "string(Message duration)",
    );

    // timestamp: concrete Int and String plus WKT timestamp → timestamp.
    let timestamp_decl = registry.get("timestamp").expect("timestamp is registered");
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[Type::Int], false),
        vec!["int64_to_timestamp"],
    );
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[Type::String], false),
        vec!["string_to_timestamp"],
    );
    // WKT timestamp — WellKnown and Message forms both resolve.
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[ts_wkt()], false),
        vec!["timestamp_to_timestamp"],
        "timestamp(WellKnown timestamp)",
    );
    assert_eq!(
        timestamp_decl.matching_overload_ids_for_call(&[ts_msg()], false),
        vec!["timestamp_to_timestamp"],
        "timestamp(Message timestamp)",
    );

    // uint: concrete Uint, Int, Double, String sources.
    let uint_decl = registry.get("uint").expect("uint is registered");
    for (src, id) in [
        (Type::Uint, "uint64_to_uint64"),
        (Type::Int, "int64_to_uint64"),
        (Type::Double, "double_to_uint64"),
        (Type::String, "string_to_uint64"),
    ] {
        assert_eq!(
            uint_decl.matching_overload_ids_for_call(&[src], false),
            vec![id],
            "uint({id})",
        );
    }
}

#[test]
fn standard_builtin_overloads_expose_membership_and_index_families() {
    let registry = cel::standard_builtin_function_overloads();

    // @in: element in list → in_list; element in map → in_map.
    let in_decl = registry.get("@in").expect("@in is registered");
    assert_eq!(
        in_decl
            .matching_overload_ids_for_call(&[Type::Int, Type::List(Box::new(Type::Int))], false,),
        vec!["in_list"],
        "@in list",
    );
    assert_eq!(
        in_decl.matching_overload_ids_for_call(
            &[
                Type::String,
                Type::Map(Box::new(Type::String), Box::new(Type::Int)),
            ],
            false,
        ),
        vec!["in_map"],
        "@in map",
    );
    assert!(
        in_decl
            .matching_overload_ids_for_call(&[Type::Int, Type::Int], false)
            .is_empty(),
        "@in with non-collection second arg returns no overload",
    );

    // _[_]: list[index] → index_list; map[key] → index_map.
    let index_decl = registry.get("_[_]").expect("_[_] is registered");
    assert_eq!(
        index_decl
            .matching_overload_ids_for_call(&[Type::List(Box::new(Type::Int)), Type::Int], false,),
        vec!["index_list"],
        "_[_] list",
    );
    assert_eq!(
        index_decl.matching_overload_ids_for_call(
            &[
                Type::Map(Box::new(Type::String), Box::new(Type::Int)),
                Type::String,
            ],
            false,
        ),
        vec!["index_map"],
        "_[_] map",
    );
}

#[test]
fn standard_builtin_overloads_expose_equality_family() {
    let registry = cel::standard_builtin_function_overloads();

    // _==_: CEL uses a single overload id (`equals`) for all type pairs.
    // The overload is declared with [Dyn, Dyn] parameters, making it a wildcard
    // that matches any two arguments — homogeneous or heterogeneous.
    let eq_decl = registry.get("_==_").expect("_==_ is registered");
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["equals"],
        "_==_ homogeneous int pair",
    );
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Int, Type::String], false),
        vec!["equals"],
        "_==_ heterogeneous pair still resolves (wildcard overload)",
    );
    assert_eq!(
        eq_decl.matching_overload_ids_for_call(&[Type::Bool, Type::Bool], false),
        vec!["equals"],
        "_==_ bool pair",
    );

    // _!=_: same pattern, overload id is `not_equals`.
    let ne_decl = registry.get("_!=_").expect("_!=_ is registered");
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::Int, Type::Int], false),
        vec!["not_equals"],
        "_!=_ homogeneous int pair",
    );
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::Int, Type::String], false),
        vec!["not_equals"],
        "_!=_ heterogeneous pair still resolves (wildcard overload)",
    );
    assert_eq!(
        ne_decl.matching_overload_ids_for_call(&[Type::String, Type::String], false),
        vec!["not_equals"],
        "_!=_ string pair",
    );
}

#[test]
fn eval_residual_folds_known_subexpressions_and_preserves_unknowns() {
    // Spec intent: constant-folding under a partial activation.
    //
    // When all variables in an expression are known, `eval_residual` should
    // produce a single literal.  When some variables are unknown the residual
    // keeps the unknown sub-trees and folds the rest.
    let env = Env::default();

    // Case 1: `x + 2` with x=2 (fully known) → residual is Literal(Int(4)).
    {
        let mut activation = Activation::new();
        activation.insert("x", Value::Int(2));
        let (residual, _trace) = env.compile("x + 2").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Int(4))
            },
            "fully-known x + 2 should fold to the literal 4"
        );
    }

    // Case 2: `x` with x unknown → residual is unchanged (Ident("x")).
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Ident("x".to_owned())
            },
            "unknown x should remain as Ident(x)"
        );
    }

    // Case 3: `(1 + 1) + x` with x unknown.
    //
    // CEL parses `1 + 1 + x` left-associatively as `(1+1) + x`, so the AST
    // is Binary{Add, Binary{Add, Literal(1), Literal(1)}, Ident("x")}.
    // The left sub-expression `1+1` folds to Literal(Int(2)); the outer
    // Binary is preserved with the folded left and the original Ident right.
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("1 + 1 + x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Binary {
                    op: BinaryOp::Add,
                    left: Box::new(Expr::Literal(Value::Int(2))),
                    right: Box::new(Expr::Ident("x".to_owned())),
                }
            },
            "left sub-expression 1+1 should fold to 2; outer add is preserved"
        );
    }

    // Case 4: `cond ? x : 0` with cond=true, x unknown.
    //
    // The condition folds to Literal(Bool(true)), so the prune pass selects
    // and returns the then-branch `x`.  This is the spec-correct behavior:
    // CEL short-circuit semantics allow discarding the false branch when the
    // condition is known.
    {
        let mut activation = Activation::new();
        activation.insert("cond", Value::Bool(true));
        activation.insert_unknown("x", UnknownSet::new(vec![2]));
        let (residual, _trace) = env
            .compile("cond ? x : 0")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Ident("x".to_owned())
            },
            "known-true condition should prune to the then-branch (x)"
        );
    }

    // Case 5 (negative): unknown variable remains even when other constants
    // are in the expression.  The residual is NOT fully folded.
    {
        let mut activation = Activation::new();
        activation.insert_unknown("y", UnknownSet::new(vec![3]));
        let (residual, _trace) = env.compile("y * 3").unwrap().eval_residual(&activation);
        assert_ne!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Int(0))
            },
            "unknown y should prevent complete folding"
        );
        // The residual must contain the Ident("y") leaf.
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Binary {
                    op: BinaryOp::Mul,
                    left: Box::new(Expr::Ident("y".to_owned())),
                    right: Box::new(Expr::Literal(Value::Int(3))),
                }
            },
            "unknown y preserved; constant 3 stays as literal on right"
        );
    }
}

#[test]
fn residual_prune_short_circuits_logical_operators() {
    // Verifies that prune_node applies CEL short-circuit semantics to && and
    // || during residual partial evaluation (eval_residual / prune_node path),
    // not only in the full evaluator (eval_result path).
    //
    // CEL spec: false && <unknown> → false, true || <unknown> → true,
    // and the symmetric right-operand cases.  The remaining cases (true &&
    // unknown, false || unknown) cannot be determined and must be preserved.
    let env = Env::default();

    // false && x (x unknown) → Literal(Bool(false))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env
            .compile("false && x")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Bool(false))
            },
            "false && unknown x should short-circuit to Literal(Bool(false))"
        );
    }

    // x && false (x unknown) → Literal(Bool(false))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env
            .compile("x && false")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Bool(false))
            },
            "unknown x && false should short-circuit to Literal(Bool(false))"
        );
    }

    // true || x (x unknown) → Literal(Bool(true))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("true || x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Bool(true))
            },
            "true || unknown x should short-circuit to Literal(Bool(true))"
        );
    }

    // x || true (x unknown) → Literal(Bool(true))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("x || true").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::Bool(true))
            },
            "unknown x || true should short-circuit to Literal(Bool(true))"
        );
    }

    // true && x (x unknown) → preserved as Binary (result is unknown)
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("true && x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Binary {
                    op: BinaryOp::And,
                    left: Box::new(Expr::Literal(Value::Bool(true))),
                    right: Box::new(Expr::Ident("x".to_owned())),
                }
            },
            "true && unknown x cannot be determined; must preserve binary node"
        );
    }

    // false || x (x unknown) → preserved as Binary (result is unknown)
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env
            .compile("false || x")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Binary {
                    op: BinaryOp::Or,
                    left: Box::new(Expr::Literal(Value::Bool(false))),
                    right: Box::new(Expr::Ident("x".to_owned())),
                }
            },
            "false || unknown x cannot be determined; must preserve binary node"
        );
    }
}

#[test]
fn residual_prune_folds_fully_known_list() {
    // Verifies that prune_expr folds a list expression whose elements are all
    // fully-known scalars into a single Expr::Literal(Value::List([...])) node,
    // rather than leaving a List([Literal(2), Literal(4)]) structure.
    //
    // Pre-fix: is_scalar_value returned false for Value::List, so the result
    // fell through to prune_node and was returned as Expr::List([...]).
    // Post-fix: is_scalar_value returns true for lists of scalars, so
    // prune_expr collapses them to Expr::Literal(Value::List([...])).
    let env = Env::default();

    // [1+1, 2+2] with a full activation (no unknowns) — all elements known.
    {
        let activation = Activation::new();
        let (residual, _trace) = env
            .compile("[1+1, 2+2]")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual,
            ResidualExpr {
                expr: Expr::Literal(Value::List(vec![Value::Int(2), Value::Int(4)]))
            },
            "fully-known list [1+1, 2+2] must fold to Literal(List([Int(2), Int(4)]))"
        );
    }

    // Negative case: [x, 2+2] with x unknown stays as a List node.
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("[x, 2+2]").unwrap().eval_residual(&activation);
        // The residual must be a List node, not a Literal — x is unknown so the
        // list cannot fully fold.
        assert!(
            matches!(residual.expr, Expr::List(_)),
            "list with unknown element must remain as Expr::List, got {:?}",
            residual.expr
        );
    }
}

#[test]
fn residual_eval_trace_records_intermediate_results() {
    // Regression guard for the EvalTrace feature added to eval_residual.
    //
    // eval_residual now returns (ResidualExpr, EvalTrace). The trace records
    // each Expr node visited by the prune pass, keyed by its Debug
    // representation. The prune pass stops descending once a node folds to a
    // scalar, so not every leaf-level sub-expression is necessarily recorded.
    //
    // Expression: `1 + 1 + x` with x unknown.
    // AST (left-associative): Binary{Add, Binary{Add, Lit(1), Lit(1)}, Ident("x")}
    //
    // The inner `1 + 1` sub-expression fully evaluates to Int(2); the outer
    // binary is unknown because x is unbound.  The trace must contain an entry
    // for the inner sub-expression with value EvalResult::Value(Value::Int(2)).
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![1]));

    let (residual, trace) = env.compile("1 + 1 + x").unwrap().eval_residual(&activation);

    // The residual must still be `2 + x` (left sub-expression folded).
    assert_eq!(
        residual,
        ResidualExpr {
            expr: Expr::Binary {
                op: BinaryOp::Add,
                left: Box::new(Expr::Literal(Value::Int(2))),
                right: Box::new(Expr::Ident("x".to_owned())),
            }
        },
        "residual of `1 + 1 + x` with x unknown should be `2 + x`"
    );

    // The trace must contain an entry for the `1 + 1` sub-expression
    // with value Int(2).  The key is the Debug representation of the
    // Binary{Add, Literal(Int(1)), Literal(Int(1))} node.
    let inner_key = format!(
        "{:?}",
        Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Literal(Value::Int(1))),
            right: Box::new(Expr::Literal(Value::Int(1))),
        }
    );
    let traced_result = trace
        .entries()
        .iter()
        .find(|(k, _)| k == &inner_key)
        .map(|(_, v)| v.clone());
    assert_eq!(
        traced_result,
        Some(EvalResult::Value(Value::Int(2))),
        "trace must record the `1 + 1` sub-expression as Int(2); trace keys: {:?}",
        trace.entries().iter().map(|(k, _)| k).collect::<Vec<_>>()
    );
}

fn eval(env: &Env, source: &str) -> Value {
    env.compile(source)
        .unwrap()
        .eval(&Activation::new())
        .unwrap()
}

fn assert_double_bits(env: &Env, source: &str, expected: f64) {
    let Value::Double(actual) = eval(env, source) else {
        panic!("{source}: expected double");
    };
    assert_eq!(actual.to_bits(), expected.to_bits(), "{source}");
}

fn eval_error(env: &Env, source: &str) -> String {
    eval_error_with_activation(env, source, &Activation::new())
}

fn eval_error_with_activation(env: &Env, source: &str, activation: &Activation) -> String {
    let error = env.compile(source).unwrap().eval(activation).unwrap_err();
    error
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n")
}
