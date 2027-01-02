//! The lexer: source text to tokens.

mod literal;

use std::fmt::Write;
use std::iter::Peekable;
use std::ops::Range;
use std::str::CharIndices;

use crate::diagnostic::{
    Code, Diagnostic, DiagnosticKind, ElseOf, Join, LiteralKind, MultilineDelimiterForm,
};
use crate::source::{LineIndex, Source, Span};
use crate::symbol::Symbol;
use literal::{BytePrefix, End, MultilineEnd, MultilinePiece};
pub(crate) use literal::{Float, raw_byte_prefix, raw_prefix, without_separators};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Ident(Symbol),
    /// A lone `_`, which only `let` and `for` accept (`_x` and `x_` are names).
    Underscore,
    /// An integer literal: its magnitude up to `u64::MAX`, or `None` when it exceeds `u64::MAX`.
    /// Its text as written is `source[token.span.range()]`.
    Int(Option<u64>),
    /// A float literal: its value, rounded to the nearest `f64`.
    Float(Float),
    /// A `char` literal, decoded.
    Char(char),
    /// A byte literal (`b'a'`), decoded.
    Byte(u8),
    /// A byte string literal (`b"..."`, `br"..."`, `br#"..."#`), decoded.
    ByteStr(Vec<u8>),
    /// A string literal without interpolation, decoded.
    Str(String),
    /// The text of a string literal up to its first interpolation, decoded. The interpolation's
    /// tokens follow, then a `StrMiddle` before each further interpolation and a `StrTail`.
    StrHead(String),
    /// The text between two interpolations, decoded.
    StrMiddle(String),
    /// The text after the last interpolation, decoded.
    StrTail(String),
    /// The text of a format spec, after its `:`; the token's span starts at the `:`.
    FormatSpec(String),
    Fn,
    Let,
    Mut,
    Var,
    /// A word that a later milestone gives meaning. The milestone that does so gives it its own
    /// variant and removes it from `keyword_or_ident`.
    Reserved(&'static str),
    Todo,
    If,
    Else,
    While,
    For,
    Loop,
    In,
    Return,
    Fail,
    Break,
    Continue,
    Struct,
    Move,
    Const,
    Enum,
    Interface,
    Extend,
    /// `type`, which starts an alias and an associated type.
    Type,
    Match,
    Is,
    NoneKw,
    SelfKw,
    /// `Self`, the type of the declaration around it.
    SelfType,
    True,
    False,
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    Shr,
    AndAnd,
    /// Bitwise and (`&`), and the separator of a bound's interface list.
    Amp,
    OrOr,
    Caret,
    Tilde,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    Bang,
    Eq,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Arrow,
    FatArrow,
    Pipe,
    Dot,
    DotDot,
    DotDotEq,
    LBracket,
    RBracket,
    Semicolon,
    At,
    Question,
    QuestionDot,
    QuestionQuestion,
    Newline,
    Eof,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) span: Span,
}

// This size holds only on 64-bit targets: `TokenKind` holds `String`s, sized by the pointer width.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Token>() == 40, "a token should be 40 bytes");

impl Token {
    /// An empty `Newline` token is a line break that ends a statement; a `;` gives one with text.
    pub(crate) fn is_line_break(&self) -> bool {
        self.kind == TokenKind::Newline && self.span.range().is_empty()
    }
}

impl TokenKind {
    /// The variant name, as `--emit tokens` prints it.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            TokenKind::Ident(_) => "Ident",
            TokenKind::Underscore => "Underscore",
            TokenKind::Int(_) => "Int",
            TokenKind::Float(_) => "Float",
            TokenKind::Char(_) => "Char",
            TokenKind::Byte(_) => "Byte",
            TokenKind::ByteStr(_) => "ByteStr",
            TokenKind::Str(_) => "Str",
            TokenKind::StrHead(_) => "StrHead",
            TokenKind::StrMiddle(_) => "StrMiddle",
            TokenKind::StrTail(_) => "StrTail",
            TokenKind::FormatSpec(_) => "FormatSpec",
            TokenKind::Fn => "Fn",
            TokenKind::Let => "Let",
            TokenKind::Mut => "Mut",
            TokenKind::Var => "Var",
            TokenKind::Reserved(_) => "Reserved",
            TokenKind::Todo => "Todo",
            TokenKind::If => "If",
            TokenKind::Else => "Else",
            TokenKind::While => "While",
            TokenKind::For => "For",
            TokenKind::Loop => "Loop",
            TokenKind::In => "In",
            TokenKind::Return => "Return",
            TokenKind::Fail => "Fail",
            TokenKind::Break => "Break",
            TokenKind::Continue => "Continue",
            TokenKind::Struct => "Struct",
            TokenKind::Move => "Move",
            TokenKind::Const => "Const",
            TokenKind::Enum => "Enum",
            TokenKind::Interface => "Interface",
            TokenKind::Extend => "Extend",
            TokenKind::Type => "Type",
            TokenKind::Match => "Match",
            TokenKind::Is => "Is",
            TokenKind::NoneKw => "NoneKw",
            TokenKind::SelfKw => "SelfKw",
            TokenKind::SelfType => "SelfType",
            TokenKind::True => "True",
            TokenKind::False => "False",
            TokenKind::Plus => "Plus",
            TokenKind::Minus => "Minus",
            TokenKind::Star => "Star",
            TokenKind::StarStar => "StarStar",
            TokenKind::Slash => "Slash",
            TokenKind::Percent => "Percent",
            TokenKind::PlusEq => "PlusEq",
            TokenKind::MinusEq => "MinusEq",
            TokenKind::StarEq => "StarEq",
            TokenKind::SlashEq => "SlashEq",
            TokenKind::PercentEq => "PercentEq",
            TokenKind::EqEq => "EqEq",
            TokenKind::NotEq => "NotEq",
            TokenKind::Lt => "Lt",
            TokenKind::Le => "Le",
            TokenKind::Gt => "Gt",
            TokenKind::Ge => "Ge",
            TokenKind::Shl => "Shl",
            TokenKind::Shr => "Shr",
            TokenKind::AndAnd => "AndAnd",
            TokenKind::Amp => "Amp",
            TokenKind::OrOr => "OrOr",
            TokenKind::Caret => "Caret",
            TokenKind::Tilde => "Tilde",
            TokenKind::AmpEq => "AmpEq",
            TokenKind::PipeEq => "PipeEq",
            TokenKind::CaretEq => "CaretEq",
            TokenKind::ShlEq => "ShlEq",
            TokenKind::ShrEq => "ShrEq",
            TokenKind::Bang => "Bang",
            TokenKind::Eq => "Eq",
            TokenKind::LParen => "LParen",
            TokenKind::RParen => "RParen",
            TokenKind::LBrace => "LBrace",
            TokenKind::RBrace => "RBrace",
            TokenKind::Comma => "Comma",
            TokenKind::Colon => "Colon",
            TokenKind::Arrow => "Arrow",
            TokenKind::FatArrow => "FatArrow",
            TokenKind::Pipe => "Pipe",
            TokenKind::Dot => "Dot",
            TokenKind::DotDot => "DotDot",
            TokenKind::DotDotEq => "DotDotEq",
            TokenKind::LBracket => "LBracket",
            TokenKind::RBracket => "RBracket",
            TokenKind::Semicolon => "Semicolon",
            TokenKind::At => "At",
            TokenKind::Question => "Question",
            TokenKind::QuestionDot => "QuestionDot",
            TokenKind::QuestionQuestion => "QuestionQuestion",
            TokenKind::Newline => "Newline",
            TokenKind::Eof => "Eof",
        }
    }
}

impl TokenKind {
    /// How a diagnostic names the token: "`)`", "`x`", "end of line".
    pub(crate) fn describe(&self) -> String {
        let text = match self {
            TokenKind::Ident(name) => name.as_str(),
            TokenKind::Underscore => "_",
            TokenKind::Int(_) => return "an integer literal".to_string(),
            TokenKind::Float(x) => return format!("`{x}`"),
            TokenKind::Char(c) => return format!("`{c:?}`"),
            TokenKind::Byte(_) => return "a byte literal".to_string(),
            TokenKind::ByteStr(_) => return "a byte string literal".to_string(),
            TokenKind::Str(_) | TokenKind::StrHead(_) => return "a string literal".to_string(),
            TokenKind::Fn => "fn",
            TokenKind::Let => "let",
            TokenKind::Mut => "mut",
            TokenKind::Var => "var",
            TokenKind::Reserved(word) => word,
            TokenKind::Todo => "todo",
            TokenKind::If => "if",
            TokenKind::Else => "else",
            TokenKind::While => "while",
            TokenKind::For => "for",
            TokenKind::Loop => "loop",
            TokenKind::In => "in",
            TokenKind::Return => "return",
            TokenKind::Fail => "fail",
            TokenKind::Break => "break",
            TokenKind::Continue => "continue",
            TokenKind::Struct => "struct",
            TokenKind::Move => "move",
            TokenKind::Const => "const",
            TokenKind::Enum => "enum",
            TokenKind::Interface => "interface",
            TokenKind::Extend => "extend",
            TokenKind::Type => "type",
            TokenKind::Match => "match",
            TokenKind::Is => "is",
            TokenKind::NoneKw => "None",
            TokenKind::SelfKw => "self",
            TokenKind::SelfType => "Self",
            TokenKind::True => "true",
            TokenKind::False => "false",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::StarStar => "**",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::PlusEq => "+=",
            TokenKind::MinusEq => "-=",
            TokenKind::StarEq => "*=",
            TokenKind::SlashEq => "/=",
            TokenKind::PercentEq => "%=",
            TokenKind::EqEq => "==",
            TokenKind::NotEq => "!=",
            TokenKind::Lt => "<",
            TokenKind::Le => "<=",
            TokenKind::Gt => ">",
            TokenKind::Ge => ">=",
            TokenKind::Shl => "<<",
            TokenKind::Shr => ">>",
            TokenKind::AndAnd => "&&",
            TokenKind::Amp => "&",
            TokenKind::OrOr => "||",
            TokenKind::Caret => "^",
            TokenKind::Tilde => "~",
            TokenKind::AmpEq => "&=",
            TokenKind::PipeEq => "|=",
            TokenKind::CaretEq => "^=",
            TokenKind::ShlEq => "<<=",
            TokenKind::ShrEq => ">>=",
            TokenKind::Bang => "!",
            TokenKind::Eq => "=",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBrace => "{",
            // A string piece after an interpolation starts at the `}` that ends it.
            TokenKind::RBrace | TokenKind::StrMiddle(_) | TokenKind::StrTail(_) => "}",
            TokenKind::Comma => ",",
            // A format spec starts at its `:`.
            TokenKind::Colon | TokenKind::FormatSpec(_) => ":",
            TokenKind::Arrow => "->",
            TokenKind::FatArrow => "=>",
            TokenKind::Pipe => "|",
            TokenKind::Dot => ".",
            TokenKind::DotDot => "..",
            TokenKind::DotDotEq => "..=",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::Semicolon => ";",
            TokenKind::At => "@",
            TokenKind::Question => "?",
            TokenKind::QuestionDot => "?.",
            TokenKind::QuestionQuestion => "??",
            TokenKind::Newline => return "end of line".to_string(),
            TokenKind::Eof => return "end of file".to_string(),
        };
        format!("`{text}`")
    }
}

type Chars<'a> = Peekable<CharIndices<'a>>;

/// An open bracket: its char (`(`, `[` or `{`) and where it stands.
type Open = (char, Span);

/// What the lexer makes of a source: the source, whose text the token spans index, its tokens,
/// which always end with `Eof`, a diagnostic for each error it recovered from, a warning for each
/// `;` it dropped, where each `//` comment starts, and where each line break is. Both lists are
/// in source order.
#[derive(Debug)]
pub(crate) struct Lexed<'src> {
    pub(crate) source: Source<'src>,
    pub(crate) tokens: Vec<Token>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) warnings: Vec<Diagnostic>,
    pub(crate) comments: Vec<usize>,
    pub(crate) breaks: Vec<usize>,
}

/// The tokens of `source`, or its first diagnostic: for tests that need source that lexes clean.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn lex_clean(source: &str) -> Result<Vec<Token>, Diagnostic> {
    let lexed = lex(source)?;
    match lexed.diagnostics.into_iter().next() {
        Some(d) => Err(d),
        None => Ok(lexed.tokens),
    }
}

/// `lex(text)` with every offset it holds, in the tokens, comments and breaks, moved up by
/// `base`, so that the spans of two texts never meet. A text with a base is the prelude, which
/// must lex without a diagnostic or a warning: the first of them is the error.
pub(crate) fn lex_at(text: &str, base: usize) -> Result<Lexed<'_>, Diagnostic> {
    let mut lexed = lex_inner(text, base != 0)?;
    if base == 0 {
        return Ok(lexed);
    }
    if let Some(d) = lexed.diagnostics.first().or_else(|| lexed.warnings.first()) {
        return Err(d.clone());
    }
    let moved = |at: Span| Span::new(at.start() + base, at.end() + base);
    for token in &mut lexed.tokens {
        token.span = moved(token.span);
    }
    for at in lexed.comments.iter_mut().chain(&mut lexed.breaks) {
        *at += base;
    }
    lexed.source = Source::new(text, base);
    Ok(lexed)
}

/// Lexes `source`, reporting every error it can continue after. `Err` holds the one diagnostic a
/// bracket error leaves: the first recoverable diagnostic, or the bracket error when there is none.
/// A bracket error after a literal that is not closed does not stop the lexer, because the
/// literal ate the closers: a closer pops down to the opener it matches, past brackets opened
/// before the literal only, a stray closer is dropped, and a bracket still open at the end of the
/// file is left to the parser.
/// A `;` that separates statements becomes a `Newline`, and a redundant one is dropped with a
/// warning (`separate`).
// `scripts/scaling.py` reads this function's instruction count.
#[inline(never)]
pub(crate) fn lex(source: &str) -> Result<Lexed<'_>, Diagnostic> {
    lex_inner(source, false)
}

#[inline(never)]
#[expect(
    clippy::too_many_lines,
    reason = "single character-dispatch loop for all lexer token families"
)]
fn lex_inner(source: &str, allow_hidden: bool) -> Result<Lexed<'_>, Diagnostic> {
    let (mut tokens, mut diagnostics) = (Vec::new(), Vec::new());
    let (mut comments, mut breaks) = (Vec::new(), Vec::new());
    let mut brackets = Brackets::default();
    let mut chars = source.char_indices().peekable();
    // `goes_on` is where the code starts that continues the line before the gap in front of it.
    let (mut first_on_line, mut goes_on) = (true, 0);
    // Where the last skipped text starts.
    let mut skipped = None;
    while let Some((start, c)) = chars.next() {
        let kind = match c {
            ' ' | '\t' | '\r' => continue,
            '\n' => {
                breaks.push(start);
                let (cut, consumed_multiline) = brackets.end_line(
                    start,
                    false,
                    source,
                    &mut chars,
                    &mut breaks,
                    &mut tokens,
                    &mut diagnostics,
                );
                skipped = cut.or(skipped);
                if consumed_multiline {
                    first_on_line = false;
                    continue;
                }
                first_on_line = true;
                // Look ahead only where a `Newline` would be pushed: the next newlines of a
                // blank run then find `Newline` last and skip it, so no gap is scanned twice.
                if start >= goes_on && ends_statement(source, &tokens, &mut brackets) {
                    if let Some(gap) = continues_line(source, start, &tokens, &mut brackets) {
                        // The line breaks in the gap are not judged again.
                        goes_on = start + gap;
                    } else {
                        // Empty, at the line end: a span over `\n` renders as a two-line range,
                        // and one at `\n` after `\r` sits a column too far right.
                        let end = start - usize::from(source[..start].ends_with('\r'));
                        tokens.push(newline(Span::new(end, end)));
                        brackets.count(false);
                    }
                }
                continue;
            }
            '/' if chars.next_if(|&(_, n)| n == '/').is_some() => {
                let (cut, consumed_multiline) = brackets.comment(
                    start,
                    source,
                    &mut chars,
                    &mut breaks,
                    &mut tokens,
                    &mut diagnostics,
                );
                skipped = cut.or(skipped);
                comments.push(start);
                if consumed_multiline {
                    first_on_line = false;
                } else {
                    while chars.next_if(|&(_, n)| n != '\n').is_some() {}
                }
                continue;
            }
            c if c.is_ascii_alphabetic() || c == '_' || (allow_hidden && c == '$') => {
                if c == 'r'
                    && let Some((hashes, is_multiline)) = raw_prefix(source, start)
                {
                    // Consume hashes and opening quote(s).
                    let open_len = 1 + hashes + if is_multiline { 3 } else { 1 };
                    for _ in 0..open_len - 1 {
                        chars.next();
                    }
                    let open = Span::new(start, start + open_len);
                    if is_multiline {
                        let (kind, cut) = brackets.multiline_string(
                            source,
                            start,
                            open,
                            true,
                            hashes,
                            false,
                            &mut chars,
                            &mut breaks,
                            &mut tokens,
                            &mut diagnostics,
                        );
                        skipped = cut.or(skipped);
                        let Some(kind) = kind else { continue };
                        kind
                    } else {
                        let text = literal::raw_single_line(
                            source,
                            open,
                            &mut chars,
                            hashes,
                            &mut diagnostics,
                        );
                        TokenKind::Str(text)
                    }
                } else if c == 'b'
                    && let Some(prefix) = literal::byte_prefix(source, start)
                {
                    match prefix {
                        BytePrefix::Byte => {
                            chars.next();
                            literal::byte_literal(source, start, &mut chars, &mut diagnostics)
                        }
                        BytePrefix::ByteStr => {
                            chars.next();
                            literal::byte_string(
                                source,
                                Span::new(start, start + 2),
                                &mut chars,
                                &mut diagnostics,
                            )
                        }
                        BytePrefix::RawByteStr { hashes } => {
                            let open_len = 2 + hashes + 1;
                            for _ in 0..open_len - 1 {
                                chars.next();
                            }
                            literal::raw_byte_string(
                                source,
                                Span::new(start, start + open_len),
                                &mut chars,
                                hashes,
                                &mut diagnostics,
                            )
                        }
                        BytePrefix::MultilineByteStr { hashes, open_len } => {
                            for _ in 0..open_len - 1 {
                                chars.next();
                            }
                            diagnostics.push(
                                DiagnosticKind::MultilineStringDelimiter {
                                    form: MultilineDelimiterForm::ByteString,
                                    at: Span::new(start, start + open_len),
                                }
                                .into(),
                            );
                            let _ = literal::scan_to_multiline_close(
                                source,
                                &mut chars,
                                &mut breaks,
                                hashes,
                            );
                            TokenKind::ByteStr(Vec::new())
                        }
                    }
                } else {
                    let end = take_while(&mut chars, source, |c| {
                        c.is_ascii_alphanumeric() || c == '_'
                    });
                    keyword_or_ident(&source[start..end])
                }
            }
            c if c.is_ascii_digit() || c == '\'' => {
                literal::token(source, start, &mut chars, &mut diagnostics, &tokens)
            }
            '"' if source[start..].starts_with("\"\"\"") => {
                chars.next();
                chars.next();
                let open = Span::new(start, start + 3);
                let (kind, cut) = brackets.multiline_string(
                    source,
                    start,
                    open,
                    false,
                    0,
                    false,
                    &mut chars,
                    &mut breaks,
                    &mut tokens,
                    &mut diagnostics,
                );
                skipped = cut.or(skipped);
                let Some(kind) = kind else { continue };
                kind
            }
            // A `}` that closes no bracket opened in an interpolation ends it, and the literal's
            // text goes on after it. A `:` that ends its expression starts a format spec.
            '"' | '}' | ':' if c == '"' || brackets.at_end() => {
                let (kind, cut) = brackets.string(
                    source,
                    start,
                    &mut chars,
                    &mut breaks,
                    &mut tokens,
                    &mut diagnostics,
                );
                // The rest of the line is lost in the literal, as in a skip.
                skipped = cut.or(skipped);
                let Some(kind) = kind else { continue };
                kind
            }
            '-' if matches!(chars.peek(), Some(&(_, ' ' | '\t')))
                && before_semicolons(&tokens, brackets.trailing_semicolons)
                    .is_some_and(|t| t.kind == TokenKind::Newline) =>
            {
                let at = Span::new(start, start + 1);
                if !after_skip(source, &tokens, &brackets, skipped) {
                    diagnostics.push(DiagnosticKind::LeadingBinaryMinus { at }.into());
                }
                TokenKind::Minus
            }
            _ => {
                if let Some(kind) = symbol(c, &mut chars) {
                    kind
                } else {
                    diagnostics.push(unexpected(c, start));
                    skipped = Some(start);
                    continue;
                }
            }
        };
        let span_end = trim_line_end(
            source,
            start,
            chars.peek().map_or(source.len(), |&(i, _)| i),
        );
        let span = Span::new(start, span_end);
        // A `;` that separates statements does not end the line's start: the token after it is
        // the first one the source would have there without it.
        let separator = kind == TokenKind::Semicolon && brackets.in_block();
        if first_on_line {
            diagnostics.extend(brackets.line_start(source, &mut tokens, (&kind, span), skipped));
            first_on_line = separator;
        }
        match track_closer(&mut brackets, &kind, span, &diagnostics, &mut tokens) {
            Err(d) => return Err(first_or(diagnostics, d)),
            Ok(false) => continue,
            Ok(true) => {}
        }
        brackets.note(&kind, start, separator);
        tokens.push(Token { kind, span });
    }
    brackets.end_line(
        source.len(),
        true,
        source,
        &mut chars,
        &mut breaks,
        &mut tokens,
        &mut diagnostics,
    );
    if let Some((bracket, at)) = unclosed_at_end(&brackets.open, &diagnostics) {
        let next_item = (bracket == '{')
            .then(|| next_item_before_close(source, &tokens, at))
            .flatten();
        let unclosed = DiagnosticKind::UnclosedBracket {
            bracket,
            at,
            next_item,
        };
        return Err(first_or(diagnostics, unclosed.into()));
    }
    if ends_statement(source, &tokens, &mut brackets) {
        tokens.push(newline(Span::new(source.len(), source.len())));
    }
    let warnings = separate(source, &mut tokens, &brackets.separators);
    tokens.push(eof(&tokens));
    Ok(Lexed {
        source: Source::new(source, 0),
        tokens,
        diagnostics,
        warnings,
        comments,
        breaks,
    })
}

/// What becomes of the first `;` of a run.
enum Judgement {
    Separator,
    Redundant,
    /// Redundant, but it ends a statement that its removal would keep open: no fix.
    Joined,
    Kept,
}

/// Judges each `;` in `separators`, those that `lex` found in statement context: a separator
/// becomes a `Newline` with the `;`'s span, a redundant one is dropped with a W0007, and any
/// other stays for the parser to report. Removing a redundant `;` leaves tokens that the parser
/// reads the same, so its fix is safe. A `;` first on its line after an unfinished statement has
/// no fix, because it ends a statement that the removal would keep open. A `;` after `{` is not
/// that case: it keeps its fix. Beside a syntax error, `sound_fixes` judges the fix. Without a `;`
/// in a block, there is nothing to judge.
fn separate(source: &str, tokens: &mut Vec<Token>, separators: &[Separator]) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    if separators.is_empty() {
        return warnings;
    }
    let mut statements = Statements::default();
    let mut indices = 0..tokens.len();
    while let Some(i) = indices.next() {
        let start = tokens[i].span.start();
        let found = separators.binary_search_by_key(&start, |s| s.at);
        let (TokenKind::Semicolon, Ok(found)) = (&tokens[i].kind, found) else {
            continue;
        };
        let end = i + tokens[i..]
            .iter()
            .take_while(|t| t.kind == TokenKind::Semicolon)
            .count();
        // Every `;` after the first is redundant: it leaves the first its neighbours.
        let separator = &separators[found];
        let (redundant, joined) = match judge(source, tokens, i..end, separator, &mut statements) {
            Judgement::Separator => {
                tokens[i].kind = TokenKind::Newline;
                (i + 1, false)
            }
            Judgement::Redundant => (i, false),
            Judgement::Joined => (i, true),
            Judgement::Kept => (i + 1, false),
        };
        // Only blanks before the run: removing a `;` there must not widen the indentation.
        let line_start = source.as_bytes()[..start]
            .iter()
            .rev()
            .take_while(|&&b| b != b'\n')
            .all(|&b| b == b' ' || b == b'\t');
        warnings.extend((tokens[redundant..end].iter().enumerate()).map(|(k, t)| {
            redundant_semicolon(source, t.span, k == 0, line_start, k > 0 || !joined)
        }));
        indices.start = end;
    }
    let mut dropped = warnings.iter().map(Diagnostic::span).peekable();
    tokens.retain(|t| dropped.next_if_eq(&t.span).is_none());
    warnings
}

/// What becomes of the first `;` of `run`, a run of `;`s among `tokens`, in statement context.
/// `separator.between_items` is true when the run stands between top-level items, after a `fn`,
/// `class`, `struct`, `enum`, `interface` or `extend`. `separator.after_attr` is true when the run
/// directly follows the last token of a whole attribute. `statements` reads `tokens` forward to
/// tell whether a `>` or `??` before the run closes a type annotation. Such a token ends a
/// statement as at a line's end.
/// The rules, in order: a `.` after the run is a continuation unless the `;` is needed to end the
/// statement; a `;` that joins two lines into a different statement stays; a `;` first on its line
/// after an unfinished statement is `Joined`; a `;` next to a line break, a `{`, a `}`, an `else`
/// or an item that needs no separator is redundant.
fn judge(
    source: &str,
    tokens: &[Token],
    run: Range<usize>,
    separator: &Separator,
    statements: &mut Statements,
) -> Judgement {
    use TokenKind::{
        At, Const, Dot, Else, Enum, Extend, Fn, Gt, Interface, LBrace, Newline, QuestionDot,
        QuestionQuestion, RBrace, Shr, Struct, Type,
    };
    let (i, end) = (run.start, run.end);
    let (prev, next) = (i.checked_sub(1).map(|p| &tokens[p]), tokens.get(end));
    let first = tokens[i].span;
    let break_before = prev
        .is_none_or(|p| p.kind == Newline || source[p.span.end()..first.start()].contains('\n'));
    // A `{` that moved up may have popped the `Newline` after the run, so the source
    // between the run and `next` tells.
    let break_after = next
        .is_none_or(|n| n.kind == Newline || source[first.start()..n.span.start()].contains('\n'));
    let next = next.map(|n| &n.kind);
    // A `>` or `??` that closes a type annotation ends a statement, as at a line's end.
    // The last token of a whole attribute ends a statement for `;` only.
    let ends = separator.after_attr
        || can_end_statement(prev)
        || prev.is_some_and(|p| matches!(p.kind, Gt | Shr | QuestionQuestion))
            && statements.annotates_type(source, &tokens[..i]);
    if matches!(next, Some(Dot | QuestionDot)) {
        // Without the `;`, the line break before the `.` would continue the line.
        if ends && !break_before {
            Judgement::Separator
        } else {
            Judgement::Kept
        }
    } else if prev.is_some_and(|p| !ends && !matches!(p.kind, LBrace | Newline)) {
        // The `;` ends a statement that is still open at it. On the same line, the lines would
        // join into a different statement without it. At the start of a line, they join with or
        // without it, but the `;` still ends what the removal would keep open.
        if break_before {
            Judgement::Joined
        } else {
            Judgement::Kept
        }
    } else if next == Some(&Else)
        || break_before
        || break_after
        || prev.is_none_or(|p| p.kind == LBrace)
        || next == Some(&RBrace)
        || (separator.between_items
            && matches!(
                next,
                Some(At | Fn | Struct | Enum | Interface | Extend | Type | Const)
            ))
    {
        Judgement::Redundant
    } else if separator.between_items
        && prev.is_some_and(|p| p.kind != RBrace)
        && next == Some(&LBrace)
    {
        // The `;` cuts an item's header, and no item starts with `{`: as a separator,
        // the `;` would make the `{` a second error, after the one at the `;`
        // (`fn main(); { }`). After a `const` or an item's `}`, it separates.
        Judgement::Kept
    } else {
        Judgement::Separator
    }
}

/// The W0007 of the redundant `;` at `at`, the `first` of its run to be removed. Its fix leaves
/// a space when the `;`s it touches, with it, touch code on each side, so that removing them all
/// joins no two tokens. Of `;`s that touch, only the first removed leaves the space, so removing
/// them all leaves one. When `line_start`, only blanks come before its run on the line. Then each
/// `;` of the run also takes the blanks after it: each owns the blanks that follow it, so the edits
/// never overlap, and the line keeps its indentation, whichever fixes apply. When `fixable` is
/// false, the warning has no fix.
fn redundant_semicolon(
    source: &str,
    at: Span,
    first: bool,
    line_start: bool,
    fixable: bool,
) -> Diagnostic {
    let solid = |b: Option<&u8>| b.is_some_and(|b| !b.is_ascii_whitespace());
    let bytes = source.as_bytes();
    let before = at.start().checked_sub(1).and_then(|b| bytes.get(b));
    // Every `;` after a removed one in its run is removed too. The scan runs last, so only the
    // first `;` of touching ones makes it, which keeps a run of n `;`s linear, not quadratic.
    let space = (first || before != Some(&b';'))
        && solid(before)
        && solid(bytes[at.end()..].iter().find(|&&b| b != b';'));
    let blanks = if line_start {
        (bytes[at.end()..].iter())
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count()
    } else {
        0
    };
    let remove = Span::new(at.start(), at.end() + blanks);
    let remove = fixable.then_some(remove);
    DiagnosticKind::RedundantSemicolon { at, remove, space }.into()
}

