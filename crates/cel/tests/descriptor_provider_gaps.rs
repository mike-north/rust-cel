//! End-to-end and unit coverage for the extended [`DescriptorProvider`] queries
//! that let a provider express the message, enum, and extension metadata the CEL
//! evaluator previously hardcoded for the conformance fixtures.
//!
//! These tests deliberately use a *synthetic* message/enum (`shop.Gadget` /
//! `shop.Color`) rather than the conformance `TestAllTypes` types, so they prove
//! the trait methods drive real behavior on metadata the built-in conformance
//! fallbacks know nothing about.
//!
//! The seven gaps under test:
//!
//! 1. Message wire decode/encode (`decode_message` / `encode_message`) for
//!    `google.protobuf.Any` support — unit-tested at the trait/default level
//!    because the public API offers no `Any` round-trip for a custom type yet.
//! 2. Enum metadata keyed by enum type (`has_enum_type`,
//!    `enum_value_by_label`, `enum_label_by_value`).
//! 3. Field→enum-type mapping (`field_enum_type`) driving strong enum semantics.
//! 4. Extension fields (`extension_field_type`) via `proto.hasExt`.
//! 5. Derived defaults (`default_field_value`) on field access.
//! 6. JSON-name lookup (`field_by_json_name`).
//! 7. Classification helpers — intentionally NOT added to the trait; see the
//!    module-level note in `descriptor.rs`. No test, by design.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cel::{
    Activation, DescriptorProvider, Env, FieldPresenceRule, ProtoEnumConstant, ProtoEnumSemantics,
    Type, Value,
};

// ---------------------------------------------------------------------------
// A hand-rolled custom provider for a synthetic message + enum.
// ---------------------------------------------------------------------------

/// Fully-qualified name of the synthetic message type.
const GADGET: &str = "shop.Gadget";
/// Fully-qualified name of the synthetic enum type.
const COLOR: &str = "shop.Color";
/// Fully-qualified name of a synthetic proto2 extension on `shop.Gadget`.
const PRIORITY_EXT: &str = "shop.priority_ext";

/// A minimal hand-written [`DescriptorProvider`] for `shop.Gadget` with:
///
/// - `count: int` — proto3 scalar (zero-value absence presence).
/// - `color: shop.Color` — an enum-typed field (reported as `Int` by
///   `field_type`, with `field_enum_type` recovering the enum name).
/// - `nickname` — declares an explicit `json_name` of `"displayName"`.
///
/// The enum `shop.Color` has constants `RED = 0`, `GREEN = 1`, `BLUE = 2`.
///
/// This provider answers every extended query directly; it does **not** reuse
/// `FlatMapDescriptorProvider`, so it exercises the `dyn` seam end-to-end.
#[derive(Debug)]
struct GadgetDescriptorProvider {
    fields: BTreeMap<String, BTreeMap<String, Type>>,
    defaults: BTreeMap<String, BTreeMap<String, Value>>,
    oneof_fields: BTreeMap<String, BTreeSet<String>>,
    proto2_fields: BTreeMap<String, BTreeSet<String>>,
    enum_constants: BTreeMap<String, ProtoEnumConstant>,
}

impl GadgetDescriptorProvider {
    fn new() -> Self {
        let mut gadget_fields = BTreeMap::new();
        gadget_fields.insert("count".to_owned(), Type::Int);
        // Enum fields are reported as Int under legacy semantics; the enum type
        // name is recovered via `field_enum_type`.
        gadget_fields.insert("color".to_owned(), Type::Int);
        gadget_fields.insert("nickname".to_owned(), Type::String);
        // The proto2 extension is also selectable as a field keyed by its
        // fully-qualified name, mirroring how `proto.getExt`/`proto.hasExt`
        // read it off the message.
        gadget_fields.insert(PRIORITY_EXT.to_owned(), Type::Int);
        let mut fields = BTreeMap::new();
        fields.insert(GADGET.to_owned(), gadget_fields);

        let mut enum_constants = BTreeMap::new();
        enum_constants.insert(format!("{COLOR}.RED"), ProtoEnumConstant::new(COLOR, 0));
        enum_constants.insert(format!("{COLOR}.GREEN"), ProtoEnumConstant::new(COLOR, 1));
        enum_constants.insert(format!("{COLOR}.BLUE"), ProtoEnumConstant::new(COLOR, 2));

        Self {
            fields,
            defaults: BTreeMap::new(),
            oneof_fields: BTreeMap::new(),
            proto2_fields: BTreeMap::new(),
            enum_constants,
        }
    }
}

