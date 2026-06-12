//! Recursive-descent parser for the conformance-driven CEL subset.
//!
//! The parser produces the crate-private source AST and leaves type checking
//! and protobuf AST compatibility to later slices. Public `Env` parsing runs a
//! separate post-parse pass when standard receiver macros should lower to
//! canonical comprehensions.

use crate::ast::{BinaryOp, Expr, UnaryOp};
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
            depth: 0,
            max_depth,
        }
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
            return Err(ErrorSet::parse(format!(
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
            Err(ErrorSet::parse(format!(
                "unexpected input at byte {}",
                self.cursor
            )))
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
        Ok(Expr::Conditional {
            condition: Box::new(condition),
            then_expr: Box::new(then_expr),
            else_expr: Box::new(else_expr),
        })
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_and()?;
        while self.consume_operator("||") {
            // Each operator deepens the left-nested tree by one level; charge it
            // before parsing the right operand so a long `a || a || …` chain is
            // rejected before it can build (and later recurse through) an
            // unbounded AST.
            self.charge_depth()?;
            expr = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(expr),
                right: Box::new(self.parse_and()?),
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_equality()?;
        while self.consume_operator("&&") {
            self.charge_depth()?;
            expr = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(expr),
                right: Box::new(self.parse_equality()?),
            };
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
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_relation()?),
            };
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
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_add()?),
            };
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
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_mul()?),
            };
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
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(self.parse_unary()?),
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        self.skip_ws();
        if self.consume_char('-') {
            self.skip_ws();
            if self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                return self.parse_number(true);
            }
            // Prefix-operator chains such as `----1` or `!!!true` recurse
            // directly through `parse_unary` without re-entering `parse_expr`,
            // so each operator must charge its own recursion level to bound the
            // native stack.
            let mut guard = self.enter_recursion()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(guard.parse_unary()?),
            });
        }
        if self.consume_char('!') {
            let mut guard = self.enter_recursion()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(guard.parse_unary()?),
            });
        }
        self.parse_member()
    }

    fn parse_member(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            self.skip_ws();
            if self.consume_char('[') {
                self.skip_ws();
                let optional = self.consume_char('?');
                let index = self.parse_expr()?;
                self.skip_ws();
                self.expect_char(']')?;
                let index = if optional {
                    Expr::OptionalIndexSelector(Box::new(index))
                } else {
                    index
                };
                expr = Expr::Index {
                    target: Box::new(expr),
                    index: Box::new(index),
                };
                continue;
            }
            if self.consume_char('(') {
                // Extract the identifier name before consuming `expr`. The
                // `let Expr::Ident(name) = expr` destructuring is not allowed
                // when `Expr: Drop` (E0509), so we clone the name first.
                let Expr::Ident(ref name_ref) = expr else {
                    return Err(ErrorSet::parse("only identifier calls are supported"));
                };
                let name = name_ref.clone();
                drop(expr); // explicit drop before re-assignment
                let args = self.parse_call_args()?;
                expr = Expr::Call { name, args };
                continue;
            }
            if self.consume_char('{') {
                // CEL parses `Qualified.Type{field: value}` as a message
                // literal, distinct from a map literal primary. The current
                // AST records only the spelled type path and field
                // expressions; descriptor validation is a checker slice.
                let type_name = message_type_name(&expr)?;
                let fields = self.parse_message_fields()?;
                expr = Expr::Message { type_name, fields };
                continue;
            }
            if self.consume_char('.') {
                self.skip_ws();
                if self.consume_char('?') {
                    let field = self.parse_field_name()?;
                    expr = Expr::OptionalSelect {
                        target: Box::new(expr),
                        field,
                    };
                    continue;
                }
                let field = self.parse_field_name()?;
                if self.consume_char('(') {
                    let args = self.parse_call_args()?;
                    expr = Expr::ReceiverCall {
                        target: Box::new(expr),
                        name: field,
                        args,
                    };
                } else {
                    expr = Expr::Select {
                        target: Box::new(expr),
                        field,
                    };
                }
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        self.skip_ws();
        if let Some((bytes, raw, prefix_len)) = self.string_literal_prefix() {
            self.cursor += prefix_len;
            return self.parse_string_or_bytes(bytes, raw);
        }
        match self.peek() {
            Some('[') => self.parse_list(),
            Some('{') => self.parse_map(),
            Some('(') => self.parse_parenthesized(),
            Some(ch) if ch.is_ascii_digit() => self.parse_number(false),
            Some('.') if self.peek_n(1).is_some_and(|ch| ch.is_ascii_digit()) => {
                self.parse_number(false)
            }
            Some('.') => self.parse_absolute_ident(),
            Some(ch) if is_ident_start(ch) => self.parse_ident_or_reserved(),
            Some(ch) => Err(ErrorSet::parse(format!("unexpected character {ch:?}"))),
            None => Err(ErrorSet::parse("expected expression")),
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
        self.expect_char('[')?;
        let mut values = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char(']') {
                break;
            }
            let optional = self.consume_char('?');
            let value = self.parse_expr()?;
            values.push(if optional {
                Expr::OptionalListElement(Box::new(value))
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
        Ok(Expr::List(values))
    }

    fn parse_map(&mut self) -> Result<Expr> {
        self.expect_char('{')?;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char('}') {
                break;
            }
            let optional = self.consume_char('?');
            let key = self.parse_expr()?;
            let key = if optional {
                Expr::OptionalMapEntryKey(Box::new(key))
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
        Ok(Expr::Map(entries))
    }

    fn parse_message_fields(&mut self) -> Result<Vec<(String, Expr)>> {
        let mut fields = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_char('}') {
                break;
            }
            let optional = self.consume_char('?');
            let field = self.parse_field_name()?;
            self.skip_ws();
            self.expect_char(':')?;
            let value = self.parse_expr()?;
            let value = if optional {
                Expr::OptionalMessageField(Box::new(value))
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
        let ident = self.parse_raw_ident()?;
        match ident.as_str() {
            "true" => Ok(Expr::Literal(Value::Bool(true))),
            "false" => Ok(Expr::Literal(Value::Bool(false))),
            "null" => Ok(Expr::Literal(Value::Null)),
            _ => Ok(Expr::Ident(ident)),
        }
    }

    fn parse_absolute_ident(&mut self) -> Result<Expr> {
        // CEL uses a leading dot to anchor name resolution at the global
        // namespace. The member parser will attach any following `.field`
        // selectors to this absolute root.
        self.expect_char('.')?;
        self.skip_ws();
        Ok(Expr::AbsoluteIdent(self.parse_raw_ident()?))
    }

    fn parse_raw_ident(&mut self) -> Result<String> {
        let start = self.cursor;
        match self.bump() {
            Some(ch) if is_ident_start(ch) => {}
            Some(ch) => return Err(ErrorSet::parse(format!("expected identifier, got {ch:?}"))),
            None => return Err(ErrorSet::parse("expected identifier")),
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
        Err(ErrorSet::parse("unterminated quoted field name"))
    }

    fn parse_number(&mut self, negative: bool) -> Result<Expr> {
        let start = self.cursor;
        if self.consume_str("0x") || self.consume_str("0X") {
            while self.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.bump();
            }
            let suffix = self.consume_uint_suffix();
            let digits = &self.source[start + 2..self.cursor - usize::from(suffix)];
            let parsed = u64::from_str_radix(digits, 16)
                .map_err(|_| ErrorSet::parse("invalid hexadecimal literal"))?;
            return if suffix {
                if negative {
                    Err(ErrorSet::parse("unsigned literal cannot be negative"))
                } else {
                    Ok(Expr::Literal(Value::Uint(parsed)))
                }
            } else if negative {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
                Ok(Expr::Literal(Value::Int(-signed)))
            } else {
                let signed = i64::try_from(parsed)
                    .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
                Ok(Expr::Literal(Value::Int(signed)))
            };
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
            let value = literal
                .parse::<f64>()
                .map_err(|_| ErrorSet::parse("invalid double literal"))?;
            return Ok(Expr::Literal(Value::Double(if negative {
                -value
            } else {
                value
            })));
        }

        let suffix = self.consume_uint_suffix();
        let digits = &self.source[start..self.cursor - usize::from(suffix)];
        if suffix {
            if negative {
                return Err(ErrorSet::parse("unsigned literal cannot be negative"));
            }
            let value = digits
                .parse::<u64>()
                .map_err(|_| ErrorSet::parse("invalid unsigned integer literal"))?;
            return Ok(Expr::Literal(Value::Uint(value)));
        }
        let signed = if negative {
            format!("-{digits}")
        } else {
            digits.to_owned()
        }
        .parse::<i64>()
        .map_err(|_| ErrorSet::parse("integer literal out of range"))?;
        Ok(Expr::Literal(Value::Int(signed)))
    }

    fn parse_string_or_bytes(&mut self, bytes: bool, raw: bool) -> Result<Expr> {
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

        if bytes {
            Ok(Expr::Literal(Value::Bytes(byte_values)))
        } else {
            Ok(Expr::Literal(Value::String(string)))
        }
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
            Err(ErrorSet::parse(format!("expected {expected:?}")))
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
    match expr {
        Expr::Ident(name) | Expr::AbsoluteIdent(name) => {
            path.push(name.clone());
            true
        }
        Expr::Select { target, field } => {
            if !collect_message_type_path(target, path) {
                return false;
            }
            path.push(field.clone());
            true
        }
        _ => false,
    }
}
