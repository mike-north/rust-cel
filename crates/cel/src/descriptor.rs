//! Descriptor-provider abstraction for protobuf message and enum metadata.
//!
//! This module defines the `DescriptorProvider` trait and the concrete
//! `FlatMapDescriptorProvider` that wraps the five legacy flat maps previously
//! threaded individually through `EnvBuilder → Env → CheckedAst → EvalDeps →
//! EvalContext → BlockLazyScope`.  Callers that previously held five separate
//! `BTreeMap` fields now hold a single `Arc<FlatMapDescriptorProvider>`.
//!
//! # Design constraints
//!
//! - Zero behavior change: `FlatMapDescriptorProvider` delegates every query
//!   to the same map look-ups the old code performed inline.
//! - The `DescriptorProvider` trait is public so a future
//!   `ProtobufDescriptorProvider` (backed by a decoded `FileDescriptorSet`) can
//!   be swapped in without changing any `Env`/`EvalContext` fields.
//! - `FlatMapDescriptorProvider` derives `PartialEq` so `CheckedAst` (which
//!   derives `PartialEq`) can continue to use a derived impl via
//!   `Arc<FlatMapDescriptorProvider>: PartialEq`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::{ProtoEnumConstant, ProtoEnumSemantics, Type, Value};

// ---------------------------------------------------------------------------
// FieldPresenceRule
// ---------------------------------------------------------------------------

/// How CEL determines field presence for a single proto message field.
///
/// This names the three branches that `descriptor_backed_object_field_presence`
/// previously computed inline.  The rules are:
///
/// - [`ZeroValueAbsence`](FieldPresenceRule::ZeroValueAbsence) — standard
///   proto3 non-oneof scalar: `has(msg.field)` is `true` only when the field
///   value is non-default (non-zero / non-empty).
/// - [`Explicit`](FieldPresenceRule::Explicit) — proto3 `oneof` member or
///   proto2 singular field: `has(msg.field)` is `true` whenever the field is
///   present in the wire representation, regardless of value.
/// - [`Unknown`](FieldPresenceRule::Unknown) — no descriptor metadata for the
///   (type, field) pair; the evaluator falls back to the conformance-object or
///   WKT-specific presence logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldPresenceRule {
    /// Proto3 non-oneof scalar: presence iff value is non-default.
    ZeroValueAbsence,
    /// Proto3 oneof member or proto2 singular field: existence-based presence.
    Explicit,
    /// No descriptor metadata for this (type, field) pair.
    Unknown,
}

// ---------------------------------------------------------------------------
// DescriptorProvider trait
// ---------------------------------------------------------------------------

/// Abstraction over protobuf message and enum descriptor metadata.
///
/// This trait covers exactly the queries the CEL evaluator and checker make
/// against descriptor metadata — no more, no less.  Implementations must
/// be `Send + Sync` so they can be shared across threads via `Arc`.
///
/// # Implementing a custom provider
///
/// Embedders that hold their own protobuf descriptor metadata (for example a
/// decoded `FileDescriptorSet`, or a hand-rolled table for a synthetic message
/// type) can implement this trait and install it via
/// [`EnvBuilder::with_descriptor_provider`](crate::EnvBuilder::with_descriptor_provider).
/// Once installed, the checker resolves field-selection types and the evaluator
/// resolves field presence/defaults entirely through these methods.
///
/// At minimum a provider must answer the per-type queries
/// ([`field_type`](DescriptorProvider::field_type),
/// [`message_fields`](DescriptorProvider::message_fields),
/// [`has_message_type`](DescriptorProvider::has_message_type),
/// [`field_presence_rule`](DescriptorProvider::field_presence_rule)) and return
/// owned maps from the `all_*` accessors that the checker and JSON-field-name
/// resolution borrow.  The `all_*` accessors return references, so an
/// implementation must own (or eagerly cache) those maps rather than computing
/// them on the fly.  [`FlatMapDescriptorProvider`] is a ready-made
/// implementation that stores the maps directly; custom providers can embed one
/// for the `all_*` accessors and delegate to it.
///
/// # Trait evolution
///
/// The methods after [`all_proto2_fields`](DescriptorProvider::all_proto2_fields)
/// — message wire decode/encode, enum metadata keyed by enum type, the
/// field→enum-type mapping, extension-field types, derived field defaults, and
/// JSON-name lookup — all carry default implementations that return `None` (or
/// `false`).  A provider that cannot answer them keeps compiling unchanged: the
/// evaluator and checker fall back to their built-in conformance logic whenever a
/// method returns `None`.  This mirrors a `#[non_exhaustive]` evolution policy:
/// new descriptor queries are added as default-`None` methods so existing
/// third-party providers never break, in keeping with the crate's semver
/// discipline.  Override a default method only when your provider can answer the
/// query authoritatively; returning `None` is always a safe, behavior-preserving
/// choice.
pub trait DescriptorProvider: fmt::Debug + Send + Sync {
    /// Returns the declared CEL [`Type`] for `field` on message `type_name`,
    /// or `None` if the type or field is not registered.
    fn field_type(&self, type_name: &str, field: &str) -> Option<Type>;

