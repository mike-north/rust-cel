//! Dynamic protobuf wire decode/encode bridging CEL [`Value`]s and reflective
//! [`MessageDyn`] instances.
//!
//! This is what lets `google.protobuf.Any` pack and unpack work for any message
//! type a [`FileDescriptorSetProvider`](super::FileDescriptorSetProvider)
//! registers: rather than a hand-rolled per-field wire codec, the provider
//! parses/serializes through protobuf reflection and translates each field
//! value to or from the CEL value model.

use protobuf::reflect::{
    MessageDescriptor, ReflectFieldRef, ReflectMapRef, ReflectRepeatedRef, ReflectValueBox,
    ReflectValueRef, RuntimeFieldType, RuntimeType,
};
use protobuf::MessageDyn;

use crate::{MapValue, Value};

/// Decodes serialized protobuf `bytes` of message type `descriptor` into a CEL
/// object value.
///
/// Only fields that are present in the wire form appear in the returned object;
/// absent fields are observed through the provider's default logic when CEL
/// later selects them.
///
/// # Errors
///
/// Returns `Err` with a human-readable message when `bytes` is not a valid
/// encoding of `descriptor`, or carries a field CEL cannot represent.
pub(crate) fn decode_message_dyn(
    descriptor: &MessageDescriptor,
    bytes: &[u8],
) -> Result<Value, String> {
    let message = descriptor.parse_from_bytes(bytes).map_err(|error| {
        format!(
            "conversion error: malformed {} payload: {error}",
            descriptor.full_name()
        )
    })?;
    message_to_value(descriptor, message.as_ref())
}

/// Converts a reflective message into a CEL object value, emitting only present
/// fields.
fn message_to_value(
    descriptor: &MessageDescriptor,
    message: &dyn MessageDyn,
) -> Result<Value, String> {
    let mut fields = Vec::new();
    for field in descriptor.fields() {
        match field.get_reflect(message) {
            ReflectFieldRef::Optional(optional) => {
                if let Some(value) = optional.value() {
                    fields.push((field.name().to_owned(), reflect_ref_to_value(value)?));
                }
            }
            ReflectFieldRef::Repeated(repeated) => {
                if !repeated.is_empty() {
                    fields.push((field.name().to_owned(), repeated_to_value(&repeated)?));
                }
            }
            ReflectFieldRef::Map(map) => {
                if !map.is_empty() {
                    fields.push((field.name().to_owned(), map_to_value(&map)?));
                }
            }
        }
    }
    Ok(Value::Object {
        type_name: descriptor.full_name().to_owned(),
        fields: fields.into(),
    })
}

fn repeated_to_value(repeated: &ReflectRepeatedRef<'_>) -> Result<Value, String> {
    let mut values = Vec::with_capacity(repeated.len());
    for index in 0..repeated.len() {
        values.push(reflect_ref_to_value(repeated.get(index))?);
    }
    Ok(Value::List(values.into()))
}

fn map_to_value(map: &ReflectMapRef<'_>) -> Result<Value, String> {
    let mut entries = Vec::with_capacity(map.len());
    for (key, value) in map {
        entries.push((reflect_ref_to_value(key)?, reflect_ref_to_value(value)?));
    }
    Ok(Value::Map(MapValue::from_entries(entries)))
}

/// Converts a single reflective field value to a CEL value.
fn reflect_ref_to_value(value: ReflectValueRef<'_>) -> Result<Value, String> {
    Ok(match value {
        ReflectValueRef::U32(v) => Value::Uint(u64::from(v)),
        ReflectValueRef::U64(v) => Value::Uint(v),
        ReflectValueRef::I32(v) => Value::Int(i64::from(v)),
        ReflectValueRef::I64(v) => Value::Int(v),
        ReflectValueRef::F32(v) => Value::Double(f64::from(v)),
        ReflectValueRef::F64(v) => Value::Double(v),
        ReflectValueRef::Bool(v) => Value::Bool(v),
        ReflectValueRef::String(v) => Value::String(v.into()),
        ReflectValueRef::Bytes(v) => Value::Bytes(v.into()),
        // Enum values decode to their numeric form (CEL legacy-int semantics);
        // strong-enum adaptation happens later in the evaluator if requested.
        ReflectValueRef::Enum(_descriptor, number) => Value::Int(i64::from(number)),
        ReflectValueRef::Message(message_ref) => {
            let dyn_message: &dyn MessageDyn = &*message_ref;
            message_to_value(&dyn_message.descriptor_dyn(), dyn_message)?
        }
    })
}

