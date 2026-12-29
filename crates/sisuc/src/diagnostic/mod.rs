//! Diagnostics: what the compiler reports about the source, and how it renders them.

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) mod explanations;
pub(crate) mod json;
mod registry;
mod render;
mod suggest;

pub(crate) use registry::{
    AddBound, AmbiguousHelp, AmbiguousResult, AnyFormKind, ArgumentsForm, AttributeArgumentKind,
    AttributeFormKind, BadRange, BlockBound, BlockNeed, BoundLabel, BoundSite, BuiltIn,
    CannotExtendForm, CannotInferUseHelp, CannotMoveCause, ChainForm, ChainLabel, ClashForm,
    ClashKind, Code, ColonBound, ConformanceForm, ConversionLabelKind, Definition, DiagnosticKind,
    Earlier, ElseOf, EmptyReason, Expected, ForeignPattern, ForeignRange, GetCall, GuardHelp,
    HiddenFunction, Hop, Immutable, Implied, IndexUsage, InstanceLimit, IntegerFitHelp,
    InterfaceBodyForm, Join, JoinFix, JoinFormName, LetField, Literal, LiteralKind, LowerName,
    MainForm, Make, MatchIdiomForm, MathFix, Member, MethodReceiver, MismatchFix, MismatchOrigin,
    MissingBound, MissingFix, MoveOnlyReason, MoveOriginKind, MutDiffers, NanFix,
    NeedsParenthesesForm, NegatedHelp, NestingForm, NeverReassignedForm, NoCopyReason,
    NoOperatorForm, NoReturn, NoValueCause, NotAny, NotConformForm, NotInterface, NotMutForm,
    NotPlace, Operand, OverlapEarlier, Panic, ParamKind, Peel, Plain, PlainParamHelp, PowerFix,
    PrecisionHelp, RETIRED, RangeForm, RangePlace, RangePush, RangeTarget, RangeWrite,
    ReceiverArgument, ReceiverForm, SelfTake, ShownBy, SliceOf, SpecForm, SpecLimit, Spelled,
    TestForm, TypeReceiver, TypedLiteral, Unbuilt, Ungenerated, UnknownAttributeHelp, UnknownForm,
    Unwrap, UnwrapHelp, UsedBy, VariantFix, VariantLabels, WideKind, Written, copy_help, invisible,
};
#[cfg(test)]
pub(crate) use registry::{NAME_STEPS, string_index_names};
pub(crate) use suggest::{Suggestion, alias, closest, suggestion};

use crate::source::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    Error,
    Warning,
}

/// One error or warning about the source. Only `diagnostic` and its modules build one.
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct Diagnostic {
    /// Its severity is the code's.
    code: Code,
    /// `Box<str>`, like `label` and `help`, keeps a `Diagnostic` under clippy's limit for a
    /// `Result`'s error.
    message: Box<str>,
    /// The offending code, underlined `^^^`.
    span: Span,
    /// Text under the primary span.
    label: Option<Box<str>>,
    /// Other spans that explain the error, underlined `---`.
    secondary: Vec<(Span, String)>,
    /// Advice that is not an edit.
    help: Option<Box<str>>,
    /// Facts that explain the error and have no span in the user's code. `None` when there is
    /// none: the box keeps a `Diagnostic` under clippy's `result_large_err` limit.
    #[expect(
        clippy::box_collection,
        reason = "one pointer, not a Vec's three words, keeps Diagnostic under 128 bytes"
    )]
    notes: Option<Box<Vec<Box<str>>>>,
    /// Alternative edits, each of which resolves the diagnostic.
    fixes: Vec<Fix>,
}

// `parser.rs` returns `Result<_, Diagnostic>`: at 128 bytes `clippy::result_large_err` fires.
const _: () = assert!(
    size_of::<Diagnostic>() < 128,
    "a Diagnostic of 128 bytes or more makes clippy::result_large_err fire"
);

/// What `sound_fixes` decides for one fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixVerdict {
    Drop,
    Keep,
    Demote,
}

