//! Descriptor-backed objects and protobuf semantics
//! (presence edges, proto enums, wrappers/well-known types, JSON message literals, extensions).

use cel::{Activation, Env, MapValue, ProtoEnumSemantics, Type, Value};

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
                ("name".to_owned(), Value::String(String::new().into())),
                ("values".to_owned(), Value::List(Vec::new().into())),
                (
                    "child".to_owned(),
                    Value::Object {
                        type_name: "example.Presence.Child".to_owned(),
                        fields: Vec::new().into(),
                    },
                ),
            ]
            .into(),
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
            fields: vec![("count".to_owned(), Value::Int(0))].into(),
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
            fields: vec![("score".to_owned(), Value::Int(0))].into(),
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
            fields: vec![("score".to_owned(), Value::Int(0))].into(),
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
            fields: vec![("enabled".to_owned(), Value::Bool(false))].into(),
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
            fields: vec![].into(),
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
            fields: vec![("score".to_owned(), Value::Int(0))].into(),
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
            fields: Vec::new().into(),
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
            Value::Bytes(b"fooS".to_vec().into()),
        ),
        (
            "google.protobuf.BytesValue{}",
            Value::Bytes(Vec::new().into()),
        ),
        (
            "google.protobuf.BytesValue{value: b'flambé'}",
            Value::Bytes("flambé".as_bytes().to_vec().into()),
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
            Value::String("flambé".to_owned().into()),
        ),
        (
            "google.protobuf.StringValue{}",
            Value::String(String::new().into()),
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
        Value::String("foo".to_owned().into())
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{bool_value: true}"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "google.protobuf.Value{list_value: ['a', 3.0]}"),
        Value::List(vec![Value::String("a".to_owned().into()), Value::Double(3.0)].into())
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.Value{struct_value: {'a': 1.0, 'b': 'two'}}"
        ),
        Value::Map(MapValue::from_entries(vec![
            (Value::String("a".to_owned().into()), Value::Double(1.0)),
            (
                Value::String("b".to_owned().into()),
                Value::String("two".to_owned().into())
            ),
        ]))
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.ListValue{values: [3.0, 'foo', null]}"
        ),
        Value::List(
            vec![
                Value::Double(3.0),
                Value::String("foo".to_owned().into()),
                Value::Null,
            ]
            .into()
        )
    );
    assert_eq!(
        eval(
            &env,
            "google.protobuf.Struct{fields: {'uno': 1.0, 'dos': 2.0}}"
        ),
        Value::Map(MapValue::from_entries(vec![
            (Value::String("uno".to_owned().into()), Value::Double(1.0)),
            (Value::String("dos".to_owned().into()), Value::Double(2.0)),
        ]))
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
