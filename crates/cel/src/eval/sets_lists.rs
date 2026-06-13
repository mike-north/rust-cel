//! List method builtins (`range`, `slice`, `flatten`, `distinct`, `sort`,
//! `join`) and the `sets` extension membership helpers.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use std::cmp::Ordering;

use crate::value::{numeric_ordering, values_equal};
use crate::{ErrorSet, Result, Value};

use super::time::{duration_total_nanos, timestamp_total_nanos};
use super::{expect_string_arg, no_overload, validate_receiver_args};

pub(crate) fn eval_lists_range(value: Value) -> Result<Value> {
    let Value::Int(end) = value else {
        return Err(no_overload(format!(
            "lists.range argument must be an int, got {value:?}"
        )));
    };
    if end <= 0 {
        return Ok(Value::List(Vec::new().into()));
    }
    let len = usize::try_from(end)
        .map_err(|_| ErrorSet::eval("range error: lists.range argument is too large"))?;
    let mut values = Vec::new();
    values
        .try_reserve(len)
        .map_err(|_| ErrorSet::eval("range error: lists.range result is too large"))?;
    for index in 0..end {
        values.push(Value::Int(index));
    }
    Ok(Value::List(values.into()))
}

pub(crate) fn eval_list_slice(target: Vec<Value>, start: i64, end: i64) -> Result<Value> {
    if start < 0 || end < 0 {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), negative indexes not supported"
        )));
    }
    if start > end {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), start index must be less than or equal to end index"
        )));
    }
    let list_len = i64::try_from(target.len())
        .map_err(|_| ErrorSet::eval("range error: list length does not fit int"))?;
    if end > list_len {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), list is length {list_len}"
        )));
    }
    let start = usize::try_from(start)
        .map_err(|_| ErrorSet::eval("range error: slice start does not fit usize"))?;
    let end = usize::try_from(end)
        .map_err(|_| ErrorSet::eval("range error: slice end does not fit usize"))?;
    Ok(Value::List(target[start..end].to_vec().into()))
}

pub(crate) fn eval_list_flatten(target: Vec<Value>, depth: i64) -> Result<Value> {
    if depth < 0 {
        return Err(ErrorSet::eval("level must be non-negative"));
    }
    Ok(Value::List(flatten_list_values(target, depth)?.into()))
}

fn flatten_list_values(target: Vec<Value>, depth: i64) -> Result<Vec<Value>> {
    let mut flattened = Vec::new();
    for value in target {
        match value {
            Value::List(values) if depth > 0 => {
                flattened.extend(flatten_list_values(values.to_vec(), depth - 1)?);
            }
            other => flattened.push(other),
        }
    }
    Ok(flattened)
}

pub(crate) fn distinct_list_values(target: Vec<Value>) -> Vec<Value> {
    // CEL distinct() uses runtime equality, not Rust structural equality:
    // numeric domains can compare equal and map/object order does not matter.
    let mut distinct = Vec::new();
    for value in target {
        if !distinct
            .iter()
            .any(|existing| values_equal(existing, &value))
        {
            distinct.push(value);
        }
    }
    distinct
}

pub(crate) fn sort_list_values(target: Vec<Value>) -> Result<Value> {
    sort_list_by_associated_keys(target.clone(), target)
}

