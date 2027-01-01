//! Type expressions, generic parameter lists, and type-argument lookahead for `Parser`.

#[cfg(test)]
use super::SCANNED;
use super::{Height, MAX_DEPTH, Parser};
use crate::ast::{
    Applied, AssocBinding, FnParamType, Ident, ParamMode, TypeExpr, TypeKind, TypeParam,
};
use crate::diagnostic::{AnyFormKind, Diagnostic, DiagnosticKind, ForeignSyntaxForm};
use crate::lexer::TokenKind;
use crate::source::Span;

/// What a `(...)` in type position turned out to be.
enum ParenType {
    Function(TypeExpr),
    Grouped(TypeExpr, Span),
}

/// What a scanned `(...)` type turned out to be.
enum ScannedParen {
    /// A function type `(...) -> R`, which already consumed `R`'s own `?` and `|`.
    Function,
    /// A grouped type `(T)` or `(any I)`, which continues into `?` and `|`.
    Grouped,
}

/// A lookahead position used by `type_args_follow`, tracking how many bytes of `tokens[at]`
/// have been consumed by single-`>` splits (`>>`, `>>=`, `>=`).
#[derive(Clone, Copy)]
struct ScanCursor {
    at: usize,
    rem: u8,
}

impl<'a> Parser<'a> {
    /// The only place that reads a type; later milestones extend it.
    pub(super) fn parse_type(&mut self) -> Result<TypeExpr, Diagnostic> {
        self.parse_type_inner(false)
    }

    /// Parses a type in a bound or `extend` target position, allowing `Assoc = Type` bindings
    /// inside a top-level `Name<...>` angle list.
    pub(super) fn parse_bound_type(&mut self) -> Result<TypeExpr, Diagnostic> {
        self.parse_type_inner(true)
    }

