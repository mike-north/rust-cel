//! [`FileDescriptorSetProvider`]: a [`DescriptorProvider`] backed by a decoded
//! protobuf [`FileDescriptorSet`].

use std::collections::{BTreeMap, BTreeSet};

use protobuf::descriptor::field_descriptor_proto;
use protobuf::descriptor::{
    DescriptorProto, EnumDescriptorProto, FieldDescriptorProto, FileDescriptorProto,
    FileDescriptorSet,
};
use protobuf::reflect::{FileDescriptor, MessageDescriptor};
use protobuf::MessageDyn;

use crate::descriptor::{DescriptorProvider, FieldPresenceRule, ProtoScalarKind};
use crate::proto::dynamic::{decode_message_dyn, encode_message_dyn};
use crate::proto::type_map;
use crate::{ProtoEnumConstant, ProtoEnumSemantics, Type, Value};

/// A [`DescriptorProvider`] that answers every descriptor query from a decoded
/// protobuf [`FileDescriptorSet`].
///
/// Construct one with [`FileDescriptorSetProvider::new`] from a
/// [`FileDescriptorSet`] (typically produced by `protoc --descriptor_set_out`
/// or assembled from generated `file_descriptor_proto()` values), then install
/// it on an environment with
/// [`EnvBuilder::with_descriptor_provider`](crate::EnvBuilder::with_descriptor_provider).
///
/// Unlike [`FlatMapDescriptorProvider`](crate::FlatMapDescriptorProvider), which
/// only answers the metadata queries the checker needs, this provider also
/// implements [`decode_message`](DescriptorProvider::decode_message) and
/// [`encode_message`](DescriptorProvider::encode_message) using protobuf dynamic
/// reflection.  That lets `google.protobuf.Any` pack and unpack work for *any*
/// message type registered in the descriptor set, not just a hardcoded handful.
///
/// # Example
///
/// ```no_run
/// use std::sync::Arc;
/// use cel::proto::FileDescriptorSetProvider;
/// use cel::Env;
/// use protobuf::descriptor::FileDescriptorSet;
///
/// # fn load_descriptor_set() -> FileDescriptorSet { FileDescriptorSet::new() }
/// let fds: FileDescriptorSet = load_descriptor_set();
/// let provider = FileDescriptorSetProvider::new(&fds)
///     .expect("descriptor set should resolve");
/// let env = Env::builder()
///     .with_descriptor_provider(Arc::new(provider))
///     .build();
/// ```
#[derive(Debug, Clone)]
pub struct FileDescriptorSetProvider {
    /// Message type name → field name → CEL type.
    message_fields: BTreeMap<String, BTreeMap<String, Type>>,
    /// Message type name → field name → explicit proto2 default value (when the
    /// field declares one and the enum representation is fixed at build time).
    message_field_defaults: BTreeMap<String, BTreeMap<String, Value>>,
    /// Message type name → set of field names that belong to a `oneof`.
    oneof_fields: BTreeMap<String, BTreeSet<String>>,
    /// Message type name → set of proto2 singular field names.
    proto2_fields: BTreeMap<String, BTreeSet<String>>,
    /// Fully-qualified enum value name → enum constant metadata.
    enum_constants: BTreeMap<String, ProtoEnumConstant>,
    /// Message type name → field name → fully-qualified enum type (enum fields).
    field_enum_types: BTreeMap<String, BTreeMap<String, String>>,
    /// Message type name → field name → raw descriptor metadata used to derive
    /// runtime default values for absent fields.
    field_descriptors: BTreeMap<String, BTreeMap<String, FieldDefault>>,
    /// Fully-qualified extension name → CEL type.
    extension_field_types: BTreeMap<String, Type>,
    /// Message type name → JSON name → proto field name (explicit `json_name`
    /// overrides only; default camelCase derivation is handled by the caller).
    json_name_overrides: BTreeMap<String, BTreeMap<String, String>>,
    /// Dynamically built file descriptors retained for reflective decode/encode.
    file_descriptors: Vec<FileDescriptor>,
}

