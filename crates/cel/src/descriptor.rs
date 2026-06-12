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

use crate::{ProtoEnumConstant, Type, Value};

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
}
