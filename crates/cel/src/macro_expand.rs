//! Post-parse expansion for CEL receiver macros.
//!
//! The recursive-descent parser intentionally preserves source syntax. This
//! pass lowers standard comprehension-style receiver macros into the canonical
//! [`ExprKind::Comprehension`] form used by checked protobuf ASTs and inbound
//! conformance-service requests.
//!
//! # Node identity and spans
//!
//! Every node synthesized by expansion receives a **fresh unique id**, allocated
//! by a counter seeded just past the largest parser-assigned id so synthesized
//! ids never collide with source ids. Allocation is deterministic for identical
//! input. Each synthesized node **inherits the span of the originating macro
//! call**, matching cel-go behavior, so diagnostics on expanded nodes point at
//! the macro in source.

use crate::ast::{BinaryOp, Expr, ExprKind, NodeId, Span, UnaryOp};
use crate::Value;

/// Expands standard receiver macros throughout an expression tree.
pub(crate) fn expand_receiver_macros(expr: Expr) -> Expr {
    let mut expr = expr;
    // Seed the synthesized-id counter just past the largest existing id so
    // expansion never reuses a parser-assigned id.
    let mut next_id = max_node_id(&expr) + 1;
    expand_receiver_macros_in_place(&mut expr, &mut next_id);
    expr
}

/// Returns the largest [`NodeId`] in the tree (as a raw `u64`), or `0` if every
/// node is synthetic.
fn max_node_id(expr: &Expr) -> u64 {
    let mut max = expr.id.get();
    visit_children(expr, &mut |child| {
        let child_max = max_node_id(child);
        if child_max > max {
            max = child_max;
        }
    });
    max
}

/// Invokes `f` on each direct [`Expr`] child of `expr`.
fn visit_children(expr: &Expr, f: &mut impl FnMut(&Expr)) {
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
    }
}

/// Recursively expands receiver macros in place, avoiding moves out of `Expr`
/// (which are disallowed because `Expr: Drop`).
fn expand_receiver_macros_in_place(expr: &mut Expr, next_id: &mut u64) {
    match &mut expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::List(elements) => {
            for e in elements.iter_mut() {
                expand_receiver_macros_in_place(e, next_id);
            }
        }
        ExprKind::OptionalListElement(element) => {
            expand_receiver_macros_in_place(element, next_id);
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries.iter_mut() {
                expand_receiver_macros_in_place(key, next_id);
                expand_receiver_macros_in_place(value, next_id);
            }
        }
        ExprKind::OptionalMapEntryKey(key) => {
            expand_receiver_macros_in_place(key, next_id);
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields.iter_mut() {
                expand_receiver_macros_in_place(value, next_id);
            }
        }
        ExprKind::OptionalMessageField(value) => {
            expand_receiver_macros_in_place(value, next_id);
        }
        ExprKind::Unary { expr: child, .. } => {
            expand_receiver_macros_in_place(child, next_id);
        }
        ExprKind::Binary { left, right, .. } => {
            expand_receiver_macros_in_place(left, next_id);
            expand_receiver_macros_in_place(right, next_id);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            expand_receiver_macros_in_place(condition, next_id);
            expand_receiver_macros_in_place(then_expr, next_id);
            expand_receiver_macros_in_place(else_expr, next_id);
        }
        ExprKind::Index { target, index } => {
            expand_receiver_macros_in_place(target, next_id);
            expand_receiver_macros_in_place(index, next_id);
        }
        ExprKind::OptionalIndexSelector(index) => {
            expand_receiver_macros_in_place(index, next_id);
        }
        ExprKind::Select { target, .. } => {
            expand_receiver_macros_in_place(target, next_id);
        }
        ExprKind::OptionalSelect { target, .. } => {
            expand_receiver_macros_in_place(target, next_id);
        }
        ExprKind::Call { args, .. } => {
            for a in args.iter_mut() {
                expand_receiver_macros_in_place(a, next_id);
            }
        }
        ExprKind::ReceiverCall { target, name, args } => {
            // First recursively expand children.
            expand_receiver_macros_in_place(target, next_id);
            for a in args.iter_mut() {
                expand_receiver_macros_in_place(a, next_id);
            }
            // Then try to lower to a comprehension. The helper reads target/name/args
            // by reference and clones what it needs. The whole receiver-call's span
            // is inherited by every synthesized node so diagnostics point at the
            // macro in source.
            let macro_span = expr.span;
            let mut builder = MacroBuilder::new(next_id, macro_span);
            if let Some(comprehension) = builder.receiver_macro(target, name, args) {
                // Replacing *expr drops the old ReceiverCall via our iterative Drop.
                *expr = comprehension;
            }
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            expand_receiver_macros_in_place(iter_range, next_id);
            expand_receiver_macros_in_place(accu_init, next_id);
            expand_receiver_macros_in_place(loop_condition, next_id);
            expand_receiver_macros_in_place(loop_step, next_id);
            expand_receiver_macros_in_place(result, next_id);
        }
    }
}

