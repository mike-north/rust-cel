//! Mapping from protobuf descriptor field shapes to CEL [`Type`]s.
//!
//! These helpers walk `FileDescriptorProto`/`DescriptorProto` structures and
//! translate each field to the CEL type the checker and evaluator expect.  The
//! mapping is intentionally identical to the descriptor walking that the
//! conformance harness performed previously, so a descriptor-set-backed provider
//! produces the same field types the hardcoded conformance tables did.

use std::collections::BTreeMap;

use protobuf::descriptor::field_descriptor_proto;
use protobuf::descriptor::{DescriptorProto, FieldDescriptorProto};

use crate::Type;

/// Builds the fully-qualified name of a message/enum from its package, the name
/// of its enclosing scope (a parent message, when nested), and its own name.
pub(crate) fn message_full_name(
    package_name: &str,
    parent_name: &str,
    message_name: &str,
) -> String {
    if parent_name.is_empty() {
        if package_name.is_empty() {
            message_name.to_owned()
        } else {
            format!("{package_name}.{message_name}")
        }
    } else {
        format!("{parent_name}.{message_name}")
    }
}

/// Resolves a `FieldDescriptorProto.type_name` reference (which may be a
/// leading-dot fully-qualified name or a relative nested name) against the
/// containing scope.  Returns `None` for the empty reference.
pub(crate) fn field_type_name(type_name: &str, scope_name: &str) -> Option<String> {
    if type_name.is_empty() {
        None
    } else if type_name.starts_with('.') {
        Some(type_name.trim_start_matches('.').to_owned())
    } else {
        Some(format!("{scope_name}.{type_name}"))
    }
}

/// Returns the CEL type for a protobuf well-known type referenced by its
/// canonical fully-qualified descriptor name, or `None` for ordinary messages.
pub(crate) fn well_known_cel_type(type_name: &str) -> Option<Type> {
    match type_name.trim_start_matches('.') {
        "google.protobuf.BoolValue" => Some(Type::Wrapper(Box::new(Type::Bool))),
        "google.protobuf.BytesValue" => Some(Type::Wrapper(Box::new(Type::Bytes))),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => {
            Some(Type::Wrapper(Box::new(Type::Double)))
        }
        "google.protobuf.Int32Value" | "google.protobuf.Int64Value" => {
            Some(Type::Wrapper(Box::new(Type::Int)))
        }
        "google.protobuf.StringValue" => Some(Type::Wrapper(Box::new(Type::String))),
        "google.protobuf.UInt32Value" | "google.protobuf.UInt64Value" => {
            Some(Type::Wrapper(Box::new(Type::Uint)))
        }
        "google.protobuf.Duration" => Some(Type::WellKnown("duration".to_owned())),
        "google.protobuf.Timestamp" => Some(Type::WellKnown("timestamp".to_owned())),
        "google.protobuf.Any" => Some(Type::WellKnown("any".to_owned())),
        "google.protobuf.FieldMask" => Some(Type::WellKnown("field_mask".to_owned())),
        "google.protobuf.Empty" => Some(Type::WellKnown("empty".to_owned())),
        "google.protobuf.Struct" => Some(Type::WellKnown("struct".to_owned())),
        "google.protobuf.ListValue" => Some(Type::WellKnown("list_value".to_owned())),
        "google.protobuf.Value" => Some(Type::WellKnown("value".to_owned())),
        _ => None,
    }
}

