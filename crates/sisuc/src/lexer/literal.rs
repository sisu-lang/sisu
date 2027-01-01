//! Literals: numbers (decimal, and `0x`, `0b` and `0o` with digit separators), `char` and
//! string literals, and the escapes in them.

use std::borrow::Cow;
use std::fmt;

use super::{Chars, Token, TokenKind, take_while};
use crate::diagnostic::{Diagnostic, DiagnosticKind, LiteralKind, MultilineDelimiterForm};
use crate::source::Span;

/// The number or `char` literal that starts at `source[start..]`, whose first char `chars` has
/// consumed, after the `tokens` before it. After an error it records the diagnostic and gives a
/// placeholder token, so that lexing and parsing go on.
pub(super) fn token(
    source: &str,
    start: usize,
    chars: &mut Chars<'_>,
    diagnostics: &mut Vec<Diagnostic>,
    tokens: &[Token],
) -> TokenKind {
    let (literal, placeholder) = if source[start..].starts_with('\'') {
        (char_literal(source, start, chars), TokenKind::Char('\0'))
    } else {
        // A `;` between is dropped later, so it must not change how the digits lex.
        let after_dot = tokens
            .iter()
            .rfind(|t| t.kind != TokenKind::Semicolon)
            .is_some_and(|t| matches!(t.kind, TokenKind::Dot | TokenKind::QuestionDot));
        (
            number(source, start, chars, after_dot),
            TokenKind::Int(Some(0)),
        )
    };
    literal.unwrap_or_else(|d| {
        diagnostics.push(d);
        placeholder
    })
}

/// A float literal's value rounded separately to `f64` and `f32` from its decimal text.
/// Neither field is NaN (`f32` may be infinite when out of range), so bit equality gives `Eq`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Float {
    pub(crate) f64: f64,
    pub(crate) f32: f32,
}

impl PartialEq for Float {
    fn eq(&self, other: &Float) -> bool {
        self.f64.to_bits() == other.f64.to_bits() && self.f32.to_bits() == other.f32.to_bits()
    }
}

impl Eq for Float {}

impl fmt::Display for Float {
    /// The shortest text that reads back as the same `f64`, always with a `.` or an exponent.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.f64)
    }
}

/// The literal that starts at the digit `source[start..]`, whose first char `chars` has consumed.
/// A prefixed literal takes every ASCII letter, digit and `_` after its prefix, so a wrong digit
/// is reported at that digit and not as the start of an identifier. A decimal one is a float when
/// a `.` and a digit, or an exponent, follow its digits, unless `after_dot`: a digit run right
/// after a `.` is an integer, so that `t.0.1` reads two elements.
fn number(
    source: &str,
    start: usize,
    chars: &mut Chars<'_>,
    after_dot: bool,
) -> Result<TokenKind, Diagnostic> {
    let prefix = if source[start..].starts_with('0') {
        chars.next_if(|&(_, c)| matches!(c, 'x' | 'X' | 'b' | 'B' | 'o' | 'O'))
    } else {
        None
    };
    let (radix, digits_at, end) = match prefix {
        Some((_, p)) => {
            let radix = match p.to_ascii_lowercase() {
                'x' => 16,
                'b' => 2,
                _ => 8,
            };
            let end = take_while(chars, source, |c| c.is_ascii_alphanumeric() || c == '_');
            (radix, start + 2, end)
        }
        None => (10, start, take_while(chars, source, is_digit_or_separator)),
    };
    let whole = Span::new(start, end);
    if let Some((_, prefix)) = prefix.filter(|_| digits_at == end) {
        return Err(DiagnosticKind::BasePrefixWithoutDigits { prefix, at: whole }.into());
    }
    // Everything that belongs to the literal is consumed before the first error is reported, so
    // that one error leaves nothing of it to lex.
    let separators = check_digits(source, digits_at, end, radix);
    let float = if prefix.is_none() && !after_dot {
        float_rest(source, start, end, chars)
    } else {
        Ok(None)
    };
    separators?;
    if let Some(float) = float? {
        return Ok(float);
    }
    let digits = &source[digits_at..end];
    let value = u64::from_str_radix(&without_separators(digits), radix).ok();
    // Reported last, so that its fix leaves a literal that lexes. A literal above `i64::MAX` may
    // still fail to settle as `i64` or any integer type, which the lexer cannot see. After a `.`
    // the parser takes only a name, so no change of the prefix gives a clean program: no fix.
    // shortcut: no fix after a `.` while the parser takes only a name there; give it back when
    // element access by position (`t.0`) lands.
    if let Some((_, p)) = prefix.filter(|(_, p)| p.is_ascii_uppercase()) {
        let at = Span::new(start, start + 2);
        let safe = if after_dot {
            None
        } else {
            Some(value.is_some_and(|v| v <= i64::MAX.cast_unsigned()))
        };
        return Err(DiagnosticKind::BasePrefixUpperCase {
            prefix: p,
            safe,
            at,
        }
        .into());
    }
    Ok(TokenKind::Int(value))
}

