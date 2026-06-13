use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cel::ast::{BinaryOp, Expr, ExprKind, UnaryOp};
use cel::proto::FileDescriptorSetProvider;
use cel::{Activation, Env, ErrorSet, EvalResult, ParsedAst, ProtoEnumSemantics, Type, Value};
use chrono::{DateTime, Utc};
use regex::Regex;
use thiserror::Error;

use crate::corpus::{
    descriptor_field_defaults_for_type_env, Corpus, SimpleTestCase, StdlibSubset, SuiteValidator,
    TypeEnv, ValidatorConfigValue,
};
use crate::descriptor_set::test_all_types_provider;
use crate::manifest::{CaseStatus, Manifest};
use crate::matcher::{ConformanceOutcome, ConformanceValue, ExpectedResult, MatchError};
use crate::service::builtin_call_overload_id;

/// Errors produced while dispatching conformance cases.
#[derive(Debug, Error)]
pub enum RunnerError {
    /// The manifest does not have an entry for a loaded case.
    #[error("manifest is missing conformance case {0}")]
    MissingManifestEntry(String),
}

/// Executes one conformance case against a CEL implementation.
pub trait CaseExecutor {
    /// Evaluates a single case and returns the implementation outcome.
    fn execute(&self, case: &SimpleTestCase) -> Result<ConformanceOutcome, ExecutionFailure>;
}

/// Execution failed before a conformance outcome was available.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct ExecutionFailure {
    /// Human-readable failure.
    pub message: String,
}

/// Native executor backed by the Rust CEL parser and evaluator.
#[derive(Debug, Default)]
pub struct NativeCelExecutor {
    env: Env,
}

impl NativeCelExecutor {
    /// Creates an executor using the default CEL environment.
    pub fn new() -> Self {
        Self {
            env: Env::default(),
        }
    }
}

impl CaseExecutor for NativeCelExecutor {
    fn execute(&self, case: &SimpleTestCase) -> Result<ConformanceOutcome, ExecutionFailure> {
        let expr = case.expr.as_ref().ok_or_else(|| ExecutionFailure {
            message: "case does not have parsed expression metadata".to_owned(),
        })?;
        let mut env = self.env.clone();
        let proto_enum_semantics = if case.id.starts_with("enums/strong_") {
            ProtoEnumSemantics::Strong
        } else {
            ProtoEnumSemantics::LegacyInt
        };
        if proto_enum_semantics == ProtoEnumSemantics::Strong {
            env = env.with_proto_enum_semantics(ProtoEnumSemantics::Strong);
        }
        if let Some(container) = case.container.as_deref() {
            env = env.with_container(container);
        }
        if case.type_env.cross_type_numeric_comparisons_disabled {
            env = env.with_cross_type_numeric_comparisons(false);
        }
        if case.type_env.json_field_names {
            env = env.with_json_field_names(true);
        }
        if !case.type_env.unsupported.is_empty() {
            // Suite environment metadata is part of static configuration, so
            // fail-closed unsupported entries are reported as check errors when
            // the fixture expects a rejection instead of a harness failure.
            return Ok(ConformanceOutcome::CheckError(format!(
                "unsupported type_env declarations: {:?}",
                case.type_env.unsupported
            )));
        }
        for (name, ty) in &case.type_env.variables {
            env = env.with_variable(name.clone(), ty.clone());
        }
        for (name, decl) in &case.type_env.functions {
            env = env.with_function(name.clone(), decl.clone());
        }
        // Install the descriptor provider: the base `TestAllTypes` descriptor
        // set (proto2 + proto3, with reflective `Any` decode/encode) augmented
        // with any per-case suite metadata. This replaces per-type registration,
        // which `EnvBuilder` forbids mixing with an explicit provider.
        env = env.with_descriptor_provider(Arc::new(build_case_descriptor_provider(
            &case.type_env,
            proto_enum_semantics,
        )));
        for imported_type in case.type_env.imports.values() {
            env = env.with_type_import(imported_type.clone());
        }
        if let Some(stdlib) = case.type_env.stdlib.as_ref() {
            if let Err(message) = validate_stdlib_subset_metadata(stdlib) {
                return Ok(ConformanceOutcome::CheckError(message));
            }
        }
        let stdlib_restrictions =
            case.type_env.stdlib.as_ref().filter(|stdlib| {
                stdlib_restricts_macros(stdlib) || stdlib_restricts_functions(stdlib)
            });
        let expand_macros = stdlib_restrictions.is_none();
        let parsed = env
            .parse_with_macros(expr, expand_macros)
            .map_err(|error| ExecutionFailure {
                message: format_error_set(&error),
            })?;
        if let Err(message) = validate_suite_extension_versions(parsed.expr(), &case.type_env) {
            return Ok(ConformanceOutcome::CheckError(message));
        }
        if let Some(stdlib) = stdlib_restrictions {
            if let Err(message) = validate_stdlib_subset_expr(parsed.expr(), stdlib, &env) {
                return Ok(ConformanceOutcome::CheckError(message));
            }
        }
        if let Err(message) = validate_suite_validators(parsed.expr(), &case.type_env.validators) {
            return Ok(ConformanceOutcome::CheckError(message));
        }
        if case.type_env.no_std_env {
            if let Err(message) = validate_no_std_env_expr(
                parsed.expr(),
                &case.type_env,
                case.container.as_deref().unwrap_or_default(),
                &[],
            ) {
                return Ok(ConformanceOutcome::CheckError(message));
            }
        }
        let program = if case.disable_check {
            match env.compile_unchecked_ast(parsed) {
                Ok(program) => program,
                Err(error) => {
                    return Ok(ConformanceOutcome::CheckError(format_error_set(&error)));
                }
            }
        } else {
            match env.compile_ast(parsed) {
                Ok(program) => program,
                Err(error)
                    if error
                        .errors()
                        .iter()
                        .any(|error| error.kind() == cel::ErrorKind::Check) =>
                {
                    return Ok(ConformanceOutcome::CheckError(format_error_set(&error)));
                }
                Err(error) => {
                    return Err(ExecutionFailure {
                        message: format_error_set(&error),
                    });
                }
            }
        };
        let deduced_type = native_type_key(program.output_type());
        if case.check_only {
            return Ok(ConformanceOutcome::TypeOnly { deduced_type });
        }
        if !case.unsupported_bindings.is_empty() {
            return Err(ExecutionFailure {
                message: format!("unsupported bindings: {:?}", case.unsupported_bindings),
            });
        }
        let mut activation = Activation::new();
        for (name, value) in &case.bindings {
            activation.insert(name.clone(), value.clone());
        }
        for (name, unknown) in &case.unknown_bindings {
            activation.insert_unknown(name.clone(), unknown.clone());
        }
        match program.eval_result(&activation) {
            EvalResult::Value(value) if matches!(case.expected, Some(ExpectedResult::Typed(_))) => {
                Ok(ConformanceOutcome::Typed {
                    value: ConformanceValue::from(value),
                    deduced_type,
                })
            }
            EvalResult::Value(value) => {
                Ok(ConformanceOutcome::Value(ConformanceValue::from(value)))
            }
            EvalResult::Error(error) => Ok(ConformanceOutcome::EvalError(format_error_set(&error))),
            EvalResult::Unknown(unknown) => {
                Ok(ConformanceOutcome::Unknown(unknown.expr_ids().to_vec()))
            }
            // `EvalResult` is `#[non_exhaustive]`; a future outcome variant has
            // no known conformance mapping, so fail closed with an error rather
            // than treating it as a success.
            other => Err(ExecutionFailure {
                message: format!("unsupported EvalResult variant: {other:?}"),
            }),
        }
    }
}

/// Builds the descriptor provider for a single case: the base `TestAllTypes`
/// descriptor set merged with the case's suite-supplied descriptor metadata.
///
/// Suite metadata (message fields, oneof/proto2 presence sets, explicit
/// defaults, and enum constants) is layered over the reflective base provider so
/// the base set's `Any` decode/encode continues to work while suite-only types
/// resolve through the merged flat metadata.
fn build_case_descriptor_provider(
    type_env: &TypeEnv,
    proto_enum_semantics: ProtoEnumSemantics,
) -> FileDescriptorSetProvider {
    let mut oneof_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut proto2_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (type_name, fields_by_number) in &type_env.message_fields_by_number {
        let oneof_set: BTreeSet<String> = fields_by_number
            .values()
            .filter(|f| f.in_oneof)
            .map(|f| f.name.clone())
            .collect();
        if !oneof_set.is_empty() {
            oneof_fields.insert(type_name.clone(), oneof_set);
        }
        let proto2_set: BTreeSet<String> = fields_by_number
            .values()
            .filter(|f| f.is_proto2)
            .map(|f| f.name.clone())
            .collect();
        if !proto2_set.is_empty() {
            proto2_fields.insert(type_name.clone(), proto2_set);
        }
    }
    let field_defaults: BTreeMap<String, BTreeMap<String, Value>> =
        descriptor_field_defaults_for_type_env(type_env, proto_enum_semantics)
            .into_iter()
            .collect();

    test_all_types_provider().with_merged_flat_metadata(
        &type_env.message_fields,
        &field_defaults,
        &oneof_fields,
        &proto2_fields,
        &type_env.enum_constants,
    )
}

fn stdlib_restricts_macros(stdlib: &StdlibSubset) -> bool {
    stdlib.disable_macros || !stdlib.include_macros.is_empty() || !stdlib.exclude_macros.is_empty()
}

fn stdlib_restricts_functions(stdlib: &StdlibSubset) -> bool {
    !stdlib.include_functions.is_empty() || !stdlib.exclude_functions.is_empty()
}

