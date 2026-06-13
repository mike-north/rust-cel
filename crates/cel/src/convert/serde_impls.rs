//! Optional `serde` support for [`Value`], gated behind the `serde` feature.
//!
//! # Serialization
//!
//! [`Serialize`] is implemented for **all** [`Value`] variants. JSON-native
//! variants serialize to their natural JSON shape:
//!
//! - [`Value::Null`] → `null`
//! - [`Value::Bool`] → boolean
//! - [`Value::Int`] / [`Value::Uint`] → number
//! - [`Value::Double`] → number
//! - [`Value::String`] → string
//! - [`Value::List`] → array
//!
//! [`Value::Map`] serializes as a JSON object **only when every key is a
//! string**; otherwise (CEL also permits int/uint/bool keys) it serializes as
//! an array of `[key, value]` pairs to avoid lossy key stringification.
//!
//! The remaining, non-JSON-native variants serialize as a single-field object
//! tagged by the variant name (for example `{"bytes": [1, 2, 3]}` or
//! `{"timestamp": {"seconds": 1, "nanos": 2}}`). [`Value::Timestamp`] and
//! [`Value::Duration`] use their structured protobuf shape so the normalization
//! invariants survive the round trip. This tagging makes serialization
//! lossless even though such values are not part of CEL's JSON mapping.
//!
//! # Deserialization
//!
//! [`Deserialize`] accepts only the JSON-compatible subset, mirroring CEL's
//! JSON value mapping:
//!
//! - `null` → [`Value::Null`]
//! - boolean → [`Value::Bool`]
//! - integer → [`Value::Int`], or [`Value::Uint`] when it exceeds `i64::MAX`
//! - non-integer number → [`Value::Double`]
//! - string → [`Value::String`]
//! - array → [`Value::List`]
//! - object → [`Value::Map`] with string keys
//!
//! The tagged forms produced for non-JSON-native variants are **not**
//! *interpreted* as those variants on deserialization; this is a deliberate,
//! documented asymmetry. Such input is not rejected — it simply deserializes as
//! ordinary JSON. For example `{"bytes": [1, 2, 3]}` round-trips back into a
//! [`Value::Map`] with the string key `"bytes"` mapped to a [`Value::List`], not
//! into a [`Value::Bytes`]. Callers that need the tagged variants restored must
//! re-interpret the deserialized map themselves.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use crate::value::{MapValue, Value};

impl Serialize for Value {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Int(value) => serializer.serialize_i64(*value),
            Value::Uint(value) => serializer.serialize_u64(*value),
            Value::Double(value) => serializer.serialize_f64(*value),
            Value::String(value) => serializer.serialize_str(value),
            Value::List(values) => {
                let mut seq = serializer.serialize_seq(Some(values.len()))?;
                for value in values.iter() {
                    seq.serialize_element(value)?;
                }
                seq.end()
            }
            Value::Map(entries) => serialize_map(serializer, entries.entries()),
            // Non-JSON-native variants: tag by variant name to stay lossless.
            Value::Bytes(value) => serialize_tagged(serializer, "bytes", &value.as_ref()),
            Value::Enum { type_name, value } => serialize_tagged(
                serializer,
                "enum",
                &EnumRepr {
                    type_name,
                    value: *value,
                },
            ),
            Value::Timestamp { seconds, nanos } => serialize_tagged(
                serializer,
                "timestamp",
                &TimestampRepr {
                    seconds: *seconds,
                    nanos: *nanos,
                },
            ),
            Value::Duration { seconds, nanos } => serialize_tagged(
                serializer,
                "duration",
                &DurationRepr {
                    seconds: *seconds,
                    nanos: *nanos,
                },
            ),
            Value::Ip(address) => serialize_tagged(serializer, "ip", &address.to_string()),
            Value::Cidr(cidr) => serialize_tagged(
                serializer,
                "cidr",
                &CidrRepr {
                    ip: cidr.ip().to_string(),
                    prefix_len: cidr.prefix_len(),
                },
            ),
            Value::Object { type_name, fields } => serialize_tagged(
                serializer,
                "object",
                &ObjectRepr {
                    type_name,
                    fields: fields
                        .iter()
                        .map(|(name, value)| (name.as_str(), value))
                        .collect(),
                },
            ),
            Value::Optional(inner) => serialize_tagged(serializer, "optional", &inner.as_deref()),
            Value::Type(name) => serialize_tagged(serializer, "type", name),
        }
    }
}

/// Serializes a [`Value::Map`] as a JSON object when all keys are strings, and
/// as an array of `[key, value]` pairs otherwise (CEL allows non-string keys).
fn serialize_map<S>(serializer: S, entries: &[(Value, Value)]) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if entries
        .iter()
        .all(|(key, _)| matches!(key, Value::String(_)))
    {
        let mut map = serializer.serialize_map(Some(entries.len()))?;
        for (key, value) in entries {
            let Value::String(key) = key else {
                unreachable!("all keys checked to be strings above");
            };
            map.serialize_entry(key.as_ref(), value)?;
        }
        map.end()
    } else {
        let mut seq = serializer.serialize_seq(Some(entries.len()))?;
        for (key, value) in entries {
            seq.serialize_element(&(key, value))?;
        }
        seq.end()
    }
}

/// Serializes a value as a single-field object `{ tag: payload }`.
fn serialize_tagged<S, T>(serializer: S, tag: &'static str, payload: &T) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(tag, payload)?;
    map.end()
}

/// Helper representation of a [`Value::Enum`] payload.
#[derive(serde::Serialize)]
struct EnumRepr<'a> {
    type_name: &'a str,
    value: i32,
}

/// Helper representation of a [`Value::Timestamp`] payload.
#[derive(serde::Serialize)]
struct TimestampRepr {
    seconds: i64,
    nanos: u32,
}

/// Helper representation of a [`Value::Duration`] payload.
#[derive(serde::Serialize)]
struct DurationRepr {
    seconds: i64,
    nanos: i32,
}

/// Helper representation of a [`Value::Cidr`] payload.
#[derive(serde::Serialize)]
struct CidrRepr {
    ip: String,
    prefix_len: u8,
}

/// Helper representation of a [`Value::Object`] payload.
#[derive(serde::Serialize)]
struct ObjectRepr<'a> {
    type_name: &'a str,
    fields: Vec<(&'a str, &'a Value)>,
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ValueVisitor)
    }
}

/// Visitor mapping JSON-native shapes onto the corresponding [`Value`].
struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .write_str("a JSON-compatible CEL value (null, bool, number, string, array, or object)")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ValueVisitor)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        // Mirror CEL's JSON mapping: prefer the signed `int` domain when the
        // value fits, otherwise fall back to `uint`.
        match i64::try_from(value) {
            Ok(value) => Ok(Value::Int(value)),
            Err(_) => Ok(Value::Uint(value)),
        }
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::Double(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::String(value.into()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(Value::String(value.into()))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(value) = seq.next_element()? {
            values.push(value);
        }
        Ok(Value::List(values.into()))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some((key, value)) = map.next_entry::<String, Value>()? {
            entries.push((Value::String(key.into()), value));
        }
        Ok(Value::Map(MapValue::from_entries(entries)))
    }
}
