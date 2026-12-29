//! List method builtins (`range`, `slice`, `flatten`, `distinct`, `sort`,
//! `join`) and the `sets` extension membership helpers.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use std::cell::Cell;
use std::cmp::Ordering;

use crate::value::{numeric_ordering, values_equal};
use crate::{ErrorSet, Result, Value};

use super::memory::{brief, MemoryMeter};
use super::time::{duration_total_nanos, timestamp_total_nanos};
use super::{expect_string_arg, no_overload, validate_receiver_args};

/// Longest list `lists.range` will build, matching cel-go's default.
const MAX_RANGE_LEN: i64 = 1_000_000;

pub(crate) fn eval_lists_range(value: Value, memory: &MemoryMeter) -> Result<Value> {
    let Value::Int(end) = value else {
        return Err(no_overload(format!(
            "lists.range argument must be an int, got {value:?}",
            value = brief(&value)
        )));
    };
    if end <= 0 {
        return Ok(Value::List(Vec::new().into()));
    }
    if end > MAX_RANGE_LEN {
        return Err(ErrorSet::eval(format!(
            "range error: lists.range size {end} exceeds limit {MAX_RANGE_LEN}"
        )));
    }
    memory.charge_slots(end as usize)?;
    Ok(Value::List((0..end).map(Value::Int).collect()))
}

pub(crate) fn eval_list_slice(
    target: &[Value],
    start: i64,
    end: i64,
    memory: &MemoryMeter,
) -> Result<Value> {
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
    memory.charge_values(&target[start..end])?;
    Ok(Value::List(target[start..end].into()))
}

pub(crate) fn eval_list_flatten(
    target: &[Value],
    depth: i64,
    memory: &MemoryMeter,
) -> Result<Value> {
    if depth < 0 {
        return Err(ErrorSet::eval("level must be non-negative"));
    }
    let mut flattened = Vec::new();
    flatten_list_values(target, depth, memory, &mut flattened)?;
    Ok(Value::List(flattened.into()))
}