impl DescriptorProvider for GadgetDescriptorProvider {
    fn field_type(&self, type_name: &str, field: &str) -> Option<Type> {
        self.fields
            .get(type_name)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    fn message_fields(&self, type_name: &str) -> Option<&BTreeMap<String, Type>> {
        self.fields.get(type_name)
    }

    fn has_message_type(&self, type_name: &str) -> bool {
        self.fields.contains_key(type_name)
    }

    fn field_default(&self, type_name: &str, field: &str) -> Option<&Value> {
        self.defaults
            .get(type_name)
            .and_then(|defaults| defaults.get(field))
    }

    fn field_presence_rule(&self, type_name: &str, field: &str) -> FieldPresenceRule {
        if self
            .proto2_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field))
        {
            return FieldPresenceRule::Explicit;
        }
        if self.fields.contains_key(type_name) {
            return FieldPresenceRule::ZeroValueAbsence;
        }
        FieldPresenceRule::Unknown
    }

    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant> {
        self.enum_constants.get(fq_name)
    }

    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.enum_constants
    }

    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.fields
    }

    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.defaults
    }

    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.oneof_fields
    }

    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.proto2_fields
    }

    // --- Extended queries -------------------------------------------------

    fn has_enum_type(&self, enum_type: &str) -> bool {
        enum_type == COLOR
    }

    fn enum_value_by_label(&self, enum_type: &str, label: &str) -> Option<i64> {
        if enum_type != COLOR {
            return None;
        }
        match label {
            "RED" => Some(0),
            "GREEN" => Some(1),
            "BLUE" => Some(2),
            _ => None,
        }
    }

    fn enum_label_by_value(&self, enum_type: &str, value: i64) -> Option<String> {
        if enum_type != COLOR {
            return None;
        }
        match value {
            0 => Some("RED".to_owned()),
            1 => Some("GREEN".to_owned()),
            2 => Some("BLUE".to_owned()),
            _ => None,
        }
    }

    fn field_enum_type(&self, type_name: &str, field: &str) -> Option<String> {
        (type_name == GADGET && field == "color").then(|| COLOR.to_owned())
    }

    fn extension_field_type(&self, fq_extension_name: &str) -> Option<Type> {
        (fq_extension_name == PRIORITY_EXT).then_some(Type::Int)
    }

    fn default_field_value(
        &self,
        type_name: &str,
        field: &str,
        semantics: ProtoEnumSemantics,
    ) -> Option<Value> {
        if type_name != GADGET {
            return None;
        }
        match field {
            // A non-zero derived default proves the provider's value wins over
            // the zero-value the descriptor-map fallback would otherwise derive.
            "count" => Some(Value::Int(7)),
            "color" => Some(enum_value(COLOR, 0, semantics)),
            _ => None,
        }
    }

    fn field_by_json_name(&self, type_name: &str, json_name: &str) -> Option<String> {
        (type_name == GADGET && json_name == "displayName").then(|| "nickname".to_owned())
    }
}

/// Builds a `shop.Gadget` object value with the supplied field values.
fn gadget(fields: Vec<(&str, Value)>) -> Value {
    Value::Object {
        type_name: GADGET.to_owned(),
        fields: fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<Vec<_>>()
            .into(),
    }
}

/// Renders an enum constant the way the evaluator does for the given semantics.
fn enum_value(type_name: &str, value: i32, semantics: ProtoEnumSemantics) -> Value {
    match semantics {
        ProtoEnumSemantics::LegacyInt => Value::Int(i64::from(value)),
        ProtoEnumSemantics::Strong => Value::Enum {
            type_name: type_name.to_owned(),
            value,
        },
        other => panic!(
            "unhandled ProtoEnumSemantics variant added after this test was written: {other:?}"
        ),
    }
}

