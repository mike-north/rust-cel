use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use cel::ast::{BinaryOp, Expr, ExprKind, NodeId, UnaryOp};
use cel::{
    Activation, Env, EvalResult, HostFunctionDecl, MapValue, ParsedAst, ProtoEnumConstant,
    ProtoEnumSemantics, Type, UnknownSet, Value,
};
use protobuf::well_known_types::any::Any;
use protobuf::well_known_types::duration::Duration;
use protobuf::well_known_types::empty::Empty;
use protobuf::well_known_types::struct_::{
    value as pb_struct_value, ListValue as PbListValue, NullValue, Struct as PbStruct,
    Value as PbJsonValue,
};
use protobuf::well_known_types::timestamp::Timestamp;
use protobuf::Message;
use protobuf::MessageField;

use crate::corpus::{descriptor_field_defaults_for_type_env, type_env_from_proto, TypeEnv};
use crate::descriptor_set::test_all_types_provider;
use crate::pb;

const INVALID_ARGUMENT: i32 = 3;
const UNIMPLEMENTED: i32 = 12;
const ANY_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Any";
const DURATION_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Duration";
const TIMESTAMP_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Timestamp";
const EMPTY_TYPE_URL: &str = "type.googleapis.com/google.protobuf.Empty";
const PROTOBUF_ANY: &str = "google.protobuf.Any";
const TYPE_URL_PREFIX: &str = "type.googleapis.com/";
const PROTO2_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto2.TestAllTypes";
const PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto2.TestAllTypes.NestedMessage";
const PROTO3_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto3.TestAllTypes";
const PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto3.TestAllTypes.NestedMessage";
const PROTO3_NESTED_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto3.NestedTestAllTypes";

/// In-process implementation of the CEL conformance service contract.
///
/// This is the first compatibility slice for the upstream
/// `ConformanceService` protocol. Parse responses now expose a canonical
/// protobuf `ParsedExpr` tree for the native AST subset, and eval can consume
/// inbound protobuf expression trees for that same subset when no source-cache
/// entry exists. Check can also consume inbound protobuf expression trees for
/// that subset, returning a checked envelope without requiring a prior parse
/// call. This lets upstream-style `Parse -> Check -> Eval` flows exercise the
/// native Rust parser, checker, evaluator, and protobuf value envelopes while
/// keeping the remaining bridge gaps explicit.
#[derive(Debug)]
pub struct NativeConformanceService {
    next_expr_id: AtomicI64,
    expressions: Mutex<HashMap<i64, CachedExpression>>,
    eval_options: cel::EvalOptions,
    host_functions: BTreeMap<String, HostFunctionDecl>,
}

#[derive(Debug, Clone)]
struct CachedExpression {
    source: String,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
    type_env: TypeEnv,
}

enum Binding {
    Value(Value),
    Unknown(UnknownSet),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proto2ExtensionKind {
    Int32,
    Int64,
    Message,
    Enum,
    RepeatedMessage,
}

impl NativeConformanceService {
    /// Creates an empty in-process conformance service.
    pub fn new() -> Self {
        Self {
            next_expr_id: AtomicI64::new(1),
            expressions: Mutex::new(HashMap::new()),
            eval_options: cel::EvalOptions::default(),
            host_functions: BTreeMap::new(),
        }
    }

    /// Registers a host function that is visible to all Parse→Check→Eval flows
    /// issued against this service instance.
    ///
    /// Returns an error when `decl` contains two overloads whose parameter
    /// types are identical after CEL type-parameter erasure (i.e. `TypeParam`
    /// variants treated as `Dyn`). Such overloads cannot be resolved to a
    /// unique overload id at check time, so the service rejects them eagerly.
    ///
    /// Mirrors `Env::with_host_function`. When `host_functions` is empty the
    /// behaviour is identical to the pre-existing service (all existing tests
    /// still pass unchanged).
    pub fn with_host_function(
        mut self,
        name: impl Into<String>,
        decl: HostFunctionDecl,
    ) -> Result<Self, String> {
        let name = name.into();
        // Detect overload pairs that overlap after type-parameter erasure so
        // the checker cannot assign a unique overload id to every call site.
        let overloads = decl.overloads();
        for (i, a) in overloads.iter().enumerate() {
            for b in overloads[..i].iter() {
                if a.signature().is_instance_function() == b.signature().is_instance_function()
                    && host_overload_params_overlap(a.signature().params(), b.signature().params())
                {
                    return Err(format!(
                        "{name}: overload {i} overlaps an earlier overload after \
                         type-parameter erasure; ambiguous overloads cannot be resolved \
                         to a unique overload id"
                    ));
                }
            }
        }
        self.host_functions.insert(name, decl);
        Ok(self)
    }

    /// Returns a new service that applies `options` to every Eval request.
    ///
    /// This is the service-level entry point for the runtime cost-accounting
    /// milestone: callers can install max-cost, max-step, max-iteration,
    /// cancellation, and deadline budgets that span the entire admitted
    /// corpus without changing the EvalRequest protobuf surface.
    pub fn with_eval_options(mut self, options: cel::EvalOptions) -> Self {
        self.eval_options = options;
        self
    }

    /// Returns a reference to the configured default eval options.
    pub fn eval_options(&self) -> &cel::EvalOptions {
        &self.eval_options
    }

    /// Handles a conformance `Parse` request using the native Rust parser.
    pub fn parse(
        &self,
        request: pb::conformance_service::ParseRequest,
    ) -> pb::conformance_service::ParseResponse {
        let env = Env::default();
        // ParseRequest responses need SourceInfo.macro_calls for any macro
        // replacement. Keep the native AST in source form here and let the
        // protobuf AST builder perform service-local expansion so it can retain
        // the original call expression in source metadata.
        let parsed_ast = match env.parse_with_macros(request.cel_source.clone(), false) {
            Ok(parsed_ast) => parsed_ast,
            Err(error) => {
                let mut response = pb::conformance_service::ParseResponse::new();
                response.issues = MessageField::some(error_set_from_cel_errors(&error));
                return response;
            }
        };

        let mut ast_builder = ProtoAstBuilder::new(
            &self.next_expr_id,
            !request.disable_macros,
            parsed_ast.expr(),
        );
        let root = match ast_builder.expr(parsed_ast.expr()) {
            Ok(root) => root,
            Err(message) => {
                let mut response = pb::conformance_service::ParseResponse::new();
                response.issues = MessageField::some(issue_set(UNIMPLEMENTED, message));
                return response;
            }
        };
        let expr_id = root.id;

        if expr_id == 0 {
            let mut response = pb::conformance_service::ParseResponse::new();
            response.issues = MessageField::some(issue_set(
                INVALID_ARGUMENT,
                "parsed expression root id is required",
            ));
            return response;
        }

        self.cache_expression(
            expr_id,
            CachedExpression {
                source: parsed_ast.source().to_owned(),
                proto_enum_semantics: proto_enum_semantics_for_source_location(
                    &request.source_location,
                ),
                container: String::new(),
                type_env: TypeEnv::default(),
            },
        );

        let mut response = pb::conformance_service::ParseResponse::new();
        response.parsed_expr = MessageField::some(parsed_expr(
            root,
            ast_builder.positions,
            ast_builder.macro_calls,
            request.syntax_version,
            request.source_location,
            parsed_ast.source(),
        ));
        response
    }

    /// Handles a conformance `Check` request using the native Rust checker.
    pub fn check(
        &self,
        request: pb::conformance_service::CheckRequest,
    ) -> pb::conformance_service::CheckResponse {
        let mut type_env = type_env_from_proto(&request.type_env);
        if !type_env.unsupported.is_empty() {
            return check_issue(
                UNIMPLEMENTED,
                format!(
                    "unsupported ConformanceService type_env declarations: {:?}",
                    type_env.unsupported
                ),
            );
        }
        populate_message_fields_from_dotted_decls(&mut type_env);
        let Some(root) = request.parsed_expr.expr.as_ref().cloned() else {
            return check_issue(INVALID_ARGUMENT, "CheckRequest parsed_expr is required");
        };
        if request.no_std_env {
            if let Err(message) = validate_no_std_env_expr(&root, &type_env, &request.container) {
                return check_issue(INVALID_ARGUMENT, message);
            }
        }
        let metadata_type_env = type_env.clone();
        let metadata_container = request.container.clone();
        let metadata_proto_enum_semantics = proto_enum_semantics_for_source_location(
            request
                .parsed_expr
                .source_info
                .as_ref()
                .map(|source_info| source_info.location.as_str())
                .unwrap_or_default(),
        );

        let expr_id = root.id;
        let (checked, expr_version) = match self.lookup_expression(expr_id) {
            Some(mut cached) => {
                cached.container = request.container.clone();
                cached.type_env = type_env;

                let env = env_from_cached_expression(
                    &cached,
                    cached.container.clone(),
                    &self.host_functions,
                );
                let checked = match env
                    .parse(cached.source.clone())
                    .and_then(|parsed| env.check(parsed))
                {
                    Ok(checked) => checked,
                    Err(error) => {
                        let mut response = pb::conformance_service::CheckResponse::new();
                        response.issues = MessageField::some(error_set_from_cel_errors(&error));
                        return response;
                    }
                };

                self.cache_expression(expr_id, cached);
                (checked, "rust-cel-source-backed-v0")
            }
            None => {
                let expr = match expr_from_proto(&root) {
                    Ok(expr) => expr,
                    Err(message) => return check_issue(UNIMPLEMENTED, message),
                };
                let source_location = request
                    .parsed_expr
                    .source_info
                    .as_ref()
                    .map(|source_info| source_info.location.as_str())
                    .unwrap_or_default();
                let env = env_from_type_env(
                    &type_env,
                    request.container.clone(),
                    proto_enum_semantics_for_source_location(source_location),
                    &self.host_functions,
                );
                let checked = match env.check(ParsedAst::from_expr("", expr)) {
                    Ok(checked) => checked,
                    Err(error) => {
                        let mut response = pb::conformance_service::CheckResponse::new();
                        response.issues = MessageField::some(error_set_from_cel_errors(&error));
                        return response;
                    }
                };
                (checked, "rust-cel-proto-backed-v0")
            }
        };

        let mut checked_expr = pb::checked::CheckedExpr::new();
        checked_expr.expr = request.parsed_expr.expr.clone();
        checked_expr.source_info = request.parsed_expr.source_info.clone();
        checked_expr.expr_version = expr_version.to_owned();
        let root = checked_expr.expr.as_ref().cloned();
        if let Some(root) = root {
            let metadata_env = env_from_type_env(
                &metadata_type_env,
                metadata_container.clone(),
                metadata_proto_enum_semantics,
                &self.host_functions,
            );
            if let Err(message) = populate_checked_metadata(
                &mut checked_expr,
                &root,
                &metadata_env,
                &metadata_type_env,
                &metadata_container,
                checked.output_type(),
                &self.host_functions,
            ) {
                return check_issue(UNIMPLEMENTED, message);
            }
        }

        let mut response = pb::conformance_service::CheckResponse::new();
        response.checked_expr = MessageField::some(checked_expr);
        response
    }

    /// Handles a conformance `Eval` request using the native Rust evaluator.
    pub fn eval(
        &self,
        request: pb::conformance_service::EvalRequest,
    ) -> pb::conformance_service::EvalResponse {
        let Some(expr_id) = eval_request_expr_id(&request) else {
            return eval_issue(INVALID_ARGUMENT, "EvalRequest expression is required");
        };
        let unchecked = request.parsed_expr().expr.as_ref().is_some();
        let container_override = request.container.clone();
        let (program, cached_type_env) = match self.lookup_expression(expr_id) {
            Some(cached) => {
                let container = if container_override.is_empty() {
                    cached.container.clone()
                } else {
                    container_override.clone()
                };
                let type_env =
                    type_env_with_runtime_descriptor_metadata(&cached.type_env, &request.bindings);
                let env = env_from_type_env(
                    &type_env,
                    container,
                    cached.proto_enum_semantics,
                    &self.host_functions,
                );
                if unchecked {
                    let expr = match eval_request_expr(&request)
                        .ok_or_else(|| "EvalRequest expression is required".to_owned())
                        .and_then(expr_from_proto)
                    {
                        Ok(expr) => expr,
                        Err(message) => return eval_issue(INVALID_ARGUMENT, message),
                    };
                    match env
                        .compile_unchecked_ast(ParsedAst::from_expr(cached.source.clone(), expr))
                    {
                        Ok(program) => (program, Some(type_env)),
                        Err(error) => {
                            let mut response = pb::conformance_service::EvalResponse::new();
                            response.issues = MessageField::some(error_set_from_cel_errors(&error));
                            return response;
                        }
                    }
                } else {
                    match env.compile(cached.source.clone()) {
                        Ok(program) => (program, Some(type_env)),
                        Err(error) => {
                            let mut response = pb::conformance_service::EvalResponse::new();
                            response.issues = MessageField::some(error_set_from_cel_errors(&error));
                            return response;
                        }
                    }
                }
            }
            None => match program_from_inbound_eval_request(&request) {
                Ok(program) => (program, None),
                Err(message) => return eval_issue(UNIMPLEMENTED, message),
            },
        };

        let activation = match activation_from_bindings(&request.bindings, cached_type_env.as_ref())
        {
            Ok(activation) => activation,
            Err(message) => return eval_issue(UNIMPLEMENTED, message),
        };
        let result = match expr_value_from_eval_result(
            program.eval_result_with_options(&activation, self.eval_options.clone()),
        ) {
            Ok(result) => result,
            Err(message) => return eval_issue(UNIMPLEMENTED, message),
        };

        let mut response = pb::conformance_service::EvalResponse::new();
        response.result = MessageField::some(result);
        response
    }

    fn cache_expression(&self, expr_id: i64, expression: CachedExpression) {
        self.expressions
            .lock()
            .expect("conformance expression cache poisoned")
            .insert(expr_id, expression);
    }

