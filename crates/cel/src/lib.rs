//! Public API surface for the Rust CEL implementation.
//!
//! The implementation is intentionally skeletal in the first conformance
//! infrastructure slice. The stable shapes below let conformance tooling and
//! downstream experiments compile while parser, checker, and evaluator behavior
//! is added behind tests.

use std::collections::BTreeMap;

/// Result alias used by the CEL API.
pub type Result<T> = std::result::Result<T, ErrorSet>;

/// Stable categories for CEL diagnostics.
pub type ErrorKind = CelErrorKind;

/// A collection of CEL diagnostics or execution errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorSet {
    errors: Vec<CelError>,
}

impl ErrorSet {
    /// Creates an error set from a single unsupported-operation diagnostic.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Unsupported, message)],
        }
    }

    /// Creates an error set from a single parse diagnostic.
    pub fn parse(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Parse, message)],
        }
    }

    /// Creates an error set from a single evaluation diagnostic.
    pub fn eval(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Eval, message)],
        }
    }

    /// Returns the contained diagnostics.
    pub fn errors(&self) -> &[CelError] {
        &self.errors
    }

    /// Returns true when the set contains no diagnostics.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
}

/// A single CEL diagnostic or execution error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CelError {
    kind: CelErrorKind,
    message: String,
}

impl CelError {
    /// Builds a diagnostic with a stable category and human-readable message.
    pub fn new(kind: CelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Returns the diagnostic category.
    pub fn kind(&self) -> CelErrorKind {
        self.kind
    }

    /// Returns the diagnostic message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Stable categories for CEL diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CelErrorKind {
    /// The requested behavior is part of the planned CEL port but is not built
    /// in the current implementation slice.
    Unsupported,
    /// Source text could not be parsed into a CEL AST.
    Parse,
    /// A parsed CEL AST failed static checking.
    Check,
    /// Evaluation failed before producing a CEL value, error value, or unknown.
    Eval,
}

/// Builder for CEL environments.
#[derive(Debug, Default, Clone)]
pub struct EnvBuilder {
    variables: BTreeMap<String, Type>,
}

impl EnvBuilder {
    /// Creates a new builder with the standard CEL environment selected.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a variable declaration to the environment under construction.
    pub fn with_variable(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.variables.insert(name.into(), ty);
        self
    }

    /// Finishes the environment configuration.
    pub fn build(self) -> Env {
        Env {
            variables: self.variables,
        }
    }
}

/// CEL parsing, checking, and program-construction context.
#[derive(Debug, Clone)]
pub struct Env {
    variables: BTreeMap<String, Type>,
}

impl Env {
    /// Starts building an environment.
    pub fn builder() -> EnvBuilder {
        EnvBuilder::new()
    }

    /// Parses CEL source text into an AST.
    pub fn parse(&self, source: impl Into<String>) -> Result<ParsedAst> {
        let _ = &self.variables;
        let source = source.into();
        let expr = Parser::new(&source).parse()?;
        Ok(ParsedAst { source, expr })
    }

    /// Applies static checking to a parsed AST.
    pub fn check(&self, ast: ParsedAst) -> Result<CheckedAst> {
        let _ = &self.variables;
        // The checker slice will replace this placeholder with real CEL type
        // inference. For now, parsed expressions are executable with `dyn`.
        Ok(CheckedAst {
            parsed: ast,
            output_type: Type::Dyn,
        })
    }

    /// Parses and checks source text, returning a program ready for evaluation.
    pub fn compile(&self, source: impl Into<String>) -> Result<Program> {
        let parsed = self.parse(source)?;
        let checked = self.check(parsed)?;
        Ok(Program { ast: checked })
    }
}

impl Default for Env {
    fn default() -> Self {
        EnvBuilder::new().build()
    }
}

/// Parsed CEL AST placeholder.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAst {
    source: String,
    expr: Expr,
}

impl ParsedAst {
    /// Returns the source text that produced this parsed AST.
    pub fn source(&self) -> &str {
        &self.source
    }
}

/// Checked CEL AST placeholder.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedAst {
    parsed: ParsedAst,
    output_type: Type,
}

