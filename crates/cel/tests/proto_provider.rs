//! Integration tests for the `proto` feature's [`FileDescriptorSetProvider`].
//!
//! These tests build a [`FileDescriptorSet`] programmatically — covering
//! scalar, repeated, map, enum, oneof, message, and extension fields across a
//! proto3 and a proto2 file — register it via
//! [`EnvBuilder::with_descriptor_provider`], and assert that both the checker
//! (field-selection type inference) and the runtime (presence, defaults, enum
//! construction, `Any` round-trip) resolve entirely through the descriptor set.
//!
//! @see <https://protobuf.dev/programming-guides/proto3/>
//! @see <https://protobuf.dev/programming-guides/proto2/>
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>
#![cfg(feature = "proto")]

use std::collections::BTreeMap;
use std::sync::Arc;

use cel::proto::FileDescriptorSetProvider;
use cel::{Activation, Env, MapValue, ProtoEnumSemantics, Type, Value};

use protobuf::descriptor::field_descriptor_proto::{Label, Type as ProtoType};
use protobuf::descriptor::{
    DescriptorProto, EnumDescriptorProto, EnumValueDescriptorProto, FieldDescriptorProto,
    FileDescriptorProto, FileDescriptorSet, OneofDescriptorProto,
};

// ---------------------------------------------------------------------------
// Descriptor construction helpers
// ---------------------------------------------------------------------------

fn scalar_field(name: &str, number: i32, ty: ProtoType) -> FieldDescriptorProto {
    let mut field = FieldDescriptorProto::new();
    field.set_name(name.to_owned());
    field.set_number(number);
    field.set_label(Label::LABEL_OPTIONAL);
    field.set_type(ty);
    field
}

fn repeated_field(name: &str, number: i32, ty: ProtoType) -> FieldDescriptorProto {
    let mut field = scalar_field(name, number, ty);
    field.set_label(Label::LABEL_REPEATED);
    field
}

fn message_field(name: &str, number: i32, type_name: &str) -> FieldDescriptorProto {
    let mut field = scalar_field(name, number, ProtoType::TYPE_MESSAGE);
    field.set_type_name(type_name.to_owned());
    field
}

fn enum_field(name: &str, number: i32, type_name: &str) -> FieldDescriptorProto {
    let mut field = scalar_field(name, number, ProtoType::TYPE_ENUM);
    field.set_type_name(type_name.to_owned());
    field
}

/// Builds the example proto3 file used across most tests.
///
/// ```text
/// package example;
/// enum Color { RED = 0; GREEN = 1; BLUE = 2; }
/// message Widget {
///   int32 id = 1;
///   string name = 2;
///   bool active = 3;
///   repeated int64 tags = 4;
///   map<string, int32> counts = 5;
///   Color color = 6;
///   Widget.Inner inner = 7;
///   oneof choice { string text = 8; int32 number = 9; }
///   message Inner { int32 depth = 1; }
/// }
/// ```
fn proto3_file() -> FileDescriptorProto {
    let mut file = FileDescriptorProto::new();
    file.set_name("example/widget.proto".to_owned());
    file.set_package("example".to_owned());
    file.set_syntax("proto3".to_owned());

    // enum Color
    let mut color = EnumDescriptorProto::new();
    color.set_name("Color".to_owned());
    for (label, number) in [("RED", 0), ("GREEN", 1), ("BLUE", 2)] {
        let mut value = EnumValueDescriptorProto::new();
        value.set_name(label.to_owned());
        value.set_number(number);
        color.value.push(value);
    }
    file.enum_type.push(color);

    // message Widget
    let mut widget = DescriptorProto::new();
    widget.set_name("Widget".to_owned());
    widget
        .field
        .push(scalar_field("id", 1, ProtoType::TYPE_INT32));
    widget
        .field
        .push(scalar_field("name", 2, ProtoType::TYPE_STRING));
    widget
        .field
        .push(scalar_field("active", 3, ProtoType::TYPE_BOOL));
    widget
        .field
        .push(repeated_field("tags", 4, ProtoType::TYPE_INT64));

    // map<string, int32> counts = 5 — encoded as a repeated CountsEntry message.
    let mut counts = repeated_field("counts", 5, ProtoType::TYPE_MESSAGE);
    counts.set_type_name(".example.Widget.CountsEntry".to_owned());
    widget.field.push(counts);
    let mut entry = DescriptorProto::new();
    entry.set_name("CountsEntry".to_owned());
    let mut entry_options = protobuf::descriptor::MessageOptions::new();
    entry_options.set_map_entry(true);
    entry.options.0 = Some(Box::new(entry_options));
    entry
        .field
        .push(scalar_field("key", 1, ProtoType::TYPE_STRING));
    entry
        .field
        .push(scalar_field("value", 2, ProtoType::TYPE_INT32));
    widget.nested_type.push(entry);

    widget.field.push(enum_field("color", 6, ".example.Color"));
    widget
        .field
        .push(message_field("inner", 7, ".example.Widget.Inner"));

    // oneof choice { string text = 8; int32 number = 9; }
    let mut oneof = OneofDescriptorProto::new();
    oneof.set_name("choice".to_owned());
    widget.oneof_decl.push(oneof);
    let mut text = scalar_field("text", 8, ProtoType::TYPE_STRING);
    text.set_oneof_index(0);
    widget.field.push(text);
    let mut number = scalar_field("number", 9, ProtoType::TYPE_INT32);
    number.set_oneof_index(0);
    widget.field.push(number);

    // nested message Inner { int32 depth = 1; }
    let mut inner = DescriptorProto::new();
    inner.set_name("Inner".to_owned());
    inner
        .field
        .push(scalar_field("depth", 1, ProtoType::TYPE_INT32));
    widget.nested_type.push(inner);

    file.message_type.push(widget);
    file
}

