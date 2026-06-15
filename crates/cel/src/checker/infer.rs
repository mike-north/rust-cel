//! Type inference for CEL expressions.
//!
//! Contains the `infer_type` family that threads a [`crate::DescriptorProvider`]
//! through the entire AST, plus primitive constructors and helpers used by the
//! other checker submodules.

use std::collections::BTreeMap;

use crate::ast::{self, BinaryOp, Expr, ExprKind};
use crate::decls::FunctionDecl;
use crate::descriptor::DescriptorProvider;
use crate::types::Type;
use crate::value::Value;

use super::depth::enter_checker_frame;
use super::unify::{
    infer_homogeneous_type, infer_value_type, instantiate_type, match_declared_type, unify_type,
};

pub(crate) fn infer_type(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    // Bound the native stack depth before doing any other work. If the limit is
    // exceeded the frame is not pushed and we degrade to `Type::Dyn` rather than
    // recursing further. The `check` path runs `validate_checker_ast_depth`
    // first and returns a proper `CelErrorKind::Check` error; the unchecked
    // path simply gets `Type::Dyn` for nodes beyond the limit, preventing a
    // stack overflow without breaking the unchecked contract.
    let _checker_frame = match enter_checker_frame() {
        Some(frame) => frame,
        None => return Type::Dyn,
    };

    if let Some(ty) = infer_declared_path_type(expr, container, variables) {
        return ty;
    }
    if let Some(ty) = infer_type_denotation(expr) {
        return ty;
    }
    if let Some(ty) = infer_proto_enum_constant_type(expr, container, descriptor) {
        return ty;
    }

    match &expr.kind {
        ExprKind::Literal(value) => infer_value_type(value),
        ExprKind::List(values) => {
            infer_list_type(values, container, variables, functions, descriptor)
        }
        ExprKind::Map(entries) if entries.is_empty() => Type::Map(
            Box::new(Type::TypeParam("_empty_map_key".to_owned())),
            Box::new(Type::TypeParam("_empty_map_value".to_owned())),
        ),
        ExprKind::Map(entries) => {
            let key_type = infer_homogeneous_type(entries.iter().map(|(key, _)| {
                let key = match &key.kind {
                    ExprKind::OptionalMapEntryKey(inner) => inner.as_ref(),
                    _ => key,
                };
                infer_type(key, container, variables, functions, descriptor)
            }));
            let value_type = infer_homogeneous_type(entries.iter().map(|(key, value)| {
                if matches!(key.kind, ExprKind::OptionalMapEntryKey(_)) {
                    infer_optional_aggregate_value_type(
                        value, container, variables, functions, descriptor,
                    )
                } else {
                    infer_type(value, container, variables, functions, descriptor)
                }
            }));
            Type::Map(Box::new(key_type), Box::new(value_type))
        }
        ExprKind::Message { type_name, .. } => {
            Type::Message(qualify_type_name(type_name, container))
        }
        ExprKind::Select { target, field } | ExprKind::OptionalSelect { target, field } => {
            infer_select_type(
                &infer_type(target, container, variables, functions, descriptor),
                field,
                descriptor,
            )
        }
        ExprKind::Index { target, .. } => {
            match infer_type(target, container, variables, functions, descriptor) {
                Type::List(element) => *element,
                Type::Map(_, value) => *value,
                _ => Type::Dyn,
            }
        }
        ExprKind::Unary { op, expr } => match op {
            ast::UnaryOp::Not => Type::Bool,
            ast::UnaryOp::Neg => infer_type(expr, container, variables, functions, descriptor),
        },
        ExprKind::Binary { op, left, right } => infer_binary_type(
            *op, left, right, container, variables, functions, descriptor,
        ),
        ExprKind::Conditional {
            then_expr,
            else_expr,
            ..
        } => unify_type(
            infer_type(then_expr, container, variables, functions, descriptor),
            infer_type(else_expr, container, variables, functions, descriptor),
        ),
        ExprKind::ReceiverCall { target, name, args }
            if matches!(&target.kind, ExprKind::Ident(qualifier) if qualifier == "optional")
                && name == "none"
                && args.is_empty() =>
        {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        ExprKind::ReceiverCall { target, name, args }
            if matches!(&target.kind, ExprKind::Ident(qualifier) if qualifier == "optional")
                && matches!(name.as_str(), "of" | "ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(
                &args[0], container, variables, functions, descriptor,
            ))
        }
        ExprKind::ReceiverCall { target, name, args }
            if matches!(&target.kind, ExprKind::Ident(qualifier) if qualifier == "optional")
                && name == "unwrap"
                && args.len() == 1 =>
        {
            infer_optional_unwrap_result(infer_type(
                &args[0], container, variables, functions, descriptor,
            ))
        }
        ExprKind::ReceiverCall { target, name, args } => infer_receiver_call_type(
            target, name, args, container, variables, functions, descriptor,
        ),
        ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_step,
            result,
            ..
        } => infer_comprehension_type(
            ComprehensionTypeInput {
                iter_var,
                iter_var2: iter_var2.as_deref(),
                iter_range,
                accu_var,
                accu_init,
                loop_step,
                result,
            },
            container,
            variables,
            functions,
            descriptor,
        ),
        ExprKind::Call { name, args } if name == "dyn" && args.len() == 1 => Type::Dyn,
        ExprKind::Call { name, args } if name == "type" && args.len() == 1 => {
            // checked.proto models type values as `type<T>`, where `T` is the
            // statically inferred type of the argument passed to `type(...)`.
            Type::Type(Box::new(infer_type(
                &args[0], container, variables, functions, descriptor,
            )))
        }
        ExprKind::Call { name, args }
            if args.len() == 1 && standard_conversion_result_type(name).is_some() =>
        {
            infer_declared_call_type(name, args, container, variables, functions, descriptor)
                .unwrap_or_else(|| {
                    standard_conversion_result_type(name).expect("guard checked conversion name")
                })
        }
        ExprKind::Call { name, args } if name == "has" && args.len() == 1 => {
            // CEL lowers `has(select)` to a presence test in canonical ASTs.
            // Its result type is bool regardless of the selected field type.
            Type::Bool
        }
        ExprKind::Call { name, args } if name == "size" && args.len() == 1 => {
            // CEL's standard `size` overloads all return int for strings,
            // bytes, lists, and maps. Static argument validation lives in the
            // checker-owned standard overload helper below.
            Type::Int
        }
        ExprKind::Call { name, args } if name == "cel.@mapInsert" => {
            infer_map_insert_type(args, container, variables, functions, descriptor)
        }
        ExprKind::Call { name, args } if name == "cidr" && args.len() == 1 => {
            infer_network_constructor_type(
                &args[0],
                &network_cidr_type(),
                container,
                variables,
                functions,
                descriptor,
            )
        }
        ExprKind::Call { name, args } if name == "ip" && args.len() == 1 => {
            infer_network_constructor_type(
                &args[0],
                &network_ip_type(),
                container,
                variables,
                functions,
                descriptor,
            )
        }
        ExprKind::Call { name, args }
            if matches!(name.as_str(), "ip.isCanonical" | "isIP") && args.len() == 1 =>
        {
            Type::Bool
        }
        // Global `matches(string, string) -> bool` (overload `matches_string_string`),
        // the free-function counterpart of the `<string>.matches(string)` receiver.
        ExprKind::Call { name, args } if name == "matches" && args.len() == 2 => Type::Bool,
        ExprKind::Call { name, args } if name == "optional.none" && args.is_empty() => {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        ExprKind::Call { name, args }
            if matches!(name.as_str(), "optional.of" | "optional.ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(
                &args[0], container, variables, functions, descriptor,
            ))
        }
        ExprKind::Call { name, args } if name == "optional.unwrap" && args.len() == 1 => {
            infer_optional_unwrap_result(infer_type(
                &args[0], container, variables, functions, descriptor,
            ))
        }
        ExprKind::Call { name, args } => {
            infer_declared_call_type(name, args, container, variables, functions, descriptor)
                .unwrap_or(Type::Dyn)
        }
        ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Type::Dyn,
        ExprKind::OptionalListElement(_)
        | ExprKind::OptionalMapEntryKey(_)
        | ExprKind::OptionalMessageField(_)
        | ExprKind::OptionalIndexSelector(_) => Type::Dyn,
    }
}

