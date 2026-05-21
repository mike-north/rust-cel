//! Native evaluator for the current CEL expression slice.
//!
//! This module owns runtime dispatch while preserving the public `Program::eval`
//! boundary in `lib.rs`. Keeping it separate keeps CEL value/error outcome
//! rules local to evaluation code as the language surface grows.

use std::collections::BTreeMap;

use crate::ast::{BinaryOp, Expr, UnaryOp};
use crate::value::{numeric_ordering, values_equal};
use crate::{ErrorSet, Result, Value};

/// Variable bindings supplied at evaluation time.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Activation {
    values: BTreeMap<String, Value>,
}

impl Activation {
    /// Creates an empty activation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a variable binding.
    pub fn insert(&mut self, name: impl Into<String>, value: Value) {
        self.values.insert(name.into(), value);
    }

    /// Returns a variable binding by name.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(name)
    }
}

#[derive(Debug, Clone)]
enum EvalOutcome {
    /// A concrete CEL value produced by evaluation.
    Value(Value),
    /// A CEL evaluation error that may still be inspected by enclosing
    /// operators before becoming the public `Program::eval` error result.
    Error(ErrorSet),
}

impl EvalOutcome {
    fn from_result(result: Result<Value>) -> Self {
        match result {
            Ok(value) => Self::Value(value),
            Err(error) => Self::Error(error),
        }
    }

    fn into_result(self) -> Result<Value> {
        match self {
            Self::Value(value) => Ok(value),
            Self::Error(error) => Err(error),
        }
    }
}

pub(crate) fn eval_expr(expr: &Expr, activation: &Activation) -> Result<Value> {
    eval_outcome(expr, activation).into_result()
}

fn eval_outcome(expr: &Expr, activation: &Activation) -> EvalOutcome {
    match expr {
        Expr::Literal(value) => EvalOutcome::Value(value.clone()),
        Expr::Ident(name) => activation
            .get(name)
            .cloned()
            .map(EvalOutcome::Value)
            .unwrap_or_else(|| {
                EvalOutcome::Error(ErrorSet::eval(format!(
                    "undeclared reference to '{name}' (in container '')"
                )))
            }),
        Expr::List(values) => eval_list(values, activation),
        Expr::Map(entries) => eval_map(entries, activation).into(),
        Expr::Unary { op, expr } => eval_value(expr, activation)
            .and_then(|value| eval_unary(*op, value))
            .into(),
        Expr::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => eval_logical_and(left, right, activation),
        Expr::Binary {
            op: BinaryOp::Or,
            left,
            right,
        } => eval_logical_or(left, right, activation),
        Expr::Binary { op, left, right } => eval_binary_outcome(
            *op,
            eval_outcome(left, activation),
            eval_outcome(right, activation),
        ),
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => match eval_bool_expr(condition, activation) {
            Ok(true) => eval_outcome(then_expr, activation),
            Ok(false) => eval_outcome(else_expr, activation),
            Err(error) => EvalOutcome::Error(error),
        },
        Expr::Index { target, index } => eval_value(target, activation)
            .and_then(|target| {
                eval_value(index, activation).and_then(|index| eval_index(target, index))
            })
            .into(),
        Expr::Select { target, field } => eval_value(target, activation)
            .and_then(|target| eval_select(target, field))
            .into(),
        Expr::Call { name, args } => eval_call(name, args, activation),
        Expr::ReceiverCall { target, name, args } => eval_value(target, activation)
            .and_then(|target| eval_receiver_call(target, name, args, activation))
            .into(),
    }
}

fn eval_value(expr: &Expr, activation: &Activation) -> Result<Value> {
    eval_outcome(expr, activation).into_result()
}

fn eval_list(values: &[Expr], activation: &Activation) -> EvalOutcome {
    values
        .iter()
        .map(|value| eval_value(value, activation))
        .collect::<Result<Vec<_>>>()
        .map(Value::List)
        .into()
}

