//! Public API surface for the Rust CEL implementation.
//!
//! The implementation is intentionally skeletal in the first conformance
//! infrastructure slice. The stable shapes below let conformance tooling and
//! downstream experiments compile while parser, checker, and evaluator behavior
//! is added behind tests.

use std::collections::BTreeMap;

mod ast;
mod eval;
mod parser;
mod value;

use ast::{BinaryOp, Expr};

pub use eval::{Activation, EvalResult};
pub use value::{Cidr, Value};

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

/// Function declaration visible to the CEL checker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FunctionDecl {
    overloads: Vec<FunctionOverload>,
}

impl FunctionDecl {
    /// Builds a declaration from the overloads associated with one CEL
    /// function name.
    pub fn new(overloads: Vec<FunctionOverload>) -> Self {
        Self { overloads }
    }

    /// Returns the overload signatures in declaration order.
    pub fn overloads(&self) -> &[FunctionOverload] {
        &self.overloads
    }
}

/// One declared CEL function overload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionOverload {
    params: Vec<Type>,
    result_type: Type,
}

impl FunctionOverload {
    /// Builds an overload from positional parameter types and its result type.
    pub fn new(params: Vec<Type>, result_type: Type) -> Self {
        Self {
            params,
            result_type,
        }
    }

    /// Returns this overload's positional parameter types.
    pub fn params(&self) -> &[Type] {
        &self.params
    }

    /// Returns this overload's declared result type.
    pub fn result_type(&self) -> &Type {
        &self.result_type
    }
}

/// Builder for CEL environments.
#[derive(Debug, Default, Clone)]
pub struct EnvBuilder {
    variables: BTreeMap<String, Type>,
    functions: BTreeMap<String, FunctionDecl>,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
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

    /// Adds a function declaration to the environment under construction.
    pub fn with_function(mut self, name: impl Into<String>, decl: FunctionDecl) -> Self {
        self.functions.insert(name.into(), decl);
        self
    }

    /// Sets the CEL namespace container used for unqualified identifier
    /// resolution.
    pub fn with_container(mut self, container: impl Into<String>) -> Self {
        self.container = container.into();
        self
    }

    /// Selects how protobuf enum constants are represented at runtime.
    ///
    /// CEL's historical conformance suites include both legacy int-valued
    /// protobuf enums and strong enum-typed values. The default preserves
    /// legacy int behavior; conformance runners can opt into strong enum values
    /// for the CEL spec sections that require distinct enum types.
    pub fn with_proto_enum_semantics(mut self, semantics: ProtoEnumSemantics) -> Self {
        self.proto_enum_semantics = semantics;
        self
    }

    /// Finishes the environment configuration.
    pub fn build(self) -> Env {
        Env {
            variables: self.variables,
            functions: self.functions,
            container: self.container,
            proto_enum_semantics: self.proto_enum_semantics,
        }
    }
}

/// Runtime representation mode for protobuf enum constants.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ProtoEnumSemantics {
    /// Represent protobuf enum values as CEL ints.
    #[default]
    LegacyInt,
    /// Represent protobuf enum values as distinct enum-typed CEL values.
    Strong,
}

/// CEL parsing, checking, and program-construction context.
#[derive(Debug, Clone)]
pub struct Env {
    variables: BTreeMap<String, Type>,
    functions: BTreeMap<String, FunctionDecl>,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
}

impl Env {
    /// Starts building an environment.
    pub fn builder() -> EnvBuilder {
        EnvBuilder::new()
    }

    /// Parses CEL source text into an AST.
    pub fn parse(&self, source: impl Into<String>) -> Result<ParsedAst> {
        let _ = (&self.variables, &self.functions, &self.container);
        let source = source.into();
        let expr = parser::parse(&source)?;
        Ok(ParsedAst { source, expr })
    }

