//! JSON Lines output: one object per diagnostic, per tool error, and the summary that ends the
//! stream. `docs/diagnostics/README.md` describes every key.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{Code, Diagnostic, Edit, Fix, Severity};
use crate::source::{LineIndex, Span};

/// Bumped on any breaking change to the objects.
const VERSION: u32 = 1;

/// The field order of each struct is the key order of its object.
#[derive(Serialize)]
struct DiagnosticLine<'a> {
    version: u32,
    kind: &'static str,
    code: &'static str,
    severity: &'static str,
    message: &'a str,
    primary: Location<'a>,
    secondary: Vec<Location<'a>>,
    help: Option<&'a str>,
    notes: &'a [Box<str>],
    fixes: Vec<FixObject<'a>>,
}

/// A labelled span: byte offsets, and the 1-based line and char column of `start`.
#[derive(Serialize)]
struct Location<'a> {
    file: &'a str,
    start: usize,
    end: usize,
    line: usize,
    column: usize,
    label: Option<&'a str>,
}

#[derive(Serialize)]
struct FixObject<'a> {
    message: &'a str,
    safe: bool,
    edits: Vec<EditObject<'a>>,
}

#[derive(Serialize)]
struct EditObject<'a> {
    start: usize,
    end: usize,
    line: usize,
    column: usize,
    replacement: &'a str,
}

#[derive(Serialize)]
struct ToolErrorLine<'a> {
    version: u32,
    kind: &'static str,
    message: &'a str,
}

#[derive(Serialize)]
struct SummaryLine {
    version: u32,
    kind: &'static str,
    errors: usize,
    warnings: usize,
    /// A `BTreeMap`, so the keys come out sorted by code.
    explanations: BTreeMap<&'static str, &'static str>,
}

#[derive(Serialize)]
struct TestListLine<'a> {
    version: u32,
    kind: &'static str,
    name: &'a str,
    file: &'a str,
    line: usize,
    skipped: bool,
}

#[derive(Serialize)]
struct TestResultLine<'a> {
    version: u32,
    kind: &'static str,
    name: &'a str,
    file: &'a str,
    line: usize,
    status: &'static str,
    duration_ms: u64,
    assertions: Option<u64>,
    reason: Option<&'a str>,
    stdout: &'a str,
    stderr: &'a str,
}

#[derive(Serialize)]
struct TestSummaryCounts {
    passed: usize,
    failed: usize,
    skipped: usize,
    filtered_out: usize,
    errors: usize,
    warnings: usize,
}

#[derive(Serialize)]
struct TestSummaryLine {
    version: u32,
    kind: &'static str,
    passed: bool,
    counts: TestSummaryCounts,
    /// A `BTreeMap`, so the keys come out sorted by code.
    explanations: BTreeMap<&'static str, &'static str>,
    duration_ms: u64,
}

#[derive(Serialize)]
struct CoverageMissLine<'a> {
    version: u32,
    kind: &'static str,
    file: &'a str,
    line: usize,
    column: usize,
    coverage_kind: &'static str,
    snippet: &'a str,
}

#[derive(Serialize)]
pub(crate) struct VerifyConfig<'a> {
    pub(crate) min_coverage: f64,
    pub(crate) coverage_scope: Option<&'static str>,
    pub(crate) since: Option<&'a str>,
    pub(crate) asan: &'static str,
    pub(crate) rc_checks: bool,
    pub(crate) timeout_secs: u32,
}

#[derive(Serialize)]
pub(crate) struct VerifyGates {
    pub(crate) check: &'static str,
    pub(crate) tests_present: &'static str,
    pub(crate) no_skipped: &'static str,
    pub(crate) tests: &'static str,
    pub(crate) assertions: &'static str,
    pub(crate) coverage: &'static str,
}

#[derive(Serialize)]
pub(crate) struct VerifyCounts {
    pub(crate) passed: usize,
    pub(crate) failed: usize,
    pub(crate) skipped: usize,
    pub(crate) covered_points: usize,
    pub(crate) required_points: usize,
    pub(crate) coverage_pct: Option<f64>,
    pub(crate) errors: usize,
    pub(crate) warnings: usize,
}

#[derive(Serialize)]
struct VerifySummaryLine<'a> {
    version: u32,
    kind: &'static str,
    passed: bool,
    config: VerifyConfig<'a>,
    gates: VerifyGates,
    counts: VerifyCounts,
    /// A `BTreeMap`, so the keys come out sorted by code.
    explanations: BTreeMap<&'static str, &'static str>,
    duration_ms: u64,
}