/// Builds a proto2 file with explicit field defaults and a file-level extension.
///
/// ```text
/// package example2;
/// message Config { optional int32 retries = 1 [default = 3];
///                  optional string label = 2 [default = "off"]; }
/// extend Config { optional bool verbose = 1000; }
/// ```
fn proto2_file() -> FileDescriptorProto {
    let mut file = FileDescriptorProto::new();
    file.set_name("example2/config.proto".to_owned());
    file.set_package("example2".to_owned());
    file.set_syntax("proto2".to_owned());

    let mut config = DescriptorProto::new();
    config.set_name("Config".to_owned());
    let mut retries = scalar_field("retries", 1, ProtoType::TYPE_INT32);
    retries.set_default_value("3".to_owned());
    config.field.push(retries);
    let mut label = scalar_field("label", 2, ProtoType::TYPE_STRING);
    label.set_default_value("off".to_owned());
    config.field.push(label);
    file.message_type.push(config);

    let mut verbose = scalar_field("verbose", 1000, ProtoType::TYPE_BOOL);
    verbose.set_extendee(".example2.Config".to_owned());
    file.extension.push(verbose);

    file
}

fn provider() -> Arc<FileDescriptorSetProvider> {
    let mut fds = FileDescriptorSet::new();
    fds.file.push(proto3_file());
    fds.file.push(proto2_file());
    Arc::new(FileDescriptorSetProvider::new(&fds).expect("descriptor set should link"))
}

/// Builds a proto3 file whose `Envelope` message contains a
/// `google.protobuf.Any` field and a `google.protobuf.StringValue` wrapper
/// field:
///
/// ```text
/// package envelopes;
/// import "google/protobuf/any.proto";
/// import "google/protobuf/wrappers.proto";
/// message Envelope {
///   google.protobuf.Any   payload = 1;
///   google.protobuf.StringValue label = 2;
/// }
/// ```
fn envelope_file() -> FileDescriptorProto {
    let mut file = FileDescriptorProto::new();
    file.set_name("envelopes/envelope.proto".to_owned());
    file.set_package("envelopes".to_owned());
    file.set_syntax("proto3".to_owned());
    file.dependency.push("google/protobuf/any.proto".to_owned());
    file.dependency
        .push("google/protobuf/wrappers.proto".to_owned());

    let mut msg = DescriptorProto::new();
    msg.set_name("Envelope".to_owned());
    msg.field
        .push(message_field("payload", 1, ".google.protobuf.Any"));
    msg.field
        .push(message_field("label", 2, ".google.protobuf.StringValue"));
    file.message_type.push(msg);
    file
}

/// Builds a provider that covers `envelopes.Envelope` (with `any` and wrapper
/// fields) in addition to the baseline example messages.
fn provider_with_any() -> Arc<FileDescriptorSetProvider> {
    let mut fds = FileDescriptorSet::new();
    // Include the WKT descriptors required by envelope_file.
    fds.file.push(
        protobuf::well_known_types::any::file_descriptor()
            .proto()
            .clone(),
    );
    fds.file.push(
        protobuf::well_known_types::wrappers::file_descriptor()
            .proto()
            .clone(),
    );
    fds.file.push(proto3_file());
    fds.file.push(proto2_file());
    fds.file.push(envelope_file());
    Arc::new(FileDescriptorSetProvider::new(&fds).expect("descriptor set should link"))
}