impl From<Result<Value>> for EvalOutcome {
    fn from(result: Result<Value>) -> Self {
        Self::from_result(result)
    }
}

fn eval_unary(op: UnaryOp, value: Value) -> Result<Value> {
    match (op, value) {
        (UnaryOp::Not, Value::Bool(value)) => Ok(Value::Bool(!value)),
        (UnaryOp::Neg, Value::Int(value)) => value.checked_neg().map(Value::Int).ok_or_else(|| {
            ErrorSet::eval("integer overflow while negating value; return error for overflow")
        }),
        (UnaryOp::Neg, Value::Double(value)) => Ok(Value::Double(-value)),
        (UnaryOp::Not, other) => Err(no_overload(format!("cannot apply unary '!' to {other:?}"))),
        (UnaryOp::Neg, other) => Err(no_overload(format!("cannot apply unary '-' to {other:?}"))),
    }
}

fn eval_binary(op: BinaryOp, left: Value, right: Value) -> Result<Value> {
    match op {
        BinaryOp::Eq => Ok(Value::Bool(values_equal(&left, &right))),
        BinaryOp::Ne => Ok(Value::Bool(!values_equal(&left, &right))),
        BinaryOp::Lt => compare_values(left, right, |ordering| ordering.is_lt()),
        BinaryOp::Le => compare_values(left, right, |ordering| ordering.is_le()),
        BinaryOp::Gt => compare_values(left, right, |ordering| ordering.is_gt()),
        BinaryOp::Ge => compare_values(left, right, |ordering| ordering.is_ge()),
        BinaryOp::In => eval_in(left, right),
        BinaryOp::Add => eval_add(left, right),
        BinaryOp::Sub => eval_int_uint_double_op(left, right, NumericOp::Subtract),
        BinaryOp::Mul => eval_int_uint_double_op(left, right, NumericOp::Multiply),
        BinaryOp::Div => eval_div(left, right),
        BinaryOp::Rem => eval_rem(left, right),
        BinaryOp::And | BinaryOp::Or => unreachable!("logical operators short-circuit"),
    }
}

fn eval_binary_outcome(op: BinaryOp, left: EvalOutcome, right: EvalOutcome) -> EvalOutcome {
    match op {
        BinaryOp::Eq | BinaryOp::Ne => eval_equality_outcome(op, left, right),
        _ => match (left.into_result(), right.into_result()) {
            (Ok(left), Ok(right)) => eval_binary(op, left, right).into(),
            (Err(error), _) | (_, Err(error)) => EvalOutcome::Error(error),
        },
    }
}

fn eval_equality_outcome(op: BinaryOp, left: EvalOutcome, right: EvalOutcome) -> EvalOutcome {
    match (left, right) {
        (EvalOutcome::Value(left), EvalOutcome::Value(right)) => {
            eval_binary(op, left, right).into()
        }
        (EvalOutcome::Error(_), _) | (_, EvalOutcome::Error(_)) => {
            EvalOutcome::Error(no_overload("equality with error operand"))
        }
    }
}

fn eval_logical_and(left: &Expr, right: &Expr, activation: &Activation) -> EvalOutcome {
    // CEL logical operators can suppress errors from one side when the other
    // side determines the final truth value.
    match eval_bool_expr(left, activation) {
        Ok(false) => EvalOutcome::Value(Value::Bool(false)),
        Ok(true) => eval_bool_expr(right, activation).map(Value::Bool).into(),
        Err(left_error) => match eval_bool_expr(right, activation) {
            Ok(false) => EvalOutcome::Value(Value::Bool(false)),
            _ => EvalOutcome::Error(left_error),
        },
    }
}

fn eval_logical_or(left: &Expr, right: &Expr, activation: &Activation) -> EvalOutcome {
    // Mirror CEL's commutative short-circuit behavior for errors: `err || true`
    // is true, while `err || false` preserves the error.
    match eval_bool_expr(left, activation) {
        Ok(true) => EvalOutcome::Value(Value::Bool(true)),
        Ok(false) => eval_bool_expr(right, activation).map(Value::Bool).into(),
        Err(left_error) => match eval_bool_expr(right, activation) {
            Ok(true) => EvalOutcome::Value(Value::Bool(true)),
            _ => EvalOutcome::Error(left_error),
        },
    }
}