fn infer_declared_path_type(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    lookup_declared_path_type(&path, absolute, container, variables).cloned()
}

fn lookup_declared_path_type<'a>(
    path: &str,
    absolute: bool,
    container: &str,
    variables: &'a BTreeMap<String, Type>,
) -> Option<&'a Type> {
    if absolute {
        return variables.get(path);
    }
    namespace_candidates(container, path)
        .into_iter()
        .find_map(|candidate| variables.get(&candidate))
}

fn infer_type_denotation(expr: &Expr) -> Option<Type> {
    let (_, path) = declared_path(expr)?;
    type_denotation_target(&path).map(|target| Type::Type(Box::new(target)))
}

fn type_denotation_target(name: &str) -> Option<Type> {
    // CEL predeclares type denotations as ordinary identifiers once no local,
    // activation, or type_env declaration shadows the name. Their runtime
    // value is monomorphic, but checked.proto records the denoted target type.
    let target = match name {
        "bool" => Type::Bool,
        "int" => Type::Int,
        "uint" => Type::Uint,
        "double" => Type::Double,
        "null_type" => Type::Null,
        "string" => Type::String,
        "bytes" => Type::Bytes,
        "list" => Type::List(Box::new(Type::Dyn)),
        "map" => Type::Map(Box::new(Type::Dyn), Box::new(Type::Dyn)),
        "type" => Type::Dyn,
        "optional_type" => optional_type(Type::Dyn),
        "google.protobuf.Duration" => Type::WellKnown("duration".to_owned()),
        "google.protobuf.Timestamp" => Type::WellKnown("timestamp".to_owned()),
        "net.CIDR" => network_cidr_type(),
        "net.IP" => network_ip_type(),
        _ => return None,
    };
    Some(target)
}