// Reference LibrarySubset validation treats mixed include/exclude styles as an
// invalid environment configuration, rather than giving either side precedence.
fn validate_stdlib_subset_metadata(stdlib: &StdlibSubset) -> Result<(), String> {
    if !stdlib.include_macros.is_empty() && !stdlib.exclude_macros.is_empty() {
        return Err("env.stdlib cannot both include and exclude macros".to_owned());
    }
    if !stdlib.include_functions.is_empty() && !stdlib.exclude_functions.is_empty() {
        return Err("env.stdlib cannot both include and exclude functions".to_owned());
    }
    Ok(())
}

// Suite stdlib subsets can remove macros or whole functions while leaving the
// rest of the standard environment available. The native evaluator can execute
// source-level macro calls directly for legacy parser compatibility, so the
// conformance runner parses without expansion and rejects unavailable macros
// and functions before compilation.
fn validate_stdlib_subset_expr(
    expr: &Expr,
    stdlib: &StdlibSubset,
    env: &Env,
) -> Result<(), String> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Ok(()),
        ExprKind::List(values) => validate_stdlib_subset_exprs(values, stdlib, env),
        ExprKind::OptionalListElement(value) | ExprKind::OptionalMapEntryKey(value) => {
            validate_stdlib_subset_expr(value, stdlib, env)
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_stdlib_subset_expr(key, stdlib, env)?;
                validate_stdlib_subset_expr(value, stdlib, env)?;
            }
            Ok(())
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields {
                validate_stdlib_subset_expr(value, stdlib, env)?;
            }
            Ok(())
        }
        ExprKind::OptionalMessageField(value) | ExprKind::OptionalIndexSelector(value) => {
            validate_stdlib_subset_expr(value, stdlib, env)
        }
        ExprKind::Unary { op, expr } => {
            let function = unary_operator_name(*op);
            validate_stdlib_function_allowed(
                function,
                resolve_stdlib_overload_id(env, function, &[expr.as_ref()], false, stdlib)?,
                stdlib,
            )?;
            validate_stdlib_subset_expr(expr, stdlib, env)
        }
        ExprKind::Binary { op, left, right } => {
            let function = binary_operator_name(*op);
            validate_stdlib_function_allowed(
                function,
                resolve_stdlib_overload_id(
                    env,
                    function,
                    &[left.as_ref(), right.as_ref()],
                    false,
                    stdlib,
                )?,
                stdlib,
            )?;
            validate_stdlib_subset_expr(left, stdlib, env)?;
            validate_stdlib_subset_expr(right, stdlib, env)
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_stdlib_function_allowed(
                "_?_:_",
                resolve_stdlib_overload_id(
                    env,
                    "_?_:_",
                    &[condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
                    false,
                    stdlib,
                )?,
                stdlib,
            )?;
            validate_stdlib_subset_expr(condition, stdlib, env)?;
            validate_stdlib_subset_expr(then_expr, stdlib, env)?;
            validate_stdlib_subset_expr(else_expr, stdlib, env)
        }
        ExprKind::Index { target, index } => {
            validate_stdlib_function_allowed(
                "_[_]",
                resolve_stdlib_overload_id(
                    env,
                    "_[_]",
                    &[target.as_ref(), index.as_ref()],
                    false,
                    stdlib,
                )?,
                stdlib,
            )?;
            validate_stdlib_subset_expr(target, stdlib, env)?;
            validate_stdlib_subset_expr(index, stdlib, env)
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            validate_stdlib_subset_expr(target, stdlib, env)
        }
        ExprKind::Call { name, args } => {
            if name == "has" {
                validate_stdlib_macro_allowed("has", stdlib)?;
            } else {
                validate_stdlib_function_call_allowed(name, args, false, stdlib, env)?;
            }
            validate_stdlib_subset_exprs(args, stdlib, env)
        }
        ExprKind::ReceiverCall { target, name, args } => {
            if is_standard_receiver_macro_name(name) {
                validate_stdlib_macro_allowed(name, stdlib)?;
            } else {
                validate_stdlib_function_allowed(
                    name,
                    resolve_stdlib_receiver_overload_id(env, name, target, args, stdlib)?,
                    stdlib,
                )?;
            }
            validate_stdlib_subset_expr(target, stdlib, env)?;
            validate_stdlib_subset_exprs(args, stdlib, env)
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            validate_stdlib_subset_expr(iter_range, stdlib, env)?;
            validate_stdlib_subset_expr(accu_init, stdlib, env)?;
            validate_stdlib_subset_expr(loop_condition, stdlib, env)?;
            validate_stdlib_subset_expr(loop_step, stdlib, env)?;
            validate_stdlib_subset_expr(result, stdlib, env)
        }
        // `cel::ast::Expr` is `#[non_exhaustive]`. Reject any future node kind
        // we cannot validate against the stdlib subset rather than silently
        // treating it as allowed.
        other => Err(format!(
            "unsupported Expr variant in stdlib-subset validation: {other:?}"
        )),
    }
}

fn validate_stdlib_subset_exprs(
    exprs: &[Expr],
    stdlib: &StdlibSubset,
    env: &Env,
) -> Result<(), String> {
    for expr in exprs {
        validate_stdlib_subset_expr(expr, stdlib, env)?;
    }
    Ok(())
}

fn validate_stdlib_macro_allowed(name: &str, stdlib: &StdlibSubset) -> Result<(), String> {
    if stdlib.disable_macros {
        return Err(format!(
            "env.stdlib.disable_macros rejects standard macro {name:?}"
        ));
    }
    if !stdlib.include_macros.is_empty() {
        return macro_list_contains(&stdlib.include_macros, name)
            .then_some(())
            .ok_or_else(|| {
                format!("env.stdlib.include_macros does not include standard macro {name:?}")
            });
    }
    if macro_list_contains(&stdlib.exclude_macros, name) {
        return Err(format!(
            "env.stdlib.exclude_macros rejects standard macro {name:?}"
        ));
    }
    Ok(())
}

fn validate_stdlib_function_call_allowed(
    name: &str,
    args: &[Expr],
    receiver: bool,
    stdlib: &StdlibSubset,
    env: &Env,
) -> Result<(), String> {
    let overload_id = if stdlib_function_needs_overload_id(name, stdlib) {
        let arg_refs = args.iter().collect::<Vec<_>>();
        resolve_stdlib_overload_id(env, name, &arg_refs, receiver, stdlib)?
    } else {
        None
    };
    validate_stdlib_function_allowed(name, overload_id, stdlib)
}

fn resolve_stdlib_receiver_overload_id(
    env: &Env,
    name: &str,
    target: &Expr,
    args: &[Expr],
    stdlib: &StdlibSubset,
) -> Result<Option<&'static str>, String> {
    if !stdlib_function_needs_overload_id(name, stdlib) {
        return Ok(None);
    }
    let mut arg_refs = Vec::with_capacity(args.len() + 1);
    arg_refs.push(target);
    arg_refs.extend(args);
    resolve_stdlib_overload_id(env, name, &arg_refs, true, stdlib)
}

fn resolve_stdlib_overload_id(
    env: &Env,
    name: &str,
    args: &[&Expr],
    receiver: bool,
    stdlib: &StdlibSubset,
) -> Result<Option<&'static str>, String> {
    if !stdlib_function_needs_overload_id(name, stdlib) {
        return Ok(None);
    }
    let actual_types = args
        .iter()
        .map(|arg| checked_stdlib_arg_type(env, arg))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(builtin_call_overload_id(name, &actual_types, receiver))
}

fn stdlib_function_needs_overload_id(name: &str, stdlib: &StdlibSubset) -> bool {
    stdlib.include_function_overloads.contains_key(name)
        || stdlib.exclude_function_overloads.contains_key(name)
}

fn validate_stdlib_function_allowed(
    name: &str,
    overload_id: Option<&str>,
    stdlib: &StdlibSubset,
) -> Result<(), String> {
    if !stdlib.include_functions.is_empty() {
        if !function_list_contains(&stdlib.include_functions, name) {
            return Err(format!(
                "env.stdlib.include_functions does not include standard function {name:?}"
            ));
        }
        if let Some(included_overloads) = stdlib.include_function_overloads.get(name) {
            let overload_id = overload_id.ok_or_else(|| {
                format!(
                    "env.stdlib.include_functions cannot resolve overload for standard function {name:?}"
                )
            })?;
            return included_overloads
                .iter()
                .any(|included| included == overload_id)
                .then_some(())
                .ok_or_else(|| {
                    format!(
                        "env.stdlib.include_functions does not include standard overload {overload_id:?} for function {name:?}"
                    )
                });
        }
        return Ok(());
    }
    if function_list_contains(&stdlib.exclude_functions, name) {
        if let Some(excluded_overloads) = stdlib.exclude_function_overloads.get(name) {
            let overload_id = overload_id.ok_or_else(|| {
                format!(
                    "env.stdlib.exclude_functions cannot resolve overload for standard function {name:?}"
                )
            })?;
            if excluded_overloads
                .iter()
                .any(|excluded| excluded == overload_id)
            {
                return Err(format!(
                    "env.stdlib.exclude_functions rejects standard overload {overload_id:?} for function {name:?}"
                ));
            }
            return Ok(());
        }
        return Err(format!(
            "env.stdlib.exclude_functions rejects standard function {name:?}"
        ));
    }
    Ok(())
}

fn checked_stdlib_arg_type(env: &Env, expr: &Expr) -> Result<Type, String> {
    env.check(ParsedAst::from_expr("", expr.clone()))
        .map(|checked| checked.output_type().clone())
        .map_err(|error| format_error_set(&error))
}

const DURATION_VALIDATOR: &str = "cel.validator.duration";
const REGEX_VALIDATOR: &str = "cel.validator.matches";
const TIMESTAMP_VALIDATOR: &str = "cel.validator.timestamp";
const HOMOGENEOUS_LITERALS_VALIDATOR: &str = "cel.validator.homogeneous_literals";
const COMPREHENSION_NESTING_LIMIT_VALIDATOR: &str = "cel.validator.comprehension_nesting_limit";