/// An edit to the source, with a message, that resolves a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fix {
    message: String,
    /// Applying the edits always removes the diagnostic, and the source still parses.
    safe: bool,
    /// They apply together, to the original source, and never overlap.
    edits: Vec<Edit>,
}

/// Replaces `span` of the original source with `replacement`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    span: Span,
    replacement: String,
}

impl Diagnostic {
    /// A diagnostic of `code`, with the code's severity.
    fn coded(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            message: message.into().into_boxed_str(),
            span,
            label: None,
            secondary: Vec::new(),
            help: None,
            notes: None,
            fixes: Vec::new(),
        }
    }

    fn with_label(mut self, text: impl Into<String>) -> Diagnostic {
        self.label = Some(text.into().into_boxed_str());
        self
    }

    fn with_secondary(mut self, span: Span, text: impl Into<String>) -> Diagnostic {
        self.secondary.push((span, text.into()));
        self
    }

    fn with_help(mut self, text: impl Into<String>) -> Diagnostic {
        self.help = Some(text.into().into_boxed_str());
        self
    }

    fn with_note(mut self, note: impl Into<Box<str>>) -> Diagnostic {
        self.notes.get_or_insert_default().push(note.into());
        self
    }

    fn with_fix(mut self, fix: Fix) -> Diagnostic {
        self.fixes.push(fix);
        self
    }

    pub(crate) fn code(&self) -> Code {
        self.code
    }

    pub(crate) fn severity(&self) -> Severity {
        self.code.severity()
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn span(&self) -> Span {
        self.span
    }

    pub(crate) fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    pub(crate) fn secondary(&self) -> &[(Span, String)] {
        &self.secondary
    }

    pub(crate) fn help(&self) -> Option<&str> {
        self.help.as_deref()
    }

    pub(crate) fn notes(&self) -> &[Box<str>] {
        self.notes.as_deref().map_or(&[], Vec::as_slice)
    }

    pub(crate) fn fixes(&self) -> &[Fix] {
        &self.fixes
    }

    /// Keeps only the fixes that `keep` accepts.
    pub(crate) fn retain_fixes(&mut self, keep: impl FnMut(&Fix) -> bool) {
        self.fixes.retain(keep);
    }

    /// Keeps each fix that `judge` does not drop, and marks it unsafe when `judge` demotes it.
    pub(crate) fn judge_fixes(&mut self, mut judge: impl FnMut(&Fix) -> FixVerdict) {
        self.fixes.retain_mut(|fix| match judge(fix) {
            FixVerdict::Drop => false,
            FixVerdict::Keep => true,
            FixVerdict::Demote => {
                fix.safe = false;
                true
            }
        });
    }

    /// Marks unsafe each fix that `risky` accepts.
    pub(crate) fn demote_fixes(&mut self, mut risky: impl FnMut(&Fix) -> bool) {
        for fix in self.fixes.iter_mut().filter(|f| risky(f)) {
            fix.safe = false;
        }
    }

    /// A diagnostic at `span`, with each of `secondary`, and one fix of `edits` unless there is
    /// none: spans that no rule makes, for the tests of the span checks.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(crate) fn for_test(span: Span, secondary: &[Span], edits: &[(Span, &str)]) -> Diagnostic {
        let mut d = Diagnostic::coded(Code::InvalidUtf8, span, "");
        d.secondary = secondary.iter().map(|&s| (s, String::new())).collect();
        if !edits.is_empty() {
            d.fixes.push(Fix {
                message: String::new(),
                safe: false,
                edits: edits
                    .iter()
                    .map(|&(span, replacement)| Edit {
                        span,
                        replacement: replacement.to_string(),
                    })
                    .collect(),
            });
        }
        d
    }

    /// `self` with only the safe fix `edits`: a fix that no rule makes, for the tests of the
    /// safe-fix checks.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(crate) fn with_safe_fix_for_test(mut self, edits: &[(Span, &str)]) -> Diagnostic {
        self.fixes = vec![Fix {
            message: String::new(),
            safe: true,
            edits: edits
                .iter()
                .map(|&(span, replacement)| Edit {
                    span,
                    replacement: replacement.to_string(),
                })
                .collect(),
        }];
        self
    }
}

