//! Static, behavior-preserving optimization of checked CEL expressions.
//!
//! This module is the rough analogue of cel-go's `cel.NewStaticOptimizer`: it
//! lowers a [`CheckedAst`] to an **equivalent but cheaper** [`CheckedAst`] that
//! evaluates to the identical CEL value, error, or unknown under any activation.
//! Optimization is **opt-in** — neither [`Env::compile`](crate::Env::compile)
//! nor any other default compile path runs it, matching cel-go where
//! optimization is something an embedder explicitly applies.
//!
//! # What it does
//!
//! The only optimization implemented today is **constant folding**: a
//! sub-expression whose operands are all compile-time constants and whose
//! operation is a pure, deterministic builtin is evaluated once at optimization
//! time and replaced by a literal. Folding is **bottom-up and partial**, so a
//! constant sub-expression nested inside a larger expression still folds: `1 + 2
//! * 3` folds to `7`, `"a" + "b" + "c"` folds to `"abc"`, and `1 + 1 + x` folds
//! its constant `1 + 1` to `2 + x` while keeping the variable.
//!
//! ```rust
//! use cel::optimize::Optimizer;
//! use cel::{Activation, Env, Value};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let env = Env::default();
//! let checked = env.check(env.parse("1 + 2 * 3")?)?;
//! let optimized = Optimizer::new().optimize(checked);
//! // The optimized program evaluates to the same value, more cheaply.
//! let program = env.program(optimized);
//! assert_eq!(program.eval(&Activation::new())?, Value::Int(7));
//! # Ok(())
//! # }
//! ```
//!
//! # Behavior preservation (the cardinal rule)
//!
//! An optimized program **must** evaluate identically to the unoptimized one —
//! same value, same error, same unknown, same short-circuit and ordering
//! behavior. Constant folding here is therefore deliberately conservative and
//! reuses the evaluator itself rather than reimplementing arithmetic: a node is
//! folded only by **running the real evaluator** on it once its operands are
//! literals.
//!
//! * **Erroring operations are never folded.** CEL evaluates lazily and
//!   short-circuits, so an operation that *would* error at runtime (division by
//!   zero, integer overflow, an out-of-range conversion) must not be turned into
//!   a compile-time error. The fold runs the evaluator on the constant node; if
//!   it produces an error the node is left **unchanged**, so for example
//!   `false && (1 / 0 > 0)` still short-circuits to `false` and `1 / 0` on its
//!   own stays an (unfolded) division that errors only when actually evaluated.
//! * **Short-circuit operators are preserved.** `&&`, `||`, and the ternary
//!   `?:` collapse only via structural rules on already-folded operands, and only
//!   when doing so drops no evaluation the unoptimized program would have
//!   performed. Because CEL's `&&`/`||` evaluate their **left** operand first and
//!   short-circuit only on an absorbing *left* literal, only the left-absorbing
//!   folds are applied — `false && e` → `false`, `true || e` → `true` — never the
//!   right-absorbing `e && false` / `e || true` (those would skip `e`'s
//!   evaluation, which may run a host function, error, or be unknown). The lazy
//!   ternary collapses on a literal condition — `true ? a : b` → `a` — without
//!   evaluating the untaken branch.
//! * **Identifiers and variable-bearing subtrees are never folded.** An
//!   identifier is not a literal, so any node that still references a variable
//!   has a non-literal operand and is not foldable; `x + 1` keeps its `x`.
//! * **Host functions and unbound calls are never folded.** Folding evaluates
//!   with an **empty** host-function set, so every host or unbound call errors
//!   during the fold attempt and is left intact. A non-deterministic or
//!   side-effecting embedder function is therefore never speculatively executed
//!   at optimization time.
//! * **Large constants are not folded.** One optimization allocates a bounded
//!   amount of memory for folded values; a sub-expression that would exceed it is
//!   left for the evaluator, where the caller's evaluation limits apply.
//! * **Comprehensions are not folded as a whole.** Their loop body references
//!   the iteration variable, which is never a literal, so the comprehension node
//!   itself is never collapsed (its closed, pure sub-expressions still fold).
//!
//! Because folding only ever evaluates pure, deterministic builtins over
//! literal operands, the result is independent of any activation and stable
//! across runs.
//!
//! # Common-subexpression elimination
//!
//! CSE (hoisting repeated pure subexpressions via `cel.@block`/`cel.bind`) is
//! **not** implemented in this increment. Correct CSE must avoid hoisting a
//! subexpression out from behind a short-circuit or conditional — doing so would
//! eagerly evaluate it and could surface an error or unknown the original
//! program never reached, violating behavior preservation. It also must not
//! hoist a subexpression that references a comprehension iteration variable out
//! of its loop. Landing that safely is a larger change than constant folding; it
//! is intentionally deferred so the provably-safe folding pass can ship on its
//! own.

