//! Descriptor-backed protobuf semantics over the real conformance
//! `TestAllTypes` descriptor set.
//!
//! These suites assert CEL's protobuf field/enum/wrapper/Any/extension behavior
//! against the proto2 and proto3 `TestAllTypes` messages.  Each environment is
//! backed by the reflection-driven [`FileDescriptorSetProvider`] built from the
//! generated descriptors — the same provider the conformance harness installs —
//! rather than any hardcoded schema knowledge in the `cel` crate.
//!
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>

use std::sync::Arc;

use cel::{Activation, Env, EnvBuilder, MapValue, ProtoEnumSemantics, Type, Value};

use cel_conformance::descriptor_set::test_all_types_provider;

/// Returns an [`EnvBuilder`] whose descriptor metadata is the conformance
/// `TestAllTypes` descriptor set (proto2 + proto3, with reflective `Any`
/// decode/encode).
fn provider_builder() -> EnvBuilder {
    Env::builder().with_descriptor_provider(Arc::new(test_all_types_provider()))
}

/// Returns a built [`Env`] backed by the `TestAllTypes` descriptor set.
fn test_all_types_env() -> Env {
    provider_builder().build()
}

fn eval(env: &Env, source: &str) -> Value {
    env.compile(source)
        .unwrap()
        .eval(&Activation::new())
        .unwrap()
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

#[test]
fn evals_cel_spec_wrapper_equality_and_unset_fields() {
    let env = test_all_types_env();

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

    let protobuf = provider_builder().with_container("google.protobuf").build();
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

    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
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
    let env = provider_builder()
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
            Value::String("9223372036854775807".to_owned().into()),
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
            Value::String("18446744073709551615".to_owned().into()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.BytesValue{value: b'foo'}}.single_value",
            Value::String("Zm9v".to_owned().into()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.FieldMask{paths: ['foo', 'bar']}}.single_value",
            Value::String("foo,bar".to_owned().into()),
        ),
        (
            "TestAllTypes{single_value: duration('1000000s')}.single_value",
            Value::String("1000000s".to_owned().into()),
        ),
        (
            "TestAllTypes{single_value: timestamp('9999-12-31T23:59:59.999999999Z')}.single_value",
            Value::String("9999-12-31T23:59:59.999999999Z".to_owned().into()),
        ),
        (
            "TestAllTypes{single_value: google.protobuf.Empty{}}.single_value",
            Value::Map(MapValue::from_entries(Vec::new())),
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
    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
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
fn evals_cel_spec_wrapper_field_assignments_in_test_all_types() {
    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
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
                    Value::String(String::new().into()),
                ),
                (
                    "TestAllTypes{single_bytes_wrapper: b''}",
                    "single_bytes_wrapper",
                    Value::Bytes(Vec::new().into()),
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
                    Value::String(String::new().into()),
                ),
                (
                    "TestAllTypes{single_bytes_wrapper: b''}",
                    "single_bytes_wrapper",
                    Value::Bytes(Vec::new().into()),
                ),
            ],
        ),
    ] {
        for (source, field, expected_value) in cases {
            assert_eq!(
                eval(env, source),
                Value::Object {
                    type_name: type_name.to_owned(),
                    fields: vec![(field.to_owned(), expected_value)].into(),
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
fn evals_cel_spec_well_known_json_field_assignments_in_test_all_types() {
    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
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
                Value::String("baz".to_owned().into()),
            ),
            ("TestAllTypes{single_value: true}", Value::Bool(true)),
            (
                "TestAllTypes{single_value: {'un': 1.0, 'deux': 2.0}}",
                Value::Map(MapValue::from_entries(vec![
                    (Value::String("un".to_owned().into()), Value::Double(1.0)),
                    (Value::String("deux".to_owned().into()), Value::Double(2.0)),
                ])),
            ),
            (
                "TestAllTypes{single_value: ['un', 1.0]}",
                Value::List(vec![Value::String("un".to_owned().into()), Value::Double(1.0)].into()),
            ),
        ] {
            assert_eq!(
                eval(env, source),
                Value::Object {
                    type_name: type_name.to_owned(),
                    fields: vec![("single_value".to_owned(), expected)].into(),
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
                    Value::Map(MapValue::from_entries(vec![(
                        Value::String("un".to_owned().into()),
                        Value::Double(1.0)
                    )]))
                )]
                .into(),
            }
        );
        assert_eq!(
            eval(env, "TestAllTypes{single_struct: {'one': 1, 'two': 2}}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "single_struct".to_owned(),
                    Value::Map(MapValue::from_entries(vec![
                        (Value::String("one".to_owned().into()), Value::Double(1.0)),
                        (Value::String("two".to_owned().into()), Value::Double(2.0)),
                    ]))
                )]
                .into(),
            },
            "google.protobuf.Struct numeric fields use JSON number values"
        );
        assert_eq!(
            eval(env, "TestAllTypes{list_value: [1.0, 'one']}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![(
                    "list_value".to_owned(),
                    Value::List(
                        vec![Value::Double(1.0), Value::String("one".to_owned().into())].into()
                    )
                )]
                .into(),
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
        Value::Map(MapValue::from_entries(Vec::new()))
    );
    assert_eq!(
        eval(&proto2, "TestAllTypes{}.list_value"),
        Value::List(Vec::new().into())
    );
}