    /// Returns the complete map of field names → CEL types for message
    /// `type_name`, or `None` if the type is not registered.
    ///
    /// Used by the checker for field-selection type inference and by the
    /// evaluator for `no_such_field` validation.
    fn message_fields(&self, type_name: &str) -> Option<&BTreeMap<String, Type>>;

    /// Returns true if `type_name` is a registered message type, even if it
    /// has no fields.
    fn has_message_type(&self, type_name: &str) -> bool;

    /// Returns the explicit proto2 default value for `field` on `type_name`,
    /// or `None` if no explicit default is registered.
    ///
    /// When a default is present, field selection on an absent field returns
    /// this value instead of the proto3 zero-default.
    fn field_default(&self, type_name: &str, field: &str) -> Option<&Value>;

    /// Returns the presence rule for `field` on `type_name`.
    ///
    /// The returned rule controls how `has(msg.field)` behaves for
    /// descriptor-backed objects.
    fn field_presence_rule(&self, type_name: &str, field: &str) -> FieldPresenceRule;

    /// Looks up a descriptor-derived protobuf enum constant by its
    /// fully-qualified CEL name.
    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant>;

    /// Returns all registered enum constants as an ordered map.
    ///
    /// Used by `Program::eval_deps` to pass the constant table to the
    /// evaluator.
    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant>;

    /// Returns all registered message field maps as a nested ordered map.
    ///
    /// Used by the checker and JSON-field-name resolution which need a
    /// reference to the full map, not just per-type queries.
    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>>;

    /// Returns all registered field defaults as a nested ordered map.
    ///
    /// Used by the evaluator to look up explicit proto2 defaults for absent
    /// object fields.
    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>>;

    /// Returns all registered oneof-field sets keyed by message type name.
    ///
    /// Backs `CheckedAst::descriptor_oneof_fields` (the provider is now threaded
    /// as a single `Arc`; the evaluator queries presence via
    /// [`DescriptorProvider::field_presence_rule`] rather than a separate map).
    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>>;

    /// Returns all registered proto2-singular-field sets keyed by message type
    /// name.
    ///
    /// Backs `CheckedAst::descriptor_proto2_fields` (the provider is now threaded
    /// as a single `Arc`; the evaluator queries presence via
    /// [`DescriptorProvider::field_presence_rule`] rather than a separate map).
    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>>;

    // -----------------------------------------------------------------------
    // Extended descriptor queries (default-`None` for backward compatibility).
    //
    // Every method below has a default implementation so adding new descriptor
    // queries never breaks an existing third-party provider.  A provider that
    // cannot answer a query returns `None`/`false`; the evaluator and checker
    // then treat the queried field/type/extension as absent (for example
    // surfacing a `no such field` error rather than inventing a value).  A
    // provider that fully describes its message types — such as
    // [`FlatMapDescriptorProvider`] or a `FileDescriptorSet`-backed provider —
    // overrides the methods it can answer authoritatively.
    // -----------------------------------------------------------------------

