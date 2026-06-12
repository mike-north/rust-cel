//! String method builtins: `indexOf`, `lastIndexOf`, `charAt`, `replace`,
//! `split`, and `substring`.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated string
//! receivers and argument [`Value`]s.

use crate::{ErrorSet, Result, Value};

use super::{
    char_at_scalar_index, expect_int_arg, expect_string_arg, validate_string_receiver_args,
};

pub(crate) fn eval_string_index_of(target: &str, needle: &str, start: i64) -> Result<Value> {
    // The windowed scalar-sequence comparison (`target_chars[i..i + n]`) needs
    // random access into the target, so a single `Vec<char>` collection is
    // genuinely required; `target_chars.len()` doubles as the scalar count, so
    // there is no separate counting scan to eliminate.
    let target_chars = target.chars().collect::<Vec<_>>();
    let needle_chars = needle.chars().collect::<Vec<_>>();
    let start = validate_string_index(start, target_chars.len() as i64)?;
    if needle_chars.is_empty() {
        return Ok(Value::Int(start as i64));
    }
    let Some(last_start) = target_chars.len().checked_sub(needle_chars.len()) else {
        return Ok(Value::Int(-1));
    };
    if start > last_start {
        return Ok(Value::Int(-1));
    }
    for index in start..=last_start {
        if target_chars[index..index + needle_chars.len()] == needle_chars {
            return Ok(Value::Int(index as i64));
        }
    }
    Ok(Value::Int(-1))
}

pub(crate) fn eval_string_last_index_of(
    target: &str,
    needle: &str,
    start: Option<i64>,
) -> Result<Value> {
    // The windowed scalar-sequence search needs random access into the target,
    // so a single `Vec<char>` collection is genuinely required here. Collecting
    // it also yields the scalar count, so the default start index is derived
    // from it rather than re-scanning the target in the dispatcher.
    let target_chars = target.chars().collect::<Vec<_>>();
    let needle_chars = needle.chars().collect::<Vec<_>>();
    let start = start.unwrap_or(target_chars.len() as i64);
    let start = validate_string_index(start, target_chars.len() as i64)?;
    if needle_chars.is_empty() {
        return Ok(Value::Int(start as i64));
    }
    let Some(last_start) = target_chars.len().checked_sub(needle_chars.len()) else {
        return Ok(Value::Int(-1));
    };
    for index in (0..=start.min(last_start)).rev() {
        if target_chars[index..index + needle_chars.len()] == needle_chars {
            return Ok(Value::Int(index as i64));
        }
    }
    Ok(Value::Int(-1))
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
        return Ok(Value::String(scalar.to_owned()));
    }
    // The index is past the last scalar; it is only valid when it equals the
    // scalar count exactly (returning the empty string), otherwise out of range.
    let char_count = target.chars().count();
    if index == char_count {
        Ok(Value::String(String::new()))
    } else {
        Err(ErrorSet::eval(format!("index out of range: {index}")))
    }
}

pub(crate) fn eval_string_replace(target: &str, args: &[Value]) -> Result<Value> {
    validate_string_receiver_args("replace", args)?;
    let pattern = expect_string_arg(&args[0]);
    let replacement = expect_string_arg(&args[1]);
    let value = match args.get(2).map(expect_int_arg) {
        Some(count) if count < 0 => target.replace(pattern, replacement),
        Some(count) => target.replacen(pattern, replacement, count as usize),
        None => target.replace(pattern, replacement),
    };
    Ok(Value::String(value))
}

pub(crate) fn eval_string_split(target: &str, args: &[Value]) -> Result<Value> {
    validate_string_receiver_args("split", args)?;
    let separator = expect_string_arg(&args[0]);
    let limit = args.get(1).map(expect_int_arg).unwrap_or(-1);
    let parts = if limit == 0 {
        Vec::new()
    } else if limit < 0 {
        target.split(separator).collect::<Vec<_>>()
    } else {
        target.splitn(limit as usize, separator).collect::<Vec<_>>()
    };
    Ok(Value::List(
        parts
            .into_iter()
            .map(|part| Value::String(part.to_owned()))
            .collect(),
    ))
}

pub(crate) fn eval_string_substring(target: &str, start: i64, end: Option<i64>) -> Result<Value> {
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
    Ok(Value::String(target[start_byte..end_byte].to_owned()))
}

fn validate_string_index(index: i64, char_count: i64) -> Result<usize> {
    if index < 0 || index > char_count {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    }
    Ok(index as usize)
}
