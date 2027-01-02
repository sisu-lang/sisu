//! The parser: tokens to the syntax tree.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Ordering;
use std::mem;
use std::ops::Range;

use rustc_hash::FxHashMap;

use crate::ast::{Attribute, Expr, ExprKind, Ident, Program};
use crate::diagnostic::{Diagnostic, DiagnosticKind, NestingForm};
use crate::lexer::{Lexed, Token, TokenKind};
use crate::source::{Source, Span, removal_end};
use crate::symbol::Symbol;

mod attr;
mod expr;
mod item;
mod pattern;
mod stmt;
mod ty;

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests;

/// What the parser makes of a lexed source.
#[derive(Debug)]
pub(crate) struct Parsed {
    /// The intact items, and the names of the broken ones.
    pub(crate) program: Program,
    /// One error per broken item, each lexer diagnostic outside every item, and every lexer
    /// warning, by position.
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Whether every item is named, so that no use of a lost item can read as "cannot find".
    pub(crate) checkable: bool,
    /// Whether a top-level `fn` item had a `@test(...)` attribute with malformed arguments.
    pub(crate) has_broken_test_attr: bool,
}

/// Parses `lexed`, whose tokens end with `Eof` and whose brackets balance. An item with a
/// syntax error, its own or the lexer's, is broken: it reports its earliest error, and the
/// parser resumes after it. A bad format spec alone does not break its item: the parser reports
/// it and reads its part without a spec. A lexer warning breaks nothing. The prelude (`prelude`)
/// may declare a variant `None`, which no other source may.
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
pub(crate) fn parse(lexed: Lexed<'_>, prelude: bool) -> Parsed {
    let Lexed {
        source,
        tokens,
        diagnostics,
        warnings,
        comments,
        breaks,
    } = lexed;
    debug_assert!(
        diagnostics.is_sorted_by_key(|d| d.span().start()),
        "`lexer_in` searches the lexer's diagnostics by where they start"
    );
    let halves = OnceCell::new();
    Parser {
        source,
        tokens: &tokens,
        window: &tokens,
        halves: &halves,
        split_offset: 0,
        halved: None,
        scrutinee: None,
        pos: 0,
        depth: Height::default(),
        lexer: &diagnostics,
        comments: &comments,
        breaks: &breaks,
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
        warnings,
        labels: Vec::new(),
        loops: Vec::new(),
        prelude,
        checked_self: false,
        parens: FxHashMap::default(),
    }
    .program()
}

/// The program of `source`, which must lex and parse without a diagnostic.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn parse_ok(source: &str) -> Program {
    let parsed = parse(
        crate::lexer::lex(source).expect("the source should lex"),
        false,
    );
    assert!(
        parsed.diagnostics.is_empty() && parsed.checkable,
        "{source}: {:?}",
        parsed.diagnostics
    );
    parsed.program
}

/// The earlier of `a` and `b`; `a` on a tie.
fn earlier(a: Diagnostic, b: Diagnostic) -> Diagnostic {
    if b.span().start() < a.span().start() {
        b
    } else {
        a
    }
}

/// Whether one of `ranges` holds `at`, given that neither their starts nor their ends go back
/// (`rising`): the last to start at or before `at` holds it if any does.
fn holds(ranges: &[Range<usize>], at: usize) -> bool {
    let i = ranges.partition_point(|r| r.start <= at);
    i > 0 && ranges[i - 1].contains(&at)
}

/// Whether neither the starts nor the ends of `ranges` go back, as `holds` needs.
fn rising(ranges: &[Range<usize>]) -> bool {
    ranges.is_sorted_by(|a, b| a.start <= b.start && a.end <= b.end)
}

/// How deep the syntax tree may nest. Every later stage walks the tree recursively, and so does
/// dropping it, so the parser is the one place that bounds the stack they need.
const MAX_DEPTH: usize = 256;