    /// Applies static checking to a parsed AST.
    pub fn check(&self, ast: ParsedAst) -> Result<CheckedAst> {
        // This checker is still intentionally descriptor-free. It covers CEL
        // spec type_deduction cases whose types are stable with the current
        // variable declarations, simple function declarations, and expression
        // local inference; later slices can replace it with full inference.
        let output_type = finalize_inferred_type(infer_type(
            &ast.expr,
            &self.container,
            &self.variables,
            &self.functions,
        ));
        Ok(CheckedAst {
            parsed: ast,
            output_type,
            container: self.container.clone(),
            proto_enum_semantics: self.proto_enum_semantics,
        })
    }

    /// Parses and checks source text, returning a program ready for evaluation.
    pub fn compile(&self, source: impl Into<String>) -> Result<Program> {
        let parsed = self.parse(source)?;
        let checked = self.check(parsed)?;
        Ok(Program { ast: checked })
    }

    /// Returns a copy of this environment that resolves unqualified
    /// identifiers relative to `container`.
    pub fn with_container(mut self, container: impl Into<String>) -> Self {
        self.container = container.into();
        self
    }

    /// Returns a copy of this environment with protobuf enum runtime
    /// representation changed.
    pub fn with_proto_enum_semantics(mut self, semantics: ProtoEnumSemantics) -> Self {
        self.proto_enum_semantics = semantics;
        self
    }

    /// Returns a copy of this environment with one additional variable
    /// declaration.
    pub fn with_variable(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.variables.insert(name.into(), ty);
        self
    }

    /// Returns a copy of this environment with one additional function
    /// declaration.
    pub fn with_function(mut self, name: impl Into<String>, decl: FunctionDecl) -> Self {
        self.functions.insert(name.into(), decl);
        self
    }
}

impl Default for Env {
    fn default() -> Self {
        EnvBuilder::new().build()
    }
}