pub(crate) fn standard_conversion_result_type(name: &str) -> Option<Type> {
    // Standard conversion functions have monomorphic result types even though
    // their accepted argument overloads differ by input type. Recording those
    // results keeps checked type maps precise inside macro-generated
    // comprehensions before the full overload checker is available.
    let ty = match name {
        "bool" => Type::Bool,
        "bytes" => Type::Bytes,
        "double" => Type::Double,
        "duration" => Type::WellKnown("duration".to_owned()),
        "int" => Type::Int,
        "string" => Type::String,
        "timestamp" => Type::WellKnown("timestamp".to_owned()),
        "uint" => Type::Uint,
        _ => return None,
    };
    Some(ty)
}

/// Infers the checked type of a protobuf enum constant reference.
///
/// CEL's checked type model treats protobuf enum constants as `int`.  The
/// constant's fully-qualified name is resolved against the descriptor provider's
/// registered enum constants, honoring the container's namespace candidates for
/// relative references.
fn infer_proto_enum_constant_type(
    expr: &Expr,
    container: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    let is_constant = |name: &str| -> bool { descriptor.proto_enum_constants().contains_key(name) };
    let found = if absolute {
        is_constant(&path)
    } else {
        namespace_candidates(container, &path)
            .into_iter()
            .any(|candidate| is_constant(&candidate))
    };
    found.then_some(Type::Int)
}

pub(crate) fn declared_path(expr: &Expr) -> Option<(bool, String)> {
    match &expr.kind {
        ExprKind::Ident(name) => Some((false, name.clone())),
        ExprKind::AbsoluteIdent(name) => Some((true, name.clone())),
        ExprKind::Select { target, field } => {
            let (absolute, mut path) = declared_path(target)?;
            path.push('.');
            path.push_str(field);
            Some((absolute, path))
        }
        _ => None,
    }
}

pub(crate) fn namespace_candidates(container: &str, name: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut current = container.trim_matches('.');
    while !current.is_empty() {
        candidates.push(format!("{current}.{name}"));
        current = current.rsplit_once('.').map_or("", |(parent, _)| parent);
    }
    candidates.push(name.to_owned());
    candidates
}

fn infer_list_type(
    values: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    let mut element_types = values
        .iter()
        .map(|expr| match &expr.kind {
            ExprKind::OptionalListElement(value) => infer_optional_aggregate_value_type(
                value, container, variables, functions, descriptor,
            ),
            _ => infer_type(expr, container, variables, functions, descriptor),
        })
        .peekable();
    let element_type = if element_types.peek().is_some() {
        infer_homogeneous_type(element_types)
    } else {
        Type::TypeParam("_empty_list".to_owned())
    };
    Type::List(Box::new(element_type))
}

fn infer_optional_aggregate_value_type(
    value: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    // Optional aggregate entries contribute their present value type to the
    // containing list or map. The optional wrapper controls entry presence; it
    // is not part of the aggregate's element/value type.
    optional_parameter(&infer_type(
        value, container, variables, functions, descriptor,
    ))
    .cloned()
    .unwrap_or(Type::Dyn)
}

fn infer_declared_call_type(
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    infer_declared_function_result_type(
        name,
        args.iter()
            .map(|arg| infer_type(arg, container, variables, functions, descriptor))
            .collect(),
        functions,
        false,
    )
}

