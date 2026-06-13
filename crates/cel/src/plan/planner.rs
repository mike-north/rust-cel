//! Lowers a checked expression tree into a resolved [`Plan`].
//!
//! The planner performs a single pre-order walk of the `Expr` tree and, for
//! each free-function (`ExprKind::Call`) node, records the dispatch class that
//! `eval_call` would otherwise recompute on every evaluation. All other node
//! kinds are traversed only to reach their `Call` descendants; their evaluation
//! is unchanged.
//!
//! The plan is keyed by [`NodeId`], which is stable across moves and clones (see
//! [`Plan`](super::ir::Plan)). That keying is only sound when the tree's ids are
//! unique and parser-assigned: synthesized nodes share
//! [`NodeId::SYNTHETIC`](crate::ast::NodeId::SYNTHETIC), and protobuf-converted
//! trees can repeat ids. [`plan_expr`] therefore checks id uniqueness up front
//! and returns an **empty** plan for any tree that fails the check, leaving every
//! call to fall back to inline classification (correct, just without the
//! plan-time speedup).

use std::collections::{BTreeMap, HashSet};

use crate::ast::{Expr, ExprKind, NodeId};
use crate::descriptor::DescriptorProvider;
use crate::eval::classify_free_call;
use crate::HostFunctionDecl;

use super::ir::Plan;

/// Compile-time inputs the planner needs to bind call dispatch. These mirror
/// the environment metadata `eval_call` reads when classifying a call and are
/// fixed for the lifetime of a compiled program.
pub(crate) struct PlanInputs<'a> {
    /// CEL namespace container used for enum-constructor candidate generation.
    pub(crate) container: &'a str,
    /// Descriptor provider consulted to recognize enum-constructor names.
    pub(crate) descriptor: &'a dyn DescriptorProvider,
    /// Registered host functions, used to recognize host-function call names.
    pub(crate) host_functions: &'a BTreeMap<String, HostFunctionDecl>,
}

/// Walks `expr` and returns a [`Plan`] binding every `Call` node's dispatch
/// class — but only when the tree's [`NodeId`]s are all unique and
/// non-synthetic, since the plan keys on those ids.
///
/// Trees that fail the uniqueness check (synthesized nodes, protobuf-converted
/// ASTs that repeat ids) yield an **empty** plan; the evaluator then classifies
/// every call inline, which is correct and matches the pre-plan behavior exactly
/// — it simply forgoes the plan-time speedup. This makes planning sound for the
/// common compile-from-source path and safely inert everywhere else.
///
/// The walk is iterative-friendly in shape but written recursively; callers that
/// plan untrusted trees should bound their depth upstream (the checker already
/// rejects ASTs deeper than `MAX_CHECKER_AST_DEPTH` before a `Program` is built,
/// so this walk never sees a deeper tree than that guard allows).
pub(crate) fn plan_expr(expr: &Expr, inputs: &PlanInputs<'_>) -> Plan {
    let mut plan = Plan::default();
    if !has_unique_parser_ids(expr) {
        // Leave the plan empty: keying call dispatch on a duplicated or
        // synthetic id could bind one node's class to a different node. Falling
        // back to inline classification for the whole tree is always correct.
        return plan;
    }
    bind_calls(expr, inputs, &mut plan);
    plan
}

/// Returns `true` when every node in `expr` carries a unique, non-synthetic
/// [`NodeId`]. A single duplicate, or any [`NodeId::SYNTHETIC`], makes the tree
/// ineligible for id-keyed planning.
fn has_unique_parser_ids(expr: &Expr) -> bool {
    let mut seen = HashSet::new();
    collect_unique_ids(expr, &mut seen)
}

/// Inserts `expr`'s id (and its descendants') into `seen`, returning `false` as
/// soon as a synthetic or duplicate id is encountered. Short-circuits so a
/// duplicate found early stops the walk.
fn collect_unique_ids(expr: &Expr, seen: &mut HashSet<NodeId>) -> bool {
    if expr.id == NodeId::SYNTHETIC || !seen.insert(expr.id) {
        return false;
    }
    let mut unique = true;
    visit_children(expr, &mut |child| {
        // `visit_children` has no early exit, so guard each child call to avoid
        // re-walking subtrees once a violation is found.
        if unique {
            unique = collect_unique_ids(child, seen);
        }
    });
    unique
}

/// Records the dispatch class for `expr` if it is a `Call`, then recurses into
/// every child so nested calls are bound too.
fn bind_calls(expr: &Expr, inputs: &PlanInputs<'_>, plan: &mut Plan) {
    if let ExprKind::Call { name, .. } = &expr.kind {
        let kind = classify_free_call(
            name,
            inputs.container,
            inputs.descriptor,
            inputs.host_functions,
        );
        plan.insert_call_kind(expr.id, kind);
    }
    visit_children(expr, &mut |child| bind_calls(child, inputs, plan));
}

