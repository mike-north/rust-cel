//! Post-parse expansion for CEL receiver macros.
//!
//! The recursive-descent parser intentionally preserves source syntax. This
//! pass lowers standard comprehension-style receiver macros into the canonical
//! `Expr::Comprehension` form used by checked protobuf ASTs and inbound
//! conformance-service requests.

use crate::ast::{BinaryOp, Expr, UnaryOp};
use crate::Value;

/// Expands standard receiver macros throughout an expression tree.
pub(crate) fn expand_receiver_macros(expr: Expr) -> Expr {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => expr,
        Expr::List(elements) => {
            Expr::List(elements.into_iter().map(expand_receiver_macros).collect())
        }
        Expr::OptionalListElement(element) => {
            Expr::OptionalListElement(Box::new(expand_receiver_macros(*element)))
        }
        Expr::Map(entries) => Expr::Map(
            entries
                .into_iter()
                .map(|(key, value)| (expand_receiver_macros(key), expand_receiver_macros(value)))
                .collect(),
        ),
        Expr::OptionalMapEntryKey(key) => {
            Expr::OptionalMapEntryKey(Box::new(expand_receiver_macros(*key)))
        }
        Expr::Message { type_name, fields } => Expr::Message {
            type_name,
            fields: fields
                .into_iter()
                .map(|(field, value)| (field, expand_receiver_macros(value)))
                .collect(),
        },
        Expr::OptionalMessageField(value) => {
            Expr::OptionalMessageField(Box::new(expand_receiver_macros(*value)))
        }
        Expr::Unary { op, expr } => Expr::Unary {
            op,
            expr: Box::new(expand_receiver_macros(*expr)),
        },
        Expr::Binary { op, left, right } => Expr::Binary {
            op,
            left: Box::new(expand_receiver_macros(*left)),
            right: Box::new(expand_receiver_macros(*right)),
        },
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => Expr::Conditional {
            condition: Box::new(expand_receiver_macros(*condition)),
            then_expr: Box::new(expand_receiver_macros(*then_expr)),
            else_expr: Box::new(expand_receiver_macros(*else_expr)),
        },
        Expr::Index { target, index } => Expr::Index {
            target: Box::new(expand_receiver_macros(*target)),
            index: Box::new(expand_receiver_macros(*index)),
        },
        Expr::OptionalIndexSelector(index) => {
            Expr::OptionalIndexSelector(Box::new(expand_receiver_macros(*index)))
        }
        Expr::Select { target, field } => Expr::Select {
            target: Box::new(expand_receiver_macros(*target)),
            field,
        },
        Expr::OptionalSelect { target, field } => Expr::OptionalSelect {
            target: Box::new(expand_receiver_macros(*target)),
            field,
        },
        Expr::Call { name, args } => Expr::Call {
            name,
            args: args.into_iter().map(expand_receiver_macros).collect(),
        },
        Expr::ReceiverCall { target, name, args } => {
            let target = expand_receiver_macros(*target);
            let args = args
                .into_iter()
                .map(expand_receiver_macros)
                .collect::<Vec<_>>();
            receiver_macro_comprehension_expr(&target, &name, &args).unwrap_or(Expr::ReceiverCall {
                target: Box::new(target),
                name,
                args,
            })
        }
        Expr::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => Expr::Comprehension {
            iter_var,
            iter_var2,
            iter_range: Box::new(expand_receiver_macros(*iter_range)),
            accu_var,
            accu_init: Box::new(expand_receiver_macros(*accu_init)),
            loop_condition: Box::new(expand_receiver_macros(*loop_condition)),
            loop_step: Box::new(expand_receiver_macros(*loop_step)),
            result: Box::new(expand_receiver_macros(*result)),
        },
    }
}