fn infer_declared_receiver_call_type(
    target: &Expr,
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    let mut actual_types = Vec::with_capacity(args.len() + 1);
    actual_types.push(infer_type(
        target, container, variables, functions, descriptor,
    ));
    actual_types.extend(
        args.iter()
            .map(|arg| infer_type(arg, container, variables, functions, descriptor)),
    );
    infer_declared_function_result_type(name, actual_types, functions, true)
}

fn infer_declared_function_result_type(
    name: &str,
    actual_types: Vec<Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    receiver: bool,
) -> Option<Type> {
    let decl = functions.get(name)?;
    let mut matched_results = Vec::new();

    for overload in decl.overloads() {
        if overload.is_instance_function() != receiver {
            continue;
        }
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
    descriptor: &dyn DescriptorProvider,
) -> Type {
    if let Some(ty) = infer_declared_receiver_call_type(
        target, name, args, container, variables, functions, descriptor,
    ) {
        return ty;
    }
    if let Some(qualified_name) = qualified_receiver_call_name(target, name) {
        match qualified_name.as_str() {
            "strings.quote" if args.len() == 1 => {
                // The strings extension's quote helper always returns the CEL
                // source spelling of a string literal. Argument validation
                // remains in the evaluator until overload checking is complete.
                return Type::String;
            }
            "base64.encode" if args.len() == 1 => return Type::String,
            "base64.decode" if args.len() == 1 => return Type::Bytes,
            "lists.range" if args.len() == 1 => return Type::List(Box::new(Type::Int)),
            "regex.extract" if args.len() == 2 => return optional_type(Type::String),
            "regex.extractAll" if args.len() == 2 => {
                return Type::List(Box::new(Type::String));
            }
            "regex.replace" if args.len() == 3 || args.len() == 4 => return Type::String,
            "sets.contains" | "sets.equivalent" | "sets.intersects" if args.len() == 2 => {
                return Type::Bool;
            }
            "proto.hasExt" if args.len() == 2 => {
                // The protos extension presence helper is a predicate over a
                // message and extension field reference. Exact extension
                // value typing remains descriptor-backed future work, but the
                // presence result is always bool.
                return Type::Bool;
            }
            "proto.getExt" if args.len() == 2 => {
                // Resolve the extension field's type through the descriptor
                // provider's registered extension table.
                if let Some(ty) = proto_extension_field_type(&args[1], container, descriptor) {
                    return ty;
                }
            }
            "ip.isCanonical" if args.len() == 1 => return Type::Bool,
            "math.greatest" | "math.least" => {
                return infer_math_extremum_type(args, container, variables, functions, descriptor);
            }
            name if name.starts_with("math.") => {
                return infer_math_call_type(
                    name, args, container, variables, functions, descriptor,
                );
            }
            _ => {}
        }
    }

    let target_type = infer_type(target, container, variables, functions, descriptor);
    match (&target_type, name) {
        (Type::String | Type::Bytes | Type::List(_) | Type::Map(_, _), "size")
            if args.is_empty() =>
        {
            Type::Int
        }
        // JSON WKT field types keep their WellKnown names in the checker so
        // the runtime decoder can dispatch correctly.  Accept size() on their
        // semantic container equivalents:
        //   WellKnown("list_value") ≡ list(dyn)
        //   WellKnown("struct")     ≡ map(string, dyn)
        //   WellKnown("value")      ≡ dyn (any JSON value)
        (Type::WellKnown(wkt), "size")
            if args.is_empty() && matches!(wkt.as_str(), "list_value" | "struct" | "value") =>
        {
            Type::Int
        }
        (Type::String, "startsWith" | "endsWith" | "contains" | "matches") => Type::Bool,
        (
            Type::String,
            "charAt" | "lowerAscii" | "upperAscii" | "replace" | "substring" | "trim" | "reverse",
        ) => Type::String,
        (Type::String, "indexOf" | "lastIndexOf") => Type::Int,
        (Type::String, "split") => Type::List(Box::new(Type::String)),
        (Type::String, "format") if args.len() == 1 => Type::String,
        (Type::List(_), "slice") if args.len() == 2 => target_type.clone(),
        (Type::List(_), "reverse") if args.is_empty() => target_type.clone(),
        (Type::List(_), "distinct" | "sort") if args.is_empty() => target_type.clone(),
        (Type::List(_), "sortBy") if args.len() == 2 => target_type.clone(),
        (Type::List(element), "flatten") if args.len() <= 1 => {
            infer_flattened_list_type(element.as_ref(), args)
        }
        (target, "family") if is_network_ip_type(target) => Type::Int,
        (
            target,
            "isUnspecified"
            | "isLoopback"
            | "isGlobalUnicast"
            | "isLinkLocalMulticast"
            | "isLinkLocalUnicast",
        ) if is_network_ip_type(target) => Type::Bool,
        (target, "containsIP" | "containsCIDR") if is_network_cidr_type(target) => Type::Bool,
        (target, "ip") if is_network_cidr_type(target) => network_ip_type(),
        (target, "masked") if is_network_cidr_type(target) => network_cidr_type(),
        (target, "prefixLength") if is_network_cidr_type(target) => Type::Int,
        (Type::List(element), "first" | "last") if args.is_empty() => {
            optional_type(element.as_ref().clone())
        }
        (Type::List(element), "unwrapOpt") if args.is_empty() => optional_parameter(element)
            .map(|parameter| Type::List(Box::new(parameter.clone())))
            .unwrap_or(Type::Dyn),
        (Type::List(_), "join") if args.len() <= 1 => Type::String,
        (target, "hasValue") if args.is_empty() && optional_parameter(target).is_some() => {
            Type::Bool
        }
        (target, "value") if args.is_empty() => {
            optional_parameter(target).cloned().unwrap_or(Type::Dyn)
        }
        (target, "or") if args.len() == 1 && optional_parameter(target).is_some() => unify_type(
            target_type.clone(),
            infer_type(&args[0], container, variables, functions, descriptor),
        ),
        (target, "orValue") if args.len() == 1 => optional_parameter(target)
            .map(|parameter| {
                unify_type(
                    parameter.clone(),
                    infer_type(&args[0], container, variables, functions, descriptor),
                )
            })
            .unwrap_or(Type::Dyn),
        (target, "optMap") if optional_parameter(target).is_some() => {
            infer_optional_map_receiver_type(
                target, args, container, variables, functions, descriptor, false,
            )
        }
        (target, "optFlatMap") if optional_parameter(target).is_some() => {
            infer_optional_map_receiver_type(
                target, args, container, variables, functions, descriptor, true,
            )
        }
        (_, "map") => infer_map_macro_type(
            &target_type,
            args,
            container,
            variables,
            functions,
            descriptor,
        ),
        (_, "transformMapEntry") => infer_transform_map_entry_type(
            &target_type,
            args,
            container,
            variables,
            functions,
            descriptor,
        ),
        _ => Type::Dyn,
    }
}

fn infer_flattened_list_type(element: &Type, args: &[Expr]) -> Type {
    let depth = match args {
        [] => Some(1),
        [arg] => match &arg.kind {
            ExprKind::Literal(Value::Int(depth)) if *depth >= 0 => Some(*depth),
            _ => None,
        },
        _ => return Type::Dyn,
    };
    let Some(depth) = depth else {
        return Type::List(Box::new(Type::Dyn));
    };
    if depth == 0 {
        return Type::List(Box::new(element.clone()));
    }
    match element {
        Type::List(nested) => infer_flattened_list_element_type(nested.as_ref(), depth - 1),
        Type::Dyn => Type::List(Box::new(Type::Dyn)),
        other => Type::List(Box::new(other.clone())),
    }
}

fn infer_flattened_list_element_type(element: &Type, depth: i64) -> Type {
    if depth == 0 {
        return Type::List(Box::new(element.clone()));
    }
    match element {
        Type::List(nested) => infer_flattened_list_element_type(nested.as_ref(), depth - 1),
        Type::Dyn => Type::List(Box::new(Type::Dyn)),
        other => Type::List(Box::new(other.clone())),
    }
}

fn infer_optional_map_receiver_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
    flat_map: bool,
) -> Type {
    let (var, body) = match args {
        [first, body] if matches!(&first.kind, ExprKind::Ident(_)) => {
            let ExprKind::Ident(var) = &first.kind else {
                unreachable!("guarded by matches! above")
            };
            (var, body)
        }
        _ => return Type::Dyn,
    };
    let Some(parameter) = optional_parameter(target_type) else {
        return Type::Dyn;
    };
    // `optMap` and `optFlatMap` introduce a lexical payload variable scoped to
    // the transform body, mirroring the evaluator's macro-like optional
    // receiver behavior without general overload inference.
    let mut scoped_variables = variables.clone();
    scoped_variables.insert(var.clone(), parameter.clone());
    let body_type = infer_type(body, container, &scoped_variables, functions, descriptor);
    if flat_map {
        if optional_parameter(&body_type).is_some() {
            body_type
        } else {
            Type::Dyn
        }
    } else {
        optional_type(body_type)
    }
}