fn eval_bool_expr(expr: &Expr, activation: &Activation) -> Result<bool> {
    eval_bool_value(eval_value(expr, activation)?)
}

fn eval_bool_value(value: Value) -> Result<bool> {
    match value {
        Value::Bool(value) => Ok(value),
        other => Err(no_overload(format!("expected bool, got {other:?}"))),
    }
}

fn eval_map(entries: &[(Expr, Expr)], activation: &Activation) -> Result<Value> {
    let mut evaluated = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let key = eval_value(key, activation)?;
        if !is_supported_map_key(&key) {
            return Err(no_overload(format!("unsupported map key type for {key:?}")));
        }
        if evaluated
            .iter()
            .any(|(existing_key, _)| values_equal(existing_key, &key))
        {
            return Err(ErrorSet::eval("duplicate map key"));
        }
        evaluated.push((key, eval_value(value, activation)?));
    }
    Ok(Value::Map(evaluated))
}

fn is_supported_map_key(value: &Value) -> bool {
    matches!(
        value,
        Value::Bool(_) | Value::Int(_) | Value::Uint(_) | Value::String(_)
    )
}

fn eval_add(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (Value::String(mut left), Value::String(right)) => {
            left.push_str(&right);
            Ok(Value::String(left))
        }
        (Value::Bytes(mut left), Value::Bytes(right)) => {
            left.extend(right);
            Ok(Value::Bytes(left))
        }
        (Value::List(mut left), Value::List(right)) => {
            left.extend(right);
            Ok(Value::List(left))
        }
        (left, right) => eval_int_uint_double_op(left, right, NumericOp::Add),
    }
}

#[derive(Debug, Clone, Copy)]
enum NumericOp {
    Add,
    Subtract,
    Multiply,
}

impl NumericOp {
    fn name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Multiply => "multiply",
        }
    }

    fn apply_int(self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }

    fn apply_uint(self, left: u64, right: u64) -> Option<u64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }

    fn apply_double(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
        }
    }
}

fn eval_int_uint_double_op(left: Value, right: Value, op: NumericOp) -> Result<Value> {
    let op_name = op.name();
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => {
            op.apply_int(left, right).map(Value::Int).ok_or_else(|| {
                ErrorSet::eval(format!(
                    "integer overflow during {op_name}; return error for overflow"
                ))
            })
        }
        (Value::Uint(left), Value::Uint(right)) => {
            op.apply_uint(left, right).map(Value::Uint).ok_or_else(|| {
                ErrorSet::eval(format!(
                    "unsigned integer overflow during {op_name}; return error for overflow"
                ))
            })
        }
        (Value::Double(left), Value::Double(right)) => {
            Ok(Value::Double(op.apply_double(left, right)))
        }
        (left, right) => Err(no_overload(format!(
            "no overload for {op_name} on {left:?} and {right:?}"
        ))),
    }
}

fn eval_div(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (Value::Int(_), Value::Int(0)) => Err(ErrorSet::eval("divide by zero; division by zero")),
        (Value::Int(i64::MIN), Value::Int(-1)) => Err(ErrorSet::eval(
            "integer overflow during divide; return error for overflow",
        )),
        (Value::Int(left), Value::Int(right)) => Ok(Value::Int(left / right)),
        (Value::Uint(_), Value::Uint(0)) => Err(ErrorSet::eval("divide by zero; division by zero")),
        (Value::Uint(left), Value::Uint(right)) => Ok(Value::Uint(left / right)),
        (Value::Double(left), Value::Double(right)) => Ok(Value::Double(left / right)),
        (left, right) => Err(no_overload(format!(
            "no overload for divide on {left:?} and {right:?}"
        ))),
    }
}

