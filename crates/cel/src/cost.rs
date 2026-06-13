//! Static cost estimation over a checked CEL expression.
//!
//! This is the analogue of cel-go's `CostEstimator`: given a
//! [`CheckedAst`], it computes a `[min, max]` range for the
//! cost an evaluation could consume, reading the *same* internal builtin weight
//! source the runtime charges (`crate::decls::builtin_call_cost_weight`), so
//! estimate and actual accounting share one source of truth for builtins.
//!
//! # Bracketing guarantee and its scope
//!
//! For any concrete activation, the actual cost reported by
//! [`Program::eval_with_cost`](crate::Program::eval_with_cost) satisfies
//! `min <= actual <= max` **when the evaluation runs to completion** over an
//! expression composed of standard builtins.
//!
//! Two cases fall outside the guarantee, by construction:
//!
//! * **Interrupted evaluations.** When a
//!   [`max_evaluation_cost`](crate::EvalOptions::with_max_evaluation_cost) budget
//!   trips mid-evaluation, the reported cost is a *partial* tally of the work
//!   done before the interrupt. That partial cost is `<= budget` and can be
//!   *below* `min` (the estimate of a full evaluation). The lower bound brackets
//!   only completed evaluations; a budget chosen below `min` is exactly the case
//!   that interrupts. (See cel-go, where the static estimate likewise bounds a
//!   completed run, not a budget-truncated one.)
//! * **Host/extension calls.** A host overload's weight
//!   ([`FunctionOverload::cost_weight`](crate::FunctionOverload::cost_weight)) is
//!   resolved at runtime against evaluated argument *values*, which the static
//!   estimator does not have. The estimator therefore charges host calls the
//!   default weight; a heavily weighted host call can exceed `max`. The
//!   guarantee is stated for standard-builtin expressions.
//!
//! # Cost model
//!
//! For completed evaluations of standard-builtin expressions the estimator
//! mirrors the runtime accounting:
//!
//! * Every evaluated AST node contributes a flat step weight of `1`, matching
//!   the runtime's per-node step charge.
//! * Function and receiver calls add the *extra* weight from the internal
//!   builtin weight source (`builtin_call_cost_weight(name) - 1`), exactly as
//!   the evaluator charges a resolved builtin.
//! * Short-circuiting constructs (`&&`, `||`, `?:`) widen the range: the minimum
//!   assumes the cheapest branch is taken, the maximum assumes the most
//!   expensive.
//! * Comprehensions multiply their loop-body cost by the iteration count. When
//!   the range is a list or map *literal*, the count is known exactly; otherwise
//!   the maximum **saturates** at [`u64::MAX`] to express "unbounded".
//!
//! Because the model never charges *less* than the runtime for any builtin node
//! and never charges *more* than the saturating maximum, the bracketing
//! invariant holds for every activation of a completed standard-builtin
//! evaluation.

use crate::ast::{BinaryOp, Expr, ExprKind};
use crate::decls::{builtin_call_cost_weight, DEFAULT_OVERLOAD_COST_WEIGHT};
use crate::{CheckedAst, Value};

/// A `[min, max]` cost range produced by [`CostEstimator`].
///
/// All arithmetic saturates at [`u64::MAX`]: a `max` of [`u64::MAX`] means the
/// upper bound is effectively unbounded (for example a comprehension iterating
/// over a value whose size is not known statically).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostEstimate {
    /// Lowest cost any evaluation of the expression can consume.
    pub min: u64,
    /// Highest cost any evaluation can consume, saturating at [`u64::MAX`] when
    /// the upper bound cannot be determined statically.
    pub max: u64,
}

impl CostEstimate {
    /// A zero-cost estimate (`min == max == 0`).
    pub const ZERO: CostEstimate = CostEstimate { min: 0, max: 0 };

    /// Builds an estimate with equal lower and upper bounds.
    pub fn exact(cost: u64) -> Self {
        Self {
            min: cost,
            max: cost,
        }
    }

    /// Builds an estimate from explicit bounds, clamping so `min <= max`.
    pub fn new(min: u64, max: u64) -> Self {
        Self {
            min,
            max: max.max(min),
        }
    }

    /// Returns true when the upper bound is unbounded (saturated at
    /// [`u64::MAX`]).
    pub fn is_unbounded(&self) -> bool {
        self.max == u64::MAX
    }

    /// Adds two estimates bound-wise, saturating each bound.
    fn add(self, other: CostEstimate) -> CostEstimate {
        CostEstimate {
            min: self.min.saturating_add(other.min),
            max: self.max.saturating_add(other.max),
        }
    }

    /// Adds a fixed cost to both bounds, saturating.
    fn add_flat(self, cost: u64) -> CostEstimate {
        CostEstimate {
            min: self.min.saturating_add(cost),
            max: self.max.saturating_add(cost),
        }
    }

    /// Multiplies both bounds by `factor`, saturating.
    fn scale(self, factor: u64) -> CostEstimate {
        CostEstimate {
            min: self.min.saturating_mul(factor),
            max: self.max.saturating_mul(factor),
        }
    }

