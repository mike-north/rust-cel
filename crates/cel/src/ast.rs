//! Expression tree shared by the parser and evaluator.
//!
//! # Stability
//!
//! This module is **public but unstable**. The [`Expr`] tree is exposed so that
//! downstream tooling (notably the conformance harness) can construct and match
//! CEL ASTs directly, but its shape is **not** covered by semantic-versioning
//! guarantees before 1.0. Expect breaking changes — new variants, renamed or
//! restructured fields — as the parser, checker, and protobuf-conversion
//! surfaces evolve.
//!
//! # Node identity and source spans
//!
//! Every node is an [`Expr`] carrying three things:
//!
//! * [`Expr::id`] — a stable [`NodeId`] that is **unique within a single parse**
//!   and assigned in **source (pre-order) traversal order**, 1-based, matching
//!   cel-go's `parser` numbering. Ids are deterministic for identical input.
//! * [`Expr::span`] — a byte-offset [`Span`] into the original source text, used
//!   to render positioned diagnostics (`line:col`) and to populate the
//!   conformance `SourceInfo.positions` map.
//! * [`Expr::kind`] — the [`ExprKind`] describing the node itself.
//!
//! [`ExprKind`] is `#[non_exhaustive]`: it will grow new variants in future
//! releases, so external matches must include a wildcard arm. Nodes synthesized
//! after parsing (macro expansion, residual pruning) receive fresh ids; macro
//! expansion inherits the originating macro call's span on every synthesized
//! node, matching cel-go behavior.

use crate::Value;

/// Stable identifier for an [`Expr`] node.
///
/// Ids are assigned during parsing in source pre-order, are 1-based, and are
/// unique within a single parse. They are deterministic for identical input.
/// The value `0` ([`NodeId::SYNTHETIC`]) is reserved for nodes constructed
/// outside the parser (for example by the residual-prune pass) that have no
/// meaningful source identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u64);

impl NodeId {
    /// Reserved id for nodes synthesized outside the parser. Such nodes have no
    /// stable source identity, so they all share this sentinel rather than
    /// competing for parser-assigned ids.
    pub const SYNTHETIC: NodeId = NodeId(0);

    /// Returns the raw numeric id.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Half-open byte range `[start, end)` into the original source text.
///
/// Offsets are byte indices and always fall on UTF-8 character boundaries, so
/// slicing `source[span.start..span.end]` is well-defined. An [`Span::EMPTY`]
/// span (`start == end == 0`) is used for synthesized nodes that have no source
/// location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
}

/// 1-based line and column position within a source text.
///
/// `line` and `col` are both 1-based, counted in **Unicode scalar values**
/// (`char`s), not bytes — so a multibyte character advances `col` by one. This
/// matches the convention used by cel-go and cel-java diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number, counted in characters.
    pub col: u32,
}

impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

impl Span {
    /// The empty span used for nodes with no source location.
    pub const EMPTY: Span = Span { start: 0, end: 0 };

    /// Builds a span from inclusive start and exclusive end byte offsets.
    #[must_use]
    pub fn new(start: u32, end: u32) -> Self {
        Span { start, end }
    }

    /// Builds a span from `usize` byte offsets, saturating at [`u32::MAX`].
    ///
    /// CEL source texts are far smaller than 4 GiB in every supported use, so
    /// saturation cannot occur in practice; it exists only to keep this helper
    /// total.
    #[must_use]
    pub fn from_byte_range(start: usize, end: usize) -> Self {
        Span {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }

    /// Returns the inclusive start byte offset as `usize`.
    #[must_use]
    pub fn start_byte(self) -> usize {
        self.start as usize
    }

    /// Returns the exclusive end byte offset as `usize`.
    #[must_use]
    pub fn end_byte(self) -> usize {
        self.end as usize
    }

    /// Returns `true` when this is the empty span.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.start == 0 && self.end == 0
    }

