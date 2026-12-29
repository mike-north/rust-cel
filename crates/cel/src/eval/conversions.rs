//! Scalar value conversion builtins (`int`, `uint`, `bool`, `bytes`, `double`,
//! `string`), base64 encode/decode, `strings.quote`, and `type` reflection.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use base64::{engine::general_purpose, Engine as _};

use crate::{ErrorSet, Result, Value};

use super::memory::{brief, MemoryMeter};
use super::network::{format_cidr, format_ip};
use super::no_overload;
use super::time::{format_duration, format_timestamp};

pub(crate) fn eval_int_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(value)),
        Value::Enum { value, .. } => Ok(Value::Int(i64::from(value))),
        Value::Uint(value) => i64::try_from(value)
            .map(Value::Int)
            .map_err(|_| ErrorSet::eval("range error: uint value does not fit int")),
        Value::Double(value) if double_fits_i64(value) => Ok(Value::Int(value as i64)),
        Value::Double(_) => Err(ErrorSet::eval("range error: double value does not fit int")),
        Value::String(value) => value
            .parse::<i64>()
            .map(Value::Int)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        Value::Timestamp { seconds, .. } => Ok(Value::Int(seconds)),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to int",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_uint_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Uint(value) => Ok(Value::Uint(value)),
        Value::Int(value) => u64::try_from(value)
            .map(Value::Uint)
            .map_err(|_| ErrorSet::eval("range error: negative int value does not fit uint")),
        Value::Double(value) if double_fits_u64(value) => Ok(Value::Uint(value as u64)),
        Value::Double(_) => Err(ErrorSet::eval(
            "range error: double value does not fit uint",
        )),
        Value::String(value) => value
            .parse::<u64>()
            .map(Value::Uint)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to uint",
            other = brief(&other)
        ))),
    }
}

