//! Runtime value model and CEL equality helpers.
//!
//! Rust structural equality remains available through `PartialEq`; evaluator
//! code uses the helpers in this module when CEL equality rules differ.

use std::collections::BTreeMap;
use std::net::IpAddr;

/// CEL network CIDR value used by the `net.CIDR` extension type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    /// Address component as parsed from the CEL `cidr()` constructor.
    ip: IpAddr,
    /// Prefix length in bits.
    prefix_len: u8,
}

impl Cidr {
    /// Builds a CIDR value from an address and a prefix length in bits.
    ///
    /// `prefix_len` is expected to be in `0..=32` for an IPv4 address and
    /// `0..=128` for an IPv6 address. This constructor performs **no**
    /// validation: it stores whatever `prefix_len` it is given.
    ///
    /// A prefix length outside the valid range for the address family is not an
    /// error at construction time, but evaluation treats it as **non-matching**:
    /// `containsIP` and `containsCIDR` against such a CIDR return `false` rather
    /// than raising a CEL error (the matching code only applies a mask when the
    /// prefix is in range). The `masked()` method likewise returns the address
    /// unchanged for an out-of-range prefix. Callers that need rejection of
    /// invalid prefixes should validate before constructing.
    pub fn new(ip: IpAddr, prefix_len: u8) -> Self {
        Self { ip, prefix_len }
    }

    /// Returns the address component of the CIDR network.
    pub fn ip(&self) -> IpAddr {
        self.ip
    }

    /// Returns the prefix length in bits.
    pub fn prefix_len(&self) -> u8 {
        self.prefix_len
    }
}

/// CEL runtime value model.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// CEL null value.
    Null,
    /// CEL boolean value.
    Bool(bool),
    /// CEL signed integer value.
    Int(i64),
    /// CEL unsigned integer value.
    Uint(u64),
    /// CEL double-precision floating-point value.
    Double(f64),
    /// CEL string value.
    String(String),
    /// CEL bytes value.
    Bytes(Vec<u8>),
    /// CEL protobuf enum value with its fully-qualified enum type name.
    ///
    /// This is used when an environment opts into strong protobuf enum
    /// semantics. The legacy CEL conformance mode represents the same
    /// protobuf enum constants as `Int` values instead.
    Enum {
        /// Fully-qualified protobuf enum type name.
        type_name: String,
        /// Numeric enum value, constrained by protobuf's int32 enum domain.
        value: i32,
    },
    /// CEL timestamp value, stored in protobuf `Timestamp` shape.
    ///
    /// `seconds` is the UTC Unix epoch offset and `nanos` is the non-negative
    /// fractional second component. Range validation is performed by the
    /// evaluator constructors that create timestamp values.
    Timestamp {
        /// Seconds since 1970-01-01T00:00:00Z.
        seconds: i64,
        /// Nanoseconds within the second.
        nanos: u32,
    },
    /// CEL duration value, stored in protobuf `Duration` shape.
    ///
    /// `seconds` and `nanos` are normalized with matching signs when both are
    /// non-zero. Evaluator helpers use the total-nanosecond interpretation for
    /// equality, ordering, and arithmetic.
    Duration {
        /// Whole seconds in the duration.
        seconds: i64,
        /// Fractional nanoseconds in the duration.
        nanos: i32,
    },
    /// CEL network IP address value for the `net.IP` extension type.
    Ip(IpAddr),
    /// CEL CIDR network value for the `net.CIDR` extension type.
    Cidr(Cidr),
    /// CEL list value.
    List(Vec<Value>),
    /// CEL map value, preserving insertion order until equality semantics are
    /// implemented by the evaluator.
    Map(Vec<(Value, Value)>),
    /// CEL object value for explicitly constructed message literals.
    ///
    /// Descriptor-backed field defaults live on the checked environment rather
    /// than in this value, so the fields here remain only the values explicitly
    /// present in the source message literal or decoded protobuf payload.
    Object {
        /// Fully-qualified CEL message type name as written in source.
        type_name: String,
        /// Explicitly initialized field values, preserving source order.
        fields: Vec<(String, Value)>,
    },
    /// CEL optional value.
    ///
    /// `None` represents `optional.none()`. `Some` carries the present value
    /// for optional chaining, aggregate-entry omission, and optional receiver
    /// methods. The boxed representation keeps the public enum size bounded as
    /// the value model grows.
    Optional(Option<Box<Value>>),
    /// CEL runtime type value, represented by the conformance type name such
    /// as `int`, `list`, or `null_type`.
    Type(String),
}

impl Value {
    /// Returns CEL's primitive view of a protobuf wrapper object.
    ///
    /// Protobuf wrapper messages are nullable message types at the protobuf
    /// boundary, but CEL evaluates explicitly boxed wrapper values as their
    /// primitive payloads. Empty wrapper literals carry the protobuf default
    /// for the payload field.
    pub fn to_protobuf_wrapper_value(&self) -> Option<Self> {
        protobuf_wrapper_value(self)
    }
}

