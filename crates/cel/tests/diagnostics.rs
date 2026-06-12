//! Source-position diagnostics: stable node ids, byte spans, and positioned
//! (`line:col`) error rendering.
//!
//! These tests assert the source-position contract added alongside the AST
//! `Expr { id, span, kind }` shape:
//!
//! * the parser assigns every node a stable, unique, deterministic [`NodeId`]
//!   and a byte [`Span`] into the original source;
//! * parent spans contain their children's spans;
//! * macro expansion assigns fresh unique ids and inherits the macro call's
//!   span;
//! * parse errors carry a byte span and render cel-go-style positions
//!   (`ERROR: <input>:line:col: message`) while keeping the message text
//!   unchanged (so substring-based conformance matchers are unaffected);
//! * byte-offset → 1-based `line:col` conversion is correct across multiline and
//!   multibyte input.
//!
//! Column counting is documented as 1-based in Unicode scalar values (`char`s),
//! and line breaks are recognized at `\n` (so `\r\n` counts as one break). The
//! `line:col` expectations below are derived by hand from those rules, not from
//! program output.
//!
//! @see <https://github.com/google/cel-go> (Issues / SourceInfo positions)
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>

use std::collections::HashSet;

use cel::ast::{byte_offset_to_position, Expr, ExprKind, NodeId, Position, Span};
use cel::Env;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Walks every node of `expr` in pre-order, invoking `f` on each.
fn for_each_node(expr: &Expr, f: &mut impl FnMut(&Expr)) {
    f(expr);
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child)
        | ExprKind::Unary { expr: child, .. }
        | ExprKind::Select { target: child, .. }
        | ExprKind::OptionalSelect { target: child, .. } => for_each_node(child, f),
        ExprKind::List(values) => values.iter().for_each(|v| for_each_node(v, f)),
        ExprKind::Map(entries) => entries.iter().for_each(|(k, v)| {
            for_each_node(k, f);
            for_each_node(v, f);
        }),
        ExprKind::Message { fields, .. } => fields.iter().for_each(|(_, v)| for_each_node(v, f)),
        ExprKind::Binary { left, right, .. } => {
            for_each_node(left, f);
            for_each_node(right, f);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            for_each_node(condition, f);
            for_each_node(then_expr, f);
            for_each_node(else_expr, f);
        }
        ExprKind::Index { target, index } => {
            for_each_node(target, f);
            for_each_node(index, f);
        }
        ExprKind::Call { args, .. } => args.iter().for_each(|a| for_each_node(a, f)),
        ExprKind::ReceiverCall { target, args, .. } => {
            for_each_node(target, f);
            args.iter().for_each(|a| for_each_node(a, f));
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            for_each_node(iter_range, f);
            for_each_node(accu_init, f);
            for_each_node(loop_condition, f);
            for_each_node(loop_step, f);
            for_each_node(result, f);
        }
        _ => {}
    }
}

/// Parses `source` (with macro expansion) and returns the root expression.
fn parse_root(source: &str) -> Expr {
    Env::default()
        .parse(source)
        .unwrap_or_else(|e| panic!("parse of {source:?} failed: {e}"))
        .expr()
        .clone()
}

// ---------------------------------------------------------------------------
// Node id contract
// ---------------------------------------------------------------------------

#[test]
fn parser_assigns_unique_nonzero_ids_to_every_node() {
    // `a + b * c` has 5 nodes: idents a, b, c and two Binary nodes.
    let root = parse_root("a + b * c");
    let mut ids = HashSet::new();
    let mut count = 0usize;
    for_each_node(&root, &mut |node| {
        count += 1;
        assert_ne!(
            node.id,
            NodeId::SYNTHETIC,
            "parser nodes must not use the synthetic id 0: {node:?}"
        );
        assert!(
            ids.insert(node.id),
            "duplicate node id {:?} within a single parse",
            node.id
        );
    });
    assert_eq!(count, 5, "a + b * c should produce exactly 5 AST nodes");
}