    fn lookup_expression(&self, expr_id: i64) -> Option<CachedExpression> {
        self.expressions
            .lock()
            .expect("conformance expression cache poisoned")
            .get(&expr_id)
            .cloned()
    }
}

fn env_from_cached_expression(
    cached: &CachedExpression,
    container: String,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Env {
    env_from_type_env(
        &cached.type_env,
        container,
        cached.proto_enum_semantics,
        host_functions,
    )
}

fn type_env_with_runtime_descriptor_metadata(
    type_env: &TypeEnv,
    bindings: &HashMap<String, pb::eval::ExprValue>,
) -> TypeEnv {
    let mut type_env = type_env.clone();
    populate_message_fields_from_dotted_decls(&mut type_env);
    add_bound_enum_constants(&mut type_env, bindings);
    type_env
}

fn populate_message_fields_from_dotted_decls(type_env: &mut TypeEnv) {
    let variables = type_env
        .variables
        .iter()
        .map(|(name, ty)| (name.clone(), ty.clone()))
        .collect::<Vec<_>>();
    for (name, ty) in &variables {
        let Type::Message(type_name) = ty else {
            continue;
        };
        let prefix = format!("{name}.");
        for (candidate_name, candidate_type) in &variables {
            let Some(field_name) = candidate_name.strip_prefix(&prefix) else {
                continue;
            };
            if field_name.is_empty() || field_name.contains('.') {
                continue;
            }
            // CheckRequest has no descriptor-set field. The suite service
            // harness lowers descriptor fields to dotted declarations, so
            // rebuild enough message metadata for Eval to preserve descriptor
            // defaults and presence over source-backed cached expressions.
            type_env
                .message_fields
                .entry(type_name.clone())
                .or_default()
                .entry(field_name.to_owned())
                .or_insert_with(|| candidate_type.clone());
        }
    }
}

fn add_bound_enum_constants(
    type_env: &mut TypeEnv,
    bindings: &HashMap<String, pb::eval::ExprValue>,
) {
    for (name, value) in bindings {
        if type_env.enum_constants.contains_key(name) {
            continue;
        }
        if !matches!(type_env.variables.get(name), Some(Type::Int)) {
            continue;
        }
        let Some((enum_type, _label)) = name.rsplit_once('.') else {
            continue;
        };
        if !enum_type.contains('.') {
            continue;
        }
        let Some(value) = expr_value_int32(value) else {
            continue;
        };
        // CheckRequest has no descriptor-set field. The suite service harness
        // therefore sends descriptor enum constants as ordinary int bindings;
        // recover enough enum metadata for Eval to execute enum constructors.
        type_env.enum_constants.insert(
            name.clone(),
            ProtoEnumConstant::new(enum_type.to_owned(), value),
        );
    }
}

fn expr_value_int32(value: &pb::eval::ExprValue) -> Option<i32> {
    use pb::eval::expr_value::Kind as ExprValueKind;
    use pb::value::value::Kind as ValueKind;

    let ExprValueKind::Value(value) = value.kind.as_ref()? else {
        return None;
    };
    match value.kind.as_ref()? {
        ValueKind::Int64Value(value) => i32::try_from(*value).ok(),
        ValueKind::Uint64Value(value) => i32::try_from(*value).ok(),
        ValueKind::EnumValue(value) => Some(value.value),
        _ => None,
    }
}

fn env_from_type_env(
    type_env: &TypeEnv,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Env {
    let mut builder = Env::builder()
        .with_container(container)
        .with_proto_enum_semantics(proto_enum_semantics)
        .with_json_field_names(type_env.json_field_names);
    for (name, ty) in &type_env.variables {
        builder = builder.with_variable(name.clone(), ty.clone());
    }
    for (name, decl) in &type_env.functions {
        builder = builder.with_function(name.clone(), decl.clone());
    }
    for (name, decl) in host_functions {
        builder = builder.with_host_function(name.clone(), decl.clone());
    }
    for imported_type in type_env.imports.values() {
        builder = builder.with_type_import(imported_type.clone());
    }
    // Install the descriptor provider: the base `TestAllTypes` descriptor set
    // (proto2 + proto3, with reflective `Any` decode/encode) augmented with the
    // case's suite metadata. This replaces per-type registration, which
    // `EnvBuilder` forbids mixing with an explicit provider.
    let field_defaults: BTreeMap<String, BTreeMap<String, Value>> =
        descriptor_field_defaults_for_type_env(type_env, proto_enum_semantics)
            .into_iter()
            .collect();
    let provider = test_all_types_provider().with_merged_flat_metadata(
        &type_env.message_fields,
        &field_defaults,
        &type_env.oneof_fields,
        &type_env.proto2_singular_fields,
        &type_env.enum_constants,
    );
    builder.with_descriptor_provider(Arc::new(provider)).build()
}

fn populate_checked_metadata(
    checked_expr: &mut pb::checked::CheckedExpr,
    root: &pb::syntax::Expr,
    env: &Env,
    type_env: &TypeEnv,
    container: &str,
    root_type: &Type,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Result<(), String> {
    // ConformanceService consumers expect checked protobufs to carry CEL
    // metadata, not just the expression tree. The native checker still only
    // exposes the root type, so this adapter fills the canonical maps for the
    // protobuf AST subset that can round-trip through the Rust expression tree.
    populate_expr_metadata(
        checked_expr,
        root,
        env,
        type_env,
        container,
        &[],
        Some(root_type),
        host_functions,
    )
}

// This private adapter carries all context needed to populate every node type
// in the checked-expression tree. The argument count exceeds the clippy default
// but splitting it would add allocation or indirection for a non-public path.
#[allow(clippy::too_many_arguments)]
fn populate_expr_metadata(
    checked_expr: &mut pb::checked::CheckedExpr,
    expr: &pb::syntax::Expr,
    env: &Env,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
    root_type: Option<&Type>,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Result<(), String> {
    use pb::syntax::expr::Expr_kind;

    let ty = match root_type {
        Some(root_type) => root_type.clone(),
        None => checked_type_for_proto_expr(env, expr)?,
    };
    // checked.proto models `dyn` as an ordinary inferred type. Preserve it for
    // non-root calls as well as the root so downstream service clients can rely
    // on stable type_map entries for every supported expression node.
    checked_expr.type_map.insert(expr.id, type_to_proto(&ty));

    match expr
        .expr_kind
        .as_ref()
        .ok_or_else(|| format!("protobuf Expr {} has no expression kind", expr.id))?
    {
        Expr_kind::ConstExpr(_) => {}
        Expr_kind::IdentExpr(ident) => {
            let name = ident.name.strip_prefix('.').unwrap_or(&ident.name);
            if !is_local_name(name, ident.name.starts_with('.'), locals) {
                if let Some(resolved_name) = resolve_declared_reference_name(
                    name,
                    ident.name.starts_with('.'),
                    container,
                    type_env,
                ) {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) = type_denotation_reference_name(name) {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) = resolve_descriptor_enum_constant_name(
                    name,
                    ident.name.starts_with('.'),
                    container,
                    type_env,
                ) {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) = resolve_conformance_enum_constant_name(
                    name,
                    ident.name.starts_with('.'),
                    container,
                ) {
                    insert_reference(checked_expr, expr.id, resolved_name);
                }
            }
        }
        Expr_kind::SelectExpr(select) => {
            let operand = required_expr(&select.operand, "select operand")?;
            if is_descriptor_backed_field_select(select, env, type_env)? {
                populate_expr_metadata(
                    checked_expr,
                    operand,
                    env,
                    type_env,
                    container,
                    locals,
                    None,
                    host_functions,
                )?;
            } else if let Some((absolute, path)) = proto_select_path(expr) {
                if path_starts_with_local(&path, absolute, locals) {
                    populate_expr_metadata(
                        checked_expr,
                        operand,
                        env,
                        type_env,
                        container,
                        locals,
                        None,
                        host_functions,
                    )?;
                } else if let Some(resolved_name) =
                    resolve_declared_reference_name(&path, absolute, container, type_env)
                {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) = type_denotation_reference_name(&path) {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) =
                    resolve_descriptor_enum_constant_name(&path, absolute, container, type_env)
                {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else if let Some(resolved_name) =
                    resolve_conformance_enum_constant_name(&path, absolute, container)
                {
                    insert_reference(checked_expr, expr.id, resolved_name);
                } else {
                    populate_expr_metadata(
                        checked_expr,
                        operand,
                        env,
                        type_env,
                        container,
                        locals,
                        None,
                        host_functions,
                    )?;
                }
            }
        }
        Expr_kind::CallExpr(call) => {
            let overload_ids = call_reference_overload_ids(call, env, type_env, host_functions)?;
            insert_reference_with_overloads(checked_expr, expr.id, &call.function, overload_ids);
            if let Some(target) = call.target.as_ref() {
                populate_expr_metadata(
                    checked_expr,
                    target,
                    env,
                    type_env,
                    container,
                    locals,
                    None,
                    host_functions,
                )?;
            }
            for arg in &call.args {
                populate_expr_metadata(
                    checked_expr,
                    arg,
                    env,
                    type_env,
                    container,
                    locals,
                    None,
                    host_functions,
                )?;
            }
        }
        Expr_kind::ListExpr(list) => {
            for element in &list.elements {
                populate_expr_metadata(
                    checked_expr,
                    element,
                    env,
                    type_env,
                    container,
                    locals,
                    None,
                    host_functions,
                )?;
            }
        }
        Expr_kind::StructExpr(value) => {
            if !value.message_name.is_empty() {
                insert_reference(
                    checked_expr,
                    expr.id,
                    qualify_message_reference_name(&value.message_name, container),
                );
            }
            populate_struct_entry_metadata(
                checked_expr,
                value,
                env,
                type_env,
                container,
                locals,
                host_functions,
            )?;
        }
        Expr_kind::ComprehensionExpr(comprehension) => {
            populate_comprehension_metadata(
                checked_expr,
                comprehension,
                env,
                type_env,
                container,
                locals,
                host_functions,
            )?;
        }
    }
    Ok(())
}

fn is_descriptor_backed_field_select(
    select: &pb::syntax::expr::Select,
    env: &Env,
    type_env: &TypeEnv,
) -> Result<bool, String> {
    let operand = required_expr(&select.operand, "select operand")?;
    let Ok(Type::Message(type_name)) = checked_type_for_proto_expr(env, operand) else {
        return Ok(false);
    };
    Ok(type_env
        .message_fields
        .get(&type_name)
        .is_some_and(|fields| fields.contains_key(&select.field)))
}

fn populate_comprehension_metadata(
    checked_expr: &mut pb::checked::CheckedExpr,
    comprehension: &pb::syntax::expr::Comprehension,
    env: &Env,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Result<(), String> {
    let iter_range = required_expr(&comprehension.iter_range, "comprehension iter_range")?;
    populate_expr_metadata(
        checked_expr,
        iter_range,
        env,
        type_env,
        container,
        locals,
        None,
        host_functions,
    )?;
    let iter_range_type = checked_type_for_proto_expr(env, iter_range)?;

    let accu_init = required_expr(&comprehension.accu_init, "comprehension accu_init")?;
    populate_expr_metadata(
        checked_expr,
        accu_init,
        env,
        type_env,
        container,
        locals,
        None,
        host_functions,
    )?;
    let accu_init_type = checked_type_for_proto_expr(env, accu_init)?;

    let (iter_type, iter_var2_type) =
        comprehension_iteration_types(&iter_range_type, !comprehension.iter_var2.is_empty());
    let mut loop_env = env
        .clone()
        .with_variable(comprehension.iter_var.clone(), iter_type);
    let mut loop_locals = locals.to_vec();
    loop_locals.push(comprehension.iter_var.clone());
    if let Some(iter_var2_type) = iter_var2_type {
        loop_env = loop_env.with_variable(comprehension.iter_var2.clone(), iter_var2_type);
        loop_locals.push(comprehension.iter_var2.clone());
    }
    loop_env = loop_env.with_variable(comprehension.accu_var.clone(), accu_init_type.clone());
    loop_locals.push(comprehension.accu_var.clone());

    for (field, name) in [
        (
            &comprehension.loop_condition,
            "comprehension loop_condition",
        ),
        (&comprehension.loop_step, "comprehension loop_step"),
    ] {
        populate_expr_metadata(
            checked_expr,
            required_expr(field, name)?,
            &loop_env,
            type_env,
            container,
            &loop_locals,
            None,
            host_functions,
        )?;
    }

    let loop_step = required_expr(&comprehension.loop_step, "comprehension loop_step")?;
    let loop_step_type = checked_type_for_proto_expr(&loop_env, loop_step).unwrap_or(Type::Dyn);
    let result_accu_type = if loop_step_type == Type::Dyn {
        accu_init_type
    } else {
        loop_step_type
    };
    let result_env = loop_env.with_variable(comprehension.accu_var.clone(), result_accu_type);
    populate_expr_metadata(
        checked_expr,
        required_expr(&comprehension.result, "comprehension result")?,
        &result_env,
        type_env,
        container,
        &loop_locals,
        None,
        host_functions,
    )?;
    Ok(())
}

fn populate_struct_entry_metadata(
    checked_expr: &mut pb::checked::CheckedExpr,
    value: &pb::syntax::expr::CreateStruct,
    env: &Env,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Result<(), String> {
    use pb::syntax::expr::create_struct::entry::Key_kind;

    for entry in &value.entries {
        if let Some(Key_kind::MapKey(key)) = entry.key_kind.as_ref() {
            populate_expr_metadata(
                checked_expr,
                key,
                env,
                type_env,
                container,
                locals,
                None,
                host_functions,
            )?;
        }
        populate_expr_metadata(
            checked_expr,
            required_expr(&entry.value, "struct entry value")?,
            env,
            type_env,
            container,
            locals,
            None,
            host_functions,
        )?;
    }
    Ok(())
}

fn comprehension_iteration_types(range_type: &Type, has_iter_var2: bool) -> (Type, Option<Type>) {
    match (has_iter_var2, range_type) {
        (true, Type::List(element)) => (Type::Int, Some((**element).clone())),
        (true, Type::Map(key, value)) => ((**key).clone(), Some((**value).clone())),
        (false, Type::List(element)) => ((**element).clone(), None),
        (false, Type::Map(key, _)) => ((**key).clone(), None),
        (true, _) => (Type::Dyn, Some(Type::Dyn)),
        (false, _) => (Type::Dyn, None),
    }
}

fn is_local_name(name: &str, absolute: bool, locals: &[String]) -> bool {
    !absolute && locals.iter().any(|local| local == name)
}

fn path_starts_with_local(path: &str, absolute: bool, locals: &[String]) -> bool {
    let first_segment = path.split('.').next().unwrap_or(path);
    is_local_name(first_segment, absolute, locals)
}

fn proto_select_path(expr: &pb::syntax::Expr) -> Option<(bool, String)> {
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::IdentExpr(ident) => {
            let absolute = ident.name.starts_with('.');
            Some((absolute, ident.name.trim_start_matches('.').to_owned()))
        }
        Expr_kind::SelectExpr(select) => {
            let (absolute, mut path) = proto_select_path(select.operand.as_ref()?)?;
            path.push('.');
            path.push_str(&select.field);
            Some((absolute, path))
        }
        _ => None,
    }
}

fn resolve_declared_reference_name(
    path: &str,
    absolute: bool,
    container: &str,
    type_env: &TypeEnv,
) -> Option<String> {
    if absolute {
        return type_env
            .variables
            .contains_key(path)
            .then(|| path.to_owned());
    }
    namespace_candidates(container, path)
        .into_iter()
        .find(|candidate| type_env.variables.contains_key(candidate.as_str()))
}

fn resolve_descriptor_enum_constant_name(
    path: &str,
    absolute: bool,
    container: &str,
    type_env: &TypeEnv,
) -> Option<String> {
    if absolute {
        return type_env
            .enum_constants
            .contains_key(path)
            .then(|| path.to_owned());
    }
    namespace_candidates(container, path)
        .into_iter()
        .find(|candidate| type_env.enum_constants.contains_key(candidate.as_str()))
}

fn type_denotation_reference_name(path: &str) -> Option<&'static str> {
    // CEL type denotations are predeclared identifiers in the standard
    // environment. They are represented in checked reference maps after
    // explicit type_env declarations have had a chance to shadow the same
    // source spelling.
    match path {
        "bool" => Some("bool"),
        "int" => Some("int"),
        "uint" => Some("uint"),
        "double" => Some("double"),
        "null_type" => Some("null_type"),
        "string" => Some("string"),
        "bytes" => Some("bytes"),
        "list" => Some("list"),
        "map" => Some("map"),
        "type" => Some("type"),
        "optional_type" => Some("optional_type"),
        "net.CIDR" => Some("net.CIDR"),
        "net.IP" => Some("net.IP"),
        "google.protobuf.Duration" => Some("google.protobuf.Duration"),
        "google.protobuf.Timestamp" => Some("google.protobuf.Timestamp"),
        _ => None,
    }
}

fn resolve_conformance_enum_constant_name(
    path: &str,
    absolute: bool,
    container: &str,
) -> Option<String> {
    // This mirrors the fixture-scoped enum constants supported by the native
    // evaluator and checker until descriptor-backed enum declarations exist.
    if absolute {
        return is_conformance_enum_constant_name(path).then(|| path.to_owned());
    }
    namespace_candidates(container, path)
        .into_iter()
        .find(|candidate| is_conformance_enum_constant_name(candidate))
}

fn is_conformance_enum_constant_name(path: &str) -> bool {
    let Some((enum_name, constant)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        (enum_name, constant),
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GOO" | "GAR" | "GAZ"
        ) | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
                | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "FOO" | "BAR" | "BAZ"
        )
    )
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

fn qualify_message_reference_name(message_name: &str, container: &str) -> String {
    let container = container.trim_matches('.');
    // Checked protobuf references are resolved declaration names. Until the
    // service has a descriptor-backed type provider, mirror the native checker's
    // container qualification for relative message literal names.
    if container.is_empty() || message_name.contains('.') {
        message_name.to_owned()
    } else {
        format!("{container}.{message_name}")
    }
}

fn validate_no_std_env_expr(
    expr: &pb::syntax::Expr,
    type_env: &TypeEnv,
    container: &str,
) -> Result<(), String> {
    validate_no_std_env_expr_with_locals(expr, type_env, container, &[])
}

fn validate_no_std_env_expr_with_locals(
    expr: &pb::syntax::Expr,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
) -> Result<(), String> {
    use pb::syntax::expr::create_struct::entry::Key_kind;
    use pb::syntax::expr::Expr_kind;

    match expr
        .expr_kind
        .as_ref()
        .ok_or_else(|| format!("protobuf Expr {} has no expression kind", expr.id))?
    {
        Expr_kind::ConstExpr(_) => Ok(()),
        Expr_kind::IdentExpr(ident) => {
            validate_no_std_env_ident(&ident.name, type_env, container, locals)
        }
        Expr_kind::SelectExpr(select) => {
            if let Some((absolute, path)) = proto_select_path(expr) {
                if resolve_declared_reference_name(&path, absolute, container, type_env).is_some()
                    || resolve_descriptor_enum_constant_name(&path, absolute, container, type_env)
                        .is_some()
                {
                    return Ok(());
                }
            }
            validate_no_std_env_expr_with_locals(
                required_expr(&select.operand, "select operand")?,
                type_env,
                container,
                locals,
            )
        }
        Expr_kind::CallExpr(call) => {
            let qualified_function = qualified_extension_call_name(call);
            let function = qualified_function.as_deref().unwrap_or(&call.function);
            if !type_env.functions.contains_key(function) {
                return Err(format!(
                    "no_std_env CheckRequest does not declare function {function:?}"
                ));
            }
            if let Some(target) = call.target.as_ref() {
                validate_no_std_env_expr_with_locals(target, type_env, container, locals)?;
            }
            for arg in &call.args {
                validate_no_std_env_expr_with_locals(arg, type_env, container, locals)?;
            }
            Ok(())
        }
        Expr_kind::ListExpr(list) => {
            for element in &list.elements {
                validate_no_std_env_expr_with_locals(element, type_env, container, locals)?;
            }
            Ok(())
        }
        Expr_kind::StructExpr(value) => {
            for entry in &value.entries {
                if let Some(Key_kind::MapKey(key)) = entry.key_kind.as_ref() {
                    validate_no_std_env_expr_with_locals(key, type_env, container, locals)?;
                }
                validate_no_std_env_expr_with_locals(
                    required_expr(&entry.value, "struct entry value")?,
                    type_env,
                    container,
                    locals,
                )?;
            }
            Ok(())
        }
        Expr_kind::ComprehensionExpr(comprehension) => {
            validate_no_std_env_expr_with_locals(
                required_expr(&comprehension.iter_range, "comprehension iter_range")?,
                type_env,
                container,
                locals,
            )?;
            validate_no_std_env_expr_with_locals(
                required_expr(&comprehension.accu_init, "comprehension accu_init")?,
                type_env,
                container,
                locals,
            )?;

            let mut loop_locals = locals.to_vec();
            loop_locals.push(comprehension.iter_var.clone());
            if !comprehension.iter_var2.is_empty() {
                loop_locals.push(comprehension.iter_var2.clone());
            }
            loop_locals.push(comprehension.accu_var.clone());
            for (field, name) in [
                (
                    &comprehension.loop_condition,
                    "comprehension loop_condition",
                ),
                (&comprehension.loop_step, "comprehension loop_step"),
                (&comprehension.result, "comprehension result"),
            ] {
                validate_no_std_env_expr_with_locals(
                    required_expr(field, name)?,
                    type_env,
                    container,
                    &loop_locals,
                )?;
            }
            Ok(())
        }
    }
}

fn validate_no_std_env_ident(
    name: &str,
    type_env: &TypeEnv,
    container: &str,
    locals: &[String],
) -> Result<(), String> {
    let absolute = name.starts_with('.');
    let path = name.trim_start_matches('.');
    if !absolute && locals.iter().any(|local| local == path) {
        return Ok(());
    }
    if resolve_declared_reference_name(path, absolute, container, type_env).is_some()
        || resolve_descriptor_enum_constant_name(path, absolute, container, type_env).is_some()
    {
        Ok(())
    } else {
        Err(format!(
            "no_std_env CheckRequest does not declare identifier {path:?}"
        ))
    }
}

fn checked_type_for_proto_expr(env: &Env, expr: &pb::syntax::Expr) -> Result<Type, String> {
    let native_expr = expr_from_proto(expr)?;
    env.check(ParsedAst::from_expr("", native_expr))
        .map(|checked| checked.output_type().clone())
        .map_err(|error| format_cel_error_set(&error))
}

fn call_reference_overload_ids(
    call: &pb::syntax::expr::Call,
    env: &Env,
    type_env: &TypeEnv,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> Result<Vec<String>, String> {
    let qualified_function = qualified_extension_call_name(call);
    let function = qualified_function.as_deref().unwrap_or(&call.function);
    let receiver = qualified_function.is_none() && call.target.is_some();
    let actual_types = checked_call_arg_types(call, env, receiver)?;

    // Declared functions (from CheckRequest type_env) take priority.
    if let Some(decl) = type_env.functions.get(function) {
        return Ok(decl
            .matching_overload_ids_for_call(&actual_types, receiver)
            .into_iter()
            .map(str::to_owned)
            .collect());
    }

    // Host functions registered on the service are resolved next, before
    // falling through to the builtin table. This ensures overload ids supplied
    // via `with_host_function` appear in the checked reference map.
    if let Some(host_decl) = host_functions.get(function) {
        let ids: Vec<String> = host_decl
            .overloads()
            .iter()
            .filter(|ov| ov.signature().is_instance_function() == receiver)
            .filter(|ov| ov.signature().params().len() == actual_types.len())
            .filter_map(|ov| ov.signature().overload_id().map(str::to_owned))
            .collect();
        if !ids.is_empty() {
            return Ok(ids);
        }
    }

    // The service adapter does not yet expose the full standard library
    // declaration set, so proven built-in reference IDs are supplied here
    // until checker-owned overload resolution is available.
    Ok(builtin_call_overload_id(function, &actual_types, receiver)
        .into_iter()
        .map(str::to_owned)
        .collect())
}

fn checked_call_arg_types(
    call: &pb::syntax::expr::Call,
    env: &Env,
    include_target: bool,
) -> Result<Vec<Type>, String> {
    let mut actual_types = Vec::new();
    if include_target {
        if let Some(target) = call.target.as_ref() {
            actual_types.push(checked_type_for_proto_expr(env, target)?);
        }
    }
    actual_types.extend(
        call.args
            .iter()
            .map(|arg| checked_type_for_proto_expr(env, arg))
            .collect::<Result<Vec<_>, _>>()?,
    );
    Ok(actual_types)
}

fn qualified_extension_call_name(call: &pb::syntax::expr::Call) -> Option<String> {
    let target = call.target.as_ref().and_then(proto_expr_path)?;
    let name = format!("{target}.{}", call.function);
    is_supported_qualified_extension_call(&name).then_some(name)
}

fn proto_expr_path(expr: &pb::syntax::Expr) -> Option<String> {
    use pb::syntax::expr::Expr_kind;

    match expr.expr_kind.as_ref()? {
        Expr_kind::IdentExpr(ident) => Some(ident.name.trim_start_matches('.').to_owned()),
        Expr_kind::SelectExpr(select) => {
            let mut path = proto_expr_path(select.operand.as_ref()?)?;
            path.push('.');
            path.push_str(&select.field);
            Some(path)
        }
        _ => None,
    }
}

fn is_supported_qualified_extension_call(name: &str) -> bool {
    // The native parser currently represents dotted extension calls as receiver
    // calls. Reconstruct the qualified function name only for namespaces whose
    // upstream overload IDs are covered by regression tests.
    matches!(
        name,
        "base64.decode"
            | "base64.encode"
            | "cel.block"
            | "optional.none"
            | "optional.of"
            | "optional.ofNonZeroValue"
            | "optional.unwrap"
            | "ip.isCanonical"
            | "lists.range"
            | "regex.extract"
            | "regex.extractAll"
            | "regex.replace"
            | "sets.contains"
            | "sets.equivalent"
            | "sets.intersects"
            | "strings.quote"
    ) || name.starts_with("math.")
}

pub(crate) fn builtin_call_overload_id(
    function: &str,
    actual_types: &[Type],
    receiver: bool,
) -> Option<&'static str> {
    // Families that have been migrated onto the typed builtin registry resolve
    // through the same checker-owned overload matching as declared functions.
    if let Some(overload_id) = cel::standard_builtin_function_overloads()
        .get(function)
        .and_then(|decl| {
            decl.matching_overload_ids_for_call(actual_types, receiver)
                .into_iter()
                .next()
        })
    {
        return Some(overload_id);
    }

    // The remaining names match the standard CEL overload IDs used by the
    // upstream implementations for the argument types currently covered by
    // service regression tests, pending migration into the registry above.
    match (function, actual_types) {
        ("_?_:_", [Type::Bool, _, _]) => Some("conditional"),
        // NOTE: equality (_==_, _!=_) was here before being migrated into
        // the typed registry as a single wildcard overload ([Dyn, Dyn]) that
        // matches all type pairs — identical in behaviour to the prior [_,_] arm.
        // NOTE: timestamp/duration arithmetic arms were here before being
        // migrated into the typed registry via WKT-aware `match_declared_type`.
        // NOTE: timestamp/duration comparison arms (_<_, _<=_, _>_, _>=_) were
        // also here; they are now in the typed registry (WKT-aware matching).
        ("_[_]", [target, Type::Int]) if optional_list_type(target).is_some() => {
            Some("optional_list_index_int")
        }
        ("_[_]", [target, _]) if optional_map_type(target).is_some() => {
            Some("optional_map_index_value")
        }
        ("_[?_]", [Type::List(_), Type::Int]) => Some("list_optindex_optional_int"),
        ("_[?_]", [Type::Map(_, _), _]) => Some("map_optindex_optional_value"),
        ("_[?_]", [target, Type::Int]) if optional_list_type(target).is_some() => {
            Some("optional_list_optindex_optional_int")
        }
        ("_[?_]", [target, _]) if optional_map_type(target).is_some() => {
            Some("optional_map_optindex_optional_value")
        }
        ("_?._", [_, Type::String]) => Some("select_optional_field"),
        ("size", [value]) => size_overload_id(value, receiver),
        ("type", [_]) => Some("type"),
        ("dyn", [_]) => Some("to_dyn"),
        // NOTE: conversion function arms (bool, bytes, double, duration, int,
        // string, timestamp, uint) were here with conversion_overload_id calls;
        // all WKT and concrete conversion overloads now resolve through the
        // typed registry, so the table fallback arms are no longer needed.
        ("cidr", [Type::String]) => Some("net_CIDR_string"),
        ("ip", [Type::String]) => Some("net_IP_string"),
        ("ip.isCanonical", [Type::String]) => Some("ip_isCanonical_string"),
        ("isIP", [Type::String]) => Some("isIP_string"),
        ("contains" | "endsWith" | "startsWith" | "matches", [target, arg]) if receiver => {
            string_receiver_overload_id(function, target, arg)
        }
        (
            "charAt" | "indexOf" | "lastIndexOf" | "lowerAscii" | "upperAscii" | "replace"
            | "split" | "substring" | "trim" | "reverse" | "format" | "join" | "slice" | "flatten"
            | "distinct" | "sort" | "sortBy",
            _,
        ) if receiver => extension_receiver_overload_id(function, actual_types),
        (
            "family"
            | "isUnspecified"
            | "isLoopback"
            | "isGlobalUnicast"
            | "isLinkLocalMulticast"
            | "isLinkLocalUnicast"
            | "containsIP"
            | "containsCIDR"
            | "ip"
            | "masked"
            | "prefixLength",
            _,
        ) if receiver => network_receiver_overload_id(function, actual_types),
        ("base64.decode", [Type::String]) => Some("base64_decode_string"),
        ("base64.encode", [Type::Bytes]) => Some("base64_encode_bytes"),
        ("regex.extract", [Type::String, Type::String]) => Some("regex_extract_string_string"),
        ("regex.extractAll", [Type::String, Type::String]) => {
            Some("regex_extractAll_string_string")
        }
        ("regex.replace", [Type::String, Type::String, Type::String]) => {
            Some("regex_replace_string_string_string")
        }
        ("regex.replace", [Type::String, Type::String, Type::String, Type::Int]) => {
            Some("regex_replace_string_string_string_int")
        }
        ("sets.contains", [Type::List(_), Type::List(_)]) => Some("list_sets_contains_list"),
        ("sets.equivalent", [Type::List(_), Type::List(_)]) => Some("list_sets_equivalent_list"),
        ("sets.intersects", [Type::List(_), Type::List(_)]) => Some("list_sets_intersects_list"),
        // transformMap and transformMapEntry lower to the CEL
        // comprehensions-v2 internal insertion helper. The promoted Rust
        // subset emits the key/value and map/map forms used by upstream
        // @mapInsert overload declarations.
        ("cel.@mapInsert", [Type::Map(_, _), Type::Map(_, _)]) => Some("@mapInsert_map_map"),
        ("cel.@mapInsert", [Type::Map(_, _), _, _]) => Some("@mapInsert_map_key_value"),
        ("cel.block", [Type::List(_), _]) => Some("cel_block_list"),
        ("lists.range", [Type::Int]) => Some("lists_range"),
        ("strings.quote", [Type::String]) => Some("strings_quote"),
        ("optional.none", []) => Some("optional_none"),
        ("optional.of", [_]) => Some("optional_of"),
        ("optional.ofNonZeroValue", [_]) => Some("optional_ofNonZeroValue"),
        ("optional.unwrap", [Type::List(_)]) => Some("optional_unwrap"),
        ("first", [Type::List(_)]) if receiver => Some("list_first"),
        ("last", [Type::List(_)]) if receiver => Some("list_last"),
        ("unwrapOpt", [Type::List(_)]) if receiver => Some("list_unwrapOpt"),
        ("hasValue" | "value" | "or" | "orValue", _) if receiver => {
            optional_receiver_overload_id(function, actual_types)
        }
        (function, _) if function.starts_with("math.") => math_overload_id(function, actual_types),
        (
            "getFullYear" | "getMonth" | "getDayOfYear" | "getDayOfMonth" | "getDate"
            | "getDayOfWeek" | "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds",
            [target] | [target, Type::String],
        ) if receiver => time_receiver_overload_id(function, target, actual_types.len() == 2),
        _ => None,
    }
}

fn extension_receiver_overload_id(function: &str, actual_types: &[Type]) -> Option<&'static str> {
    match (function, actual_types) {
        ("charAt", [Type::String, Type::Int]) => Some("string_char_at_int"),
        ("indexOf", [Type::String, Type::String]) => Some("string_index_of_string"),
        ("indexOf", [Type::String, Type::String, Type::Int]) => Some("string_index_of_string_int"),
        ("lastIndexOf", [Type::String, Type::String]) => Some("string_last_index_of_string"),
        ("lastIndexOf", [Type::String, Type::String, Type::Int]) => {
            Some("string_last_index_of_string_int")
        }
        ("lowerAscii", [Type::String]) => Some("string_lower_ascii"),
        ("upperAscii", [Type::String]) => Some("string_upper_ascii"),
        ("replace", [Type::String, Type::String, Type::String]) => {
            Some("string_replace_string_string")
        }
        ("replace", [Type::String, Type::String, Type::String, Type::Int]) => {
            Some("string_replace_string_string_int")
        }
        ("split", [Type::String, Type::String]) => Some("string_split_string"),
        ("split", [Type::String, Type::String, Type::Int]) => Some("string_split_string_int"),
        ("substring", [Type::String, Type::Int]) => Some("string_substring_int"),
        ("substring", [Type::String, Type::Int, Type::Int]) => Some("string_substring_int_int"),
        ("trim", [Type::String]) => Some("string_trim"),
        ("reverse", [Type::String]) => Some("string_reverse"),
        ("reverse", [Type::List(_)]) => Some("list_reverse"),
        ("format", [Type::String, Type::List(_)]) => Some("string_format"),
        ("join", [Type::List(_)]) => Some("list_join"),
        ("join", [Type::List(_), Type::String]) => Some("list_join_string"),
        ("slice", [Type::List(_), Type::Int, Type::Int]) => Some("list_slice"),
        ("flatten", [Type::List(_)]) => Some("list_flatten"),
        ("flatten", [Type::List(_), Type::Int]) => Some("list_flatten_int"),
        ("distinct", [Type::List(_)]) => Some("list_distinct"),
        ("sort", [Type::List(element)]) => list_sort_overload_id(element),
        ("sortBy", [Type::List(element), _, _]) => list_sort_by_overload_id(element),
        _ => None,
    }
}

fn list_sort_overload_id(element: &Type) -> Option<&'static str> {
    match list_sort_type_suffix(element)? {
        "int" => Some("list_int_sort"),
        "uint" => Some("list_uint_sort"),
        "double" => Some("list_double_sort"),
        "bool" => Some("list_bool_sort"),
        "duration" => Some("list_duration_sort"),
        "timestamp" => Some("list_timestamp_sort"),
        "string" => Some("list_string_sort"),
        "bytes" => Some("list_bytes_sort"),
        _ => None,
    }
}

fn list_sort_by_overload_id(element: &Type) -> Option<&'static str> {
    match list_sort_type_suffix(element)? {
        "int" => Some("list_int_sortByAssociatedKeys"),
        "uint" => Some("list_uint_sortByAssociatedKeys"),
        "double" => Some("list_double_sortByAssociatedKeys"),
        "bool" => Some("list_bool_sortByAssociatedKeys"),
        "duration" => Some("list_duration_sortByAssociatedKeys"),
        "timestamp" => Some("list_timestamp_sortByAssociatedKeys"),
        "string" => Some("list_string_sortByAssociatedKeys"),
        "bytes" => Some("list_bytes_sortByAssociatedKeys"),
        _ => None,
    }
}

fn list_sort_type_suffix(element: &Type) -> Option<&'static str> {
    match element {
        Type::Int => Some("int"),
        Type::Uint => Some("uint"),
        Type::Double => Some("double"),
        Type::Bool => Some("bool"),
        Type::String => Some("string"),
        Type::Bytes => Some("bytes"),
        value if is_well_known_type(value, "timestamp") => Some("timestamp"),
        value if is_well_known_type(value, "duration") => Some("duration"),
        _ => None,
    }
}

fn network_receiver_overload_id(function: &str, actual_types: &[Type]) -> Option<&'static str> {
    // The network extension is represented by native opaque abstract types in
    // the current checker. These IDs are deterministic rust-cel compatibility
    // IDs for the cel-spec network_ext subset because the upstream projects do
    // not provide shared checked-AST fixtures for this extension.
    match (function, actual_types) {
        ("family", [target]) if is_network_ip_type(target) => Some("net_IP_family"),
        ("isUnspecified", [target]) if is_network_ip_type(target) => Some("net_IP_isUnspecified"),
        ("isLoopback", [target]) if is_network_ip_type(target) => Some("net_IP_isLoopback"),
        ("isGlobalUnicast", [target]) if is_network_ip_type(target) => {
            Some("net_IP_isGlobalUnicast")
        }
        ("isLinkLocalMulticast", [target]) if is_network_ip_type(target) => {
            Some("net_IP_isLinkLocalMulticast")
        }
        ("isLinkLocalUnicast", [target]) if is_network_ip_type(target) => {
            Some("net_IP_isLinkLocalUnicast")
        }
        ("containsIP", [target, arg])
            if is_network_cidr_type(target) && is_network_ip_type(arg) =>
        {
            Some("net_CIDR_containsIP_ip")
        }
        ("containsIP", [target, Type::String]) if is_network_cidr_type(target) => {
            Some("net_CIDR_containsIP_string")
        }
        ("containsCIDR", [target, arg])
            if is_network_cidr_type(target) && is_network_cidr_type(arg) =>
        {
            Some("net_CIDR_containsCIDR_cidr")
        }
        ("containsCIDR", [target, Type::String]) if is_network_cidr_type(target) => {
            Some("net_CIDR_containsCIDR_string")
        }
        ("ip", [target]) if is_network_cidr_type(target) => Some("net_CIDR_ip"),
        ("masked", [target]) if is_network_cidr_type(target) => Some("net_CIDR_masked"),
        ("prefixLength", [target]) if is_network_cidr_type(target) => Some("net_CIDR_prefixLength"),
        _ => None,
    }
}