    /// Converts the span's start byte offset to a 1-based [`Position`] within
    /// `source`.
    ///
    /// Line breaks are recognized at `\n`; a `\r\n` sequence is treated as a
    /// single break because the `\n` triggers the line increment and the
    /// preceding `\r` only advances the column on its own line. Column counting
    /// is in `char`s, so byte offsets that land on a multibyte boundary still
    /// produce the correct visual column. A byte offset past the end of
    /// `source` is clamped to the end.
    #[must_use]
    pub fn start_position(self, source: &str) -> Position {
        byte_offset_to_position(source, self.start_byte())
    }
}

/// Converts a byte offset into a 1-based [`Position`] within `source`.
///
/// `line` and `col` are 1-based and counted in characters. The offset is
/// clamped to `source.len()`; offsets that do not fall on a character boundary
/// are rounded down to the start of the character that contains them.
#[must_use]
pub fn byte_offset_to_position(source: &str, offset: usize) -> Position {
    let target = offset.min(source.len());
    let mut line = 1u32;
    let mut col = 1u32;
    for (idx, ch) in source.char_indices() {
        if idx >= target {
            break;
        }
        // If `target` falls inside this multi-byte character (i.e. after the
        // char's start byte but before the next char's start byte), round down
        // to the char's start: stop without counting this character.
        if idx + ch.len_utf8() > target {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    Position { line, col }
}

/// A CEL expression node: a stable [`NodeId`], a source [`Span`], and the
/// node's [`ExprKind`].
///
/// This is the Rust-native representation produced by the parser and consumed
/// by the evaluator, checker, and protobuf-conversion surfaces. It is not yet a
/// stable replacement for `cel.expr.Expr`; compatibility code should translate
/// it explicitly.
///
/// # Equality
///
/// [`PartialEq`] compares **structure only** — the [`kind`](Expr::kind) and,
/// transitively, the kinds of all children — and deliberately ignores
/// [`id`](Expr::id) and [`span`](Expr::span). Two trees that describe the same
/// expression compare equal even when parsed from different source text (so
/// they carry different ids and spans). This is what callers want when
/// comparing parsed/expanded/residual ASTs: ids and spans are positional
/// metadata, not part of the expression's meaning. Compare the `id`/`span`
/// fields directly when positional identity matters.
#[derive(Debug, Clone)]
pub struct Expr {
    /// Stable per-parse node identity (see module docs).
    pub id: NodeId,
    /// Source byte span this node was parsed from.
    pub span: Span,
    /// The node itself.
    pub kind: ExprKind,
}

impl PartialEq for Expr {
    /// Structural equality: compares [`kind`](Expr::kind) only, ignoring `id`
    /// and `span`. See the type-level documentation for the rationale.
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Expr {
    /// Builds a node with an explicit id and span.
    #[must_use]
    pub fn new(id: NodeId, span: Span, kind: ExprKind) -> Self {
        Expr { id, span, kind }
    }

    /// Builds a node with no source identity ([`NodeId::SYNTHETIC`]) and the
    /// empty span.
    ///
    /// Used by passes that construct nodes after parsing (residual pruning,
    /// test fixtures) where a parser-assigned id and span are unavailable.
    #[must_use]
    pub fn synthetic(kind: ExprKind) -> Self {
        Expr {
            id: NodeId::SYNTHETIC,
            span: Span::EMPTY,
            kind,
        }
    }

    /// Returns the node's kind.
    #[must_use]
    pub fn kind(&self) -> &ExprKind {
        &self.kind
    }
}

/// The shape of a CEL expression node, independent of its identity and span.
///
/// This enum is `#[non_exhaustive]`: it will grow new variants in future
/// releases, so external matches must include a wildcard arm.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ExprKind {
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
// • `Expr` carries its children inside `Expr::kind`; the iterative teardown
//   drains those children. Every `ExprKind` variant is matched explicitly (no
//   wildcard) so the compiler rejects future additions that carry `Expr`
//   children — failing to compile is better than silently leaving children to
//   the recursive default destructor.
// • For each `Box<Expr>` child we replace the *inner* `Expr` value with a cheap
//   leaf sentinel (`synthetic(Literal(Null))`) via
//   `mem::replace(child.as_mut(), …)`, moving the original `Expr` onto the
//   worklist. The existing `Box` allocation stays put — no new `Box` is
//   allocated during teardown. The leaf left behind contributes zero additional
//   stack depth when its `Box` is dropped.
// • `Vec<Expr>` / `Vec<(Expr, Expr)>` children are drained with `mem::take`,
//   which leaves an empty (non-allocating) `Vec` behind.
// • A single `Vec<Expr>` worklist is reused for the whole tree; the only
//   allocations are that worklist's capacity growth.
// • `Clone` and `PartialEq` continue to use the compiler-generated impls.
// ---------------------------------------------------------------------------

impl Drop for Expr {
    fn drop(&mut self) {
        let mut worklist: Vec<Expr> = Vec::new();
        drain_children(&mut self.kind, &mut worklist);

        while let Some(mut node) = worklist.pop() {
            drain_children(&mut node.kind, &mut worklist);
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
    // Build the leaf without going through `Expr::synthetic` so this stays a
    // single, allocation-free construction even if `synthetic` grows logic.
    Expr {
        id: NodeId::SYNTHETIC,
        span: Span::EMPTY,
        kind: ExprKind::Literal(Value::Null),
    }
}

/// Drains all `Expr`-bearing children of `kind` into `worklist`, replacing
/// each with a cheap leaf sentinel so the compiler-generated drop of the
/// node's fields contributes zero additional call-stack depth.
///
/// Every variant of [`ExprKind`] is listed explicitly so the compiler will
/// reject a missing arm when new variants are added, preventing them from
/// accidentally escaping the iterative guard.
fn drain_children(kind: &mut ExprKind, worklist: &mut Vec<Expr>) {
    match kind {
        // --- leaf variants: no Expr children ---
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}

        // --- single Box<Expr> ---
        ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child) => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }
        ExprKind::Unary { expr: child, .. } => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }
        ExprKind::Select { target: child, .. } | ExprKind::OptionalSelect { target: child, .. } => {
            worklist.push(std::mem::replace(child.as_mut(), leaf()));
        }

        // --- two Box<Expr> ---
        ExprKind::Binary { left, right, .. } => {
            worklist.push(std::mem::replace(left.as_mut(), leaf()));
            worklist.push(std::mem::replace(right.as_mut(), leaf()));
        }
        ExprKind::Index { target, index } => {
            worklist.push(std::mem::replace(target.as_mut(), leaf()));
            worklist.push(std::mem::replace(index.as_mut(), leaf()));
        }

        // --- three Box<Expr> ---
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            worklist.push(std::mem::replace(condition.as_mut(), leaf()));
            worklist.push(std::mem::replace(then_expr.as_mut(), leaf()));
            worklist.push(std::mem::replace(else_expr.as_mut(), leaf()));
        }

        // --- Vec<Expr> ---
        ExprKind::List(values) => {
            worklist.extend(std::mem::take(values));
        }
        ExprKind::Call { args, .. } => {
            worklist.extend(std::mem::take(args));
        }

        // --- Vec<(Expr, Expr)> ---
        ExprKind::Map(entries) => {
            for (k, v) in std::mem::take(entries) {
                worklist.push(k);
                worklist.push(v);
            }
        }

        // --- Vec<(String, Expr)> ---
        ExprKind::Message { fields, .. } => {
            for (_, v) in std::mem::take(fields) {
                worklist.push(v);
            }
        }

        // --- Box<Expr> + Vec<Expr> ---
        ExprKind::ReceiverCall { target, args, .. } => {
            worklist.push(std::mem::replace(target.as_mut(), leaf()));
            worklist.extend(std::mem::take(args));
        }

        // --- five Box<Expr> ---
        ExprKind::Comprehension {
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