fn is_digit_or_separator(c: char) -> bool {
    c.is_ascii_digit() || c == '_'
}

/// The first error in the digit run `source[at..end]` of base `radix`: a `_` that does not sit
/// between two letters or digits of the run, or a letter or digit that is not of the base.
fn check_digits(source: &str, at: usize, end: usize, radix: u32) -> Result<(), Diagnostic> {
    let digits = &source[at..end];
    for (i, c) in digits.char_indices() {
        let at = at + i;
        let neighbor = |j: Option<usize>| {
            j.and_then(|j| digits.as_bytes().get(j))
                .is_some_and(u8::is_ascii_alphanumeric)
        };
        if c == '_' {
            if !neighbor(i.checked_sub(1)) || !neighbor(Some(i + 1)) {
                return Err(DiagnosticKind::DigitSeparator {
                    at: Span::new(at, at + 1),
                }
                .into());
            }
        } else if !c.is_digit(radix) {
            return Err(DiagnosticKind::DigitOutsideBase {
                digit: c,
                radix,
                at: Span::new(at, at + 1),
            }
            .into());
        }
    }
    Ok(())
}

/// What follows the decimal digits `source[start..end]`, whose last char `chars` has consumed:
/// the fraction and the exponent of a float, which `chars` then consumes too, or `None` when the
/// number is an integer. A `.` ends the integer when a `.` or the start of a name follows it, as
/// in `0..n` and `1.max(2)`; any other char after it is a float that lacks its digits.
fn float_rest(
    source: &str,
    start: usize,
    end: usize,
    chars: &mut Chars<'_>,
) -> Result<Option<TokenKind>, Diagnostic> {
    let mut float_end = end;
    let mut fraction = None;
    if source[end..].starts_with('.') {
        let after = source[end + 1..].chars().next();
        match after {
            Some(c) if c.is_ascii_digit() => {
                chars.next();
                float_end = take_while(chars, source, is_digit_or_separator);
                fraction = Some(end + 1);
            }
            Some(c) if c == '.' || c.is_ascii_alphabetic() || c == '_' => {}
            _ => {
                chars.next();
                return Err(DiagnosticKind::FloatNeedsDigits {
                    at: Span::new(end, end + 1),
                    fix: Span::new(end + 1, end + 1),
                }
                .into());
            }
        }
    }
    let exponent = chars
        .next_if(|&(_, c)| matches!(c, 'e' | 'E'))
        .map(|(e, _)| {
            chars.next_if(|&(_, c)| matches!(c, '+' | '-'));
            let digits_at = chars.peek().map_or(source.len(), |&(i, _)| i);
            float_end = take_while(chars, source, is_digit_or_separator);
            (e, digits_at)
        });
    if fraction.is_none() && exponent.is_none() {
        return Ok(None);
    }
    if let Some(at) = fraction {
        let fraction_end = exponent.map_or(float_end, |(e, _)| e);
        check_digits(source, at, fraction_end, 10)?;
    }
    if let Some((e, digits_at)) = exponent {
        if digits_at == float_end {
            return Err(DiagnosticKind::ExponentNeedsDigits {
                at: Span::new(e, digits_at),
            }
            .into());
        }
        check_digits(source, digits_at, float_end, 10)?;
    }
    let clean = without_separators(&source[start..float_end]);
    let f64_value = clean
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .ok_or_else(|| DiagnosticKind::FloatOutOfRange {
            ty: "f64",
            at: Span::new(start, float_end),
            use_at: None,
        })?;
    let f32_value = clean
        .parse::<f32>()
        .expect("decimal float text that parsed as f64 should parse as f32");
    Ok(Some(TokenKind::Float(Float {
        f64: f64_value,
        f32: f32_value,
    })))
}

/// `digits` without its `_` separators. Most literals have none, and keep their text uncopied.
pub(crate) fn without_separators(digits: &str) -> Cow<'_, str> {
    if digits.contains('_') {
        Cow::Owned(digits.replace('_', ""))
    } else {
        Cow::Borrowed(digits)
    }
}