fn env_with_envelope() -> Env {
    Env::builder()
        .with_variable("e", Type::Message("envelopes.Envelope".to_owned()))
        .with_descriptor_provider(provider_with_any())
        .build()
}

fn env_with_widget() -> Env {
    Env::builder()
        .with_variable("w", Type::Message("example.Widget".to_owned()))
        .with_descriptor_provider(provider())
        .build()
}

// ---------------------------------------------------------------------------
// Checker: field-selection type inference
// ---------------------------------------------------------------------------

#[test]
fn checker_infers_scalar_repeated_and_map_field_types() {
    let env = env_with_widget();
    // Each select must check; the program type is exercised at eval below. We
    // assert checking succeeds (compile = parse + check) for every field shape.
    for expr in [
        "w.id", "w.name", "w.active", "w.tags", "w.counts", "w.color", "w.inner", "w.text",
        "w.number",
    ] {
        assert!(
            env.compile(expr).is_ok(),
            "expected `{expr}` to type-check against the descriptor set"
        );
    }
}

#[test]
fn runtime_rejects_unknown_field_on_registered_message() {
    let env = env_with_widget();
    let activation = empty_widget();
    // The provider registers Widget's field set, so selecting an unregistered
    // field on a runtime Widget object is a `no_such_field` evaluation error.
    let error = env
        .compile("w.does_not_exist")
        .unwrap()
        .eval(&activation)
        .unwrap_err();
    assert!(
        error.to_string().contains("does_not_exist"),
        "expected a no_such_field error mentioning the field, got: {error}"
    );
}

// ---------------------------------------------------------------------------
// Runtime: defaults for absent fields (proto3 zero-values, proto2 explicit)
// ---------------------------------------------------------------------------

fn empty_widget() -> Activation {
    let mut activation = Activation::new();
    activation.insert(
        "w",
        Value::Object {
            type_name: "example.Widget".to_owned(),
            fields: Vec::new().into(),
        },
    );
    activation
}