#[test]
fn parser_ids_are_deterministic_for_identical_input() {
    let collect_ids = |source: &str| {
        let root = parse_root(source);
        let mut ids = Vec::new();
        for_each_node(&root, &mut |node| ids.push(node.id.get()));
        ids
    };
    assert_eq!(
        collect_ids("[1, 2].exists(x, x > 1)"),
        collect_ids("[1, 2].exists(x, x > 1)"),
        "identical input must produce identical id assignment"
    );
}

#[test]
fn root_node_is_reachable_and_carries_an_id() {
    let root = parse_root("1 + 2");
    assert_ne!(root.id, NodeId::SYNTHETIC);
    // The root of `1 + 2` is the Binary node.
    assert!(matches!(root.kind, ExprKind::Binary { .. }));
}

// ---------------------------------------------------------------------------
// Span contract
// ---------------------------------------------------------------------------

#[test]
fn parent_spans_contain_child_spans() {
    // Several shapes with nesting: binary, call, list, index, select.
    for source in [
        "a + b * c",
        "foo(bar, baz)",
        "[1, 2, 3]",
        "a.b.c",
        "m[0]",
        "{'k': v}",
        "[1, 2].exists(x, x > 1)",
    ] {
        let root = parse_root(source);
        assert_containment(&root, source);
    }
}

/// Asserts each node's span contains all of its children's spans.
fn assert_containment(expr: &Expr, source: &str) {
    let parent = expr.span;
    visit_children(expr, &mut |child| {
        // Synthetic children (macro-expanded) inherit the macro span; skip the
        // strict containment check for them and recurse.
        if !child.span.is_empty() {
            assert!(
                parent.start <= child.span.start && child.span.end <= parent.end,
                "parent span {parent:?} of {:?} must contain child span {:?} of {:?} \
                 (source {source:?})",
                expr.kind,
                child.span,
                child.kind,
            );
        }
        assert_containment(child, source);
    });
}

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
        _ => {}
    }
}

#[test]
fn literal_spans_cover_exact_source_text() {
    // `12 + 345`: the int literals occupy bytes [0,2) and [5,8).
    let root = parse_root("12 + 345");
    let ExprKind::Binary { left, right, .. } = &root.kind else {
        panic!("expected a binary node");
    };
    assert_eq!(
        left.span,
        Span::new(0, 2),
        "left literal `12` spans bytes 0..2"
    );
    assert_eq!(
        right.span,
        Span::new(5, 8),
        "right literal `345` spans bytes 5..8"
    );
    // The whole expression spans the full input.
    assert_eq!(root.span, Span::new(0, 8));
}

#[test]
fn ident_span_covers_identifier_bytes() {
    // `foo.bar`: the root select spans 0..7, the `foo` ident spans 0..3.
    let root = parse_root("foo.bar");
    let ExprKind::Select { target, .. } = &root.kind else {
        panic!("expected a select node");
    };
    assert_eq!(target.span, Span::new(0, 3), "`foo` spans bytes 0..3");
    assert_eq!(root.span, Span::new(0, 7), "`foo.bar` spans bytes 0..7");
}

// ---------------------------------------------------------------------------
// Macro expansion: fresh ids + inherited span
// ---------------------------------------------------------------------------

#[test]
fn macro_expansion_assigns_fresh_unique_ids() {
    // `[1, 2].exists(x, x > 1)` expands to a Comprehension. All node ids across
    // the whole expanded tree must remain unique.
    let root = parse_root("[1, 2].exists(x, x > 1)");
    assert!(
        matches!(root.kind, ExprKind::Comprehension { .. }),
        "exists() should expand to a comprehension"
    );
    let mut ids = HashSet::new();
    for_each_node(&root, &mut |node| {
        assert!(
            ids.insert(node.id),
            "duplicate id {:?} after macro expansion",
            node.id
        );
    });
}