/// The JSON line for `d`, without its `'\n'`; `path` is the input as given, and `lines` is the
/// index of `source`.
pub(crate) fn diagnostic(d: &Diagnostic, path: &str, source: &str, lines: &LineIndex) -> String {
    let location = |span, label| Location::new(path, source, lines, span, label);
    to_line(&DiagnosticLine {
        version: VERSION,
        kind: "diagnostic",
        code: d.code().as_str(),
        severity: match d.severity() {
            Severity::Error => "error",
            Severity::Warning => "warning",
        },
        message: d.message(),
        primary: location(d.span(), d.label()),
        secondary: d
            .secondary()
            .iter()
            .map(|(span, label)| location(*span, Some(label)))
            .collect(),
        help: d.help(),
        notes: d.notes(),
        fixes: d
            .fixes()
            .iter()
            .map(|fix| FixObject::new(fix, source, lines))
            .collect(),
    })
}

impl<'a> Location<'a> {
    fn new(
        file: &'a str,
        source: &str,
        lines: &LineIndex,
        span: Span,
        label: Option<&'a str>,
    ) -> Self {
        let (line, column) = lines.line_col(source, span.start());
        Location {
            file,
            start: span.start(),
            end: span.end(),
            line,
            column,
            label,
        }
    }
}

impl<'a> FixObject<'a> {
    fn new(fix: &'a Fix, source: &str, lines: &LineIndex) -> Self {
        FixObject {
            message: fix.message(),
            safe: fix.safe(),
            edits: fix
                .edits()
                .iter()
                .map(|edit| EditObject::new(edit, source, lines))
                .collect(),
        }
    }
}

impl<'a> EditObject<'a> {
    fn new(edit: &'a Edit, source: &str, lines: &LineIndex) -> Self {
        let (line, column) = lines.line_col(source, edit.span().start());
        EditObject {
            start: edit.span().start(),
            end: edit.span().end(),
            line,
            column,
            replacement: edit.replacement(),
        }
    }
}

/// The JSON line for a tool error, without its `'\n'`.
pub(crate) fn tool_error(message: &str) -> String {
    to_line(&ToolErrorLine {
        version: VERSION,
        kind: "tool_error",
        message,
    })
}

/// The JSON summary line, without its `'\n'`: the counts, and each of `codes`' explanation.
pub(crate) fn summary(errors: usize, warnings: usize, codes: &[Code]) -> String {
    to_line(&SummaryLine {
        version: VERSION,
        kind: "summary",
        errors,
        warnings,
        explanations: explanations_map(codes),
    })
}

/// The JSON line for one entry of `sisu test --list --format json`, without its `'\n'`.
pub(crate) fn test_list(name: &str, file: &str, line: usize, skipped: bool) -> String {
    to_line(&TestListLine {
        version: VERSION,
        kind: "test_list",
        name,
        file,
        line,
        skipped,
    })
}

/// The JSON line for one completed test result, without its `'\n'`.
#[expect(
    clippy::too_many_arguments,
    reason = "maps directly onto the JSON Lines test_result object fields"
)]
pub(crate) fn test_result(
    name: &str,
    file: &str,
    line: usize,
    status: &'static str,
    duration_ms: u64,
    assertions: Option<u64>,
    reason: Option<&str>,
    stdout: &str,
    stderr: &str,
) -> String {
    to_line(&TestResultLine {
        version: VERSION,
        kind: "test_result",
        name,
        file,
        line,
        status,
        duration_ms,
        assertions,
        reason,
        stdout,
        stderr,
    })
}

/// The terminal JSON summary line for `sisu test --format json`, without its `'\n'`.
/// Timed-out tests must be counted in `failed`.
#[expect(
    clippy::too_many_arguments,
    reason = "maps directly onto the JSON Lines test_summary object fields"
)]
pub(crate) fn test_summary(
    all_passed: bool,
    passed: usize,
    failed: usize,
    skipped: usize,
    filtered_out: usize,
    errors: usize,
    warnings: usize,
    codes: &[Code],
    duration_ms: u64,
) -> String {
    to_line(&TestSummaryLine {
        version: VERSION,
        kind: "test_summary",
        passed: all_passed,
        counts: TestSummaryCounts {
            passed,
            failed,
            skipped,
            filtered_out,
            errors,
            warnings,
        },
        explanations: explanations_map(codes),
        duration_ms,
    })
}