/// The `char` literal that starts at the `'` at `source[start..]`, which `chars` has consumed.
/// It reads on to the closing `'`, so that an error leaves the rest of the literal behind it, or
/// to the line end when there is none. The first error is the one reported.
fn char_literal(
    source: &str,
    start: usize,
    chars: &mut Chars<'_>,
) -> Result<TokenKind, Diagnostic> {
    let mut error = None;
    let mut points = String::new();
    let end = loop {
        let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') else {
            return Err(error.unwrap_or_else(|| {
                DiagnosticKind::LiteralNotClosed {
                    kind: LiteralKind::Char,
                    at: Span::new(start, start + 1),
                    interpolation: false,
                    end_of_file: chars.peek().is_none(),
                }
                .into()
            }));
        };
        match c {
            '\'' => break i + 1,
            // A `\` at the line end is followed by the "not closed" error of a later turn.
            '\\' if line_ends(source, chars) => {}
            '\\' => match escape(source, i, chars, LiteralKind::Char) {
                Ok(c) => points.push(c),
                Err(d) => {
                    error.get_or_insert(d);
                }
            },
            c => points.push(c),
        }
    };
    if let Some(d) = error {
        return Err(d);
    }
    let mut points = points.chars();
    match (points.next(), points.next()) {
        (Some(c), None) => Ok(TokenKind::Char(c)),
        _ => Err(DiagnosticKind::NotOneCodePoint {
            at: Span::new(start, end),
            string: !source[start..end].contains(['"', '{', '}']),
            byte: false,
        }
        .into()),
    }
}

/// How a piece of a string literal's text ends.
pub(super) enum End {
    /// At the closing `"`.
    Quote,
    /// At the `{` of an interpolation.
    Brace,
    /// At a line break or the end of the file.
    Open,
}

/// Checks whether `source[after_prefix..]` is `k` `#` bytes followed by `"` and returns
/// `(hashes, is_multiline)`. For `k >= 1`, `"""` is multiline only when optional `' '` or `'\t'`
/// precede `\n`, `\r\n`, or EOF.
fn raw_after_prefix(source: &str, after_prefix: usize) -> Option<(usize, bool)> {
    let bytes = source.as_bytes();
    let hashes = bytes
        .get(after_prefix..)?
        .iter()
        .take_while(|&&b| b == b'#')
        .count();
    let quote = after_prefix + hashes;
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let is_multiline = source[quote..].starts_with("\"\"\"")
        && (hashes == 0 || {
            let rest = source[quote + 3..].trim_start_matches([' ', '\t']);
            rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n")
        });
    Some((hashes, is_multiline))
}

/// Checks whether `source[start..]` starts a raw string literal (`r` + `k` `#` + `"`).
/// Returns `Some((hashes, is_multiline))` when matched. For `k >= 1`, `r#"""` is multiline only
/// when optional `' '` or `'\t'` precede `\n`, `\r\n`, or EOF.
pub(crate) fn raw_prefix(source: &str, start: usize) -> Option<(usize, bool)> {
    if source.as_bytes().get(start) != Some(&b'r') {
        return None;
    }
    raw_after_prefix(source, start + 1)
}

/// Checks whether `source[start..]` starts a raw byte string literal (`br` + `k` `#` + `"`).
/// Returns `Some((hashes, is_multiline))` when matched. Uses the same opening-line lookahead as
/// `raw_prefix`, so `br#"""#` stays single-line.
pub(crate) fn raw_byte_prefix(source: &str, start: usize) -> Option<(usize, bool)> {
    if !source.get(start..).is_some_and(|s| s.starts_with("br")) {
        return None;
    }
    raw_after_prefix(source, start + 2)
}

/// A recognized `b`-prefixed literal starting at the `b` byte.
pub(super) enum BytePrefix {
    /// `b'...'`
    Byte,
    /// `b"..."`
    ByteStr,
    /// `b"""..."""` or `br"""..."""` (unsupported)
    MultilineByteStr { hashes: usize, open_len: usize },
    /// `br"..."` / `br#"..."#`
    RawByteStr { hashes: usize },
}

/// Classifies a `b`-prefixed literal starting at `source[start..]`.
pub(super) fn byte_prefix(source: &str, start: usize) -> Option<BytePrefix> {
    let rest = source.get(start..)?;
    if rest.starts_with("b'") {
        Some(BytePrefix::Byte)
    } else if rest.starts_with("b\"\"\"") {
        Some(BytePrefix::MultilineByteStr {
            hashes: 0,
            open_len: 4,
        })
    } else if rest.starts_with("b\"") {
        Some(BytePrefix::ByteStr)
    } else if let Some((hashes, is_multiline)) = raw_byte_prefix(source, start) {
        if is_multiline {
            Some(BytePrefix::MultilineByteStr {
                hashes,
                open_len: 2 + hashes + 3,
            })
        } else {
            Some(BytePrefix::RawByteStr { hashes })
        }
    } else {
        None
    }
}

