//! Blocks, statements, loop labels, jumps, `let`, and assignments for `Parser`.

use super::expr::starts_word_habit_operand;
use super::{Height, LoopPart, Parser, PatternSite, is_place, is_range_target, nested};
use crate::ast::{
    BinaryOp, Block, Expr, ExprKind, ForSource, Ident, Pattern, PatternKind, Stmt, StmtKind,
};
use crate::diagnostic::{
    ClashForm, Diagnostic, DiagnosticKind, ElseOf, ForeignSyntaxForm, Join, MatchIdiomForm,
};
use crate::lexer::TokenKind;
use crate::source::Span;
use crate::symbol::Symbol;

/// The `return` or `break` at the right end of `e` whose value is a `{ ... }` block ending at
/// `end`. It walks the rightmost operand through binary operators such as `??`. A jump takes
/// everything to its right, so in a header it takes the body block when it has no value of its
/// own. A `)` after the block ends the jump, so the block is then no body.
fn block_taking_jump(e: &Expr, end: usize) -> Option<&Expr> {
    if let ExprKind::Return {
        value: Some(value), ..
    }
    | ExprKind::Break {
        value: Some(value), ..
    } = &e.kind
        && matches!(&value.kind, ExprKind::Block(block) if block.span.end() == end)
    {
        return Some(e);
    }
    right_operand(e).and_then(|last| block_taking_jump(last, end))
}

/// The operand at the right end of `e`: what a binary or unary operator, or a jump, takes last.
fn right_operand(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Return {
            value: Some(last), ..
        }
        | ExprKind::Break {
            value: Some(last), ..
        }
        | ExprKind::Binary { rhs: last, .. }
        | ExprKind::Coalesce { rhs: last, .. }
        | ExprKind::Unary { operand: last, .. }
        | ExprKind::Move { operand: last, .. } => Some(last),
        ExprKind::Closure(closure) => Some(&closure.body),
        ExprKind::Range(range) => range.end.as_deref(),
        ExprKind::Compare { operands, .. } => operands.last(),
        _ => None,
    }
}

/// Whether `e` ends in an `if` that has no `else` yet, so that an `else` after `e` is the `if`'s.
/// An `else if` chain is as open as its last `if`.
fn ends_in_open_if(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::If { else_block, .. } | ExprKind::IfLet { else_block, .. } => {
            match else_block {
                None => true,
                Some(block) => match &block.stmts[..] {
                    // The parser gives an `else if` the span of its inner `if`, and an
                    // `else { if ... }` the span of its braces.
                    [stmt] if stmt.span == block.span => {
                        matches!(&stmt.kind, StmtKind::Expr(inner) if ends_in_open_if(inner))
                    }
                    _ => false,
                },
            }
        }
        _ => right_operand(e).is_some_and(ends_in_open_if),
    }
}

/// What the tokens after `let` and `mut` read as (`Parser::let_head`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LetHead {
    /// A name, which `binding` reads, or whatever is not a pattern.
    Name,
    /// A pattern that is not a plain name.
    Pattern,
    /// `Enum.Variant` and then `=`: a pattern when an `else` follows the value, else a name
    /// that `.` ends.
    Qualified,
}

impl<'a> Parser<'a> {
    pub(super) fn block(&mut self) -> Result<Block, Diagnostic> {
        self.headed(false, Self::block_inside)
    }

