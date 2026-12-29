//! Accounting for memory allocated while an expression is evaluated.
//!
//! [`MemoryMeter`] implements the budget configured with
//! [`EvalOptions::with_max_allocated_bytes`](crate::EvalOptions::with_max_allocated_bytes).
//! Builtins that build a value whose size depends on their operands charge the
//! meter *before* allocating, so an over-budget result is never materialized.
//!
//! The meter is cumulative: memory is not credited back when an intermediate
//! value is dropped. That keeps the accounting deterministic and makes the
//! budget an upper bound on what an evaluation can hold at any one time.
//! Charges approximate the size of the result; short-lived working copies made
//! while building one value are not all counted individually.

use std::cell::Cell;
use std::fmt::{self, Write as _};

use crate::{ErrorSet, Result, Value};

/// Size of one inline [`Value`], the unit of growth for aggregates.
const VALUE_BYTES: usize = std::mem::size_of::<Value>();
/// Reference counts stored ahead of every shared allocation.
const SHARED_HEADER_BYTES: usize = 2 * std::mem::size_of::<usize>();
/// Approximate lookup-index overhead of one map entry.
const MAP_INDEX_ENTRY_BYTES: usize = 64;

/// Cumulative allocation budget for one evaluation.
pub(crate) struct MemoryMeter {
    max: Option<u64>,
    used: Cell<u64>,
}

impl MemoryMeter {
    pub(crate) fn new(max: Option<u64>) -> Self {
        Self {
            max,
            used: Cell::new(0),
        }
    }

    /// Returns the bytes charged so far. Stays zero when no budget is set.
    pub(crate) fn used(&self) -> u64 {
        self.used.get()
    }

    /// Charges `bytes`, failing without recording them if the budget would be
    /// exceeded.
    pub(crate) fn charge(&self, bytes: usize) -> Result<()> {
        let Some(max) = self.max else {
            return Ok(());
        };
        let next = self
            .used
            .get()
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        if next > max {
            return Err(ErrorSet::eval(format!(
                "evaluation memory limit exceeded: attempted {next} bytes with max {max}"
            )));
        }
        self.used.set(next);
        Ok(())
    }

    /// Charges a new string or bytes value of `len` bytes.
    pub(crate) fn charge_buffer(&self, len: usize) -> Result<()> {
        self.charge(len.saturating_add(SHARED_HEADER_BYTES))
    }

    /// Charges storage for `count` scalar list elements.
    pub(crate) fn charge_slots(&self, count: usize) -> Result<()> {
        self.charge(count.saturating_mul(VALUE_BYTES))
    }

    /// Charges a copy of `values` into new list storage.
    pub(crate) fn charge_values(&self, values: &[Value]) -> Result<()> {
        if self.max.is_none() {
            return Ok(());
        }
        self.charge(
            values
                .iter()
                .map(inline_bytes)
                .fold(SHARED_HEADER_BYTES, usize::saturating_add),
        )
    }

    /// Charges a copy of `entries` into new map storage.
    pub(crate) fn charge_entries(&self, entries: &[(Value, Value)]) -> Result<()> {
        if self.max.is_none() {
            return Ok(());
        }
        self.charge(entries.iter().fold(SHARED_HEADER_BYTES, |total, entry| {
            total.saturating_add(entry_bytes(&entry.0, &entry.1))
        }))
    }

    /// Charges a copy of message `fields` into new object storage.
    pub(crate) fn charge_fields(&self, fields: &[(String, Value)]) -> Result<()> {
        if self.max.is_none() {
            return Ok(());
        }
        self.charge(
            fields
                .iter()
                .fold(SHARED_HEADER_BYTES, |total, (name, value)| {
                    total
                        .saturating_add(std::mem::size_of::<String>() + name.len())
                        .saturating_add(inline_bytes(value))
                }),
        )
    }