/// Reads a single-line byte literal after its opening `b'` (already consumed).
pub(super) fn byte_literal(
    source: &str,
    start: usize,
    chars: &mut Chars<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> TokenKind {
    let mut error = None;
    let mut bytes = Vec::new();
    let end = loop {
        let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') else {
            diagnostics.push(error.unwrap_or_else(|| {
                not_closed(
                    Span::new(start, start + 2),
                    LiteralKind::Byte,
                    false,
                    chars.peek().is_none(),
                )
            }));
            return TokenKind::Byte(0);
        };
        match c {
            '\'' => break i + 1,
            '\\' if line_ends(source, chars) => {}
            '\\' => match byte_escape(source, i, chars, LiteralKind::Byte, '\'') {
                Ok(b) => bytes.push(b),
                Err(d) => {
                    error.get_or_insert(d);
                }
            },
            c if !c.is_ascii() => {
                error.get_or_insert_with(|| {
                    DiagnosticKind::NonAsciiInByteLiteral {
                        at: Span::new(i, i + c.len_utf8()),
                        raw: false,
                    }
                    .into()
                });
            }
            c => bytes.push(c as u8),
        }
    };
    if let Some(d) = error {
        diagnostics.push(d);
        return TokenKind::Byte(0);
    }
    if bytes.len() == 1 {
        TokenKind::Byte(bytes[0])
    } else {
        diagnostics.push(
            DiagnosticKind::NotOneCodePoint {
                at: Span::new(start, end),
                string: !source[start..end].contains('"'),
                byte: true,
            }
            .into(),
        );
        TokenKind::Byte(0)
    }
}

/// Reads a single-line byte string literal after its opening `b"` (already consumed).
pub(super) fn byte_string(
    source: &str,
    open: Span,
    chars: &mut Chars<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> TokenKind {
    let mut error = None;
    let mut bytes = Vec::new();
    loop {
        let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') else {
            diagnostics.push(error.unwrap_or_else(|| {
                not_closed(open, LiteralKind::ByteStr, false, chars.peek().is_none())
            }));
            return TokenKind::ByteStr(Vec::new());
        };
        match c {
            '"' => break,
            '\\' if line_ends(source, chars) => {}
            '\\' => match byte_escape(source, i, chars, LiteralKind::ByteStr, '"') {
                Ok(b) => bytes.push(b),
                Err(d) => {
                    error.get_or_insert(d);
                }
            },
            c if !c.is_ascii() => {
                error.get_or_insert_with(|| {
                    DiagnosticKind::NonAsciiInByteLiteral {
                        at: Span::new(i, i + c.len_utf8()),
                        raw: false,
                    }
                    .into()
                });
            }
            c => bytes.push(c as u8),
        }
    }
    if let Some(d) = error {
        diagnostics.push(d);
        TokenKind::ByteStr(Vec::new())
    } else {
        TokenKind::ByteStr(bytes)
    }
}

/// Reads a single-line raw byte string literal after its opening `br` + `hashes` `#` + `"`.
pub(super) fn raw_byte_string(
    source: &str,
    open: Span,
    chars: &mut Chars<'_>,
    hashes: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> TokenKind {
    let mut error = None;
    let mut bytes = Vec::new();
    while let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') {
        if c == '"'
            && source
                .as_bytes()
                .get(i + 1..i + 1 + hashes)
                .is_some_and(|tail| tail.iter().all(|&b| b == b'#'))
        {
            for _ in 0..hashes {
                chars.next();
            }
            if let Some(d) = error {
                diagnostics.push(d);
                return TokenKind::ByteStr(Vec::new());
            }
            return TokenKind::ByteStr(bytes);
        }
        if c.is_ascii() {
            bytes.push(c as u8);
        } else {
            error.get_or_insert_with(|| {
                DiagnosticKind::NonAsciiInByteLiteral {
                    at: Span::new(i, i + c.len_utf8()),
                    raw: true,
                }
                .into()
            });
        }
    }
    diagnostics.push(error.unwrap_or_else(|| {
        not_closed(open, LiteralKind::RawByteStr, false, chars.peek().is_none())
    }));
    TokenKind::ByteStr(Vec::new())
}

