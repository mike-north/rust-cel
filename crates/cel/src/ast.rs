//! Expression tree shared by the parser and evaluator.
//!
//! # Stability
//!
//! This module is **public but unstable**. The [`Expr`] tree is exposed so that
//! downstream tooling (notably the conformance harness) can construct and match
//! CEL ASTs directly, but its shape is **not** covered by semantic-versioning
//! guarantees before 1.0. Expect breaking changes — new variants, renamed or
//! restructured fields — as the parser, checker, and protobuf-conversion
//! surfaces evolve. [`Expr`] is `#[non_exhaustive]`, so downstream matches must
//! include a wildcard arm. Compatibility layers should translate between this
//! tree and `cel.expr.Expr` explicitly rather than relying on a stable mapping.

use crate::Value;

/// Rust-native CEL expression tree produced by the parser.
///
/// This representation mirrors CEL syntax closely enough for evaluation and
/// conformance-service protobuf conversion. It is not yet a stable replacement
/// for `cel.expr.Expr`; compatibility code should translate it explicitly.
///
/// This enum is `#[non_exhaustive]`: it will grow new variants in future
/// releases, so external matches must include a wildcard arm.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Expr {
    /// Primitive CEL literal.
    Literal(Value),
    /// Unqualified identifier.
    Ident(String),
    /// Identifier rooted at the absolute namespace, spelled with a leading dot
    /// in CEL source.
    AbsoluteIdent(String),
    /// List literal elements.
    List(Vec<Expr>),
    /// Marker for CEL's optional list element syntax, `?expr`.
    ///
    /// The evaluator unwraps present optionals and omits absent ones while
    /// evaluating list literals.
    OptionalListElement(Box<Expr>),
    /// Map literal entries.
    Map(Vec<(Expr, Expr)>),
    /// Marker for CEL's optional map entry syntax, `{?key: value}`.
    ///
    /// The marker belongs to the whole entry; the evaluator uses it to omit
    /// entries whose value expression evaluates to optional.none().
    OptionalMapEntryKey(Box<Expr>),
    /// Descriptor-free CEL message literal.
    ///
    /// Message literals preserve the type name and explicit field initializers
    /// so evaluator slices can prove CEL grammar and field-selection behavior
    /// before protobuf descriptors land.
    Message {
        /// CEL type name as spelled after parser qualification.
        type_name: String,
        /// Explicit field initializers in source order.
        fields: Vec<(String, Expr)>,
    },
    /// Marker for CEL's optional message field syntax, `Type{?field: value}`.
    ///
    /// Present optionals initialize the field with their unwrapped value;
    /// absent optionals omit the field.
    OptionalMessageField(Box<Expr>),
    /// Unary operator expression.
    Unary {
        /// Operator applied to `expr`.
        op: UnaryOp,
        /// Operand expression.
        expr: Box<Expr>,
    },
    /// Binary operator expression.
    Binary {
        /// Operator applied to `left` and `right`.
        op: BinaryOp,
        /// Left-hand operand.
        left: Box<Expr>,
        /// Right-hand operand.
        right: Box<Expr>,
    },
    /// Ternary conditional expression.
    Conditional {
        /// Condition expression.
        condition: Box<Expr>,
        /// Expression evaluated when the condition is true.
        then_expr: Box<Expr>,
        /// Expression evaluated when the condition is false.
        else_expr: Box<Expr>,
    },
    /// Index operation, including optional-index markers in `index`.
    Index {
        /// Indexed value.
        target: Box<Expr>,
        /// Index value or `OptionalIndexSelector`.
        index: Box<Expr>,
    },
    /// Marker for CEL's optional index syntax, `target[?index]`.
    OptionalIndexSelector(Box<Expr>),
    /// Field selection.
    Select {
        /// Selected value.
        target: Box<Expr>,
        /// Field name.
        field: String,
    },
    /// CEL optional field selection syntax, `target.?field`.
    ///
    /// Optional selection returns an optional value instead of failing when the
    /// field is absent.
    OptionalSelect {
        /// Selected value.
        target: Box<Expr>,
        /// Field name.
        field: String,
    },
    /// Function call.
    Call {
        /// Function name.
        name: String,
        /// Positional call arguments.
        args: Vec<Expr>,
    },
    /// Receiver-style function call.
    ReceiverCall {
        /// Receiver target.
        target: Box<Expr>,
        /// Function name.
        name: String,
        /// Positional call arguments after the receiver.
        args: Vec<Expr>,
    },
    /// Canonical CEL comprehension loop produced by macro expansion.
    ///
    /// This mirrors `cel.expr.Expr.Comprehension` so compatibility layers can
    /// execute inbound protobuf ASTs even before the native parser starts
    /// emitting canonical comprehension nodes itself.
    Comprehension {
        /// First iteration variable. For single-variable comprehensions this
        /// is the list element or map key.
        iter_var: String,
        /// Optional second iteration variable used by v2 comprehensions. For
        /// lists this is paired with the element index; for maps it is paired
        /// with the map value.
        iter_var2: Option<String>,
        /// Range expression producing the list or map being iterated.
        iter_range: Box<Expr>,
        /// Accumulator variable name.
        accu_var: String,
        /// Initial accumulator value.
        accu_init: Box<Expr>,
        /// Loop condition checked before each step.
        loop_condition: Box<Expr>,
        /// Expression producing the next accumulator value.
        loop_step: Box<Expr>,
        /// Final result expression evaluated after iteration.
        result: Box<Expr>,
    },
}