    /// Decodes a serialized protobuf message of type `type_name` from `bytes`
    /// into a CEL [`Value`].
    ///
    /// CEL uses this when unpacking a `google.protobuf.Any` whose `type_url`
    /// names a message the provider understands: the evaluator hands the raw
    /// wire bytes here and stores the decoded object.
    ///
    /// Returns `None` when this provider does not know how to decode
    /// `type_name`; the caller then falls back to its built-in decoder.  A
    /// `Some(Err(_))` reports a malformed payload (for example a truncated
    /// varint) without falling back.
    ///
    /// # Errors
    ///
    /// The inner `Result` is `Err` with a human-readable message when `bytes`
    /// is a malformed encoding of `type_name`.
    fn decode_message(&self, type_name: &str, bytes: &[u8]) -> Option<Result<Value, String>> {
        let _ = (type_name, bytes);
        None
    }

    /// Encodes the CEL field bag `fields` of message type `type_name` into the
    /// serialized protobuf wire form.
    ///
    /// CEL uses this when packing a message into a `google.protobuf.Any`: the
    /// evaluator passes the constructed field bag and stores the returned bytes
    /// in the `Any`'s `value` field.
    ///
    /// Returns `None` when this provider does not know how to encode
    /// `type_name`; the caller then falls back to its built-in encoder.  A
    /// `Some(Err(_))` reports a field that cannot be packed without falling
    /// back.
    ///
    /// # Errors
    ///
    /// The inner `Result` is `Err` with a human-readable message when a field
    /// in `fields` cannot be encoded for `type_name`.
    fn encode_message(
        &self,
        type_name: &str,
        fields: &[(String, Value)],
    ) -> Option<Result<Vec<u8>, String>> {
        let _ = (type_name, fields);
        None
    }

    /// Returns true if `enum_type` names a protobuf enum this provider knows.
    ///
    /// CEL uses this to decide whether an enum constructor or strong-typed enum
    /// field should be resolved through the provider rather than the built-in
    /// conformance enum table.
    ///
    /// The default implementation derives the answer from the registered
    /// [`proto_enum_constants`](DescriptorProvider::proto_enum_constants): the
    /// enum is known when any registered constant belongs to it.  Providers that
    /// can answer more cheaply (for example [`FlatMapDescriptorProvider`]) may
    /// override it.
    fn has_enum_type(&self, enum_type: &str) -> bool {
        self.proto_enum_constants()
            .values()
            .any(|constant| constant.enum_type() == enum_type)
    }

    /// Maps a label (constant name, e.g. `"BAR"`) of enum `enum_type` to its
    /// numeric value.
    ///
    /// CEL uses this for the string-label enum constructor form
    /// (`MyEnum("BAR")`).  Returns `None` when `enum_type` is unknown or has no
    /// constant named `label`.
    ///
    /// The default implementation derives the answer from the registered enum
    /// constants: constants are keyed by their fully-qualified value name
    /// (`"{enum_type}.{label}"`), so it looks the constant up via
    /// [`enum_constant`](DescriptorProvider::enum_constant) and confirms the
    /// enum type matches.
    fn enum_value_by_label(&self, enum_type: &str, label: &str) -> Option<i64> {
        let constant = self.enum_constant(&format!("{enum_type}.{label}"))?;
        (constant.enum_type() == enum_type).then(|| i64::from(constant.value()))
    }

    /// Maps a numeric value of enum `enum_type` back to its label (constant
    /// name).
    ///
    /// CEL uses this when rendering or describing strong-typed enum values.
    /// Returns `None` when `enum_type` is unknown or has no constant with that
    /// value.
    ///
    /// The default implementation derives the answer from the registered
    /// [`proto_enum_constants`](DescriptorProvider::proto_enum_constants),
    /// scanning for the constant of `enum_type` whose value matches and
    /// recovering its label from the fully-qualified key.
    fn enum_label_by_value(&self, enum_type: &str, value: i64) -> Option<String> {
        let value = i32::try_from(value).ok()?;
        self.proto_enum_constants()
            .iter()
            .find_map(|(fq_name, constant)| {
                (constant.enum_type() == enum_type && constant.value() == value)
                    .then(|| {
                        fq_name
                            .strip_prefix(&format!("{enum_type}."))
                            .map(str::to_owned)
                    })
                    .flatten()
            })
    }