impl CheckedAst {
    /// Returns the deduced type of the checked expression.
    pub fn output_type(&self) -> &Type {
        &self.output_type
    }

    /// Returns the parsed AST that was checked.
    pub fn parsed(&self) -> &ParsedAst {
        &self.parsed
    }
}

/// Executable CEL program.
#[derive(Debug, Clone)]
pub struct Program {
    ast: CheckedAst,
}

impl Program {
    /// Evaluates the program with the supplied activation.
    pub fn eval(&self, activation: &Activation) -> Result<Value> {
        eval_expr(&self.ast.parsed.expr, activation)
    }
}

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

/// CEL type model used by the public API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    /// CEL dynamic type.
    Dyn,
    /// CEL boolean type.
    Bool,
    /// CEL signed integer type.
    Int,
    /// CEL unsigned integer type.
    Uint,
    /// CEL double-precision floating-point type.
    Double,
    /// CEL string type.
    String,
    /// CEL bytes type.
    Bytes,
    /// CEL list type.
    List(Box<Type>),
    /// CEL map type.
    Map(Box<Type>, Box<Type>),
    /// CEL null type.
    Null,
}

/// CEL runtime value model.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// CEL null value.
    Null,
    /// CEL boolean value.
    Bool(bool),
    /// CEL signed integer value.
    Int(i64),
    /// CEL unsigned integer value.
    Uint(u64),
    /// CEL double-precision floating-point value.
    Double(f64),
    /// CEL string value.
    String(String),
    /// CEL bytes value.
    Bytes(Vec<u8>),
    /// CEL list value.
    List(Vec<Value>),
    /// CEL map value, preserving insertion order until equality semantics are
    /// implemented by the evaluator.
    Map(Vec<(Value, Value)>),
}