// ---------------------------------------------------------------------------
// Iterative `Drop` for `Expr` (S3 — deep-AST stack-overflow hardening).
//
// Without a custom `Drop`, the compiler-generated destructor recurses once per
// node: dropping a 1 000 000-deep unary-negation chain overflows the native
// stack even if the tree was never evaluated. The worklist loop below drives
// destruction from the heap instead.
//
// Design notes
// ────────────
// • Every variant is matched explicitly (no wildcard) so the compiler rejects
//   future additions that carry `Expr` children — failing to compile is better
//   than silently leaving children to the recursive default destructor.
// • For each `Box<Expr>` child we replace the *inner* `Expr` value with a cheap
//   leaf sentinel (`Literal(Null)`) via `mem::replace(child.as_mut(), …)`,
//   moving the original `Expr` onto the worklist. The existing `Box` allocation
//   stays put — no new `Box` is allocated during teardown. The leaf left behind
//   contributes zero additional stack depth when its `Box` is dropped.
// • `Vec<Expr>` / `Vec<(Expr, Expr)>` children are drained with `mem::take`,
//   which leaves an empty (non-allocating) `Vec` behind.
// • A single `Vec<Expr>` worklist is reused for the whole tree; the only
//   allocations are that worklist's capacity growth.
// • `Clone` and `PartialEq` continue to use the compiler-generated impls.
// ---------------------------------------------------------------------------

impl Drop for Expr {
    fn drop(&mut self) {
        let mut worklist: Vec<Expr> = Vec::new();
        drain_children(self, &mut worklist);

        while let Some(mut node) = worklist.pop() {
            drain_children(&mut node, &mut worklist);
            // `node` (now holding only leaf sentinels) drops here — O(1) stack.
        }
    }
}

/// A cheap leaf `Expr` swapped into a `Box<Expr>` child (via
/// `mem::replace(child.as_mut(), leaf())`) before moving the original child onto
/// the worklist. This reuses the child's existing `Box` allocation rather than
/// allocating a new one, and dropping a `Literal(Null)` touches no further heap.
#[inline]
fn leaf() -> Expr {
    Expr::Literal(Value::Null)
}

/// Drains all `Expr`-bearing children of `node` into `worklist`, replacing
/// each with a cheap leaf sentinel so the compiler-generated drop of `node`'s
/// fields contributes zero additional call-stack depth.
///
/// Every variant of `Expr` is listed explicitly so the compiler will reject a
/// missing arm when new variants are added, preventing them from accidentally
/// escaping the iterative guard.
fn drain_children(node: &mut Expr, worklist: &mut Vec<Expr>) {
    match node {
        // --- leaf variants: no Expr children ---
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => {}

        // --- single Box<Expr> ---
        Expr::OptionalListElement(child)
        | Expr::OptionalMapEntryKey(child)
        | Expr::OptionalMessageField(child)
        | Expr::OptionalIndexSelector(child) => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }
        Expr::Unary { expr: child, .. } => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }
        Expr::Select { target: child, .. } | Expr::OptionalSelect { target: child, .. } => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }

        // --- two Box<Expr> ---
        Expr::Binary { left, right, .. } => {
            worklist.push(std::mem::replace(left.as_mut(), leaf()));
            worklist.push(std::mem::replace(right.as_mut(), leaf()));
        }
        Expr::Index { target, index } => {
            worklist.push(std::mem::replace(target.as_mut(), leaf()));
            worklist.push(std::mem::replace(index.as_mut(), leaf()));
        }

        // --- three Box<Expr> ---
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            worklist.push(std::mem::replace(condition.as_mut(), leaf()));
            worklist.push(std::mem::replace(then_expr.as_mut(), leaf()));
            worklist.push(std::mem::replace(else_expr.as_mut(), leaf()));
        }

        // --- Vec<Expr> ---
        Expr::List(values) => {
            worklist.extend(std::mem::take(values));
        }
        Expr::Call { args, .. } => {
            worklist.extend(std::mem::take(args));
        }

        // --- Vec<(Expr, Expr)> ---
        Expr::Map(entries) => {
            for (k, v) in std::mem::take(entries) {
                worklist.push(k);
                worklist.push(v);
            }
        }

        // --- Vec<(String, Expr)> ---
        Expr::Message { fields, .. } => {
            for (_, v) in std::mem::take(fields) {
                worklist.push(v);
            }
        }

        // --- Box<Expr> + Vec<Expr> ---
        Expr::ReceiverCall { target, args, .. } => {
            worklist.push(std::mem::replace(target.as_mut(), leaf()));
            worklist.extend(std::mem::take(args));
        }

        // --- five Box<Expr> ---
        Expr::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            worklist.push(std::mem::replace(iter_range.as_mut(), leaf()));
            worklist.push(std::mem::replace(accu_init.as_mut(), leaf()));
            worklist.push(std::mem::replace(loop_condition.as_mut(), leaf()));
            worklist.push(std::mem::replace(loop_step.as_mut(), leaf()));
            worklist.push(std::mem::replace(result.as_mut(), leaf()));
        }
    }
}

/// Unary operators supported by the native parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// Logical negation, `!expr`.
    Not,
    /// Numeric negation, `-expr`.
    Neg,
}

/// Binary operators supported by the native parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// Logical or, `left || right`.
    Or,
    /// Logical and, `left && right`.
    And,
    /// Equality, `left == right`.
    Eq,
    /// Inequality, `left != right`.
    Ne,
    /// Less-than comparison, `left < right`.
    Lt,
    /// Less-than-or-equal comparison, `left <= right`.
    Le,
    /// Greater-than comparison, `left > right`.
    Gt,
    /// Greater-than-or-equal comparison, `left >= right`.
    Ge,
    /// CEL membership, `left in right`.
    In,
    /// Addition, `left + right`.
    Add,
    /// Subtraction, `left - right`.
    Sub,
    /// Multiplication, `left * right`.
    Mul,
    /// Division, `left / right`.
    Div,
    /// Remainder, `left % right`.
    Rem,
}