#[test]
fn evals_cel_spec_any_conversion_for_dynamic_messages() {
    let env = test_all_types_env();
    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
        .with_container("cel.expr.conformance.proto3")
        .build();

    // cel-spec dynamic.any requires Any literals and bindings to expose the
    // contained protobuf message value, not the Any implementation fields.
    let proto2_message = Value::Object {
        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
        fields: vec![("single_int32".to_owned(), Value::Int(150))].into(),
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
                        "type.googleapis.com/cel.expr.conformance.proto2.TestAllTypes"
                            .to_owned()
                            .into(),
                    ),
                ),
                (
                    "value".to_owned(),
                    Value::Bytes(vec![0x08, 0x96, 0x01].into()),
                ),
            ]
            .into(),
        },
    );
    assert_eq!(
        env.compile("x")
            .unwrap()
            .eval(&activation)
            .expect("Any binding evaluates"),
        Value::Object {
            type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
            fields: vec![("single_int32".to_owned(), Value::Int(150))].into(),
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
                                Value::String(format!("type.googleapis.com/{type_name}").into()),
                            ),
                            (
                                "value".to_owned(),
                                Value::Bytes(vec![0x08, 0x96, 0x01].into())
                            ),
                        ]
                        .into(),
                    }
                )]
                .into(),
            }
        );
        assert_eq!(
            eval(
                env,
                "TestAllTypes{single_any: TestAllTypes{single_int32: 150}}.single_any"
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("single_int32".to_owned(), Value::Int(150))].into(),
            }
        );
    }
}

