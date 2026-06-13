use thiserror::Error;

use cel::{Cidr, Value};

/// Expected result encoded by a conformance case.
#[derive(Debug, Clone)]
pub enum ExpectedResult {
    /// Missing result matcher in upstream `SimpleTest` means `true`.
    Value(ConformanceValue),
    /// Expected result plus checker-deduced output type.
    Typed(TypedExpectedResult),
    /// Check-only typed result with no runtime value assertion.
    TypeOnly {
        /// Expected checker output type.
        deduced_type: String,
    },
    /// Expected evaluation error messages.
    EvalError(Vec<String>),
    /// Expected evaluation error matching any one upstream error set.
    AnyEvalErrors(Vec<Vec<String>>),
    /// Expected unknown expression ids.
    Unknown(Vec<i64>),
}

impl Default for ExpectedResult {
    fn default() -> Self {
        Self::Value(ConformanceValue::Bool(true))
    }
}

/// Expected value and deduced type for typed-result conformance cases.
#[derive(Debug, Clone)]
pub struct TypedExpectedResult {
    /// Expected evaluation value.
    pub value: ConformanceValue,
    /// Expected checker output type. This is a textual placeholder until the
    /// generated protobuf `Type` comparison is wired into the checker slice.
    pub deduced_type: String,
}

/// Runtime outcome produced by the Rust CEL implementation for one case.
#[derive(Debug, Clone)]
pub enum ConformanceOutcome {
    /// Normal evaluation value.
    Value(ConformanceValue),
    /// Evaluation value plus checker-deduced output type.
    Typed {
        /// Actual evaluation value.
        value: ConformanceValue,
        /// Actual checker output type.
        deduced_type: String,
    },
    /// Check-only checker output type.
    TypeOnly {
        /// Actual checker output type.
        deduced_type: String,
    },
    /// Static check error message.
    CheckError(String),
    /// Evaluation error message.
    EvalError(String),
    /// Unknown expression ids.
    Unknown(Vec<i64>),
}

/// Conformance value model used by the native matcher tests.
#[derive(Debug, Clone)]
pub enum ConformanceValue {
    /// CEL null.
    Null,
    /// CEL bool.
    Bool(bool),
    /// CEL signed integer.
    Int(i64),
    /// CEL unsigned integer.
    Uint(u64),
    /// CEL double.
    Double(f64),
    /// CEL string.
    String(String),
    /// CEL bytes.
    Bytes(Vec<u8>),
    /// CEL protobuf enum value.
    Enum {
        /// Fully-qualified protobuf enum type name.
        type_name: String,
        /// Numeric enum value.
        value: i32,
    },
    /// CEL timestamp.
    Timestamp {
        /// Seconds since 1970-01-01T00:00:00Z.
        seconds: i64,
        /// Nanoseconds within the second.
        nanos: u32,
    },
    /// CEL duration.
    Duration {
        /// Whole seconds in the duration.
        seconds: i64,
        /// Fractional nanoseconds in the duration.
        nanos: i32,
    },
    /// CEL network IP address.
    Ip(std::net::IpAddr),
    /// CEL network CIDR value.
    Cidr(Cidr),
    /// CEL list.
    List(Vec<ConformanceValue>),
    /// CEL map. Entry ordering is ignored by conformance equality.
    Map(Vec<(ConformanceValue, ConformanceValue)>),
    /// CEL object/message value with explicitly initialized fields.
    Object {
        /// Source message type name.
        type_name: String,
        /// Explicit field values.
        fields: Vec<(String, ConformanceValue)>,
    },
    /// CEL optional value.
    Optional(Option<Box<ConformanceValue>>),
    /// CEL type value.
    Type(String),
}