/// Builds synthesized comprehension nodes for one macro expansion, allocating
/// fresh ids from a shared counter and stamping the originating macro call's
/// span on every node.
struct MacroBuilder<'a> {
    next_id: &'a mut u64,
    span: Span,
}

impl<'a> MacroBuilder<'a> {
    /// Begins a macro expansion borrowing the shared id counter.
    fn new(next_id: &'a mut u64, span: Span) -> Self {
        Self { next_id, span }
    }

    /// Allocates one fresh id.
    fn alloc_id(&mut self) -> NodeId {
        let id = NodeId(*self.next_id);
        *self.next_id += 1;
        id
    }

    /// Wraps a synthesized [`ExprKind`] with a fresh id and the macro span.
    fn node(&mut self, kind: ExprKind) -> Expr {
        let id = self.alloc_id();
        Expr::new(id, self.span, kind)
    }

    /// Clones a borrowed source subtree and re-stamps every node with a fresh
    /// id while preserving each node's original span. Used for expression
    /// fragments lifted out of the macro arguments (predicates, transforms,
    /// iteration ranges) so the comprehension does not duplicate source ids.
    fn renumber_ref(&mut self, expr: &Expr) -> Expr {
        let mut cloned = expr.clone();
        renumber_in_place(&mut cloned, self.next_id);
        cloned
    }

    fn ident(&mut self, name: &str) -> Expr {
        self.node(ExprKind::Ident(name.to_owned()))
    }

    fn receiver_macro(&mut self, target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
        match name {
            "exists" | "all" | "exists_one" | "existsOne" => {
                self.quantifier_comprehension(target, name, args)
            }
            "filter" | "map" | "transformList" => self.list_macro(target, name, args),
            "transformMap" => self.map_macro(target, args),
            "transformMapEntry" => self.map_entry_macro(target, args),
            _ => None,
        }
    }

    fn quantifier_comprehension(
        &mut self,
        target: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Option<Expr> {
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
        let (accu_init, loop_condition, loop_step, result) = match name {
            "exists" => {
                let init = self.node(ExprKind::Literal(Value::Bool(false)));
                let accu = self.ident(&accu_var);
                let condition = self.node(ExprKind::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(accu),
                });
                let left = self.ident(&accu_var);
                let right = self.renumber_ref(predicate);
                let step = self.node(ExprKind::Binary {
                    op: BinaryOp::Or,
                    left: Box::new(left),
                    right: Box::new(right),
                });
                let result = self.ident(&accu_var);
                (init, condition, step, result)
            }
            "all" => {
                let init = self.node(ExprKind::Literal(Value::Bool(true)));
                let condition = self.ident(&accu_var);
                let left = self.ident(&accu_var);
                let right = self.renumber_ref(predicate);
                let step = self.node(ExprKind::Binary {
                    op: BinaryOp::And,
                    left: Box::new(left),
                    right: Box::new(right),
                });
                let result = self.ident(&accu_var);
                (init, condition, step, result)
            }
            "exists_one" | "existsOne" => {
                let init = self.node(ExprKind::Literal(Value::Int(0)));
                let condition = self.node(ExprKind::Literal(Value::Bool(true)));
                let cond_pred = self.renumber_ref(predicate);
                let then_left = self.ident(&accu_var);
                let then_right = self.node(ExprKind::Literal(Value::Int(1)));
                let then_expr = self.node(ExprKind::Binary {
                    op: BinaryOp::Add,
                    left: Box::new(then_left),
                    right: Box::new(then_right),
                });
                let else_expr = self.ident(&accu_var);
                let step = self.node(ExprKind::Conditional {
                    condition: Box::new(cond_pred),
                    then_expr: Box::new(then_expr),
                    else_expr: Box::new(else_expr),
                });
                let result_left = self.ident(&accu_var);
                let result_right = self.node(ExprKind::Literal(Value::Int(1)));
                let result = self.node(ExprKind::Binary {
                    op: BinaryOp::Eq,
                    left: Box::new(result_left),
                    right: Box::new(result_right),
                });
                (init, condition, step, result)
            }
            _ => return None,
        };

        let iter_range = self.renumber_ref(target);
        Some(self.node(ExprKind::Comprehension {
            iter_var: iter_var.to_owned(),
            iter_var2,
            iter_range: Box::new(iter_range),
            accu_var,
            accu_init: Box::new(accu_init),
            loop_condition: Box::new(loop_condition),
            loop_step: Box::new(loop_step),
            result: Box::new(result),
        }))
    }