    /// `block`, with `header` already cleared.
    fn block_inside(&mut self) -> Result<Block, Diagnostic> {
        self.descend()?;
        let base = self.depth;
        let mut reach = base;
        let open = self.expect(&TokenKind::LBrace)?;
        let mut stmts = Vec::new();
        self.skip_newlines();
        while !self.at(&TokenKind::RBrace) {
            if self.at(&TokenKind::Else) {
                return Err(self.else_on_new_line(stmts.last()));
            }
            if let TokenKind::Ident(name) = self.peek().kind
                && name.as_str() == "elif"
                && stmts
                    .last()
                    .is_some_and(|s| matches!(&s.kind, StmtKind::Expr(e) if ends_in_open_if(e)))
                && (self.tokens[self.pos + 1].kind == TokenKind::Let
                    || starts_word_habit_operand(&self.tokens[self.pos + 1].kind))
            {
                return Err(DiagnosticKind::ForeignSyntax {
                    form: ForeignSyntaxForm::Elif,
                    at: self.peek().span,
                }
                .into());
            }
            let stmt = self.child(base, &mut reach, Self::stmt)?;
            if !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Newline) {
                return Err(self.statement_end(&stmt));
            }
            stmts.push(stmt);
            self.skip_newlines();
        }
        let close = self.bump();
        self.depth = reach;
        Ok(Block {
            stmts,
            span: open.span.to(close.span),
        })
    }

    pub(super) fn stmt(&mut self) -> Result<Stmt, Diagnostic> {
        let open = (self.labels.len(), self.loops.len());
        let stmt = self.stmt_opening_labels();
        // A loop label and a loop part close with the loop's body, also when the loop fails to
        // parse.
        self.labels.truncate(open.0);
        self.loops.truncate(open.1);
        stmt
    }

    /// A statement, with the loop label it opens still open.
    fn stmt_opening_labels(&mut self) -> Result<Stmt, Diagnostic> {
        let start = self.peek().span;
        let base = self.depth;
        let mut reach = base;
        if let Some(error) = self.label_not_on_loop() {
            return Err(error);
        }
        // A labeled `loop` is an expression, which `primary` reads with its loop label.
        let label = match self.after_label() {
            Some((_, TokenKind::Loop)) => None,
            _ => self.loop_label(),
        };
        let kind = match self.peek().kind {
            TokenKind::Let => self.let_stmt(true)?,
            TokenKind::Const => return Err(self.local_const()),
            TokenKind::While => {
                let keyword = self.bump().span;
                self.open_loop(label.as_ref(), true);
                if let Some((pattern, value)) = self.child(base, &mut reach, Self::let_binding)? {
                    self.header_body(&value)?;
                    self.enter_loop_body();
                    StmtKind::WhileLet {
                        label,
                        keyword,
                        pattern,
                        value,
                        body: self.child(base, &mut reach, Self::block)?,
                    }
                } else {
                    let cond = self.child(base, &mut reach, |p| p.headed(true, Self::expr))?;
                    self.header_body(&cond)?;
                    self.enter_loop_body();
                    StmtKind::While {
                        label,
                        keyword,
                        cond,
                        body: self.child(base, &mut reach, Self::block)?,
                    }
                }
            }
            TokenKind::For => {
                let keyword = self.bump().span;
                self.open_loop(label.as_ref(), true);
                let name = self.binding()?;
                self.expect(&TokenKind::In)?;
                // Another language's range has a fix only here: the checker takes this range.
                let source =
                    self.child(base, &mut reach, |p| p.headed(true, |p| p.range_expr(true)))?;
                self.header_body(&source)?;
                self.enter_loop_body();
                let source = match source {
                    Expr {
                        kind: ExprKind::Range(range),
                        ..
                    } => ForSource::Range(range),
                    array => ForSource::Array(array),
                };
                StmtKind::For {
                    label,
                    keyword,
                    name,
                    source,
                    body: self.child(base, &mut reach, Self::block)?,
                }
            }
            TokenKind::Return | TokenKind::Break | TokenKind::Continue => {
                StmtKind::Expr(self.jump(base, &mut reach)?)
            }
            TokenKind::LBrace => return Err(DiagnosticKind::BlockAsStatement { at: start }.into()),
            // A `mut` that starts a statement is most likely a declaration with no `let`, which
            // no safe fix can tell from an assignment.
            TokenKind::Mut => return Err(self.expected("an expression")),
            _ => self.expr_or_assign()?,
        };
        // `let_stmt` and `expr_or_assign` leave their own height in `self.depth`.
        self.depth = reach.max(self.depth);
        Ok(Stmt {
            kind,
            span: start.to(self.last_span()),
        })
    }

    /// The name and the token after it when the next tokens are `name:`, as before a loop label.
    pub(super) fn after_label(&self) -> Option<(Symbol, &'a TokenKind)> {
        let [first, colon, next, ..] = &self.tokens[self.pos..] else {
            return None;
        };
        match first.kind {
            TokenKind::Ident(name) if colon.kind == TokenKind::Colon => Some((name, &next.kind)),
            _ => None,
        }
    }

    /// Consumes and opens the loop label `name:` at the next token when `loop`, `while` or `for`
    /// follows. Jumps in the loop's header or body can then name it.
    pub(super) fn loop_label(&mut self) -> Option<Ident> {
        let (name, TokenKind::Loop | TokenKind::While | TokenKind::For) = self.after_label()?
        else {
            return None;
        };
        let span = self.bump().span;
        self.bump();
        let label = Ident { name, span };
        self.labels.push(label.clone());
        Some(label)
    }

    /// The error for `name:` before `if`, `match` or `{`, or `_:` before a loop. This applies
    /// where a labeled loop could stand: at a statement start, after `=`, and after an argument
    /// label. Any other `name:` is no loop label.
    pub(super) fn label_not_on_loop(&self) -> Option<Diagnostic> {
        let [first, colon, next, ..] = &self.tokens[self.pos..] else {
            return None;
        };
        if colon.kind != TokenKind::Colon {
            return None;
        }
        let at = first.span.to(colon.span);
        // `{ a: { b: 1 } }` is an object literal to its writer: a block that opens with a
        // `name:` before no loop is an object's value, so `a:` keeps E0011.
        let mut inside = self.tokens[self.pos + 3..]
            .iter()
            .filter(|t| t.kind != TokenKind::Newline);
        let key = next.kind == TokenKind::LBrace
            && matches!(
                (inside.next(), inside.next(), inside.next()),
                (Some(name), Some(colon), Some(after))
                    if matches!(name.kind, TokenKind::Ident(_))
                        && colon.kind == TokenKind::Colon
                        && !matches!(after.kind, TokenKind::Loop | TokenKind::While | TokenKind::For)
            );
        match (&first.kind, &next.kind) {
            (TokenKind::Ident(_), TokenKind::If | TokenKind::Match | TokenKind::LBrace) if !key => {
                Some(
                    DiagnosticKind::LabelNotOnLoop {
                        at,
                        next: next.span,
                    }
                    .into(),
                )
            }
            (TokenKind::Underscore, TokenKind::Loop | TokenKind::While | TokenKind::For) => Some(
                DiagnosticKind::UnnamedLabel {
                    at,
                    remove: Span::new(at.start(), self.removal_end(at.end(), next.span.start())),
                }
                .into(),
            ),
            _ => None,
        }
    }

    /// The error of the loop label `label` after `break` when the next token would make it more
    /// than a loop label: a `(` or `[` that touches it, or a token that can only continue an
    /// expression.
    fn label_clash(&self, label: &Ident) -> Option<Diagnostic> {
        let next = self.peek();
        let touches = next.span.start() == label.span.end();
        let form = match next.kind {
            TokenKind::LParen if touches => ClashForm::Call {
                bracket: next.span,
                text: self.bracketed(&TokenKind::LParen, &TokenKind::RParen),
            },
            TokenKind::LBracket if touches => ClashForm::Index {
                bracket: next.span,
                text: self.bracketed(&TokenKind::LBracket, &TokenKind::RBracket),
            },
            TokenKind::Plus
            | TokenKind::Star
            | TokenKind::StarStar
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::EqEq
            | TokenKind::NotEq
            | TokenKind::Lt
            | TokenKind::Le
            | TokenKind::Gt
            | TokenKind::Ge
            | TokenKind::Amp
            | TokenKind::Pipe
            | TokenKind::Caret
            | TokenKind::Shl
            | TokenKind::Shr
            | TokenKind::AndAnd
            | TokenKind::OrOr
            | TokenKind::QuestionQuestion
            | TokenKind::Dot
            | TokenKind::QuestionDot
            | TokenKind::Is => ClashForm::Operator { next: next.span },
            _ => return None,
        };
        let declared = self
            .labels
            .iter()
            .rev()
            .find(|open| open.name == label.name)
            .expect("a `break` label should be an open loop label")
            .span;
        Some(
            DiagnosticKind::LabelClash {
                name: label.name.to_string(),
                at: label.span,
                declared,
                form,
            }
            .into(),
        )
    }

    /// The source text from the `open` bracket at the next token through its matching `close`,
    /// or of the bracket alone when the lexer found none.
    fn bracketed(&self, open: &TokenKind, close: &TokenKind) -> String {
        let start = self.peek().span;
        let mut depth = 0usize;
        let end = self.tokens[self.pos..]
            .iter()
            .find(|token| {
                if token.kind == *open {
                    depth += 1;
                } else if token.kind == *close {
                    depth -= 1;
                }
                depth == 0
            })
            .map_or(start, |token| token.span);
        self.line_text(start.to(end)).into_owned()
    }

    /// The `return`, `break` or `continue` at the next token, with its loop label and its value.
    /// The value takes the whole expression to its right, as `child` counts it from `base`.
    pub(super) fn jump(&mut self, base: Height, reach: &mut Height) -> Result<Expr, Diagnostic> {
        let keyword_pos = self.pos;
        let keyword = self.bump();
        let kind = match keyword.kind {
            TokenKind::Return => ExprKind::Return {
                keyword: keyword.span,
                value: self.jump_value(base, reach, keyword_pos, None)?,
            },
            TokenKind::Break => {
                let label = self.jump_label(false);
                if let Some(error) = label.as_ref().and_then(|label| self.label_clash(label)) {
                    return Err(error);
                }
                let named = label.as_ref().map(|label| label.name);
                self.mark_left(named);
                ExprKind::Break {
                    label,
                    keyword: keyword.span,
                    value: self.jump_value(base, reach, keyword_pos, named)?,
                }
            }
            _ => ExprKind::Continue {
                label: self.jump_label(true),
            },
        };
        Ok(Expr {
            kind,
            span: keyword.span.to(self.last_span()),
        })
    }

    /// The value of a `return` or `break` at `keyword_pos`, with optional loop `label`, unless the
    /// jump ends here. In a `match` scrutinee, a `{` after the jump is the body that the jump
    /// took. When that body fails to parse as a block, the error belongs to the jump.
    /// `header_body` reports the same mistake when the block parses.
    fn jump_value(
        &mut self,
        base: Height,
        reach: &mut Height,
        keyword_pos: usize,
        label: Option<Symbol>,
    ) -> Result<Option<Box<Expr>>, Diagnostic> {
        if self.jump_ends() {
            return Ok(None);
        }
        let braced = self.at(&TokenKind::LBrace);
        let end = self.tokens[self.pos - 1].span.end();
        match self.child(base, reach, Self::expr) {
            Ok(value) => Ok(Some(Box::new(value))),
            Err(error) => match self.scrutinee {
                Some(first) if braced && self.brackets_closed(first, keyword_pos) => {
                    let keyword = &self.tokens[keyword_pos];
                    let name = if keyword.kind == TokenKind::Return {
                        "return"
                    } else {
                        "break"
                    };
                    let header = self.tokens[first].span.start();
                    Err(self.jump_takes_block(name, keyword.span, header, end, label))
                }
                _ => Err(error),
            },
        }
    }

    /// Whether the brackets of the tokens from `first` up to `last` all close in them.
    fn brackets_closed(&self, first: usize, last: usize) -> bool {
        let mut open = 0usize;
        for token in &self.tokens[first..last] {
            let Some(next) = nested(&token.kind, open) else {
                return false;
            };
            open = next;
        }
        open == 0
    }

    /// The error for `return` or `break` `name` at `keyword` when its value took the header's body
    /// block `{ ... }`. The header starts at `header`. Putting the header through `end` in `( )`
    /// keeps the block as the body. That help applies only when the `break` with `label` stays in
    /// its loop's body. In a loop header it is E0082, and outside every loop it is E0038.
    fn jump_takes_block(
        &self,
        name: &'static str,
        keyword: Span,
        header: usize,
        end: usize,
        label: Option<Symbol>,
    ) -> Diagnostic {
        let grouped = (name == "return" || self.break_stays_in_body(label))
            .then(|| self.line_text(Span::new(header, end)).into_owned());
        DiagnosticKind::JumpTakesBlock {
            keyword: name,
            at: keyword,
            grouped,
        }
        .into()
    }

    /// Marks the loop that a `break` with loop label `label` leaves: the innermost one when the
    /// `break` has no label. It walks the open loops of the jump, so its cost is bounded by the
    /// nesting limit.
    fn mark_left(&mut self, label: Option<Symbol>) {
        let mut parts = self.loops.iter_mut().rev();
        let target = match label {
            None => parts.next(),
            Some(label) => parts.find(|part| part.label == Some(label)),
        };
        if let Some(part) = target {
            part.left = true;
        }
    }

    /// Whether a `break` with `label` (or the innermost loop when `None`) leaves from its loop's
    /// body with no loop header in the way. It walks the open loops of the jump, so its cost is
    /// bounded by the nesting limit.
    fn break_stays_in_body(&self, label: Option<Symbol>) -> bool {
        let Some(label) = label else {
            return self.loops.last().is_some_and(|part| !part.header);
        };
        for part in self.loops.iter().rev() {
            if part.label == Some(label) {
                return !part.header;
            }
            if part.header {
                return false;
            }
        }
        debug_assert!(
            false,
            "`jump_label` should find only the label of an open loop"
        );
        false
    }

    /// The error for a header (`if`, `while`, `for` or `match`) whose body `{` was taken by a
    /// trailing jump, as in `if o ?? return {`. Returns `Ok(())` when `{` follows or no such jump
    /// ends `header`.
    pub(super) fn header_body(&self, header: &Expr) -> Result<(), Diagnostic> {
        if self.at(&TokenKind::LBrace) {
            return Ok(());
        }
        let header_end = self.tokens[self.pos - 1].span.end();
        let Some(jump) = block_taking_jump(header, header_end) else {
            return Ok(());
        };
        let (name, keyword, label) = match &jump.kind {
            ExprKind::Return { keyword, .. } => ("return", *keyword, None),
            ExprKind::Break { label, keyword, .. } => ("break", *keyword, label.as_ref()),
            _ => unreachable!("`block_taking_jump` should find a jump"),
        };
        let end = label.map_or_else(|| keyword.end(), |label| label.span.end());
        let label = label.map(|label| label.name);
        Err(self.jump_takes_block(name, keyword, header.span.start(), end, label))
    }

    /// Opens a loop (with loop label `label`) in its header or, for a `loop`, in its body.
    pub(super) fn open_loop(&mut self, label: Option<&Ident>, header: bool) {
        self.loops.push(LoopPart {
            label: label.map(|label| label.name),
            header,
            left: false,
        });
    }

    /// Moves the innermost loop, whose header has just been read, to its body.
    fn enter_loop_body(&mut self) {
        self.loops
            .last_mut()
            .expect("the loop's own part should still be open after its header")
            .header = false;
    }

    /// The loop label after `break` or `continue`: a name, when it is an open loop label or
    /// `any` is set.
    fn jump_label(&mut self, any: bool) -> Option<Ident> {
        let TokenKind::Ident(name) = self.peek().kind else {
            return None;
        };
        (any || self.labels.iter().any(|label| label.name == name)).then(|| Ident {
            name,
            span: self.bump().span,
        })
    }

    /// Whether the next token ends a `return`, `break` or `continue`, which then takes no value:
    /// only a token that can start an expression continues one.
    fn jump_ends(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Newline
                | TokenKind::Semicolon
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::FatArrow
                | TokenKind::Else
                | TokenKind::Eof
                // The tokens that end a part of an interpolation: `}`, and a format spec.
                | TokenKind::StrMiddle(_)
                | TokenKind::StrTail(_)
                | TokenKind::FormatSpec(_)
        )
    }

    /// The `else` that starts a line, after `previous`, the statement before it. The `else` can
    /// move up to the `if` it follows when that has none, and a block or an `if` follows it.
    fn else_on_new_line(&self, previous: Option<&Stmt>) -> Diagnostic {
        // A pattern `let` without `else` never comes here: `let_pattern` reports the `else`.
        let value = previous.and_then(|stmt| match &stmt.kind {
            // A `let` with a type takes no `else`: `let_stmt` reports it, unless its value ends in
            // an `if` without `else`, which keeps the old E0006, with no join.
            StmtKind::Let { ty: None, init, .. } => Some(init),
            _ => None,
        });
        // The `else` of a `let` value that ends in an `if` without `else` belongs to that `if`.
        if value.is_some_and(|value| !ends_in_open_if(value)) {
            return self.let_else_on_new_line(self.pos);
        }
        let at = self.peek().span;
        let lacks_else = previous.is_some_and(|stmt| {
            matches!(
                &stmt.kind,
                StmtKind::Expr(Expr {
                    kind: ExprKind::If {
                        else_block: None,
                        ..
                    } | ExprKind::IfLet {
                        else_block: None,
                        ..
                    },
                    ..
                })
            )
        });
        let takes_block = matches!(
            self.tokens[self.pos + 1].kind,
            TokenKind::LBrace | TokenKind::If
        );
        // `lacks_else` means the statement ends with the `}` just before the `else` and any
        // line breaks. The join deletes the gap, so a comment or a dropped `;` in it, which has
        // its own W0007, makes the join unsafe.
        let gap = self.last_code_end()..at.start();
        let join = (lacks_else && takes_block).then(|| Join {
            gap: Span::new(gap.start, gap.end),
            safe: self.source.slice(gap.clone()).trim().is_empty(),
        });
        DiagnosticKind::ElseOnNewLine {
            at,
            of: ElseOf::If,
            join,
        }
        .into()
    }

    /// The `else` at token `else_at`, which starts a line after the value of a `let`. A `{`
    /// follows the `else` of a `let ... else`; the join puts it after the value. A value that
    /// ends in `}` would then read the `else` as its own (E0173), so the join is only a hint.
    fn let_else_on_new_line(&self, else_at: usize) -> Diagnostic {
        let join = self.else_gap(else_at).map(|gap| Join {
            gap,
            safe: self.source.slice(gap.start()..gap.end()).trim().is_empty(),
        });
        DiagnosticKind::ElseOnNewLine {
            at: self.tokens[else_at].span,
            of: ElseOf::Let,
            join,
        }
        .into()
    }

    /// The gap that a join of the `else` at token `else_at` replaces: from the end of the last
    /// token before it that is not a line break, to the `else`. There is none when no `{` follows
    /// the `else`, or when that token is a `}`: the `else` would then read as its own.
    fn else_gap(&self, else_at: usize) -> Option<Span> {
        let last = self.tokens[..else_at]
            .iter()
            .rfind(|t| t.kind != TokenKind::Newline);
        let end = last.map_or(0, |t| t.span.end());
        let ends_in_brace = last.is_some_and(|t| t.kind == TokenKind::RBrace);
        (self.tokens[else_at + 1].kind == TokenKind::LBrace && !ends_in_brace)
            .then(|| Span::new(end, self.tokens[else_at].span.start()))
    }

    /// The gap of the `else` at token `else_at` of a typed `let`, when a line break lies in it.
    /// The fix of the type joins such an `else` to the value, as the fixed source would report
    /// E0006 otherwise.
    fn type_fix_join(&self, else_at: usize) -> Option<Span> {
        self.else_gap(else_at)
            .filter(|gap| self.source.slice(gap.start()..gap.end()).contains('\n'))
    }

    /// `let pattern = value`, after `if` or `while`; `None` when no `let` follows.
    pub(super) fn let_binding(&mut self) -> Result<Option<(Pattern, Expr)>, Diagnostic> {
        if self.eat(&TokenKind::Let).is_none() {
            return Ok(None);
        }
        let base = self.depth;
        let mut reach = base;
        let pattern = self.child(base, &mut reach, |p| p.pattern_in(PatternSite::Let))?;
        self.expect(&TokenKind::Eq)?;
        let value = self.child(base, &mut reach, |p| p.headed(true, Self::expr))?;
        self.depth = reach;
        Ok(Some((pattern, value)))
    }

    /// The error where more follows `stmt` on its line. A statement that ends in C's `switch`
    /// gets its own error: a call `switch(e)` and then `{`, or a name `switch` and then an
    /// expression and `{`. That expression is parsed only here, where the line fails anyway.
    fn statement_end(&mut self, stmt: &Stmt) -> Diagnostic {
        let error = self.end_of_line();
        let (StmtKind::Expr(tail)
        | StmtKind::Let { init: tail, .. }
        | StmtKind::Assign { value: tail, .. }
        | StmtKind::CompoundAssign { value: tail, .. }) = &stmt.kind
        else {
            return error;
        };
        let tail = match &tail.kind {
            ExprKind::Return {
                value: Some(value), ..
            } => value.as_ref(),
            _ => tail,
        };
        let switch = match &tail.kind {
            ExprKind::Name(name) if name.as_str() == "switch" => {
                let recovered = self.recovered.len();
                let expr = self.expr().is_ok();
                self.recovered.truncate(recovered);
                expr.then_some(tail.span)
            }
            ExprKind::Call { callee, .. } if callee.name.as_str() == "switch" => Some(callee.span),
            _ => None,
        };
        match switch {
            Some(at) if self.at(&TokenKind::LBrace) => DiagnosticKind::MatchIdiom {
                form: MatchIdiomForm::Switch,
                at,
            }
            .into(),
            _ => error,
        }
    }

    /// A `let`, or with `pattern_forms` off, the `const` that reports like one: the forms with a
    /// pattern and an `else` are for `let` alone.
    fn let_stmt(&mut self, pattern_forms: bool) -> Result<StmtKind, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        self.bump();
        let keyword = self.eat(&TokenKind::Mut);
        let mutable = keyword.map(|t| t.span);
        let head = if pattern_forms {
            self.let_head()
        } else {
            LetHead::Name
        };
        match (head, keyword) {
            (LetHead::Pattern, Some(keyword)) => {
                return Err(self.expected_at(keyword, "a pattern"));
            }
            (LetHead::Pattern | LetHead::Qualified, None) => {
                return self.let_pattern(base, reach, mutable);
            }
            _ => {}
        }
        let name = self.binding()?;
        let (ty, annotation) = match self.eat(&TokenKind::Colon) {
            Some(colon) => {
                let ty = self.child(base, &mut reach, Self::parse_type)?;
                // Not `ty.span`: a grouped type keeps its inner span, which leaves the `)`.
                let annotation = Span::new(colon.span.start(), self.consumed_end());
                (Some(ty), Some(annotation))
            }
            None => (None, None),
        };
        self.expect(&TokenKind::Eq)?;
        if let Some(error) = self.label_not_on_loop() {
            return Err(error);
        }
        if self.at(&TokenKind::Mut) {
            // A `let mut` already binds a variable, and a block `const` has no `let`.
            return Err(self.mut_not_argument(pattern_forms && keyword.is_none()));
        }
        let init = self.child(base, &mut reach, Self::expr)?;
        self.depth = reach;
        // A typed `let` takes no `else`, which can start the next line.
        if let Some(at) = annotation
            && pattern_forms
            && let Some(else_at) = self.else_after(&init)
        {
            return Err(DiagnosticKind::LetTakesNoType {
                at,
                with_else: true,
                join: self.type_fix_join(else_at),
            }
            .into());
        }
        let else_follows = pattern_forms && ty.is_none() && self.at(&TokenKind::Else);
        // Reported last, and only where the statement ends, so that the fix leaves a `let` that
        // parses: past a stray token, the block reports that token's own error.
        if let Some(keyword) = mutable
            && name.name.as_str() == "_"
            && (else_follows || self.at(&TokenKind::Newline) || self.at(&TokenKind::RBrace))
        {
            return Err(DiagnosticKind::MutOnUnderscore {
                at: name.span,
                remove: Span::new(
                    keyword.start(),
                    self.removal_end(keyword.end(), name.span.start()),
                ),
            }
            .into());
        }
        if else_follows {
            let pattern = if name.name.as_str() == "_" {
                PatternKind::Wild
            } else {
                PatternKind::Name(name.clone())
            };
            let pattern = Pattern {
                kind: pattern,
                span: name.span,
            };
            return self.let_else_block(base, reach, mutable, pattern, init);
        }
        Ok(StmtKind::Let {
            mutable,
            name,
            ty,
            init,
        })
    }

    /// What the tokens after `let` and `mut` read as.
    fn let_head(&self) -> LetHead {
        use TokenKind as T;
        let kind = |n: usize| self.tokens.get(self.pos + n).map(|t| &t.kind);
        match self.peek().kind {
            T::NoneKw
            | T::Minus
            | T::Int(_)
            | T::Char(_)
            | T::Str(_)
            | T::StrHead(_)
            | T::True
            | T::False => LetHead::Pattern,
            T::Dot if matches!(kind(1), Some(T::Ident(_) | T::NoneKw)) => LetHead::Pattern,
            T::Ident(_) => match kind(1) {
                // A `{` after the name is Rust's `Rect { w, h }`, which `single` reports.
                Some(T::LParen | T::LBrace | T::Pipe | T::DotDot | T::DotDotEq) => LetHead::Pattern,
                Some(T::Dot) if matches!(kind(2), Some(T::Ident(_) | T::NoneKw)) => match kind(3) {
                    Some(T::LParen | T::LBrace | T::Pipe) => LetHead::Pattern,
                    Some(T::Eq | T::Colon) => LetHead::Qualified,
                    _ => LetHead::Name,
                },
                _ => LetHead::Name,
            },
            _ => LetHead::Name,
        }
    }

    /// `pattern = value`, then `else` and a block: the rest of a `let` whose pattern is not a
    /// plain name. Without the `else`, the statement keeps `else_block: None`: the checker reports
    /// it by the value's type, which the parser does not know. A qualified variant with no payload
    /// keeps the error of a `let` that reads a name.
    fn let_pattern(
        &mut self,
        base: Height,
        mut reach: Height,
        mutable: Option<Span>,
    ) -> Result<StmtKind, Diagnostic> {
        let first = self.pos;
        let pattern = self.child(base, &mut reach, |p| p.pattern_in(PatternSite::Let))?;
        let qualified = matches!(
            &pattern.kind,
            PatternKind::Variant {
                qualifier: Some(_),
                parens: None,
                ..
            }
        );
        if let Some(colon) = self.eat(&TokenKind::Colon) {
            // With no `else` on this line or the next, it is no `let ... else`, so the `.` is the
            // first mistake, before the type.
            if qualified && self.else_in_statement(first, true).is_none() {
                return Err(self.dot_error(first));
            }
            self.child(base, &mut reach, Self::parse_type)?;
            let at = Span::new(colon.span.start(), self.consumed_end());
            // With an `else` on the line, the fix leaves it as it is. With one on a later line
            // and a value after the type, the fix joins it to the value.
            let same_line = self.else_in_statement(first, false).is_some();
            let join = if same_line || !self.at(&TokenKind::Eq) {
                None
            } else {
                self.else_in_statement(first, true)
                    .and_then(|else_at| self.type_fix_join(else_at))
            };
            return Err(DiagnosticKind::LetTakesNoType {
                at,
                with_else: same_line || join.is_some(),
                join,
            }
            .into());
        }
        self.expect(&TokenKind::Eq)?;
        if let Some(error) = self.label_not_on_loop() {
            return Err(error);
        }
        if self.at(&TokenKind::Mut) {
            return Err(self.mut_not_argument(true));
        }
        let value = match self.child(base, &mut reach, Self::expr) {
            Ok(value) => value,
            // With no `else` in the statement, it is no `let ... else`, so the `.` is the first
            // mistake. With one, the pattern is right and the value's error is the mistake.
            Err(_) if qualified && self.else_in_statement(first, false).is_none() => {
                return Err(self.dot_error(first));
            }
            Err(error) => return Err(error),
        };
        self.depth = reach;
        if self.at(&TokenKind::Else) {
            return self.let_else_block(base, reach, mutable, pattern, value);
        }
        // The pattern and its value, then an `else` on the next line: the `let ... else` that
        // E0006 reports, which comes before the error of a pattern that can fail.
        if let Some(at) = self.else_after(&value) {
            return Err(self.let_else_on_new_line(at));
        }
        if qualified {
            return Err(self.dot_error(first));
        }
        Ok(StmtKind::LetElse {
            mutable,
            pattern,
            value,
            else_block: None,
        })
    }

    /// The token index of an `else` after `value`, the value of a `let`, on its line or on a later
    /// one. A value that ends in an `if` without `else` keeps it: the `else` is that `if`'s.
    fn else_after(&self, value: &Expr) -> Option<usize> {
        self.tokens[self.pos..]
            .iter()
            .position(|t| t.kind != TokenKind::Newline)
            .map(|n| self.pos + n)
            .filter(|&at| self.tokens[at].kind == TokenKind::Else && !ends_in_open_if(value))
    }

    /// The token index of the last `else` of the statement that starts at token `first` that is
    /// not the `else` of an `if` in it: one at the statement's own level, before its line break,
    /// or with `next_line` after it. `None` when there is none. A line break inside `{ }` does
    /// not end the statement. It runs on an error path only.
    fn else_in_statement(&self, first: usize, next_line: bool) -> Option<usize> {
        let (mut depth, mut elses, mut ifs) = (0_usize, 0_usize, 0_usize);
        let mut last = None;
        for (at, token) in self.tokens[first..].iter().enumerate() {
            // A closing bracket at the statement's own level ends the statement.
            let Some(next) = nested(&token.kind, depth) else {
                break;
            };
            depth = next;
            match token.kind {
                TokenKind::Newline if depth == 0 => {
                    let after = self.tokens[first + at..]
                        .iter()
                        .position(|t| t.kind != TokenKind::Newline)
                        .map(|n| first + at + n)
                        .filter(|&n| next_line && self.tokens[n].kind == TokenKind::Else);
                    if after.is_some() {
                        elses += 1;
                        last = after;
                    }
                    break;
                }
                TokenKind::Else if depth == 0 => {
                    elses += 1;
                    last = Some(first + at);
                }
                TokenKind::If if depth == 0 => ifs += 1,
                _ => {}
            }
        }
        last.filter(|_| elses > ifs)
    }

    /// "expected `=`, found `.`", as a `let` that reads a name reports `Enum.Variant`. The
    /// pattern starts at token `first`.
    fn dot_error(&self, first: usize) -> Diagnostic {
        self.expected_at(&self.tokens[first + 1], &TokenKind::Eq.describe())
    }

    /// The `else` and the block of a `let ... else`, after its `value`. A value that ends in `}`
    /// is an error: the `else` would read as the value's own.
    fn let_else_block(
        &mut self,
        base: Height,
        mut reach: Height,
        mutable: Option<Span>,
        pattern: Pattern,
        value: Expr,
    ) -> Result<StmtKind, Diagnostic> {
        if self.tokens[self.pos - 1].kind == TokenKind::RBrace {
            return Err(DiagnosticKind::LetElseValueEndsInBrace { at: value.span }.into());
        }
        self.bump();
        let else_block = self.child(base, &mut reach, Self::block)?;
        self.depth = reach;
        Ok(StmtKind::LetElse {
            mutable,
            pattern,
            value,
            else_block: Some(else_block),
        })
    }

    /// The error of a `const` statement. It is reported only once the statement parses as a `let`
    /// and ends the line, so that its fix leaves a `let` that parses; before that, the first
    /// error in it is reported.
    fn local_const(&mut self) -> Diagnostic {
        let at = self.peek().span;
        if let Err(error) = self.let_stmt(false) {
            return error;
        }
        if !self.at(&TokenKind::Newline) && !self.at(&TokenKind::RBrace) {
            return self.end_of_line();
        }
        DiagnosticKind::ConstInFunction { at }.into()
    }

    /// An expression statement, or an assignment when an assignment operator follows.
    pub(super) fn expr_or_assign(&mut self) -> Result<StmtKind, Diagnostic> {
        if self.at(&TokenKind::Underscore) && !self.closure_follows() {
            return Err(self.underscore_statement());
        }
        let base = self.depth;
        let mut reach = base;
        let target = self.child(base, &mut reach, Self::expr)?;
        let op = match self.peek().kind {
            TokenKind::Eq => None,
            TokenKind::PlusEq => Some(BinaryOp::Add),
            TokenKind::MinusEq => Some(BinaryOp::Sub),
            TokenKind::StarEq => Some(BinaryOp::Mul),
            TokenKind::SlashEq => Some(BinaryOp::Div),
            TokenKind::PercentEq => Some(BinaryOp::Rem),
            TokenKind::AmpEq => Some(BinaryOp::BitAnd),
            TokenKind::PipeEq => Some(BinaryOp::BitOr),
            TokenKind::CaretEq => Some(BinaryOp::BitXor),
            TokenKind::ShlEq => Some(BinaryOp::Shl),
            TokenKind::ShrEq => Some(BinaryOp::Shr),
            _ => return Ok(StmtKind::Expr(target)),
        };
        // In the body of a struct, an enum or an `extend`, the checker reports `self = e`.
        let checked_self = self.checked_self && matches!(target.kind, ExprKind::SelfValue);
        if matches!(target.kind, ExprKind::SelfValue) && !checked_self {
            return Err(DiagnosticKind::AssignToSelf {
                at: target.span,
                take: None,
            }
            .into());
        }
        if !checked_self && !is_place(&target) && !is_range_target(&target) {
            return Err(DiagnosticKind::AssignToExpression {
                at: target.span,
                range: None,
            }
            .into());
        }
        let op_span = self.bump().span;
        if let Some(error) = self.label_not_on_loop() {
            return Err(error);
        }
        let value = self.child(base, &mut reach, Self::expr)?;
        self.depth = reach;
        Ok(match op {
            None => StmtKind::Assign { target, value },
            Some(op) => StmtKind::CompoundAssign {
                op,
                op_span,
                target,
                value,
            },
        })
    }

    /// The error of a statement that starts with `_`. A plain `_ = e` whose value parses and ends
    /// the line gets the fix `let _ = e`; a value that fails to parse reports its own error.
    fn underscore_statement(&mut self) -> Diagnostic {
        let at = self.bump().span;
        let mut bind = false;
        if self.eat(&TokenKind::Eq).is_some() {
            if let Err(error) = self.expr() {
                return error;
            }
            bind = matches!(self.peek().kind, TokenKind::Newline | TokenKind::RBrace);
        }
        DiagnosticKind::UnderscoreValue { at, bind }.into()
    }
}