    /// Returns the fully-qualified enum type name of `field` on message
    /// `type_name`, when that field is enum-typed.
    ///
    /// CEL needs this to apply strong enum semantics: [`field_type`] reports an
    /// enum field as [`Type::Int`] under legacy semantics, so the enum's own
    /// type name is otherwise unrecoverable.  Returns `None` when `field` is not
    /// an enum-typed field of `type_name`.
    ///
    /// [`field_type`]: DescriptorProvider::field_type
    /// [`Type::Int`]: crate::Type::Int
    fn field_enum_type(&self, type_name: &str, field: &str) -> Option<String> {
        let _ = (type_name, field);
        None
    }

    /// Returns the CEL [`Type`] of the proto2 extension field named
    /// `fq_extension_name` (its fully-qualified extension identifier).
    ///
    /// CEL uses this for `proto.getExt`/`proto.hasExt` type resolution.  Returns
    /// `None` when the provider does not register that extension.
    fn extension_field_type(&self, fq_extension_name: &str) -> Option<Type> {
        let _ = fq_extension_name;
        None
    }

    /// Returns the value CEL observes when selecting an *absent* `field` of
    /// message `type_name`, derived from the field's descriptor.
    ///
    /// CEL field selection over a protobuf message observes the field's default
    /// even when the runtime object carries no explicit entry for it: proto3
    /// zero-values, explicit proto2 defaults, wrapper-null, and enum defaults
    /// (whose representation depends on `semantics`).  Returns `None` when the
    /// provider has no descriptor entry for `(type_name, field)`, in which case
    /// the caller falls back to its built-in default logic.
    fn default_field_value(
        &self,
        type_name: &str,
        field: &str,
        semantics: ProtoEnumSemantics,
    ) -> Option<Value> {
        let _ = (type_name, field, semantics);
        None
    }

    /// Resolves the protobuf field name that the JSON name `json_name` selects
    /// on message `type_name`.
    ///
    /// Protobuf fields may declare an explicit `json_name` that differs from the
    /// default lowerCamelCase derivation of the proto field name; CEL JSON-field
    /// selection must honor those overrides.  Returns `None` when `json_name`
    /// does not match any field of `type_name`, in which case the caller falls
    /// back to the default lowerCamelCase inversion.
    fn field_by_json_name(&self, type_name: &str, json_name: &str) -> Option<String> {
        let _ = (type_name, json_name);
        None
    }

    /// Returns the protobuf scalar wire kind of `field` on message `type_name`,
    /// when the field (or, for a wrapper-typed field, its wrapped scalar) is one
    /// the evaluator must adapt with width-specific semantics.
    ///
    /// Several CEL field adaptations depend on the *protobuf* scalar width, which
    /// the CEL [`Type`] view collapses: `float` and `double` both map to
    /// [`Type::Double`], and the 32-bit and 64-bit integer wrappers both map to
    /// [`Type::Int`]/[`Type::Uint`].  The evaluator uses this to narrow `float`
    /// fields through `f32` and to range-check 32-bit integer (wrapper) fields.
    ///
    /// Recognized return values: `"float"`, `"int32"`, `"uint32"`.  Returns
    /// `None` for any other field (including 64-bit scalars, which need no
    /// width-specific adaptation) or an unregistered `(type_name, field)`.
    fn field_proto_scalar(&self, type_name: &str, field: &str) -> Option<ProtoScalarKind> {
        let _ = (type_name, field);
        None
    }
}

/// A protobuf scalar wire kind whose width the CEL [`Type`] view does not
/// preserve, surfaced by
/// [`DescriptorProvider::field_proto_scalar`] for width-specific field
/// adaptation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtoScalarKind {
    /// 32-bit IEEE-754 float (`float`), which CEL narrows through `f32`.
    Float32,
    /// 32-bit signed integer (`int32`/`sint32`/`sfixed32`), range-checked on
    /// assignment.
    Int32,
    /// 32-bit unsigned integer (`uint32`/`fixed32`), range-checked on
    /// assignment.
    Uint32,
}