use std::cell::Cell;
use std::collections::BTreeMap;

use crate::ast::{Expr, ExprKind};
use crate::eval::{eval_expr_result_for_folding, is_scalar_value, Activation, EvalDeps};
use crate::{CheckedAst, EvalResult, HostFunctionDecl, ParsedAst};

/// A static, behavior-preserving optimizer for checked CEL expressions.
///
/// Construct one with [`Optimizer::new`], configure which passes run, and apply
/// it with [`Optimizer::optimize`]. The optimizer holds no per-expression state,
/// so a single instance can be reused across many [`CheckedAst`]s.
///
/// See the [module documentation](crate::optimize) for the behavior-preservation
/// guarantees every pass upholds.
#[derive(Debug, Clone)]
pub struct Optimizer {
    constant_folding: bool,
}

impl Default for Optimizer {
    /// Returns an optimizer with every available pass enabled — currently just
    /// constant folding.
    fn default() -> Self {
        Self {
            constant_folding: true,
        }
    }
}

impl Optimizer {
    /// Creates an optimizer with every available pass enabled.
    ///
    /// This is equivalent to [`Optimizer::default`]; today that means constant
    /// folding is on.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables or disables the constant-folding pass.
    ///
    /// When disabled, [`optimize`](Optimizer::optimize) returns the input AST
    /// unchanged. Provided so embedders can compose the optimizer with their own
    /// passes or measure folding's effect in isolation.
    #[must_use]
    pub fn with_constant_folding(mut self, enabled: bool) -> Self {
        self.constant_folding = enabled;
        self
    }

    /// Optimizes a checked AST, returning an equivalent but cheaper checked AST.
    ///
    /// The returned AST carries the same deduced output type, container,
    /// descriptor provider, and protobuf enum semantics as the input; only the
    /// expression tree is rewritten. Pass the result to
    /// [`Env::program`](crate::Env::program) (or compare against an unoptimized
    /// program) to evaluate it.
    ///
    /// With every pass disabled this is the identity function.
    #[must_use]
    pub fn optimize(&self, ast: CheckedAst) -> CheckedAst {
        if !self.constant_folding {
            return ast;
        }

        // Empty host-function set: every host or unbound call errors during the
        // fold attempt and is therefore left intact — a non-deterministic or
        // side-effecting embedder function is never executed at optimization
        // time. The descriptor is retained so deterministic builtins that
        // consult it (enum constructors, field-typed conversions) still fold.
        let host_functions: BTreeMap<String, HostFunctionDecl> = BTreeMap::new();

        let folded_expr = {
            let deps = EvalDeps::new(
                ast.container(),
                ast.descriptor(),
                ast.proto_enum_semantics(),
                &host_functions,
            );
            fold_expr(ast.expr(), deps, &Cell::new(MAX_FOLDED_BYTES))
        };

        // Reassemble a checked AST around the folded tree, preserving every
        // other field. Folding is type-preserving, so the previously deduced
        // `output_type` still describes the optimized expression.
        let source = ast.parsed().source().to_owned();
        ast.with_expr(ParsedAst::from_expr(source, folded_expr))
    }
}

/// Total memory one [`Optimizer::optimize`] call may allocate for folded
/// constants. Sub-expressions that do not fit are left for the evaluator.
const MAX_FOLDED_BYTES: u64 = 16 << 20;

/// Folds `expr` bottom-up, returning an equivalent tree with closed, pure,
/// non-erroring sub-expressions collapsed to literals.
///
/// `deps` must carry an **empty** host-function set (see [`Optimizer::optimize`])
/// so host/unbound calls error during folding and are preserved.
fn fold_expr(expr: &Expr, deps: EvalDeps<'_>, budget: &Cell<u64>) -> Expr {
    // 1. Fold children first (bottom-up).
    let rebuilt = rebuild_with_folded_children(expr, deps, budget);

    // 2. Short-circuit operators collapse structurally on already-folded
    //    operands, without evaluating the dropped branch.
    if let Some(folded) = fold_short_circuit(&rebuilt) {
        return folded;
    }

    // 3. A node is a fold candidate only when all of its direct operands are
    //    literals (the expression is closed) and the node is not itself an
    //    inherently non-constant construct (identifier / comprehension).
    if !is_fold_candidate(&rebuilt) {
        return rebuilt;
    }

    // 4. Evaluate the candidate with the real evaluator against an empty
    //    activation and empty host functions. Reusing the evaluator is what
    //    keeps folding semantically exact — no arithmetic is reimplemented here.
    //    Fold ONLY to a value `is_scalar_value` accepts; errors and unknowns
    //    leave the rebuilt node untouched (so `1 / 0` and host calls stay
    //    intact). `is_scalar_value` treats a fully-constant List/Map as scalar,
    //    so a constant aggregate like `[1, 2, 1 + 2]` folds into a single
    //    `Literal(List/Map)`; an aggregate with any non-constant element (e.g.
    //    `[1, x]`) is not a fold candidate and keeps its element nodes.
    let activation = Activation::new();
    match eval_expr_result_for_folding(&rebuilt, &activation, deps, budget) {
        EvalResult::Value(value) if is_scalar_value(&value) => {
            Expr::new(rebuilt.id, rebuilt.span, ExprKind::Literal(value))
        }
        _ => rebuilt,
    }
}

