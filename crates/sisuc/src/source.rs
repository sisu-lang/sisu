//! Positions in the source text: byte spans, and lines and columns for people.

use std::borrow::Cow;

/// The longest source in bytes: 1 GiB. A `Span` stores its offsets as `u32`s, and two texts
/// longer than the source get spans too:
/// - `front_end::decode`'s shown text, the valid prefix and one U+FFFD: at most
///   `MAX_SOURCE + 3` bytes;
/// - a fix applied to the source: `front_end::sound_fixes` applies each fix alone and lexes the
///   result again. Only `diagnostic::registry` builds fixes. One writes either at most 11 bytes
///   of its own text (`char(i64(` and `))` around an operand; `let _ = ` is 8; a typed literal
///   is at most `: char` and a 3-byte literal, in place of a call of at least 5 bytes), or one name
///   and at most 4 bytes: a declared field (`{field}: `), a similar name, or the array method a
///   call names (`(` and `{close}.{name}(`). That name is a built-in one or also stands
///   elsewhere in the source, in its declaration or in the call the fix rewrites, so a fix
///   inserts at most source-sized text and the fixed text is at most `2 * MAX_SOURCE` bytes.
///
/// A suggested name may also stand in the prelude, whose length is fixed and far below
/// `MAX_SOURCE`, so the prelude adds nothing to these bounds.
pub(crate) const MAX_SOURCE: usize = 1 << 30;

const _: () = assert!(
    2 * MAX_SOURCE + 3 <= u32::MAX as usize,
    "every offset of a source and its prelude should fit in a u32"
);

/// Where the prelude's offsets start: above every offset of a user's text (at most
/// `2 * MAX_SOURCE + 3`), so that a span says by its offsets which text it indexes.
pub(crate) const PRELUDE_BASE: u32 = 3 << 30;

const _: () = assert!(
    PRELUDE_BASE as usize > 2 * MAX_SOURCE + 3,
    "the prelude offsets should start above every offset of a user source"
);

/// A byte range of the source. The offsets are stored as `u32`s, which `MAX_SOURCE` keeps
/// them within; `new` is the one place that converts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Span {
    start: u32,
    end: u32,
}

const _: () = assert!(size_of::<Span>() == 8, "a span should be 8 bytes");

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Span {
        let offset = |at: usize| {
            u32::try_from(at).expect(
                "a source is at most `MAX_SOURCE` bytes, so a span offset should fit in `u32`",
            )
        };
        Span {
            start: offset(start),
            end: offset(end),
        }
    }

    pub(crate) fn start(self) -> usize {
        self.start as usize
    }

    pub(crate) fn end(self) -> usize {
        self.end as usize
    }

    /// `start()..end()`, to slice the source with.
    pub(crate) fn range(self) -> std::ops::Range<usize> {
        self.start()..self.end()
    }

    /// The empty span where `self` ends.
    pub(crate) fn end_point(self) -> Span {
        Span {
            start: self.end,
            end: self.end,
        }
    }

    /// The span from the start of `self` to the end of `other`.
    pub(crate) fn to(self, other: Span) -> Span {
        Span::new(self.start(), other.end())
    }

    /// Whether `self` lies in the prelude's text, not the user's.
    pub(crate) fn in_prelude(self) -> bool {
        self.start >= PRELUDE_BASE
    }
}

/// One text, whose spans start at `base`: a user's file at 0, the prelude at `PRELUDE_BASE`.
/// Every slice of a text by a span goes through it, so that a span of one text never indexes
/// another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source<'a> {
    text: &'a str,
    base: usize,
}

/// The end of a removal whose code ends at byte `after`, when the next token starts at byte
/// `next`: the start of the first comment in `after..next`, else `next`. `comments` are the
/// sorted offsets where the comments start. The lexer drops comments, and the gap between two
/// tokens holds only white space, line breaks and comments, so a removal that ran to `next`
/// would delete the comment. A line break with no comment stays in the removal.
pub(crate) fn removal_end(comments: &[usize], after: usize, next: usize) -> usize {
    let first = comments.partition_point(|&start| start < after);
    comments.get(first).map_or(next, |&start| start.min(next))
}