/// Builds an environment whose descriptor metadata comes from the custom
/// provider, declares a `g: shop.Gadget` variable, and uses the supplied enum
/// semantics.
fn gadget_env(semantics: ProtoEnumSemantics) -> Env {
    Env::builder()
        .with_variable("g", Type::Message(GADGET.to_owned()))
        .with_proto_enum_semantics(semantics)
        .with_descriptor_provider(Arc::new(GadgetDescriptorProvider::new()))
        .build()
}

// ===========================================================================
// Gap 2 + 3: enum metadata + field→enum-type driving the enum constructor.
// ===========================================================================

#[test]
fn provider_drives_enum_constructor_from_label_strong() {
    // `shop.Color("GREEN")` resolves the enum type via `has_enum_type` and the
    // label via `enum_value_by_label`, both answered by the custom provider.
    let env = gadget_env(ProtoEnumSemantics::Strong);
    let program = env
        .compile("shop.Color(\"GREEN\")")
        .expect("enum constructor must type-check");
    assert_eq!(
        program.eval(&Activation::new()).unwrap(),
        Value::Enum {
            type_name: COLOR.to_owned(),
            value: 1,
        }
    );
}

#[test]
fn provider_drives_enum_constructor_from_int_legacy() {
    // Under legacy semantics the same constructor yields a plain int.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let program = env
        .compile("shop.Color(2)")
        .expect("enum constructor must type-check");
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(2));
}

#[test]
fn provider_enum_constructor_rejects_unknown_label() {
    // A label the provider does not recognize must surface a graceful eval
    // error (the provider returns None, and there is no conformance fallback for
    // this synthetic enum).
    let env = gadget_env(ProtoEnumSemantics::Strong);
    let program = env.compile("shop.Color(\"MAUVE\")").unwrap();
    let error = program
        .eval(&Activation::new())
        .expect_err("an unknown enum label must be an eval error");
    assert!(
        error.to_string().contains("invalid enum name"),
        "expected an invalid-enum-name error, got: {error}"
    );
}

// ===========================================================================
// Gap 3: field→enum-type mapping drives strong enum field semantics.
// ===========================================================================

#[test]
fn provider_field_enum_type_strongly_types_selected_field() {
    // Selecting `g.color` (declared `Int` by `field_type`) under strong
    // semantics must observe a strong enum value, because `field_enum_type`
    // recovers the enum type name the legacy `Int` would otherwise hide.
    let env = gadget_env(ProtoEnumSemantics::Strong);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![("color", Value::Int(2))]));

    let program = env.compile("g.color").expect("g.color must type-check");
    assert_eq!(
        program.eval(&activation).unwrap(),
        Value::Enum {
            type_name: COLOR.to_owned(),
            value: 2,
        }
    );
}

#[test]
fn provider_field_enum_type_legacy_leaves_int() {
    // Under legacy semantics the same field select stays an int — strong typing
    // applies only when the environment opts into it.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![("color", Value::Int(2))]));

    let program = env.compile("g.color").unwrap();
    assert_eq!(program.eval(&activation).unwrap(), Value::Int(2));
}

// ===========================================================================
// Gap 5: derived defaults on field access.
// ===========================================================================

#[test]
fn provider_default_field_value_wins_over_zero_default() {
    // `g.count` is absent from the object. The provider's `default_field_value`
    // returns Int(7), which must take precedence over the Int(0) the
    // descriptor-map fallback would derive from the field type.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![]));

    let program = env.compile("g.count").expect("g.count must type-check");
    assert_eq!(program.eval(&activation).unwrap(), Value::Int(7));
}

#[test]
fn provider_default_field_value_applies_enum_default_under_strong() {
    // The absent `color` field derives its default through the provider, which
    // renders it as a strong enum under strong semantics.
    let env = gadget_env(ProtoEnumSemantics::Strong);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![]));

    let program = env.compile("g.color").unwrap();
    assert_eq!(
        program.eval(&activation).unwrap(),
        Value::Enum {
            type_name: COLOR.to_owned(),
            value: 0,
        }
    );
}

#[test]
fn provider_returns_none_default_falls_back_to_no_such_field() {
    // For a field the provider declares no default for and that is not in the
    // object, selection must surface the graceful no_such_field error — proving
    // the None return falls through to the existing descriptor-map logic.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![]));

    let parsed = env.parse("g.absent").expect("parse must succeed");
    let program = env
        .compile_unchecked_ast(parsed)
        .expect("unchecked compile should succeed for shallow test AST");
    let error = program
        .eval(&activation)
        .expect_err("selecting an undeclared field must be a graceful eval error");
    assert!(
        error.to_string().contains("no_such_field") || error.to_string().contains("no such field"),
        "expected a no-such-field error, got: {error}"
    );
}