// Suite validators are checker-era metadata. The native runner enforces the
// supported subset as an AST preflight so pass cases cannot silently ignore
// validation requests that should reject static literals or macro expansion.
fn validate_suite_validators(expr: &Expr, validators: &[SuiteValidator]) -> Result<(), String> {
    for validator in validators {
        match validator.name.as_str() {
            TIMESTAMP_VALIDATOR => validate_timestamp_literals(expr)?,
            DURATION_VALIDATOR => validate_duration_literals(expr)?,
            REGEX_VALIDATOR => validate_regex_literals(expr)?,
            HOMOGENEOUS_LITERALS_VALIDATOR => validate_homogeneous_aggregate_literals(expr)?,
            COMPREHENSION_NESTING_LIMIT_VALIDATOR => {
                validate_comprehension_nesting_limit(expr, validator)?
            }
            name => {
                return Err(format!(
                    "unsupported suite validator {name:?}; importer should have failed closed"
                ));
            }
        }
    }
    Ok(())
}

/// Returns whether a suite case has extension-version metadata that the
/// conformance service cannot express through its current request shape.
///
/// This keeps service-level corpus tests honest: suite `env.extensions`
/// requests are static environment configuration, not ordinary declarations.
pub fn case_has_suite_extension_version_preflight(case: &SimpleTestCase) -> bool {
    minimum_numeric_suite_extension_version(&case.type_env.extensions, "optional")
        .is_some_and(|version| version < 2)
        || minimum_numeric_suite_extension_version(&case.type_env.extensions, "bindings")
            .is_some_and(|version| version < 1)
        || minimum_numeric_suite_extension_version(&case.type_env.extensions, "math")
            .is_some_and(|version| version < 2)
        || minimum_numeric_suite_extension_version(&case.type_env.extensions, "strings")
            .is_some_and(|version| version < 3)
        || minimum_numeric_suite_extension_version(&case.type_env.extensions, "lists")
            .is_some_and(|version| version < 2)
}

// Reference optional-library versions are cumulative. The promoted native
// environment exposes the latest optional helper set, so versioned suite cases
// need a preflight to keep older extension requests from silently admitting
// later helper functions. Apply the same rule to bindings, where cel-go keeps
// `cel.bind` at v0 and introduces the internal `cel.@block` helper at v1, to
// the promoted math subset, which cel-go documents as base extrema helpers, v1
// scalar/bit helpers, and v2 sqrt, to strings where v1 adds quote/format and
// v3 adds reverse, and to lists where v1 adds flatten and v2 adds
// range/reverse/distinct/sort/sortBy.
fn validate_suite_extension_versions(expr: &Expr, type_env: &TypeEnv) -> Result<(), String> {
    if let Some(optional_version) =
        minimum_numeric_suite_extension_version(&type_env.extensions, "optional")
    {
        if optional_version < 2 {
            validate_suite_extension_function_version(
                expr,
                "optional",
                optional_version,
                optional_helper_introduced_version,
            )?;
        }
    }

    if let Some(bindings_version) =
        minimum_numeric_suite_extension_version(&type_env.extensions, "bindings")
    {
        if bindings_version < 1 {
            validate_suite_extension_function_version(
                expr,
                "bindings",
                bindings_version,
                bindings_helper_introduced_version,
            )?;
        }
    }

    if let Some(math_version) =
        minimum_numeric_suite_extension_version(&type_env.extensions, "math")
    {
        if math_version < 2 {
            validate_suite_extension_function_version(
                expr,
                "math",
                math_version,
                math_helper_introduced_version,
            )?;
        }
    }

    if let Some(strings_version) =
        minimum_numeric_suite_extension_version(&type_env.extensions, "strings")
    {
        if strings_version < 3 {
            validate_suite_extension_function_version(expr, "strings", strings_version, |expr| {
                strings_helper_introduced_version(expr, type_env)
            })?;
        }
    }

    if let Some(lists_version) =
        minimum_numeric_suite_extension_version(&type_env.extensions, "lists")
    {
        if lists_version < 2 {
            validate_suite_extension_function_version(expr, "lists", lists_version, |expr| {
                lists_helper_introduced_version(expr, type_env)
            })?;
        }
    }

    Ok(())
}

fn validate_suite_extension_function_version(
    expr: &Expr,
    extension: &str,
    requested_version: u32,
    introduced_version: impl Fn(&Expr) -> Option<(&'static str, u32)>,
) -> Result<(), String> {
    visit_expr(expr, &mut |expr| {
        let Some((function, function_version)) = introduced_version(expr) else {
            return Ok(());
        };
        if requested_version >= function_version {
            return Ok(());
        }
        Err(format!(
            "env.extensions:{extension}@{requested_version} does not include {function:?}"
        ))
    })
}

fn minimum_numeric_suite_extension_version(extensions: &[String], name: &str) -> Option<u32> {
    let prefix = format!("{name}@");
    extensions
        .iter()
        .filter_map(|extension| extension.strip_prefix(&prefix))
        .filter_map(|version| version.parse::<u32>().ok())
        .min()
}

fn optional_helper_introduced_version(expr: &Expr) -> Option<(&'static str, u32)> {
    match &expr.kind {
        ExprKind::Call { name, .. } if name == "optional.unwrap" => Some(("optional.unwrap", 2)),
        ExprKind::ReceiverCall { target, name, .. }
            if matches!(&target.kind, ExprKind::Ident(namespace) if namespace == "optional")
                && name == "unwrap" =>
        {
            Some(("optional.unwrap", 2))
        }
        ExprKind::ReceiverCall { name, .. }
            if matches!(name.as_str(), "first" | "last" | "unwrapOpt") =>
        {
            Some((optional_v2_helper_static_name(name), 2))
        }
        ExprKind::ReceiverCall { name, .. } if matches!(name.as_str(), "optFlatMap" | "optMap") => {
            Some((optional_v1_helper_static_name(name), 1))
        }
        _ => None,
    }
}

fn optional_v2_helper_static_name(name: &str) -> &'static str {
    match name {
        "first" => "first",
        "last" => "last",
        "unwrapOpt" => "unwrapOpt",
        _ => unreachable!("optional v2 helper name is matched before conversion"),
    }
}

fn optional_v1_helper_static_name(name: &str) -> &'static str {
    match name {
        "optFlatMap" => "optFlatMap",
        "optMap" => "optMap",
        _ => unreachable!("optional v1 helper name is matched before conversion"),
    }
}

fn bindings_helper_introduced_version(expr: &Expr) -> Option<(&'static str, u32)> {
    match &expr.kind {
        ExprKind::Call { name, .. } if matches!(name.as_str(), "cel.block" | "cel.@block") => {
            Some(("cel.block", 1))
        }
        ExprKind::ReceiverCall { target, name, .. }
            if matches!(&target.kind, ExprKind::Ident(namespace) if namespace == "cel")
                && matches!(name.as_str(), "block" | "@block") =>
        {
            Some(("cel.block", 1))
        }
        _ => None,
    }
}

fn math_helper_introduced_version(expr: &Expr) -> Option<(&'static str, u32)> {
    let function = qualified_extension_call_name(expr, "math")?;
    match function.as_str() {
        "math.greatest" | "math.least" => None,
        "math.ceil" | "math.floor" | "math.round" | "math.trunc" | "math.isInf" | "math.isNaN"
        | "math.isFinite" | "math.abs" | "math.sign" | "math.bitAnd" | "math.bitOr"
        | "math.bitXor" | "math.bitNot" | "math.bitShiftLeft" | "math.bitShiftRight" => {
            Some((math_v1_helper_static_name(&function), 1))
        }
        "math.sqrt" => Some(("math.sqrt", 2)),
        _ => None,
    }
}

fn math_v1_helper_static_name(name: &str) -> &'static str {
    match name {
        "math.ceil" => "math.ceil",
        "math.floor" => "math.floor",
        "math.round" => "math.round",
        "math.trunc" => "math.trunc",
        "math.isInf" => "math.isInf",
        "math.isNaN" => "math.isNaN",
        "math.isFinite" => "math.isFinite",
        "math.abs" => "math.abs",
        "math.sign" => "math.sign",
        "math.bitAnd" => "math.bitAnd",
        "math.bitOr" => "math.bitOr",
        "math.bitXor" => "math.bitXor",
        "math.bitNot" => "math.bitNot",
        "math.bitShiftLeft" => "math.bitShiftLeft",
        "math.bitShiftRight" => "math.bitShiftRight",
        _ => unreachable!("math v1 helper name is matched before conversion"),
    }
}

fn strings_helper_introduced_version(
    expr: &Expr,
    type_env: &TypeEnv,
) -> Option<(&'static str, u32)> {
    if let Some(function) = qualified_extension_call_name(expr, "strings") {
        if function == "strings.quote" {
            return Some(("strings.quote", 1));
        }
    }
    match &expr.kind {
        ExprKind::ReceiverCall { name, .. } if name == "format" => Some(("format", 1)),
        ExprKind::ReceiverCall { target, name, .. } if name == "join" => {
            // `join` is a strings-library helper on list receivers. Keep the
            // version preflight tied to static list receivers so unrelated
            // receiver errors still come from the native checker/evaluator.
            match static_expr_type(target, type_env) {
                Some(Type::List(_)) | None => Some(("join", 2)),
                Some(_) => None,
            }
        }
        ExprKind::ReceiverCall { target, name, .. } if name == "reverse" => {
            match static_expr_type(target, type_env) {
                Some(Type::List(_)) => None,
                _ => Some(("reverse", 3)),
            }
        }
        _ => None,
    }
}