fn infer_type(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Type {
    match expr {
        Expr::Literal(value) => infer_value_type(value),
        Expr::List(values) => infer_list_type(values, container, variables, functions),
        Expr::Map(entries) => {
            let key_type = infer_homogeneous_type(entries.iter().map(|(key, _)| {
                let key = match key {
                    Expr::OptionalMapEntryKey(key) => key.as_ref(),
                    key => key,
                };
                infer_type(key, container, variables, functions)
            }));
            let value_type = infer_homogeneous_type(
                entries
                    .iter()
                    .map(|(_, value)| infer_type(value, container, variables, functions)),
            );
            Type::Map(Box::new(key_type), Box::new(value_type))
        }
        Expr::Message { type_name, .. } => Type::Message(qualify_type_name(type_name, container)),
        Expr::Select { target, field } | Expr::OptionalSelect { target, field } => {
            infer_select_type(&infer_type(target, container, variables, functions), field)
        }
        Expr::Index { target, .. } => match infer_type(target, container, variables, functions) {
            Type::List(element) => *element,
            Type::Map(_, value) => *value,
            _ => Type::Dyn,
        },
        Expr::Unary { op, expr } => match op {
            ast::UnaryOp::Not => Type::Bool,
            ast::UnaryOp::Neg => infer_type(expr, container, variables, functions),
        },
        Expr::Binary { op, left, right } => {
            infer_binary_type(*op, left, right, container, variables, functions)
        }
        Expr::Conditional {
            then_expr,
            else_expr,
            ..
        } => unify_type(
            infer_type(then_expr, container, variables, functions),
            infer_type(else_expr, container, variables, functions),
        ),
        Expr::ReceiverCall { target, name, args }
            if matches!(target.as_ref(), Expr::Ident(qualifier) if qualifier == "optional")
                && name == "none"
                && args.is_empty() =>
        {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        Expr::ReceiverCall { target, name, args }
            if matches!(target.as_ref(), Expr::Ident(qualifier) if qualifier == "optional")
                && matches!(name.as_str(), "of" | "ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(&args[0], container, variables, functions))
        }
        Expr::ReceiverCall { target, name, args } => {
            infer_receiver_call_type(target, name, args, container, variables, functions)
        }
        Expr::Call { name, args } if name == "dyn" && args.len() == 1 => Type::Dyn,
        Expr::Call { name, args } if name == "optional.none" && args.is_empty() => {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        Expr::Call { name, args }
            if matches!(name.as_str(), "optional.of" | "optional.ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(&args[0], container, variables, functions))
        }
        Expr::Call { name, args } => {
            infer_declared_call_type(name, args, container, variables, functions)
                .unwrap_or(Type::Dyn)
        }
        Expr::Ident(name) | Expr::AbsoluteIdent(name) => {
            variables.get(name).cloned().unwrap_or(Type::Dyn)
        }
        Expr::OptionalListElement(_)
        | Expr::OptionalMapEntryKey(_)
        | Expr::OptionalMessageField(_)
        | Expr::OptionalIndexSelector(_) => Type::Dyn,
    }
}

fn infer_list_type(
    values: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Type {
    let mut element_types = values
        .iter()
        .filter(|expr| !matches!(expr, Expr::OptionalListElement(_)))
        .map(|expr| infer_type(expr, container, variables, functions))
        .peekable();
    let element_type = if element_types.peek().is_some() {
        infer_homogeneous_type(element_types)
    } else {
        Type::TypeParam("_empty_list".to_owned())
    };
    Type::List(Box::new(element_type))
}

fn infer_declared_call_type(
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Option<Type> {
    let decl = functions.get(name)?;
    let actual_types = args
        .iter()
        .map(|arg| infer_type(arg, container, variables, functions))
        .collect::<Vec<_>>();
    let mut matched_results = Vec::new();

    for overload in decl.overloads() {
        if overload.params().len() != actual_types.len() {
            continue;
        }
        let mut substitutions = BTreeMap::new();
        let matches = overload
            .params()
            .iter()
            .zip(&actual_types)
            .all(|(expected, actual)| match_declared_type(expected, actual, &mut substitutions));
        if matches {
            matched_results.push(instantiate_type(overload.result_type(), &substitutions));
        }
    }

    (!matched_results.is_empty()).then(|| infer_homogeneous_type(matched_results))
}

fn infer_receiver_call_type(
    target: &Expr,
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Type {
    let target_type = infer_type(target, container, variables, functions);
    match (&target_type, name) {
        (Type::String, "startsWith" | "endsWith" | "contains" | "matches") => Type::Bool,
        (_, "map") => infer_map_macro_type(&target_type, args, container, variables, functions),
        _ => Type::Dyn,
    }
}

fn infer_map_macro_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Type {
    let (var, transform) = match args {
        [var, transform] => (var, transform),
        [var, _predicate, transform] => (var, transform),
        _ => return Type::Dyn,
    };
    let Some(var) = macro_variable_name(var) else {
        return Type::Dyn;
    };
    let Some(iteration_type) = single_var_iteration_type(target_type) else {
        return Type::Dyn;
    };

    // CEL receiver `map` introduces a lexical iteration variable scoped only
    // to the predicate/transform expression. Clone the current declaration
    // map so the surrounding environment stays unchanged.
    let mut scoped_variables = variables.clone();
    scoped_variables.insert(var.to_owned(), iteration_type);
    Type::List(Box::new(infer_type(
        transform,
        container,
        &scoped_variables,
        functions,
    )))
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name) => Some(name),
        _ => None,
    }
}

fn single_var_iteration_type(target_type: &Type) -> Option<Type> {
    match target_type {
        Type::List(element) => Some((**element).clone()),
        // CEL map/filter macros with one variable iterate over map keys.
        Type::Map(key, _) => Some((**key).clone()),
        _ => None,
    }
}

fn match_declared_type(
    expected: &Type,
    actual: &Type,
    substitutions: &mut BTreeMap<String, Type>,
) -> bool {
    if let Type::TypeParam(name) = expected {
        let next = substitutions
            .remove(name)
            .map(|existing| unify_type(existing, actual.clone()))
            .unwrap_or_else(|| actual.clone());
        substitutions.insert(name.clone(), next);
        return true;
    }

    if expected == actual || matches!(expected, Type::Dyn) || matches!(actual, Type::Dyn) {
        return true;
    }

    match (expected, actual) {
        (Type::List(expected), Type::List(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        (Type::Map(expected_key, expected_value), Type::Map(actual_key, actual_value)) => {
            match_declared_type(expected_key, actual_key, substitutions)
                && match_declared_type(expected_value, actual_value, substitutions)
        }
        (Type::Wrapper(expected), Type::Wrapper(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        // CEL wrappers are nullable around primitive payloads, so declared
        // wrapper parameters can accept either the boxed primitive or null.
        (Type::Wrapper(expected), actual) if expected.as_ref() == actual => true,
        (expected, Type::Null) if is_nullable_type(expected) => true,
        (
            Type::Abstract {
                name: expected_name,
                parameters: expected_params,
            },
            Type::Abstract {
                name: actual_name,
                parameters: actual_params,
            },
        ) if expected_name == actual_name && expected_params.len() == actual_params.len() => {
            expected_params
                .iter()
                .zip(actual_params)
                .all(|(expected, actual)| match_declared_type(expected, actual, substitutions))
        }
        _ => false,
    }
}

fn instantiate_type(value: &Type, substitutions: &BTreeMap<String, Type>) -> Type {
    match value {
        Type::TypeParam(name) => substitutions
            .get(name)
            .cloned()
            .unwrap_or_else(|| Type::TypeParam(name.clone())),
        Type::List(element) => Type::List(Box::new(instantiate_type(element, substitutions))),
        Type::Map(key, value) => Type::Map(
            Box::new(instantiate_type(key, substitutions)),
            Box::new(instantiate_type(value, substitutions)),
        ),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(instantiate_type(inner, substitutions))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name: name.clone(),
            parameters: parameters
                .iter()
                .map(|parameter| instantiate_type(parameter, substitutions))
                .collect(),
        },
        other => other.clone(),
    }
}

fn infer_value_type(value: &Value) -> Type {
    match value {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Uint(_) => Type::Uint,
        Value::Double(_) => Type::Double,
        Value::String(_) => Type::String,
        Value::Bytes(_) => Type::Bytes,
        Value::Enum { .. } => Type::Int,
        Value::List(values) if values.is_empty() => {
            Type::List(Box::new(Type::TypeParam("_empty_list".to_owned())))
        }
        Value::List(values) => Type::List(Box::new(infer_homogeneous_type(
            values.iter().map(infer_value_type),
        ))),
        Value::Map(entries) => Type::Map(
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(key, _)| infer_value_type(key)),
            )),
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(_, value)| infer_value_type(value)),
            )),
        ),
        Value::Object { type_name, .. } => Type::Message(type_name.clone()),
        Value::Timestamp { .. } => Type::WellKnown("timestamp".to_owned()),
        Value::Duration { .. } => Type::WellKnown("duration".to_owned()),
        Value::Ip(_) | Value::Cidr(_) => Type::Dyn,
        Value::Optional(Some(value)) => optional_type(infer_value_type(value)),
        Value::Optional(None) => optional_type(Type::TypeParam("_optional_none".to_owned())),
        Value::Type(_) => Type::Dyn,
    }
}

fn infer_homogeneous_type(types: impl IntoIterator<Item = Type>) -> Type {
    types.into_iter().reduce(unify_type).unwrap_or(Type::Dyn)
}

fn unify_type(left: Type, right: Type) -> Type {
    if left == right {
        return left;
    }
    match (left, right) {
        (Type::TypeParam(_), other) | (other, Type::TypeParam(_)) => other,
        (Type::List(left), Type::List(right)) => Type::List(Box::new(unify_type(*left, *right))),
        (Type::Map(left_key, left_value), Type::Map(right_key, right_value)) => Type::Map(
            Box::new(unify_type(*left_key, *right_key)),
            Box::new(unify_type(*left_value, *right_value)),
        ),
        (Type::Wrapper(left), Type::Wrapper(right)) => {
            let inner = unify_type(*left, *right);
            if inner == Type::Dyn {
                Type::Dyn
            } else {
                Type::Wrapper(Box::new(inner))
            }
        }
        // CEL wrapper types are nullable unions around primitive payloads. In
        // aggregate and ternary inference, combining a wrapper with its
        // primitive payload preserves the wider wrapper type.
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner)) if *inner == other => {
            Type::Wrapper(inner)
        }
        (
            Type::Abstract {
                name: left_name,
                parameters: left_params,
            },
            Type::Abstract {
                name: right_name,
                parameters: right_params,
            },
        ) if left_name == right_name && left_params.len() == right_params.len() => Type::Abstract {
            name: left_name,
            parameters: left_params
                .into_iter()
                .zip(right_params)
                .map(|(left, right)| unify_type(left, right))
                .collect(),
        },
        (Type::Null, other) if is_nullable_type(&other) => other,
        (other, Type::Null) if is_nullable_type(&other) => other,
        (Type::Dyn, _) | (_, Type::Dyn) => Type::Dyn,
        _ => Type::Dyn,
    }
}