// ===========================================================================
// Gap 4: extension field type drives proto.hasExt resolution.
// ===========================================================================

#[test]
fn provider_extension_field_type_resolves_has_ext() {
    // `proto.hasExt(g, shop.priority_ext)` resolves the extension name through
    // `extension_field_type` (the provider recognizes `shop.priority_ext`) and
    // then reports presence of the `priority_ext` field on the object.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![("shop.priority_ext", Value::Int(5))]));

    let parsed = env
        .parse("proto.hasExt(g, shop.priority_ext)")
        .expect("parse must succeed");
    let program = env
        .compile_unchecked_ast(parsed)
        .expect("unchecked compile should succeed for shallow test AST");
    assert_eq!(program.eval(&activation).unwrap(), Value::Bool(true));
}

#[test]
fn provider_unknown_extension_is_eval_error() {
    // An extension the provider does not register (and that is not a conformance
    // fixture extension) must surface a graceful "unknown proto extension"
    // error rather than panicking.
    let env = gadget_env(ProtoEnumSemantics::LegacyInt);
    let mut activation = Activation::new();
    activation.insert("g", gadget(vec![]));

    let parsed = env
        .parse("proto.hasExt(g, shop.missing_ext)")
        .expect("parse must succeed");
    let program = env
        .compile_unchecked_ast(parsed)
        .expect("unchecked compile should succeed for shallow test AST");
    let error = program
        .eval(&activation)
        .expect_err("an unregistered extension must be an eval error");
    assert!(
        error.to_string().contains("unknown proto extension"),
        "expected an unknown-extension error, got: {error}"
    );
}

// ===========================================================================
// Gap 6: JSON-name lookup (trait-level — checker JSON resolution is not yet
// provider-threaded; see the report). The provider answers the override and the
// default lowerCamelCase derivation is unaffected.
// ===========================================================================

#[test]
fn provider_field_by_json_name_resolves_override() {
    let provider = GadgetDescriptorProvider::new();
    // Explicit json_name override: "displayName" maps to the proto field
    // "nickname".
    assert_eq!(
        provider.field_by_json_name(GADGET, "displayName"),
        Some("nickname".to_owned())
    );
    // A json name the provider does not register returns None so the caller can
    // fall back to the default lowerCamelCase inversion.
    assert_eq!(provider.field_by_json_name(GADGET, "count"), None);
    // Unknown type → None.
    assert_eq!(
        provider.field_by_json_name("shop.Other", "displayName"),
        None
    );
}

// ===========================================================================
// Gap 1: message wire decode/encode (trait-level). The public API offers no
// custom-type Any round-trip yet, so this verifies the provider's own decode /
// encode methods and that the trait default returns None (fall-through).
// ===========================================================================

/// A provider that round-trips a single-field `shop.Tag { name: string }`
/// message through a trivial length-prefixed wire form, to prove the
/// decode/encode seam works without the conformance encoder.
#[derive(Debug)]
struct TagWireProvider;

const TAG: &str = "shop.Tag";