/// Rebuilds `expr` with each child sub-expression replaced by its folded form,
/// preserving the node's id and span.
fn rebuild_with_folded_children(expr: &Expr, deps: EvalDeps<'_>, budget: &Cell<u64>) -> Expr {
    let fold = |e: &Expr| fold_expr(e, deps, budget);
    let boxed = |e: &Expr| Box::new(fold_expr(e, deps, budget));
    let kind = match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => expr.kind.clone(),
        ExprKind::List(elems) => ExprKind::List(elems.iter().map(fold).collect()),
        ExprKind::OptionalListElement(inner) => ExprKind::OptionalListElement(boxed(inner)),
        ExprKind::Map(entries) => {
            ExprKind::Map(entries.iter().map(|(k, v)| (fold(k), fold(v))).collect())
        }
        ExprKind::OptionalMapEntryKey(inner) => ExprKind::OptionalMapEntryKey(boxed(inner)),
        ExprKind::Message { type_name, fields } => ExprKind::Message {
            type_name: type_name.clone(),
            fields: fields.iter().map(|(n, v)| (n.clone(), fold(v))).collect(),
        },
        ExprKind::OptionalMessageField(inner) => ExprKind::OptionalMessageField(boxed(inner)),
        ExprKind::Unary { op, expr: operand } => ExprKind::Unary {
            op: *op,
            expr: boxed(operand),
        },
        ExprKind::Binary { op, left, right } => ExprKind::Binary {
            op: *op,
            left: boxed(left),
            right: boxed(right),
        },
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => ExprKind::Conditional {
            condition: boxed(condition),
            then_expr: boxed(then_expr),
            else_expr: boxed(else_expr),
        },
        ExprKind::Index { target, index } => ExprKind::Index {
            target: boxed(target),
            index: boxed(index),
        },
        ExprKind::OptionalIndexSelector(inner) => ExprKind::OptionalIndexSelector(boxed(inner)),
        ExprKind::Select { target, field } => ExprKind::Select {
            target: boxed(target),
            field: field.clone(),
        },
        ExprKind::OptionalSelect { target, field } => ExprKind::OptionalSelect {
            target: boxed(target),
            field: field.clone(),
        },
        ExprKind::Call { name, args } => ExprKind::Call {
            name: name.clone(),
            args: args.iter().map(fold).collect(),
        },
        ExprKind::ReceiverCall { target, name, args } => ExprKind::ReceiverCall {
            target: boxed(target),
            name: name.clone(),
            args: args.iter().map(fold).collect(),
        },
        // Comprehensions are not folded as a whole (the loop body references the
        // iteration/accumulator variables, which are never literals). But every
        // child sub-expression is folded bottom-up with the same safe rules,
        // mirroring how the residual-prune pass recurses into comprehension
        // children. Any closed, pure subtree inside the loop pieces (e.g. a
        // `1 + 1` constant within a `.map`/`.filter` body) folds, while
        // iteration-variable references remain non-candidates and are preserved.
        ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => ExprKind::Comprehension {
            iter_var: iter_var.clone(),
            iter_var2: iter_var2.clone(),
            iter_range: boxed(iter_range),
            accu_var: accu_var.clone(),
            accu_init: boxed(accu_init),
            loop_condition: boxed(loop_condition),
            loop_step: boxed(loop_step),
            result: boxed(result),
        },
    };
    Expr::new(expr.id, expr.span, kind)
}

