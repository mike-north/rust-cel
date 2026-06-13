//! Recursive-descent parser for the conformance-driven CEL subset.
//!
//! The parser produces the crate-private source AST and leaves type checking
//! and protobuf AST compatibility to later slices. Public `Env` parsing runs a
//! separate post-parse pass when standard receiver macros should lower to
//! canonical comprehensions.

use crate::ast::{BinaryOp, Expr, ExprKind, NodeId, Span, UnaryOp};
use crate::{ErrorSet, Result, Value};

/// Default maximum expression nesting depth accepted by the parser.
///
/// CEL is routinely embedded for untrusted expressions, and the recursive
/// descent parser would otherwise overflow the native stack on adversarial
/// inputs such as deeply nested parentheses, lists, or unary chains. This
/// matches cel-go's default `MaxRecursionDepth` of 32, which is sufficient for
/// the upstream conformance suite. The bound is always enforced; embedders that
/// need deeper expressions can raise it via
/// [`crate::EnvBuilder::with_max_parse_recursion_depth`].
pub(crate) const DEFAULT_MAX_PARSE_RECURSION_DEPTH: usize = 32;

pub(crate) fn parse_with_max_depth(source: &str, max_depth: usize) -> Result<Expr> {
    Parser::new(source, max_depth.max(1)).parse()
}

struct Parser<'a> {
    source: &'a str,
    cursor: usize,
    /// Monotonic source-node id counter. Ids start at 1 (so `0` stays reserved
    /// for [`NodeId::SYNTHETIC`]) and are handed out in construction order,
    /// which for this recursive-descent parser is deterministic for identical
    /// input and unique within a parse. Every node the parser builds reaches
    /// the root, so the assignment is root-reachable by construction.
    next_id: u64,
    /// Current expression nesting depth — equal to the depth of the AST node
    /// currently being built. Charged both by recursive grammar rules (one
    /// level per nesting) and by the iterative binary-operator loops (one level
    /// per operator, because a left-associative chain `a op b op c …` produces a
    /// correspondingly deep left-nested tree). Bounding this value protects
    /// every later recursive walk of the AST — macro expansion, type checking,
    /// evaluation, and even the recursive `Drop` of the boxed tree — from
    /// overflowing the native stack.
    depth: usize,
    max_depth: usize,
}

/// RAII guard that restores [`Parser::depth`] to the value captured when the
/// guard was created. Using save/restore (rather than a fixed decrement) lets a
/// single guard roll back *all* depth charged within its scope, including the
/// per-operator charges accumulated by the iterative binary-chain loops.
struct DepthGuard<'p, 'a> {
    parser: &'p mut Parser<'a>,
    saved_depth: usize,
}

impl<'p, 'a> Drop for DepthGuard<'p, 'a> {
    fn drop(&mut self) {
        self.parser.depth = self.saved_depth;
    }
}

impl<'p, 'a> std::ops::Deref for DepthGuard<'p, 'a> {
    type Target = Parser<'a>;

    fn deref(&self) -> &Self::Target {
        self.parser
    }
}