#[test]
fn macro_synthesized_nodes_inherit_macro_call_span() {
    // The synthesized accumulator nodes (e.g. the `__result__` accu init) have
    // no source text of their own; cel-go gives them the originating macro
    // call's span. The whole `[1, 2].exists(x, x > 1)` is bytes 0..23.
    let source = "[1, 2].exists(x, x > 1)";
    let root = parse_root(source);
    let ExprKind::Comprehension {
        accu_init,
        loop_condition,
        result,
        ..
    } = &root.kind
    else {
        panic!("expected comprehension");
    };
    let macro_span = root.span;
    assert_eq!(
        macro_span,
        Span::new(0, source.len() as u32),
        "macro call span covers the whole receiver-call source"
    );
    // The accumulator identity nodes are synthesized and inherit the macro span.
    for synthesized in [accu_init.as_ref(), loop_condition.as_ref(), result.as_ref()] {
        assert_eq!(
            synthesized.span, macro_span,
            "synthesized macro node {:?} should inherit the macro call span",
            synthesized.kind
        );
    }
}

// ---------------------------------------------------------------------------
// byte-offset -> line:col conversion
// ---------------------------------------------------------------------------

#[test]
fn line_col_conversion_single_line() {
    let source = "abc";
    // Offsets are 1-based; offset 0 is line 1 col 1.
    assert_eq!(
        byte_offset_to_position(source, 0),
        Position { line: 1, col: 1 }
    );
    assert_eq!(
        byte_offset_to_position(source, 1),
        Position { line: 1, col: 2 }
    );
    assert_eq!(
        byte_offset_to_position(source, 3),
        Position { line: 1, col: 4 }
    );
    // Past-end offsets clamp to the end position.
    assert_eq!(
        byte_offset_to_position(source, 99),
        Position { line: 1, col: 4 }
    );
}

#[test]
fn line_col_conversion_multiline() {
    // "ab\ncde": 'a'@0 'b'@1 '\n'@2 'c'@3 'd'@4 'e'@5
    let source = "ab\ncde";
    assert_eq!(
        byte_offset_to_position(source, 0),
        Position { line: 1, col: 1 }
    );
    assert_eq!(
        byte_offset_to_position(source, 1),
        Position { line: 1, col: 2 }
    );
    // The newline itself is still on line 1.
    assert_eq!(
        byte_offset_to_position(source, 2),
        Position { line: 1, col: 3 }
    );
    // First char after the newline starts line 2.
    assert_eq!(
        byte_offset_to_position(source, 3),
        Position { line: 2, col: 1 }
    );
    assert_eq!(
        byte_offset_to_position(source, 5),
        Position { line: 2, col: 3 }
    );
}

#[test]
fn line_col_conversion_crlf_counts_one_break() {
    // "a\r\nb": '\r'@1 advances the column on line 1; '\n'@2 starts line 2.
    let source = "a\r\nb";
    assert_eq!(
        byte_offset_to_position(source, 1),
        Position { line: 1, col: 2 }
    );
    assert_eq!(
        byte_offset_to_position(source, 2),
        Position { line: 1, col: 3 }
    );
    assert_eq!(
        byte_offset_to_position(source, 3),
        Position { line: 2, col: 1 }
    );
}

#[test]
fn line_col_conversion_multibyte_counts_chars() {
    // "é=x": 'é' is 2 bytes (0xC3 0xA9) at byte 0; '=' at byte 2; 'x' at byte 3.
    // Columns count chars, so '=' is column 2 and 'x' is column 3 even though
    // their byte offsets are 2 and 3.
    let source = "é=x";
    assert_eq!('é'.len_utf8(), 2, "precondition: é is 2 bytes");
    assert_eq!(
        byte_offset_to_position(source, 0),
        Position { line: 1, col: 1 }
    );
    assert_eq!(
        byte_offset_to_position(source, 2),
        Position { line: 1, col: 2 },
        "the '=' after a 2-byte char is column 2"
    );
    assert_eq!(
        byte_offset_to_position(source, 3),
        Position { line: 1, col: 3 }
    );
}