impl<'a> Source<'a> {
    /// The parts of `span` that a removal deletes so that each comment that starts in `span`
    /// stays: the text before, between and after the comments. `comments` are the sorted offsets
    /// where the comments start, as for `removal_end`. A part before a comment ends at its last
    /// non-blank byte, so the blanks before `//` stay. A part after a comment starts at the first
    /// non-blank byte after the comment's line break, so the break and the indent stay. The first
    /// part is always there, even when it is empty, so that a replacement has a place; a later
    /// empty part is dropped.
    pub(crate) fn removal_parts(&self, comments: &[usize], span: Span) -> Vec<Span> {
        let first = comments.partition_point(|&start| start < span.start());
        let mut parts = Vec::new();
        let mut from = span.start();
        for &comment in comments[first..].iter().take_while(|&&c| c < span.end()) {
            let end = from + self.slice(from..comment).trim_end().len();
            if end > from || parts.is_empty() {
                parts.push(Span::new(from, end));
            }
            let after = self.slice(comment..span.end());
            let line = after
                .find('\n')
                .map_or_else(|| span.end(), |n| comment + n + 1);
            let rest = self.slice(line..span.end());
            from = line + rest.len() - rest.trim_start().len();
        }
        if from < span.end() || parts.is_empty() {
            parts.push(Span::new(from, span.end()));
        }
        parts
    }

    /// `text`, whose first byte has offset `base`.
    pub(crate) fn new(text: &'a str, base: usize) -> Source<'a> {
        Source { text, base }
    }

    /// The text that `span` covers.
    pub(crate) fn text(&self, span: Span) -> &'a str {
        self.slice(span.range())
    }

    /// The type that `span` covers, as one line for a diagnostic. A type holds no string, so
    /// every `//` in it is a comment. A run of white space with a line break goes after `<`, `(`,
    /// `[` or `.` and before `<`, `>`, `)`, `]`, `.`, `?` or `,`, and is one space elsewhere.
    pub(crate) fn type_text(&self, span: Span) -> Cow<'a, str> {
        self.one_line(span, &|_| true, true)
    }

    /// The expression that `span` covers, as one line for a diagnostic; `comments` are the
    /// offsets where the comments of the file start, so a `//` inside a string literal stays, and
    /// `newlines` are the offsets of the line breaks that end a statement. A span with no line
    /// break, or with a break that ends a statement, gives its text as written: one line would
    /// run two statements together. Else each comment goes, and a run of white space with a line
    /// break goes too after `(`, `[` or `.` and before `)`, `]`, `.`, `?` or `,`, and is one
    /// space elsewhere: `<` and `>` are operators here.
    pub(crate) fn line_text(
        &self,
        span: Span,
        comments: &[usize],
        newlines: &[usize],
    ) -> Cow<'a, str> {
        let at = newlines.partition_point(|&n| n < span.start());
        if newlines.get(at).is_some_and(|&n| n < span.end()) {
            return Cow::Borrowed(self.text(span));
        }
        self.one_line(span, &|at| comments.binary_search(&at).is_ok(), false)
    }

    /// The one-line text of `span`, where `is_comment` says whether a `//` at an offset starts a
    /// comment, and `angles` whether `<` and `>` join like brackets.
    fn one_line(
        &self,
        span: Span,
        is_comment: &dyn Fn(usize) -> bool,
        angles: bool,
    ) -> Cow<'a, str> {
        let text = self.text(span);
        if !text.contains('\n') {
            return Cow::Borrowed(text);
        }
        let comment = |at: usize| text[at..].starts_with("//") && is_comment(span.start() + at);
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(ch) = text[at..].chars().next() {
            if !ch.is_whitespace() && !comment(at) {
                out.push(ch);
                at += ch.len_utf8();
                continue;
            }
            // A run of white space and comments. A comment ends at its line break.
            let mut end = at;
            let mut broken = false;
            while end < text.len() {
                let tail = &text[end..];
                if comment(end) {
                    end += tail.find('\n').unwrap_or(tail.len());
                    broken = true;
                } else if let Some(ch) = tail.chars().next().filter(|ch| ch.is_whitespace()) {
                    broken |= ch == '\n';
                    end += ch.len_utf8();
                } else {
                    break;
                }
            }
            if !broken {
                out.push_str(&text[at..end]);
            } else if let Some(next) = text[end..].chars().next()
                && !out.ends_with(|ch| matches!(ch, '(' | '[' | '.') || angles && ch == '<')
                && !(matches!(next, ')' | ']' | '.' | '?' | ',')
                    || angles && matches!(next, '<' | '>'))
            {
                out.push(' ');
            }
            at = end;
        }
        Cow::Owned(out)
    }

    /// The text between the offsets of `range`. The offsets of another text lie outside this
    /// one: the wrapped subtraction then leaves a range that no text has.
    pub(crate) fn slice(&self, range: std::ops::Range<usize>) -> &'a str {
        let range = range.start.wrapping_sub(self.base)..range.end.wrapping_sub(self.base);
        self.text
            .get(range)
            .expect("a span should lie in the text it indexes")
    }

    /// The offset of the first byte.
    pub(crate) fn start(&self) -> usize {
        self.base
    }

    /// The offset just past the last byte.
    pub(crate) fn end(&self) -> usize {
        self.base + self.text.len()
    }

    /// The text from offset `from` to the end.
    pub(crate) fn rest(&self, from: usize) -> &'a str {
        self.slice(from..self.end())
    }
}

