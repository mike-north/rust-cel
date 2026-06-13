//! Planning phase: lowers a checked CEL expression into a resolved program IR.
//!
//! CEL's evaluator previously re-derived per-call dispatch information on every
//! `Program::eval` — it re-ran the long `eval_call` string match and, for every
//! call node, a descriptor enum-constructor probe and a host-function lookup,
//! none of which depend on the runtime activation. This module introduces a
//! *planning step* that performs that resolution **once**, when a program is
//! compiled, and stores the result in a [`Plan`].
//!
//! This mirrors, in a deliberately small first increment, cel-go's
//! `interpreter.Interpretable`: the analysis that can be done ahead of time is
//! lifted out of the hot path. The evaluator still walks the checked `Expr`
//! tree (so the residual/prune path, unknown propagation, macros, and all
//! extensions are untouched); it merely consults the plan to skip the
//! per-eval call classification. Nodes the plan does not cover fall back to
//! classifying inline, so behavior is preserved exactly.
//!
//! See [`ir`] for the IR representation and [`planner`] for the lowering pass.

mod ir;
mod planner;

pub(crate) use ir::{CallKind, Plan};
pub(crate) use planner::{node_addr, plan_expr, PlanInputs};