// Primitive conversion functions mirror CEL's standard-library constructors:
// identity on their own type, parse from strings where the spec allows it, and
// raise value errors for range or encoding failures instead of no-overload.
pub(crate) fn eval_bool_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Bool(value) => Ok(Value::Bool(value)),
        Value::String(value) => match &*value {
            "1" | "t" | "T" | "true" | "TRUE" | "True" => Ok(Value::Bool(true)),
            "0" | "f" | "F" | "false" | "FALSE" | "False" => Ok(Value::Bool(false)),
            _ => Err(ErrorSet::eval(format!(
                "Type conversion error: cannot convert string {value:?} to bool",
                value = brief(&value)
            ))),
        },
        other => Err(no_overload(format!(
            "cannot convert {other:?} to bool",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_bytes_conversion(value: Value, memory: &MemoryMeter) -> Result<Value> {
    match value {
        Value::Bytes(value) => Ok(Value::Bytes(value)),
        Value::String(value) => {
            memory.charge_buffer(value.len())?;
            Ok(Value::Bytes(value.as_bytes().into()))
        }
        other => Err(no_overload(format!(
            "cannot convert {other:?} to bytes",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_double_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Double(value)),
        Value::Int(value) => Ok(Value::Double(value as f64)),
        Value::Uint(value) => Ok(Value::Double(value as f64)),
        Value::String(value) => value
            .parse::<f64>()
            .map(Value::Double)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to double",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_string_conversion(value: Value, memory: &MemoryMeter) -> Result<Value> {
    match value {
        Value::String(value) => Ok(Value::String(value)),
        Value::Bool(value) => Ok(Value::from(value.to_string())),
        Value::Int(value) => Ok(Value::from(value.to_string())),
        Value::Uint(value) => Ok(Value::from(value.to_string())),
        Value::Double(value) => Ok(Value::from(value.to_string())),
        Value::Bytes(value) => {
            memory.charge_buffer(value.len())?;
            String::from_utf8(value.to_vec())
                .map(Value::from)
                .map_err(|error| ErrorSet::eval(format!("invalid UTF-8: {error}")))
        }
        Value::Timestamp { seconds, nanos } => format_timestamp(seconds, nanos).map(Value::from),
        Value::Duration { seconds, nanos } => Ok(Value::from(format_duration(seconds, nanos))),
        Value::Ip(value) => Ok(Value::from(format_ip(value))),
        Value::Cidr(value) => Ok(Value::from(format_cidr(&value))),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to string",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_base64_encode(value: Value, memory: &MemoryMeter) -> Result<Value> {
    match value {
        Value::Bytes(value) => {
            // Four output characters for every three input bytes, rounded up.
            memory.charge_buffer(value.len().div_ceil(3).saturating_mul(4))?;
            Ok(Value::from(general_purpose::STANDARD.encode(value)))
        }
        other => Err(no_overload(format!(
            "cannot base64 encode {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_base64_decode(value: Value, memory: &MemoryMeter) -> Result<Value> {
    match value {
        Value::String(value) => {
            memory.charge_buffer(value.len())?;
            decode_base64_string(&value).map(|bytes| Value::Bytes(bytes.into()))
        }
        other => Err(no_overload(format!(
            "cannot base64 decode {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_strings_quote(value: Value, memory: &MemoryMeter) -> Result<Value> {
    match value {
        Value::String(value) => {
            // Every escape is at most six characters longer than its source.
            let escaped = value
                .chars()
                .filter(|ch| ch.is_control() || matches!(ch, '"' | '\\'))
                .count();
            memory.charge_buffer(value.len().saturating_add(escaped.saturating_mul(6)))?;
            Ok(Value::from(quote_cel_string_literal(&value)))
        }
        other => Err(no_overload(format!(
            "cannot quote {other:?} as a CEL string",
            other = brief(&other)
        ))),
    }
}

// CEL's strings.quote extension returns the spelling of a double-quoted CEL
// string literal, preserving printable Unicode while escaping the control and
// delimiter characters named by the conformance corpus.
fn quote_cel_string_literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '\u{0007}' => quoted.push_str("\\a"),
            '\u{0008}' => quoted.push_str("\\b"),
            '\u{000c}' => quoted.push_str("\\f"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\u{000b}' => quoted.push_str("\\v"),
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            ch if ch.is_control() => quoted.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

pub(crate) fn eval_type_reflect(value: Value) -> Result<Value> {
    // CEL runtime type values are intentionally monomorphic for lists and maps:
    // element and key/value parameterization belongs to checker metadata, not
    // the value-level `type(...)` result used by these conformance fixtures.
    let type_name = match value {
        Value::Null => "null_type",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Uint(_) => "uint",
        Value::Double(_) => "double",
        Value::String(_) => "string",
        Value::Bytes(_) => "bytes",
        Value::Enum { type_name, .. } => return Ok(Value::Type(type_name)),
        Value::Timestamp { .. } => "google.protobuf.Timestamp",
        Value::Duration { .. } => "google.protobuf.Duration",
        Value::Ip(_) => "net.IP",
        Value::Cidr(_) => "net.CIDR",
        Value::List(_) => "list",
        Value::Map(_) => "map",
        Value::Object { type_name, .. } => return Ok(Value::Type(type_name)),
        Value::Optional(_) => "optional_type",
        Value::Type(_) => "type",
    };
    Ok(Value::Type(type_name.to_owned()))
}

fn decode_base64_string(value: &str) -> Result<Vec<u8>> {
    // The encoders extension accepts both canonical padded base64 and the
    // unpadded form used by the conformance corpus.
    general_purpose::STANDARD
        .decode(value)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(value))
        .map_err(|error| ErrorSet::eval(format!("base64 decode error: {error}")))
}

fn double_fits_i64(value: f64) -> bool {
    value.is_finite() && value > i64::MIN as f64 && value < 9_223_372_036_854_775_808.0
}

fn double_fits_u64(value: f64) -> bool {
    value.is_finite() && (0.0..18_446_744_073_709_551_616.0).contains(&value)
}