/// Applies the structural short-circuit folds for `&&`, `||`, and `?:` on a node
/// whose children are already folded, returning the collapsed expression when a
/// rule fires.
///
/// # Why only the *left* operand may be absorbing
///
/// The cardinal rule is that the optimizer must never drop the evaluation of a
/// subexpression the unoptimized program would have evaluated. CEL's `&&` and
/// `||` are **left-evaluated**: [`eval_logical_and`](crate::eval) /
/// [`eval_logical_or`](crate::eval) always evaluate the left operand first, and
/// only short-circuit (skipping the right) when the left is the absorbing literal
/// — `false` for `&&`, `true` for `||`. They do *not* short-circuit on the right:
/// when the left is an error or unknown they go on to evaluate the right
/// (CEL's commutative error/unknown absorption). Therefore:
///
/// * `false && e` → `false` and `true || e` → `true` are safe: the unoptimized
///   program evaluates the literal left, sees the absorbing value, and never
///   evaluates `e`. Collapsing to the literal drops nothing.
/// * `e && false` → `false` and `e || true` → `true` are **unsafe** and are
///   *not* applied: the unoptimized program evaluates `e` first (it may run a
///   host function, error, or be unknown), so collapsing to the literal would
///   drop `e`'s evaluation and change observable behavior. These right-absorbing
///   folds were removed for that reason.
///
/// The ternary `?:` is lazy (only the selected branch is evaluated, after the
/// condition), and the condition here is already a boolean *literal* — evaluating
/// it has no effect to drop — so selecting the taken branch verbatim is safe.
/// The untaken branch was never going to be evaluated, so dropping it is correct.
fn fold_short_circuit(expr: &Expr) -> Option<Expr> {
    let bool_literal = |e: &Expr| match &e.kind {
        ExprKind::Literal(crate::Value::Bool(b)) => Some(*b),
        _ => None,
    };
    let fold_bool =
        |b: bool| Expr::new(expr.id, expr.span, ExprKind::Literal(crate::Value::Bool(b)));

    match &expr.kind {
        ExprKind::Binary {
            op: crate::ast::BinaryOp::And,
            left,
            ..
        } => {
            // ONLY `false && e` → `false`. `e && false` is not folded: `&&`
            // evaluates the left operand first, so dropping `e` would skip its
            // (possibly side-effecting/erroring/unknown) evaluation.
            if bool_literal(left) == Some(false) {
                Some(fold_bool(false))
            } else {
                None
            }
        }
        ExprKind::Binary {
            op: crate::ast::BinaryOp::Or,
            left,
            ..
        } => {
            // ONLY `true || e` → `true`, for the symmetric reason.
            if bool_literal(left) == Some(true) {
                Some(fold_bool(true))
            } else {
                None
            }
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => match bool_literal(condition) {
            // The ternary is lazy and the condition is a literal: selecting a
            // branch returns it as-is, keeping its own id/span (the most accurate
            // provenance). The untaken branch is never evaluated either way.
            Some(true) => Some((**then_expr).clone()),
            Some(false) => Some((**else_expr).clone()),
            None => None,
        },
        _ => None,
    }
}

/// Returns `true` when `expr` is eligible for whole-node constant folding: all
/// of its direct operands are already literals and the node is not an inherently
/// non-constant construct.
///
/// Requiring literal operands is what makes the subsequent evaluation safe and
/// deterministic — there are no variables, host calls, or unevaluated subtrees
/// left to influence the result. Identifiers, optional-marker nodes, and
/// comprehensions are never candidates: an identifier is a variable reference, a
/// bare optional marker is not a standalone evaluable expression, and a
/// comprehension's body references its iteration variable.
fn is_fold_candidate(expr: &Expr) -> bool {
    match &expr.kind {
        // Already a literal — nothing to fold.
        ExprKind::Literal(_) => false,
        // Variable references and inherently non-constant constructs.
        ExprKind::Ident(_)
        | ExprKind::AbsoluteIdent(_)
        | ExprKind::Comprehension { .. }
        // Optional markers are only meaningful inside their enclosing
        // list/map/message/index node; they are not evaluable on their own.
        | ExprKind::OptionalListElement(_)
        | ExprKind::OptionalMapEntryKey(_)
        | ExprKind::OptionalMessageField(_)
        | ExprKind::OptionalIndexSelector(_) => false,
        ExprKind::List(elems) => elems.iter().all(is_literal),
        ExprKind::Map(entries) => entries.iter().all(|(k, v)| is_literal(k) && is_literal(v)),
        ExprKind::Message { fields, .. } => fields.iter().all(|(_, v)| is_literal(v)),
        ExprKind::Unary { expr, .. } => is_literal(expr),
        ExprKind::Binary { left, right, .. } => is_literal(left) && is_literal(right),
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => is_literal(condition) && is_literal(then_expr) && is_literal(else_expr),
        ExprKind::Index { target, index } => is_literal(target) && is_literal(index),
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            is_literal(target)
        }
        ExprKind::Call { args, .. } => args.iter().all(is_literal),
        ExprKind::ReceiverCall { target, args, .. } => {
            is_literal(target) && args.iter().all(is_literal)
        }
    }
}

/// Returns `true` when `expr` is a literal node.
fn is_literal(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Literal(_))
}