/// An open interpolation of a string literal.
struct Frame {
    /// Where its `{` stands among the open brackets, so that no bracket opened in it outlives it.
    brace: usize,
    /// Where its literal's opening delimiter stands.
    open: Span,
    /// What kind of string literal this frame belongs to.
    kind: LiteralKind,
    /// Where its literal's first token stands among the tokens.
    token: usize,
    /// How many diagnostics came before its literal.
    before: usize,
    /// Deferred multiline pieces waiting for the closing `"""` to strip baseline indentation.
    pieces: Vec<MultilinePiece>,
}

/// The open brackets, and the open interpolations of string literals among them, innermost
/// last. An interpolation's `{` is a bracket, so a bracket opened in it closes before it.
#[derive(Default)]
struct Brackets {
    open: Vec<Open>,
    /// Where the latest `LiteralNotClosed` among the diagnostics starts, of those
    /// `track_closer` has read.
    literal: Option<usize>,
    /// How many diagnostics `track_closer` has read.
    read: usize,
    frames: Vec<Frame>,
    /// How many `;`s that separate statements end the tokens, as `in_block` says. A cut that
    /// shortens the tokens resets it.
    trailing_semicolons: usize,
    /// The `;`s that separate statements among the tokens, in source order. A cut leaves
    /// those in the literal it ends: no token starts there, so `separate` never finds them.
    separators: Vec<Separator>,
    /// Whether the top-level item so far is a `fn`, `class`, `enum`, `interface` or `extend`, which
    /// ends at its `}` and needs no separator before the next item, rather than a `const` or none.
    // shortcut: assumes no `fn` inside a const's value; revisit with function types or closures
    self_ending: bool,
    /// Where the tokens stand inside an `@name` or `@name(...)` attribute.
    attr: Attr,
    /// The statements the tokens end in, read forward.
    statements: Statements,
}

/// Position within an attribute (`@`, a word, `.` word pairs, and an optional balanced `( ... )`).
#[derive(Clone, Copy, Default)]
enum Attr {
    #[default]
    None,
    At,
    Name,
    Dot,
    /// Inside the attribute's argument list; holds the bracket depth including its opening `(`.
    Args(usize),
    Done,
}

impl Attr {
    /// Advances the attribute state for `kind` at bracket depth `depth` (after any open/close of
    /// `kind`). Returns true when `separator` follows a whole attribute.
    fn step(&mut self, kind: &TokenKind, depth: usize, separator: bool) -> bool {
        let was = *self;
        *self = match was {
            Attr::Args(open) if depth >= open => Attr::Args(open),
            Attr::Args(_) if *kind == TokenKind::RParen => Attr::Done,
            Attr::At | Attr::Dot if is_word(kind) => Attr::Name,
            Attr::Name if *kind == TokenKind::Dot => Attr::Dot,
            Attr::Name if *kind == TokenKind::LParen => Attr::Args(depth),
            _ if *kind == TokenKind::At => Attr::At,
            _ => Attr::None,
        };
        separator && matches!(was, Attr::Name | Attr::Done)
    }
}

/// Whether `kind` is an identifier, keyword, or reserved word.
pub(crate) fn is_word(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::Underscore
            | TokenKind::Fn
            | TokenKind::Let
            | TokenKind::Mut
            | TokenKind::Var
            | TokenKind::Reserved(_)
            | TokenKind::Todo
            | TokenKind::If
            | TokenKind::Else
            | TokenKind::While
            | TokenKind::For
            | TokenKind::Loop
            | TokenKind::In
            | TokenKind::Return
            | TokenKind::Fail
            | TokenKind::Break
            | TokenKind::Continue
            | TokenKind::Struct
            | TokenKind::Const
            | TokenKind::Enum
            | TokenKind::Interface
            | TokenKind::Extend
            | TokenKind::Type
            | TokenKind::Match
            | TokenKind::Is
            | TokenKind::NoneKw
            | TokenKind::SelfKw
            | TokenKind::SelfType
            | TokenKind::True
            | TokenKind::False
    )
}

/// A `;` that separates statements, which `separate` judges.
struct Separator {
    /// Where the `;` starts.
    at: usize,
    /// Whether it stands between top-level items, after a `fn`, `class`, `enum`, `interface` or
    /// `extend`.
    between_items: bool,
    /// Whether it directly follows the last token of a whole attribute.
    after_attr: bool,
}

/// The statements that the tokens read so far end in: one for each open bracket, innermost
/// last, so a block that closes gives back the statement around it as it was. A `>` at a line's
/// end, a `{` that starts a line, and a line break that may go on with an open bound list
/// (`continues_params`) ask about theirs.
/// Only the tokens since the last question are read, so none scans back to its statement's
/// start.
///
/// Only tokens up to the last code token are read. Every later change to the tokens is after
/// it: a line-start `{` removes the `Newline` before it, and a cut ends an interpolation, which
/// no line break or line start falls in.
#[derive(Default)]
struct Statements {
    read: usize,
    enclosing: Vec<Statement>,
    current: Statement,
    attr: Attr,
}

/// What a statement's tokens so far, outside its closed brackets, show.
#[derive(Clone, Copy, Default)]
struct Statement {
    /// Whether its first token is `fn`, `class`, `enum`, `interface` or `extend`; `None` before
    /// its first token.
    header: Option<bool>,
    /// After its last `:` or `->` that no `=` follows, how many more `>` than `<` there are;
    /// `None` when there is no such `:` or `->`.
    annotation: Option<isize>,
    /// How many tokens it has read so far, so the reader can tell the third.
    tokens: usize,
    /// Whether a bound list is open: a header's type-parameter list, or the bounds of a
    /// `type Item:`. A `<` that is the third token, after `fn`, `class`, `enum` or `interface` and
    /// a name, opens the first, and so does the second token of `extend<T>`; the `:` that is the
    /// third token of a statement that starts with `type` opens the second. Its names, `,`s, and
    /// a bound's `:` and `&` keep it open, and so do a bound's arguments: their `<` and `>`,
    /// `[ ]`, `?`, `Self` and `.`. A list's own `>` or any other token closes it. A bracket
    /// closes it before it is saved, so a statement given back at a `}` never has it.
    params: bool,
    /// How many `<` of a bound's arguments are open inside the list.
    nested: usize,
    /// Where its first token stands among the tokens. A bracket other than `{` keeps the
    /// statement around it going, so it shares that statement's start.
    start: usize,
    /// Whether it is inside a `( )`, `[ ]` or an interpolation of a statement, so a `}` in it is
    /// no end of an item.
    grouped: bool,
}

impl Statement {
    /// Counts a token of `kind` into the bound list that is open, and whether the list was open
    /// before it. A bound is a type, and the checker reports a bound that is no interface, so the
    /// list also stays open through arrays, optionals, `Self` and member types.
    fn keep_list_open(&mut self, kind: &TokenKind) -> bool {
        use TokenKind::{
            Arrow, Colon, Comma, Dot, Gt, Ident, LBracket, LParen, Lt, Move, Mut, QuestionQuestion,
            RBracket, RParen, Shr,
        };
        let opened = self.params;
        self.params = opened
            && match kind {
                Ident(_)
                | Comma
                | Colon
                | TokenKind::Amp
                | TokenKind::Pipe
                | Lt
                | LBracket
                | RBracket
                | LParen
                | RParen
                | Arrow
                | Mut
                | Move
                | Dot
                | TokenKind::Question
                | QuestionQuestion
                | TokenKind::SelfType => true,
                // The `>` that closes the list is not one of a bound's arguments.
                Gt => self.nested > 0,
                Shr => self.nested > 1,
                _ => false,
            };
        opened
    }

    /// Reads the `:` at `tokens[i]`: it starts the bounds of a `type Item:`, whose list it opens.
    fn open_bounds(&mut self, tokens: &[Token], i: usize, in_list: bool) {
        if !(in_list && self.nested == 0)
            && self.tokens == 3
            && matches!(tokens[i - 1].kind, TokenKind::Ident(_))
            && tokens[self.start].kind == TokenKind::Type
        {
            self.params = true;
        }
    }
}

impl Statements {
    /// The innermost statement after reading the tokens before `end`.
    #[expect(
        clippy::too_many_lines,
        reason = "single token-dispatch loop over statement layout transitions"
    )]
    fn read(&mut self, source: &str, tokens: &[Token], end: usize) -> Statement {
        use TokenKind::{
            Arrow, Colon, Eq, Ge, Gt, Ident, LBrace, LBracket, LParen, Loop, Lt, Newline, RBrace,
            RBracket, RParen, Semicolon, Shr, ShrEq, StrHead, StrTail,
        };
        for (i, t) in tokens.iter().enumerate().take(end).skip(self.read) {
            #[cfg(test)]
            JUDGED.set(JUDGED.get() + 1);
            // A line break ends an attribute outside its `( )` even with no `Newline`.
            // The next line's header or `type` starts a fresh statement.
            if !matches!(self.attr, Attr::None | Attr::Args(_))
                && source[tokens[i - 1].span.end()..t.span.start()].contains('\n')
            {
                self.attr = Attr::None;
                self.current = Statement {
                    start: i,
                    ..Statement::default()
                };
            }
            let s = &mut self.current;
            s.header = s.header.or(Some(matches!(
                t.kind,
                TokenKind::Fn
                    | TokenKind::Struct
                    | TokenKind::Enum
                    | TokenKind::Interface
                    | TokenKind::Extend
            )));
            s.tokens += 1;
            let opened_list = s.keep_list_open(&t.kind);
            match t.kind {
                // A block's statements start at its `{`. Inside `( )`, `[ ]` or an interpolation
                // the statement around it goes on, though no type annotation does.
                LBrace | LParen | LBracket | StrHead(_) => {
                    let header = if t.kind == LBrace { None } else { s.header };
                    self.enclosing.push(*s);
                    let start = if t.kind == LBrace { i + 1 } else { s.start };
                    self.current = Statement {
                        header,
                        start,
                        grouped: t.kind != LBrace,
                        ..Statement::default()
                    };
                }
                RBrace | RParen | RBracket | StrTail(_) => {
                    let around = self.enclosing.pop().unwrap_or_default();
                    // The `}` that ends the body of a `fn`, `class`, `enum`, `interface` or
                    // `extend` ends the item: the next item may start on the same line.
                    self.current =
                        if t.kind == RBrace && around.header == Some(true) && !around.grouped {
                            Statement {
                                start: i + 1,
                                ..Statement::default()
                            }
                        } else {
                            around
                        };
                }
                Newline | Semicolon => {
                    *s = Statement {
                        start: i + 1,
                        ..Statement::default()
                    };
                }
                Colon | Arrow => {
                    s.annotation = Some(0);
                    if t.kind == Colon {
                        s.open_bounds(tokens, i, opened_list);
                    }
                }
                // A `>=` after a type annotation closes it and starts its value. So does a loop
                // keyword: it follows a loop label's `:`, which is no annotation.
                Eq | Ge | ShrEq | TokenKind::While | TokenKind::For | Loop => {
                    // The first `=` of `type Item = ...` or `type P<T> = ...` starts the type of
                    // an associated type's choice or of an alias, as a `:` starts a type
                    // annotation. Without it, `type P<T> = Box<T>` would not end its line at `>`.
                    // An `=` inside `< ... >` is an associated type binding (`Item = T`), so keep
                    // the open annotation depth until `>` closes it.
                    if !(matches!(t.kind, Eq) && s.annotation.is_some_and(|a| a < 0)) {
                        let chooses = matches!(t.kind, Eq)
                            && s.annotation.is_none()
                            && tokens[s.start].kind == TokenKind::Type;
                        s.annotation = chooses.then_some(0);
                    }
                }
                Gt => {
                    s.annotation = s.annotation.map(|a| a + 1);
                    if s.params {
                        s.nested = s.nested.saturating_sub(1);
                    }
                }
                Shr => {
                    s.annotation = s.annotation.map(|a| a + 2);
                    if s.params {
                        s.nested = s.nested.saturating_sub(2);
                    }
                }
                Lt => {
                    s.annotation = s.annotation.map(|a| a - 1);
                    if s.params {
                        s.nested += 1;
                    } else {
                        s.params = s.header == Some(true)
                            && match tokens[i - 1].kind {
                                Ident(_) => s.tokens == 3,
                                TokenKind::Extend => s.tokens == 2,
                                _ => false,
                            };
                    }
                }
                _ => {}
            }
            self.attr
                .step(&t.kind, self.enclosing.len(), t.kind == Semicolon);
        }
        self.read = end;
        self.current
    }

    /// Whether the `>` or `??` that ends `tokens`, at a line's end, closes a type annotation: in
    /// its statement, a `:` or `->` has no `=` after it, and every `<` after that is closed
    /// (`b: Box<i64>`, `fn f() -> Box<i64>`). Anywhere else the `>` compares (`a >`), closes a
    /// header's type parameters before its `(` (`fn f<T>`), or an inner list of a type that
    /// goes on (`b: Pair<Box<i64>`), and the line goes on. This is the one place that decides
    /// it: every later reader sees a `Newline` or none.
    #[inline(never)]
    fn annotates_type(&mut self, source: &str, tokens: &[Token]) -> bool {
        self.read(source, tokens, tokens.len()).annotation == Some(0)
    }

    /// Whether the statement that `tokens` ends with, before the `Newline`s and `;`s after it,
    /// is a `fn`, `class` or `enum` header, where a `>` can only close type arguments, never
    /// compare.
    fn closes_header(&mut self, source: &str, tokens: &[Token]) -> bool {
        self.read(source, tokens, statement_end(tokens)).header == Some(true)
    }

    /// The statement that `tokens` ends with in a block, before any line break or `;` after it.
    /// It starts after the last line break or `;` that ended a statement, or after the `{` of its
    /// block. A break inside brackets or before a continuation never reached `tokens`, so a
    /// statement can span lines. A `;` inside `( )`, `[ ]` or an interpolation does not end it.
    fn last<'t>(&mut self, source: &str, tokens: &'t [Token]) -> &'t [Token] {
        let end = statement_end(tokens);
        &tokens[self.read(source, tokens, end).start..end]
    }
}

/// Where the statement that `tokens` ends with ends: before the `Newline`s and `;`s after it.
fn statement_end(tokens: &[Token]) -> usize {
    tokens
        .iter()
        .rposition(|t| {
            #[cfg(test)]
            BACK_SCANNED.set(BACK_SCANNED.get() + 1);
            !matches!(t.kind, TokenKind::Newline | TokenKind::Semicolon)
        })
        .map_or(0, |i| i + 1)
}

impl Brackets {
    /// Whether the innermost open bracket is a block's `{`, or there is none: a `;` here
    /// separates statements. An interpolation's `{` is not a block.
    fn in_block(&self) -> bool {
        // Without `at_end`, a `;` directly in an interpolation would be a separator.
        self.open.last().is_none_or(|&(c, _)| c == '{') && !self.at_end()
    }

    /// Whether a `}` ends the innermost interpolation: every bracket opened in it is closed.
    fn at_end(&self) -> bool {
        self.frames
            .last()
            .is_some_and(|f| f.brace + 1 == self.open.len())
    }

    /// Counts a token just pushed: a `;` that separates statements, or another token.
    fn count(&mut self, separator: bool) {
        self.trailing_semicolons = if separator {
            self.trailing_semicolons + 1
        } else {
            0
        };
    }

    /// Counts a token of `kind` that starts at `at`, about to be pushed, and notes it when it is a
    /// `;` that `separator` says separates statements.
    fn note(&mut self, kind: &TokenKind, at: usize, separator: bool) {
        if !matches!(self.attr, Attr::At | Attr::Dot) && self.open.is_empty() {
            match kind {
                TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Interface
                | TokenKind::Extend => self.self_ending = true,
                TokenKind::Const | TokenKind::Type => self.self_ending = false,
                _ => {}
            }
        }
        let after_attr = self.attr.step(kind, self.open.len(), separator);
        if separator {
            let between_items = self.open.is_empty() && self.self_ending && !after_attr;
            self.separators.push(Separator {
                at,
                between_items,
                after_attr,
            });
        }
        self.count(separator);
    }

    /// The layout error of the token `at`, which starts a line, unless text was `skipped` on the
    /// line above it. A `{` on its own line lexes as if written on the line above, so it pops the
    /// `Newline` before it. No other line-start error follows a `Newline`: each fires only inside
    /// `(` or `[`. That `Newline` sits before the line's `;`s, or is the last token when they are
    /// before it.
    fn line_start(
        &mut self,
        source: &str,
        tokens: &mut Vec<Token>,
        (kind, span): (&TokenKind, Span),
        skipped: Option<usize>,
    ) -> Option<Diagnostic> {
        let d = check_line_start(source, tokens, &self.open, &mut self.statements, kind, span)?;
        let at = tokens.len().checked_sub(self.trailing_semicolons + 1);
        if let Some(at) =
            at.filter(|&i| tokens.get(i).is_some_and(|t| t.kind == TokenKind::Newline))
        {
            tokens.remove(at);
        }
        (!after_skip(source, tokens, self, skipped)).then_some(d)
    }

    /// Ends every open interpolation at the line end or the end of the file at `at`, and returns
    /// `(cut_at, consumed_multiline)`.
    #[expect(
        clippy::too_many_arguments,
        reason = "cut recovery forwards source cursor and breaks to multiline close scanner"
    )]
    fn end_line(
        &mut self,
        at: usize,
        end_of_file: bool,
        source: &str,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<usize>, bool) {
        if !matches!(self.attr, Attr::Args(_)) {
            self.attr = Attr::None;
        }
        // A literal cut off before its first `{` is a frame whose brace is not open.
        let any_interp = self.frames.iter().any(|f| f.brace < self.open.len());
        let outer_multiline = self
            .frames
            .first()
            .is_some_and(|f| f.kind == LiteralKind::MultilineString);
        let d = |inner: &Frame, open_brackets: &[Open]| {
            if outer_multiline {
                if inner.brace < open_brackets.len() {
                    literal::not_closed(open_brackets[inner.brace].1, inner.kind, true, end_of_file)
                } else {
                    literal::not_closed(inner.open, inner.kind, false, end_of_file)
                }
            } else {
                literal::not_closed(inner.open, inner.kind, any_interp, end_of_file)
            }
        };
        self.cut(at, d, source, chars, breaks, tokens, diagnostics)
    }

    /// Ends every open interpolation at the comment at `at`, which takes the rest of the line, so
    /// no interpolation on it is closed. Returns `(cut_at, consumed_multiline)`.
    fn comment(
        &mut self,
        at: usize,
        source: &str,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<usize>, bool) {
        let d = |_: &Frame, _: &[Open]| {
            DiagnosticKind::CommentInInterpolation {
                at: Span::new(at, at + 2),
            }
            .into()
        };
        self.cut(at, d, source, chars, breaks, tokens, diagnostics)
    }

    /// Ends every open interpolation at `at` with the error `d` gives for the innermost frame.
    /// Returns `(Some(at), consumed_multiline)`, or `(None, false)` when no frame is open.
    #[expect(
        clippy::too_many_arguments,
        reason = "cut recovery forwards source cursor and breaks to multiline close scanner"
    )]
    fn cut(
        &mut self,
        at: usize,
        d: impl FnOnce(&Frame, &[Open]) -> Diagnostic,
        source: &str,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<usize>, bool) {
        let (Some(outer), Some(inner)) = (self.frames.first(), self.frames.last()) else {
            return (None, false);
        };
        let outer_brace = outer.brace;
        let outer_token = outer.token;
        let outer_before = outer.before;
        let outer_multiline = outer.kind == LiteralKind::MultilineString;
        let diag = d(inner, &self.open);
        unclosed(outer_before, diag, diagnostics);
        self.trailing_semicolons = 0;
        self.open.truncate(outer_brace);
        if matches!(self.attr, Attr::Args(open) if self.open.len() < open) {
            self.attr = Attr::None;
        }
        tokens.truncate(outer_token + 1);
        let mut consumed_multiline = false;
        if outer_multiline {
            let scan_end = literal::scan_to_multiline_close(source, chars, breaks, 0);
            consumed_multiline = true;
            if let Some(t) = tokens.get_mut(outer_token) {
                t.kind = TokenKind::Str(String::new());
                t.span = Span::new(
                    t.span.start(),
                    trim_line_end(source, t.span.start(), scan_end),
                );
            }
        } else if let Some(t) = tokens.get_mut(outer_token) {
            t.kind = TokenKind::Str(String::new());
        }
        self.frames.clear();
        (Some(at), consumed_multiline)
    }

    /// Reads a multiline string literal (raw or non-raw), or resumes one after an interpolation
    /// `}`.
    #[expect(
        clippy::too_many_arguments,
        reason = "multiline lexer state passes source cursor, breaks, delimiter config, and diagnostics"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "handles interpolation-nested rejection, opening check, scanning, and deferred dedent in one place"
    )]
    fn multiline_string(
        &mut self,
        source: &str,
        start: usize,
        open: Span,
        raw: bool,
        hashes: usize,
        resumed: bool,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<TokenKind>, Option<usize>) {
        if !resumed && !self.frames.is_empty() {
            diagnostics.push(
                DiagnosticKind::MultilineStringDelimiter {
                    form: MultilineDelimiterForm::Interpolation,
                    at: open,
                }
                .into(),
            );
            let _ = literal::scan_to_multiline_close(source, chars, breaks, hashes);
            return (Some(TokenKind::Str(String::new())), None);
        }
        let kind = if raw {
            LiteralKind::RawMultilineString
        } else {
            LiteralKind::MultilineString
        };
        let (frame_open, token, before, mut pieces) = if resumed {
            let f = self
                .frames
                .pop()
                .expect("resumed multiline string should have an open frame");
            self.open.pop();
            (f.open, f.token, f.before, f.pieces)
        } else {
            let before = diagnostics.len();
            if !literal::check_multiline_opening(
                source,
                chars,
                breaks,
                hashes,
                open,
                kind,
                diagnostics,
            ) {
                return (Some(TokenKind::Str(String::new())), Some(start));
            }
            (open, tokens.len(), before, Vec::new())
        };
        let piece_token = tokens.len();
        let (piece, end) = literal::multiline_text(
            source,
            chars,
            breaks,
            piece_token,
            raw,
            hashes,
            resumed,
            diagnostics,
        );
        pieces.push(piece);
        match end {
            MultilineEnd::Brace => {
                let brace = chars.peek().map_or(source.len(), |&(i, _)| i) - 1;
                self.open.push(('{', Span::new(brace, brace + 1)));
                self.frames.push(Frame {
                    brace: self.open.len() - 1,
                    open: frame_open,
                    kind,
                    token,
                    before,
                    pieces,
                });
                let tok_kind = if resumed {
                    TokenKind::StrMiddle(String::new())
                } else {
                    TokenKind::StrHead(String::new())
                };
                (Some(tok_kind), None)
            }
            MultilineEnd::Close {
                indent,
                indent_span,
            } => {
                let report_indent = diagnostics.len() == before;
                let (mut texts, indent_err) =
                    literal::dedent_pieces(&pieces, &indent, indent_span, report_indent);
                if let Some(d) = indent_err {
                    diagnostics.push(d);
                }
                let final_text = texts.pop().unwrap_or_default();
                for (p, text) in pieces.iter().zip(texts) {
                    if p.token < tokens.len()
                        && let TokenKind::StrHead(s) | TokenKind::StrMiddle(s) =
                            &mut tokens[p.token].kind
                    {
                        *s = text;
                    }
                }
                let tok_kind = if resumed {
                    TokenKind::StrTail(final_text)
                } else {
                    TokenKind::Str(final_text)
                };
                (Some(tok_kind), None)
            }
            MultilineEnd::Open => {
                self.frames.push(Frame {
                    brace: self.open.len(),
                    open: frame_open,
                    kind,
                    token,
                    before,
                    pieces,
                });
                let pushed = self.frames.first().is_some_and(|f| f.token < tokens.len());
                let (cut, _) = self.end_line(
                    start,
                    chars.peek().is_none(),
                    source,
                    chars,
                    breaks,
                    tokens,
                    diagnostics,
                );
                ((!pushed).then(|| TokenKind::Str(String::new())), cut)
            }
        }
    }

    /// The token of a string literal's text after its `"` at `start`, or after the `}` at
    /// `start` that ends an interpolation in it, and `start` when the text is not closed. A `{`
    /// that opens an interpolation pushes its frame and opens a bracket, and a literal that is
    /// not closed closes every frame, so that it is reported once. There is no token when that
    /// cut leaves an outer literal's token as the literal's one token. After a `:` at `start`,
    /// the token is a format spec's.
    fn string(
        &mut self,
        source: &str,
        start: usize,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<TokenKind>, Option<usize>) {
        if source[start..].starts_with(':') {
            return self.format_spec(source, start, chars, breaks, tokens, diagnostics);
        }
        let resumed = source[start..].starts_with('}');
        if resumed
            && self
                .frames
                .last()
                .is_some_and(|f| f.kind == LiteralKind::MultilineString)
        {
            return self.multiline_string(
                source,
                start,
                Span::new(start, start + 1),
                false,
                0,
                true,
                chars,
                breaks,
                tokens,
                diagnostics,
            );
        }
        let (open, token, before) = match self.frames.pop_if(|_| resumed) {
            // The `}` closes the interpolation's `{`.
            Some(f) => {
                self.open.pop();
                (f.open, f.token, f.before)
            }
            None => (Span::new(start, start + 1), tokens.len(), diagnostics.len()),
        };
        let (text, end) = literal::string_text(source, chars, diagnostics);
        let kind = match (&end, resumed) {
            (End::Brace, false) => TokenKind::StrHead(text),
            (End::Brace, true) => TokenKind::StrMiddle(text),
            (_, false) => TokenKind::Str(text),
            (_, true) => TokenKind::StrTail(text),
        };
        let frame = Frame {
            brace: self.open.len(),
            open,
            kind: LiteralKind::String,
            token,
            before,
            pieces: Vec::new(),
        };
        match end {
            End::Brace => {
                // The text ends just after its `{`.
                let brace = chars.peek().map_or(source.len(), |&(i, _)| i) - 1;
                self.open.push(('{', Span::new(brace, brace + 1)));
                self.frames.push(frame);
            }
            // The literal is the innermost frame while its end is reported.
            End::Open => {
                self.frames.push(frame);
                let pushed = self.frames.first().is_some_and(|f| f.token < tokens.len());
                let (cut, _) = self.end_line(
                    start,
                    chars.peek().is_none(),
                    source,
                    chars,
                    breaks,
                    tokens,
                    diagnostics,
                );
                return ((!pushed).then_some(kind), cut);
            }
            End::Quote => {}
        }
        (Some(kind), None)
    }

    /// The format spec after the `:` at `start`, which ends an interpolation's expression. A spec
    /// that a `"` or the line end cuts off leaves its literal unclosed and is not read: there is
    /// no token, and the rest of the line is lost in the literal.
    fn format_spec(
        &mut self,
        source: &str,
        start: usize,
        chars: &mut Chars<'_>,
        breaks: &mut Vec<usize>,
        tokens: &mut Vec<Token>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Option<TokenKind>, Option<usize>) {
        let Some(end) = spec_end(source, start) else {
            let outer_multiline = self
                .frames
                .first()
                .is_some_and(|f| f.kind == LiteralKind::MultilineString);
            if !outer_multiline {
                while chars.next_if(|&(_, c)| c != '\n').is_some() {}
            }
            let (cut, _) = self.end_line(
                start,
                chars.peek().is_none(),
                source,
                chars,
                breaks,
                tokens,
                diagnostics,
            );
            return (None, cut);
        };
        while chars.next_if(|&(i, _)| i < end).is_some() {}
        (
            Some(TokenKind::FormatSpec(source[start + 1..end].to_string())),
            None,
        )
    }
}