/// Decodes a byte escape after the `\` at `backslash`. `quote` is `'` for `b'...'` and `"` for
/// `b"..."`.
fn byte_escape(
    source: &str,
    backslash: usize,
    chars: &mut Chars<'_>,
    literal: LiteralKind,
    quote: char,
) -> Result<u8, Diagnostic> {
    let Some((at, c)) = chars.next() else {
        unreachable!("the caller checked that a char follows the backslash")
    };
    match c {
        'n' => Ok(b'\n'),
        't' => Ok(b'\t'),
        'r' => Ok(b'\r'),
        '0' => Ok(b'\0'),
        '\\' => Ok(b'\\'),
        '"' => Ok(b'"'),
        '\'' => Ok(b'\''),
        'x' => {
            let digits_at = at + 1;
            let mut end = digits_at;
            for _ in 0..2 {
                let Some((i, ch)) =
                    chars.next_if(|&(_, ch)| ch != quote && ch != '\\' && ch != '\n' && ch != '\r')
                else {
                    break;
                };
                end = i + ch.len_utf8();
            }
            let digits = &source[digits_at..end];
            if digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(
                    u8::from_str_radix(digits, 16)
                        .expect("two ASCII hex digits should parse as u8"),
                )
            } else {
                Err(DiagnosticKind::MalformedByteEscape {
                    at: Span::new(backslash, end),
                }
                .into())
            }
        }
        _ => Err(DiagnosticKind::UnknownEscape {
            found: c,
            at: Span::new(backslash, at + c.len_utf8()),
            literal,
        }
        .into()),
    }
}

/// Whether `source[at..]` starts `"""` followed by `hashes` consecutive `#` bytes.
pub(super) fn closes_multiline(source: &str, at: usize, hashes: usize) -> bool {
    let bytes = source.as_bytes();
    bytes.get(at..at + 3) == Some(b"\"\"\"")
        && bytes
            .get(at + 3..at + 3 + hashes)
            .is_some_and(|tail| tail.iter().all(|&b| b == b'#'))
}

/// Scans forward through `chars` until closing `"""` + `hashes` `#` or EOF, recording every
/// `\n` offset in `breaks`. Returns the byte offset immediately after the closing delimiter (or
/// `source.len()` at EOF).
pub(super) fn scan_to_multiline_close(
    source: &str,
    chars: &mut Chars<'_>,
    breaks: &mut Vec<usize>,
    hashes: usize,
) -> usize {
    while let Some((i, c)) = chars.next() {
        if c == '\n' {
            breaks.push(i);
        } else if c == '"' && closes_multiline(source, i, hashes) {
            for _ in 0..2 + hashes {
                chars.next();
            }
            return i + 3 + hashes;
        }
    }
    source.len()
}

/// One raw source line inside a multiline string piece, kept for deferred dedent.
pub(super) struct RawLine {
    pub(super) indent_span: Span,
    pub(super) indent_bytes: String,
    pub(super) text: String,
    pub(super) has_content: bool,
    pub(super) joined: bool,
}

/// Deferred dedent data for one `Str`, `StrHead`, `StrMiddle`, or `StrTail` token of a multiline
/// string literal.
pub(super) struct MultilinePiece {
    pub(super) token: usize,
    pub(super) leading_continuation: String,
    pub(super) leading_joined: bool,
    pub(super) lines: Vec<RawLine>,
}

/// How a piece of a multiline string literal ends.
pub(super) enum MultilineEnd {
    /// At the closing `"""` (with its leading whitespace prefix and span).
    Close { indent: String, indent_span: Span },
    /// At the `{` of an interpolation.
    Brace,
    /// At EOF before closing `"""`.
    Open,
}

/// Applies closing-delimiter indentation stripping across all pieces of a multiline string.
/// Returns the final text for each piece and the first `E0201` diagnostic if `report_indent` is
/// true.
pub(super) fn dedent_pieces(
    pieces: &[MultilinePiece],
    closing_indent: &str,
    closing_span: Span,
    report_indent: bool,
) -> (Vec<String>, Option<Diagnostic>) {
    let mut error = None;
    let mut out = Vec::with_capacity(pieces.len());
    for (pi, piece) in pieces.iter().enumerate() {
        let mut s = String::new();
        if pi > 0 {
            s.push_str(&piece.leading_continuation);
            if !piece.lines.is_empty() && !piece.leading_joined {
                s.push('\n');
            }
        }
        for (li, line) in piece.lines.iter().enumerate() {
            if line.has_content {
                if let Some(extra) = line.indent_bytes.strip_prefix(closing_indent) {
                    s.push_str(extra);
                } else if report_indent && error.is_none() {
                    error = Some(
                        DiagnosticKind::MultilineStringIndent {
                            at: line.indent_span,
                            closing: closing_span,
                        }
                        .into(),
                    );
                }
                s.push_str(&line.text);
            }
            if li + 1 < piece.lines.len() && !line.joined {
                s.push('\n');
            }
        }
        out.push(s);
    }
    (out, error)
}

