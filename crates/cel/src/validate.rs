//! Post-check AST validation framework (cel-go `cel.NewEnv(WithValidators(...))`
//! parity).
//!
//! A [`Validator`] inspects a fully type-checked AST and emits additional
//! diagnostics. Embedders register validators on the environment with
//! [`EnvBuilder::with_validator`](crate::EnvBuilder::with_validator) /
//! [`EnvBuilder::with_validators`](crate::EnvBuilder::with_validators); the
//! environment runs them in [`Env::check`](crate::Env::check) *after* type
//! inference and aggregates their diagnostics into the returned
//! [`ErrorSet`].
//!
//! Validators are strictly **opt-in**: a default environment registers none, so
//! existing behavior and the conformance corpus are unchanged. Validators do not
//! mutate the AST — they only read it and report problems — which keeps the pass
//! order-independent and side-effect free.
//!
//! # Standard validators
//!
//! The crate ships the validators cel-go provides as standard:
//!
//! - [`HomogeneousAggregateLiteralValidator`] — rejects list and map literals
//!   whose element (or key) literals mix CEL types
//!   (`cel.ValidateHomogeneousAggregateLiterals`).
//! - [`TimestampLiteralValidator`] — rejects `timestamp("…")` / `timestamp(<int>)`
//!   constant arguments that are malformed or out of range
//!   (`cel.ValidateTimestampLiterals`).
//! - [`DurationLiteralValidator`] — rejects `duration("…")` constant arguments
//!   that are malformed or out of range (`cel.ValidateDurationLiterals`).
//! - [`RegexLiteralValidator`] — rejects `x.matches("…")` / `matches(x, "…")`
//!   constant patterns that fail to compile (`cel.ValidateRegexLiterals`).
//!
//! The timestamp, duration, and regex validators reuse the evaluator's existing
//! parsers rather than reimplementing those grammars, so check-time validation
//! and runtime evaluation agree exactly.

use std::fmt::Debug;

use crate::ast::{Expr, ExprKind};
use crate::eval::literal_validation;
use crate::{CelError, CelErrorKind, CheckedAst, ErrorSet, Value};

/// A post-check validation pass over a type-checked CEL AST.
///
/// Implementations inspect the [`CheckedAst`] and append any diagnostics they
/// find to the supplied [`ValidatorIssues`] collector. A validator that finds no
/// problems leaves the collector untouched.
///
/// Validators must be `Send + Sync` so an [`Env`](crate::Env) (which stores them
/// behind `Arc`) stays thread-safe, and `Debug` so an `Env` can derive `Debug`.
///
/// # Example
///
/// ```rust
/// use cel::validate::{Validator, ValidatorIssues};
/// use cel::{CheckedAst, Env};
///
/// #[derive(Debug)]
/// struct RejectEverything;
///
/// impl Validator for RejectEverything {
///     fn name(&self) -> &str {
///         "example.reject_everything"
///     }
///
///     fn validate(&self, _ast: &CheckedAst, issues: &mut ValidatorIssues) {
///         issues.report("this environment rejects all expressions");
///     }
/// }
///
/// let env = Env::builder().with_validator(RejectEverything).build();
/// assert!(env.compile("1 + 1").is_err());
/// ```
pub trait Validator: Debug + Send + Sync {
    /// Returns the validator's stable name, used in diagnostics and for
    /// de-duplication by embedders. Standard validators use the cel-go
    /// `cel.validator.*` naming convention.
    fn name(&self) -> &str;

    /// Inspects `ast` and reports any diagnostics to `issues`.
    fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues);
}

/// Collector that a [`Validator`] appends diagnostics to during
/// [`Validator::validate`].
///
/// Each reported message becomes a [`CelError`] with
/// [`CelErrorKind::Check`]. The environment merges the collected diagnostics
/// from every registered validator into one [`ErrorSet`].
#[derive(Debug, Default)]
pub struct ValidatorIssues {
    errors: Vec<CelError>,
}