impl From<Value> for ConformanceValue {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(value),
            Value::Int(value) => Self::Int(value),
            Value::Uint(value) => Self::Uint(value),
            Value::Double(value) => Self::Double(value),
            Value::String(value) => Self::String(value.to_string()),
            Value::Bytes(value) => Self::Bytes(value.to_vec()),
            Value::Enum { type_name, value } => Self::Enum { type_name, value },
            Value::Timestamp { seconds, nanos } => Self::Timestamp { seconds, nanos },
            Value::Duration { seconds, nanos } => Self::Duration { seconds, nanos },
            Value::Ip(value) => Self::Ip(value),
            Value::Cidr(value) => Self::Cidr(value),
            Value::List(values) => Self::List(values.iter().cloned().map(Self::from).collect()),
            Value::Map(entries) => Self::Map(
                entries
                    .into_entries()
                    .into_iter()
                    .map(|(key, value)| (Self::from(key), Self::from(value)))
                    .collect(),
            ),
            Value::Object { type_name, fields } => Self::Object {
                type_name,
                fields: fields
                    .iter()
                    .cloned()
                    .map(|(field, value)| (field, Self::from(value)))
                    .collect(),
            },
            Value::Optional(value) => {
                Self::Optional(value.map(|value| Box::new(Self::from(*value))))
            }
            Value::Type(value) => Self::Type(value),
            // `cel::Value` is `#[non_exhaustive]`. A future variant has no known
            // ConformanceValue mapping; fail closed (panic) rather than silently
            // dropping or mis-encoding it into an existing variant.
            other => panic!("unsupported cel::Value variant in conformance conversion: {other:?}"),
        }
    }
}

/// Mismatch between an expected conformance result and an actual outcome.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MatchError {
    /// The corpus loader could not translate the upstream expected result into
    /// the native matcher model, so the runner must not assume a default value.
    #[error("unsupported expected result: {0}")]
    UnsupportedExpected(String),
    /// A normal value did not match.
    #[error("value mismatch: {0}")]
    Value(String),
    /// A typed result did not match.
    #[error("typed result mismatch: {0}")]
    Typed(String),
    /// An eval error was expected but not produced.
    #[error("expected eval error but got {0}")]
    EvalError(String),
    /// Unknown expression ids did not match.
    #[error("unknown set mismatch: {0}")]
    Unknown(String),
}

/// Compares an actual outcome against the expected conformance result.
pub fn assert_match(
    expected: &ExpectedResult,
    actual: &ConformanceOutcome,
) -> Result<(), MatchError> {
    match (expected, actual) {
        (ExpectedResult::Value(expected), ConformanceOutcome::Value(actual)) => {
            if values_equal(expected, actual) {
                Ok(())
            } else {
                Err(MatchError::Value(format!(
                    "expected {expected:?}, got {actual:?}"
                )))
            }
        }
        (
            ExpectedResult::Typed(expected),
            ConformanceOutcome::Typed {
                value,
                deduced_type,
            },
        ) => {
            if !values_equal(&expected.value, value) {
                return Err(MatchError::Typed(format!(
                    "expected value {:?}, got {value:?}",
                    expected.value
                )));
            }
            if expected.deduced_type != *deduced_type {
                return Err(MatchError::Typed(format!(
                    "expected type {:?}, got {deduced_type:?}",
                    expected.deduced_type
                )));
            }
            Ok(())
        }
        (
            ExpectedResult::TypeOnly { deduced_type },
            ConformanceOutcome::TypeOnly {
                deduced_type: actual,
            },
        ) => {
            if deduced_type == actual {
                Ok(())
            } else {
                Err(MatchError::Typed(format!(
                    "expected type {deduced_type:?}, got {actual:?}"
                )))
            }
        }
        (ExpectedResult::EvalError(expected), ConformanceOutcome::EvalError(actual))
        | (ExpectedResult::EvalError(expected), ConformanceOutcome::CheckError(actual)) => {
            match_eval_error(expected, actual)
        }
        (ExpectedResult::AnyEvalErrors(expected), ConformanceOutcome::EvalError(actual))
        | (ExpectedResult::AnyEvalErrors(expected), ConformanceOutcome::CheckError(actual)) => {
            if expected
                .iter()
                .any(|expected_messages| match_eval_error(expected_messages, actual).is_ok())
            {
                Ok(())
            } else {
                Err(MatchError::EvalError(format!(
                    "expected one of {expected:?}, got {actual:?}"
                )))
            }
        }
        (ExpectedResult::EvalError(_) | ExpectedResult::AnyEvalErrors(_), other) => {
            Err(MatchError::EvalError(format!("{other:?}")))
        }
        (ExpectedResult::Unknown(expected), ConformanceOutcome::Unknown(actual)) => {
            if unknowns_equal(expected, actual) {
                Ok(())
            } else {
                Err(MatchError::Unknown(format!(
                    "expected {expected:?}, got {actual:?}"
                )))
            }
        }
        (expected, actual) => Err(MatchError::Value(format!(
            "expected {expected:?}, got {actual:?}"
        ))),
    }
}