fn infer_optional_unwrap_result(list_type: Type) -> Type {
    match list_type {
        Type::List(element) => optional_parameter(&element)
            .map(|parameter| Type::List(Box::new(parameter.clone())))
            .unwrap_or(Type::Dyn),
        _ => Type::Dyn,
    }
}

fn infer_transform_map_entry_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    let (key_var, value_var, transform) = match args {
        [key_var, value_var, transform] | [key_var, value_var, _, transform] => {
            (key_var, value_var, transform)
        }
        _ => return Type::Dyn,
    };
    let (Some(key_var), Some(value_var)) =
        (macro_variable_name(key_var), macro_variable_name(value_var))
    else {
        return Type::Dyn;
    };
    let mut scoped_variables = variables.clone();
    add_comprehension_iteration_types(key_var, Some(value_var), target_type, &mut scoped_variables);
    match infer_type(
        transform,
        container,
        &scoped_variables,
        functions,
        descriptor,
    ) {
        Type::Map(key, value) => Type::Map(key, value),
        _ => Type::Dyn,
    }
}

pub(crate) fn qualified_receiver_call_name(target: &Expr, name: &str) -> Option<String> {
    let (absolute, path) = declared_path(target)?;
    (!absolute).then(|| format!("{path}.{name}"))
}