fn eval_rem(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (Value::Int(_), Value::Int(0)) => Err(ErrorSet::eval("modulus by zero")),
        (Value::Int(left), Value::Int(right)) => {
            left.checked_rem(right).map(Value::Int).ok_or_else(|| {
                ErrorSet::eval("integer overflow during modulus; return error for overflow")
            })
        }
        (Value::Uint(_), Value::Uint(0)) => Err(ErrorSet::eval("modulus by zero")),
        (Value::Uint(left), Value::Uint(right)) => Ok(Value::Uint(left % right)),
        (left, right) => Err(no_overload(format!(
            "no overload for modulus on {left:?} and {right:?}"
        ))),
    }
}

fn compare_values(
    left: Value,
    right: Value,
    predicate: impl FnOnce(std::cmp::Ordering) -> bool,
) -> Result<Value> {
    let ordering = match (&left, &right) {
        (Value::Int(left), Value::Int(right)) => left.cmp(right),
        (Value::Uint(left), Value::Uint(right)) => left.cmp(right),
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        (Value::String(left), Value::String(right)) => left.cmp(right),
        (Value::Bytes(left), Value::Bytes(right)) => left.cmp(right),
        (Value::Double(left), Value::Double(right)) => left
            .partial_cmp(right)
            .ok_or_else(|| no_overload("cannot order NaN values"))?,
        _ => {
            let Some(ordering) = numeric_ordering(&left, &right) else {
                return Err(no_overload(format!(
                    "no overload for comparison on {left:?} and {right:?}"
                )));
            };
            ordering
        }
    };
    Ok(Value::Bool(predicate(ordering)))
}

fn eval_index(target: Value, index: Value) -> Result<Value> {
    match (target, index) {
        (Value::List(values), Value::Int(index)) if index >= 0 => values
            .get(index as usize)
            .cloned()
            .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range")),
        (Value::List(values), Value::Uint(index)) => values
            .get(index as usize)
            .cloned()
            .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range")),
        (Value::List(values), Value::Double(index))
            if index.is_finite() && index.fract() == 0.0 && index >= 0.0 =>
        {
            values
                .get(index as usize)
                .cloned()
                .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range"))
        }
        (Value::List(_), index) => Err(ErrorSet::eval(format!(
            "invalid_argument: unsupported list index {index:?}"
        ))),
        (Value::Map(entries), index) => entries
            .into_iter()
            .find_map(|(key, value)| values_equal(&key, &index).then_some(value))
            .ok_or_else(|| ErrorSet::eval("no such key")),
        (Value::String(value), Value::Int(index)) if index >= 0 => value
            .chars()
            .nth(index as usize)
            .map(|ch| Value::String(ch.to_string()))
            .ok_or_else(|| ErrorSet::eval("string index out of range")),
        (target, index) => Err(no_overload(format!(
            "no overload for index on {target:?} with {index:?}"
        ))),
    }
}

fn eval_select(target: Value, field: &str) -> Result<Value> {
    match target {
        Value::Map(entries) => entries
            .into_iter()
            .find_map(|(key, value)| {
                values_equal(&key, &Value::String(field.to_owned())).then_some(value)
            })
            .ok_or_else(|| ErrorSet::eval(format!("no such key: '{field}'"))),
        other => Err(no_overload(format!(
            "cannot select field {field:?} on {other:?}"
        ))),
    }
}

fn eval_in(needle: Value, haystack: Value) -> Result<Value> {
    let contains = match haystack {
        Value::List(values) => values.iter().any(|value| values_equal(&needle, value)),
        Value::Map(entries) => entries.iter().any(|(key, _)| values_equal(&needle, key)),
        Value::String(haystack) => match needle {
            Value::String(needle) => haystack.contains(&needle),
            other => return Err(no_overload(format!("cannot test {other:?} in string"))),
        },
        other => {
            return Err(no_overload(format!(
                "right operand of 'in' must be list, map, or string, got {other:?}"
            )))
        }
    };
    Ok(Value::Bool(contains))
}