/// Shrinks `end` past trailing line breaks so a recovered token span never ends with `\n`.
fn trim_line_end(source: &str, start: usize, mut end: usize) -> usize {
    let bytes = source.as_bytes();
    while end > start && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

/// Reports `d`, an error that leaves a string literal without its end, unless an earlier error
/// in the literal is reported. The literal's errors are those after the first `before`
/// diagnostics. An error about a brace in its text yields to `d`, since the literal's end
/// decides what a brace means.
fn unclosed(before: usize, d: Diagnostic, diagnostics: &mut Vec<Diagnostic>) {
    let own = diagnostics.split_off(before);
    diagnostics.extend(
        own.into_iter()
            .filter(|e| !matches!(e.code(), Code::BraceInString | Code::EmptyInterpolation)),
    );
    if diagnostics.len() == before {
        diagnostics.push(d);
    }
}

/// The `Eof` after `tokens`: just after the last code, so "found end of file" points at its line.
fn eof(tokens: &[Token]) -> Token {
    let after_code = tokens
        .iter()
        .rfind(|t| t.kind != TokenKind::Newline)
        .map_or(0, |t| t.span.end());
    Token {
        kind: TokenKind::Eof,
        span: Span::new(after_code, after_code),
    }
}

/// The diagnostic a bracket error leaves, when no literal was left open before it: the first of
/// `diagnostics`, since a skip may have caused the bracket error, or else `bracket`.
fn first_or(diagnostics: Vec<Diagnostic>, bracket: Diagnostic) -> Diagnostic {
    diagnostics.into_iter().next().unwrap_or(bracket)
}

/// Whether text was `skipped` on the line of the last code token or after it. A line-start
/// diagnostic then reads text that recovery may have dropped, so it may be a consequence of the
/// skip's own diagnostic, and is not reported. In a block, a `;` is not code.
fn after_skip(source: &str, tokens: &[Token], brackets: &Brackets, skipped: Option<usize>) -> bool {
    let code = last_code(tokens, brackets.in_block());
    skipped.zip(code).is_some_and(|(s, code)| {
        // `None` when the skip comes after the code token.
        source
            .get(s..code.span.start())
            .is_none_or(|before| !before.contains('\n'))
    })
}

/// The offset in `rest` of the code after the line break at the start of `rest`, past
/// whitespace, blank lines and `//` comments.
fn next_code(rest: &str) -> usize {
    let mut code = rest;
    loop {
        // Only what the main loop skips: `trim_start` would also take Unicode whitespace.
        code = code.trim_start_matches([' ', '\t', '\r', '\n']);
        match code.strip_prefix("//") {
            Some(comment) => code = comment.split_once('\n').map_or("", |(_, after)| after),
            None => break,
        }
    }
    #[cfg(test)]
    LOOKED.set(LOOKED.get() + rest.len() - code.len());
    rest.len() - code.len()
}

/// The offset in `rest` of the code that continues the line break at the start of `rest`, past
/// the gap `next_code` finds. `ends_statement` judged that line break. The code is a `.` or
/// `?.`, or code that goes on with an open bound list (`continues_params`). `None` if code of
/// another kind follows.
fn continues_line(
    source: &str,
    start: usize,
    tokens: &[Token],
    brackets: &mut Brackets,
) -> Option<usize> {
    let rest = &source[start..];
    let gap = next_code(rest);
    let code = &rest[gap..];
    // `..` starts a range, not a continuation.
    let dot = code.starts_with('.') && !code.starts_with("..") || code.starts_with("?.");
    let arrow = code.starts_with("->") && brackets.trailing_semicolons == 0 && {
        let s = brackets.statements.read(source, tokens, tokens.len());
        matches!(brackets.statements.attr, Attr::None | Attr::Args(_))
            && (s.header == Some(true) || s.annotation.is_some())
    };
    (dot || arrow || continues_params(source, code, tokens, brackets)).then_some(gap)
}

/// The last token that is not a `Newline`, nor, in a block, a `;` that separates statements: the
/// token the source would end with without them.
fn last_code(tokens: &[Token], in_block: bool) -> Option<&Token> {
    tokens
        .iter()
        .rfind(|t| !(t.kind == TokenKind::Newline || in_block && t.kind == TokenKind::Semicolon))
}

/// The token before the last `trailing` tokens, which are `;`s that separate statements: the one
/// a line break there would follow without them. Found by indexing, so that a long run of `;`
/// lines costs no more than a short one.
fn before_semicolons(tokens: &[Token], trailing: usize) -> Option<&Token> {
    tokens.get(tokens.len().checked_sub(trailing + 1)?)
}

fn newline(span: Span) -> Token {
    Token {
        kind: TokenKind::Newline,
        span,
    }
}

/// Whether a line break here ends a statement: the token before the last `trailing` tokens, which
/// are `;`s that separate statements, can end one, and the innermost open bracket, if any, is a
/// block. A `;` is transparent, so `x;\n` ends a statement as `x\n` does, and `{;\n` does not.
/// A `>` or `??` ends one too when it closes a type annotation (`annotates_type`): `b: i64??`.
fn ends_statement(source: &str, tokens: &[Token], brackets: &mut Brackets) -> bool {
    let trailing = brackets.trailing_semicolons;
    let last = before_semicolons(tokens, trailing);
    brackets.open.last().is_none_or(|&(c, _)| c == '{')
        && (can_end_statement(last)
            || last.is_some_and(|t| {
                matches!(
                    t.kind,
                    TokenKind::Gt | TokenKind::Shr | TokenKind::QuestionQuestion
                )
            }) && brackets
                .statements
                .annotates_type(source, &tokens[..tokens.len() - trailing]))
}

/// Whether `code`, after a line break, goes on with the bound list open before it: a header's
/// type-parameter list, or the bounds of a `type Item:`. `code` goes on with it when it starts
/// with a name, or with `,`, `:`, `&` (not `&&`), `>` (not `>=`), `]` or `?`. An open list ends in
/// a name, or in the `>`, `]`, `?` or `Self` of a bound's arguments, so a line that ends in
/// anything else, a `;` too, stops the check before it reads the word or the statement.
fn continues_params(source: &str, code: &str, tokens: &[Token], brackets: &mut Brackets) -> bool {
    let Some(last) = tokens.last() else {
        return false;
    };
    if !matches!(
        last.kind,
        TokenKind::Ident(_)
            | TokenKind::Gt
            | TokenKind::Shr
            | TokenKind::RBracket
            | TokenKind::RParen
            | TokenKind::Question
            | TokenKind::QuestionQuestion
            | TokenKind::SelfType
    ) {
        return false;
    }
    let after_rparen = last.kind == TokenKind::RParen;
    let word = &code[..code
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(code.len())];
    let listed = code.starts_with([',', ':', ']', '?'])
        || code.starts_with('&') && !code.starts_with("&&") && !code.starts_with("&=")
        || code.starts_with('|') && !code.starts_with("||") && !code.starts_with("|=")
        || code.starts_with('>') && !code.starts_with(">=") && !code.starts_with(">>=")
        || !after_rparen
            && word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && keyword(word).is_none();
    listed
        && brackets
            .statements
            .read(source, tokens, tokens.len())
            .params
}

#[cfg(test)]
thread_local! {
    /// How many tokens `Statements::read` has read on this thread.
    static JUDGED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many tokens and bytes `line_of` and `Statements::last` have examined on this thread.
    static BACK_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many bytes `next_code` has looked through on this thread.
    static LOOKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `token` can end a statement (Go's rule).
fn can_end_statement(token: Option<&Token>) -> bool {
    use TokenKind::{
        Break, Byte, ByteStr, Char, Continue, False, Float, Ident, Int, NoneKw, Question, RBrace,
        RBracket, RParen, Return, SelfKw, SelfType, Str, StrTail, Todo, True, Underscore,
    };
    token.is_some_and(|t| {
        matches!(
            t.kind,
            Ident(_)
                | Underscore
                | Int(_)
                | Float(_)
                | Char(_)
                | Byte(_)
                | ByteStr(_)
                | Str(_)
                | StrTail(_)
                | True
                | False
                | Return
                | Todo
                | Break
                | Continue
                | NoneKw
                | SelfKw
                | SelfType
                | Question
                | RParen
                | RBracket
                | RBrace
        )
    })
}

/// Layout rules 2 and 3 where the parser cannot see them; `kind` starts a line.
/// A `{` only ever follows `fn …`, `if …`, `else`, `match …` or `while …` on its own line, so a
/// line-initial `{` after a token that could end a statement, after `else`, or after the `>`
/// of a `fn`, `class` or `enum` header's type arguments, breaks rule 2 at any depth; after a
/// `>` that compares, the `{` is its operand. Inside `( )` and `[ ]`, where no `Newline`
/// reaches the parser, so does a line-initial `else` (rule 3), and a line-initial `[` after a
/// token that could end a statement, which would silently index the line above.
fn check_line_start(
    source: &str,
    tokens: &[Token],
    open: &[Open],
    statements: &mut Statements,
    kind: &TokenKind,
    span: Span,
) -> Option<Diagnostic> {
    match kind {
        TokenKind::LBrace => {
            let in_block = open.last().is_none_or(|&(c, _)| c == '{');
            let code = last_code(tokens, in_block);
            match code {
                Some(code)
                    if can_end_statement(Some(code))
                        || matches!(code.kind, TokenKind::Else | TokenKind::Loop)
                        || matches!(code.kind, TokenKind::Gt | TokenKind::Shr)
                            && statements.closes_header(source, tokens) =>
                {
                    // Only a header takes the `{`: joining it to another statement almost never
                    // gives a valid one (`print(1) {`, `let x = 1 {`, `} {`). Inside `(` or `[`
                    // the moved `{` would still sit in the unclosed bracket.
                    let statement = match statements.last(source, tokens) {
                        // A loop label: the header starts after it.
                        [label, colon, header @ ..]
                            if matches!(label.kind, TokenKind::Ident(_))
                                && colon.kind == TokenKind::Colon =>
                        {
                            header
                        }
                        statement => statement,
                    };
                    let join = (in_block
                        && statement.first().is_some_and(is_header)
                        && header_awaits_brace(statement))
                    .then(|| Join {
                        gap: Span::new(code.span.end(), span.start()),
                        // The join deletes the gap, so a comment in it makes the join unsafe.
                        safe: header_awaits_brace(line_of(source, tokens, code))
                            && source[code.span.end()..span.start()].trim().is_empty(),
                    });
                    Some(DiagnosticKind::BraceOnNewLine { at: span, join }.into())
                }
                _ => None,
            }
        }
        TokenKind::LBracket
            if open.last().is_some_and(|&(c, _)| c != '{') && can_end_statement(tokens.last()) =>
        {
            Some(DiagnosticKind::BracketOnNewLine { at: span }.into())
        }
        TokenKind::Else
            if open.last().is_some_and(|&(c, _)| c != '{') && can_end_statement(tokens.last()) =>
        {
            // Only a `}` can take the `else`; the lexer cannot tell whether its `if` has one.
            let join = tokens
                .last()
                .filter(|t| t.kind == TokenKind::RBrace)
                .map(|brace| Join {
                    gap: Span::new(brace.span.end(), span.start()),
                    safe: false,
                });
            Some(
                DiagnosticKind::ElseOnNewLine {
                    at: span,
                    of: ElseOf::If,
                    join,
                }
                .into(),
            )
        }
        _ => None,
    }
}

/// The tokens on the line of `code`, up to the end of `tokens`.
fn line_of<'t>(source: &str, tokens: &'t [Token], code: &Token) -> &'t [Token] {
    let line = source.as_bytes()[..code.span.start()]
        .iter()
        .rposition(|&b| {
            #[cfg(test)]
            BACK_SCANNED.set(BACK_SCANNED.get() + 1);
            b == b'\n'
        })
        .map_or(0, |i| i + 1);
    // A scan back from the end reads only the tokens of the line and the gap after it, not the
    // tokens before the line.
    let from = tokens
        .iter()
        .rposition(|t| {
            #[cfg(test)]
            BACK_SCANNED.set(BACK_SCANNED.get() + 1);
            t.span.start() < line
        })
        .map_or(0, |i| i + 1);
    &tokens[from..]
}

/// Whether `t` starts a header, which takes a `{` at the end of its line.
fn is_header(t: &Token) -> bool {
    matches!(
        t.kind,
        TokenKind::Fn
            | TokenKind::Struct
            | TokenKind::Enum
            | TokenKind::Interface
            | TokenKind::Extend
            | TokenKind::If
            | TokenKind::Match
            | TokenKind::Else
            | TokenKind::While
            | TokenKind::For
            | TokenKind::Loop
    )
}

/// Whether `line`, the code before a `{` that starts a line, holds a header keyword that has no
/// `{` or `}` after it yet: the `{` then opens that header. A keyword before a `}` either has its
/// block already or sits in a closed one.
fn header_awaits_brace(line: &[Token]) -> bool {
    line.iter()
        .rev()
        .find_map(|t| match t.kind {
            TokenKind::LBrace | TokenKind::RBrace => Some(false),
            _ => is_header(t).then_some(true),
        })
        .unwrap_or(false)
}

/// The innermost bracket still open at the end of the file, unless a literal was not closed: it
/// may be one whose closer the literal ate, and its error is already reported.
fn unclosed_at_end(open: &[Open], diagnostics: &[Diagnostic]) -> Option<Open> {
    open.last()
        .copied()
        .filter(|_| !after_unclosed_literal(diagnostics))
}

/// The first top-level item keyword after an unclosed `{` at `at` that starts its own line at or
/// outside the opener's indentation. Indented methods inside a struct/enum/interface/extend body
/// are deeper than the opener and skipped. Scans only each inter-token gap so the walk stays
/// linear in `source.len()`.
fn next_item_before_close(source: &str, tokens: &[Token], at: Span) -> Option<Span> {
    let bytes = source.as_bytes();
    let open_line_start = bytes[..at.start()]
        .iter()
        .rposition(|&b| {
            #[cfg(test)]
            BACK_SCANNED.set(BACK_SCANNED.get() + 1);
            b == b'\n'
        })
        .map_or(0, |nl| nl + 1);
    let open_indent = bytes[open_line_start..at.start()]
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    let mut prev_end = at.end();
    for token in tokens {
        if token.span.start() <= at.end() || token.kind == TokenKind::Newline {
            continue;
        }
        let gap_start = prev_end.min(token.span.start());
        let gap = &bytes[gap_start..token.span.start()];
        prev_end = prev_end.max(token.span.end());
        if !matches!(
            token.kind,
            TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Interface
                | TokenKind::Extend
                | TokenKind::Const
                | TokenKind::Type
        ) {
            continue;
        }
        if let Some(nl) = gap.iter().rposition(|&b| {
            #[cfg(test)]
            BACK_SCANNED.set(BACK_SCANNED.get() + 1);
            b == b'\n'
        }) {
            let prefix = &gap[nl + 1..];
            if prefix.iter().all(|&b| b == b' ' || b == b'\t') && prefix.len() <= open_indent {
                return Some(token.span);
            }
        }
    }
    None
}

/// Whether a literal was not closed, as `diagnostics` say.
fn after_unclosed_literal(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|d| d.code() == Code::LiteralNotClosed)
}

/// Tracks the bracket `kind` at `span` (`track_bracket`), and returns whether its token stays.
/// After a literal that is not closed, a closer pops down to its opener, and the brackets it pops
/// get a closer of no width before it, so that the tokens stay balanced. No closer pops past the
/// innermost interpolation's `{`.
fn track_closer(
    brackets: &mut Brackets,
    kind: &TokenKind,
    span: Span,
    diagnostics: &[Diagnostic],
    tokens: &mut Vec<Token>,
) -> Result<bool, Diagnostic> {
    let floor = brackets.frames.last().map_or(0, |f| f.brace + 1);
    let (literal, read) = (&mut brackets.literal, &mut brackets.read);
    // Read only for a closer that does not match, and only the diagnostics added since, so that
    // a source with many errors is not scanned once per token. `unclosed` drops diagnostics of
    // the literal it lexes only, before any closer after it, so the read ones stay.
    let recover = || {
        let new = diagnostics.get(*read..).unwrap_or_default();
        if let Some(d) = new.iter().rfind(|d| d.code() == Code::LiteralNotClosed) {
            *literal = Some(d.span().start());
        }
        *read = diagnostics.len();
        literal.map(|at| (floor, at))
    };
    let Some(left) = track_bracket(&mut brackets.open, kind, span, recover)? else {
        return Ok(false);
    };
    for (bracket, _) in left.into_iter().rev() {
        let kind = match bracket {
            '(' => TokenKind::RParen,
            '[' => TokenKind::RBracket,
            _ => TokenKind::RBrace,
        };
        let at = Span::new(span.start(), span.start());
        tokens.push(Token { kind, span: at });
    }
    Ok(true)
}

/// Pushes an opening bracket onto `open`, or checks that a closing one matches the top. Returns
/// `None` when the token is dropped, else the brackets to close before it. When a closer does not
/// match and `recover` gives the lowest index of `open` that a closer may pop to and where the
/// latest literal that is not closed starts, the closer pops down to the nearest opener it
/// matches, and returns the openers above it, since the literal ate their closers. It ate none of
/// a bracket opened after it, so the closer of one is still an error. A closer with no such
/// opener is a stray: it is dropped, and the error was already reported.
fn track_bracket(
    open: &mut Vec<Open>,
    kind: &TokenKind,
    span: Span,
    recover: impl FnOnce() -> Option<(usize, usize)>,
) -> Result<Option<Vec<Open>>, Diagnostic> {
    let (closes, c) = match kind {
        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
            let c = match kind {
                TokenKind::LParen => '(',
                TokenKind::LBracket => '[',
                _ => '{',
            };
            open.push((c, span));
            return Ok(Some(Vec::new()));
        }
        TokenKind::RParen => ('(', ')'),
        TokenKind::RBracket => ('[', ']'),
        TokenKind::RBrace => ('{', '}'),
        _ => return Ok(Some(Vec::new())),
    };
    if let Some((o, _)) = open.last()
        && *o == closes
    {
        open.pop();
        return Ok(Some(Vec::new()));
    }
    if let Some((floor, literal)) = recover() {
        let found = open
            .iter()
            .rposition(|&(o, _)| o == closes)
            .filter(|&i| i >= floor);
        let eaten = open.last().is_some_and(|&(_, at)| at.start() < literal);
        if found.is_none() || eaten {
            return Ok(found.map(|i| open.split_off(i).split_off(1)));
        }
    }
    Err(DiagnosticKind::UnexpectedClosingBracket {
        bracket: c,
        at: span,
        opened: open.pop(),
    }
    .into())
}

/// One token per line, `line:col Kind text`; `Newline` and `Eof` print without text.
/// Inside multiline tokens, `\r\n` is normalized to `\n` to match `selfhost/lexer.sisu`.
pub(crate) fn dump(source: &str, tokens: &[Token]) -> String {
    let mut out = String::new();
    let lines = LineIndex::new(source);
    for t in tokens {
        let (line, col) = lines.line_col(source, t.span.start());
        write!(out, "{line}:{col} {}", t.kind.name())
            .expect("writing to a `String` should never fail");
        if !matches!(t.kind, TokenKind::Newline | TokenKind::Eof) {
            let text = &source[t.span.range()];
            if text.contains('\n') && text.contains("\r\n") {
                write!(out, " {}", text.replace("\r\n", "\n"))
                    .expect("writing to a `String` should never fail");
            } else {
                write!(out, " {text}").expect("writing to a `String` should never fail");
            }
        }
        out.push('\n');
    }
    out
}

/// Where the format spec whose `:` is at `colon` ends: at the `}` that ends the interpolation, or
/// `None` when a `"` or the line end cuts it off. A `{` in it opens a pair whose `}` is part of
/// the spec.
fn spec_end(source: &str, colon: usize) -> Option<usize> {
    let mut open = 0_usize;
    // Each byte searched for is ASCII, so it is never part of a longer char.
    for (i, b) in source.bytes().enumerate().skip(colon) {
        match b {
            b'"' | b'\n' => return None,
            b'{' => open += 1,
            b'}' if open == 0 => return Some(i),
            b'}' => open -= 1,
            _ => {}
        }
    }
    None
}

/// Consumes chars while `pred` holds and returns the byte offset after the last one.
fn take_while(chars: &mut Chars<'_>, source: &str, pred: fn(char) -> bool) -> usize {
    while chars.next_if(|&(_, c)| pred(c)).is_some() {}
    chars.peek().map_or(source.len(), |&(i, _)| i)
}

fn keyword_or_ident(text: &str) -> TokenKind {
    keyword(text).unwrap_or_else(|| TokenKind::Ident(Symbol::intern(text)))
}

/// The keyword that `text` spells, if any. It does not intern a name.
pub(crate) fn keyword(text: &str) -> Option<TokenKind> {
    Some(match text {
        "fn" => TokenKind::Fn,
        "let" => TokenKind::Let,
        "mut" => TokenKind::Mut,
        "var" => TokenKind::Var,
        "import" => TokenKind::Reserved("import"),
        "pub" => TokenKind::Reserved("pub"),
        "type" => TokenKind::Type,
        "struct" => TokenKind::Struct,
        "move" => TokenKind::Move,
        "test" => TokenKind::Reserved("test"),
        "todo" => TokenKind::Todo,
        "extern" => TokenKind::Reserved("extern"),
        "as" => TokenKind::Reserved("as"),
        "if" => TokenKind::If,
        "else" => TokenKind::Else,
        "while" => TokenKind::While,
        "for" => TokenKind::For,
        "loop" => TokenKind::Loop,
        "in" => TokenKind::In,
        "return" => TokenKind::Return,
        "fail" => TokenKind::Fail,
        "break" => TokenKind::Break,
        "continue" => TokenKind::Continue,
        "class" => TokenKind::Reserved("class"),
        "const" => TokenKind::Const,
        "enum" => TokenKind::Enum,
        "interface" => TokenKind::Interface,
        "extend" => TokenKind::Extend,
        "match" => TokenKind::Match,
        "is" => TokenKind::Is,
        "None" => TokenKind::NoneKw,
        "self" => TokenKind::SelfKw,
        "Self" => TokenKind::SelfType,
        "true" => TokenKind::True,
        "false" => TokenKind::False,
        "_" => TokenKind::Underscore,
        _ => return None,
    })
}

/// The operator or punctuation starting with `c`, consuming a second char when it has one.
fn symbol(c: char, chars: &mut Chars<'_>) -> Option<TokenKind> {
    use TokenKind::{
        Amp, AmpEq, AndAnd, Arrow, Bang, Caret, CaretEq, Colon, Comma, Dot, DotDot, DotDotEq, Eq,
        EqEq, FatArrow, Ge, Gt, LBrace, LBracket, LParen, Le, Lt, Minus, MinusEq, NotEq, OrOr,
        Percent, PercentEq, Pipe, PipeEq, Plus, PlusEq, QuestionDot, QuestionQuestion, RBrace,
        RBracket, RParen, Semicolon, Shl, ShlEq, Shr, ShrEq, Slash, SlashEq, Star, StarEq,
        StarStar, Tilde,
    };
    let q_before_range = c == '?'
        && matches!(chars.peek(), Some(&(_, '.')))
        && matches!(chars.clone().nth(1), Some((_, '.')));
    let mut eat = |want| chars.next_if(|&(_, n)| n == want).is_some();
    Some(match c {
        '+' if eat('=') => PlusEq,
        '+' => Plus,
        '-' if eat('=') => MinusEq,
        '-' if eat('>') => Arrow,
        '-' => Minus,
        '*' if eat('=') => StarEq,
        '*' if eat('*') => StarStar,
        '*' => Star,
        '/' if eat('=') => SlashEq,
        '/' => Slash,
        '%' if eat('=') => PercentEq,
        '%' => Percent,
        '=' if eat('=') => EqEq,
        '=' if eat('>') => FatArrow,
        '=' => Eq,
        '!' if eat('=') => NotEq,
        '!' => Bang,
        '<' if eat('<') => {
            if eat('=') {
                ShlEq
            } else {
                Shl
            }
        }
        '<' if eat('=') => Le,
        '<' => Lt,
        '>' if eat('>') => {
            if eat('=') {
                ShrEq
            } else {
                Shr
            }
        }
        '>' if eat('=') => Ge,
        '>' => Gt,
        '&' if eat('&') => AndAnd,
        '&' if eat('=') => AmpEq,
        '&' => Amp,
        '|' if eat('|') => OrOr,
        '|' if eat('=') => PipeEq,
        '|' => Pipe,
        '^' if eat('=') => CaretEq,
        '^' => Caret,
        '~' => Tilde,
        '(' => LParen,
        ')' => RParen,
        '{' => LBrace,
        '}' => RBrace,
        ',' => Comma,
        ':' => Colon,
        '.' if eat('.') => {
            if eat('=') {
                DotDotEq
            } else {
                DotDot
            }
        }
        '.' => Dot,
        '[' => LBracket,
        ']' => RBracket,
        ';' => Semicolon,
        '@' => TokenKind::At,
        '?' if !q_before_range && eat('.') => QuestionDot,
        '?' if eat('?') => QuestionQuestion,
        '?' => TokenKind::Question,
        _ => return None,
    })
}