impl DescriptorProvider for TagWireProvider {
    fn field_type(&self, _type_name: &str, _field: &str) -> Option<Type> {
        None
    }
    fn message_fields(&self, _type_name: &str) -> Option<&BTreeMap<String, Type>> {
        None
    }
    fn has_message_type(&self, _type_name: &str) -> bool {
        false
    }
    fn field_default(&self, _type_name: &str, _field: &str) -> Option<&Value> {
        None
    }
    fn field_presence_rule(&self, _type_name: &str, _field: &str) -> FieldPresenceRule {
        FieldPresenceRule::Unknown
    }
    fn enum_constant(&self, _fq_name: &str) -> Option<&ProtoEnumConstant> {
        None
    }
    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, ProtoEnumConstant>> =
            std::sync::OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }
    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, BTreeMap<String, Type>>> =
            std::sync::OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }
    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, BTreeMap<String, Value>>> =
            std::sync::OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }
    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, BTreeSet<String>>> =
            std::sync::OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }
    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, BTreeSet<String>>> =
            std::sync::OnceLock::new();
        EMPTY.get_or_init(BTreeMap::new)
    }

    fn encode_message(
        &self,
        type_name: &str,
        fields: &[(String, Value)],
    ) -> Option<Result<Vec<u8>, String>> {
        if type_name != TAG {
            return None;
        }
        Some(match fields {
            [(field, Value::String(name))] if field == "name" => {
                let mut bytes = vec![name.len() as u8];
                bytes.extend_from_slice(name.as_bytes());
                Ok(bytes)
            }
            _ => Err(format!("shop.Tag cannot encode fields {fields:?}")),
        })
    }

    fn decode_message(&self, type_name: &str, bytes: &[u8]) -> Option<Result<Value, String>> {
        if type_name != TAG {
            return None;
        }
        let Some((&len, rest)) = bytes.split_first() else {
            return Some(Err("shop.Tag payload is empty".to_owned()));
        };
        if rest.len() != usize::from(len) {
            return Some(Err("shop.Tag payload length mismatch".to_owned()));
        }
        Some(match String::from_utf8(rest.to_vec()) {
            Ok(name) => Ok(Value::Object {
                type_name: TAG.to_owned(),
                fields: vec![("name".to_owned(), Value::String(name.into()))].into(),
            }),
            Err(error) => Err(format!("shop.Tag decode error: {error}")),
        })
    }
}

#[test]
fn provider_message_encode_decode_round_trip() {
    let provider = TagWireProvider;
    let fields = vec![("name".to_owned(), Value::String("widget".to_owned().into()))];

    let bytes = provider
        .encode_message(TAG, &fields)
        .expect("provider handles shop.Tag")
        .expect("encoding succeeds");
    let decoded = provider
        .decode_message(TAG, &bytes)
        .expect("provider handles shop.Tag")
        .expect("decoding succeeds");

    assert_eq!(
        decoded,
        Value::Object {
            type_name: TAG.to_owned(),
            fields: fields.into(),
        }
    );
}

#[test]
fn provider_decode_reports_malformed_payload() {
    let provider = TagWireProvider;
    // Declared length 5 but only 2 bytes follow → a structured decode error,
    // distinct from "not handled" (None).
    let decoded = provider.decode_message(TAG, &[5, b'h', b'i']);
    match decoded {
        Some(Err(message)) => assert!(message.contains("length mismatch")),
        other => panic!("expected a decode error, got {other:?}"),
    }
}

#[test]
fn provider_decode_encode_return_none_for_unhandled_type() {
    // The discriminating contract: None means "I don't handle this type", which
    // is how the evaluator decides to fall back to its built-in codec.
    let provider = TagWireProvider;
    assert!(provider.decode_message("shop.Other", &[0]).is_none());
    assert!(provider.encode_message("shop.Other", &[]).is_none());
}

// ===========================================================================
// Trait defaults: every extended method defaults to None / false so existing
// third-party providers keep compiling and fall back cleanly.
// ===========================================================================

/// A provider that overrides only the required methods and relies on the
/// default implementations for every extended query.
#[derive(Debug, Default)]
struct DefaultsOnlyProvider {
    empty_fields: BTreeMap<String, BTreeMap<String, Type>>,
    empty_defaults: BTreeMap<String, BTreeMap<String, Value>>,
    empty_oneof: BTreeMap<String, BTreeSet<String>>,
    empty_proto2: BTreeMap<String, BTreeSet<String>>,
    empty_enums: BTreeMap<String, ProtoEnumConstant>,
}

impl DescriptorProvider for DefaultsOnlyProvider {
    fn field_type(&self, _type_name: &str, _field: &str) -> Option<Type> {
        None
    }
    fn message_fields(&self, _type_name: &str) -> Option<&BTreeMap<String, Type>> {
        None
    }
    fn has_message_type(&self, _type_name: &str) -> bool {
        false
    }
    fn field_default(&self, _type_name: &str, _field: &str) -> Option<&Value> {
        None
    }
    fn field_presence_rule(&self, _type_name: &str, _field: &str) -> FieldPresenceRule {
        FieldPresenceRule::Unknown
    }
    fn enum_constant(&self, _fq_name: &str) -> Option<&ProtoEnumConstant> {
        None
    }
    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.empty_enums
    }
    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.empty_fields
    }
    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.empty_defaults
    }
    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_oneof
    }
    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_proto2
    }
}

