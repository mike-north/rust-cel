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
    let mut expr = expr;
    expand_receiver_macros_in_place(&mut expr);
    expr
}

/// Recursively expands receiver macros in place, avoiding moves out of `Expr`
/// (which are disallowed because `Expr: Drop`).
fn expand_receiver_macros_in_place(expr: &mut Expr) {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => {}
        Expr::List(elements) => {
            for e in elements.iter_mut() {
                expand_receiver_macros_in_place(e);
            }
        }
        Expr::OptionalListElement(element) => {
            expand_receiver_macros_in_place(element);
        }
        Expr::Map(entries) => {
            for (key, value) in entries.iter_mut() {
                expand_receiver_macros_in_place(key);
                expand_receiver_macros_in_place(value);
            }
        }
        Expr::OptionalMapEntryKey(key) => {
            expand_receiver_macros_in_place(key);
        }
        Expr::Message { fields, .. } => {
            for (_, value) in fields.iter_mut() {
                expand_receiver_macros_in_place(value);
            }
        }
        Expr::OptionalMessageField(value) => {
            expand_receiver_macros_in_place(value);
        }
        Expr::Unary { expr: child, .. } => {
            expand_receiver_macros_in_place(child);
        }
        Expr::Binary { left, right, .. } => {
            expand_receiver_macros_in_place(left);
            expand_receiver_macros_in_place(right);
        }
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            expand_receiver_macros_in_place(condition);
            expand_receiver_macros_in_place(then_expr);
            expand_receiver_macros_in_place(else_expr);
        }
        Expr::Index { target, index } => {
            expand_receiver_macros_in_place(target);
            expand_receiver_macros_in_place(index);
        }
        Expr::OptionalIndexSelector(index) => {
            expand_receiver_macros_in_place(index);
        }
        Expr::Select { target, .. } => {
            expand_receiver_macros_in_place(target);
        }
        Expr::OptionalSelect { target, .. } => {
            expand_receiver_macros_in_place(target);
        }
        Expr::Call { args, .. } => {
            for a in args.iter_mut() {
                expand_receiver_macros_in_place(a);
            }
        }
        Expr::ReceiverCall { target, name, args } => {
            // First recursively expand children.
            expand_receiver_macros_in_place(target);
            for a in args.iter_mut() {
                expand_receiver_macros_in_place(a);
            }
            // Then try to lower to a comprehension. The helper reads target/name/args
            // by reference and clones what it needs.
            if let Some(comprehension) = receiver_macro_comprehension_expr(target, name, args) {
                // Replacing *expr drops the old ReceiverCall via our iterative Drop.
                *expr = comprehension;
            }
        }
        Expr::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            expand_receiver_macros_in_place(iter_range);
            expand_receiver_macros_in_place(accu_init);
            expand_receiver_macros_in_place(loop_condition);
            expand_receiver_macros_in_place(loop_step);
            expand_receiver_macros_in_place(result);
        }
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