impl<'p, 'a> std::ops::DerefMut for DepthGuard<'p, 'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.parser
    }
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, max_depth: usize) -> Self {
        Self {
            source,
            cursor: 0,
            next_id: 1,
            depth: 0,
            max_depth,
        }
    }

    /// Allocates the next stable [`NodeId`].
    fn next_id(&mut self) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        NodeId(id)
    }

    /// Builds an [`Expr`] from a kind, assigning a fresh id and a span that
    /// covers `[start, self.cursor)` — the source byte range consumed since the
    /// node began parsing. Trailing whitespace is *not* trimmed; spans favor
    /// covering the full consumed text so parent spans always contain their
    /// children.
    fn node(&mut self, start: usize, kind: ExprKind) -> Expr {
        let span = Span::from_byte_range(start, self.cursor);
        Expr::new(self.next_id(), span, kind)
    }

    /// Builds an [`Expr`] from a kind and an explicit span, assigning a fresh
    /// id. Used where the span must be derived from child spans rather than the
    /// cursor (binary-operator chains).
    fn node_spanned(&mut self, span: Span, kind: ExprKind) -> Expr {
        Expr::new(self.next_id(), span, kind)
    }

    /// Builds a parse error anchored at the current cursor position.
    fn error_here(&self, message: impl Into<String>) -> ErrorSet {
        ErrorSet::parse_at(message, Span::from_byte_range(self.cursor, self.cursor))
    }

    /// Enters one level of expression nesting, returning a guard that restores
    /// the previous depth on drop. Returns a parse error *before* recursing when
    /// the configured limit would be exceeded, so an adversarial input can never
    /// drive the native call stack past the bound.
    fn enter_recursion(&mut self) -> Result<DepthGuard<'_, 'a>> {
        let saved_depth = self.depth;
        self.charge_depth()?;
        Ok(DepthGuard {
            parser: self,
            saved_depth,
        })
    }

    /// Charges one unit of AST depth, returning a parse error before exceeding
    /// the bound. Used by the iterative binary-operator loops, where each
    /// operator deepens the left-nested tree by one level. The charged depth is
    /// rolled back by the [`DepthGuard`] of the enclosing expression, so sibling
    /// sub-expressions do not accumulate one another's chain depth.
    fn charge_depth(&mut self) -> Result<()> {
        let next = self.depth + 1;
        if next > self.max_depth {
            return Err(self.error_here(format!(
                "expression recursion limit exceeded: {next} exceeds max {}",
                self.max_depth
            )));
        }
        self.depth = next;
        Ok(())
    }

    fn parse(mut self) -> Result<Expr> {
        // The root expression occupies recursion level 0 (it is always present),
        // so it is parsed without charging the depth budget. Only *nested*
        // sub-expressions consume levels. This makes `max_depth` count nesting
        // depth the same way cel-go's `MaxRecursionDepth` does, so a value of 32
        // admits the upstream suite's 32-deep `(((…7…)))` "must support" case.
        let expr = self.parse_conditional()?;
        self.skip_ws();
        if self.is_eof() {
            Ok(expr)
        } else {
            Err(self.error_here(format!("unexpected input at byte {}", self.cursor)))
        }
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        // Every nested sub-expression (parentheses, list/map elements, call
        // arguments, index expressions, conditional branches) re-enters through
        // `parse_expr`, so charging one recursion level here bounds the live
        // stack depth of the whole grammar against adversarial nesting.
        let mut guard = self.enter_recursion()?;
        guard.parse_conditional()
    }

    fn parse_conditional(&mut self) -> Result<Expr> {
        let condition = self.parse_or()?;
        self.skip_ws();
        if !self.consume_char('?') {
            return Ok(condition);
        }
        let then_expr = self.parse_expr()?;
        self.skip_ws();
        self.expect_char(':')?;
        let else_expr = self.parse_expr()?;
        let span = Span::new(condition.span.start, else_expr.span.end);
        Ok(self.node_spanned(
            span,
            ExprKind::Conditional {
                condition: Box::new(condition),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
        ))
    }

    /// Combines `left` and `right` into a binary node whose span covers both
    /// operands, so parent spans contain their children.
    fn binary_node(&mut self, op: BinaryOp, left: Expr, right: Expr) -> Expr {
        let span = Span::new(left.span.start, right.span.end);
        self.node_spanned(
            span,
            ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
        )
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_and()?;
        while self.consume_operator("||") {
            // Each operator deepens the left-nested tree by one level; charge it
            // before parsing the right operand so a long `a || a || …` chain is
            // rejected before it can build (and later recurse through) an
            // unbounded AST.
            self.charge_depth()?;
            let right = self.parse_and()?;
            expr = self.binary_node(BinaryOp::Or, expr, right);
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_equality()?;
        while self.consume_operator("&&") {
            self.charge_depth()?;
            let right = self.parse_equality()?;
            expr = self.binary_node(BinaryOp::And, expr, right);
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut expr = self.parse_relation()?;
        loop {
            let op = if self.consume_operator("==") {
                BinaryOp::Eq
            } else if self.consume_operator("!=") {
                BinaryOp::Ne
            } else {
                break;
            };
            self.charge_depth()?;
            let right = self.parse_relation()?;
            expr = self.binary_node(op, expr, right);
        }
        Ok(expr)
    }

    fn parse_relation(&mut self) -> Result<Expr> {
        let mut expr = self.parse_add()?;
        loop {
            let op = if self.consume_operator("<=") {
                BinaryOp::Le
            } else if self.consume_operator(">=") {
                BinaryOp::Ge
            } else if self.consume_operator("<") {
                BinaryOp::Lt
            } else if self.consume_operator(">") {
                BinaryOp::Gt
            } else if self.consume_keyword_operator("in") {
                BinaryOp::In
            } else {
                break;
            };
            self.charge_depth()?;
            let right = self.parse_add()?;
            expr = self.binary_node(op, expr, right);
        }
        Ok(expr)
    }

    fn parse_add(&mut self) -> Result<Expr> {
        let mut expr = self.parse_mul()?;
        loop {
            let op = if self.consume_operator("+") {
                BinaryOp::Add
            } else if self.consume_operator("-") {
                BinaryOp::Sub
            } else {
                break;
            };
            self.charge_depth()?;
            let right = self.parse_mul()?;
            expr = self.binary_node(op, expr, right);
        }
        Ok(expr)
    }

    fn parse_mul(&mut self) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        loop {
            let op = if self.consume_operator("*") {
                BinaryOp::Mul
            } else if self.consume_operator("/") {
                BinaryOp::Div
            } else if self.consume_operator("%") {
                BinaryOp::Rem
            } else {
                break;
            };
            self.charge_depth()?;
            let right = self.parse_unary()?;
            expr = self.binary_node(op, expr, right);
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        self.skip_ws();
        let start = self.cursor;
        if self.consume_char('-') {
            self.skip_ws();
            if self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                return self.parse_number(true, start);
            }
            // Prefix-operator chains such as `----1` or `!!!true` recurse
            // directly through `parse_unary` without re-entering `parse_expr`,
            // so each operator must charge its own recursion level to bound the
            // native stack.
            let mut guard = self.enter_recursion()?;
            let operand = guard.parse_unary()?;
            return Ok(guard.node(
                start,
                ExprKind::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(operand),
                },
            ));
        }
        if self.consume_char('!') {
            let mut guard = self.enter_recursion()?;
            let operand = guard.parse_unary()?;
            return Ok(guard.node(
                start,
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(operand),
                },
            ));
        }
        self.parse_member()
    }

    fn parse_member(&mut self) -> Result<Expr> {
        self.skip_ws();
        let start = self.cursor;
        let mut expr = self.parse_primary()?;
        loop {
            self.skip_ws();
            if self.consume_char('[') {
                self.skip_ws();
                let index_start = self.cursor;
                let optional = self.consume_char('?');
                let index = self.parse_expr()?;
                self.skip_ws();
                self.expect_char(']')?;
                let index = if optional {
                    self.node(
                        index_start,
                        ExprKind::OptionalIndexSelector(Box::new(index)),
                    )
                } else {
                    index
                };
                expr = self.node(
                    start,
                    ExprKind::Index {
                        target: Box::new(expr),
                        index: Box::new(index),
                    },
                );
                continue;
            }
            if self.consume_char('(') {
                // Match on `&expr` so `expr` is borrowed, not moved out — moving
                // a field out of a `Drop` type is forbidden (E0509). We clone the
                // identifier name, then reassign `expr` (which drops the old
                // value) below.
                let ExprKind::Ident(name) = &expr.kind else {
                    return Err(ErrorSet::parse("only identifier calls are supported"));
                };
                let name = name.clone();
                let args = self.parse_call_args()?;
                expr = self.node(start, ExprKind::Call { name, args });
                continue;
            }
            if self.consume_char('{') {
                // CEL parses `Qualified.Type{field: value}` as a message
                // literal, distinct from a map literal primary. The current
                // AST records only the spelled type path and field
                // expressions; descriptor validation is a checker slice.
                let type_name = message_type_name(&expr)?;
                let fields = self.parse_message_fields()?;
                expr = self.node(start, ExprKind::Message { type_name, fields });
                continue;
            }
            if self.consume_char('.') {
                self.skip_ws();
                if self.consume_char('?') {
                    let field = self.parse_field_name()?;
                    expr = self.node(
                        start,
                        ExprKind::OptionalSelect {
                            target: Box::new(expr),
                            field,
                        },
                    );
                    continue;
                }
                let field = self.parse_field_name()?;
                if self.consume_char('(') {
                    let args = self.parse_call_args()?;
                    expr = self.node(
                        start,
                        ExprKind::ReceiverCall {
                            target: Box::new(expr),
                            name: field,
                            args,
                        },
                    );
                } else {
                    expr = self.node(
                        start,
                        ExprKind::Select {
                            target: Box::new(expr),
                            field,
                        },
                    );
                }
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        self.skip_ws();
        let start = self.cursor;
        if let Some((bytes, raw, prefix_len)) = self.string_literal_prefix() {
            self.cursor += prefix_len;
            return self.parse_string_or_bytes(bytes, raw, start);
        }
        match self.peek() {
            Some('[') => self.parse_list(),
            Some('{') => self.parse_map(),
            Some('(') => self.parse_parenthesized(),
            Some(ch) if ch.is_ascii_digit() => self.parse_number(false, start),
            Some('.') if self.peek_n(1).is_some_and(|ch| ch.is_ascii_digit()) => {
                self.parse_number(false, start)
            }
            Some('.') => self.parse_absolute_ident(),
            Some(ch) if is_ident_start(ch) => self.parse_ident_or_reserved(),
            Some(ch) => Err(self.error_here(format!("unexpected character {ch:?}"))),
            None => Err(self.error_here("expected expression")),
        }
    }

    fn parse_parenthesized(&mut self) -> Result<Expr> {
        self.expect_char('(')?;
        let expr = self.parse_expr()?;
        self.skip_ws();
        self.expect_char(')')?;
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char(')') {
                break;
            }
            args.push(self.parse_expr()?);
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char(')')?;
            break;
        }
        Ok(args)
    }

    fn parse_list(&mut self) -> Result<Expr> {
        let start = self.cursor;
        self.expect_char('[')?;
        let mut values = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char(']') {
                break;
            }
            let element_start = self.cursor;
            let optional = self.consume_char('?');
            let value = self.parse_expr()?;
            values.push(if optional {
                self.node(
                    element_start,
                    ExprKind::OptionalListElement(Box::new(value)),
                )
            } else {
                value
            });
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char(']')?;
            break;
        }
        Ok(self.node(start, ExprKind::List(values)))
    }

    fn parse_map(&mut self) -> Result<Expr> {
        let start = self.cursor;
        self.expect_char('{')?;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char('}') {
                break;
            }
            let key_start = self.cursor;
            let optional = self.consume_char('?');
            let key = self.parse_expr()?;
            let key = if optional {
                self.node(key_start, ExprKind::OptionalMapEntryKey(Box::new(key)))
            } else {
                key
            };
            self.skip_ws();
            self.expect_char(':')?;
            let value = self.parse_expr()?;
            entries.push((key, value));
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char('}')?;
            break;
        }
        Ok(self.node(start, ExprKind::Map(entries)))
    }

    fn parse_message_fields(&mut self) -> Result<Vec<(String, Expr)>> {
        let mut fields = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char('}') {
                break;
            }
            let value_start = self.cursor;
            let optional = self.consume_char('?');
            let field = self.parse_field_name()?;
            self.skip_ws();
            self.expect_char(':')?;
            let value = self.parse_expr()?;
            let value = if optional {
                self.node(value_start, ExprKind::OptionalMessageField(Box::new(value)))
            } else {
                value
            };
            fields.push((field, value));
            self.skip_ws();
            if self.consume_char(',') {
                continue;
            }
            self.expect_char('}')?;
            break;
        }
        Ok(fields)
    }

    fn parse_ident_or_reserved(&mut self) -> Result<Expr> {
        let start = self.cursor;
        let ident = self.parse_raw_ident()?;
        let kind = match ident.as_str() {
            "true" => ExprKind::Literal(Value::Bool(true)),
            "false" => ExprKind::Literal(Value::Bool(false)),
            "null" => ExprKind::Literal(Value::Null),
            _ => ExprKind::Ident(ident),
        };
        Ok(self.node(start, kind))
    }

    fn parse_absolute_ident(&mut self) -> Result<Expr> {
        // CEL uses a leading dot to anchor name resolution at the global
        // namespace. The member parser will attach any following `.field`
        // selectors to this absolute root.
        let start = self.cursor;
        self.expect_char('.')?;
        self.skip_ws();
        let name = self.parse_raw_ident()?;
        Ok(self.node(start, ExprKind::AbsoluteIdent(name)))
    }

    fn parse_raw_ident(&mut self) -> Result<String> {
        let start = self.cursor;
        match self.bump() {
            Some(ch) if is_ident_start(ch) => {}
            Some(ch) => {
                return Err(ErrorSet::parse_at(
                    format!("expected identifier, got {ch:?}"),
                    Span::from_byte_range(start, self.cursor),
                ))
            }
            None => return Err(self.error_here("expected identifier")),
        }
        while self.peek().is_some_and(is_ident_continue) {
            self.bump();
        }
        Ok(self.source[start..self.cursor].to_owned())
    }

    fn parse_field_name(&mut self) -> Result<String> {
        self.skip_ws();
        if self.peek() == Some('`') {
            return self.parse_quoted_field_name();
        }
        self.parse_raw_ident()
    }

    fn parse_quoted_field_name(&mut self) -> Result<String> {
        self.expect_char('`')?;
        let start = self.cursor;
        while let Some(ch) = self.peek() {
            if ch == '`' {
                let field = self.source[start..self.cursor].to_owned();
                self.bump();
                return Ok(field);
            }
            self.bump();
        }
        Err(self.error_here("unterminated quoted field name"))
    }

    fn parse_number(&mut self, negative: bool, node_start: usize) -> Result<Expr> {
        let start = self.cursor;
        if self.consume_str("0x") || self.consume_str("0X") {
            while self.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.bump();
            }
            let suffix = self.consume_uint_suffix();
            // Capture the literal's span now; closures below cannot borrow
            // `self` mutably after the cursor has already advanced.
            let lit_span = Span::from_byte_range(node_start, self.cursor);
            let digits = &self.source[start + 2..self.cursor - usize::from(suffix)];
            let parsed = u64::from_str_radix(digits, 16)
                .map_err(|_| ErrorSet::parse_at("invalid hexadecimal literal", lit_span))?;
            let kind = if suffix {
                if negative {
                    return Err(ErrorSet::parse_at(
                        "unsigned literal cannot be negative",
                        lit_span,
                    ));
                }
                ExprKind::Literal(Value::Uint(parsed))
            } else if negative {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse_at("integer literal out of range", lit_span))?;
                ExprKind::Literal(Value::Int(-signed))
            } else {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse_at("integer literal out of range", lit_span))?;
                ExprKind::Literal(Value::Int(signed))
            };
            return Ok(self.node(node_start, kind));
        }

        while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
            self.bump();
        }
        let mut is_float = false;
        // A dot belongs to a numeric literal only when it begins a fractional
        // part. Otherwise expressions like `42.charAt(0)` must stay as an
        // integer literal followed by receiver/member syntax.
        if self.peek() == Some('.') && self.peek_n(1).is_some_and(|ch| ch.is_ascii_digit()) {
            is_float = true;
            self.bump();
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
        }
        if self.peek().is_some_and(|ch| ch == 'e' || ch == 'E') {
            is_float = true;
            self.bump();
            if self.peek().is_some_and(|ch| ch == '+' || ch == '-') {
                self.bump();
            }
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
        }
        if is_float {
            let literal = &self.source[start..self.cursor];
            let lit_span = Span::from_byte_range(node_start, self.cursor);
            let value = literal
                .parse::<f64>()
                .map_err(|_| ErrorSet::parse_at("invalid double literal", lit_span))?;
            let value = if negative { -value } else { value };
            return Ok(self.node(node_start, ExprKind::Literal(Value::Double(value))));
        }

        let suffix = self.consume_uint_suffix();
        let lit_span = Span::from_byte_range(node_start, self.cursor);
        let digits = &self.source[start..self.cursor - usize::from(suffix)];
        if suffix {
            if negative {
                return Err(ErrorSet::parse_at(
                    "unsigned literal cannot be negative",
                    lit_span,
                ));
            }
            let value = digits
                .parse::<u64>()
                .map_err(|_| ErrorSet::parse_at("invalid unsigned integer literal", lit_span))?;
            return Ok(self.node(node_start, ExprKind::Literal(Value::Uint(value))));
        }
        let signed = if negative {
            format!("-{digits}")
        } else {
            digits.to_owned()
        }
        .parse::<i64>()
        .map_err(|_| ErrorSet::parse_at("integer literal out of range", lit_span))?;
        Ok(self.node(node_start, ExprKind::Literal(Value::Int(signed))))
    }

    fn parse_string_or_bytes(&mut self, bytes: bool, raw: bool, node_start: usize) -> Result<Expr> {
        let quote = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("expected string literal"))?;
        if quote != '\'' && quote != '"' {
            return Err(ErrorSet::parse("expected string quote"));
        }
        let triple = self.peek() == Some(quote) && self.peek_n(1) == Some(quote);
        if triple {
            self.bump();
            self.bump();
        }

        let mut string = String::new();
        let mut byte_values = Vec::new();
        loop {
            let ch = self
                .bump()
                .ok_or_else(|| ErrorSet::parse("unterminated string literal"))?;
            if ch == quote {
                if !triple {
                    break;
                }
                if self.peek() == Some(quote) && self.peek_n(1) == Some(quote) {
                    self.bump();
                    self.bump();
                    break;
                }
            }

            if !raw && ch == '\\' {
                if bytes {
                    byte_values.extend(self.parse_byte_escape()?);
                } else {
                    string.push(self.parse_string_escape()?);
                }
            } else if bytes {
                let mut buf = [0; 4];
                byte_values.extend(ch.encode_utf8(&mut buf).as_bytes());
            } else {
                string.push(ch);
            }
        }

        let kind = if bytes {
            ExprKind::Literal(Value::Bytes(byte_values.into()))
        } else {
            ExprKind::Literal(Value::String(string.into()))
        };
        Ok(self.node(node_start, kind))
    }

    fn parse_string_escape(&mut self) -> Result<char> {
        let ch = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("unterminated escape sequence"))?;
        match ch {
            'a' => Ok('\u{0007}'),
            'b' => Ok('\u{0008}'),
            'f' => Ok('\u{000c}'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'v' => Ok('\u{000b}'),
            '"' => Ok('"'),
            '\'' => Ok('\''),
            '\\' => Ok('\\'),
            '?' => Ok('?'),
            '`' => Ok('`'),
            'u' => self.parse_unicode_escape(4),
            'U' => self.parse_unicode_escape(8),
            'x' | 'X' => Ok(char::from(self.parse_fixed_hex_byte()?)),
            '0'..='7' => Ok(char::from(self.parse_octal_byte(ch)?)),
            _ => Err(ErrorSet::parse(format!("unsupported escape \\{ch}"))),
        }
    }

    fn parse_byte_escape(&mut self) -> Result<Vec<u8>> {
        let ch = self
            .bump()
            .ok_or_else(|| ErrorSet::parse("unterminated byte escape sequence"))?;
        let byte = match ch {
            'a' => 0x07,
            'b' => 0x08,
            'f' => 0x0c,
            'n' => b'\n',
            'r' => b'\r',
            't' => b'\t',
            'v' => 0x0b,
            '"' => b'"',
            '\'' => b'\'',
            '\\' => b'\\',
            '?' => b'?',
            '`' => b'`',
            'x' | 'X' => self.parse_fixed_hex_byte()?,
            '0'..='7' => self.parse_octal_byte(ch)?,
            _ => return Err(ErrorSet::parse(format!("unsupported byte escape \\{ch}"))),
        };
        Ok(vec![byte])
    }

    fn parse_unicode_escape(&mut self, digits: usize) -> Result<char> {
        let mut value = 0u32;
        for _ in 0..digits {
            let ch = self
                .bump()
                .ok_or_else(|| ErrorSet::parse("incomplete unicode escape"))?;
            value = value
                .checked_mul(16)
                .and_then(|value| ch.to_digit(16).map(|digit| value + digit))
                .ok_or_else(|| ErrorSet::parse("invalid unicode escape"))?;
        }
        char::from_u32(value).ok_or_else(|| ErrorSet::parse("invalid unicode scalar value"))
    }

    fn parse_fixed_hex_byte(&mut self) -> Result<u8> {
        let high = self
            .bump()
            .and_then(|ch| ch.to_digit(16))
            .ok_or_else(|| ErrorSet::parse("invalid hex byte escape"))?;
        let low = self
            .bump()
            .and_then(|ch| ch.to_digit(16))
            .ok_or_else(|| ErrorSet::parse("invalid hex byte escape"))?;
        Ok(((high << 4) | low) as u8)
    }

    fn parse_octal_byte(&mut self, first: char) -> Result<u8> {
        let mut value = first.to_digit(8).expect("first octal digit is valid");
        // CEL octal byte escapes are exactly three octal digits; accepting
        // shorter forms would make strings parse differently from the spec.
        for _ in 0..2 {
            let ch = self
                .bump()
                .filter(|ch| matches!(ch, '0'..='7'))
                .ok_or_else(|| {
                    ErrorSet::parse("octal byte escape must contain exactly three digits")
                })?;
            value = value * 8 + ch.to_digit(8).expect("peeked octal digit is valid");
        }
        u8::try_from(value).map_err(|_| ErrorSet::parse("octal byte escape out of range"))
    }

    fn consume_uint_suffix(&mut self) -> bool {
        if self.peek().is_some_and(|ch| ch == 'u' || ch == 'U') {
            self.bump();
            true
        } else {
            false
        }
    }

    fn string_literal_prefix(&self) -> Option<(bool, bool, usize)> {
        // Literal prefixes are only recognized when they are immediately
        // followed by a quote, preserving ordinary identifiers such as `bravo`.
        let mut chars = self.source[self.cursor..].chars();
        match chars.next()? {
            '\'' | '"' => Some((false, false, 0)),
            'b' | 'B' => match chars.next()? {
                '\'' | '"' => Some((true, false, 1)),
                'r' | 'R' if matches!(chars.next(), Some('\'' | '"')) => Some((true, true, 2)),
                _ => None,
            },
            'r' | 'R' => match chars.next()? {
                '\'' | '"' => Some((false, true, 1)),
                'b' | 'B' if matches!(chars.next(), Some('\'' | '"')) => Some((true, true, 2)),
                _ => None,
            },
            _ => None,
        }
    }

    fn skip_ws(&mut self) {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            if self.source[self.cursor..].starts_with("//") {
                // cel-spec parse.comments says line comments terminate only
                // on `\n`; bare `\r` remains part of the comment.
                self.cursor += 2;
                while let Some(ch) = self.peek() {
                    self.bump();
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn expect_char(&mut self, expected: char) -> Result<()> {
        if self.consume_char(expected) {
            Ok(())
        } else {
            Err(self.error_here(format!("expected {expected:?}")))
        }
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn consume_operator(&mut self, expected: &str) -> bool {
        self.skip_ws();
        self.consume_str(expected)
    }

    fn consume_keyword_operator(&mut self, expected: &str) -> bool {
        self.skip_ws();
        if !self.source[self.cursor..].starts_with(expected) {
            return false;
        }
        let next = self.source[self.cursor + expected.len()..].chars().next();
        if next.is_some_and(is_ident_continue) {
            return false;
        }
        self.cursor += expected.len();
        true
    }

    fn consume_str(&mut self, expected: &str) -> bool {
        if self.source[self.cursor..].starts_with(expected) {
            self.cursor += expected.len();
            true
        } else {
            false
        }
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.cursor += ch.len_utf8();
        Some(ch)
    }

    fn peek(&self) -> Option<char> {
        self.source[self.cursor..].chars().next()
    }

    fn peek_n(&self, n: usize) -> Option<char> {
        self.source[self.cursor..].chars().nth(n)
    }

    fn is_eof(&self) -> bool {
        self.cursor == self.source.len()
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    is_ident_start(ch) || ch.is_ascii_digit()
}

fn message_type_name(expr: &Expr) -> Result<String> {
    let mut path = Vec::new();
    if collect_message_type_path(expr, &mut path) {
        Ok(path.join("."))
    } else {
        Err(ErrorSet::parse("message literal requires a type name"))
    }
}

fn collect_message_type_path(expr: &Expr, path: &mut Vec<String>) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) | ExprKind::AbsoluteIdent(name) => {
            path.push(name.clone());
            true
        }
        ExprKind::Select { target, field } => {
            if !collect_message_type_path(target, path) {
                return false;
            }
            path.push(field.clone());
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    //! Unit coverage for the recursive-descent parser.
    //!
    //! Tests derive expected results from CEL language semantics and the
    //! cel-spec language definition, NOT from current implementation output.
    //!
    //! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>
    //! @see <https://github.com/google/cel-spec/blob/master/tests/simple/testdata/>

    use super::*;
    use crate::ast::{BinaryOp, ExprKind, UnaryOp};

    /// Parse `source` with the default max depth. Panics on error.
    fn parse(source: &str) -> Expr {
        parse_with_max_depth(source, DEFAULT_MAX_PARSE_RECURSION_DEPTH).unwrap()
    }

    /// Parse `source`; expect success and return the root ExprKind (cloned).
    fn parse_kind(source: &str) -> ExprKind {
        parse(source).kind.clone()
    }

    /// Parse `source`; expect a parse error and return the error message.
    fn parse_err(source: &str) -> String {
        parse_with_max_depth(source, DEFAULT_MAX_PARSE_RECURSION_DEPTH)
            .unwrap_err()
            .errors()
            .iter()
            .map(|e| e.message().to_owned())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Collect all NodeIds from the tree in pre-order.
    fn all_node_ids(expr: &Expr) -> Vec<u64> {
        let mut ids = vec![expr.id.get()];
        collect_children_ids(expr, &mut ids);
        ids
    }

    fn collect_children_ids(expr: &Expr, ids: &mut Vec<u64>) {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
            ExprKind::Unary { expr: child, .. }
            | ExprKind::Select { target: child, .. }
            | ExprKind::OptionalSelect { target: child, .. }
            | ExprKind::OptionalListElement(child)
            | ExprKind::OptionalMapEntryKey(child)
            | ExprKind::OptionalMessageField(child)
            | ExprKind::OptionalIndexSelector(child) => {
                ids.push(child.id.get());
                collect_children_ids(child, ids);
            }
            ExprKind::Binary { left, right, .. } => {
                ids.push(left.id.get());
                collect_children_ids(left, ids);
                ids.push(right.id.get());
                collect_children_ids(right, ids);
            }
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } => {
                ids.push(condition.id.get());
                collect_children_ids(condition, ids);
                ids.push(then_expr.id.get());
                collect_children_ids(then_expr, ids);
                ids.push(else_expr.id.get());
                collect_children_ids(else_expr, ids);
            }
            ExprKind::Index { target, index } => {
                ids.push(target.id.get());
                collect_children_ids(target, ids);
                ids.push(index.id.get());
                collect_children_ids(index, ids);
            }
            ExprKind::List(elems) => {
                for e in elems {
                    ids.push(e.id.get());
                    collect_children_ids(e, ids);
                }
            }
            ExprKind::Map(entries) => {
                for (k, v) in entries {
                    ids.push(k.id.get());
                    collect_children_ids(k, ids);
                    ids.push(v.id.get());
                    collect_children_ids(v, ids);
                }
            }
            ExprKind::Message { fields, .. } => {
                for (_, v) in fields {
                    ids.push(v.id.get());
                    collect_children_ids(v, ids);
                }
            }
            ExprKind::Call { args, .. } => {
                for a in args {
                    ids.push(a.id.get());
                    collect_children_ids(a, ids);
                }
            }
            ExprKind::ReceiverCall { target, args, .. } => {
                ids.push(target.id.get());
                collect_children_ids(target, ids);
                for a in args {
                    ids.push(a.id.get());
                    collect_children_ids(a, ids);
                }
            }
            ExprKind::Comprehension {
                iter_range,
                accu_init,
                loop_condition,
                loop_step,
                result,
                ..
            } => {
                for child in [iter_range, accu_init, loop_condition, loop_step, result] {
                    ids.push(child.id.get());
                    collect_children_ids(child, ids);
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Precedence and associativity
    // -----------------------------------------------------------------------

    #[test]
    fn subtraction_is_left_associative() {
        // CEL spec §7: arithmetic associates left-to-right.
        // `1 - 2 - 3` must parse as `(1 - 2) - 3`, not `1 - (2 - 3)`.
        let expr = parse("1 - 2 - 3");
        // Root is `-` with left=`(1-2)` and right=`3`.
        let ExprKind::Binary {
            op: BinaryOp::Sub,
            left,
            right,
        } = &expr.kind
        else {
            panic!("expected binary sub at root, got {:?}", expr.kind);
        };
        // Left child must be another subtraction.
        assert!(
            matches!(
                left.kind,
                ExprKind::Binary {
                    op: BinaryOp::Sub,
                    ..
                }
            ),
            "left child should be subtraction"
        );
        // Right child must be literal 3.
        assert_eq!(
            left.kind,
            ExprKind::Binary {
                op: BinaryOp::Sub,
                left: Box::new(Expr::synthetic(ExprKind::Literal(Value::Int(1)))),
                right: Box::new(Expr::synthetic(ExprKind::Literal(Value::Int(2)))),
            }
        );
        assert_eq!(right.kind, ExprKind::Literal(Value::Int(3)));
    }

    #[test]
    fn addition_is_left_associative() {
        // `1 + 2 + 3` parses as `(1 + 2) + 3`.
        let expr = parse("1 + 2 + 3");
        let ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            ..
        } = &expr.kind
        else {
            panic!("expected binary add at root");
        };
        assert!(matches!(
            left.kind,
            ExprKind::Binary {
                op: BinaryOp::Add,
                ..
            }
        ));
    }

    #[test]
    fn multiplication_binds_tighter_than_addition() {
        // `1 + 2 * 3` must parse as `1 + (2 * 3)`.
        let expr = parse("1 + 2 * 3");
        let ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
        } = &expr.kind
        else {
            panic!("expected add at root");
        };
        assert_eq!(left.kind, ExprKind::Literal(Value::Int(1)));
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::Mul,
                ..
            }
        ));
    }

    #[test]
    fn logical_and_binds_tighter_than_or() {
        // `a || b && c` parses as `a || (b && c)`.
        let expr = parse("a || b && c");
        let ExprKind::Binary {
            op: BinaryOp::Or,
            right,
            ..
        } = &expr.kind
        else {
            panic!("expected or at root");
        };
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::And,
                ..
            }
        ));
    }

    #[test]
    fn ternary_is_right_associative() {
        // `a ? b : c ? d : e` must parse as `a ? b : (c ? d : e)`.
        let expr = parse("a ? b : c ? d : e");
        let ExprKind::Conditional { else_expr, .. } = &expr.kind else {
            panic!("expected ternary at root");
        };
        assert!(
            matches!(else_expr.kind, ExprKind::Conditional { .. }),
            "else branch must be a nested ternary"
        );
    }

    #[test]
    fn nested_ternary_in_then_branch() {
        // `a ? (b ? c : d) : e` — the parenthesized nesting is preserved.
        let expr = parse("a ? (b ? c : d) : e");
        let ExprKind::Conditional {
            then_expr,
            else_expr,
            ..
        } = &expr.kind
        else {
            panic!("expected ternary at root");
        };
        assert!(
            matches!(then_expr.kind, ExprKind::Conditional { .. }),
            "then branch must be a nested ternary"
        );
        assert_eq!(else_expr.kind, ExprKind::Ident("e".to_owned()));
    }

    #[test]
    fn unary_negation_chains() {
        // CEL parse behavior: `--1` is Neg applied to the negative literal -1,
        // because after the first `-`, the parser sees another `-` followed by a
        // digit and calls parse_number(negative=true), producing Literal(Int(-1)).
        // The outer Neg then wraps that: Neg(Literal(Int(-1))).
        // This is distinct from `--x` (with a non-numeric operand), which would
        // produce Neg(Neg(Ident("x"))).
        let expr = parse("--1");
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } = &expr.kind
        else {
            panic!("expected outer Neg, got {:?}", expr.kind);
        };
        // Inner is a negative integer literal (not another Neg).
        assert_eq!(
            inner.kind,
            ExprKind::Literal(Value::Int(-1)),
            "inner operand of --1 should be Literal(Int(-1))"
        );

        // `--x` (non-numeric) does produce two levels of Neg.
        let expr2 = parse("--x");
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner2,
        } = &expr2.kind
        else {
            panic!("expected outer Neg for --x");
        };
        assert!(
            matches!(
                inner2.kind,
                ExprKind::Unary {
                    op: UnaryOp::Neg,
                    ..
                }
            ),
            "--x inner must also be Neg, got {:?}",
            inner2.kind
        );
    }

    #[test]
    fn unary_not_chains() {
        // `!!true` parses as `!(!true)`.
        let expr = parse("!!true");
        let ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } = &expr.kind
        else {
            panic!("expected outer Not");
        };
        assert!(
            matches!(
                inner.kind,
                ExprKind::Unary {
                    op: UnaryOp::Not,
                    ..
                }
            ),
            "inner must also be Not"
        );
    }

    #[test]
    fn index_binds_tighter_than_member_select() {
        // `a.b[0]` parses as `(a.b)[0]` — select before index.
        let expr = parse("a.b[0]");
        let ExprKind::Index { target, .. } = &expr.kind else {
            panic!("expected index at root");
        };
        assert!(
            matches!(target.kind, ExprKind::Select { .. }),
            "target of index should be a Select"
        );
    }

    // -----------------------------------------------------------------------
    // String and bytes escape decoding
    // -----------------------------------------------------------------------

    #[test]
    fn string_standard_escapes() {
        // CEL spec §4.5 escape table.
        assert_eq!(
            parse_kind(r#""\n\t\r\\\"\'""#),
            ExprKind::Literal(Value::String("\n\t\r\\\"\'"[..].into()))
        );
    }

    #[test]
    fn string_hex_escape() {
        // `\x41` is 0x41 = 65 = 'A'.
        assert_eq!(
            parse_kind(r#""\x41""#),
            ExprKind::Literal(Value::String("A".into()))
        );
    }

    #[test]
    fn string_unicode_4digit_escape() {
        // `\u0041` = U+0041 = 'A'.
        assert_eq!(
            parse_kind(r#""\u0041""#),
            ExprKind::Literal(Value::String("A".into()))
        );
    }

    #[test]
    fn string_unicode_8digit_escape() {
        // `\U0001F600` = U+1F600 = 😀
        assert_eq!(
            parse_kind(r#""\U0001F600""#),
            ExprKind::Literal(Value::String("\u{1F600}".into()))
        );
    }

    #[test]
    fn string_octal_escape() {
        // `\101` = octal 101 = decimal 65 = 'A'.
        assert_eq!(
            parse_kind(r#""\101""#),
            ExprKind::Literal(Value::String("A".into()))
        );
    }

    #[test]
    fn bytes_hex_escape() {
        // `b"\xff"` should produce a Bytes value with a single 0xFF byte.
        assert_eq!(
            parse_kind(r#"b"\xff""#),
            ExprKind::Literal(Value::Bytes(vec![0xFFu8].into()))
        );
    }

    #[test]
    fn bytes_octal_escape() {
        // `b"\377"` = octal 377 = decimal 255 = 0xFF.
        assert_eq!(
            parse_kind(r#"b"\377""#),
            ExprKind::Literal(Value::Bytes(vec![0xFFu8].into()))
        );
    }

    #[test]
    fn raw_string_does_not_interpret_escapes() {
        // `r"\n"` is a two-character string: backslash + n, not newline.
        assert_eq!(
            parse_kind(r#"r"\n""#),
            ExprKind::Literal(Value::String(r"\n".into()))
        );
    }

    #[test]
    fn invalid_unicode_scalar_value_is_parse_error() {
        // U+D800 is a surrogate and not a valid Unicode scalar value.
        let err = parse_err(r#""\uD800""#);
        assert!(
            err.contains("invalid unicode scalar value"),
            "expected invalid unicode scalar value error, got: {err}"
        );
    }

    #[test]
    fn octal_byte_escape_overflow_is_parse_error() {
        // `\400` = 256 which exceeds u8::MAX.
        let err = parse_err(r#""\400""#);
        assert!(
            err.contains("octal byte escape out of range"),
            "expected octal byte escape out of range error, got: {err}"
        );
    }

    #[test]
    fn incomplete_hex_escape_is_parse_error() {
        // `"\xZ"` — Z is not a hex digit.
        let err = parse_err(r#""\xZ""#);
        assert!(
            err.contains("invalid hex byte escape"),
            "expected hex byte escape error, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // Node ids: uniqueness, 1-based, monotonic
    // -----------------------------------------------------------------------

    #[test]
    fn node_ids_are_unique_and_one_based() {
        // All ids in the tree must be >= 1 (since 0 is NodeId::SYNTHETIC) and
        // must be distinct within a single parse.
        let expr = parse("a.b + c.d == foo(x, y)");
        let ids = all_node_ids(&expr);
        // Every id is at least 1.
        for &id in &ids {
            assert!(id >= 1, "id {id} must be >= 1");
        }
        // All ids are distinct.
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            ids.len(),
            "node ids must be unique; got ids: {ids:?}"
        );
    }

    #[test]
    fn node_ids_start_at_one() {
        // The root expression is the last node assigned (parser assigns in
        // construction order, which for binary chains is right-to-left for the
        // outer node). The minimum id across all nodes should be 1.
        let expr = parse("x");
        assert_eq!(expr.id.get(), 1, "single identifier should have id 1");
    }

    #[test]
    fn two_parses_of_same_source_produce_same_ids() {
        // Ids are deterministic for identical input.
        let a = parse("a + b * c");
        let b = parse("a + b * c");
        let ids_a = all_node_ids(&a);
        let ids_b = all_node_ids(&b);
        assert_eq!(ids_a, ids_b, "same source must produce same ids");
    }

    // -----------------------------------------------------------------------
    // Error position / span
    // -----------------------------------------------------------------------

    #[test]
    fn malformed_input_produces_parse_error_not_panic() {
        // Ensure a clearly malformed input never panics — it returns Err.
        assert!(parse_with_max_depth("(", DEFAULT_MAX_PARSE_RECURSION_DEPTH).is_err());
        assert!(parse_with_max_depth("1 +", DEFAULT_MAX_PARSE_RECURSION_DEPTH).is_err());
        assert!(parse_with_max_depth("\"unterminated", DEFAULT_MAX_PARSE_RECURSION_DEPTH).is_err());
        assert!(parse_with_max_depth("{", DEFAULT_MAX_PARSE_RECURSION_DEPTH).is_err());
    }

    #[test]
    fn parse_error_carries_span() {
        // Error for `(` alone (missing close paren) should have a span.
        // The depth limit error also references a position.
        let err = parse_with_max_depth("(", DEFAULT_MAX_PARSE_RECURSION_DEPTH).unwrap_err();
        let cel_error = err.errors().first().expect("at least one error");
        // span() is Some for positioned errors.
        assert!(
            cel_error.span().is_some(),
            "error should carry a span, got None"
        );
    }

    // -----------------------------------------------------------------------
    // Depth limit
    // -----------------------------------------------------------------------

    #[test]
    fn exceeding_depth_limit_returns_error_not_panic() {
        // 100 nested parens exceed the default limit of 32.
        let deeply_nested = "(".repeat(100) + "1" + &")".repeat(100);
        let result = parse_with_max_depth(&deeply_nested, DEFAULT_MAX_PARSE_RECURSION_DEPTH);
        assert!(
            result.is_err(),
            "deeply nested expression should hit recursion limit"
        );
        let msg = result
            .unwrap_err()
            .errors()
            .iter()
            .map(|e| e.message().to_owned())
            .collect::<Vec<_>>()
            .join("; ");
        assert!(
            msg.contains("recursion limit exceeded"),
            "error should mention recursion limit, got: {msg}"
        );
    }

    #[test]
    fn custom_depth_limit_allows_deeper_expressions() {
        // With depth=50, a 40-level nested expression should succeed (well within
        // both the limit and the native stack budget in test mode).
        let source = "(".repeat(40) + "1" + &")".repeat(40);
        assert!(
            parse_with_max_depth(&source, 50).is_ok(),
            "50-depth limit should allow 40-level nesting"
        );
    }

    // -----------------------------------------------------------------------
    // Span coverage
    // -----------------------------------------------------------------------

    #[test]
    fn span_covers_full_source() {
        // The root node's span should cover the entire source (whitespace trimmed
        // by the parser only in skip_ws, so the span end equals the end of the
        // last meaningful token).
        let source = "1 + 2";
        let expr = parse(source);
        let span_text = &source[expr.span.start as usize..expr.span.end as usize];
        assert_eq!(span_text, "1 + 2");
    }

    #[test]
    fn child_span_contained_in_parent_span() {
        // CEL span contract: child spans are contained within their parent span.
        let source = "1 + 2";
        let expr = parse(source);
        let ExprKind::Binary { left, right, .. } = &expr.kind else {
            panic!("expected binary");
        };
        assert!(
            left.span.start >= expr.span.start && left.span.end <= expr.span.end,
            "left child span must be within parent: left={:?}, parent={:?}",
            left.span,
            expr.span
        );
        assert!(
            right.span.start >= expr.span.start && right.span.end <= expr.span.end,
            "right child span must be within parent"
        );
    }
}