#[test]
fn trait_defaults_return_none_and_false() {
    let provider = DefaultsOnlyProvider::default();
    assert_eq!(provider.decode_message("any.Type", &[0]), None);
    assert_eq!(provider.encode_message("any.Type", &[]), None);
    assert!(!provider.has_enum_type("any.Enum"));
    assert_eq!(provider.enum_value_by_label("any.Enum", "X"), None);
    assert_eq!(provider.enum_label_by_value("any.Enum", 0), None);
    assert_eq!(provider.field_enum_type("any.Type", "f"), None);
    assert_eq!(provider.extension_field_type("any.ext"), None);
    assert_eq!(
        provider.default_field_value("any.Type", "f", ProtoEnumSemantics::LegacyInt),
        None
    );
    assert_eq!(provider.field_by_json_name("any.Type", "f"), None);
}

// ===========================================================================
// FlatMapDescriptorProvider answers the three enum-metadata queries from its
// five maps. We obtain a built flat-map provider through the public Env →
// CheckedAst → descriptor() path (its fields are crate-private).
// ===========================================================================

/// Builds a flat-map-backed provider populated with the `shop.Color` constants
/// and returns it through the public `CheckedAst::descriptor()` accessor.
fn flat_map_color_provider() -> Arc<dyn DescriptorProvider> {
    let env = Env::builder()
        .with_proto_enum_constant("shop.Color.RED", COLOR, 0)
        .with_proto_enum_constant("shop.Color.GREEN", COLOR, 1)
        .with_proto_enum_constant("shop.Color.BLUE", COLOR, 2)
        .build();
    let parsed = env.parse("1").expect("trivial parse");
    let checked = env.check(parsed).expect("trivial check");
    Arc::clone(checked.descriptor())
}

#[test]
fn flat_map_answers_has_enum_type() {
    let provider = flat_map_color_provider();
    assert!(provider.has_enum_type(COLOR));
    assert!(!provider.has_enum_type("shop.Unknown"));
}

#[test]
fn flat_map_answers_enum_value_by_label() {
    let provider = flat_map_color_provider();
    assert_eq!(provider.enum_value_by_label(COLOR, "GREEN"), Some(1));
    assert_eq!(provider.enum_value_by_label(COLOR, "BLUE"), Some(2));
    // Unknown label and unknown enum type both return None.
    assert_eq!(provider.enum_value_by_label(COLOR, "MAUVE"), None);
    assert_eq!(provider.enum_value_by_label("shop.Unknown", "RED"), None);
}

#[test]
fn flat_map_answers_enum_label_by_value() {
    let provider = flat_map_color_provider();
    assert_eq!(
        provider.enum_label_by_value(COLOR, 0),
        Some("RED".to_owned())
    );
    assert_eq!(
        provider.enum_label_by_value(COLOR, 2),
        Some("BLUE".to_owned())
    );
    // No constant with value 9 → None.
    assert_eq!(provider.enum_label_by_value(COLOR, 9), None);
    // Unknown enum type → None.
    assert_eq!(provider.enum_label_by_value("shop.Unknown", 0), None);
}

#[test]
fn flat_map_extended_queries_without_data_default_to_none() {
    // The flat map cannot answer the wire/extension/default/json queries even
    // when it holds enum data, so those keep the trait default None/false.
    let provider = flat_map_color_provider();
    assert_eq!(provider.decode_message(GADGET, &[0]), None);
    assert_eq!(provider.encode_message(GADGET, &[]), None);
    assert_eq!(provider.field_enum_type(GADGET, "color"), None);
    assert_eq!(provider.extension_field_type(PRIORITY_EXT), None);
    assert_eq!(
        provider.default_field_value(GADGET, "count", ProtoEnumSemantics::LegacyInt),
        None
    );
    assert_eq!(provider.field_by_json_name(GADGET, "displayName"), None);
}

// ===========================================================================
// Enum-metadata trait defaults DERIVE from `proto_enum_constants`/`enum_constant`.
//
// The eval call sites consult `has_enum_type` / `enum_value_by_label` /
// `enum_label_by_value` provider-first. A pre-existing third-party provider that
// only populates the enum-constant map (and does NOT override the three derived
// queries) must keep working: the defaults answer those queries from the
// constant data, so enum construction and label rendering still function.
// ===========================================================================