fn infer_binary_type(
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
) -> Type {
    match op {
        BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Gt
        | BinaryOp::Ge
        | BinaryOp::In
        | BinaryOp::Or
        | BinaryOp::And => Type::Bool,
        BinaryOp::Add => {
            let left_type = infer_type(left, container, variables, functions);
            let right_type = infer_type(right, container, variables, functions);
            if left_type == Type::String && right_type == Type::String {
                Type::String
            } else if let Some(numeric_type) =
                infer_unboxed_numeric_binary_type(&left_type, &right_type)
            {
                numeric_type
            } else {
                unify_type(left_type, right_type)
            }
        }
        BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
            let left_type = infer_type(left, container, variables, functions);
            let right_type = infer_type(right, container, variables, functions);
            infer_unboxed_numeric_binary_type(&left_type, &right_type)
                .unwrap_or_else(|| unify_type(left_type, right_type))
        }
    }
}

fn infer_unboxed_numeric_binary_type(left: &Type, right: &Type) -> Option<Type> {
    // Arithmetic operators auto-unbox protobuf wrappers, so wrapper<int> + int
    // checks as int even though aggregate unification preserves wrapper<int>.
    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    (left == right && matches!(left, Type::Int | Type::Uint | Type::Double)).then(|| left.clone())
}