/// The height of a path through the tree: its levels, and how many of them are links of a chain
/// or `else if`s. `Ord` puts the deeper path first, so the maximum of two heights is the deeper
/// path with its own counts, and the report can name what made that path deep. Two heights with the
/// same counts are equally deep, so the order and the equality ignore `run` and `longest`.
#[derive(Clone, Copy, Default)]
struct Height {
    /// The levels on the path.
    depth: usize,
    /// The levels that an infix operator, a postfix step or a prefix operator added.
    links: usize,
    /// The levels that an `else if` added.
    else_ifs: usize,
    /// The `else if`s in a row that end the path. A level of another kind ends the run.
    run: usize,
    /// The longest run of `else if`s on the path, with its length and its last `else if`, from
    /// `else` to `if`. Of two runs of the same length, the later one.
    longest: Option<(usize, Span)>,
}

impl Height {
    /// The counts, which are all that the order and the equality of heights compare.
    fn counts(self) -> (usize, usize, usize) {
        (self.depth, self.links, self.else_ifs)
    }

    /// One level more.
    fn deeper(self) -> Self {
        Self {
            depth: self.depth + 1,
            run: 0,
            ..self
        }
    }

    /// One level more, which a link of a chain adds.
    fn link(self) -> Self {
        Self {
            links: self.links + 1,
            ..self.deeper()
        }
    }

    /// One level more, which the `else if` at `at` adds.
    fn else_if(self, at: Span) -> Self {
        let run = self.run + 1;
        let longest = match self.longest {
            Some((len, _)) if len > run => self.longest,
            _ => Some((run, at)),
        };
        Self {
            else_ifs: self.else_ifs + 1,
            run,
            longest,
            ..self.deeper()
        }
    }

    /// What made the path deep: links when they are more than half its levels, else `else if`s
    /// when they are, else nesting.
    fn form(self) -> NestingForm {
        if 2 * self.links > self.depth {
            NestingForm::Chain
        } else if 2 * self.else_ifs > self.depth {
            NestingForm::ElseIf
        } else {
            NestingForm::Tree
        }
    }
}

impl PartialEq for Height {
    fn eq(&self, other: &Self) -> bool {
        self.counts() == other.counts()
    }
}

impl Eq for Height {}