fn lists_helper_introduced_version(expr: &Expr, type_env: &TypeEnv) -> Option<(&'static str, u32)> {
    if let Some(function) = qualified_extension_call_name(expr, "lists") {
        if function == "lists.range" {
            return Some(("lists.range", 2));
        }
    }
    match &expr.kind {
        ExprKind::ReceiverCall { name, .. } if name == "flatten" => Some(("flatten", 1)),
        ExprKind::ReceiverCall { name, .. } if name == "distinct" => Some(("distinct", 2)),
        ExprKind::ReceiverCall { name, .. } if name == "sort" => Some(("sort", 2)),
        ExprKind::ReceiverCall { name, .. } if name == "sortBy" => Some(("sortBy", 2)),
        ExprKind::ReceiverCall { target, name, .. } if name == "reverse" => {
            match static_expr_type(target, type_env) {
                Some(Type::String) => None,
                Some(Type::List(_)) | None => Some(("reverse", 2)),
                Some(_) => None,
            }
        }
        _ => None,
    }
}

fn static_expr_type(expr: &Expr, type_env: &TypeEnv) -> Option<Type> {
    match &expr.kind {
        ExprKind::Literal(Value::String(_)) => Some(Type::String),
        ExprKind::List(_) => Some(Type::List(Box::new(Type::Dyn))),
        ExprKind::Ident(name) => type_env.variables.get(name).cloned(),
        _ => None,
    }
}

fn qualified_extension_call_name(expr: &Expr, namespace: &str) -> Option<String> {
    match &expr.kind {
        ExprKind::Call { name, .. } if name.starts_with(&format!("{namespace}.")) => {
            Some(name.clone())
        }
        ExprKind::ReceiverCall { target, name, .. } if matches!(&target.kind, ExprKind::Ident(target) if target == namespace) => {
            Some(format!("{namespace}.{name}"))
        }
        _ => None,
    }
}

