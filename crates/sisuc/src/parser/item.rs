//! Program, item, declaration body, and function signature parsing for `Parser`.

use std::mem;
use std::ops::Range;

use rustc_hash::FxHashMap;

#[cfg(test)]
use super::ITEM_END_STEPS;
use super::{Height, Parsed, Parser, PatternSite, earlier, holds, rising};
use crate::ast::{
    AliasDecl, AssocChoice, AssocType, Broken, BrokenKind, Const, Enum, Extend, FieldDecl,
    Function, Ident, Interface, Item, Member, MutSelf, Param, ParamMode, PayloadField, Program,
    Requirement, Struct, TypeExpr, TypeParam, Variant,
};
use crate::diagnostic::{
    self, BuiltIn, Diagnostic, DiagnosticKind, ForeignSyntaxForm, InterfaceBodyForm, LetField,
    MatchIdiomForm,
};
use crate::lexer::TokenKind;
use crate::source::Span;
use crate::symbol::Symbol;

/// One line of an enum body.
enum EnumMember {
    Variant(Variant),
    Method(Function),
    Assoc(AssocChoice),
}

/// One line of a class body.
enum ClassLine {
    Member(Member),
    Assoc(AssocChoice),
}

/// One line of an interface body.
enum InterfaceLine {
    Requirement(Requirement),
    Assoc(AssocType),
}

/// One line of an `extend` block.
enum ExtendLine {
    Method(Function),
    Assoc(AssocChoice),
}

/// A function's signature as written: everything before its body.
struct Signature {
    /// The `fn` token.
    fn_span: Span,
    name: Ident,
    type_params: Vec<TypeParam>,
    angles: Span,
    self_param: Option<Span>,
    mut_self: Option<MutSelf>,
    params: Vec<Param>,
    ret: Option<TypeExpr>,
}

/// What owns a method in the parser.
#[derive(Clone, Copy)]
enum Owner {
    Enum,
    Interface,
    Struct,
}

/// What a function's first parameter may be: where the function stands.
#[derive(Clone, Copy)]
enum Receiver {
    /// A function outside a class, an enum, an interface and an `extend` block: no `self`.
    Free,
    /// A method of a class, a struct, an enum or an interface. `mut self` is an error at once in
    /// a class.
    Of(Owner),
    /// A method of an `extend` block. The target may be a class, a struct or an enum, which the
    /// parser cannot tell, so it records `mut self` for the checker to report.
    Extension,
}