fn flatten_list_values(
    target: &[Value],
    depth: i64,
    memory: &MemoryMeter,
    flattened: &mut Vec<Value>,
) -> Result<()> {
    for value in target {
        match value {
            Value::List(values) if depth > 0 => {
                flatten_list_values(values, depth - 1, memory, flattened)?;
            }
            other => {
                memory.charge_values(std::slice::from_ref(other))?;
                flattened.push(other.clone());
            }
        }
    }
    Ok(())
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

    // NaN doubles pass the homogeneity check above (they are valid
    // `SortKeyKind::Numeric` values) but `partial_cmp` returns `None` for
    // them, causing `sort_key_ordering` to return `Err`.  We cannot propagate
    // an error out of the comparator closure directly, so we capture the first
    // ordering failure in `sort_err` and fall back to `Ordering::Equal` to let
    // the sort complete without a panic.  After the sort we check `sort_err`
    // and surface the captured CEL error instead of the (partially-sorted)
    // list.
    let sort_err: Cell<Option<ErrorSet>> = Cell::new(None);
    indexed.sort_by(|(_, left_key), (_, right_key)| {
        match sort_key_ordering(left_key, right_key, key_kind) {
            Ok(ordering) => ordering,
            Err(err) => {
                // Only capture the first error; subsequent comparisons will
                // also fail but the message is the same.  `Cell::take` reads
                // the current value (replacing it with None) so we can check
                // it and re-store if already set.
                let existing = sort_err.take();
                sort_err.set(Some(existing.unwrap_or(err)));
                Ordering::Equal
            }
        }
    });
    if let Some(err) = sort_err.into_inner() {
        return Err(err);
    }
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

pub(crate) fn eval_list_join(
    target: &[Value],
    args: &[Value],
    memory: &MemoryMeter,
) -> Result<Value> {
    validate_receiver_args("join", args)?;
    let separator = args.first().map(expect_string_arg).unwrap_or("");
    let mut len = separator
        .len()
        .saturating_mul(target.len().saturating_sub(1));
    for value in target {
        match value {
            Value::String(value) => len = len.saturating_add(value.len()),
            other => {
                return Err(no_overload(format!(
                    "join receiver must be a list of strings, got element {:?}",
                    brief(other)
                )));
            }
        }
    }
    memory.charge_buffer(len)?;
    let mut joined = String::with_capacity(len);
    for (index, value) in target.iter().enumerate() {
        if index > 0 {
            joined.push_str(separator);
        }
        joined.push_str(expect_string_arg(value));
    }
    Ok(Value::from(joined))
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

#[cfg(test)]
mod tests {
    //! Unit coverage for list/sets leaf functions.
    //!
    //! Expected values are derived from CEL spec semantics, NOT from current
    //! implementation output.
    //!
    //! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md#list>
    //! @see https://github.com/google/cel-spec/blob/master/tests/simple/testdata/lists.textproto

    use std::sync::Arc;

    use super::*;

    fn unmetered() -> MemoryMeter {
        MemoryMeter::new(None)
    }

    // -----------------------------------------------------------------------
    // eval_lists_range
    // -----------------------------------------------------------------------

    #[test]
    fn range_zero_returns_empty_list() {
        // lists.range(0) == []
        let result = eval_lists_range(Value::Int(0), &unmetered()).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    #[test]
    fn range_negative_returns_empty_list() {
        // lists.range(-1) == [] (any non-positive int returns empty)
        let result = eval_lists_range(Value::Int(-1), &unmetered()).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    #[test]
    fn range_positive_returns_contiguous_ints() {
        // lists.range(3) == [0, 1, 2]
        let result = eval_lists_range(Value::Int(3), &unmetered()).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Int(0), Value::Int(1), Value::Int(2)].into())
        );
    }

    #[test]
    fn range_rejects_non_int_argument() {
        // lists.range requires an int argument.
        assert!(eval_lists_range(Value::Uint(3), &unmetered()).is_err());
        assert!(eval_lists_range(Value::Double(3.0), &unmetered()).is_err());
        assert!(eval_lists_range(Value::Bool(true), &unmetered()).is_err());
    }

    // -----------------------------------------------------------------------
    // eval_list_slice
    // -----------------------------------------------------------------------

    #[test]
    fn slice_full_list() {
        let list = vec![Value::Int(1), Value::Int(2), Value::Int(3)];
        let result = eval_list_slice(&list, 0, 3, &unmetered()).unwrap();
        assert_eq!(result, Value::List(list.into()));
    }

    #[test]
    fn slice_subset() {
        let list = vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
            Value::Int(40),
        ];
        let result = eval_list_slice(&list, 1, 3, &unmetered()).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Int(20), Value::Int(30)].into())
        );
    }

    #[test]
    fn slice_empty_range_returns_empty_list() {
        let list = vec![Value::Int(1), Value::Int(2), Value::Int(3)];
        let result = eval_list_slice(&list, 1, 1, &unmetered()).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    #[test]
    fn slice_rejects_negative_start() {
        let list = vec![Value::Int(1), Value::Int(2)];
        assert!(eval_list_slice(&list, -1, 1, &unmetered()).is_err());
    }

    #[test]
    fn slice_rejects_negative_end() {
        let list = vec![Value::Int(1), Value::Int(2)];
        assert!(eval_list_slice(&list, 0, -1, &unmetered()).is_err());
    }

    #[test]
    fn slice_rejects_start_greater_than_end() {
        let list = vec![Value::Int(1), Value::Int(2)];
        assert!(eval_list_slice(&list, 2, 1, &unmetered()).is_err());
    }

    #[test]
    fn slice_rejects_end_beyond_list_length() {
        let list = vec![Value::Int(1), Value::Int(2)];
        assert!(eval_list_slice(&list, 0, 5, &unmetered()).is_err());
    }

    #[test]
    fn slice_empty_list_with_0_0_returns_empty() {
        let result = eval_list_slice(&[], 0, 0, &unmetered()).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    // -----------------------------------------------------------------------
    // eval_list_flatten
    // -----------------------------------------------------------------------

    #[test]
    fn flatten_depth_zero_is_no_op() {
        // flatten(depth=0) leaves nested lists intact.
        let inner = Value::List(vec![Value::Int(1), Value::Int(2)].into());
        let list = vec![inner.clone(), Value::Int(3)];
        let result = eval_list_flatten(&list, 0, &unmetered()).unwrap();
        assert_eq!(result, Value::List(vec![inner, Value::Int(3)].into()));
    }

    #[test]
    fn flatten_depth_one_removes_one_level() {
        // [[1, 2], [3]] -> [1, 2, 3]
        let list = vec![
            Value::List(vec![Value::Int(1), Value::Int(2)].into()),
            Value::List(vec![Value::Int(3)].into()),
        ];
        let result = eval_list_flatten(&list, 1, &unmetered()).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)].into())
        );
    }

    #[test]
    fn flatten_depth_two_removes_two_levels() {
        // [[[1]], [2]] -> [1, 2] with depth=2
        let list = vec![
            Value::List(vec![Value::List(vec![Value::Int(1)].into())].into()),
            Value::List(vec![Value::Int(2)].into()),
        ];
        let result = eval_list_flatten(&list, 2, &unmetered()).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Int(1), Value::Int(2)].into())
        );
    }

    #[test]
    fn flatten_empty_list_returns_empty() {
        let result = eval_list_flatten(&[], 1, &unmetered()).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    #[test]
    fn flatten_rejects_negative_depth() {
        assert!(eval_list_flatten(&[], -1, &unmetered()).is_err());
    }

    // -----------------------------------------------------------------------
    // distinct_list_values
    // -----------------------------------------------------------------------

    #[test]
    fn distinct_empty_list_is_empty() {
        assert_eq!(distinct_list_values(vec![]), vec![]);
    }

    #[test]
    fn distinct_single_element_unchanged() {
        let result = distinct_list_values(vec![Value::Int(1)]);
        assert_eq!(result, vec![Value::Int(1)]);
    }

    #[test]
    fn distinct_removes_duplicates_preserving_order() {
        // [1, 2, 1, 3, 2] -> [1, 2, 3] (first occurrence kept)
        let result = distinct_list_values(vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(1),
            Value::Int(3),
            Value::Int(2),
        ]);
        assert_eq!(result, vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
    }

    #[test]
    fn distinct_uses_cel_equality_for_cross_numeric_dedup() {
        // int(1) and double(1.0) are equal under CEL semantics; distinct
        // should treat them as the same element and keep only the first.
        let result = distinct_list_values(vec![Value::Int(1), Value::Double(1.0)]);
        assert_eq!(
            result.len(),
            1,
            "int(1) and double(1.0) are the same CEL value"
        );
        assert_eq!(result[0], Value::Int(1));
    }

    #[test]
    fn distinct_all_unique_unchanged() {
        let list = vec![Value::Int(1), Value::Int(2), Value::Int(3)];
        let result = distinct_list_values(list.clone());
        assert_eq!(result, list);
    }

    // -----------------------------------------------------------------------
    // sort_list_values
    // -----------------------------------------------------------------------

    #[test]
    fn sort_empty_list_returns_empty() {
        let result = sort_list_values(vec![]).unwrap();
        assert_eq!(result, Value::List(Arc::from([] as [Value; 0])));
    }

    #[test]
    fn sort_integers_ascending() {
        let list = vec![Value::Int(3), Value::Int(1), Value::Int(2)];
        let result = sort_list_values(list).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)].into())
        );
    }

    #[test]
    fn sort_strings_lexicographic() {
        let arc = |s: &str| Value::String(std::sync::Arc::from(s));
        let list = vec![arc("banana"), arc("apple"), arc("cherry")];
        let result = sort_list_values(list).unwrap();
        assert_eq!(
            result,
            Value::List(vec![arc("apple"), arc("banana"), arc("cherry")].into())
        );
    }

    #[test]
    fn sort_bools_false_before_true() {
        let list = vec![Value::Bool(true), Value::Bool(false)];
        let result = sort_list_values(list).unwrap();
        assert_eq!(
            result,
            Value::List(vec![Value::Bool(false), Value::Bool(true)].into())
        );
    }

    #[test]
    fn sort_rejects_mixed_types() {
        let list = vec![Value::Int(1), Value::String(std::sync::Arc::from("a"))];
        assert!(
            sort_list_values(list).is_err(),
            "sorting mixed types should return an error"
        );
    }

    #[test]
    fn sort_rejects_non_comparable_types() {
        let list = vec![Value::Null, Value::Null];
        assert!(
            sort_list_values(list).is_err(),
            "null is not comparable, sort must fail"
        );
    }

    // -----------------------------------------------------------------------
    // eval_list_join
    // -----------------------------------------------------------------------

    #[test]
    fn join_empty_list_returns_empty_string() {
        let result = eval_list_join(&[], &[], &unmetered()).unwrap();
        assert_eq!(result, Value::String(std::sync::Arc::from("")));
    }

    #[test]
    fn join_with_no_separator() {
        let arc = |s: &str| Value::String(std::sync::Arc::from(s));
        let list = vec![arc("a"), arc("b"), arc("c")];
        let result = eval_list_join(&list, &[], &unmetered()).unwrap();
        assert_eq!(result, Value::String(std::sync::Arc::from("abc")));
    }

    #[test]
    fn join_with_separator() {
        let arc_str = |s: &str| Value::String(std::sync::Arc::from(s));
        let list = vec![arc_str("a"), arc_str("b"), arc_str("c")];
        let sep = Value::String(std::sync::Arc::from(", "));
        let result = eval_list_join(&list, &[sep], &unmetered()).unwrap();
        assert_eq!(result, Value::String(std::sync::Arc::from("a, b, c")));
    }

    #[test]
    fn join_rejects_non_string_elements() {
        let list = vec![Value::Int(1)];
        assert!(eval_list_join(&list, &[], &unmetered()).is_err());
    }

    #[test]
    fn join_single_element_no_separator() {
        let list = vec![Value::String(std::sync::Arc::from("hello"))];
        let result = eval_list_join(&list, &[], &unmetered()).unwrap();
        assert_eq!(result, Value::String(std::sync::Arc::from("hello")));
    }

    // -----------------------------------------------------------------------
    // sets_contains
    // -----------------------------------------------------------------------

    #[test]
    fn sets_contains_empty_right_is_always_true() {
        // The empty set is contained in any set.
        assert!(sets_contains(&[Value::Int(1)], &[]));
        assert!(sets_contains(&[], &[]));
    }

    #[test]
    fn sets_contains_empty_left_non_empty_right_is_false() {
        assert!(!sets_contains(&[], &[Value::Int(1)]));
    }

    #[test]
    fn sets_contains_subset() {
        let left = [Value::Int(1), Value::Int(2), Value::Int(3)];
        let right = [Value::Int(1), Value::Int(3)];
        assert!(sets_contains(&left, &right));
    }

    #[test]
    fn sets_contains_not_subset() {
        let left = [Value::Int(1), Value::Int(2)];
        let right = [Value::Int(1), Value::Int(4)];
        assert!(!sets_contains(&left, &right));
    }

    #[test]
    fn sets_contains_cross_numeric_element_match() {
        // int(1) in [uint(1)] is true under CEL equality.
        let left = [Value::Uint(1), Value::Uint(2)];
        let right = [Value::Int(1)];
        assert!(sets_contains(&left, &right));
    }

    // -----------------------------------------------------------------------
    // sets_intersects
    // -----------------------------------------------------------------------

    #[test]
    fn sets_intersects_empty_sets_is_false() {
        assert!(!sets_intersects(&[], &[]));
    }

    #[test]
    fn sets_intersects_one_empty_is_false() {
        assert!(!sets_intersects(&[Value::Int(1)], &[]));
        assert!(!sets_intersects(&[], &[Value::Int(1)]));
    }

    #[test]
    fn sets_intersects_with_common_element() {
        let left = [Value::Int(1), Value::Int(2)];
        let right = [Value::Int(3), Value::Int(2)];
        assert!(sets_intersects(&left, &right));
    }

    #[test]
    fn sets_intersects_disjoint_sets() {
        let left = [Value::Int(1), Value::Int(2)];
        let right = [Value::Int(3), Value::Int(4)];
        assert!(!sets_intersects(&left, &right));
    }

    #[test]
    fn sets_intersects_cross_numeric() {
        // int(1) and double(1.0) intersect under CEL equality.
        let left = [Value::Int(1)];
        let right = [Value::Double(1.0)];
        assert!(sets_intersects(&left, &right));
    }
}