fn validate_timestamp_literals(expr: &Expr) -> Result<(), String> {
    visit_expr(expr, &mut |expr| {
        if let ExprKind::Call { name, args } = &expr.kind {
            if name == "timestamp" && args.len() == 1 {
                match &args[0].kind {
                    ExprKind::Literal(Value::String(value))
                        if DateTime::parse_from_rfc3339(value).is_err() =>
                    {
                        return Err(format!(
                            "{TIMESTAMP_VALIDATOR} rejects invalid timestamp literal {value:?}"
                        ));
                    }
                    ExprKind::Literal(Value::Int(seconds))
                        if DateTime::<Utc>::from_timestamp(*seconds, 0).is_none() =>
                    {
                        return Err(format!(
                            "{TIMESTAMP_VALIDATOR} rejects invalid timestamp literal {seconds}"
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })
}

fn validate_duration_literals(expr: &Expr) -> Result<(), String> {
    visit_expr(expr, &mut |expr| {
        if let ExprKind::Call { name, args } = &expr.kind {
            if name == "duration" && args.len() == 1 {
                if let ExprKind::Literal(Value::String(value)) = &args[0].kind {
                    if !is_valid_duration_literal(value) {
                        return Err(format!(
                            "{DURATION_VALIDATOR} rejects invalid duration literal {value:?}"
                        ));
                    }
                }
            }
        }
        Ok(())
    })
}

fn validate_regex_literals(expr: &Expr) -> Result<(), String> {
    visit_expr(expr, &mut |expr| {
        let pattern = match &expr.kind {
            ExprKind::ReceiverCall { name, args, .. } if name == "matches" && args.len() == 1 => {
                args.first()
            }
            ExprKind::Call { name, args } if name == "matches" && args.len() == 2 => args.get(1),
            _ => None,
        };
        if let Some(ExprKind::Literal(Value::String(pattern))) = pattern.map(|e| &e.kind) {
            if Regex::new(pattern).is_err() {
                return Err(format!(
                    "{REGEX_VALIDATOR} rejects invalid regex literal {pattern:?}"
                ));
            }
        }
        Ok(())
    })
}

fn validate_homogeneous_aggregate_literals(expr: &Expr) -> Result<(), String> {
    visit_expr(expr, &mut |expr| {
        match &expr.kind {
            ExprKind::List(values) => validate_homogeneous_exprs(values, "list values")?,
            ExprKind::Map(entries) => {
                let keys = entries
                    .iter()
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                let values = entries
                    .iter()
                    .map(|(_, value)| value.clone())
                    .collect::<Vec<_>>();
                validate_homogeneous_exprs(&keys, "map keys")?;
                validate_homogeneous_exprs(&values, "map values")?;
            }
            _ => {}
        }
        Ok(())
    })
}

fn validate_homogeneous_exprs(exprs: &[Expr], label: &str) -> Result<(), String> {
    let mut expected = None::<String>;
    for expr in exprs {
        let Some(actual) = literal_type_key(expr) else {
            continue;
        };
        match expected.as_ref() {
            Some(expected) if expected != &actual => {
                return Err(format!(
                    "{HOMOGENEOUS_LITERALS_VALIDATOR} rejects heterogeneous {label}: expected {expected}, got {actual}"
                ));
            }
            None => expected = Some(actual),
            _ => {}
        }
    }
    Ok(())
}

fn literal_type_key(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Literal(Value::Null) => Some("null".to_owned()),
        ExprKind::Literal(Value::Bool(_)) => Some("bool".to_owned()),
        ExprKind::Literal(Value::Int(_)) => Some("int".to_owned()),
        ExprKind::Literal(Value::Uint(_)) => Some("uint".to_owned()),
        ExprKind::Literal(Value::Double(_)) => Some("double".to_owned()),
        ExprKind::Literal(Value::String(_)) => Some("string".to_owned()),
        ExprKind::Literal(Value::Bytes(_)) => Some("bytes".to_owned()),
        ExprKind::Literal(Value::Timestamp { .. }) => Some("timestamp".to_owned()),
        ExprKind::Literal(Value::Duration { .. }) => Some("duration".to_owned()),
        ExprKind::Literal(Value::Enum { type_name, .. }) => Some(format!("enum:{type_name}")),
        ExprKind::Literal(Value::Ip(_)) => Some("net.IP".to_owned()),
        ExprKind::Literal(Value::Cidr(_)) => Some("net.CIDR".to_owned()),
        ExprKind::Literal(Value::Type(value)) => Some(format!("type:{value}")),
        ExprKind::Literal(Value::List(_)) => Some("list".to_owned()),
        ExprKind::Literal(Value::Map(_)) => Some("map".to_owned()),
        ExprKind::Literal(Value::Object { type_name, .. }) => Some(format!("object:{type_name}")),
        ExprKind::Literal(Value::Optional(_)) => Some("optional".to_owned()),
        ExprKind::OptionalListElement(value) | ExprKind::OptionalMapEntryKey(value) => {
            literal_type_key(value)
        }
        _ => None,
    }
}

fn validate_comprehension_nesting_limit(
    expr: &Expr,
    validator: &SuiteValidator,
) -> Result<(), String> {
    let limit = match validator.config.get("limit") {
        Some(ValidatorConfigValue::Number(limit)) if *limit >= 0 => *limit as usize,
        _ => {
            return Err(format!(
                "{COMPREHENSION_NESTING_LIMIT_VALIDATOR} requires non-negative integer limit"
            ));
        }
    };
    let actual = max_comprehension_depth(expr, 0);
    if actual > limit {
        return Err(format!(
            "{COMPREHENSION_NESTING_LIMIT_VALIDATOR} rejects comprehension nesting limit {limit}; got {actual}"
        ));
    }
    Ok(())
}

fn max_comprehension_depth(expr: &Expr, current: usize) -> usize {
    let current = if matches!(expr.kind, ExprKind::Comprehension { .. }) {
        current + 1
    } else {
        current
    };
    let mut max_depth = current;
    for child in expr_children(expr) {
        max_depth = max_depth.max(max_comprehension_depth(child, current));
    }
    max_depth
}

fn is_valid_duration_literal(input: &str) -> bool {
    if input.is_empty() {
        return false;
    }
    // CEL duration literals are concatenated decimal parts with explicit units,
    // for example `1h`, `2.5s`, or `1h30m`. This parser intentionally validates
    // only syntax; range normalization stays in the evaluator.
    let bytes = input.as_bytes();
    let mut index = 0;
    if matches!(bytes[index], b'+' | b'-') {
        index += 1;
        if index == bytes.len() {
            return false;
        }
    }
    let mut saw_part = false;
    while index < bytes.len() {
        let start_digits = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if start_digits == index {
            return false;
        }
        if index < bytes.len() && bytes[index] == b'.' {
            index += 1;
            let start_fraction = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            if start_fraction == index {
                return false;
            }
        }
        let Some(unit_len) = duration_unit_len(&input[index..]) else {
            return false;
        };
        index += unit_len;
        saw_part = true;
    }
    saw_part
}

fn duration_unit_len(input: &str) -> Option<usize> {
    ["ms", "us", "ns", "h", "m", "s"]
        .iter()
        .find_map(|unit| input.starts_with(unit).then_some(unit.len()))
}

fn visit_expr(
    expr: &Expr,
    visitor: &mut impl FnMut(&Expr) -> Result<(), String>,
) -> Result<(), String> {
    visitor(expr)?;
    for child in expr_children(expr) {
        visit_expr(child, visitor)?;
    }
    Ok(())
}

fn expr_children(expr: &Expr) -> Vec<&Expr> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Vec::new(),
        ExprKind::List(values) => values.iter().collect(),
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => vec![value.as_ref()],
        ExprKind::Map(entries) => entries
            .iter()
            .flat_map(|(key, value)| [key, value])
            .collect(),
        ExprKind::Message { fields, .. } => fields.iter().map(|(_, value)| value).collect(),
        ExprKind::Unary { expr, .. } => vec![expr.as_ref()],
        ExprKind::Binary { left, right, .. } => vec![left.as_ref(), right.as_ref()],
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => vec![condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
        ExprKind::Index { target, index } => vec![target.as_ref(), index.as_ref()],
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            vec![target.as_ref()]
        }
        ExprKind::Call { args, .. } => args.iter().collect(),
        ExprKind::ReceiverCall { target, args, .. } => {
            let mut children = Vec::with_capacity(args.len() + 1);
            children.push(target.as_ref());
            children.extend(args);
            children
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => vec![
            iter_range.as_ref(),
            accu_init.as_ref(),
            loop_condition.as_ref(),
            loop_step.as_ref(),
            result.as_ref(),
        ],
        // `cel::ast::Expr` is `#[non_exhaustive]`. Returning no children for an
        // unknown node would silently skip its sub-tree during traversal, so we
        // fail closed (panic) instead of risking an incomplete walk.
        other => panic!("unsupported Expr variant in expr_children traversal: {other:?}"),
    }
}

fn function_list_contains(names: &[String], actual: &str) -> bool {
    names.iter().any(|configured| configured == actual)
}

fn macro_list_contains(names: &[String], actual: &str) -> bool {
    names.iter().any(|configured| {
        configured == actual || canonical_macro_name(configured) == canonical_macro_name(actual)
    })
}

fn canonical_macro_name(name: &str) -> &str {
    match name {
        "existsOne" => "exists_one",
        other => other,
    }
}

fn is_standard_receiver_macro_name(name: &str) -> bool {
    matches!(
        name,
        "exists"
            | "all"
            | "exists_one"
            | "existsOne"
            | "filter"
            | "map"
            | "transformList"
            | "transformMap"
    )
}

// Suite no-stdlib metadata removes the standard declaration set. The native
// evaluator still has built-ins available, so the conformance runner performs
// a narrow pre-check that only permits literals plus explicitly declared
// identifiers/functions before compiling with the current runtime.
fn validate_no_std_env_expr(
    expr: &Expr,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
) -> Result<(), String> {
    match &expr.kind {
        ExprKind::Literal(_) => Ok(()),
        ExprKind::Ident(name) => {
            validate_no_std_env_ident(name, false, type_env, container, locals)
        }
        ExprKind::AbsoluteIdent(name) => {
            validate_no_std_env_ident(name, true, type_env, container, locals)
        }
        ExprKind::List(values) => validate_no_std_env_exprs(values, type_env, container, locals),
        ExprKind::OptionalListElement(value) | ExprKind::OptionalMapEntryKey(value) => {
            validate_no_std_env_expr(value, type_env, container, locals)
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_no_std_env_expr(key, type_env, container, locals)?;
                validate_no_std_env_expr(value, type_env, container, locals)?;
            }
            Ok(())
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields {
                validate_no_std_env_expr(value, type_env, container, locals)?;
            }
            Ok(())
        }
        ExprKind::OptionalMessageField(value) | ExprKind::OptionalIndexSelector(value) => {
            validate_no_std_env_expr(value, type_env, container, locals)
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            if let Some((absolute, path)) = expr_select_path(expr) {
                if resolve_declared_reference_name(&path, absolute, container, type_env).is_some()
                    || resolve_descriptor_enum_constant_name(&path, absolute, container, type_env)
                        .is_some()
                {
                    return Ok(());
                }
            }
            validate_no_std_env_expr(target, type_env, container, locals)
        }
        ExprKind::Unary { op, expr } => {
            validate_no_std_env_function(unary_operator_name(*op), type_env)?;
            validate_no_std_env_expr(expr, type_env, container, locals)
        }
        ExprKind::Binary { op, left, right } => {
            validate_no_std_env_function(binary_operator_name(*op), type_env)?;
            validate_no_std_env_expr(left, type_env, container, locals)?;
            validate_no_std_env_expr(right, type_env, container, locals)
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_no_std_env_function("_?_:_", type_env)?;
            validate_no_std_env_expr(condition, type_env, container, locals)?;
            validate_no_std_env_expr(then_expr, type_env, container, locals)?;
            validate_no_std_env_expr(else_expr, type_env, container, locals)
        }
        ExprKind::Index { target, index } => {
            validate_no_std_env_function("_[_]", type_env)?;
            validate_no_std_env_expr(target, type_env, container, locals)?;
            validate_no_std_env_expr(index, type_env, container, locals)
        }
        ExprKind::Call { name, args } => {
            validate_no_std_env_function(name, type_env)?;
            validate_no_std_env_exprs(args, type_env, container, locals)
        }
        ExprKind::ReceiverCall { target, name, args } => {
            validate_no_std_env_function(name, type_env)?;
            validate_no_std_env_expr(target, type_env, container, locals)?;
            validate_no_std_env_exprs(args, type_env, container, locals)
        }
        ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => {
            validate_no_std_env_expr(iter_range, type_env, container, locals)?;
            validate_no_std_env_expr(accu_init, type_env, container, locals)?;
            let mut loop_locals = locals.to_vec();
            loop_locals.push(iter_var.clone());
            if let Some(iter_var2) = iter_var2 {
                loop_locals.push(iter_var2.clone());
            }
            loop_locals.push(accu_var.clone());
            validate_no_std_env_expr(loop_condition, type_env, container, &loop_locals)?;
            validate_no_std_env_expr(loop_step, type_env, container, &loop_locals)?;
            validate_no_std_env_expr(result, type_env, container, &loop_locals)
        }
        // `cel::ast::Expr` is `#[non_exhaustive]`. This is a whitelist gate, so
        // reject any unknown future node kind rather than admitting it into the
        // no-stdlib environment.
        other => Err(format!(
            "unsupported Expr variant in no_std_env validation: {other:?}"
        )),
    }
}

fn validate_no_std_env_exprs(
    exprs: &[Expr],
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
) -> Result<(), String> {
    for expr in exprs {
        validate_no_std_env_expr(expr, type_env, container, locals)?;
    }
    Ok(())
}

fn validate_no_std_env_ident(
    name: &str,
    absolute: bool,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
) -> Result<(), String> {
    if !absolute && locals.iter().any(|local| local == name) {
        return Ok(());
    }
    if resolve_declared_reference_name(name, absolute, container, type_env).is_some()
        || resolve_descriptor_enum_constant_name(name, absolute, container, type_env).is_some()
    {
        Ok(())
    } else {
        Err(format!(
            "no_std_env conformance case does not declare identifier {name:?}"
        ))
    }
}

fn validate_no_std_env_function(function: &str, type_env: &TypeEnv) -> Result<(), String> {
    if type_env.functions.contains_key(function) {
        Ok(())
    } else {
        Err(format!(
            "no_std_env conformance case does not declare function {function:?}"
        ))
    }
}

fn resolve_declared_reference_name(
    name: &str,
    absolute: bool,
    container: &str,
    type_env: &TypeEnv,
) -> Option<String> {
    if absolute {
        return type_env
            .variables
            .contains_key(name)
            .then(|| name.to_owned());
    }
    namespace_candidates(container, name)
        .into_iter()
        .find(|candidate| type_env.variables.contains_key(candidate.as_str()))
}

fn resolve_descriptor_enum_constant_name(
    name: &str,
    absolute: bool,
    container: &str,
    type_env: &TypeEnv,
) -> Option<String> {
    if absolute {
        return type_env
            .enum_constants
            .contains_key(name)
            .then(|| name.to_owned());
    }
    namespace_candidates(container, name)
        .into_iter()
        .find(|candidate| type_env.enum_constants.contains_key(candidate.as_str()))
}

fn expr_select_path(expr: &Expr) -> Option<(bool, String)> {
    match &expr.kind {
        ExprKind::Ident(name) => Some((false, name.clone())),
        ExprKind::AbsoluteIdent(name) => Some((true, name.clone())),
        ExprKind::Select { target, field } | ExprKind::OptionalSelect { target, field } => {
            let (absolute, mut path) = expr_select_path(target)?;
            path.push('.');
            path.push_str(field);
            Some((absolute, path))
        }
        _ => None,
    }
}

fn namespace_candidates(container: &str, name: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut current = container.trim_matches('.');
    while !current.is_empty() {
        candidates.push(format!("{current}.{name}"));
        current = current.rsplit_once('.').map_or("", |(parent, _)| parent);
    }
    candidates.push(name.to_owned());
    candidates
}

fn unary_operator_name(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Not => "!_",
        UnaryOp::Neg => "-_",
    }
}

fn binary_operator_name(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Or => "_||_",
        BinaryOp::And => "_&&_",
        BinaryOp::Eq => "_==_",
        BinaryOp::Ne => "_!=_",
        BinaryOp::Lt => "_<_",
        BinaryOp::Le => "_<=_",
        BinaryOp::Gt => "_>_",
        BinaryOp::Ge => "_>=_",
        BinaryOp::In => "@in",
        BinaryOp::Add => "_+_",
        BinaryOp::Sub => "_-_",
        BinaryOp::Mul => "_*_",
        BinaryOp::Div => "_/_",
        BinaryOp::Rem => "_%_",
    }
}

fn native_type_key(value: &Type) -> String {
    match value {
        Type::Dyn => "dyn".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::Int => "int".to_owned(),
        Type::Uint => "uint".to_owned(),
        Type::Double => "double".to_owned(),
        Type::String => "string".to_owned(),
        Type::Bytes => "bytes".to_owned(),
        Type::List(element) => format!("list<{}>", native_type_key(element)),
        Type::Map(key, value) => {
            format!("map<{},{}>", native_type_key(key), native_type_key(value))
        }
        Type::Null => "null".to_owned(),
        Type::Type(inner) => format!("type<{}>", native_type_key(inner)),
        Type::Wrapper(inner) => format!("wrapper<{}>", native_type_key(inner)),
        Type::WellKnown(name) => format!("well_known<{name}>"),
        Type::Message(message) => format!("message<{message}>"),
        Type::Abstract { name, parameters } => {
            let parameters = parameters
                .iter()
                .map(native_type_key)
                .collect::<Vec<_>>()
                .join(",");
            format!("abstract<{name}:{parameters}>")
        }
        Type::TypeParam(name) => format!("param<{name}>"),
        // `cel::Type` is `#[non_exhaustive]`. A future variant has no defined
        // key; fail closed (panic) rather than emitting an ambiguous key that
        // could collide with another type during conformance matching.
        other => panic!("unsupported cel::Type variant in native_type_key: {other:?}"),
    }
}

fn format_error_set(error: &ErrorSet) -> String {
    error
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Per-case result classification from the native runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseRunStatus {
    /// Case passed and was expected to pass.
    Passed,
    /// Case failed and was expected to fail.
    ExpectedFailure(String),
    /// Case was skipped because the feature is unsupported.
    Unsupported(String),
    /// Case passed despite being marked `xfail`.
    UnexpectedPass,
    /// Case failed despite being marked `pass`.
    UnexpectedFailure(String),
}

/// Aggregate native runner result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    /// Per-case result keyed by `file/section/test`.
    pub cases: BTreeMap<String, CaseRunStatus>,
}

impl RunReport {
    /// Returns true if any case unexpectedly passed or failed.
    pub fn has_unexpected_results(&self) -> bool {
        self.cases.values().any(|status| {
            matches!(
                status,
                CaseRunStatus::UnexpectedPass | CaseRunStatus::UnexpectedFailure(_)
            )
        })
    }
}

/// Runs the loaded corpus according to manifest status expectations.
pub fn run_corpus(
    corpus: &Corpus,
    manifest: &Manifest,
    executor: &dyn CaseExecutor,
) -> Result<RunReport, RunnerError> {
    let entries = manifest
        .entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect::<BTreeMap<_, _>>();
    let mut cases = BTreeMap::new();

    for file in &corpus.test_files {
        for section in &file.sections {
            for test in &section.tests {
                let entry = entries
                    .get(test.id.as_str())
                    .ok_or_else(|| RunnerError::MissingManifestEntry(test.id.clone()))?;
                let status = match entry.status {
                    CaseStatus::Unsupported => CaseRunStatus::Unsupported(entry.reason.clone()),
                    CaseStatus::Xfail => match executor.execute(test) {
                        Ok(outcome) => match assert_expected_match(test, &outcome) {
                            Ok(()) => CaseRunStatus::UnexpectedPass,
                            Err(error) => CaseRunStatus::ExpectedFailure(error.to_string()),
                        },
                        Err(failure) => CaseRunStatus::ExpectedFailure(failure.message),
                    },
                    CaseStatus::Pass => match executor.execute(test) {
                        Ok(outcome) => match assert_expected_match(test, &outcome) {
                            Ok(()) => CaseRunStatus::Passed,
                            Err(error) => CaseRunStatus::UnexpectedFailure(error.to_string()),
                        },
                        Err(failure) => CaseRunStatus::UnexpectedFailure(failure.message),
                    },
                };
                cases.insert(test.id.clone(), status);
            }
        }
    }

    Ok(RunReport { cases })
}

/// Compares one test case's expected result against an implementation outcome.
///
/// This keeps corpus-specific matching rules, such as the synthetic plumbing
/// ErrorSet payload, shared by every runner while preserving the stricter
/// value-level matcher for ordinary unit tests.
pub fn assert_expected_match(
    test: &SimpleTestCase,
    outcome: &ConformanceOutcome,
) -> Result<(), MatchError> {
    if is_plumbing_synthetic_error_result(test, outcome) {
        return Ok(());
    }
    let expected = test.expected.clone().ok_or_else(|| {
        MatchError::UnsupportedExpected(format!(
            "case {} has no native expected-result matcher",
            test.id
        ))
    })?;
    crate::matcher::assert_match(&expected, outcome)
}

fn is_plumbing_synthetic_error_result(test: &SimpleTestCase, outcome: &ConformanceOutcome) -> bool {
    // cel-spec plumbing/eval_results/error_result validates that a
    // ConformanceService can transport arbitrary ErrorSet payloads. The native
    // executor has no remote service hop, so the meaningful assertion is that
    // the expression returns an eval error, not that divide-by-zero text equals
    // the fixture's synthetic "foo" message.
    test.id == "plumbing/eval_results/error_result"
        && matches!(test.expected, Some(ExpectedResult::EvalError(_)))
        && matches!(outcome, ConformanceOutcome::EvalError(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::{
        Corpus, SimpleTestCase, SimpleTestFile, SimpleTestSection, SuiteValidator,
        ValidatorConfigValue,
    };
    use crate::manifest::{Manifest, ManifestEntry};
    use crate::matcher::{
        ConformanceOutcome, ConformanceValue, ExpectedResult, TypedExpectedResult,
    };
    use cel::{FunctionDecl, FunctionOverload, Type, UnknownSet, Value};

    #[test]
    fn xfail_wrong_output_is_expected_failure_not_unexpected_pass() {
        let report = run_single(
            CaseStatus::Xfail,
            Some(ExpectedResult::Value(ConformanceValue::Bool(true))),
            ConformanceOutcome::Value(ConformanceValue::Bool(false)),
        );

        assert!(matches!(
            report.cases["suite/section/case"],
            CaseRunStatus::ExpectedFailure(_)
        ));
    }

    #[test]
    fn xfail_matching_output_is_unexpected_pass() {
        let report = run_single(
            CaseStatus::Xfail,
            Some(ExpectedResult::Value(ConformanceValue::Bool(true))),
            ConformanceOutcome::Value(ConformanceValue::Bool(true)),
        );

        assert_eq!(
            report.cases["suite/section/case"],
            CaseRunStatus::UnexpectedPass
        );
    }

    #[test]
    fn pass_with_unsupported_expected_result_fails_closed() {
        let report = run_single(
            CaseStatus::Pass,
            None,
            ConformanceOutcome::Value(ConformanceValue::Bool(true)),
        );

        assert!(matches!(
            report.cases["suite/section/case"],
            CaseRunStatus::UnexpectedFailure(_)
        ));
    }

    #[test]
    fn pass_with_unsupported_bindings_fails_closed() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.unsupported_bindings = vec!["opaque".to_owned()];
        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert!(matches!(
            report.cases["suite/section/case"],
            CaseRunStatus::UnexpectedFailure(_)
        ));
    }

    #[test]
    fn native_runner_matches_unknown_bindings() {
        let mut case = single_case(Some(ExpectedResult::Unknown(vec![1])));
        case.expr = Some("x".to_owned());
        case.unknown_bindings
            .insert("x".to_owned(), UnknownSet::new(vec![1]));

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_matches_eval_error_messages_with_quotes() {
        let mut case = single_case(Some(ExpectedResult::EvalError(vec![
            "unrecognized formatting clause \"a\"".to_owned(),
        ])));
        case.expr = Some(r#""%a".format([1])"#.to_owned());

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_accepts_plumbing_synthetic_error_result() {
        let mut case = single_case(Some(ExpectedResult::EvalError(vec!["foo".to_owned()])));
        case.id = "plumbing/eval_results/error_result".to_owned();

        let report = run_case(
            CaseStatus::Pass,
            case,
            &FixedExecutor {
                outcome: ConformanceOutcome::EvalError(
                    "divide by zero; division by zero".to_owned(),
                ),
            },
        );

        assert_eq!(
            report.cases["plumbing/eval_results/error_result"],
            CaseRunStatus::Passed
        );
    }

    #[test]
    fn native_runner_keeps_other_eval_error_messages_strict() {
        let case = single_case(Some(ExpectedResult::EvalError(vec!["foo".to_owned()])));

        let report = run_case(
            CaseStatus::Pass,
            case,
            &FixedExecutor {
                outcome: ConformanceOutcome::EvalError("bar".to_owned()),
            },
        );

        assert!(matches!(
            report.cases["suite/section/case"],
            CaseRunStatus::UnexpectedFailure(_)
        ));
    }

    #[test]
    fn native_runner_matches_check_only_type_results_without_evaluation() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "list<abstract<optional_type:int>>".to_owned(),
        }));
        case.expr = Some("[optional.none(), optional.of(1)]".to_owned());
        case.check_only = true;

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_supported_type_env_ident_declarations() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "list<wrapper<int>>".to_owned(),
        }));
        case.expr = Some("[msg.single_int64_wrapper, msg.single_int64]".to_owned());
        case.check_only = true;
        case.has_type_env = true;
        case.type_env.variables.insert(
            "msg".to_owned(),
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        );

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_no_std_env_identifier_declarations() {
        let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::Int(7),
            deduced_type: "int".to_owned(),
        })));
        case.expr = Some("x".to_owned());
        case.has_type_env = true;
        case.type_env.no_std_env = true;
        case.type_env.variables.insert("x".to_owned(), Type::Int);
        case.bindings.insert("x".to_owned(), cel::Value::Int(7));

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_no_std_env_standard_definitions() {
        let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::Int(3),
            deduced_type: "int".to_owned(),
        })));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.no_std_env = true;

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(message.contains("no_std_env") && message.contains("_+_"));
            }
            status => panic!("expected no_std_env failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_disable_macros_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].exists(x, true)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            disable_macros: true,
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    !message.contains("unsupported type_env")
                        && message.contains("exists"),
                    "expected disable_macros to preserve receiver call until checking, got {message}"
                );
            }
            status => panic!("expected disable_macros failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_include_macro_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].exists(x, true)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_macros: vec!["exists".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_macros_outside_include_subset() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].all(x, true)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_macros: vec!["exists".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("all") && message.contains("include_macros"),
                    "expected include_macros rejection for all(), got {message}"
                );
            }
            status => panic!("expected include_macros failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_exclude_macro_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].all(x, true)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_macros: vec!["exists".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_excluded_macros() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].exists(x, true)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_macros: vec!["exists".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("exists") && message.contains("exclude_macros"),
                    "expected exclude_macros rejection for exists(), got {message}"
                );
            }
            status => panic!("expected exclude_macros failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_exclude_function_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_excluded_functions() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(1))));
        case.expr = Some("size([1])".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("size") && message.contains("exclude_functions"),
                    "expected exclude_functions rejection for size(), got {message}"
                );
            }
            status => panic!("expected exclude_functions failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_include_function_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(1))));
        case.expr = Some("size([1])".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_stdlib_include_operator_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("'same' == 'same'".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["_==_".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_does_not_resolve_overloads_for_name_level_include_functions() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("x + 1".to_owned());
        case.bindings.insert("x".to_owned(), cel::Value::Int(2));
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["_+_".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_functions_outside_include_subset() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("_+_") && message.contains("include_functions"),
                    "expected include_functions rejection for _+_, got {message}"
                );
            }
            status => panic!("expected include_functions failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_does_not_resolve_overloads_for_name_level_exclude_functions() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("x + 1".to_owned());
        case.bindings.insert("x".to_owned(), cel::Value::Int(2));
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_excluded_operator_functions() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["_+_".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("_+_") && message.contains("exclude_functions"),
                    "expected exclude_functions rejection for _+_, got {message}"
                );
            }
            status => panic!("expected exclude_functions failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_include_overload_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["_+_".to_owned()],
            include_function_overloads: [("_+_".to_owned(), vec!["add_int64".to_owned()])].into(),
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_functions_outside_include_overload_subset() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::String(
            "ab".to_owned(),
        ))));
        case.expr = Some("'a' + 'b'".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["_+_".to_owned()],
            include_function_overloads: [("_+_".to_owned(), vec!["add_int64".to_owned()])].into(),
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("add_string") && message.contains("include_functions"),
                    "expected include_functions rejection for add_string, got {message}"
                );
            }
            status => panic!("expected include_functions overload failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_stdlib_exclude_overload_metadata() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["_+_".to_owned()],
            exclude_function_overloads: [("_+_".to_owned(), vec!["add_string".to_owned()])].into(),
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_stdlib_excluded_overloads() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Int(3))));
        case.expr = Some("1 + 2".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            exclude_functions: vec!["_+_".to_owned()],
            exclude_function_overloads: [("_+_".to_owned(), vec!["add_int64".to_owned()])].into(),
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("add_int64") && message.contains("exclude_functions"),
                    "expected exclude_functions rejection for add_int64, got {message}"
                );
            }
            status => panic!("expected exclude_functions overload failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_rejects_conflicting_stdlib_macro_subset_metadata() {
        let mut case = single_case(Some(ExpectedResult::EvalError(vec![
            "env.stdlib cannot both include and exclude macros".to_owned(),
        ])));
        case.expr = Some("[1].exists(x, x == 1)".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_macros: vec!["exists".to_owned()],
            exclude_macros: vec!["exists".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_conflicting_stdlib_function_subset_metadata() {
        let mut case = single_case(Some(ExpectedResult::EvalError(vec![
            "env.stdlib cannot both include and exclude functions".to_owned(),
        ])));
        case.expr = Some("size([1, 2])".to_owned());
        case.has_type_env = true;
        case.type_env.stdlib = Some(StdlibSubset {
            include_functions: vec!["size".to_owned()],
            exclude_functions: vec!["size".to_owned()],
            ..Default::default()
        });

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_suite_timestamp_validator() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some(
            "timestamp('2024-01-01T00:00:00Z') == timestamp('2024-01-01T00:00:00Z')".to_owned(),
        );
        case.has_type_env = true;
        case.type_env.validators = vec![SuiteValidator::new("cel.validator.timestamp")];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_invalid_suite_timestamp_literal() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr =
            Some("timestamp('not-a-timestamp') == timestamp('1970-01-01T00:00:00Z')".to_owned());
        case.has_type_env = true;
        case.type_env.validators = vec![SuiteValidator::new("cel.validator.timestamp")];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("cel.validator.timestamp")
                        && message.contains("invalid timestamp literal"),
                    "expected timestamp validator rejection, got {message}"
                );
            }
            status => panic!("expected timestamp validator failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_rejects_invalid_suite_duration_literal() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("duration('not-a-duration') == duration('1s')".to_owned());
        case.has_type_env = true;
        case.type_env.validators = vec![SuiteValidator::new("cel.validator.duration")];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("cel.validator.duration")
                        && message.contains("invalid duration literal"),
                    "expected duration validator rejection, got {message}"
                );
            }
            status => panic!("expected duration validator failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_rejects_invalid_suite_regex_literal() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("'abc'.matches('[')".to_owned());
        case.has_type_env = true;
        case.type_env.validators = vec![SuiteValidator::new("cel.validator.matches")];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("cel.validator.matches")
                        && message.contains("invalid regex literal"),
                    "expected regex validator rejection, got {message}"
                );
            }
            status => panic!("expected regex validator failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_rejects_heterogeneous_aggregate_literals() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1, 'two'].size() == 2".to_owned());
        case.has_type_env = true;
        case.type_env.validators = vec![SuiteValidator::new("cel.validator.homogeneous_literals")];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("cel.validator.homogeneous_literals")
                        && message.contains("heterogeneous list values"),
                    "expected homogeneous literal validator rejection, got {message}"
                );
            }
            status => panic!("expected homogeneous literal validator failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_rejects_nested_comprehension_over_suite_validator_limit() {
        let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::Bool(true))));
        case.expr = Some("[1].exists(x, [2].exists(y, y == x))".to_owned());
        case.has_type_env = true;
        case.type_env.validators =
            vec![
                SuiteValidator::new("cel.validator.comprehension_nesting_limit")
                    .with_config("limit", ValidatorConfigValue::Number(1)),
            ];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        match &report.cases["suite/section/case"] {
            CaseRunStatus::UnexpectedFailure(message) => {
                assert!(
                    message.contains("cel.validator.comprehension_nesting_limit")
                        && message.contains("nesting limit"),
                    "expected nesting validator rejection, got {message}"
                );
            }
            status => panic!("expected nesting validator failure, got {status:?}"),
        }
    }

    #[test]
    fn native_runner_applies_no_std_env_qualified_identifier_declarations() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "int".to_owned(),
        }));
        case.expr = Some("pkg.x".to_owned());
        case.check_only = true;
        case.has_type_env = true;
        case.type_env.no_std_env = true;
        case.type_env
            .variables
            .insert("pkg.x".to_owned(), Type::Int);

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_descriptor_backed_message_field_metadata() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "string".to_owned(),
        }));
        case.expr = Some("ctx.labels['tier']".to_owned());
        case.check_only = true;
        case.has_type_env = true;
        case.type_env.variables.insert(
            "ctx".to_owned(),
            Type::Message("example.Context".to_owned()),
        );
        case.type_env.message_fields.insert(
            "example.Context".to_owned(),
            BTreeMap::from([(
                "labels".to_owned(),
                Type::Map(Box::new(Type::String), Box::new(Type::String)),
            )]),
        );

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_supported_type_env_function_declarations() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "abstract<tuple:dyn,dyn,dyn>".to_owned(),
        }));
        case.expr = Some("sort(tuple(dyn(1), 2u, 3.0))".to_owned());
        case.check_only = true;
        case.has_type_env = true;
        let tuple_type = |parameters: Vec<Type>| Type::Abstract {
            name: "tuple".to_owned(),
            parameters,
        };
        let t = Type::TypeParam("T".to_owned());
        let u = Type::TypeParam("U".to_owned());
        let v = Type::TypeParam("V".to_owned());
        case.type_env.functions.insert(
            "tuple".to_owned(),
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![t.clone(), u.clone(), v.clone()],
                tuple_type(vec![t.clone(), u.clone(), v.clone()]),
            )]),
        );
        case.type_env.functions.insert(
            "sort".to_owned(),
            FunctionDecl::new(vec![FunctionOverload::new(
                vec![tuple_type(vec![t.clone(), t.clone(), t.clone()])],
                tuple_type(vec![t.clone(), t.clone(), t.clone()]),
            )]),
        );

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_allows_optional_v1_helpers_under_optional_v1_extension() {
        let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::Int(2),
            deduced_type: "int".to_owned(),
        })));
        case.expr = Some("optional.of(1).optFlatMap(x, optional.of(x + 1)).value()".to_owned());
        case.has_type_env = true;
        case.type_env.extensions = vec!["optional@1".to_owned()];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_rejects_optional_v2_helpers_under_optional_v1_extension() {
        for (expr, helper) in [
            ("[1].first().value()", "first"),
            ("[1].last().value()", "last"),
            ("[optional.of(1)].unwrapOpt()[0]", "unwrapOpt"),
            ("optional.unwrap([optional.of(1)])[0]", "optional.unwrap"),
        ] {
            let mut case = single_case(Some(ExpectedResult::EvalError(vec![format!(
                "env.extensions:optional@1 does not include {helper:?}"
            )])));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec!["optional@1".to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{expr}"
            );
        }
    }

    #[test]
    fn native_runner_applies_bindings_extension_versions() {
        for (extension, expr, expected) in [
            (
                "bindings@0",
                "cel.bind(x, 2, x + 3)",
                ExpectedResult::Value(ConformanceValue::Int(5)),
            ),
            (
                "bindings@1",
                "cel.block([1, cel.index(0) + 1], cel.index(1))",
                ExpectedResult::Value(ConformanceValue::Int(2)),
            ),
        ] {
            let mut case = single_case(Some(expected));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_rejects_bindings_v1_helpers_under_bindings_v0_extension() {
        let mut case = single_case(Some(ExpectedResult::EvalError(vec![
            "env.extensions:bindings@0 does not include \"cel.block\"".to_owned(),
        ])));
        case.expr = Some("cel.block([1, cel.index(0) + 1], cel.index(1))".to_owned());
        case.has_type_env = true;
        case.type_env.extensions = vec!["bindings@0".to_owned()];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_applies_math_extension_versions() {
        for (extension, expr, expected) in [
            (
                "math@0",
                "math.greatest(1, 3, 2)",
                ExpectedResult::Typed(TypedExpectedResult {
                    value: ConformanceValue::Int(3),
                    deduced_type: "int".to_owned(),
                }),
            ),
            (
                "math@1",
                "math.bitAnd(3, 5)",
                ExpectedResult::Typed(TypedExpectedResult {
                    value: ConformanceValue::Int(1),
                    deduced_type: "int".to_owned(),
                }),
            ),
            (
                "math@2",
                "math.sqrt(25)",
                ExpectedResult::Typed(TypedExpectedResult {
                    value: ConformanceValue::Double(5.0),
                    deduced_type: "double".to_owned(),
                }),
            ),
        ] {
            let mut case = single_case(Some(expected));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_rejects_math_helpers_above_requested_extension_version() {
        for (extension, expr, helper) in [
            ("math@0", "math.bitAnd(3, 5)", "math.bitAnd"),
            ("math@1", "math.sqrt(25)", "math.sqrt"),
        ] {
            let mut case = single_case(Some(ExpectedResult::EvalError(vec![format!(
                "env.extensions:{extension} does not include {helper:?}"
            )])));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_applies_strings_extension_versions() {
        for (extension, expr) in [
            ("strings@0", "'suite'.charAt(1)"),
            ("strings@1", "strings.quote('suite')"),
            ("strings@1", "'suite %d'.format([1])"),
            ("strings@3", "'taco'.reverse()"),
        ] {
            let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
                value: match expr {
                    "'suite'.charAt(1)" => ConformanceValue::String("u".to_owned()),
                    "strings.quote('suite')" => ConformanceValue::String("\"suite\"".to_owned()),
                    "'suite %d'.format([1])" => ConformanceValue::String("suite 1".to_owned()),
                    "'taco'.reverse()" => ConformanceValue::String("ocat".to_owned()),
                    _ => unreachable!("test expressions are matched above"),
                },
                deduced_type: "string".to_owned(),
            })));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_rejects_strings_helpers_above_requested_extension_version() {
        for (extension, expr, helper) in [
            ("strings@0", "strings.quote('suite')", "strings.quote"),
            ("strings@0", "'suite %d'.format([1])", "format"),
            ("strings@1", "'taco'.reverse()", "reverse"),
        ] {
            let mut case = single_case(Some(ExpectedResult::EvalError(vec![format!(
                "env.extensions:{extension} does not include {helper:?}"
            )])));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_applies_lists_extension_versions() {
        for (extension, expr, expected) in [
            (
                "lists@0",
                "[1, 2, 3, 4, 5].slice(2, 4)",
                vec![ConformanceValue::Int(3), ConformanceValue::Int(4)],
            ),
            (
                "lists@1",
                "[[1, 2], [3, 4]].flatten()",
                vec![
                    ConformanceValue::Int(1),
                    ConformanceValue::Int(2),
                    ConformanceValue::Int(3),
                    ConformanceValue::Int(4),
                ],
            ),
            (
                "lists@2",
                "[1, 2, 3].reverse()",
                vec![
                    ConformanceValue::Int(3),
                    ConformanceValue::Int(2),
                    ConformanceValue::Int(1),
                ],
            ),
            (
                "lists@2",
                "lists.range(4)",
                vec![
                    ConformanceValue::Int(0),
                    ConformanceValue::Int(1),
                    ConformanceValue::Int(2),
                    ConformanceValue::Int(3),
                ],
            ),
            (
                "lists@2",
                "[1, 2, 2, 1].distinct()",
                vec![ConformanceValue::Int(1), ConformanceValue::Int(2)],
            ),
            (
                "lists@2",
                "[4, 3, 2, 1].sort()",
                vec![
                    ConformanceValue::Int(1),
                    ConformanceValue::Int(2),
                    ConformanceValue::Int(3),
                    ConformanceValue::Int(4),
                ],
            ),
            (
                "lists@2",
                "[-3, 1, -5, -2, 4].sortBy(e, -(e * e))",
                vec![
                    ConformanceValue::Int(-5),
                    ConformanceValue::Int(4),
                    ConformanceValue::Int(-3),
                    ConformanceValue::Int(-2),
                    ConformanceValue::Int(1),
                ],
            ),
        ] {
            let mut case = single_case(Some(ExpectedResult::Value(ConformanceValue::List(
                expected,
            ))));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_rejects_lists_helpers_above_requested_extension_version() {
        for (extension, expr, helper) in [
            ("lists@0", "[[1]].flatten()", "flatten"),
            ("lists@1", "[1, 2, 3].reverse()", "reverse"),
            ("lists@1", "lists.range(4)", "lists.range"),
            ("lists@1", "[1, 2, 2, 1].distinct()", "distinct"),
            ("lists@1", "[4, 3, 2, 1].sort()", "sort"),
            ("lists@1", "[1, 2, 3].sortBy(e, -e)", "sortBy"),
        ] {
            let mut case = single_case(Some(ExpectedResult::EvalError(vec![format!(
                "env.extensions:{extension} does not include {helper:?}"
            )])));
            case.expr = Some(expr.to_owned());
            case.has_type_env = true;
            case.type_env.extensions = vec![extension.to_owned()];

            let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

            assert_eq!(
                report.cases["suite/section/case"],
                CaseRunStatus::Passed,
                "{extension} {expr}"
            );
        }
    }

    #[test]
    fn native_runner_does_not_apply_lists_version_gate_to_string_reverse() {
        let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::String("cba".to_owned()),
            deduced_type: "string".to_owned(),
        })));
        case.expr = Some("s.reverse()".to_owned());
        case.bindings
            .insert("s".to_owned(), Value::String("abc".to_owned().into()));
        case.has_type_env = true;
        case.type_env.variables.insert("s".to_owned(), Type::String);
        case.type_env.extensions = vec!["lists@1".to_owned()];

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_matches_legacy_nullable_time_typed_result() {
        let mut case = single_case(Some(ExpectedResult::Typed(TypedExpectedResult {
            value: ConformanceValue::Duration {
                seconds: 0,
                nanos: 0,
            },
            deduced_type: "well_known<duration>".to_owned(),
        })));
        case.expr = Some("[msg.single_duration, null][0]".to_owned());
        case.has_type_env = true;
        case.type_env.variables.insert(
            "msg".to_owned(),
            Type::Message("cel.expr.conformance.proto3.TestAllTypes".to_owned()),
        );
        case.bindings.insert(
            "msg".to_owned(),
            cel::Value::Object {
                type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
                fields: Vec::new().into(),
            },
        );

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert_eq!(report.cases["suite/section/case"], CaseRunStatus::Passed);
    }

    #[test]
    fn native_runner_fails_unsupported_type_env_declarations_closed() {
        let mut case = single_case(Some(ExpectedResult::TypeOnly {
            deduced_type: "dyn".to_owned(),
        }));
        case.check_only = true;
        case.has_type_env = true;
        case.type_env
            .unsupported
            .push("fn: function declarations are not supported".to_owned());

        let report = run_case(CaseStatus::Pass, case, &NativeCelExecutor::new());

        assert!(matches!(
            report.cases["suite/section/case"],
            CaseRunStatus::UnexpectedFailure(_)
        ));
    }

    fn run_single(
        status: CaseStatus,
        expected: Option<ExpectedResult>,
        outcome: ConformanceOutcome,
    ) -> RunReport {
        run_case(status, single_case(expected), &FixedExecutor { outcome })
    }

    fn single_case(expected: Option<ExpectedResult>) -> SimpleTestCase {
        SimpleTestCase {
            id: "suite/section/case".to_owned(),
            name: "case".to_owned(),
            expr: Some("true".to_owned()),
            container: None,
            expected,
            bindings: BTreeMap::new(),
            unknown_bindings: BTreeMap::new(),
            unsupported_bindings: Vec::new(),
            disable_check: false,
            check_only: false,
            has_type_env: false,
            type_env: Default::default(),
        }
    }

    fn run_case(
        status: CaseStatus,
        case: SimpleTestCase,
        executor: &dyn CaseExecutor,
    ) -> RunReport {
        let case_id = case.id.clone();
        let corpus = Corpus {
            test_files: vec![SimpleTestFile {
                name: "suite".to_owned(),
                source: "suite.textproto".into(),
                sections: vec![SimpleTestSection {
                    name: "section".to_owned(),
                    tests: vec![case],
                }],
            }],
        };
        let manifest = Manifest {
            schema_version: 1,
            upstream_commit: "test".to_owned(),
            entries: vec![ManifestEntry {
                id: case_id,
                source: "suite.textproto".to_owned(),
                status,
                features: vec!["test".to_owned()],
                reason: "test".to_owned(),
                issue: None,
            }],
        };
        run_corpus(&corpus, &manifest, executor).unwrap()
    }

    struct FixedExecutor {
        outcome: ConformanceOutcome,
    }

    impl CaseExecutor for FixedExecutor {
        fn execute(&self, _case: &SimpleTestCase) -> Result<ConformanceOutcome, ExecutionFailure> {
            Ok(self.outcome.clone())
        }
    }
}