/// The JSON line for one uncovered required coverage point, without its `'\n'`.
pub(crate) fn coverage_miss(
    file: &str,
    line: usize,
    column: usize,
    coverage_kind: &'static str,
    snippet: &str,
) -> String {
    to_line(&CoverageMissLine {
        version: VERSION,
        kind: "coverage_miss",
        file,
        line,
        column,
        coverage_kind,
        snippet,
    })
}

/// The terminal JSON summary line for `sisu verify --format json`, without its `'\n'`.
/// Timed-out tests must be counted in `counts.failed`.
pub(crate) fn verify_summary(
    all_passed: bool,
    config: VerifyConfig<'_>,
    gates: VerifyGates,
    counts: VerifyCounts,
    codes: &[Code],
    duration_ms: u64,
) -> String {
    to_line(&VerifySummaryLine {
        version: VERSION,
        kind: "verify_summary",
        passed: all_passed,
        config,
        gates,
        counts,
        explanations: explanations_map(codes),
        duration_ms,
    })
}

fn explanations_map(codes: &[Code]) -> BTreeMap<&'static str, &'static str> {
    codes
        .iter()
        .map(|code| (code.as_str(), code.explanation()))
        .collect()
}

fn to_line(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .expect("serializing should not fail: every map key is a string and no writer can fail")
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::diagnostic::{DiagnosticKind, Expected, UnwrapHelp};
    use crate::front_end::front_end;
    use crate::source::Span;

    #[test]
    fn json_offsets_should_be_bytes() {
        // The `ä` on line 1 takes two bytes, so byte offsets run one ahead of char offsets.
        let source = "// ä\nfn main() {\n    let n = 0\n    n = 1\n}\n";
        let (_, diagnostics) = front_end(source);
        let [d] = diagnostics.as_slice() else {
            panic!("expected one diagnostic, got {diagnostics:?}");
        };
        assert_eq!(
            diagnostic(d, "a.sisu", source, &LineIndex::new(source)),
            r#"{"version":1,"kind":"diagnostic","code":"E0001","severity":"error","message":"cannot assign to `n`","primary":{"file":"a.sisu","start":36,"end":41,"line":4,"column":5,"label":"cannot assign twice"},"secondary":[{"file":"a.sisu","start":26,"end":27,"line":3,"column":9,"label":"declared with `let` here"}],"help":null,"notes":[],"fixes":[{"message":"declare it with `let mut`","safe":true,"edits":[{"start":26,"end":26,"line":3,"column":9,"replacement":"mut "}]}]}"#
        );
    }

    #[test]
    fn may_be_none_with_an_access_should_have_help_and_an_unsafe_fix() {
        let source = "fn f(n: N?) {\n    print(n.v)\n}\n";
        let d: Diagnostic = DiagnosticKind::MayBeNone {
            value: Some("n".to_string()),
            at: Span::new(24, 25),
            access: Some(Span::new(25, 26)),
            write: false,
            peel: None,
            result_q: None,
            unwrap: UnwrapHelp::It,
        }
        .into();
        assert_eq!(
            diagnostic(&d, "a.sisu", source, &LineIndex::new(source)),
            r#"{"version":1,"kind":"diagnostic","code":"E0062","severity":"error","message":"`n` may be `None`","primary":{"file":"a.sisu","start":24,"end":25,"line":2,"column":11,"label":null},"secondary":[],"help":"to use the value only when it is present, unwrap it with `if let`, `let ... else` or `?? return`","notes":[],"fixes":[{"message":"if a `None` result is fine, use `?.`","safe":false,"edits":[{"start":25,"end":26,"line":2,"column":12,"replacement":"?."}]}]}"#
        );
    }

    #[test]
    fn a_diagnostic_with_no_note_should_have_an_empty_notes_key() {
        let source = "fn main() {\n    let a: i64 = \"x\"\n}\n";
        let d: Diagnostic = DiagnosticKind::Mismatch {
            want: Expected::Types(vec!["i64".to_string()]),
            got: "string".to_string(),
            at: Span::new(29, 32),
            origin: None,
            fix: None,
            optional_unwrap: super::super::OptionalUnwrap::None,
            layers: false,
            same_iterator_name: false,
        }
        .into();
        let line = diagnostic(&d, "a.sisu", source, &LineIndex::new(source));
        assert_eq!(d.code().as_str(), "E0032");
        assert!(line.starts_with(r#"{"version":1,"#), "{line}");
        assert!(line.contains(r#""help":null,"notes":[],"fixes""#), "{line}");
    }

    #[test]
    fn a_note_should_be_in_the_notes_key() {
        let source = "fn main() {\n    let a: i64 = \"x\"\n}\n";
        let mut d: Diagnostic = DiagnosticKind::Mismatch {
            want: Expected::Types(vec!["i64".to_string()]),
            got: "string".to_string(),
            at: Span::new(29, 32),
            origin: None,
            fix: None,
            optional_unwrap: super::super::OptionalUnwrap::None,
            layers: false,
            same_iterator_name: false,
        }
        .into();
        d.notes = Some(Box::new(vec!["`min` declares `other` as `i64`".into()]));
        let line = diagnostic(&d, "a.sisu", source, &LineIndex::new(source));
        assert!(
            line.contains(r#""help":null,"notes":["`min` declares `other` as `i64`"],"fixes""#),
            "{line}"
        );
    }

    #[test]
    fn tool_error_line() {
        assert_eq!(
            tool_error("x \"y\""),
            r#"{"version":1,"kind":"tool_error","message":"x \"y\""}"#
        );
    }

    #[test]
    fn summary_orders_explanations_by_code() {
        let escaped = |code: Code| {
            serde_json::to_string(code.explanation()).expect("a string should serialize")
        };
        assert_eq!(
            summary(1, 1, &[Code::NeverReassigned, Code::AssignToImmutable]),
            format!(
                r#"{{"version":1,"kind":"summary","errors":1,"warnings":1,"explanations":{{"E0001":{},"W0002":{}}}}}"#,
                escaped(Code::AssignToImmutable),
                escaped(Code::NeverReassigned)
            )
        );
    }

    #[test]
    fn test_json_helpers_should_emit_versioned_objects() {
        assert_eq!(
            test_list("adds", "math.sisu", 12, false),
            r#"{"version":1,"kind":"test_list","name":"adds","file":"math.sisu","line":12,"skipped":false}"#
        );
        assert_eq!(
            test_result(
                "adds",
                "math.sisu",
                12,
                "pass",
                2,
                Some(3),
                None,
                "",
                "bad \u{FFFD}"
            ),
            r#"{"version":1,"kind":"test_result","name":"adds","file":"math.sisu","line":12,"status":"pass","duration_ms":2,"assertions":3,"reason":null,"stdout":"","stderr":"bad \u{FFFD}"}"#.replace("\\u{FFFD}", "\u{FFFD}")
        );
        let escaped = serde_json::to_string(Code::AssignToImmutable.explanation())
            .expect("a string should serialize");
        assert_eq!(
            test_summary(false, 1, 2, 1, 3, 1, 0, &[Code::AssignToImmutable], 12),
            format!(
                r#"{{"version":1,"kind":"test_summary","passed":false,"counts":{{"passed":1,"failed":2,"skipped":1,"filtered_out":3,"errors":1,"warnings":0}},"explanations":{{"E0001":{escaped}}},"duration_ms":12}}"#
            )
        );
        assert_eq!(
            coverage_miss("math.sisu", 24, 9, "if_else", "if x < 0 {"),
            r#"{"version":1,"kind":"coverage_miss","file":"math.sisu","line":24,"column":9,"coverage_kind":"if_else","snippet":"if x < 0 {"}"#
        );
        assert_eq!(
            verify_summary(
                false,
                VerifyConfig {
                    min_coverage: 100.0,
                    coverage_scope: Some("diff"),
                    since: Some("HEAD"),
                    asan: "enabled",
                    rc_checks: true,
                    timeout_secs: 10,
                },
                VerifyGates {
                    check: "pass",
                    tests_present: "pass",
                    no_skipped: "pass",
                    tests: "pass",
                    assertions: "pass",
                    coverage: "fail",
                },
                VerifyCounts {
                    passed: 3,
                    failed: 0,
                    skipped: 0,
                    covered_points: 5,
                    required_points: 6,
                    coverage_pct: Some(83.33),
                    errors: 0,
                    warnings: 0,
                },
                &[],
                48,
            ),
            r#"{"version":1,"kind":"verify_summary","passed":false,"config":{"min_coverage":100.0,"coverage_scope":"diff","since":"HEAD","asan":"enabled","rc_checks":true,"timeout_secs":10},"gates":{"check":"pass","tests_present":"pass","no_skipped":"pass","tests":"pass","assertions":"pass","coverage":"fail"},"counts":{"passed":3,"failed":0,"skipped":0,"covered_points":5,"required_points":6,"coverage_pct":83.33,"errors":0,"warnings":0},"explanations":{},"duration_ms":48}"#
        );
    }
}