fn infer_math_extremum_type(
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    // The math extension extrema helpers return the same numeric domain as
    // their homogeneous scalar inputs, or the element domain for list input.
    // Mixed-domain extrema stay dyn until the checker has full overload
    // resolution for cross-type numeric comparison rules.
    let mut inferred = args.iter().map(|arg| {
        let arg_type = infer_type(arg, container, variables, functions, descriptor);
        match arg_type {
            Type::List(element) => *element,
            other => other,
        }
    });
    let Some(first) = inferred.next() else {
        return Type::Dyn;
    };
    inferred
        .try_fold(first, |acc, ty| (acc == ty).then_some(acc))
        .filter(|ty| matches!(ty, Type::Int | Type::Uint | Type::Double))
        .unwrap_or(Type::Dyn)
}

fn infer_math_call_type(
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    let arg_types = args
        .iter()
        .map(|arg| infer_type(arg, container, variables, functions, descriptor))
        .collect::<Vec<_>>();
    match (name, arg_types.as_slice()) {
        ("math.ceil" | "math.floor" | "math.round" | "math.trunc", [Type::Double]) => Type::Double,
        ("math.isInf" | "math.isNaN" | "math.isFinite", [Type::Double]) => Type::Bool,
        ("math.abs" | "math.sign", [ty]) if is_math_numeric_type(ty) => ty.clone(),
        ("math.sqrt", [ty]) if is_math_numeric_type(ty) => Type::Double,
        ("math.bitAnd" | "math.bitOr" | "math.bitXor", [Type::Int, Type::Int]) => Type::Int,
        ("math.bitAnd" | "math.bitOr" | "math.bitXor", [Type::Uint, Type::Uint]) => Type::Uint,
        ("math.bitNot", [Type::Int]) => Type::Int,
        ("math.bitNot", [Type::Uint]) => Type::Uint,
        ("math.bitShiftLeft" | "math.bitShiftRight", [Type::Int, Type::Int]) => Type::Int,
        ("math.bitShiftLeft" | "math.bitShiftRight", [Type::Uint, Type::Int]) => Type::Uint,
        _ => Type::Dyn,
    }
}

fn is_math_numeric_type(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Uint | Type::Double)
}

fn infer_network_constructor_type(
    arg: &Expr,
    result: &Type,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    // CEL's network extension constructors accept strings. A dyn argument may
    // still evaluate to a string, so preserve the opaque result for string and
    // dyn inputs and fall back to dyn only when the static argument type is
    // known to be incompatible.
    match infer_type(arg, container, variables, functions, descriptor) {
        Type::String | Type::Dyn => result.clone(),
        _ => Type::Dyn,
    }
}

fn infer_map_macro_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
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
        descriptor,
    )))
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name),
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

pub(crate) struct ComprehensionTypeInput<'a> {
    pub(crate) iter_var: &'a str,
    pub(crate) iter_var2: Option<&'a str>,
    pub(crate) iter_range: &'a Expr,
    pub(crate) accu_var: &'a str,
    pub(crate) accu_init: &'a Expr,
    pub(crate) loop_step: &'a Expr,
    pub(crate) result: &'a Expr,
}