impl ValidatorIssues {
    /// Creates an empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a check-time diagnostic.
    pub fn report(&mut self, message: impl Into<String>) {
        self.errors
            .push(CelError::new(CelErrorKind::Check, message));
    }

    /// Returns true when no diagnostics have been reported.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the reported diagnostics.
    pub fn errors(&self) -> &[CelError] {
        &self.errors
    }

    /// Consumes the collector and returns the reported diagnostics.
    pub(crate) fn into_errors(self) -> Vec<CelError> {
        self.errors
    }
}

/// Runs every validator in `validators` against `ast`, aggregating all reported
/// diagnostics into a single `Err(ErrorSet)`. Returns `Ok(())` when no validator
/// reports anything.
///
/// Crate-internal entry point invoked by [`Env::check`](crate::Env::check) after
/// type inference.
pub(crate) fn run_validators(
    ast: &CheckedAst,
    validators: &[std::sync::Arc<dyn Validator>],
) -> crate::Result<()> {
    let mut issues = ValidatorIssues::new();
    for validator in validators {
        validator.validate(ast, &mut issues);
    }
    if issues.is_empty() {
        return Ok(());
    }
    Err(ErrorSet::from_check_errors(issues.into_errors()))
}

/// Visits `expr` and every descendant in pre-order, invoking `f` on each node.
fn visit_pre_order(expr: &Expr, f: &mut impl FnMut(&Expr)) {
    f(expr);
    for child in children(expr) {
        visit_pre_order(child, f);
    }
}

/// Returns the direct [`Expr`] children of `expr`.
///
/// A small allocation per node keeps the visitor simple; validation runs once
/// per compile on a depth-bounded AST (the checker enforces
/// [`MAX_CHECKER_AST_DEPTH`](crate::MAX_CHECKER_AST_DEPTH) before any validator
/// runs), so this is not on a hot path.
fn children(expr: &Expr) -> Vec<&Expr> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Vec::new(),
        ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child)
        | ExprKind::Unary { expr: child, .. }
        | ExprKind::Select { target: child, .. }
        | ExprKind::OptionalSelect { target: child, .. } => vec![child],
        ExprKind::List(values) => values.iter().collect(),
        ExprKind::Map(entries) => entries
            .iter()
            .flat_map(|(key, value)| [key, value])
            .collect(),
        ExprKind::Message { fields, .. } => fields.iter().map(|(_, value)| value).collect(),
        ExprKind::Binary { left, right, .. } => vec![left, right],
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => vec![condition, then_expr, else_expr],
        ExprKind::Index { target, index } => vec![target, index],
        ExprKind::Call { args, .. } => args.iter().collect(),
        ExprKind::ReceiverCall { target, args, .. } => {
            let mut out = Vec::with_capacity(args.len() + 1);
            out.push(target.as_ref());
            out.extend(args.iter());
            out
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => vec![iter_range, accu_init, loop_condition, loop_step, result],
    }
}

// ---------------------------------------------------------------------------
// Homogeneous aggregate literals
// ---------------------------------------------------------------------------

/// Rejects list and map literals whose element (or key) literals mix CEL types
/// (cel-go `cel.ValidateHomogeneousAggregateLiterals`).
///
/// CEL's checker *infers* a homogeneous element type for aggregate literals and
/// otherwise falls back to `dyn`. This validator turns the mixed-type case into
/// an opt-in **error** instead: registering it forbids literals such as
/// `[1, "a"]` or `{1: true, "k": false}` at check time. Only constant-literal
/// elements are compared; non-literal elements (identifiers, calls, nested
/// aggregates) are skipped, matching cel-go, which validates the literal layer
/// and leaves dynamic typing to inference.
#[derive(Debug, Default, Clone, Copy)]
pub struct HomogeneousAggregateLiteralValidator;

impl HomogeneousAggregateLiteralValidator {
    /// The cel-go-style validator name (`cel.validator.homogeneous_literals`).
    pub const NAME: &'static str = "cel.validator.homogeneous_literals";

    /// Creates the validator.
    pub fn new() -> Self {
        Self
    }
}