pub(crate) fn values_equal(left: &Value, right: &Value) -> bool {
    if let Some((left, right)) = well_known_comparison_values(left, right) {
        return values_equal(&left, &right);
    }
    if let Some((left, right)) = wrapper_comparison_values(left, right) {
        return values_equal(&left, &right);
    }

    // Conformance equality is recursive, treats map entry order as irrelevant,
    // and allows dynamic numeric comparisons across int/uint/double values.
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Int(left), Value::Int(right)) => left == right,
        (Value::Uint(left), Value::Uint(right)) => left == right,
        (Value::Double(left), Value::Double(right)) => {
            left == right && !left.is_nan() && !right.is_nan()
        }
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Bytes(left), Value::Bytes(right)) => left == right,
        (
            Value::Enum {
                type_name: left_type,
                value: left_value,
            },
            Value::Enum {
                type_name: right_type,
                value: right_value,
            },
        ) => left_type == right_type && left_value == right_value,
        (
            Value::Timestamp {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Timestamp {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (
            Value::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (Value::Ip(left), Value::Ip(right)) => left == right,
        (Value::Cidr(left), Value::Cidr(right)) => left == right,
        (Value::Type(left), Value::Type(right)) => left == right,
        (Value::Optional(left), Value::Optional(right)) => match (left, right) {
            (Some(left), Some(right)) => values_equal(left, right),
            (None, None) => true,
            _ => false,
        },
        (
            Value::Object {
                type_name: left_type,
                fields: left_fields,
            },
            Value::Object {
                type_name: right_type,
                fields: right_fields,
            },
        ) => left_type == right_type && object_fields_equal(left_fields, right_fields),
        (Value::List(left), Value::List(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| values_equal(left, right))
        }
        (Value::Map(left), Value::Map(right)) => maps_equal(left, right),
        _ => numeric_equal(left, right).unwrap_or(false),
    }
}

fn well_known_comparison_values(left: &Value, right: &Value) -> Option<(Value, Value)> {
    match (
        protobuf_json_null_value(left),
        protobuf_json_null_value(right),
    ) {
        (Some(left), Some(right)) => return Some((left, right)),
        (Some(left), None) => return Some((left, right.clone())),
        (None, Some(right)) => return Some((left.clone(), right)),
        (None, None) => {}
    }

    match (
        protobuf_any_unpacked_value(left),
        protobuf_any_unpacked_value(right),
    ) {
        (Some(left), Some(right)) => Some((left, right)),
        _ => None,
    }
}

fn protobuf_json_null_value(value: &Value) -> Option<Value> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    if type_name != "google.protobuf.Value" {
        return None;
    }
    match fields.as_slice() {
        [] => Some(Value::Null),
        [(field, _)] if field == "null_value" => Some(Value::Null),
        _ => None,
    }
}

fn protobuf_any_unpacked_value(value: &Value) -> Option<Value> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    if type_name != "google.protobuf.Any" {
        return None;
    }
    let type_url = object_string_field(fields, "type_url")?;
    let type_name = type_url.strip_prefix("type.googleapis.com/")?.to_owned();
    let value = object_bytes_field(fields, "value").unwrap_or_default();
    let fields = canonical_proto_wire_fields(&value)?;
    Some(Value::Object { type_name, fields })
}

fn object_string_field(fields: &[(String, Value)], name: &str) -> Option<String> {
    fields.iter().find_map(|(field, value)| {
        if field == name {
            match value {
                Value::String(value) => Some(value.clone()),
                _ => None,
            }
        } else {
            None
        }
    })
}

fn object_bytes_field(fields: &[(String, Value)], name: &str) -> Option<Vec<u8>> {
    fields.iter().find_map(|(field, value)| {
        if field == name {
            match value {
                Value::Bytes(value) => Some(value.clone()),
                Value::String(value) => Some(value.as_bytes().to_vec()),
                _ => None,
            }
        } else {
            None
        }
    })
}

