//! Descriptor-backed objects and protobuf semantics
//! (presence edges, proto enums, wrappers/well-known types, JSON message literals, extensions).

use cel::{Activation, Env, ProtoEnumSemantics, Type, Value};

mod common;
use common::{eval, eval_error, eval_error_with_activation};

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