impl Validator for HomogeneousAggregateLiteralValidator {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues) {
        visit_pre_order(ast.expr(), &mut |expr| match &expr.kind {
            ExprKind::List(values) => {
                check_homogeneous(values.iter(), "list literal", issues);
            }
            ExprKind::Map(entries) => {
                check_homogeneous(
                    entries.iter().map(|(key, _)| key),
                    "map literal keys",
                    issues,
                );
                check_homogeneous(
                    entries.iter().map(|(_, value)| value),
                    "map literal values",
                    issues,
                );
            }
            _ => {}
        });
    }
}

/// Reports a diagnostic when the literal-typed elements of `exprs` are not all
/// of the same CEL type. Non-literal elements are skipped.
fn check_homogeneous<'a>(
    exprs: impl Iterator<Item = &'a Expr>,
    label: &str,
    issues: &mut ValidatorIssues,
) {
    let mut expected: Option<&'static str> = None;
    for expr in exprs {
        let Some(actual) = literal_type_name(expr) else {
            continue;
        };
        match expected {
            Some(expected) if expected != actual => {
                issues.report(format!(
                    "{name} rejects heterogeneous {label}: expected {expected}, got {actual}",
                    name = HomogeneousAggregateLiteralValidator::NAME,
                ));
                return;
            }
            None => expected = Some(actual),
            _ => {}
        }
    }
}

/// Returns the CEL type name of a literal expression, or `None` for non-literal
/// nodes (which the homogeneity check skips). Optional-element markers are
/// unwrapped to their inner literal.
fn literal_type_name(expr: &Expr) -> Option<&'static str> {
    match &expr.kind {
        ExprKind::Literal(value) => Some(value_type_name(value)),
        ExprKind::OptionalListElement(inner) | ExprKind::OptionalMapEntryKey(inner) => {
            literal_type_name(inner)
        }
        _ => None,
    }
}

/// Maps a [`Value`] to a stable CEL type name used for homogeneity comparison.
fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Uint(_) => "uint",
        Value::Double(_) => "double",
        Value::String(_) => "string",
        Value::Bytes(_) => "bytes",
        Value::Timestamp { .. } => "timestamp",
        Value::Duration { .. } => "duration",
        Value::Enum { .. } => "enum",
        Value::Ip(_) => "net.IP",
        Value::Cidr(_) => "net.CIDR",
        Value::Type(_) => "type",
        Value::List(_) => "list",
        Value::Map(_) => "map",
        Value::Object { .. } => "object",
        Value::Optional(_) => "optional",
    }
}

// ---------------------------------------------------------------------------
// Timestamp literals
// ---------------------------------------------------------------------------

/// Rejects `timestamp(<constant>)` calls whose constant argument is a malformed
/// or out-of-range timestamp (cel-go `cel.ValidateTimestampLiterals`).
///
/// A `timestamp("not-a-time")` constructor would otherwise only fail at
/// evaluation. Registering this validator moves that failure to **check time**
/// for constant arguments — string literals are validated through the
/// evaluator's RFC 3339 parser and integer literals through its epoch-seconds
/// range check. Non-constant arguments (identifiers, nested calls) are left to
/// runtime evaluation.
#[derive(Debug, Default, Clone, Copy)]
pub struct TimestampLiteralValidator;

impl TimestampLiteralValidator {
    /// The cel-go-style validator name (`cel.validator.timestamp`).
    pub const NAME: &'static str = "cel.validator.timestamp";

    /// Creates the validator.
    pub fn new() -> Self {
        Self
    }
}