/// A provider that registers `shop.Color` constants through ONLY
/// `proto_enum_constants` / `enum_constant`, and deliberately does NOT override
/// `has_enum_type`, `enum_value_by_label`, or `enum_label_by_value`. It exercises
/// the trait defaults that derive those answers from the constant data.
#[derive(Debug)]
struct EnumConstantsOnlyProvider {
    fields: BTreeMap<String, BTreeMap<String, Type>>,
    empty_defaults: BTreeMap<String, BTreeMap<String, Value>>,
    empty_oneof: BTreeMap<String, BTreeSet<String>>,
    empty_proto2: BTreeMap<String, BTreeSet<String>>,
    enum_constants: BTreeMap<String, ProtoEnumConstant>,
}

impl EnumConstantsOnlyProvider {
    fn new() -> Self {
        let mut enum_constants = BTreeMap::new();
        enum_constants.insert(format!("{COLOR}.RED"), ProtoEnumConstant::new(COLOR, 0));
        enum_constants.insert(format!("{COLOR}.GREEN"), ProtoEnumConstant::new(COLOR, 1));
        enum_constants.insert(format!("{COLOR}.BLUE"), ProtoEnumConstant::new(COLOR, 2));
        Self {
            fields: BTreeMap::new(),
            empty_defaults: BTreeMap::new(),
            empty_oneof: BTreeMap::new(),
            empty_proto2: BTreeMap::new(),
            enum_constants,
        }
    }
}

impl DescriptorProvider for EnumConstantsOnlyProvider {
    fn field_type(&self, _type_name: &str, _field: &str) -> Option<Type> {
        None
    }
    fn message_fields(&self, _type_name: &str) -> Option<&BTreeMap<String, Type>> {
        None
    }
    fn has_message_type(&self, _type_name: &str) -> bool {
        false
    }
    fn field_default(&self, _type_name: &str, _field: &str) -> Option<&Value> {
        None
    }
    fn field_presence_rule(&self, _type_name: &str, _field: &str) -> FieldPresenceRule {
        FieldPresenceRule::Unknown
    }
    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant> {
        self.enum_constants.get(fq_name)
    }
    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.enum_constants
    }
    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.fields
    }
    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.empty_defaults
    }
    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_oneof
    }
    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_proto2
    }
    // NOTE: deliberately no override of has_enum_type / enum_value_by_label /
    // enum_label_by_value — those are the methods under test.
}

#[test]
fn constants_only_provider_derives_has_enum_type() {
    // The default `has_enum_type` scans the registered constants.
    let provider = EnumConstantsOnlyProvider::new();
    assert!(provider.has_enum_type(COLOR));
    assert!(!provider.has_enum_type("shop.Unknown"));
}

#[test]
fn constants_only_provider_derives_enum_value_by_label() {
    // The default `enum_value_by_label` looks the constant up by
    // "{enum_type}.{label}" and confirms the enum type.
    let provider = EnumConstantsOnlyProvider::new();
    assert_eq!(provider.enum_value_by_label(COLOR, "GREEN"), Some(1));
    assert_eq!(provider.enum_value_by_label(COLOR, "BLUE"), Some(2));
    // Unknown label and unknown enum type both return None.
    assert_eq!(provider.enum_value_by_label(COLOR, "MAUVE"), None);
    assert_eq!(provider.enum_value_by_label("shop.Unknown", "RED"), None);
}

#[test]
fn constants_only_provider_derives_enum_label_by_value() {
    // The default `enum_label_by_value` scans for the matching (enum_type, value)
    // constant and recovers its label from the fully-qualified key. This is the
    // "label rendering" path.
    let provider = EnumConstantsOnlyProvider::new();
    assert_eq!(
        provider.enum_label_by_value(COLOR, 0),
        Some("RED".to_owned())
    );
    assert_eq!(
        provider.enum_label_by_value(COLOR, 2),
        Some("BLUE".to_owned())
    );
    // No constant with value 9 → None; unknown enum type → None.
    assert_eq!(provider.enum_label_by_value(COLOR, 9), None);
    assert_eq!(provider.enum_label_by_value("shop.Unknown", 0), None);
}