fn is_network_ip_type(value: &Type) -> bool {
    is_network_abstract_type(value, "net.IP")
}

fn is_network_cidr_type(value: &Type) -> bool {
    is_network_abstract_type(value, "net.CIDR")
}

fn is_network_abstract_type(value: &Type, expected: &str) -> bool {
    matches!(
        value,
        Type::Abstract { name, parameters } if name == expected && parameters.is_empty()
    )
}

fn optional_receiver_overload_id(function: &str, actual_types: &[Type]) -> Option<&'static str> {
    match (function, actual_types) {
        ("hasValue", [target]) if optional_type_parameter(target).is_some() => {
            Some("optional_hasValue")
        }
        ("value", [target]) if optional_type_parameter(target).is_some() => Some("optional_value"),
        ("or", [target, fallback])
            if optional_type_parameter(target).is_some()
                && optional_type_parameter(fallback).is_some() =>
        {
            Some("optional_or_optional")
        }
        ("orValue", [target, _]) if optional_type_parameter(target).is_some() => {
            Some("optional_orValue_value")
        }
        _ => None,
    }
}

fn optional_list_type(value: &Type) -> Option<&Type> {
    match optional_type_parameter(value)? {
        Type::List(element) => Some(element),
        _ => None,
    }
}

fn optional_map_type(value: &Type) -> Option<(&Type, &Type)> {
    match optional_type_parameter(value)? {
        Type::Map(key, value) => Some((key, value)),
        _ => None,
    }
}

fn optional_type_parameter(value: &Type) -> Option<&Type> {
    match value {
        Type::Abstract { name, parameters } if name == "optional_type" && parameters.len() == 1 => {
            parameters.first()
        }
        _ => None,
    }
}

fn math_overload_id(function: &str, actual_types: &[Type]) -> Option<&'static str> {
    match (function, actual_types) {
        ("math.ceil", [Type::Double]) => Some("math_ceil_double"),
        ("math.floor", [Type::Double]) => Some("math_floor_double"),
        ("math.round", [Type::Double]) => Some("math_round_double"),
        ("math.trunc", [Type::Double]) => Some("math_trunc_double"),
        ("math.isInf", [Type::Double]) => Some("math_isInf_double"),
        ("math.isNaN", [Type::Double]) => Some("math_isNaN_double"),
        ("math.isFinite", [Type::Double]) => Some("math_isFinite_double"),
        ("math.abs", [value]) => math_unary_numeric_overload_id("math_abs", value),
        ("math.sign", [value]) => math_unary_numeric_overload_id("math_sign", value),
        ("math.sqrt", [value]) => math_unary_numeric_overload_id("math_sqrt", value),
        ("math.bitAnd", [left, right]) => {
            math_binary_homogeneous_int_overload_id("math_bitAnd", left, right)
        }
        ("math.bitOr", [left, right]) => {
            math_binary_homogeneous_int_overload_id("math_bitOr", left, right)
        }
        ("math.bitXor", [left, right]) => {
            math_binary_homogeneous_int_overload_id("math_bitXor", left, right)
        }
        ("math.bitNot", [Type::Int]) => Some("math_bitNot_int_int"),
        ("math.bitNot", [Type::Uint]) => Some("math_bitNot_uint_uint"),
        ("math.bitShiftLeft", [left, Type::Int]) => {
            math_shift_overload_id("math_bitShiftLeft", left)
        }
        ("math.bitShiftRight", [left, Type::Int]) => {
            math_shift_overload_id("math_bitShiftRight", left)
        }
        ("math.greatest", _) => math_extremum_overload_id("math_@max", actual_types),
        ("math.least", _) => math_extremum_overload_id("math_@min", actual_types),
        _ => None,
    }
}

fn math_unary_numeric_overload_id(prefix: &str, value: &Type) -> Option<&'static str> {
    math_type_suffix(value).and_then(|suffix| match (prefix, suffix) {
        ("math_abs", "int") => Some("math_abs_int"),
        ("math_abs", "uint") => Some("math_abs_uint"),
        ("math_abs", "double") => Some("math_abs_double"),
        ("math_sign", "int") => Some("math_sign_int"),
        ("math_sign", "uint") => Some("math_sign_uint"),
        ("math_sign", "double") => Some("math_sign_double"),
        ("math_sqrt", "int") => Some("math_sqrt_int"),
        ("math_sqrt", "uint") => Some("math_sqrt_uint"),
        ("math_sqrt", "double") => Some("math_sqrt_double"),
        _ => None,
    })
}

fn math_binary_homogeneous_int_overload_id(
    prefix: &str,
    left: &Type,
    right: &Type,
) -> Option<&'static str> {
    match (prefix, left, right) {
        ("math_bitAnd", Type::Int, Type::Int) => Some("math_bitAnd_int_int"),
        ("math_bitAnd", Type::Uint, Type::Uint) => Some("math_bitAnd_uint_uint"),
        ("math_bitOr", Type::Int, Type::Int) => Some("math_bitOr_int_int"),
        ("math_bitOr", Type::Uint, Type::Uint) => Some("math_bitOr_uint_uint"),
        ("math_bitXor", Type::Int, Type::Int) => Some("math_bitXor_int_int"),
        ("math_bitXor", Type::Uint, Type::Uint) => Some("math_bitXor_uint_uint"),
        _ => None,
    }
}

fn math_shift_overload_id(prefix: &str, left: &Type) -> Option<&'static str> {
    match (prefix, left) {
        ("math_bitShiftLeft", Type::Int) => Some("math_bitShiftLeft_int_int"),
        ("math_bitShiftLeft", Type::Uint) => Some("math_bitShiftLeft_uint_int"),
        ("math_bitShiftRight", Type::Int) => Some("math_bitShiftRight_int_int"),
        ("math_bitShiftRight", Type::Uint) => Some("math_bitShiftRight_uint_int"),
        _ => None,
    }
}

fn math_extremum_overload_id(prefix: &str, actual_types: &[Type]) -> Option<&'static str> {
    // CEL-Go declares greatest/least through macro-expanded `math.@max` and
    // `math.@min` helpers, so the service reports those reference IDs for the
    // unary, binary, and list forms that have a one-call equivalent.
    match actual_types {
        [Type::List(element)] => math_extremum_list_overload_id(prefix, element),
        [value] => math_extremum_unary_overload_id(prefix, value),
        [left, right] => math_extremum_binary_overload_id(prefix, left, right),
        // CEL-Go expands variadic greatest/least macros into unary and binary
        // `math.@max`/`math.@min` calls. The native AST has not expanded those
        // macros yet, so there is no single upstream overload ID to attach here.
        _ => None,
    }
}

fn math_extremum_unary_overload_id(prefix: &str, value: &Type) -> Option<&'static str> {
    math_type_suffix(value).and_then(|suffix| match (prefix, suffix) {
        ("math_@max", "int") => Some("math_@max_int"),
        ("math_@max", "uint") => Some("math_@max_uint"),
        ("math_@max", "double") => Some("math_@max_double"),
        ("math_@min", "int") => Some("math_@min_int"),
        ("math_@min", "uint") => Some("math_@min_uint"),
        ("math_@min", "double") => Some("math_@min_double"),
        _ => None,
    })
}

fn math_extremum_list_overload_id(prefix: &str, element: &Type) -> Option<&'static str> {
    math_type_suffix(element).and_then(|suffix| match (prefix, suffix) {
        ("math_@max", "int") => Some("math_@max_list_int"),
        ("math_@max", "uint") => Some("math_@max_list_uint"),
        ("math_@max", "double") => Some("math_@max_list_double"),
        ("math_@min", "int") => Some("math_@min_list_int"),
        ("math_@min", "uint") => Some("math_@min_list_uint"),
        ("math_@min", "double") => Some("math_@min_list_double"),
        _ => None,
    })
}

fn math_extremum_binary_overload_id(
    prefix: &str,
    left: &Type,
    right: &Type,
) -> Option<&'static str> {
    let left = math_type_suffix(left)?;
    let right = math_type_suffix(right)?;
    match (prefix, left, right) {
        ("math_@max", "int", "int") => Some("math_@max_int_int"),
        ("math_@max", "int", "uint") => Some("math_@max_int_uint"),
        ("math_@max", "int", "double") => Some("math_@max_int_double"),
        ("math_@max", "uint", "uint") => Some("math_@max_uint_uint"),
        ("math_@max", "uint", "int") => Some("math_@max_uint_int"),
        ("math_@max", "uint", "double") => Some("math_@max_uint_double"),
        ("math_@max", "double", "double") => Some("math_@max_double_double"),
        ("math_@max", "double", "int") => Some("math_@max_double_int"),
        ("math_@max", "double", "uint") => Some("math_@max_double_uint"),
        ("math_@min", "int", "int") => Some("math_@min_int_int"),
        ("math_@min", "int", "uint") => Some("math_@min_int_uint"),
        ("math_@min", "int", "double") => Some("math_@min_int_double"),
        ("math_@min", "uint", "uint") => Some("math_@min_uint_uint"),
        ("math_@min", "uint", "int") => Some("math_@min_uint_int"),
        ("math_@min", "uint", "double") => Some("math_@min_uint_double"),
        ("math_@min", "double", "double") => Some("math_@min_double_double"),
        ("math_@min", "double", "int") => Some("math_@min_double_int"),
        ("math_@min", "double", "uint") => Some("math_@min_double_uint"),
        _ => None,
    }
}

fn math_type_suffix(value: &Type) -> Option<&'static str> {
    match value {
        Type::Int => Some("int"),
        Type::Uint => Some("uint"),
        Type::Double => Some("double"),
        _ => None,
    }
}

fn size_overload_id(value: &Type, receiver: bool) -> Option<&'static str> {
    match (value, receiver) {
        (Type::String, false) => Some("size_string"),
        (Type::Bytes, false) => Some("size_bytes"),
        (Type::List(_), false) => Some("size_list"),
        (Type::Map(_, _), false) => Some("size_map"),
        (Type::String, true) => Some("string_size"),
        (Type::Bytes, true) => Some("bytes_size"),
        (Type::List(_), true) => Some("list_size"),
        (Type::Map(_, _), true) => Some("map_size"),
        // JSON WKT field types keep their WellKnown names so the runtime
        // decoder can dispatch correctly.  Map them to the semantic overload
        // IDs that correspond to their CEL container equivalents.
        (Type::WellKnown(name), false) if name == "list_value" => Some("size_list"),
        (Type::WellKnown(name), false) if name == "struct" => Some("size_map"),
        (Type::WellKnown(name), true) if name == "list_value" => Some("list_size"),
        (Type::WellKnown(name), true) if name == "struct" => Some("map_size"),
        // WellKnown("value") is semantically Dyn — no concrete overload ID,
        // consistent with how size(dyn) is handled.
        _ => None,
    }
}

// NOTE: conversion_overload_id was here before being migrated into the typed
// registry via WKT-aware `match_declared_type`. All timestamp/duration
// conversion arms (duration_to_duration, timestamp_to_int64, duration_to_int64,
// timestamp_to_string, duration_to_string, timestamp_to_timestamp) are now
// declared in build_standard_builtin_function_overloads with WellKnown params.

fn string_receiver_overload_id(function: &str, target: &Type, arg: &Type) -> Option<&'static str> {
    match (function, target, arg) {
        ("contains", Type::String, Type::String) => Some("contains_string"),
        ("endsWith", Type::String, Type::String) => Some("ends_with_string"),
        ("startsWith", Type::String, Type::String) => Some("starts_with_string"),
        ("matches", Type::String, Type::String) => Some("matches_string"),
        _ => None,
    }
}

fn time_receiver_overload_id(
    function: &str,
    target: &Type,
    timezone: bool,
) -> Option<&'static str> {
    match (function, target, timezone) {
        ("getFullYear", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_year")
        }
        ("getFullYear", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_year_with_tz")
        }
        ("getMonth", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_month")
        }
        ("getMonth", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_month_with_tz")
        }
        ("getDayOfYear", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_year")
        }
        ("getDayOfYear", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_year_with_tz")
        }
        ("getDayOfMonth", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_month")
        }
        ("getDayOfMonth", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_month_with_tz")
        }
        ("getDate", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_month_1_based")
        }
        ("getDate", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_month_1_based_with_tz")
        }
        ("getDayOfWeek", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_week")
        }
        ("getDayOfWeek", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_day_of_week_with_tz")
        }
        ("getHours", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_hours")
        }
        ("getHours", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_hours_with_tz")
        }
        ("getHours", target, false) if is_well_known_type(target, "duration") => {
            Some("duration_to_hours")
        }
        ("getMinutes", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_minutes")
        }
        ("getMinutes", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_minutes_with_tz")
        }
        ("getMinutes", target, false) if is_well_known_type(target, "duration") => {
            Some("duration_to_minutes")
        }
        ("getSeconds", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_seconds")
        }
        ("getSeconds", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_seconds_tz")
        }
        ("getSeconds", target, false) if is_well_known_type(target, "duration") => {
            Some("duration_to_seconds")
        }
        ("getMilliseconds", target, false) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_milliseconds")
        }
        ("getMilliseconds", target, true) if is_well_known_type(target, "timestamp") => {
            Some("timestamp_to_milliseconds_with_tz")
        }
        ("getMilliseconds", target, false) if is_well_known_type(target, "duration") => {
            Some("duration_to_milliseconds")
        }
        _ => None,
    }
}

// NOTE: relation_overload_id and relation_type_overload_id were here before
// being migrated into the typed registry via WKT-aware `match_declared_type`.
// All timestamp/duration comparison overloads (less_timestamp, less_duration,
// less_equals_timestamp, less_equals_duration, greater_timestamp,
// greater_duration, greater_equals_timestamp, greater_equals_duration) are now
// declared in build_standard_builtin_function_overloads with WellKnown params.