pub(crate) fn infer_comprehension_type(
    input: ComprehensionTypeInput<'_>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    let range_type = infer_type(
        input.iter_range,
        container,
        variables,
        functions,
        descriptor,
    );
    let accu_init_type = infer_type(input.accu_init, container, variables, functions, descriptor);
    let mut loop_variables = variables.clone();
    add_comprehension_iteration_types(
        input.iter_var,
        input.iter_var2,
        &range_type,
        &mut loop_variables,
    );
    loop_variables.insert(input.accu_var.to_owned(), accu_init_type.clone());
    let accu_type = unify_type(
        accu_init_type,
        infer_type(
            input.loop_step,
            container,
            &loop_variables,
            functions,
            descriptor,
        ),
    );

    let mut result_variables = variables.clone();
    result_variables.insert(input.accu_var.to_owned(), accu_type);
    infer_type(
        input.result,
        container,
        &result_variables,
        functions,
        descriptor,
    )
}

pub(crate) fn add_comprehension_iteration_types(
    iter_var: &str,
    iter_var2: Option<&str>,
    range_type: &Type,
    variables: &mut BTreeMap<String, Type>,
) {
    match (iter_var2, range_type) {
        (Some(value_var), Type::List(element)) => {
            variables.insert(iter_var.to_owned(), Type::Int);
            variables.insert(value_var.to_owned(), (**element).clone());
        }
        (Some(value_var), Type::Map(key, value)) => {
            variables.insert(iter_var.to_owned(), (**key).clone());
            variables.insert(value_var.to_owned(), (**value).clone());
        }
        (None, Type::List(element)) => {
            variables.insert(iter_var.to_owned(), (**element).clone());
        }
        (None, Type::Map(key, _)) => {
            variables.insert(iter_var.to_owned(), (**key).clone());
        }
        (Some(value_var), _) => {
            variables.insert(iter_var.to_owned(), Type::Dyn);
            variables.insert(value_var.to_owned(), Type::Dyn);
        }
        (None, _) => {
            variables.insert(iter_var.to_owned(), Type::Dyn);
        }
    }
}

fn infer_map_insert_type(
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Type {
    match args {
        [map, key, value] => {
            let key_type = infer_type(key, container, variables, functions, descriptor);
            let value_type = infer_type(value, container, variables, functions, descriptor);
            merge_map_insert_result_type(
                infer_type(map, container, variables, functions, descriptor),
                key_type,
                value_type,
            )
        }
        [map, entries] => {
            let map_type = infer_type(map, container, variables, functions, descriptor);
            match infer_type(entries, container, variables, functions, descriptor) {
                Type::Map(key_type, value_type) => {
                    merge_map_insert_result_type(map_type, *key_type, *value_type)
                }
                _ => Type::Dyn,
            }
        }
        _ => Type::Dyn,
    }
}

fn merge_map_insert_result_type(map_type: Type, key_type: Type, value_type: Type) -> Type {
    match map_type {
        Type::Map(existing_key, existing_value) => Type::Map(
            Box::new(merge_map_insert_type(*existing_key, key_type)),
            Box::new(merge_map_insert_type(*existing_value, value_type)),
        ),
        _ => Type::Map(Box::new(key_type), Box::new(value_type)),
    }
}

fn merge_map_insert_type(existing: Type, inserted: Type) -> Type {
    if existing == Type::Dyn {
        inserted
    } else {
        unify_type(existing, inserted)
    }
}

fn infer_binary_type(
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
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
            let left_type = infer_type(left, container, variables, functions, descriptor);
            let right_type = infer_type(right, container, variables, functions, descriptor);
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
            let left_type = infer_type(left, container, variables, functions, descriptor);
            let right_type = infer_type(right, container, variables, functions, descriptor);
            infer_unboxed_numeric_binary_type(&left_type, &right_type)
                .unwrap_or_else(|| unify_type(left_type, right_type))
        }
    }
}

fn infer_select_type(target_type: &Type, field: &str, descriptor: &dyn DescriptorProvider) -> Type {
    match target_type {
        Type::Message(type_name) => {
            known_message_field_type(type_name, field, descriptor).unwrap_or(Type::Dyn)
        }
        _ => Type::Dyn,
    }
}

