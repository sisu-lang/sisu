//! Unit tests for `parser`.

use super::*;
use crate::ast::{Function, Item};
use crate::diagnostic::Code;
use crate::diagnostic::explanations::{apply_fix, fix_edits};
use crate::lexer::lex;
use crate::source::line_col;

mod attr;
mod expr;
mod habits;
mod item;
mod pattern;
mod stmt;
mod ty;

/// Ranges may overlap, as an unnamed item does the item before it, but neither starts nor ends
/// may go back.
#[test]
fn rising_ranges_should_validate_monotonic_ranges() {
    assert!(rising(&[0..2, 1..9, 9..9]));
    assert!(!rising(&[0..5, 1..4]));
    assert!(!rising(&[1..5, 0..6]));
    assert!(holds(&[0..2, 1..9], 1) && holds(&[0..2, 1..9], 8) && !holds(&[0..2, 3..9], 2));
}

fn program(src: &str) -> String {
    parse_ok(src).to_string()
}

/// The first item, which must be a function.
fn first_fn(src: &str) -> Function {
    match parse_ok(src).items.into_iter().next() {
        Some(Item::Function(f)) => f,
        other => panic!("expected a function, found {other:?}"),
    }
}

fn body(src: &str) -> String {
    first_fn(src).body.to_string()
}

/// The parse of `src`, which must lex without a bracket error.
fn parsed(src: &str) -> Parsed {
    parse(lex(src).expect("source lexes"), false)
}

/// The one diagnostic `src` reports.
fn parse_diagnostic(src: &str) -> Diagnostic {
    let parsed = parsed(src);
    let [d] = parsed.diagnostics.as_slice() else {
        panic!(
            "{src}: expected one diagnostic, got {:?}",
            parsed.diagnostics
        );
    };
    d.clone()
}

fn parse_err(src: &str) -> (Code, usize, usize) {
    let d = parse_diagnostic(src);
    let (line, col) = line_col(src, d.span().start());
    (d.code(), line, col)
}

/// `src` with the one fix of its parse error applied, which must be safe.
fn fixed(src: &str) -> String {
    let d = parse_diagnostic(src);
    let (safe, _) = fix_edits(&d).expect("the error has a fix");
    assert!(safe, "{src}");
    apply_fix(src, &d)
}

/// Parses `fn main() { <src> }` and prints the first statement.
fn expr(src: &str) -> String {
    first_fn(&format!("fn main() {{ {src} }}")).body.stmts[0].to_string()
}

/// Error code, line and column for `fn main() { <src> }`; the columns start at 13.
fn expr_err(src: &str) -> (Code, usize, usize) {
    parse_err(&format!("fn main() {{ {src} }}"))
}

/// Runs `f` on a parser of `src` at token `pos`.
fn parser_at<R>(src: &str, pos: usize, f: impl FnOnce(&mut Parser<'_>) -> R) -> R {
    let lexed = lex(src).expect("source lexes");
    f(&mut Parser {
        source: lexed.source,
        tokens: &lexed.tokens,
        pos,
        depth: Height::default(),
        lexer: &lexed.diagnostics,
        comments: &lexed.comments,
        breaks: &lexed.breaks,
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
        prelude: false,
        checked_self: false,
        window: &lexed.tokens,
        halves: &OnceCell::new(),
        split_offset: 0,
        halved: None,
        scrutinee: None,
        parens: FxHashMap::default(),
    })
}

/// `pattern` as the pattern of a `match` arm, as one statement of a `main`.
fn in_arm(pattern: &str) -> String {
    format!("    match e {{\n        {pattern}\n    }}")
}

/// `stmt` as the body of a `main`.
fn in_main(stmt: &str) -> String {
    format!("fn main() {{\n{stmt}\n}}")
}

/// The first diagnostic of the lexer and the parser for `src`.
fn first_syntax_diagnostic(src: &str) -> Diagnostic {
    match lex(src) {
        Err(d) => d,
        Ok(lexed) => parse(lexed, false)
            .diagnostics
            .into_iter()
            .next()
            .expect("the source should have a diagnostic"),
    }
}

/// Applies the fix of the first diagnostic of `src` until none is left or the first has no
/// fix: the source, and how many fixes were applied.
fn fixed_until_done(src: &str) -> (String, usize) {
    let mut now = src.to_string();
    for applied in 0..8 {
        let found = parsed(&now).diagnostics;
        let Some(d) = found.first() else {
            return (now, applied);
        };
        if d.fixes().is_empty() {
            return (now, applied);
        }
        now = apply_fix(&now, d);
    }
    panic!("{src}: the fixes do not end");
}

/// The number of diagnostics of `program`.
fn parsed_fixed(program: &str) -> usize {
    parsed(program).diagnostics.len()
}

type CodeAt = (Code, (usize, usize));

type FixAt = (usize, bool, String);

type DiagnosticFixRow<'a> = (&'a str, String, Vec<CodeAt>, Option<FixAt>);

fn assert_diagnostic_fix_table(rows: &[DiagnosticFixRow<'_>]) {
    for (name, src, want_codes, want_fix) in rows {
        let ds = parsed(src).diagnostics;
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(&got, want_codes, "row `{name}`");
        match want_fix {
            Some((idx, safe, want_after)) => {
                let edits = fix_edits(&ds[*idx]).expect("row should have fix");
                assert_eq!(edits.0, *safe, "row `{name}` fix safety");
                assert_eq!(
                    apply_fix(src, &ds[*idx]),
                    *want_after,
                    "row `{name}` fix output"
                );
            }
            None => {
                assert!(
                    ds.iter().all(|d| fix_edits(d).is_none()),
                    "row `{name}` should have no fix"
                );
            }
        }
    }
}