impl PartialOrd for Height {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Height {
    fn cmp(&self, other: &Self) -> Ordering {
        self.counts().cmp(&other.counts())
    }
}

#[cfg(test)]
thread_local! {
    /// How many tokens `type_args_follow` has visited on this thread.
    static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many tokens `closure_follows` has visited on this thread.
    static CLOSURE_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many tokens `item_end` has scanned on this thread.
    static ITEM_END_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The bracket depth after a token of `kind` at bracket depth `depth`: `(`, `[`, `{` and the head
/// of an interpolation open one level, and `)`, `]`, `}` and the tail of an interpolation close
/// one. The middle of an interpolation closes one and opens the next, so it keeps the depth.
/// `None` when the token closes a bracket that the scan did not open. The error-path scans of
/// the parser share this rule.
fn nested(kind: &TokenKind, depth: usize) -> Option<usize> {
    match kind {
        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace | TokenKind::StrHead(_) => {
            Some(depth + 1)
        }
        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace | TokenKind::StrTail(_) => {
            depth.checked_sub(1)
        }
        _ => Some(depth),
    }
}

/// Where a pattern stands, its site, which says what can end it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PatternSite {
    /// The pattern of a match arm.
    Arm,
    /// The pattern of a `let`, an `if let` or a `while let`.
    Let,
    /// A pattern inside `( )` or `{ }` of another pattern.
    Sub,
    /// The pattern on the right-hand side of an `is` expression.
    Is,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool tracks one independent parser flag"
)]
struct Parser<'a> {
    /// The text the token spans index.
    source: Source<'a>,
    tokens: &'a [Token],
    pos: usize,
    /// While a node's children are parsed: the levels above them. When a parse function returns:
    /// the height of the deepest path through the tree it built, counted from the level it was
    /// entered at, in the same units. A node that wraps what it already parsed, as an operator
    /// or a `.` does in a chain, adds a level to that height, so no way of building a tree gets
    /// past `MAX_DEPTH`. The height also counts the links and `else if`s on its path. An error
    /// ends the parse.
    depth: Height,
    /// The lexer's diagnostics, in source order.
    lexer: &'a [Diagnostic],
    /// Where each comment starts.
    comments: &'a [usize],
    /// Where each line break is.
    breaks: &'a [usize],
    /// The attribute list parsed before the current declaration; taken once by that declaration.
    attrs: Vec<Attribute>,
    /// Parser errors inside attribute lists, which survive a broken item.
    attribute_errors: Vec<Diagnostic>,
    /// Whether the current top-level item has a `@test(...)` attribute with malformed arguments.
    broken_test_attr: bool,
    /// The byte offset of the first `@` of the current item or member, for lexer checks.
    attr_start: Option<usize>,
    /// The exclusive end token index of the item or member being parsed, when inside one.
    checked_end: Option<usize>,
    /// Recovered errors (format specs, `:` ranges, `E0015`, `E0122`, and `E0175`) that no broken
    /// item took. When a fatal error breaks an item, `resolve_broken` keeps those before it.
    recovered: Vec<Diagnostic>,
    /// Whether the parser reads the head of a `for`, `if`, `while` or `match`, outside any
    /// bracket or block in it. There, a `{` after `..` opens the body, not the end of the range.
    header: bool,
    /// Whether `binary` stops before `&& let` or `|| let` while parsing the first clause of an
    /// `if` or `while` header.
    stop_before_let: bool,
    /// Whether a closure cannot start at the next token (at bracket depth 0 in a `match` scrutinee
    /// or guard).
    no_closure: bool,
    /// Where the pattern being read stands. It says which tokens can end the pattern
    /// (`pattern_ends`). Each pattern sets it again, so a pattern in an interpolation does not
    /// take the site of the pattern around it.
    pattern_site: PatternSite,
    /// The lexer's warnings, which `program` reports whether or not their item is broken.
    warnings: Vec<Diagnostic>,
    /// The loop labels open around the next token, innermost last: from each one's `name:` to the
    /// end of its loop's body.
    labels: Vec<Ident>,
    /// The loops open around the next token, innermost last, each with the part that holds it.
    /// The `( )` help of `jump_takes_block` keeps a `break` only in the body of its loop.
    loops: Vec<LoopPart>,
    /// Whether this is the prelude, which may declare a variant `None`.
    prelude: bool,
    /// Whether the parser reads the body of a struct, an enum or an `extend`, where `self` can be
    /// assigned in a `mut self` method. The checker reports an assignment to `self` there.
    checked_self: bool,
    /// `tokens`, or once a type-argument list takes a `>` off a `>=`, `>>` or `>>=` (a split),
    /// the tokens before it. `peek` reads it with the bounds check it needs anyway, so only a
    /// split pays for one.
    window: &'a [Token],
    /// The synthetic remainder tokens left after splitting `>=`, `>>` or `>>=`, built at the
    /// first split.
    halves: &'a OnceCell<Vec<Token>>,
    /// How many bytes of `tokens[pos]` have been consumed by splits while `self.split()` is true.
    split_offset: u8,
    /// The split token index and byte offset of the remainder half taken by the last
    /// `bump_past_window`. Set only when that token was a remainder half.
    halved: Option<(usize, u8)>,
    /// While a `match` reads its scrutinee: the index of its first token. A jump at the end of
    /// the scrutinee that takes the body's `{` as its value reports that (`jump_value`).
    scrutinee: Option<usize>,
    /// Where the expression in each pair of parentheses so far starts (`Program::parens`).
    parens: FxHashMap<usize, usize>,
}

/// An open loop, and whether the parser is in its header or in its body.
struct LoopPart {
    /// The loop's label, when it has one.
    label: Option<Symbol>,
    /// Whether the next token is in the loop's header (`while`, `while let` and `for`; a `loop`
    /// has none). A `break` there is E0082.
    header: bool,
    /// Whether a `break` has left this loop. A parse that is read again can leave it `true` after
    /// the `break` is gone, and `loop_expr` then keeps the rank that it had before.
    left: bool,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a Token {
        match self.window.get(self.pos) {
            Some(token) => token,
            None => self.past_window(),
        }
    }