pub(crate) fn canonical_json_select_field_name(
    target_type: &Type,
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<String> {
    let Type::Message(type_name) = target_type else {
        return None;
    };
    canonical_json_field_name(type_name, field, descriptor)
}

pub(crate) fn canonical_json_field_name(
    type_name: &str,
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<String> {
    if known_message_field_type(type_name, field, descriptor).is_some() {
        return Some(field.to_owned());
    }
    let proto_name = proto_json_name_to_field_name(field);
    (proto_name != field && known_message_field_type(type_name, &proto_name, descriptor).is_some())
        .then_some(proto_name)
}

fn known_message_field_type(
    type_name: &str,
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    descriptor.field_type(type_name, field)
}

fn proto_json_name_to_field_name(name: &str) -> String {
    // Protobuf's default JSON name is lowerCamelCase derived from the proto
    // field name. The current descriptor bridge does not carry explicit
    // json_name overrides yet, so this inverse covers the conformance fields
    // and descriptor-derived fields that use default JSON names.
    let mut field = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if !field.is_empty() {
                field.push('_');
            }
            field.push(ch.to_ascii_lowercase());
        } else {
            field.push(ch);
        }
    }
    field
}

/// Resolves the type of a proto2 extension field referenced by a `proto.getExt`
/// call's second argument, through the descriptor provider's extension table.
///
/// The extension identifier may be written absolutely or relative to the
/// container; relative references are resolved against the container's namespace
/// candidates.
fn proto_extension_field_type(
    expr: &Expr,
    container: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    if absolute {
        return descriptor.extension_field_type(&path);
    }
    namespace_candidates(container, &path)
        .into_iter()
        .find_map(|candidate| descriptor.extension_field_type(&candidate))
}

pub(crate) fn qualify_type_name(type_name: &str, container: &str) -> String {
    let container = container.trim_matches('.');
    if container.is_empty() || type_name.contains('.') {
        type_name.to_owned()
    } else {
        format!("{container}.{type_name}")
    }
}

pub(crate) fn optional_type(parameter: Type) -> Type {
    Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![parameter],
    }
}

pub(crate) fn optional_parameter(value: &Type) -> Option<&Type> {
    match value {
        Type::Abstract { name, parameters } if name == "optional_type" => parameters.first(),
        _ => None,
    }
}

pub(crate) fn network_ip_type() -> Type {
    // CEL's network extension exposes IP addresses as an opaque abstract type
    // named `net.IP`; keeping this out of dyn makes checked metadata useful
    // without committing to a protobuf descriptor-backed representation.
    Type::Abstract {
        name: "net.IP".to_owned(),
        parameters: Vec::new(),
    }
}

pub(crate) fn network_cidr_type() -> Type {
    // CEL's network extension exposes CIDR ranges as an opaque abstract type
    // named `net.CIDR`; the native value carries the parsed network data.
    Type::Abstract {
        name: "net.CIDR".to_owned(),
        parameters: Vec::new(),
    }
}

pub(crate) fn is_network_ip_type(value: &Type) -> bool {
    matches!(value, Type::Abstract { name, parameters } if name == "net.IP" && parameters.is_empty())
}

pub(crate) fn is_network_cidr_type(value: &Type) -> bool {
    matches!(value, Type::Abstract { name, parameters } if name == "net.CIDR" && parameters.is_empty())
}

pub(crate) fn finalize_inferred_type(value: Type) -> Type {
    match value {
        Type::List(element) => Type::List(Box::new(finalize_inferred_type(*element))),
        Type::Map(key, value) => Type::Map(
            Box::new(finalize_inferred_type(*key)),
            Box::new(finalize_inferred_type(*value)),
        ),
        Type::Type(inner) => Type::Type(Box::new(finalize_inferred_type(*inner))),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(finalize_inferred_type(*inner))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name,
            parameters: parameters.into_iter().map(finalize_inferred_type).collect(),
        },
        Type::TypeParam(_) => Type::Dyn,
        other => other,
    }
}

pub(crate) fn numeric_domain(value: &Type) -> Option<&'static str> {
    match wrapper_inner_type(value).unwrap_or(value) {
        Type::Int => Some("int"),
        Type::Uint => Some("uint"),
        Type::Double => Some("double"),
        _ => None,
    }
}

pub(crate) fn infer_unboxed_numeric_binary_type(left: &Type, right: &Type) -> Option<Type> {
    // Arithmetic operators auto-unbox protobuf wrappers, so wrapper<int> + int
    // checks as int even though aggregate unification preserves wrapper<int>.
    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    (left == right && matches!(left, Type::Int | Type::Uint | Type::Double)).then(|| left.clone())
}

pub(crate) fn wrapper_inner_type(value: &Type) -> Option<&Type> {
    match value {
        Type::Wrapper(inner) => Some(inner),
        _ => None,
    }
}