fn match_eval_error(expected_messages: &[String], actual: &str) -> Result<(), MatchError> {
    if expected_messages
        .iter()
        .all(|expected| actual.contains(expected))
    {
        Ok(())
    } else {
        Err(MatchError::EvalError(format!(
            "expected messages {expected_messages:?}, got {actual:?}"
        )))
    }
}

fn values_equal(left: &ConformanceValue, right: &ConformanceValue) -> bool {
    match (left, right) {
        (ConformanceValue::Null, ConformanceValue::Null) => true,
        (ConformanceValue::Bool(left), ConformanceValue::Bool(right)) => left == right,
        (ConformanceValue::Int(left), ConformanceValue::Int(right)) => left == right,
        (ConformanceValue::Uint(left), ConformanceValue::Uint(right)) => left == right,
        (ConformanceValue::Double(left), ConformanceValue::Double(right)) => {
            left == right || (left.is_nan() && right.is_nan())
        }
        (ConformanceValue::String(left), ConformanceValue::String(right)) => left == right,
        (ConformanceValue::Bytes(left), ConformanceValue::Bytes(right)) => left == right,
        (
            ConformanceValue::Enum {
                type_name: left_type,
                value: left_value,
            },
            ConformanceValue::Enum {
                type_name: right_type,
                value: right_value,
            },
        ) => left_type == right_type && left_value == right_value,
        (
            ConformanceValue::Timestamp {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            ConformanceValue::Timestamp {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (
            ConformanceValue::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            ConformanceValue::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (ConformanceValue::Ip(left), ConformanceValue::Ip(right)) => left == right,
        (ConformanceValue::Cidr(left), ConformanceValue::Cidr(right)) => left == right,
        (ConformanceValue::Type(left), ConformanceValue::Type(right)) => left == right,
        (ConformanceValue::List(left), ConformanceValue::List(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| values_equal(left, right))
        }
        (ConformanceValue::Map(left), ConformanceValue::Map(right)) => maps_equal(left, right),
        (
            ConformanceValue::Object {
                type_name: left_type,
                fields: left_fields,
            },
            ConformanceValue::Object {
                type_name: right_type,
                fields: right_fields,
            },
        ) => left_type == right_type && object_fields_equal(left_fields, right_fields),
        (ConformanceValue::Optional(left), ConformanceValue::Optional(right)) => {
            match (left, right) {
                (Some(left), Some(right)) => values_equal(left, right),
                (None, None) => true,
                _ => false,
            }
        }
        _ => false,
    }
}

fn maps_equal(
    left: &[(ConformanceValue, ConformanceValue)],
    right: &[(ConformanceValue, ConformanceValue)],
) -> bool {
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

fn object_fields_equal(
    left: &[(String, ConformanceValue)],
    right: &[(String, ConformanceValue)],
) -> bool {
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

fn unknowns_equal(left: &[i64], right: &[i64]) -> bool {
    let mut left = left.to_vec();
    let mut right = right.to_vec();
    left.sort_unstable();
    right.sort_unstable();
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcher_requires_enum_type_and_number_to_match() {
        let expected = ExpectedResult::Value(ConformanceValue::Enum {
            type_name: "cel.expr.conformance.proto3.GlobalEnum".to_owned(),
            value: 2,
        });

        assert!(assert_match(
            &expected,
            &ConformanceOutcome::Value(ConformanceValue::Enum {
                type_name: "cel.expr.conformance.proto3.GlobalEnum".to_owned(),
                value: 2,
            })
        )
        .is_ok());
        assert!(assert_match(
            &expected,
            &ConformanceOutcome::Value(ConformanceValue::Enum {
                type_name: "cel.expr.conformance.proto3.TestAllTypes.NestedEnum".to_owned(),
                value: 2,
            })
        )
        .is_err());
        assert!(assert_match(
            &expected,
            &ConformanceOutcome::Value(ConformanceValue::Enum {
                type_name: "cel.expr.conformance.proto3.GlobalEnum".to_owned(),
                value: 1,
            })
        )
        .is_err());
    }
}