#[test]
fn constants_only_provider_drives_enum_constructor_end_to_end() {
    // End-to-end: a provider that ONLY registers enum constants still drives the
    // string-label enum constructor, because the evaluator's provider-first
    // `has_enum_type` + `enum_value_by_label` queries are answered by the trait
    // defaults derived from the constant data.
    let env = Env::builder()
        .with_proto_enum_semantics(ProtoEnumSemantics::Strong)
        .with_descriptor_provider(Arc::new(EnumConstantsOnlyProvider::new()))
        .build();
    let program = env
        .compile("shop.Color(\"GREEN\")")
        .expect("enum constructor must type-check");
    assert_eq!(
        program.eval(&Activation::new()).unwrap(),
        Value::Enum {
            type_name: COLOR.to_owned(),
            value: 1,
        }
    );
}

// ===========================================================================
// A provider-returned enum value outside int32 range surfaces a range error,
// not an "invalid enum name" error.
// ===========================================================================

/// A provider whose `enum_value_by_label` maps a known label to a value far
/// outside int32 range, to prove the constructor reports the int32 range error
/// (the same one the integer constructor uses) rather than masking it as an
/// unknown-name error.
#[derive(Debug)]
struct OutOfRangeEnumProvider {
    fields: BTreeMap<String, BTreeMap<String, Type>>,
    empty_defaults: BTreeMap<String, BTreeMap<String, Value>>,
    empty_oneof: BTreeMap<String, BTreeSet<String>>,
    empty_proto2: BTreeMap<String, BTreeSet<String>>,
    enum_constants: BTreeMap<String, ProtoEnumConstant>,
}

impl OutOfRangeEnumProvider {
    fn new() -> Self {
        Self {
            fields: BTreeMap::new(),
            empty_defaults: BTreeMap::new(),
            empty_oneof: BTreeMap::new(),
            empty_proto2: BTreeMap::new(),
            enum_constants: BTreeMap::new(),
        }
    }
}

impl DescriptorProvider for OutOfRangeEnumProvider {
    fn field_type(&self, _type_name: &str, _field: &str) -> Option<Type> {
        None
    }
    fn message_fields(&self, _type_name: &str) -> Option<&BTreeMap<String, Type>> {
        None
    }
    fn has_message_type(&self, _type_name: &str) -> bool {
        false
    }
    fn field_default(&self, _type_name: &str, _field: &str) -> Option<&Value> {
        None
    }
    fn field_presence_rule(&self, _type_name: &str, _field: &str) -> FieldPresenceRule {
        FieldPresenceRule::Unknown
    }
    fn enum_constant(&self, _fq_name: &str) -> Option<&ProtoEnumConstant> {
        None
    }
    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.enum_constants
    }
    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.fields
    }
    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.empty_defaults
    }
    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_oneof
    }
    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.empty_proto2
    }

    fn has_enum_type(&self, enum_type: &str) -> bool {
        enum_type == COLOR
    }

    fn enum_value_by_label(&self, enum_type: &str, label: &str) -> Option<i64> {
        // "HUGE" resolves to a value beyond int32 range; every other label is
        // unknown.
        (enum_type == COLOR && label == "HUGE").then_some(i64::from(i32::MAX) + 1)
    }
}

#[test]
fn provider_enum_label_out_of_int32_range_is_range_error() {
    // The provider knows the label "HUGE" but maps it to a value beyond int32
    // range. The constructor must surface the int32 range error — the same one
    // the integer enum constructor reports — not an "invalid enum name" error
    // (which would mask the real cause).
    let env = Env::builder()
        .with_proto_enum_semantics(ProtoEnumSemantics::Strong)
        .with_descriptor_provider(Arc::new(OutOfRangeEnumProvider::new()))
        .build();
    let program = env
        .compile("shop.Color(\"HUGE\")")
        .expect("enum constructor must type-check");
    let error = program
        .eval(&Activation::new())
        .expect_err("an out-of-int32-range enum value must be an eval error");
    let message = error.to_string();
    assert!(
        message.contains("range error") && message.contains("int32"),
        "expected an int32 range error, got: {message}"
    );
    assert!(
        !message.contains("invalid enum name"),
        "range error must not be masked as an invalid-enum-name error, got: {message}"
    );
}