#[cfg(test)]
thread_local! {
    /// How many times `start_key` read an edit's start offset on this thread.
    static FIX_ORDER_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many bytes `write_slice` copied into the output string on this thread.
    static FIX_APPLY_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn start_key(edit: &Edit) -> u32 {
    #[cfg(test)]
    FIX_ORDER_STEPS.set(FIX_ORDER_STEPS.get() + 1);
    u32::try_from(edit.span.start())
        .expect("a Span offset is stored as u32, so it should fit in u32")
}

fn write_slice(out: &mut String, text: &str) {
    if !text.is_empty() {
        #[cfg(test)]
        FIX_APPLY_BYTES.set(FIX_APPLY_BYTES.get() + text.len());
        out.push_str(text);
    }
}

fn is_sorted_edits(edits: &[Edit]) -> bool {
    let mut prev = 0u32;
    for edit in edits {
        let key = start_key(edit);
        if key < prev {
            return false;
        }
        prev = key;
    }
    true
}

/// Sorts `edits` stably by `start_key` in linear time with a 4-pass byte radix sort.
fn radix_sort_edits(edits: &mut Vec<&Edit>) {
    if edits.len() <= 1 {
        return;
    }
    let mut scratch = vec![edits[0]; edits.len()];
    for pass in 0..4 {
        let mut counts = [0usize; 256];
        for &edit in edits.iter() {
            counts[usize::from(start_key(edit).to_le_bytes()[pass])] += 1;
        }
        let mut sum = 0usize;
        for count in &mut counts {
            let c = *count;
            *count = sum;
            sum += c;
        }
        for &edit in edits.iter() {
            let bucket = usize::from(start_key(edit).to_le_bytes()[pass]);
            scratch[counts[bucket]] = edit;
            counts[bucket] += 1;
        }
        std::mem::swap(edits, &mut scratch);
    }
}

fn apply_sorted<'a>(source: &str, edits: impl IntoIterator<Item = &'a Edit> + Clone) -> String {
    let mut removed = 0usize;
    let mut inserted = 0usize;
    for edit in edits.clone() {
        removed += edit.span.end().saturating_sub(edit.span.start());
        inserted += edit.replacement.len();
    }
    let mut out = String::with_capacity(source.len().saturating_sub(removed) + inserted);
    let mut cursor = 0usize;
    for edit in edits {
        let start = edit.span.start();
        let end = edit.span.end();
        debug_assert!(
            cursor <= start && start <= end && end <= source.len(),
            "edits should be non-overlapping and in source order"
        );
        write_slice(&mut out, &source[cursor..start]);
        write_slice(&mut out, &edit.replacement);
        cursor = end;
    }
    write_slice(&mut out, &source[cursor..]);
    out
}

impl Fix {
    /// `source` with the edits applied. Two insertions at one offset keep their order.
    pub(crate) fn apply(&self, source: &str) -> String {
        if is_sorted_edits(&self.edits) {
            return apply_sorted(source, self.edits.iter());
        }
        let mut edits: Vec<&Edit> = self.edits.iter().collect();
        radix_sort_edits(&mut edits);
        apply_sorted(source, edits.iter().copied())
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn safe(&self) -> bool {
        self.safe
    }

    pub(crate) fn edits(&self) -> &[Edit] {
        &self.edits
    }
}

impl Edit {
    pub(crate) fn span(&self) -> Span {
        self.span
    }

    pub(crate) fn replacement(&self) -> &str {
        &self.replacement
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    type EditSpec<'a> = (std::ops::Range<usize>, &'a str);