/// Invokes `f` on each direct [`Expr`] child of `expr`.
///
/// Every [`ExprKind`] variant is matched explicitly (no wildcard) so a future
/// variant carrying `Expr` children fails to compile here rather than silently
/// hiding its calls from the planner.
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::ast::{Expr, ExprKind, NodeId, Span};
    use crate::descriptor::FlatMapDescriptorProvider;
    use crate::plan::{CallKind, Plan};
    use crate::{DescriptorProvider, Env, HostFunctionDecl, HostFunctionOverload, Type, Value};

    use super::{plan_expr, PlanInputs};

    /// Builds a plan for `source` compiled in the standard environment, plus the
    /// expression tree it was planned against, so tests can look up specific
    /// nodes by id. The id key is move-stable, so a bare-`Expr` return is fine
    /// (unlike the old address key, which a move would invalidate).
    fn plan_source(source: &str) -> (Plan, Expr) {
        let env = Env::default();
        let parsed = env.parse(source).expect("source should parse");
        let checked = env.check(parsed).expect("source should check");
        let descriptor: Arc<dyn DescriptorProvider> =
            Arc::new(FlatMapDescriptorProvider::default());
        let host_functions: BTreeMap<String, HostFunctionDecl> = BTreeMap::new();
        let expr = checked.parsed().expr().clone();
        let plan = plan_expr(
            &expr,
            &PlanInputs {
                container: "",
                descriptor: descriptor.as_ref(),
                host_functions: &host_functions,
            },
        );
        (plan, expr)
    }

    /// Returns the [`CallKind`] the plan bound for the first `Call` node found in
    /// pre-order, or `None` when the tree contains no free call.
    fn first_call_kind(plan: &Plan, expr: &Expr) -> Option<CallKind> {
        if let ExprKind::Call { .. } = &expr.kind {
            return plan.call_kind(expr.id).cloned();
        }
        let mut found = None;
        super::visit_children(expr, &mut |child| {
            if found.is_none() {
                found = first_call_kind(plan, child);
            }
        });
        found
    }

    /// Plans `expr` directly against the supplied host functions in the empty
    /// container with a default descriptor provider.
    fn plan_with_hosts(expr: &Expr, host_functions: &BTreeMap<String, HostFunctionDecl>) -> Plan {
        let descriptor: Arc<dyn DescriptorProvider> =
            Arc::new(FlatMapDescriptorProvider::default());
        plan_expr(
            expr,
            &PlanInputs {
                container: "",
                descriptor: descriptor.as_ref(),
                host_functions,
            },
        )
    }

    #[test]
    fn binds_builtin_conversion_call() {
        let (plan, expr) = plan_source("size('abc')");
        assert_eq!(first_call_kind(&plan, &expr), Some(CallKind::Builtin));
    }

    #[test]
    fn binds_builtin_with_no_calls_yields_empty_plan() {
        // A pure-literal/operator expression has no `Call` nodes, so the plan
        // binds nothing — operators are dispatched outside `eval_call`.
        let (plan, _expr) = plan_source("1 + 2 * 3");
        assert_eq!(plan.bound_call_count(), 0);
    }

    #[test]
    fn binds_host_function_call() {
        // Classify directly against a host-function set, since the standard
        // environment registers none.
        let mut host_functions = BTreeMap::new();
        host_functions.insert(
            "greet".to_owned(),
            HostFunctionDecl::new(vec![HostFunctionOverload::new(
                vec![Type::String],
                Type::String,
                |_args: &[Value]| crate::EvalResult::Value(Value::String("hi".into())),
            )]),
        );
        let env = Env::default();
        let parsed = env.parse("greet('x')").expect("parses");
        let expr = parsed.expr().clone();
        let plan = plan_with_hosts(&expr, &host_functions);
        assert_eq!(first_call_kind(&plan, &expr), Some(CallKind::HostFunction));
    }

    #[test]
    fn binds_unbound_call() {
        // `nope` is neither a builtin, an enum constructor, nor a host function.
        let (plan, expr) = plan_source("nope(1)");
        assert_eq!(first_call_kind(&plan, &expr), Some(CallKind::Unbound));
    }

    #[test]
    fn binds_every_nested_call() {
        // Both the outer `size` and inner `string` are builtin calls and each
        // gets its own plan entry.
        let (plan, _expr) = plan_source("size(string(123))");
        assert_eq!(plan.bound_call_count(), 2);
    }

    #[test]
    fn synthetic_ids_yield_empty_plan() {
        // A tree whose nodes were built outside the parser carries
        // `NodeId::SYNTHETIC`, which is ineligible for id-keyed planning. The
        // planner must leave the plan empty so every call falls back to inline
        // classification (correct, just no speedup).
        let expr = Expr::synthetic(ExprKind::Call {
            name: "size".to_owned(),
            args: vec![Expr::synthetic(ExprKind::Literal(Value::String(
                "abc".into(),
            )))],
        });
        let host_functions: BTreeMap<String, HostFunctionDecl> = BTreeMap::new();
        let plan = plan_with_hosts(&expr, &host_functions);
        assert_eq!(plan.bound_call_count(), 0);
    }

    #[test]
    fn duplicate_ids_yield_empty_plan() {
        // A tree that repeats a non-synthetic id (as the protobuf-conversion
        // path can) must also be rejected for id-keyed planning, since two
        // distinct nodes would otherwise collide on one plan entry.
        let dup = NodeId(7);
        let expr = Expr::new(
            dup,
            Span::EMPTY,
            ExprKind::Call {
                name: "size".to_owned(),
                args: vec![Expr::new(
                    dup,
                    Span::EMPTY,
                    ExprKind::Literal(Value::String("abc".into())),
                )],
            },
        );
        let host_functions: BTreeMap<String, HostFunctionDecl> = BTreeMap::new();
        let plan = plan_with_hosts(&expr, &host_functions);
        assert_eq!(plan.bound_call_count(), 0);
    }
}
