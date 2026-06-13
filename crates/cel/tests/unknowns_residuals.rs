//! Unknown propagation and residual evaluation
//! (unknown bindings, attribute-pattern unknowns, unknown precedence, eval_residual/trace).

use cel::ast::{BinaryOp, Expr, ExprKind, NodeId};
use cel::{Activation, AttributePattern, Env, EvalResult, MapValue, Type, UnknownSet, Value};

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
        Value::Map(MapValue::from_entries(vec![(
            Value::String("auth".to_owned().into()),
            Value::Map(MapValue::from_entries(vec![(
                Value::String("claims".to_owned().into()),
                Value::Map(MapValue::from_entries(vec![
                    (
                        Value::String("email".to_owned().into()),
                        Value::String("alice@example.com".to_owned().into()),
                    ),
                    (
                        Value::String("roles".to_owned().into()),
                        Value::List(vec![Value::String("admin".to_owned().into())].into()),
                    ),
                ])),
            )])),
        )])),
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
        EvalResult::Value(Value::List(vec![Value::Int(3)].into()))
    );
}

#[test]
fn attribute_pattern_unknowns_do_not_match_sibling_paths() {
    let env = Env::default();
    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(MapValue::from_entries(vec![(
            Value::String("auth".to_owned().into()),
            Value::Map(MapValue::from_entries(vec![
                (
                    Value::String("claims".to_owned().into()),
                    Value::String("hidden".to_owned().into()),
                ),
                (
                    Value::String("principal".to_owned().into()),
                    Value::String("alice".to_owned().into()),
                ),
            ])),
        )])),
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
        Ok(Value::String("alice".to_owned().into()))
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
        Value::Map(MapValue::from_entries(vec![
            (Value::Int(0), Value::Bool(false)),
            (Value::Int(1), Value::Bool(true)),
        ])),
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
        Value::Map(MapValue::from_entries(vec![(
            Value::String("auth".to_owned().into()),
            Value::Map(MapValue::from_entries(vec![(
                Value::String("claims".to_owned().into()),
                Value::Map(MapValue::from_entries(vec![
                    (
                        Value::String("email".to_owned().into()),
                        Value::String("alice@example.com".to_owned().into()),
                    ),
                    (
                        Value::String("phone".to_owned().into()),
                        Value::String("+15551234567".to_owned().into()),
                    ),
                ])),
            )])),
        )])),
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
        Ok(Value::String("+15551234567".to_owned().into()))
    );

    let mut activation = Activation::new();
    activation.insert(
        "request",
        Value::Map(MapValue::from_entries(vec![(
            Value::String("auth".to_owned().into()),
            Value::Map(MapValue::from_entries(vec![(
                Value::String("claims".to_owned().into()),
                Value::Map(MapValue::from_entries(vec![(
                    Value::String("email".to_owned().into()),
                    Value::String("alice@example.com".to_owned().into()),
                )])),
            )])),
        )])),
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
        Value::Map(MapValue::from_entries(vec![
            (Value::Int(0), Value::Bool(false)),
            (Value::Int(1), Value::Bool(true)),
        ])),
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
    activation.insert(
        "a",
        Value::Map(MapValue::from_entries(vec![(
            Value::Int(0),
            Value::Bool(false),
        )])),
    );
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
            fields: vec![("status".to_owned(), Value::String("ok".to_owned().into()))].into(),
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
                    fields: vec![("value".to_owned(), Value::String("hello".to_owned().into()))]
                        .into(),
                },
            )]
            .into(),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Int(4))),
            "fully-known x + 2 should fold to the literal 4"
        );
    }

    // Case 2: `x` with x unknown → residual is unchanged (Ident("x")).
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Ident("x".to_owned())),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Binary {
                op: BinaryOp::Add,
                left: Box::new(Expr::synthetic(ExprKind::Literal(Value::Int(2)))),
                right: Box::new(Expr::synthetic(ExprKind::Ident("x".to_owned()))),
            }),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Ident("x".to_owned())),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Int(0))),
            "unknown y should prevent complete folding"
        );
        // The residual must contain the Ident("y") leaf.
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Binary {
                op: BinaryOp::Mul,
                left: Box::new(Expr::synthetic(ExprKind::Ident("y".to_owned()))),
                right: Box::new(Expr::synthetic(ExprKind::Literal(Value::Int(3)))),
            }),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Bool(false))),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Bool(false))),
            "unknown x && false should short-circuit to Literal(Bool(false))"
        );
    }

    // true || x (x unknown) → Literal(Bool(true))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("true || x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Bool(true))),
            "true || unknown x should short-circuit to Literal(Bool(true))"
        );
    }

    // x || true (x unknown) → Literal(Bool(true))
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("x || true").unwrap().eval_residual(&activation);
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::Bool(true))),
            "unknown x || true should short-circuit to Literal(Bool(true))"
        );
    }

    // true && x (x unknown) → preserved as Binary (result is unknown)
    {
        let mut activation = Activation::new();
        activation.insert_unknown("x", UnknownSet::new(vec![1]));
        let (residual, _trace) = env.compile("true && x").unwrap().eval_residual(&activation);
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Binary {
                op: BinaryOp::And,
                left: Box::new(Expr::synthetic(ExprKind::Literal(Value::Bool(true)))),
                right: Box::new(Expr::synthetic(ExprKind::Ident("x".to_owned()))),
            }),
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
            residual.expr(),
            &Expr::synthetic(ExprKind::Binary {
                op: BinaryOp::Or,
                left: Box::new(Expr::synthetic(ExprKind::Literal(Value::Bool(false)))),
                right: Box::new(Expr::synthetic(ExprKind::Ident("x".to_owned()))),
            }),
            "false || unknown x cannot be determined; must preserve binary node"
        );
    }
}