/// The descriptor facts needed to compute the runtime default of an absent
/// field of a registered message.
#[derive(Debug, Clone)]
struct FieldDefault {
    /// The field's CEL type.
    ty: Type,
    /// The field's protobuf wire type.
    proto_type: field_descriptor_proto::Type,
    /// Whether the field is repeated (or a map).
    repeated: bool,
    /// The enum type name (when the field is enum-typed).
    enum_type: Option<String>,
    /// The raw `default_value` string for an explicit proto2 default.
    explicit_default: Option<String>,
    /// The fully-qualified message type name (when the field is message-typed).
    message_type: Option<String>,
}

impl FileDescriptorSetProvider {
    /// Builds a provider from a decoded [`FileDescriptorSet`].
    ///
    /// Every message, enum, extension, and field in the set is registered.  The
    /// set's files are linked into dynamic [`FileDescriptor`]s so that
    /// [`decode_message`](DescriptorProvider::decode_message) and
    /// [`encode_message`](DescriptorProvider::encode_message) can serve any
    /// message type the set defines.
    ///
    /// # Errors
    ///
    /// Returns an error string when the descriptor set cannot be linked (for
    /// example a file references a type defined in a file absent from the set).
    pub fn new(descriptor_set: &FileDescriptorSet) -> Result<Self, String> {
        let mut provider = Self {
            message_fields: BTreeMap::new(),
            message_field_defaults: BTreeMap::new(),
            oneof_fields: BTreeMap::new(),
            proto2_fields: BTreeMap::new(),
            enum_constants: BTreeMap::new(),
            field_enum_types: BTreeMap::new(),
            field_descriptors: BTreeMap::new(),
            extension_field_types: BTreeMap::new(),
            json_name_overrides: BTreeMap::new(),
            file_descriptors: Vec::new(),
        };

        for file in &descriptor_set.file {
            provider.collect_file(file);
        }

        // Link the files into dynamic descriptors for reflective decode/encode.
        // `new_dynamic_fds` topologically links the whole set in one shot.
        provider.file_descriptors =
            FileDescriptor::new_dynamic_fds(descriptor_set.file.clone(), &[])
                .map_err(|error| format!("failed to link FileDescriptorSet: {error}"))?;

        Ok(provider)
    }