    /// The token at `pos`, which is past `window`: the remainder left of the split `>=`, `>>` or
    /// `>>=` there, or, once the parser has moved past that, the token itself. `Eof` is last and
    /// never consumed, so `pos` stays in range.
    #[cold]
    fn past_window(&self) -> &'a Token {
        if !self.split() {
            return &self.tokens[self.pos];
        }
        let halves = self.halves.get_or_init(|| {
            let mut out = Vec::new();
            for t in self.tokens {
                let s = t.span.start();
                let e = t.span.end();
                match t.kind {
                    TokenKind::Ge => out.push(Token {
                        kind: TokenKind::Eq,
                        span: Span::new(s + 1, e),
                    }),
                    TokenKind::Shr => out.push(Token {
                        kind: TokenKind::Gt,
                        span: Span::new(s + 1, e),
                    }),
                    TokenKind::ShrEq => {
                        out.push(Token {
                            kind: TokenKind::Ge,
                            span: Span::new(s + 1, e),
                        });
                        out.push(Token {
                            kind: TokenKind::Eq,
                            span: Span::new(s + 2, e),
                        });
                    }
                    _ => {}
                }
            }
            out
        });
        let start = self.tokens[self.pos].span.start() + usize::from(self.split_offset);
        let half = halves
            .binary_search_by_key(&start, |t| t.span.start())
            .expect("a split token should be a `>=`, `>>` or `>>=`, which `halves` holds");
        &halves[half]
    }

    /// Whether `pos` is at a split `>=`, `>>` or `>>=`.
    fn split(&self) -> bool {
        self.pos == self.window.len() && self.split_offset > 0
    }

    fn bump(&mut self) -> &'a Token {
        let Some(token) = self.window.get(self.pos) else {
            return self.bump_past_window();
        };
        if token.kind != TokenKind::Eof {
            self.pos += 1;
        }
        token
    }

    /// `bump` past `window`, which then covers every token again.
    #[cold]
    fn bump_past_window(&mut self) -> &'a Token {
        let split = self.split();
        let offset = self.split_offset;
        let token = self.past_window();
        self.window = self.tokens;
        self.split_offset = 0;
        if token.kind != TokenKind::Eof {
            self.halved = split.then_some((self.pos, offset));
            self.pos += 1;
        }
        token
    }

    fn at(&self, kind: &TokenKind) -> bool {
        // Most tokens asked about are of another kind, which the discriminant settles inline.
        let next = &self.peek().kind;
        mem::discriminant(next) == mem::discriminant(kind) && next == kind
    }

    /// Consumes the next token if it is `kind`.
    fn eat(&mut self, kind: &TokenKind) -> Option<&'a Token> {
        self.at(kind).then(|| self.bump())
    }

    /// Sets `self.depth`, or reports that the tree is too deep. The report names what made the
    /// path deep. For an `else if` chain, it points at the last `else if` of the longest run on
    /// the path, not at the token in its branch where the depth passed the limit. When `if` is on
    /// the line after `else`, it points at the `else` alone, so that the span stays on one line.
    fn reach(&mut self, height: Height) -> Result<(), Diagnostic> {
        self.depth = height;
        if height.depth > MAX_DEPTH {
            let form = height.form();
            let at = match height.longest {
                Some((_, else_if)) if matches!(form, NestingForm::ElseIf) => {
                    self.same_line_start(else_if, "else".len())
                }
                _ => self.peek().span,
            };
            return Err(DiagnosticKind::NestingTooDeep {
                at,
                limit: MAX_DEPTH,
                form,
            }
            .into());
        }
        Ok(())
    }

    /// `span`, or its first `len` bytes when a line break is inside `span`.
    fn same_line_start(&self, span: Span, len: usize) -> Span {
        // `breaks` is sorted, so the lookup is a binary search.
        let at = self.breaks.partition_point(|&b| b < span.start());
        if self.breaks.get(at).is_some_and(|&b| b < span.end()) {
            Span::new(span.start(), span.start() + len)
        } else {
            span
        }
    }

    /// Enters one more level of nesting for the children that follow.
    fn descend(&mut self) -> Result<(), Diagnostic> {
        self.reach(self.depth.deeper())
    }

    /// Parses one child of a node whose children start at depth `base`, and raises `reach`, the
    /// height of the node so far, to the child's. Every parse function follows the same pattern:
    /// reset `self.depth` to the base before each child, and keep the maximum in `reach`.
    fn child<T>(
        &mut self,
        base: Height,
        reach: &mut Height,
        parse: impl FnOnce(&mut Self) -> Result<T, Diagnostic>,
    ) -> Result<T, Diagnostic> {
        self.depth = base;
        let node = parse(self)?;
        *reach = (*reach).max(self.depth);
        Ok(node)
    }

    fn skip_newlines(&mut self) {
        while self.eat(&TokenKind::Newline).is_some() {}
    }

    /// Whether a source line break lies between byte `before` and byte `after`.
    fn has_break(&self, before: usize, after: usize) -> bool {
        self.breaks.partition_point(|&b| b < before) < self.breaks.partition_point(|&b| after > b)
    }

    /// What must follow a statement or a class member: a line break, a `;` that stands in for
    /// one, or the closing `}`. The one place that says "expected end of line or `;`".
    fn end_of_line(&self) -> Diagnostic {
        self.expected("end of line or `;`")
    }

    /// "expected <what>, found <the next token>", pointing at the next token.
    /// A stray `var` or reserved word always gets its own diagnostic, wherever it appears, and so
    /// does a lone `&`: only a bound reads one, so anywhere else it is the unexpected character.
    fn expected(&self, what: &str) -> Diagnostic {
        self.expected_at(self.peek(), what)
    }

    /// "expected <what>, found <found>", pointing at the token `found`, which need not be next.
    fn expected_at(&self, found: &Token, what: &str) -> Diagnostic {
        match found.kind {
            TokenKind::Var => DiagnosticKind::Var {
                at: found.span,
                field: false,
            },
            TokenKind::Reserved(word) => DiagnosticKind::ReservedWord {
                word,
                at: found.span,
            },
            TokenKind::At
                if let Some(end) = self.checked_end
                    && self.pos < end =>
            {
                DiagnosticKind::AttributeMisplaced {
                    at: self.attr_span_from(self.pos),
                    trailing: false,
                }
            }
            TokenKind::Int(_) => DiagnosticKind::Expected {
                what: what.to_string(),
                found: format!("`{}`", self.source.text(found.span)),
                at: found.span,
            },
            // A `Newline` over a `;` that separates is named as written.
            TokenKind::Newline if !found.span.range().is_empty() => DiagnosticKind::Expected {
                what: what.to_string(),
                found: "`;`".to_string(),
                at: found.span,
            },
            _ => DiagnosticKind::Expected {
                what: what.to_string(),
                found: found.kind.describe(),
                at: found.span,
            },
        }
        .into()
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<&'a Token, Diagnostic> {
        self.eat(kind)
            .ok_or_else(|| self.expected(&kind.describe()))
    }

    // Inlined: declarations, types, labels and members all read their names through it, and LLVM
    // stopped inlining it once its callers grew.
    #[inline]
    fn ident(&mut self, what: &str) -> Result<Ident, Diagnostic> {
        match self.peek().kind {
            TokenKind::Ident(name) => Ok(Ident {
                name,
                span: self.bump().span,
            }),
            _ => Err(self.expected(what)),
        }
    }

    /// An `ident` that names a function, class, constant, field or parameter, where `_` is an
    /// error.
    fn name(&mut self, what: &str) -> Result<Ident, Diagnostic> {
        if self.at(&TokenKind::Underscore) {
            return Err(DiagnosticKind::UnderscoreName {
                at: self.peek().span,
            }
            .into());
        }
        self.ident(what)
    }

    /// A parameter name, which may be `_` to ignore the argument.
    fn param_name(&mut self) -> Result<Ident, Diagnostic> {
        if self.at(&TokenKind::Underscore) {
            Ok(Ident {
                name: Symbol::intern("_"),
                span: self.bump().span,
            })
        } else {
            self.name("a parameter name")
        }
    }

    /// The name a `let` or `for` binds, which may be `_`.
    fn binding(&mut self) -> Result<Ident, Diagnostic> {
        if self.at(&TokenKind::Underscore) {
            return Ok(Ident {
                name: Symbol::intern("_"),
                span: self.bump().span,
            });
        }
        self.ident("a binding name")
    }

    /// The text of `span` on one line, for a diagnostic (`Source::line_text`). A line break that
    /// ends a statement keeps the text as written; those are the empty `Newline` tokens in `span`.
    /// The work is a binary search and a read of the tokens in `span`.
    fn line_text(&self, span: Span) -> Cow<'a, str> {
        let first = self
            .tokens
            .partition_point(|token| token.span.start() < span.start());
        let mut newlines: Vec<usize> = Vec::new();
        for token in self.tokens[first..]
            .iter()
            .take_while(|token| token.span.start() < span.end())
        {
            if token.is_line_break() {
                newlines.push(token.span.start());
            } else if matches!(
                token.kind,
                TokenKind::Str(_)
                    | TokenKind::StrHead(_)
                    | TokenKind::StrMiddle(_)
                    | TokenKind::StrTail(_)
            ) {
                for (rel, _) in self.source.text(token.span).match_indices('\n') {
                    let at = token.span.start() + rel;
                    if at >= span.start() && at < span.end() {
                        newlines.push(at);
                    }
                }
            }
        }
        self.source.line_text(span, self.comments, &newlines)
    }

    /// `span` as one line, to quote in a diagnostic message. Returns `None` when a line break
    /// stays, such as in a multiline string literal or block with statements.
    fn quote(&self, span: Span) -> Option<String> {
        let text = self.line_text(span);
        (!text.contains('\n')).then(|| text.into_owned())
    }

    /// Where the code before the next token ends: the `}` of the statement before it.
    fn last_code_end(&self) -> usize {
        self.tokens[..self.pos]
            .iter()
            .rfind(|t| t.kind != TokenKind::Newline)
            .map_or(0, |t| t.span.end())
    }

    /// The span of the token just consumed: the remainder half of a split `>=`, `>>` or `>>=`,
    /// if that half was taken.
    fn last_span(&self) -> Span {
        let last = self.pos - 1;
        let span = self.tokens[last].span;
        match self.halved {
            Some((at, off)) if at == last => Span::new(span.start() + usize::from(off), span.end()),
            _ => span,
        }
    }

    /// The end of a removal whose code ends at byte `after`, when the next token starts at byte
    /// `next`: see `source::removal_end`. Unlike `mut_not_argument`, which removes spaces and tabs
    /// only, it keeps a line break in the removal. Stops before a comment or a skipped lexer
    /// diagnostic so the fix keeps skipped text.
    fn removal_end(&self, after: usize, next: usize) -> usize {
        let end = removal_end(self.comments, after, next);
        self.lexer_in(after..end)
            .next()
            .map_or(end, |d| d.span().start())
    }
}

/// A name, a field of any expression, or an index of a place by an `i64`: a range index gives a
/// new value, so it is no place.
pub(crate) fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(_) | ExprKind::Field { .. } => true,
        ExprKind::Index { base, index } => {
            !matches!(index.kind, ExprKind::Range(_)) && is_place(base)
        }
        _ => false,
    }
}

/// A range index, or an index of one, as `xs[1..3]` and `xs[1..][0]`. It is no place, but the
/// checker, which knows the type of `xs`, reports the assignment to it.
pub(crate) fn is_range_target(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Index { base, index } => {
            matches!(index.kind, ExprKind::Range(_)) || is_range_target(base)
        }
        _ => false,
    }
}