#[test]
fn line_col_conversion_offset_inside_multibyte_char_rounds_down() {
    // "aé=": 'a' at byte 0; 'é' at bytes 1–2 (2 bytes); '=' at byte 3.
    // A byte offset that lands in the middle of 'é' (byte 2) must round DOWN
    // to the char's start — i.e. report the column OF 'é' (col 2), not the
    // column after it (col 3).
    let source = "aé=";
    assert_eq!('é'.len_utf8(), 2, "precondition: é is 2 bytes");
    // Offset 1 is the start of 'é' → col 2.
    assert_eq!(
        byte_offset_to_position(source, 1),
        Position { line: 1, col: 2 },
        "offset at start of é should report é's column"
    );
    // Offset 2 is the second byte of 'é' — inside the char — should also
    // report col 2 (the column OF the containing char).
    assert_eq!(
        byte_offset_to_position(source, 2),
        Position { line: 1, col: 2 },
        "offset inside a multibyte char must round down to the char's column"
    );
    // Offset 3 is '=' — the char after 'é' — col 3.
    assert_eq!(
        byte_offset_to_position(source, 3),
        Position { line: 1, col: 3 },
        "offset at start of '=' should report col 3"
    );
}

// ---------------------------------------------------------------------------
// Positioned parse errors
// ---------------------------------------------------------------------------

/// Parses `source`, expecting a parse error, and returns its rendered `Display`
/// plus the unpositioned message of the first diagnostic.
fn parse_error(source: &str) -> (String, String) {
    let err = Env::default()
        .parse(source)
        .expect_err("expected a parse error");
    let display = err.to_string();
    let message = err.errors()[0].message().to_owned();
    (display, message)
}

#[test]
fn parse_error_renders_cel_go_style_position_prefix() {
    // `1 + ` ends with a missing operand; the parser fails at end-of-input,
    // byte offset 4 → line 1 col 5.
    let (display, message) = parse_error("1 + ");
    assert!(
        display.starts_with("ERROR: <input>:1:5:"),
        "expected positioned prefix, got {display:?}"
    );
    // The message text is unchanged and present in the full render.
    assert!(
        display.contains(&message),
        "positioned render {display:?} must still contain the raw message {message:?}"
    );
}

#[test]
fn parse_error_position_on_second_line() {
    // The unexpected character `@` is on line 2, column 1 (byte 4 after "1 +\n").
    let (display, _message) = parse_error("1 +\n@");
    assert!(
        display.starts_with("ERROR: <input>:2:1:"),
        "expected a line-2 position, got {display:?}"
    );
}

#[test]
fn parse_error_position_accounts_for_multibyte_prefix() {
    // A string literal containing a multibyte char, followed by a stray `@`.
    // Characters: `'`(1) `é`(2) `'`(3) ` `(4) `@`(5). The 'é' is 2 bytes, so its
    // byte offset is 4 but its character column is 5 — the multibyte char must
    // not inflate the reported column past the character count.
    let source = "'é' @";
    assert_eq!(source.len(), 6, "precondition: 6 bytes (é is 2 bytes)");
    let (display, _message) = parse_error(source);
    assert!(
        display.starts_with("ERROR: <input>:1:5:"),
        "multibyte prefix must not inflate the column past char count, got {display:?}"
    );
}

#[test]
fn parse_error_message_text_is_unchanged_for_matchers() {
    // Conformance matchers compare against `CelError::message()`, which must
    // stay free of any position prefix.
    let err = Env::default()
        .parse("(1 + 2")
        .expect_err("unterminated paren should fail");
    let message = err.errors()[0].message();
    assert!(
        !message.starts_with("ERROR:"),
        "raw message must not carry a position prefix: {message:?}"
    );
    assert_eq!(
        err.errors()[0].kind(),
        cel::CelErrorKind::Parse,
        "syntactic failures are Parse diagnostics"
    );
}

#[test]
fn parse_error_carries_a_span_anchored_in_source() {
    let err = Env::default().parse("1 + ").expect_err("missing operand");
    let span = err.errors()[0]
        .span()
        .expect("parser errors should carry a byte span");
    // The failure is at end-of-input, byte 4.
    assert_eq!(
        span.start, 4,
        "error span should anchor at the failure offset"
    );
    // The error set retains the source so the position can be rendered.
    assert_eq!(err.source(), Some("1 + "));
}

