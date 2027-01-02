//! Pattern parsing, range patterns, and `match` arms for `Parser`.

use std::borrow::Cow;
use std::iter;
use std::mem;

use super::{Height, Parser, PatternSite, nested};
use crate::ast::{
    Arm, Block, Bound, Expr, ExprKind, Ident, Literal, Pattern, PatternKind, Stmt, StmtKind,
};
use crate::diagnostic::{
    self, Diagnostic, DiagnosticKind, ForeignPattern, ForeignRange, MatchIdiomForm,
};
use crate::lexer::TokenKind;
use crate::source::Span;
use crate::symbol::Symbol;

/// A range operator as written.
#[derive(Clone, Copy)]
pub(super) enum RangeOp {
    /// `..`.
    Exclusive,
    /// `..=`.
    Inclusive,
    /// Another language's `..<` (`lt` is the `<`) or `...`, with the span of the operator.
    Foreign { at: Span, lt: Option<Span> },
}

impl Parser<'_> {
    /// A pattern at `site`: see `pattern`. The site before it comes back after.
    pub(super) fn pattern_in(&mut self, site: PatternSite) -> Result<Pattern, Diagnostic> {
        let outer = mem::replace(&mut self.pattern_site, site);
        let pattern = self.pattern();
        self.pattern_site = outer;
        pattern
    }

    /// Whether a `|` follows, which joins the next alternative. In a sub-pattern, line breaks
    /// before the `|` are skipped: the lexer drops them in `( )` but keeps them in `{ }`, and
    /// no `|` can start a statement.
    fn pipe_follows(&mut self) -> bool {
        if self.pattern_site == PatternSite::Sub && self.peek().is_line_break() {
            let at = self.after_line_breaks(self.pos);
            if self.tokens[at].kind == TokenKind::Pipe {
                while self.pos < at {
                    self.bump();
                }
            }
        }
        self.at(&TokenKind::Pipe)
    }

    /// A pattern: one or more `single`s joined by `|`.
    fn pattern(&mut self) -> Result<Pattern, Diagnostic> {
        self.descend()?;
        let base = self.depth;
        let mut reach = base;
        let first = self.child(base, &mut reach, Self::single)?;
        let pattern = if self.pipe_follows() {
            let mut span = first.span;
            let mut alternatives = vec![first];
            while self.pipe_follows() {
                self.bump();
                let next = self.child(base, &mut reach, Self::single)?;
                span = span.to(next.span);
                alternatives.push(next);
            }
            // The `Or` is the parent of its alternatives: one level more.
            self.reach(reach.deeper())?;
            return Ok(Pattern {
                kind: PatternKind::Or(alternatives),
                span,
            });
        } else {
            first
        };
        self.depth = reach;
        Ok(pattern)
    }

    /// An error for the type arguments at the next token, if a list follows that a `(` or `.` ends.
    /// A pattern takes none.
    fn no_type_args(&mut self) -> Result<(), Diagnostic> {
        if !self.at(&TokenKind::Lt) || !self.type_args_follow() {
            return Ok(());
        }
        let (_, at) = self.type_args()?;
        // The fix deletes the type arguments, so it would delete a comment inside them.
        let fix = self.removal_end(at.start(), at.end()) == at.end();
        Err(DiagnosticKind::PatternForm {
            form: ForeignPattern::TypeArgs { fix },
            at,
        }
        .into())
    }

    /// Whether a pattern can start with the token `kind`, which `single` reads. The list must
    /// match the tokens that start a pattern in `single`.
    fn starts_pattern(kind: &TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::Minus
                | TokenKind::Int(_)
                | TokenKind::Char(_)
                | TokenKind::Byte(_)
                | TokenKind::Str(_)
                | TokenKind::StrHead(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Underscore
                | TokenKind::NoneKw
                | TokenKind::Ident(_)
                | TokenKind::DotDot
                | TokenKind::DotDotEq
        )
    }

    /// One alternative of a pattern: `_`, `None`, a name, `Num(p, ...)`, `Expr.Num(p, ...)`,
    /// `Expr.Idle`, `Option.None`, a literal, or a range of two literals. A range with one bound
    /// is an error. The caller has counted its level.
    #[expect(
        clippy::too_many_lines,
        reason = "all pattern-alternative forms stay in one match"
    )]
    fn single(&mut self) -> Result<Pattern, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        let token = self.peek();
        let (kind, span) = match token.kind {
            TokenKind::Minus
            | TokenKind::Int(_)
            | TokenKind::Char(_)
            | TokenKind::Byte(_)
            | TokenKind::Str(_)
            | TokenKind::True
            | TokenKind::False => return self.literal_pattern(),
            TokenKind::Underscore => {
                self.bump();
                (PatternKind::Wild, token.span)
            }
            TokenKind::NoneKw => {
                self.bump();
                (PatternKind::None, token.span)
            }
            TokenKind::Ident(name) => {
                let first = Ident {
                    name,
                    span: self.bump().span,
                };
                if let Some(error) = self.path_idiom(first.span) {
                    return Err(error);
                }
                // `Option<i64>.Some(v)` or `Wrap<i64>(v)`: the matched value gives the types.
                self.no_type_args()?;
                let (qualifier, name) = if self.eat(&TokenKind::Dot).is_some() {
                    // `Option.None`, as in an expression; the checker rejects the `None` member
                    // of anything else.
                    let name = if self.at(&TokenKind::NoneKw) {
                        Ident {
                            name: Symbol::NONE,
                            span: self.bump().span,
                        }
                    } else {
                        self.ident("a variant name")?
                    };
                    (Some(first), name)
                } else {
                    (None, first)
                };
                // The pattern as written up to the end of the variant name.
                let path = Span::new(token.span.start(), name.span.end());
                if self.at(&TokenKind::LParen) {
                    let (fields, labels, parens) =
                        self.sub_patterns(base, &mut reach, &TokenKind::RParen)?;
                    if let Some(&(first_label, _)) = labels.first() {
                        return Err(DiagnosticKind::PatternForm {
                            form: ForeignPattern::Labels {
                                form: self.one_line_form(path, &fields),
                                // A comment between a label and its `:` would be deleted.
                                labels: labels
                                    .into_iter()
                                    .map(|(_, remove)| {
                                        (self.removal_end(remove.start(), remove.end())
                                            == remove.end())
                                        .then_some(remove)
                                    })
                                    .collect(),
                            },
                            at: first_label,
                        }
                        .into());
                    }
                    let span = token.span.to(parens);
                    let kind = PatternKind::Variant {
                        qualifier,
                        name,
                        fields,
                        parens: Some(parens),
                    };
                    (kind, span)
                } else if self.at(&TokenKind::LBrace)
                    && let Some(error) = self.braced_pattern(path, base, &mut reach)?
                {
                    return Err(error);
                } else if qualifier.is_some() {
                    let span = token.span.to(name.span);
                    let kind = PatternKind::Variant {
                        qualifier,
                        name,
                        fields: Vec::new(),
                        parens: None,
                    };
                    (kind, span)
                } else if let Some(op) = self.range_op_after(token.span.end()) {
                    return self.range_end(Bound::Name(name), token.span, op);
                } else {
                    (PatternKind::Name(name), token.span)
                }
            }
            TokenKind::StrHead(_) => return Err(self.interpolated_pattern()),
            TokenKind::DotDot | TokenKind::DotDotEq => return Err(self.range_without_start()),
            TokenKind::Dot
                if matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Ident(_) | TokenKind::NoneKw)
                ) =>
            {
                let dot = self.bump().span;
                let next_start = self.peek().span.start();
                let fuses = dot.start() > self.source.start()
                    && self
                        .source
                        .slice(self.source.start()..dot.start())
                        .as_bytes()
                        .last()
                        .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_');
                let comment_in_gap = self.removal_end(dot.start(), next_start) != next_start;
                return Err(DiagnosticKind::PatternForm {
                    form: ForeignPattern::LeadingDot {
                        remove: dot,
                        safe: !fuses && !comment_in_gap,
                    },
                    at: dot,
                }
                .into());
            }
            _ => return Err(self.expected("a pattern")),
        };
        // A name or a literal can start a range; no other pattern is a bound.
        if matches!(self.peek().kind, TokenKind::DotDot | TokenKind::DotDotEq)
            && !self.has_lexer_error_before_peek(span.end())
        {
            return Err(self.expected_at(token, "a literal"));
        }
        self.depth = reach;
        Ok(Pattern { kind, span })
    }

    /// Rust's `Rect { w, h }`, or with labels, `Rect { w: x, h: y }`, at the next token, after the
    /// pattern `path`: its error, when a pattern can end at the `}` that closes the `{`. Else the
    /// `{` is not part of a pattern: it stays the next token, `path` is the whole pattern, and the
    /// caller reports the `{`, before it reads anything inside the braces. A lexer error in the
    /// braces comes first, because an unclosed literal can hide the `}` that the scan looks for.
    fn braced_pattern(
        &mut self,
        path: Span,
        base: Height,
        reach: &mut Height,
    ) -> Result<Option<Diagnostic>, Diagnostic> {
        if self.header && self.pattern_site == PatternSite::Is {
            return Ok(None);
        }
        let open = self.pos;
        let mut depth = 0;
        let close = self.tokens[open..]
            .iter()
            .position(|t| {
                // The scan starts on the `{`, and the lexer rejects a closer with no opener.
                depth = nested(&t.kind, depth).unwrap_or(0);
                depth == 0
            })
            .map(|at| open + at);
        let end = close.map_or(usize::MAX, |at| self.tokens[at].span.end());
        if let Some(lexed) = self.lexer_in(self.tokens[open].span.start()..end).next() {
            return Err(lexed.clone());
        }
        if !close.is_some_and(|at| self.pattern_ends(at + 1)) {
            return Ok(None);
        }
        let (patterns, _, braces) = self.sub_patterns(base, reach, &TokenKind::RBrace)?;
        // The fix replaces the source as written, so it would delete a comment in a gap: between
        // the `{`, the sub-patterns (a label is in a gap) and the `}`.
        let after = iter::once(braces.start() + 1).chain(patterns.iter().map(|p| p.span.end()));
        let next = patterns
            .iter()
            .map(|p| p.span.start())
            .chain(iter::once(braces.end() - 1));
        let fix = after
            .zip(next)
            .all(|(after, next)| self.removal_end(after, next) == next)
            .then(|| {
                // The message goes on one line.
                let fields = Self::listed(&patterns, |span| Cow::Borrowed(self.source.text(span)));
                (Span::new(path.end(), braces.end()), fields)
            });
        Ok(Some(
            DiagnosticKind::PatternForm {
                form: ForeignPattern::Braces {
                    form: self.one_line_form(path, &patterns),
                    fix,
                },
                at: braces,
            }
            .into(),
        ))
    }

    /// Whether a pattern can end before the token at index `at`, at its site:
    ///
    /// | Site | The next token | A line break, then |
    /// | --- | --- | --- |
    /// | a sub-pattern | `,` `)` `}` `|` | `,` `}` `|` |
    /// | a match arm | `=>` `->` `if` `|` | `=>` `|` |
    /// | a `let`, `if let` or `while let` | `=` `:` `|` | none |
    ///
    /// The tokens after a line break are those that cannot start a statement. An `if` after a
    /// line break starts a statement, so it is no end. The site of an outer pattern does not
    /// count in a sub-pattern.
    fn pattern_ends(&self, at: usize) -> bool {
        let kind = &self.tokens[at].kind;
        let line_break = kind == &TokenKind::Newline;
        let next = if line_break {
            &self.tokens[self.after_line_breaks(at)].kind
        } else {
            kind
        };
        match self.pattern_site {
            PatternSite::Sub => {
                matches!(
                    next,
                    TokenKind::Comma | TokenKind::RBracket | TokenKind::RBrace | TokenKind::Pipe
                ) || (!line_break && next == &TokenKind::RParen)
            }
            PatternSite::Arm => {
                matches!(next, TokenKind::FatArrow | TokenKind::Pipe)
                    || (!line_break && matches!(next, TokenKind::Arrow | TokenKind::If))
            }
            PatternSite::Let => {
                !line_break && matches!(next, TokenKind::Eq | TokenKind::Colon | TokenKind::Pipe)
            }
            PatternSite::Is => {
                matches!(
                    kind,
                    TokenKind::AndAnd
                        | TokenKind::OrOr
                        | TokenKind::EqEq
                        | TokenKind::NotEq
                        | TokenKind::Lt
                        | TokenKind::Le
                        | TokenKind::Gt
                        | TokenKind::Ge
                        | TokenKind::Is
                        | TokenKind::FatArrow
                        | TokenKind::If
                        | TokenKind::Comma
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::RBrace
                        | TokenKind::Semicolon
                        | TokenKind::Newline
                        | TokenKind::Eof
                ) || (self.header && kind == &TokenKind::LBrace)
            }
        }
    }

    /// The index of the first token at or after `at` that is no line break. `Eof` is none, so the
    /// search ends there. A `;` that separates is no line break.
    fn after_line_breaks(&self, at: usize) -> usize {
        let skipped = self.tokens[at..].iter().take_while(|t| t.is_line_break());
        at + skipped.count()
    }

    /// The error for a string pattern with an interpolation, at the next token, the string's
    /// head: `InterpolatedPattern` on the first interpolation, once it parses.
    fn interpolated_pattern(&mut self) -> Diagnostic {
        // The head's text ends just after its `{`, and the next piece starts at its `}`.
        let open = self.bump().span.end() - 1;
        let base = self.depth;
        let mut reach = base;
        if let Err(error) = self.child(base, &mut reach, Self::expr) {
            return error;
        }
        if matches!(self.peek().kind, TokenKind::FormatSpec(_)) {
            self.bump();
        }
        let close = self.peek().span.start();
        if !matches!(
            self.peek().kind,
            TokenKind::StrMiddle(_) | TokenKind::StrTail(_)
        ) {
            return self.expected("`}`");
        }
        DiagnosticKind::InterpolatedPattern {
            at: Span::new(open, close + 1),
        }
        .into()
    }

    /// A literal pattern, or a range that starts with one, at the next token.
    fn literal_pattern(&mut self) -> Result<Pattern, Diagnostic> {
        let (start, start_span) = self.literal()?;
        match self.range_op_after(start_span.end()) {
            Some(op) => self.range_end(Bound::Literal(start), start_span, op),
            None => Ok(Pattern {
                kind: PatternKind::Literal(start),
                span: start_span,
            }),
        }
    }

    /// The rest of a range pattern, after its `start` at `start_span` and its operator `op`: its
    /// end. A bare name is a bound the checker reports, but not when it starts a path or a call;
    /// nothing else but a literal is a bound. A range written another language's way is reported
    /// even when its end does not parse. A range with no end, where the pattern ends, is an error
    /// that says so.
    fn range_end(
        &mut self,
        start: Bound,
        start_span: Span,
        op: RangeOp,
    ) -> Result<Pattern, Diagnostic> {
        let dots = self.last_span();
        let at = self.pos;
        let end = self.range_bound();
        if let RangeOp::Foreign { at, lt } = op {
            let end = end.ok().map(|(_, span)| span);
            return Err(self.foreign_range(at, lt, Some(start_span), end, true));
        }
        let (end, end_span) = match end {
            Ok(end) => end,
            Err(_) if self.pattern_ends(at) => {
                return Err(self.range_bound_missing(
                    Some(start_span),
                    op,
                    None,
                    start_span.to(dots),
                ));
            }
            Err(error) => return Err(error),
        };
        Ok(Pattern {
            kind: PatternKind::Range {
                start,
                end,
                inclusive: matches!(op, RangeOp::Inclusive),
            },
            span: start_span.to(end_span),
        })
    }

    /// The bound of a range pattern at the next token: a name, unless it starts a path or a call,
    /// or a literal, and its span.
    fn range_bound(&mut self) -> Result<(Bound, Span), Diagnostic> {
        let token = self.peek();
        match token.kind {
            TokenKind::Ident(name)
                if !matches!(
                    self.tokens[self.pos + 1].kind,
                    TokenKind::LParen | TokenKind::Dot
                ) =>
            {
                self.bump();
                Ok((
                    Bound::Name(Ident {
                        name,
                        span: token.span,
                    }),
                    token.span,
                ))
            }
            _ => self
                .literal()
                .map(|(literal, span)| (Bound::Literal(literal), span)),
        }
    }

    /// The error for a range pattern with no start, at its operator `..` or `..=` at the next
    /// token. The end is read when one is there. The caller reports it.
    fn range_without_start(&mut self) -> Diagnostic {
        let token = self.peek();
        let dots = token.span;
        let Some(op) = self.range_op() else {
            unreachable!("the next token should be a range operator")
        };
        let end = self.range_bound().ok().map(|(_, span)| span);
        // Rust writes a rest pattern as a bare `..`, and Dart as a bare `...`, in a
        // sub-pattern: no range is meant there. `..<` is no rest pattern.
        if end.is_none() && self.pattern_site == PatternSite::Sub {
            match op {
                RangeOp::Exclusive => return self.expected_at(token, "a pattern"),
                RangeOp::Foreign { at, lt: None } => {
                    return DiagnosticKind::Expected {
                        what: "a pattern".to_string(),
                        found: "`...`".to_string(),
                        at,
                    }
                    .into();
                }
                _ => {}
            }
        }
        if let RangeOp::Foreign { at, lt } = op {
            return self.foreign_range(at, lt, None, end, false);
        }
        let at = end.map_or(dots, |end| dots.to(end));
        self.range_bound_missing(None, op, end, at)
    }

    /// The error for a range pattern at `at` with one bound: `start` and `end` are the bounds
    /// that are there, and `op` is its operator.
    fn range_bound_missing(
        &self,
        start: Option<Span>,
        op: RangeOp,
        end: Option<Span>,
        at: Span,
    ) -> Diagnostic {
        let text = |span: Span| self.source.text(span).to_string();
        DiagnosticKind::RangeBoundMissing {
            start: start.map(text),
            inclusive: matches!(op, RangeOp::Inclusive),
            end: end.map(text),
            at,
        }
        .into()
    }

    /// The literal at the next token, `["-"] Int | Char | Str | "true" | "false"`, and its
    /// span, `-` included. Anything else is "expected a literal".
    fn literal(&mut self) -> Result<(Literal, Span), Diagnostic> {
        let token = self.peek();
        let minus = (token.kind == TokenKind::Minus).then(|| self.bump().span);
        let token = self.peek();
        let literal = match (&token.kind, minus) {
            (&TokenKind::Int(magnitude), _) => Literal::Int {
                magnitude,
                text: token.span,
                negative: minus,
            },
            (_, Some(_)) => return Err(self.expected("an integer literal")),
            (&TokenKind::Char(c), None) => Literal::Char(c),
            (&TokenKind::Byte(b), None) => Literal::Byte(b),
            (TokenKind::Str(s), None) => Literal::Str(s.clone()),
            (&TokenKind::True | &TokenKind::False, None) => {
                Literal::Bool(token.kind == TokenKind::True)
            }
            _ => return Err(self.expected("a literal")),
        };
        let end = self.bump().span;
        Ok((literal, minus.map_or(end, |minus| minus.to(end))))
    }

    /// Whether a lexer diagnostic sits between `after` and the next token.
    fn has_lexer_error_before_peek(&self, after: usize) -> bool {
        self.lexer_in(after..self.peek().span.start())
            .next()
            .is_some()
    }

    /// The range operator at the next token, consumed, when no lexer error sits between `after`
    /// and the operator.
    fn range_op_after(&mut self, after: usize) -> Option<RangeOp> {
        if self.has_lexer_error_before_peek(after) {
            return None;
        }
        self.range_op()
    }

    /// The range operator at the next token, consumed: `..`, `..=`, or another language's
    /// `..<` and `...` when `..` is followed with no gap by a `<` or a `.`.
    pub(super) fn range_op(&mut self) -> Option<RangeOp> {
        let op = self.peek();
        match op.kind {
            TokenKind::DotDotEq => {
                self.bump();
                Some(RangeOp::Inclusive)
            }
            TokenKind::DotDot => {
                self.bump();
                let next = self.peek();
                if next.span.start() == op.span.end()
                    && matches!(next.kind, TokenKind::Lt | TokenKind::Dot)
                {
                    self.bump();
                    return Some(RangeOp::Foreign {
                        at: op.span.to(next.span),
                        lt: (next.kind == TokenKind::Lt).then_some(next.span),
                    });
                }
                Some(RangeOp::Exclusive)
            }
            _ => None,
        }
    }

    /// The error for a range written another language's way: `at` is its operator, `lt` the
    /// `<` of `..<`, and `start` and `end` its bounds, each `None` when it is missing or did not
    /// parse.
    /// Removing the `<` is a safe fix only where `fixable` and the end parsed: where the range is
    /// not allowed, or the end is broken, it leaves an error.
    pub(super) fn foreign_range(
        &self,
        at: Span,
        lt: Option<Span>,
        start: Option<Span>,
        end: Option<Span>,
        fixable: bool,
    ) -> Diagnostic {
        let start_text = start.map(|start| self.line_text(start).into_owned());
        let end_text = end.map(|end| self.line_text(end).into_owned());
        let form = match lt {
            Some(lt) => ForeignRange::Exclusive {
                start: start_text,
                end: end_text,
                remove: (fixable && end.is_some()).then_some(lt),
            },
            None => ForeignRange::Ellipsis {
                start: start_text,
                end: end_text,
            },
        };
        DiagnosticKind::ForeignRange { form, at }.into()
    }

    /// The sub-patterns after the `(` or `{` at the next token, through `close`; the label
    /// before each one that has it, with the span its fix deletes; and the span from the opening
    /// token through `close`.
    #[expect(
        clippy::type_complexity,
        reason = "the one caller of each part takes it apart at once"
    )]
    fn sub_patterns(
        &mut self,
        base: Height,
        reach: &mut Height,
        close: &TokenKind,
    ) -> Result<(Vec<Pattern>, Vec<(Span, Span)>, Span), Diagnostic> {
        let open = self.bump().span;
        let mut fields = Vec::new();
        let mut labels = Vec::new();
        while !self.at(close) {
            if let Some(label) = self.pattern_label() {
                labels.push(label);
            }
            fields.push(self.child(base, reach, |p| p.pattern_in(PatternSite::Sub))?);
            // A line break can end a sub-pattern in a `{ }` list, before its `,` or `}`.
            while self.peek().is_line_break() {
                self.bump();
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let close = self.expect(close)?.span;
        Ok((fields, labels, open.to(close)))
    }

    /// Skips a `label:` before a sub-pattern, and returns the label's span and the span from it
    /// to the sub-pattern. `Name::` is no label: `pattern` reports the path.
    fn pattern_label(&mut self) -> Option<(Span, Span)> {
        let label = self.peek();
        // A name is not `Eof`, so the token after it exists, and so does the one after a `:`.
        if !matches!(label.kind, TokenKind::Ident(_))
            || self.tokens[self.pos + 1].kind != TokenKind::Colon
        {
            return None;
        }
        let (colon, next) = (&self.tokens[self.pos + 1], &self.tokens[self.pos + 2]);
        if next.kind == TokenKind::Colon && next.span.start() == colon.span.end() {
            return None;
        }
        self.pos += 2;
        let end = self.removal_end(colon.span.end(), next.span.start());
        Some((label.span, Span::new(label.span.start(), end)))
    }

    /// `patterns` in parentheses, each as `text` gives it: `(x, y)`.
    fn listed<'t>(patterns: &[Pattern], text: impl Fn(Span) -> Cow<'t, str>) -> String {
        let written: Vec<Cow<'t, str>> = patterns.iter().map(|p| text(p.span)).collect();
        format!("({})", written.join(", "))
    }

    /// The pattern `path(patterns)` on one line, as a message quotes it.
    fn one_line_form(&self, path: Span, patterns: &[Pattern]) -> String {
        // No line break in a pattern ends a statement, so each text is one line.
        let one_line = |span| self.source.line_text(span, self.comments, &[]);
        let fields = Self::listed(patterns, one_line);
        format!("{}{fields}", one_line(path))
    }

    /// C++'s and Rust's `Name::member` at the next token, after the name at `name`.
    pub(super) fn path_idiom(&self, name: Span) -> Option<Diagnostic> {
        let first = self.peek();
        if first.kind != TokenKind::Colon {
            return None;
        }
        // A `:` is not `Eof`, so the token after each exists.
        let second = &self.tokens[self.pos + 1];
        if second.kind != TokenKind::Colon || second.span.start() != first.span.end() {
            return None;
        }
        let member = &self.tokens[self.pos + 2];
        let TokenKind::Ident(_) = member.kind else {
            return None;
        };
        Some(
            DiagnosticKind::MatchIdiom {
                form: MatchIdiomForm::Path {
                    name: self.source.text(name).to_string(),
                    member: self.source.text(member.span).to_string(),
                },
                at: first.span.to(second.span),
            }
            .into(),
        )
    }

    /// Reports `case`, `default:`, or `else =>` where an arm starts. When a lexer error precedes
    /// the `case` subject, this method pushes `E0122` to `self.recovered` and moves `self.pos`
    /// to that subject.
    fn arm_idiom(&mut self) -> Option<Diagnostic> {
        let token = self.peek();
        if !matches!(token.kind, TokenKind::Ident(_) | TokenKind::Else) {
            return None;
        }
        // Neither is `Eof`, so the token after it exists.
        let next = &self.tokens[self.pos + 1];
        let text = self.source.text(token.span);
        let (form, at) = match (&token.kind, &next.kind) {
            (TokenKind::Ident(_), _) if text == "case" => {
                // A comment or a line break after `case` does not end the arm: `case` and a line
                // break and then `=>` is a binding. A `;` on its line ends it.
                let at = self.after_line_breaks(self.pos + 1);
                let next = &self.tokens[at];
                // Swift's `case let .some(x)` also loses its `let` and its `.`. A `let` is not
                // `Eof`, so the token after it exists.
                let end = self.removal_end(token.span.end(), next.span.start());
                let mut remove = vec![Span::new(token.span.start(), end)];
                let mut after = next;
                let with_let = next.kind == TokenKind::Let;
                let mut subject_pos = at;
                if with_let {
                    subject_pos += 1;
                    after = &self.tokens[subject_pos];
                    let end = self.removal_end(next.span.end(), after.span.start());
                    remove.push(Span::new(next.span.start(), end));
                }
                let mut subject = after;
                if after.kind == TokenKind::Dot {
                    remove.push(after.span);
                    // A `.` is not `Eof`, so the token after it exists.
                    subject_pos += 1;
                    subject = &self.tokens[subject_pos];
                }
                // `case` is Swift's idiom only when a pattern follows. A `;` ends the arm, so it
                // keeps the fix. Else `case` is a binding, but only before a token that follows a
                // pattern in an arm: `=>`, `|`, `if` or `->`. A `let` after it is no binding.
                // With no binding and no pattern, removing `case` leaves no pattern, so no fix.
                let ends = matches!(subject.kind, TokenKind::Newline | TokenKind::Semicolon);
                let pattern = ends || Self::starts_pattern(&subject.kind);
                let binding = matches!(
                    subject.kind,
                    TokenKind::FatArrow | TokenKind::Pipe | TokenKind::If | TokenKind::Arrow
                );
                if binding && !with_let {
                    return None;
                }
                let diagnostic: Diagnostic = DiagnosticKind::MatchIdiom {
                    form: MatchIdiomForm::Case {
                        remove: pattern.then_some(remove),
                    },
                    at: token.span,
                }
                .into();
                if self
                    .lexer_in(token.span.end()..subject.span.start())
                    .next()
                    .is_some()
                {
                    self.recovered.push(diagnostic);
                    self.pos = subject_pos;
                    return None;
                }
                return Some(diagnostic);
            }
            (TokenKind::Ident(_), TokenKind::Colon) if text == "default" => {
                (MatchIdiomForm::Default, token.span.to(next.span))
            }
            (TokenKind::Else, TokenKind::FatArrow) => (MatchIdiomForm::Else, token.span),
            _ => return None,
        };
        Some(DiagnosticKind::MatchIdiom { form, at }.into())
    }

    /// `match scrutinee {`, then one arm per line, then `}`.
    pub(super) fn match_expr(&mut self) -> Result<Expr, Diagnostic> {
        let keyword = self.bump().span;
        let base = self.depth;
        let mut reach = base;
        let outer = self.scrutinee.replace(self.pos);
        let scrutinee = self.child(base, &mut reach, |p| {
            p.headed(true, |p| p.without_closure(true, Self::expr))
        });
        self.scrutinee = outer;
        let scrutinee = scrutinee?;
        self.header_body(&scrutinee)?;
        self.expect(&TokenKind::LBrace)?;
        self.skip_newlines();
        let mut arms = Vec::new();
        let arm_result = self.without_closure(false, |p| {
            while !p.at(&TokenKind::RBrace) {
                arms.push(p.child(base, &mut reach, Self::arm)?);
                if p.at(&TokenKind::Comma) {
                    p.recover_comma(diagnostic::Member::Arm);
                    p.skip_newlines();
                    continue;
                }
                if !p.at(&TokenKind::RBrace) && !p.at(&TokenKind::Newline) {
                    return Err(p.end_of_line());
                }
                p.skip_newlines();
            }
            Ok(())
        });
        arm_result?;
        let close = self.bump();
        self.depth = reach;
        Ok(Expr {
            span: keyword.to(close.span),
            kind: ExprKind::Match {
                keyword,
                scrutinee: Box::new(scrutinee),
                arms,
                close: close.span,
            },
        })
    }

    /// `pattern => body`, or `pattern if guard => body`.
    fn arm(&mut self) -> Result<Arm, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        if let Some(error) = self.arm_idiom() {
            return Err(error);
        }
        let pattern = self.child(base, &mut reach, |p| p.pattern_in(PatternSite::Arm))?;
        self.arm_split(&[TokenKind::Pipe, TokenKind::FatArrow, TokenKind::If])?;
        let guard = if self.eat(&TokenKind::If).is_some() {
            let guard = self.child(base, &mut reach, |p| p.without_closure(true, Self::expr))?;
            self.arm_split(&[TokenKind::FatArrow])?;
            Some(guard)
        } else {
            None
        };
        if self.at(&TokenKind::Arrow) {
            return Err(DiagnosticKind::MatchIdiom {
                form: MatchIdiomForm::Arrow,
                at: self.peek().span,
            }
            .into());
        }
        self.expect(&TokenKind::FatArrow)?;
        let body = self.child(base, &mut reach, Self::arm_body)?;
        self.depth = reach;
        Ok(Arm {
            pattern,
            guard,
            body,
        })
    }

    /// `ArmSplit` when the line ends here and the next line with code starts with one of
    /// `continues`, so continues the arm. The fix joins the lines, unless a comment, or a dropped
    /// `;` with its own W0007, lies between.
    /// A `;` that separates ends the arm on purpose, so the parser reports what follows it.
    fn arm_split(&self, continues: &[TokenKind]) -> Result<(), Diagnostic> {
        if !self.at(&TokenKind::Newline) || !self.peek().span.range().is_empty() {
            return Ok(());
        }
        let Some(next) = self.tokens[self.pos..]
            .iter()
            .find(|t| t.kind != TokenKind::Newline)
            .filter(|t| continues.contains(&t.kind))
        else {
            return Ok(());
        };
        let gap = self.last_code_end()..next.span.start();
        let join = self
            .source
            .slice(gap.clone())
            .trim()
            .is_empty()
            .then(|| Span::new(gap.start, gap.end));
        Err(DiagnosticKind::ArmSplit {
            at: next.span,
            join,
        }
        .into())
    }

    /// An arm's body: an expression, or a statement that is not one (an assignment, `return`,
    /// `break` or `continue`) in a block holding just it.
    pub(super) fn arm_body(&mut self) -> Result<Expr, Diagnostic> {
        let start = self.peek().span;
        let stmt = if matches!(
            self.peek().kind,
            TokenKind::Return | TokenKind::Break | TokenKind::Continue
        ) {
            self.stmt()?
        } else {
            // `primary` reports a `_` body without the `let _ =` fix, which no arm accepts.
            let kind = if self.at(&TokenKind::Underscore) {
                StmtKind::Expr(self.expr()?)
            } else {
                self.expr_or_assign()?
            };
            Stmt {
                kind,
                span: start.to(self.last_span()),
            }
        };
        let span = stmt.span;
        if !stmt.is_jump()
            && let Stmt {
                kind: StmtKind::Expr(e),
                ..
            } = stmt
        {
            return Ok(e);
        }
        // The block is one level above the statement it holds.
        self.descend()?;
        Ok(Expr {
            kind: ExprKind::Block(Block {
                stmts: vec![stmt],
                span,
            }),
            span,
        })
    }
}