    fn parse_type_inner(&mut self, allow_bindings: bool) -> Result<TypeExpr, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        let first = self.child(base, &mut reach, |p| p.parse_postfix_type(allow_bindings))?;
        if !self.at(&TokenKind::Pipe) {
            self.depth = reach;
            return Ok(first);
        }
        // `|` binds tighter than `->`: `ParenType::Function` returns early from
        // `parse_postfix_type`, so `() -> unit | IoError` parses as a function returning
        // `unit | IoError`. Each operand shares `base` depth so a long flat chain stays under
        // `MAX_DEPTH`.
        let start = first.span;
        let mut errs = Vec::new();
        while let Some(bar) = self.eat(&TokenKind::Pipe) {
            let err = self.child(base, &mut reach, |p| p.parse_postfix_type(false))?;
            errs.push((err, bar.span));
        }
        self.depth = reach;
        let end = errs
            .last()
            .expect("the loop should push at least one error type")
            .0
            .span;
        let span = start.to(end);
        Ok(TypeExpr {
            kind: TypeKind::Result {
                ok: Box::new(first),
                errs,
            },
            optional: 0,
            span,
            bare: span,
        })
    }

    fn parse_postfix_type(&mut self, allow_bindings: bool) -> Result<TypeExpr, Diagnostic> {
        self.descend()?;
        let start = self.peek().span;
        let mut optional = 0;
        let mut grouped = false;
        let mut inner_bare = None;
        let (mut kind, mut span) = if self.eat(&TokenKind::LBracket).is_some() {
            let element = self.parse_type()?;
            let close = self.expect(&TokenKind::RBracket)?;
            (TypeKind::Array(Box::new(element)), start.to(close.span))
        } else if self.eat(&TokenKind::LParen).is_some() {
            match self.parse_paren_type(start)? {
                ParenType::Function(fn_ty) => return Ok(fn_ty),
                ParenType::Grouped(inner, close) => {
                    optional = inner.optional;
                    grouped = true;
                    if matches!(inner.kind, TypeKind::Name(_) | TypeKind::Applied(_)) {
                        // The checker finds a name at the start of its span: `(Shape)` keeps
                        // `Shape`'s.
                        inner_bare = Some(inner.bare);
                        (inner.kind, inner.span)
                    } else {
                        (inner.kind, start.to(close))
                    }
                }
            }
        } else if let Some(token) = self.eat(&TokenKind::SelfType) {
            (TypeKind::SelfType, token.span)
        } else if self.at(&TokenKind::Amp) {
            let amp = self.bump().span;
            let (mutable, at) = if let Some(mut_tok) = self.eat(&TokenKind::Mut) {
                (true, amp.to(mut_tok.span))
            } else {
                (false, amp)
            };
            return Err(DiagnosticKind::ForeignSyntax {
                form: ForeignSyntaxForm::RefType { mutable },
                at,
            }
            .into());
        } else if self.at_any() {
            return self.parse_any();
        } else {
            self.named_type(allow_bindings)?
        };
        // `.Name` after a name, `Self` or a type with arguments is an associated type, one level
        // deeper each. A `.` and a name are always a member here: a type is never followed by a
        // field access.
        while !grouped
            && !matches!(kind, TypeKind::Array(_))
            && self.at(&TokenKind::Dot)
            && let TokenKind::Ident(member) = self.tokens[self.pos + 1].kind
        {
            self.descend()?;
            self.bump();
            let name = Ident {
                name: member,
                span: self.bump().span,
            };
            let base = TypeExpr {
                kind,
                optional: 0,
                span,
                bare: span,
            };
            span = span.to(name.span);
            kind = TypeKind::Member {
                base: Box::new(base),
                name,
            };
        }
        // Each `?` is one layer and one level of depth; `??` is one token of two.
        let bare = inner_bare.unwrap_or(span);
        loop {
            let layers = match self.peek().kind {
                TokenKind::Question => 1,
                TokenKind::QuestionQuestion => 2,
                _ => break,
            };
            for _ in 0..layers {
                self.descend()?;
            }
            optional += layers;
            span = span.to(self.bump().span);
        }
        Ok(TypeExpr {
            kind,
            optional,
            span,
            bare,
        })
    }

    /// Parses the rest of a `(...)` type after its opening `(` at `start`.
    fn parse_paren_type(&mut self, start: Span) -> Result<ParenType, Diagnostic> {
        let base = self.depth;
        let mut reach = base;
        let mut params = Vec::new();
        if self.eat(&TokenKind::RParen).is_some() {
            self.expect(&TokenKind::Arrow)?;
            let ret = self.child(base, &mut reach, Self::parse_type)?;
            self.depth = reach;
            let span = start.to(ret.span);
            return Ok(ParenType::Function(TypeExpr {
                kind: TypeKind::Function {
                    params,
                    ret: Box::new(ret),
                },
                optional: 0,
                span,
                bare: span,
            }));
        }
        let first_mode = self.eat_fn_param_mode();
        let first_ty = self.child(base, &mut reach, Self::parse_type)?;
        let must_be_fn = first_mode != ParamMode::Plain || self.at(&TokenKind::Comma);
        if must_be_fn {
            params.push(FnParamType {
                mode: first_mode,
                ty: first_ty,
            });
            while self.eat(&TokenKind::Comma).is_some() {
                if self.at(&TokenKind::RParen) {
                    break;
                }
                let mode = self.eat_fn_param_mode();
                let ty = self.child(base, &mut reach, Self::parse_type)?;
                params.push(FnParamType { mode, ty });
            }
            self.expect(&TokenKind::RParen)?;
            self.expect(&TokenKind::Arrow)?;
        } else {
            let close = self.expect(&TokenKind::RParen)?;
            if self.eat(&TokenKind::Arrow).is_none() {
                self.depth = reach;
                return Ok(ParenType::Grouped(first_ty, close.span));
            }
            params.push(FnParamType {
                mode: ParamMode::Plain,
                ty: first_ty,
            });
        }
        let ret = self.child(base, &mut reach, Self::parse_type)?;
        self.depth = reach;
        let span = start.to(ret.span);
        Ok(ParenType::Function(TypeExpr {
            kind: TypeKind::Function {
                params,
                ret: Box::new(ret),
            },
            optional: 0,
            span,
            bare: span,
        }))
    }

    pub(super) fn eat_fn_param_mode(&mut self) -> ParamMode {
        if self.eat(&TokenKind::Mut).is_some() {
            ParamMode::Mut
        } else if self.eat(&TokenKind::Move).is_some() {
            ParamMode::Move
        } else {
            ParamMode::Plain
        }
    }

    /// A name, and its type arguments (or associated type bindings when `allow_bindings`) if `<`
    /// follows.
    fn named_type(&mut self, allow_bindings: bool) -> Result<(TypeKind, Span), Diagnostic> {
        let ident = self.ident("a type")?;
        if !self.at(&TokenKind::Lt) {
            return Ok((TypeKind::Name(ident.name), ident.span));
        }
        let (args, bindings, angles) = if allow_bindings {
            self.type_args_or_bindings()?
        } else {
            let (args, angles) = self.type_args()?;
            (args, Vec::new(), angles)
        };
        Ok((
            TypeKind::Applied(Box::new(Applied {
                name: ident.name,
                args,
                bindings,
                angles,
            })),
            Span::new(ident.span.start(), self.consumed_end()),
        ))
    }

    /// Whether `any` and a name come next: `any` before a name is the keyword, and anywhere else
    /// it is a type's name.
    fn at_any(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Ident(name) if name.as_str() == "any")
            && matches!(self.tokens[self.pos + 1].kind, TokenKind::Ident(_))
    }

    /// `any I` or `any I<A>`, at the `any`. A `?` or a `&` after it is `AnyForm`: `any` binds
    /// tighter than `?`, and takes one interface.
    fn parse_any(&mut self) -> Result<TypeExpr, Diagnostic> {
        let keyword = self.bump().span;
        self.descend()?;
        let (kind, name_span) = self.named_type(false)?;
        let interface = TypeExpr {
            kind,
            optional: 0,
            span: name_span,
            bare: name_span,
        };
        let span = keyword.to(name_span);
        if self.peek().kind == TokenKind::Amp {
            let amp = self.bump().span;
            let other = self.parse_type()?;
            return Err(DiagnosticKind::AnyForm {
                at: amp.to(other.span),
                form: AnyFormKind::Several {
                    first: self.source.type_text(name_span).into_owned(),
                    second: self.source.type_text(other.bare).into_owned(),
                },
            }
            .into());
        }
        // Each `?` after the interface is a layer, and a `??` token is two.
        let (mut layers, mut mark) = (0, span);
        while let Some(count) = match self.peek().kind {
            TokenKind::Question => Some(1),
            TokenKind::QuestionQuestion => Some(2),
            _ => None,
        } {
            layers += count;
            mark = self.bump().span;
        }
        if layers == 0 {
            return Ok(TypeExpr {
                kind: TypeKind::Any(Box::new(interface)),
                optional: 0,
                span,
                bare: span,
            });
        }
        Err(DiagnosticKind::AnyForm {
            at: span.to(mark),
            form: AnyFormKind::Optional {
                written: self.source.type_text(span).into_owned(),
                bare: span,
                layers,
            },
        }
        .into())
    }

    /// `<` types `>` at the next token, with an optional trailing comma, and its span. The caller
    /// has seen the `<`, and for an expression, that `type_args_follow` holds.
    pub(super) fn type_args(&mut self) -> Result<(Vec<TypeExpr>, Span), Diagnostic> {
        let open = self.bump().span;
        let base = self.depth;
        let mut reach = base;
        let mut args = Vec::new();
        loop {
            args.push(self.child(base, &mut reach, Self::parse_type)?);
            if self.eat(&TokenKind::Comma).is_none()
                || matches!(
                    self.peek().kind,
                    TokenKind::Gt | TokenKind::Ge | TokenKind::Shr | TokenKind::ShrEq
                )
            {
                break;
            }
        }
        self.close_angle()?;
        self.depth = reach;
        Ok((args, Span::new(open.start(), self.consumed_end())))
    }

    /// `<` types and trailing `Assoc = Type` bindings `>` at the next token, with an optional
    /// trailing comma.
    fn type_args_or_bindings(
        &mut self,
    ) -> Result<(Vec<TypeExpr>, Vec<AssocBinding>, Span), Diagnostic> {
        let open = self.bump().span;
        let base = self.depth;
        let mut reach = base;
        let mut args = Vec::new();
        let mut bindings = Vec::new();
        loop {
            if let TokenKind::Ident(name) = self.peek().kind
                && matches!(self.tokens[self.pos + 1].kind, TokenKind::Eq)
            {
                let name_span = self.bump().span;
                self.bump();
                let ty = self.child(base, &mut reach, Self::parse_type)?;
                let span = name_span.to(ty.span);
                bindings.push(AssocBinding {
                    name: Ident {
                        name,
                        span: name_span,
                    },
                    ty,
                    span,
                });
            } else if bindings.is_empty() {
                args.push(self.child(base, &mut reach, Self::parse_type)?);
            } else {
                return Err(self.expected("an associated type binding (`Name = Type`)"));
            }
            if self.eat(&TokenKind::Comma).is_none()
                || matches!(
                    self.peek().kind,
                    TokenKind::Gt | TokenKind::Ge | TokenKind::Shr | TokenKind::ShrEq
                )
            {
                break;
            }
        }
        self.close_angle()?;
        self.depth = reach;
        Ok((args, bindings, Span::new(open.start(), self.consumed_end())))
    }

    /// The `>` that closes a list. `>=`, `>>` and `>>=` close one list too, leaving the remainder
    /// (`=`, `>` or `>=`) as the next token.
    fn close_angle(&mut self) -> Result<(), Diagnostic> {
        if self.eat(&TokenKind::Gt).is_some() {
            return Ok(());
        }
        if matches!(
            self.peek().kind,
            TokenKind::Ge | TokenKind::Shr | TokenKind::ShrEq
        ) {
            self.window = &self.tokens[..self.pos];
            self.split_offset += 1;
            return Ok(());
        }
        Err(self.expected("`,` or `>`"))
    }

    /// Where the text that the parser consumed ends. A `>=`, `>>` or `>>=` that `close_angle`
    /// split counts only through the `>` it gave to the list.
    pub(super) fn consumed_end(&self) -> usize {
        if self.split() {
            // What is left of the split token starts where the `>` ends.
            self.peek().span.start()
        } else {
            self.last_span().end()
        }
    }

    /// Whether the `<` at the next token starts a type-argument list in an expression: the tokens
    /// from it form one by the type grammar, and a `(` or `.` follows its `>`. Anything else is a
    /// comparison. The scan builds nothing, so a failed scan leaves no diagnostic behind.
    pub(super) fn type_args_follow(&self) -> bool {
        let mut cursor = ScanCursor {
            at: self.pos,
            rem: 0,
        };
        self.scan_list(&mut cursor, 0)
            && matches!(
                self.scanned_kind(cursor),
                TokenKind::LParen | TokenKind::Dot
            )
    }

    /// The kind of the token at `at`, which the scan counts as visited.
    fn scanned(&self, at: usize) -> &'a TokenKind {
        #[cfg(test)]
        SCANNED.set(SCANNED.get() + 1);
        &self.tokens[at].kind
    }

    /// The kind of the token at `cursor`, respecting a pending single-`>` split.
    fn scanned_kind(&self, cursor: ScanCursor) -> &'a TokenKind {
        match (&self.tokens[cursor.at].kind, cursor.rem) {
            (TokenKind::Shr, 1) => &TokenKind::Gt,
            (TokenKind::ShrEq, 1) => &TokenKind::Ge,
            (TokenKind::ShrEq, 2) | (TokenKind::Ge, 1) => &TokenKind::Eq,
            _ => self.scanned(cursor.at),
        }
    }

    /// Consumes one `>` from `cursor` (splitting `>>`, `>>=` and `>=` one byte at a time).
    fn take_angle(&self, cursor: &mut ScanCursor) -> bool {
        match (&self.tokens[cursor.at].kind, cursor.rem) {
            (TokenKind::Gt, 0) => {
                #[cfg(test)]
                SCANNED.set(SCANNED.get() + 1);
                cursor.at += 1;
                true
            }
            (TokenKind::Shr | TokenKind::ShrEq | TokenKind::Ge, 0) => {
                #[cfg(test)]
                SCANNED.set(SCANNED.get() + 1);
                cursor.rem = 1;
                true
            }
            (TokenKind::Shr, 1) => {
                cursor.at += 1;
                cursor.rem = 0;
                true
            }
            (TokenKind::ShrEq, 1) => {
                cursor.rem = 2;
                true
            }
            _ => false,
        }
    }

    /// Scans a list from its `<` at `cursor` through one closing `>`. A list nested deeper than
    /// `MAX_DEPTH` is none (`scan_type` stops it), and that cutoff keeps a run of `a < a < a < …`
    /// linear.
    fn scan_list(&self, cursor: &mut ScanCursor, depth: usize) -> bool {
        cursor.at += 1;
        loop {
            if !self.scan_type(cursor, depth + 1) {
                return false;
            }
            if *self.scanned_kind(*cursor) == TokenKind::Comma {
                cursor.at += 1;
                if self.take_angle(cursor) {
                    return true;
                }
            } else {
                return self.take_angle(cursor);
            }
        }
    }

    /// Whether the tokens at `at` start with `any` and a name, as `at_any` asks of the next token.
    fn scans_any(&self, at: usize) -> bool {
        matches!(self.scanned(at), TokenKind::Ident(name) if name.as_str() == "any")
            && matches!(self.scanned(at + 1), TokenKind::Ident(_))
    }

    /// Scans a `(...)` type after its opening `(`, handling `() -> R`, `(mode? T, ...) -> R`,
    /// `(any I)`, `(T)?`, `(T) | E`, and `(A | B)` while rejecting plain `(expr)` comparisons.
    fn scan_paren_type(&self, cursor: &mut ScanCursor, depth: usize) -> Option<ScannedParen> {
        let any = self.scans_any(cursor.at + 1);
        cursor.at += 1;
        if *self.scanned_kind(*cursor) == TokenKind::RParen {
            cursor.at += 1;
            if *self.scanned_kind(*cursor) != TokenKind::Arrow {
                return None;
            }
            cursor.at += 1;
            return self
                .scan_type(cursor, depth + 1)
                .then_some(ScannedParen::Function);
        }
        let mut_or_move = matches!(self.scanned_kind(*cursor), TokenKind::Mut | TokenKind::Move);
        if mut_or_move {
            cursor.at += 1;
        }
        let mut saw_bar = false;
        if !self.scan_type_inner(cursor, depth + 1, &mut saw_bar) {
            return None;
        }
        if mut_or_move || *self.scanned_kind(*cursor) == TokenKind::Comma {
            while *self.scanned_kind(*cursor) == TokenKind::Comma {
                cursor.at += 1;
                if *self.scanned_kind(*cursor) == TokenKind::RParen {
                    break;
                }
                if matches!(self.scanned_kind(*cursor), TokenKind::Mut | TokenKind::Move) {
                    cursor.at += 1;
                }
                if !self.scan_type(cursor, depth + 1) {
                    return None;
                }
            }
            if *self.scanned_kind(*cursor) != TokenKind::RParen {
                return None;
            }
            cursor.at += 1;
            if *self.scanned_kind(*cursor) != TokenKind::Arrow {
                return None;
            }
            cursor.at += 1;
            return self
                .scan_type(cursor, depth + 1)
                .then_some(ScannedParen::Function);
        }
        if *self.scanned_kind(*cursor) != TokenKind::RParen {
            return None;
        }
        cursor.at += 1;
        if *self.scanned_kind(*cursor) == TokenKind::Arrow {
            cursor.at += 1;
            return self
                .scan_type(cursor, depth + 1)
                .then_some(ScannedParen::Function);
        }
        (any || saw_bar
            || matches!(
                self.scanned_kind(*cursor),
                TokenKind::Question | TokenKind::QuestionQuestion | TokenKind::Pipe
            ))
        .then_some(ScannedParen::Grouped)
    }

    /// Scans a type, including flat `|` result chains.
    fn scan_type(&self, cursor: &mut ScanCursor, depth: usize) -> bool {
        let mut saw_bar = false;
        self.scan_type_inner(cursor, depth, &mut saw_bar)
    }

    /// Scans a postfix type followed by zero or more `|` error types at the same `depth`,
    /// setting `*saw_bar` when a top-level `|` is consumed.
    fn scan_type_inner(&self, cursor: &mut ScanCursor, depth: usize, saw_bar: &mut bool) -> bool {
        if !self.scan_postfix_type(cursor, depth) {
            return false;
        }
        while *self.scanned_kind(*cursor) == TokenKind::Pipe {
            *saw_bar = true;
            cursor.at += 1;
            if !self.scan_postfix_type(cursor, depth) {
                return false;
            }
        }
        true
    }

    /// Scans a postfix type: a name or `Self` with args and `.Name`s, `any Name` with args,
    /// `[type]`, or a parenthesized/function type, followed by optional `?` layers. Each trailing
    /// `?` layer adds one level of depth.
    fn scan_postfix_type(&self, cursor: &mut ScanCursor, mut depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let mut members = 0;
        let mut interface = false;
        match self.scanned_kind(*cursor) {
            TokenKind::LBracket => {
                cursor.at += 1;
                if !self.scan_type(cursor, depth + 1)
                    || *self.scanned_kind(*cursor) != TokenKind::RBracket
                {
                    return false;
                }
                cursor.at += 1;
            }
            TokenKind::LParen => match self.scan_paren_type(cursor, depth) {
                // `() -> R` and `(T) -> R` already consumed `R`'s own `?` and `|`.
                Some(ScannedParen::Function) => return true,
                // Grouped `(T)`/`(any I)` continues into the `?` loop below and the caller's `|`.
                Some(ScannedParen::Grouped) => {}
                None => return false,
            },
            TokenKind::Ident(_) | TokenKind::SelfType => {
                if self.scans_any(cursor.at) {
                    // The interface is a level deeper, as `parse_any` counts it.
                    cursor.at += 1;
                    depth += 1;
                    interface = true;
                }
                cursor.at += 1;
                if *self.scanned_kind(*cursor) == TokenKind::Lt && !self.scan_list(cursor, depth) {
                    return false;
                }
                // Each `.Name` is a level deeper, as `parse_type` counts it.
                while !interface
                    && *self.scanned_kind(*cursor) == TokenKind::Dot
                    && matches!(self.scanned(cursor.at + 1), TokenKind::Ident(_))
                {
                    members += 1;
                    if depth + members > MAX_DEPTH {
                        return false;
                    }
                    cursor.at += 2;
                }
            }
            _ => return false,
        }
        let mut layers = 0;
        loop {
            layers += match self.scanned_kind(*cursor) {
                TokenKind::Question => 1,
                TokenKind::QuestionQuestion => 2,
                _ => return depth + members + layers <= MAX_DEPTH,
            };
            cursor.at += 1;
        }
    }

    /// `<T, U: Shape & Same>` after the name of a function, class, enum or interface, or after
    /// `extend`, with an optional trailing comma; empty when no `<` follows.
    pub(super) fn type_params(&mut self) -> Result<Vec<TypeParam>, Diagnostic> {
        let mut params = Vec::new();
        if self.eat(&TokenKind::Lt).is_none() {
            return Ok(params);
        }
        loop {
            let name = self.name("a type parameter")?;
            let bounds = self.bounds()?;
            params.push(TypeParam { name, bounds });
            if self.eat(&TokenKind::Comma).is_none()
                || matches!(
                    self.peek().kind,
                    TokenKind::Gt | TokenKind::Ge | TokenKind::Shr | TokenKind::ShrEq
                )
            {
                break;
            }
        }
        self.close_angle()?;
        Ok(params)
    }

    /// `: A & B<T>` after a type parameter or an associated type: the interfaces it must meet;
    /// empty when no `:` follows.
    pub(super) fn bounds(&mut self) -> Result<Vec<TypeExpr>, Diagnostic> {
        let mut bounds = Vec::new();
        if self.eat(&TokenKind::Colon).is_none() {
            return Ok(bounds);
        }
        loop {
            self.depth = Height::default();
            bounds.push(self.parse_bound_type()?);
            if self.eat(&TokenKind::Amp).is_none() {
                return Ok(bounds);
            }
        }
    }

    /// `: A, B<T>` after the name of a class, enum or interface: the interfaces it lists; empty
    /// when no `:` follows.
    pub(super) fn interface_list(&mut self) -> Result<Vec<TypeExpr>, Diagnostic> {
        let mut listed = Vec::new();
        if self.eat(&TokenKind::Colon).is_none() {
            return Ok(listed);
        }
        loop {
            self.depth = Height::default();
            listed.push(self.parse_type()?);
            if self.eat(&TokenKind::Comma).is_none() {
                return Ok(listed);
            }
        }
    }
}