    /// Returns the bound-wise union: the smaller `min` and larger `max`.
    fn union(self, other: CostEstimate) -> CostEstimate {
        CostEstimate {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

/// Computes a static `[min, max]` cost range for a checked CEL expression.
///
/// The estimator is stateless and cheap to construct; it reads the same
/// internal builtin weight source as the runtime so an estimate brackets the
/// cost the evaluator charges for a completed standard-builtin evaluation. See
/// the [module docs](crate::cost) for the full model and the precise scope of
/// the bracketing guarantee (it excludes budget-interrupted runs and
/// value-resolved host calls).
#[derive(Debug, Default, Clone, Copy)]
pub struct CostEstimator {
    _private: (),
}

impl CostEstimator {
    /// Creates a cost estimator.
    pub fn new() -> Self {
        Self { _private: () }
    }

    /// Estimates the `[min, max]` cost of evaluating `ast`.
    pub fn estimate(&self, ast: &CheckedAst) -> CostEstimate {
        estimate_expr(ast.parsed().expr())
    }
}

/// Cost of entering one AST node, matching the runtime's per-node step weight.
const NODE_STEP_COST: u64 = 1;

fn estimate_expr(expr: &Expr) -> CostEstimate {
    // Every evaluated node costs one step in the runtime; the estimator charges
    // the same base so its bounds bracket actual cost.
    let base = CostEstimate::exact(NODE_STEP_COST);
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => base,

        ExprKind::List(items) => items.iter().fold(base, |acc, e| acc.add(estimate_expr(e))),

        ExprKind::OptionalListElement(inner)
        | ExprKind::OptionalMapEntryKey(inner)
        | ExprKind::OptionalMessageField(inner)
        | ExprKind::OptionalIndexSelector(inner) => base.add(estimate_expr(inner)),

        ExprKind::Map(entries) => entries.iter().fold(base, |acc, (k, v)| {
            acc.add(estimate_expr(k)).add(estimate_expr(v))
        }),

        ExprKind::Message { fields, .. } => fields
            .iter()
            .fold(base, |acc, (_, e)| acc.add(estimate_expr(e))),

        ExprKind::Unary { expr, .. } => base.add(estimate_expr(expr)),

        ExprKind::Binary {
            op: BinaryOp::And | BinaryOp::Or,
            left,
            right,
        } => {
            // Short-circuit: the minimum evaluates only the left operand; the
            // maximum evaluates both.
            let left = estimate_expr(left);
            let right = estimate_expr(right);
            let both = base.add(left).add(right);
            CostEstimate {
                min: base.min.saturating_add(left.min),
                max: both.max,
            }
        }

        ExprKind::Binary { left, right, .. } => {
            base.add(estimate_expr(left)).add(estimate_expr(right))
        }

        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            // Exactly one branch is evaluated; widen across both.
            let cond = estimate_expr(condition);
            let then_branch = estimate_expr(then_expr);
            let else_branch = estimate_expr(else_expr);
            base.add(cond).add(then_branch.union(else_branch))
        }

        ExprKind::Index { target, index } => {
            base.add(estimate_expr(target)).add(estimate_expr(index))
        }

        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            base.add(estimate_expr(target))
        }

        ExprKind::Call { name, args } => {
            let extra = call_extra(name);
            args.iter()
                .fold(base.add_flat(extra), |acc, e| acc.add(estimate_expr(e)))
        }

        ExprKind::ReceiverCall { target, name, args } => {
            let extra = call_extra(name);
            args.iter()
                .fold(base.add_flat(extra).add(estimate_expr(target)), |acc, e| {
                    acc.add(estimate_expr(e))
                })
        }

        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => estimate_comprehension(
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            base,
        ),
    }
}

/// Extra (above the flat node step) charged for a builtin call named `name`,
/// matching the runtime's `charge_builtin_weight` semantics. Host calls are not
/// in the builtin weight source and so are charged the default here (see the
/// module docs for why host calls fall outside the bracketing guarantee).
fn call_extra(name: &str) -> u64 {
    builtin_call_cost_weight(name).saturating_sub(DEFAULT_OVERLOAD_COST_WEIGHT)
}

fn estimate_comprehension(
    iter_range: &Expr,
    accu_init: &Expr,
    loop_condition: &Expr,
    loop_step: &Expr,
    result: &Expr,
    base: CostEstimate,
) -> CostEstimate {
    let range_cost = estimate_expr(iter_range);
    let init_cost = estimate_expr(accu_init);
    let result_cost = estimate_expr(result);
    // One iteration evaluates the loop condition and the loop step.
    let per_iter = estimate_expr(loop_condition).add(estimate_expr(loop_step));

    let max_iters = max_iteration_count(iter_range);

    // Short-circuiting macros (`exists`, `all`, `exists_one`) can terminate the
    // loop after the first condition check, so the *minimum* loop-body cost is
    // zero iterations. Only the maximum assumes the full iteration count. This
    // keeps the lower bound sound across every comprehension macro.
    let loop_max = per_iter.scale(max_iters).max;

    // The comprehension node itself, its range, accumulator init, and the result
    // expression are always charged; the iterated loop body is bounded above.
    let fixed = base.add(range_cost).add(init_cost).add(result_cost);
    CostEstimate {
        min: fixed.min,
        max: fixed.max.saturating_add(loop_max),
    }
}

/// Returns the maximum iteration count for a comprehension whose range is
/// `iter_range`. When the range is a list or map *literal* the count is known
/// exactly; otherwise this returns [`u64::MAX`] to express an unbounded range,
/// which propagates into a saturated estimate maximum.
fn max_iteration_count(iter_range: &Expr) -> u64 {
    match &iter_range.kind {
        ExprKind::List(items) => items.len() as u64,
        ExprKind::Map(entries) => entries.len() as u64,
        ExprKind::Literal(Value::List(items)) => items.len() as u64,
        ExprKind::Literal(Value::Map(map)) => map.len() as u64,
        _ => u64::MAX,
    }
}