/// Encodes a CEL field bag of message type `descriptor` into a reflective
/// message instance, ready for serialization.
///
/// # Errors
///
/// Returns `Err` with a human-readable message when a field name is unknown to
/// `descriptor` or a field value cannot be coerced to the field's runtime type.
pub(crate) fn encode_message_dyn(
    descriptor: &MessageDescriptor,
    fields: &[(String, Value)],
) -> Result<Box<dyn MessageDyn>, String> {
    let mut message = descriptor.new_instance();
    for (name, value) in fields {
        let Some(field) = descriptor.field_by_name(name) else {
            return Err(format!(
                "conversion error: cannot pack field {name:?} into {}",
                descriptor.full_name()
            ));
        };
        match field.runtime_field_type() {
            RuntimeFieldType::Singular(elem) => {
                let boxed = value_to_reflect_box(value, &elem, name)?;
                field.set_singular_field(message.as_mut(), boxed);
            }
            RuntimeFieldType::Repeated(elem) => {
                let Value::List(items) = value else {
                    return Err(format!(
                        "conversion error: field {name:?} expects a list value"
                    ));
                };
                let mut repeated = field.mut_repeated(message.as_mut());
                for item in items.iter() {
                    repeated.push(value_to_reflect_box(item, &elem, name)?);
                }
            }
            RuntimeFieldType::Map(key_type, value_type) => {
                let Value::Map(items) = value else {
                    return Err(format!(
                        "conversion error: field {name:?} expects a map value"
                    ));
                };
                let mut map = field.mut_map(message.as_mut());
                for (key, val) in items.iter() {
                    let key_box = value_to_reflect_box(key, &key_type, name)?;
                    let value_box = value_to_reflect_box(val, &value_type, name)?;
                    map.insert(key_box, value_box);
                }
            }
        }
    }
    Ok(message)
}

/// Coerces a CEL value into a [`ReflectValueBox`] of runtime type `elem`.
fn value_to_reflect_box(
    value: &Value,
    elem: &RuntimeType,
    field_name: &str,
) -> Result<ReflectValueBox, String> {
    let mismatch = || {
        format!("conversion error: field {field_name:?} value {value:?} does not match its protobuf type")
    };
    Ok(match (elem, value) {
        (RuntimeType::I32, Value::Int(v)) => {
            ReflectValueBox::I32(i32::try_from(*v).map_err(|_| mismatch())?)
        }
        (RuntimeType::I64, Value::Int(v)) => ReflectValueBox::I64(*v),
        (RuntimeType::U32, Value::Uint(v)) => {
            ReflectValueBox::U32(u32::try_from(*v).map_err(|_| mismatch())?)
        }
        (RuntimeType::U64, Value::Uint(v)) => ReflectValueBox::U64(*v),
        // Allow signed CEL ints to populate unsigned proto fields when in range.
        (RuntimeType::U32, Value::Int(v)) => {
            ReflectValueBox::U32(u32::try_from(*v).map_err(|_| mismatch())?)
        }
        (RuntimeType::U64, Value::Int(v)) => {
            ReflectValueBox::U64(u64::try_from(*v).map_err(|_| mismatch())?)
        }
        (RuntimeType::F32, Value::Double(v)) => ReflectValueBox::F32(*v as f32),
        (RuntimeType::F64, Value::Double(v)) => ReflectValueBox::F64(*v),
        (RuntimeType::Bool, Value::Bool(v)) => ReflectValueBox::Bool(*v),
        (RuntimeType::String, Value::String(v)) => ReflectValueBox::String(v.to_string()),
        (RuntimeType::VecU8, Value::Bytes(v)) => ReflectValueBox::Bytes(v.to_vec()),
        (RuntimeType::Enum(enum_descriptor), Value::Int(v)) => {
            let number = i32::try_from(*v).map_err(|_| mismatch())?;
            ReflectValueBox::Enum(enum_descriptor.clone(), number)
        }
        (RuntimeType::Enum(enum_descriptor), Value::Enum { value: v, .. }) => {
            ReflectValueBox::Enum(enum_descriptor.clone(), *v)
        }
        (RuntimeType::Message(message_descriptor), Value::Object { fields, .. }) => {
            ReflectValueBox::Message(encode_message_dyn(message_descriptor, fields)?)
        }
        _ => return Err(mismatch()),
    })
}