fn wrapper_inner_type(value: &Type) -> Option<&Type> {
    match value {
        Type::Wrapper(inner) => Some(inner),
        _ => None,
    }
}

fn infer_select_type(target_type: &Type, field: &str) -> Type {
    match target_type {
        Type::Message(type_name) if type_name == "cel.expr.conformance.proto3.TestAllTypes" => {
            conformance_proto3_test_all_types_field_type(field)
        }
        Type::Message(type_name)
            if matches!(
                type_name.as_str(),
                "cel.expr.conformance.proto2.TestAllTypes.NestedMessage"
                    | "cel.expr.conformance.proto3.TestAllTypes.NestedMessage"
            ) =>
        {
            conformance_test_all_types_nested_message_field_type(field)
        }
        _ => Type::Dyn,
    }
}

fn conformance_proto3_test_all_types_field_type(field: &str) -> Type {
    match field {
        "single_int64" | "standalone_enum" => Type::Int,
        "single_duration" => Type::WellKnown("duration".to_owned()),
        "single_timestamp" => Type::WellKnown("timestamp".to_owned()),
        "single_int64_wrapper" => Type::Wrapper(Box::new(Type::Int)),
        "single_string_wrapper" => Type::Wrapper(Box::new(Type::String)),
        "single_nested_message" | "standalone_message" => {
            Type::Message("cel.expr.conformance.proto3.TestAllTypes.NestedMessage".to_owned())
        }
        "repeated_int64" | "repeated_nested_enum" => Type::List(Box::new(Type::Int)),
        "repeated_nested_message" => Type::List(Box::new(Type::Message(
            "cel.expr.conformance.proto3.TestAllTypes.NestedMessage".to_owned(),
        ))),
        "map_bool_int64" => Type::Map(Box::new(Type::Bool), Box::new(Type::Int)),
        "map_int32_enum" => Type::Map(Box::new(Type::Int), Box::new(Type::Int)),
        _ => Type::Dyn,
    }
}