/// Reads a single-line raw string after its opening `r` + `hashes` `#` + `"`.
pub(super) fn raw_single_line(
    source: &str,
    open: Span,
    chars: &mut Chars<'_>,
    hashes: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> String {
    let content_start = chars.peek().map_or(source.len(), |&(i, _)| i);
    while let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') {
        if c == '"'
            && source
                .as_bytes()
                .get(i + 1..i + 1 + hashes)
                .is_some_and(|tail| tail.iter().all(|&b| b == b'#'))
        {
            for _ in 0..hashes {
                chars.next();
            }
            return source[content_start..i].to_string();
        }
    }
    diagnostics.push(not_closed(
        open,
        LiteralKind::RawString,
        false,
        chars.peek().is_none(),
    ));
    String::new()
}

/// Validates and consumes the opening line of a multiline string (after the opening `"""`).
/// Returns `true` when the opening line ends at `\n` or `\r\n`, and `false` after recording an
/// error and recovering to the closing delimiter.
pub(super) fn check_multiline_opening(
    source: &str,
    chars: &mut Chars<'_>,
    breaks: &mut Vec<usize>,
    hashes: usize,
    open: Span,
    kind: LiteralKind,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    while chars.next_if(|&(_, c)| matches!(c, ' ' | '\t')).is_some() {}
    match chars.peek().copied() {
        Some((i, '\n')) => {
            chars.next();
            breaks.push(i);
            true
        }
        Some((i, '\r')) if source[i..].starts_with("\r\n") => {
            chars.next();
            chars.next();
            breaks.push(i + 1);
            true
        }
        None => {
            diagnostics.push(not_closed(open, kind, false, true));
            false
        }
        Some((i, c)) => {
            diagnostics.push(
                DiagnosticKind::MultilineStringDelimiter {
                    form: MultilineDelimiterForm::Opening,
                    at: Span::new(i, i + c.len_utf8()),
                }
                .into(),
            );
            let _ = scan_to_multiline_close(source, chars, breaks, hashes);
            false
        }
    }
}

