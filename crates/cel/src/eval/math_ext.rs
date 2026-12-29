//! `math` extension leaf builtins: absolute value, sign, square root, the
//! double-valued unary/predicate helpers, bitwise complement, shift kernels,
//! and numeric extremum selection.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use crate::value::numeric_ordering;
use crate::{ErrorSet, Result, Value};

use super::memory::brief;
use super::no_overload;

pub(crate) fn eval_math_abs(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => value
            .checked_abs()
            .map(Value::Int)
            .ok_or_else(|| ErrorSet::eval("integer overflow during abs")),
        Value::Uint(value) => Ok(Value::Uint(value)),
        Value::Double(value) => Ok(Value::Double(value.abs())),
        other => Err(no_overload(format!(
            "math.abs cannot accept {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_math_sign(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(value.signum())),
        Value::Uint(0) => Ok(Value::Uint(0)),
        Value::Uint(_) => Ok(Value::Uint(1)),
        // Reference CEL math extensions preserve NaN through sign() so callers
        // can detect it with math.isNaN(math.sign(...)).
        Value::Double(value) if value.is_nan() => Ok(Value::Double(f64::NAN)),
        Value::Double(value) if value > 0.0 => Ok(Value::Double(1.0)),
        Value::Double(value) if value < 0.0 => Ok(Value::Double(-1.0)),
        Value::Double(_) => Ok(Value::Double(0.0)),
        other => Err(no_overload(format!(
            "math.sign cannot accept {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_math_sqrt(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Double((value as f64).sqrt())),
        Value::Uint(value) => Ok(Value::Double((value as f64).sqrt())),
        Value::Double(value) => Ok(Value::Double(value.sqrt())),
        other => Err(no_overload(format!(
            "math.sqrt cannot accept {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_math_double_unary(
    name: &str,
    value: Value,
    function: impl FnOnce(f64) -> f64,
) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Double(function(value))),
        other => Err(no_overload(format!(
            "math.{name} cannot accept {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_math_double_predicate(
    name: &str,
    value: Value,
    predicate: impl FnOnce(f64) -> bool,
) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Bool(predicate(value))),
        other => Err(no_overload(format!(
            "math.{name} cannot accept {other:?}",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_math_bit_not(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(!value)),
        Value::Uint(value) => Ok(Value::Uint(!value)),
        other => Err(no_overload(format!(
            "math.bitNot requires int or uint, got {other:?}",
            other = brief(&other)
        ))),
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ShiftDirection {
    Left,
    Right,
}

pub(crate) fn apply_i64_shift(value: i64, offset: u32, direction: ShiftDirection) -> i64 {
    if offset >= u64::BITS {
        return 0;
    }
    match direction {
        ShiftDirection::Left => value.wrapping_shl(offset),
        // CEL's math bit extension uses logical right shift even for signed
        // integers, so reinterpret the bits as u64 before shifting.
        ShiftDirection::Right => ((value as u64) >> offset) as i64,
    }
}

pub(crate) fn apply_u64_shift(value: u64, offset: u32, direction: ShiftDirection) -> u64 {
    if offset >= u64::BITS {
        return 0;
    }
    match direction {
        ShiftDirection::Left => value.wrapping_shl(offset),
        ShiftDirection::Right => value >> offset,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Extremum {
    Greatest,
    Least,
}

pub(crate) fn flatten_extremum_args(name: &str, values: Vec<Value>) -> Result<Vec<Value>> {
    match values.as_slice() {
        [Value::List(values)] => Ok(values.to_vec()),
        [] => Err(ErrorSet::eval(format!(
            "{name} expects at least one argument"
        ))),
        _ => Ok(values),
    }
}

pub(crate) fn select_extremum(name: &str, values: Vec<Value>, extremum: Extremum) -> Result<Value> {
    let mut values = values.into_iter();
    let Some(mut selected) = values.next() else {
        return Err(ErrorSet::eval(format!("{name} expects at least one value")));
    };
    ensure_numeric_extremum_arg(name, &selected)?;
    for candidate in values {
        ensure_numeric_extremum_arg(name, &candidate)?;
        // least/greatest compare across CEL numeric domains but return the
        // original selected operand so the result type follows the chosen
        // argument rather than the comparison's widened representation.
        let ordering = numeric_ordering_or_same_type(&candidate, &selected).ok_or_else(|| {
            no_overload(format!(
                "{name} cannot compare {candidate:?} with {selected:?}",
                candidate = brief(&candidate),
                selected = brief(&selected)
            ))
        })?;
        let replace = match extremum {
            Extremum::Greatest => ordering.is_gt(),
            Extremum::Least => ordering.is_lt(),
        };
        if replace {
            selected = candidate;
        }
    }
    Ok(selected)
}

fn ensure_numeric_extremum_arg(name: &str, value: &Value) -> Result<()> {
    if matches!(value, Value::Int(_) | Value::Uint(_) | Value::Double(_)) {
        Ok(())
    } else {
        Err(no_overload(format!(
            "{name} requires numeric values, got {value:?}",
            value = brief(&value)
        )))
    }
}

fn numeric_ordering_or_same_type(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => Some(left.cmp(right)),
        (Value::Uint(left), Value::Uint(right)) => Some(left.cmp(right)),
        (Value::Double(left), Value::Double(right)) => left.partial_cmp(right),
        _ => numeric_ordering(left, right),
    }
}