impl Validator for TimestampLiteralValidator {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues) {
        visit_pre_order(ast.expr(), &mut |expr| {
            let ExprKind::Call { name, args } = &expr.kind else {
                return;
            };
            if name != "timestamp" || args.len() != 1 {
                return;
            }
            match &args[0].kind {
                ExprKind::Literal(Value::String(value)) => {
                    if let Err(error) = literal_validation::validate_timestamp_string_literal(value)
                    {
                        issues.report(format!(
                            "{NAME} rejects invalid timestamp literal {value:?}: {message}",
                            NAME = Self::NAME,
                            message = first_message(&error),
                        ));
                    }
                }
                ExprKind::Literal(Value::Int(seconds)) => {
                    if let Err(error) = literal_validation::validate_timestamp_int_literal(*seconds)
                    {
                        issues.report(format!(
                            "{NAME} rejects invalid timestamp literal {seconds}: {message}",
                            NAME = Self::NAME,
                            message = first_message(&error),
                        ));
                    }
                }
                _ => {}
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Duration literals
// ---------------------------------------------------------------------------

/// Rejects `duration(<constant>)` calls whose constant string argument is a
/// malformed or out-of-range duration (cel-go `cel.ValidateDurationLiterals`).
///
/// Like [`TimestampLiteralValidator`], this moves a runtime parse failure for
/// constant arguments to check time, reusing the evaluator's duration parser.
/// Non-constant arguments are left to runtime evaluation.
#[derive(Debug, Default, Clone, Copy)]
pub struct DurationLiteralValidator;

impl DurationLiteralValidator {
    /// The cel-go-style validator name (`cel.validator.duration`).
    pub const NAME: &'static str = "cel.validator.duration";

    /// Creates the validator.
    pub fn new() -> Self {
        Self
    }
}

impl Validator for DurationLiteralValidator {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues) {
        visit_pre_order(ast.expr(), &mut |expr| {
            let ExprKind::Call { name, args } = &expr.kind else {
                return;
            };
            if name != "duration" || args.len() != 1 {
                return;
            }
            if let ExprKind::Literal(Value::String(value)) = &args[0].kind {
                if let Err(error) = literal_validation::validate_duration_string_literal(value) {
                    issues.report(format!(
                        "{NAME} rejects invalid duration literal {value:?}: {message}",
                        NAME = Self::NAME,
                        message = first_message(&error),
                    ));
                }
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Regex literals
// ---------------------------------------------------------------------------

/// Rejects `matches` calls whose constant pattern fails to compile (cel-go
/// `cel.ValidateRegexLiterals`).
///
/// Both call shapes are validated: the receiver form `target.matches("…")`
/// (pattern is the sole argument) and the global form `matches(target, "…")`
/// (pattern is the second argument). The pattern is compiled through the
/// evaluator's bounded-regex compiler; a constant invalid
/// pattern such as `"("` is rejected at check time. Non-constant patterns are
/// left to runtime evaluation.
#[derive(Debug, Default, Clone, Copy)]
pub struct RegexLiteralValidator;

impl RegexLiteralValidator {
    /// The cel-go-style validator name (`cel.validator.matches`).
    pub const NAME: &'static str = "cel.validator.matches";

    /// Creates the validator.
    pub fn new() -> Self {
        Self
    }
}

impl Validator for RegexLiteralValidator {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues) {
        visit_pre_order(ast.expr(), &mut |expr| {
            let pattern = match &expr.kind {
                ExprKind::ReceiverCall { name, args, .. }
                    if name == "matches" && args.len() == 1 =>
                {
                    args.first()
                }
                ExprKind::Call { name, args } if name == "matches" && args.len() == 2 => {
                    args.get(1)
                }
                _ => None,
            };
            let Some(ExprKind::Literal(Value::String(pattern))) = pattern.map(|e| &e.kind) else {
                return;
            };
            if let Err(error) = literal_validation::validate_regex_pattern_literal(pattern) {
                issues.report(format!(
                    "{NAME} rejects invalid regex literal {pattern:?}: {message}",
                    NAME = Self::NAME,
                    message = first_message(&error),
                ));
            }
        });
    }
}

/// Returns the first diagnostic message from a validation error, for embedding
/// in a validator's own message. Falls back to a generic label for an empty set.
fn first_message(error: &ErrorSet) -> &str {
    error
        .errors()
        .first()
        .map(CelError::message)
        .unwrap_or("invalid literal")
}