    /// Merges additional flat descriptor metadata on top of this provider,
    /// returning the augmented provider.
    ///
    /// This lets a caller layer per-invocation message/field/enum metadata —
    /// for example metadata a host parsed from a runtime descriptor source it
    /// does not link reflectively — over a base descriptor set without rebuilding
    /// the dynamic file descriptors (so the base set's reflective decode/encode is
    /// preserved).  Each registered type's field map, defaults, oneof/proto2
    /// presence sets, and enum constants are extended; existing base entries for
    /// the same type are augmented field-by-field rather than replaced.
    ///
    /// The merged metadata does not gain reflective decode/encode support; only
    /// types from the original descriptor set participate in
    /// [`decode_message`](DescriptorProvider::decode_message) /
    /// [`encode_message`](DescriptorProvider::encode_message).
    #[must_use]
    pub fn with_merged_flat_metadata(
        mut self,
        message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
        field_defaults: &BTreeMap<String, BTreeMap<String, Value>>,
        oneof_fields: &BTreeMap<String, BTreeSet<String>>,
        proto2_fields: &BTreeMap<String, BTreeSet<String>>,
        enum_constants: &BTreeMap<String, ProtoEnumConstant>,
    ) -> Self {
        for (type_name, fields) in message_fields {
            self.message_fields
                .entry(type_name.clone())
                .or_default()
                .extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        for (type_name, defaults) in field_defaults {
            self.message_field_defaults
                .entry(type_name.clone())
                .or_default()
                .extend(defaults.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        for (type_name, set) in oneof_fields {
            self.oneof_fields
                .entry(type_name.clone())
                .or_default()
                .extend(set.iter().cloned());
        }
        for (type_name, set) in proto2_fields {
            self.proto2_fields
                .entry(type_name.clone())
                .or_default()
                .extend(set.iter().cloned());
        }
        self.enum_constants
            .extend(enum_constants.iter().map(|(k, v)| (k.clone(), v.clone())));
        self
    }

    fn collect_file(&mut self, file: &FileDescriptorProto) {
        let package = file.package();
        let syntax = file.syntax();
        for enum_descriptor in &file.enum_type {
            self.collect_enum(package, "", enum_descriptor);
        }
        for message in &file.message_type {
            self.collect_message(package, "", syntax, message);
            let message_full_name = type_map::message_full_name(package, "", message.name());
            for ext_field in &message.extension {
                self.collect_extension(package, &message_full_name, ext_field);
            }
        }
        for ext_field in &file.extension {
            self.collect_extension(package, "", ext_field);
        }
    }

    fn collect_enum(
        &mut self,
        package_name: &str,
        parent_name: &str,
        enum_descriptor: &EnumDescriptorProto,
    ) {
        let enum_name =
            type_map::message_full_name(package_name, parent_name, enum_descriptor.name());
        for value in &enum_descriptor.value {
            if let Some(number) = value.number {
                self.enum_constants.insert(
                    format!("{}.{}", enum_name, value.name()),
                    ProtoEnumConstant::new(enum_name.clone(), number),
                );
            }
        }
    }

    fn collect_message(
        &mut self,
        package_name: &str,
        parent_name: &str,
        syntax: &str,
        message: &DescriptorProto,
    ) {
        let full_name = type_map::message_full_name(package_name, parent_name, message.name());
        for enum_descriptor in &message.enum_type {
            self.collect_enum("", &full_name, enum_descriptor);
        }
        let map_entry_types = type_map::map_entry_types(message, &full_name);

        let mut fields = BTreeMap::new();
        let mut field_enum_types = BTreeMap::new();
        let mut field_defaults = BTreeMap::new();
        let mut json_overrides = BTreeMap::new();
        let mut oneof_set = BTreeSet::new();
        let mut proto2_set = BTreeSet::new();

        for field in &message.field {
            let Some(ty) = type_map::field_cel_type(field, &full_name, &map_entry_types) else {
                continue;
            };
            let name = field.name().to_owned();
            fields.insert(name.clone(), ty.clone());

            if let Some(enum_type) = type_map::field_enum_type_name(field, &full_name) {
                field_enum_types.insert(name.clone(), enum_type.clone());
                field_defaults.insert(
                    name.clone(),
                    FieldDefault {
                        ty: ty.clone(),
                        proto_type: field_proto_type(field),
                        repeated: type_map::is_repeated(field),
                        enum_type: Some(enum_type),
                        explicit_default: field.default_value.clone(),
                        message_type: None,
                    },
                );
            } else {
                let message_type = matches!(
                    field_proto_type(field),
                    field_descriptor_proto::Type::TYPE_MESSAGE
                )
                .then(|| type_map::field_type_name(field.type_name(), &full_name))
                .flatten();
                field_defaults.insert(
                    name.clone(),
                    FieldDefault {
                        ty: ty.clone(),
                        proto_type: field_proto_type(field),
                        repeated: type_map::is_repeated(field),
                        enum_type: None,
                        explicit_default: field.default_value.clone(),
                        message_type,
                    },
                );
            }

            if field.oneof_index.is_some() {
                oneof_set.insert(name.clone());
            }
            if type_map::is_proto2_singular(field, syntax) {
                proto2_set.insert(name.clone());
            }

            // Record explicit json_name overrides (those that differ from the
            // default lowerCamelCase derivation of the proto field name).
            if let Some(json_name) = field.json_name.as_deref() {
                if json_name != default_json_name(&name) {
                    json_overrides.insert(json_name.to_owned(), name.clone());
                }
            }
        }

        self.message_fields.insert(full_name.clone(), fields);
        if !field_enum_types.is_empty() {
            self.field_enum_types
                .insert(full_name.clone(), field_enum_types);
        }
        self.field_descriptors
            .insert(full_name.clone(), field_defaults);
        if !json_overrides.is_empty() {
            self.json_name_overrides
                .insert(full_name.clone(), json_overrides);
        }
        if !oneof_set.is_empty() {
            self.oneof_fields.insert(full_name.clone(), oneof_set);
        }
        if !proto2_set.is_empty() {
            self.proto2_fields.insert(full_name.clone(), proto2_set);
        }

        for nested in &message.nested_type {
            self.collect_message("", &full_name, syntax, nested);
        }
    }

    fn collect_extension(
        &mut self,
        package_name: &str,
        scope_name: &str,
        field: &FieldDescriptorProto,
    ) {
        let extendee = field
            .extendee
            .as_deref()
            .unwrap_or("")
            .trim_start_matches('.');
        if extendee.is_empty() {
            return;
        }
        let full_ext_name = if scope_name.is_empty() {
            if package_name.is_empty() {
                field.name().to_owned()
            } else {
                format!("{}.{}", package_name, field.name())
            }
        } else {
            format!("{}.{}", scope_name, field.name())
        };
        let map_entry_types = BTreeMap::new();
        let Some(ty) = type_map::field_cel_type(field, extendee, &map_entry_types) else {
            return;
        };
        self.extension_field_types.insert(full_ext_name, ty);
    }

    /// Finds the dynamic [`MessageDescriptor`] for `type_name` across linked
    /// files.
    ///
    /// `protobuf`'s `message_by_full_name` requires a leading-dot fully-qualified
    /// name, while CEL type names carry no leading dot; this normalizes between
    /// the two conventions.
    fn message_descriptor(&self, type_name: &str) -> Option<MessageDescriptor> {
        let dotted = if type_name.starts_with('.') {
            type_name.to_owned()
        } else {
            format!(".{type_name}")
        };
        self.file_descriptors
            .iter()
            .find_map(|file| file.message_by_full_name(&dotted))
    }

    /// Computes the runtime default value CEL observes for an absent `field`.
    fn derive_default(&self, descriptor: &FieldDefault, semantics: ProtoEnumSemantics) -> Value {
        if descriptor.repeated {
            return match &descriptor.ty {
                Type::Map(_, _) => Value::Map(crate::value::MapValue::new()),
                _ => Value::List(Vec::new().into()),
            };
        }

        // Enum fields: apply the requested representation, honoring an explicit
        // proto2 default label when one is declared.
        if let Some(enum_type) = &descriptor.enum_type {
            let number = descriptor
                .explicit_default
                .as_deref()
                .and_then(|label| self.enum_value_by_label(enum_type, label))
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(0);
            return match semantics {
                ProtoEnumSemantics::Strong => Value::Enum {
                    type_name: enum_type.clone(),
                    value: number,
                },
                _ => Value::Int(i64::from(number)),
            };
        }

        // Explicit proto2 scalar defaults take precedence over zero-values.
        if let Some(raw) = descriptor.explicit_default.as_deref() {
            if let Some(value) = parse_scalar_default(raw, descriptor.proto_type) {
                return value;
            }
        }

        default_value_for_type(&descriptor.ty)
    }
}

impl DescriptorProvider for FileDescriptorSetProvider {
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
        if self
            .oneof_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field))
        {
            return FieldPresenceRule::Explicit;
        }
        if self
            .proto2_fields
            .get(type_name)
            .is_some_and(|set| set.contains(field))
        {
            return FieldPresenceRule::Explicit;
        }
        if self.message_fields.contains_key(type_name) {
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
        &self.message_fields
    }

    fn all_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        &self.message_field_defaults
    }