// ---------------------------------------------------------------------------
// FlatMapDescriptorProvider
// ---------------------------------------------------------------------------

/// A `DescriptorProvider` backed by the five flat `BTreeMap`s that the
/// original implementation threaded through every struct.
///
/// This is a pure mechanical consolidation: every method body reproduces the
/// exact look-up that the old code performed with the raw maps.  Behavior is
/// identical to the pre-refactor code.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlatMapDescriptorProvider {
    /// Message type name → field name → CEL type.
    pub(crate) message_fields: BTreeMap<String, BTreeMap<String, Type>>,
    /// Message type name → field name → explicit proto2 default value.
    pub(crate) message_field_defaults: BTreeMap<String, BTreeMap<String, Value>>,
    /// Message type name → set of field names that belong to a `oneof`.
    pub(crate) descriptor_oneof_fields: BTreeMap<String, BTreeSet<String>>,
    /// Message type name → set of proto2 singular field names.
    pub(crate) descriptor_proto2_fields: BTreeMap<String, BTreeSet<String>>,
    /// Fully-qualified CEL name → enum constant metadata.
    pub(crate) proto_enum_constants: BTreeMap<String, ProtoEnumConstant>,
}

impl FlatMapDescriptorProvider {
    /// Builds a flat-map provider by snapshotting every map exposed by another
    /// provider through its `all_*` trait accessors.
    ///
    /// This is used by the post-build `Env::with_message_type_*` convenience
    /// mutators to obtain an owned, mutable copy of the descriptor metadata.
    /// For a provider that is itself a `FlatMapDescriptorProvider` the snapshot
    /// is a faithful deep copy; the mutators reject custom providers before
    /// calling this, so no descriptor data is silently lost.
    pub(crate) fn from_provider(provider: &dyn DescriptorProvider) -> Self {
        Self {
            message_fields: provider.all_message_fields().clone(),
            message_field_defaults: provider.all_field_defaults().clone(),
            descriptor_oneof_fields: provider.all_oneof_fields().clone(),
            descriptor_proto2_fields: provider.all_proto2_fields().clone(),
            proto_enum_constants: provider.proto_enum_constants().clone(),
        }
    }

    /// Returns true if this provider holds no descriptor metadata at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.message_fields.is_empty()
            && self.message_field_defaults.is_empty()
            && self.descriptor_oneof_fields.is_empty()
            && self.descriptor_proto2_fields.is_empty()
            && self.proto_enum_constants.is_empty()
    }
}