fn unexpected(c: char, at: usize) -> Diagnostic {
    // The span covers the whole char: annotate-snippets panics off a char boundary.
    DiagnosticKind::UnexpectedCharacter {
        c,
        at: Span::new(at, at + c.len_utf8()),
    }
    .into()
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::diagnostic::Code;
    use crate::diagnostic::explanations::{apply_fix, fix_edits};
    use crate::source::{LineIndex, Span, line_col};

    /// The tokens of `src`, which lexes without a diagnostic.
    fn tokens(src: &str) -> Vec<Token> {
        lex_clean(src).expect("source lexes")
    }

    /// The diagnostics of `src`, which the lexer recovers from.
    fn recovered(src: &str) -> Vec<Diagnostic> {
        let lexed = lex(src).expect("the lexer recovers");
        assert!(!lexed.diagnostics.is_empty(), "{src} lexes clean");
        lexed.diagnostics
    }

    /// The one diagnostic of `src`, which stops the lexer.
    fn fatal(src: &str) -> Diagnostic {
        lex(src).expect_err("the lexer stops")
    }

    /// The one diagnostic of `src`, which the lexer recovers from.
    fn only(src: &str) -> Diagnostic {
        let ds = recovered(src);
        let [d] = <[Diagnostic; 1]>::try_from(ds).expect("one diagnostic");
        d
    }

    fn at(src: &str, d: &Diagnostic) -> (Code, usize, usize) {
        let (line, col) = line_col(src, d.span().start());
        (d.code(), line, col)
    }

    fn err(src: &str) -> (Code, usize, usize) {
        at(src, &only(src))
    }

    fn kinds(src: &str) -> Vec<TokenKind> {
        tokens(src)
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| *k != TokenKind::Newline)
            .collect()
    }

    fn ident(s: &str) -> TokenKind {
        TokenKind::Ident(Symbol::intern(s))
    }

    fn int(value: u64) -> TokenKind {
        TokenKind::Int(Some(value))
    }

    #[test]
    fn keywords_and_symbols() {
        use TokenKind::{Arrow, Colon, Eof, Fn, LBrace, LParen, RBrace, RParen};
        assert_eq!(
            kinds("fn f(a: i64) -> bool { a }"),
            [
                Fn,
                ident("f"),
                LParen,
                ident("a"),
                Colon,
                ident("i64"),
                RParen,
                Arrow,
                ident("bool"),
                LBrace,
                ident("a"),
                RBrace,
                Eof
            ]
        );
    }

    #[test]
    fn all_keywords() {
        use TokenKind::{Const, Else, Eof, False, Fn, If, Let, Mut, Return, True, Var, While};
        assert_eq!(
            kinds("fn let mut var const if else while return true false"),
            [
                Fn, Let, Mut, Var, Const, If, Else, While, Return, True, False, Eof
            ]
        );
    }

    #[test]
    fn reserved_words_should_lex_as_reserved_tokens() {
        use TokenKind::{Eof, Reserved};
        let words = ["import", "pub", "class", "test", "extern", "as"];
        let mut expected: Vec<_> = words.iter().map(|w| Reserved(w)).collect();
        expected.extend([
            ident("matches"),
            ident("type_"),
            ident("pubx"),
            ident("ask"),
            // `echo` was reserved for `dbg` and is an ordinary name now.
            ident("echo"),
            // `weak` is an ordinary name since classes went; `is` is a keyword.
            ident("weak"),
        ]);
        expected.push(Eof);
        assert_eq!(
            kinds(&format!(
                "{} matches type_ pubx ask echo weak",
                words.join(" ")
            )),
            expected
        );
        // `type` is a keyword since aliases.
        assert_eq!(kinds("type types"), [TokenKind::Type, ident("types"), Eof]);
        // `enum`, `match` and `is` are keywords now.
        assert_eq!(
            kinds("enum enums match matches is is_"),
            [
                TokenKind::Enum,
                ident("enums"),
                TokenKind::Match,
                ident("matches"),
                TokenKind::Is,
                ident("is_"),
                Eof
            ]
        );
    }

    #[test]
    fn move_should_lex_as_keyword() {
        assert_eq!(
            kinds("move moves"),
            [TokenKind::Move, ident("moves"), TokenKind::Eof]
        );
    }

    #[test]
    fn fail_should_lex_as_keyword() {
        assert_eq!(
            kinds("fail fails"),
            [TokenKind::Fail, ident("fails"), TokenKind::Eof]
        );
    }

    /// The place of a kind in the list of kinds. The `match` has no wildcard arm, so a new
    /// variant does not build until it has a place, and then a row in the file.
    fn slot(kind: &TokenKind) -> usize {
        match kind {
            TokenKind::Ident(_) => 0,
            TokenKind::Underscore => 1,
            TokenKind::Int(_) => 2,
            TokenKind::Float(_) => 3,
            TokenKind::Char(_) => 4,
            TokenKind::Str(_) => 5,
            TokenKind::StrHead(_) => 6,
            TokenKind::StrMiddle(_) => 7,
            TokenKind::StrTail(_) => 8,
            TokenKind::FormatSpec(_) => 9,
            TokenKind::Fn => 10,
            TokenKind::Let => 11,
            TokenKind::Mut => 12,
            TokenKind::Var => 13,
            TokenKind::Reserved(_) => 14,
            TokenKind::Todo => 15,
            TokenKind::If => 16,
            TokenKind::Else => 17,
            TokenKind::While => 18,
            TokenKind::For => 19,
            TokenKind::Loop => 20,
            TokenKind::In => 21,
            TokenKind::Return => 22,
            TokenKind::Break => 23,
            TokenKind::Continue => 24,
            TokenKind::Const => 25,
            TokenKind::Enum => 26,
            TokenKind::Interface => 27,
            TokenKind::Extend => 28,
            TokenKind::Type => 29,
            TokenKind::Match => 30,
            TokenKind::NoneKw => 31,
            TokenKind::SelfKw => 32,
            TokenKind::SelfType => 33,
            TokenKind::True => 34,
            TokenKind::False => 35,
            TokenKind::Plus => 36,
            TokenKind::Minus => 37,
            TokenKind::Star => 38,
            TokenKind::StarStar => 39,
            TokenKind::Slash => 40,
            TokenKind::Percent => 41,
            TokenKind::PlusEq => 42,
            TokenKind::MinusEq => 43,
            TokenKind::StarEq => 44,
            TokenKind::SlashEq => 45,
            TokenKind::PercentEq => 46,
            TokenKind::EqEq => 47,
            TokenKind::NotEq => 48,
            TokenKind::Lt => 49,
            TokenKind::Le => 50,
            TokenKind::Gt => 51,
            TokenKind::Ge => 52,
            TokenKind::AndAnd => 53,
            TokenKind::Amp => 54,
            TokenKind::OrOr => 55,
            TokenKind::Bang => 56,
            TokenKind::Eq => 57,
            TokenKind::LParen => 58,
            TokenKind::RParen => 59,
            TokenKind::LBrace => 60,
            TokenKind::RBrace => 61,
            TokenKind::Comma => 62,
            TokenKind::Colon => 63,
            TokenKind::Arrow => 64,
            TokenKind::FatArrow => 65,
            TokenKind::Pipe => 66,
            TokenKind::Dot => 67,
            TokenKind::DotDot => 68,
            TokenKind::DotDotEq => 69,
            TokenKind::LBracket => 70,
            TokenKind::RBracket => 71,
            TokenKind::Semicolon => 72,
            TokenKind::Question => 73,
            TokenKind::QuestionDot => 74,
            TokenKind::QuestionQuestion => 75,
            TokenKind::Newline => 76,
            TokenKind::Eof => 77,
            TokenKind::Struct => 78,
            TokenKind::Move => 79,
            TokenKind::At => 80,
            TokenKind::Caret => 81,
            TokenKind::Tilde => 82,
            TokenKind::Shl => 83,
            TokenKind::Shr => 84,
            TokenKind::AmpEq => 85,
            TokenKind::PipeEq => 86,
            TokenKind::CaretEq => 87,
            TokenKind::ShlEq => 88,
            TokenKind::ShrEq => 89,
            TokenKind::Byte(_) => 90,
            TokenKind::ByteStr(_) => 91,
            TokenKind::Fail => 92,
            TokenKind::Is => 93,
        }
    }

    /// How many kinds `slot` has.
    const KINDS: usize = 94;

    /// The file that the check of `selfhost/lexer.sisu` lexes holds a token of each kind and each
    /// reserved word, so that the check sees every one. The reserved words are listed by hand, as
    /// in `reserved_words_should_lex_as_reserved_tokens`: a newly reserved word goes into both
    /// lists and into the file.
    #[test]
    fn all_tokens_should_cover_every_token_kind() {
        let tokens = lex_clean(include_str!("../../tests/tokens/all_tokens.sisu"))
            .expect("all_tokens.sisu should lex without an error");
        let mut seen = [false; KINDS];
        for token in &tokens {
            seen[slot(&token.kind)] = true;
        }
        let missing: Vec<usize> = (0..KINDS).filter(|&i| !seen[i]).collect();
        assert!(
            missing.is_empty(),
            "all_tokens.sisu has no token of the kinds at these places of `slot`: {missing:?}"
        );
        for word in ["import", "pub", "class", "test", "extern", "as"] {
            assert!(
                tokens.iter().any(|t| t.kind == TokenKind::Reserved(word)),
                "all_tokens.sisu has no reserved word `{word}`"
            );
        }
    }

    #[test]
    fn pipe_and_range_tokens() {
        use TokenKind::{DotDot, DotDotEq, Eof, OrOr, Pipe};
        assert_eq!(
            kinds("a | b || c"),
            [ident("a"), Pipe, ident("b"), OrOr, ident("c"), Eof]
        );
        assert_eq!(kinds("a..=b"), [ident("a"), DotDotEq, ident("b"), Eof]);
        assert_eq!(kinds("a..b"), [ident("a"), DotDot, ident("b"), Eof]);
        assert_eq!(kinds("a ..= b"), [ident("a"), DotDotEq, ident("b"), Eof]);
    }

    /// A `|` cannot end a statement, so a line that ends with one continues onto the next.
    #[test]
    fn a_line_ending_in_a_pipe_continues() {
        use TokenKind::{Eof, FatArrow, Newline, Pipe};
        assert_eq!(
            tokens("A |\nB =>\n")
                .into_iter()
                .map(|t| t.kind)
                .collect::<Vec<_>>(),
            [ident("A"), Pipe, ident("B"), FatArrow, Eof]
        );
        // A `|` that starts the line follows a statement that ends.
        assert_eq!(
            tokens("A\n| B")
                .into_iter()
                .map(|t| t.kind)
                .collect::<Vec<_>>(),
            [ident("A"), Newline, Pipe, ident("B"), Newline, Eof]
        );
    }

    #[test]
    fn fat_arrow_is_one_token() {
        use TokenKind::{Eof, Eq, FatArrow, Gt, Newline};
        assert_eq!(kinds("a => b"), [ident("a"), FatArrow, ident("b"), Eof]);
        assert_eq!(kinds("a=>b"), [ident("a"), FatArrow, ident("b"), Eof]);
        assert_eq!(
            kinds("a = > b"),
            [ident("a"), Eq, Gt, ident("b"), Eof],
            "a gap splits the token"
        );
        // `=>` joins the next line, as a binary operator does, so no `Newline` follows it.
        assert_eq!(
            all_kinds("a =>\nb"),
            [ident("a"), FatArrow, ident("b"), Newline, Eof]
        );
    }

    #[test]
    fn todo_token() {
        use TokenKind::{Eof, Newline, Todo};
        assert_eq!(all_kinds("todo\ntodo"), [Todo, Newline, Todo, Newline, Eof]);
    }

    #[test]
    fn underscore_token() {
        use TokenKind::{Eof, Underscore};
        assert_eq!(
            kinds("_ _x x_"),
            [Underscore, ident("_x"), ident("x_"), Eof]
        );
    }

    #[test]
    fn break_and_continue_end_a_statement() {
        use TokenKind::{Break, Continue, Eof, Newline};
        assert_eq!(
            all_kinds("break\ncontinue"),
            [Break, Newline, Continue, Newline, Eof]
        );
    }

    #[test]
    fn optional_and_self_tokens_should_lex() {
        use TokenKind::{
            Colon, Dot, Eof, Let, Mut, NoneKw, Question, QuestionDot, QuestionQuestion, SelfKw,
        };
        assert_eq!(kinds("None self"), [NoneKw, SelfKw, Eof]);
        assert_eq!(kinds("x?.f"), [ident("x"), QuestionDot, ident("f"), Eof]);
        assert_eq!(
            kinds("x ?? y"),
            [ident("x"), QuestionQuestion, ident("y"), Eof]
        );
        assert_eq!(kinds("Tree??"), [ident("Tree"), QuestionQuestion, Eof]);
        assert_eq!(kinds("Tree? ?"), [ident("Tree"), Question, Question, Eof]);
        assert_eq!(kinds("a.b"), [ident("a"), Dot, ident("b"), Eof]);
        assert_eq!(
            all_kinds("mut next: Tree?\nlet"),
            [
                Mut,
                ident("next"),
                Colon,
                ident("Tree"),
                Question,
                TokenKind::Newline,
                Let,
                Eof
            ]
        );
    }

    /// `interface`, `extend` and `Self` are keywords, and `Self` is not `self`; a lone `&` is a
    /// token, and `&&` is still one.
    #[test]
    fn interface_extend_self_and_amp_should_lex_as_their_tokens() {
        use TokenKind::{Amp, AndAnd, Eof, Extend, Interface, SelfKw, SelfType};
        assert_eq!(
            kinds("interface extend Self self Selfish selfie extends"),
            [
                Interface,
                Extend,
                SelfType,
                SelfKw,
                ident("Selfish"),
                ident("selfie"),
                ident("extends"),
                Eof
            ]
        );
        assert_eq!(
            kinds("a & b && c"),
            [ident("a"), Amp, ident("b"), AndAnd, ident("c"), Eof]
        );
    }

    /// A line that ends in `Self` ends its statement, as one that ends in `self` does.
    #[test]
    fn self_type_should_end_a_statement() {
        use TokenKind::{Eof, Newline, SelfType};
        assert_eq!(
            all_kinds("Self\ny"),
            [SelfType, Newline, ident("y"), Newline, Eof]
        );
        // A requirement that ends in `Self` ends its line, so the next one parses.
        let src = "interface I {\n    fn a(self) -> Self\n    fn b(self)\n}";
        let kinds = all_kinds(src);
        let at = kinds.iter().position(|k| *k == SelfType);
        assert_eq!(at.and_then(|at| kinds.get(at + 1)), Some(&Newline));
        crate::parser::parse_ok(src);
    }

    #[test]
    fn none_and_self_end_a_statement() {
        use TokenKind::{Eof, Eq, Newline, NoneKw, SelfKw};
        assert_eq!(
            all_kinds("x = None\ny"),
            [ident("x"), Eq, NoneKw, Newline, ident("y"), Newline, Eof]
        );
        assert_eq!(
            all_kinds("self\ny"),
            [SelfKw, Newline, ident("y"), Newline, Eof]
        );
    }

    #[test]
    fn dot_and_question_dot_continue_a_line() {
        use TokenKind::{
            Dot, Else, Eof, Eq, If, LBrace, LParen, Let, Newline, QuestionDot, QuestionQuestion,
            RBrace, RParen,
        };
        assert_eq!(
            all_kinds("let t = a\n    .sum()"),
            [
                Let,
                ident("t"),
                Eq,
                ident("a"),
                Dot,
                ident("sum"),
                LParen,
                RParen,
                Newline,
                Eof
            ]
        );
        assert_eq!(
            all_kinds("a\r\n.b"),
            [ident("a"), Dot, ident("b"), Newline, Eof]
        );
        assert_eq!(
            all_kinds("a\r\n\r\n.b"),
            [ident("a"), Dot, ident("b"), Newline, Eof]
        );
        assert_eq!(all_kinds("a\n// c"), [ident("a"), Newline, Eof]);
        assert_eq!(
            all_kinds("a\n\n    // c\n    ?.b"),
            [ident("a"), QuestionDot, ident("b"), Newline, Eof]
        );
        assert_eq!(
            all_kinds("a\n?? b"),
            [
                ident("a"),
                Newline,
                QuestionQuestion,
                ident("b"),
                Newline,
                Eof
            ]
        );
        assert_eq!(all_kinds("a\n."), [ident("a"), Dot, Eof]);
        // Inside brackets: a block in parentheses, and parentheses alone.
        assert_eq!(
            all_kinds("f(if c {\n a\n .b\n } else { 0 })"),
            [
                ident("f"),
                LParen,
                If,
                ident("c"),
                LBrace,
                ident("a"),
                Dot,
                ident("b"),
                Newline,
                RBrace,
                Else,
                LBrace,
                int(0),
                RBrace,
                RParen,
                Newline,
                Eof
            ]
        );
        assert_eq!(
            all_kinds("(a\n.b)"),
            [LParen, ident("a"), Dot, ident("b"), RParen, Newline, Eof]
        );
    }

    #[test]
    fn all_operators() {
        use TokenKind::{
            AndAnd, Bang, Comma, Eof, Eq, EqEq, Ge, Gt, Le, Lt, Minus, MinusEq, NotEq, OrOr,
            Percent, PercentEq, Plus, PlusEq, Slash, SlashEq, Star, StarEq,
        };
        assert_eq!(
            kinds("+ - * / % += -= *= /= %= == != < <= > >= && || ! = ,"),
            [
                Plus, Minus, Star, Slash, Percent, PlusEq, MinusEq, StarEq, SlashEq, PercentEq,
                EqEq, NotEq, Lt, Le, Gt, Ge, AndAnd, OrOr, Bang, Eq, Comma, Eof
            ]
        );
    }

    #[test]
    fn star_star() {
        use TokenKind::{Eof, Eq, Star, StarEq, StarStar};
        assert_eq!(kinds("** * *="), [StarStar, Star, StarEq, Eof]);
        // `**=` is `**` and then `=`, which the parser skips.
        assert_eq!(kinds("**="), [StarStar, Eq, Eof]);
        assert_eq!(kinds("***"), [StarStar, Star, Eof]);
    }

    #[test]
    fn digit_separators() {
        assert_eq!(kinds("100_000"), [int(100_000), TokenKind::Eof]);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "test helper constructs a Float token from an f64 literal"
    )]
    fn float(value: f64) -> TokenKind {
        TokenKind::Float(Float {
            f64: value,
            f32: value as f32,
        })
    }

    /// Each literal is the nearest `f64` to its text; the expected values are Rust literals.
    #[test]
    fn float_literals() {
        for (src, expected) in [
            ("1.0", 1.0),
            ("0.5", 0.5),
            ("9.81", 9.81),
            ("6.674e-11", 6.674e-11),
            ("1.5E+3", 1500.0),
            ("1e9", 1e9),
            ("2e-3", 0.002),
            ("1_000.25", 1000.25),
            ("1e1_0", 1e10),
            ("0.1", 0.1),
            ("1e-400", 0.0),
        ] {
            assert_eq!(kinds(src), [float(expected), TokenKind::Eof], "{src}");
        }
    }

    /// A float literal is one token that spans all its text.
    #[test]
    fn float_literal_span() {
        let t = &tokens("1_0.5e+1_0")[0];
        assert_eq!((t.span.start(), t.span.end()), (0, 10));
    }

    /// A `.` belongs to a number only when a digit follows it, and a digit run right after a
    /// `.` or `?.` is an integer.
    #[test]
    fn dot_after_integer() {
        use TokenKind::{Dot, DotDot, Eof, LParen, QuestionDot, RParen};
        for (src, expected) in [
            ("0..n", vec![int(0), DotDot, ident("n"), Eof]),
            (
                "1.max(2)",
                vec![int(1), Dot, ident("max"), LParen, int(2), RParen, Eof],
            ),
            ("1.e5", vec![int(1), Dot, ident("e5"), Eof]),
            ("1._5", vec![int(1), Dot, ident("_5"), Eof]),
            ("t.0.1", vec![ident("t"), Dot, int(0), Dot, int(1), Eof]),
            ("a?.0", vec![ident("a"), QuestionDot, int(0), Eof]),
            (
                "a?.0.1",
                vec![ident("a"), QuestionDot, int(0), Dot, int(1), Eof],
            ),
            ("t.0e3", vec![ident("t"), Dot, int(0), ident("e3"), Eof]),
            ("1.5.max", vec![float(1.5), Dot, ident("max"), Eof]),
            ("1e5.max", vec![float(1e5), Dot, ident("max"), Eof]),
        ] {
            assert_eq!(kinds(src), expected, "{src}");
        }
    }

    #[test]
    fn question_before_range_should_lex_as_question_and_dot_dot() {
        // GIVEN `?` followed directly by `..` or `..=`
        use TokenKind::{DotDot, DotDotEq, Eof, Question};
        // WHEN the lexer tokenizes each source
        // THEN it emits `Question` followed by the range token instead of `QuestionDot`
        for (src, expected) in [
            ("a?..b", vec![ident("a"), Question, DotDot, ident("b"), Eof]),
            (
                "a?..=b",
                vec![ident("a"), Question, DotDotEq, ident("b"), Eof],
            ),
        ] {
            assert_eq!(kinds(src), expected, "{src}");
        }
    }

    /// Each error is at its text, which the last column measures; the lexer goes on after it.
    #[test]
    fn float_errors() {
        use Code::{DigitSeparator, ExponentNeedsDigits, FloatNeedsDigits, FloatOutOfRange};
        for (src, code, col, len) in [
            ("1.", FloatNeedsDigits, 2, 1),
            ("1. + 2", FloatNeedsDigits, 2, 1),
            ("f(1.)", FloatNeedsDigits, 4, 1),
            ("1.\n", FloatNeedsDigits, 2, 1),
            ("1_0.", FloatNeedsDigits, 4, 1),
            ("1e", ExponentNeedsDigits, 2, 1),
            ("1e+", ExponentNeedsDigits, 2, 2),
            ("1e-", ExponentNeedsDigits, 2, 2),
            ("1.5E", ExponentNeedsDigits, 4, 1),
            ("1.5e+ 2", ExponentNeedsDigits, 4, 2),
            ("1e400", FloatOutOfRange, 1, 5),
            ("1.5e+400", FloatOutOfRange, 1, 8),
            ("1_.5", DigitSeparator, 2, 1),
            ("1.5_", DigitSeparator, 4, 1),
            ("1e_5", DigitSeparator, 3, 1),
            ("1__0.5", DigitSeparator, 2, 1),
            ("1.5__0", DigitSeparator, 4, 1),
            ("1e5_", DigitSeparator, 4, 1),
            ("1e+_5", DigitSeparator, 4, 1),
        ] {
            let d = only(src);
            let (line, found_col) = line_col(src, d.span().start());
            assert_eq!(
                (d.code(), line, found_col, d.span().end() - d.span().start()),
                (code, 1, col, len),
                "{src}"
            );
        }
    }

    /// After an error the rest of the line lexes on, with a placeholder for the literal.
    #[test]
    fn a_float_error_leaves_a_placeholder() {
        use TokenKind::{Eof, Plus};
        for src in ["1. + 2", "1e + 2", "1e400 + 2", "1_.5 + 2"] {
            let lexed = lex(src).expect("the lexer recovers");
            let found: Vec<_> = lexed
                .tokens
                .into_iter()
                .map(|t| t.kind)
                .filter(|k| *k != TokenKind::Newline)
                .collect();
            assert_eq!(found, [int(0), Plus, int(2), Eof], "{src}");
        }
    }

    /// Only the dot's error is safe: it writes the `0` that is missing.
    #[test]
    fn float_dot_fix_is_safe() {
        for (src, fixed) in [("1.", "1.0"), ("1. + 2", "1.0 + 2"), ("12_3.", "12_3.0")] {
            let d = only(src);
            assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "{src}");
            assert_eq!(apply_fix(src, &d), fixed);
        }
        for src in ["1e", "1e400"] {
            assert!(fix_edits(&only(src)).is_none(), "{src}");
        }
    }

    /// A prefixed integer reads every letter as a digit, so there is no exponent in it.
    #[test]
    fn based_integers_should_have_no_exponent() {
        assert_eq!(kinds("0x1e5"), [int(0x1e5), TokenKind::Eof]);
    }

    #[test]
    fn double_underscore() {
        assert_eq!(err("1__0"), (Code::DigitSeparator, 1, 2));
    }

    #[test]
    fn trailing_underscore() {
        assert_eq!(err("100_"), (Code::DigitSeparator, 1, 4));
    }

    #[test]
    fn max_literal() {
        assert_eq!(
            kinds("9223372036854775807"),
            [int(9_223_372_036_854_775_807), TokenKind::Eof]
        );
    }

    /// Values up to `u64::MAX` lex as `Some(n)`; values above `u64::MAX` lex as `None` for the
    /// checker or parser to report E0009.
    #[test]
    fn min_magnitude_literal_should_lex_up_to_u64_max() {
        assert_eq!(kinds("9223372036854775808"), [int(1 << 63), TokenKind::Eof]);
        assert_eq!(
            kinds("18446744073709551615"),
            [int(u64::MAX), TokenKind::Eof]
        );
        assert_eq!(
            kinds("18446744073709551616"),
            [TokenKind::Int(None), TokenKind::Eof]
        );
    }

    #[test]
    fn bases() {
        let source = "0xFF 0xff 0b1010_0101 0o17 0x7FFF_FFFF_FFFF_FFFF 0";
        assert_eq!(
            kinds(source),
            [
                int(255),
                int(255),
                int(165),
                int(15),
                int(i64::MAX.cast_unsigned()),
                int(0),
                TokenKind::Eof
            ]
        );
    }

    /// As in decimal, magnitudes above `i64::MAX` lex in any base.
    #[test]
    fn min_magnitude_in_other_bases_should_lex_up_to_u64_max() {
        assert_eq!(
            kinds("0x8000_0000_0000_0000"),
            [int(1 << 63), TokenKind::Eof]
        );
        assert_eq!(
            kinds("0xFFFF_FFFF_FFFF_FFFF"),
            [int(u64::MAX), TokenKind::Eof]
        );
    }

    /// An integer literal is one token that spans exactly its text as written: its prefix, its
    /// digits and its separators. The parser and checker quote `source[span]`.
    #[test]
    fn base_literal_span() {
        for (src, want) in [
            ("0xFF", (0, 4)),
            ("100_000", (0, 7)),
            ("0b1010_0101", (0, 11)),
            ("0x8000_0000_0000_0000", (0, 21)),
            ("0xff", (0, 4)),
            ("0o17", (0, 4)),
            ("0x7FFF_FFFF_FFFF_FFFF", (0, 21)),
            ("x 1_0", (2, 5)),
        ] {
            let t = tokens(src)
                .into_iter()
                .find(|t| matches!(t.kind, TokenKind::Int(_)))
                .expect("the source has an integer literal");
            assert_eq!((t.span.start(), t.span.end()), want, "{src}");
        }
    }

    #[test]
    fn base_errors_should_report_bad_digits_and_separators() {
        use Code::{BasePrefixUpperCase, BasePrefixWithoutDigits, DigitOutsideBase};
        for (src, expected) in [
            ("0X1F", (BasePrefixUpperCase, 1, 1)),
            ("0B1", (BasePrefixUpperCase, 1, 1)),
            ("0O7", (BasePrefixUpperCase, 1, 1)),
            ("0x", (BasePrefixWithoutDigits, 1, 1)),
            ("0b", (BasePrefixWithoutDigits, 1, 1)),
            ("0o", (BasePrefixWithoutDigits, 1, 1)),
            ("0b102", (DigitOutsideBase, 1, 5)),
            ("0o9", (DigitOutsideBase, 1, 3)),
            ("0xFG", (DigitOutsideBase, 1, 4)),
            ("0x_FF", (Code::DigitSeparator, 1, 3)),
            ("0xFF_", (Code::DigitSeparator, 1, 5)),
        ] {
            assert_eq!(err(src), expected, "{src}");
        }
        assert_eq!(
            kinds("0x1_0000_0000_0000_0000"),
            [TokenKind::Int(None), TokenKind::Eof]
        );
        assert_eq!(
            kinds("0o2_000_000_000_000_000_000_000"),
            [TokenKind::Int(None), TokenKind::Eof]
        );
        let binary = format!("0b1{}", "0".repeat(64));
        assert_eq!(kinds(&binary), [TokenKind::Int(None), TokenKind::Eof]);
    }

    /// The upper case prefix is reported only when its fix would leave a clean literal.
    #[test]
    fn upper_case_prefix_should_yield_to_other_errors() {
        assert_eq!(err("0XG"), (Code::DigitOutsideBase, 1, 3));
        assert_eq!(err("0X"), (Code::BasePrefixWithoutDigits, 1, 1));
        assert_eq!(err("0B"), (Code::BasePrefixWithoutDigits, 1, 1));
        assert_eq!(err("0O"), (Code::BasePrefixWithoutDigits, 1, 1));
        assert_eq!(err("0X_1"), (Code::DigitSeparator, 1, 3));
        let d = only("0XFFFF_FFFF_FFFF_FFFF_F");
        assert_eq!(
            at("0XFFFF_FFFF_FFFF_FFFF_F", &d),
            (Code::BasePrefixUpperCase, 1, 1)
        );
        assert!(fix_edits(&d).is_some_and(|(safe, _)| !safe));
    }

    #[test]
    fn upper_case_prefix_fix_is_safe() {
        for (src, fixed) in [("0X1F", "0x1F"), ("0B1", "0b1"), ("0O7", "0o7")] {
            let d = only(src);
            assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "{src}");
            assert_eq!(apply_fix(src, &d), fixed);
        }
    }

    /// The parser takes only a name after a `.`, so no prefix change gives a clean program there.
    #[test]
    fn an_upper_case_prefix_after_a_dot_should_have_no_fix() {
        let too_large_binary = format!("x.0B{}", "1".repeat(68));
        for (row, src, col) in [
            ("too large hex", "x.0XFFFFFFFFFFFFFFFFFFFF", 3),
            ("too large binary", too_large_binary.as_str(), 3),
            ("too large octal", "x.0O7777777777777777777777777", 3),
            ("too large optional", "x?.0XFFFFFFFFFFFFFFFFFFFF", 4),
            ("too large with _", "x.0XFFFF_FFFF_FFFF_FFFF_FFFF", 3),
            ("small", "x.0X1", 3),
            ("optional", "x?.0X1", 4),
            ("min magnitude", "x.0X8000000000000000", 3),
        ] {
            let d = only(src);
            assert_eq!(at(src, &d), (Code::BasePrefixUpperCase, 1, col), "{row}");
            assert!(fix_edits(&d).is_none(), "{row}: no fix");
        }
        // The control: without a `.` the fix is safe.
        let d = only("0X1F");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "no dot");
    }

    /// A bare 2^63 does not parse, so lower-casing its prefix is unsafe; after a `-` it is right.
    #[test]
    fn upper_case_prefix_fix_at_min_magnitude_is_unsafe() {
        use crate::front_end::front_end;
        let literal = "0X8000_0000_0000_0000";
        let d = only(literal);
        assert!(fix_edits(&d).is_some_and(|(safe, _)| !safe));
        for (sign, parses) in [("", false), ("-", true)] {
            let src = format!("fn main() {{ let _ = {sign}{literal} }}");
            let fixed = apply_fix(&src, &only(&src));
            let clean = front_end(&fixed).1.is_empty();
            assert_eq!(clean, parses, "{fixed}");
        }
        // One below it is safe: the fixed literal parses anywhere.
        let d = only("0X7FFF_FFFF_FFFF_FFFF");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| safe));
    }

    /// A prefix letter after the `0` with a gap is an identifier, not a base.
    #[test]
    fn base_prefix_needs_no_gap() {
        assert_eq!(kinds("0 x"), [int(0), ident("x"), TokenKind::Eof]);
    }

    /// Digits right after a `.` or `?.` are a float's fraction or a field name, never an
    /// integer's value, so a run of them too large for one is the parser's to report.
    #[test]
    fn digits_after_a_dot_are_never_too_large() {
        for src in [
            ".9223372036854775809",
            "t.99999999999999999999999",
            "a?.9223372036854775809",
            "t.\n; 99999999999999999999999",
        ] {
            assert!(
                matches!(kinds(src)[..], [.., TokenKind::Int(_), TokenKind::Eof]),
                "{src}"
            );
        }
    }

    #[test]
    fn literal_too_large_should_lex_as_none_above_u64_max() {
        assert_eq!(
            kinds("9223372036854775809"),
            [int(9_223_372_036_854_775_809), TokenKind::Eof]
        );
        assert_eq!(
            kinds("99999999999999999999999"),
            [TokenKind::Int(None), TokenKind::Eof]
        );
    }

    fn chars(src: &str) -> Vec<char> {
        kinds(src)
            .into_iter()
            .filter_map(|k| match k {
                TokenKind::Char(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn char_literals() {
        assert_eq!(
            chars(r#"'a' 'ä' '😀' '{' '}' '\{' '\}' '\'' '"'"#),
            ['a', 'ä', '😀', '{', '}', '{', '}', '\'', '"']
        );
    }

    #[test]
    fn escapes() {
        assert_eq!(
            chars(
                r#"'\n' '\t' '\r' '\0' '\\' '\"' '\'' '\u{E4}' '\u{1F600}' '\u{D7FF}' '\u{E000}' '\u{10FFFF}'"#
            ),
            [
                '\n',
                '\t',
                '\r',
                '\0',
                '\\',
                '"',
                '\'',
                'ä',
                '😀',
                '\u{D7FF}',
                '\u{E000}',
                '\u{10FFFF}'
            ]
        );
    }

    /// Each error is at its escape, and the lexer goes on after the literal. An escape error
    /// beats a literal that is not closed. The last column is the source text the error covers.
    #[test]
    fn escape_errors() {
        use Code::{MalformedUnicodeEscape, NotScalarValue, UnknownEscape};
        for (src, expected, text) in [
            (r"'\q'", (UnknownEscape, 1, 2), r"\q"),
            ("'\\q\n", (UnknownEscape, 1, 2), r"\q"),
            ("'\\\u{200B}'", (UnknownEscape, 1, 2), "\\\u{200B}"),
            (r"'\u{}'", (MalformedUnicodeEscape, 1, 2), r"\u{}"),
            (
                r"'\u{1234567}'",
                (MalformedUnicodeEscape, 1, 2),
                r"\u{1234567}",
            ),
            (r"'\u{12'", (MalformedUnicodeEscape, 1, 2), r"\u{12"),
            (r"'\uE4'", (MalformedUnicodeEscape, 1, 2), r"\u"),
            (r"'\u{12G4}'", (MalformedUnicodeEscape, 1, 2), r"\u{12"),
            (r"'\u{D800}'", (NotScalarValue, 1, 2), r"\u{D800}"),
            (r"'\u{DFFF}'", (NotScalarValue, 1, 2), r"\u{DFFF}"),
            (r"'\u{110000}'", (NotScalarValue, 1, 2), r"\u{110000}"),
            (r"'ab\q'", (UnknownEscape, 1, 4), r"\q"),
        ] {
            let d = only(src);
            assert_eq!(at(src, &d), expected, "{src:?}");
            assert_eq!(&src[d.span().range()], text, "{src:?}");
        }
    }

    /// An unknown escape in a string literal gets an unsafe fix that assumes the `\` was meant as a
    /// backslash, and writes another one. In a `char` literal that would make two code points, so
    /// it gets none.
    #[test]
    fn unknown_escape_fix() {
        let d = only(r#""\q""#);
        assert_eq!(fix_edits(&d), Some((false, vec![(1, 1, "\\".to_string())])));
        assert_eq!(apply_fix(r#""\q""#, &d), r#""\\q""#);
        assert_eq!(fix_edits(&only(r"'\q'")), None);
    }

    #[test]
    fn char_literal_errors() {
        use Code::{LiteralNotClosed, NotOneCodePoint};
        for (src, expected) in [
            ("''", (NotOneCodePoint, 1, 1)),
            ("'ab'", (NotOneCodePoint, 1, 1)),
            ("'e\u{301}'", (NotOneCodePoint, 1, 1)),
            ("'a\n", (LiteralNotClosed, 1, 1)),
            ("'a", (LiteralNotClosed, 1, 1)),
            ("let c = '", (LiteralNotClosed, 1, 9)),
            ("let c = '\\", (LiteralNotClosed, 1, 9)),
            ("let c = '\\\n", (LiteralNotClosed, 1, 9)),
            ("let c = '\\\r\n", (LiteralNotClosed, 1, 9)),
        ] {
            assert_eq!(err(src), expected, "{src:?}");
        }
    }

    /// The error covers the whole literal, and the next token starts after it.
    #[test]
    fn char_literal_error_recovery() {
        let src = "'ab' 7";
        let lexed = lex(src).expect("the lexer recovers");
        let span = lexed.diagnostics[0].span();
        assert_eq!((span.start(), span.end()), (0, 4));
        assert_eq!(lexed.tokens[1].kind, int(7));
        let src = "'a 7\nx";
        let lexed = lex(src).expect("the lexer recovers");
        let span = lexed.diagnostics[0].span();
        assert_eq!((span.start(), span.end()), (0, 1));
        assert_eq!(lexed.tokens[1].kind, TokenKind::Newline);
    }

    /// Without a quote, brace or comment in its text, the literal gets an unsafe fix that turns it
    /// into a string.
    #[test]
    fn not_one_code_point_fix() {
        for (src, fixed) in [
            ("'ab'", r#""ab""#),
            ("''", r#""""#),
            ("'e\u{301}'", "\"e\u{301}\""),
            (r"'a\tb'", r#""a\tb""#),
        ] {
            let d = only(src);
            assert_eq!(fix_edits(&d).map(|(safe, _)| safe), Some(false), "{src}");
            assert_eq!(apply_fix(src, &d), fixed);
        }
        for src in ["'a{'", "'a}'", r#"'a"'"#, r#"'a\"'"#] {
            assert_eq!(fix_edits(&only(src)), None, "{src}");
        }
    }

    fn str(s: &str) -> TokenKind {
        TokenKind::Str(s.to_string())
    }

    #[test]
    fn string_literals() {
        assert_eq!(
            kinds(r#""" "ab" "ä😀" "\{\}" "a\0b""#),
            [
                str(""),
                str("ab"),
                str("ä😀"),
                str("{}"),
                str("a\0b"),
                TokenKind::Eof
            ]
        );
        // The text after an empty interpolation decodes on.
        let lexed = lex("\"a{ }b\"").expect("the lexer recovers");
        assert_eq!(lexed.tokens[0].kind, str("ab"));
    }

    /// A string reports an escape error as a `char` literal does, and only that error.
    #[test]
    fn string_escape_errors() {
        for (src, expected) in [
            (r#""\q""#, (Code::UnknownEscape, 1, 2)),
            (r#""\u{D800}""#, (Code::NotScalarValue, 1, 2)),
        ] {
            assert_eq!(err(src), expected, "{src}");
        }
        // The backslash unsafe fix works in a string too.
        let src = r#"print("a\q")"#;
        assert_eq!(apply_fix(src, &only(src)), r#"print("a\\q")"#);
    }

    /// Each error is the literal's only one; the last column is the source text it covers.
    #[test]
    fn string_errors() {
        use Code::{
            BraceInString, CommentInInterpolation, EmptyInterpolation, LiteralNotClosed,
            UnknownEscape,
        };
        for (src, expected, text) in [
            ("\"ab\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"ab", (LiteralNotClosed, 1, 1), "\""),
            ("let s = \"\\\n", (LiteralNotClosed, 1, 9), "\""),
            ("let s = \"\\", (LiteralNotClosed, 1, 9), "\""),
            ("let s = \"\\\r\n", (LiteralNotClosed, 1, 9), "\""),
            (r#""a}b""#, (BraceInString, 1, 3), "}"),
            (r#""{x}}""#, (BraceInString, 1, 5), "}"),
            (r#""{ "}" }""#, (BraceInString, 1, 5), "}"),
            (r#""{}""#, (EmptyInterpolation, 1, 2), "{}"),
            (r#""{ }""#, (EmptyInterpolation, 1, 2), "{ }"),
            ("\"{\r}\"", (EmptyInterpolation, 1, 2), "{\r}"),
            ("\"{ \t}\"", (EmptyInterpolation, 1, 2), "{ \t}"),
            // A spec with no expression before it.
            (r#""{:>8}""#, (EmptyInterpolation, 1, 2), "{:>8}"),
            (r#""a{ :>{w}}""#, (EmptyInterpolation, 1, 3), "{ :>{w}}"),
            ("\"{:>8\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"{:>8\"\n", (LiteralNotClosed, 1, 1), "\""),
            (r#""{x // c}""#, (CommentInInterpolation, 1, 5), "//"),
            ("\"{x\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"{x", (LiteralNotClosed, 1, 1), "\""),
            ("\"a{x}b\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"{ \"a\n", (LiteralNotClosed, 1, 4), "\""),
            ("\"{ \"{x\n", (LiteralNotClosed, 1, 4), "\""),
            // Brackets opened in an interpolation close with it, so lexing goes on.
            (
                "\"a{ [x // c\nlet t = 1",
                (CommentInInterpolation, 1, 8),
                "//",
            ),
            // A brace error yields to the end the literal lacks; an escape error does not.
            ("\"a}b\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"{ }\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"a}{x\n", (LiteralNotClosed, 1, 1), "\""),
            ("\"a}{ \"b\n", (LiteralNotClosed, 1, 6), "\""),
            ("\"a}{x // c}\"", (CommentInInterpolation, 1, 7), "//"),
            ("\"\\q\n", (UnknownEscape, 1, 2), "\\q"),
            ("\"\\q{x\n", (UnknownEscape, 1, 2), "\\q"),
        ] {
            let d = only(src);
            assert_eq!(at(src, &d), expected, "{src:?}");
            assert_eq!(&src[d.span().range()], text, "{src:?}");
        }
        // A literal that is not closed keeps the errors before it.
        assert_eq!(
            found("\"a}b\" \"c\n"),
            [(BraceInString, 1, 3), (LiteralNotClosed, 1, 7)]
        );
        assert_eq!(
            found("$ \"c\n"),
            [(Code::UnexpectedCharacter, 1, 1), (LiteralNotClosed, 1, 3)]
        );
    }

    /// A `}` gets a safe fix and an empty interpolation an unsafe fix; the others have none.
    #[test]
    fn string_error_fixes() {
        for (src, safe, fixed) in [
            (r#""a}b""#, true, r#""a\}b""#),
            (r#""{}""#, false, r#""\{\}""#),
            (r#""{ }""#, false, r#""\{ \}""#),
        ] {
            let d = only(src);
            assert_eq!(fix_edits(&d).map(|(c, _)| c), Some(safe), "{src}");
            assert_eq!(apply_fix(src, &d), fixed);
        }
        for src in ["\"ab\n", r#""{x // c}""#] {
            assert_eq!(fix_edits(&only(src)), None, "{src:?}");
        }
    }

    #[test]
    fn interpolation_tokens() {
        use TokenKind::{Eof, LParen, RParen, StrHead, StrMiddle, StrTail};
        assert_eq!(
            kinds(r#""a{x}b{ f(1) }c""#),
            [
                StrHead("a".to_string()),
                ident("x"),
                StrMiddle("b".to_string()),
                ident("f"),
                LParen,
                int(1),
                RParen,
                StrTail("c".to_string()),
                Eof
            ]
        );
    }

    /// Braces inside literals and blocks of an interpolation do not end it.
    #[test]
    fn interpolation_nesting() {
        use TokenKind::{Eof, EqEq, LBrace, LParen, RBrace, RParen, StrHead, StrTail};
        let empty = String::new;
        for (src, expected) in [
            (
                r#""{ "\}" }""#,
                vec![StrHead(empty()), str("}"), StrTail(empty()), Eof],
            ),
            (
                r#""{ c == '}' }""#,
                vec![
                    StrHead(empty()),
                    ident("c"),
                    EqEq,
                    TokenKind::Char('}'),
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{ g({1}) }""#,
                vec![
                    StrHead(empty()),
                    ident("g"),
                    LParen,
                    LBrace,
                    int(1),
                    RBrace,
                    RParen,
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{ "{x}" }""#,
                vec![
                    StrHead(empty()),
                    StrHead(empty()),
                    ident("x"),
                    StrTail(empty()),
                    StrTail(empty()),
                    Eof,
                ],
            ),
        ] {
            assert_eq!(kinds(src), expected, "{src}");
        }
    }

    /// A `:` that no bracket inside the interpolation encloses starts a format spec, which runs
    /// to the `}` that ends the interpolation; a `{` in it opens a pair whose `}` is its text.
    #[test]
    fn format_spec_tokens() {
        use TokenKind::{Colon, Eof, FormatSpec, LParen, RParen, StrHead, StrTail};
        let empty = String::new;
        for (src, expected) in [
            (
                r#""{x:>8.2}""#,
                vec![
                    StrHead(empty()),
                    ident("x"),
                    FormatSpec(">8.2".to_string()),
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{x:>{w}}""#,
                vec![
                    StrHead(empty()),
                    ident("x"),
                    FormatSpec(">{w}".to_string()),
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{"a":>4}""#,
                vec![
                    StrHead(empty()),
                    TokenKind::Str("a".to_string()),
                    FormatSpec(">4".to_string()),
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{f(a: 1)}""#,
                vec![
                    StrHead(empty()),
                    ident("f"),
                    LParen,
                    ident("a"),
                    Colon,
                    int(1),
                    RParen,
                    StrTail(empty()),
                    Eof,
                ],
            ),
            (
                r#""{':'}""#,
                vec![
                    StrHead(empty()),
                    TokenKind::Char(':'),
                    StrTail(empty()),
                    Eof,
                ],
            ),
        ] {
            assert_eq!(kinds(src), expected, "{src}");
        }
        // The spec's span starts at its `:`.
        let src = r#""é{x:<3}""#;
        let spec = &tokens(src)[2];
        assert_eq!(&src[spec.span.range()], ":<3");
    }

    /// A spec that a `"` or the line end cuts off leaves the literal unclosed, and that is the
    /// one error: the rest of the line is lost in the literal.
    #[test]
    fn format_spec_cut_off() {
        for (src, expected) in [
            (
                "let s = \"{x:>8\"\nlet t = 1",
                (Code::LiteralNotClosed, 1, 9),
            ),
            (
                "let s = \"{x:+\" + \"abc}\"\nlet t = 1",
                (Code::LiteralNotClosed, 1, 9),
            ),
            (
                "let s = \"{ \"{x:>{w\" }\"\nlet t = 1",
                (Code::LiteralNotClosed, 1, 12),
            ),
            ("let s = \"{x:>8\nlet t = 1", (Code::LiteralNotClosed, 1, 9)),
            ("let s = \"{x:>8", (Code::LiteralNotClosed, 1, 9)),
        ] {
            assert_eq!(found(src), [expected], "{src:?}");
        }
    }

    /// A `}` or other closer in an interpolation cannot close past a bracket opened in it, nor
    /// close one opened before it; the error points at the closer and the bracket left open.
    #[test]
    fn interpolation_confines_brackets() {
        for (src, closer, opened) in [
            ("fn main() {\n    print(\"{ f( }\")\n}", (2, 17), (2, 15)),
            ("print(\"{x)}\")", (1, 10), (1, 8)),
            ("let s = \"a{ (x }\"", (1, 16), (1, 13)),
        ] {
            let d = fatal(src);
            assert_eq!(
                at(src, &d),
                (Code::UnexpectedClosingBracket, closer.0, closer.1),
                "{src}"
            );
            let [(open, _)] = d.secondary() else {
                panic!("one secondary span, got {:?}", d.secondary());
            };
            assert_eq!(line_col(src, open.start()), opened, "{src}");
            assert_eq!(open.end(), open.start() + 1, "{src}");
        }
    }

    /// A literal that is not closed is one `Str` token, whichever segment its line end cuts, so
    /// no bracket opened in it stays open, and the line break after it ends its statement.
    #[test]
    fn unclosed_literal_is_one_str_token() {
        use TokenKind::{Eof, Eq, Let, Newline};
        for (literal, text) in [
            ("\"ab", "ab"),
            ("\"a{ f(x", ""),
            ("\"a{x}b", ""),
            ("\"a{ \"b", ""),
            ("\"a{x}b{ \"c{y}d", ""),
        ] {
            let src = format!("let s = {literal}\nlet t = 1");
            let lexed = lex(&src).expect("the lexer recovers");
            let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
            assert_eq!(
                kinds,
                [
                    Let,
                    ident("s"),
                    Eq,
                    str(text),
                    Newline,
                    Let,
                    ident("t"),
                    Eq,
                    int(1),
                    Newline,
                    Eof
                ],
                "{literal}"
            );
        }
    }

    /// `.config/nextest.toml` kills this test after 30 s, matching it by name: a rename must
    /// update the override there. Each unclosed literal once rescanned every earlier diagnostic.
    #[test]
    fn many_unclosed_strings_lex_in_linear_time() {
        const LINES: usize = 500_000;
        let src = "\"x\n".repeat(LINES);
        let lexed = lex(&src).expect("the lexer recovers");
        assert_eq!(lexed.diagnostics.len(), LINES);
    }

    #[test]
    fn string_ends_statement() {
        use TokenKind::{Eof, Eq, LParen, Let, Newline, RParen, StrHead, StrTail};
        assert_eq!(
            all_kinds("let s = \"a\"\nlet t = \"{s}\"\nprint(t)"),
            [
                Let,
                ident("s"),
                Eq,
                str("a"),
                Newline,
                Let,
                ident("t"),
                Eq,
                StrHead(String::new()),
                ident("s"),
                StrTail(String::new()),
                Newline,
                ident("print"),
                LParen,
                ident("t"),
                RParen,
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn char_ends_statement() {
        assert_eq!(
            all_kinds("let c = 'a'\nprint(c)"),
            [
                TokenKind::Let,
                ident("c"),
                TokenKind::Eq,
                TokenKind::Char('a'),
                TokenKind::Newline,
                ident("print"),
                TokenKind::LParen,
                ident("c"),
                TokenKind::RParen,
                TokenKind::Newline,
                TokenKind::Eof
            ]
        );
    }

    /// Inside brackets no `Newline` follows a char literal.
    #[test]
    fn char_in_brackets_has_no_newline() {
        use TokenKind::{Comma, Eof, LBracket, LParen, Newline, RBracket, RParen};
        assert_eq!(
            all_kinds("print('a'\n)"),
            [
                ident("print"),
                LParen,
                TokenKind::Char('a'),
                RParen,
                Newline,
                Eof
            ]
        );
        assert_eq!(
            all_kinds("['a'\n, 'b']"),
            [
                LBracket,
                TokenKind::Char('a'),
                Comma,
                TokenKind::Char('b'),
                RBracket,
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn literal_not_closed_help() {
        // A `\r\n` stops a literal as `\n` does and keeps the line-break help; the end of the
        // file gives none.
        for (src, help) in [
            ("let s = \"a\r\n", true),
            ("let s = \"a\n", true),
            ("let s = \"a", false),
        ] {
            let d = only(src);
            assert_eq!(d.code(), Code::LiteralNotClosed, "{src:?}");
            assert_eq!(d.help().is_some(), help, "{src:?}");
        }
    }

    #[test]
    fn unexpected_character_fix() {
        // A lone `&` and a lone `|` are the parser's.
        // No fix is offered for any character.
        let d = only("a $ b");
        assert_eq!(d.code(), Code::UnexpectedCharacter);
        assert_eq!(fix_edits(&d), None);
        assert_eq!(d.help(), None);
    }

    #[test]
    fn unknown_char_counts_chars() {
        let src = "// ä\nlet é = 1";
        let d = only(src);
        assert_eq!(d.code(), Code::UnexpectedCharacter);
        assert_eq!(line_col(src, d.span().start()), (2, 5));
        // The span covers the whole two-byte char, so rendering does not panic.
        assert!(
            d.render("t.sisu", src, &LineIndex::new(src), false)
                .contains("2:5")
        );
    }

    #[test]
    fn comment_skipped() {
        assert_eq!(kinds("x // päivää"), [ident("x"), TokenKind::Eof]);
    }

    #[test]
    fn token_spans_are_byte_offsets() {
        // The two-byte `ä` shifts byte offsets away from char offsets.
        let spans: Vec<Span> = tokens("// ä\nab 12 +=")
            .into_iter()
            .map(|t| t.span)
            .collect();
        assert_eq!(
            spans,
            [
                Span::new(6, 8),
                Span::new(9, 11),
                Span::new(12, 14),
                Span::new(14, 14)
            ]
        );
    }

    #[test]
    fn continuation_spans_skip_the_gap() {
        let spans = |src| -> Vec<Span> { tokens(src).into_iter().map(|t| t.span).collect() };
        assert_eq!(
            spans("a\n  .b"),
            [
                Span::new(0, 1),
                Span::new(4, 5),
                Span::new(5, 6),
                Span::new(6, 6),
                Span::new(6, 6)
            ]
        );
        assert_eq!(
            spans("a\n// c\n  .b"),
            [
                Span::new(0, 1),
                Span::new(9, 10),
                Span::new(10, 11),
                Span::new(11, 11),
                Span::new(11, 11)
            ]
        );
    }

    /// Fix safety reads these offsets: a gap that a line goes on after keeps each of its
    /// comments and line breaks.
    #[test]
    fn a_gap_before_a_continued_line_should_keep_its_comments_and_breaks() {
        let rows = [
            ("fn f<T\n    // c\n    , U>() {}", vec![11], vec![6, 15]),
            ("a\n// c\n  .b", vec![2], vec![1, 6]),
            ("a\n// c\n  ?.b", vec![2], vec![1, 6]),
        ];
        let lexed: Vec<_> = rows
            .iter()
            .map(|&(src, ..)| {
                let lexed = lex(src).expect("source lexes");
                (src, lexed.comments, lexed.breaks)
            })
            .collect();
        assert_eq!(lexed, rows);
    }

    /// `.config/nextest.toml` kills this test after 30 s, matching it by name: a rename must
    /// update the override there.
    #[test]
    fn long_gaps_lex_correctly() {
        use TokenKind::{Dot, Eof, Newline};
        const LINES: usize = 200_000;
        for gap in ["\n", "\n// c"] {
            for (tail, expected) in [
                ("b", vec![ident("a"), Newline, ident("b"), Newline, Eof]),
                (".b", vec![ident("a"), Dot, ident("b"), Newline, Eof]),
            ] {
                let src = format!("a{}\n{tail}", gap.repeat(LINES));
                assert_eq!(all_kinds(&src), expected, "gap {gap:?} then {tail}");
            }
            // A continuation, then another long gap before a new statement.
            let src = format!("a{0}\n.b{0}\nc", gap.repeat(LINES));
            let expected = [
                ident("a"),
                Dot,
                ident("b"),
                Newline,
                ident("c"),
                Newline,
                Eof,
            ];
            assert_eq!(all_kinds(&src), expected, "gap {gap:?}, continuation, gap");
        }
    }

    #[test]
    fn unicode_space_in_the_gap_is_unexpected() {
        let src = "a\n\u{00a0}.b";
        assert_eq!(err(src), (Code::UnexpectedCharacter, 2, 1));
    }

    /// The `lex_*` fixtures pin how each is named.
    #[test]
    fn invisible_and_visible_characters_are_unexpected() {
        for c in [
            '\u{00a0}',
            '\u{2028}',
            '\u{0085}',
            '\u{0001}',
            '\u{007f}',
            '\u{00ad}',
            '\u{200b}',
            '\u{202e}',
            '\u{feff}',
            '\u{e0020}',
            '$',
            '\u{e9}',
            '\u{3042}',
            '\u{1f600}',
        ] {
            let src = format!("a {c}");
            assert_eq!(err(&src), (Code::UnexpectedCharacter, 1, 3), "{c:?}");
        }
    }

    #[test]
    fn byte_order_mark_is_removed_only_at_the_start_of_the_file() {
        let src = "\u{feff}fn main() {}";
        let d = only(src);
        assert_eq!(at(src, &d), (Code::UnexpectedCharacter, 1, 1));
        assert_eq!(fix_edits(&d), Some((true, vec![(0, 3, String::new())])));
        joined_parses(src, &d);
        for src in ["fn\u{feff}", "\n\u{feff}"] {
            assert_eq!(fix_edits(&only(src)), None, "{src:?}");
        }
    }

    fn all_kinds(src: &str) -> Vec<TokenKind> {
        tokens(src).into_iter().map(|t| t.kind).collect()
    }

    /// A line-end `>` ends the statement only where it closes a type annotation, and the scan
    /// back for the annotation steps over brackets, stops at its block's `{` and skips the `;`s.
    #[test]
    fn a_line_end_gt_should_end_only_a_type_annotation() {
        let newlines = |src: &str| {
            all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count()
        };
        assert_eq!(newlines("struct D {\n    b: Box<[i64]>\n    n: i64\n}"), 3);
        assert_eq!(newlines("struct D {\n    b: Box<i64>;\n    n: i64\n}"), 3);
        assert_eq!(newlines("fn f() -> bool {\n    x < y >\n        z\n}"), 2);
        // The type of an associated type's choice is one too, and a later `=` is not.
        assert_eq!(
            newlines("struct D: S {\n    type Item = Box<Box<i64>>\n    n: i64\n}"),
            3
        );
        assert_eq!(
            newlines("fn f() {\n    let type = a < b >\n        c\n}"),
            2
        );
    }

    /// The `=` of an alias starts a type, so a line-end `>` after the body ends the alias, whatever
    /// the number of its parameters. The `(1)` line would otherwise join the alias as a call.
    #[test]
    fn a_line_end_gt_should_end_an_alias_body() {
        let newlines = |src: &str| {
            all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count()
        };
        for src in [
            "type Q = Box<i64>\n(1)",
            "type P<T> = Box<T>\n(1)",
            "type M<K, V> = Map<K, V>\n(1)",
            "type P<T> = [T]\n(1)",
        ] {
            assert_eq!(newlines(src), 2, "{src:?}");
        }
    }

    /// A line-end `??` ends the statement where it closes a type annotation, and goes on to its
    /// operand anywhere else.
    #[test]
    fn a_line_end_question_question_should_end_only_a_type_annotation() {
        let newlines = |src: &str| {
            all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count()
        };
        assert_eq!(newlines("struct D {\n    b: i64??\n    n: i64\n}"), 3);
        assert_eq!(
            newlines("fn f() {\n    let r: i64?? = x ??\n        y\n}"),
            2
        );
        // Inside `( )`, a line break ends nothing, also after a `??` that closes an annotation.
        assert_eq!(newlines("fn f(a: i64??\n    , b: i64) {}"), 1);
    }

    /// A loop label's `:` does not start a type annotation, so a `>` at a line's end after it still
    /// compares and the condition goes on.
    #[test]
    fn a_loop_label_should_not_start_a_type_annotation() {
        let newlines = |src: &str| {
            all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count()
        };
        let src =
            "fn f() {\n    outer: while a < b && c >\n        d {\n        break outer\n    }\n}";
        assert_eq!(newlines(src), 3);
    }

    /// An interpolated string is one bracket to the statement around it: after it closes, a `{`
    /// that starts a line after a `>` asks that statement, not the one outside it nor the one in
    /// the bracket the string stood in.
    #[test]
    fn an_interpolated_string_should_close_like_a_bracket() {
        let braces = |src: &str| {
            let lexed = lex(src).expect("the source should lex");
            lexed
                .diagnostics
                .iter()
                .filter(|d| d.code() == Code::BraceOnNewLine)
                .count()
        };
        assert_eq!(braces("fn f() {\n    b = (\"{x}\") >\n        { 1 }\n}"), 0);
        assert_eq!(
            braces("fn f(x: Box<i64> = { \"{y}\" }, y: Box<i64>\n{}) {}"),
            1
        );
    }

    #[test]
    fn newline_after_rparen() {
        use TokenKind::{Eof, LParen, Newline, RParen};
        assert_eq!(
            all_kinds("f()\nx"),
            [
                ident("f"),
                LParen,
                RParen,
                Newline,
                ident("x"),
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn no_newline_inside_parens() {
        use TokenKind::{Eof, LParen, Newline, Plus, RParen};
        assert_eq!(
            all_kinds("f(1\n+2)"),
            [
                ident("f"),
                LParen,
                int(1),
                Plus,
                int(2),
                RParen,
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn block_inside_parens() {
        use TokenKind::{Eof, LBrace, LParen, Newline, RBrace, RParen};
        assert_eq!(
            all_kinds("(\n{\nx\ny\n}\n)"),
            [
                LParen,
                LBrace,
                ident("x"),
                Newline,
                ident("y"),
                Newline,
                RBrace,
                RParen,
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn newline_after_comment() {
        use TokenKind::{Eof, Newline};
        assert_eq!(
            all_kinds("x // hi\ny"),
            [ident("x"), Newline, ident("y"), Newline, Eof]
        );
    }

    #[test]
    fn no_newline_after_operator() {
        use TokenKind::{Eof, Newline, Plus};
        assert_eq!(all_kinds("1 +\n2"), [int(1), Plus, int(2), Newline, Eof]);
    }

    #[test]
    fn blank_lines_give_one_newline() {
        use TokenKind::{Eof, Newline};
        assert_eq!(
            all_kinds("x\n\n\ny"),
            [ident("x"), Newline, ident("y"), Newline, Eof]
        );
    }

    #[test]
    fn newline_at_eof() {
        use TokenKind::{Eof, Newline};
        assert_eq!(all_kinds("x"), [ident("x"), Newline, Eof]);
    }

    #[test]
    fn crlf_line_endings() {
        use TokenKind::{Eof, Newline};
        assert_eq!(
            all_kinds("x\r\ny\r\n"),
            [ident("x"), Newline, ident("y"), Newline, Eof]
        );
    }

    #[test]
    fn newline_and_eof_spans() {
        // A Newline sits empty at the line end, before `\r\n` or `\n`, or at end of file;
        // Eof sits just after the last code.
        let spans = |src| -> Vec<Span> { tokens(src).into_iter().map(|t| t.span).collect() };
        assert_eq!(
            spans("x // c\n"),
            [Span::new(0, 1), Span::new(6, 6), Span::new(1, 1)]
        );
        assert_eq!(
            spans("x\r\n"),
            [Span::new(0, 1), Span::new(1, 1), Span::new(1, 1)]
        );
        assert_eq!(
            spans("x"),
            [Span::new(0, 1), Span::new(1, 1), Span::new(1, 1)]
        );
    }

    #[test]
    fn unary_minus_line_is_fine() {
        use TokenKind::{Eof, Minus, Newline};
        assert_eq!(
            all_kinds("x\n-y"),
            [ident("x"), Newline, Minus, ident("y"), Newline, Eof]
        );
    }

    #[test]
    fn binary_minus_line_is_error() {
        use TokenKind::{Eof, Eq, Let, Minus, Newline};
        let src = "let t = a\n- b";
        assert_eq!(err(src), (Code::LeadingBinaryMinus, 2, 1));
        // The `-` is kept as a `Minus`.
        let kinds: Vec<_> = lex(src)
            .expect("the lexer recovers")
            .tokens
            .into_iter()
            .map(|t| t.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                Let,
                ident("t"),
                Eq,
                ident("a"),
                Newline,
                Minus,
                ident("b"),
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn unexpected_close() {
        assert_eq!(
            at("x)", &fatal("x)")),
            (Code::UnexpectedClosingBracket, 1, 2)
        );
    }

    #[test]
    fn mismatched_close() {
        let d = fatal("(}");
        let [(open, _)] = d.secondary() else {
            panic!("one secondary span, got {:?}", d.secondary());
        };
        assert_eq!(line_col("(}", open.start()), (1, 1));
        // With nothing open, there is nothing to point at.
        let d = fatal("}");
        assert_eq!(d.secondary(), []);
    }

    #[test]
    fn unclosed_paren() {
        assert_eq!(at("(x", &fatal("(x")), (Code::UnclosedBracket, 1, 1));
    }

    #[test]
    fn binary_minus_inside_parens_is_fine() {
        use TokenKind::{Eof, LParen, Minus, Newline, RParen};
        assert_eq!(
            all_kinds("(a\n- b)"),
            [LParen, ident("a"), Minus, ident("b"), RParen, Newline, Eof]
        );
    }

    #[test]
    fn binary_minus_after_operator_is_fine() {
        use TokenKind::{Eof, Minus, Newline};
        assert_eq!(
            all_kinds("a -\n- b"),
            [ident("a"), Minus, Minus, ident("b"), Newline, Eof]
        );
    }

    #[test]
    fn bracket_tokens_and_keywords() {
        use TokenKind::{DotDot, Eof, For, In, LBracket, RBracket, Semicolon};
        assert_eq!(
            kinds("[1, 2][0]"),
            [
                LBracket,
                int(1),
                TokenKind::Comma,
                int(2),
                RBracket,
                LBracket,
                int(0),
                RBracket,
                Eof
            ]
        );
        assert_eq!(
            kinds("[0; 3]"),
            [LBracket, int(0), Semicolon, int(3), RBracket, Eof]
        );
        assert_eq!(kinds("for x in"), [For, ident("x"), In, Eof]);
        assert_eq!(kinds("0..n"), [int(0), DotDot, ident("n"), Eof]);
        assert_eq!(kinds("a.b"), [ident("a"), TokenKind::Dot, ident("b"), Eof]);
    }

    #[test]
    fn brackets_suppress_newlines() {
        use TokenKind::{Comma, Eof, LBracket, Newline, RBracket};
        assert_eq!(
            all_kinds("[\n1,\n2\n]"),
            [LBracket, int(1), Comma, int(2), RBracket, Newline, Eof]
        );
        // The only `Newline` is the one after the closing `]`.
        let nested = all_kinds("[\n    [1],\n    [2],\n]");
        assert_eq!(nested.iter().filter(|k| **k == Newline).count(), 1);
        assert_eq!(nested[nested.len() - 2], Newline);
    }

    #[test]
    fn block_inside_brackets_separates_statements() {
        let kinds = all_kinds("[\n    if c {\n        let n = 1\n        n\n    } else { 0 },\n]");
        let one = kinds.iter().position(|k| *k == int(1));
        assert_eq!(
            one.map(|i| &kinds[i + 1]),
            Some(&TokenKind::Newline),
            "a `Newline` should follow `1` inside the block"
        );
    }

    #[test]
    fn bracket_line_start_outside_brackets_is_a_new_statement() {
        use TokenKind::{Eof, LBracket, Newline, RBracket};
        assert_eq!(
            all_kinds("a\n[0]"),
            [
                ident("a"),
                Newline,
                LBracket,
                int(0),
                RBracket,
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn range_is_not_a_continuation() {
        use TokenKind::{DotDot, Eof, Newline};
        assert_eq!(
            all_kinds("a\n..b"),
            [ident("a"), Newline, DotDot, ident("b"), Newline, Eof]
        );
    }

    #[test]
    fn bracket_on_new_line_inside_brackets() {
        for src in ["fn main() { (a\n[0]) }", "fn main() { [a\n[0]] }"] {
            let d = only(src);
            assert_eq!(d.code(), Code::BracketOnNewLine, "{src}");
            assert_eq!(d.span(), Span::new(15, 16), "{src}");
            assert!(keeps_token(src, &TokenKind::LBracket, d.span()), "{src}");
        }
    }

    /// Whether the tokens of `src` hold a `kind` at `span`.
    fn keeps_token(src: &str, kind: &TokenKind, span: Span) -> bool {
        let lexed = lex(src).expect("the lexer recovers");
        lexed
            .tokens
            .iter()
            .any(|t| t.kind == *kind && t.span == span)
    }

    #[test]
    fn else_on_new_line_inside_brackets() {
        assert_eq!(
            err("fn main() { [if c { 1 }\nelse { 2 }] }"),
            (Code::ElseOnNewLine, 2, 1)
        );
    }

    #[test]
    fn else_on_new_line_inside_parens() {
        assert_eq!(
            err("fn main() { print(if true { 1 }\nelse { 2 }) }"),
            (Code::ElseOnNewLine, 2, 1)
        );
    }

    #[test]
    fn else_on_new_line_fix() {
        // The gap after the `}` becomes one space; the lexer cannot tell the `if` has no `else`.
        let src = "fn main() { print(if true { 1 }\nelse { 2 }) }";
        let d = only(src);
        assert_eq!(
            fix_edits(&d),
            Some((false, vec![(31, 32, " ".to_string())]))
        );
        assert!(keeps_token(src, &TokenKind::Else, d.span()), "{src}");
        // Only a `}` before the `else` can take it.
        let d = only("fn main() { f(x\nelse y) }");
        assert_eq!(d.code(), Code::ElseOnNewLine);
        assert_eq!(fix_edits(&d), None);
    }

    #[test]
    fn brace_on_new_line_inside_parens() {
        assert_eq!(
            err("fn main() { print(if true\n{ 1 } else { 2 }) }"),
            (Code::BraceOnNewLine, 2, 1)
        );
    }

    #[test]
    fn brace_on_new_line_after_else() {
        assert_eq!(
            err("fn main() {\n    if true { print(1) } else\n    { print(2) }\n}"),
            (Code::BraceOnNewLine, 3, 5)
        );
    }

    #[test]
    fn brace_on_new_line_after_else_inside_parens() {
        assert_eq!(
            err("fn main() { print(if true { 1 } else\n{ 2 }) }"),
            (Code::BraceOnNewLine, 2, 1)
        );
    }

    /// Applies the one fix of `d` to `src` and asserts the result lexes and parses.
    fn joined_parses(src: &str, d: &Diagnostic) {
        let fixed = apply_fix(src, d);
        crate::parser::parse_ok(&fixed);
    }

    #[test]
    fn brace_on_new_line_should_get_a_safe_join_after_a_one_line_header() {
        // Every header keyword makes the fix safe, and the gap before the `{` becomes a space.
        for (src, gap, at) in [
            ("fn main()\n{\n}", (9, 10), (2, 1)),
            // A blank first line puts the newline before the header at byte 0.
            ("\nfn main()\n{\n}\n", (10, 11), (3, 1)),
            ("struct A\n{\n}", (8, 9), (2, 1)),
            ("enum A\n{\n}", (6, 7), (2, 1)),
            ("interface Shape\n{}", (15, 16), (2, 1)),
            ("extend C\n{}", (8, 9), (2, 1)),
            (
                "fn main() {\n    match x\n    {\n    }\n}",
                (23, 28),
                (3, 5),
            ),
            (
                "fn main() {\n    if true\n    {\n    }\n}",
                (23, 28),
                (3, 5),
            ),
            (
                "fn main() {\n    while true\n    {\n    }\n}",
                (26, 31),
                (3, 5),
            ),
            (
                "fn main() {\n    for i in xs\n    {\n    }\n}",
                (27, 32),
                (3, 5),
            ),
            (
                "fn main() {\n    if a {} else\n    {\n    }\n}",
                (28, 33),
                (3, 5),
            ),
            // A `let` inside a closed block is not on the header's line.
            (
                "fn main() {\n    if c { let y = 1 } else\n    {\n    }\n}",
                (39, 44),
                (3, 5),
            ),
        ] {
            let d = only(src);
            assert_eq!(d.code(), Code::BraceOnNewLine, "{src}");
            assert_eq!(line_col(src, d.span().start()), at, "{src}");
            assert_eq!(
                fix_edits(&d),
                Some((true, vec![(gap.0, gap.1, " ".to_string())])),
                "{src}"
            );
            joined_parses(src, &d);
        }
    }

    #[test]
    fn brace_on_new_line_is_unsafe_over_a_comment() {
        // The join would delete the comment.
        let src = "fn main() {\n    if c // check it\n    {\n    }\n}";
        let d = only(src);
        assert_eq!(
            (d.code(), line_col(src, d.span().start())),
            (Code::BraceOnNewLine, (3, 5))
        );
        assert!(fix_edits(&d).is_some_and(|(safe, _)| !safe));
    }

    #[test]
    fn brace_on_new_line_is_unsafe_after_a_multi_line_header() {
        // The header keyword is on an earlier line of the same statement.
        for (src, at) in [
            (
                "fn main() {\n    if f(\n        1\n    )\n    {\n    }\n}",
                (5, 5),
            ),
            ("fn f(\n    x: i64\n)\n{\n}", (4, 1)),
            ("fn main() {\n    while\n        c\n    {\n    }\n}", (4, 5)),
            (
                "fn main() {\n    while a &&\n        b\n    {\n    }\n}",
                (4, 5),
            ),
            (
                "fn main() {\n    if xs\n        .is_empty()\n    {\n    }\n}",
                (4, 5),
            ),
        ] {
            let d = only(src);
            assert_eq!(d.code(), Code::BraceOnNewLine, "{src}");
            assert_eq!(line_col(src, d.span().start()), at, "{src}");
            assert!(
                fix_edits(&d).is_some_and(|(safe, _)| !safe),
                "{src}: {:?}",
                d.fixes()
            );
            joined_parses(src, &d);
        }
    }

    #[test]
    fn brace_on_new_line_has_no_fix() {
        for (src, at) in [
            // The previous statement is not a header: joining gives `print(1) {`.
            ("fn main() {\n    print(1)\n    {\n    }\n}", (3, 5)),
            ("fn main() {\n    x = 1\n    {\n    }\n}", (3, 5)),
            ("fn main() {\n    return 1\n    {\n    }\n}", (3, 5)),
            // A header keyword inside a statement that is not a header.
            ("fn main() {\n    let x = if c\n    {\n    }\n}", (3, 5)),
            (
                "fn main() {\n    x = if c { 1 } else\n    {\n    }\n}",
                (3, 5),
            ),
            // The statement starts after a block's `{`, not at the `if`.
            ("fn main() {\n    if c { x = 1\n    {\n    }\n}}", (3, 5)),
            // The previous line ends with `}`: joining gives `} {`.
            (
                "fn main() {\n    if c { print(1) }\n    {\n    }\n}",
                (3, 5),
            ),
            (
                "fn main() {\n    if true { while false }\n    {\n    }\n}",
                (3, 5),
            ),
            // A `}` after the keyword: the header has its block, or the keyword sits in a closed
            // one.
            (
                "fn main() {\n    if c { 1 } else { 2 } + 3\n    {\n    }\n}",
                (3, 5),
            ),
            (
                "fn main() {\n    if c { while c } == c\n    {\n    }\n}",
                (3, 5),
            ),
            // Inside `(` or `[`, the moved `{` would still sit in the unclosed bracket.
            ("fn main() {\n    if (c\n    { 1 }) {\n    }\n}", (3, 5)),
            (
                "fn main() {\n    for x in [1,\n        2\n    {\n    }]\n}",
                (4, 5),
            ),
        ] {
            let d = only(src);
            assert_eq!(d.code(), Code::BraceOnNewLine, "{src}");
            assert_eq!(line_col(src, d.span().start()), at, "{src}");
            assert_eq!(fix_edits(&d), None, "{src}");
        }
    }

    #[test]
    fn safe_brace_fix_removes_the_error() {
        let src = "fn main() {\n    for i in 0..3 // a loop\n    {\n        print(i)\n    }\n}\n";
        let d = only(src);
        let fixed = apply_fix(src, &d);
        assert_eq!(
            fixed,
            "fn main() {\n    for i in 0..3 {\n        print(i)\n    }\n}\n"
        );
        assert!(lex_clean(&fixed).is_ok(), "{fixed}");
    }

    #[test]
    fn semicolon_ends_a_line() {
        use TokenKind::{Eof, Newline, Semicolon};
        assert_eq!(
            all_kinds("x;\ny"),
            [ident("x"), Newline, ident("y"), Newline, Eof]
        );
        // Inside brackets a `;` separates the parts of an array.
        assert_eq!(
            all_kinds("[0;\n3]"),
            [
                TokenKind::LBracket,
                int(0),
                Semicolon,
                int(3),
                TokenKind::RBracket,
                Newline,
                Eof
            ]
        );
    }

    /// What the lexer makes of a `;` in statement context.
    #[derive(Debug, PartialEq)]
    enum Judged {
        /// A `Newline` over the `;`.
        Sep,
        /// No token, and a `RedundantSemicolon` at this line and column.
        Gone(usize, usize),
        /// A `Semicolon`, for the parser to report.
        Kept,
    }

    /// A `;` that starts its line takes the blanks after it, so the line keeps its indentation,
    /// whether one fix applies or all do; with code before it, the fix removes the `;` alone.
    #[test]
    fn redundant_semicolon_at_line_start_should_keep_indentation() {
        for (src, alone, all) in [
            ("x\n    ; y", vec!["x\n    y"], "x\n    y"),
            ("x\n\t; y", vec!["x\n\ty"], "x\n\ty"),
            ("x\n    ;y", vec!["x\n    y"], "x\n    y"),
            ("x\n    ;   \ny", vec!["x\n    \ny"], "x\n    \ny"),
            ("x\n    ;; y", vec!["x\n    ; y", "x\n    ;y"], "x\n    y"),
            ("x\n    ; ; y", vec!["x\n    ; y", "x\n    ; y"], "x\n    y"),
            ("x\n    ;;y", vec!["x\n    ;y", "x\n    ;y"], "x\n    y"),
            // Code before the `;` on its line: the fix removes the `;` alone.
            ("x\n    y;\n", vec!["x\n    y\n"], "x\n    y\n"),
        ] {
            let lexed = lex(src).expect("the lexer recovers");
            let ws: Vec<&Diagnostic> = (lexed.warnings.iter())
                .filter(|d| d.code() == Code::RedundantSemicolon)
                .collect();
            let each: Vec<String> = ws.iter().map(|d| apply_fix(src, d)).collect();
            assert_eq!(each, alone, "{src:?}");
            let edits: Vec<_> = (ws.iter())
                .flat_map(|d| d.fixes().iter().flat_map(crate::diagnostic::Fix::edits))
                .collect();
            assert_eq!(
                crate::diagnostic::explanations::apply(src, &edits),
                all,
                "{src:?}"
            );
        }
    }

    #[test]
    fn a_semicolon_should_separate_or_be_redundant() {
        use Judged::{Gone, Kept, Sep};
        for (src, want) in [
            ("x; y", vec![Sep]),
            ("x;\ny", vec![Gone(1, 2)]),
            ("{ x; }", vec![Gone(1, 4)]),
            ("{ ; x }", vec![Gone(1, 3)]),
            ("x\n; y", vec![Gone(2, 1)]),
            (";x", vec![Gone(1, 1)]),
            ("x;; y", vec![Sep, Gone(1, 3)]),
            ("x;", vec![Gone(1, 2)]),
            ("fn f() {}; fn g() {}", vec![Gone(1, 10)]),
            // `interface` and `extend` end at their `}`, as `class` does: a `;` before one or
            // after one is redundant. After a `const`, a `;` separates.
            ("fn f() {};interface I {}", vec![Gone(1, 10)]),
            ("fn f() {};extend C {}", vec![Gone(1, 10)]),
            // `struct` ends at its `}` too.
            ("fn f() {};struct S {}", vec![Gone(1, 10)]),
            ("struct S {}; fn main() {}", vec![Gone(1, 12)]),
            (
                "const A = 1\ninterface I {}; fn main() {}",
                vec![Gone(2, 15)],
            ),
            ("const A = 1\nextend C {}; fn main() {}", vec![Gone(2, 12)]),
            ("const A = 1; interface I {}", vec![Sep]),
            ("const A = 1; extend C {}", vec![Sep]),
            // An alias ends at its line, as a `const` does: its `;` separates, and a `;` after a
            // self-ending item before one is redundant. An alias after a self-ending item
            // resets that state.
            ("type A = i64; fn g() {}", vec![Sep]),
            ("fn h() {}; type B = i64", vec![Gone(1, 10)]),
            ("type C = i64; type D = i64", vec![Sep]),
            ("fn f() {}\ntype A = i64; fn main() {}", vec![Sep]),
            ("fn main(); { }", vec![Kept]),
            ("if c { a }; else { b }", vec![Gone(1, 11)]),
            ("const A = 1; const B = 2", vec![Sep]),
            ("const X = if c { 1 } else { 2 }; fn g() {}", vec![Sep]),
            // Only a top-level keyword starts an item: a `fn` in brackets or a `const` in a block
            // does not change what the `;` after the item is.
            ("const X = [fn]; fn g() {}", vec![Sep]),
            ("fn f() { const X = 1 }; fn g() {}", vec![Gone(1, 23)]),
            ("f({ a; b })", vec![Sep]),
            ("\"{ { a; b } }\"", vec![Sep]),
            ("f(a; b)", vec![Kept]),
            ("[0; 3]", vec![Kept]),
            ("\"{a; b}\"", vec![Kept]),
            // The first `;` makes the pass run, which must still leave the interpolation's alone.
            ("x; \"{a; b}\"", vec![Sep, Kept]),
            ("let x = ; y", vec![Kept]),
            ("let x =\n; y", vec![Gone(2, 1)]),
            ("x\n; .f()", vec![Kept]),
            // Without the `;`, `+` would take `.f()` across nothing: it cannot end a statement.
            ("x +; .f()", vec![Kept]),
            ("x;\n.f()", vec![Sep]),
            (
                "fn main() {\n    let x = 1;\n    {\n    }\n}",
                vec![Gone(2, 14)],
            ),
            (
                "fn main() {\n    let x = 1;\n    ; { }\n}",
                vec![Gone(2, 14), Gone(3, 5)],
            ),
            // A `;` after a whole attribute separates it from what follows, at top level and in
            // a type body alike. A `;` after a self-ending item before `@` or at line end is
            // redundant, and a `;` inside the attribute's own `( )` stays.
            ("@inline; fn f() {}", vec![Sep]),
            // A reserved word ends an attribute for `;`.
            ("@test; fn f() {}", vec![Sep]),
            // An attribute may follow an item's `}` on the same line.
            ("fn a() {} @inline; fn b() {}", vec![Sep]),
            // A `;` after an attribute with arguments in a type body separates.
            ("struct P { @deprecated(reason: \"x\"); a: i64 }", vec![Sep]),
            // `@` starts an item after a self-ending item.
            ("fn a() {}; @inline\nfn b() {}", vec![Gone(1, 10)]),
            // A `;` at the end of an attribute's line is redundant.
            ("@inline;\nfn f() {}", vec![Gone(1, 8)]),
            // A non-word after `@` does not complete an attribute, so a `;` stays.
            ("@+;\nfn _f() {}\nfn main() {}", vec![Kept]),
            // A `;` inside an attribute's argument list stays.
            ("@deprecated(reason: \"x\"; ) fn f() {}", vec![Kept]),
            // A `;` after a word attribute in a type body separates.
            ("struct P { @test; a: i64 }", vec![Sep]),
            // A keyword attribute name ends an attribute for `;`.
            ("@fn; fn f() {}", vec![Sep]),
            // An attribute's keyword does not set `self_ending`.
            ("const A = 1\n@fn 1; fn b() {}", vec![Sep]),
            // An attribute's keyword does not clear `self_ending`.
            ("fn a() {}\n@type 1; fn b() {}", vec![Gone(2, 8)]),
            // A line break resets attribute state at paren depth 0, so `(1 + 2)` is not read as
            // arguments of `@test` and `self_ending` from `fn a() {}` still applies.
            ("fn a() {}\n@test\n(1 + 2); fn b() {}", vec![Gone(3, 8)]),
            // Same reset for a keyword attribute name `@fn`.
            ("fn a() {}\n@fn\n(1 + 2); fn b() {}", vec![Gone(3, 8)]),
            // A line break after `@test` resets `Statements.current` in `separate()` too, so the
            // `=` of `type Item = Box<i64>` starts a type annotation and `;` separates.
            (
                "interface Source { type Item }\nstruct _S: Source {\n    @test\n    type Item = Box<i64>; a: i64\n}",
                vec![Sep],
            ),
            // A dotted attribute name ends an attribute for `;`, and a keyword after `.` does not
            // set `self_ending`.
            ("fn a() {}\n@json.derive; fn f() {}", vec![Sep]),
            ("const A = 1\n@a.fn 1; fn b() {}", vec![Sep]),
            // A nested `)` inside attribute arguments does not close the attribute early.
            ("fn a() {}\n@a(f()); fn b() {}", vec![Sep]),
            // A line break inside attribute arguments keeps the attribute state open.
            (
                "fn a() {}\n@deprecated(\n    reason: \"x\"\n); fn f() {}",
                vec![Sep],
            ),
        ] {
            let lexed = lex(src).expect("the lexer recovers");
            let judged: Vec<Judged> = (src.match_indices(';').map(|(i, _)| i))
                .map(|i| {
                    let token = lexed.tokens.iter().find(|t| t.span == Span::new(i, i + 1));
                    let warning = lexed.warnings.iter().find(|d| d.span().start() == i);
                    match (token.map(|t| &t.kind), warning.map(|d| at(src, d))) {
                        (Some(TokenKind::Newline), None) => Sep,
                        (None, Some((Code::RedundantSemicolon, line, col))) => Gone(line, col),
                        (Some(TokenKind::Semicolon), None) => Kept,
                        other => panic!("{src}: the `;` at {i} is {other:?}"),
                    }
                })
                .collect();
            assert_eq!(judged, want, "{src}");
            let gone = want.iter().filter(|j| matches!(j, Gone(..))).count();
            assert_eq!(lexed.warnings.len(), gone, "{src}");
        }
    }

    #[test]
    fn semicolon_before_a_line_start_lexes_clean() {
        // The `[` after `;` starts an array element.
        assert!(lex_clean("fn main() { let b = [0;\n[2][0]] }").is_ok());
    }

    /// The token kinds of `src`, which the lexer recovers from.
    fn recovered_kinds(src: &str) -> Vec<TokenKind> {
        let lexed = lex(src).expect("the lexer recovers");
        lexed.tokens.into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn layout_looks_past_a_semicolon() {
        use Code::{BraceOnNewLine, LeadingBinaryMinus, UnexpectedCharacter};
        for (src, want) in [
            // A `;` ends the line above as a line break does, so the `{` below it is on its own
            // line, and so is a `{` after a line-initial `;`.
            (
                "fn main() {\n    let x = 1;\n    {\n    }\n}",
                vec![(BraceOnNewLine, 3, 5)],
            ),
            (
                "fn main() {\n    let x = 1\n    ; { }\n}",
                vec![(BraceOnNewLine, 3, 7)],
            ),
            (
                "fn main() {\n    let x = 1;\n    ;\n    { }\n}",
                vec![(BraceOnNewLine, 4, 5)],
            ),
            (
                "fn main() {\n    let t = a\n    ; - b\n}",
                vec![(LeadingBinaryMinus, 3, 7)],
            ),
            // After a `{`, a `;` does not make the minus leading, as a line break does not.
            ("fn f() -> i64 {\n;\n- 1\n}", vec![]),
            // Inside `[ ]` the `;` separates the parts of an array: it is not skipped.
            ("fn main() { let b = [0;\n{ 1 }] }", vec![]),
            // The skipped `$` hides the minus, with or without the `;`.
            (
                "fn main() {\n    let x = 1 $\n    ; - 2\n}",
                vec![(UnexpectedCharacter, 2, 15)],
            ),
        ] {
            assert_eq!(found(src), want, "{src}");
        }
    }

    #[test]
    fn a_semicolon_is_transparent_to_the_moved_brace() {
        use TokenKind::{Eof, LBrace, Newline, RBrace};
        // The `{` pops the `Newline` that stands before the line's `;`s, or after the previous
        // line's, as it would pop the one that stands before it without them. The `;`s are
        // then redundant, and dropped.
        for src in ["x\n; {}", "x;\n{}", "x;\n;\n{}", "x;;\n{}"] {
            assert_eq!(
                recovered_kinds(src),
                [ident("x"), LBrace, RBrace, Newline, Eof],
                "{src}"
            );
            assert_eq!(found(src).len(), 1, "{src}");
        }
        // No `Newline` after the `{`, with the `;` or without it.
        assert_eq!(all_kinds("{;\n}"), [LBrace, RBrace, Newline, Eof]);
    }

    #[test]
    fn a_cut_interpolation_leaves_no_semicolon_count() {
        use TokenKind::{Eof, Eq, Fn, LBrace, LParen, Let, Newline, RBrace, RParen, Str};
        // The line break cuts the literal. A `;` in the interpolation, or in a block in it, is
        // not among the tokens that remain, so the count of them is not left stale: the `Newline`
        // after the literal still comes, and nothing underflows.
        for src in [
            "fn main() {\n    let s = \"{a;\n}",
            "fn main() {\n    let s = \"{;;\n}",
            "fn main() {\n    let s = \"{ { a;\n}",
            "fn main() {\n    let s = \"{ { a;;\n}",
        ] {
            assert_eq!(
                recovered_kinds(src),
                [
                    Fn,
                    ident("main"),
                    LParen,
                    RParen,
                    LBrace,
                    Let,
                    ident("s"),
                    Eq,
                    Str(String::new()),
                    Newline,
                    RBrace,
                    Newline,
                    Eof
                ],
                "{src}"
            );
            assert_eq!(found(src), [(Code::LiteralNotClosed, 2, 13)], "{src}");
        }
    }

    #[test]
    fn brace_on_new_line_after_a_semicolon_joins_its_statement() {
        // The join replaces the gap by a space, so a gap that holds a `;` makes it unsafe. The
        // statement is the one after the last `;` outside brackets.
        for (src, safe, joined) in [
            (
                "fn main() {\n    let x = 1; if c\n    { }\n}",
                true,
                "fn main() {\n    let x = 1; if c { }\n}",
            ),
            (
                "fn main() {\n    if c\n    ; { }\n}",
                false,
                "fn main() {\n    if c { }\n}",
            ),
            (
                "fn main() {\n    if c;\n    { }\n}",
                false,
                "fn main() {\n    if c { }\n}",
            ),
            ("let x = 1; if f(1)\n{ }", true, "let x = 1; if f(1) { }"),
            // Neither does a `;` inside `[ ]` or in an interpolation.
            (
                "fn main() {\n    if xs == [0; 3]\n    { }\n}",
                true,
                "fn main() {\n    if xs == [0; 3] { }\n}",
            ),
            (
                "fn main() {\n    if \"{a; b}\" == c\n    { }\n}",
                true,
                "fn main() {\n    if \"{a; b}\" == c { }\n}",
            ),
        ] {
            let d = only(src);
            assert_eq!(d.code(), Code::BraceOnNewLine, "{src}");
            assert_eq!(fix_edits(&d).map(|(safe, _)| safe), Some(safe), "{src}");
            assert_eq!(apply_fix(src, &d), joined, "{src}");
        }
    }

    /// `@` lexes as its own token, separate from the name that follows it.
    #[test]
    fn at_should_lex_as_its_own_token() {
        let src = "@inline";
        assert_eq!(
            dump(src, &tokens(src)),
            "1:1 At @\n1:2 Ident inline\n1:8 Newline\n1:8 Eof\n"
        );
    }

    /// A line break after a reserved word attribute emits no `Newline`, while one after `)` does.
    #[test]
    fn line_break_after_a_reserved_word_should_give_no_newline() {
        let reserved = "@test\nfn f() {}";
        let reserved_tokens = tokens(reserved);
        let at_test = reserved_tokens
            .iter()
            .position(|t| t.kind == TokenKind::Reserved("test"))
            .expect("should contain `test`");
        assert_eq!(reserved_tokens[at_test + 1].kind, TokenKind::Fn);

        let args = "@deprecated(reason: \"x\")\nfn f() {}";
        let args_tokens = tokens(args);
        let at_rparen = args_tokens
            .iter()
            .position(|t| t.kind == TokenKind::RParen)
            .expect("should contain `)`");
        assert_eq!(args_tokens[at_rparen + 1].kind, TokenKind::Newline);
    }

    /// A line break after an attribute resets the statement tracker so a following multi-line
    /// header or associated type choice starts a fresh statement.
    #[test]
    fn statement_tracker_should_reset_after_attribute_line_break() {
        let generic = "@test\nfn _f<\n    T\n>() {}\nfn main() {}";
        let generic_tokens = tokens(generic);
        let t_index = generic_tokens
            .iter()
            .position(|t| t.kind == ident("T"))
            .expect("should contain `T`");
        assert_eq!(generic_tokens[t_index + 1].kind, TokenKind::Gt);

        let choice = "interface Source { type Item }\nstruct _S: Source {\n    @test\n    type Item = Box<i64>\n    a: i64\n}\nfn main() {}";
        let choice_tokens = tokens(choice);
        let gt_index = choice_tokens
            .iter()
            .position(|t| t.kind == TokenKind::Gt)
            .expect("should contain `>`");
        assert_eq!(choice_tokens[gt_index + 1].kind, TokenKind::Newline);
    }

    /// An unclosed interpolation that spans an attribute's `(` drops its attribute state when
    /// cut, while one inside the arguments keeps the state open.
    #[test]
    fn unclosed_interpolation_should_keep_attribute_state_consistent() {
        let cut_outer = "fn a() {}\n(\"{ @x(\n); fn b() {}";
        let outer_semi = cut_outer.find(';').expect("should contain `;`");
        let outer = lex(cut_outer).expect("the lexer recovers");
        assert_eq!(found(cut_outer), [(Code::LiteralNotClosed, 2, 2)]);
        assert_eq!(
            outer
                .warnings
                .iter()
                .map(|d| at(cut_outer, d))
                .collect::<Vec<_>>(),
            [(Code::RedundantSemicolon, 3, 2)]
        );
        assert!(
            outer
                .tokens
                .iter()
                .all(|t| t.span != Span::new(outer_semi, outer_semi + 1))
        );

        let cut_inner = "fn a() {}\n@x(\"a {b\n); fn b() {}";
        let inner_semi = cut_inner.find(';').expect("should contain `;`");
        let inner = lex(cut_inner).expect("the lexer recovers");
        assert_eq!(found(cut_inner), [(Code::LiteralNotClosed, 2, 4)]);
        assert_eq!(inner.warnings, Vec::new());
        assert!(inner.tokens.iter().any(
            |t| t.span == Span::new(inner_semi, inner_semi + 1) && t.kind == TokenKind::Newline
        ));
    }

    /// When `track_closer` pops an unclosed attribute's `(` on an outer `}`, the lexer leaves
    /// `Attr::Args`. A later `@inline;` then separates, and a later `(1);` stays redundant.
    #[test]
    fn recovered_attribute_paren_should_leave_attr_args() {
        let attr_after = "struct S {\n    @x(\"unclosed\n}\n@inline; fn b() {}\nfn main() {}";
        let attr_semi = attr_after.find(';').expect("should contain `;`");
        let after = lex(attr_after).expect("the lexer recovers");
        assert_eq!(found(attr_after), [(Code::LiteralNotClosed, 2, 8)]);
        assert_eq!(after.warnings, Vec::new());
        assert!(
            after
                .tokens
                .iter()
                .any(|t| t.span == Span::new(attr_semi, attr_semi + 1)
                    && t.kind == TokenKind::Newline)
        );

        let group_after = "struct S {\n    @x(\"unclosed\n}\n(1); fn b() {}\nfn main() {}";
        let group = lex(group_after).expect("the lexer recovers");
        assert_eq!(found(group_after), [(Code::LiteralNotClosed, 2, 8)]);
        assert_eq!(
            group
                .warnings
                .iter()
                .map(|d| at(group_after, d))
                .collect::<Vec<_>>(),
            [(Code::RedundantSemicolon, 4, 4)]
        );

        let semi_after = "struct S {\n    @x(\"unclosed\n}; fn b() {}\nfn main() {}";
        let semi = lex(semi_after).expect("the lexer recovers");
        assert_eq!(found(semi_after), [(Code::LiteralNotClosed, 2, 8)]);
        assert_eq!(
            semi.warnings
                .iter()
                .map(|d| at(semi_after, d))
                .collect::<Vec<_>>(),
            [(Code::RedundantSemicolon, 3, 2)]
        );
    }

    /// `--emit tokens` prints the new tokens by name.
    #[test]
    fn the_new_tokens_should_print_as_written() {
        let src = "interface extend Self &";
        assert_eq!(
            dump(src, &tokens(src)),
            "1:1 Interface interface\n1:11 Extend extend\n1:18 SelfType Self\n1:23 Amp &\n1:24 Eof\n"
        );
    }

    #[test]
    fn dump_format() {
        let src = "fn main() { loop {} }\n";
        assert_eq!(
            dump(src, &tokens(src)),
            "1:1 Fn fn\n1:4 Ident main\n1:8 LParen (\n1:9 RParen )\n1:11 LBrace {\n1:13 Loop loop\n1:18 LBrace {\n1:19 RBrace }\n1:21 RBrace }\n1:22 Newline\n1:22 Eof\n"
        );
    }

    #[test]
    fn reports_every_bad_character() {
        let src = "fn main() {\n    let a = 1 $ 2\n    let b = 3 # 4\n}";
        let lexed = lex(src).expect("the lexer recovers");
        let found: Vec<_> = lexed.diagnostics.iter().map(|d| at(src, d)).collect();
        assert_eq!(
            found,
            [
                (Code::UnexpectedCharacter, 2, 15),
                (Code::UnexpectedCharacter, 3, 15)
            ]
        );
        let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
        assert!(kinds.contains(&int(2)), "{kinds:?}");
        assert!(kinds.contains(&int(4)), "{kinds:?}");
    }

    #[test]
    fn bracket_error_yields_to_a_skip() {
        let src = "fn main() {\n    $\n    print((1)\n}";
        assert_eq!(at(src, &fatal(src)), (Code::UnexpectedCharacter, 2, 5));
    }

    #[test]
    fn unclosed_string_that_unbalances_should_recover() {
        let src = "fn main() { print(\"abc) }";
        assert_eq!(at(src, &only(src)), (Code::LiteralNotClosed, 1, 19));
    }

    /// The literal ate the `)`, so the `}` pops the `(` too.
    #[test]
    fn closer_after_unclosed_string_should_pop_to_its_opener() {
        let src = "{ f(\"a\n}\n";
        assert_eq!(at(src, &only(src)), (Code::LiteralNotClosed, 1, 5));
        assert!(lex(src).is_ok_and(|l| l.tokens.iter().any(|t| t.kind == TokenKind::RBrace)));
    }

    /// The `(` opens after the literal, which cannot have eaten its `)`: the `}` is a real
    /// bracket error, so it does not pop the `(`.
    #[test]
    fn closer_after_unclosed_string_should_not_pop_an_opener_after_the_string() {
        let src = "{ \"a\nf(\n}\n";
        assert_eq!(at(src, &fatal(src)), (Code::LiteralNotClosed, 1, 3));
    }

    #[test]
    fn stray_closer_after_unclosed_string_should_be_dropped() {
        let src = "\"a\n)\n";
        assert_eq!(at(src, &only(src)), (Code::LiteralNotClosed, 1, 1));
        assert!(lex(src).is_ok_and(|l| l.tokens.iter().all(|t| t.kind != TokenKind::RParen)));
    }

    /// The `)` is text of the interpolation to pop to, not the `(` below its `{`.
    #[test]
    fn closer_in_interpolation_after_unclosed_string_should_not_pop_below_the_frame() {
        let src = "f(\"a\n\"{x)}\"\n";
        assert_eq!(at(src, &only(src)), (Code::LiteralNotClosed, 1, 3));
        assert!(lex(src).is_ok_and(|l| l.tokens.iter().all(|t| t.kind != TokenKind::RParen)));
    }

    /// The closers of the popped brackets, innermost first, have no width and sit at the closer.
    #[test]
    fn popped_brackets_should_get_closers_of_no_width_in_order() {
        use TokenKind::{RBrace, RBracket, RParen};
        for (src, closer, added) in [
            ("f({[ \"a\n)\n", RParen, [RBracket, RBrace]),
            ("[({ \"a\n]\n", RBracket, [RBrace, RParen]),
            ("{[( \"a\n}\n", RBrace, [RParen, RBracket]),
        ] {
            let at = src.find(['\n']).expect("a line end") + 1;
            let tokens = lex(src).expect("the lexer recovers").tokens;
            let after: Vec<_> = tokens.iter().filter(|t| t.span.start() >= at).collect();
            let [first, second, last, ..] = after.as_slice() else {
                panic!("expected the closers and a closer in {src:?}");
            };
            assert_eq!(
                (&first.kind, &second.kind, &last.kind),
                (&added[0], &added[1], &closer)
            );
            assert!(first.span.range().is_empty() && second.span.range().is_empty());
            assert_eq!((first.span.start(), second.span.start()), (at, at));
        }
    }

    /// The `}` finds the interpolation's own `{` only at the frame's brace, which it must not pop.
    #[test]
    fn closer_of_the_interpolation_after_unclosed_string_should_be_dropped() {
        let src = "\"a\n\"{g(x}\"\n";
        let ds = recovered(src);
        let codes: Vec<_> = ds.iter().map(|d| at(src, d)).collect();
        assert_eq!(
            codes,
            [
                (Code::LiteralNotClosed, 1, 1),
                (Code::LiteralNotClosed, 2, 7)
            ]
        );
    }

    #[test]
    fn plain_bracket_error_should_stay_fatal_in_a_longer_source() {
        assert_eq!(fatal("f(]").code(), Code::UnexpectedClosingBracket);
    }

    /// `&` is a valid operator token, so a bracket error is reported directly unless an earlier
    /// unknown character appears first.
    #[test]
    fn a_bracket_error_should_report_at_the_bracket_after_ampersand() {
        let src = "&]";
        assert_eq!(at(src, &fatal(src)), (Code::UnexpectedClosingBracket, 1, 2));
        let src = "fn f() {\n    let a = 1 & 2\n    print(a]\n}";
        assert_eq!(
            at(src, &fatal(src)),
            (Code::UnexpectedClosingBracket, 3, 12)
        );
        let src = "fn f<T: A & B>(x: T) ]";
        assert_eq!(
            at(src, &fatal(src)),
            (Code::UnexpectedClosingBracket, 1, 22)
        );
        // An unknown character before the bracket error is reported first.
        let src = "$ &]";
        assert_eq!(at(src, &fatal(src)), (Code::UnexpectedCharacter, 1, 1));
        let src = "& $]";
        assert_eq!(at(src, &fatal(src)), (Code::UnexpectedCharacter, 1, 3));
    }

    /// `&` is now a valid token, so a bracket error stops the lexer with the bracket diagnostic.
    #[test]
    fn a_bracket_error_after_ampersand_should_offer_no_fix() {
        for (src, code) in [
            (
                "fn f() {\n    let a = 1 & 2\n    print(a]\n}",
                Code::UnexpectedClosingBracket,
            ),
            (
                "fn main() {\n    let a = (1 & 2\n}",
                Code::UnexpectedClosingBracket,
            ),
            (
                "fn main() {\n    let a & b = (1\n}",
                Code::UnexpectedClosingBracket,
            ),
            ("fn f(a & b) ]", Code::UnexpectedClosingBracket),
        ] {
            let d = fatal(src);
            assert_eq!(d.code(), code, "{src}");
            assert_eq!(fix_edits(&d), None, "{src}");
        }
    }

    /// `&` is a valid token everywhere, so bracket errors are reported at the bad bracket.
    #[test]
    fn a_bracket_error_with_ampersand_in_header_should_report_at_the_bracket() {
        for (src, expected) in [
            // The bounds of an associated type.
            (
                "interface A {}\ninterface B {}\ninterface I { type Item: A & B }\nfn main() { ] }",
                (Code::UnexpectedClosingBracket, 4, 13),
            ),
            // A header that follows the `}` of an item.
            (
                "fn a() {} fn f<T: A & B>() ]",
                (Code::UnexpectedClosingBracket, 1, 28),
            ),
            // The `&` of a second parameter, whose `:` comes after the first one's `,`.
            (
                "fn f<T: A & B, U: C & D>() ]",
                (Code::UnexpectedClosingBracket, 1, 28),
            ),
            // A `,` inside the arguments of a bound does not start the next parameter.
            (
                "fn f<T: A<X, Y> & B>() ]",
                (Code::UnexpectedClosingBracket, 1, 24),
            ),
            // An associated type that follows the `}` of an item on the same line.
            (
                "interface I { fn a() {} type Item: A & B }\nfn main() { ] }",
                (Code::UnexpectedClosingBracket, 2, 13),
            ),
            // No `:` before the `&`, in the first parameter and in a later one.
            ("fn f<T & U>() ]", (Code::UnexpectedClosingBracket, 1, 15)),
            (
                "fn f<T: A, U & B>() ]",
                (Code::UnexpectedClosingBracket, 1, 21),
            ),
            // A `:` of an earlier parameter does not reach the next.
            (
                "fn f<T: A & B, U & C>() ]",
                (Code::UnexpectedClosingBracket, 1, 25),
            ),
        ] {
            assert_eq!(at(src, &fatal(src)), expected, "{src}");
        }
    }

    #[test]
    fn bracket_error_alone_is_reported() {
        let d = fatal("(}");
        assert_eq!(d.code(), Code::UnexpectedClosingBracket);
        assert_eq!(d.span(), Span::new(1, 2));
    }

    #[test]
    fn a_lone_ampersand_should_describe_itself() {
        assert_eq!(TokenKind::Amp.describe(), "`&`");
    }

    /// A bracket in a string is text.
    #[test]
    fn string_holds_brackets() {
        use TokenKind::{Eof, LParen, Newline, RParen};
        assert_eq!(
            all_kinds("print(\"a)\")\n"),
            [ident("print"), LParen, str("a)"), RParen, Newline, Eof]
        );
    }

    /// A string that is not closed takes the rest of its line, and lexing goes on at the next.
    #[test]
    fn string_without_a_close_ends_at_the_line() {
        use TokenKind::{Eof, Eq, Let, Newline};
        let src = "let n = \"abc\nlet m = 1\n";
        let lexed = lex(src).expect("the lexer recovers");
        assert_eq!(lexed.diagnostics.len(), 1, "{:?}", lexed.diagnostics);
        let kinds: Vec<_> = lexed.tokens.iter().map(|t| t.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                Let,
                ident("n"),
                Eq,
                str("abc"),
                Newline,
                Let,
                ident("m"),
                Eq,
                int(1),
                Newline,
                Eof
            ]
        );
        assert_eq!(line_col(src, lexed.tokens[5].span.start()), (2, 1));
    }

    #[test]
    fn quote_at_end_of_file() {
        let src = "fn main() {}\n\"";
        let d = only(src);
        assert_eq!(at(src, &d), (Code::LiteralNotClosed, 2, 1));
        assert_eq!(d.span(), Span::new(13, 14));
    }

    #[test]
    fn bad_char_at_end_of_file() {
        assert_eq!(err("fn main() {}\n$"), (Code::UnexpectedCharacter, 2, 1));
    }

    #[test]
    fn brace_on_its_own_line_lexes_as_one_line() {
        let lexed = lex("fn main()\n{\n}").expect("the lexer recovers");
        assert_eq!(lexed.diagnostics.len(), 1, "{:?}", lexed.diagnostics);
        let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(kinds, all_kinds("fn main() {\n}"));
        // After `else` no line break was pushed, so none is dropped.
        let lexed = lex("fn main() { print(if c { 1 } else\n{ 2 }) }").expect("the lexer recovers");
        let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            all_kinds("fn main() { print(if c { 1 } else { 2 }) }")
        );
    }

    /// Diagnostics come in source order, from literals, interpolations, escapes and stray text
    /// alike: the parser finds an item's diagnostics by binary search.
    #[test]
    fn diagnostics_come_in_source_order() {
        for src in [
            "fn main() {\n    print(\"{1:zz} {0X1}\") // c $\n    let c = 'ab' $ \"q\n}\n",
            "fn main() {\n    let s = \"\\q {0X1:>} \\z\n    print(0X2)\n}\n",
            "fn main() {\n    print(\"a{\"b{0X1}\"}\" $ 0B1)\n}\n",
        ] {
            let lexed = lex(src).expect("the lexer recovers");
            let starts: Vec<usize> = lexed.diagnostics.iter().map(|d| d.span().start()).collect();
            assert!(starts.len() > 2 && starts.is_sorted(), "{src}: {starts:?}");
        }
    }

    #[test]
    fn bad_literal_lexes_as_zero() {
        let lexed = lex("let a = 1_\nlet b = 2").expect("the lexer recovers");
        assert_eq!(lexed.diagnostics.len(), 1, "{:?}", lexed.diagnostics);
        let ints: Vec<_> = lexed
            .tokens
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| matches!(k, TokenKind::Int(_)))
            .collect();
        assert_eq!(ints, [int(0), int(2)]);
    }

    /// The `(code, line, col)` of every diagnostic of `src`, which the lexer recovers from.
    fn found(src: &str) -> Vec<(Code, usize, usize)> {
        let lexed = lex(src).expect("the lexer recovers");
        lexed.diagnostics.iter().map(|d| at(src, d)).collect()
    }

    #[test]
    fn a_skip_damages_its_line() {
        use Code::{
            BraceOnNewLine, BracketOnNewLine, CommentInInterpolation, ElseOnNewLine,
            LeadingBinaryMinus, LiteralNotClosed, UnexpectedCharacter,
        };
        for (src, want) in [
            // Text skipped on the previous line: the line-start error may be its consequence.
            (
                "fn main() {\n    let a = 1 $\n        - 2\n}",
                vec![(UnexpectedCharacter, 2, 15)],
            ),
            (
                "fn main() {\n    f(a $\n        [0])\n}",
                vec![(UnexpectedCharacter, 2, 9)],
            ),
            (
                "fn main() {\n    if true $\n    {\n    }\n}",
                vec![(UnexpectedCharacter, 2, 13)],
            ),
            // A string that is not closed loses the rest of its line too.
            (
                "fn main() {\n    let x = 1 \"+\n        - 2\n}",
                vec![(LiteralNotClosed, 2, 15)],
            ),
            (
                "fn main() {\n    let x = \"{a\n        - 2\n}",
                vec![(LiteralNotClosed, 2, 13)],
            ),
            (
                "fn main() {\n    let x = \"{a // c\n        - 2\n}",
                vec![(CommentInInterpolation, 2, 17)],
            ),
            (
                "fn main() {\n    if don$e\n    {\n    }\n}",
                vec![(UnexpectedCharacter, 2, 11)],
            ),
            ("fn main()$\n{\n}", vec![(UnexpectedCharacter, 1, 10)]),
            (
                "fn main() { print(if c { 1 }$\nelse { 2 }) }",
                vec![(UnexpectedCharacter, 1, 29)],
            ),
            // A comment or blank line between does not repair the damaged line.
            (
                "fn main() {\n    let a = 1 $\n    // c\n\n    - 2\n}",
                vec![(UnexpectedCharacter, 2, 15)],
            ),
            // The skip starts the previous line.
            ("let t = a\n$b\n- c", vec![(UnexpectedCharacter, 2, 1)]),
            // Text skipped earlier on the current line.
            (
                "fn main() {\n    print(1)\n    $ { print(2) }\n}",
                vec![(UnexpectedCharacter, 3, 5)],
            ),
            ("let t = a\n$ - b", vec![(UnexpectedCharacter, 2, 1)]),
            // Independent: the skip is after the token, or before the previous line.
            (
                "let t = a\n- $ b",
                vec![(LeadingBinaryMinus, 2, 1), (UnexpectedCharacter, 2, 3)],
            ),
            (
                "fn main() {\n    let s = 1 $ 2\n    let t = s\n        - 1\n}",
                vec![(UnexpectedCharacter, 2, 15), (LeadingBinaryMinus, 4, 9)],
            ),
            (
                "fn main() {\n    let a = 1$\n    print(a)\n    {\n    }\n}",
                vec![(UnexpectedCharacter, 2, 14), (BraceOnNewLine, 4, 5)],
            ),
            (
                "fn main() {\n    f(a $ b,\n        c\n        [0])\n}",
                vec![(UnexpectedCharacter, 2, 9), (BracketOnNewLine, 4, 9)],
            ),
            (
                "fn main() {\n    print(if c $ {\n        1 }\n    else { 2 })\n}",
                vec![(UnexpectedCharacter, 2, 16), (ElseOnNewLine, 4, 5)],
            ),
        ] {
            assert_eq!(found(src), want, "{src}");
        }
    }

    #[test]
    fn each_brace_fix_holds_alone() {
        // Each safe join, applied alone, leaves the other diagnostics where they were, and the
        // result parses as lexed, with no other join applied.
        for (src, left) in [
            (
                "fn main()\n{\n    if true\n    {\n    }\n}",
                vec![(Code::BraceOnNewLine, 3, 5), (Code::BraceOnNewLine, 2, 1)],
            ),
            // The `$` line is not the one before the `{`.
            (
                "fn f() {\n    let a = 1$\n}\nfn main()\n{\n}",
                vec![(Code::UnexpectedCharacter, 2, 14)],
            ),
        ] {
            let safe: Vec<_> = recovered(src)
                .into_iter()
                .filter(|d| fix_edits(d).is_some_and(|(safe, _)| safe))
                .collect();
            assert_eq!(safe.len(), left.len(), "{src}: {safe:?}");
            for (d, want) in safe.iter().zip(left) {
                let fixed = apply_fix(src, d);
                assert_eq!(found(&fixed), [want], "{fixed}");
                // The lexer's diagnostic stays the only one, and the tokens parse as lexed.
                let lexed = lex(&fixed).expect("the lexer recovers");
                let tokens = lexed.tokens.clone();
                let parsed = crate::parser::parse(lexed, false);
                let reported: Vec<_> = parsed.diagnostics.iter().map(|d| at(&fixed, d)).collect();
                assert_eq!(reported, [want], "{fixed}");
                let parsed = crate::parser::parse(
                    Lexed {
                        source: Source::new(&fixed, 0),
                        tokens,
                        diagnostics: Vec::new(),
                        warnings: Vec::new(),
                        comments: Vec::new(),
                        breaks: Vec::new(),
                    },
                    false,
                );
                assert!(
                    parsed.diagnostics.is_empty() && parsed.checkable,
                    "{fixed}: {:?}",
                    parsed.diagnostics
                );
            }
        }
    }

    /// A `>` at a line's end, and a `{` that starts the line after it, read their statement
    /// without scanning back to its start, so a comparison continued over many lines is read
    /// once: with plain operands, block operands (each `{` asks whether a header is open), and
    /// block operands with comparisons of their own, bare and in parentheses (an inner block's
    /// `>` must not cost the outer statement its place).
    #[test]
    fn continued_comparisons_should_be_judged_linearly() {
        for operand in ["a", "{ a }", "{ a >\n a }", "({ a >\n a })"] {
            let judged = |n: usize| {
                let chain = vec![operand; n].join(" >\n");
                JUDGED.set(0);
                lex_clean(&format!("fn f() {{\n    let b: bool = {chain}\n}}"))
                    .expect("the source should lex");
                JUDGED.get()
            };
            crate::mir::tests::assert_near_linear(judged(1000), judged(2000), judged(3000));
        }
    }

    /// A header's list that is not closed, or that holds a token other than a name or `,`,
    /// ends at its line break as before, and so does each line after it. A name on the next
    /// line goes on with the list, but the line break after that name ends the statement.
    #[test]
    fn a_malformed_header_list_should_keep_the_line_breaks_after_it() {
        use TokenKind::{Comma, Eof, Eq, Fn, LBrace, LParen, Let, Lt, Newline, RBrace, RParen};
        for (src, expected) in [
            (
                "fn f<T\n{\n    let a = 1\n    let b = 2\n}\nfn g() {}",
                vec![
                    Fn,
                    ident("f"),
                    Lt,
                    ident("T"),
                    LBrace,
                    Let,
                    ident("a"),
                    Eq,
                    int(1),
                    Newline,
                    Let,
                    ident("b"),
                    Eq,
                    int(2),
                    Newline,
                    RBrace,
                    Newline,
                    Fn,
                    ident("g"),
                    LParen,
                    RParen,
                    LBrace,
                    RBrace,
                    Newline,
                    Eof,
                ],
            ),
            (
                "fn f<T, 1\n    let a = 1\n    let b = 2",
                vec![
                    Fn,
                    ident("f"),
                    Lt,
                    ident("T"),
                    Comma,
                    int(1),
                    Newline,
                    Let,
                    ident("a"),
                    Eq,
                    int(1),
                    Newline,
                    Let,
                    ident("b"),
                    Eq,
                    int(2),
                    Newline,
                    Eof,
                ],
            ),
            (
                "fn f<T\n    a = 1\n    b = 2",
                vec![
                    Fn,
                    ident("f"),
                    Lt,
                    ident("T"),
                    ident("a"),
                    Eq,
                    int(1),
                    Newline,
                    ident("b"),
                    Eq,
                    int(2),
                    Newline,
                    Eof,
                ],
            ),
        ] {
            let lexed = lex(src).expect("the lexer should recover");
            let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
            assert_eq!(kinds, expected, "{src}");
        }
    }

    /// A header's list stays open through a bound, so a line break inside it leaves no `Newline`:
    /// after a bound's name, after a `&`, and after the `>` of a bound's arguments. An `extend`
    /// block's list opens at its second token. Only the line end after the header's `}` is left.
    #[test]
    fn a_line_break_inside_a_bound_list_should_leave_no_newline() {
        for src in [
            "fn f<T: I\n>(x: T) {}",
            "fn f<T: A &\n B>() {}",
            "extend<T\n> Stack<T> {}",
            "extend<T: A\n> Stack<T> {}",
            "interface Convert<T\n> {}",
            "fn to<T: Convert<Kelvin>\n>(x: T) {}",
            "fn to<T: Convert<Kelvin>\n, U>(x: T) {}",
            "fn to<T: Convert<Pair<A, B>>\n>(x: T) {}",
            "fn to<T: Convert<[i64]>\n>(x: T) {}",
            "fn to<T: Convert<[i64]\n>>(x: T) {}",
            "fn to<T: Convert<[i64\n]>>(x: T) {}",
            "fn to<T: Convert<K?>\n>(x: T) {}",
            "fn to<T: Convert<K?\n>>(x: T) {}",
            "fn to<T: Convert<K\n?>>(x: T) {}",
            "fn to<T: Convert<K??>\n>(x: T) {}",
            "fn to<T: Convert<Self>\n>(x: T) {}",
            "fn to<T: Convert<Self\n>>(x: T) {}",
            "fn to<T: Convert<S.Item>\n>(x: T) {}",
            "fn to<T: Convert<S.Item\n>>(x: T) {}",
            "fn to<T: Convert<S\n.Item>>(x: T) {}",
        ] {
            let breaks = all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count();
            assert_eq!(breaks, 1, "{src}");
            crate::parser::parse_ok(src);
        }
    }

    /// A line that starts with `&` or `:` goes on with an open bound list, as a line that ends
    /// with one does: the break leaves no more `Newline` than the same source on one line. The
    /// breaks come after a name, after the `>` of a bound's arguments, after a `//` comment and a
    /// blank line, and in every header and in a `type Item:` bound.
    #[test]
    fn a_line_start_ampersand_or_colon_should_go_on_with_a_bound_list() {
        let newlines = |src: &str| {
            all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count()
        };
        for (split, joined) in [
            ("fn f<T: A\n    & B>(x: T) {}", "fn f<T: A & B>(x: T) {}"),
            ("fn f<T\n    : A>(x: T) {}", "fn f<T: A>(x: T) {}"),
            (
                "fn f<T: A // c\n    & B>(x: T) {}",
                "fn f<T: A & B>(x: T) {}",
            ),
            ("fn f<T: A\n\n    & B>(x: T) {}", "fn f<T: A & B>(x: T) {}"),
            (
                "fn f<T: G<A>\n    & B>(x: T) {}",
                "fn f<T: G<A> & B>(x: T) {}",
            ),
            (
                "fn f<T: A\n    & B\n    & C>(x: T) {}",
                "fn f<T: A & B & C>(x: T) {}",
            ),
            ("struct S<T: A\n    & B> {}", "struct S<T: A & B> {}"),
            ("enum E<T: A\n    & B> {}", "enum E<T: A & B> {}"),
            ("interface I<T: A\n    & B> {}", "interface I<T: A & B> {}"),
            ("extend<T: A\n    & B> K<T> {}", "extend<T: A & B> K<T> {}"),
            (
                "interface I {\n    type Item: A\n        & B\n}",
                "interface I {\n    type Item: A & B\n}",
            ),
        ] {
            assert_eq!(newlines(split), newlines(joined), "{split}");
        }
    }

    /// A line that starts with `&&` is no bound separator, and `&` or `:` ends the statement
    /// where no bound list is open: a line break before it keeps its `Newline`. The last case has
    /// a `:` at the start of a line after the `type Item` that opens no list.
    #[test]
    fn a_line_start_ampersand_or_colon_should_end_the_statement_without_a_bound_list() {
        for (src, start) in [
            ("fn f<T: A\n    && B>(x: T) {}", TokenKind::AndAnd),
            ("fn g() {\n    let a = 1\n    & 2\n}", TokenKind::Amp),
            ("fn g() {\n    let a: i64\n    : 3\n}", TokenKind::Colon),
            (
                "interface I {\n    type Item\n        : A\n}",
                TokenKind::Colon,
            ),
        ] {
            let kinds = all_kinds(src);
            let at = kinds.iter().rposition(|k| *k == start);
            let before = at.map(|at| &kinds[at - 1]);
            assert_eq!(before, Some(&TokenKind::Newline), "{src}");
        }
    }

    /// A bound that is no interface keeps the list open too, so a line break before the `>` leaves
    /// no `Newline` and the checker reports the bound, as on one line.
    #[test]
    fn a_line_break_after_a_bound_that_is_no_interface_should_leave_no_newline() {
        for src in [
            "fn f<T: Self\n>(x: T) {}",
            "fn f<T: I?\n>(x: T) {}",
            "fn f<T: I??\n>(x: T) {}",
            "fn f<T: [I]\n>(x: T) {}",
            "fn f<T: S.Item\n>(x: T) {}",
            "fn f<T: A & Self\n>(x: T) {}",
        ] {
            let breaks = all_kinds(src)
                .iter()
                .filter(|k| **k == TokenKind::Newline)
                .count();
            assert_eq!(breaks, 1, "{src}");
        }
    }

    /// A token that is no name ends an open list, so the name after it does not go on with it.
    #[test]
    fn a_header_list_should_end_at_a_token_that_is_no_name() {
        let kinds = all_kinds("fn f<T 1 x\ny");
        let x = kinds.iter().position(|k| *k == ident("x"));
        assert_eq!(
            x.and_then(|at| kinds.get(at + 1)),
            Some(&TokenKind::Newline)
        );
    }

    /// A list ends at its own `>`, also after a bound's arguments, so a name on the next line
    /// starts a new statement.
    #[test]
    fn a_header_list_with_a_bound_should_end_at_its_own_greater_than() {
        let kinds = all_kinds("struct C<T: Convert<K>>: Shape\nfoo");
        let shape = kinds.iter().position(|k| *k == ident("Shape"));
        assert_eq!(
            shape.and_then(|at| kinds.get(at + 1)),
            Some(&TokenKind::Newline)
        );
    }

    /// Only a name goes on with a list: a number is no name, and after a `_` that stands where
    /// the header's name goes, the `<` opens no list.
    #[test]
    fn a_header_list_should_go_on_only_with_names() {
        for src in ["fn f<T\n    1>() {}", "fn _<\n    T\n>() {}"] {
            let kinds = all_kinds(src);
            let t = kinds.iter().position(|k| *k == ident("T"));
            let after = t.and_then(|t| kinds.get(t + 1));
            assert_eq!(after, Some(&TokenKind::Newline), "{src}");
        }
    }

    /// A list continued at the start of each line, so that each line break asks about it.
    #[test]
    fn a_long_header_list_over_many_lines_should_be_judged_once_per_token() {
        let params: Vec<String> = (0..1000).map(|i| format!("T{i}")).collect();
        let src = format!("fn f<\n    {}\n>(x: T0) {{}}", params.join("\n    , "));
        JUDGED.set(0);
        let tokens = tokens(&src);
        assert!(
            tokens[..tokens.len() - 2]
                .iter()
                .all(|t| t.kind != TokenKind::Newline),
            "the header should hold no `Newline`"
        );
        assert!(JUDGED.get() <= tokens.len(), "{} judged", JUDGED.get());
    }

    /// Only a line that ends in a name can leave a header's type-parameter list open, and a
    /// keyword cannot go on with one: no line break here reads the statement.
    #[test]
    fn a_line_break_that_cannot_go_on_with_a_header_list_should_not_read_the_statement() {
        for src in [
            "fn main() {\n    print(1)\n    print(1)\n}",
            "fn main() {\n    let a = b\n    let c = a\n}",
        ] {
            JUDGED.set(0);
            tokens(src);
            assert_eq!(JUDGED.get(), 0, "{src}");
        }
    }

    /// A `{` that starts a line finds its line and its statement. The work for this is about as
    /// large as the source and the tokens. It is not a new scan back for each token of the line.
    #[test]
    fn line_of_should_read_one_line() {
        let params: Vec<String> = (0..2000).map(|i| format!("a{i}: i64")).collect();
        let src = format!("fn f({})\n{{\n}}", params.join(", "));
        BACK_SCANNED.set(0);
        let lexed = lex(&src).expect("the lexer should recover");
        assert_eq!(lexed.diagnostics.len(), 1, "one E0004");
        let scanned = BACK_SCANNED.get();
        assert!(scanned <= 4 * src.len(), "{scanned} scanned");
    }

    /// Line-start `{` blocks in `( )`, where no `Newline` ends the statement, still find the
    /// statement from its recorded start.
    #[test]
    fn brace_chains_should_scan_once() {
        let src = format!("let x = f(\n{})", "{\n}\n".repeat(2000));
        BACK_SCANNED.set(0);
        let lexed = lex(&src).expect("the lexer should recover");
        assert!(lexed.diagnostics.len() >= 1999, "an E0004 for each block");
        let tokens = lexed.tokens.len();
        let scanned = BACK_SCANNED.get();
        assert!(
            scanned <= 4 * tokens,
            "{scanned} scanned of {tokens} tokens"
        );
    }

    /// A `{` after a short header finds the header's line with the same work, however many
    /// tokens come before it. The comment makes the join unsafe, which `line_of` checks.
    #[test]
    fn line_of_should_not_read_the_tokens_before_the_line() {
        let scanned = |n: usize| {
            let src = "fn f()\n// c\n{\n}\n".repeat(n);
            BACK_SCANNED.set(0);
            let lexed = lex(&src).expect("the lexer should recover");
            assert_eq!(lexed.diagnostics.len(), n, "an E0004 for each header");
            BACK_SCANNED.get()
        };
        let each = scanned(2) - scanned(1);
        assert_eq!(scanned(1001) - scanned(1000), each);
    }

    /// Blank lines and comments between two parameters, each of which a line break starts.
    #[test]
    fn a_long_gap_in_a_header_list_should_be_looked_through_once() {
        let gap = format!("\n{}\n    ", "\n// c".repeat(1000));
        let src = format!("fn f<\n    T{gap}, U>(a: T, b: U) {{}}");
        LOOKED.set(0);
        let tokens = tokens(&src);
        assert!(
            tokens[..tokens.len() - 2]
                .iter()
                .all(|t| t.kind != TokenKind::Newline),
            "the header should hold no `Newline`"
        );
        assert!(
            LOOKED.get() <= gap.len(),
            "{} bytes looked at",
            LOOKED.get()
        );
    }

    /// The text has a `//` comment and three line breaks, so that each list has offsets to move.
    #[test]
    fn lex_at_should_move_every_offset_up_by_the_base() {
        let text = "fn f() {}\n// c\nfn g() {}\n";
        let base = 1000;
        let (plain, moved) = (
            lex(text).expect("lexes"),
            lex_at(text, base).expect("lexes"),
        );
        let shift = |at: Span| Span::new(at.start() + base, at.end() + base);
        assert_eq!(moved.tokens.len(), plain.tokens.len());
        for (m, p) in moved.tokens.iter().zip(&plain.tokens) {
            assert_eq!((m.span, &m.kind), (shift(p.span), &p.kind));
            assert_eq!(moved.source.text(m.span), plain.source.text(p.span));
        }
        assert_eq!(moved.comments, [10 + base]);
        assert_eq!(moved.breaks, [9 + base, 14 + base, 24 + base]);
    }

    /// A bracket error stops the lexer at any base.
    #[test]
    fn lex_at_should_pass_on_a_bracket_error() {
        assert!(lex_at("fn f(", 0).is_err());
        assert!(lex_at("fn f(", 10).is_err());
    }

    /// A text at a base is the prelude, which has no diagnostic and no warning: the first one
    /// is the error. At base 0 it is a user's text, whose diagnostics stay.
    #[test]
    fn lex_at_should_refuse_a_diagnostic_or_a_warning_when_the_base_is_not_zero() {
        for (text, kind) in [
            ("enum P { A } \u{00a0}", "error"),
            ("x\n    y;\n", "warning"),
        ] {
            assert!(lex_at(text, 10).is_err(), "{kind}");
            let lexed = lex_at(text, 0).expect("a user's text lexes");
            assert_eq!(lexed.diagnostics.len() + lexed.warnings.len(), 1, "{kind}");
        }
    }

    #[test]
    fn lexer_should_keep_edge_semicolons_nested_bound_colons_and_line_breaks() {
        // `;` after a line break before `.` stays, and `;` between an item header and `{` stays.
        let dot_semi = lex("fn main() {\n    let x = 1\n    ;.len()\n}\n").expect("lexes");
        assert!(
            dot_semi
                .tokens
                .iter()
                .any(|t| t.kind == TokenKind::Semicolon)
        );
        let paren_dot_semi =
            lex("fn main() {\n    let _ = (\n        1\n        ;.len()\n    )\n}\n")
                .expect("lexes");
        assert!(
            paren_dot_semi
                .tokens
                .iter()
                .any(|t| t.kind == TokenKind::Semicolon)
        );
        let header_semi = lex("fn main(); { }\n").expect("lexes");
        assert!(
            header_semi
                .tokens
                .iter()
                .any(|t| t.kind == TokenKind::Semicolon)
        );
        let item_expr_semi = lex("fn main(); 1\n").expect("lexes");
        assert!(
            item_expr_semi
                .tokens
                .iter()
                .any(|t| t.kind == TokenKind::Newline)
        );

        // Nested `:` inside type parameter bounds and `>=` on a new line after a type parameter.
        let nested_colon = lex("fn f<T: A<B: C>>() {}\n").expect("lexes");
        assert_eq!(nested_colon.diagnostics, []);
        let nested_param_colon = lex("fn f<T, A<B: C>>() {}\n").expect("lexes");
        assert_eq!(nested_param_colon.diagnostics, []);
        let ge_break = lex("fn f<T\n>= 1>() {}\n").expect("lexes");
        assert!(ge_break.tokens.iter().any(|t| t.kind == TokenKind::Ge));

        // `else` on a new line inside `(...)` after a non-ending operator does not emit E0015.
        let else_after_op = lex("fn main() {\n    let _ = (1 +\n    else 2)\n}\n").expect("lexes");
        assert_eq!(else_after_op.diagnostics, []);
    }

    #[test]
    fn bitwise_tokens_and_nested_angle_layout_should_lex_cleanly() {
        use TokenKind::{
            AmpEq, Caret, CaretEq, Eof, Eq, Ge, Gt, Lt, Newline, PipeEq, Semicolon, Shl, ShlEq,
            Shr, ShrEq, Tilde,
        };
        assert_eq!(
            all_kinds("^ ~ << >> &= |= ^= <<= >>=\n"),
            [
                Caret, Tilde, Shl, Shr, AmpEq, PipeEq, CaretEq, ShlEq, ShrEq, Eof
            ]
        );
        // `>>` ends a struct field line when it closes a type annotation.
        let field_line = all_kinds("struct S {\n    b: Box<Box<i64>>\n    c: i64\n}\n");
        let shr_at = field_line
            .iter()
            .position(|k| *k == Shr)
            .expect("field line should hold `>>`");
        assert_eq!(field_line.get(shr_at + 1), Some(&Newline));
        // `>>` continues an expression line when it is an operator.
        let expr_line = all_kinds("fn main() {\n    let x = 8 >>\n    1\n}\n");
        let shr_at = expr_line
            .iter()
            .position(|k| *k == Shr)
            .expect("expr line should hold `>>`");
        assert_ne!(expr_line.get(shr_at + 1), Some(&Newline));
        // A `;` after `>>` closing a type annotation separates statements (`Newline`).
        let semi_after_shr = lex("struct S {\n    b: Box<Box<i64>>; c: i64\n}\n").expect("lexes");
        assert!(
            semi_after_shr
                .tokens
                .iter()
                .any(|t| t.kind == Newline && !t.span.range().is_empty()),
            "expected `;` after `>>` to become a separator"
        );
        assert!(
            semi_after_shr.tokens.iter().all(|t| t.kind != Semicolon),
            "did not expect a kept `;` after `>>`"
        );
        // A `{` on a new line after a header ending in `>>` reports E0004.
        let header_brace = recovered("fn make2() -> Box<Box<i64>>\n{\n}\n");
        assert_eq!(header_brace.len(), 1);
        assert_eq!(header_brace[0].code(), Code::BraceOnNewLine);
        // A bound list continues across a line break after `>>` into `& J`.
        let bound_cont = all_kinds("fn g<T: I<Box<i64>>\n& J>(x: T) {}\n");
        let shr_at = bound_cont
            .iter()
            .position(|k| *k == Shr)
            .expect("bound list should hold `>>`");
        assert_ne!(bound_cont.get(shr_at + 1), Some(&Newline));
        // A line break before `&=` inside a bound list is not treated as a bound continuation.
        let amp_eq_break = all_kinds("fn g<T: I<Box<i64>>\n&= J>(x: T) {}\n");
        let amp_eq_at = amp_eq_break
            .iter()
            .position(|k| *k == AmpEq)
            .expect("should lex `&=`");
        assert_eq!(amp_eq_break.get(amp_eq_at - 1), Some(&Newline));
        // A line break before `>>=` inside a bound list is not treated as a bound continuation.
        let shr_eq_break = all_kinds("fn g<T: I<Box<i64>>\n>>= J>(x: T) {}\n");
        let shr_eq_at = shr_eq_break
            .iter()
            .position(|k| *k == ShrEq)
            .expect("should lex `>>=`");
        assert_eq!(shr_eq_break.get(shr_eq_at - 1), Some(&Newline));
        // Sanity check that `<<`, `>>`, `>=`, `>`, `<`, `=` remain distinct.
        assert_eq!(
            all_kinds("a = b < c > d >= e << f >> g\n"),
            [
                ident("a"),
                Eq,
                ident("b"),
                Lt,
                ident("c"),
                Gt,
                ident("d"),
                Ge,
                ident("e"),
                Shl,
                ident("f"),
                Shr,
                ident("g"),
                Newline,
                Eof
            ]
        );
    }

    #[test]
    fn fail_token_should_describe_as_fail() {
        assert_eq!(TokenKind::Fail.describe(), "`fail`");
    }

    #[test]
    fn bitwise_token_names_should_match_source_text() {
        // GIVEN every bitwise and shift TokenKind variant
        let cases = [
            (TokenKind::Shl, "<<"),
            (TokenKind::Shr, ">>"),
            (TokenKind::Caret, "^"),
            (TokenKind::Tilde, "~"),
            (TokenKind::AmpEq, "&="),
            (TokenKind::PipeEq, "|="),
            (TokenKind::CaretEq, "^="),
            (TokenKind::ShlEq, "<<="),
            (TokenKind::ShrEq, ">>="),
        ];
        // WHEN TokenKind::describe is called
        // THEN each returns its exact backticked operator spelling
        for (kind, expected) in cases {
            assert_eq!(kind.describe(), format!("`{expected}`"));
        }
    }

    #[test]
    fn function_type_and_fat_arrow_layout_should_continue_cleanly() {
        // GIVEN multiline function-type parameters, arrow continuations, `=>` continuations,
        // and ADR 0055 attributes before generic headers that hold function types
        let cases = [
            ("fn f(g: (\n    i64,\n    mut [i64]\n) -> unit) {}\n", 1),
            (
                "@inline\nfn f(g: (\n    i64,\n    mut [i64]\n) -> unit) {}\n",
                2,
            ),
            ("fn f<T: Convert<(i64) -> unit\n>>(x: T) {}\n", 1),
            (
                "fn f<T: Convert<(\n    i64,\n    mut [i64]\n) -> unit\n>>(x: T) {}\n",
                1,
            ),
            ("fn f<T: Convert<(i64)\n    -> unit>>(x: T) {}\n", 1),
            ("fn f<T: Convert<(i64) -> (unit)\n>>(x: T) {}\n", 1),
            ("@test\nfn _f<T: Convert<(i64) -> Box<i64>\n>>() {}\n", 1),
            ("type F = (i64)\n    -> unit\n", 1),
            ("type F = (i64)\n    -> (i64)\n    -> i64\n", 1),
            ("fn main() {\n    let f = x =>\n        x + 1\n}\n", 2),
        ];
        // WHEN each source is lexed
        // THEN no line break splits the function type, bound list, or `=>` body
        for (src, expected) in cases {
            let lexed = lex(src).expect("the lexer should accept the source");
            assert_eq!(lexed.diagnostics, [], "{src}");
            let breaks = lexed
                .tokens
                .iter()
                .filter(|t| t.kind == TokenKind::Newline)
                .count();
            assert_eq!(breaks, expected, "{src}: {:?}", lexed.tokens);
        }
    }

    #[test]
    fn raw_and_multiline_strings_should_match_between_lf_and_crlf() {
        // GIVEN multiline non-raw and raw string literals with escapes, dedent, and line joins
        let lf = concat!(
            "fn main() {\n",
            "    let s = \"\"\"\n",
            "        first\n",
            "          indented\n",
            "\n",
            "        \"q\" and \"\" and \\\"\\\"\\\"\n",
            "        a\\nb\\tc\n",
            "        joined\\\n",
            "        line\n",
            "        \"\"\"\n",
            "    let a = r\"\"\"\n",
            "        a\\nb {x}\\\n",
            "        c\n",
            "        \"\"\"\n",
            "    let b = r#\"\"\"\n",
            "        keep \"\"\" and \\t\n",
            "        \"\"\"#\n",
            "    let c = \"\"\"\n",
            "    {x} a\n",
            "    b {y}\n",
            "    c\n",
            "    \"\"\"\n",
            "}\n",
        );
        let crlf = lf.replace('\n', "\r\n");
        // WHEN both LF and CRLF sources are lexed
        let lex_lf = lex(lf).expect("LF source should lex");
        let lex_crlf = lex(&crlf).expect("CRLF source should lex");
        // THEN decoded string values match and every `\n` offset is recorded in `breaks`
        assert_eq!(lex_lf.diagnostics, []);
        assert_eq!(lex_crlf.diagnostics, []);
        let strs = |toks: &[Token]| -> Vec<String> {
            toks.iter()
                .filter_map(|t| match &t.kind {
                    TokenKind::Str(s)
                    | TokenKind::StrHead(s)
                    | TokenKind::StrMiddle(s)
                    | TokenKind::StrTail(s) => Some(s.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(strs(&lex_lf.tokens), strs(&lex_crlf.tokens));
        assert_eq!(
            strs(&lex_lf.tokens),
            vec![
                "first\n  indented\n\n\"q\" and \"\" and \"\"\"\na\nb\tc\njoinedline",
                "a\\nb {x}\\\nc",
                "keep \"\"\" and \\t",
                "",
                " a\nb ",
                "\nc",
            ]
        );
        let expected_breaks =
            |s: &str| -> Vec<usize> { s.match_indices('\n').map(|(i, _)| i).collect() };
        assert_eq!(lex_lf.breaks, expected_breaks(lf));
        assert_eq!(lex_crlf.breaks, expected_breaks(&crlf));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table-driven test covering all multiline and raw string error cases"
    )]
    fn multiline_and_raw_string_errors_should_report_exact_codes_and_spans() {
        // GIVEN invalid multiline and raw string cases followed by code on later lines
        let cases = [
            (
                "fn main() {\n    let _ = \"\"\"hello\"\"\"\n}\n",
                Code::MultilineStringDelimiter,
                2,
                16,
            ),
            (
                "fn main() {\n    let _ = \"\"\" // comment\n    hi\n    \"\"\"\n}\n",
                Code::MultilineStringDelimiter,
                2,
                17,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    a\\ \n    b\n    \"\"\"\n}\n",
                Code::UnknownEscape,
                3,
                6,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    hi\"\"\"\n}\n",
                Code::MultilineStringDelimiter,
                3,
                7,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n  hi\n    \"\"\"\n}\n",
                Code::MultilineStringIndent,
                3,
                1,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n  {x}\n    \"\"\"\n}\n",
                Code::MultilineStringIndent,
                3,
                1,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n\thi\n    \"\"\"\n}\n",
                Code::MultilineStringIndent,
                3,
                1,
            ),
            (
                "fn main() {\n    let _ = \"{ \"\"\"\n    x\n    \"\"\" }\"\n}\n",
                Code::MultilineStringDelimiter,
                2,
                16,
            ),
            (
                "fn main() {\n    let _ = r\"unclosed\n}\n",
                Code::LiteralNotClosed,
                2,
                13,
            ),
            (
                "fn main() {\n    let _ = r#\"unclosed\"\n}\n",
                Code::LiteralNotClosed,
                2,
                13,
            ),
            (
                "fn main() {\n    let _ = r#\"\"\"hello\n}\n",
                Code::LiteralNotClosed,
                2,
                13,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    unclosed",
                Code::LiteralNotClosed,
                2,
                13,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    {a +\n    b}\n    \"\"\"\n}\n",
                Code::LiteralNotClosed,
                3,
                5,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    {\"unclosed\n    \"\"\"\n}\n",
                Code::LiteralNotClosed,
                3,
                6,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    {a // note}\n    \"\"\"\n}\n",
                Code::CommentInInterpolation,
                3,
                8,
            ),
        ];
        // WHEN each case is lexed
        // THEN exactly one diagnostic is reported at the expected code, line, and column,
        // and all `\n` offsets are preserved in `breaks`
        for (src, code, line, col) in cases {
            let lexed = lex(src).unwrap_or_else(|e| panic!("expected recovery for {src:?}: {e:?}"));
            assert_eq!(
                lexed.diagnostics.len(),
                1,
                "expected 1 diagnostic for {src:?}, got {:?}",
                lexed.diagnostics
            );
            assert_eq!(at(src, &lexed.diagnostics[0]), (code, line, col), "{src:?}");
            let expected_breaks: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
            assert_eq!(lexed.breaks, expected_breaks, "breaks mismatch for {src:?}");
        }
    }

    #[test]
    fn multiline_cut_recovery_should_preserve_following_semicolon_and_paren() {
        // GIVEN cut multiline interpolations followed immediately by `)` or `; let y = 1`
        let cases = [
            (
                "fn main() {\n    print(\"\"\"\n    {v:\"}\"\"\")\n}\n",
                Code::LiteralNotClosed,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    {a // n}\n    \"\"\"; let y = 1\n}\n",
                Code::CommentInInterpolation,
            ),
            (
                "fn main() {\n    let _ = \"\"\"\n    {a +\n    b}\n    \"\"\"; let y = 1\n}\n",
                Code::LiteralNotClosed,
            ),
        ];
        // WHEN each source is lexed
        // THEN only the cut diagnostic is reported, with zero W0007 warnings, balanced tokens,
        // and the tokens immediately after the closing `"""` preserved
        for (src, code) in cases {
            let lexed = lex(src).unwrap_or_else(|e| panic!("expected recovery for {src:?}: {e:?}"));
            assert_eq!(
                lexed.diagnostics.len(),
                1,
                "{src:?}: {:?}",
                lexed.diagnostics
            );
            assert_eq!(lexed.diagnostics[0].code(), code, "{src:?}");
            assert!(
                lexed.warnings.is_empty(),
                "expected no W0007 warnings for {src:?}, got {:?}",
                lexed.warnings
            );
            let expected_breaks: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
            assert_eq!(lexed.breaks, expected_breaks, "breaks mismatch for {src:?}");
            if src.contains("print(") {
                let rparens = lexed
                    .tokens
                    .iter()
                    .filter(|t| t.kind == TokenKind::RParen)
                    .count();
                assert_eq!(rparens, 2, "{src:?}: {:?}", lexed.tokens);
            } else {
                let has_y = lexed
                    .tokens
                    .iter()
                    .any(|t| t.kind == TokenKind::Ident(Symbol::intern("y")));
                assert!(
                    has_y,
                    "missing `y` after `;` for {src:?}: {:?}",
                    lexed.tokens
                );
                let has_sep_newline = lexed
                    .tokens
                    .iter()
                    .any(|t| t.kind == TokenKind::Newline && lexed.source.text(t.span) == ";");
                assert!(
                    has_sep_newline,
                    "missing separator `;` newline for {src:?}: {:?}",
                    lexed.tokens
                );
            }
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table test covering every byte-literal lexer diagnostic row"
    )]
    fn byte_literal_diagnostics_should_report_exact_codes_spans_and_fixes() {
        // GIVEN byte literals and byte string literals with lexical errors
        type ByteDiagCase<'a> = (
            &'a str,
            Code,
            (usize, usize, &'a str),
            Option<&'a [(usize, usize, &'a str)]>,
        );
        let wrap = |expr: &str| format!("fn main() {{\n    let _ = {expr}\n}}");
        let cases: &[ByteDiagCase<'_>] = &[
            ("b''", Code::NotOneCodePoint, (2, 13, "b''"), None),
            (
                "b'ab'",
                Code::NotOneCodePoint,
                (2, 13, "b'ab'"),
                Some(&[(1, 2, "\""), (4, 5, "\"")]),
            ),
            (
                "b'\\x41\\x42'",
                Code::NotOneCodePoint,
                (2, 13, "b'\\x41\\x42'"),
                Some(&[(1, 2, "\""), (10, 11, "\"")]),
            ),
            (
                "b'a\"b'",
                Code::NotOneCodePoint,
                (2, 13, "b'a\"b'"),
                Some(&[]),
            ),
            (
                "b'{a'",
                Code::NotOneCodePoint,
                (2, 13, "b'{a'"),
                Some(&[(1, 2, "\""), (4, 5, "\"")]),
            ),
            ("b'\\u{41}'", Code::UnknownEscape, (2, 15, "\\u"), Some(&[])),
            (
                "b\"\\{a}\"",
                Code::UnknownEscape,
                (2, 15, "\\{"),
                Some(&[(2, 2, "\\")]),
            ),
            ("\"\\x41\"", Code::UnknownEscape, (2, 14, "\\x"), None),
            ("b'\\x1'", Code::MalformedByteEscape, (2, 15, "\\x1"), None),
            ("b'\\x\\''", Code::MalformedByteEscape, (2, 15, "\\x"), None),
            (
                "b\"\\xGGabc\"",
                Code::MalformedByteEscape,
                (2, 15, "\\xGG"),
                None,
            ),
            ("b'ä'", Code::NonAsciiInByteLiteral, (2, 15, "ä"), None),
            ("b\"ä\"", Code::NonAsciiInByteLiteral, (2, 15, "ä"), None),
            ("br\"ä\"", Code::NonAsciiInByteLiteral, (2, 16, "ä"), None),
            ("b\"unclosed", Code::LiteralNotClosed, (2, 13, "b\""), None),
            (
                "br#\"unclosed",
                Code::LiteralNotClosed,
                (2, 13, "br#\""),
                None,
            ),
        ];
        // WHEN each program is lexed
        // THEN each reports exactly one diagnostic with the expected code, span, and fix
        for &(expr, code, (line, col, text), fix_spec) in cases {
            let src = wrap(expr);
            let expr_base = src.find(expr).expect("expr should be in wrapped src");
            let lexed =
                lex(&src).unwrap_or_else(|e| panic!("expected recovery for {expr:?}: {e:?}"));
            assert_eq!(
                lexed.diagnostics.len(),
                1,
                "{expr:?}: {:?}",
                lexed.diagnostics
            );
            let d = &lexed.diagnostics[0];
            assert_eq!(d.code(), code, "{expr:?}");
            let (got_line, got_col) = line_col(&src, d.span().start());
            assert_eq!(
                (got_line, got_col, lexed.source.text(d.span())),
                (line, col, text),
                "{expr:?}"
            );
            if let Some(expected_edits) = fix_spec {
                if expected_edits.is_empty() {
                    assert!(
                        d.fixes().is_empty(),
                        "{expr:?}: expected no fix, got {:?}",
                        d.fixes()
                    );
                } else {
                    assert_eq!(d.fixes().len(), 1, "{expr:?}: {:?}", d.fixes());
                    let fix = &d.fixes()[0];
                    assert!(!fix.safe(), "{expr:?}: fix should be unsafe");
                    let got_edits: Vec<(usize, usize, &str)> = fix
                        .edits()
                        .iter()
                        .map(|e| {
                            (
                                e.span().start() - expr_base,
                                e.span().end() - expr_base,
                                e.replacement(),
                            )
                        })
                        .collect();
                    assert_eq!(got_edits.as_slice(), expected_edits, "{expr:?}");
                }
            }
        }
    }

    #[test]
    fn byte_multiline_delimiters_should_report_one_e0200_with_zero_cascade() {
        // GIVEN unsupported multiline byte string forms followed by a statement
        let cases = [
            "fn main() {\n    let _ = b\"\"\"\n    hi\n    \"\"\"\n    let y = 1\n}\n",
            "fn main() {\n    let _ = b\"\"\"hi\"\"\"\n    let y = 1\n}\n",
            "fn main() {\n    let _ = br\"\"\"\n    hi\n    \"\"\"\n    let y = 1\n}\n",
            "fn main() {\n    let _ = br#\"\"\"\n    hi\n    \"\"\"#\n    let y = 1\n}\n",
        ];
        // WHEN each source is lexed
        // THEN exactly one E0200 is reported at 2:13 with exact breaks and post-literal lines
        for src in cases {
            let lexed = lex(src).unwrap_or_else(|e| panic!("expected recovery for {src:?}: {e:?}"));
            assert_eq!(
                lexed.diagnostics.len(),
                1,
                "{src:?}: {:?}",
                lexed.diagnostics
            );
            let d = &lexed.diagnostics[0];
            assert_eq!(d.code(), Code::MultilineStringDelimiter, "{src:?}");
            assert_eq!(line_col(src, d.span().start()), (2, 13), "{src:?}");
            let expected_breaks: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
            assert_eq!(lexed.breaks, expected_breaks, "{src:?}");
            let y_tok = lexed
                .tokens
                .iter()
                .find(|t| t.kind == TokenKind::Ident(Symbol::intern("y")))
                .expect("should keep `y` after recovery");
            let expected_y_line = src.lines().count() - 1;
            assert_eq!(
                line_col(src, y_tok.span.start()).0,
                expected_y_line,
                "{src:?}"
            );
        }
    }

    #[test]
    fn unclosed_multiline_recovery_should_not_emit_a_span_ending_with_newline() {
        // GIVEN sources where multiline opening recovery, byte-multiline recovery, or cut
        // interpolation recovery scans to EOF ending with `\n`
        let cases = [
            "// header\n// WHEN check(((r3  a\n    \"\"\", 1)\n}\n",
            "fn main() {\n    let _ = b\"\"\"hi\n}\n",
            "fn main() {\n    let _ = \"\"\"\n    {a +\n    b}\n",
        ];
        // WHEN front-end diagnostics are rendered
        // THEN no diagnostic panics on a span ending with a line break
        for src in cases {
            let lines = LineIndex::new(src);
            let (_, diagnostics) = crate::front_end::front_end(src);
            for d in &diagnostics {
                drop(d.render("test.sisu", src, &lines, false));
            }
        }
    }

    #[test]
    fn unclosed_brace_should_point_at_next_item_and_skip_indented_methods() {
        let missing_fn_close = "fn foo() {\n    let x = 1\n\nfn main() {\n    print(2)\n}\n";
        let err = lex(missing_fn_close).expect_err("unclosed brace should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        assert_eq!(line_col(missing_fn_close, err.span().start()), (1, 10));
        let secondary: Vec<_> = err
            .secondary()
            .iter()
            .map(|(s, _)| line_col(missing_fn_close, s.start()))
            .collect();
        assert_eq!(secondary, [(4, 1)]);

        let struct_with_method =
            "struct S {\n    fn m(self) -> i64 { 1 }\n\nfn main() {\n    print(1)\n}\n";
        let err = lex(struct_with_method).expect_err("unclosed struct brace should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        let secondary: Vec<_> = err
            .secondary()
            .iter()
            .map(|(s, _)| line_col(struct_with_method, s.start()))
            .collect();
        assert_eq!(secondary, [(4, 1)]);

        let alone = "fn main() {\n    print(1)\n";
        let err = lex(alone).expect_err("unclosed brace at EOF should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        assert_eq!(err.secondary(), []);

        // Space-indented opener, tab-indented opener, and inline `fn` after `;`.
        let space_indented = "    fn foo() {\n        let x = 1\n    fn bar() {}\n";
        let err = lex(space_indented).expect_err("unclosed space-indented brace should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        let secondary: Vec<_> = err
            .secondary()
            .iter()
            .map(|(s, _)| line_col(space_indented, s.start()))
            .collect();
        assert_eq!(secondary, [(3, 5)]);

        let tab_and_inline = "\tfn foo() {\n\t\tlet x = 1; fn inline_fn() {}\n\tfn bar() {}\n";
        let err = lex(tab_and_inline).expect_err("unclosed tabbed brace should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        let secondary: Vec<_> = err
            .secondary()
            .iter()
            .map(|(s, _)| line_col(tab_and_inline, s.start()))
            .collect();
        assert_eq!(secondary, [(3, 2)]);

        // Unclosed `(` must not attach the next-item label intended for `{`.
        let unclosed_paren = "fn a() {\n    print(1\n\nfn main() {}\n";
        let err = lex(unclosed_paren).expect_err("unclosed paren should fail");
        assert_eq!(err.code(), Code::UnclosedBracket);
        assert_eq!(err.secondary(), []);
    }

    #[test]
    fn next_item_before_close_should_scan_linearly_on_one_line() {
        crate::mir::tests::assert_near_linear_at(64, |n| {
            let src = format!("fn f() {{ {}", "fn ".repeat(n));
            BACK_SCANNED.set(0);
            let err = lex(&src).expect_err("unclosed brace should fail");
            assert_eq!(err.code(), Code::UnclosedBracket);
            assert_eq!(err.secondary(), []);
            BACK_SCANNED.get()
        });
    }
}