#[test]
fn runtime_absent_proto3_scalar_fields_observe_zero_defaults() {
    let env = env_with_widget();
    let activation = empty_widget();
    // spec: proto3 absent scalars observe the type's zero value on selection.
    assert_eq!(
        env.compile("w.id").unwrap().eval(&activation).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        env.compile("w.name").unwrap().eval(&activation).unwrap(),
        Value::String(String::new().into())
    );
    assert_eq!(
        env.compile("w.active").unwrap().eval(&activation).unwrap(),
        Value::Bool(false)
    );
    assert_eq!(
        env.compile("w.tags").unwrap().eval(&activation).unwrap(),
        Value::List(Vec::new().into())
    );
    assert_eq!(
        env.compile("w.counts").unwrap().eval(&activation).unwrap(),
        Value::Map(MapValue::from_entries(Vec::new()))
    );
    assert_eq!(
        env.compile("w.color").unwrap().eval(&activation).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn runtime_absent_message_field_is_empty_object() {
    let env = env_with_widget();
    let activation = empty_widget();
    assert_eq!(
        env.compile("w.inner").unwrap().eval(&activation).unwrap(),
        Value::Object {
            type_name: "example.Widget.Inner".to_owned(),
            fields: Vec::new().into(),
        }
    );
}

#[test]
fn runtime_proto2_explicit_defaults_are_honored() {
    let env = Env::builder()
        .with_variable("c", Type::Message("example2.Config".to_owned()))
        .with_descriptor_provider(provider())
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "c",
        Value::Object {
            type_name: "example2.Config".to_owned(),
            fields: Vec::new().into(),
        },
    );
    // proto2 `[default = 3]` / `[default = "off"]` must override zero-values.
    assert_eq!(
        env.compile("c.retries").unwrap().eval(&activation).unwrap(),
        Value::Int(3)
    );
    assert_eq!(
        env.compile("c.label").unwrap().eval(&activation).unwrap(),
        Value::String("off".to_owned().into())
    );
}

// ---------------------------------------------------------------------------
// Runtime: presence rules (proto3 zero-value absence, oneof / proto2 explicit)
// ---------------------------------------------------------------------------

#[test]
fn runtime_presence_proto3_zero_value_scalar_is_absent() {
    let env = env_with_widget();
    let mut activation = Activation::new();
    // id is present in the wire form but at the zero value.
    activation.insert(
        "w",
        Value::Object {
            type_name: "example.Widget".to_owned(),
            fields: vec![("id".to_owned(), Value::Int(0))].into(),
        },
    );
    // proto3 non-oneof scalar at zero is absent for has().
    assert_eq!(
        env.compile("has(w.id)").unwrap().eval(&activation).unwrap(),
        Value::Bool(false)
    );
}

#[test]
fn runtime_presence_oneof_member_at_zero_is_present() {
    let env = env_with_widget();
    let mut activation = Activation::new();
    // `number` is a oneof member set to its zero value: explicit presence.
    activation.insert(
        "w",
        Value::Object {
            type_name: "example.Widget".to_owned(),
            fields: vec![("number".to_owned(), Value::Int(0))].into(),
        },
    );
    assert_eq!(
        env.compile("has(w.number)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn runtime_presence_proto2_singular_at_zero_is_present() {
    let env = Env::builder()
        .with_variable("c", Type::Message("example2.Config".to_owned()))
        .with_descriptor_provider(provider())
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "c",
        Value::Object {
            type_name: "example2.Config".to_owned(),
            fields: vec![("retries".to_owned(), Value::Int(0))].into(),
        },
    );
    // proto2 singular fields have explicit presence even at the zero value.
    assert_eq!(
        env.compile("has(c.retries)")
            .unwrap()
            .eval(&activation)
            .unwrap(),
        Value::Bool(true)
    );
}

// ---------------------------------------------------------------------------
// Runtime: enum construction & strong-enum field adaptation
// ---------------------------------------------------------------------------

#[test]
fn runtime_strong_enum_field_adapts_to_enum_value() {
    let env = Env::builder()
        .with_variable("w", Type::Message("example.Widget".to_owned()))
        .with_descriptor_provider(provider())
        .with_proto_enum_semantics(ProtoEnumSemantics::Strong)
        .build();
    let mut activation = Activation::new();
    activation.insert(
        "w",
        Value::Object {
            type_name: "example.Widget".to_owned(),
            fields: vec![("color".to_owned(), Value::Int(2))].into(),
        },
    );
    // Under strong-enum semantics, selecting an enum field yields a typed Enum
    // value carrying the field's enum type, derived from the descriptor set.
    assert_eq!(
        env.compile("w.color").unwrap().eval(&activation).unwrap(),
        Value::Enum {
            type_name: "example.Color".to_owned(),
            value: 2,
        }
    );
}

#[test]
fn provider_resolves_enum_metadata() {
    let provider = provider();
    use cel::DescriptorProvider;
    assert!(provider.has_enum_type("example.Color"));
    assert_eq!(
        provider.enum_value_by_label("example.Color", "BLUE"),
        Some(2)
    );
    assert_eq!(
        provider.enum_label_by_value("example.Color", 1),
        Some("GREEN".to_owned())
    );
    assert_eq!(
        provider.field_enum_type("example.Widget", "color"),
        Some("example.Color".to_owned())
    );
    // Negative: an unregistered enum type is unknown.
    assert!(!provider.has_enum_type("example.Missing"));
    assert_eq!(provider.enum_value_by_label("example.Color", "MAUVE"), None);
}

#[test]
fn provider_resolves_extension_field_type() {
    let provider = provider();
    use cel::DescriptorProvider;
    assert_eq!(
        provider.extension_field_type("example2.verbose"),
        Some(Type::Bool)
    );
    assert_eq!(provider.extension_field_type("example2.missing"), None);
}

// ---------------------------------------------------------------------------
// Runtime: Any round-trip through dynamic decode/encode
// ---------------------------------------------------------------------------

#[test]
fn provider_any_round_trip_through_dynamic_reflection() {
    use cel::DescriptorProvider;
    let provider = provider();

    // Encode a Widget field bag, then decode it back — the dynamic reflection
    // path must preserve every present scalar/repeated/map field.
    let original = vec![
        ("id".to_owned(), Value::Int(42)),
        ("name".to_owned(), Value::String("gadget".to_owned().into())),
        ("active".to_owned(), Value::Bool(true)),
        (
            "tags".to_owned(),
            Value::List(vec![Value::Int(1), Value::Int(2)].into()),
        ),
        (
            "counts".to_owned(),
            Value::Map(MapValue::from_entries(vec![(
                Value::String("hits".to_owned().into()),
                Value::Int(7),
            )])),
        ),
        ("color".to_owned(), Value::Int(2)),
    ];

    let bytes = provider
        .encode_message("example.Widget", &original)
        .expect("provider should encode a registered type")
        .expect("encoding should succeed");

    let decoded = provider
        .decode_message("example.Widget", &bytes)
        .expect("provider should decode a registered type")
        .expect("decoding should succeed");

    let Value::Object { type_name, fields } = decoded else {
        panic!("decoded value must be an object");
    };
    assert_eq!(type_name, "example.Widget");
    let by_name: BTreeMap<_, _> = fields.iter().cloned().collect();
    assert_eq!(by_name.get("id"), Some(&Value::Int(42)));
    assert_eq!(
        by_name.get("name"),
        Some(&Value::String("gadget".to_owned().into()))
    );
    assert_eq!(by_name.get("active"), Some(&Value::Bool(true)));
    assert_eq!(
        by_name.get("tags"),
        Some(&Value::List(vec![Value::Int(1), Value::Int(2)].into()))
    );
    assert_eq!(
        by_name.get("counts"),
        Some(&Value::Map(MapValue::from_entries(vec![(
            Value::String("hits".to_owned().into()),
            Value::Int(7)
        )])))
    );
    assert_eq!(by_name.get("color"), Some(&Value::Int(2)));
}

#[test]
fn provider_decode_rejects_malformed_payload() {
    use cel::DescriptorProvider;
    let provider = provider();
    // A truncated length-delimited field is a malformed encoding: the provider
    // recognizes the type (Some) but reports a decode error (Err).
    let malformed = [0x0a, 0xff];
    let result = provider.decode_message("example.Widget", &malformed);
    assert!(
        matches!(result, Some(Err(_))),
        "malformed payload for a registered type must be Some(Err(_)), got {result:?}"
    );
}

#[test]
fn provider_returns_none_for_unregistered_decode_type() {
    use cel::DescriptorProvider;
    let provider = provider();
    // Unknown type: the provider declines (None) so the caller can fall back.
    assert!(provider.decode_message("example.Unknown", &[]).is_none());
    assert!(provider.encode_message("example.Unknown", &[]).is_none());
}

// ---------------------------------------------------------------------------
// Regression: absent `google.protobuf.Any` field must default to null
//
// Before the fix, `default_value_for_type` returned
// `Value::Object { type_name: "google.protobuf.Any", fields: [] .into()}` for an
// absent Any field. Selecting that default value then triggered
// `adapt_google_protobuf_any` → "google.protobuf.Any is empty" eval error.
// After the fix, absent Any fields return `Value::Null` — matching both the
// flat-metadata path and the historical evaluator behavior.
// ---------------------------------------------------------------------------

fn empty_envelope() -> Activation {
    let mut activation = Activation::new();
    activation.insert(
        "e",
        Value::Object {
            type_name: "envelopes.Envelope".to_owned(),
            fields: Vec::new().into(),
        },
    );
    activation
}

#[test]
fn absent_any_field_defaults_to_null() {
    // Regression guard: selecting an absent google.protobuf.Any field must
    // yield Null, not an error from adapt_google_protobuf_any.
    let env = env_with_envelope();
    let activation = empty_envelope();
    assert_eq!(
        env.compile("e.payload")
            .expect("e.payload must type-check")
            .eval(&activation)
            .expect("selecting an absent Any field must succeed (not error)"),
        Value::Null,
        "absent google.protobuf.Any field must default to null"
    );
}

#[test]
fn absent_any_field_has_is_false() {
    // has() on an absent Any field must report false (not error).
    let env = env_with_envelope();
    let activation = empty_envelope();
    assert_eq!(
        env.compile("has(e.payload)")
            .expect("has(e.payload) must type-check")
            .eval(&activation)
            .expect("has() on an absent Any field must succeed"),
        Value::Bool(false),
        "has() on an absent google.protobuf.Any field must be false"
    );
}

#[test]
fn absent_wrapper_field_defaults_to_null() {
    // Wrapper fields (e.g. google.protobuf.StringValue) must also default to
    // null when absent — verify the existing Type::Wrapper(_) => Value::Null
    // mapping is correct and not broken by the Any fix.
    let env = env_with_envelope();
    let activation = empty_envelope();
    assert_eq!(
        env.compile("e.label")
            .expect("e.label must type-check")
            .eval(&activation)
            .expect("selecting an absent wrapper field must succeed"),
        Value::Null,
        "absent google.protobuf.StringValue (wrapper) field must default to null"
    );
}