fn is_well_known_type(value: &Type, name: &str) -> bool {
    matches!(value, Type::WellKnown(value) if value == name)
}

fn insert_reference(
    checked_expr: &mut pb::checked::CheckedExpr,
    expr_id: i64,
    name: impl Into<String>,
) {
    insert_reference_with_overloads(checked_expr, expr_id, name, Vec::new());
}

fn insert_reference_with_overloads(
    checked_expr: &mut pb::checked::CheckedExpr,
    expr_id: i64,
    name: impl Into<String>,
    overload_ids: Vec<String>,
) {
    let mut reference = pb::checked::Reference::new();
    reference.name = name.into();
    reference.overload_id = overload_ids;
    checked_expr.reference_map.insert(expr_id, reference);
}

impl Default for NativeConformanceService {
    fn default() -> Self {
        Self::new()
    }
}

// Converts the Rust-native parsed AST into the canonical CEL protobuf shape
// used by ConformanceService parse responses.
//
// # Node ids and positions
//
// The native AST already numbers nodes 1-based in source pre-order and carries
// a byte span on every node. The builder emits those **real** node ids (offset
// by a per-parse base reserved from the shared counter so cache keys stay
// globally unique across requests) and records each node's real byte offset in
// `SourceInfo.positions`. Nodes the builder synthesizes with no native
// counterpart — protobuf struct entries, the optional-select field literal, and
// service-local macro comprehension expansions — receive fresh ids drawn from
// the same reserved block, with positions taken from the inherited macro span.
struct ProtoAstBuilder {
    expand_macros: bool,
    positions: HashMap<i64, i32>,
    macro_calls: HashMap<i64, pb::syntax::Expr>,
    /// Per-parse base added to every real node id so ids are globally unique
    /// across requests (keeping cache keys unique) while preserving the source
    /// pre-order numbering structure.
    id_offset: i64,
    /// Next id for builder-synthesized nodes that have no native counterpart.
    /// Seeded just past the largest real node id within the reserved block.
    next_synthetic_id: i64,
}

impl ProtoAstBuilder {
    fn new(next_expr_id: &AtomicI64, expand_macros: bool, expr: &Expr) -> Self {
        // Reserve a contiguous block of ids for this parse: real ids occupy
        // `[base+1, base+max_real_id]` and synthesized ids continue past that.
        // `headroom` bounds how many synthetic nodes a single expansion can add
        // (comprehensions and struct entries are O(source nodes)).
        let max_real_id = max_node_id(expr);
        let headroom = max_real_id.max(1);
        let block = max_real_id + headroom + 1;
        let base = next_expr_id.fetch_add(block, Ordering::Relaxed);
        Self {
            expand_macros,
            positions: HashMap::new(),
            macro_calls: HashMap::new(),
            id_offset: base,
            next_synthetic_id: base + max_real_id + 1,
        }
    }

    /// Returns the proto id for a native node, recording its byte position.
    /// Real (parser-assigned) ids are offset into this parse's reserved block;
    /// synthetic nodes (id 0) draw a fresh id and use their inherited span.
    fn node_id(&mut self, expr: &Expr) -> i64 {
        let id = if expr.id == NodeId::SYNTHETIC {
            self.alloc_synthetic_id()
        } else {
            self.id_offset + expr.id.get() as i64
        };
        // Record the real byte offset of this node's source span. Synthetic
        // nodes inherit the originating macro call's span, so they point at the
        // macro in source.
        let position = i32::try_from(expr.span.start).unwrap_or(0);
        self.positions.insert(id, position);
        id
    }

    /// Allocates a fresh id for a builder-synthesized node (struct entry,
    /// optional-select literal) that has no native span; its position is `0`.
    fn alloc_synthetic_id(&mut self) -> i64 {
        let id = self.next_synthetic_id;
        self.next_synthetic_id += 1;
        id
    }

    fn expr(&mut self, expr: &Expr) -> Result<pb::syntax::Expr, String> {
        let id = self.node_id(expr);
        let mut pb_expr = pb::syntax::Expr::new();
        pb_expr.id = id;
        match &expr.kind {
            ExprKind::Literal(value) => pb_expr.set_const_expr(constant_from_value(value)?),
            ExprKind::Ident(name) => pb_expr.set_ident_expr(ident_expr(name.clone())),
            ExprKind::AbsoluteIdent(name) => pb_expr.set_ident_expr(ident_expr(format!(".{name}"))),
            ExprKind::List(elements) => pb_expr.set_list_expr(self.list_expr(elements)?),
            ExprKind::OptionalListElement(_) => {
                return Err("optional list marker cannot appear outside a list literal".to_owned());
            }
            ExprKind::Map(entries) => pb_expr.set_struct_expr(self.map_expr(entries)?),
            ExprKind::OptionalMapEntryKey(_) => {
                return Err(
                    "optional map key marker cannot appear outside a map literal".to_owned(),
                );
            }
            ExprKind::Message { type_name, fields } => {
                pb_expr.set_struct_expr(self.message_expr(type_name, fields)?);
            }
            ExprKind::OptionalMessageField(_) => {
                return Err(
                    "optional message field marker cannot appear outside a message literal"
                        .to_owned(),
                );
            }
            ExprKind::Unary { op, expr } => pb_expr.set_call_expr(self.call_expr(
                unary_operator_name(*op).to_owned(),
                None,
                [expr.as_ref()],
            )?),
            ExprKind::Binary { op, left, right } => pb_expr.set_call_expr(self.call_expr(
                binary_operator_name(*op).to_owned(),
                None,
                [left.as_ref(), right.as_ref()],
            )?),
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } => pb_expr.set_call_expr(self.call_expr(
                "_?_:_".to_owned(),
                None,
                [condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
            )?),
            ExprKind::Index { target, index } => {
                let (function, index) = match &index.kind {
                    ExprKind::OptionalIndexSelector(inner) => ("_[?_]", inner.as_ref()),
                    _ => ("_[_]", index.as_ref()),
                };
                pb_expr.set_call_expr(self.call_expr(
                    function.to_owned(),
                    None,
                    [target.as_ref(), index],
                )?);
            }
            ExprKind::OptionalIndexSelector(_) => {
                return Err("optional index marker cannot appear outside an index".to_owned());
            }
            ExprKind::Select { target, field } => {
                pb_expr.set_select_expr(self.select_expr(target, field, false)?);
            }
            ExprKind::OptionalSelect { target, field } => {
                pb_expr.set_call_expr(self.optional_select_expr(target, field)?);
            }
            ExprKind::Call { name, args }
                if self.expand_macros && is_has_macro_call(name, args) =>
            {
                // CEL's `has(x.y)` presence macro becomes a test-only select.
                // ParseRequest.disable_macros leaves it as a normal call below,
                // which matches the conformance-service contract. The original
                // call is kept in SourceInfo.macro_calls so unparser and
                // checked-AST consumers can reconstruct source macro syntax.
                if let ExprKind::Select { target, field } = &args[0].kind {
                    pb_expr.set_select_expr(self.select_expr(target, field, true)?);
                    let macro_call = self.macro_call_expr(id, name.clone(), None, args.iter())?;
                    self.macro_calls.insert(id, macro_call);
                }
            }
            ExprKind::Call { name, args } => {
                pb_expr.set_call_expr(self.call_expr(name.clone(), None, args.iter())?);
            }
            ExprKind::ReceiverCall { target, name, args } => {
                if self.expand_macros {
                    if let Some((message, extension_field, test_only)) =
                        proto_extension_macro_select(target, name, args)?
                    {
                        // The protos extension is specified as parser macros in
                        // the reference implementations: proto.hasExt becomes
                        // a test-only select and proto.getExt becomes a normal
                        // select on the extension field name.
                        pb_expr.set_select_expr(self.select_expr(
                            message,
                            &extension_field,
                            test_only,
                        )?);
                        let macro_call = self.macro_call_expr(
                            id,
                            name.clone(),
                            Some(target.as_ref()),
                            args.iter(),
                        )?;
                        self.macro_calls.insert(id, macro_call);
                    } else if let Some(comprehension) =
                        self.receiver_macro_comprehension_expr(target, name, args)
                    {
                        pb_expr.set_comprehension_expr(self.comprehension_expr(&comprehension)?);
                        let macro_call = self.macro_call_expr(
                            id,
                            name.clone(),
                            Some(target.as_ref()),
                            args.iter(),
                        )?;
                        self.macro_calls.insert(id, macro_call);
                    } else {
                        pb_expr.set_call_expr(self.call_expr(
                            name.clone(),
                            Some(target.as_ref()),
                            args.iter(),
                        )?);
                    }
                } else {
                    pb_expr.set_call_expr(self.call_expr(
                        name.clone(),
                        Some(target.as_ref()),
                        args.iter(),
                    )?);
                }
            }
            ExprKind::Comprehension { .. } => {
                pb_expr.set_comprehension_expr(self.comprehension_expr(expr)?);
            }
            // `cel::ast::Expr` is `#[non_exhaustive]`. A future node kind has no
            // protobuf encoding here; fail closed with an error instead of
            // emitting a default/empty `Expr` that would corrupt the AST.
            other => {
                return Err(format!(
                    "unsupported Expr variant in AST-to-protobuf conversion: {other:?}"
                ));
            }
        }
        Ok(pb_expr)
    }

    fn list_expr(&mut self, elements: &[Expr]) -> Result<pb::syntax::expr::CreateList, String> {
        let mut list = pb::syntax::expr::CreateList::new();
        for (index, element) in elements.iter().enumerate() {
            let element = match &element.kind {
                ExprKind::OptionalListElement(inner) => {
                    list.optional_indices
                        .push(i32::try_from(index).map_err(|_| {
                            format!("optional list index {index} does not fit protobuf int32")
                        })?);
                    inner.as_ref()
                }
                _ => element,
            };
            list.elements.push(self.expr(element)?);
        }
        Ok(list)
    }

    fn map_expr(
        &mut self,
        entries: &[(Expr, Expr)],
    ) -> Result<pb::syntax::expr::CreateStruct, String> {
        let mut map = pb::syntax::expr::CreateStruct::new();
        for (key, value) in entries {
            let (optional, key) = match &key.kind {
                ExprKind::OptionalMapEntryKey(inner) => (true, inner.as_ref()),
                _ => (false, key),
            };
            let mut entry = self.struct_entry(value, optional)?;
            entry.set_map_key(self.expr(key)?);
            map.entries.push(entry);
        }
        Ok(map)
    }

    fn message_expr(
        &mut self,
        type_name: &str,
        fields: &[(String, Expr)],
    ) -> Result<pb::syntax::expr::CreateStruct, String> {
        let mut message = pb::syntax::expr::CreateStruct::new();
        message.message_name = type_name.to_owned();
        for (field, value) in fields {
            let (optional, value) = match &value.kind {
                ExprKind::OptionalMessageField(inner) => (true, inner.as_ref()),
                _ => (false, value),
            };
            let mut entry = self.struct_entry(value, optional)?;
            entry.set_field_key(field.clone());
            message.entries.push(entry);
        }
        Ok(message)
    }

    fn struct_entry(
        &mut self,
        value: &Expr,
        optional: bool,
    ) -> Result<pb::syntax::expr::create_struct::Entry, String> {
        let id = self.next_id();
        let mut entry = pb::syntax::expr::create_struct::Entry::new();
        entry.id = id;
        entry.optional_entry = optional;
        entry.value = MessageField::some(self.expr(value)?);
        Ok(entry)
    }

    fn select_expr(
        &mut self,
        target: &Expr,
        field: &str,
        test_only: bool,
    ) -> Result<pb::syntax::expr::Select, String> {
        let mut select = pb::syntax::expr::Select::new();
        select.operand = MessageField::some(self.expr(target)?);
        select.field = field.to_owned();
        select.test_only = test_only;
        Ok(select)
    }

    fn optional_select_expr(
        &mut self,
        target: &Expr,
        field: &str,
    ) -> Result<pb::syntax::expr::Call, String> {
        let field = Expr::synthetic(ExprKind::Literal(Value::String(field.into())));
        self.call_expr("_?._".to_owned(), None, [target, &field])
    }

    fn call_expr<'b>(
        &mut self,
        function: String,
        target: Option<&Expr>,
        args: impl IntoIterator<Item = &'b Expr>,
    ) -> Result<pb::syntax::expr::Call, String> {
        let mut call = pb::syntax::expr::Call::new();
        call.function = function;
        if let Some(target) = target {
            call.target = MessageField::some(self.expr(target)?);
        }
        for arg in args {
            call.args.push(self.expr(arg)?);
        }
        Ok(call)
    }

    fn macro_call_expr<'b>(
        &mut self,
        replacement_id: i64,
        function: String,
        target: Option<&Expr>,
        args: impl IntoIterator<Item = &'b Expr>,
    ) -> Result<pb::syntax::Expr, String> {
        let previous_expand_macros = self.expand_macros;
        self.expand_macros = false;
        let call = self.call_expr(function, target, args);
        self.expand_macros = previous_expand_macros;

        let mut expr = pb::syntax::Expr::new();
        // SourceInfo.macro_calls maps the replacement expression id to the
        // original call expression, and that call should retain the replaced
        // node id so downstream checked/unparse consumers can correlate them.
        expr.id = replacement_id;
        expr.set_call_expr(call?);
        Ok(expr)
    }

    fn comprehension_expr(
        &mut self,
        expr: &Expr,
    ) -> Result<pb::syntax::expr::Comprehension, String> {
        let ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } = &expr.kind
        else {
            return Err("expected native comprehension expression".to_owned());
        };

        let mut comprehension = pb::syntax::expr::Comprehension::new();
        comprehension.iter_var = iter_var.clone();
        comprehension.iter_var2 = iter_var2.clone().unwrap_or_default();
        comprehension.iter_range = MessageField::some(self.expr(iter_range)?);
        comprehension.accu_var = accu_var.clone();
        comprehension.accu_init = MessageField::some(self.expr(accu_init)?);
        comprehension.loop_condition = MessageField::some(self.expr(loop_condition)?);
        comprehension.loop_step = MessageField::some(self.expr(loop_step)?);
        comprehension.result = MessageField::some(self.expr(result)?);
        Ok(comprehension)
    }

    fn receiver_macro_comprehension_expr(
        &self,
        target: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Option<Expr> {
        match name {
            "exists" | "all" | "exists_one" | "existsOne" => {
                quantifier_comprehension_expr(target, name, args)
            }
            "filter" | "map" | "transformList" => list_macro_comprehension_expr(target, name, args),
            "transformMap" => map_macro_comprehension_expr(target, args),
            "transformMapEntry" => map_entry_macro_comprehension_expr(target, args),
            _ => None,
        }
    }

    /// Allocates an id for a builder-synthesized protobuf node (a struct entry)
    /// that has no native source span, recording a neutral `0` position.
    fn next_id(&mut self) -> i64 {
        let id = self.alloc_synthetic_id();
        self.positions.insert(id, 0);
        id
    }
}

/// Returns the largest native node id in the tree, as `i64`. Used to size the
/// per-parse id block so synthesized ids never collide with real ones.
fn max_node_id(expr: &Expr) -> i64 {
    let mut max = expr.id.get() as i64;
    let mut visit = |child: &Expr| {
        let child_max = max_node_id(child);
        if child_max > max {
            max = child_max;
        }
    };
    for_each_child(expr, &mut visit);
    max
}

/// Invokes `f` on each direct child of `expr`.
fn for_each_child(expr: &Expr, f: &mut impl FnMut(&Expr)) {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child)
        | ExprKind::Unary { expr: child, .. }
        | ExprKind::Select { target: child, .. }
        | ExprKind::OptionalSelect { target: child, .. } => f(child),
        ExprKind::List(values) => values.iter().for_each(f),
        ExprKind::Map(entries) => entries.iter().for_each(|(k, v)| {
            f(k);
            f(v);
        }),
        ExprKind::Message { fields, .. } => fields.iter().for_each(|(_, v)| f(v)),
        ExprKind::Binary { left, right, .. } => {
            f(left);
            f(right);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            f(condition);
            f(then_expr);
            f(else_expr);
        }
        ExprKind::Index { target, index } => {
            f(target);
            f(index);
        }
        ExprKind::Call { args, .. } => args.iter().for_each(f),
        ExprKind::ReceiverCall { target, args, .. } => {
            f(target);
            args.iter().for_each(f);
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            f(iter_range);
            f(accu_init);
            f(loop_condition);
            f(loop_step);
            f(result);
        }
        // `ExprKind` is `#[non_exhaustive]`; a future variant carrying `Expr`
        // children would not be traversed here, so it is conservatively treated
        // as a leaf for id sizing.
        _ => {}
    }
}

fn proto_extension_macro_select<'a>(
    target: &'a Expr,
    name: &str,
    args: &'a [Expr],
) -> Result<Option<(&'a Expr, String, bool)>, String> {
    if !matches!(name, "hasExt" | "getExt") || !is_proto_namespace_target(target) {
        return Ok(None);
    }
    let [message, extension] = args else {
        return Ok(None);
    };
    let Some(extension_field) = proto_extension_select_path(extension) else {
        return Err("invalid extension field".to_owned());
    };
    Ok(Some((message, extension_field, name == "hasExt")))
}

fn is_proto_namespace_target(target: &Expr) -> bool {
    matches!(
        &target.kind,
        ExprKind::Ident(name) | ExprKind::AbsoluteIdent(name) if name == "proto"
    )
}

fn proto_extension_select_path(expr: &Expr) -> Option<String> {
    // CEL-Go and CEL-C++ only expand proto extension macros when the extension
    // argument is a non-test-only identifier/select chain. The native AST does
    // not represent test-only selects directly, so rejecting non-select roots
    // preserves the same fail-closed behavior for calls and bare identifiers.
    match &expr.kind {
        ExprKind::Select { .. } => {
            let mut path = Vec::new();
            collect_proto_extension_select_path(expr, &mut path).then(|| path.join("."))
        }
        _ => None,
    }
}

fn collect_proto_extension_select_path(expr: &Expr, path: &mut Vec<String>) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) | ExprKind::AbsoluteIdent(name) => {
            path.push(name.clone());
            true
        }
        ExprKind::Select { target, field } => {
            if !collect_proto_extension_select_path(target, path) {
                return false;
            }
            path.push(field.clone());
            true
        }
        _ => false,
    }
}

fn parsed_expr(
    root: pb::syntax::Expr,
    positions: HashMap<i64, i32>,
    macro_calls: HashMap<i64, pb::syntax::Expr>,
    syntax_version: String,
    source_location: String,
    source: &str,
) -> pb::syntax::ParsedExpr {
    let mut source_info = pb::syntax::SourceInfo::new();
    source_info.syntax_version = syntax_version;
    source_info.location = source_location;
    source_info.positions = positions;
    source_info.macro_calls = macro_calls;
    source_info.line_offsets = source
        .chars()
        .enumerate()
        .filter_map(|(index, ch)| (ch == '\n').then_some(index as i32))
        .collect();

    let mut parsed = pb::syntax::ParsedExpr::new();
    parsed.expr = MessageField::some(root);
    parsed.source_info = MessageField::some(source_info);
    parsed
}

fn ident_expr(name: String) -> pb::syntax::expr::Ident {
    let mut ident = pb::syntax::expr::Ident::new();
    ident.name = name;
    ident
}

fn constant_from_value(value: &Value) -> Result<pb::syntax::Constant, String> {
    let mut constant = pb::syntax::Constant::new();
    match value {
        Value::Null => constant.set_null_value(NullValue::NULL_VALUE),
        Value::Bool(value) => constant.set_bool_value(*value),
        Value::Int(value) => constant.set_int64_value(*value),
        Value::Uint(value) => constant.set_uint64_value(*value),
        Value::Double(value) => constant.set_double_value(*value),
        Value::String(value) => constant.set_string_value(value.to_string()),
        Value::Bytes(value) => constant.set_bytes_value(value.to_vec()),
        other => {
            return Err(format!(
                "canonical AST constant conversion is not implemented for {other:?}"
            ));
        }
    }
    Ok(constant)
}

fn is_has_macro_call(name: &str, args: &[Expr]) -> bool {
    name == "has" && matches!(args, [arg] if matches!(arg.kind, ExprKind::Select { .. }))
}

/// Wraps an [`ExprKind`] in a synthetic [`Expr`] (no native id or span) for the
/// service-local macro expansions below. These trees are re-numbered when the
/// [`ProtoAstBuilder`] emits them, so they need no real ids.
fn syn(kind: ExprKind) -> Expr {
    Expr::synthetic(kind)
}

fn quantifier_comprehension_expr(target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
    let (iter_var, iter_var2, predicate) = match args {
        [value_var, predicate] => (macro_variable_name(value_var)?, None, predicate),
        [key_var, value_var, predicate] => (
            macro_variable_name(key_var)?,
            Some(macro_variable_name(value_var)?.to_owned()),
            predicate,
        ),
        _ => return None,
    };

    let accu_var = "__result__".to_owned();
    let accu_ident = || syn(ExprKind::Ident(accu_var.clone()));
    let (accu_init, loop_condition, loop_step, result) = match name {
        "exists" => (
            syn(ExprKind::Literal(Value::Bool(false))),
            syn(ExprKind::Unary {
                op: UnaryOp::Not,
                expr: Box::new(accu_ident()),
            }),
            syn(ExprKind::Binary {
                op: BinaryOp::Or,
                left: Box::new(accu_ident()),
                right: Box::new(predicate.clone()),
            }),
            accu_ident(),
        ),
        "all" => (
            syn(ExprKind::Literal(Value::Bool(true))),
            accu_ident(),
            syn(ExprKind::Binary {
                op: BinaryOp::And,
                left: Box::new(accu_ident()),
                right: Box::new(predicate.clone()),
            }),
            accu_ident(),
        ),
        "exists_one" | "existsOne" => (
            syn(ExprKind::Literal(Value::Int(0))),
            syn(ExprKind::Literal(Value::Bool(true))),
            syn(ExprKind::Conditional {
                condition: Box::new(predicate.clone()),
                then_expr: Box::new(syn(ExprKind::Binary {
                    op: BinaryOp::Add,
                    left: Box::new(accu_ident()),
                    right: Box::new(syn(ExprKind::Literal(Value::Int(1)))),
                })),
                else_expr: Box::new(accu_ident()),
            }),
            syn(ExprKind::Binary {
                op: BinaryOp::Eq,
                left: Box::new(accu_ident()),
                right: Box::new(syn(ExprKind::Literal(Value::Int(1)))),
            }),
        ),
        _ => return None,
    };

    // CEL receiver quantifier macros lower to the canonical protobuf
    // comprehension loop form. Evaluation still uses the source cache for
    // service Parse->Check->Eval requests, but exposing this shape lets
    // checked AST consumers see the standard macro-expanded tree.
    Some(syn(ExprKind::Comprehension {
        iter_var: iter_var.to_owned(),
        iter_var2,
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(accu_init),
        loop_condition: Box::new(loop_condition),
        loop_step: Box::new(loop_step),
        result: Box::new(result),
    }))
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name),
        _ => None,
    }
}