/// Expression ids that evaluated to unknown.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnknownSet {
    expr_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Literal(Value),
    Ident(String),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Conditional {
        condition: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    Select {
        target: Box<Expr>,
        field: String,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
    ReceiverCall {
        target: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

fn eval_expr(expr: &Expr, activation: &Activation) -> Result<Value> {
    match expr {
        Expr::Literal(value) => Ok(value.clone()),
        Expr::Ident(name) => activation.get(name).cloned().ok_or_else(|| {
            ErrorSet::eval(format!(
                "undeclared reference to '{name}' (in container '')"
            ))
        }),
        Expr::List(values) => values
            .iter()
            .map(|value| eval_expr(value, activation))
            .collect::<Result<Vec<_>>>()
            .map(Value::List),
        Expr::Map(entries) => eval_map(entries, activation),
        Expr::Unary { op, expr } => eval_unary(*op, eval_expr(expr, activation)?),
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
        Expr::Binary { op, left, right } => {
            let left = eval_expr(left, activation)?;
            let right = eval_expr(right, activation)?;
            eval_binary(*op, left, right)
        }
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            if eval_bool_value(eval_expr(condition, activation)?)? {
                eval_expr(then_expr, activation)
            } else {
                eval_expr(else_expr, activation)
            }
        }
        Expr::Index { target, index } => eval_index(
            eval_expr(target, activation)?,
            eval_expr(index, activation)?,
        ),
        Expr::Select { target, field } => eval_select(eval_expr(target, activation)?, field),
        Expr::Call { name, args } => eval_call(name, args, activation),
        Expr::ReceiverCall { target, name, args } => {
            eval_receiver_call(eval_expr(target, activation)?, name, args, activation)
        }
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

fn eval_logical_and(left: &Expr, right: &Expr, activation: &Activation) -> Result<Value> {
    // CEL logical operators can suppress errors from one side when the other
    // side determines the final truth value.
    match eval_bool_expr(left, activation) {
        Ok(false) => Ok(Value::Bool(false)),
        Ok(true) => eval_bool_expr(right, activation).map(Value::Bool),
        Err(left_error) => match eval_bool_expr(right, activation) {
            Ok(false) => Ok(Value::Bool(false)),
            _ => Err(left_error),
        },
    }
}

fn eval_logical_or(left: &Expr, right: &Expr, activation: &Activation) -> Result<Value> {
    // Mirror CEL's commutative short-circuit behavior for errors: `err || true`
    // is true, while `err || false` preserves the error.
    match eval_bool_expr(left, activation) {
        Ok(true) => Ok(Value::Bool(true)),
        Ok(false) => eval_bool_expr(right, activation).map(Value::Bool),
        Err(left_error) => match eval_bool_expr(right, activation) {
            Ok(true) => Ok(Value::Bool(true)),
            _ => Err(left_error),
        },
    }
}

fn eval_bool_expr(expr: &Expr, activation: &Activation) -> Result<bool> {
    eval_bool_value(eval_expr(expr, activation)?)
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
        let key = eval_expr(key, activation)?;
        if !is_supported_map_key(&key) {
            return Err(no_overload(format!("unsupported map key type for {key:?}")));
        }
        if evaluated
            .iter()
            .any(|(existing_key, _)| values_equal(existing_key, &key))
        {
            return Err(ErrorSet::eval("duplicate map key"));
        }
        evaluated.push((key, eval_expr(value, activation)?));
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

fn eval_call(name: &str, args: &[Expr], activation: &Activation) -> Result<Value> {
    match name {
        "dyn" => eval_exactly_one_arg(name, args, activation),
        "size" => match eval_exactly_one_arg(name, args, activation)? {
            Value::String(value) => Ok(Value::Int(value.chars().count() as i64)),
            Value::Bytes(value) => Ok(Value::Int(value.len() as i64)),
            Value::List(value) => Ok(Value::Int(value.len() as i64)),
            Value::Map(value) => Ok(Value::Int(value.len() as i64)),
            other => Err(no_overload(format!("size({other:?}) is not supported"))),
        },
        "int" => eval_int_conversion(eval_exactly_one_arg(name, args, activation)?),
        "uint" => eval_uint_conversion(eval_exactly_one_arg(name, args, activation)?),
        _ => Err(ErrorSet::eval(format!("unbound function: {name}"))),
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
            let Value::String(arg) = eval_exactly_one_arg(name, args, activation)? else {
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

fn eval_exactly_one_arg(name: &str, args: &[Expr], activation: &Activation) -> Result<Value> {
    match args {
        [arg] => eval_expr(arg, activation),
        _ => Err(ErrorSet::eval(format!(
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

fn values_equal(left: &Value, right: &Value) -> bool {
    // Conformance equality is recursive, treats map entry order as irrelevant,
    // and allows dynamic numeric comparisons across int/uint/double values.
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Int(left), Value::Int(right)) => left == right,
        (Value::Uint(left), Value::Uint(right)) => left == right,
        (Value::Double(left), Value::Double(right)) => {
            left == right && !left.is_nan() && !right.is_nan()
        }
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Bytes(left), Value::Bytes(right)) => left == right,
        (Value::List(left), Value::List(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| values_equal(left, right))
        }
        (Value::Map(left), Value::Map(right)) => maps_equal(left, right),
        _ => numeric_equal(left, right).unwrap_or(false),
    }
}

fn maps_equal(left: &[(Value, Value)], right: &[(Value, Value)]) -> bool {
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

fn numeric_equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) | (Value::Uint(right), Value::Int(left)) => {
            u64::try_from(*left).ok().map(|left| left == *right)
        }
        (Value::Int(left), Value::Double(right)) | (Value::Double(right), Value::Int(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        (Value::Uint(left), Value::Double(right)) | (Value::Double(right), Value::Uint(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        _ => None,
    }
}

fn numeric_ordering(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) => Some(if *left < 0 {
            std::cmp::Ordering::Less
        } else {
            u64::try_from(*left)
                .expect("non-negative i64 fits u64")
                .cmp(right)
        }),
        (Value::Uint(left), Value::Int(right)) => Some(if *right < 0 {
            std::cmp::Ordering::Greater
        } else {
            left.cmp(&u64::try_from(*right).expect("non-negative i64 fits u64"))
        }),
        (Value::Int(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Int(right)) => left.partial_cmp(&(*right as f64)),
        (Value::Uint(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Uint(right)) => left.partial_cmp(&(*right as f64)),
        _ => None,
    }
}

fn no_overload(message: impl Into<String>) -> ErrorSet {
    ErrorSet::eval(format!(
        "no_such_overload: no such overload: no matching overload: {}",
        message.into()
    ))
}

struct Parser<'a> {
    source: &'a str,
    cursor: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self { source, cursor: 0 }
    }

    fn parse(mut self) -> Result<Expr> {
        let expr = self.parse_expr()?;
        self.skip_ws();
        if self.is_eof() {
            Ok(expr)
        } else {
            Err(ErrorSet::parse(format!(
                "unexpected input at byte {}",
                self.cursor
            )))
        }
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_conditional()
    }

    fn parse_conditional(&mut self) -> Result<Expr> {
        let condition = self.parse_or()?;
        self.skip_ws();
        if !self.consume_char('?') {
            return Ok(condition);
        }
        let then_expr = self.parse_expr()?;
        self.skip_ws();
        self.expect_char(':')?;
        let else_expr = self.parse_expr()?;
        Ok(Expr::Conditional {
            condition: Box::new(condition),
            then_expr: Box::new(then_expr),
            else_expr: Box::new(else_expr),
        })
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_and()?;
        while self.consume_operator("||") {
            expr = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(expr),
                right: Box::new(self.parse_and()?),
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_equality()?;
        while self.consume_operator("&&") {
            expr = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(expr),
                right: Box::new(self.parse_equality()?),
            };
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut expr = self.parse_relation()?;
        loop {
            let op = if self.consume_operator("==") {
                BinaryOp::Eq
            } else if self.consume_operator("!=") {
                BinaryOp::Ne
            } else {
                break;
            };
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_relation()?),
            };
        }
        Ok(expr)
    }

    fn parse_relation(&mut self) -> Result<Expr> {
        let mut expr = self.parse_add()?;
        loop {
            let op = if self.consume_operator("<=") {
                BinaryOp::Le
            } else if self.consume_operator(">=") {
                BinaryOp::Ge
            } else if self.consume_operator("<") {
                BinaryOp::Lt
            } else if self.consume_operator(">") {
                BinaryOp::Gt
            } else if self.consume_keyword_operator("in") {
                BinaryOp::In
            } else {
                break;
            };
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_add()?),
            };
        }
        Ok(expr)
    }

    fn parse_add(&mut self) -> Result<Expr> {
        let mut expr = self.parse_mul()?;
        loop {
            let op = if self.consume_operator("+") {
                BinaryOp::Add
            } else if self.consume_operator("-") {
                BinaryOp::Sub
            } else {
                break;
            };
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_mul()?),
            };
        }
        Ok(expr)
    }

    fn parse_mul(&mut self) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        loop {
            let op = if self.consume_operator("*") {
                BinaryOp::Mul
            } else if self.consume_operator("/") {
                BinaryOp::Div
            } else if self.consume_operator("%") {
                BinaryOp::Rem
            } else {
                break;
            };
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_unary()?),
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        self.skip_ws();
        if self.consume_char('-') {
            self.skip_ws();
            if self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                return self.parse_number(true);
            }
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(self.parse_unary()?),
            });
        }
        if self.consume_char('!') {
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(self.parse_unary()?),
            });
        }
        self.parse_member()
    }

    fn parse_member(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            self.skip_ws();
            if self.consume_char('[') {
                let index = self.parse_expr()?;
                self.skip_ws();
                self.expect_char(']')?;
                expr = Expr::Index {
                    target: Box::new(expr),
                    index: Box::new(index),
                };
                continue;
            }
            if self.consume_char('(') {
                let Expr::Ident(name) = expr else {
                    return Err(ErrorSet::parse("only identifier calls are supported"));
                };
                let args = self.parse_call_args()?;
                expr = Expr::Call { name, args };
                continue;
            }
            if self.consume_char('.') {
                let field = self.parse_raw_ident()?;
                if self.consume_char('(') {
                    let args = self.parse_call_args()?;
                    expr = Expr::ReceiverCall {
                        target: Box::new(expr),
                        name: field,
                        args,
                    };
                } else {
                    expr = Expr::Select {
                        target: Box::new(expr),
                        field,
                    };
                }
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        self.skip_ws();
        if let Some((bytes, raw, prefix_len)) = self.string_literal_prefix() {
            self.cursor += prefix_len;
            return self.parse_string_or_bytes(bytes, raw);
        }
        match self.peek() {
            Some('[') => self.parse_list(),
            Some('{') => self.parse_map(),
            Some('(') => self.parse_parenthesized(),
            Some(ch) if ch.is_ascii_digit() => self.parse_number(false),
            Some('.') if self.peek_n(1).is_some_and(|ch| ch.is_ascii_digit()) => {
                self.parse_number(false)
            }
            Some(ch) if is_ident_start(ch) => self.parse_ident_or_reserved(),
            Some(ch) => Err(ErrorSet::parse(format!("unexpected character {ch:?}"))),
            None => Err(ErrorSet::parse("expected expression")),
        }
    }

    fn parse_parenthesized(&mut self) -> Result<Expr> {
        self.expect_char('(')?;
        let expr = self.parse_expr()?;
        self.skip_ws();
        self.expect_char(')')?;
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char(')') {
                break;
            }
            args.push(self.parse_expr()?);
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char(')')?;
            break;
        }
        Ok(args)
    }

    fn parse_list(&mut self) -> Result<Expr> {
        self.expect_char('[')?;
        let mut values = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char(']') {
                break;
            }
            values.push(self.parse_expr()?);
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char(']')?;
            break;
        }
        Ok(Expr::List(values))
    }

    fn parse_map(&mut self) -> Result<Expr> {
        self.expect_char('{')?;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char('}') {
                break;
            }
            let key = self.parse_expr()?;
            self.skip_ws();
            self.expect_char(':')?;
            let value = self.parse_expr()?;
            entries.push((key, value));
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char('}')?;
            break;
        }
        Ok(Expr::Map(entries))
    }

    fn parse_ident_or_reserved(&mut self) -> Result<Expr> {
        let ident = self.parse_raw_ident()?;
        match ident.as_str() {
            "true" => Ok(Expr::Literal(Value::Bool(true))),
            "false" => Ok(Expr::Literal(Value::Bool(false))),
            "null" => Ok(Expr::Literal(Value::Null)),
            _ => Ok(Expr::Ident(ident)),
        }
    }

    fn parse_raw_ident(&mut self) -> Result<String> {
        let start = self.cursor;
        match self.bump() {
            Some(ch) if is_ident_start(ch) => {}
            Some(ch) => return Err(ErrorSet::parse(format!("expected identifier, got {ch:?}"))),
            None => return Err(ErrorSet::parse("expected identifier")),
        }
        while self.peek().is_some_and(is_ident_continue) {
            self.bump();
        }
        Ok(self.source[start..self.cursor].to_owned())
    }

    fn parse_number(&mut self, negative: bool) -> Result<Expr> {
        let start = self.cursor;
        if self.consume_str("0x") || self.consume_str("0X") {
            while self.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.bump();
            }
            let suffix = self.consume_uint_suffix();
            let digits = &self.source[start + 2..self.cursor - usize::from(suffix)];
            let parsed = u64::from_str_radix(digits, 16)
                .map_err(|_| ErrorSet::parse("invalid hexadecimal literal"))?;
            return if suffix {
                if negative {
                    Err(ErrorSet::parse("unsigned literal cannot be negative"))
                } else {
                    Ok(Expr::Literal(Value::Uint(parsed)))
                }
            } else if negative {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
                Ok(Expr::Literal(Value::Int(-signed)))
            } else {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
                Ok(Expr::Literal(Value::Int(signed)))
            };
        }

        while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
            self.bump();
        }
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
        }
        if self.peek().is_some_and(|ch| ch == 'e' || ch == 'E') {
            is_float = true;
            self.bump();
            if self.peek().is_some_and(|ch| ch == '+' || ch == '-') {
                self.bump();
            }
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
        }
        if is_float {
            let literal = &self.source[start..self.cursor];
            let value = literal
                .parse::<f64>()
                .map_err(|_| ErrorSet::parse("invalid double literal"))?;
            return Ok(Expr::Literal(Value::Double(if negative {
                -value
            } else {
                value
            })));
        }

        let suffix = self.consume_uint_suffix();
        let digits = &self.source[start..self.cursor - usize::from(suffix)];
        if suffix {
            if negative {
                return Err(ErrorSet::parse("unsigned literal cannot be negative"));
            }
            let value = digits
                .parse::<u64>()
                .map_err(|_| ErrorSet::parse("invalid unsigned integer literal"))?;
            return Ok(Expr::Literal(Value::Uint(value)));
        }
        let signed = if negative {
            format!("-{digits}")
        } else {
            digits.to_owned()
        }
        .parse::<i64>()
        .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
        Ok(Expr::Literal(Value::Int(signed)))
    }

    fn parse_string_or_bytes(&mut self, bytes: bool, raw: bool) -> Result<Expr> {
        let quote = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("expected string literal"))?;
        if quote != '\'' && quote != '"' {
            return Err(ErrorSet::parse("expected string quote"));
        }
        let triple = self.peek() == Some(quote) && self.peek_n(1) == Some(quote);
        if triple {
            self.bump();
            self.bump();
        }

        let mut string = String::new();
        let mut byte_values = Vec::new();
        loop {
            let ch = self
                .bump()
                .ok_or_else(|| ErrorSet::parse("unterminated string literal"))?;
            if ch == quote {
                if !triple {
                    break;
                }
                if self.peek() == Some(quote) && self.peek_n(1) == Some(quote) {
                    self.bump();
                    self.bump();
                    break;
                }
            }

            if !raw && ch == '\\' {
                if bytes {
                    byte_values.extend(self.parse_byte_escape()?);
                } else {
                    string.push(self.parse_string_escape()?);
                }
            } else if bytes {
                let mut buf = [0; 4];
                byte_values.extend(ch.encode_utf8(&mut buf).as_bytes());
            } else {
                string.push(ch);
            }
        }

        if bytes {
            Ok(Expr::Literal(Value::Bytes(byte_values)))
        } else {
            Ok(Expr::Literal(Value::String(string)))
        }
    }

    fn parse_string_escape(&mut self) -> Result<char> {
        let ch = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("unterminated escape sequence"))?;
        match ch {
            'a' => Ok('\u{0007}'),
            'b' => Ok('\u{0008}'),
            'f' => Ok('\u{000c}'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'v' => Ok('\u{000b}'),
            '"' => Ok('"'),
            '\'' => Ok('\''),
            '\\' => Ok('\\'),
            '?' => Ok('?'),
            '`' => Ok('`'),
            'u' => self.parse_unicode_escape(4),
            'U' => self.parse_unicode_escape(8),
            'x' | 'X' => Ok(char::from(self.parse_fixed_hex_byte()?)),
            '0'..='7' => Ok(char::from(self.parse_octal_byte(ch)?)),
            _ => Err(ErrorSet::parse(format!("unsupported escape \\{ch}"))),
        }
    }

    fn parse_byte_escape(&mut self) -> Result<Vec<u8>> {
        let ch = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("unterminated byte escape sequence"))?;
        let byte = match ch {
            'a' => 0x07,
            'b' => 0x08,
            'f' => 0x0c,
            'n' => b'\n',
            'r' => b'\r',
            't' => b'\t',
            'v' => 0x0b,
            '"' => b'"',
            '\'' => b'\'',
            '\\' => b'\\',
            '?' => b'?',
            '`' => b'`',
            'x' | 'X' => self.parse_fixed_hex_byte()?,
            '0'..='7' => self.parse_octal_byte(ch)?,
            _ => return Err(ErrorSet::parse(format!("unsupported byte escape \\{ch}"))),
        };
        Ok(vec![byte])
    }

    fn parse_unicode_escape(&mut self, digits: usize) -> Result<char> {
        let mut value = 0u32;
        for _ in 0..digits {
            let ch = self
                .bump()
                .ok_or_else(|| ErrorSet::parse("incomplete unicode escape"))?;
            value = value
                .checked_mul(16)
                .and_then(|value| ch.to_digit(16).map(|digit| value + digit))
                .ok_or_else(|| ErrorSet::parse("invalid unicode escape"))?;
        }
        char::from_u32(value).ok_or_else(|| ErrorSet::parse("invalid unicode scalar value"))
    }

    fn parse_fixed_hex_byte(&mut self) -> Result<u8> {
        let high = self
            .bump()
            .and_then(|ch| ch.to_digit(16))
            .ok_or_else(|| ErrorSet::parse("invalid hex byte escape"))?;
        let low = self
            .bump()
            .and_then(|ch| ch.to_digit(16))
            .ok_or_else(|| ErrorSet::parse("invalid hex byte escape"))?;
        Ok(((high << 4) | low) as u8)
    }

    fn parse_octal_byte(&mut self, first: char) -> Result<u8> {
        let mut value = first.to_digit(8).expect("first octal digit is valid");
        // CEL octal byte escapes are exactly three octal digits; accepting
        // shorter forms would make strings parse differently from the spec.
        for _ in 0..2 {
            let ch = self
                .bump()
                .filter(|ch| matches!(ch, '0'..='7'))
                .ok_or_else(|| {
                    ErrorSet::parse("octal byte escape must contain exactly three digits")
                })?;
            value = value * 8 + ch.to_digit(8).expect("peeked octal digit is valid");
        }
        u8::try_from(value).map_err(|_| ErrorSet::parse("octal byte escape out of range"))
    }

    fn consume_uint_suffix(&mut self) -> bool {
        if self.peek().is_some_and(|ch| ch == 'u' || ch == 'U') {
            self.bump();
            true
        } else {
            false
        }
    }

    fn string_literal_prefix(&self) -> Option<(bool, bool, usize)> {
        // Literal prefixes are only recognized when they are immediately
        // followed by a quote, preserving ordinary identifiers such as `bravo`.
        let mut chars = self.source[self.cursor..].chars();
        match chars.next()? {
            '\'' | '"' => Some((false, false, 0)),
            'b' | 'B' => match chars.next()? {
                '\'' | '"' => Some((true, false, 1)),
                'r' | 'R' if matches!(chars.next(), Some('\'' | '"')) => Some((true, true, 2)),
                _ => None,
            },
            'r' | 'R' => match chars.next()? {
                '\'' | '"' => Some((false, true, 1)),
                'b' | 'B' if matches!(chars.next(), Some('\'' | '"')) => Some((true, true, 2)),
                _ => None,
            },
            _ => None,
        }
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    fn expect_char(&mut self, expected: char) -> Result<()> {
        if self.consume_char(expected) {
            Ok(())
        } else {
            Err(ErrorSet::parse(format!("expected {expected:?}")))
        }
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn consume_operator(&mut self, expected: &str) -> bool {
        self.skip_ws();
        self.consume_str(expected)
    }

    fn consume_keyword_operator(&mut self, expected: &str) -> bool {
        self.skip_ws();
        if !self.source[self.cursor..].starts_with(expected) {
            return false;
        }
        let next = self.source[self.cursor + expected.len()..].chars().next();
        if next.is_some_and(is_ident_continue) {
            return false;
        }
        self.cursor += expected.len();
        true
    }

    fn consume_str(&mut self, expected: &str) -> bool {
        if self.source[self.cursor..].starts_with(expected) {
            self.cursor += expected.len();
            true
        } else {
            false
        }
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.cursor += ch.len_utf8();
        Some(ch)
    }

    fn peek(&self) -> Option<char> {
        self.source[self.cursor..].chars().next()
    }

    fn peek_n(&self, n: usize) -> Option<char> {
        self.source[self.cursor..].chars().nth(n)
    }

    fn is_eof(&self) -> bool {
        self.cursor == self.source.len()
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    is_ident_start(ch) || ch.is_ascii_digit()
}

impl UnknownSet {
    /// Builds an unknown set from expression ids.
    pub fn new(expr_ids: Vec<i64>) -> Self {
        Self { expr_ids }
    }

    /// Returns expression ids associated with the unknown result.
    pub fn expr_ids(&self) -> &[i64] {
        &self.expr_ids
    }
}
