//! Resolved program IR produced by the planner.
//!
//! The planner ([`super::planner`]) lowers a checked [`Expr`](crate::ast::Expr)
//! tree into a [`Plan`] that pre-resolves work the evaluator would otherwise
//! recompute on every call. Today the plan binds **free-function call
//! dispatch**: the classification that `eval_call` performs at the top of every
//! invocation (descriptor enum-constructor probe, host-function lookup, builtin
//! routing) is determined once at plan time and stored here, keyed by the
//! originating `Call` node's [`NodeId`](crate::ast::NodeId).
//!
//! # Why id-keyed, not address-keyed
//!
//! A [`NodeId`] is *data carried inside the node*, not the node's heap address.
//! It is therefore stable when the owning tree (and the [`Program`](crate::Program)
//! that holds it) is moved — returned from a function, pushed into a `Vec`,
//! stored in a struct field — and is preserved verbatim when the tree is cloned.
//! Keying on the address instead would silently break: `ParsedAst` stores its
//! root `Expr` by value, so moving a `Program` relocates the inline nodes and
//! invalidates every address-keyed lookup. Ids have no such hazard.
//!
//! Ids are only safe to key on when they are unique and parser-assigned, though:
//! synthesized nodes all share [`NodeId::SYNTHETIC`](crate::ast::NodeId::SYNTHETIC),
//! and the protobuf-conversion path can repeat ids. The planner guards against
//! this — it leaves the plan empty for any tree that does not have all-unique,
//! non-synthetic ids — so a populated plan is always sound.
//!
//! The plan is an *overlay*, never authoritative on its own: an evaluator that
//! finds no plan entry for a node (for example the residual-prune pass, which
//! synthesizes fresh nodes, or a sub-tree the planner did not visit, or any node
//! in a tree the planner declined to populate) falls back to classifying the
//! call inline, reproducing the pre-plan behavior exactly.

use crate::ast::NodeId;

/// Pre-resolved dispatch class for a free-function (`ExprKind::Call`) node.
///
/// This mirrors the first-stage routing decision at the top of `eval_call`,
/// captured once at plan time so the per-eval string match and descriptor probe
/// are replaced by a single integer-tag match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CallKind {
    /// The call name resolves, through the environment's descriptor provider, to
    /// a protobuf enum type. The resolved fully-qualified enum type name is
    /// carried so the per-eval namespace search and `has_enum_type` probe are
    /// skipped. Constructor argument adaptation still happens at eval time.
    DescriptorEnumConstructor(String),
    /// The call name is a registered host function. Overload selection over the
    /// evaluated argument values still happens at eval time (it is
    /// value-dependent), but the per-eval map lookup that *classifies* the call
    /// is avoided.
    HostFunction,
    /// The call is a standard builtin (conversions, `math.*`, `optional.*`,
    /// `sets.*`, `cel.*`, `has`, `size`, …) routed by the static string match in
    /// `eval_call`. Carrying this tag lets the evaluator skip the descriptor
    /// probe and host-function lookup that would otherwise precede that match.
    Builtin,
    /// The call name matches no enum constructor, host function, or builtin. The
    /// evaluator surfaces the same `unbound function` error it would have
    /// produced inline.
    Unbound,
}

/// A resolved program plan overlaying compile-time-bound dispatch onto a
/// checked expression tree.
///
/// The plan stores one [`CallKind`] per visited `Call` node, keyed by the
/// node's [`NodeId`] (see the module documentation for why the id is a sound,
/// move-stable key). Lookups that miss return `None`, signalling the evaluator
/// to classify inline.
#[derive(Debug, Clone, Default)]
pub(crate) struct Plan {
    /// Maps a `Call` node's [`NodeId`] to its resolved dispatch class.
    call_kinds: std::collections::HashMap<NodeId, CallKind>,
}

impl Plan {
    /// Records the resolved dispatch class for the `Call` node with `id`.
    pub(crate) fn insert_call_kind(&mut self, id: NodeId, kind: CallKind) {
        self.call_kinds.insert(id, kind);
    }

    /// Returns the resolved dispatch class for the `Call` node with `id`, or
    /// `None` when the planner did not bind that node (callers then classify
    /// inline).
    pub(crate) fn call_kind(&self, id: NodeId) -> Option<&CallKind> {
        self.call_kinds.get(&id)
    }

    /// Returns the number of bound call nodes. Exposed for plan-coverage tests.
    #[cfg(test)]
    pub(crate) fn bound_call_count(&self) -> usize {
        self.call_kinds.len()
    }
}
