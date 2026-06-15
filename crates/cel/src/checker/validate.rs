//! Whole-AST validation passes: message literal fields, declared function
//! calls, and static cross-type numeric comparisons.

use std::collections::BTreeMap;

use crate::ast::{BinaryOp, Expr, ExprKind};
use crate::decls::FunctionDecl;
use crate::descriptor::DescriptorProvider;
use crate::stdlib::LibrarySelection;
use crate::types::Type;
use crate::Result;

use super::infer::{
    add_comprehension_iteration_types, infer_type, numeric_domain, qualified_receiver_call_name,
    qualify_type_name,
};
use super::overloads::{
    arithmetic_operator_function_name, declared_function_has_matching_overload,
    no_matching_overload_error, validate_library_availability, validate_standard_function_overload,
};
use super::unify::unify_type;

pub(crate) fn validate_message_literal_fields(
    expr: &Expr,
    container: &str,
    descriptor: &dyn DescriptorProvider,
) -> Result<()> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Ok(()),
        ExprKind::List(values) => validate_message_literal_exprs(values, container, descriptor),
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => {
            validate_message_literal_fields(value, container, descriptor)
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_message_literal_fields(key, container, descriptor)?;
                validate_message_literal_fields(value, container, descriptor)?;
            }
            Ok(())
        }
        ExprKind::Message { type_name, fields } => {
            let qualified_type_name = qualify_type_name(type_name, container);
            for (field, value) in fields {
                if message_literal_type_has_known_fields(&qualified_type_name, descriptor)
                    && known_message_field_type(&qualified_type_name, field, descriptor).is_none()
                {
                    return Err(crate::ErrorSet::check(format!("no_such_field: {field}")));
                }
                validate_message_literal_fields(value, container, descriptor)?;
            }
            Ok(())
        }
        ExprKind::Unary { expr, .. } => {
            validate_message_literal_fields(expr, container, descriptor)
        }
        ExprKind::Binary { left, right, .. } => {
            validate_message_literal_fields(left, container, descriptor)?;
            validate_message_literal_fields(right, container, descriptor)
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_message_literal_fields(condition, container, descriptor)?;
            validate_message_literal_fields(then_expr, container, descriptor)?;
            validate_message_literal_fields(else_expr, container, descriptor)
        }
        ExprKind::Index { target, index } => {
            validate_message_literal_fields(target, container, descriptor)?;
            validate_message_literal_fields(index, container, descriptor)
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            validate_message_literal_fields(target, container, descriptor)
        }
        ExprKind::Call { args, .. } => validate_message_literal_exprs(args, container, descriptor),
        ExprKind::ReceiverCall { target, args, .. } => {
            validate_message_literal_fields(target, container, descriptor)?;
            validate_message_literal_exprs(args, container, descriptor)
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            validate_message_literal_fields(iter_range, container, descriptor)?;
            validate_message_literal_fields(accu_init, container, descriptor)?;
            validate_message_literal_fields(loop_condition, container, descriptor)?;
            validate_message_literal_fields(loop_step, container, descriptor)?;
            validate_message_literal_fields(result, container, descriptor)
        }
    }
}

fn validate_message_literal_exprs(
    exprs: &[Expr],
    container: &str,
    descriptor: &dyn DescriptorProvider,
) -> Result<()> {
    for expr in exprs {
        validate_message_literal_fields(expr, container, descriptor)?;
    }
    Ok(())
}

fn message_literal_type_has_known_fields(
    type_name: &str,
    descriptor: &dyn DescriptorProvider,
) -> bool {
    descriptor.has_message_type(type_name)
}