/// Reads one piece of a multiline string literal, either from after the opening line break
/// (`resumed == false`) or from after an interpolation's `}` (`resumed == true`).
#[expect(
    clippy::too_many_arguments,
    reason = "multiline lexer state passes source cursor, breaks, delimiter config, and diagnostics"
)]
#[expect(
    clippy::too_many_lines,
    reason = "single loop handling resumed continuation, indent lines, escapes, and closing delimiter"
)]
pub(super) fn multiline_text(
    source: &str,
    chars: &mut Chars<'_>,
    breaks: &mut Vec<usize>,
    token: usize,
    raw: bool,
    hashes: usize,
    resumed: bool,
    diagnostics: &mut Vec<Diagnostic>,
) -> (MultilinePiece, MultilineEnd) {
    let mut error: Option<Diagnostic> = None;
    let mut piece = MultilinePiece {
        token,
        leading_continuation: String::new(),
        leading_joined: false,
        lines: Vec::new(),
    };
    if resumed {
        let end = loop {
            let Some((i, c)) = chars.next() else {
                diagnostics.extend(error);
                return (piece, MultilineEnd::Open);
            };
            match c {
                '\n' => {
                    breaks.push(i);
                    break None;
                }
                '\r' if source[i..].starts_with("\r\n") => {
                    chars.next();
                    breaks.push(i + 1);
                    break None;
                }
                '"' if closes_multiline(source, i, hashes) => {
                    error.get_or_insert_with(|| {
                        DiagnosticKind::MultilineStringDelimiter {
                            form: MultilineDelimiterForm::Closing,
                            at: Span::new(i, i + 3 + hashes),
                        }
                        .into()
                    });
                    for _ in 0..2 + hashes {
                        chars.next();
                    }
                    break Some(MultilineEnd::Close {
                        indent: String::new(),
                        indent_span: Span::new(i, i),
                    });
                }
                '{' => {
                    if let Some(close) = empty_interpolation_end(source, i) {
                        while chars.next_if(|&(j, _)| j <= close).is_some() {}
                        error.get_or_insert_with(|| {
                            DiagnosticKind::EmptyInterpolation {
                                at: Span::new(i, close + 1),
                            }
                            .into()
                        });
                    } else {
                        break Some(MultilineEnd::Brace);
                    }
                }
                '}' => {
                    error.get_or_insert_with(|| {
                        DiagnosticKind::BraceInString {
                            at: Span::new(i, i + 1),
                        }
                        .into()
                    });
                }
                '\\' if line_ends(source, chars) => {
                    match chars.next() {
                        Some((j, '\n')) => breaks.push(j),
                        Some((j, '\r')) => {
                            chars.next();
                            breaks.push(j + 1);
                        }
                        _ => break Some(MultilineEnd::Open),
                    }
                    piece.leading_joined = true;
                    break None;
                }
                '\\' => match escape(source, i, chars, LiteralKind::MultilineString) {
                    Ok(ch) => piece.leading_continuation.push(ch),
                    Err(d) => {
                        error.get_or_insert(d);
                    }
                },
                ch => piece.leading_continuation.push(ch),
            }
        };
        if let Some(end) = end {
            diagnostics.extend(error);
            return (piece, end);
        }
    }
    loop {
        let line_start = chars.peek().map_or(source.len(), |&(i, _)| i);
        let mut indent_bytes = String::new();
        while let Some(&(_, ws)) = chars.peek().filter(|&&(_, c)| matches!(c, ' ' | '\t')) {
            chars.next();
            indent_bytes.push(ws);
        }
        let after_ws = chars.peek().map_or(source.len(), |&(i, _)| i);
        let indent_span = Span::new(line_start, after_ws);
        match chars.peek().copied() {
            None => {
                diagnostics.extend(error);
                return (piece, MultilineEnd::Open);
            }
            Some((i, '\n')) => {
                chars.next();
                breaks.push(i);
                piece.lines.push(RawLine {
                    indent_span,
                    indent_bytes,
                    text: String::new(),
                    has_content: false,
                    joined: false,
                });
                continue;
            }
            Some((i, '\r')) if source[i..].starts_with("\r\n") => {
                chars.next();
                chars.next();
                breaks.push(i + 1);
                piece.lines.push(RawLine {
                    indent_span,
                    indent_bytes,
                    text: String::new(),
                    has_content: false,
                    joined: false,
                });
                continue;
            }
            Some((i, '"')) if closes_multiline(source, i, hashes) => {
                for _ in 0..3 + hashes {
                    chars.next();
                }
                diagnostics.extend(error);
                return (
                    piece,
                    MultilineEnd::Close {
                        indent: indent_bytes,
                        indent_span,
                    },
                );
            }
            Some(_) => {}
        }
        let mut text = String::new();
        let line_end = loop {
            let Some((i, c)) = chars.next() else {
                diagnostics.extend(error);
                return (piece, MultilineEnd::Open);
            };
            match c {
                '\n' => {
                    breaks.push(i);
                    break (false, None);
                }
                '\r' if source[i..].starts_with("\r\n") => {
                    chars.next();
                    breaks.push(i + 1);
                    break (false, None);
                }
                '"' if closes_multiline(source, i, hashes) => {
                    error.get_or_insert_with(|| {
                        DiagnosticKind::MultilineStringDelimiter {
                            form: MultilineDelimiterForm::Closing,
                            at: Span::new(i, i + 3 + hashes),
                        }
                        .into()
                    });
                    for _ in 0..2 + hashes {
                        chars.next();
                    }
                    break (
                        false,
                        Some(MultilineEnd::Close {
                            indent: indent_bytes.clone(),
                            indent_span,
                        }),
                    );
                }
                '{' if !raw => {
                    if let Some(close) = empty_interpolation_end(source, i) {
                        while chars.next_if(|&(j, _)| j <= close).is_some() {}
                        error.get_or_insert_with(|| {
                            DiagnosticKind::EmptyInterpolation {
                                at: Span::new(i, close + 1),
                            }
                            .into()
                        });
                    } else {
                        break (false, Some(MultilineEnd::Brace));
                    }
                }
                '}' if !raw => {
                    error.get_or_insert_with(|| {
                        DiagnosticKind::BraceInString {
                            at: Span::new(i, i + 1),
                        }
                        .into()
                    });
                }
                '\\' if !raw && line_ends(source, chars) => {
                    match chars.next() {
                        Some((j, '\n')) => breaks.push(j),
                        Some((j, '\r')) => {
                            chars.next();
                            breaks.push(j + 1);
                        }
                        _ => {
                            diagnostics.extend(error);
                            return (piece, MultilineEnd::Open);
                        }
                    }
                    break (true, None);
                }
                '\\' if !raw => match escape(source, i, chars, LiteralKind::MultilineString) {
                    Ok(ch) => text.push(ch),
                    Err(d) => {
                        error.get_or_insert(d);
                    }
                },
                ch => text.push(ch),
            }
        };
        piece.lines.push(RawLine {
            indent_span,
            indent_bytes,
            text,
            has_content: true,
            joined: line_end.0,
        });
        if let Some(end) = line_end.1 {
            diagnostics.extend(error);
            return (piece, end);
        }
    }
}

/// If the `{` at `brace` opens an empty interpolation, returns the byte offset of its `}`.
fn empty_interpolation_end(source: &str, brace: usize) -> Option<usize> {
    let inside = &source[brace + 1..];
    // What the main loop skips.
    let mut close = source.len() - inside.trim_start_matches([' ', '\t', '\r']).len();
    // A spec with no expression before it is empty too, unless it is cut off.
    if source[close..].starts_with(':') {
        close = super::spec_end(source, close).unwrap_or(close);
    }
    source[close..].starts_with('}').then_some(close)
}

