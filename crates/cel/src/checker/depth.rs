//! Checker recursion depth guard (S3).
//!
//! The recursive type-inference walk has no depth bound by default, so an
//! adversarial AST constructed programmatically (bypassing the parser's own
//! 32-level cap) can overflow the native stack inside `infer_type`. We bound
//! the walk at `MAX_CHECKER_AST_DEPTH = 200`, matching the proto-AST
//! conversion limit so any AST that arrives via the protobuf path can also be
//! type-checked without tripping the guard.
//!
//! Implementation: a thread-local `Cell<u32>` incremented at every `infer_type`
//! entry and decremented on return via [`CheckerFrame`] (a RAII guard). No
//! signature change to `infer_type` is needed, and the guard is zero-overhead
//! when depth is within bounds.
//!
//! `Env::check` (and therefore `compile_ast` / `compile`) runs a fast
//! dedicated depth walk that returns a graceful `CelErrorKind::Check` error
//! before any recursive AST traversal. `compile_unchecked_ast` skips the full
//! check pass by design, but runs the same depth walk up front before its
//! unbounded import/JSON-field rewrites, so it too returns a graceful error
//! instead of overflowing the stack on a deeply nested AST. `infer_type` retains
//! its own thread-local short-circuit (returning `Type::Dyn` at the limit) as a
//! defense in depth.

use std::cell::Cell;

use crate::ast::{Expr, ExprKind};
use crate::{ErrorSet, Result};

/// Maximum AST nesting depth accepted by the checker's type-inference walk.
///
/// Chosen to match the proto-AST conversion cap (200) so any AST accepted by
/// that path can also be type-checked without tripping this guard. The parser's
/// own cap (32) is much lower, so source-parsed ASTs are never near this limit.
pub const MAX_CHECKER_AST_DEPTH: u32 = 200;

thread_local! {
    /// Live checker recursion depth for the current thread. Incremented on
    /// entry to `infer_type`, decremented on return via [`CheckerFrame`].
    static CHECKER_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// RAII guard that decrements [`CHECKER_DEPTH`] when an `infer_type` frame
/// returns, keeping the counter balanced across early-return paths.
pub(crate) struct CheckerFrame;

impl Drop for CheckerFrame {
    fn drop(&mut self) {
        CHECKER_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Enters one checker recursion frame. Returns `Some(CheckerFrame)` when
/// within the depth limit; `None` when the limit is already reached (the
/// caller should short-circuit to `Type::Dyn` without recursing further).
pub(crate) fn enter_checker_frame() -> Option<CheckerFrame> {
    CHECKER_DEPTH.with(|d| {
        let next = d.get().checked_add(1)?;
        if next > MAX_CHECKER_AST_DEPTH {
            return None;
        }
        d.set(next);
        Some(CheckerFrame)
    })
}

/// Walks `expr` and returns a check error if its nesting depth exceeds
/// [`MAX_CHECKER_AST_DEPTH`]. Called from [`crate::Env::check`] before the
/// type-inference pass so callers of the checked path receive a recoverable
/// [`crate::CelErrorKind::Check`] error rather than a silent `Type::Dyn` degradation.
pub(crate) fn validate_checker_ast_depth(expr: &Expr, depth: u32) -> Result<()> {
    if depth > MAX_CHECKER_AST_DEPTH {
        return Err(ErrorSet::check(format!(
            "checker recursion limit exceeded: AST nesting depth exceeds maximum {}",
            MAX_CHECKER_AST_DEPTH
        )));
    }
    let next = depth + 1;
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Ok(()),
        ExprKind::List(values) => {
            for v in values {
                validate_checker_ast_depth(v, next)?;
            }
            Ok(())
        }
        ExprKind::OptionalListElement(v)
        | ExprKind::OptionalMapEntryKey(v)
        | ExprKind::OptionalMessageField(v)
        | ExprKind::OptionalIndexSelector(v) => validate_checker_ast_depth(v, next),
        ExprKind::Map(entries) => {
            for (k, v) in entries {
                validate_checker_ast_depth(k, next)?;
                validate_checker_ast_depth(v, next)?;
            }
            Ok(())
        }
        ExprKind::Message { fields, .. } => {
            for (_, v) in fields {
                validate_checker_ast_depth(v, next)?;
            }
            Ok(())
        }
        ExprKind::Unary { expr, .. } => validate_checker_ast_depth(expr, next),
        ExprKind::Binary { left, right, .. } => {
            validate_checker_ast_depth(left, next)?;
            validate_checker_ast_depth(right, next)
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_checker_ast_depth(condition, next)?;
            validate_checker_ast_depth(then_expr, next)?;
            validate_checker_ast_depth(else_expr, next)
        }
        ExprKind::Index { target, index } => {
            validate_checker_ast_depth(target, next)?;
            validate_checker_ast_depth(index, next)
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            validate_checker_ast_depth(target, next)
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                validate_checker_ast_depth(a, next)?;
            }
            Ok(())
        }
        ExprKind::ReceiverCall { target, args, .. } => {
            validate_checker_ast_depth(target, next)?;
            for a in args {
                validate_checker_ast_depth(a, next)?;
            }
            Ok(())
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            validate_checker_ast_depth(iter_range, next)?;
            validate_checker_ast_depth(accu_init, next)?;
            validate_checker_ast_depth(loop_condition, next)?;
            validate_checker_ast_depth(loop_step, next)?;
            validate_checker_ast_depth(result, next)
        }
    }
}