fn known_message_field_type(
    type_name: &str,
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<Type> {
    descriptor.field_type(type_name, field)
}

pub(crate) fn validate_declared_function_calls(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
    library: &LibrarySelection,
) -> Result<()> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Ok(()),
        ExprKind::List(values) => validate_declared_function_exprs(
            values, container, variables, functions, descriptor, library,
        ),
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => validate_declared_function_calls(
            value, container, variables, functions, descriptor, library,
        ),
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_declared_function_calls(
                    key, container, variables, functions, descriptor, library,
                )?;
                validate_declared_function_calls(
                    value, container, variables, functions, descriptor, library,
                )?;
            }
            Ok(())
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields {
                validate_declared_function_calls(
                    value, container, variables, functions, descriptor, library,
                )?;
            }
            Ok(())
        }
        ExprKind::Unary { op, expr } => {
            validate_declared_function_calls(
                expr, container, variables, functions, descriptor, library,
            )?;
            if let Some(function) = logical_unary_operator_function_name(*op)
                .or_else(|| arithmetic_unary_operator_function_name(*op))
            {
                let actual_types = [infer_type(
                    expr, container, variables, functions, descriptor,
                )];
                validate_function_overload(function, &actual_types, functions, false, library)?;
            }
            Ok(())
        }
        ExprKind::Binary { op, left, right } => {
            validate_declared_function_calls(
                left, container, variables, functions, descriptor, library,
            )?;
            validate_declared_function_calls(
                right, container, variables, functions, descriptor, library,
            )?;
            if let Some(function) = arithmetic_operator_function_name(*op)
                .or_else(|| {
                    // Relation overload metadata already uses CEL checked.proto
                    // function names; validating those operators here keeps the
                    // checker from emitting references for statically impossible
                    // calls.
                    relation_function_name(*op)
                })
                .or_else(|| logical_binary_operator_function_name(*op))
                .or_else(|| equality_function_name(*op))
                .or_else(|| membership_function_name(*op))
            {
                let actual_types = [
                    infer_type(left, container, variables, functions, descriptor),
                    infer_type(right, container, variables, functions, descriptor),
                ];
                validate_function_overload(function, &actual_types, functions, false, library)?;
            }
            Ok(())
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_declared_function_exprs(
                [condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
                container,
                variables,
                functions,
                descriptor,
                library,
            )?;
            // Ternary condition must be bool (or gradual). Then/else types are
            // unified by infer_type and are not constrained here.
            let condition_type = infer_type(condition, container, variables, functions, descriptor);
            let then_type = infer_type(then_expr, container, variables, functions, descriptor);
            let else_type = infer_type(else_expr, container, variables, functions, descriptor);
            validate_function_overload(
                "_?_:_",
                &[condition_type, then_type, else_type],
                functions,
                false,
                library,
            )
        }
        ExprKind::Index { target, index } => {
            validate_declared_function_exprs(
                [target.as_ref(), index.as_ref()],
                container,
                variables,
                functions,
                descriptor,
                library,
            )?;
            let actual_types = [
                infer_type(target, container, variables, functions, descriptor),
                infer_type(index, container, variables, functions, descriptor),
            ];
            validate_function_overload("_[_]", &actual_types, functions, false, library)
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            validate_declared_function_calls(
                target, container, variables, functions, descriptor, library,
            )
        }
        ExprKind::Call { name, args } => {
            validate_declared_function_exprs(
                args, container, variables, functions, descriptor, library,
            )?;
            let actual_types = args
                .iter()
                .map(|arg| infer_type(arg, container, variables, functions, descriptor))
                .collect::<Vec<_>>();
            validate_function_overload(name, &actual_types, functions, false, library)
        }
        ExprKind::ReceiverCall { target, name, args } => {
            validate_declared_function_calls(
                target, container, variables, functions, descriptor, library,
            )?;
            validate_declared_function_exprs(
                args, container, variables, functions, descriptor, library,
            )?;
            let mut actual_types = Vec::with_capacity(args.len() + 1);
            actual_types.push(infer_type(
                target, container, variables, functions, descriptor,
            ));
            actual_types.extend(
                args.iter()
                    .map(|arg| infer_type(arg, container, variables, functions, descriptor)),
            );
            // Qualified calls like `math.bitAnd(x, y)` are syntactically
            // receiver calls but semantically global calls under a dotted
            // name. Validate them against the global-overload tables using
            // the joined name and the argument list without the synthetic
            // module receiver.
            if let Some(qualified) = qualified_receiver_call_name(target, name) {
                let arg_types: Vec<Type> = actual_types[1..].to_vec();
                validate_function_overload(&qualified, &arg_types, functions, false, library)?;
            }
            validate_function_overload(name, &actual_types, functions, true, library)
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
            validate_declared_function_exprs(
                [iter_range.as_ref(), accu_init.as_ref()],
                container,
                variables,
                functions,
                descriptor,
                library,
            )?;

            let range_type = infer_type(iter_range, container, variables, functions, descriptor);
            let accu_init_type = infer_type(accu_init, container, variables, functions, descriptor);
            let mut loop_variables = variables.clone();
            add_comprehension_iteration_types(
                iter_var,
                iter_var2.as_deref(),
                &range_type,
                &mut loop_variables,
            );
            loop_variables.insert(accu_var.to_owned(), accu_init_type.clone());

            validate_declared_function_exprs(
                [loop_condition.as_ref(), loop_step.as_ref()],
                container,
                &loop_variables,
                functions,
                descriptor,
                library,
            )?;

            let accu_type = unify_type(
                accu_init_type,
                infer_type(loop_step, container, &loop_variables, functions, descriptor),
            );
            let mut result_variables = variables.clone();
            result_variables.insert(accu_var.to_owned(), accu_type);
            validate_declared_function_calls(
                result,
                container,
                &result_variables,
                functions,
                descriptor,
                library,
            )
        }
    }
}

fn validate_declared_function_exprs<'a>(
    exprs: impl IntoIterator<Item = &'a Expr>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
    library: &LibrarySelection,
) -> Result<()> {
    for expr in exprs {
        validate_declared_function_calls(
            expr, container, variables, functions, descriptor, library,
        )?;
    }
    Ok(())
}

