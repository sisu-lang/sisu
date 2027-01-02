//! Expression parsing, precedence climbing, interpolation, and format specs for `Parser`.

use std::mem;

#[cfg(test)]
use super::CLOSURE_SCANNED;
use super::pattern::RangeOp;
use super::{Height, Parser, PatternSite, is_place};
use crate::ast::{
    Align, Arg, BinaryOp, Block, Closure, ClosureParam, CompareOp, CondClause, Expr, ExprKind,
    FormatSpec, Ident, Part, Range as RangeExpr, Stmt, StmtKind, UnaryOp,
};
use crate::diagnostic::{
    self, ColonBound, Diagnostic, DiagnosticKind, DotVariantForm, ForeignRange, ForeignSyntaxForm,
    LogicalWord, PowerFix, SpecForm, SpecLimit,
};
use crate::lexer::{Token, TokenKind};
use crate::source::Span;
use crate::symbol::Symbol;

/// The format spec `text`, written at `at` from its `:`: `#`, or `[<^>][width][.precision]`.
/// A width is from 1 to 1000. A precision is from 0 to 30.
/// A single `#` beside those parts, in any place, is an error of its own form.
/// So is a `?` after a spec that is right without it: `?` alone, `#?` alone, and `>5?`.
/// The spec is read without the `#` first, so a spec that is wrong without it gets that error.
/// A limit error is the exception: the `#` is the first thing to remove then.
pub(super) fn format_spec(text: &str, at: Span) -> Result<FormatSpec, Diagnostic> {
    if let Some(without) = text.strip_suffix('?') {
        let form = match without {
            "" => Some(SpecForm::Debug),
            "#" => Some(SpecForm::PrettyDebug),
            _ if plain_format_spec(without, at).is_ok() => Some(SpecForm::DebugSpec),
            _ => None,
        };
        if let Some(form) = form {
            return Err(DiagnosticKind::UnsupportedFormatSpec { at, form }.into());
        }
    }
    if text.matches('#').count() == 1 {
        let without = text.replacen('#', "", 1);
        if without.is_empty() {
            return Ok(FormatSpec {
                align: None,
                width: None,
                precision: None,
                pretty: true,
                span: at,
            });
        }
        return Err(match plain_format_spec(&without, at) {
            Err(error) if error.code() != diagnostic::Code::FormatSpecLimit => error,
            result => DiagnosticKind::UnsupportedFormatSpec {
                at,
                form: SpecForm::Pretty(result.err().map(|_| spec_limit(&without))),
            }
            .into(),
        });
    }
    plain_format_spec(text, at)
}

/// The parts of the plain spec `text`, which has the right shape: the alignment, the digits of
/// the width, the digits of the precision if a `.` is there, and what is left over.
fn split_spec(text: &str) -> (Option<Align>, &str, Option<&str>, &str) {
    let align = match text.as_bytes().first() {
        Some(b'<') => Some(Align::Left),
        Some(b'>') => Some(Align::Right),
        Some(b'^') => Some(Align::Center),
        _ => None,
    };
    // An alignment is one ASCII byte.
    let rest = &text[usize::from(align.is_some())..];
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (width, rest) = rest.split_at(digits(rest));
    let (precision, rest) = match rest.strip_prefix('.') {
        Some(after) => {
            let (precision, rest) = after.split_at(digits(after));
            (Some(precision), rest)
        }
        None => (None, rest),
    };
    (align, width, precision, rest)
}

/// A width from 1 to 1000, or `None` when `digits` are empty, too many, or too large.
fn width_in_limit(digits: &str) -> Option<u16> {
    digits.parse::<u16>().ok().filter(|&w| w <= 1000)
}

/// A precision from 0 to 30, or `None` when `digits` are empty, too many, or too large.
fn precision_in_limit(digits: &str) -> Option<u8> {
    digits.parse::<u8>().ok().filter(|&p| p <= 30)
}

/// Which limits the plain spec `text` passes. `text` is a spec that `plain_format_spec` rejects
/// with a limit error, so at least one part passes.
fn spec_limit(text: &str) -> SpecLimit {
    let (_, width, precision, _) = split_spec(text);
    let wide = !width.is_empty() && width_in_limit(width).is_none();
    let fine = precision.is_some_and(|p| precision_in_limit(p).is_none());
    match (wide, fine) {
        (true, true) => SpecLimit::Both,
        (true, false) => SpecLimit::Width,
        _ => SpecLimit::Precision,
    }
}

/// The format spec `text` without a `#`: `[<^>][width][.precision]`.
fn plain_format_spec(text: &str, at: Span) -> Result<FormatSpec, Diagnostic> {
    let (align, width, precision, rest) = split_spec(text);
    if !rest.is_empty() || width.starts_with('0') {
        return Err(DiagnosticKind::UnsupportedFormatSpec {
            at,
            form: SpecForm::Plain,
        }
        .into());
    }
    if precision.is_some_and(str::is_empty) || (width.is_empty() && precision.is_none()) {
        return Err(DiagnosticKind::MalformedFormatSpec { at }.into());
    }
    let limit = |width| Diagnostic::from(DiagnosticKind::FormatSpecLimit { at, width });
    let width = match width {
        "" => None,
        w => Some(width_in_limit(w).ok_or_else(|| limit(true))?),
    };
    let precision = match precision {
        None => None,
        Some(p) => Some(precision_in_limit(p).ok_or_else(|| limit(false))?),
    };
    Ok(FormatSpec {
        align,
        width,
        precision,
        pretty: false,
        span: at,
    })
}

/// An infix operator other than the comparisons of level 4.
enum Infix {
    Binary(BinaryOp),
    Coalesce,
}

/// The level and operator of an infix operator token.
fn infix_op(kind: &TokenKind) -> Option<(u8, Infix)> {
    Some(match kind {
        TokenKind::OrOr => (1, Infix::Binary(BinaryOp::Or)),
        TokenKind::AndAnd => (2, Infix::Binary(BinaryOp::And)),
        TokenKind::EqEq => (3, Infix::Binary(BinaryOp::Eq)),
        TokenKind::NotEq => (3, Infix::Binary(BinaryOp::Ne)),
        TokenKind::QuestionQuestion => (5, Infix::Coalesce),
        TokenKind::Amp => (6, Infix::Binary(BinaryOp::BitAnd)),
        TokenKind::Pipe => (6, Infix::Binary(BinaryOp::BitOr)),
        TokenKind::Caret => (6, Infix::Binary(BinaryOp::BitXor)),
        TokenKind::Shl => (6, Infix::Binary(BinaryOp::Shl)),
        TokenKind::Shr => (6, Infix::Binary(BinaryOp::Shr)),
        TokenKind::Plus => (7, Infix::Binary(BinaryOp::Add)),
        TokenKind::Minus => (7, Infix::Binary(BinaryOp::Sub)),
        TokenKind::Star => (8, Infix::Binary(BinaryOp::Mul)),
        TokenKind::Slash => (8, Infix::Binary(BinaryOp::Div)),
        TokenKind::Percent => (8, Infix::Binary(BinaryOp::Rem)),
        _ => return None,
    })
}

/// The level of `**`, which binds as `*` does.
const POWER_LEVEL: u8 = 8;

/// Returns the first or last operand and operator span of an unparenthesized comparison chain.
fn compare_edge(expr: &Expr, first: bool) -> Option<(&Expr, Span)> {
    if is_parenthesized(expr) {
        return None;
    }
    let ExprKind::Compare {
        operands, op_spans, ..
    } = &expr.kind
    else {
        return None;
    };
    if first {
        Some((&operands[0], op_spans[0]))
    } else {
        Some((&operands[operands.len() - 1], op_spans[op_spans.len() - 1]))
    }
}

/// Whether `e` has outer parentheses around its full operator span.
fn is_parenthesized(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Coalesce { lhs, rhs, .. } => {
            e.span != lhs.span.to(rhs.span)
        }
        ExprKind::Compare { operands, .. } => operands
            .last()
            .is_some_and(|last| e.span != operands[0].span.to(last.span)),
        ExprKind::Is {
            scrutinee, pattern, ..
        } => e.span != scrutinee.span.to(pattern.span),
        _ => false,
    }
}

/// Whether `op` is a shift operator (`<<` or `>>`).
fn is_shift(op: BinaryOp) -> bool {
    matches!(op, BinaryOp::Shl | BinaryOp::Shr)
}

/// Whether `op` is an arithmetic binary operator (`+`, `-`, `*`, `/`, or `%`).
fn is_arithmetic(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem
    )
}

/// Whether an unparenthesized `inner` directly inside `outer` (`None` means `??`) requires
/// parentheses.
fn bitwise_mix_needs_parens(outer: Option<BinaryOp>, inner: Option<BinaryOp>) -> bool {
    match (outer, inner) {
        (Some(o), Some(i)) if o.is_bitwise() && i.is_bitwise() => {
            (is_shift(o) && is_shift(i)) || o != i
        }
        (Some(o), Some(i)) => {
            (o.is_bitwise() && is_arithmetic(i)) || (is_arithmetic(o) && i.is_bitwise())
        }
        (Some(o), None) => o.is_bitwise(),
        (None, Some(i)) => i.is_bitwise(),
        (None, None) => false,
    }
}

