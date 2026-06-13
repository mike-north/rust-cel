//! Resolved program IR produced by the planner.
//!
//! The planner ([`super::planner`]) lowers a checked [`Expr`](crate::ast::Expr)
//! tree into a [`Plan`] that pre-resolves work the evaluator would otherwise
//! recompute on every call. Today the plan binds **free-function call
//! dispatch**: the classification that `eval_call` performs at the top of every
//! invocation (descriptor enum-constructor probe, host-function lookup, builtin
//! routing) is determined once at plan time and stored here, keyed by the
//! address of the originating `Call` node.
//!
//! # Why address-keyed, not id-keyed
//!
//! A compiled [`Program`](crate::Program) owns exactly one expression tree for
//! its whole lifetime; that tree is never rebuilt between evaluations, so the
//! heap address of each node is stable across every `eval` call. Keying on the
//! address is therefore both correct and free of the pitfalls of
//! [`NodeId`](crate::ast::NodeId): ids are not unique for ASTs assembled
//! outside the parser (synthesized nodes all share `NodeId::SYNTHETIC`, and the
//! protobuf-conversion path can repeat ids), whereas distinct live nodes always
//! have distinct addresses.
//!
//! The plan is an *overlay*, never authoritative on its own: an evaluator that
//! finds no plan entry for a node (for example the residual-prune pass, which
//! synthesizes fresh nodes, or a sub-tree the planner did not visit) falls back
//! to classifying the call inline, reproducing the pre-plan behavior exactly.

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
/// node's stable heap address (see the module documentation for why the address
/// is a sound, collision-free key for a compiled program). Lookups that miss
/// return `None`, signalling the evaluator to classify inline.
#[derive(Debug, Clone, Default)]
pub(crate) struct Plan {
    /// Maps a `Call` node's address to its resolved dispatch class.
    call_kinds: std::collections::HashMap<usize, CallKind>,
}

impl Plan {
    /// Records the resolved dispatch class for the `Call` node at `addr`.
    pub(crate) fn insert_call_kind(&mut self, addr: usize, kind: CallKind) {
        self.call_kinds.insert(addr, kind);
    }

    /// Returns the resolved dispatch class for the `Call` node at `addr`, or
    /// `None` when the planner did not bind that node (callers then classify
    /// inline).
    pub(crate) fn call_kind(&self, addr: usize) -> Option<&CallKind> {
        self.call_kinds.get(&addr)
    }

    /// Returns the number of bound call nodes. Exposed for plan-coverage tests.
    #[cfg(test)]
    pub(crate) fn bound_call_count(&self) -> usize {
        self.call_kinds.len()
    }
}