    fn list_macro(&mut self, target: &Expr, name: &str, args: &[Expr]) -> Option<Expr> {
        // `value_source: None` means the per-element value is the iteration
        // variable itself (`filter`); `Some(expr)` means it is a transform
        // expression lifted from the macro arguments.
        let (iter_var, iter_var2, predicate, value_source): (
            &str,
            Option<String>,
            Option<&Expr>,
            Option<&Expr>,
        ) = match (name, args) {
            ("filter", [iter_var, predicate]) => {
                (macro_variable_name(iter_var)?, None, Some(predicate), None)
            }
            ("map", [iter_var, transform]) => {
                (macro_variable_name(iter_var)?, None, None, Some(transform))
            }
            ("map", [iter_var, predicate, transform]) => (
                macro_variable_name(iter_var)?,
                None,
                Some(predicate),
                Some(transform),
            ),
            ("transformList", [key_var, value_var, transform]) => (
                macro_variable_name(key_var)?,
                Some(macro_variable_name(value_var)?.to_owned()),
                None,
                Some(transform),
            ),
            ("transformList", [key_var, value_var, predicate, transform]) => (
                macro_variable_name(key_var)?,
                Some(macro_variable_name(value_var)?.to_owned()),
                Some(predicate),
                Some(transform),
            ),
            _ => return None,
        };

        let value = match value_source {
            None => self.ident(iter_var),
            Some(transform) => self.renumber_ref(transform),
        };
        Some(self.list_accumulator(target, iter_var, iter_var2, predicate, value))
    }

    fn list_accumulator(
        &mut self,
        target: &Expr,
        iter_var: &str,
        iter_var2: Option<String>,
        predicate: Option<&Expr>,
        value: Expr,
    ) -> Expr {
        let accu_var = "__result__".to_owned();
        let append_left = self.ident(&accu_var);
        let append_list = self.node(ExprKind::List(vec![value]));
        let append_step = self.node(ExprKind::Binary {
            op: BinaryOp::Add,
            left: Box::new(append_left),
            right: Box::new(append_list),
        });
        let loop_step = if let Some(predicate) = predicate {
            let condition = self.renumber_ref(predicate);
            let else_expr = self.ident(&accu_var);
            self.node(ExprKind::Conditional {
                condition: Box::new(condition),
                then_expr: Box::new(append_step),
                else_expr: Box::new(else_expr),
            })
        } else {
            append_step
        };

        let iter_range = self.renumber_ref(target);
        let accu_init = self.node(ExprKind::List(Vec::new()));
        let loop_condition = self.node(ExprKind::Literal(Value::Bool(true)));
        let result = self.ident(&accu_var);
        self.node(ExprKind::Comprehension {
            iter_var: iter_var.to_owned(),
            iter_var2,
            iter_range: Box::new(iter_range),
            accu_var,
            accu_init: Box::new(accu_init),
            loop_condition: Box::new(loop_condition),
            loop_step: Box::new(loop_step),
            result: Box::new(result),
        })
    }

