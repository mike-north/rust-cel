//! String method builtins: `indexOf`, `lastIndexOf`, `charAt`, `replace`,
//! `split`, and `substring`.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated string
//! receivers and argument [`Value`]s.

use crate::{ErrorSet, Result, Value};

use super::memory::MemoryMeter;
use super::{
    char_at_scalar_index, expect_int_arg, expect_string_arg, validate_string_receiver_args,
};

pub(crate) fn eval_string_index_of(target: &str, needle: &str, start: i64) -> Result<Value> {
    let (start, start_byte) = resolve_string_index(target, start)?;
    // UTF-8 is self-synchronizing, so a byte-level match of one string in
    // another always starts on a scalar boundary.
    Ok(Value::Int(match target[start_byte..].find(needle) {
        Some(offset) => {
            let skipped = &target[start_byte..start_byte + offset];
            (start + skipped.chars().count()) as i64
        }
        None => -1,
    }))
}

pub(crate) fn eval_string_last_index_of(
    target: &str,
    needle: &str,
    start: Option<i64>,
) -> Result<Value> {
    let start_byte = match start {
        Some(start) => resolve_string_index(target, start)?.1,
        None => target.len(),
    };
    // `start` bounds where a match may begin, so the searched text extends one
    // needle past it. If that lands inside a scalar no match can begin at
    // `start` itself, and rounding down only excludes that position.
    let mut end = start_byte.saturating_add(needle.len()).min(target.len());
    while !target.is_char_boundary(end) {
        end -= 1;
    }
    Ok(Value::Int(match target[..end].rfind(needle) {
        Some(offset) => target[..offset].chars().count() as i64,
        None => -1,
    }))
}

pub(crate) fn eval_string_char_at(target: &str, index: i64) -> Result<Value> {
    if index < 0 {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    }
    // CEL string extension indices count Unicode scalar values. A single
    // `char_indices` walk both validates the index and locates the scalar's
    // byte span: an index equal to the string length is a successful
    // empty-string result, anything beyond it is an out-of-range error.
    //
    // Convert with `try_from` rather than `as`: on a 32-bit target an i64 index
    // larger than `usize::MAX` would truncate and could alias a valid in-range
    // index, silently returning the wrong scalar instead of erroring. Any index
    // that does not fit a `usize` is necessarily out of range.
    let Ok(index) = usize::try_from(index) else {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    };
    if let Some(scalar) = char_at_scalar_index(target, index) {
        return Ok(Value::from(scalar.to_owned()));
    }
    // The index is past the last scalar; it is only valid when it equals the
    // scalar count exactly (returning the empty string), otherwise out of range.
    let char_count = target.chars().count();
    if index == char_count {
        Ok(Value::from(String::new()))
    } else {
        Err(ErrorSet::eval(format!("index out of range: {index}")))
    }
}

pub(crate) fn eval_string_replace(
    target: &str,
    args: &[Value],
    memory: &MemoryMeter,
) -> Result<Value> {
    validate_string_receiver_args("replace", args)?;
    let pattern = expect_string_arg(&args[0]);
    let replacement = expect_string_arg(&args[1]);
    // A negative or absent count replaces every occurrence.
    let limit = args
        .get(2)
        .map(expect_int_arg)
        .and_then(|count| usize::try_from(count).ok())
        .unwrap_or(usize::MAX);
    let matches = target.matches(pattern).take(limit).count();
    memory.charge_buffer(
        (target.len() - matches * pattern.len())
            .saturating_add(matches.saturating_mul(replacement.len())),
    )?;
    Ok(Value::from(target.replacen(pattern, replacement, limit)))
}

pub(crate) fn eval_string_split(
    target: &str,
    args: &[Value],
    memory: &MemoryMeter,
) -> Result<Value> {
    validate_string_receiver_args("split", args)?;
    let separator = expect_string_arg(&args[0]);
    let limit = args.get(1).map(expect_int_arg).unwrap_or(-1);
    // A negative limit splits at every separator.
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut parts = Vec::new();
    for part in target.splitn(limit, separator) {
        memory.charge_buffer(part.len())?;
        memory.charge_slots(1)?;
        parts.push(Value::from(part));
    }
    Ok(Value::List(parts.into()))
}

pub(crate) fn eval_string_substring(
    target: &str,
    start: i64,
    end: Option<i64>,
    memory: &MemoryMeter,
) -> Result<Value> {
    // Negative indices are out of range regardless of length, so reject them
    // before any traversal. The original validated `start` first, then `end`,
    // so preserve that order for byte-identical error messages.
    if start < 0 {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    }
    if let Some(end) = end {
        if end < 0 {
            return Err(ErrorSet::eval(format!("index out of range: {end}")));
        }
    }

    // A single `char_indices` walk resolves the byte offsets for both the start
    // and end scalar boundaries and yields the total scalar count, replacing the
    // previous count-plus-two-rescans pattern. `start` and `end` index scalar
    // values and are valid in `[0, char_count]` (an index equal to the count
    // maps to the end of the string).
    //
    // Convert with `try_from` rather than `as`: on a 32-bit target an i64 index
    // larger than `usize::MAX` would truncate and could alias a valid in-range
    // index. Any index that does not fit a `usize` is out of range; report it
    // with the same message the past-the-end path produces.
    let Ok(start) = usize::try_from(start) else {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    };
    let end = match end {
        Some(end) => Some(
            usize::try_from(end)
                .map_err(|_| ErrorSet::eval(format!("index out of range: {end}")))?,
        ),
        None => None,
    };
    let mut char_count = 0usize;
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    for (byte_index, _) in target.char_indices() {
        if char_count == start {
            start_byte = Some(byte_index);
        }
        if Some(char_count) == end {
            end_byte = Some(byte_index);
        }
        char_count += 1;
    }
    // The boundary at `char_count` (one past the last scalar) maps to the end of
    // the string; `char_indices` never yields it, so fill it in explicitly.
    if start == char_count {
        start_byte = Some(target.len());
    }
    let end_index = end.unwrap_or(char_count);
    if end_index == char_count {
        end_byte = Some(target.len());
    }

    let Some(start_byte) = start_byte else {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    };
    let Some(end_byte) = end_byte else {
        return Err(ErrorSet::eval(format!("index out of range: {end_index}")));
    };
    if end_index < start {
        return Err(ErrorSet::eval(format!(
            "invalid substring range. start: {start}, end: {end_index}"
        )));
    }
    memory.charge_buffer(end_byte - start_byte)?;
    Ok(Value::from(target[start_byte..end_byte].to_owned()))
}

/// Resolves a scalar index, which may equal the scalar count, to itself and its
/// byte offset in `target`.
fn resolve_string_index(target: &str, index: i64) -> Result<(usize, usize)> {
    let out_of_range = || ErrorSet::eval(format!("index out of range: {index}"));
    let position = usize::try_from(index).map_err(|_| out_of_range())?;
    target
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(target.len()))
        .nth(position)
        .map(|byte| (position, byte))
        .ok_or_else(out_of_range)
}