pub(crate) fn sort_list_by_associated_keys(values: Vec<Value>, keys: Vec<Value>) -> Result<Value> {
    if values.len() != keys.len() {
        return Err(ErrorSet::eval(format!(
            "@sortByAssociatedKeys() expected a list of the same size as the associated keys list, but got {} and {} elements respectively",
            values.len(),
            keys.len()
        )));
    }
    let Some(first_key) = keys.first() else {
        return Ok(Value::List(values.into()));
    };
    let key_kind = comparable_sort_key_kind(first_key)?;
    for key in &keys[1..] {
        let next_kind = comparable_sort_key_kind(key)?;
        if next_kind != key_kind {
            return Err(ErrorSet::eval("list elements must have the same type"));
        }
    }

    let mut indexed = values.into_iter().zip(keys).collect::<Vec<_>>();
    indexed.sort_by(|(_, left_key), (_, right_key)| {
        sort_key_ordering(left_key, right_key, key_kind)
            .expect("sort keys were validated before sorting")
    });
    Ok(Value::List(
        indexed
            .into_iter()
            .map(|(value, _)| value)
            .collect::<Vec<_>>()
            .into(),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortKeyKind {
    Numeric,
    Bool,
    String,
    Bytes,
    Timestamp,
    Duration,
}

fn comparable_sort_key_kind(value: &Value) -> Result<SortKeyKind> {
    match value {
        Value::Int(_) | Value::Uint(_) | Value::Double(_) => Ok(SortKeyKind::Numeric),
        Value::Bool(_) => Ok(SortKeyKind::Bool),
        Value::String(_) => Ok(SortKeyKind::String),
        Value::Bytes(_) => Ok(SortKeyKind::Bytes),
        Value::Timestamp { .. } => Ok(SortKeyKind::Timestamp),
        Value::Duration { .. } => Ok(SortKeyKind::Duration),
        _ => Err(ErrorSet::eval("list elements must be comparable")),
    }
}

fn sort_key_ordering(left: &Value, right: &Value, kind: SortKeyKind) -> Result<Ordering> {
    match kind {
        SortKeyKind::Numeric => numeric_sort_ordering(left, right),
        SortKeyKind::Bool => match (left, right) {
            (Value::Bool(left), Value::Bool(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::String => match (left, right) {
            (Value::String(left), Value::String(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Bytes => match (left, right) {
            (Value::Bytes(left), Value::Bytes(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Timestamp => match (left, right) {
            (
                Value::Timestamp {
                    seconds: left_seconds,
                    nanos: left_nanos,
                },
                Value::Timestamp {
                    seconds: right_seconds,
                    nanos: right_nanos,
                },
            ) => Ok(timestamp_total_nanos(*left_seconds, *left_nanos)
                .cmp(&timestamp_total_nanos(*right_seconds, *right_nanos))),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Duration => match (left, right) {
            (
                Value::Duration {
                    seconds: left_seconds,
                    nanos: left_nanos,
                },
                Value::Duration {
                    seconds: right_seconds,
                    nanos: right_nanos,
                },
            ) => Ok(duration_total_nanos(*left_seconds, *left_nanos)
                .cmp(&duration_total_nanos(*right_seconds, *right_nanos))),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
    }
}

fn numeric_sort_ordering(left: &Value, right: &Value) -> Result<Ordering> {
    let ordering = match (left, right) {
        (Value::Int(left), Value::Int(right)) => left.cmp(right),
        (Value::Uint(left), Value::Uint(right)) => left.cmp(right),
        (Value::Double(left), Value::Double(right)) => left
            .partial_cmp(right)
            .ok_or_else(|| ErrorSet::eval("list elements must be comparable"))?,
        _ => numeric_ordering(left, right)
            .ok_or_else(|| ErrorSet::eval("list elements must have the same type"))?,
    };
    Ok(ordering)
}

pub(crate) fn eval_list_join(target: Vec<Value>, args: &[Value]) -> Result<Value> {
    validate_receiver_args("join", args)?;
    let separator = args.first().map(expect_string_arg).unwrap_or("");
    let mut parts = Vec::with_capacity(target.len());
    for value in target {
        match value {
            Value::String(value) => parts.push(value),
            other => {
                return Err(no_overload(format!(
                    "join receiver must be a list of strings, got element {other:?}"
                )));
            }
        }
    }
    Ok(Value::from(parts.join(separator)))
}

pub(crate) fn sets_contains(left: &[Value], right: &[Value]) -> bool {
    right
        .iter()
        .all(|needle| left.iter().any(|candidate| values_equal(candidate, needle)))
}

pub(crate) fn sets_intersects(left: &[Value], right: &[Value]) -> bool {
    left.iter().any(|needle| {
        right
            .iter()
            .any(|candidate| values_equal(candidate, needle))
    })
}