    fn map_macro(&mut self, target: &Expr, args: &[Expr]) -> Option<Expr> {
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
        let insert_accu = self.ident(&accu_var);
        let insert_key = self.ident(key_var);
        let insert_value = self.renumber_ref(transform);
        let insert_step = self.node(ExprKind::Call {
            name: "cel.@mapInsert".to_owned(),
            args: vec![insert_accu, insert_key, insert_value],
        });
        let loop_step = if let Some(predicate) = predicate {
            let condition = self.renumber_ref(predicate);
            let else_expr = self.ident(&accu_var);
            self.node(ExprKind::Conditional {
                condition: Box::new(condition),
                then_expr: Box::new(insert_step),
                else_expr: Box::new(else_expr),
            })
        } else {
            insert_step
        };

        let iter_range = self.renumber_ref(target);
        let accu_init = self.node(ExprKind::Map(Vec::new()));
        let loop_condition = self.node(ExprKind::Literal(Value::Bool(true)));
        let result = self.ident(&accu_var);
        Some(self.node(ExprKind::Comprehension {
            iter_var: key_var.to_owned(),
            iter_var2: Some(value_var.to_owned()),
            iter_range: Box::new(iter_range),
            accu_var,
            accu_init: Box::new(accu_init),
            loop_condition: Box::new(loop_condition),
            loop_step: Box::new(loop_step),
            result: Box::new(result),
        }))
    }

    fn map_entry_macro(&mut self, target: &Expr, args: &[Expr]) -> Option<Expr> {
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
        let insert_accu = self.ident(&accu_var);
        let insert_value = self.renumber_ref(transform);
        let insert_step = self.node(ExprKind::Call {
            name: "cel.@mapInsert".to_owned(),
            args: vec![insert_accu, insert_value],
        });
        let loop_step = if let Some(predicate) = predicate {
            let condition = self.renumber_ref(predicate);
            let else_expr = self.ident(&accu_var);
            self.node(ExprKind::Conditional {
                condition: Box::new(condition),
                then_expr: Box::new(insert_step),
                else_expr: Box::new(else_expr),
            })
        } else {
            insert_step
        };

        // `transformMapEntry` differs from `transformMap`: each transform
        // produces a map whose entries are merged into the accumulator.
        let iter_range = self.renumber_ref(target);
        let accu_init = self.node(ExprKind::Map(Vec::new()));
        let loop_condition = self.node(ExprKind::Literal(Value::Bool(true)));
        let result = self.ident(&accu_var);
        Some(self.node(ExprKind::Comprehension {
            iter_var: key_var.to_owned(),
            iter_var2: Some(value_var.to_owned()),
            iter_range: Box::new(iter_range),
            accu_var,
            accu_init: Box::new(accu_init),
            loop_condition: Box::new(loop_condition),
            loop_step: Box::new(loop_step),
            result: Box::new(result),
        }))
    }
}

/// Re-stamps `expr` and every descendant with a fresh id drawn from `next_id`,
/// in deterministic pre-order. Each node's span is preserved. Used to lift a
/// cloned source subtree into a synthesized comprehension without duplicating
/// source ids.
fn renumber_in_place(expr: &mut Expr, next_id: &mut u64) {
    expr.id = NodeId(*next_id);
    *next_id += 1;
    match &mut expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child)
        | ExprKind::Unary { expr: child, .. }
        | ExprKind::Select { target: child, .. }
        | ExprKind::OptionalSelect { target: child, .. } => renumber_in_place(child, next_id),
        ExprKind::List(values) => {
            for v in values.iter_mut() {
                renumber_in_place(v, next_id);
            }
        }
        ExprKind::Map(entries) => {
            for (k, v) in entries.iter_mut() {
                renumber_in_place(k, next_id);
                renumber_in_place(v, next_id);
            }
        }
        ExprKind::Message { fields, .. } => {
            for (_, v) in fields.iter_mut() {
                renumber_in_place(v, next_id);
            }
        }
        ExprKind::Binary { left, right, .. } => {
            renumber_in_place(left, next_id);
            renumber_in_place(right, next_id);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            renumber_in_place(condition, next_id);
            renumber_in_place(then_expr, next_id);
            renumber_in_place(else_expr, next_id);
        }
        ExprKind::Index { target, index } => {
            renumber_in_place(target, next_id);
            renumber_in_place(index, next_id);
        }
        ExprKind::Call { args, .. } => {
            for a in args.iter_mut() {
                renumber_in_place(a, next_id);
            }
        }
        ExprKind::ReceiverCall { target, args, .. } => {
            renumber_in_place(target, next_id);
            for a in args.iter_mut() {
                renumber_in_place(a, next_id);
            }
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            renumber_in_place(iter_range, next_id);
            renumber_in_place(accu_init, next_id);
            renumber_in_place(loop_condition, next_id);
            renumber_in_place(loop_step, next_id);
            renumber_in_place(result, next_id);
        }
    }
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name),
        _ => None,
    }
}