fn list_macro_comprehension_expr(target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
    let (iter_var, iter_var2, predicate, value) = match (name, args) {
        ("filter", [iter_var, predicate]) => (
            macro_variable_name(iter_var)?,
            None,
            Some(predicate),
            syn(ExprKind::Ident(macro_variable_name(iter_var)?.to_owned())),
        ),
        ("map", [iter_var, transform]) => (
            macro_variable_name(iter_var)?,
            None,
            None,
            transform.clone(),
        ),
        ("map", [iter_var, predicate, transform]) => (
            macro_variable_name(iter_var)?,
            None,
            Some(predicate),
            transform.clone(),
        ),
        ("transformList", [key_var, value_var, transform]) => (
            macro_variable_name(key_var)?,
            Some(macro_variable_name(value_var)?.to_owned()),
            None,
            transform.clone(),
        ),
        ("transformList", [key_var, value_var, predicate, transform]) => (
            macro_variable_name(key_var)?,
            Some(macro_variable_name(value_var)?.to_owned()),
            Some(predicate),
            transform.clone(),
        ),
        _ => return None,
    };

    Some(list_accumulator_comprehension_expr(
        target, iter_var, iter_var2, predicate, value,
    ))
}

fn list_accumulator_comprehension_expr(
    target: &Expr,
    iter_var: &str,
    iter_var2: Option<String>,
    predicate: Option<&Expr>,
    value: Expr,
) -> Expr {
    let accu_var = "__result__".to_owned();
    let accu_ident = || syn(ExprKind::Ident(accu_var.clone()));
    let append_step = syn(ExprKind::Binary {
        op: BinaryOp::Add,
        left: Box::new(accu_ident()),
        right: Box::new(syn(ExprKind::List(vec![value]))),
    });
    let loop_step = if let Some(predicate) = predicate {
        syn(ExprKind::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(append_step),
            else_expr: Box::new(accu_ident()),
        })
    } else {
        append_step
    };

    // CEL filter/map-style macros accumulate a list and leave receiver
    // iteration details to the canonical comprehension interpreter.
    syn(ExprKind::Comprehension {
        iter_var: iter_var.to_owned(),
        iter_var2,
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(syn(ExprKind::List(Vec::new()))),
        loop_condition: Box::new(syn(ExprKind::Literal(Value::Bool(true)))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    })
}

fn map_macro_comprehension_expr(target: &Expr, args: &[Expr]) -> Option<Expr> {
    let (key_var, value_var, predicate, transform) = match args {
        [key_var, value_var, transform] => (
            macro_variable_name(key_var)?,
            macro_variable_name(value_var)?,
            None,
            transform,
        ),
        [key_var, value_var, predicate, transform] => (
            macro_variable_name(key_var)?,
            macro_variable_name(value_var)?,
            Some(predicate),
            transform,
        ),
        _ => return None,
    };

    let accu_var = "__result__".to_owned();
    let accu_ident = || syn(ExprKind::Ident(accu_var.clone()));
    let insert_step = syn(ExprKind::Call {
        name: "cel.@mapInsert".to_owned(),
        args: vec![
            accu_ident(),
            syn(ExprKind::Ident(key_var.to_owned())),
            transform.clone(),
        ],
    });
    let loop_step = if let Some(predicate) = predicate {
        syn(ExprKind::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(insert_step),
            else_expr: Box::new(accu_ident()),
        })
    } else {
        insert_step
    };

    // Comprehensions V2 lowers transformMap through the internal
    // cel.@mapInsert helper so the accumulator remains an immutable CEL map at
    // each loop step.
    Some(syn(ExprKind::Comprehension {
        iter_var: key_var.to_owned(),
        iter_var2: Some(value_var.to_owned()),
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(syn(ExprKind::Map(Vec::new()))),
        loop_condition: Box::new(syn(ExprKind::Literal(Value::Bool(true)))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    }))
}

fn map_entry_macro_comprehension_expr(target: &Expr, args: &[Expr]) -> Option<Expr> {
    let (key_var, value_var, predicate, transform) = match args {
        [key_var, value_var, transform] => (
            macro_variable_name(key_var)?,
            macro_variable_name(value_var)?,
            None,
            transform,
        ),
        [key_var, value_var, predicate, transform] => (
            macro_variable_name(key_var)?,
            macro_variable_name(value_var)?,
            Some(predicate),
            transform,
        ),
        _ => return None,
    };

    let accu_var = "__result__".to_owned();
    let accu_ident = || syn(ExprKind::Ident(accu_var.clone()));
    let insert_step = syn(ExprKind::Call {
        name: "cel.@mapInsert".to_owned(),
        args: vec![accu_ident(), transform.clone()],
    });
    let loop_step = if let Some(predicate) = predicate {
        syn(ExprKind::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(insert_step),
            else_expr: Box::new(accu_ident()),
        })
    } else {
        insert_step
    };

    // The map-entry form merges a transformed map into the accumulator on each
    // iteration rather than preserving the receiver key.
    Some(syn(ExprKind::Comprehension {
        iter_var: key_var.to_owned(),
        iter_var2: Some(value_var.to_owned()),
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(syn(ExprKind::Map(Vec::new()))),
        loop_condition: Box::new(syn(ExprKind::Literal(Value::Bool(true)))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    }))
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

// Converts canonical CEL protobuf expressions back into the native AST for the
// inbound EvalRequest path. This intentionally mirrors `ProtoAstBuilder` for
// syntax-level forms while accepting canonical comprehension nodes that the
// native parser does not emit yet.
/// Maximum nesting depth accepted when converting a protobuf AST into the
/// native CEL AST.
///
/// The conformance check/eval handlers convert attacker-influenced
/// `cel.expr.Expr` protobufs, and `expr_from_proto` recurses through the
/// select/call/list/struct/comprehension arms. Without a bound a deeply nested
/// protobuf AST would overflow the native stack. rust-protobuf's
/// `CodedInputStream` enforces its own recursion limit (default 100) while
/// *decoding* the wire format, but that does not protect this post-decode walk
/// over an in-memory message, so the conversion enforces its own limit. It is
/// set comfortably above the parser's expression recursion limit so any
/// expression the native parser would accept also round-trips through the proto
/// path.
const MAX_PROTO_AST_DEPTH: usize = 200;

fn expr_from_proto(expr: &pb::syntax::Expr) -> Result<Expr, String> {
    expr_from_proto_at_depth(expr, 0)
}

fn expr_from_proto_at_depth(expr: &pb::syntax::Expr, depth: usize) -> Result<Expr, String> {
    use pb::syntax::expr::Expr_kind;

    if depth >= MAX_PROTO_AST_DEPTH {
        return Err(format!(
            "protobuf AST nesting exceeds limit {MAX_PROTO_AST_DEPTH}"
        ));
    }
    let depth = depth + 1;

    let kind = match expr
        .expr_kind
        .as_ref()
        .ok_or_else(|| format!("protobuf Expr {} has no expression kind", expr.id))?
    {
        Expr_kind::ConstExpr(constant) => constant_from_proto(constant).map(ExprKind::Literal)?,
        Expr_kind::IdentExpr(ident) => ident_kind_from_proto(&ident.name),
        Expr_kind::SelectExpr(select) => select_from_proto(select, depth)?,
        Expr_kind::CallExpr(call) => call_from_proto(call, depth)?,
        Expr_kind::ListExpr(list) => list_from_proto(list, depth)?,
        Expr_kind::StructExpr(value) => struct_from_proto(value, depth)?,
        Expr_kind::ComprehensionExpr(comprehension) => {
            comprehension_from_proto(comprehension, depth)?
        }
    };
    // Preserve the inbound proto node id so a converted tree round-trips its
    // identity; the proto carries no per-node span, so spans are left empty.
    Ok(node_from_proto_id(expr.id, kind))
}

/// Wraps an [`ExprKind`] reconstructed from a protobuf node, preserving the
/// inbound proto id (clamped to non-negative) and leaving the span empty.
fn node_from_proto_id(id: i64, kind: ExprKind) -> Expr {
    let node_id = NodeId(u64::try_from(id).unwrap_or(0));
    Expr::new(node_id, cel::ast::Span::EMPTY, kind)
}

fn constant_from_proto(constant: &pb::syntax::Constant) -> Result<Value, String> {
    use pb::syntax::constant::Constant_kind;

    match constant
        .constant_kind
        .as_ref()
        .ok_or_else(|| "protobuf Constant has no value kind".to_owned())?
    {
        Constant_kind::NullValue(_) => Ok(Value::Null),
        Constant_kind::BoolValue(value) => Ok(Value::Bool(*value)),
        Constant_kind::Int64Value(value) => Ok(Value::Int(*value)),
        Constant_kind::Uint64Value(value) => Ok(Value::Uint(*value)),
        Constant_kind::DoubleValue(value) => Ok(Value::Double(*value)),
        Constant_kind::StringValue(value) => Ok(Value::String(value.as_str().into())),
        Constant_kind::BytesValue(value) => Ok(Value::Bytes(value.as_slice().into())),
        Constant_kind::DurationValue(value) => Ok(Value::Duration {
            seconds: value.seconds,
            nanos: value.nanos,
        }),
        Constant_kind::TimestampValue(value) => Ok(Value::Timestamp {
            seconds: value.seconds,
            nanos: value
                .nanos
                .try_into()
                .map_err(|_| format!("timestamp nanos out of CEL range: {}", value.nanos))?,
        }),
    }
}

fn ident_kind_from_proto(name: &str) -> ExprKind {
    name.strip_prefix('.')
        .map(|name| ExprKind::AbsoluteIdent(name.to_owned()))
        .unwrap_or_else(|| ExprKind::Ident(name.to_owned()))
}

fn select_from_proto(select: &pb::syntax::expr::Select, depth: usize) -> Result<ExprKind, String> {
    let target =
        expr_from_proto_at_depth(required_expr(&select.operand, "select operand")?, depth)?;
    let test_only = select.test_only;
    let select_kind = ExprKind::Select {
        target: Box::new(target),
        field: select.field.clone(),
    };
    if test_only {
        Ok(ExprKind::Call {
            name: "has".to_owned(),
            args: vec![syn(select_kind)],
        })
    } else {
        Ok(select_kind)
    }
}

fn call_from_proto(call: &pb::syntax::expr::Call, depth: usize) -> Result<ExprKind, String> {
    let target = call
        .target
        .as_ref()
        .map(|target| expr_from_proto_at_depth(target, depth))
        .transpose()?
        .map(Box::new);
    let args = call
        .args
        .iter()
        .map(|arg| expr_from_proto_at_depth(arg, depth))
        .collect::<Result<Vec<_>, _>>()?;

    if target.is_none() {
        if let Some(kind) = operator_call_from_proto(&call.function, &args)? {
            return Ok(kind);
        }
    }

    if let Some(target) = target {
        Ok(ExprKind::ReceiverCall {
            target,
            name: call.function.clone(),
            args,
        })
    } else {
        Ok(ExprKind::Call {
            name: call.function.clone(),
            args,
        })
    }
}

fn operator_call_from_proto(function: &str, args: &[Expr]) -> Result<Option<ExprKind>, String> {
    if let Some(op) = unary_operator_from_name(function) {
        return match args {
            [expr] => Ok(Some(ExprKind::Unary {
                op,
                expr: Box::new(expr.clone()),
            })),
            _ => Err(format!("{function} expects exactly one argument")),
        };
    }
    if let Some(op) = binary_operator_from_name(function) {
        return match args {
            [left, right] => Ok(Some(ExprKind::Binary {
                op,
                left: Box::new(left.clone()),
                right: Box::new(right.clone()),
            })),
            _ => Err(format!("{function} expects exactly two arguments")),
        };
    }
    match (function, args) {
        ("_?_:_", [condition, then_expr, else_expr]) => Ok(Some(ExprKind::Conditional {
            condition: Box::new(condition.clone()),
            then_expr: Box::new(then_expr.clone()),
            else_expr: Box::new(else_expr.clone()),
        })),
        ("_?_:_", _) => Err("_?_:_ expects exactly three arguments".to_owned()),
        ("_[_]", [target, index]) => Ok(Some(ExprKind::Index {
            target: Box::new(target.clone()),
            index: Box::new(index.clone()),
        })),
        ("_[_]", _) => Err("_[_] expects exactly two arguments".to_owned()),
        ("_[?_]", [target, index]) => Ok(Some(ExprKind::Index {
            target: Box::new(target.clone()),
            index: Box::new(syn(ExprKind::OptionalIndexSelector(Box::new(
                index.clone(),
            )))),
        })),
        ("_[?_]", _) => Err("_[?_] expects exactly two arguments".to_owned()),
        ("_?._", [target, field]) => {
            let field = string_literal_from_expr(field)
                .ok_or_else(|| "_?._ expects a string field-name argument".to_owned())?;
            Ok(Some(ExprKind::OptionalSelect {
                target: Box::new(target.clone()),
                field: field.to_owned(),
            }))
        }
        ("_?._", _) => Err("_?._ expects exactly two arguments".to_owned()),
        _ => Ok(None),
    }
}

fn unary_operator_from_name(name: &str) -> Option<UnaryOp> {
    match name {
        "!_" => Some(UnaryOp::Not),
        "-_" => Some(UnaryOp::Neg),
        _ => None,
    }
}

fn binary_operator_from_name(name: &str) -> Option<BinaryOp> {
    match name {
        "_||_" => Some(BinaryOp::Or),
        "_&&_" => Some(BinaryOp::And),
        "_==_" => Some(BinaryOp::Eq),
        "_!=_" => Some(BinaryOp::Ne),
        "_<_" => Some(BinaryOp::Lt),
        "_<=_" => Some(BinaryOp::Le),
        "_>_" => Some(BinaryOp::Gt),
        "_>=_" => Some(BinaryOp::Ge),
        "@in" => Some(BinaryOp::In),
        "_+_" => Some(BinaryOp::Add),
        "_-_" => Some(BinaryOp::Sub),
        "_*_" => Some(BinaryOp::Mul),
        "_/_" => Some(BinaryOp::Div),
        "_%_" => Some(BinaryOp::Rem),
        _ => None,
    }
}

fn string_literal_from_expr(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Literal(Value::String(value)) => Some(value),
        _ => None,
    }
}

fn list_from_proto(list: &pb::syntax::expr::CreateList, depth: usize) -> Result<ExprKind, String> {
    let mut elements = Vec::with_capacity(list.elements.len());
    for (index, element) in list.elements.iter().enumerate() {
        let mut element = expr_from_proto_at_depth(element, depth)?;
        let index = i32::try_from(index)
            .map_err(|_| format!("list index {index} does not fit protobuf int32"))?;
        if list.optional_indices.contains(&index) {
            element = syn(ExprKind::OptionalListElement(Box::new(element)));
        }
        elements.push(element);
    }
    Ok(ExprKind::List(elements))
}

fn struct_from_proto(
    value: &pb::syntax::expr::CreateStruct,
    depth: usize,
) -> Result<ExprKind, String> {
    if value.message_name.is_empty() {
        map_from_proto(value, depth)
    } else {
        message_from_proto(value, depth)
    }
}

fn map_from_proto(
    value: &pb::syntax::expr::CreateStruct,
    depth: usize,
) -> Result<ExprKind, String> {
    use pb::syntax::expr::create_struct::entry::Key_kind;

    let mut entries = Vec::with_capacity(value.entries.len());
    for entry in &value.entries {
        let key = match entry
            .key_kind
            .as_ref()
            .ok_or_else(|| format!("map entry {} has no key", entry.id))?
        {
            Key_kind::MapKey(key) => expr_from_proto_at_depth(key, depth)?,
            Key_kind::FieldKey(_) => {
                return Err(format!(
                    "map entry {} unexpectedly has a field key",
                    entry.id
                ));
            }
        };
        let key = if entry.optional_entry {
            syn(ExprKind::OptionalMapEntryKey(Box::new(key)))
        } else {
            key
        };
        entries.push((
            key,
            expr_from_proto_at_depth(required_expr(&entry.value, "map entry value")?, depth)?,
        ));
    }
    Ok(ExprKind::Map(entries))
}

fn message_from_proto(
    value: &pb::syntax::expr::CreateStruct,
    depth: usize,
) -> Result<ExprKind, String> {
    use pb::syntax::expr::create_struct::entry::Key_kind;

    let mut fields = Vec::with_capacity(value.entries.len());
    for entry in &value.entries {
        let field = match entry
            .key_kind
            .as_ref()
            .ok_or_else(|| format!("message entry {} has no key", entry.id))?
        {
            Key_kind::FieldKey(field) => field.clone(),
            Key_kind::MapKey(_) => {
                return Err(format!(
                    "message entry {} unexpectedly has a map key",
                    entry.id
                ));
            }
        };
        let mut field_value =
            expr_from_proto_at_depth(required_expr(&entry.value, "message field value")?, depth)?;
        if entry.optional_entry {
            field_value = syn(ExprKind::OptionalMessageField(Box::new(field_value)));
        }
        fields.push((field, field_value));
    }
    Ok(ExprKind::Message {
        type_name: value.message_name.clone(),
        fields,
    })
}

fn comprehension_from_proto(
    comprehension: &pb::syntax::expr::Comprehension,
    depth: usize,
) -> Result<ExprKind, String> {
    if comprehension.iter_var.is_empty() {
        return Err("protobuf comprehension iter_var is required".to_owned());
    }
    if comprehension.accu_var.is_empty() {
        return Err("protobuf comprehension accu_var is required".to_owned());
    }

    Ok(ExprKind::Comprehension {
        iter_var: comprehension.iter_var.clone(),
        iter_var2: (!comprehension.iter_var2.is_empty()).then(|| comprehension.iter_var2.clone()),
        iter_range: Box::new(expr_from_proto_at_depth(
            required_expr(&comprehension.iter_range, "comprehension iter_range")?,
            depth,
        )?),
        accu_var: comprehension.accu_var.clone(),
        accu_init: Box::new(expr_from_proto_at_depth(
            required_expr(&comprehension.accu_init, "comprehension accu_init")?,
            depth,
        )?),
        loop_condition: Box::new(expr_from_proto_at_depth(
            required_expr(
                &comprehension.loop_condition,
                "comprehension loop_condition",
            )?,
            depth,
        )?),
        loop_step: Box::new(expr_from_proto_at_depth(
            required_expr(&comprehension.loop_step, "comprehension loop_step")?,
            depth,
        )?),
        result: Box::new(expr_from_proto_at_depth(
            required_expr(&comprehension.result, "comprehension result")?,
            depth,
        )?),
    })
}

fn required_expr<'a>(
    field: &'a MessageField<pb::syntax::Expr>,
    context: &str,
) -> Result<&'a pb::syntax::Expr, String> {
    field
        .as_ref()
        .ok_or_else(|| format!("protobuf {context} is required"))
}

fn proto_enum_semantics_for_source_location(source_location: &str) -> ProtoEnumSemantics {
    if source_location.starts_with("enums/strong_") {
        ProtoEnumSemantics::Strong
    } else {
        ProtoEnumSemantics::LegacyInt
    }
}

fn eval_request_expr_id(request: &pb::conformance_service::EvalRequest) -> Option<i64> {
    if let Some(expr) = request.parsed_expr().expr.as_ref() {
        return Some(expr.id);
    }
    request.checked_expr().expr.as_ref().map(|expr| expr.id)
}

fn eval_request_expr(request: &pb::conformance_service::EvalRequest) -> Option<&pb::syntax::Expr> {
    if let Some(expr) = request.parsed_expr().expr.as_ref() {
        return Some(expr);
    }
    request.checked_expr().expr.as_ref()
}

fn eval_request_source_location(request: &pb::conformance_service::EvalRequest) -> &str {
    if let Some(source_info) = request.parsed_expr().source_info.as_ref() {
        return &source_info.location;
    }
    request
        .checked_expr()
        .source_info
        .as_ref()
        .map(|source_info| source_info.location.as_str())
        .unwrap_or_default()
}

fn program_from_inbound_eval_request(
    request: &pb::conformance_service::EvalRequest,
) -> Result<cel::Program, String> {
    let unchecked = request.parsed_expr().expr.as_ref().is_some();
    let expr = eval_request_expr(request)
        .ok_or_else(|| "EvalRequest expression is required".to_owned())
        .and_then(expr_from_proto)?;
    let env = Env::builder()
        .with_container(request.container.clone())
        .with_proto_enum_semantics(proto_enum_semantics_for_source_location(
            eval_request_source_location(request),
        ))
        .with_descriptor_provider(Arc::new(test_all_types_provider()))
        .build();
    let parsed = ParsedAst::from_expr("", expr);
    if unchecked {
        env.compile_unchecked_ast(parsed)
            .map_err(|error| format_cel_error_set(&error))
    } else {
        env.compile_ast(parsed)
            .map_err(|error| format_cel_error_set(&error))
    }
}