impl Parser<'_> {
    /// The program, which keeps the lexer's `breaks`.
    #[expect(
        clippy::too_many_lines,
        reason = "top-level item loop handles attributes, recovery, and covered spans together"
    )]
    pub(super) fn program(&mut self) -> Parsed {
        let mut items = Vec::new();
        let mut broken = Vec::new();
        let mut diagnostics = Vec::new();
        let mut checkable = true;
        let mut has_broken_test_attr = false;
        // Where the items lie; each reports the lexer diagnostics inside it itself.
        let mut covered = Vec::new();
        self.skip_newlines();
        while !self.at(&TokenKind::Eof) {
            self.depth = Height::default();
            let tokens = self.tokens;
            let previous = tokens[..self.pos].last();
            let first_at = self.at(&TokenKind::At).then(|| self.peek().span.start());
            self.broken_test_attr = false;
            self.attrs = self.attributes(false);
            if self.at(&TokenKind::Eof) {
                for attr in self.attrs.drain(..) {
                    diagnostics.push(
                        DiagnosticKind::AttributeMisplaced {
                            at: attr.span,
                            trailing: true,
                        }
                        .into(),
                    );
                }
                break;
            }
            let start = self.pos;
            if self.broken_test_attr && self.tokens[start].kind == TokenKind::Fn {
                has_broken_test_attr = true;
            }
            let header = self.header(start);
            // An `extend` block has no name of its own: its target may be no name at all, and
            // the block is intact.
            let extends = self.tokens[start].kind == TokenKind::Extend;
            // An item without a name would be lost, so the checker does not run; it runs on to
            // the next item, so that a foreign function and its body make one error.
            let end = if header.is_some() || extends {
                self.item_end(start)
            } else {
                self.next_line_item(start)
            };
            debug_assert!(
                end > start,
                "an item should hold a token, or the loop would not end"
            );
            // A broken unnamed item starts where its line does, so text skipped before its first
            // token is its own.
            let line = previous.map_or(0, |t| t.span.end());
            let mut bytes = self.bytes(start, end);
            if let Some(at) = first_at {
                bytes.start = at;
            }
            let recovered = self.recovered.len();
            self.attr_start = first_at;
            let parsed = self.item(end);
            self.attr_start = None;
            match parsed {
                Ok((item, errors)) => {
                    debug_assert!(
                        self.attrs.is_empty(),
                        "the item should have taken its attributes"
                    );
                    debug_assert!(
                        header.is_some() || extends,
                        "an unnamed item should hold an error"
                    );
                    items.push(item);
                    diagnostics.extend(errors);
                }
                Err(error) => {
                    if let Some(header) = header {
                        diagnostics.push(error);
                        broken.push(header);
                    } else {
                        bytes.start = line;
                        let fatal = self
                            .lexer_in(line..error.span().start())
                            .next()
                            .cloned()
                            .unwrap_or(error);
                        let fatal = self.resolve_broken(recovered, fatal);
                        diagnostics.push(fatal);
                        checkable = false;
                    }
                }
            }
            covered.push(bytes);
            self.skip_newlines();
        }
        diagnostics.append(&mut self.attribute_errors);
        diagnostics.append(&mut self.recovered);
        diagnostics.append(&mut self.warnings);
        // A broken unnamed item starts where its line does, inside the item before, so items may
        // overlap.
        debug_assert!(rising(&covered), "the covered spans should rise");
        diagnostics.extend(
            self.lexer
                .iter()
                .filter(|d| !holds(&covered, d.span().start()))
                .cloned(),
        );
        diagnostics.sort_by_key(|d| d.span().start());
        Parsed {
            program: Program {
                items,
                broken,
                comments: self.comments.to_vec(),
                quotes: self
                    .tokens
                    .iter()
                    .filter(|t| {
                        matches!(t.kind, TokenKind::Str(_) | TokenKind::StrHead(_)) && {
                            let text = self.source.text(t.span);
                            text.starts_with('"') && !text.starts_with("\"\"\"")
                        }
                    })
                    .map(|t| t.span.start())
                    .collect(),
                breaks: self.breaks.to_vec(),
                // The lexer ends a line with an empty `Newline`; a `;` gives a `Newline` with text.
                // Include internal `\n` offsets of multiline string tokens in source order.
                newlines: {
                    let mut newlines = Vec::new();
                    for t in self.tokens {
                        if t.is_line_break() {
                            newlines.push(t.span.start());
                        } else if matches!(
                            t.kind,
                            TokenKind::Str(_)
                                | TokenKind::StrHead(_)
                                | TokenKind::StrMiddle(_)
                                | TokenKind::StrTail(_)
                        ) {
                            let text = self.source.text(t.span);
                            for (rel, _) in text.match_indices('\n') {
                                newlines.push(t.span.start() + rel);
                            }
                        }
                    }
                    newlines
                },
                parens: mem::take(&mut self.parens),
            },
            diagnostics,
            checkable,
            has_broken_test_attr,
        }
    }

    /// The item that starts here and runs to `end`, and the errors of its methods that it
    /// survives, or its error.
    fn item(&mut self, end: usize) -> Result<(Item, Vec<Diagnostic>), Diagnostic> {
        match self.peek().kind {
            TokenKind::Fn => self.checked(end, |p| {
                Ok((Item::Function(p.function(Receiver::Free)?), Vec::new()))
            }),
            TokenKind::Struct => self.with_methods(end, |p, errors, methods| {
                p.struct_body(errors, methods).map(Item::Struct)
            }),
            TokenKind::Enum => self.with_methods(end, |p, errors, methods| {
                p.enum_body(errors, methods).map(Item::Enum)
            }),
            TokenKind::Interface => self.with_methods(end, |p, errors, methods| {
                p.interface_body(errors, methods).map(Item::Interface)
            }),
            TokenKind::Extend => self.with_methods(end, |p, errors, methods| {
                p.extend_body(errors, methods).map(Item::Extend)
            }),
            TokenKind::Const => {
                self.checked(end, |p| Ok((Item::Const(p.constant(end)?), Vec::new())))
            }
            TokenKind::Type => self.checked(end, |p| Ok((Item::Alias(p.alias(end)?), Vec::new()))),
            _ => self.checked(end, |p| {
                if let TokenKind::Ident(name) = p.peek().kind
                    && let Some(form) = match name.as_str() {
                        "func" => Some(ForeignSyntaxForm::Func),
                        "def" => Some(ForeignSyntaxForm::Def),
                        "impl" => Some(ForeignSyntaxForm::Impl),
                        "trait" => Some(ForeignSyntaxForm::Trait),
                        "async" => Some(ForeignSyntaxForm::Async),
                        _ => None,
                    }
                {
                    return Err(DiagnosticKind::ForeignSyntax {
                        form,
                        at: p.peek().span,
                    }
                    .into());
                }
                Err(p.expected(
                    "`fn`, `class`, `struct`, `enum`, `interface`, `extend`, `const` or `type`",
                ))
            }),
        }
    }

    /// The name and kind of the item that starts at `start`, when its header is intact: `fn`,
    /// `class`, `enum`, `interface` or `const`, then a name, with no lexer diagnostic before the
    /// token after the name. `fn to$tal` lexes as `fn to tal`, so its name is not `to`. An
    /// `extend` block is named by its target: the name after `extend` and its `<...>`, if any.
    pub(super) fn header(&self, start: usize) -> Option<Broken> {
        let kind = match self.tokens[start].kind {
            TokenKind::Fn => BrokenKind::Function,
            TokenKind::Struct => BrokenKind::Struct,
            TokenKind::Enum => BrokenKind::Enum,
            TokenKind::Const => BrokenKind::Constant,
            TokenKind::Type => BrokenKind::Alias,
            TokenKind::Interface => BrokenKind::Interface,
            TokenKind::Extend => BrokenKind::Extend,
            _ => return None,
        };
        let at = if kind == BrokenKind::Extend {
            self.extend_target(start)?
        } else {
            start + 1
        };
        // Neither a keyword nor a name is `Eof`, so the two tokens after the keyword exist.
        let TokenKind::Ident(name) = &self.tokens[at].kind else {
            return None;
        };
        let header = self.tokens[start].span.start()..self.tokens[at + 1].span.start();
        if self.lexer_in(header).next().is_some() {
            return None;
        }
        let has_test = kind == BrokenKind::Function
            && self
                .attrs
                .iter()
                .any(|attr| attr.path.len() == 1 && attr.path[0].name.as_str() == "test");
        Some(Broken {
            name: Ident {
                name: *name,
                span: self.tokens[at].span,
            },
            kind,
            has_test,
        })
    }

    /// Where the target of the `extend` at `start` starts: after its type-parameter list, which
    /// runs to the `>` that matches the `<`. `None` when that `>` is not on the line, or the next
    /// item starts first: the scan never reads past `item_end`, so each item costs its own tokens.
    fn extend_target(&self, start: usize) -> Option<usize> {
        let mut at = start + 1;
        if self.tokens[at].kind != TokenKind::Lt {
            return Some(at);
        }
        let mut open = 0usize;
        loop {
            match self.tokens[at].kind {
                TokenKind::Lt => open += 1,
                TokenKind::Gt => {
                    open = open.saturating_sub(1);
                    if open == 0 {
                        return Some(at + 1);
                    }
                }
                TokenKind::Shr | TokenKind::ShrEq => {
                    open = open.saturating_sub(2);
                    if open == 0 {
                        return Some(at + 1);
                    }
                }
                TokenKind::Eof | TokenKind::LBrace | TokenKind::Newline => return None,
                _ if self.starts_item_line(at) => return None,
                _ => {}
            }
            at += 1;
        }
    }

    /// The end, exclusive, of the item or member that starts at `start`: past the `}` that
    /// brings the depth back to where it started, or at a line break at that depth, which comes
    /// before any `{`. A closer below that depth (a class's `}`) or `Eof` ends it first.
    /// So does `@` or an item keyword starting a line at that depth, even after a token that
    /// cannot end a line. A constant or type alias is one line, as a statement is, so a `}` in its
    /// value does not end it.
    fn item_end(&self, start: usize) -> usize {
        let line = matches!(self.tokens[start].kind, TokenKind::Const | TokenKind::Type);
        let mut depth = 0usize;
        for (i, token) in self.tokens.iter().enumerate().skip(start) {
            #[cfg(test)]
            ITEM_END_STEPS.set(ITEM_END_STEPS.get() + 1);
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    if depth == 0 {
                        return i;
                    }
                    depth -= 1;
                    if depth == 0 && token.kind == TokenKind::RBrace && !line {
                        return i + 1;
                    }
                }
                TokenKind::Newline if depth == 0 => return i,
                _ if depth == 0 && i > start && self.starts_item_line(i) => return i,
                TokenKind::Eof => return i,
                _ => {}
            }
        }
        unreachable!("the tokens should end with `Eof`")
    }

    /// Whether token `i` is `@`, `fn`, `class`, `struct`, `const`, `type`, `enum`, `interface` or
    /// `extend` and the first token on its line. These tokens only start an item, a member or an
    /// attribute list. So one at the start of a line starts the next one. This is true also when
    /// a token that cannot end a line, such as `+`, leaves no `Newline` before it.
    fn starts_item_line(&self, i: usize) -> bool {
        let (before, after) = (self.tokens[i - 1].span.end(), self.tokens[i].span.start());
        matches!(
            self.tokens[i].kind,
            TokenKind::At
                | TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Const
                | TokenKind::Type
                | TokenKind::Enum
                | TokenKind::Interface
                | TokenKind::Extend
        ) && self.has_break(before, after)
    }

    /// The end, exclusive, of the unnamed item that starts at `start`. It stops at `Eof` or the
    /// next line that starts with `@` or an item keyword outside brackets.
    fn next_line_item(&self, start: usize) -> usize {
        let mut depth = 0usize;
        for (i, token) in self.tokens.iter().enumerate().skip(start) {
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => depth -= 1,
                _ if i > start && depth == 0 && self.starts_item_line(i) => return i,
                TokenKind::Eof => return i,
                _ => {}
            }
        }
        unreachable!("the tokens should end with `Eof`")
    }

    /// The bytes of the item from `start` to `end`, exclusive. An item that ends past its own `}`,
    /// or past the line break before the next item, ends there. Any other item, and each `const`
    /// or `type` item, runs to the token that ends it (a line break, a closer or `Eof`). Text
    /// skipped before that token stays in the item.
    pub(super) fn bytes(&self, start: usize, end: usize) -> Range<usize> {
        let line = matches!(self.tokens[start].kind, TokenKind::Const | TokenKind::Type);
        let last = &self.tokens[end - 1];
        let stop = match (&last.kind, &self.tokens[end].kind) {
            (TokenKind::RBrace, _) if !line => last.span.end(),
            // `Eof` sits just after the last code, before any skipped text.
            (_, TokenKind::Eof) => usize::MAX,
            _ => self.tokens[end].span.start(),
        };
        self.tokens[start].span.start()..stop
    }

    /// The lexer diagnostics that start in `bytes`, in order.
    pub(super) fn lexer_in(&self, bytes: Range<usize>) -> impl Iterator<Item = &Diagnostic> {
        let at = |end: usize| self.lexer.partition_point(|d| d.span().start() < end);
        let start = at(bytes.start);
        self.lexer[start..at(bytes.end).max(start)].iter()
    }

    /// Keeps recovered diagnostics in `self.recovered[recovered..]` strictly before `fatal` and
    /// returns `fatal`.
    fn resolve_broken(&mut self, recovered: usize, fatal: Diagnostic) -> Diagnostic {
        let limit = fatal.span().start();
        let tail = self.recovered.split_off(recovered);
        self.recovered
            .extend(tail.into_iter().filter(|d| d.span().start() < limit));
        fatal
    }

    /// Parses with `parse` the item or member that starts here and runs to `end`. Its error is
    /// the earlier of its first lexer diagnostic and its parse error, which a skip may have
    /// caused. Keeps recovered diagnostics strictly before that error. After an error, the parser
    /// resumes at `end`.
    fn checked<T>(
        &mut self,
        end: usize,
        parse: impl FnOnce(&mut Self) -> Result<T, Diagnostic>,
    ) -> Result<T, Diagnostic> {
        let mut bytes = self.bytes(self.pos, end);
        if let Some(at) = self.attr_start.take() {
            bytes.start = at;
        }
        let recovered = self.recovered.len();
        let outer_end = self.checked_end.replace(end);
        let parsed = parse(self);
        self.checked_end = outer_end;
        let lexed_end = if parsed.is_ok() && self.pos < end {
            self.tokens[self.pos].span.start().min(bytes.end)
        } else {
            bytes.end
        };
        let lexed = self.lexer_in(bytes.start..lexed_end).next().cloned();
        if let (Ok(_), None) = (&parsed, &lexed) {
            return parsed;
        }
        let fatal = lexed
            .into_iter()
            .chain(parsed.err())
            .reduce(earlier)
            .expect("a broken item should hold an error");
        let error = self.resolve_broken(recovered, fatal);
        self.pos = end;
        Err(error)
    }

    /// The class or enum that `body` parses, from here to `end`, and the error of each broken
    /// method. A method whose error follows its name is broken alone and leaves the item; any
    /// other error breaks the whole item, whose one error is then the earliest in it. Keeps
    /// recovered diagnostics strictly before that error.
    fn with_methods(
        &mut self,
        end: usize,
        body: impl FnOnce(
            &mut Self,
            &mut Vec<Diagnostic>,
            &mut Vec<Range<usize>>,
        ) -> Result<Item, Diagnostic>,
    ) -> Result<(Item, Vec<Diagnostic>), Diagnostic> {
        let mut bytes = self.bytes(self.pos, end);
        if let Some(at) = self.attr_start.take() {
            bytes.start = at;
        }
        let recovered = self.recovered.len();
        let mut errors = Vec::new();
        let mut methods = Vec::new();
        let outer_end = self.checked_end.replace(end);
        let parsed = body(self, &mut errors, &mut methods);
        self.checked_end = outer_end;
        debug_assert!(rising(&methods), "the method spans should rise");
        let outside = self
            .lexer_in(bytes)
            .find(|d| !holds(&methods, d.span().start()))
            .cloned();
        match (parsed, outside) {
            (Ok(item), None) => Ok((item, errors)),
            (parsed, outside) => {
                self.pos = end;
                let fatal = errors
                    .into_iter()
                    .chain(outside)
                    .chain(parsed.err())
                    .reduce(earlier)
                    .expect("a broken item should hold an error");
                let error = self.resolve_broken(recovered, fatal);
                Err(error)
            }
        }
    }

    /// The lines of a block through its last, up to its `}`, which stays: `line` parses the one
    /// that starts here and runs to the given end, and pushes what it holds. A method whose error
    /// follows its name is broken alone: its error goes to `errors`, its bytes to `methods`, and
    /// its name to the result. Any other error breaks the whole item.
    fn member_lines(
        &mut self,
        errors: &mut Vec<Diagnostic>,
        methods: &mut Vec<Range<usize>>,
        mut line: impl FnMut(&mut Self, usize) -> Result<(), Diagnostic>,
    ) -> Result<Vec<Ident>, Diagnostic> {
        let mut broken_methods = Vec::new();
        let mut end = 0usize;
        self.skip_newlines();
        while !self.at(&TokenKind::RBrace) {
            self.depth = Height::default();
            let first_at = self.at(&TokenKind::At).then(|| self.peek().span.start());
            self.attrs = self.attributes(true);
            if self.at(&TokenKind::RBrace) {
                for attr in self.attrs.drain(..) {
                    errors.push(
                        DiagnosticKind::AttributeMisplaced {
                            at: attr.span,
                            trailing: true,
                        }
                        .into(),
                    );
                }
                break;
            }
            let start = self.pos;
            if self.pos >= end || self.at(&TokenKind::Fn) {
                end = self.item_end(start);
            }
            self.attr_start = first_at;
            let result = line(self, end);
            self.attr_start = None;
            match result {
                Ok(()) => {
                    debug_assert!(
                        self.attrs.is_empty(),
                        "the member should have taken its attributes"
                    );
                }
                Err(error) => {
                    let Some(Broken {
                        name,
                        kind: BrokenKind::Function,
                        ..
                    }) = self.header(start)
                    else {
                        return Err(error);
                    };
                    let mut bytes = self.bytes(start, end);
                    if let Some(at) = first_at {
                        bytes.start = at;
                    }
                    methods.push(bytes);
                    broken_methods.push(name);
                    errors.push(error);
                }
            }
            self.skip_newlines();
        }
        Ok(broken_methods)
    }

    /// The struct itself, adding each broken method's error to `errors` and its bytes to
    /// `methods`. A `mut` field is E0175 (`member`).
    fn struct_body(
        &mut self,
        errors: &mut Vec<Diagnostic>,
        methods: &mut Vec<Range<usize>>,
    ) -> Result<Struct, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let keyword = self.expect(&TokenKind::Struct)?.span;
        let name = self.name("a struct name")?;
        let type_params = self.type_params()?;
        let conforms = self.interface_list()?;
        self.expect(&TokenKind::LBrace)?;
        let mut members = Vec::new();
        let mut assoc = Vec::new();
        // Only a type that lists an interface may choose an associated type.
        let chooses = !conforms.is_empty();
        let outer = mem::replace(&mut self.checked_self, true);
        let broken_methods = self.member_lines(errors, methods, |p, end| {
            match p.checked(end, |p| p.class_line(chooses, Owner::Struct))? {
                ClassLine::Member(member) => members.push(member),
                ClassLine::Assoc(choice) => assoc.push(choice),
            }
            Ok(())
        });
        self.checked_self = outer;
        let broken_methods = broken_methods?;
        self.bump();
        Ok(Struct {
            attrs,
            keyword,
            name,
            type_params,
            conforms,
            assoc,
            members,
            broken_methods,
        })
    }

    /// A member of a class or a struct, whose methods `owner` owns, and the end of its line. When
    /// `chooses`, it can also be the choice of an associated type.
    fn class_line(&mut self, chooses: bool, owner: Owner) -> Result<ClassLine, Diagnostic> {
        if chooses && self.at(&TokenKind::Type) {
            let choice = self.assoc_choice()?;
            self.line_end()?;
            return Ok(ClassLine::Assoc(choice));
        }
        self.member_line(owner).map(ClassLine::Member)
    }

    /// `type Item = i64`, in a class, an enum or an `extend` block.
    fn assoc_choice(&mut self) -> Result<AssocChoice, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        self.bump();
        let name = self.name("an associated type name")?;
        self.expect(&TokenKind::Eq)?;
        self.depth = Height::default();
        Ok(AssocChoice {
            attrs,
            name,
            ty: self.parse_type()?,
        })
    }

    /// `type Item` or `type Item: Same & Named`, in an interface.
    fn assoc_type(&mut self) -> Result<AssocType, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        self.bump();
        let name = self.name("an associated type name")?;
        Ok(AssocType {
            attrs,
            name,
            bounds: self.bounds()?,
        })
    }

    /// The end of a member's line: a line break, a `;` that stands in for one, or the closing `}`.
    fn line_end(&self) -> Result<(), Diagnostic> {
        if !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Newline) {
            return Err(self.end_of_line());
        }
        Ok(())
    }

    /// A member whose methods `owner` owns, and the end of its line.
    fn member_line(&mut self, owner: Owner) -> Result<Member, Diagnostic> {
        let member = self.member(owner)?;
        if matches!(member, Member::Field(_)) && self.at(&TokenKind::Comma) {
            self.recover_comma(diagnostic::Member::Field);
            return Ok(member);
        }
        self.line_end()?;
        Ok(member)
    }

    /// Records `E0015` for the comma at the next token and consumes it with any trailing `;`.
    pub(super) fn recover_comma(&mut self, member: diagnostic::Member) {
        self.recovered.push(self.member_comma(member));
        self.bump();
        self.eat(&TokenKind::Semicolon);
    }

    /// The error for the comma at the next token, which ends a `member`. Its fix deletes a comma
    /// before a line break, `}` or `;`, since a `;` there would be redundant (W0007). It replaces
    /// any other comma with `;` and keeps the spaces after it. The edit covers the comma alone, so
    /// text the lexer skipped after it stays.
    fn member_comma(&self, member: diagnostic::Member) -> Diagnostic {
        let comma = self.peek().span;
        // A comma is not `Eof`, so the token after it exists.
        let next = &self.tokens[self.pos + 1];
        let separated = matches!(
            next.kind,
            TokenKind::RBrace | TokenKind::Eof | TokenKind::Semicolon
        ) || self
            .source
            .slice(comma.end()..next.span.start())
            .contains('\n');
        let replacement = if separated { "" } else { ";" }.to_string();
        DiagnosticKind::FieldComma {
            at: comma,
            member,
            replacement,
        }
        .into()
    }

    fn member(&mut self, owner: Owner) -> Result<Member, Diagnostic> {
        match self.peek().kind {
            TokenKind::Ident(_) | TokenKind::Underscore | TokenKind::Mut => {
                let attrs = mem::take(&mut self.attrs);
                let word = self.eat(&TokenKind::Mut).map(|token| token.span);
                let name = self.name("a field name")?;
                // A struct field with `mut` parses with `mutable` false, so the checker sees a
                // valid struct, and the parser goes on after the error.
                let mutable = match (word, owner) {
                    (Some(keyword), Owner::Struct) => {
                        let remove = Span::new(
                            keyword.start(),
                            self.removal_end(keyword.end(), name.span.start()),
                        );
                        self.recovered
                            .push(DiagnosticKind::StructFieldMut { keyword, remove }.into());
                        false
                    }
                    (word, _) => word.is_some(),
                };
                self.expect(&TokenKind::Colon)?;
                Ok(Member::Field(FieldDecl {
                    attrs,
                    mutable,
                    name,
                    ty: self.parse_type()?,
                }))
            }
            TokenKind::Let => Err(DiagnosticKind::FieldLet {
                at: self.peek().span,
                rest: self.field_after_let(),
            }
            .into()),
            TokenKind::Var => Err(DiagnosticKind::Var {
                at: self.peek().span,
                field: true,
            }
            .into()),
            TokenKind::Fn => Ok(Member::Method(self.method(Receiver::Of(owner))?)),
            _ => Err(self.expected("a field or `fn`")),
        }
    }

    /// A method of `receiver`, which must take `self`.
    fn method(&mut self, receiver: Receiver) -> Result<Function, Diagnostic> {
        let method = self.function(receiver)?;
        if method.self_param.is_none() {
            return Err(DiagnosticKind::MethodNeedsSelf {
                at: method.name.span,
            }
            .into());
        }
        Ok(method)
    }

    /// An enum: its variants, one to a line, then its methods; and the errors of the methods it
    /// breaks, as `class_body` does. A variant after a method breaks the enum.
    fn enum_body(
        &mut self,
        errors: &mut Vec<Diagnostic>,
        methods: &mut Vec<Range<usize>>,
    ) -> Result<Enum, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        self.expect(&TokenKind::Enum)?;
        // `class` is not `Eof`, so the token after it exists.
        if self.at(&TokenKind::Reserved("class"))
            && !self.starts_item_line(self.pos)
            && let next = &self.tokens[self.pos + 1]
            && let TokenKind::Ident(_) = next.kind
        {
            let class = self.peek().span;
            return Err(DiagnosticKind::MatchIdiom {
                form: MatchIdiomForm::EnumClass {
                    name: self.source.text(next.span).to_string(),
                    remove: Span::new(
                        class.start(),
                        self.removal_end(class.end(), next.span.start()),
                    ),
                },
                at: class,
            }
            .into());
        }
        let name = self.name("an enum name")?;
        let type_params = self.type_params()?;
        let conforms = self.interface_list()?;
        let owner = Owner::Enum;
        self.expect(&TokenKind::LBrace)?;
        let mut variants = Vec::new();
        let mut assoc = Vec::new();
        let mut fns = Vec::new();
        // The `fn` of the first method, broken or not.
        let mut first_method = None;
        // Only an enum that lists an interface may choose an associated type.
        let chooses = !conforms.is_empty();
        let outer = mem::replace(&mut self.checked_self, true);
        let broken_methods = self.member_lines(errors, methods, |p, end| {
            if first_method.is_none() && p.at(&TokenKind::Fn) {
                first_method = Some(p.peek().span);
            }
            match p.checked(end, |p| p.enum_line(owner, first_method, chooses))? {
                EnumMember::Variant(variant) => variants.push(variant),
                EnumMember::Method(method) => fns.push(method),
                EnumMember::Assoc(choice) => assoc.push(choice),
            }
            Ok(())
        });
        self.checked_self = outer;
        let broken_methods = broken_methods?;
        self.bump();
        Ok(Enum {
            attrs,
            name,
            type_params,
            conforms,
            assoc,
            variants,
            methods: fns,
            broken_methods,
        })
    }

    /// A variant or a method of `owner` or, when `chooses`, the choice of an associated type, and
    /// the end of its line. `first_method` is the `fn` of the first method before this line.
    fn enum_line(
        &mut self,
        owner: Owner,
        first_method: Option<Span>,
        chooses: bool,
    ) -> Result<EnumMember, Diagnostic> {
        let member = if self.at(&TokenKind::Fn) {
            EnumMember::Method(self.method(Receiver::Of(owner))?)
        } else if chooses && self.at(&TokenKind::Type) {
            EnumMember::Assoc(self.assoc_choice()?)
        } else {
            let start = self.peek().span;
            let variant = self.variant()?;
            if let Some(first_method) = first_method {
                return Err(DiagnosticKind::VariantAfterMethod {
                    at: start.to(self.last_span()),
                    first_method,
                }
                .into());
            }
            if self.at(&TokenKind::Comma) {
                self.recover_comma(diagnostic::Member::Variant);
                return Ok(EnumMember::Variant(variant));
            }
            EnumMember::Variant(variant)
        };
        self.line_end()?;
        Ok(member)
    }

    /// `Name`, or `Name(payload)`. Only the prelude names a variant `None`.
    fn variant(&mut self) -> Result<Variant, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let name = if self.prelude && self.at(&TokenKind::NoneKw) {
            Ident {
                name: Symbol::NONE,
                span: self.bump().span,
            }
        } else if self.at(&TokenKind::NoneKw) {
            return Err(DiagnosticKind::BuiltInName {
                name: "None".to_string(),
                at: self.peek().span,
                kind: BuiltIn::Keyword,
            }
            .into());
        } else {
            self.ident("a variant or `fn`")?
        };
        let payload = match self.eat(&TokenKind::LParen) {
            Some(_) => Some(self.payload()?),
            None => None,
        };
        Ok(Variant {
            attrs,
            name,
            payload,
        })
    }

    /// The fields of a payload and its `)`; a trailing comma is allowed.
    fn payload(&mut self) -> Result<Vec<PayloadField>, Diagnostic> {
        let mut fields = Vec::new();
        loop {
            self.depth = Height::default();
            // An `Ident` is not `Eof`, so the token after it exists.
            let labeled = matches!(self.peek().kind, TokenKind::Ident(_))
                && self.tokens[self.pos + 1].kind == TokenKind::Colon;
            let label = if labeled {
                let label = self.ident("a label")?;
                self.bump();
                Some(label)
            } else {
                None
            };
            fields.push(PayloadField {
                label,
                ty: self.parse_type()?,
            });
            if self.eat(&TokenKind::Comma).is_none() || self.at(&TokenKind::RParen) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(fields)
    }

    /// What follows the `let` at the next token: a field that ends the line, or anything else,
    /// shown as `name: Type` or, when no field follows, that placeholder.
    fn field_after_let(&self) -> LetField {
        let mut rest = Parser {
            source: self.source,
            tokens: self.tokens,
            pos: self.pos + 1,
            depth: self.depth,
            lexer: self.lexer,
            comments: self.comments,
            breaks: self.breaks,
            attrs: Vec::new(),
            attribute_errors: Vec::new(),
            broken_test_attr: false,
            attr_start: None,
            checked_end: None,
            recovered: Vec::new(),
            header: false,
            stop_before_let: false,
            no_closure: false,
            pattern_site: PatternSite::Arm,
            warnings: Vec::new(),
            labels: Vec::new(),
            loops: Vec::new(),
            prelude: self.prelude,
            checked_self: self.checked_self,
            window: self.tokens,
            halves: self.halves,
            split_offset: 0,
            halved: None,
            scrutinee: None,
            parens: FxHashMap::default(),
        };
        let mutable = rest.eat(&TokenKind::Mut).is_some();
        let mut field = || -> Result<String, Diagnostic> {
            let name = rest.ident("a field name")?;
            rest.expect(&TokenKind::Colon)?;
            Ok(format!("{}: {}", name.name, rest.parse_type()?))
        };
        match field() {
            Ok(_) if matches!(rest.peek().kind, TokenKind::Newline | TokenKind::RBrace) => {
                LetField::Whole {
                    remove: Span::new(
                        self.peek().span.start(),
                        self.removal_end(
                            self.peek().span.end(),
                            self.tokens[self.pos + 1].span.start(),
                        ),
                    ),
                }
            }
            Ok(field) => LetField::Other { mutable, field },
            Err(_) => LetField::Other {
                mutable,
                field: "name: Type".to_string(),
            },
        }
    }

    /// `const name: T = value`, which ends the item at `end`.
    fn constant(&mut self, end: usize) -> Result<Const, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        self.bump();
        let name = self.name("a constant name")?;
        let ty = match self.eat(&TokenKind::Colon) {
            Some(_) => Some(self.parse_type()?),
            None => None,
        };
        self.depth = Height::default();
        self.expect(&TokenKind::Eq)?;
        let value = self.expr()?;
        if self.pos != end {
            return Err(self.end_of_line());
        }
        Ok(Const {
            attrs,
            name,
            ty,
            value,
        })
    }

    /// `type Name<A, B> = T`, which ends the item at `end`.
    fn alias(&mut self, end: usize) -> Result<AliasDecl, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let keyword = self.bump().span;
        let name = self.name("a type alias name")?;
        let mut params = Vec::new();
        if self.eat(&TokenKind::Lt).is_some() {
            loop {
                params.push(self.name("a type parameter")?);
                if self.eat(&TokenKind::Comma).is_none() || self.at(&TokenKind::Gt) {
                    break;
                }
            }
            if self.eat(&TokenKind::Gt).is_none() {
                return Err(self.expected("`,` or `>`"));
            }
        }
        self.expect(&TokenKind::Eq)?;
        self.depth = Height::default();
        let ty = self.parse_type()?;
        if self.pos != end {
            return Err(self.end_of_line());
        }
        Ok(AliasDecl {
            attrs,
            name,
            params,
            span: keyword.to(ty.span),
            ty,
        })
    }

    /// `receiver` says where the function stands, and so whether `self` may be its first
    /// parameter.
    fn function(&mut self, receiver: Receiver) -> Result<Function, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let Signature {
            fn_span,
            name,
            type_params,
            angles,
            self_param,
            mut_self,
            params,
            ret,
        } = self.signature(receiver)?;
        self.depth = Height::default();
        let body = self.block()?;
        Ok(Function {
            attrs,
            name,
            type_params,
            angles,
            self_param,
            mut_self,
            params,
            ret,
            span: fn_span.to(body.span),
            body,
        })
    }

    /// A function's signature, from its `fn` through its return type.
    #[expect(
        clippy::too_many_lines,
        reason = "parses receiver, parameter list, and return type in one sequence"
    )]
    fn signature(&mut self, kind: Receiver) -> Result<Signature, Diagnostic> {
        let fn_token = self.expect(&TokenKind::Fn)?;
        let name = self.name("a function name")?;
        let open = self.peek().span;
        let type_params = self.type_params()?;
        let angles = if type_params.is_empty() {
            name.span.end_point()
        } else {
            open.to(self.last_span())
        };
        self.expect(&TokenKind::LParen)?;
        let mut self_param = None;
        let mut mut_self = None;
        let mut params = Vec::new();
        if !self.at(&TokenKind::RParen) {
            loop {
                let first = self_param.is_none() && params.is_empty();
                let receiver = if first { kind } else { Receiver::Free };
                let mut mode = ParamMode::Plain;
                if let Some(kw_mode) = match self.peek().kind {
                    TokenKind::Mut => Some(ParamMode::Mut),
                    TokenKind::Move => Some(ParamMode::Move),
                    _ => None,
                } {
                    // `mut` and `move` are never `Eof`, so the token after them exists.
                    match (&self.tokens[self.pos + 1].kind, receiver, kw_mode) {
                        (TokenKind::SelfKw, Receiver::Of(Owner::Interface), ParamMode::Move) => {
                            let keyword = self.peek().span;
                            let receiver_span = self.tokens[self.pos + 1].span;
                            return Err(DiagnosticKind::MoveSelfInRequirement {
                                at: keyword.to(receiver_span),
                            }
                            .into());
                        }
                        (TokenKind::SelfKw, Receiver::Of(_) | Receiver::Extension, _) => {
                            mut_self = Some(MutSelf {
                                mode: kw_mode,
                                keyword: self.bump().span,
                                receiver: self.peek().span,
                                annotation: None,
                            });
                        }
                        (TokenKind::SelfKw, Receiver::Free, _) => {
                            self.bump();
                        }
                        (TokenKind::Ident(_) | TokenKind::Underscore, _, _) => {
                            self.bump();
                            mode = kw_mode;
                        }
                        _ => {}
                    }
                }
                if self.at(&TokenKind::SelfKw) {
                    if matches!(receiver, Receiver::Free) {
                        return Err(DiagnosticKind::SelfNotFirst {
                            at: self.peek().span,
                        }
                        .into());
                    }
                    self_param = Some(self.bump().span);
                    // In an `extend`, the annotation of a `mut self` is part of the error the
                    // checker reports. In a struct or an enum, its `:` is E0011, as after `self`.
                    // The twin in `check/extend.rs` gives E0011 in an `extend` of a struct.
                    if let Some(mut_self) = &mut mut_self
                        && matches!(receiver, Receiver::Extension)
                        && let Some(colon) = self.eat(&TokenKind::Colon)
                    {
                        self.parse_type()?;
                        mut_self.annotation =
                            Some(Span::new(colon.span.start(), self.consumed_end()));
                    }
                    if self.eat(&TokenKind::Comma).is_none() {
                        break;
                    }
                    continue;
                }
                let name = self.param_name()?;
                self.expect(&TokenKind::Colon)?;
                let ty = self.parse_type()?;
                self.depth = Height::default();
                params.push(Param { name, ty, mode });
                if self.eat(&TokenKind::Comma).is_none() {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RParen)?;
        if self.at(&TokenKind::Colon) {
            return Err(DiagnosticKind::ForeignSyntax {
                form: ForeignSyntaxForm::ColonReturn,
                at: self.peek().span,
            }
            .into());
        }
        let ret = match self.eat(&TokenKind::Arrow) {
            Some(_) => Some(self.parse_type()?),
            None => None,
        };
        Ok(Signature {
            fn_span: fn_token.span,
            name,
            type_params,
            angles,
            self_param,
            mut_self,
            params,
            ret,
        })
    }

    /// An interface: its inherited interfaces, associated types and requirements, and the errors
    /// of the requirements it breaks, as `class_body` does.
    fn interface_body(
        &mut self,
        errors: &mut Vec<Diagnostic>,
        methods: &mut Vec<Range<usize>>,
    ) -> Result<Interface, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let keyword = self.bump().span;
        let name = self.name("an interface name")?;
        let type_params = self.type_params()?;
        let inherits = self.interface_list()?;
        self.expect(&TokenKind::LBrace)?;
        let mut assoc = Vec::new();
        let mut requirements = Vec::new();
        let broken_methods = self.member_lines(errors, methods, |p, end| {
            match p.checked(end, Self::interface_line)? {
                InterfaceLine::Requirement(requirement) => requirements.push(requirement),
                InterfaceLine::Assoc(ty) => assoc.push(ty),
            }
            Ok(())
        })?;
        let close = self.bump().span;
        Ok(Interface {
            attrs,
            name,
            type_params,
            inherits,
            assoc,
            methods: requirements,
            broken_methods,
            span: keyword.to(close),
        })
    }

    /// A requirement or an associated type of an interface, and the end of its line. A body after
    /// a requirement, and a field, are errors.
    fn interface_line(&mut self) -> Result<InterfaceLine, Diagnostic> {
        let line = match self.peek().kind {
            TokenKind::Fn => InterfaceLine::Requirement(self.requirement()?),
            TokenKind::Type => InterfaceLine::Assoc(self.assoc_type()?),
            TokenKind::Ident(_)
            | TokenKind::Underscore
            | TokenKind::Mut
            | TokenKind::Let
            | TokenKind::Var => {
                // A field that is itself wrong gets its own error.
                let start = self.peek().span;
                // Its token is no `fn`, so no method takes the owner.
                self.member(Owner::Struct)?;
                return Err(DiagnosticKind::InterfaceBody {
                    at: start.to(self.last_span()),
                    form: InterfaceBodyForm::Field,
                }
                .into());
            }
            _ => return Err(self.expected("`fn` or `type`")),
        };
        self.line_end()?;
        Ok(line)
    }

    /// A method signature of an interface, which must take `self` and has no body outside the
    /// prelude. The checker restricts default bodies to `lang.sisu`.
    fn requirement(&mut self) -> Result<Requirement, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let signature = self.signature(Receiver::Of(Owner::Interface))?;
        let Some(self_param) = signature.self_param else {
            return Err(DiagnosticKind::MethodNeedsSelf {
                at: signature.name.span,
            }
            .into());
        };
        let span = signature.fn_span.to(self.last_span());
        let default_body = if self.at(&TokenKind::LBrace) {
            if !self.prelude {
                return Err(DiagnosticKind::InterfaceBody {
                    at: self.peek().span,
                    form: InterfaceBodyForm::Body,
                }
                .into());
            }
            Some(self.block()?)
        } else {
            None
        };
        Ok(Requirement {
            attrs,
            name: signature.name,
            type_params: signature.type_params,
            angles: signature.angles,
            self_param,
            mut_self: signature.mut_self,
            params: signature.params,
            ret: signature.ret,
            default_body,
            span,
        })
    }

    /// An `extend` block: its target, the interface it meets, and its methods and associated
    /// types. Broken methods add their errors here, as in `class_body`.
    fn extend_body(
        &mut self,
        errors: &mut Vec<Diagnostic>,
        methods: &mut Vec<Range<usize>>,
    ) -> Result<Extend, Diagnostic> {
        let attrs = mem::take(&mut self.attrs);
        let keyword = self.bump().span;
        let open = self.peek().span;
        let type_params = self.type_params()?;
        let angles = if type_params.is_empty() {
            keyword.end_point()
        } else {
            open.to(self.last_span())
        };
        self.depth = Height::default();
        let target = self.parse_bound_type()?;
        let interface = match self.eat(&TokenKind::Colon) {
            Some(_) => {
                self.depth = Height::default();
                Some(self.parse_type()?)
            }
            None => None,
        };
        self.expect(&TokenKind::LBrace)?;
        let mut assoc = Vec::new();
        let mut fns = Vec::new();
        // Only a block that makes the target meet an interface may choose an associated type.
        let chooses = interface.is_some();
        let outer = mem::replace(&mut self.checked_self, true);
        let broken_methods = self.member_lines(errors, methods, |p, end| {
            match p.checked(end, |p| p.extend_line(chooses))? {
                ExtendLine::Method(method) => fns.push(method),
                ExtendLine::Assoc(choice) => assoc.push(choice),
            }
            Ok(())
        });
        self.checked_self = outer;
        let broken_methods = broken_methods?;
        let close = self.bump().span;
        Ok(Extend {
            attrs,
            keyword,
            type_params,
            angles,
            target,
            interface,
            assoc,
            methods: fns,
            broken_methods,
            span: keyword.to(close),
        })
    }

    /// A method or, when `chooses`, the choice of an associated type, in an `extend` block, and
    /// the end of its line.
    fn extend_line(&mut self, chooses: bool) -> Result<ExtendLine, Diagnostic> {
        let line = match self.peek().kind {
            TokenKind::Fn => ExtendLine::Method(self.method(Receiver::Extension)?),
            TokenKind::Type if chooses => ExtendLine::Assoc(self.assoc_choice()?),
            _ => return Err(self.expected("`fn`")),
        };
        self.line_end()?;
        Ok(line)
    }
}