/// Whether `e`, whose tokens are `tokens`, is a plain operand of a `**` that `.pow` can replace:
/// a name, a float literal, a call, a field, a method call, an index, or anything in
/// parentheses. The right side may be any literal too.
fn power_operand(e: &Expr, tokens: &[Token], right: bool) -> bool {
    match e.kind {
        ExprKind::Name(_)
        | ExprKind::Float(_)
        | ExprKind::Call { .. }
        | ExprKind::Field { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Index { .. } => true,
        ExprKind::Int { negative: None, .. }
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Byte(_)
        | ExprKind::ByteStr(_)
        | ExprKind::Str(_) => right,
        _ => parenthesised(tokens),
    }
}

/// Whether one pair of parentheses holds the whole of `tokens`: it starts with a `(` whose `)`
/// is the last token. `(a) * (b)` does not.
fn parenthesised(tokens: &[Token]) -> bool {
    let [first, inner @ .., last] = tokens else {
        return false;
    };
    if first.kind != TokenKind::LParen || last.kind != TokenKind::RParen {
        return false;
    }
    let mut open = 1usize;
    for token in inner {
        match token.kind {
            TokenKind::LParen => open += 1,
            TokenKind::RParen => {
                open -= 1;
                if open == 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

/// Whether `kind` begins a postfix link (`.`, `?.`, `?` or `[`); `postfix` and `at_int_literal`
/// share it.
fn starts_postfix(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Dot | TokenKind::QuestionDot | TokenKind::Question | TokenKind::LBracket
    )
}

/// Index of the `.` token after a `?` when only `Newline` tokens separate them.
fn question_dot_pos(tokens: &[Token], after_question: usize) -> Option<usize> {
    let mut i = after_question;
    while tokens[i].kind == TokenKind::Newline {
        i += 1;
    }
    (tokens[i].kind == TokenKind::Dot).then_some(i)
}

/// Whether an end follows the `..` or `..=` that was just read, when the next token is `kind`:
/// an operand does. So does a `{` block expression. In the head of a `for`, `if`, `while` or
/// `match`, `header` holds and the `{` opens the body. An integer literal starts an end too, so
/// one too large for any integer type gets its own error, not a range with no end.
fn range_end_starts(kind: &TokenKind, header: bool) -> bool {
    starts_operand(kind)
        || (*kind == TokenKind::LBrace && !header)
        || matches!(kind, TokenKind::Int(_))
}

/// Whether `kind` begins an operand that `unary` and `primary` take. A `_`, a leading `.` and
/// the magnitude of `i64::MIN` start no operand: they are errors there. A `{` does not count:
/// after an operator it opens the body of an `if`, `while`, `for` or `match` more often than a
/// block operand. A fix that writes an operator before such a token would swap one error for
/// another.
pub(super) fn starts_word_habit_operand(kind: &TokenKind) -> bool {
    starts_operand(kind)
        && !matches!(
            kind,
            TokenKind::LParen | TokenKind::LBracket | TokenKind::Minus
        )
}

pub(super) fn starts_operand(kind: &TokenKind) -> bool {
    match kind {
        TokenKind::Int(magnitude) => magnitude.is_some(),
        _ => matches!(
            kind,
            TokenKind::Float(_)
                | TokenKind::Char(_)
                | TokenKind::Byte(_)
                | TokenKind::ByteStr(_)
                | TokenKind::Str(_)
                | TokenKind::StrHead(_)
                | TokenKind::Ident(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::SelfKw
                | TokenKind::NoneKw
                | TokenKind::Todo
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::If
                | TokenKind::Loop
                | TokenKind::Match
                | TokenKind::Return
                | TokenKind::Fail
                | TokenKind::Break
                | TokenKind::Continue
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Tilde
                | TokenKind::Move
        ),
    }
}

fn compare_op(kind: &TokenKind) -> Option<CompareOp> {
    Some(match kind {
        TokenKind::Lt => CompareOp::Lt,
        TokenKind::Le => CompareOp::Le,
        TokenKind::Gt => CompareOp::Gt,
        TokenKind::Ge => CompareOp::Ge,
        _ => return None,
    })
}

/// Whether the leftmost operand of `e` is a unary minus or a negative literal: `-1`, `-a * b`,
/// `-1 + n` and `--1` are, `n - 1` is not.
fn starts_negative(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Unary {
            op: UnaryOp::Neg, ..
        } => true,
        ExprKind::Int { negative, .. } => negative.is_some(),
        ExprKind::Binary { lhs, .. } | ExprKind::Coalesce { lhs, .. } => starts_negative(lhs),
        ExprKind::Compare { operands, .. } => operands.first().is_some_and(starts_negative),
        _ => false,
    }
}

/// Whether the place `e` starts at a name or `self`, so that to write it twice is to read the same
/// thing twice: `f().x` is a place, and `f` would run twice.
fn is_named(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(_) | ExprKind::SelfValue => true,
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => is_named(base),
        _ => false,
    }
}

impl<'a> Parser<'a> {
    pub(super) fn expr(&mut self) -> Result<Expr, Diagnostic> {
        self.range_expr(false)
    }

    /// Runs `parse` with `header` set to `header`, and restores it after, also on an error.
    pub(super) fn headed<T>(&mut self, header: bool, parse: impl FnOnce(&mut Self) -> T) -> T {
        let outer = mem::replace(&mut self.header, header);
        let outer_stop = if header {
            self.stop_before_let
        } else {
            mem::replace(&mut self.stop_before_let, false)
        };
        let outer_closure = if header {
            self.no_closure
        } else {
            mem::replace(&mut self.no_closure, false)
        };
        let parsed = parse(self);
        self.header = outer;
        self.stop_before_let = outer_stop;
        self.no_closure = outer_closure;
        parsed
    }

    /// Runs `parse` with `no_closure` set, and restores it after, also on an error.
    pub(super) fn without_closure<T>(
        &mut self,
        no_closure: bool,
        parse: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let outer = mem::replace(&mut self.no_closure, no_closure);
        let parsed = parse(self);
        self.no_closure = outer;
        parsed
    }

    /// Reads the token kind at `at` and counts the visit for the linearity test.
    fn scan_closure_tok(&self, at: usize) -> Option<&'a TokenKind> {
        let token = self.tokens.get(at)?;
        #[cfg(test)]
        CLOSURE_SCANNED.set(CLOSURE_SCANNED.get() + 1);
        Some(&token.kind)
    }

    /// Whether a closure parameter list followed by `=>` starts at `self.pos`.
    pub(super) fn closure_follows(&self) -> bool {
        if self.no_closure {
            return false;
        }
        let mut at = self.pos;
        match self.scan_closure_tok(at) {
            Some(TokenKind::Ident(_) | TokenKind::Underscore) => {
                matches!(self.scan_closure_tok(at + 1), Some(TokenKind::FatArrow))
            }
            Some(TokenKind::LParen) => {
                at += 1;
                let mut tok = self.scan_closure_tok(at);
                if matches!(tok, Some(TokenKind::RParen)) {
                    return matches!(self.scan_closure_tok(at + 1), Some(TokenKind::FatArrow));
                }
                loop {
                    if matches!(tok, Some(TokenKind::Mut | TokenKind::Move)) {
                        at += 1;
                        tok = self.scan_closure_tok(at);
                    }
                    if !matches!(tok, Some(TokenKind::Ident(_) | TokenKind::Underscore)) {
                        return false;
                    }
                    at += 1;
                    tok = self.scan_closure_tok(at);
                    if matches!(tok, Some(TokenKind::Colon)) {
                        at += 1;
                        if !self.scan_closure_type(&mut at) {
                            return false;
                        }
                        tok = self.scan_closure_tok(at);
                    }
                    match tok {
                        Some(TokenKind::Comma) => {
                            at += 1;
                            tok = self.scan_closure_tok(at);
                            if matches!(tok, Some(TokenKind::RParen)) {
                                at += 1;
                                break;
                            }
                        }
                        Some(TokenKind::RParen) => {
                            at += 1;
                            break;
                        }
                        _ => return false,
                    }
                }
                matches!(self.scan_closure_tok(at), Some(TokenKind::FatArrow))
            }
            _ => false,
        }
    }

    /// Scans a closure parameter type through its terminating `,` or `)` at depth 0.
    fn scan_closure_type(&self, at: &mut usize) -> bool {
        let mut brackets = 0usize;
        let mut angles = 0usize;
        while let Some(kind) = self.scan_closure_tok(*at) {
            match kind {
                TokenKind::Comma | TokenKind::RParen if brackets == 0 && angles == 0 => {
                    return true;
                }
                TokenKind::LParen | TokenKind::LBracket => brackets += 1,
                TokenKind::RParen | TokenKind::RBracket => {
                    let Some(next) = brackets.checked_sub(1) else {
                        return false;
                    };
                    brackets = next;
                }
                TokenKind::Lt => angles += 1,
                TokenKind::Gt if angles > 0 => angles -= 1,
                TokenKind::Shr if angles >= 2 => angles -= 2,
                TokenKind::Gt
                | TokenKind::Shr
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::StrHead(_)
                | TokenKind::StrTail(_)
                | TokenKind::Newline
                | TokenKind::Semicolon
                | TokenKind::Eof => return false,
                _ => {}
            }
            *at += 1;
        }
        false
    }

    /// Parses a closure expression: `x => body`, `_ => body`, `() => body`, or `(params) => body`.
    fn closure(&mut self) -> Result<Expr, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        let (params, params_span) = if self.at(&TokenKind::LParen) {
            let open = self.bump().span;
            let mut params = Vec::new();
            if !self.at(&TokenKind::RParen) {
                loop {
                    let mode = self.eat_fn_param_mode();
                    let name = self.param_name()?;
                    let ty = if self.eat(&TokenKind::Colon).is_some() {
                        Some(self.child(base, &mut reach, Self::parse_type)?)
                    } else {
                        None
                    };
                    params.push(ClosureParam { mode, name, ty });
                    if self.eat(&TokenKind::Comma).is_none() || self.at(&TokenKind::RParen) {
                        break;
                    }
                }
            }
            let close = self.expect(&TokenKind::RParen)?.span;
            (params, open.to(close))
        } else {
            let name = self.param_name()?;
            let span = name.span;
            (
                vec![ClosureParam {
                    mode: crate::ast::ParamMode::Plain,
                    name,
                    ty: None,
                }],
                span,
            )
        };
        let arrow = self.expect(&TokenKind::FatArrow)?.span;
        // Clear outer loop labels and loops so closure bodies cannot break to or clash with
        // enclosing labels, then restore them on every exit.
        let saved_labels = mem::take(&mut self.labels);
        let saved_loops = mem::take(&mut self.loops);
        let body = self.child(base, &mut reach, Self::arm_body);
        self.labels = saved_labels;
        self.loops = saved_loops;
        let body = body?;
        self.depth = reach;
        let span = params_span.to(body.span);
        Ok(Expr {
            span,
            kind: ExprKind::Closure(Box::new(Closure {
                params,
                params_span,
                arrow,
                body,
            })),
        })
    }

    /// Parses an expression, or a range `a..b`, `a..=b`, `a..`, `..b`, `..=b` or `..`, which
    /// binds looser than every operator.
    pub(super) fn range_expr(&mut self, source: bool) -> Result<Expr, Diagnostic> {
        self.range_expr_inner(1, source)
    }

    /// Parses an expression or range whose bounds start at precedence level `min`.
    fn range_expr_from(&mut self, min: u8) -> Result<Expr, Diagnostic> {
        self.range_expr_inner(min, false)
    }

    fn range_expr_inner(&mut self, min: u8, source: bool) -> Result<Expr, Diagnostic> {
        self.descend()?;
        if !source && self.closure_follows() {
            return self.closure();
        }
        let base = self.depth;
        let start = if self.at_range_op() {
            None
        } else {
            let start = self.binary_from(min)?;
            if !self.at_range_op() {
                return Ok(start);
            }
            Some(start)
        };
        let dots = self.peek().span;
        let pos = self.pos;
        let Some(op) = self.range_op() else {
            unreachable!("the next token should be a range operator")
        };
        if let RangeOp::Foreign { at, lt } = op {
            let Some(start) = start else {
                // Nothing to write the fix from: the error is the operand that is missing.
                self.pos = pos;
                return self.binary_from(min);
            };
            let end = self.binary_from(min).ok().map(|end| end.span);
            return Err(self.foreign_range(at, lt, Some(start.span), end, source));
        }
        // The range is the parent of its bounds: one level more, as an operator is.
        let wrapped = self.depth.link();
        self.reach(wrapped)?;
        self.depth = base.link();
        let end = if range_end_starts(&self.peek().kind, self.header) {
            Some(self.binary_from(min)?)
        } else {
            None
        };
        self.depth = self.depth.max(wrapped);
        let span = start
            .as_ref()
            .map_or(dots, |start| start.span)
            .to(self.last_span());
        let range = RangeExpr {
            start: start.map(Box::new),
            end: end.map(Box::new),
            inclusive: matches!(op, RangeOp::Inclusive),
            span,
        };
        Ok(Expr {
            span,
            kind: ExprKind::Range(range),
        })
    }

    /// Whether the next token is `..` or `..=`.
    fn at_range_op(&self) -> bool {
        matches!(self.peek().kind, TokenKind::DotDot | TokenKind::DotDotEq)
    }

    /// Runs `self.binary(min)` and checks its unparenthesized bitwise mixes once.
    fn binary_from(&mut self, min: u8) -> Result<Expr, Diagnostic> {
        let expr = self.binary(min)?;
        self.check_bitwise_mixes(&expr);
        Ok(expr)
    }

    /// Precedence climbing over levels 1 to 8; `min` is the lowest level to accept.
    /// Each operator adds a level: `1 + 1 + 1` builds a tree that is as deep as it is long.
    #[expect(
        clippy::too_many_lines,
        reason = "precedence climbing keeps `==`, `!=`, `is`, and infix operators in one loop"
    )]
    fn binary(&mut self, min: u8) -> Result<Expr, Diagnostic> {
        let base = self.depth;
        let mut lhs = self.unary()?;
        loop {
            let kind = &self.peek().kind;
            if self.stop_before_let
                && matches!(kind, TokenKind::AndAnd | TokenKind::OrOr)
                && self
                    .tokens
                    .get(self.pos + 1)
                    .is_some_and(|t| t.kind == TokenKind::Let)
            {
                return Ok(lhs);
            }
            if compare_op(kind).is_some() {
                if min > 4 {
                    return Ok(lhs);
                }
                lhs = self.comparison_chain(lhs, base)?;
            } else if *kind == TokenKind::StarStar {
                // `**` binds as `*` does.
                if POWER_LEVEL < min {
                    return Ok(lhs);
                }
                return Err(self.power_operator(&lhs, base));
            } else if *kind == TokenKind::Is {
                if min > 3 {
                    return Ok(lhs);
                }
                let wrapped = self.depth.link();
                self.reach(wrapped)?;
                let is_span = self.bump().span;
                if matches!(lhs.kind, ExprKind::Compare { .. }) && !is_parenthesized(&lhs) {
                    return Err(DiagnosticKind::EqualityChain {
                        at: is_span,
                        with_is: true,
                    }
                    .into());
                }
                self.depth = base.link();
                let pattern = self.pattern_in(PatternSite::Is)?;
                self.depth = self.depth.max(wrapped);
                let span = lhs.span.to(pattern.span);
                lhs = Expr {
                    span,
                    kind: ExprKind::Is {
                        scrutinee: Box::new(lhs),
                        is_span,
                        pattern: Box::new(pattern),
                    },
                };
                if compare_op(&self.peek().kind).is_some()
                    || matches!(
                        self.peek().kind,
                        TokenKind::EqEq | TokenKind::NotEq | TokenKind::Is
                    )
                {
                    return Err(DiagnosticKind::EqualityChain {
                        at: self.peek().span,
                        with_is: true,
                    }
                    .into());
                }
                // Stop higher-precedence climbing so `x is 1 + 2` does not parse as `(x is 1) + 2`.
                if self.peek().kind == TokenKind::StarStar
                    || infix_op(&self.peek().kind).is_some_and(|(level, _)| level > 3)
                {
                    return Ok(lhs);
                }
            } else if let Some((level, op)) = infix_op(kind) {
                if level < min {
                    return Ok(lhs);
                }
                // The operator is the parent of everything parsed so far: one level more.
                let wrapped = self.depth.link();
                self.reach(wrapped)?;
                let op_span = self.bump().span;
                if let Some(inc) = self.postfix_inc_dec(&op, op_span) {
                    return Err(DiagnosticKind::ForeignSyntax {
                        form: ForeignSyntaxForm::IncDec { inc },
                        at: op_span.to(self.peek().span),
                    }
                    .into());
                }
                if level == 3
                    && let Some((last, left_cmp)) = compare_edge(&lhs, false)
                    && let Some(err) = self.comparison_bracket_error(last, left_cmp, op_span)
                {
                    return Err(err);
                }
                self.depth = base.link();
                // `??` is right-associative: its right side starts at its own level.
                let rhs = if matches!(op, Infix::Coalesce) {
                    let start_pos = self.pos;
                    self.binary(level)
                        .map_err(|error| self.double_question_error(start_pos, op_span, error))?
                } else {
                    self.binary(level + 1)?
                };
                if level == 3 {
                    if let Some((first, right_cmp)) = compare_edge(&rhs, true)
                        && let Some(err) = self.comparison_bracket_error(first, op_span, right_cmp)
                    {
                        return Err(err);
                    }
                    if matches!(
                        self.peek().kind,
                        TokenKind::EqEq | TokenKind::NotEq | TokenKind::Is
                    ) {
                        if let Some((last, left_cmp)) = compare_edge(&rhs, false)
                            && let Some(err) =
                                self.comparison_bracket_error(last, left_cmp, self.peek().span)
                        {
                            return Err(err);
                        }
                        if let Some(err) =
                            self.comparison_bracket_error(&rhs, op_span, self.peek().span)
                        {
                            return Err(err);
                        }
                        return Err(DiagnosticKind::EqualityChain {
                            at: self.peek().span,
                            with_is: self.peek().kind == TokenKind::Is,
                        }
                        .into());
                    }
                }
                self.depth = self.depth.max(wrapped);
                let span = lhs.span.to(rhs.span);
                let (lhs_box, rhs_box) = (Box::new(lhs), Box::new(rhs));
                lhs = Expr {
                    span,
                    kind: match op {
                        Infix::Binary(op) => ExprKind::Binary {
                            op,
                            op_span,
                            lhs: lhs_box,
                            rhs: rhs_box,
                        },
                        Infix::Coalesce => ExprKind::Coalesce {
                            op_span,
                            lhs: lhs_box,
                            rhs: rhs_box,
                        },
                    },
                };
            } else {
                if min <= 3
                    && let Some(error) = self.foreign_infix()
                {
                    return Err(error);
                }
                return Ok(lhs);
            }
        }
    }

    /// The index of `base[`, whose `[` is `open`, up to the `]`, and the span of the `]`. A range
    /// written with `:`, as Python and Go write it, is reported and read as the range it names;
    /// `[:]` gives `None`, which is the whole `base`. A step is the error of the `]` that is
    /// missing.
    fn index(&mut self, base: &Expr, open: Span) -> Result<(Option<Expr>, Span), Diagnostic> {
        let start = if self.at(&TokenKind::Colon) {
            None
        } else {
            Some(self.expr()?)
        };
        // A bound that is a range has no colon form: `xs[0..1:2]` is a step to the `]` check.
        let ranged = matches!(start.as_ref().map(|e| &e.kind), Some(ExprKind::Range(_)));
        let colon = if ranged {
            None
        } else {
            self.eat(&TokenKind::Colon).map(|colon| colon.span)
        };
        let Some(colon) = colon else {
            let close = self.expect(&TokenKind::RBracket)?.span;
            return Ok((start, close));
        };
        // Not `expr`: `xs[0:1..2]` reads `1` and meets the `..` where the `]` should be.
        let end = if range_end_starts(&self.peek().kind, false) {
            Some(self.binary_from(1)?)
        } else {
            None
        };
        let close = self.expect(&TokenKind::RBracket)?.span;
        let bound = |bound: &Option<Expr>| bound.as_ref().map(|e| self.colon_bound(e));
        let form = ForeignRange::Colon {
            base: self.line_text(base.span).into_owned(),
            base_place: is_place(base) && is_named(base),
            start: bound(&start),
            end: bound(&end),
            whole: (start.is_none() && end.is_none()).then(|| open.to(close)),
        };
        // A negative bound has no fix that replaces the colon: the report points at the bound.
        let at = [&start, &end]
            .into_iter()
            .flatten()
            .find(|bound| starts_negative(bound))
            .map_or(colon, |bound| bound.span);
        self.recovered
            .push(DiagnosticKind::ForeignRange { form, at }.into());
        if start.is_none() && end.is_none() {
            return Ok((None, close));
        }
        let span = start.as_ref().map_or(colon, |start| start.span);
        let span = span.to(end.as_ref().map_or(colon, |end| end.span));
        let range = RangeExpr {
            start: start.map(Box::new),
            end: end.map(Box::new),
            inclusive: false,
            span,
        };
        let index = Expr {
            span,
            kind: ExprKind::Range(range),
        };
        Ok((Some(index), close))
    }

    /// The bound `e` of `base[start:end]`: Python counts a negative one from the end.
    fn colon_bound(&self, e: &Expr) -> ColonBound {
        if starts_negative(e) {
            ColonBound::Negative
        } else {
            ColonBound::Plain(self.line_text(e.span).into_owned())
        }
    }

    /// The error for the `**` that is next, after `lhs`: the right side parses as `*`'s would,
    /// and a `=` straight after the `**` is part of the error, so `x **= 2` is reported once.
    /// The unsafe fix is `lhs.pow(rhs)`: offered when both sides are plain operands, and not
    /// for `**=` or a chain of `**`, which Python reads from the right.
    fn power_operator(&mut self, lhs: &Expr, base: Height) -> Diagnostic {
        let left_ok = power_operand(lhs, self.operand_tokens(lhs), false);
        let at = self.bump().span;
        let assign = self.eat(&TokenKind::Eq).is_some();
        self.depth = base.link();
        let rhs = match self.binary(POWER_LEVEL + 1) {
            Ok(rhs) => rhs,
            Err(error) => return error,
        };
        let fix = (left_ok
            && !assign
            && !self.at(&TokenKind::StarStar)
            && power_operand(&rhs, self.operand_tokens(&rhs), true))
        .then_some(PowerFix {
            left: lhs.span,
            right: rhs.span,
        });
        DiagnosticKind::PowerOperator { at, fix }.into()
    }

    /// The tokens of `e`, the expression just parsed: those back from the last consumed one to
    /// the first, which starts where `e` does.
    fn operand_tokens(&self, e: &Expr) -> &'a [Token] {
        let consumed = &self.tokens[..self.pos];
        let first = consumed
            .iter()
            .rposition(|t| t.span.start() == e.span.start())
            .expect("the first token of an expression just parsed should be consumed");
        &consumed[first..]
    }

    /// Level 4: `first` and every `<`/`<=`/`>`/`>=` operand after it, as one node, which is one
    /// link of the chain of operators that ends with it.
    fn comparison_chain(&mut self, first: Expr, base: Height) -> Result<Expr, Diagnostic> {
        let start = first.span;
        // The chain is the parent of `first`: one level more.
        let mut reach = self.depth.link();
        self.reach(reach)?;
        let mut operands = vec![first];
        let mut ops: Vec<CompareOp> = Vec::new();
        let mut op_spans: Vec<Span> = Vec::new();
        while let Some(op) = compare_op(&self.peek().kind) {
            if let (Some(middle), Some(&left_cmp)) = (operands.last(), op_spans.last())
                && let Some(err) = self.comparison_bracket_error(middle, left_cmp, self.peek().span)
            {
                return Err(err);
            }
            if ops
                .first()
                .is_some_and(|first| first.is_less() != op.is_less())
            {
                return Err(DiagnosticKind::ComparisonDirection {
                    at: self.peek().span,
                }
                .into());
            }
            op_spans.push(self.bump().span);
            ops.push(op);
            self.depth = base.link();
            operands.push(self.binary(5)?);
            reach = reach.max(self.depth);
        }
        self.depth = reach;
        Ok(Expr {
            span: start.to(self.last_span()),
            kind: ExprKind::Compare {
                operands,
                ops,
                op_spans,
            },
        })
    }

    /// Returns `E0195` when `expr` is an unparenthesized bitwise binary operator flanked by
    /// comparisons at `left_cmp` and `right_cmp`.
    fn comparison_bracket_error(
        &self,
        expr: &Expr,
        left_cmp: Span,
        right_cmp: Span,
    ) -> Option<Diagnostic> {
        if is_parenthesized(expr) {
            return None;
        }
        let ExprKind::Binary {
            op,
            op_span,
            lhs,
            rhs,
        } = &expr.kind
        else {
            return None;
        };
        if !op.is_bitwise() {
            return None;
        }
        let chained = matches!(
            &lhs.kind,
            ExprKind::Binary { op, .. } if op.is_bitwise() && !is_parenthesized(lhs)
        );
        let detail =
            if matches!(op, BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor) && !chained {
                let lhs_text = self.line_text(lhs.span);
                let rhs_text = self.line_text(rhs.span);
                (!lhs_text.contains('\n') && !rhs_text.contains('\n'))
                    .then(|| (lhs_text.into_owned(), rhs_text.into_owned()))
            } else {
                None
            };
        Some(
            DiagnosticKind::NeedsParentheses {
                at: *op_span,
                form: diagnostic::NeedsParenthesesForm::BetweenComparisons {
                    op: op.text(),
                    left_cmp,
                    right_cmp,
                    detail,
                },
            }
            .into(),
        )
    }

    /// Checks every unparenthesized `Binary`, `Coalesce`, and `Compare` node under `expr` in one
    /// linear pass, stopping at parenthesized subexpressions that `range_expr` already checked.
    fn check_bitwise_mixes(&mut self, expr: &Expr) {
        if is_parenthesized(expr) {
            return;
        }
        let mut stack = vec![expr];
        while let Some(node) = stack.pop() {
            match &node.kind {
                ExprKind::Binary {
                    op,
                    op_span,
                    lhs,
                    rhs,
                } => {
                    self.record_bitwise_mix(Some(*op), *op_span, lhs, rhs);
                    if !is_parenthesized(rhs) {
                        stack.push(rhs);
                    }
                    if !is_parenthesized(lhs) {
                        stack.push(lhs);
                    }
                }
                ExprKind::Coalesce { op_span, lhs, rhs } => {
                    self.record_bitwise_mix(None, *op_span, lhs, rhs);
                    if !is_parenthesized(rhs) {
                        stack.push(rhs);
                    }
                    if !is_parenthesized(lhs) {
                        stack.push(lhs);
                    }
                }
                ExprKind::Compare { operands, .. } => {
                    for operand in operands.iter().rev() {
                        if !is_parenthesized(operand) {
                            stack.push(operand);
                        }
                    }
                }
                ExprKind::Is { scrutinee, .. } if !is_parenthesized(scrutinee) => {
                    stack.push(scrutinee);
                }
                _ => {}
            }
        }
    }

    /// Records at most one `E0195` mix diagnostic for an outer `Binary` or `Coalesce` node.
    fn record_bitwise_mix(
        &mut self,
        outer_op: Option<BinaryOp>,
        outer_span: Span,
        lhs: &Expr,
        rhs: &Expr,
    ) {
        let mut inner = Vec::new();
        let mut two_shifts = false;
        for child in [lhs, rhs] {
            if is_parenthesized(child) {
                continue;
            }
            let (inner_op, inner_span) = match &child.kind {
                ExprKind::Binary { op, op_span, .. } => (Some(*op), *op_span),
                ExprKind::Coalesce { op_span, .. } => (None, *op_span),
                _ => continue,
            };
            if bitwise_mix_needs_parens(outer_op, inner_op) {
                if outer_op.is_some_and(is_shift) && inner_op.is_some_and(is_shift) {
                    two_shifts = true;
                }
                inner.push((inner_op.map_or("??", BinaryOp::text), inner_span));
            }
        }
        if !inner.is_empty() {
            self.recovered.push(
                DiagnosticKind::NeedsParentheses {
                    at: outer_span,
                    form: diagnostic::NeedsParenthesesForm::Mix {
                        outer: outer_op.map_or("??", BinaryOp::text),
                        inner,
                        two_shifts,
                    },
                }
                .into(),
            );
        }
    }

    fn unary(&mut self) -> Result<Expr, Diagnostic> {
        let op = match self.peek().kind {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            TokenKind::Tilde => UnaryOp::BitNot,
            TokenKind::Plus
                if self.tokens[self.pos + 1].kind == TokenKind::Plus
                    && self.peek().span.end() == self.tokens[self.pos + 1].span.start() =>
            {
                let at = self.peek().span.to(self.tokens[self.pos + 1].span);
                return Err(DiagnosticKind::ForeignSyntax {
                    form: ForeignSyntaxForm::IncDec { inc: true },
                    at,
                }
                .into());
            }
            TokenKind::Mut => return Err(self.mut_not_argument(false)),
            TokenKind::Move => {
                self.reach(self.depth.link())?;
                let keyword = self.bump().span;
                let operand = self.unary()?;
                return Ok(Expr {
                    span: keyword.to(operand.span),
                    kind: ExprKind::Move {
                        keyword,
                        operand: Box::new(operand),
                    },
                });
            }
            _ => return self.postfix(),
        };
        // Each prefix operator is a link of a chain.
        self.reach(self.depth.link())?;
        let start = self.bump().span;
        if matches!(op, UnaryOp::Neg) && self.at_int_literal() {
            // A unary `-` before an integer literal with no postfix link forms one negative
            // literal. The checker tests it against signed widths and rejects unsigned widths.
            let literal = self.peek().span;
            let TokenKind::Int(magnitude) = self.bump().kind else {
                unreachable!("at_int_literal checked TokenKind::Int");
            };
            return Ok(Expr {
                span: start.to(literal),
                kind: ExprKind::Int {
                    magnitude,
                    literal,
                    negative: Some(start),
                },
            });
        }
        let operand = self.unary()?;
        Ok(Expr {
            span: start.to(operand.span),
            kind: ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
        })
    }

    /// Whether the next token is an integer literal that nothing postfix follows. A `.`, `?.` or
    /// `[` binds before `-`, splitting the literal from the unary operator.
    fn at_int_literal(&self) -> bool {
        // `Int` is never `Eof`, so the token after it exists.
        matches!(self.peek().kind, TokenKind::Int(_))
            && !starts_postfix(&self.tokens[self.pos + 1].kind)
    }

    /// `primary` followed by any number of `.field`, `.method(args)`, `?.field`,
    /// `?.method(args)` and `[index]`.
    fn postfix(&mut self) -> Result<Expr, Diagnostic> {
        let base = self.depth;
        let mut expr = self.primary()?;
        loop {
            // Each link is the parent of everything parsed so far: one level more.
            let wrapped = self.depth.link();
            if self.at(&TokenKind::LBracket) {
                self.reach(wrapped)?;
                let open = self.bump().span;
                self.depth = base.link();
                let (index, close) = self.headed(false, |p| p.index(&expr, open))?;
                self.depth = self.depth.max(wrapped);
                // `xs[:]` is `xs`.
                if let Some(index) = index {
                    expr = Expr {
                        span: expr.span.to(close),
                        kind: ExprKind::Index {
                            base: Box::new(expr),
                            index: Box::new(index),
                        },
                    };
                }
                continue;
            }
            // `[` was handled above, so only `.`, `?.` and `?` reach here.
            if !starts_postfix(&self.peek().kind) {
                return Ok(expr);
            }
            if self.at(&TokenKind::Question)
                && question_dot_pos(self.tokens, self.pos + 1).is_none()
                && self.starts_ternary()
            {
                return Ok(expr);
            }
            self.reach(wrapped)?;
            let access = self.bump();
            let safe = match access.kind {
                TokenKind::QuestionDot => true,
                TokenKind::Question => {
                    if let Some(dot_pos) = question_dot_pos(self.tokens, self.pos) {
                        self.pos = dot_pos;
                        let _dot = self.bump();
                        true
                    } else {
                        expr = Expr {
                            span: expr.span.to(access.span),
                            kind: ExprKind::Try {
                                question: access.span,
                                operand: Box::new(expr),
                            },
                        };
                        continue;
                    }
                }
                _ => false,
            };
            // `Option.None` names the variant of the prelude's `Option`; the checker rejects the
            // `None` member of anything else.
            let name = if !safe && self.at(&TokenKind::NoneKw) {
                Ident {
                    name: Symbol::NONE,
                    span: self.bump().span,
                }
            } else {
                self.ident("a field or method name")?
            };
            // The type arguments and the value arguments are siblings of the receiver: each
            // starts at the receiver's own level and only the deepest counts.
            let written = if self.at(&TokenKind::Lt) && self.type_args_follow() {
                self.depth = base.link();
                let (types, angles) = self.type_args()?;
                if !self.at(&TokenKind::LParen) {
                    // A field takes no type arguments, so `a.b<i64>.c` has nowhere to put them.
                    return Err(self.expected("`(`"));
                }
                Some((types, angles, self.depth.max(wrapped)))
            } else {
                None
            };
            // Without type arguments a field access holds no list to drop.
            expr = if written.is_some() || self.at(&TokenKind::LParen) {
                let (types, angles, types_reach) =
                    written.unwrap_or_else(|| (Vec::new(), name.span.end_point(), wrapped));
                self.depth = base.link();
                let open = self.peek().span;
                let (args, close) = self.args()?;
                self.depth = self.depth.max(types_reach);
                Expr {
                    span: expr.span.to(close),
                    kind: ExprKind::MethodCall {
                        receiver: Box::new(expr),
                        method: name,
                        types,
                        angles,
                        args,
                        parens: open.to(close),
                        safe,
                    },
                }
            } else {
                Expr {
                    span: expr.span.to(name.span),
                    kind: ExprKind::Field {
                        base: Box::new(expr),
                        name,
                        safe,
                    },
                }
            };
        }
    }

    /// `[` after the opening bracket: `]`, `value; len]` or `a, b, …]`.
    fn array(&mut self, open: Span) -> Result<Expr, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        let mut elements = Vec::new();
        let mut fill = None;
        while !self.at(&TokenKind::RBracket) {
            elements.push(self.child(base, &mut reach, Self::expr)?);
            if elements.len() == 1 && self.eat(&TokenKind::Semicolon).is_some() {
                fill = Some(self.child(base, &mut reach, Self::expr)?);
                break;
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let close = self.expect(&TokenKind::RBracket)?;
        self.depth = reach;
        let kind = match (fill, elements.pop()) {
            (Some(len), Some(value)) => ExprKind::ArrayFill {
                value: Box::new(value),
                len: Box::new(len),
            },
            (_, last) => {
                elements.extend(last);
                ExprKind::ArrayLit(elements)
            }
        };
        Ok(Expr {
            kind,
            span: open.to(close.span),
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per kind of operand, so the dispatch reads in one place"
    )]
    fn primary(&mut self) -> Result<Expr, Diagnostic> {
        let token = self.peek().clone();
        let kind = match token.kind {
            TokenKind::Int(magnitude) => {
                self.bump();
                ExprKind::Int {
                    magnitude,
                    literal: token.span,
                    negative: None,
                }
            }
            TokenKind::Float(x) => {
                self.bump();
                ExprKind::Float(x)
            }
            // A `.` that opens an operand and touches a decimal integer is `.5`, which lacks its
            // leading zero. The item is broken, so nothing after the dot cascades.
            TokenKind::Dot if self.leading_dot_float() => {
                return Err(DiagnosticKind::FloatNeedsDigits {
                    at: token.span,
                    fix: Span::new(token.span.start(), token.span.start()),
                }
                .into());
            }
            TokenKind::Dot
                if matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Ident(_) | TokenKind::NoneKw)
                ) =>
            {
                let dot = self.bump().span;
                let name = if self.at(&TokenKind::NoneKw) {
                    Ident {
                        name: Symbol::NONE,
                        span: self.bump().span,
                    }
                } else {
                    self.ident("a variant name")?
                };
                if self.at(&TokenKind::Lt) && self.type_args_follow() {
                    let (_, at) = self.type_args()?;
                    let fix = self.removal_end(at.start(), at.end()) == at.end();
                    return Err(DiagnosticKind::DotVariantNeedsEnum {
                        form: DotVariantForm::TypeArgs { fix },
                        at,
                    }
                    .into());
                }
                let (args, span) = if self.at(&TokenKind::LParen) {
                    let open = self.peek().span;
                    let (args, close) = self.args()?;
                    (Some((args, open.to(close))), dot.to(close))
                } else {
                    (None, dot.to(name.span))
                };
                return Ok(Expr {
                    kind: ExprKind::DotVariant { dot, name, args },
                    span,
                });
            }
            TokenKind::True | TokenKind::False => {
                self.bump();
                ExprKind::Bool(token.kind == TokenKind::True)
            }
            TokenKind::Char(c) => {
                self.bump();
                ExprKind::Char(c)
            }
            TokenKind::Byte(b) => {
                self.bump();
                ExprKind::Byte(b)
            }
            TokenKind::ByteStr(bs) => {
                self.bump();
                ExprKind::ByteStr(bs.into())
            }
            TokenKind::Str(s) => {
                self.bump();
                ExprKind::Str(s)
            }
            TokenKind::StrHead(head) => {
                self.bump();
                return self.interpolation(token.span, head);
            }
            TokenKind::SelfKw => {
                self.bump();
                ExprKind::SelfValue
            }
            TokenKind::NoneKw => {
                self.bump();
                ExprKind::NoneLit
            }
            TokenKind::Ident(_) if matches!(self.after_label(), Some((_, TokenKind::Loop))) => {
                let label = self.loop_label();
                return self.loop_expr(label);
            }
            TokenKind::Ident(name) => {
                self.bump();
                if let Some(error) = self.path_idiom(token.span) {
                    return Err(error);
                }
                if self.at(&TokenKind::Bang)
                    && self.peek().span.start() == token.span.end()
                    && matches!(
                        self.tokens[self.pos + 1].kind,
                        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
                    )
                {
                    return Err(DiagnosticKind::ForeignSyntax {
                        form: ForeignSyntaxForm::MacroBang { name },
                        at: token.span.to(self.peek().span),
                    }
                    .into());
                }
                // The type arguments and the value arguments are siblings: each starts at the
                // callee's level and only the deepest counts.
                let base = self.depth;
                let written = if self.at(&TokenKind::Lt) && self.type_args_follow() {
                    Some(self.type_args()?)
                } else {
                    None
                };
                let types_reach = self.depth;
                let callee = Ident {
                    name,
                    span: token.span,
                };
                if self.at(&TokenKind::LParen) {
                    let (types, angles) =
                        written.unwrap_or_else(|| (Vec::new(), token.span.end_point()));
                    self.depth = base;
                    let (args, close) = self.args()?;
                    self.depth = self.depth.max(types_reach);
                    return Ok(Expr {
                        span: token.span.to(close),
                        kind: ExprKind::Call {
                            callee,
                            types,
                            angles,
                            args,
                        },
                    });
                }
                if !self.header
                    && self.at(&TokenKind::LBrace)
                    && name.as_str().starts_with(|c: char| c.is_ascii_uppercase())
                {
                    return Err(DiagnosticKind::ForeignSyntax {
                        form: ForeignSyntaxForm::StructBrace { name },
                        at: self.peek().span,
                    }
                    .into());
                }
                if written.is_none() {
                    match name.as_str() {
                        "not" if starts_word_habit_operand(&self.peek().kind) => {
                            return Err(DiagnosticKind::ForeignSyntax {
                                form: ForeignSyntaxForm::LogicalWord(LogicalWord::Not),
                                at: token.span,
                            }
                            .into());
                        }
                        "try"
                            if (!self.header && self.at(&TokenKind::LBrace))
                                || starts_word_habit_operand(&self.peek().kind) =>
                        {
                            return Err(DiagnosticKind::ForeignSyntax {
                                form: ForeignSyntaxForm::Try,
                                at: token.span,
                            }
                            .into());
                        }
                        _ => {}
                    }
                }
                // A plain name holds no list to drop.
                if let Some((types, angles)) = written {
                    return Ok(Expr {
                        span: token.span.to(self.last_span()),
                        kind: ExprKind::Applied {
                            name: callee,
                            types,
                            angles,
                        },
                    });
                }
                ExprKind::Name(name)
            }
            TokenKind::Todo => return self.todo(),
            TokenKind::Return | TokenKind::Break | TokenKind::Continue => {
                let base = self.depth;
                let mut reach = base;
                let jump = self.jump(base, &mut reach)?;
                self.depth = reach;
                return Ok(jump);
            }
            TokenKind::Fail => {
                let base = self.depth;
                let mut reach = base;
                let keyword = self.bump().span;
                let operand = self.child(base, &mut reach, Self::expr)?;
                self.depth = reach;
                return Ok(Expr {
                    span: keyword.to(self.last_span()),
                    kind: ExprKind::Fail {
                        keyword,
                        operand: Box::new(operand),
                    },
                });
            }
            TokenKind::LParen => {
                self.bump();
                let inner = self.headed(false, Self::expr)?;
                let close = self.expect(&TokenKind::RParen)?;
                let start = inner.span.start();
                let head = self.parens.get(&start).copied().unwrap_or(start);
                self.parens.insert(token.span.start(), head);
                // The parentheses are part of the span, so diagnostics underline them.
                return Ok(Expr {
                    span: token.span.to(close.span),
                    ..inner
                });
            }
            TokenKind::LBracket => {
                self.bump();
                return self.headed(false, |p| p.array(token.span));
            }
            TokenKind::If => return self.if_expr(),
            TokenKind::Loop => return self.loop_expr(None),
            TokenKind::Match => return self.match_expr(),
            TokenKind::LBrace => {
                let block = self.block()?;
                return Ok(Expr {
                    span: block.span,
                    kind: ExprKind::Block(block),
                });
            }
            TokenKind::Underscore => {
                return Err(DiagnosticKind::UnderscoreValue {
                    at: token.span,
                    bind: false,
                }
                .into());
            }
            TokenKind::Pipe | TokenKind::OrOr => {
                if let Some(at) = self.rust_closure_follows() {
                    return Err(DiagnosticKind::ForeignSyntax {
                        form: ForeignSyntaxForm::PipeClosure,
                        at,
                    }
                    .into());
                }
                return Err(self.expected("an expression"));
            }
            _ => {
                debug_assert!(
                    !starts_operand(&token.kind),
                    "`starts_operand` should list only tokens that `primary` takes"
                );
                return Err(self.expected("an expression"));
            }
        };
        Ok(Expr {
            kind,
            span: token.span,
        })
    }

    /// Whether the `.` here is followed, with no gap, by an integer written in decimal.
    fn leading_dot_float(&self) -> bool {
        // `Dot` is never `Eof`, so the token after it exists.
        let next = &self.tokens[self.pos + 1];
        matches!(next.kind, TokenKind::Int(_))
            && next.span.start() == self.peek().span.end()
            && self
                .source
                .text(next.span)
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'_')
    }

    /// `todo` or `todo(args)`. Rust's `todo!` and `todo!(...)`, with the `!` on the keyword's
    /// line, and an empty `todo()`, are reported with the fix that deletes what is extra.
    fn todo(&mut self) -> Result<Expr, Diagnostic> {
        let keyword = self.bump().span;
        let (tokens, pos) = (self.tokens, self.pos);
        let next = |n: usize| &tokens[(pos + n).min(tokens.len() - 1)];
        // Only a `!` on the keyword's line is Rust's `todo!`: inside brackets, where no `Newline`
        // token ends the line, one on a later line is the next token's business.
        // `breaks` is sorted, so the lookup is a binary search, and only a `!` pays for it.
        let same_line = matches!(next(0).kind, TokenKind::Bang) && {
            let at = self.breaks.partition_point(|&b| b < keyword.end());
            self.breaks
                .get(at)
                .is_none_or(|&b| b >= next(0).span.start())
        };
        let (at, delete) = match (&next(0).kind, &next(1).kind, &next(2).kind) {
            (TokenKind::Bang, TokenKind::LParen, TokenKind::RParen) if same_line => {
                (next(0).span, next(0).span.to(next(2).span))
            }
            (TokenKind::Bang, ..) if same_line => (next(0).span, next(0).span),
            (TokenKind::LParen, TokenKind::RParen, _) => {
                (next(0).span, next(0).span.to(next(1).span))
            }
            (TokenKind::LParen, ..) => {
                let (args, close) = self.args()?;
                return Ok(Expr {
                    kind: ExprKind::Todo { keyword, args },
                    span: keyword.to(close),
                });
            }
            _ => {
                return Ok(Expr {
                    kind: ExprKind::Todo {
                        keyword,
                        args: Vec::new(),
                    },
                    span: keyword,
                });
            }
        };
        // A word right after the deleted text would join `todo`: `todo!x` is not `todo x`.
        let rest = self.source.rest(delete.end());
        let safe = !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        Err(DiagnosticKind::TodoForm { at, delete, safe }.into())
    }

    /// The rest of a string literal with interpolations, after its `StrHead` at `start` with the
    /// text `head`: each expression, and the text after it, up to the `StrTail`.
    fn interpolation(&mut self, start: Span, head: String) -> Result<Expr, Diagnostic> {
        let text = |value: String, span| {
            (!value.is_empty()).then_some(Part {
                value: Expr {
                    kind: ExprKind::Str(value),
                    span,
                },
                spec: None,
                bad_spec: false,
            })
        };
        let base = self.depth;
        let mut reach = base;
        let mut parts: Vec<Part> = text(head, start).into_iter().collect();
        let end = loop {
            let value = self.child(base, &mut reach, |p| p.headed(false, Self::expr))?;
            let mut spec = None;
            let mut bad_spec = false;
            if let TokenKind::FormatSpec(written) = &self.peek().kind {
                let at = self.bump().span;
                spec = format_spec(written, at)
                    .map_err(|error| {
                        self.recovered.push(error);
                        bad_spec = true;
                    })
                    .ok();
            }
            parts.push(Part {
                value,
                spec,
                bad_spec,
            });
            let token = self.peek().clone();
            match token.kind {
                TokenKind::StrMiddle(value) => parts.extend(text(value, token.span)),
                TokenKind::StrTail(value) => {
                    parts.extend(text(value, token.span));
                    self.bump();
                    break token.span;
                }
                _ => return Err(self.expected("`}`")),
            }
            self.bump();
        };
        self.depth = reach;
        Ok(Expr {
            kind: ExprKind::Interpolate(parts),
            span: start.to(end),
        })
    }

    /// `(` arguments `)`, and the span of the `)`.
    fn args(&mut self) -> Result<(Vec<Arg>, Span), Diagnostic> {
        self.expect(&TokenKind::LParen)?;
        let base = self.depth;
        let mut reach = base;
        let mut args = Vec::new();
        if !self.at(&TokenKind::RParen) {
            loop {
                args.push(self.child(base, &mut reach, |p| p.headed(false, Self::arg))?);
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
        }
        let close = self.expect(&TokenKind::RParen)?;
        self.depth = reach;
        Ok((args, close.span))
    }

    /// A label is an `Ident` followed by `:`, so it takes two tokens of lookahead. A `mut` goes
    /// before the label or before the value.
    fn arg(&mut self) -> Result<Arg, Diagnostic> {
        let mut mut_keyword = self.eat(&TokenKind::Mut).map(|t| t.span);
        let labeled = matches!(self.peek().kind, TokenKind::Ident(_))
            && self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| t.kind == TokenKind::Colon);
        let (label, colon) = if labeled {
            let label = self.ident("a label")?;
            let colon = self.bump().span;
            if let Some(error) = self.label_not_on_loop() {
                return Err(error);
            }
            mut_keyword = mut_keyword.or_else(|| self.eat(&TokenKind::Mut).map(|t| t.span));
            (Some(label), Some(colon))
        } else {
            (None, None)
        };
        if mut_keyword.is_some() && (self.at(&TokenKind::Move) || self.closure_follows()) {
            return Err(self.expected("an expression"));
        }
        Ok(Arg {
            label,
            colon,
            mut_keyword,
            value: self.expr()?,
        })
    }

    /// E0168 for the `mut` at the next token, which no argument owns. `binding` is whether it
    /// stands right after the `=` of a `let` that has no `mut`. The fix removes consecutive
    /// same-line `mut` keywords separated only by spaces and tabs, plus trailing spaces and tabs.
    /// It stops before any comment, line break, semicolon, or skipped lexer error.
    pub(super) fn mut_not_argument(&self, binding: bool) -> Diagnostic {
        let at = self.peek().span;
        let mut end_pos = self.pos;
        let mut cur = at;
        // `mut` is never `Eof`, so the token after `end_pos` exists.
        let fix_end = loop {
            let next = &self.tokens[end_pos + 1];
            let gap = self.source.slice(cur.end()..next.span.start());
            if next.kind == TokenKind::Mut && gap.bytes().all(|b| matches!(b, b' ' | b'\t')) {
                end_pos += 1;
                cur = next.span;
                continue;
            }
            break cur.end() + gap.len() - gap.trim_start_matches([' ', '\t']).len();
        };
        DiagnosticKind::MutNotArgument {
            at,
            binding,
            fix_end,
        }
        .into()
    }

    /// Parses the condition clauses of an `if` or `while` header.
    pub(super) fn cond_clauses(&mut self) -> Result<Vec<CondClause>, Diagnostic> {
        self.headed(true, |p| {
            let base = p.depth;
            let mut reach = base;
            let mut clauses = Vec::new();
            if p.at(&TokenKind::Let) {
                let clause = p.parse_let_clause(base, &mut reach)?;
                clauses.push(clause);
            } else {
                let outer_stop = mem::replace(&mut p.stop_before_let, true);
                let first = p.child(base, &mut reach, |p| p.range_expr_from(1));
                p.stop_before_let = outer_stop;
                let first = first?;
                let next_is_let = p
                    .tokens
                    .get(p.pos + 1)
                    .is_some_and(|t| t.kind == TokenKind::Let);
                if p.at(&TokenKind::OrOr) && next_is_let {
                    return Err(DiagnosticKind::LetChainOr { at: p.peek().span }.into());
                }
                if !(p.at(&TokenKind::AndAnd) && next_is_let) {
                    p.depth = reach;
                    return Ok(vec![CondClause::Cond(first)]);
                }
                if !is_parenthesized(&first)
                    && let ExprKind::Binary {
                        op: BinaryOp::Or,
                        op_span,
                        ..
                    } = first.kind
                {
                    return Err(DiagnosticKind::LetChainOr { at: op_span }.into());
                }
                Self::flatten_and_clauses(first, &mut clauses);
            }
            while p.eat(&TokenKind::AndAnd).is_some() {
                let clause = if p.at(&TokenKind::Let) {
                    p.parse_let_clause(base, &mut reach)?
                } else {
                    let expr = p.child(base, &mut reach, |p| p.range_expr_from(3))?;
                    CondClause::Cond(expr)
                };
                clauses.push(clause);
            }
            if p.at(&TokenKind::OrOr) {
                return Err(DiagnosticKind::LetChainOr { at: p.peek().span }.into());
            }
            p.depth = reach;
            Ok(clauses)
        })
    }

    /// Parses one `let pattern = value` clause inside an `if` or `while` header.
    fn parse_let_clause(
        &mut self,
        base: Height,
        reach: &mut Height,
    ) -> Result<CondClause, Diagnostic> {
        let let_kw = self.expect(&TokenKind::Let)?.span;
        let pattern = self.child(base, reach, |p| p.pattern_in(PatternSite::Let))?;
        self.expect(&TokenKind::Eq)?;
        let value = self.child(base, reach, |p| p.range_expr_from(3))?;
        Ok(CondClause::Let {
            let_kw,
            pattern,
            value,
        })
    }

    fn if_expr(&mut self) -> Result<Expr, Diagnostic> {
        let start = self.expect(&TokenKind::If)?.span;
        let base = self.depth;
        let mut reach = base;
        let clauses = self.child(base, &mut reach, Self::cond_clauses)?;
        self.header_body(
            clauses
                .last()
                .expect("a condition should have at least one clause")
                .expr(),
        )?;
        let then_block = self.child(base, &mut reach, Self::block)?;
        let mut end = then_block.span;
        let else_block = if let Some(else_token) = self.eat(&TokenKind::Else) {
            let block = if self.at(&TokenKind::If) {
                // `else if` and `else if let` become a block holding the inner `if`.
                let else_if = else_token.span.to(self.peek().span);
                let inner = self.child(base, &mut reach, |p| {
                    p.reach(p.depth.else_if(else_if))?;
                    p.if_expr()
                })?;
                Block {
                    span: inner.span,
                    stmts: vec![Stmt {
                        span: inner.span,
                        kind: StmtKind::Expr(inner),
                    }],
                }
            } else {
                self.child(base, &mut reach, Self::block)?
            };
            end = block.span;
            Some(block)
        } else if let TokenKind::Ident(name) = self.peek().kind
            && name.as_str() == "elif"
        {
            return Err(DiagnosticKind::ForeignSyntax {
                form: ForeignSyntaxForm::Elif,
                at: self.peek().span,
            }
            .into());
        } else {
            None
        };
        self.depth = reach;
        Ok(Expr {
            span: start.to(end),
            kind: ExprKind::If {
                clauses,
                then_block,
                else_block,
            },
        })
    }

    /// `loop { body }`, after its loop label when it has one.
    fn loop_expr(&mut self, label: Option<Ident>) -> Result<Expr, Diagnostic> {
        let keyword = self.expect(&TokenKind::Loop)?.span;
        let base = self.depth;
        let mut reach = base;
        self.open_loop(label.as_ref(), false);
        let body = self.child(base, &mut reach, Self::block);
        // The loop part and the loop label close with the body, also when it fails to parse.
        let breaks = self.loops.pop().is_some_and(|part| part.left);
        if label.is_some() {
            self.labels.pop();
        }
        let body = body?;
        self.depth = reach;
        let start = label.as_ref().map_or(keyword, |l| l.span);
        Ok(Expr {
            span: start.to(body.span),
            kind: ExprKind::Loop {
                label,
                keyword,
                body,
                breaks,
            },
        })
    }

    /// Returns `Some(true)` for adjacent `++` or `Some(false)` for postfix `--` right after an
    /// infix `+` or `-` operator token.
    // shortcut: a trailing `x--` before another statement reads as `x - -next` across a newline;
    // change only if a ruling rejects `1--\n2`.
    fn postfix_inc_dec(&self, op: &Infix, op_span: Span) -> Option<bool> {
        let next = self.peek();
        if op_span.end() != next.span.start() {
            return None;
        }
        match (op, &next.kind) {
            (Infix::Binary(BinaryOp::Add), TokenKind::Plus) => Some(true),
            (Infix::Binary(BinaryOp::Sub), TokenKind::Minus) => {
                // `Minus` is never `Eof`, so the token after it exists.
                let after = &self.tokens[self.pos + 1].kind;
                (!starts_operand(after) && *after != TokenKind::LBrace).then_some(false)
            }
            _ => None,
        }
    }

    /// Whether `?` here starts a foreign ternary (`cond ? a : b`) instead of postfix `Try`.
    fn starts_ternary(&self) -> bool {
        // `Question` is never `Eof`, so the token after it exists.
        let next = &self.tokens[self.pos + 1].kind;
        // Leave `x? - 1` as subtraction and `x?[i]` as indexing on `Try`.
        !matches!(next, TokenKind::Minus | TokenKind::LBracket)
            && (starts_operand(next) || (*next == TokenKind::LBrace && !self.header))
    }

    /// Rewrites an immediate `E0011` after `??` at the end of a line to add the `(x?)?` help.
    fn double_question_error(
        &self,
        start_pos: usize,
        op_span: Span,
        error: Diagnostic,
    ) -> Diagnostic {
        if self.pos == start_pos
            && error.code() == diagnostic::Code::Expected
            && self.double_question_ends(op_span)
            && let Some(found) = error
                .message()
                .strip_prefix("expected an expression, found ")
        {
            return DiagnosticKind::DoubleQuestion {
                found: found.to_string(),
                at: error.span(),
            }
            .into();
        }
        error
    }

    /// Whether nothing follows the `??` at `op_span` on its line.
    fn double_question_ends(&self, op_span: Span) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Newline
                | TokenKind::Semicolon
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Comma
                | TokenKind::Eof
        ) || !self.same_line(op_span.end(), self.peek().span.start())
    }

    fn same_line(&self, from: usize, to: usize) -> bool {
        let at = self.breaks.partition_point(|&b| b < from);
        self.breaks.get(at).is_none_or(|&b| b >= to)
    }

    /// Flattens top-level unparenthesized `&&` terms into `out` in left-to-right order.
    fn flatten_and_clauses(root: Expr, out: &mut Vec<CondClause>) {
        let mut stack = vec![root];
        while let Some(expr) = stack.pop() {
            if !is_parenthesized(&expr)
                && let ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs,
                    rhs,
                    ..
                } = expr.kind
            {
                stack.push(*rhs);
                stack.push(*lhs);
            } else {
                out.push(CondClause::Cond(expr));
            }
        }
    }

    /// Reports a foreign-language infix form (`and`, `or`, or `? :`) when one follows `lhs`.
    fn foreign_infix(&self) -> Option<Diagnostic> {
        let token = self.peek();
        let form = match &token.kind {
            TokenKind::Ident(name) => match name.as_str() {
                "and" => ForeignSyntaxForm::LogicalWord(LogicalWord::And),
                "or" => ForeignSyntaxForm::LogicalWord(LogicalWord::Or),
                _ => return None,
            },
            TokenKind::Question => ForeignSyntaxForm::Ternary,
            _ => return None,
        };
        // Neither `Ident` nor `Question` is `Eof`, so the token after it exists.
        let next = &self.tokens[self.pos + 1].kind;
        if !starts_operand(next) && (*next != TokenKind::LBrace || self.header) {
            return None;
        }
        Some(
            DiagnosticKind::ForeignSyntax {
                form,
                at: token.span,
            }
            .into(),
        )
    }

    /// Returns the `|...|` or `||` span when a Rust-style closure starts here.
    fn rust_closure_follows(&self) -> Option<Span> {
        if self.at(&TokenKind::OrOr) {
            // `OrOr` is never `Eof`, so the token after it exists.
            let next = &self.tokens[self.pos + 1].kind;
            return (starts_operand(next) || matches!(next, TokenKind::LBrace | TokenKind::Arrow))
                .then(|| self.peek().span);
        }
        // `Pipe` is never `Eof`, so the token after it exists.
        if !matches!(
            self.tokens[self.pos + 1].kind,
            TokenKind::Ident(_)
                | TokenKind::Underscore
                | TokenKind::Mut
                | TokenKind::Move
                | TokenKind::Pipe
        ) {
            return None;
        }
        let limit = (self.pos + 65).min(self.tokens.len());
        let mut depth = 0usize;
        for i in (self.pos + 1)..limit {
            let kind = &self.tokens[i].kind;
            if depth == 0 && *kind == TokenKind::Pipe {
                let after = &self.tokens[i + 1].kind;
                return (starts_operand(after)
                    || matches!(after, TokenKind::LBrace | TokenKind::Arrow))
                .then(|| self.peek().span.to(self.tokens[i].span));
            }
            match kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::Lt => {
                    depth += 1;
                    if depth > 8 {
                        return None;
                    }
                }
                TokenKind::RParen | TokenKind::RBracket | TokenKind::Gt => {
                    depth = depth.checked_sub(1)?;
                }
                TokenKind::Ident(_)
                | TokenKind::Underscore
                | TokenKind::Mut
                | TokenKind::Move
                | TokenKind::Colon
                | TokenKind::Comma
                | TokenKind::Question
                | TokenKind::QuestionQuestion
                | TokenKind::Dot
                | TokenKind::SelfType
                | TokenKind::Amp
                | TokenKind::Arrow => {}
                _ => return None,
            }
        }
        None
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn expr_parser_should_cover_bitwise_mix_power_parens_and_comparison_brackets() {
        assert!(bitwise_mix_needs_parens(
            Some(BinaryOp::Shl),
            Some(BinaryOp::Shr)
        ));
        assert!(bitwise_mix_needs_parens(
            Some(BinaryOp::Shl),
            Some(BinaryOp::BitAnd)
        ));
        assert!(bitwise_mix_needs_parens(
            Some(BinaryOp::BitAnd),
            Some(BinaryOp::BitOr)
        ));
        assert!(!bitwise_mix_needs_parens(
            Some(BinaryOp::BitAnd),
            Some(BinaryOp::BitAnd)
        ));
        assert!(bitwise_mix_needs_parens(
            Some(BinaryOp::BitAnd),
            Some(BinaryOp::Add)
        ));
        assert!(!bitwise_mix_needs_parens(
            Some(BinaryOp::BitAnd),
            Some(BinaryOp::And)
        ));
        assert!(bitwise_mix_needs_parens(
            Some(BinaryOp::Add),
            Some(BinaryOp::BitAnd)
        ));
        assert!(!bitwise_mix_needs_parens(
            Some(BinaryOp::Add),
            Some(BinaryOp::Mul)
        ));
        assert!(bitwise_mix_needs_parens(Some(BinaryOp::BitAnd), None));
        assert!(bitwise_mix_needs_parens(None, Some(BinaryOp::BitOr)));
        assert!(!bitwise_mix_needs_parens(None, None));
        let lp = Token {
            kind: TokenKind::LParen,
            span: Span::new(0, 1),
        };
        let rp = Token {
            kind: TokenKind::RParen,
            span: Span::new(1, 2),
        };
        let one = Token {
            kind: TokenKind::Int(Some(1)),
            span: Span::new(2, 3),
        };
        assert!(!parenthesised(&[lp, one.clone()]));
        assert!(!parenthesised(&[one, rp]));

        // Parenthesized power operands, bitwise-comparison, and equality/comparison brackets.
        let srcs = [
            ("fn main() { let _ = (1 + 2) ** 3 }", true),
            ("fn main() { let _ = 1 + 2 ** 3 }", true),
            ("fn main() { let _ = (1) + (2) ** 3 }", true),
            ("fn main() { let _ = 1 < 2 == true }", false),
            ("fn main() { let _ = true == 1 < 2 }", false),
            ("fn main() { let _ = true == 1 < 2 == false }", true),
            ("fn main() { let _ = true == (1 < 2) == false }", true),
            ("fn main() { let _ = 1 & 2 < 3 }", false),
            ("fn main() { let _ = (1 & 2) < 3 }", false),
            ("fn main() { let _ = 1 < 2 & 3 }", false),
            ("fn main() { let _ = 1 < 2 & 3 & 4 < 5 }", true),
            ("fn main() { let _ = 1 < (2 & 3) & 4 < 5 }", true),
            ("fn main() { let _ = 1 << 2 >> 1 }", true),
            ("fn main() { let _ = 1 & 2 + 3 }", true),
            ("fn main() { let _ = 1 + 2 & 3 }", true),
        ];
        for (src, expect_err) in srcs {
            let parsed = crate::parser::parse(crate::lexer::lex(src).expect("should lex"), false);
            assert_eq!(
                !parsed.diagnostics.is_empty(),
                expect_err,
                "{src}: {:?}",
                parsed.diagnostics
            );
        }
    }
}