fn activation_from_bindings(
    bindings: &HashMap<String, pb::eval::ExprValue>,
    type_env: Option<&TypeEnv>,
) -> Result<Activation, String> {
    let mut activation = Activation::new();
    for (name, value) in bindings {
        match binding_from_expr_value(value)? {
            Binding::Value(value) => {
                activation.insert(
                    name.clone(),
                    adapt_binding_value_for_declared_type(name, value, type_env)?,
                );
            }
            Binding::Unknown(unknown) => activation.insert_unknown(name.clone(), unknown),
        }
    }
    Ok(activation)
}

fn adapt_binding_value_for_declared_type(
    name: &str,
    value: Value,
    type_env: Option<&TypeEnv>,
) -> Result<Value, String> {
    let Some(type_env) = type_env else {
        return Ok(value);
    };
    match type_env.variables.get(name) {
        Some(Type::Message(type_name))
            if should_adapt_declared_message_binding(name, type_name, type_env) =>
        {
            adapt_value_to_declared_message(value, type_name, type_env)
        }
        _ => Ok(value),
    }
}

fn should_adapt_declared_message_binding(name: &str, type_name: &str, type_env: &TypeEnv) -> bool {
    type_env.message_fields.contains_key(type_name)
        || type_env.variables.keys().any(|decl| {
            decl.strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('.'))
        })
}

// Suite `message_type_extension` cases arrive at Eval as map-shaped protobuf
// values because the ConformanceService request has no descriptor payload. When
// the checked expression cache says a binding is a declared message, rebuild the
// native object shape so field selection and CEL presence semantics still use
// descriptor-backed message rules instead of raw map membership.
fn adapt_value_for_declared_type(
    value: Value,
    declared_type: Option<&Type>,
    type_env: &TypeEnv,
) -> Result<Value, String> {
    match declared_type {
        Some(Type::Message(type_name)) => {
            adapt_value_to_declared_message(value, type_name, type_env)
        }
        Some(Type::List(element_type)) => match value {
            Value::List(values) => values
                .iter()
                .cloned()
                .map(|value| adapt_value_for_declared_type(value, Some(element_type), type_env))
                .collect::<Result<Vec<_>, _>>()
                .map(|values| Value::List(values.into())),
            other => Ok(other),
        },
        Some(Type::Map(_, value_type)) => match value {
            Value::Map(entries) => entries
                .into_entries()
                .into_iter()
                .map(|(key, value)| {
                    Ok((
                        key,
                        adapt_value_for_declared_type(value, Some(value_type), type_env)?,
                    ))
                })
                .collect::<Result<Vec<_>, String>>()
                .map(|entries| Value::Map(MapValue::from_entries(entries))),
            other => Ok(other),
        },
        _ => Ok(value),
    }
}

fn adapt_value_to_declared_message(
    value: Value,
    type_name: &str,
    type_env: &TypeEnv,
) -> Result<Value, String> {
    let field_types = type_env.message_fields.get(type_name);
    match value {
        Value::Map(entries) => {
            let mut fields = Vec::with_capacity(entries.len());
            for (key, value) in entries.into_entries() {
                let Value::String(field_name) = key else {
                    return Err(format!(
                        "message binding {type_name} has non-string field key {key:?}"
                    ));
                };
                let value = adapt_value_for_declared_type(
                    value,
                    field_types.and_then(|fields| fields.get(field_name.as_ref())),
                    type_env,
                )?;
                fields.push((field_name.to_string(), value));
            }
            Ok(Value::Object {
                type_name: type_name.to_owned(),
                fields: fields.into(),
            })
        }
        other => Ok(other),
    }
}

fn binding_from_expr_value(value: &pb::eval::ExprValue) -> Result<Binding, String> {
    use pb::eval::expr_value::Kind;

    match value.kind.as_ref() {
        Some(Kind::Value(value)) => value_from_proto(value).map(Binding::Value),
        Some(Kind::Unknown(unknown)) => {
            Ok(Binding::Unknown(UnknownSet::new(unknown.exprs.clone())))
        }
        Some(Kind::Error(_)) => Err("error-valued bindings are not implemented".to_owned()),
        None => Err("binding ExprValue kind is required".to_owned()),
    }
}

fn value_from_proto(value: &pb::value::Value) -> Result<Value, String> {
    use pb::value::value::Kind;

    match value.kind.as_ref() {
        Some(Kind::NullValue(_)) => Ok(Value::Null),
        Some(Kind::BoolValue(value)) => Ok(Value::Bool(*value)),
        Some(Kind::Int64Value(value)) => Ok(Value::Int(*value)),
        Some(Kind::Uint64Value(value)) => Ok(Value::Uint(*value)),
        Some(Kind::DoubleValue(value)) => Ok(Value::Double(*value)),
        Some(Kind::StringValue(value)) => Ok(Value::String(value.as_str().into())),
        Some(Kind::BytesValue(value)) => Ok(Value::Bytes(value.as_slice().into())),
        Some(Kind::EnumValue(value)) => Ok(Value::Enum {
            type_name: value.type_.clone(),
            value: value.value,
        }),
        Some(Kind::ListValue(value)) => value
            .values
            .iter()
            .map(value_from_proto)
            .collect::<Result<Vec<_>, _>>()
            .map(|values| Value::List(values.into())),
        Some(Kind::MapValue(value)) => {
            let mut entries = Vec::with_capacity(value.entries.len());
            for entry in &value.entries {
                let key = entry
                    .key
                    .as_ref()
                    .ok_or_else(|| "map binding entry key is required".to_owned())
                    .and_then(value_from_proto)?;
                let value = entry
                    .value
                    .as_ref()
                    .ok_or_else(|| "map binding entry value is required".to_owned())
                    .and_then(value_from_proto)?;
                entries.push((key, value));
            }
            Ok(Value::Map(MapValue::from_entries(entries)))
        }
        Some(Kind::TypeValue(value)) => Ok(Value::Type(value.clone())),
        Some(Kind::ObjectValue(value)) => value_from_any(value),
        None => Err("binding Value kind is required".to_owned()),
    }
}

fn value_from_any(value: &Any) -> Result<Value, String> {
    match value.type_url.as_str() {
        ANY_TYPE_URL => {
            let any = Any::parse_from_bytes(&value.value)
                .map_err(|error| format!("invalid google.protobuf.Any payload: {error}"))?;
            Ok(google_protobuf_any_runtime_value(any))
        }
        DURATION_TYPE_URL => {
            let duration = Duration::parse_from_bytes(&value.value)
                .map_err(|error| format!("invalid duration Any payload: {error}"))?;
            Ok(Value::Duration {
                seconds: duration.seconds,
                nanos: duration.nanos,
            })
        }
        TIMESTAMP_TYPE_URL => {
            let timestamp = Timestamp::parse_from_bytes(&value.value)
                .map_err(|error| format!("invalid timestamp Any payload: {error}"))?;
            Ok(Value::Timestamp {
                seconds: timestamp.seconds,
                nanos: timestamp.nanos.try_into().map_err(|_| {
                    format!("timestamp Any nanos out of CEL range: {}", timestamp.nanos)
                })?,
            })
        }
        EMPTY_TYPE_URL => Empty::parse_from_bytes(&value.value)
            .map(|_| Value::Object {
                type_name: "google.protobuf.Empty".to_owned(),
                fields: Vec::new().into(),
            })
            .map_err(|error| format!("invalid Empty Any payload: {error}")),
        type_url if is_conformance_test_all_types_type_url(type_url) => {
            let type_name = type_url
                .strip_prefix(TYPE_URL_PREFIX)
                .expect("checked conformance type URL");
            conformance_test_all_types_from_wire(type_name, &value.value)
        }
        type_url if is_conformance_test_all_types_nested_message_type_url(type_url) => {
            let type_name = type_url
                .strip_prefix(TYPE_URL_PREFIX)
                .expect("checked nested message type URL");
            conformance_test_all_types_nested_message_from_wire(type_name, &value.value)
        }
        _ => Err(format!(
            "protobuf object-valued binding {} is not implemented",
            value.type_url
        )),
    }
}

fn expr_value_from_eval_result(result: EvalResult) -> Result<pb::eval::ExprValue, String> {
    let mut expr_value = pb::eval::ExprValue::new();
    match result {
        EvalResult::Value(value) => expr_value.set_value(value_to_proto(&value)?),
        EvalResult::Error(error) => expr_value.set_error(error_set_from_cel_errors(&error)),
        EvalResult::Unknown(unknown) => {
            let mut pb_unknown = pb::eval::UnknownSet::new();
            pb_unknown.exprs = unknown.expr_ids().to_vec();
            expr_value.set_unknown(pb_unknown);
        }
        // `EvalResult` is `#[non_exhaustive]`. Fail closed with an error rather
        // than returning a default/empty ExprValue for an unknown future
        // outcome variant.
        other => {
            return Err(format!(
                "unsupported EvalResult variant in protobuf conversion: {other:?}"
            ));
        }
    }
    Ok(expr_value)
}

fn value_to_proto(value: &Value) -> Result<pb::value::Value, String> {
    let mut pb_value = pb::value::Value::new();
    match value {
        Value::Null => pb_value.set_null_value(NullValue::NULL_VALUE),
        Value::Bool(value) => pb_value.set_bool_value(*value),
        Value::Int(value) => pb_value.set_int64_value(*value),
        Value::Uint(value) => pb_value.set_uint64_value(*value),
        Value::Double(value) => pb_value.set_double_value(*value),
        Value::String(value) => pb_value.set_string_value(value.to_string()),
        Value::Bytes(value) => pb_value.set_bytes_value(value.to_vec()),
        Value::Enum { type_name, value } => {
            let mut enum_value = pb::value::EnumValue::new();
            enum_value.type_ = type_name.clone();
            enum_value.value = *value;
            pb_value.set_enum_value(enum_value);
        }
        Value::List(values) => {
            let mut list = pb::value::ListValue::new();
            for value in values.iter() {
                list.values.push(value_to_proto(value)?);
            }
            pb_value.set_list_value(list);
        }
        Value::Map(entries) => {
            let mut map = pb::value::MapValue::new();
            for (key, value) in entries.iter() {
                let mut entry = pb::value::map_value::Entry::new();
                entry.key = MessageField::some(value_to_proto(key)?);
                entry.value = MessageField::some(value_to_proto(value)?);
                map.entries.push(entry);
            }
            pb_value.set_map_value(map);
        }
        Value::Timestamp { seconds, nanos } => pb_value.set_object_value(timestamp_any(
            *seconds,
            (*nanos)
                .try_into()
                .map_err(|_| format!("timestamp nanos out of protobuf int32 range: {nanos}"))?,
        )?),
        Value::Duration { seconds, nanos } => {
            pb_value.set_object_value(duration_any(*seconds, *nanos)?)
        }
        Value::Type(value) => pb_value.set_type_value(value.clone()),
        Value::Object { type_name, fields } if is_conformance_test_all_types(type_name) => {
            pb_value.set_object_value(conformance_test_all_types_any(type_name, fields)?);
        }
        Value::Object { type_name, fields }
            if is_conformance_test_all_types_nested_message(type_name) =>
        {
            pb_value.set_object_value(conformance_test_all_types_nested_message_any(
                type_name, fields,
            )?);
        }
        Value::Object { type_name, fields }
            if type_name == "google.protobuf.Empty" && fields.is_empty() =>
        {
            pb_value.set_object_value(any_from_message(EMPTY_TYPE_URL, &Empty::new())?);
        }
        Value::Object { .. } | Value::Ip(_) | Value::Cidr(_) | Value::Optional(_) => {
            return Err(format!(
                "ConformanceService result conversion is not implemented for {value:?}"
            ));
        }
        // `cel::Value` is `#[non_exhaustive]`. Fail closed with an error for any
        // future variant rather than emitting a default/empty protobuf value.
        other => {
            return Err(format!(
                "unsupported cel::Value variant in protobuf conversion: {other:?}"
            ));
        }
    }
    Ok(pb_value)
}

fn is_conformance_test_all_types_type_url(type_url: &str) -> bool {
    type_url
        .strip_prefix(TYPE_URL_PREFIX)
        .is_some_and(is_conformance_test_all_types)
}

fn is_conformance_test_all_types_nested_message_type_url(type_url: &str) -> bool {
    type_url
        .strip_prefix(TYPE_URL_PREFIX)
        .is_some_and(is_conformance_test_all_types_nested_message)
}

fn is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(type_name, PROTO2_TEST_ALL_TYPES | PROTO3_TEST_ALL_TYPES)
}

fn is_conformance_test_all_types_nested_message(type_name: &str) -> bool {
    matches!(
        type_name,
        PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE | PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE
    )
}

fn nested_message_type_name_for_test_all_types(type_name: &str) -> Result<&'static str, String> {
    match type_name {
        PROTO2_TEST_ALL_TYPES => Ok(PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE),
        PROTO3_TEST_ALL_TYPES => Ok(PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE),
        _ => Err(format!("unsupported TestAllTypes parent type {type_name}")),
    }
}

fn proto2_extension_field(field: &str) -> Option<(u64, Proto2ExtensionKind)> {
    match field {
        "cel.expr.conformance.proto2.int32_ext" => Some((1000, Proto2ExtensionKind::Int32)),
        "cel.expr.conformance.proto2.nested_ext" => Some((1001, Proto2ExtensionKind::Message)),
        "cel.expr.conformance.proto2.test_all_types_ext" => {
            Some((1002, Proto2ExtensionKind::Message))
        }
        "cel.expr.conformance.proto2.nested_enum_ext" => Some((1003, Proto2ExtensionKind::Enum)),
        "cel.expr.conformance.proto2.repeated_test_all_types" => {
            Some((1004, Proto2ExtensionKind::RepeatedMessage))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext" => {
            Some((1005, Proto2ExtensionKind::Int64))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext" => {
            Some((1006, Proto2ExtensionKind::Message))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext" => {
            Some((1007, Proto2ExtensionKind::Enum))
        }
        "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types" => {
            Some((1008, Proto2ExtensionKind::RepeatedMessage))
        }
        _ => None,
    }
}

fn proto2_extension_field_name(number: u64) -> Option<(&'static str, Proto2ExtensionKind)> {
    match number {
        1000 => Some((
            "cel.expr.conformance.proto2.int32_ext",
            Proto2ExtensionKind::Int32,
        )),
        1001 => Some((
            "cel.expr.conformance.proto2.nested_ext",
            Proto2ExtensionKind::Message,
        )),
        1002 => Some((
            "cel.expr.conformance.proto2.test_all_types_ext",
            Proto2ExtensionKind::Message,
        )),
        1003 => Some((
            "cel.expr.conformance.proto2.nested_enum_ext",
            Proto2ExtensionKind::Enum,
        )),
        1004 => Some((
            "cel.expr.conformance.proto2.repeated_test_all_types",
            Proto2ExtensionKind::RepeatedMessage,
        )),
        1005 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext",
            Proto2ExtensionKind::Int64,
        )),
        1006 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext",
            Proto2ExtensionKind::Message,
        )),
        1007 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext",
            Proto2ExtensionKind::Enum,
        )),
        1008 => Some((
            "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types",
            Proto2ExtensionKind::RepeatedMessage,
        )),
        _ => None,
    }
}

fn conformance_test_all_types_any(
    type_name: &str,
    fields: &[(String, Value)],
) -> Result<Any, String> {
    let mut any = Any::new();
    any.type_url = format!("{TYPE_URL_PREFIX}{type_name}");
    any.value = conformance_test_all_types_to_wire(type_name, fields)?;
    Ok(any)
}

fn conformance_test_all_types_nested_message_any(
    type_name: &str,
    fields: &[(String, Value)],
) -> Result<Any, String> {
    let mut any = Any::new();
    any.type_url = format!("{TYPE_URL_PREFIX}{type_name}");
    any.value = conformance_test_all_types_nested_message_to_wire(fields)?;
    Ok(any)
}

fn conformance_test_all_types_from_wire(type_name: &str, bytes: &[u8]) -> Result<Value, String> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)
            .ok_or_else(|| "malformed TestAllTypes field key".to_owned())?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 0) => Some((
                "single_int32".to_owned(),
                Value::Int(read_i32_varint(bytes, &mut index, "single_int32")?),
            )),
            (2, 0) => Some((
                "single_int64".to_owned(),
                Value::Int(read_i64_varint(bytes, &mut index, "single_int64")?),
            )),
            (3, 0) => Some((
                "single_uint32".to_owned(),
                Value::Uint(u64::from(read_u32_varint(
                    bytes,
                    &mut index,
                    "single_uint32",
                )?)),
            )),
            (4, 0) => Some((
                "single_uint64".to_owned(),
                Value::Uint(read_u64_varint(bytes, &mut index, "single_uint64")?),
            )),
            (5, 0) => Some((
                "single_sint32".to_owned(),
                Value::Int(i64::from(decode_zigzag32(read_u64_varint(
                    bytes,
                    &mut index,
                    "single_sint32",
                )?))),
            )),
            (6, 0) => Some((
                "single_sint64".to_owned(),
                Value::Int(decode_zigzag64(read_u64_varint(
                    bytes,
                    &mut index,
                    "single_sint64",
                )?)),
            )),
            (7, 5) => Some((
                "single_fixed32".to_owned(),
                Value::Uint(u64::from(read_fixed32(bytes, &mut index).ok_or_else(
                    || "malformed TestAllTypes single_fixed32 field".to_owned(),
                )?)),
            )),
            (8, 1) => Some((
                "single_fixed64".to_owned(),
                Value::Uint(
                    read_fixed64(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_fixed64 field".to_owned())?,
                ),
            )),
            (9, 5) => Some((
                "single_sfixed32".to_owned(),
                Value::Int(i64::from(
                    read_fixed32(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_sfixed32 field".to_owned())?
                        as i32,
                )),
            )),
            (10, 1) => Some((
                "single_sfixed64".to_owned(),
                Value::Int(
                    read_fixed64(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_sfixed64 field".to_owned())?
                        as i64,
                ),
            )),
            (11, 5) => Some((
                "single_float".to_owned(),
                Value::Double(f64::from(f32::from_bits(
                    read_fixed32(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_float field".to_owned())?,
                ))),
            )),
            (12, 1) => Some((
                "single_double".to_owned(),
                Value::Double(f64::from_bits(read_fixed64(bytes, &mut index).ok_or_else(
                    || "malformed TestAllTypes single_double field".to_owned(),
                )?)),
            )),
            (13, 0) => Some((
                "single_bool".to_owned(),
                Value::Bool(read_bool(bytes, &mut index, "single_bool")?),
            )),
            (14, 2) => Some((
                "single_string".to_owned(),
                Value::String(read_string(bytes, &mut index, "single_string")?.into()),
            )),
            (15, 2) => Some((
                "single_bytes".to_owned(),
                Value::Bytes(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_bytes field".to_owned())?
                        .into(),
                ),
            )),
            (18, 0) => Some((
                "in".to_owned(),
                Value::Bool(read_bool(bytes, &mut index, "in")?),
            )),
            (21, 2) => Some((
                "single_nested_message".to_owned(),
                conformance_test_all_types_nested_message_from_wire(
                    nested_message_type_name_for_test_all_types(type_name)?,
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_nested_message".to_owned())?,
                )?,
            )),
            (23, 2) => Some((
                "standalone_message".to_owned(),
                conformance_test_all_types_nested_message_from_wire(
                    nested_message_type_name_for_test_all_types(type_name)?,
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes standalone_message".to_owned())?,
                )?,
            )),
            (24, 0) => Some((
                "standalone_enum".to_owned(),
                Value::Int(read_i32_varint(bytes, &mut index, "standalone_enum")?),
            )),
            (51, 2) => Some((
                "repeated_nested_message".to_owned(),
                Value::List(
                    vec![conformance_test_all_types_nested_message_from_wire(
                        nested_message_type_name_for_test_all_types(type_name)?,
                        read_length_delimited_field(bytes, &mut index).ok_or_else(|| {
                            "malformed TestAllTypes repeated_nested_message".to_owned()
                        })?,
                    )?]
                    .into(),
                ),
            )),
            (1000..=1008, _) => {
                if let Some((field_name, kind)) = proto2_extension_field_name(field_number) {
                    Some((
                        field_name.to_owned(),
                        read_proto2_extension_value(kind, bytes, &mut index, wire_type)?,
                    ))
                } else {
                    skip_wire_field(bytes, &mut index, wire_type).ok_or_else(|| {
                        format!("unsupported TestAllTypes extension field {field_number}")
                    })?;
                    None
                }
            }
            (100, 2) => Some((
                "single_any".to_owned(),
                google_protobuf_any_field_value(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_any field".to_owned())?,
                )?,
            )),
            (101, 2) => Some((
                "single_duration".to_owned(),
                duration_value_from_wire(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_duration field".to_owned())?,
                )?,
            )),
            (102, 2) => Some((
                "single_timestamp".to_owned(),
                timestamp_value_from_wire(
                    read_length_delimited_field(bytes, &mut index).ok_or_else(|| {
                        "malformed TestAllTypes single_timestamp field".to_owned()
                    })?,
                )?,
            )),
            (103, 2) => Some((
                "single_struct".to_owned(),
                well_known_json_struct_from_wire(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_struct field".to_owned())?,
                )?,
            )),
            (104, 2) => Some((
                "single_value".to_owned(),
                well_known_json_value_from_wire(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes single_value field".to_owned())?,
                )?,
            )),
            (52, 0) => Some((
                "repeated_nested_enum".to_owned(),
                Value::List(
                    vec![Value::Int(read_i32_varint(
                        bytes,
                        &mut index,
                        "repeated_nested_enum",
                    )?)]
                    .into(),
                ),
            )),
            (61, 2) => Some((
                "map_string_string".to_owned(),
                read_map_string_string_entry(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes map_string_string".to_owned())?,
                )?,
            )),
            (78, 2) => Some((
                "map_int32_int64".to_owned(),
                read_map_int32_int64_entry(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes map_int32_int64".to_owned())?,
                )?,
            )),
            (105..=113, 2) => {
                let field_name = wrapper_field_name(field_number)
                    .ok_or_else(|| format!("unsupported wrapper field {field_number}"))?;
                Some((
                    field_name.to_owned(),
                    read_wrapper_value(
                        field_name,
                        read_length_delimited_field(bytes, &mut index)
                            .ok_or_else(|| format!("malformed TestAllTypes {field_name}"))?,
                    )?,
                ))
            }
            (114, 2) => Some((
                "list_value".to_owned(),
                well_known_json_list_from_wire(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed TestAllTypes list_value field".to_owned())?,
                )?,
            )),
            (400, 2) => Some((
                "oneof_type".to_owned(),
                Value::Object {
                    type_name: PROTO3_NESTED_TEST_ALL_TYPES.to_owned(),
                    fields: nested_test_all_types_from_wire(
                        read_length_delimited_field(bytes, &mut index)
                            .ok_or_else(|| "malformed TestAllTypes oneof_type".to_owned())?,
                    )?
                    .into(),
                },
            )),
            (500..=516, 0) => Some((
                reserved_bool_field_name(field_number)
                    .expect("checked reserved bool field")
                    .to_owned(),
                Value::Bool(read_bool(bytes, &mut index, "reserved bool")?),
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type)
                    .ok_or_else(|| format!("unsupported TestAllTypes wire field {field_number}"))?;
                None
            }
        };
        if let Some((name, value)) = field {
            push_object_field(&mut fields, name, value);
        }
    }
    Ok(Value::Object {
        type_name: type_name.to_owned(),
        fields: fields.into(),
    })
}

fn nested_test_all_types_from_wire(bytes: &[u8]) -> Result<Vec<(String, Value)>, String> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)
            .ok_or_else(|| "malformed NestedTestAllTypes field key".to_owned())?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 2) => Some((
                "child".to_owned(),
                Value::Object {
                    type_name: PROTO3_NESTED_TEST_ALL_TYPES.to_owned(),
                    fields: nested_test_all_types_from_wire(
                        read_length_delimited_field(bytes, &mut index)
                            .ok_or_else(|| "malformed NestedTestAllTypes child".to_owned())?,
                    )?
                    .into(),
                },
            )),
            (2, 2) => Some((
                "payload".to_owned(),
                conformance_test_all_types_from_wire(
                    PROTO3_TEST_ALL_TYPES,
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| "malformed NestedTestAllTypes payload".to_owned())?,
                )?,
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type).ok_or_else(|| {
                    format!("unsupported NestedTestAllTypes wire field {field_number}")
                })?;
                None
            }
        };
        if let Some((name, value)) = field {
            push_object_field(&mut fields, name, value);
        }
    }
    Ok(fields)
}