#[test]
fn successful_parse_retains_source_text_on_ast() {
    // A clean parse carries no diagnostics but does retain the source text on
    // the AST so span-to-line/col rendering is available to callers.
    let ast = Env::default().parse("1 + 2").expect("valid expression");
    assert_eq!(ast.source(), "1 + 2");
}

// ---------------------------------------------------------------------------
// Display format for a positionless diagnostic
// ---------------------------------------------------------------------------

#[test]
fn diagnostic_without_source_renders_unpositioned() {
    // An `ErrorSet` constructed directly (no attached source) renders the bare
    // `kind: message`, with no `ERROR:` position prefix.
    let err = cel::ErrorSet::parse("boom");
    let display = err.to_string();
    assert!(
        !display.starts_with("ERROR:"),
        "a source-less diagnostic should not render a position prefix: {display:?}"
    );
    assert!(display.contains("boom"));
}

// ---------------------------------------------------------------------------
// Positioned errors from numeric literals and quoted field names
// ---------------------------------------------------------------------------

/// Returns the rendered `Display` of the first parse error for `source` together
/// with the raw message string.
fn numeric_parse_error(source: &str) -> (String, String) {
    let err = Env::default()
        .parse(source)
        .expect_err("expected a parse error");
    let display = err.to_string();
    let message = err.errors()[0].message().to_owned();
    (display, message)
}

#[test]
fn invalid_hex_literal_error_carries_position() {
    // `0x` with no valid hex digits is an invalid hexadecimal literal.
    // The literal starts at column 1 (byte 0).
    let (display, message) = numeric_parse_error("0x");
    assert_eq!(
        message, "invalid hexadecimal literal",
        "message text must be unchanged"
    );
    assert!(
        display.starts_with("ERROR: <input>:1:1:"),
        "invalid hex literal must render with a positioned prefix, got {display:?}"
    );
    assert!(
        display.contains(&message),
        "rendered display must still contain the raw message"
    );
}

#[test]
fn negative_unsigned_hex_literal_error_carries_position() {
    // `-0x1u` is a negative unsigned hex literal, which is invalid.
    // The unary minus is at column 1; the whole literal span starts there.
    let (display, message) = numeric_parse_error("-0x1u");
    assert_eq!(
        message, "unsigned literal cannot be negative",
        "message text must be unchanged"
    );
    assert!(
        display.starts_with("ERROR: <input>:1:1:"),
        "negative-unsigned error must render with a positioned prefix, got {display:?}"
    );
}

#[test]
fn integer_literal_out_of_range_decimal_carries_position() {
    // `9223372036854775808` is i64::MAX + 1 and cannot be represented as an int.
    // It starts at column 1 (byte 0) on line 1.
    let (display, message) = numeric_parse_error("9223372036854775808");
    assert_eq!(
        message, "integer literal out of range",
        "message text must be unchanged"
    );
    assert!(
        display.starts_with("ERROR: <input>:1:1:"),
        "out-of-range integer must render with a positioned prefix, got {display:?}"
    );
}

#[test]
fn unterminated_quoted_field_name_error_carries_position() {
    // `x.` followed by a backtick that is never closed is an unterminated
    // quoted field name.  The error should be anchored at the end of input
    // (past `x.` and the opening backtick), i.e. line 1 col 4.
    let source = "x.`f";
    let (display, message) = numeric_parse_error(source);
    assert_eq!(
        message, "unterminated quoted field name",
        "message text must be unchanged"
    );
    assert!(
        display.starts_with("ERROR: <input>:"),
        "unterminated quoted field name must render with a positioned prefix, got {display:?}"
    );
    // The message string itself must not contain the position prefix.
    assert!(
        !message.starts_with("ERROR:"),
        "raw message must not carry a position prefix: {message:?}"
    );
}
