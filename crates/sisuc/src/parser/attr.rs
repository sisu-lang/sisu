//! Attribute parsing and recovery for `Parser`.

use super::{Parser, nested};
use crate::ast::{AttrArg, AttrValue, Attribute, Ident};
use crate::diagnostic::{AttributeArgumentKind, AttributeFormKind, Diagnostic, DiagnosticKind};
use crate::lexer::TokenKind;
use crate::source::Span;
use crate::symbol::Symbol;

impl Parser<'_> {
    /// Consumes a word (identifier, keyword, or reserved word) for an attribute.
    fn word(&mut self) -> Option<Ident> {
        let token = self.peek();
        if !crate::lexer::is_word(&token.kind) {
            return None;
        }
        let name = match token.kind {
            TokenKind::Ident(name) => name,
            _ => Symbol::intern(self.source.text(token.span)),
        };
        let span = self.bump().span;
        Some(Ident { name, span })
    }

    /// Leading spaces and tabs of the line that holds byte `at`.
    fn line_indent(&self, at: usize) -> String {
        let line_start = match self.breaks.partition_point(|&b| b < at) {
            0 => self.source.start(),
            i => self.breaks[i - 1] + 1,
        };
        self.source
            .text(Span::new(line_start, at))
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .collect()
    }

    /// Empty span at the end of the line after byte `after`, before a `\r` of CRLF.
    fn line_end_span(&self, after: usize) -> Span {
        let brk = self.breaks[self.breaks.partition_point(|&b| b < after)];
        let before = self.source.text(Span::new(self.source.start(), brk));
        let end = brk - usize::from(before.ends_with('\r'));
        Span::new(end, end)
    }

    /// The span of an attribute starting at token `start`, without checking its form.
    pub(super) fn attr_span_from(&self, start: usize) -> Span {
        let mut last_end = self.tokens[start].span.end();
        let mut i = start + 1;
        let tok = &self.tokens[i];
        if tok.span.start() == last_end && crate::lexer::is_word(&tok.kind) {
            last_end = tok.span.end();
            i += 1;
            while self.tokens[i].kind == TokenKind::Dot
                && self.tokens[i].span.start() == last_end
                && self.tokens[i + 1].span.start() == self.tokens[i].span.end()
                && crate::lexer::is_word(&self.tokens[i + 1].kind)
            {
                last_end = self.tokens[i + 1].span.end();
                i += 2;
            }
        }
        let open = &self.tokens[i];
        if open.kind == TokenKind::LParen && !self.has_break(last_end, open.span.start()) {
            let mut depth = 1usize;
            i += 1;
            while depth > 0 && self.tokens[i].kind != TokenKind::Eof {
                last_end = self.tokens[i].span.end();
                depth = nested(&self.tokens[i].kind, depth).unwrap_or(0);
                i += 1;
            }
        }
        // A labelled span may not end with a line break (`diagnostic::render`).
        self.line_span(self.tokens[start].span.start(), last_end)
    }

    /// Returns `start..end` without any trailing line break, as `diagnostic::render` requires of
    /// labelled spans.
    fn line_span(&self, start: usize, end: usize) -> Span {
        let trimmed = self
            .source
            .text(Span::new(start, end))
            .trim_end_matches('\n');
        Span::new(start, start + trimmed.len())
    }

    /// Whether `kind` starts a declaration after an attribute on the same line.
    fn starts_declaration(kind: &TokenKind, in_body: bool) -> bool {
        matches!(
            kind,
            TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Const
                | TokenKind::Interface
                | TokenKind::Extend
                | TokenKind::Type
        ) || (in_body
            && matches!(
                kind,
                TokenKind::Ident(_) | TokenKind::Underscore | TokenKind::Mut
            ))
    }

    /// Reads the attribute lines at `self.pos`.
    pub(super) fn attributes(&mut self, in_body: bool) -> Vec<Attribute> {
        let outer_end = self.checked_end.take();
        let mut attrs = Vec::new();
        while self.at(&TokenKind::At) {
            if let Some(attr) = self.parse_attribute(in_body) {
                attrs.push(attr);
            }
        }
        self.checked_end = outer_end;
        attrs
    }

    /// Reads one attribute line starting at `@`. A malformed attribute is dropped and its parser
    /// error goes to `self.attribute_errors` unless a lexer error starts inside it.
    fn parse_attribute(&mut self, in_body: bool) -> Option<Attribute> {
        let at_span = self.bump().span;
        let first = self.attr_segment(at_span.start(), at_span.end(), true)?;
        let mut last_end = first.span.end();
        let mut path = vec![first];
        while self.at(&TokenKind::Dot) && self.peek().span.start() == last_end {
            let dot_span = self.bump().span;
            last_end = dot_span.end();
            let segment = self.attr_segment(at_span.start(), last_end, false)?;
            last_end = segment.span.end();
            path.push(segment);
        }
        let (args, parens) =
            if !self.has_break(last_end, self.peek().span.start()) && self.at(&TokenKind::LParen) {
                if let Some((args, span)) = self.parse_attr_args(at_span.start()) {
                    last_end = span.end();
                    (args, Some(span))
                } else {
                    if !in_body && path.len() == 1 && path[0].name.as_str() == "test" {
                        self.broken_test_attr = true;
                    }
                    return None;
                }
            } else {
                (Vec::new(), None)
            };
        let span = Span::new(at_span.start(), last_end);
        if self.at(&TokenKind::Newline) {
            self.skip_newlines();
        } else if !self.at(&TokenKind::Eof)
            && !self.at(&TokenKind::RBrace)
            && !self.has_break(last_end, self.peek().span.start())
        {
            let found = self.peek();
            if found.kind == TokenKind::At {
                let gap = Span::new(last_end, found.span.start());
                let indent = self.line_indent(at_span.start());
                self.record_attr_error(
                    at_span.start(),
                    last_end,
                    DiagnosticKind::AttributeForm {
                        at: span,
                        kind: AttributeFormKind::SameLineAttribute { gap, indent },
                    }
                    .into(),
                );
            } else if Self::starts_declaration(&found.kind, in_body) {
                let gap = Span::new(last_end, found.span.start());
                let next = self.source.text(found.span).to_string();
                let indent = self.line_indent(at_span.start());
                self.record_attr_error(
                    at_span.start(),
                    last_end,
                    DiagnosticKind::AttributeForm {
                        at: span,
                        kind: AttributeFormKind::SameLine { next, gap, indent },
                    }
                    .into(),
                );
            } else {
                let err: Diagnostic = DiagnosticKind::Expected {
                    what: "the end of the line after the attribute".to_string(),
                    found: if matches!(found.kind, TokenKind::Int(_)) {
                        format!("`{}`", self.source.text(found.span))
                    } else {
                        found.kind.describe()
                    },
                    at: found.span,
                }
                .into();
                let skip_end = self.skip_attr_line(last_end);
                self.record_attr_error(at_span.start(), skip_end, err);
                return None;
            }
        }
        Some(Attribute {
            path,
            args,
            parens,
            span,
        })
    }

    /// Reads one path segment touching byte `after`. On failure, skips the rest of the line and
    /// records an error unless a lexer error started in `at_start..skip_end`.
    fn attr_segment(&mut self, at_start: usize, after: usize, after_at: bool) -> Option<Ident> {
        if self.peek().span.start() == after
            && let Some(segment) = self.word()
        {
            return Some(segment);
        }
        if after_at
            && !self.has_break(after, self.peek().span.start())
            && crate::lexer::is_word(&self.peek().kind)
        {
            let space = Span::new(after, self.peek().span.start());
            let segment = self
                .word()
                .expect("a word token should parse as an identifier");
            self.record_attr_error(
                at_start,
                segment.span.end(),
                DiagnosticKind::AttributeForm {
                    at: space,
                    kind: AttributeFormKind::SpaceAfterAt,
                }
                .into(),
            );
            return Some(segment);
        }
        let what = if after_at {
            "an attribute name after `@`"
        } else {
            "an attribute name"
        };
        let err = if self.has_break(after, self.peek().span.start()) {
            DiagnosticKind::Expected {
                what: what.to_string(),
                found: "end of line".to_string(),
                at: self.line_end_span(after),
            }
            .into()
        } else if self.at(&TokenKind::Eof) {
            DiagnosticKind::Expected {
                what: what.to_string(),
                found: "end of file".to_string(),
                at: self.peek().span,
            }
            .into()
        } else {
            self.expected(what)
        };
        let skip_end = self.skip_attr_line(after);
        self.record_attr_error(at_start, skip_end, err);
        None
    }

    /// Reads `(arg, ...)` of an attribute starting at `(`. Returns `None` after dropping a
    /// malformed attribute and skipping through its closing `)`.
    #[expect(
        clippy::too_many_lines,
        reason = "each literal kind and recovery path reads in one loop"
    )]
    fn parse_attr_args(&mut self, at_start: usize) -> Option<(Vec<AttrArg>, Span)> {
        let open = self.bump().span;
        let mut last_end = open.end();
        if self.at(&TokenKind::RParen) {
            let close = self.bump().span;
            let parens = self.line_span(open.start(), close.end());
            self.record_attr_error(
                at_start,
                close.end(),
                DiagnosticKind::AttributeForm {
                    at: parens,
                    kind: AttributeFormKind::EmptyParens,
                }
                .into(),
            );
            return Some((Vec::new(), parens));
        }
        let mut args = Vec::new();
        let mut form_errors = Vec::new();
        loop {
            let arg_start = self.peek().span;
            let label = self.attr_arg_label(&mut form_errors);
            let value_start = self.peek().span.start();
            let value = match &self.peek().kind {
                TokenKind::Str(s) => {
                    let s = s.clone();
                    last_end = self.bump().span.end();
                    AttrValue::Str(s)
                }
                TokenKind::StrHead(_) => {
                    self.attr_interpolated_arg(at_start);
                    return None;
                }
                TokenKind::Int(magnitude) => {
                    let magnitude = *magnitude;
                    let span = self.bump().span;
                    last_end = span.end();
                    if let Some(n) = magnitude {
                        AttrValue::Int(n)
                    } else {
                        let skip_end = self.skip_attr_args(last_end);
                        let d = DiagnosticKind::IntegerTooLarge {
                            text: self.source.text(span).to_string(),
                            at: span,
                            negative: false,
                            float_help: false,
                        }
                        .into();
                        self.record_attr_error(at_start, skip_end, d);
                        self.skip_newlines();
                        return None;
                    }
                }
                TokenKind::True => {
                    last_end = self.bump().span.end();
                    AttrValue::Bool(true)
                }
                TokenKind::False => {
                    last_end = self.bump().span.end();
                    AttrValue::Bool(false)
                }
                kind if crate::lexer::is_word(kind) => {
                    let word = self
                        .word()
                        .expect("a word token should parse as an identifier");
                    last_end = word.span.end();
                    AttrValue::Word(word)
                }
                kind if !matches!(
                    kind,
                    TokenKind::Semicolon | TokenKind::Comma | TokenKind::RParen | TokenKind::Eof
                ) =>
                {
                    self.attr_non_literal_arg(at_start);
                    return None;
                }
                _ => {
                    let err = self.expected("a string, an integer, `true`, `false` or a name");
                    let skip_end = self.skip_attr_args(last_end);
                    self.record_attr_error(at_start, skip_end, err);
                    self.skip_newlines();
                    return None;
                }
            };
            let span = Span::new(arg_start.start(), last_end);
            let value_span = Span::new(value_start, last_end);
            args.push(AttrArg {
                label,
                value,
                span,
                value_span,
            });
            if let Some(comma) = self.eat(&TokenKind::Comma) {
                last_end = comma.span.end();
                if self.at(&TokenKind::RParen) {
                    break;
                }
            } else if self.at(&TokenKind::RParen) {
                break;
            } else {
                let err = self.expected("`,` or `)`");
                let skip_end = self.skip_attr_args(last_end);
                self.record_attr_error(at_start, skip_end, err);
                self.skip_newlines();
                return None;
            }
        }
        let close = self.bump().span;
        for err in form_errors {
            self.record_attr_error(at_start, close.end(), err);
        }
        Some((args, self.line_span(open.start(), close.end())))
    }

    /// Reads an optional `label:` (or mistaken `label =`) before an attribute argument value.
    fn attr_arg_label(&mut self, form_errors: &mut Vec<Diagnostic>) -> Option<Ident> {
        if !crate::lexer::is_word(&self.peek().kind) {
            return None;
        }
        match self.tokens.get(self.pos + 1).map(|t| &t.kind) {
            Some(TokenKind::Colon) => {
                let label = self
                    .word()
                    .expect("a word token should parse as an identifier");
                self.bump();
                Some(label)
            }
            Some(TokenKind::Eq) => {
                let label = self
                    .word()
                    .expect("a word token should parse as an identifier");
                let eq = self.bump().span;
                form_errors.push(
                    DiagnosticKind::AttributeForm {
                        at: eq,
                        kind: AttributeFormKind::EqualsAfterLabel,
                    }
                    .into(),
                );
                Some(label)
            }
            _ => None,
        }
    }

    /// Skips an interpolated string in an attribute argument and reports `AttributeArgument`.
    fn attr_interpolated_arg(&mut self, at_start: usize) {
        let head = self.bump().span;
        let interp_open = head.end() - 1;
        let mut last_end = head.end();
        let mut depth = 1usize;
        let mut interp_span = None;
        while depth > 0 && !self.at(&TokenKind::Eof) {
            let tok = self.bump();
            last_end = tok.span.end();
            if depth == 1
                && interp_span.is_none()
                && matches!(tok.kind, TokenKind::StrMiddle(_) | TokenKind::StrTail(_))
            {
                interp_span = Some(Span::new(interp_open, tok.span.start() + 1));
            }
            depth = nested(&tok.kind, depth).unwrap_or(0);
        }
        let skip_end = self.skip_attr_args(last_end);
        if let Some(at) = interp_span {
            self.record_attr_error(
                at_start,
                skip_end,
                DiagnosticKind::AttributeArgument {
                    at,
                    kind: AttributeArgumentKind::InterpolatedString,
                }
                .into(),
            );
        }
        self.skip_newlines();
    }

    /// Skips a non-literal expression in an attribute argument and reports `AttributeArgument`.
    fn attr_non_literal_arg(&mut self, at_start: usize) {
        let start = self.peek().span.start();
        let mut last_end = self.peek().span.end();
        let mut depth = 0usize;
        while !self.at(&TokenKind::Eof) {
            let next = self.peek();
            if depth == 0
                && matches!(
                    next.kind,
                    TokenKind::Comma | TokenKind::RParen | TokenKind::Semicolon
                )
            {
                break;
            }
            let tok = self.bump();
            last_end = tok.span.end();
            depth = nested(&tok.kind, depth).unwrap_or(0);
        }
        let err = DiagnosticKind::AttributeArgument {
            at: Span::new(start, last_end),
            kind: AttributeArgumentKind::NotLiteral,
        }
        .into();
        let skip_end = self.skip_attr_args(last_end);
        self.record_attr_error(at_start, skip_end, err);
        self.skip_newlines();
    }

    /// Pushes `err` to `self.attribute_errors` when no lexer diagnostic starts in `start..end`.
    fn record_attr_error(&mut self, start: usize, end: usize, err: Diagnostic) {
        if self.lexer_in(start..end).next().is_none() {
            self.attribute_errors.push(err);
        }
    }

    /// Skips tokens through the matching `)` of an attribute argument list (depth 1).
    fn skip_attr_args(&mut self, mut last_end: usize) -> usize {
        let mut depth = 1usize;
        while depth > 0 && !self.at(&TokenKind::Eof) {
            let tok = self.bump();
            last_end = tok.span.end();
            depth = nested(&tok.kind, depth).unwrap_or(0);
        }
        if self.at(&TokenKind::Eof) {
            last_end = last_end.max(self.peek().span.end());
        }
        last_end
    }

    /// Skips tokens through the end of the line after byte `last_end`, keeping bracket pairs
    /// whole and stopping before a closing `}` at depth 0.
    fn skip_attr_line(&mut self, mut last_end: usize) -> usize {
        let mut depth = 0usize;
        while !self.at(&TokenKind::Eof) {
            let next = self.peek();
            if depth == 0
                && (matches!(next.kind, TokenKind::Newline | TokenKind::RBrace)
                    || self.has_break(last_end, next.span.start()))
            {
                break;
            }
            let tok = self.bump();
            last_end = tok.span.end();
            depth = nested(&tok.kind, depth).unwrap_or(0);
        }
        self.skip_newlines();
        last_end
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    #[test]
    fn attr_parser_should_handle_eof_truncations_and_unterminated_interpolated_args() {
        let srcs = [
            "@",
            "@a.",
            "@a.b",
            "@a.b(",
            "@a\n(1)",
            "@test(\"{a",
            "@test(foo",
            "fn main() { @a.b(1 }",
            "fn main() { @test(\"{x}\") }",
        ];
        for src in srcs {
            let (_, ds) = crate::front_end::front_end(src);
            assert!(!ds.is_empty(), "expected error for `{src}`");
        }
    }
}