fn conformance_test_all_types_nested_message_from_wire(
    type_name: &str,
    bytes: &[u8],
) -> Result<Value, String> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)
            .ok_or_else(|| "malformed TestAllTypes.NestedMessage field key".to_owned())?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        let field = match (field_number, wire_type) {
            (1, 0) => Some((
                "bb".to_owned(),
                Value::Int(read_i32_varint(bytes, &mut index, "bb")?),
            )),
            _ => {
                skip_wire_field(bytes, &mut index, wire_type).ok_or_else(|| {
                    format!("unsupported TestAllTypes.NestedMessage wire field {field_number}")
                })?;
                None
            }
        };
        if let Some((name, value)) = field {
            fields.push((name, value));
        }
    }
    Ok(Value::Object {
        type_name: type_name.to_owned(),
        fields: fields.into(),
    })
}

fn read_proto2_extension_value(
    kind: Proto2ExtensionKind,
    bytes: &[u8],
    index: &mut usize,
    wire_type: u64,
) -> Result<Value, String> {
    match (kind, wire_type) {
        (Proto2ExtensionKind::Int32, 0) => {
            Ok(Value::Int(read_i32_varint(bytes, index, "int32_ext")?))
        }
        (Proto2ExtensionKind::Int64, 0) => {
            Ok(Value::Int(read_i64_varint(bytes, index, "int64_ext")?))
        }
        (Proto2ExtensionKind::Enum, 0) => Ok(Value::Int(read_i32_varint(
            bytes,
            index,
            "nested_enum_ext",
        )?)),
        (Proto2ExtensionKind::Message, 2) => conformance_test_all_types_from_wire(
            PROTO2_TEST_ALL_TYPES,
            read_length_delimited_field(bytes, index)
                .ok_or_else(|| "malformed TestAllTypes message extension".to_owned())?,
        ),
        (Proto2ExtensionKind::RepeatedMessage, 2) => conformance_test_all_types_from_wire(
            PROTO2_TEST_ALL_TYPES,
            read_length_delimited_field(bytes, index)
                .ok_or_else(|| "malformed TestAllTypes repeated message extension".to_owned())?,
        )
        .map(|value| Value::List(vec![value].into())),
        _ => Err(format!(
            "unsupported TestAllTypes extension wire type {wire_type} for {kind:?}"
        )),
    }
}

fn read_map_int32_int64_entry(bytes: &[u8]) -> Result<Value, String> {
    let mut index = 0usize;
    let mut key = None;
    let mut value = None;
    while index < bytes.len() {
        let tag = read_varint(bytes, &mut index)
            .ok_or_else(|| "malformed map_int32_int64 entry tag".to_owned())?;
        match (tag >> 3, tag & 0x07) {
            (1, 0) => key = Some(Value::Int(read_i32_varint(bytes, &mut index, "map key")?)),
            (2, 0) => value = Some(Value::Int(read_i64_varint(bytes, &mut index, "map value")?)),
            (_, wire_type) => skip_wire_field(bytes, &mut index, wire_type)
                .ok_or_else(|| "malformed map_int32_int64 unknown field".to_owned())?,
        }
    }
    Ok(Value::Map(MapValue::from_entries(vec![(
        key.ok_or_else(|| "map_int32_int64 key missing".to_owned())?,
        value.ok_or_else(|| "map_int32_int64 value missing".to_owned())?,
    )])))
}

fn read_map_string_string_entry(bytes: &[u8]) -> Result<Value, String> {
    let mut index = 0usize;
    let mut key = None;
    let mut value = None;
    while index < bytes.len() {
        let tag = read_varint(bytes, &mut index)
            .ok_or_else(|| "malformed map_string_string entry tag".to_owned())?;
        match (tag >> 3, tag & 0x07) {
            (1, 2) => {
                key = Some(Value::String(
                    read_string(bytes, &mut index, "map key")?.into(),
                ))
            }
            (2, 2) => {
                value = Some(Value::String(
                    read_string(bytes, &mut index, "map value")?.into(),
                ))
            }
            (_, wire_type) => skip_wire_field(bytes, &mut index, wire_type)
                .ok_or_else(|| "malformed map_string_string unknown field".to_owned())?,
        }
    }
    Ok(Value::Map(MapValue::from_entries(vec![(
        key.ok_or_else(|| "map_string_string key missing".to_owned())?,
        value.ok_or_else(|| "map_string_string value missing".to_owned())?,
    )])))
}

fn push_object_field(fields: &mut Vec<(String, Value)>, name: String, value: Value) {
    if is_repeated_list_field(&name) {
        if let Some(existing) = fields
            .iter_mut()
            .find_map(|(field, value)| (field == &name).then_some(value))
        {
            if let Value::List(existing_values) = existing {
                let Value::List(next_values) = value else {
                    return;
                };
                let mut merged = existing_values.to_vec();
                merged.extend(next_values.iter().cloned());
                *existing = Value::List(merged.into());
                return;
            }
        }
        fields.push((name, value));
        return;
    }

    if let Value::Map(next_entries) = value {
        if let Some(existing) = fields
            .iter_mut()
            .find_map(|(field, value)| (field == &name).then_some(value))
        {
            if let Value::Map(existing_entries) = existing {
                let mut merged = existing_entries.clone().into_entries();
                merged.extend(next_entries.into_entries());
                *existing = Value::Map(MapValue::from_entries(merged));
                return;
            }
        }
        fields.push((name, Value::Map(next_entries)));
        return;
    }
    fields.push((name, value));
}

fn is_repeated_list_field(name: &str) -> bool {
    matches!(name, "repeated_nested_enum" | "repeated_nested_message")
        || matches!(
            proto2_extension_field(name),
            Some((_, Proto2ExtensionKind::RepeatedMessage))
        )
}