    fn all_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.oneof_fields
    }

    fn all_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.proto2_fields
    }

    fn has_enum_type(&self, enum_type: &str) -> bool {
        self.enum_constants
            .values()
            .any(|constant| constant.enum_type() == enum_type)
    }

    fn field_enum_type(&self, type_name: &str, field: &str) -> Option<String> {
        self.field_enum_types
            .get(type_name)
            .and_then(|fields| fields.get(field))
            .cloned()
    }

    fn extension_field_type(&self, fq_extension_name: &str) -> Option<Type> {
        self.extension_field_types.get(fq_extension_name).cloned()
    }

    fn default_field_value(
        &self,
        type_name: &str,
        field: &str,
        semantics: ProtoEnumSemantics,
    ) -> Option<Value> {
        // Descriptor-set-backed types carry full per-field metadata, so the
        // default is derived precisely (proto2 explicit defaults, enum
        // semantics, wrapper/WKT defaults).
        if let Some(descriptor) = self
            .field_descriptors
            .get(type_name)
            .and_then(|f| f.get(field))
        {
            return Some(self.derive_default(descriptor, semantics));
        }
        // Flat metadata merged via `with_merged_flat_metadata` only carries the
        // field's CEL type and any explicit default value, so the default is
        // derived from the type (with explicit defaults taking precedence).
        let field_type = self.message_fields.get(type_name)?.get(field)?;
        if let Some(default) = self
            .message_field_defaults
            .get(type_name)
            .and_then(|defaults| defaults.get(field))
        {
            return Some(default.clone());
        }
        // The flat path has no descriptor for `any` payload typing, matching the
        // evaluator's prior `default_value_for_descriptor_type` (which returned
        // null for an absent `any` field).
        Some(default_value_for_type(field_type))
    }

    fn field_by_json_name(&self, type_name: &str, json_name: &str) -> Option<String> {
        self.json_name_overrides
            .get(type_name)
            .and_then(|overrides| overrides.get(json_name))
            .cloned()
    }

    fn field_proto_scalar(&self, type_name: &str, field: &str) -> Option<ProtoScalarKind> {
        let descriptor = self.field_descriptors.get(type_name)?.get(field)?;
        // For a wrapper-typed field the wrapped scalar width is what matters, so
        // map the wrapper message name; otherwise read the field's own wire type.
        if matches!(
            descriptor.proto_type,
            field_descriptor_proto::Type::TYPE_MESSAGE
        ) {
            return descriptor
                .message_type
                .as_deref()
                .and_then(wrapper_scalar_kind);
        }
        proto_scalar_kind(descriptor.proto_type)
    }

    fn decode_message(&self, type_name: &str, bytes: &[u8]) -> Option<Result<Value, String>> {
        let descriptor = self.message_descriptor(type_name)?;
        Some(decode_message_dyn(&descriptor, bytes))
    }

    fn encode_message(
        &self,
        type_name: &str,
        fields: &[(String, Value)],
    ) -> Option<Result<Vec<u8>, String>> {
        let descriptor = self.message_descriptor(type_name)?;
        Some(
            encode_message_dyn(&descriptor, fields).and_then(|message: Box<dyn MessageDyn>| {
                message
                    .write_to_bytes_dyn()
                    .map_err(|e| format!("serialization error: failed to encode {type_name}: {e}"))
            }),
        )
    }
}

