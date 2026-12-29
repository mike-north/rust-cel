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
use crate::macro_registry::{MacroExprFactory, MacroRegistry};
use crate::Value;

/// Expands the standard receiver macros throughout an expression tree, using an
/// empty custom-macro registry. Retained as a test entry point for the standard
/// macro lowering; production code calls [`expand_macros`] with the env's
/// registry.
#[cfg(test)]
pub(crate) fn expand_receiver_macros(expr: Expr) -> Expr {
    expand_macros(expr, &MacroRegistry::new())
}

/// Expands macros throughout an expression tree, consulting `registry` for
/// embedder-registered custom macros before falling back to the standard
/// comprehension macro set.
///
/// Custom macros take precedence over standard macros with the same name,
/// receiver/global style, and arity, matching cel-go's behavior where a
/// registered macro shadows a like-named standard one.
pub(crate) fn expand_macros(expr: Expr, registry: &MacroRegistry) -> Expr {
    let mut expr = expr;
    // Seed the synthesized-id counter just past the largest existing id so
    // expansion never reuses a parser-assigned id.
    let mut next_id = max_node_id(&expr) + 1;
    expand_macros_in_place(&mut expr, &mut next_id, registry);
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
pub(crate) fn visit_children(expr: &Expr, f: &mut impl FnMut(&Expr)) {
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

/// Recursively expands macros in place, avoiding moves out of `Expr`
/// (which are disallowed because `Expr: Drop`). Children are expanded first
/// (post-order) so a macro expander observes already-expanded arguments.
fn expand_macros_in_place(expr: &mut Expr, next_id: &mut u64, registry: &MacroRegistry) {
    match &mut expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::List(elements) => {
            for e in elements.iter_mut() {
                expand_macros_in_place(e, next_id, registry);
            }
        }
        ExprKind::OptionalListElement(element) => {
            expand_macros_in_place(element, next_id, registry);
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries.iter_mut() {
                expand_macros_in_place(key, next_id, registry);
                expand_macros_in_place(value, next_id, registry);
            }
        }
        ExprKind::OptionalMapEntryKey(key) => {
            expand_macros_in_place(key, next_id, registry);
        }
        ExprKind::Message { fields, .. } => {
            for (_, value) in fields.iter_mut() {
                expand_macros_in_place(value, next_id, registry);
            }
        }
        ExprKind::OptionalMessageField(value) => {
            expand_macros_in_place(value, next_id, registry);
        }
        ExprKind::Unary { expr: child, .. } => {
            expand_macros_in_place(child, next_id, registry);
        }
        ExprKind::Binary { left, right, .. } => {
            expand_macros_in_place(left, next_id, registry);
            expand_macros_in_place(right, next_id, registry);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            expand_macros_in_place(condition, next_id, registry);
            expand_macros_in_place(then_expr, next_id, registry);
            expand_macros_in_place(else_expr, next_id, registry);
        }
        ExprKind::Index { target, index } => {
            expand_macros_in_place(target, next_id, registry);
            expand_macros_in_place(index, next_id, registry);
        }
        ExprKind::OptionalIndexSelector(index) => {
            expand_macros_in_place(index, next_id, registry);
        }
        ExprKind::Select { target, .. } => {
            expand_macros_in_place(target, next_id, registry);
        }
        ExprKind::OptionalSelect { target, .. } => {
            expand_macros_in_place(target, next_id, registry);
        }
        ExprKind::Call { name, args } => {
            for a in args.iter_mut() {
                expand_macros_in_place(a, next_id, registry);
            }
            // Custom *global* macros are matched on the call name and arity. The
            // standard global macro `has` is intentionally not registry-driven:
            // it stays an `ExprKind::Call` and is handled by the checker and
            // evaluator, matching the existing pipeline.
            let macro_span = expr.span;
            if let Some(expanded) =
                registry.expand_global(name, args, &mut MacroExprFactory::new(next_id, macro_span))
            {
                *expr = expanded;
            }
        }
        ExprKind::ReceiverCall { target, name, args } => {
            // First recursively expand children.
            expand_macros_in_place(target, next_id, registry);
            for a in args.iter_mut() {
                expand_macros_in_place(a, next_id, registry);
            }
            let macro_span = expr.span;
            // Custom receiver macros take precedence over the standard set so an
            // embedder can shadow a like-named standard macro (cel-go behavior).
            if let Some(expanded) = registry.expand_receiver(
                target,
                name,
                args,
                &mut MacroExprFactory::new(next_id, macro_span),
            ) {
                *expr = expanded;
                return;
            }
            // Then try to lower to a standard comprehension. The helper reads
            // target/name/args by reference and clones what it needs. The whole
            // receiver-call's span is inherited by every synthesized node so
            // diagnostics point at the macro in source.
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
            expand_macros_in_place(iter_range, next_id, registry);
            expand_macros_in_place(accu_init, next_id, registry);
            expand_macros_in_place(loop_condition, next_id, registry);
            expand_macros_in_place(loop_step, next_id, registry);
            expand_macros_in_place(result, next_id, registry);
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
pub(crate) fn renumber_in_place(expr: &mut Expr, next_id: &mut u64) {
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

#[cfg(test)]
mod tests {
    //! Unit coverage for macro expansion.
    //!
    //! Tests verify that each receiver macro lowers to the expected
    //! Comprehension shape. Expected shapes are derived from the CEL spec
    //! macro semantics, NOT from current implementation output.
    //!
    //! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md#comprehensions>

    use super::*;
    use crate::ast::{BinaryOp, ExprKind, NodeId, Span, UnaryOp};
    use crate::Value;

    /// Build a minimal Ident node with no source identity (used as argument
    /// stubs when the macro expansion logic only reads the name).
    fn ident(name: &str) -> Expr {
        Expr::new(NodeId(1), Span::EMPTY, ExprKind::Ident(name.to_owned()))
    }

    /// Collect all NodeIds from the tree in pre-order.
    fn all_ids(expr: &Expr) -> Vec<u64> {
        let mut ids = vec![expr.id.get()];
        collect_ids(expr, &mut ids);
        ids
    }

    fn collect_ids(expr: &Expr, ids: &mut Vec<u64>) {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
            ExprKind::Unary { expr: child, .. }
            | ExprKind::Select { target: child, .. }
            | ExprKind::OptionalSelect { target: child, .. }
            | ExprKind::OptionalListElement(child)
            | ExprKind::OptionalMapEntryKey(child)
            | ExprKind::OptionalMessageField(child)
            | ExprKind::OptionalIndexSelector(child) => {
                ids.push(child.id.get());
                collect_ids(child, ids);
            }
            ExprKind::Binary { left, right, .. } => {
                ids.push(left.id.get());
                collect_ids(left, ids);
                ids.push(right.id.get());
                collect_ids(right, ids);
            }
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } => {
                ids.push(condition.id.get());
                collect_ids(condition, ids);
                ids.push(then_expr.id.get());
                collect_ids(then_expr, ids);
                ids.push(else_expr.id.get());
                collect_ids(else_expr, ids);
            }
            ExprKind::Index { target, index } => {
                ids.push(target.id.get());
                collect_ids(target, ids);
                ids.push(index.id.get());
                collect_ids(index, ids);
            }
            ExprKind::List(elems) => {
                for e in elems {
                    ids.push(e.id.get());
                    collect_ids(e, ids);
                }
            }
            ExprKind::Map(entries) => {
                for (k, v) in entries {
                    ids.push(k.id.get());
                    collect_ids(k, ids);
                    ids.push(v.id.get());
                    collect_ids(v, ids);
                }
            }
            ExprKind::Message { fields, .. } => {
                for (_, v) in fields {
                    ids.push(v.id.get());
                    collect_ids(v, ids);
                }
            }
            ExprKind::Call { args, .. } => {
                for a in args {
                    ids.push(a.id.get());
                    collect_ids(a, ids);
                }
            }
            ExprKind::ReceiverCall { target, args, .. } => {
                ids.push(target.id.get());
                collect_ids(target, ids);
                for a in args {
                    ids.push(a.id.get());
                    collect_ids(a, ids);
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
                for child in [iter_range, accu_init, loop_condition, loop_step, result] {
                    ids.push(child.id.get());
                    collect_ids(child, ids);
                }
            }
        }
    }

    fn ids_are_unique(expr: &Expr) -> bool {
        let ids = all_ids(expr);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.len() == ids.len()
    }

    // -----------------------------------------------------------------------
    // Helper: expand a ReceiverCall directly
    // -----------------------------------------------------------------------

    /// Build a ReceiverCall node with the given span and expand it.
    fn expand_receiver(target: Expr, name: &str, args: Vec<Expr>, span: Span) -> Expr {
        let node = Expr::new(
            NodeId(100),
            span,
            ExprKind::ReceiverCall {
                target: Box::new(target),
                name: name.to_owned(),
                args,
            },
        );
        expand_receiver_macros(node)
    }

    // -----------------------------------------------------------------------
    // exists macro
    // -----------------------------------------------------------------------

    #[test]
    fn exists_lowers_to_comprehension() {
        // `[1, 2, 3].exists(x, x > 0)` should become a Comprehension.
        let target = Expr::new(
            NodeId(1),
            Span::EMPTY,
            ExprKind::List(vec![Expr::new(
                NodeId(2),
                Span::EMPTY,
                ExprKind::Literal(Value::Int(1)),
            )]),
        );
        let iter_var = ident("x");
        let predicate = Expr::new(
            NodeId(3),
            Span::EMPTY,
            ExprKind::Binary {
                op: BinaryOp::Gt,
                left: Box::new(ident("x")),
                right: Box::new(Expr::new(
                    NodeId(4),
                    Span::EMPTY,
                    ExprKind::Literal(Value::Int(0)),
                )),
            },
        );
        let expanded = expand_receiver(target, "exists", vec![iter_var, predicate], Span::EMPTY);
        assert!(
            matches!(expanded.kind, ExprKind::Comprehension { .. }),
            "exists must expand to Comprehension"
        );
        let ExprKind::Comprehension {
            iter_var,
            iter_var2,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        assert_eq!(iter_var, "x");
        assert!(
            iter_var2.is_none(),
            "single-var exists must not set iter_var2"
        );
        assert_eq!(accu_var, "__result__");
        // accu_init = false
        assert_eq!(accu_init.kind, ExprKind::Literal(Value::Bool(false)));
        // loop_condition = !__result__
        assert!(matches!(
            loop_condition.kind,
            ExprKind::Unary {
                op: UnaryOp::Not,
                ..
            }
        ));
        // loop_step = __result__ || predicate
        assert!(matches!(
            loop_step.kind,
            ExprKind::Binary {
                op: BinaryOp::Or,
                ..
            }
        ));
        // result = __result__
        assert_eq!(result.kind, ExprKind::Ident("__result__".to_owned()));
    }

    // -----------------------------------------------------------------------
    // all macro
    // -----------------------------------------------------------------------

    #[test]
    fn all_lowers_to_comprehension() {
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded = expand_receiver(target, "all", vec![iter_var, predicate], Span::EMPTY);
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension {
            accu_init,
            loop_condition,
            loop_step,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        // accu_init = true
        assert_eq!(accu_init.kind, ExprKind::Literal(Value::Bool(true)));
        // loop_condition = __result__ (identity ident)
        assert_eq!(
            loop_condition.kind,
            ExprKind::Ident("__result__".to_owned())
        );
        // loop_step = __result__ && predicate
        assert!(matches!(
            loop_step.kind,
            ExprKind::Binary {
                op: BinaryOp::And,
                ..
            }
        ));
    }

    // -----------------------------------------------------------------------
    // exists_one macro
    // -----------------------------------------------------------------------

    #[test]
    fn exists_one_lowers_to_comprehension_counting_matches() {
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded =
            expand_receiver(target, "exists_one", vec![iter_var, predicate], Span::EMPTY);
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension {
            accu_init,
            loop_step,
            result,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        // accu_init = 0 (counting matches)
        assert_eq!(accu_init.kind, ExprKind::Literal(Value::Int(0)));
        // loop_step is a conditional (predicate ? accu+1 : accu)
        assert!(matches!(loop_step.kind, ExprKind::Conditional { .. }));
        // result = __result__ == 1
        assert!(matches!(
            result.kind,
            ExprKind::Binary {
                op: BinaryOp::Eq,
                ..
            }
        ));
    }

    #[test]
    fn existsone_alias_works() {
        // `existsOne` is an alias for `exists_one`.
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded = expand_receiver(target, "existsOne", vec![iter_var, predicate], Span::EMPTY);
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
    }

    // -----------------------------------------------------------------------
    // filter macro (2-arg: iter_var, predicate)
    // -----------------------------------------------------------------------

    #[test]
    fn filter_lowers_to_comprehension_with_conditional_append() {
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded = expand_receiver(target, "filter", vec![iter_var, predicate], Span::EMPTY);
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension {
            accu_init,
            loop_step,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        // accu_init = [] (empty list)
        assert!(matches!(accu_init.kind, ExprKind::List(ref v) if v.is_empty()));
        // loop_step is a conditional (predicate ? append : accu)
        assert!(matches!(loop_step.kind, ExprKind::Conditional { .. }));
    }

    // -----------------------------------------------------------------------
    // map macro (2-arg: iter_var, transform)
    // -----------------------------------------------------------------------

    #[test]
    fn map_2arg_lowers_to_unconditional_append() {
        let target = ident("items");
        let iter_var = ident("x");
        let transform = Expr::new(
            NodeId(2),
            Span::EMPTY,
            ExprKind::Binary {
                op: BinaryOp::Mul,
                left: Box::new(ident("x")),
                right: Box::new(Expr::new(
                    NodeId(3),
                    Span::EMPTY,
                    ExprKind::Literal(Value::Int(2)),
                )),
            },
        );
        let expanded = expand_receiver(target, "map", vec![iter_var, transform], Span::EMPTY);
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension {
            accu_init,
            loop_step,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        // accu_init = []
        assert!(matches!(accu_init.kind, ExprKind::List(ref v) if v.is_empty()));
        // loop_step is a direct binary Add (unconditional append, no Conditional)
        assert!(
            matches!(
                loop_step.kind,
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            ),
            "2-arg map must not insert a conditional gate: {:?}",
            loop_step.kind
        );
    }

    // -----------------------------------------------------------------------
    // map macro (3-arg: iter_var, predicate, transform)
    // -----------------------------------------------------------------------

    #[test]
    fn map_3arg_lowers_to_conditional_append() {
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let transform = Expr::new(NodeId(3), Span::EMPTY, ExprKind::Literal(Value::Int(1)));
        let expanded = expand_receiver(
            target,
            "map",
            vec![iter_var, predicate, transform],
            Span::EMPTY,
        );
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension { loop_step, .. } = &expanded.kind else {
            unreachable!()
        };
        // 3-arg form adds a predicate guard.
        assert!(
            matches!(loop_step.kind, ExprKind::Conditional { .. }),
            "3-arg map must use a conditional append"
        );
    }

    // -----------------------------------------------------------------------
    // Two-var comprehensions (2nd iter_var)
    // -----------------------------------------------------------------------

    #[test]
    fn exists_two_var_sets_iter_var2() {
        let target = ident("m");
        let key_var = ident("k");
        let val_var = ident("v");
        let predicate = Expr::new(NodeId(3), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded = expand_receiver(
            target,
            "exists",
            vec![key_var, val_var, predicate],
            Span::EMPTY,
        );
        assert!(matches!(expanded.kind, ExprKind::Comprehension { .. }));
        let ExprKind::Comprehension {
            iter_var,
            iter_var2,
            ..
        } = &expanded.kind
        else {
            unreachable!()
        };
        assert_eq!(iter_var, "k");
        assert_eq!(
            iter_var2.as_deref(),
            Some("v"),
            "two-var exists must set iter_var2"
        );
    }

    // -----------------------------------------------------------------------
    // Span inheritance
    // -----------------------------------------------------------------------

    #[test]
    fn expanded_nodes_inherit_macro_call_span() {
        // Every node synthesized during expansion should carry the macro call's
        // span (matching cel-go behavior).
        let macro_span = Span::new(10, 30);
        let target = ident("items");
        let iter_var = ident("x");
        let predicate = Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Bool(true)));
        let expanded = expand_receiver(target, "exists", vec![iter_var, predicate], macro_span);
        // The top-level Comprehension node must carry the macro's span.
        assert_eq!(
            expanded.span, macro_span,
            "comprehension span must equal the originating macro call span"
        );
    }

    // -----------------------------------------------------------------------
    // Fresh unique ids after expansion
    // -----------------------------------------------------------------------

    #[test]
    fn expanded_ids_are_unique_and_fresh() {
        // No id in the expanded tree should be duplicated. This verifies
        // renumber_ref works correctly.
        let target = Expr::new(
            NodeId(1),
            Span::EMPTY,
            ExprKind::List(vec![
                Expr::new(NodeId(2), Span::EMPTY, ExprKind::Literal(Value::Int(1))),
                Expr::new(NodeId(3), Span::EMPTY, ExprKind::Literal(Value::Int(2))),
            ]),
        );
        let iter_var = Expr::new(NodeId(4), Span::EMPTY, ExprKind::Ident("x".to_owned()));
        let predicate = Expr::new(
            NodeId(5),
            Span::EMPTY,
            ExprKind::Binary {
                op: BinaryOp::Gt,
                left: Box::new(Expr::new(
                    NodeId(6),
                    Span::EMPTY,
                    ExprKind::Ident("x".to_owned()),
                )),
                right: Box::new(Expr::new(
                    NodeId(7),
                    Span::EMPTY,
                    ExprKind::Literal(Value::Int(0)),
                )),
            },
        );
        let expanded = expand_receiver(target, "exists", vec![iter_var, predicate], Span::EMPTY);
        assert!(
            ids_are_unique(&expanded),
            "all node ids after expansion must be unique"
        );
    }

    #[test]
    fn non_macro_receiver_call_is_not_expanded() {
        // A receiver call for an unrecognized name must remain a ReceiverCall.
        let node = Expr::new(
            NodeId(1),
            Span::EMPTY,
            ExprKind::ReceiverCall {
                target: Box::new(ident("s")),
                name: "startsWith".to_owned(),
                args: vec![ident("prefix")],
            },
        );
        let result = expand_receiver_macros(node);
        assert!(
            matches!(result.kind, ExprKind::ReceiverCall { .. }),
            "non-macro receiver call must not be rewritten"
        );
    }

    #[test]
    fn nested_macro_in_filter_predicate_is_expanded() {
        // The predicate of a filter may itself contain a nested macro that
        // should also be expanded. We check that expansion recurses correctly.
        // `items.filter(x, nested.exists(y, y > 0))`
        //  After expansion the predicate should no longer be a ReceiverCall.
        let inner_target = ident("nested");
        let inner_var = ident("y");
        let inner_pred = Expr::new(
            NodeId(5),
            Span::EMPTY,
            ExprKind::Binary {
                op: BinaryOp::Gt,
                left: Box::new(ident("y")),
                right: Box::new(Expr::new(
                    NodeId(6),
                    Span::EMPTY,
                    ExprKind::Literal(Value::Int(0)),
                )),
            },
        );
        let inner_macro = Expr::new(
            NodeId(4),
            Span::EMPTY,
            ExprKind::ReceiverCall {
                target: Box::new(inner_target),
                name: "exists".to_owned(),
                args: vec![inner_var, inner_pred],
            },
        );
        let outer_node = Expr::new(
            NodeId(10),
            Span::EMPTY,
            ExprKind::ReceiverCall {
                target: Box::new(ident("items")),
                name: "filter".to_owned(),
                args: vec![ident("x"), inner_macro],
            },
        );
        let result = expand_receiver_macros(outer_node);
        // The outer filter expands to a Comprehension.
        assert!(
            matches!(result.kind, ExprKind::Comprehension { .. }),
            "outer filter must expand"
        );
        // Its loop_step should be a Conditional whose condition is a Comprehension
        // (the expanded inner exists), not a ReceiverCall.
        let ExprKind::Comprehension { loop_step, .. } = &result.kind else {
            unreachable!()
        };
        let ExprKind::Conditional { condition, .. } = &loop_step.kind else {
            panic!("loop_step must be Conditional for filtered map");
        };
        assert!(
            matches!(condition.kind, ExprKind::Comprehension { .. }),
            "inner exists must also be expanded to Comprehension; got {:?}",
            condition.kind
        );
    }
}