/// The byte offset where each line of a source starts, so that a position costs a binary
/// search, not a scan from the start.
pub(crate) struct LineIndex(Vec<usize>);

impl LineIndex {
    pub(crate) fn new(source: &str) -> LineIndex {
        let breaks = source.match_indices('\n').map(|(i, _)| i + 1);
        LineIndex(std::iter::once(0).chain(breaks).collect())
    }

    /// The 1-based line and column of byte `offset` in the `source` that built the index; the
    /// column counts chars, not bytes.
    pub(crate) fn line_col(&self, source: &str, offset: usize) -> (usize, usize) {
        // Line starts at or before `offset`; the first is 0, so there is at least one.
        let line = self.0.partition_point(|&start| start <= offset);
        let line_start = self.0[line - 1];
        (line, source[line_start..offset].chars().count() + 1)
    }

    /// The byte offset where 1-based `line` starts, or `None` past the last line; `line` is at
    /// least 1.
    pub(crate) fn line_start(&self, line: usize) -> Option<usize> {
        self.0.get(line - 1).copied()
    }

    /// The 1-based line that `annotate-snippets` puts byte `offset` on. A text that ends in a
    /// line break has no empty last line there, so an offset at its end sits on the line before.
    /// `source.len()` is the only offset that can lie past the last rendered line, so it is the
    /// only one clamped.
    pub(crate) fn render_line(&self, source: &str, offset: usize) -> usize {
        let ends_in_break = !source.is_empty() && self.0.last() == Some(&source.len());
        let lines = self.0.len() - usize::from(ends_in_break);
        self.0.partition_point(|&start| start <= offset).min(lines)
    }
}

/// Sorts `items` stably in ascending `key` order in linear time with a 4-pass byte radix sort.
/// Calls `on_step` once per item in each pass's counting loop when `items.len() > 1`.
pub(crate) fn radix_sort_u32<T: Copy>(
    items: &mut Vec<T>,
    key: impl Fn(T) -> u32,
    mut on_step: impl FnMut(),
) {
    if items.len() <= 1 {
        return;
    }
    let mut scratch = vec![items[0]; items.len()];
    for pass in 0..4 {
        let mut counts = [0usize; 256];
        for &item in items.iter() {
            counts[usize::from(key(item).to_le_bytes()[pass])] += 1;
            on_step();
        }
        let mut sum = 0usize;
        for count in &mut counts {
            let c = *count;
            *count = sum;
            sum += c;
        }
        for &item in items.iter() {
            let bucket = usize::from(key(item).to_le_bytes()[pass]);
            scratch[counts[bucket]] = item;
            counts[bucket] += 1;
        }
        std::mem::swap(items, &mut scratch);
    }
}