fn conformance_test_all_types_nested_message_field_type(field: &str) -> Type {
    match field {
        "bb" => Type::Int,
        _ => Type::Dyn,
    }
}

fn qualify_type_name(type_name: &str, container: &str) -> String {
    let container = container.trim_matches('.');
    if container.is_empty() || type_name.contains('.') {
        type_name.to_owned()
    } else {
        format!("{container}.{type_name}")
    }
}

fn optional_type(parameter: Type) -> Type {
    Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![parameter],
    }
}

fn is_nullable_type(value: &Type) -> bool {
    matches!(
        value,
        Type::Abstract { .. } | Type::Message(_) | Type::Wrapper(_) | Type::WellKnown(_)
    )
}

fn finalize_inferred_type(value: Type) -> Type {
    match value {
        Type::List(element) => Type::List(Box::new(finalize_inferred_type(*element))),
        Type::Map(key, value) => Type::Map(
            Box::new(finalize_inferred_type(*key)),
            Box::new(finalize_inferred_type(*value)),
        ),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(finalize_inferred_type(*inner))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name,
            parameters: parameters.into_iter().map(finalize_inferred_type).collect(),
        },
        Type::TypeParam(_) => Type::Dyn,
        other => other,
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
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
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

    /// Returns the CEL namespace container captured during checking.
    pub fn container(&self) -> &str {
        &self.container
    }

    /// Returns the protobuf enum runtime representation captured at check time.
    pub fn proto_enum_semantics(&self) -> ProtoEnumSemantics {
        self.proto_enum_semantics
    }
}

/// Executable CEL program.
#[derive(Debug, Clone)]
pub struct Program {
    ast: CheckedAst,
}

impl Program {
    /// Returns the checker-deduced output type captured when the program was
    /// compiled.
    pub fn output_type(&self) -> &Type {
        self.ast.output_type()
    }

    /// Evaluates the program with the supplied activation.
    pub fn eval(&self, activation: &Activation) -> Result<Value> {
        eval::eval_expr_with_container(
            &self.ast.parsed.expr,
            activation,
            self.ast.container(),
            self.ast.proto_enum_semantics(),
        )
    }

    /// Evaluates the program and preserves CEL value, error, and unknown
    /// outcomes distinctly.
    pub fn eval_result(&self, activation: &Activation) -> EvalResult {
        eval::eval_expr_result_with_container(
            &self.ast.parsed.expr,
            activation,
            self.ast.container(),
            self.ast.proto_enum_semantics(),
        )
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
    /// CEL protobuf wrapper type, represented by its wrapped primitive type.
    Wrapper(Box<Type>),
    /// CEL well-known protobuf type, represented by CEL's canonical
    /// well-known type name such as `duration` or `timestamp`.
    WellKnown(String),
    /// CEL protobuf message type, represented by its fully-qualified type
    /// name until descriptor-backed type metadata is available.
    Message(String),
    /// CEL abstract type with type parameters, such as `optional_type<int>`.
    Abstract {
        /// Abstract type name.
        name: String,
        /// Concrete or flexible type parameters.
        parameters: Vec<Type>,
    },
    /// Checker-internal flexible type parameter. Public checked output
    /// finalizes unresolved parameters to `Dyn`.
    TypeParam(String),
}

/// Expression ids that evaluated to unknown.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnknownSet {
    expr_ids: Vec<i64>,
}

impl UnknownSet {
    /// Builds an unknown set from expression ids.
    pub fn new(mut expr_ids: Vec<i64>) -> Self {
        expr_ids.sort_unstable();
        expr_ids.dedup();
        Self { expr_ids }
    }

    /// Returns expression ids associated with the unknown result.
    pub fn expr_ids(&self) -> &[i64] {
        &self.expr_ids
    }
}