fn eval_call(name: &str, args: &[Expr], activation: &Activation) -> EvalOutcome {
    match name {
        "dyn" => eval_exactly_one_arg_outcome(name, args, activation),
        "size" => eval_exactly_one_arg_value(name, args, activation)
            .and_then(|value| match value {
                Value::String(value) => Ok(Value::Int(value.chars().count() as i64)),
                Value::Bytes(value) => Ok(Value::Int(value.len() as i64)),
                Value::List(value) => Ok(Value::Int(value.len() as i64)),
                Value::Map(value) => Ok(Value::Int(value.len() as i64)),
                other => Err(no_overload(format!("size({other:?}) is not supported"))),
            })
            .into(),
        "int" => eval_exactly_one_arg_value(name, args, activation)
            .and_then(eval_int_conversion)
            .into(),
        "uint" => eval_exactly_one_arg_value(name, args, activation)
            .and_then(eval_uint_conversion)
            .into(),
        _ => EvalOutcome::Error(ErrorSet::eval(format!("unbound function: {name}"))),
    }
}

fn eval_receiver_call(
    target: Value,
    name: &str,
    args: &[Expr],
    activation: &Activation,
) -> Result<Value> {
    match name {
        "startsWith" | "endsWith" | "contains" => {
            let Value::String(target) = target else {
                return Err(no_overload(format!("{name} receiver must be a string")));
            };
            let Value::String(arg) = eval_exactly_one_arg_value(name, args, activation)? else {
                return Err(no_overload(format!("{name} argument must be a string")));
            };
            let value = match name {
                "startsWith" => target.starts_with(&arg),
                "endsWith" => target.ends_with(&arg),
                "contains" => target.contains(&arg),
                _ => unreachable!("receiver method matched above"),
            };
            Ok(Value::Bool(value))
        }
        _ => Err(ErrorSet::eval(format!("unbound receiver function: {name}"))),
    }
}

fn eval_exactly_one_arg_value(name: &str, args: &[Expr], activation: &Activation) -> Result<Value> {
    match args {
        [arg] => eval_value(arg, activation),
        _ => Err(ErrorSet::eval(format!(
            "{name} expects exactly one argument"
        ))),
    }
}

fn eval_exactly_one_arg_outcome(name: &str, args: &[Expr], activation: &Activation) -> EvalOutcome {
    match args {
        [arg] => eval_outcome(arg, activation),
        _ => EvalOutcome::Error(ErrorSet::eval(format!(
            "{name} expects exactly one argument"
        ))),
    }
}

fn eval_int_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(value)),
        Value::Uint(value) => i64::try_from(value)
            .map(Value::Int)
            .map_err(|_| ErrorSet::eval("uint value does not fit int")),
        Value::Double(value) if double_fits_i64(value) => Ok(Value::Int(value as i64)),
        Value::Double(_) => Err(ErrorSet::eval("double value does not fit int")),
        other => Err(no_overload(format!("cannot convert {other:?} to int"))),
    }
}

fn eval_uint_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Uint(value) => Ok(Value::Uint(value)),
        Value::Int(value) => u64::try_from(value)
            .map(Value::Uint)
            .map_err(|_| ErrorSet::eval("negative int value does not fit uint")),
        Value::Double(value) if double_fits_u64(value) => Ok(Value::Uint(value as u64)),
        Value::Double(_) => Err(ErrorSet::eval("double value does not fit uint")),
        other => Err(no_overload(format!("cannot convert {other:?} to uint"))),
    }
}

fn double_fits_i64(value: f64) -> bool {
    value.is_finite() && ((i64::MIN as f64)..9_223_372_036_854_775_808.0).contains(&value)
}

fn double_fits_u64(value: f64) -> bool {
    value.is_finite() && (0.0..18_446_744_073_709_551_616.0).contains(&value)
}

fn no_overload(message: impl Into<String>) -> ErrorSet {
    ErrorSet::eval(format!(
        "no_such_overload: no such overload: no matching overload: {}",
        message.into()
    ))
}