    /// Charges `value` as if nothing in it were shared.
    ///
    /// Clones share storage, so a value can be far larger once written out (for
    /// example when encoded to protobuf wire format) than it is in memory. The
    /// walk stops as soon as the budget is exhausted.
    pub(crate) fn charge_expanded(&self, value: &Value) -> Result<()> {
        if self.max.is_none() {
            return Ok(());
        }
        self.charge(inline_bytes(value))?;
        match value {
            Value::String(value) => self.charge(value.len()),
            Value::Bytes(value) => self.charge(value.len()),
            Value::List(values) => values
                .iter()
                .try_for_each(|value| self.charge_expanded(value)),
            Value::Map(entries) => entries.iter().try_for_each(|(key, value)| {
                self.charge_expanded(key)?;
                self.charge_expanded(value)
            }),
            Value::Object { fields, .. } => fields
                .iter()
                .try_for_each(|(_, value)| self.charge_expanded(value)),
            Value::Optional(Some(value)) => self.charge_expanded(value),
            _ => Ok(()),
        }
    }
}

/// Bytes a clone of `value` owns outright, excluding reference-counted storage
/// it shares with the original.
fn inline_bytes(value: &Value) -> usize {
    let mut total = VALUE_BYTES;
    let mut current = value;
    loop {
        match current {
            Value::Optional(Some(inner)) => {
                total = total.saturating_add(VALUE_BYTES);
                current = inner;
            }
            Value::Type(name)
            | Value::Enum {
                type_name: name, ..
            }
            | Value::Object {
                type_name: name, ..
            } => return total.saturating_add(name.len()),
            _ => return total,
        }
    }
}

fn entry_bytes(key: &Value, value: &Value) -> usize {
    inline_bytes(key)
        .saturating_add(inline_bytes(value))
        .saturating_add(MAP_INDEX_ENTRY_BYTES)
}

/// Longest rendering of an operand embedded in an error message.
const MAX_BRIEF_BYTES: usize = 1024;

/// Wraps an operand so that its `Debug` output is cut off after
/// [`MAX_BRIEF_BYTES`], keeping diagnostics small however large the operand is.
pub(crate) fn brief<T: fmt::Debug + ?Sized>(value: &T) -> Brief<'_, T> {
    Brief(value)
}

pub(crate) struct Brief<'a, T: ?Sized>(&'a T);

impl<T: fmt::Debug + ?Sized> fmt::Debug for Brief<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buffer = BriefBuffer {
            text: String::new(),
            truncated: false,
        };
        let result = write!(buffer, "{:?}", self.0);
        f.write_str(&buffer.text)?;
        if buffer.truncated {
            // The write error only signals that the limit was reached.
            f.write_str("...")
        } else {
            result
        }
    }
}

struct BriefBuffer {
    text: String,
    truncated: bool,
}

impl fmt::Write for BriefBuffer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut end = MAX_BRIEF_BYTES - self.text.len();
        if text.len() <= end {
            self.text.push_str(text);
            return Ok(());
        }
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&text[..end]);
        self.truncated = true;
        Err(fmt::Error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_accepts_charges_up_to_the_budget_and_no_further() {
        let meter = MemoryMeter::new(Some(10));
        meter.charge(4).unwrap();
        meter.charge(6).unwrap();
        assert_eq!(meter.used(), 10);
        assert!(meter.charge(1).is_err());
        // A rejected charge is not recorded.
        assert_eq!(meter.used(), 10);
        meter.charge(0).unwrap();
    }

    #[test]
    fn meter_does_not_overflow() {
        let meter = MemoryMeter::new(Some(u64::MAX - 1));
        meter.charge(1).unwrap();
        assert!(meter.charge(usize::MAX).is_err());
        assert!(meter.charge_slots(usize::MAX).is_err());
    }

    #[test]
    fn brief_leaves_short_operands_alone() {
        assert_eq!(
            format!("{:?}", brief(&Value::from("a\"b".to_owned()))),
            format!("{:?}", Value::from("a\"b".to_owned()))
        );
    }

    #[test]
    fn brief_truncates_on_a_character_boundary() {
        let text = format!("{:?}", brief(&"é".repeat(MAX_BRIEF_BYTES)));
        assert!(text.len() <= MAX_BRIEF_BYTES + "...".len());
        assert!(text.ends_with("é..."), "unexpected ending: {text}");
    }
}