#[test]
fn residual_prune_folds_fully_known_list() {
    // Verifies that prune_expr folds a list expression whose elements are all
    // fully-known scalars into a single Expr::Literal(Value::List([...].into())) node,
    // rather than leaving a List([Literal(2), Literal(4)]) structure.
    //
    // Pre-fix: is_scalar_value returned false for Value::List, so the result
    // fell through to prune_node and was returned as Expr::List([...]).
    // Post-fix: is_scalar_value returns true for lists of scalars, so
    // prune_expr collapses them to Expr::Literal(Value::List([...].into())).
    let env = Env::default();

    // [1+1, 2+2] with a full activation (no unknowns) — all elements known.
    {
        let activation = Activation::new();
        let (residual, _trace) = env
            .compile("[1+1, 2+2]")
            .unwrap()
            .eval_residual(&activation);
        assert_eq!(
            residual.expr(),
            &Expr::synthetic(ExprKind::Literal(Value::List(
                vec![Value::Int(2), Value::Int(4)].into()
            ))),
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
            matches!(residual.expr().kind, ExprKind::List(_)),
            "list with unknown element must remain as ExprKind::List, got {:?}",
            residual.expr()
        );
    }
}

#[test]
fn residual_eval_trace_records_intermediate_results() {
    // Regression guard for the EvalTrace feature added to eval_residual.
    //
    // eval_residual now returns (ResidualExpr, EvalTrace). The trace records
    // each Expr node visited by the prune pass, keyed by its stable NodeId.
    // The prune pass stops descending once a node folds to a scalar, so not
    // every leaf-level sub-expression is necessarily recorded.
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
        residual.expr(),
        &Expr::synthetic(ExprKind::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::synthetic(ExprKind::Literal(Value::Int(2)))),
            right: Box::new(Expr::synthetic(ExprKind::Ident("x".to_owned()))),
        }),
        "residual of `1 + 1 + x` with x unknown should be `2 + x`"
    );

    // The trace must contain an entry for the `1 + 1` sub-expression with value
    // Int(2), keyed by its stable NodeId.  We find it by result rather than by
    // key, since the exact parser-assigned NodeId is an implementation detail.
    let traced_result = trace
        .entries()
        .iter()
        .find(|(_, v)| *v == EvalResult::Value(Value::Int(2)))
        .map(|(id, v)| (*id, v.clone()));
    assert!(
        traced_result.is_some(),
        "trace must record the `1 + 1` sub-expression as Int(2); trace node ids: {:?}",
        trace.entries().iter().map(|(id, _)| id).collect::<Vec<_>>()
    );
    let (inner_id, inner_result) = traced_result.unwrap();
    assert_eq!(inner_result, EvalResult::Value(Value::Int(2)));
    // The NodeId must be non-zero (a genuine parser-assigned id, not SYNTHETIC).
    assert_ne!(
        inner_id,
        NodeId::SYNTHETIC,
        "inner `1 + 1` must have a stable parser-assigned NodeId, not SYNTHETIC"
    );
}

#[test]
fn residual_eval_trace_keyed_by_node_id() {
    // Verifies that EvalTrace entries use NodeId keys that correspond to nodes
    // in the original parsed AST — i.e. that NodeIds from the trace are
    // stable, parser-assigned integers.
    //
    // Expression: `x + 1` with x unknown.
    //
    // The prune pass visits all nodes it recurses into:
    //   - outer Binary(Add, x, 1) → Unknown (x is unknown)
    //   - Ident "x"               → Unknown
    //   - Literal 1               → Value(Int(1)) (scalar, folds immediately)
    //
    // So the trace contains three entries: two Unknown and one Value(Int(1)).
    let env = Env::default();
    let parsed = env.parse("x + 1").unwrap();
    let program = env.compile_unchecked_ast(parsed).unwrap();
    let mut activation = Activation::new();
    activation.insert_unknown("x", UnknownSet::new(vec![42]));

    let (_residual, trace) = program.eval_residual(&activation);

    // The trace is non-empty: at least the outer binary was visited.
    assert!(
        !trace.entries().is_empty(),
        "trace must have at least one entry for `x + 1`"
    );

    // Every non-SYNTHETIC NodeId in the trace must be a positive integer.
    for (id, _result) in trace.entries() {
        // NodeId is u64; any parser-assigned id is >= 1.
        if *id != NodeId::SYNTHETIC {
            assert!(
                id.get() >= 1,
                "parser-assigned NodeId must be >= 1, got {id:?}"
            );
        }
    }

    // The trace must contain at least one Unknown entry (x is unknown).
    let unknown_count = trace
        .entries()
        .iter()
        .filter(|(_, r)| matches!(r, EvalResult::Unknown(_)))
        .count();
    assert!(
        unknown_count >= 1,
        "trace must have at least one Unknown entry for `x + 1` with x unknown; \
         entries: {:?}",
        trace.entries()
    );

    // The trace must contain exactly one Value(Int(1)) entry — the literal `1`.
    let value_count = trace
        .entries()
        .iter()
        .filter(|(_, r)| *r == EvalResult::Value(Value::Int(1)))
        .count();
    assert_eq!(
        value_count,
        1,
        "trace must contain exactly one Value(Int(1)) entry for the literal `1`; \
         entries: {:?}",
        trace.entries()
    );

    // The NodeId of the literal `1` entry must be non-SYNTHETIC (parser-assigned).
    let literal_id = trace
        .entries()
        .iter()
        .find(|(_, r)| *r == EvalResult::Value(Value::Int(1)))
        .map(|(id, _)| *id)
        .unwrap();
    assert_ne!(
        literal_id,
        NodeId::SYNTHETIC,
        "the literal `1` node must have a stable parser-assigned NodeId"
    );
}