/// The text of a string literal after its `"`, or after the `}` that ends an interpolation,
/// which `chars` has consumed: up to and with its closing `"` or the `{` of an interpolation, or
/// up to the line end, which the caller reports. The first error is the one reported.
pub(super) fn string_text(
    source: &str,
    chars: &mut Chars<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> (String, End) {
    let mut error = None;
    let mut text = String::new();
    let end = loop {
        let Some((i, c)) = chars.next_if(|&(_, c)| c != '\n') else {
            break End::Open;
        };
        match c {
            '"' => break End::Quote,
            '{' => {
                if let Some(close) = empty_interpolation_end(source, i) {
                    while chars.next_if(|&(j, _)| j <= close).is_some() {}
                    error.get_or_insert_with(|| {
                        DiagnosticKind::EmptyInterpolation {
                            at: Span::new(i, close + 1),
                        }
                        .into()
                    });
                } else {
                    break End::Brace;
                }
            }
            '}' => {
                error.get_or_insert_with(|| {
                    DiagnosticKind::BraceInString {
                        at: Span::new(i, i + 1),
                    }
                    .into()
                });
            }
            // A `\` at the line end is followed by the "not closed" error of a later turn.
            '\\' if line_ends(source, chars) => {}
            '\\' => match escape(source, i, chars, LiteralKind::String) {
                Ok(c) => text.push(c),
                Err(d) => {
                    error.get_or_insert(d);
                }
            },
            c => text.push(c),
        }
    };
    diagnostics.extend(error);
    (text, end)
}

/// The error for an unclosed literal whose opening delimiter stands at `at`.
/// `interpolation` is true when an interpolation `{` is open.
/// `end_of_file` is true when EOF stopped the literal.
pub(super) fn not_closed(
    at: Span,
    kind: LiteralKind,
    interpolation: bool,
    end_of_file: bool,
) -> Diagnostic {
    DiagnosticKind::LiteralNotClosed {
        kind,
        at,
        interpolation,
        end_of_file,
    }
    .into()
}

/// Whether the line or the file ends at the next char of `chars`, where `\r\n` ends a line too.
fn line_ends(source: &str, chars: &mut Chars<'_>) -> bool {
    chars
        .peek()
        .is_none_or(|&(i, _)| source[i..].starts_with('\n') || source[i..].starts_with("\r\n"))
}

/// Decodes the escape after a `\`, which `chars` has just consumed at `backslash`. A char that is
/// not a line break must follow: the caller reports a literal that ends there as not closed.
/// `literal` is the kind of literal the escape is in, which decides whether an unknown escape
/// gets the backslash fix.
pub(super) fn escape(
    source: &str,
    backslash: usize,
    chars: &mut Chars<'_>,
    literal: LiteralKind,
) -> Result<char, Diagnostic> {
    let Some((at, c)) = chars.next() else {
        unreachable!("the caller checked that a char follows the backslash")
    };
    match c {
        'n' => Ok('\n'),
        't' => Ok('\t'),
        'r' => Ok('\r'),
        '0' => Ok('\0'),
        '\\' | '"' | '\'' | '{' | '}' => Ok(c),
        'u' => unicode_escape(source, backslash, chars),
        _ => Err(DiagnosticKind::UnknownEscape {
            found: c,
            at: Span::new(backslash, at + c.len_utf8()),
            literal,
        }
        .into()),
    }
}

/// The value of `\u{...}`, whose `\` stands at `backslash` and whose `u` `chars` has consumed.
fn unicode_escape(
    source: &str,
    backslash: usize,
    chars: &mut Chars<'_>,
) -> Result<char, Diagnostic> {
    let malformed = |end| -> Diagnostic {
        DiagnosticKind::MalformedUnicodeEscape {
            at: Span::new(backslash, end),
        }
        .into()
    };
    let digits_at = backslash + 3;
    if chars.next_if(|&(_, c)| c == '{').is_none() {
        return Err(malformed(backslash + 2));
    }
    let digits_end = take_while(chars, source, |c| c.is_ascii_hexdigit());
    if chars.next_if(|&(_, c)| c == '}').is_none() {
        return Err(malformed(digits_end));
    }
    let end = digits_end + 1;
    let digits = &source[digits_at..digits_end];
    if digits.is_empty() || digits.len() > 6 {
        return Err(malformed(end));
    }
    u32::from_str_radix(digits, 16)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| {
            DiagnosticKind::NotScalarValue {
                escape: source[backslash..end].to_string(),
                at: Span::new(backslash, end),
            }
            .into()
        })
}