fn receiver_macro_comprehension_expr(target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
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
    let accu_ident = || Expr::Ident(accu_var.clone());
    let (accu_init, loop_condition, loop_step, result) = match name {
        "exists" => (
            Expr::Literal(Value::Bool(false)),
            Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(accu_ident()),
            },
            Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(accu_ident()),
                right: Box::new(predicate.clone()),
            },
            accu_ident(),
        ),
        "all" => (
            Expr::Literal(Value::Bool(true)),
            accu_ident(),
            Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(accu_ident()),
                right: Box::new(predicate.clone()),
            },
            accu_ident(),
        ),
        "exists_one" | "existsOne" => (
            Expr::Literal(Value::Int(0)),
            Expr::Literal(Value::Bool(true)),
            Expr::Conditional {
                condition: Box::new(predicate.clone()),
                then_expr: Box::new(Expr::Binary {
                    op: BinaryOp::Add,
                    left: Box::new(accu_ident()),
                    right: Box::new(Expr::Literal(Value::Int(1))),
                }),
                else_expr: Box::new(accu_ident()),
            },
            Expr::Binary {
                op: BinaryOp::Eq,
                left: Box::new(accu_ident()),
                right: Box::new(Expr::Literal(Value::Int(1))),
            },
        ),
        _ => return None,
    };

    Some(Expr::Comprehension {
        iter_var: iter_var.to_owned(),
        iter_var2,
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(accu_init),
        loop_condition: Box::new(loop_condition),
        loop_step: Box::new(loop_step),
        result: Box::new(result),
    })
}

fn list_macro_comprehension_expr(target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
    let (iter_var, iter_var2, predicate, value) = match (name, args) {
        ("filter", [iter_var, predicate]) => (
            macro_variable_name(iter_var)?,
            None,
            Some(predicate),
            Expr::Ident(macro_variable_name(iter_var)?.to_owned()),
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
    let accu_ident = || Expr::Ident(accu_var.clone());
    let append_step = Expr::Binary {
        op: BinaryOp::Add,
        left: Box::new(accu_ident()),
        right: Box::new(Expr::List(vec![value])),
    };
    let loop_step = if let Some(predicate) = predicate {
        Expr::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(append_step),
            else_expr: Box::new(accu_ident()),
        }
    } else {
        append_step
    };

    Expr::Comprehension {
        iter_var: iter_var.to_owned(),
        iter_var2,
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(Expr::List(Vec::new())),
        loop_condition: Box::new(Expr::Literal(Value::Bool(true))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    }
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
    let accu_ident = || Expr::Ident(accu_var.clone());
    let insert_step = Expr::Call {
        name: "cel.@mapInsert".to_owned(),
        args: vec![
            accu_ident(),
            Expr::Ident(key_var.to_owned()),
            transform.clone(),
        ],
    };
    let loop_step = if let Some(predicate) = predicate {
        Expr::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(insert_step),
            else_expr: Box::new(accu_ident()),
        }
    } else {
        insert_step
    };

    Some(Expr::Comprehension {
        iter_var: key_var.to_owned(),
        iter_var2: Some(value_var.to_owned()),
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(Expr::Map(Vec::new())),
        loop_condition: Box::new(Expr::Literal(Value::Bool(true))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    })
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
    let accu_ident = || Expr::Ident(accu_var.clone());
    let insert_step = Expr::Call {
        name: "cel.@mapInsert".to_owned(),
        args: vec![accu_ident(), transform.clone()],
    };
    let loop_step = if let Some(predicate) = predicate {
        Expr::Conditional {
            condition: Box::new(predicate.clone()),
            then_expr: Box::new(insert_step),
            else_expr: Box::new(accu_ident()),
        }
    } else {
        insert_step
    };

    // `transformMapEntry` differs from `transformMap`: each transform
    // produces a map whose entries are merged into the accumulator.
    Some(Expr::Comprehension {
        iter_var: key_var.to_owned(),
        iter_var2: Some(value_var.to_owned()),
        iter_range: Box::new(target.clone()),
        accu_var: accu_var.clone(),
        accu_init: Box::new(Expr::Map(Vec::new())),
        loop_condition: Box::new(Expr::Literal(Value::Bool(true))),
        loop_step: Box::new(loop_step),
        result: Box::new(accu_ident()),
    })
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name) => Some(name),
        _ => None,
    }
}