/// Maps a protobuf scalar wire type to its width-significant [`ProtoScalarKind`],
/// or `None` for widths that need no special CEL adaptation.
fn proto_scalar_kind(proto_type: field_descriptor_proto::Type) -> Option<ProtoScalarKind> {
    match proto_type {
        field_descriptor_proto::Type::TYPE_FLOAT => Some(ProtoScalarKind::Float32),
        field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SINT32
        | field_descriptor_proto::Type::TYPE_SFIXED32 => Some(ProtoScalarKind::Int32),
        field_descriptor_proto::Type::TYPE_UINT32 | field_descriptor_proto::Type::TYPE_FIXED32 => {
            Some(ProtoScalarKind::Uint32)
        }
        _ => None,
    }
}

/// Maps a `google.protobuf.*Value` wrapper message name to the
/// [`ProtoScalarKind`] of its wrapped scalar, when width-significant.
fn wrapper_scalar_kind(message_type: &str) -> Option<ProtoScalarKind> {
    match message_type.trim_start_matches('.') {
        "google.protobuf.FloatValue" => Some(ProtoScalarKind::Float32),
        "google.protobuf.Int32Value" => Some(ProtoScalarKind::Int32),
        "google.protobuf.UInt32Value" => Some(ProtoScalarKind::Uint32),
        _ => None,
    }
}