/// Returns the CEL type of a singular (non-repeated) protobuf field, ignoring
/// any `LABEL_REPEATED` label.  Returns `None` for group-typed fields, which CEL
/// does not model.
pub(crate) fn singular_field_cel_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
) -> Option<Type> {
    Some(match field.type_.as_ref()?.enum_value_or_default() {
        field_descriptor_proto::Type::TYPE_DOUBLE | field_descriptor_proto::Type::TYPE_FLOAT => {
            Type::Double
        }
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SINT64
        | field_descriptor_proto::Type::TYPE_SINT32 => Type::Int,
        field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32 => Type::Uint,
        field_descriptor_proto::Type::TYPE_BOOL => Type::Bool,
        field_descriptor_proto::Type::TYPE_STRING => Type::String,
        field_descriptor_proto::Type::TYPE_BYTES => Type::Bytes,
        field_descriptor_proto::Type::TYPE_ENUM => Type::Int,
        field_descriptor_proto::Type::TYPE_MESSAGE => well_known_cel_type(field.type_name())
            .or_else(|| {
                Some(Type::Message(field_type_name(
                    field.type_name(),
                    scope_name,
                )?))
            })?,
        field_descriptor_proto::Type::TYPE_GROUP => return None,
    })
}

/// Returns the CEL type of a field, applying repeated/map shaping.  Map fields
/// (repeated messages whose entry message has `map_entry=true`) map to
/// [`Type::Map`]; other repeated fields map to [`Type::List`].
pub(crate) fn field_cel_type(
    field: &FieldDescriptorProto,
    scope_name: &str,
    map_entry_types: &BTreeMap<String, (Type, Type)>,
) -> Option<Type> {
    let singular_type = singular_field_cel_type(field, scope_name)?;

    if is_repeated(field) {
        if let Some(type_name) = field_type_name(field.type_name(), scope_name) {
            if let Some((key, value)) = map_entry_types.get(&type_name) {
                return Some(Type::Map(Box::new(key.clone()), Box::new(value.clone())));
            }
        }
        Some(Type::List(Box::new(singular_type)))
    } else {
        Some(singular_type)
    }
}

/// Returns the map-entry key/value CEL types for every `map_entry` nested
/// message of `message`, keyed by the entry message's fully-qualified name.
pub(crate) fn map_entry_types(
    message: &DescriptorProto,
    parent_name: &str,
) -> BTreeMap<String, (Type, Type)> {
    let mut map_entries = BTreeMap::new();
    for nested in &message.nested_type {
        if !nested
            .options
            .as_ref()
            .is_some_and(|options| options.map_entry())
        {
            continue;
        }
        let nested_name = message_full_name("", parent_name, nested.name());
        let key = nested
            .field
            .iter()
            .find(|field| field.name() == "key")
            .and_then(|field| singular_field_cel_type(field, &nested_name));
        let value = nested
            .field
            .iter()
            .find(|field| field.name() == "value")
            .and_then(|field| singular_field_cel_type(field, &nested_name));
        if let (Some(key), Some(value)) = (key, value) {
            map_entries.insert(nested_name, (key, value));
        }
    }
    map_entries
}

/// Returns the fully-qualified enum type name of `field`, when it is enum-typed.
pub(crate) fn field_enum_type_name(
    field: &FieldDescriptorProto,
    scope_name: &str,
) -> Option<String> {
    matches!(
        field.type_.as_ref().map(|t| t.enum_value_or_default()),
        Some(field_descriptor_proto::Type::TYPE_ENUM)
    )
    .then(|| field_type_name(field.type_name(), scope_name))
    .flatten()
}

/// Returns `true` when `field` carries `LABEL_REPEATED`.
pub(crate) fn is_repeated(field: &FieldDescriptorProto) -> bool {
    matches!(
        field
            .label
            .as_ref()
            .map(|label| label.enum_value_or_default()),
        Some(field_descriptor_proto::Label::LABEL_REPEATED)
    )
}

/// Returns `true` when `field` is a proto2 singular field, which has explicit
/// presence (its `has()` is true whenever the field was set, even to the zero
/// value).  Proto3 fields and repeated fields return `false`.
pub(crate) fn is_proto2_singular(field: &FieldDescriptorProto, syntax: &str) -> bool {
    if syntax == "proto3" {
        return false;
    }
    !is_repeated(field)
}