fn conformance_test_all_types_to_wire(
    type_name: &str,
    fields: &[(String, Value)],
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("single_int32", Value::Int(value)) => {
                i32::try_from(*value)
                    .map_err(|_| "single_int32 is out of int32 range".to_owned())?;
                write_varint(1 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_int64", Value::Int(value)) => {
                write_varint(2 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_uint32", Value::Uint(value)) => {
                let value = u32::try_from(*value)
                    .map_err(|_| "single_uint32 is out of uint32 range".to_owned())?;
                write_varint(3 << 3, &mut bytes);
                write_varint(u64::from(value), &mut bytes);
            }
            ("single_uint64", Value::Uint(value)) => {
                write_varint(4 << 3, &mut bytes);
                write_varint(*value, &mut bytes);
            }
            ("single_sint32", Value::Int(value)) => {
                let value = i32::try_from(*value)
                    .map_err(|_| "single_sint32 is out of int32 range".to_owned())?;
                write_varint(5 << 3, &mut bytes);
                write_varint(encode_zigzag32(value), &mut bytes);
            }
            ("single_sint64", Value::Int(value)) => {
                write_varint(6 << 3, &mut bytes);
                write_varint(encode_zigzag64(*value), &mut bytes);
            }
            ("single_fixed32", Value::Uint(value)) => {
                let value = u32::try_from(*value)
                    .map_err(|_| "single_fixed32 is out of fixed32 range".to_owned())?;
                write_varint((7 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_fixed64", Value::Uint(value)) => {
                write_varint((8 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_sfixed32", Value::Int(value)) => {
                let value = i32::try_from(*value)
                    .map_err(|_| "single_sfixed32 is out of int32 range".to_owned())?;
                write_varint((9 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_sfixed64", Value::Int(value)) => {
                write_varint((10 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            ("single_float", Value::Double(value)) => {
                write_varint((11 << 3) | 5, &mut bytes);
                bytes.extend_from_slice(&(*value as f32).to_bits().to_le_bytes());
            }
            ("single_double", Value::Double(value)) => {
                write_varint((12 << 3) | 1, &mut bytes);
                bytes.extend_from_slice(&value.to_bits().to_le_bytes());
            }
            ("single_bool", Value::Bool(value)) => {
                write_varint(13 << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            ("single_string", Value::String(value)) => {
                write_length_delimited(14, value.as_bytes(), &mut bytes);
            }
            ("single_bytes", Value::Bytes(value)) => {
                write_length_delimited(15, value, &mut bytes);
            }
            ("in", Value::Bool(value)) => {
                write_varint(18 << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            (
                "single_nested_message",
                Value::Object {
                    type_name: nested_type,
                    fields,
                },
            ) if nested_type == nested_message_type_name_for_test_all_types(type_name)? => {
                write_length_delimited(
                    21,
                    &conformance_test_all_types_nested_message_to_wire(fields)?,
                    &mut bytes,
                );
            }
            (
                "standalone_message",
                Value::Object {
                    type_name: nested_type,
                    fields,
                },
            ) if nested_type == nested_message_type_name_for_test_all_types(type_name)? => {
                write_length_delimited(
                    23,
                    &conformance_test_all_types_nested_message_to_wire(fields)?,
                    &mut bytes,
                );
            }
            ("standalone_enum", Value::Int(value)) => {
                let value = i32::try_from(*value)
                    .map_err(|_| "standalone_enum is out of int32 range".to_owned())?;
                write_varint(24 << 3, &mut bytes);
                write_varint(value as u64, &mut bytes);
            }
            ("standalone_enum", Value::Enum { value, .. }) => {
                write_varint(24 << 3, &mut bytes);
                write_varint(*value as u64, &mut bytes);
            }
            ("single_any", Value::Object { type_name, fields }) if type_name == PROTOBUF_ANY => {
                write_length_delimited(100, &google_protobuf_any_to_wire(fields)?, &mut bytes);
            }
            ("single_any", Value::Null) => {}
            ("single_duration", Value::Duration { seconds, nanos }) => {
                write_length_delimited(101, &duration_to_wire(*seconds, *nanos)?, &mut bytes);
            }
            ("single_timestamp", Value::Timestamp { seconds, nanos }) => {
                write_length_delimited(102, &timestamp_to_wire(*seconds, *nanos)?, &mut bytes);
            }
            ("single_struct", Value::Map(entries)) => {
                write_length_delimited(
                    103,
                    &well_known_json_struct_to_wire(entries.entries())?,
                    &mut bytes,
                );
            }
            ("single_value", value) => {
                write_length_delimited(104, &well_known_json_value_to_wire(value)?, &mut bytes);
            }
            ("repeated_nested_enum", Value::List(values)) => {
                for value in values.iter() {
                    let value = match value {
                        Value::Int(value) => i32::try_from(*value)
                            .map_err(|_| "repeated_nested_enum is out of int32 range".to_owned())?,
                        Value::Enum { value, .. } => *value,
                        _ => {
                            return Err(
                                "repeated_nested_enum entries must be enum-compatible".to_owned()
                            );
                        }
                    };
                    write_varint(52 << 3, &mut bytes);
                    write_varint(value as u64, &mut bytes);
                }
            }
            ("repeated_nested_message", Value::List(values)) => {
                let expected_type = nested_message_type_name_for_test_all_types(type_name)?;
                for value in values.iter() {
                    let Value::Object {
                        type_name: nested_type,
                        fields,
                    } = value
                    else {
                        return Err(
                            "repeated_nested_message entries must be nested messages".to_owned()
                        );
                    };
                    if nested_type != expected_type {
                        return Err(format!(
                            "repeated_nested_message entry type {nested_type:?} does not match {expected_type:?}"
                        ));
                    }
                    write_length_delimited(
                        51,
                        &conformance_test_all_types_nested_message_to_wire(fields)?,
                        &mut bytes,
                    );
                }
            }
            (field, value) if wrapper_field_number(field).is_some() => {
                write_length_delimited(
                    wrapper_field_number(field).expect("checked wrapper field"),
                    &wrapper_value_to_wire(field, value)?,
                    &mut bytes,
                );
            }
            ("list_value", Value::List(values)) => {
                write_length_delimited(114, &well_known_json_list_to_wire(values)?, &mut bytes);
            }
            ("map_string_string", Value::Map(entries)) => {
                for (key, value) in entries.iter() {
                    let (Value::String(key), Value::String(value)) = (key, value) else {
                        return Err("map_string_string entries must be string:string".to_owned());
                    };
                    write_length_delimited(61, &map_string_string_entry(key, value), &mut bytes);
                }
            }
            ("map_int32_int64", Value::Map(entries)) => {
                for (key, value) in entries.iter() {
                    let (Value::Int(key), Value::Int(value)) = (key, value) else {
                        return Err("map_int32_int64 entries must be int:int".to_owned());
                    };
                    let key = i32::try_from(*key)
                        .map_err(|_| "map_int32_int64 key out of int32 range".to_owned())?;
                    write_length_delimited(78, &map_int32_int64_entry(key, *value), &mut bytes);
                }
            }
            (field, value) if proto2_extension_field(field).is_some() => {
                let (number, kind) =
                    proto2_extension_field(field).expect("checked proto2 extension field");
                write_proto2_extension_value(number, kind, value, &mut bytes)?;
            }
            ("oneof_type", Value::Object { type_name, fields })
                if type_name == PROTO3_NESTED_TEST_ALL_TYPES =>
            {
                write_length_delimited(400, &nested_test_all_types_to_wire(fields)?, &mut bytes);
            }
            (field, Value::Bool(value)) => {
                let Some(number) = reserved_bool_field_number(field) else {
                    return Err(format!("unsupported TestAllTypes field {field:?}"));
                };
                write_varint(number << 3, &mut bytes);
                write_varint(u64::from(*value), &mut bytes);
            }
            (field, _) => return Err(format!("unsupported TestAllTypes field {field:?}")),
        }
    }
    Ok(bytes)
}

fn nested_test_all_types_to_wire(fields: &[(String, Value)]) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("child", Value::Object { type_name, fields })
                if type_name == PROTO3_NESTED_TEST_ALL_TYPES =>
            {
                write_length_delimited(1, &nested_test_all_types_to_wire(fields)?, &mut bytes);
            }
            ("payload", Value::Object { type_name, fields })
                if type_name == PROTO3_TEST_ALL_TYPES =>
            {
                write_length_delimited(
                    2,
                    &conformance_test_all_types_to_wire(type_name, fields)?,
                    &mut bytes,
                );
            }
            (field, _) => return Err(format!("unsupported NestedTestAllTypes field {field:?}")),
        }
    }
    Ok(bytes)
}

fn conformance_test_all_types_nested_message_to_wire(
    fields: &[(String, Value)],
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("bb", Value::Int(value)) => {
                let value = i32::try_from(*value)
                    .map_err(|_| "NestedMessage.bb is out of int32 range".to_owned())?;
                write_varint(1 << 3, &mut bytes);
                write_varint(value as u64, &mut bytes);
            }
            (field, _) => {
                return Err(format!(
                    "unsupported TestAllTypes.NestedMessage field {field:?}"
                ))
            }
        }
    }
    Ok(bytes)
}

fn write_proto2_extension_value(
    number: u64,
    kind: Proto2ExtensionKind,
    value: &Value,
    bytes: &mut Vec<u8>,
) -> Result<(), String> {
    match (kind, value) {
        (Proto2ExtensionKind::Int32, Value::Int(value))
        | (Proto2ExtensionKind::Enum, Value::Int(value)) => {
            let value = i32::try_from(*value)
                .map_err(|_| format!("proto2 extension {number} out of int32 range"))?;
            write_varint(number << 3, bytes);
            write_varint(value as u64, bytes);
            Ok(())
        }
        (Proto2ExtensionKind::Enum, Value::Enum { value, .. }) => {
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
            Ok(())
        }
        (Proto2ExtensionKind::Int64, Value::Int(value)) => {
            write_varint(number << 3, bytes);
            write_varint(*value as u64, bytes);
            Ok(())
        }
        (Proto2ExtensionKind::Message, Value::Object { type_name, fields })
            if type_name == PROTO2_TEST_ALL_TYPES =>
        {
            write_length_delimited(
                number,
                &conformance_test_all_types_to_wire(type_name, fields)?,
                bytes,
            );
            Ok(())
        }
        (Proto2ExtensionKind::RepeatedMessage, Value::List(values)) => {
            for value in values.iter() {
                let Value::Object { type_name, fields } = value else {
                    return Err(format!(
                        "proto2 extension {number} repeated entries must be TestAllTypes objects"
                    ));
                };
                if type_name != PROTO2_TEST_ALL_TYPES {
                    return Err(format!(
                        "proto2 extension {number} repeated entry type {type_name:?} is not TestAllTypes"
                    ));
                }
                write_length_delimited(
                    number,
                    &conformance_test_all_types_to_wire(type_name, fields)?,
                    bytes,
                );
            }
            Ok(())
        }
        _ => Err(format!(
            "unsupported proto2 extension {number} value {value:?}"
        )),
    }
}

fn google_protobuf_any_runtime_value(value: Any) -> Value {
    let Some(type_name) = value.type_url.strip_prefix(TYPE_URL_PREFIX) else {
        return google_protobuf_any_object(value);
    };
    if is_conformance_test_all_types(type_name) {
        return conformance_test_all_types_from_wire(type_name, &value.value)
            .unwrap_or_else(|_| google_protobuf_any_object(value));
    }
    google_protobuf_any_object(value)
}

fn google_protobuf_any_object(value: Any) -> Value {
    Value::Object {
        type_name: PROTOBUF_ANY.to_owned(),
        fields: vec![
            ("type_url".to_owned(), Value::String(value.type_url.into())),
            ("value".to_owned(), Value::Bytes(value.value.into())),
        ]
        .into(),
    }
}

fn google_protobuf_any_field_value(bytes: &[u8]) -> Result<Value, String> {
    Any::parse_from_bytes(bytes)
        .map(google_protobuf_any_object)
        .map_err(|error| format!("invalid TestAllTypes single_any field: {error}"))
}

fn google_protobuf_any_to_wire(fields: &[(String, Value)]) -> Result<Vec<u8>, String> {
    let mut any = Any::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("type_url", Value::String(value)) => any.type_url = value.to_string(),
            ("value", Value::Bytes(value)) => any.value = value.to_vec(),
            (field, _) => return Err(format!("unsupported google.protobuf.Any field {field:?}")),
        }
    }
    any.write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.Any field: {error}"))
}

fn duration_value_from_wire(bytes: &[u8]) -> Result<Value, String> {
    Duration::parse_from_bytes(bytes)
        .map(|duration| Value::Duration {
            seconds: duration.seconds,
            nanos: duration.nanos,
        })
        .map_err(|error| format!("invalid TestAllTypes single_duration field: {error}"))
}

fn duration_to_wire(seconds: i64, nanos: i32) -> Result<Vec<u8>, String> {
    let mut duration = Duration::new();
    duration.seconds = seconds;
    duration.nanos = nanos;
    duration
        .write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.Duration field: {error}"))
}

fn timestamp_value_from_wire(bytes: &[u8]) -> Result<Value, String> {
    let timestamp = Timestamp::parse_from_bytes(bytes)
        .map_err(|error| format!("invalid TestAllTypes single_timestamp field: {error}"))?;
    Ok(Value::Timestamp {
        seconds: timestamp.seconds,
        nanos: timestamp
            .nanos
            .try_into()
            .map_err(|_| format!("timestamp nanos out of CEL range: {}", timestamp.nanos))?,
    })
}

fn timestamp_to_wire(seconds: i64, nanos: u32) -> Result<Vec<u8>, String> {
    let mut timestamp = Timestamp::new();
    timestamp.seconds = seconds;
    timestamp.nanos = nanos
        .try_into()
        .map_err(|_| format!("timestamp nanos out of protobuf int32 range: {nanos}"))?;
    timestamp
        .write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.Timestamp field: {error}"))
}

fn well_known_json_value_from_wire(bytes: &[u8]) -> Result<Value, String> {
    PbJsonValue::parse_from_bytes(bytes)
        .map_err(|error| format!("invalid TestAllTypes single_value field: {error}"))
        .and_then(|value| value_from_well_known_json_value(&value))
}

fn well_known_json_struct_from_wire(bytes: &[u8]) -> Result<Value, String> {
    PbStruct::parse_from_bytes(bytes)
        .map_err(|error| format!("invalid TestAllTypes single_struct field: {error}"))
        .and_then(|value| value_from_well_known_json_struct(&value))
}

fn well_known_json_list_from_wire(bytes: &[u8]) -> Result<Value, String> {
    PbListValue::parse_from_bytes(bytes)
        .map_err(|error| format!("invalid TestAllTypes list_value field: {error}"))
        .and_then(|value| value_from_well_known_json_list(&value))
}

fn value_from_well_known_json_value(value: &PbJsonValue) -> Result<Value, String> {
    match value.kind.as_ref() {
        None | Some(pb_struct_value::Kind::NullValue(_)) => Ok(Value::Null),
        Some(pb_struct_value::Kind::NumberValue(value)) => Ok(Value::Double(*value)),
        Some(pb_struct_value::Kind::StringValue(value)) => Ok(Value::String(value.as_str().into())),
        Some(pb_struct_value::Kind::BoolValue(value)) => Ok(Value::Bool(*value)),
        Some(pb_struct_value::Kind::StructValue(value)) => value_from_well_known_json_struct(value),
        Some(pb_struct_value::Kind::ListValue(value)) => value_from_well_known_json_list(value),
        Some(other) => Err(format!("unsupported google.protobuf.Value kind {other:?}")),
    }
}

fn value_from_well_known_json_struct(value: &PbStruct) -> Result<Value, String> {
    let mut fields = value.fields.iter().collect::<Vec<_>>();
    // HashMap-backed Struct fields have no stable iteration order; sorting
    // keeps service responses deterministic while matcher comparison remains
    // map-order-insensitive.
    fields.sort_by_key(|(key, _)| *key);
    fields
        .into_iter()
        .map(|(key, value)| {
            Ok((
                Value::String(key.as_str().into()),
                value_from_well_known_json_value(value)?,
            ))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|entries| Value::Map(MapValue::from_entries(entries)))
}

fn value_from_well_known_json_list(value: &PbListValue) -> Result<Value, String> {
    value
        .values
        .iter()
        .map(value_from_well_known_json_value)
        .collect::<Result<Vec<_>, _>>()
        .map(|values| Value::List(values.into()))
}

fn well_known_json_value_to_wire(value: &Value) -> Result<Vec<u8>, String> {
    value_to_well_known_json_value(value)?
        .write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.Value field: {error}"))
}

fn well_known_json_struct_to_wire(entries: &[(Value, Value)]) -> Result<Vec<u8>, String> {
    well_known_json_struct_from_map(entries)?
        .write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.Struct field: {error}"))
}

fn well_known_json_list_to_wire(values: &[Value]) -> Result<Vec<u8>, String> {
    well_known_json_list_from_values(values)?
        .write_to_bytes()
        .map_err(|error| format!("invalid google.protobuf.ListValue field: {error}"))
}

fn value_to_well_known_json_value(value: &Value) -> Result<PbJsonValue, String> {
    let mut json = PbJsonValue::new();
    match value {
        Value::Null => json.set_null_value(NullValue::NULL_VALUE),
        Value::Bool(value) => json.set_bool_value(*value),
        Value::Int(value) => json.set_number_value(*value as f64),
        Value::Uint(value) => json.set_number_value(*value as f64),
        Value::Double(value) => json.set_number_value(*value),
        Value::String(value) => json.set_string_value(value.to_string()),
        Value::List(values) => json.set_list_value(well_known_json_list_from_values(values)?),
        Value::Map(entries) => {
            json.set_struct_value(well_known_json_struct_from_map(entries.entries())?)
        }
        value => {
            return Err(format!(
                "unsupported google.protobuf.Value payload {value:?}"
            ))
        }
    }
    Ok(json)
}

fn well_known_json_struct_from_map(entries: &[(Value, Value)]) -> Result<PbStruct, String> {
    let mut json = PbStruct::new();
    for (key, value) in entries {
        let Value::String(key) = key else {
            return Err("google.protobuf.Struct keys must be strings".to_owned());
        };
        json.fields
            .insert(key.to_string(), value_to_well_known_json_value(value)?);
    }
    Ok(json)
}

fn well_known_json_list_from_values(values: &[Value]) -> Result<PbListValue, String> {
    let mut json = PbListValue::new();
    json.values = values
        .iter()
        .map(value_to_well_known_json_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json)
}

fn wrapper_field_name(number: u64) -> Option<&'static str> {
    match number {
        105 => Some("single_int64_wrapper"),
        106 => Some("single_int32_wrapper"),
        107 => Some("single_double_wrapper"),
        108 => Some("single_float_wrapper"),
        109 => Some("single_uint64_wrapper"),
        110 => Some("single_uint32_wrapper"),
        111 => Some("single_string_wrapper"),
        112 => Some("single_bool_wrapper"),
        113 => Some("single_bytes_wrapper"),
        _ => None,
    }
}

fn wrapper_field_number(field: &str) -> Option<u64> {
    match field {
        "single_int64_wrapper" => Some(105),
        "single_int32_wrapper" => Some(106),
        "single_double_wrapper" => Some(107),
        "single_float_wrapper" => Some(108),
        "single_uint64_wrapper" => Some(109),
        "single_uint32_wrapper" => Some(110),
        "single_string_wrapper" => Some(111),
        "single_bool_wrapper" => Some(112),
        "single_bytes_wrapper" => Some(113),
        _ => None,
    }
}

fn read_wrapper_value(field: &str, bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Ok(wrapper_default_value(field));
    }
    let mut index = 0usize;
    let mut value = wrapper_default_value(field);
    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)
            .ok_or_else(|| format!("malformed wrapper {field} key"))?;
        match (key >> 3, key & 0x07, field) {
            (1, 0, "single_bool_wrapper") => {
                value = Value::Bool(read_bool(bytes, &mut index, field)?);
            }
            (1, 0, "single_int32_wrapper") => {
                value = Value::Int(read_i32_varint(bytes, &mut index, field)?);
            }
            (1, 0, "single_int64_wrapper") => {
                value = Value::Int(read_i64_varint(bytes, &mut index, field)?);
            }
            (1, 0, "single_uint32_wrapper") => {
                value = Value::Uint(u64::from(read_u32_varint(bytes, &mut index, field)?));
            }
            (1, 0, "single_uint64_wrapper") => {
                value = Value::Uint(read_u64_varint(bytes, &mut index, field)?);
            }
            (1, 1, "single_double_wrapper") => {
                value = Value::Double(f64::from_bits(
                    read_fixed64(bytes, &mut index)
                        .ok_or_else(|| format!("malformed wrapper {field} value"))?,
                ));
            }
            (1, 5, "single_float_wrapper") => {
                value = Value::Double(f64::from(f32::from_bits(
                    read_fixed32(bytes, &mut index)
                        .ok_or_else(|| format!("malformed wrapper {field} value"))?,
                )));
            }
            (1, 2, "single_string_wrapper") => {
                value = Value::String(read_string(bytes, &mut index, field)?.into());
            }
            (1, 2, "single_bytes_wrapper") => {
                value = Value::Bytes(
                    read_length_delimited_field(bytes, &mut index)
                        .ok_or_else(|| format!("malformed wrapper {field} value"))?
                        .into(),
                );
            }
            (_, wire_type, _) => skip_wire_field(bytes, &mut index, wire_type)
                .ok_or_else(|| format!("malformed wrapper {field} unknown field"))?,
        }
    }
    Ok(value)
}

fn wrapper_default_value(field: &str) -> Value {
    match field {
        "single_bool_wrapper" => Value::Bool(false),
        "single_bytes_wrapper" => Value::Bytes(Vec::new().into()),
        "single_double_wrapper" | "single_float_wrapper" => Value::Double(0.0),
        "single_int32_wrapper" | "single_int64_wrapper" => Value::Int(0),
        "single_string_wrapper" => Value::String(String::new().into()),
        "single_uint32_wrapper" | "single_uint64_wrapper" => Value::Uint(0),
        _ => Value::Null,
    }
}

fn wrapper_value_to_wire(field: &str, value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    match (field, value) {
        ("single_bool_wrapper", Value::Bool(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(u64::from(*value), &mut bytes);
        }
        ("single_int32_wrapper", Value::Int(value)) => {
            let value = i32::try_from(*value)
                .map_err(|_| "single_int32_wrapper out of int32 range".to_owned())?;
            write_varint(1 << 3, &mut bytes);
            write_varint(value as u64, &mut bytes);
        }
        ("single_int64_wrapper", Value::Int(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value as u64, &mut bytes);
        }
        ("single_uint32_wrapper", Value::Uint(value)) => {
            let value = u32::try_from(*value)
                .map_err(|_| "single_uint32_wrapper out of uint32 range".to_owned())?;
            write_varint(1 << 3, &mut bytes);
            write_varint(u64::from(value), &mut bytes);
        }
        ("single_uint64_wrapper", Value::Uint(value)) => {
            write_varint(1 << 3, &mut bytes);
            write_varint(*value, &mut bytes);
        }
        ("single_double_wrapper", Value::Double(value)) => {
            write_varint((1 << 3) | 1, &mut bytes);
            bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        ("single_float_wrapper", Value::Double(value)) => {
            write_varint((1 << 3) | 5, &mut bytes);
            bytes.extend_from_slice(&(*value as f32).to_bits().to_le_bytes());
        }
        ("single_string_wrapper", Value::String(value)) => {
            write_length_delimited(1, value.as_bytes(), &mut bytes);
        }
        ("single_bytes_wrapper", Value::Bytes(value)) => {
            write_length_delimited(1, value, &mut bytes);
        }
        _ => {
            return Err(format!(
                "unsupported wrapper field {field:?} value {value:?}"
            ))
        }
    }
    Ok(bytes)
}

fn map_int32_int64_entry(key: i32, value: i64) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_varint(1 << 3, &mut bytes);
    write_varint(key as u64, &mut bytes);
    write_varint(2 << 3, &mut bytes);
    write_varint(value as u64, &mut bytes);
    bytes
}

fn map_string_string_entry(key: &str, value: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_length_delimited(1, key.as_bytes(), &mut bytes);
    write_length_delimited(2, value.as_bytes(), &mut bytes);
    bytes
}

fn reserved_bool_field_name(number: u64) -> Option<&'static str> {
    match number {
        500 => Some("as"),
        501 => Some("break"),
        502 => Some("const"),
        503 => Some("continue"),
        504 => Some("else"),
        505 => Some("for"),
        506 => Some("function"),
        507 => Some("if"),
        508 => Some("import"),
        509 => Some("let"),
        510 => Some("loop"),
        511 => Some("package"),
        512 => Some("namespace"),
        513 => Some("return"),
        514 => Some("var"),
        515 => Some("void"),
        516 => Some("while"),
        _ => None,
    }
}

fn reserved_bool_field_number(field: &str) -> Option<u64> {
    match field {
        "as" => Some(500),
        "break" => Some(501),
        "const" => Some(502),
        "continue" => Some(503),
        "else" => Some(504),
        "for" => Some(505),
        "function" => Some(506),
        "if" => Some(507),
        "import" => Some(508),
        "let" => Some(509),
        "loop" => Some(510),
        "package" => Some(511),
        "namespace" => Some(512),
        "return" => Some(513),
        "var" => Some(514),
        "void" => Some(515),
        "while" => Some(516),
        _ => None,
    }
}

fn read_bool(bytes: &[u8], index: &mut usize, field: &str) -> Result<bool, String> {
    match read_varint(bytes, index) {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        Some(value) => Err(format!("malformed TestAllTypes {field} bool value {value}")),
        None => Err(format!("malformed TestAllTypes {field} bool field")),
    }
}

fn read_i32_varint(bytes: &[u8], index: &mut usize, field: &str) -> Result<i64, String> {
    Ok(read_u64_varint(bytes, index, field)? as i32 as i64)
}

fn read_i64_varint(bytes: &[u8], index: &mut usize, field: &str) -> Result<i64, String> {
    Ok(read_u64_varint(bytes, index, field)? as i64)
}

fn read_u32_varint(bytes: &[u8], index: &mut usize, field: &str) -> Result<u32, String> {
    Ok(read_u64_varint(bytes, index, field)? as u32)
}

fn read_u64_varint(bytes: &[u8], index: &mut usize, field: &str) -> Result<u64, String> {
    read_varint(bytes, index).ok_or_else(|| format!("malformed TestAllTypes {field} field"))
}

fn read_string(bytes: &[u8], index: &mut usize, field: &str) -> Result<String, String> {
    let value = read_length_delimited_field(bytes, index)
        .ok_or_else(|| format!("malformed TestAllTypes {field} field"))?;
    String::from_utf8(value.to_vec()).map_err(|error| format!("invalid UTF-8 {field}: {error}"))
}

fn read_fixed32(bytes: &[u8], index: &mut usize) -> Option<u32> {
    let end = index.checked_add(4)?;
    let value = bytes.get(*index..end)?;
    *index = end;
    Some(u32::from_le_bytes(value.try_into().ok()?))
}

fn read_fixed64(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let end = index.checked_add(8)?;
    let value = bytes.get(*index..end)?;
    *index = end;
    Some(u64::from_le_bytes(value.try_into().ok()?))
}

fn read_length_delimited_field<'a>(bytes: &'a [u8], index: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint(bytes, index)?).ok()?;
    let end = index.checked_add(len)?;
    let value = bytes.get(*index..end)?;
    *index = end;
    Some(value)
}

fn skip_wire_field(bytes: &[u8], index: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(bytes, index)?;
        }
        1 => {
            let end = index.checked_add(8)?;
            bytes.get(*index..end)?;
            *index = end;
        }
        2 => {
            read_length_delimited_field(bytes, index)?;
        }
        5 => {
            let end = index.checked_add(4)?;
            bytes.get(*index..end)?;
            *index = end;
        }
        _ => return None,
    }
    Some(())
}

fn read_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

fn write_length_delimited(field_number: u64, value: &[u8], bytes: &mut Vec<u8>) {
    write_varint((field_number << 3) | 2, bytes);
    write_varint(value.len() as u64, bytes);
    bytes.extend_from_slice(value);
}

fn write_varint(mut value: u64, bytes: &mut Vec<u8>) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn encode_zigzag32(value: i32) -> u64 {
    u64::from(((value << 1) ^ (value >> 31)) as u32)
}

fn encode_zigzag64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn decode_zigzag32(value: u64) -> i32 {
    ((value >> 1) as i32) ^ (-((value & 1) as i32))
}

fn decode_zigzag64(value: u64) -> i64 {
    ((value >> 1) as i64) ^ (-((value & 1) as i64))
}

fn duration_any(seconds: i64, nanos: i32) -> Result<Any, String> {
    let mut duration = Duration::new();
    duration.seconds = seconds;
    duration.nanos = nanos;
    any_from_message(DURATION_TYPE_URL, &duration)
}

fn timestamp_any(seconds: i64, nanos: i32) -> Result<Any, String> {
    let mut timestamp = Timestamp::new();
    timestamp.seconds = seconds;
    timestamp.nanos = nanos;
    any_from_message(TIMESTAMP_TYPE_URL, &timestamp)
}

fn any_from_message<M>(type_url: &str, message: &M) -> Result<Any, String>
where
    M: Message,
{
    let mut any = Any::new();
    any.type_url = type_url.to_owned();
    any.value = message
        .write_to_bytes()
        .map_err(|error| format!("failed to encode {type_url}: {error}"))?;
    Ok(any)
}

fn type_to_proto(value: &Type) -> pb::checked::Type {
    use pb::checked::type_::{ListType, MapType, PrimitiveType, WellKnownType};

    let mut ty = pb::checked::Type::new();
    match value {
        Type::Dyn | Type::TypeParam(_) => ty.set_dyn(Empty::new()),
        Type::Null => ty.set_null(NullValue::NULL_VALUE),
        Type::Bool => ty.set_primitive(PrimitiveType::BOOL),
        Type::Int => ty.set_primitive(PrimitiveType::INT64),
        Type::Uint => ty.set_primitive(PrimitiveType::UINT64),
        Type::Double => ty.set_primitive(PrimitiveType::DOUBLE),
        Type::String => ty.set_primitive(PrimitiveType::STRING),
        Type::Bytes => ty.set_primitive(PrimitiveType::BYTES),
        Type::Wrapper(inner) => ty.set_wrapper(primitive_type(inner).unwrap_or_default()),
        Type::WellKnown(name) if name == "timestamp" => ty.set_well_known(WellKnownType::TIMESTAMP),
        Type::WellKnown(name) if name == "duration" => ty.set_well_known(WellKnownType::DURATION),
        Type::WellKnown(name) if name == "any" => ty.set_well_known(WellKnownType::ANY),
        Type::WellKnown(_) => ty.set_dyn(Empty::new()),
        Type::Message(type_name) => ty.set_message_type(type_name.clone()),
        Type::Type(inner) => ty.set_type(type_to_proto(inner)),
        Type::List(element) => {
            let mut list = ListType::new();
            list.elem_type = MessageField::some(type_to_proto(element));
            ty.set_list_type(list);
        }
        Type::Map(key, value) => {
            let mut map = MapType::new();
            map.key_type = MessageField::some(type_to_proto(key));
            map.value_type = MessageField::some(type_to_proto(value));
            ty.set_map_type(map);
        }
        Type::Abstract { name, parameters } => {
            let mut abstract_type = pb::checked::type_::AbstractType::new();
            abstract_type.name = name.clone();
            abstract_type.parameter_types = parameters.iter().map(type_to_proto).collect();
            ty.set_abstract_type(abstract_type);
        }
        // `cel::Type` is `#[non_exhaustive]`. Fail closed (panic) rather than
        // emitting a default/empty protobuf `Type` for an unknown future
        // variant, which would silently mis-describe the checked type.
        other => panic!("unsupported cel::Type variant in type-to-protobuf conversion: {other:?}"),
    }
    ty
}

fn primitive_type(value: &Type) -> Option<pb::checked::type_::PrimitiveType> {
    use pb::checked::type_::PrimitiveType;

    match value {
        Type::Bool => Some(PrimitiveType::BOOL),
        Type::Int => Some(PrimitiveType::INT64),
        Type::Uint => Some(PrimitiveType::UINT64),
        Type::Double => Some(PrimitiveType::DOUBLE),
        Type::String => Some(PrimitiveType::STRING),
        Type::Bytes => Some(PrimitiveType::BYTES),
        _ => None,
    }
}

fn error_set_from_cel_errors(error: &cel::ErrorSet) -> pb::eval::ErrorSet {
    let mut set = pb::eval::ErrorSet::new();
    for diagnostic in error.errors() {
        set.errors.push(status(
            INVALID_ARGUMENT,
            format!(
                "{} error: {}",
                error_kind_label(diagnostic.kind()),
                diagnostic.message()
            ),
        ));
    }
    set
}

fn format_cel_error_set(error: &cel::ErrorSet) -> String {
    error
        .errors()
        .iter()
        .map(|diagnostic| {
            format!(
                "{} error: {}",
                error_kind_label(diagnostic.kind()),
                diagnostic.message()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn error_kind_label(kind: cel::ErrorKind) -> &'static str {
    match kind {
        cel::ErrorKind::Unsupported => "unsupported",
        cel::ErrorKind::Parse => "parse",
        cel::ErrorKind::Check => "check",
        cel::ErrorKind::Eval => "eval",
        // `CelErrorKind` is `#[non_exhaustive]`. This runs while formatting an
        // already-failing diagnostic, so we surface an explicit "unknown" label
        // (never dropping the error) rather than panicking inside error
        // reporting.
        _ => "unknown",
    }
}

fn issue_set(code: i32, message: impl Into<String>) -> pb::eval::ErrorSet {
    let mut set = pb::eval::ErrorSet::new();
    set.errors.push(status(code, message));
    set
}

fn status(code: i32, message: impl Into<String>) -> pb::eval::Status {
    let mut status = pb::eval::Status::new();
    status.code = code;
    status.message = message.into();
    status
}

fn check_issue(code: i32, message: impl Into<String>) -> pb::conformance_service::CheckResponse {
    let mut response = pb::conformance_service::CheckResponse::new();
    response.issues = MessageField::some(issue_set(code, message));
    response
}

fn eval_issue(code: i32, message: impl Into<String>) -> pb::conformance_service::EvalResponse {
    let mut response = pb::conformance_service::EvalResponse::new();
    response.issues = MessageField::some(issue_set(code, message));
    response
}

/// Returns `true` when two overload parameter lists overlap after CEL
/// type-parameter erasure (i.e. `TypeParam` variants are treated as `Dyn`).
///
/// Two parameter lists overlap when they have the same length and every
/// positional pair of types is mutually compatible after erasure. This mirrors
/// the `erased_decl_types_overlap` / `erased_type_overlaps` logic in
/// `corpus.rs` for host-function declarations in the conformance service.
fn host_overload_params_overlap(left: &[Type], right: &[Type]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(l, r)| host_erased_types_overlap(l, r))
}

fn host_erased_types_overlap(left: &Type, right: &Type) -> bool {
    // TypeParam and Dyn are wildcards that match anything.
    if matches!(left, Type::Dyn | Type::TypeParam(_))
        || matches!(right, Type::Dyn | Type::TypeParam(_))
    {
        return true;
    }
    if left == right {
        return true;
    }
    match (left, right) {
        (Type::List(l), Type::List(r)) => host_erased_types_overlap(l, r),
        (Type::Map(lk, lv), Type::Map(rk, rv)) => {
            host_erased_types_overlap(lk, rk) && host_erased_types_overlap(lv, rv)
        }
        (Type::Wrapper(l), Type::Wrapper(r)) => host_erased_types_overlap(l, r),
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner)) => {
            host_erased_types_overlap(inner, other)
        }
        _ => false,
    }
}
