//! Runtime value model and CEL equality helpers.
//!
//! Rust structural equality remains available through `PartialEq`; evaluator
//! code uses the helpers in this module when CEL equality rules differ.

/// CEL runtime value model.
#[derive(Debug, Clone, PartialEq)]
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
    /// CEL list value.
    List(Vec<Value>),
    /// CEL map value, preserving insertion order until equality semantics are
    /// implemented by the evaluator.
    Map(Vec<(Value, Value)>),
    /// CEL object value for explicitly constructed message literals.
    ///
    /// Descriptor-backed defaults and protobuf field presence are not modeled
    /// yet; the fields here are only the values explicitly present in the
    /// source message literal.
    Object {
        /// Fully-qualified CEL message type name as written in source.
        type_name: String,
        /// Explicitly initialized field values, preserving source order.
        fields: Vec<(String, Value)>,
    },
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
    pub fn as_protobuf_wrapper_value(&self) -> Option<Self> {
        protobuf_wrapper_value(self)
    }
}

pub(crate) fn values_equal(left: &Value, right: &Value) -> bool {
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
        (Value::Type(left), Value::Type(right)) => left == right,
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