    fn fix_with(edits: &[EditSpec<'_>]) -> Fix {
        Fix {
            message: String::new(),
            safe: true,
            edits: edits
                .iter()
                .map(|(range, replacement)| Edit {
                    span: Span::new(range.start, range.end),
                    replacement: (*replacement).to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn fix_apply_should_preserve_output_for_edge_cases() {
        let alpha = "α".len();
        let alpha_beta = "αβ".len();
        let alpha_beta_gamma = "αβγ".len();
        let rows: &[(&str, &str, &[EditSpec<'_>], &str)] = &[
            ("empty edits, unchanged", "abc", &[], "abc"),
            (
                "empty source with insertion, unchanged",
                "",
                &[(0..0, "hi")],
                "hi",
            ),
            (
                "edits at start and end of file, unchanged",
                "abc",
                &[(0..0, "("), (3..3, ")")],
                "(abc)",
            ),
            (
                "two insertions at same offset, unchanged",
                "01234",
                &[(2..2, "A"), (2..2, "B")],
                "01AB234",
            ),
            (
                "three insertions at same offset mixed with other edits, unchanged",
                "01234",
                &[
                    (4..5, "Z"),
                    (2..2, "A"),
                    (2..2, "B"),
                    (0..1, "X"),
                    (2..2, "C"),
                ],
                "X1ABC23Z",
            ),
            (
                "insertion at start of non-empty edit, unchanged",
                "012345",
                &[(2..2, "INS"), (2..4, "REP")],
                "01INSREP45",
            ),
            (
                "insertion at end of non-empty edit (forward order), unchanged",
                "012345",
                &[(2..4, "REP"), (4..4, "INS")],
                "01REPINS45",
            ),
            (
                "insertion at end of non-empty edit (reversed order), unchanged",
                "012345",
                &[(4..4, "INS"), (2..4, "REP")],
                "01REPINS45",
            ),
            (
                "adjacent non-empty edits, unchanged",
                "012345",
                &[(1..3, "X"), (3..5, "Y")],
                "0XY5",
            ),
            (
                "unsorted edits (growing, shrinking, deleting), unchanged",
                "abcdef",
                &[(4..6, "WXYZ"), (1..3, ""), (0..1, "A")],
                "AdWXYZ",
            ),
            // Non-ASCII text, so byte offsets and char offsets differ.
            (
                "multi-byte UTF-8 source and replacements, unchanged",
                "αβγδ",
                &[
                    (alpha..alpha_beta, "λ"),
                    (alpha_beta_gamma..alpha_beta_gamma, "Ω"),
                ],
                "αλγΩδ",
            ),
        ];
        for &(name, source, edits, expected) in rows {
            let actual = fix_with(edits).apply(source);
            assert_eq!(actual, expected, "row {name:?} should match");
        }

        let source =
            "fn main() {\n    match x {\n        P(a: _, a: _, a: _, a: _) => 1\n    }\n}\n";
        let (_, diagnostics) = crate::front_end::front_end(source);
        let pattern_form = diagnostics
            .iter()
            .find(|d| d.code() == Code::PatternForm)
            .expect("labeled positional pattern should report E0123");
        let fix = pattern_form
            .fixes()
            .first()
            .expect("E0123 should provide a fix");
        assert_eq!(
            fix.apply(source),
            "fn main() {\n    match x {\n        P(_, _, _, _) => 1\n    }\n}\n",
            "E0123 multi-edit fix should drop each label"
        );
    }

    #[test]
    fn fix_apply_should_copy_linear_bytes_on_prefix_edits_with_long_suffix() {
        crate::mir::tests::assert_near_linear_at(32, |n| {
            let mut source = String::with_capacity(20 * n);
            let mut edits = Vec::with_capacity(n);
            let mut expected = String::with_capacity(18 * n);
            for i in 0..n {
                let start = source.len();
                source.push_str("a: _");
                if i % 2 == 0 {
                    edits.push(Edit {
                        span: Span::new(start, start + 3),
                        replacement: String::new(),
                    });
                    expected.push('_');
                } else {
                    edits.push(Edit {
                        span: Span::new(start, start + 3),
                        replacement: "b:".to_string(),
                    });
                    expected.push_str("b:_");
                }
            }
            let suffix = " ".repeat(16 * n);
            source.push_str(&suffix);
            expected.push_str(&suffix);
            let fix = Fix {
                message: String::new(),
                safe: true,
                edits,
            };
            FIX_APPLY_BYTES.set(0);
            let actual = fix.apply(&source);
            assert_eq!(actual, expected);
            let bytes = FIX_APPLY_BYTES.get();
            assert!(bytes > 0, "write_slice should copy output bytes");
            bytes
        });
    }

    #[test]
    fn fix_apply_should_order_unsorted_edits_linearly() {
        let replacement = |i: usize| match i % 3 {
            0 => "X",
            1 => "YY",
            _ => "",
        };
        crate::mir::tests::assert_near_linear_at(32, |n| {
            let source = "ab".repeat(n);
            let mut expected = String::with_capacity(3 * n);
            for i in 0..n {
                expected.push_str(replacement(i));
                expected.push('b');
            }
            let mut order: Vec<usize> = (0..n).collect();
            let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
            for i in (1..n).rev() {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let j = usize::try_from(state >> 33).expect("31-bit value should fit in usize")
                    % (i + 1);
                order.swap(i, j);
            }
            let edits: Vec<Edit> = order
                .into_iter()
                .map(|i| Edit {
                    span: Span::new(2 * i, 2 * i + 1),
                    replacement: replacement(i).to_string(),
                })
                .collect();
            let fix = Fix {
                message: String::new(),
                safe: true,
                edits,
            };
            FIX_ORDER_STEPS.set(0);
            let actual = fix.apply(&source);
            assert_eq!(actual, expected);
            let steps = FIX_ORDER_STEPS.get();
            assert!(steps >= n, "ordering edits should read each start key");
            steps
        });
    }

    #[test]
    fn fix_apply_should_scale_linearly_on_already_sorted_edits() {
        let run = |n: usize| {
            let source = "ab".repeat(n);
            let expected = "Xb".repeat(n);
            let edits: Vec<Edit> = (0..n)
                .map(|i| Edit {
                    span: Span::new(2 * i, 2 * i + 1),
                    replacement: "X".to_string(),
                })
                .collect();
            let fix = Fix {
                message: String::new(),
                safe: true,
                edits,
            };
            FIX_ORDER_STEPS.set(0);
            FIX_APPLY_BYTES.set(0);
            let actual = fix.apply(&source);
            assert_eq!(actual, expected);
            let order = FIX_ORDER_STEPS.get();
            let bytes = FIX_APPLY_BYTES.get();
            assert!(
                order >= n,
                "sorted fast path should still read each start key"
            );
            (order, bytes)
        };
        crate::mir::tests::assert_near_linear_for_at("FIX_ORDER_STEPS: ", 32, |n| run(n).0);
        crate::mir::tests::assert_near_linear_for_at("FIX_APPLY_BYTES: ", 32, |n| {
            let bytes = run(n).1;
            assert!(bytes > 0, "write_slice should copy output bytes");
            bytes
        });
    }

    #[test]
    fn radix_sort_edits_should_sort_stably_across_all_four_key_bytes() {
        let mut empty: Vec<&Edit> = Vec::new();
        radix_sort_edits(&mut empty);
        assert_eq!(empty, Vec::<&Edit>::new());

        let one = Edit {
            span: Span::new(5, 5),
            replacement: "only".to_string(),
        };
        let mut single = vec![&one];
        radix_sort_edits(&mut single);
        assert_eq!(single, vec![&one]);

        // Pairs differ in each individual u32 byte and include equal starts for stability.
        let owned: Vec<Edit> = [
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
        ]
        .into_iter()
        .map(|(start, tag)| Edit {
            span: Span::new(start, start),
            replacement: tag.to_string(),
        })
        .collect();
        let mut refs: Vec<&Edit> = owned.iter().collect();
        radix_sort_edits(&mut refs);
        let actual: Vec<(usize, &str)> = refs
            .into_iter()
            .map(|e| (e.span.start(), e.replacement.as_str()))
            .collect();
        assert_eq!(
            actual,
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

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "non-overlapping")]
    fn fix_apply_should_panic_in_debug_on_overlapping_edits() {
        drop(fix_with(&[(1..4, "A"), (3..5, "B")]).apply("012345"));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "non-overlapping")]
    fn fix_apply_should_panic_in_debug_on_insertion_after_edit() {
        drop(fix_with(&[(2..4, "REP"), (2..2, "INS")]).apply("012345"));
    }
}