fn validate_function_overload(
    name: &str,
    actual_types: &[Type],
    functions: &BTreeMap<String, FunctionDecl>,
    receiver: bool,
    library: &LibrarySelection,
) -> Result<()> {
    if let Some(decl) = functions.get(name) {
        if declared_function_has_matching_overload(decl, actual_types, receiver) {
            return Ok(());
        }
        return Err(no_matching_overload_error(name, actual_types));
    }
    // Enforce the environment's library selection before standard-overload type
    // checking so a disabled function reports an availability error rather than a
    // type-mismatch error. The unrestricted default short-circuits cheaply.
    if !library.is_unrestricted() {
        validate_library_availability(name, actual_types, receiver, library)?;
    }
    validate_standard_function_overload(name, actual_types, receiver)
}

pub(crate) fn validate_static_cross_type_numeric_comparisons(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Result<()> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Ok(()),
        ExprKind::List(values) => validate_static_cross_type_numeric_exprs(
            values, container, variables, functions, descriptor,
        ),
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => validate_static_cross_type_numeric_comparisons(
            value, container, variables, functions, descriptor,
        ),
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_static_cross_type_numeric_comparisons(
                    key, container, variables, functions, descriptor,
                )?;
                validate_static_cross_type_numeric_comparisons(
                    value, container, variables, functions, descriptor,
                )?;
            }
            Ok(())
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields {
                validate_static_cross_type_numeric_comparisons(
                    value, container, variables, functions, descriptor,
                )?;
            }
            Ok(())
        }
        ExprKind::Unary { expr, .. } => validate_static_cross_type_numeric_comparisons(
            expr, container, variables, functions, descriptor,
        ),
        ExprKind::Binary { op, left, right } => {
            validate_static_cross_type_numeric_comparisons(
                left, container, variables, functions, descriptor,
            )?;
            validate_static_cross_type_numeric_comparisons(
                right, container, variables, functions, descriptor,
            )?;
            if let Some(function) = relation_function_name(*op) {
                let left_type = infer_type(left, container, variables, functions, descriptor);
                let right_type = infer_type(right, container, variables, functions, descriptor);
                if let (Some(left_domain), Some(right_domain)) =
                    (numeric_domain(&left_type), numeric_domain(&right_type))
                {
                    if left_domain != right_domain {
                        return Err(crate::ErrorSet::check(format!(
                            "found no matching overload for '{function}' applied to '({left_domain}, {right_domain})'"
                        )));
                    }
                }
            }
            Ok(())
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => validate_static_cross_type_numeric_exprs(
            [condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
            container,
            variables,
            functions,
            descriptor,
        ),
        ExprKind::Index { target, index } => validate_static_cross_type_numeric_exprs(
            [target.as_ref(), index.as_ref()],
            container,
            variables,
            functions,
            descriptor,
        ),
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            validate_static_cross_type_numeric_comparisons(
                target, container, variables, functions, descriptor,
            )
        }
        ExprKind::Call { args, .. } => validate_static_cross_type_numeric_exprs(
            args, container, variables, functions, descriptor,
        ),
        ExprKind::ReceiverCall { target, args, .. } => {
            validate_static_cross_type_numeric_comparisons(
                target, container, variables, functions, descriptor,
            )?;
            validate_static_cross_type_numeric_exprs(
                args, container, variables, functions, descriptor,
            )
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => validate_static_cross_type_numeric_exprs(
            [
                iter_range.as_ref(),
                accu_init.as_ref(),
                loop_condition.as_ref(),
                loop_step.as_ref(),
                result.as_ref(),
            ],
            container,
            variables,
            functions,
            descriptor,
        ),
    }
}

fn validate_static_cross_type_numeric_exprs<'a>(
    values: impl IntoIterator<Item = &'a Expr>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Result<()> {
    for value in values {
        validate_static_cross_type_numeric_comparisons(
            value, container, variables, functions, descriptor,
        )?;
    }
    Ok(())
}

pub(crate) fn relation_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Lt => Some("_<_"),
        BinaryOp::Le => Some("_<=_"),
        BinaryOp::Gt => Some("_>_"),
        BinaryOp::Ge => Some("_>=_"),
        _ => None,
    }
}

fn equality_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Eq => Some("_==_"),
        BinaryOp::Ne => Some("_!=_"),
        _ => None,
    }
}

fn membership_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::In => Some("@in"),
        _ => None,
    }
}

fn logical_binary_operator_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::And => Some("_&&_"),
        BinaryOp::Or => Some("_||_"),
        _ => None,
    }
}

fn logical_unary_operator_function_name(op: crate::ast::UnaryOp) -> Option<&'static str> {
    match op {
        crate::ast::UnaryOp::Not => Some("!_"),
        crate::ast::UnaryOp::Neg => None,
    }
}

fn arithmetic_unary_operator_function_name(op: crate::ast::UnaryOp) -> Option<&'static str> {
    match op {
        crate::ast::UnaryOp::Neg => Some("-_"),
        crate::ast::UnaryOp::Not => None,
    }
}