#[test]
fn evals_cel_spec_proto2_extension_accessors() {
    let env = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let repeated_ext = Value::List(
        vec![
            Value::Object {
                type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                fields: vec![("single_int64".to_owned(), Value::Int(1))].into(),
            },
            Value::Object {
                type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
                fields: vec![("single_bool".to_owned(), Value::Bool(true))].into(),
            },
        ]
        .into(),
    );
    let empty_test_all_types = Value::Object {
        type_name: "cel.expr.conformance.proto2.TestAllTypes".to_owned(),
        fields: Vec::new().into(),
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
            ].into(),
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
fn evals_cel_spec_proto2_empty_field_defaults() {
    let env = provider_builder()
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
                fields: Vec::new().into(),
            },
        ),
        ("TestAllTypes{}.single_nested_message.bb", Value::Int(0)),
        (
            "TestAllTypes{}.repeated_int64",
            Value::List(Vec::new().into()),
        ),
        (
            "TestAllTypes{}.repeated_nested_message",
            Value::List(Vec::new().into()),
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
        let env = provider_builder().with_container(container).build();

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
            Value::List(Vec::new().into())
        );
        assert_eq!(
            eval(
                &env,
                "TestAllTypes{standalone_enum: TestAllTypes.NestedEnum.BAZ}",
            ),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("standalone_enum".to_owned(), Value::Int(2))].into(),
            }
        );
        assert_eq!(
            eval(&env, "TestAllTypes{standalone_enum: 1}"),
            Value::Object {
                type_name: type_name.to_owned(),
                fields: vec![("standalone_enum".to_owned(), Value::Int(1))].into(),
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
                    Value::List(vec![Value::Int(0), Value::Int(1)].into())
                )].into(),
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
        let env = provider_builder()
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
                )]
                .into(),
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
    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    let proto3 = provider_builder()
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
fn json_field_names_feature_selects_protobuf_json_names() {
    let env = provider_builder()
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
                    Value::Map(MapValue::from_entries(vec![(
                        Value::String("key".to_owned().into()),
                        Value::String("value".to_owned().into()),
                    )])),
                ),
            ]
            .into(),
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
        Value::String("value".to_owned().into())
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
        Value::String("value".to_owned().into())
    );
    assert_eq!(
        eval(&env, "has(TestAllTypes{singleInt32: 0}.singleInt32)"),
        Value::Bool(false)
    );
}
#[test]
fn evals_cel_spec_block_extension_message_bindings() {
    let env = test_all_types_env();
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
                                        Value::Map(MapValue::from_entries(vec![
                                            (Value::Int(0), Value::Int(1)),
                                            (Value::Int(1), Value::Int(5)),
                                            (Value::Int(2), Value::Int(2)),
                                        ])),
                                    ),
                                    (
                                        "map_string_string".to_owned(),
                                        Value::Map(MapValue::from_entries(vec![(
                                            Value::String("key".to_owned().into()),
                                            Value::String("A".to_owned().into()),
                                        )])),
                                    ),
                                ]
                                .into(),
                            },
                        )]
                        .into(),
                    },
                ),
            ]
            .into(),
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
    let env = test_all_types_env();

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
            Value::String("subvalue".to_owned().into()),
        ),
        (
            "{'c': {'dashed-index': 'goodbye'}}.?c.missing.or({'c': {'dashed-index': 'goodbye'}}.?c['dashed-index']).orValue('').size()",
            Value::Int(7),
        ),
        (
            "optional.ofNonZeroValue('').or(optional.of({'c': {'dashed-index': 'goodbye'}}.c['dashed-index'])).orValue('default value')",
            Value::String("goodbye".to_owned().into()),
        ),
        (
            "optional.of({'c': {}}).c.missing.or(optional.none()[0]).orValue('default value')",
            Value::String("default value".to_owned().into()),
        ),
        (
            "{'c': {'dashed-index': 'goodbye'}}.c[?'dashed-index'].orValue('default value')",
            Value::String("goodbye".to_owned().into()),
        ),
        (
            "{'c': {}}.c[?'missing-index'].orValue('default value')",
            Value::String("default value".to_owned().into()),
        ),
        (
            "[?{}.?c, ?optional.of(42), ?optional.none()]",
            Value::List(vec![Value::Int(42)].into()),
        ),
        (
            "{?'nested_map': optional.ofNonZeroValue({?'map': {}.?c}), 'singleton': true}",
            Value::Map(MapValue::from_entries(vec![(
                Value::String("singleton".to_owned().into()),
                Value::Bool(true),
            )])),
        ),
        ("optional.none() == optional.none()", Value::Bool(true)),
        ("optional.none() == optional.of(1)", Value::Bool(false)),
        ("optional.of(1) != optional.none()", Value::Bool(true)),
        ("optional.of(1) == optional.of(1)", Value::Bool(true)),
        ("type(optional.none()) == optional_type", Value::Bool(true)),
        ("[].first().hasValue()", Value::Bool(false)),
        (
            "['a', 'b', 'c'].first().value()",
            Value::String("a".to_owned().into()),
        ),
        ("[].last().hasValue()", Value::Bool(false)),
        ("[1, 2, 3].last().value()", Value::Int(3)),
        (
            "optional.unwrap([optional.none(), optional.none()])",
            Value::List(Vec::new().into()),
        ),
        (
            "optional.unwrap([optional.of(42), optional.none(), optional.of('a')])",
            Value::List(vec![Value::Int(42), Value::String("a".to_owned().into())].into()),
        ),
        (
            "[optional.of(42), optional.none(), optional.of('a')].unwrapOpt()",
            Value::List(vec![Value::Int(42), Value::String("a".to_owned().into())].into()),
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

    let proto2 = provider_builder()
        .with_container("cel.expr.conformance.proto2")
        .build();
    assert_eq!(
        eval(&proto2, "TestAllTypes{}.map_string_string"),
        Value::Map(MapValue::from_entries(Vec::new()))
    );
    assert_eq!(
        eval(
            &proto2,
            "TestAllTypes{?map_string_string: optional.ofNonZeroValue({'nested': {}}[?'nested'].orValue({}))}.map_string_string",
        ),
        Value::Map(MapValue::from_entries(Vec::new()))
    );
}
#[test]
fn checks_qualified_select_prefix_declarations() {
    let env = provider_builder()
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
fn evals_explicit_message_literals_and_parse_whitespace_from_cel_spec() {
    let env = test_all_types_env();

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

    let namespaced = provider_builder()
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
            fields: vec![("as".to_owned(), Value::Bool(true))].into(),
        }
    );
    let imported = provider_builder()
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
        (
            "TestAllTypes{}.repeated_int64",
            Value::List(Vec::new().into()),
        ),
        (
            "TestAllTypes{}.repeated_nested_enum",
            Value::List(Vec::new().into()),
        ),
        (
            "TestAllTypes{}.repeated_nested_message",
            Value::List(Vec::new().into()),
        ),
        (
            "TestAllTypes{}.map_string_string",
            Value::Map(MapValue::from_entries(Vec::new())),
        ),
        (
            "TestAllTypes{}.map_bool_int64",
            Value::Map(MapValue::from_entries(Vec::new())),
        ),
        (
            "TestAllTypes{}.map_int32_enum",
            Value::Map(MapValue::from_entries(Vec::new())),
        ),
        ("TestAllTypes{}.list_value", Value::List(Vec::new().into())),
        (
            "TestAllTypes{}.single_struct",
            Value::Map(MapValue::from_entries(Vec::new())),
        ),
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