fn canonical_proto_wire_fields(bytes: &[u8]) -> Option<Vec<(String, Value)>> {
    // Any equality needs protobuf field-order-insensitive comparison, but this
    // crate does not have descriptors yet. Canonicalize only the top-level wire
    // fields and keep each field payload raw; this preserves bytewise fallback
    // behavior for nested unknown messages while allowing reordered known
    // top-level fields to compare equal.
    let mut index = 0usize;
    let mut fields = Vec::new();

    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        if field_number == 0 {
            return None;
        }
        let payload_start = index;
        match wire_type {
            0 => {
                read_varint(bytes, &mut index)?;
            }
            1 => {
                index = index.checked_add(8)?;
                if index > bytes.len() {
                    return None;
                }
            }
            2 => {
                let len = usize::try_from(read_varint(bytes, &mut index)?).ok()?;
                index = index.checked_add(len)?;
                if index > bytes.len() {
                    return None;
                }
            }
            5 => {
                index = index.checked_add(4)?;
                if index > bytes.len() {
                    return None;
                }
            }
            _ => return None,
        }
        fields.push((
            field_number,
            wire_type,
            bytes[payload_start..index].to_vec(),
        ));
    }

    fields.sort_by_key(|(field_number, wire_type, _)| (*field_number, *wire_type));
    let mut occurrences = BTreeMap::<(u64, u64), usize>::new();
    Some(
        fields
            .into_iter()
            .map(|(field_number, wire_type, payload)| {
                let occurrence = occurrences
                    .entry((field_number, wire_type))
                    .and_modify(|count| *count += 1)
                    .or_insert(0);
                (
                    format!("{field_number}:{wire_type}:{}", *occurrence),
                    Value::Bytes(payload),
                )
            })
            .collect(),
    )
}

fn read_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

fn wrapper_comparison_values(left: &Value, right: &Value) -> Option<(Value, Value)> {
    match (protobuf_wrapper_value(left), protobuf_wrapper_value(right)) {
        (Some(left), Some(right)) => Some((left, right)),
        (Some(left), None) => Some((left, right.clone())),
        (None, Some(right)) => Some((left.clone(), right)),
        (None, None) => None,
    }
}

fn protobuf_wrapper_value(value: &Value) -> Option<Value> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    let default = protobuf_wrapper_default(type_name)?;
    match fields.as_slice() {
        [] => Some(default),
        [(field, value)] if field == "value" => protobuf_wrapper_payload(type_name, value),
        _ => None,
    }
}

fn protobuf_wrapper_payload(type_name: &str, value: &Value) -> Option<Value> {
    match (type_name, value) {
        ("google.protobuf.BytesValue", Value::String(value)) => {
            Some(Value::Bytes(value.as_bytes().to_vec()))
        }
        ("google.protobuf.FloatValue", Value::Double(value)) => {
            Some(Value::Double(f64::from(*value as f32)))
        }
        ("google.protobuf.UInt32Value" | "google.protobuf.UInt64Value", Value::Int(value)) => {
            u64::try_from(*value).ok().map(Value::Uint)
        }
        _ => Some(value.clone()),
    }
}

fn protobuf_wrapper_default(type_name: &str) -> Option<Value> {
    // CEL treats explicitly constructed protobuf wrappers as boxed primitive
    // values for equality; empty wrappers carry the protobuf default for their
    // primitive payload. Unset message fields are handled separately by select.
    match type_name {
        "google.protobuf.BoolValue" => Some(Value::Bool(false)),
        "google.protobuf.BytesValue" => Some(Value::Bytes(Vec::new())),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => Some(Value::Double(0.0)),
        "google.protobuf.Int32Value" | "google.protobuf.Int64Value" => Some(Value::Int(0)),
        "google.protobuf.StringValue" => Some(Value::String(String::new())),
        "google.protobuf.UInt32Value" | "google.protobuf.UInt64Value" => Some(Value::Uint(0)),
        _ => None,
    }
}

fn maps_equal(left: &[(Value, Value)], right: &[(Value, Value)]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    'outer: for (left_key, left_value) in left {
        for (index, (right_key, right_value)) in right.iter().enumerate() {
            if !matched[index]
                && values_equal(left_key, right_key)
                && values_equal(left_value, right_value)
            {
                matched[index] = true;
                continue 'outer;
            }
        }
        return false;
    }
    true
}

fn object_fields_equal(left: &[(String, Value)], right: &[(String, Value)]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    'outer: for (left_key, left_value) in left {
        for (index, (right_key, right_value)) in right.iter().enumerate() {
            if !matched[index] && left_key == right_key && values_equal(left_value, right_value) {
                matched[index] = true;
                continue 'outer;
            }
        }
        return false;
    }
    true
}

fn numeric_equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) | (Value::Uint(right), Value::Int(left)) => {
            u64::try_from(*left).ok().map(|left| left == *right)
        }
        (Value::Int(left), Value::Double(right)) | (Value::Double(right), Value::Int(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        (Value::Uint(left), Value::Double(right)) | (Value::Double(right), Value::Uint(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        _ => None,
    }
}

pub(crate) fn numeric_ordering(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) => Some(if *left < 0 {
            std::cmp::Ordering::Less
        } else {
            u64::try_from(*left)
                .expect("non-negative i64 fits u64")
                .cmp(right)
        }),
        (Value::Uint(left), Value::Int(right)) => Some(if *right < 0 {
            std::cmp::Ordering::Greater
        } else {
            left.cmp(&u64::try_from(*right).expect("non-negative i64 fits u64"))
        }),
        (Value::Int(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Int(right)) => left.partial_cmp(&(*right as f64)),
        (Value::Uint(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Uint(right)) => left.partial_cmp(&(*right as f64)),
        _ => None,
    }
}