impl DescriptorProvider for FlatMapDescriptorProvider {
    fn field_type(&self, type_name: &str, field: &str) -> Option<Type> {
        self.message_fields
            .get(type_name)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    fn message_fields(&self, type_name: &str) -> Option<&BTreeMap<String, Type>> {
        self.message_fields.get(type_name)
    }

    fn has_message_type(&self, type_name: &str) -> bool {
        self.message_fields.contains_key(type_name)
    }

    fn field_default(&self, type_name: &str, field: &str) -> Option<&Value> {
        self.message_field_defaults
            .get(type_name)
            .and_then(|defaults| defaults.get(field))
    }

    fn field_presence_rule(&self, type_name: &str, field: &str) -> FieldPresenceRule {
        let in_oneof = self
            .descriptor_oneof_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field));
        if in_oneof {
            return FieldPresenceRule::Explicit;
        }
        let is_proto2 = self
            .descriptor_proto2_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field));
        if is_proto2 {
            return FieldPresenceRule::Explicit;
        }
        if self.message_fields.contains_key(type_name) {
            return FieldPresenceRule::ZeroValueAbsence;
        }
        FieldPresenceRule::Unknown
    }

    fn enum_constant(&self, fq_name: &str) -> Option<&ProtoEnumConstant> {
        self.proto_enum_constants.get(fq_name)
    }

    fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        &self.proto_enum_constants
    }

    fn all_message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        &self.message_fields
    }

    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.message_field_defaults
    }

    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.descriptor_oneof_fields
    }

    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.descriptor_proto2_fields
    }

    // The flat maps answer the three enum-metadata queries directly: enum
    // constants are registered by fully-qualified value name with their enum
    // type and number, so the type/label/value lookups are pure scans over
    // `proto_enum_constants`.  These overrides match the trait defaults (which
    // derive the same answers from `proto_enum_constants()`) but reach the field
    // directly, avoiding a virtual call through the trait accessor — they are the
    // efficient path, retained deliberately.  `default_field_value` is likewise
    // answered from the field-type and explicit-default maps.  The remaining
    // extended queries (wire decode/encode, field→enum-type, extension types,
    // explicit JSON-name overrides, and proto scalar widths) cannot be answered
    // from these five maps, so they keep the trait's default `None`/`false`; a
    // `FileDescriptorSet`-backed provider answers them from real descriptors.

    fn default_field_value(
        &self,
        type_name: &str,
        field: &str,
        _semantics: ProtoEnumSemantics,
    ) -> Option<Value> {
        // The field must belong to a registered message; otherwise there is no
        // default to observe.
        let field_type = self.message_fields.get(type_name)?.get(field)?;
        // An explicit proto2 default takes precedence over the type's zero value.
        if let Some(default) = self
            .message_field_defaults
            .get(type_name)
            .and_then(|defaults| defaults.get(field))
        {
            return Some(default.clone());
        }
        Some(zero_value_for_type(field_type))
    }

    fn has_enum_type(&self, enum_type: &str) -> bool {
        self.proto_enum_constants
            .values()
            .any(|constant| constant.enum_type() == enum_type)
    }

    fn enum_value_by_label(&self, enum_type: &str, label: &str) -> Option<i64> {
        let constant = self
            .proto_enum_constants
            .get(&format!("{enum_type}.{label}"))?;
        (constant.enum_type() == enum_type).then(|| i64::from(constant.value()))
    }

    fn enum_label_by_value(&self, enum_type: &str, value: i64) -> Option<String> {
        let value = i32::try_from(value).ok()?;
        self.proto_enum_constants
            .iter()
            .find_map(|(fq_name, constant)| {
                (constant.enum_type() == enum_type && constant.value() == value)
                    .then(|| {
                        fq_name
                            .strip_prefix(&format!("{enum_type}."))
                            .map(str::to_owned)
                    })
                    .flatten()
            })
    }
}

/// Returns the CEL value a field of type `ty` observes when absent: the
/// protobuf zero value for scalars, an empty aggregate for list/map, an empty
/// object for messages, null for wrappers and the JSON well-known types, and the
/// zero instant/duration for the time well-known types.
fn zero_value_for_type(ty: &Type) -> Value {
    match ty {
        Type::Bool => Value::Bool(false),
        Type::Int => Value::Int(0),
        Type::Uint => Value::Uint(0),
        Type::Double => Value::Double(0.0),
        Type::String => Value::from(String::new()),
        Type::Bytes => Value::Bytes(Vec::new().into()),
        Type::List(_) => Value::List(Vec::new().into()),
        Type::Map(_, _) => Value::Map(crate::value::MapValue::new()),
        Type::Message(type_name) => Value::Object {
            type_name: type_name.clone(),
            fields: Vec::new().into(),
        },
        Type::Wrapper(_) => Value::Null,
        Type::WellKnown(name) if name == "duration" => Value::Duration {
            seconds: 0,
            nanos: 0,
        },
        Type::WellKnown(name) if name == "timestamp" => Value::Timestamp {
            seconds: 0,
            nanos: 0,
        },
        Type::WellKnown(name) if name == "struct" => Value::Map(crate::value::MapValue::new()),
        Type::WellKnown(name) if name == "list_value" => Value::List(Vec::new().into()),
        Type::WellKnown(name) if name == "field_mask" => Value::from(String::new()),
        Type::WellKnown(name) if name == "empty" => Value::Object {
            type_name: "google.protobuf.Empty".to_owned(),
            fields: Vec::new().into(),
        },
        // `value` and `any` (and any other well-known type) observe null.
        _ => Value::Null,
    }
}