/// The 1-based line and column of byte `offset`; the column counts chars, not bytes.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn line_col(source: &str, offset: usize) -> (usize, usize) {
    LineIndex::new(source).line_col(source, offset)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    fn type_text_should_join_the_lines_of_a_type() {
        let cases = [
            ("Pair<A, B>", "Pair<A, B>"),
            ("Pair< A >", "Pair< A >"),
            ("Box<\n    i64\n>", "Box<i64>"),
            ("T\n  .Item", "T.Item"),
            ("T.\n  Item", "T.Item"),
            ("Pair<A,\n  B>", "Pair<A, B>"),
            ("Pair<A\n  , B>", "Pair<A, B>"),
            ("(any\n  Shape)?", "(any Shape)?"),
            ("any\n  Shape", "any Shape"),
            ("Shape\n?", "Shape?"),
            ("T // the base\n  .Item", "T.Item"),
            ("Pair<A, // first\n  B>", "Pair<A, B>"),
            ("[\n  i64\n]", "[i64]"),
            ("Box\n  <i64>", "Box<i64>"),
            ("(\n  any Shape\n)?", "(any Shape)?"),
        ];
        for (written, want) in cases {
            let source = Source::new(written, 0);
            let got = source.type_text(Span::new(0, written.len()));
            assert_eq!(got, want, "type {written:?}");
            assert_eq!(
                matches!(got, Cow::Borrowed(_)),
                !written.contains('\n'),
                "type {written:?} should borrow only with no line break"
            );
        }
    }

    #[test]
    fn line_text_should_drop_only_the_comments_the_lexer_found() {
        // The text starts at offset 100, and an offset in a list counts from the start of the file.
        let cases = [
            ("a // c\n  + b", &[2][..], &[][..], "a + b"),
            ("c\n  .xs[0]", &[], &[], "c.xs[0]"),
            ("f(a // c\n  )", &[4], &[], "f(a)"),
            ("\"a//b\" +\n  \"c//d\"", &[], &[], "\"a//b\" + \"c//d\""),
            ("\"a//b\" + // c\n  \"d\"", &[9], &[], "\"a//b\" + \"d\""),
        ];
        for (written, comments, newlines, want) in cases {
            let source = Source::new(written, 100);
            let shift = |list: &[usize]| list.iter().map(|at| at + 100).collect::<Vec<_>>();
            let span = Span::new(100, 100 + written.len());
            let got = source.line_text(span, &shift(comments), &shift(newlines));
            assert_eq!(got, want, "text {written:?}");
        }
    }

    #[test]
    fn line_text_should_keep_a_line_break_that_ends_a_statement() {
        // The break after `1` and the one after `2` end a statement; the span ends at the `}`.
        let written = "if c {\n  let y = 1\n  y * 2\n} else { 3 }";
        let source = Source::new(written, 100);
        let (span, newlines) = (Span::new(100, 100 + written.len()), [118, 126]);
        assert_eq!(source.line_text(span, &[], &newlines), written);
        // A break that ends a statement after the span does not count: this span ends before the
        // one at 118, and holds an ordinary break, which joins.
        let span = Span::new(100, 116);
        assert_eq!(source.line_text(span, &[], &newlines), "if c { let y =");
    }

    #[test]
    fn line_text_should_not_join_an_operator_that_ends_or_starts_a_line() {
        let cases = [
            ("a <\n  b", "a < b"),
            ("a\n  < b", "a < b"),
            ("a >\n  b", "a > b"),
            ("a\n  > b", "a > b"),
            ("a <=\n  b", "a <= b"),
            ("a\n  >= b", "a >= b"),
            ("a +\n  b", "a + b"),
            ("f(\n  a,\n  b\n)", "f(a, b)"),
        ];
        for (written, want) in cases {
            let source = Source::new(written, 0);
            let got = source.line_text(Span::new(0, written.len()), &[], &[]);
            assert_eq!(got, want, "text {written:?}");
        }
    }

    #[test]
    fn span_offsets_reach_u32_max() {
        let max = usize::try_from(u32::MAX).expect("`u32::MAX` should fit in `usize` here");
        let empty = Span::new(max, max);
        assert_eq!(empty.start(), max);
        assert_eq!(empty.end(), max);
        assert_eq!(empty.range(), max..max);
        assert_eq!(
            Span::new(0, 5).to(Span::new(max - 1, max)),
            Span::new(0, max)
        );
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    #[should_panic(expected = "should fit in `u32`")]
    fn span_offset_past_u32_max_panics() {
        let max = usize::try_from(u32::MAX).expect("`u32::MAX` should fit in `usize` here");
        Span::new(0, max + 1);
    }

    #[test]
    fn in_prelude_should_hold_from_the_base_on() {
        let base = PRELUDE_BASE as usize;
        assert!(!Span::new(0, 1).in_prelude());
        assert!(!Span::new(base - 1, base - 1).in_prelude());
        assert!(Span::new(base, base).in_prelude());
        assert!(Span::new(base + 5, base + 6).in_prelude());
    }

    /// The text is non-ASCII, so a byte offset that is not a char boundary would panic.
    #[test]
    fn source_should_slice_the_text_at_offsets_above_its_base() {
        let base = 100;
        let source = Source::new("äb cd", base);
        assert_eq!(source.text(Span::new(base, base + 2)), "ä");
        assert_eq!(source.slice(base + 4..base + 6), "cd");
        assert_eq!(source.rest(base + 3), " cd");
        assert_eq!(source.rest(source.end()), "");
        assert_eq!(source.end(), base + 6);
    }

    #[test]
    #[should_panic(expected = "a span should lie in the text it indexes")]
    fn source_should_refuse_a_span_of_another_text() {
        let prelude = Source::new("enum P { A }", PRELUDE_BASE as usize);
        prelude.text(Span::new(0, 4));
    }

    #[test]
    fn line_col_counts_chars_not_bytes() {
        assert_eq!(line_col("ää x", 5), (1, 4));
        assert_eq!(line_col("ää\nx", 5), (2, 1));
        assert_eq!(line_col("", 0), (1, 1));
    }

    #[test]
    fn line_index_agrees_with_a_scan_at_every_offset() {
        // The reference counts from the start of the text, as `line_col` did before the index.
        fn scan(source: &str, offset: usize) -> (usize, usize) {
            let before = &source[..offset];
            let line = before.matches('\n').count() + 1;
            let line_start = before.rfind('\n').map_or(0, |i| i + 1);
            (line, before[line_start..].chars().count() + 1)
        }
        for source in [
            "",
            "ää x",
            "ää\nx",
            "\n",
            "a\n\nöö€b\n",
            "x\nyy\nä",
            "\n\nä\n",
        ] {
            let index = LineIndex::new(source);
            for offset in (0..=source.len()).filter(|&i| source.is_char_boundary(i)) {
                assert_eq!(
                    index.line_col(source, offset),
                    scan(source, offset),
                    "{source:?} at {offset}"
                );
            }
        }
    }

    #[test]
    fn line_index_pins_first_last_and_post_break_positions() {
        let source = "ä\nbö€\nc";
        let index = LineIndex::new(source);
        assert_eq!(index.line_col(source, 0), (1, 1));
        // Right before and right after a line break.
        assert_eq!(index.line_col(source, 2), (1, 2));
        assert_eq!(index.line_col(source, 3), (2, 1));
        // After the multi-byte chars of line 2, then the break.
        assert_eq!(index.line_col(source, 9), (2, 4));
        assert_eq!(index.line_col(source, 10), (3, 1));
        // The end of the text, after the last character.
        assert_eq!(index.line_col(source, source.len()), (3, 2));
    }

    #[test]
    fn render_line_clamps_the_end_of_a_text_that_ends_in_a_break() {
        let index = LineIndex::new("a\nb\n");
        // The end sits on the line before the empty one that the index counts.
        assert_eq!(index.render_line("a\nb\n", 4), 2);
        assert_eq!(index.render_line("a\nb\n", 2), 2);
        assert_eq!(LineIndex::new("a\nb").render_line("a\nb", 3), 2);
        assert_eq!(LineIndex::new("").render_line("", 0), 1);
    }

    /// The text starts at offset 100, as the prelude's does: the offsets in the lists and the
    /// spans count from the start of the file.
    #[test]
    fn removal_parts_should_keep_each_comment_and_its_line_break() {
        // `(text, comment starts, span as start..end, wanted parts as (start, end))`, all
        // relative to the text.
        let cases = [
            // One comment: the blank before `//` stays, and so do the break and the indent.
            ("1 | // c\n  2", &[4][..], (0, 12), &[(0, 3), (11, 12)][..]),
            // The span ends where the comment's line ends: no empty part after it.
            ("1 | // c\n  2", &[4], (0, 11), &[(0, 3)]),
            // Two comments: no empty part between them.
            ("a // 1\n // 2\n b", &[2, 8], (0, 15), &[(0, 1), (14, 15)]),
            // A comment first in the span: the first part is empty and stays.
            ("// c\nx", &[0], (0, 6), &[(0, 0), (5, 6)]),
            // A comment last in the span, with no line break in the span.
            ("x // c", &[2], (0, 6), &[(0, 1)]),
            // A comment before the span, and one after it, are not in it.
            ("x // c\n y z // d", &[2, 12], (8, 11), &[(8, 11)]),
        ];
        for (written, comments, (start, end), want) in cases {
            let source = Source::new(written, 100);
            let shift = |at: usize| at + 100;
            let comments: Vec<_> = comments.iter().map(|&at| shift(at)).collect();
            let span = Span::new(shift(start), shift(end));
            let want: Vec<_> = want
                .iter()
                .map(|&(start, end)| Span::new(shift(start), shift(end)))
                .collect();
            assert_eq!(
                source.removal_parts(&comments, span),
                want,
                "text {written:?}"
            );
        }
    }

    #[test]
    fn removal_parts_should_give_the_whole_span_with_no_comment() {
        let source = Source::new("1 | 2 // c", 100);
        for span in [Span::new(100, 105), Span::new(102, 102)] {
            assert_eq!(source.removal_parts(&[107], span), [span]);
            assert_eq!(source.removal_parts(&[], span), [span]);
        }
    }

    #[test]
    fn line_start_is_none_past_the_last_line() {
        let index = LineIndex::new("a\nb");
        assert_eq!(index.line_start(1), Some(0));
        assert_eq!(index.line_start(2), Some(2));
        assert_eq!(index.line_start(3), None);
    }

    #[test]
    fn line_text_should_drop_trailing_multiline_whitespace_and_comments() {
        let ws = Source::new("a\n   ", 0);
        assert_eq!(ws.line_text(Span::new(0, 5), &[], &[]), "a");
        let comment = Source::new("a\n// tail", 0);
        assert_eq!(comment.line_text(Span::new(0, 9), &[2], &[]), "a");
    }

    #[test]
    fn radix_sort_u32_should_sort_stably_across_all_four_key_bytes() {
        let mut steps = 0usize;
        let mut empty: Vec<(u32, &str)> = Vec::new();
        radix_sort_u32(&mut empty, |(k, _)| k, || steps += 1);
        assert_eq!(empty, Vec::new());
        assert_eq!(steps, 0);

        let mut single = vec![(5u32, "only")];
        radix_sort_u32(&mut single, |(k, _)| k, || steps += 1);
        assert_eq!(single, vec![(5, "only")]);
        assert_eq!(steps, 0);

        // Pairs differ in each individual u32 byte and include equal keys for stability.
        let mut items = vec![
            (0xC000_0000, "hi-c"),
            (0x0200_0000, "b3-hi"),
            (0x0100_0000, "b3-lo-1"),
            (0x0002_0000, "b2-hi"),
            (0x0001_0000, "b2-lo-1"),
            (0x0000_0200, "b1-hi"),
            (0x0000_0100, "b1-lo"),
            (0x0000_0002, "b0-hi"),
            (0x0000_0001, "b0-lo"),
            (0x0100_0000, "b3-lo-2"),
            (0x0001_0000, "b2-lo-2"),
            (0x7FFF_FFFF, "hi-7f"),
        ];
        let expected_steps = 4 * items.len();
        radix_sort_u32(&mut items, |(k, _)| k, || steps += 1);
        assert_eq!(steps, expected_steps);
        assert_eq!(
            items,
            vec![
                (0x0000_0001, "b0-lo"),
                (0x0000_0002, "b0-hi"),
                (0x0000_0100, "b1-lo"),
                (0x0000_0200, "b1-hi"),
                (0x0001_0000, "b2-lo-1"),
                (0x0001_0000, "b2-lo-2"),
                (0x0002_0000, "b2-hi"),
                (0x0100_0000, "b3-lo-1"),
                (0x0100_0000, "b3-lo-2"),
                (0x0200_0000, "b3-hi"),
                (0x7FFF_FFFF, "hi-7f"),
                (0xC000_0000, "hi-c"),
            ]
        );
    }
}