/// Returns the protobuf wire type of `field`, defaulting to a message type when
/// unspecified (which is never the case for valid descriptors).
fn field_proto_type(field: &FieldDescriptorProto) -> field_descriptor_proto::Type {
    field
        .type_
        .as_ref()
        .map_or(field_descriptor_proto::Type::TYPE_MESSAGE, |t| {
            t.enum_value_or_default()
        })
}

/// Derives the default lowerCamelCase JSON name protobuf would compute for a
/// proto field name (the inverse of which the caller inverts by default).
fn default_json_name(proto_name: &str) -> String {
    let mut json = String::with_capacity(proto_name.len());
    let mut upper_next = false;
    for ch in proto_name.chars() {
        if ch == '_' {
            upper_next = true;
        } else if upper_next {
            json.extend(ch.to_uppercase());
            upper_next = false;
        } else {
            json.push(ch);
        }
    }
    json
}

/// Parses a proto2 explicit scalar default string into a CEL value.
fn parse_scalar_default(raw: &str, proto_type: field_descriptor_proto::Type) -> Option<Value> {
    match proto_type {
        field_descriptor_proto::Type::TYPE_DOUBLE => {
            parse_float_default(raw, false).map(Value::Double)
        }
        field_descriptor_proto::Type::TYPE_FLOAT => {
            parse_float_default(raw, true).map(Value::Double)
        }
        field_descriptor_proto::Type::TYPE_INT64
        | field_descriptor_proto::Type::TYPE_INT32
        | field_descriptor_proto::Type::TYPE_SFIXED64
        | field_descriptor_proto::Type::TYPE_SFIXED32
        | field_descriptor_proto::Type::TYPE_SINT64
        | field_descriptor_proto::Type::TYPE_SINT32 => raw.parse::<i64>().ok().map(Value::Int),
        field_descriptor_proto::Type::TYPE_UINT64
        | field_descriptor_proto::Type::TYPE_UINT32
        | field_descriptor_proto::Type::TYPE_FIXED64
        | field_descriptor_proto::Type::TYPE_FIXED32 => raw.parse::<u64>().ok().map(Value::Uint),
        field_descriptor_proto::Type::TYPE_BOOL => raw.parse::<bool>().ok().map(Value::Bool),
        field_descriptor_proto::Type::TYPE_STRING => Some(Value::from(raw.to_owned())),
        field_descriptor_proto::Type::TYPE_BYTES => Some(Value::Bytes(raw.as_bytes().into())),
        field_descriptor_proto::Type::TYPE_ENUM
        | field_descriptor_proto::Type::TYPE_MESSAGE
        | field_descriptor_proto::Type::TYPE_GROUP => None,
    }
}

/// Parses a proto2 floating-point default, mapping `inf`/`-inf`/`nan` and
/// narrowing through `f32` for `float` fields.
fn parse_float_default(raw: &str, narrow_to_float: bool) -> Option<f64> {
    let value = match raw {
        "inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        "nan" => f64::NAN,
        other => other.parse::<f64>().ok()?,
    };
    Some(if narrow_to_float && value.is_finite() {
        f64::from(value as f32)
    } else {
        value
    })
}

/// Computes the zero/default CEL value for a field of CEL type `ty`.
///
/// Mirrors the evaluator's previous `default_value_for_descriptor_type` so that
/// descriptor-set-backed defaults match the historical conformance behavior.
fn default_value_for_type(ty: &Type) -> Value {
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
        Type::WellKnown(name) if name == "value" => Value::Null,
        Type::WellKnown(name) if name == "field_mask" => Value::from(String::new()),
        Type::WellKnown(name) if name == "empty" => Value::Object {
            type_name: "google.protobuf.Empty".to_owned(),
            fields: Vec::new().into(),
        },
        // Absent `google.protobuf.Any` fields default to null. Returning an
        // empty Any object would cause `adapt_google_protobuf_any` to error
        // ("google.protobuf.Any is empty") when the absent field is selected.
        // The flat-metadata path and the historical evaluator behavior both use
        // null for an absent Any field, so this matches that contract.
        Type::WellKnown(name) if name == "any" => Value::Null,
        _ => Value::Null,
    }
}
