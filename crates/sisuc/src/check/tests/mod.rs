use super::*;
use crate::check::join::VALUE_STEPS;
use crate::diagnostic::explanations::apply;
use crate::diagnostic::{Code, Fix};
use crate::front_end::{PRELUDE_SOURCE, checked_with, prelude_program};
use crate::mir::tests::{assert_near_linear, assert_near_linear_for, assert_near_linear_for_at};
use crate::parser::parse_ok;
use crate::source::line_col;
use crate::tir::EXIT_STEPS;

mod aliases;
mod any;
mod any_edges;
mod arrays;
mod attributes;
mod chars;
mod conformances;
mod constants;
mod enums;
mod expectation;
mod extend;
mod failed_bounds;
mod failed_branches;
mod failed_calls;
mod floats;
mod for_loops;
mod generics;
mod integer_literals;
pub(crate) mod interfaces;
pub(super) mod joins;
mod let_else;
pub(super) mod let_inference;
mod let_open;
mod loop_condition;
mod mut_args;
mod mut_self;
mod names;
mod no_value;
mod optionals;
mod origins;
mod parity;
mod patterns;
mod places;
mod poison;
mod prelude;
mod ranges;
mod recursion;
mod reports;
mod shadowing;
mod strings;
mod structs;
mod u8;
mod unit_values;
mod unused;
mod unused_names;

/// The `PARAM_STEPS` that checking the four language interfaces takes, which every test's count
/// holds. Each has only `Self`, which each of the two loops of pass 1b indexes in one step. Its
/// name lookup takes one step, and is not done twice.
const LANG_PARAM_STEPS: usize = 12;

thread_local! {
    /// Whether this test judges unused names; `judge_unused` sets it.
    static UNUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// The prelude's text that this test checks with; `with_prelude` and `with_prelude_text` set
    /// it. `None` is an empty prelude.
    static PRELUDE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Declares the prelude's items (`Result`, `Ok` and `Err`) for the rest of this test, which
/// `checked` leaves out otherwise: most tests need none of them.
fn with_prelude() {
    PRELUDE.set(Some(PRELUDE_SOURCE));
}

/// `with_prelude`, with the prelude `text` in place of the real one.
fn with_prelude_text(text: &'static str) {
    PRELUDE.set(Some(text));
}

/// Keeps the unused-names warnings for the rest of this test, which `checked` drops otherwise:
/// most test programs have helpers that `main` never calls.
fn judge_unused() {
    UNUSED.set(true);
}

pub(super) fn checked(src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    let prelude = prelude_program(PRELUDE.get().unwrap_or(""));
    let (program, mut ds) = check(&parse_ok(src), &prelude, src, &[]);
    if !UNUSED.get() {
        ds.retain(|d| !is_judged(d));
    }
    (program, ds)
}

fn diags(src: &str) -> Vec<Diagnostic> {
    checked(src).1
}

/// The typed tree of a program that checks without a diagnostic.
fn lowered(src: &str) -> String {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    program.expect("no errors").to_string()
}

/// Asserts that `src` checks clean and its `tir` contains each of `parts`.
fn contains(src: &str, parts: &[&str]) {
    let printed = lowered(src);
    for part in parts {
        assert!(printed.contains(part), "{part} in {printed}");
    }
}

/// The diagnostics are exactly these, in order: `(code, (line, col))`; no `tir` if one is an
/// error.
fn codes(src: &str, expected: &[Wanted]) {
    codes_row("", src, expected);
}

/// The start of a failure message for the table row `row`; empty when there is no row.
fn named(row: &str) -> String {
    if row.is_empty() {
        String::new()
    } else {
        format!("row `{row}`: ")
    }
}

/// `codes` for one row of a table: a failure names `row`.
fn codes_row(row: &str, src: &str, expected: &[Wanted]) {
    let row = named(row);
    let (program, ds) = checked(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, expected, "{row}");
    let failed = expected
        .iter()
        .any(|(c, _)| c.severity() == Severity::Error);
    assert_eq!(
        program.is_none(),
        failed,
        "{row}only an error withholds the `tir`"
    );
}

/// A diagnostic's code and its primary position, as a test names it.
type Wanted = (Code, (usize, usize));

/// The code and the position of each error among `ds`, the diagnostics of `src`.
fn errors(src: &str, ds: &[Diagnostic]) -> Vec<Wanted> {
    (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect()
}

/// One row of `error_rows`: its name, its program and the errors that it must give.
type ErrorRow<'a> = (&'a str, String, Vec<Wanted>);

/// Runs every row, and asserts once at the end, so that a red run lists each red row. Only
/// errors count.
fn error_rows(rows: &[ErrorRow<'_>]) {
    let mut red = Vec::new();
    for (name, src, wanted) in rows {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let found = errors(src, &ds);
        if found != *wanted {
            red.push(format!("row `{name}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// A diagnostic's code, its primary position and its secondary positions.
type Found = (Code, (usize, usize), Vec<(usize, usize)>);

/// The codes the whole front end reports for `src`, the parser's among them.
fn front_end_codes(src: &str) -> Vec<Code> {
    let ds = crate::front_end::front_end(src).1;
    ds.iter().map(Diagnostic::code).collect()
}

/// The code and primary `(line, col)` of each diagnostic the whole front end reports for `src`.
fn front_end_found(src: &str) -> Vec<(Code, (usize, usize))> {
    let ds = crate::front_end::front_end(src).1;
    ds.iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect()
}

/// Each diagnostic of `src`, in order.
fn found(src: &str) -> Vec<Found> {
    let (_, ds) = checked(src);
    ds.iter()
        .map(|d| {
            let secondary = d.secondary().iter().map(|(s, _)| at(src, *s)).collect();
            (d.code(), at(src, d.span()), secondary)
        })
        .collect()
}

/// Exactly one diagnostic, of `code`, whose primary span is `pos` = (line, col, text) and whose
/// secondary spans start at `secondary`.
fn diagnostic(
    src: &str,
    code: Code,
    pos: (usize, usize, &str),
    secondary: &[(usize, usize)],
) -> Diagnostic {
    diagnostic_row("", src, code, pos, secondary)
}

/// `diagnostic` for one row of a table: a failure names `row`.
fn diagnostic_row(
    row: &str,
    src: &str,
    code: Code,
    pos: (usize, usize, &str),
    secondary: &[(usize, usize)],
) -> Diagnostic {
    let row = named(row);
    let (program, mut ds) = checked(src);
    assert_eq!(ds.len(), 1, "{row}{ds:?}");
    let d = ds.remove(0);
    assert_eq!(d.code(), code, "{row}");
    assert_eq!(
        program.is_none(),
        code.severity() == Severity::Error,
        "{row}only an error withholds the `tir`"
    );
    let span = d.span();
    assert_eq!(
        (at(src, span), &src[span.range()]),
        ((pos.0, pos.1), pos.2),
        "{row}"
    );
    let found: Vec<_> = d.secondary().iter().map(|(s, _)| at(src, *s)).collect();
    assert_eq!(found, secondary, "{row}");
    d
}

/// A fix as (safe, [(line, col, replaced text, replacement)]).
type FixAt<'a> = (bool, Vec<(usize, usize, &'a str, String)>);

/// `d`'s fixes, located in `src`.
fn fixes<'a>(src: &'a str, d: &Diagnostic) -> Vec<FixAt<'a>> {
    d.fixes()
        .iter()
        .map(|f| {
            let edits = f
                .edits()
                .iter()
                .map(|e| {
                    let s = e.span();
                    let (line, col) = at(src, s);
                    (line, col, &src[s.range()], e.replacement().to_string())
                })
                .collect();
            (f.safe(), edits)
        })
        .collect()
}

/// Asserts that applying `d`'s safe fixes to `src` leaves no diagnostic of `d`'s code.
fn fix_removes_its_code(src: &str, d: &Diagnostic) {
    let edits: Vec<_> = d
        .fixes()
        .iter()
        .filter(|f| f.safe())
        .flat_map(Fix::edits)
        .collect();
    assert!(!edits.is_empty(), "{d:?} has no safe fix");
    let result = apply(src, &edits);
    let left: Vec<_> = diags(&result).iter().map(Diagnostic::code).collect();
    assert!(!left.contains(&d.code()), "{result}: {left:?}");
}

/// Why applying the safe fixes of `d` to `src` breaks the rule of
/// `each_safe_fix_should_remove_exactly_its_diagnostic`, if it does: the result holds one report
/// fewer of the code of `d`, and each other code keeps its count. A fix may reveal errors, so a
/// code may be added.
fn safe_fix_removes_only(src: &str, d: &Diagnostic) -> Option<String> {
    let edits: Vec<_> = (d.fixes().iter())
        .filter(|f| f.safe())
        .flat_map(Fix::edits)
        .collect();
    let result = apply(src, &edits);
    let mut gone: Vec<Code> = diags(src).iter().map(Diagnostic::code).collect();
    for code in diags(&result).iter().map(Diagnostic::code) {
        if let Some(i) = gone.iter().position(|&c| c == code) {
            gone.remove(i);
        }
    }
    (gone != [d.code()]).then(|| {
        format!(
            "the safe fix removes {gone:?}, wanted {:?}: {result}",
            d.code()
        )
    })
}

/// `src` with every fix of `d` applied, which must still lex and parse.
fn applied(src: &str, d: &Diagnostic) -> String {
    let edits: Vec<_> = d.fixes().iter().flat_map(Fix::edits).collect();
    let result = apply(src, &edits);
    parse_ok(&result);
    result
}

/// What applying the fixes of a diagnostic of a row of `fix_rows` must give.
#[derive(Clone, Copy)]
enum After {
    /// Not checked: the diagnostic has no fix, or the row does not pin the result.
    Unchecked,
    /// No error is left.
    Clean,
    /// Exactly these errors are left: the fixes reveal them.
    Errors(&'static [Code]),
}

/// A span of a program: the text before it, and its own text. The span is the first match of
/// the two together.
type Needle = (&'static str, &'static str);

/// The report that a row of `fix_rows` must give for one error.
struct Report {
    code: Code,
    /// The primary span: the text of the span, and the text before it that the program writes
    /// as the first match of both.
    at: Needle,
    /// The same for each secondary span, in order.
    secondary: Vec<Needle>,
    /// For each fix: whether it is safe, how many edits it has, and `(from, to)`. Applying the
    /// fix alone changes the text `from` of the program into `to`.
    fixes: Vec<(bool, usize, (&'static str, &'static str))>,
    /// Whether the report has a help.
    help: bool,
    after: After,
}

impl Report {
    fn new(code: Code, at: Needle) -> Report {
        Report {
            code,
            at,
            secondary: Vec::new(),
            fixes: Vec::new(),
            help: false,
            after: After::Unchecked,
        }
    }

    /// The report has a help.
    fn help(mut self, help: bool) -> Report {
        self.help = help;
        self
    }

    fn secondary(mut self, spans: &[Needle]) -> Report {
        self.secondary.extend_from_slice(spans);
        self
    }

    /// A fix with `edits` edits that changes the text `from` of the program into `to`.
    fn fix(mut self, safe: bool, edits: usize, (from, to): (&'static str, &'static str)) -> Report {
        self.fixes.push((safe, edits, (from, to)));
        self
    }

    fn after(mut self, after: After) -> Report {
        self.after = after;
        self
    }

    /// Why the diagnostic `d` of `src` is not this report, if it is not.
    fn differs(&self, src: &str, d: &Diagnostic) -> Option<String> {
        let spans = |ds: Vec<Span>| -> Vec<(usize, usize)> {
            ds.into_iter().map(|s| (s.start(), s.end())).collect()
        };
        let want = |(before, text): Needle| {
            let start = src
                .find(&format!("{before}{text}"))
                .unwrap_or_else(|| panic!("`{before}{text}` should be in {src}"))
                + before.len();
            (start, start + text.len())
        };
        let primary = spans(vec![d.span()]);
        let secondary = spans(d.secondary().iter().map(|(s, _)| *s).collect());
        let wanted_secondary: Vec<_> = self.secondary.iter().map(|&s| want(s)).collect();
        if (d.code(), primary[0], &secondary) != (self.code, want(self.at), &wanted_secondary) {
            return Some(format!(
                "found {:?} at {primary:?} with {secondary:?}, wanted {:?} at {:?} with {wanted_secondary:?}",
                d.code(),
                self.code,
                want(self.at),
            ));
        }
        let found: Vec<_> = (d.fixes().iter())
            .map(|f| {
                let edits: Vec<_> = f.edits().iter().collect();
                (f.safe(), edits.len(), apply(src, &edits))
            })
            .collect();
        let wanted: Vec<_> = (self.fixes.iter())
            .map(|&(safe, edits, (from, to))| (safe, edits, src.replacen(from, to, 1)))
            .collect();
        if found != wanted {
            return Some(format!("fixes {found:?}, wanted {wanted:?}"));
        }
        if d.help().is_some() != self.help {
            return Some(format!(
                "help {:?}, wanted {}",
                d.help().is_some(),
                self.help
            ));
        }
        if d.fixes().iter().any(Fix::safe)
            && let Some(why) = safe_fix_removes_only(src, d)
        {
            return Some(why);
        }
        let edits: Vec<_> = d.fixes().iter().flat_map(Fix::edits).collect();
        let left = || {
            let result = apply(src, &edits);
            parse_ok(&result);
            let (_, ds) = checked(&result);
            errors(&result, &ds)
                .into_iter()
                .map(|(code, _)| code)
                .collect::<Vec<_>>()
        };
        match self.after {
            After::Unchecked => None,
            After::Clean => Some(left())
                .filter(|l| !l.is_empty())
                .map(|l| format!("fixes leave {l:?}")),
            After::Errors(codes) => Some(left())
                .filter(|l| l != codes)
                .map(|l| format!("fixes leave {l:?}, wanted {codes:?}")),
        }
    }
}

/// One row of `fix_rows`: a program, and the report of each of its errors, in order.
struct FixRow {
    id: &'static str,
    src: String,
    reports: Vec<Report>,
}

/// Checks each row, and asserts once at the end, so that a red run lists each red row.
fn fix_rows(rows: &[FixRow]) {
    let mut red = Vec::new();
    for row in rows {
        let (_, ds) = checked(&row.src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        if errors.len() != row.reports.len() {
            let codes: Vec<_> = errors.iter().map(|d| d.code()).collect();
            red.push(format!(
                "row `{}`: errors {codes:?}, wanted {} reports",
                row.id,
                row.reports.len()
            ));
            continue;
        }
        for (d, report) in errors.into_iter().zip(&row.reports) {
            if let Some(why) = report.differs(&row.src, d) {
                red.push(format!("row `{}`: {why}", row.id));
            }
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

fn at(src: &str, span: Span) -> (usize, usize) {
    line_col(src, span.start())
}

fn clean(src: &str) {
    clean_row("", src);
}

/// `clean` for one row of a table: a failure names `row`.
fn clean_row(row: &str, src: &str) {
    let ds = diags(src);
    assert!(ds.is_empty(), "{}{ds:?}", named(row));
}

#[test]
fn duplicate_function() {
    diagnostic(
        "fn main() {}\nfn main() {}",
        Code::DefinedTwice,
        (2, 4, "main"),
        &[(1, 4)],
    );
}

#[test]
fn missing_main() {
    let src = "fn f() {}";
    diagnostic(src, Code::NoMain, (1, 1, ""), &[]);
    assert_eq!(diags(src)[0].span(), Span::new(0, 0));
}

/// `main` takes no parameters or one `[string]` of any name, and returns no value. A type that
/// does not resolve is reported once, as unknown, and not again as a wrong signature.
#[test]
fn main_signatures() {
    let signature = (Code::MainSignature, (1, 4));
    for (src, expected) in [
        ("fn main() {}", vec![]),
        ("fn main(args: [string]) {}", vec![]),
        ("fn main(xs: [string]) {}", vec![]),
        ("fn main(argc: i64, argv: [string]) {}", vec![signature]),
        ("fn main() -> i64 { 0 }", vec![signature]),
        ("fn main(args: [i64]) {}", vec![signature]),
        ("fn main(x: i64) {}", vec![signature]),
        ("fn main(args: [string]?) {}", vec![signature]),
        (
            "fn main(args: [Bogus]) {}",
            vec![(Code::UnknownType, (1, 16))],
        ),
        ("fn main() -> Bogus {}", vec![(Code::UnknownType, (1, 14))]),
    ] {
        codes(src, &expected);
    }
}

#[test]
fn unknown_type() {
    diagnostic(
        "fn main() { let x: str = 1 }",
        Code::UnknownType,
        (1, 20, "str"),
        &[],
    );
}

#[test]
fn unknown_name() {
    diagnostic(
        "fn main() { print(y) }",
        Code::BindingNotFound,
        (1, 19, "y"),
        &[],
    );
}

#[test]
fn unknown_function() {
    diagnostic(
        "fn main() { g() }",
        Code::FunctionNotFound,
        (1, 13, "g"),
        &[],
    );
}

#[test]
fn shadow_in_block() {
    contains(
        "fn main() {\n    let x = 1\n    let x = 2\n}",
        &["(let x#0 1)", "(let x#1 2)"],
    );
}

#[test]
fn repeated_param() {
    diagnostic(
        "fn f(a: i64, a: i64) {}\nfn main() {}",
        Code::AlreadyDeclared,
        (1, 14, "a"),
        &[(1, 6)],
    );
}

/// A repeated parameter is poisoned: only the repetition is reported, not an assignment to it
/// nor a use of it.
#[test]
fn repeated_param_is_poisoned() {
    codes(
        "fn f(a: i64, a: i64) {\n    a = 1\n    print(a + true)\n}\nfn main() {}",
        &[(Code::AlreadyDeclared, (1, 14))],
    );
}

#[test]
fn functions_should_resolve_in_any_order() {
    clean("fn main() { print(f(1)) }\nfn f(n: i64) -> i64 { n }");
}

#[test]
fn variable_may_shadow_a_param() {
    let src = "fn f(n: i64) {\n    let mut n = n\n    n = 1\n}\nfn main() {}";
    clean(src);
}

#[test]
fn every_error_in_one_run() {
    codes(
        "fn main() {\n    print(a)\n    let b: bool = 1\n    print(1 + true)\n}",
        &[
            (Code::BindingNotFound, (2, 11)),
            (Code::Mismatch, (3, 19)),
            (Code::Mismatch, (4, 15)),
        ],
    );
}

#[test]
fn poisoned_binding_reports_once() {
    codes(
        "fn main() {\n    let x = nope\n    print(x + 1)\n}",
        &[(Code::BindingNotFound, (2, 13))],
    );
}

#[test]
fn poisoned_operand_checks_siblings() {
    codes(
        "fn f(a: i64, b: i64) {}\nfn main() {\n    f(nope, 1 + true)\n}",
        &[(Code::BindingNotFound, (3, 7)), (Code::Mismatch, (3, 17))],
    );
}

/// A failed branch gives the `if` no type, as its repair can change the join: the spec row `if`,
/// `match` (a branch). So `y + true` gets no mismatch.
#[test]
fn an_if_with_a_failed_branch_should_be_untyped() {
    codes(
        "fn main() {\n    let y = if true { nope } else { 1 }\n    print(y + true)\n}",
        &[(Code::BindingNotFound, (2, 23))],
    );
}

#[test]
fn unknown_let_type_poisons() {
    codes(
        "fn main() {\n    let x: str = 1\n    print(x + true)\n}",
        &[(Code::UnknownType, (2, 12))],
    );
}

#[test]
fn unknown_param_type_still_checks_body() {
    codes(
        "fn f(a: str) -> i64 { true }\nfn main() { let _ = f(1) }",
        &[(Code::UnknownType, (1, 9)), (Code::Mismatch, (1, 23))],
    );
}

#[test]
fn duplicate_checked_against_own_signature() {
    codes(
        "fn f(a: i64) {}\nfn f(b: bool) -> bool { b }\nfn main() {}",
        &[(Code::DefinedTwice, (2, 4))],
    );
}

#[test]
fn duplicate_call_resolves_to_first() {
    codes(
        "fn f(a: i64) -> i64 { a }\nfn f(b: bool) -> bool { b }\nfn main() {\n    print(f(1))\n}",
        &[(Code::DefinedTwice, (2, 4))],
    );
}

#[test]
fn failed_call_still_checks_arguments() {
    let rows = [
        (
            "unknown function",
            "fn main() {\n    g(1 + true)\n}",
            [(Code::FunctionNotFound, (2, 5)), (Code::Mismatch, (2, 11))],
        ),
        (
            "arity",
            "fn f(a: i64) {}\nfn main() {\n    f(1 + true, 2)\n}",
            [(Code::ArgumentCount, (3, 5)), (Code::Mismatch, (3, 11))],
        ),
        (
            "print arity",
            "fn main() {\n    print(1 + true, 2)\n}",
            [(Code::PrintArgument, (2, 5)), (Code::Mismatch, (2, 15))],
        ),
    ];
    for (name, src, expected) in rows {
        println!("row: {name}");
        codes(src, &expected);
    }
}

#[test]
fn duplicate_body_still_checked() {
    codes(
        "fn f() {}\nfn f() { print(nope) }\nfn main() {}",
        &[
            (Code::DefinedTwice, (2, 4)),
            (Code::BindingNotFound, (2, 16)),
        ],
    );
}

/// The `main` rejected as a duplicate still exists; only the duplicate is reported.
#[test]
fn main_after_a_class_named_main_is_not_missing() {
    codes(
        "class main {}\nfn main() {}",
        &[(Code::DefinedTwice, (2, 4))],
    );
}

#[test]
fn missing_main_and_body_error() {
    codes(
        "fn f() { print(nope) }",
        &[(Code::NoMain, (1, 1)), (Code::BindingNotFound, (1, 16))],
    );
}

#[test]
fn duplicate_body_uses_own_return_type() {
    codes(
        "fn f() -> i64 { 1 }\nfn f() -> bool { true }\nfn main() {}",
        &[(Code::DefinedTwice, (2, 4))],
    );
}

#[test]
fn if_with_failed_and_never_branches_is_error() {
    codes(
        "fn main() {\n    let c = true\n    let x = if c { nope } else { return }\n    print(1)\n}",
        &[(Code::BindingNotFound, (3, 20))],
    );
}

/// A rule that fails makes its expression `Error`. A call whose callee fixes its result type keeps
/// it (see `failed_calls`). Each row binds the failed expression and uses it where a typed result
/// would cascade into a second error.
#[test]
fn failed_rule_should_make_its_expression_error() {
    const MISMATCH: Code = Code::Mismatch;
    with_prelude();
    let rows: [(&str, String, Code, (usize, usize)); 9] = [
        (
            "unary",
            "fn main() {\n    let x = -true\n    print(x == false)\n}".into(),
            MISMATCH,
            (2, 14),
        ),
        (
            "binary lhs",
            "fn main() {\n    let x = true + 1\n    print(x == false)\n}".into(),
            MISMATCH,
            (2, 13),
        ),
        (
            "binary rhs",
            "fn main() {\n    let x = 1 + true\n    print(x == false)\n}".into(),
            MISMATCH,
            (2, 17),
        ),
        (
            "compare",
            "fn main() {\n    let x = true < false\n    print(x + 1)\n}".into(),
            Code::NoOperator,
            (2, 13),
        ),
        (
            "equal",
            "fn main() {\n    let x = 1 == true\n    print(x + 1)\n}".into(),
            Code::CannotCompare,
            (2, 13),
        ),
        (
            "equal of a class",
            "class C {}\nfn main() {\n    let x = C() == C()\n    print(x + 1)\n}".into(),
            Code::NoOperator,
            (3, 13),
        ),
        (
            "not equal of a class",
            "class C {}\nfn main() {\n    let x = C() != C()\n    print(x + 1)\n}".into(),
            Code::NoOperator,
            (3, 13),
        ),
        (
            "contains of a class",
            "class C {}\nfn main() {\n    let x = [C()].contains(C())\n    print(x + 1)\n}".into(),
            Code::NotConform,
            (3, 13),
        ),
        (
            "if branches",
            "fn main() {\n    let x = if true { 1 } else { false }\n    print(x == false)\n}"
                .into(),
            MISMATCH,
            (2, 13),
        ),
    ];
    for (name, src, code, pos) in rows {
        println!("row: {name}");
        codes(&src, &[(code, pos)]);
    }
}

#[test]
fn warning_only_program_lowers() {
    let src = "fn main() {\n    let mut x = 1\n    print(x)\n}";
    codes(src, &[(Code::NeverReassigned, (2, 13))]);
}

#[test]
fn warning_and_error_in_position_order() {
    // The warning is found when the scope closes, after the error.
    codes(
        "fn main() {\n    let mut x = 1\n    print(nope)\n}",
        &[
            (Code::NeverReassigned, (2, 13)),
            (Code::BindingNotFound, (3, 11)),
        ],
    );
}

#[test]
fn trailing_expression_is_the_block_value() {
    let (program, ds) =
        checked("fn f() -> i64 {\n    let x = 1\n    x\n}\nfn main() {\n    let y = f()\n}");
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("no errors");
    let f = &program.functions[0].body;
    assert!(matches!(f.stmts.as_slice(), [tir::Stmt::Let { .. }]));
    assert!(matches!(
        f.value.as_deref(),
        Some(tir::Expr {
            kind: tir::ExprKind::Local(_),
            ..
        })
    ));
    let main = &program.functions[1].body;
    assert!(matches!(main.stmts.as_slice(), [tir::Stmt::Let { .. }]));
    assert!(main.value.is_none());
}

/// A `while` lowers to an expression statement, but it is not an expression in `ast`, so
/// a block that ends in one has no value.
#[test]
fn loop_tail_is_not_the_block_value() {
    let (program, ds) =
        checked("fn main() {\n    let mut i = 0\n    while i < 3 {\n        i += 1\n    }\n}");
    assert!(ds.is_empty(), "{ds:?}");
    let main = &program.expect("no errors").functions[0].body;
    assert!(matches!(
        main.stmts.as_slice(),
        [tir::Stmt::Let { .. }, tir::Stmt::Expr(_)]
    ));
    assert!(main.value.is_none());
}

#[test]
fn lowers_while_to_loop() {
    assert_eq!(
        lowered("fn main() {\n    let mut i = 0\n    while i < 3 {\n        i = i + 1\n    }\n}"),
        "(fn main () unit (block (let mut i#0 0) (loop (block (if (< i#0 3) (block (= i#0 (+ i#0 1))) (block (break)))))))"
    );
}

#[test]
fn lowers_continue() {
    assert_eq!(
        lowered(
            "fn main() {\n    let mut i = 0\n    while i < 3 {\n        i = i + 1\n        if i == 2 { continue }\n        print(i)\n    }\n}"
        ),
        "(fn main () unit (block (let mut i#0 0) (loop (block (if (< i#0 3) (block (= i#0 (+ i#0 1)) (if (== i#0 2) (block (continue))) (print i#0)) (block (break)))))))"
    );
}

/// A jump is an error when no loop holds it, also after the loop that held an earlier one ended.
#[test]
fn jump_should_be_an_error_when_no_loop_holds_it() {
    for (row, src, at) in [
        ("break", "fn main() { break }", (1, 13)),
        ("continue", "fn main() { continue }", (1, 13)),
        (
            "break after a while",
            "fn f(c: bool) {\n    while c { break }\n    break\n}\nfn main() {}",
            (3, 5),
        ),
        (
            "break after a while let",
            "fn f(n: i64?) {\n    while let x = n {}\n    break\n}\nfn main() {}",
            (3, 5),
        ),
    ] {
        codes_row(row, src, &[(Code::JumpOutsideLoop, at)]);
    }
}

#[test]
fn a_block_should_take_the_value_and_type_of_its_tail() {
    contains(
        "fn main() {\n    let a: u8 = { let w = 2\n 3 }\n}",
        &["(block (let w#0 2) 3u8)"],
    );
    // A block whose tail is a `unit` is a `unit`.
    clean("fn main() {\n    let u = { print(1) }\n}");
}

#[test]
fn block_scope_ends() {
    let printed = lowered(
        "fn main() {\n    let y = 1\n    let x = { let y = 2\n y }\n    print(y)\n    print(x)\n}",
    );
    assert!(printed.contains("(print y#0) (print x#2)"), "{printed}");
}

#[test]
fn block_joins_never() {
    clean(
        "fn f(c: bool) -> i64 {\n    let x = { if c { return 1 } else { 2 } }\n    x\n}\nfn main() {}",
    );
}

#[test]
fn block_ending_in_never() {
    // A `never` block has no value to bind, as an `if` whose branches both return has none.
    for init in ["{ return 1 }", "if c { return 1 } else { return 2 }"] {
        let src =
            format!("fn f(c: bool) -> i64 {{\n    let x: i64 = {init}\n    x\n}}\nfn main() {{}}");
        codes(&src, &[(Code::NoValue, (2, 18))]);
    }
}

/// `codes_row` over the codes alone, in the order of the positions: the E0043 among them, when
/// `under` is given, underlines exactly that text.
fn codes_under(row: &str, src: &str, under: Option<&str>, expected: &[Code]) {
    let row = named(row);
    let mut ds = diags(src);
    ds.sort_by_key(|d| d.span().start());
    let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(found, expected, "{row}");
    let underlined: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::NoValue)
        .map(|d| &src[d.span().start()..d.span().end()])
        .collect();
    assert_eq!(underlined, under.into_iter().collect::<Vec<_>>(), "{row}");
}

/// The items that the rows of `a_block_that_an_invalid_jump_ends_should_give_e0038_alone` and its
/// neighbours use.
pub(super) const ROW_ITEMS: &str = "fn pick<T>(a: T, b: T) {}\nfn id<T>(x: T) -> T { x }\nfn foo<T>(xs: [T?]) {}\nclass Cell<T> {\n    v: T\n}\nclass Bx {\n    fn wrap<T>(self, v: T) -> T { v }\n}\nenum R<T> {\n    A(T)\n}\n";

/// `ROW_ITEMS`, then a function `g` whose body is `stmt` and `0`, and an empty `main`.
pub(super) fn row_program(stmt: &str) -> String {
    format!("{ROW_ITEMS}fn g(c: bool) -> i64 {{\n    {stmt}\n    0\n}}\nfn main() {{}}")
}

/// `codes_under` for the text of every diagnostic. The diagnostics are exactly `expected`. They are
/// sorted by the start of the span, and by code when two start at the same place. Each entry is a
/// code and the text it underlines. The first entry looks for its text from the start of `stmt`.
/// Each next entry looks from the start of the entry before it. When both entries have the same
/// code, it looks from one byte after that start. So a text that the row writes twice is told apart
/// by the order. An entry may write context around its text: `"; «break»"` underlines `break` in
/// the first `; break`. A diagnostic outside `stmt` writes its context, as `"0\n«}»"` does for the
/// closing `}` of the function.
pub(super) fn codes_texts(src: &str, stmt: &str, expected: &[(Code, &str)]) {
    let row = named(stmt);
    let mut ds = diags(src);
    ds.sort_by_key(|d| (d.span().start(), d.code().as_str()));
    let found: Vec<_> = ds
        .iter()
        .map(|d| {
            (
                d.code(),
                d.span().start(),
                &src[d.span().start()..d.span().end()],
            )
        })
        .collect();
    let mut from = src.find(stmt).expect("`src` should hold `stmt`");
    let mut before: Option<Code> = None;
    let mut wanted = Vec::new();
    for &(code, entry) in expected {
        let (context, rest) = entry.split_once('«').unwrap_or(("", entry));
        let text = rest.strip_suffix('»').unwrap_or(rest);
        let needle = format!("{context}{text}");
        from += usize::from(before == Some(code));
        let at = src[from..]
            .find(&needle)
            .unwrap_or_else(|| panic!("{row}`{needle}` should be in `src` after byte {from}"));
        from += at + context.len();
        wanted.push((code, from, text));
        before = Some(code);
    }
    assert_eq!(found, wanted, "{row}");
}

/// A `never` value that failed for another reason is still a `never` used as a value, so it gets
/// its E0043. A jump read as a value, and a block with an invalid jump, have their own report.
#[test]
fn a_never_value_that_failed_should_give_e0043_after_the_other_error() {
    let wrap = |stmt: &str| {
        format!(
            "fn id(x: i64) -> i64 {{ x }}\nfn g() -> i64 {{\n    {stmt}\n    0\n}}\nfn main() {{}}"
        )
    };
    // Each row: the statement, the text that E0043 underlines, and the codes by position.
    let rows: &[(&str, Option<&str>, &[Code])] = &[
        (
            "let x = { return \"a\" }",
            Some("{ return \"a\" }"),
            &[Code::NoValue, Code::Mismatch],
        ),
        (
            "let x = if true { return \"a\" } else { return 2 }",
            Some("if true { return \"a\" } else { return 2 }"),
            &[Code::NoValue, Code::Mismatch],
        ),
        (
            "let x = if 1 { return 1 } else { return 2 }",
            Some("if 1 { return 1 } else { return 2 }"),
            &[Code::NoValue, Code::Mismatch],
        ),
        (
            "let x = { zz; return 1 }",
            Some("{ zz; return 1 }"),
            &[Code::NoValue, Code::BindingNotFound],
        ),
        // Unchanged: E0043 for a `never` that did not fail.
        ("let x = return 1", Some("return 1"), &[Code::NoValue]),
        // Unchanged: a jump read as a value that fails is untyped (`failed_jump`), so E0043 would
        // only repeat the error.
        ("let x = return \"a\"", None, &[Code::Mismatch]),
        ("let x = id(return \"a\")", None, &[Code::Mismatch]),
        ("let x = [return \"a\"]", None, &[Code::Mismatch]),
        // A call with a mismatched argument keeps its type, so its block is `never`.
        (
            "let x = { panic(5) }",
            Some("{ panic(5) }"),
            &[Code::NoValue, Code::Mismatch],
        ),
        // Unchanged: a `break` or `continue` outside a loop is the one report of its block.
        ("let x = { break }", None, &[Code::JumpOutsideLoop]),
        ("let x = { continue }", None, &[Code::JumpOutsideLoop]),
        ("let x = \"a{break}b\"", None, &[Code::JumpOutsideLoop]),
        // The `return` makes the block `never`, not the failed jump, so E0043 reports it.
        (
            "let x = { if true { break }; return \"a\" }",
            Some("{ if true { break }; return \"a\" }"),
            &[Code::NoValue, Code::JumpOutsideLoop, Code::Mismatch],
        ),
        // An invalid jump earlier in the statement must not hide the E0043 of a later `never`
        // value that failed: `value` takes the flag of the statement for its own check.
        (
            "let x = [{ break }, { return \"a\" }]",
            Some("{ return \"a\" }"),
            &[Code::JumpOutsideLoop, Code::NoValue, Code::Mismatch],
        ),
    ];
    for &(stmt, under, expected) in rows {
        codes_under(stmt, &wrap(stmt), under, expected);
    }
}

/// An annotated `let` binds its name with the declared type when its value fails, as a `const`
/// does. So each use of the name is still checked. An annotation that does not resolve leaves
/// the name without a type. So does a `let` with no annotation, when the failed value has no
/// known type.
#[test]
#[expect(clippy::too_many_lines, reason = "a table of programs, one row each")]
fn failed_value_of_an_annotated_let_should_keep_the_declared_type() {
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "repro",
            "enum Only {\n    One(i64)\n}\n\nfn main() {\n    let w: Only = Only.One(\"x\")\n    let One(n) = w\n    print(n)\n}",
            &[(Code::Mismatch, (6, 28)), (Code::RefutablePattern, (7, 9))],
        ),
        (
            "use_i64",
            "enum Only {\n    One(i64)\n}\n\nfn main() {\n    let w: Only = Only.One(\"x\")\n    let q: i64 = w\n    print(q)\n}",
            &[(Code::Mismatch, (6, 28)), (Code::Mismatch, (7, 18))],
        ),
        (
            "direct_mismatch",
            "fn main() {\n    let w: i64 = \"x\"\n    let q: string = w\n    print(q)\n}",
            &[(Code::Mismatch, (2, 18)), (Code::Mismatch, (3, 21))],
        ),
        (
            "unknown_name",
            "fn main() {\n    let w: i64 = nope\n    let q: string = w\n    print(q)\n}",
            &[(Code::BindingNotFound, (2, 18)), (Code::Mismatch, (3, 21))],
        ),
        (
            "mut_unknown",
            "fn main() {\n    let mut w: i64 = nope\n    w = \"s\"\n    print(w)\n}",
            &[(Code::BindingNotFound, (2, 22)), (Code::Mismatch, (3, 9))],
        ),
        (
            "mut_assign",
            "fn main() {\n    let mut w: i64 = \"x\"\n    w = \"y\"\n    print(w)\n}",
            &[(Code::Mismatch, (2, 22)), (Code::Mismatch, (3, 9))],
        ),
        (
            "optional",
            "fn main() {\n    let w: i64? = nope\n    let q: i64 = w\n    print(q)\n}",
            &[(Code::BindingNotFound, (2, 19)), (Code::Mismatch, (3, 18))],
        ),
        (
            "if_let",
            "fn main() {\n    let w: i64? = nope\n    if let Some(v) = w {\n        let s: string = v\n        print(s)\n    }\n}",
            &[(Code::BindingNotFound, (2, 19)), (Code::Mismatch, (4, 25))],
        ),
        (
            "method",
            "class Node {\n    v: i64\n}\n\nfn main() {\n    let n: Node = Node(v: \"x\")\n    print(n.w)\n}",
            &[(Code::Mismatch, (6, 27)), (Code::NoMember, (7, 13))],
        ),
        (
            "never",
            "fn f() -> i64 {\n    let x: i64 = return 1\n    let s: string = x\n    0\n}\n\nfn main() {\n    print(f())\n}",
            &[(Code::NoValue, (2, 18)), (Code::Mismatch, (3, 21))],
        ),
        // The declared `i64` decides the join without the failed branch (Q33), so the `"s"` gets a
        // mismatch against it.
        (
            "branch_other",
            "fn main() {\n    let w: i64 = if true { nope } else { \"s\" }\n    let q: string = w\n    print(q)\n}",
            &[
                (Code::BindingNotFound, (2, 28)),
                (Code::Mismatch, (2, 42)),
                (Code::Mismatch, (3, 21)),
            ],
        ),
        (
            "if_branch",
            "fn main() {\n    let w: i64 = if true { nope } else { 2 }\n    let q: string = w\n    print(q)\n}",
            &[(Code::BindingNotFound, (2, 28)), (Code::Mismatch, (3, 21))],
        ),
        (
            "unannotated",
            "fn main() {\n    let w = nope\n    let q: string = w\n    print(q)\n}",
            &[(Code::BindingNotFound, (2, 13))],
        ),
        (
            "const",
            "const X: i64 = \"x\"\n\nfn main() {\n    let q: string = X\n    print(q)\n}",
            &[(Code::Mismatch, (1, 16)), (Code::Mismatch, (4, 21))],
        ),
        (
            "unresolved_annotation",
            "fn main() {\n    let w: Nope = 1\n    let q: string = w\n    print(q)\n}",
            &[(Code::UnknownType, (2, 12))],
        ),
        (
            "underscore",
            "fn main() {\n    let _: i64 = \"x\"\n}",
            &[(Code::Mismatch, (2, 18))],
        ),
        (
            "in_method",
            "class C {\n    fn m(self) {\n        let w: i64 = \"x\"\n        let q: string = w\n        print(q)\n    }\n}\n\nfn main() {\n    C().m()\n}",
            &[(Code::Mismatch, (3, 22)), (Code::Mismatch, (4, 25))],
        ),
        (
            "nested_block",
            "fn main() {\n    if true {\n        let w: i64 = \"x\"\n        let q: string = w\n        print(q)\n    }\n}",
            &[(Code::Mismatch, (3, 22)), (Code::Mismatch, (4, 25))],
        ),
        (
            "match_arm",
            "fn main() {\n    let k = 1\n    match k {\n        0 => {\n            let w: i64 = \"x\"\n            let q: string = w\n            print(q)\n        }\n        _ => {}\n    }\n}",
            &[(Code::Mismatch, (5, 26)), (Code::Mismatch, (6, 29))],
        ),
        (
            "generic_array",
            "fn main() {\n    let xs: [i64] = nope\n    let s: string = xs\n    print(s)\n}",
            &[(Code::BindingNotFound, (2, 21)), (Code::Mismatch, (3, 21))],
        ),
        (
            "class_method_call",
            "class Node {\n    v: i64\n    fn get(self) -> i64 { self.v }\n}\n\nfn main() {\n    let n: Node = Node(v: \"x\")\n    let s: string = n.get()\n    print(s)\n}",
            &[(Code::Mismatch, (7, 27)), (Code::Mismatch, (8, 21))],
        ),
        (
            "any_type",
            "interface Named {\n    fn name(self) -> string\n}\nclass Rock {}\n\nfn main() {\n    let n: any Named = Rock()\n    let i: i64 = n.name()\n    print(i)\n}",
            &[(Code::NotConform, (7, 24)), (Code::Mismatch, (8, 18))],
        ),
        (
            "type_param",
            "fn g<T>(v: T) {\n    let w: T = nope\n    let s: string = w\n    print(s)\n}\n\nfn main() {\n    g(1)\n}",
            &[(Code::BindingNotFound, (2, 16)), (Code::Mismatch, (3, 21))],
        ),
        (
            "shadow",
            "fn main() {\n    let w = \"s\"\n    let w: i64 = nope\n    let q: string = w\n    print(q)\n}",
            &[(Code::BindingNotFound, (3, 18)), (Code::Mismatch, (4, 21))],
        ),
        (
            "never_branch",
            "fn f(c: bool) -> i64 {\n    let x: i64 = if c { return 1 } else { nope }\n    let s: string = x\n    0\n}\n\nfn main() {\n    print(f(true))\n}",
            &[(Code::BindingNotFound, (2, 43)), (Code::Mismatch, (3, 21))],
        ),
        (
            "never_after",
            "fn f() -> i64 {\n    let x: i64 = return 1\n    print(x)\n    0\n}\n\nfn main() {\n    print(f())\n}",
            &[(Code::NoValue, (2, 18))],
        ),
        (
            "correct_use",
            "fn main() {\n    let w: i64 = \"x\"\n    let w2 = w + 1\n    print(w2)\n}",
            &[(Code::Mismatch, (2, 18))],
        ),
        (
            "let_else",
            "fn main() {\n    let Some(v) = nope else { return }\n    let s: string = v\n    print(s)\n}",
            &[(Code::BindingNotFound, (2, 19))],
        ),
        (
            "wrong_annotation",
            "fn main() {\n    let w: string = 5\n    print(w + 1)\n}",
            &[(Code::Mismatch, (2, 21)), (Code::Mismatch, (3, 15))],
        ),
        (
            "array_literal",
            "fn main() {\n    let x: [i64] = [true]\n    print(x + true)\n}",
            &[(Code::Mismatch, (2, 21)), (Code::Mismatch, (3, 11))],
        ),
    ];
    for &(row, src, expected) in rows {
        codes_row(row, src, expected);
    }
}

/// A block that ranking checks ahead of its turn keeps the invalid jump it made. The jump has its
/// own report (E0038), and a block that a failed jump ends gives no E0043. The function `g` has
/// `stmt` and then `0`.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row for each kind of work that ranking keeps"
)]
fn an_invalid_jump_in_a_ranked_block_should_give_e0038_and_no_e0043() {
    const J: Code = Code::JumpOutsideLoop;
    const M: Code = Code::Mismatch;
    const U: Code = Code::UnreachableCode;
    const V: Code = Code::NoValue;
    let wrap = |stmt: &str| {
        format!(
            "fn n(a: i64) -> i64 {{ a }}\nfn id<T>(a: T) -> T {{ a }}\nfn g(c: bool) -> i64 {{\n    {stmt}\n    0\n}}\nfn main() {{}}"
        )
    };
    // Each row: the statement, the text that E0043 underlines, and the codes by position.
    let rows: &[(&str, Option<&str>, &[Code])] = &[
        // An array element and an operand are ranked.
        ("let xs = [1, { break; 1 }]", None, &[J]),
        ("let xs = [1, { continue; 1 }]", None, &[J]),
        ("let xs = [{ break; 1 }, { break; 2 }]", None, &[J, J]),
        ("let xs = [{ break; 1 }, 1]", None, &[J]),
        ("let xs = [1, ({ break; 1 })]", None, &[J]),
        ("let x = 1 + { break; 1 }", None, &[J]),
        ("let xs = [1, { 1 + { break; 2 } }]", None, &[J]),
        (
            "let xs = [1, { let t = 0; if c { break; 1 } else { break; 2 } }]",
            None,
            &[J, J],
        ),
        (
            "let xs = [1, if c { break; 1 } else { break; 2 }]",
            None,
            &[J, J],
        ),
        (
            "let xs = [1, match c { true => { break; 1 }\n        _ => { break; 2 } }]",
            None,
            &[J, J],
        ),
        (
            "let xs = [1, match c { true if { break; true } => { break; 1 }\n        _ => { break; 2 } }]",
            None,
            &[J, J, J],
        ),
        ("let s = \"a{ [1, { break; 1 }] }b\"", None, &[J]),
        ("return [1, { break; 1 }][0]", None, &[J]),
        ("let xs = [1, { break outer; 1 }]", None, &[J]),
        ("let xs = [1, { continue outer; 1 }]", None, &[J]),
        // The kinds of work that ranking keeps besides a block: a guard, an `if let` value and a
        // `match` value. Each gives what its twin that ranking does not reach gives. An element is
        // a member of the array's join, as an argument of a generic call is (ADR 0052): a failed
        // jump in a guard poisons the `match`, so no E0043 reports it, as in `pick(1, match ...)`.
        // The `return` of each branch makes the `if let` and the `match` with the failed
        // scrutinee `never`, not the failed jump, so E0043 reports them.
        (
            "let x = [1, match c {\n        true if { break; true } => { return \"a\"; 1 }\n        _ => { return \"b\"; 2 }\n    }]",
            None,
            &[J, M, U, M, U],
        ),
        (
            "let o: i64? = None\n    let x = [1, if let Some(v) = { break; o } { return \"a\"; 1 } else { return \"b\"; 2 }]",
            Some("if let Some(v) = { break; o } { return \"a\"; 1 } else { return \"b\"; 2 }"),
            &[V, J, M, U, M, U],
        ),
        (
            "let x = [1, match { break; c } {\n        true => { return \"a\"; 1 }\n        _ => { return \"b\"; 2 }\n    }]",
            Some(
                "match { break; c } {\n        true => { return \"a\"; 1 }\n        _ => { return \"b\"; 2 }\n    }",
            ),
            &[V, J, M, U, M, U],
        ),
        // The check adds a kept flag to the flag of its window, and never replaces it. Rows: a
        // branch that jumps wrongly, then one that does not, and the other way.
        (
            "let x = [1, if c { break; 1 } else { return \"a\"; 1 }]",
            None,
            &[J, M, U],
        ),
        (
            "let x = [1, if c { return \"a\"; 1 } else { break; 1 }]",
            None,
            &[M, U, J],
        ),
        // A `never` value that failed for another reason keeps its E0043.
        (
            "let xs = [1, { break; 1 }, { return \"a\" }]",
            Some("{ return \"a\" }"),
            &[J, V, M],
        ),
        (
            "let xs = [{ return \"a\"; 1 }, { break; 1 }]",
            Some("{ return \"a\"; 1 }"),
            &[V, M, U, J],
        ),
        // Unchanged: values that ranking does not check ahead. A call of a generic function is no
        // exception: its argument has the one report too.
        ("let x = n({ break; 1 })", None, &[J]),
        ("let x = id({ break; 1 })", None, &[J]),
        ("let x = if c { break; 1 } else { 2 }", None, &[J]),
        (
            "let x = match c { true => { break; 1 }\n        _ => 2 }",
            None,
            &[J],
        ),
        (
            "let o: i64? = None\n    let x = if let Some(v) = o { break; 1 } else { 2 }",
            None,
            &[J],
        ),
        ("let s = \"a{ { break; 1 } }b\"", None, &[J]),
        // Unchanged: a jump in a loop is valid, and its block is a `never` value.
        (
            "outer: loop { let xs = [1, { break outer; 1 }] }",
            Some("{ break outer; 1 }"),
            &[V, U],
        ),
    ];
    for &(stmt, under, expected) in rows {
        codes_under(stmt, &wrap(stmt), under, expected);
    }
}

/// A block, an `if` or a `match` that a `break` or `continue` outside a loop ends has that report
/// and no other. A call or a literal that holds it gives no E0043, E0138 or E0061 beside it.
#[test]
fn a_block_that_an_invalid_jump_ends_should_give_e0038_alone() {
    const J: Code = Code::JumpOutsideLoop;
    with_prelude();
    let rows: &[(&str, &[(Code, &str)])] = &[
        ("let x = id({ break; 1 })", &[(J, "break")]),
        ("let x = Some({ continue; 1 })", &[(J, "continue")]),
        ("print({ break; 1 })", &[(J, "break")]),
        ("eprint({ break; 1 })", &[(J, "break")]),
        ("pick({ break; 1 }, 2)", &[(J, "break")]),
        ("pick(2, { break; 1 })", &[(J, "break")]),
        ("let x = Bx().wrap({ break; 1 })", &[(J, "break")]),
        ("let x = R.A({ break; 1 })", &[(J, "break")]),
        ("let x = id({ break })", &[(J, "break")]),
        (r#"let x = id("a{ { break } }b")"#, &[(J, "break")]),
        (
            "let x = id(if c { break } else { break })",
            &[(J, "break"), (J, "break")],
        ),
        (
            "let x = id(if c { break } else { return 1 })",
            &[(J, "break")],
        ),
        (
            "let x = id(match c { true => { break }; false => return 1 })",
            &[(J, "break")],
        ),
        ("let x = id({ loop { break }; break })", &[(J, "; «break»")]),
        ("let x = { break; 1 }", &[(J, "break")]),
        ("let x = [{ break; 1 }, 2]", &[(J, "break")]),
        ("let x = id([{ break; 1 }])", &[(J, "break")]),
        ("foo([{ break; 1 }])", &[(J, "break")]),
        ("dbg({ break; 1 })", &[(J, "break")]),
        ("let x = Cell(v: { break; 1 })", &[(J, "break")]),
        ("if id({ break; true }) {}", &[(J, "break")]),
        ("match id({ break; 1 }) { _ => {} }", &[(J, "break")]),
        (r#"let x = id({ break; "a" }).len()"#, &[(J, "break")]),
        ("let x = Bx().wrap({ break; 1 }).wrap(1)", &[(J, "break")]),
        ("let x = Ok({ break; 1 })", &[(J, "break")]),
        (
            "let _l = id({ break; 1 }) else { return 1 }",
            &[(J, "break")],
        ),
        (r#"print("x { id({ break; 1 }) }")"#, &[(J, "break")]),
        ("let x = id({ break outer; 1 })", &[(J, "break outer")]),
        ("let x = id({ continue })", &[(J, "continue")]),
        (
            "let x = id(match c { true => break; false => return 1 })",
            &[(J, "break")],
        ),
        (
            "let x = { match c { true => break; false => return 1 } }",
            &[(J, "break")],
        ),
    ];
    for &(stmt, expected) in rows {
        codes_texts(&row_program(stmt), stmt, expected);
    }
}

/// A `never` that a valid `return` gives keeps its report, also when a `break` outside a loop is
/// in the same value. The `return`, not the `break`, makes the value `never`.
#[test]
fn a_never_from_a_valid_jump_beside_an_invalid_one_should_keep_its_report() {
    const J: Code = Code::JumpOutsideLoop;
    const V: Code = Code::NoValue;
    const T: Code = Code::TypeArgument;
    const P: Code = Code::PrintNever;
    const U: Code = Code::UnreachableCode;
    with_prelude();
    let rows: &[(&str, &[(Code, &str)])] = &[
        (
            "let x = { if c { break }; return 1 }",
            &[(V, "{ if c { break }; return 1 }"), (J, "break")],
        ),
        (
            "let x = { let y = { break }; return 1 }",
            &[(V, "{ let y = { break }; return 1 }"), (J, "break")],
        ),
        (
            r#"let x = "{return 1}{ { break } }""#,
            &[(V, "return 1"), (J, "break")],
        ),
        (
            "let x = { let z = { if c { break }; return 1 }; 5 }",
            &[(V, "{ if c { break }; return 1 }"), (J, "break")],
        ),
        (
            "let x = id({ if c { break }; return 1 })",
            &[(T, "{ if c { break }; return 1 }"), (J, "break")],
        ),
        (
            "print({ if c { break }; return 1 })",
            &[(P, "{ if c { break }; return 1 }"), (J, "break")],
        ),
        (
            "let x = id({ return { break; 1 } })",
            &[(T, "{ return { break; 1 } }"), (J, "break")],
        ),
        (
            "foo([{ if c { break }; return 1 }])",
            &[(V, "{ if c { break }; return 1 }"), (J, "break")],
        ),
        (
            "let x = { return 1; break }",
            &[(V, "{ return 1; break }"), (J, "break"), (U, "break")],
        ),
        (
            "let x = id({ return 1; break })",
            &[(T, "{ return 1; break }"), (J, "break"), (U, "break")],
        ),
        // A jump in a loop is valid: the block is `never` by it.
        (
            "loop { let x = id({ break; 1 }) }",
            &[(T, "{ break; 1 }"), (U, "; «1»")],
        ),
        (
            "outer: loop { let x = id({ break outer; 1 }) }",
            &[(T, "{ break outer; 1 }"), (U, "; «1»")],
        ),
        // A failed value does not change this: the `break` is still `never`, as a `return` is.
        (
            "loop { let x = id({ break nope; 1 }) }",
            &[
                (T, "{ break nope; 1 }"),
                (Code::BindingNotFound, "nope"),
                (U, "; «1»"),
            ],
        ),
    ];
    for &(stmt, expected) in rows {
        codes_texts(&row_program(stmt), stmt, expected);
    }
}

/// A failed `break` or `continue` statement ends the flow as a valid jump does: the code after it
/// gets no E0031 and no "unreachable code". The function `g` has `stmt` and then `print(1)`.
#[test]
fn a_failed_jump_statement_should_end_the_flow_as_a_jump_does() {
    const J: Code = Code::JumpOutsideLoop;
    let rows: &[(&str, &[(Code, &str)])] = &[
        (
            "if c { break } else { break }",
            &[(J, "break"), (J, "break")],
        ),
        ("if c { return 1 } else { break }", &[(J, "break")]),
        ("if c { break } else { return 1 }", &[(J, "break")]),
        (
            "match c { true => break; false => return 1 }",
            &[(J, "break")],
        ),
        (
            "match c { true => { break }; false => { break } }",
            &[(J, "break"), (J, "break")],
        ),
        (r#""a{ { break } }b""#, &[(J, "break")]),
        (
            "let x = { break; 1 }",
            &[(J, "break"), (Code::BodyHasNoValue, "1)\n«}»")],
        ),
        (
            "id({ break; 1 })",
            &[(J, "break"), (Code::BodyHasNoValue, "1)\n«}»")],
        ),
    ];
    for &(stmt, expected) in rows {
        let src = format!(
            "fn id<T>(x: T) -> T {{ x }}\nfn g(c: bool) -> i64 {{\n    {stmt}\n    print(1)\n}}\nfn main() {{}}"
        );
        codes_texts(&src, stmt, expected);
    }
}

/// The program of the issue: a generic call fails inside a block that never finishes.
#[test]
fn a_failed_generic_call_in_a_never_block_should_give_e0043_and_e0050() {
    let src = "class Two<A, B> {\n    a: A\n    b: B\n}\n\nfn mk2<X>() -> Two<X, bool> { panic(\"no\") }\n\nfn main() {\n    let y: i64 = {\n        return\n        mk2()\n    }\n    print(y)\n}\n";
    codes_under(
        "mk2",
        src,
        Some("{\n        return\n        mk2()\n    }"),
        &[Code::NoValue, Code::UnreachableCode, Code::CannotInfer],
    );
}

#[test]
fn break_in_header() {
    // Each row: source, the keyword's position and text, the loop keyword's position and text.
    for (src, jump, lp) in [
        (
            "fn main() {\n    while { break } { }\n}",
            (2, 13, "break"),
            (2, 5, "while"),
        ),
        (
            "fn main() {\n    while { continue\n true } { }\n}",
            (2, 13, "continue"),
            (2, 5, "while"),
        ),
        (
            "fn main() {\n    while let x = { break } { }\n}",
            (2, 21, "break"),
            (2, 5, "while"),
        ),
        (
            "fn main() {\n    while let x = { continue } { }\n}",
            (2, 21, "continue"),
            (2, 5, "while"),
        ),
        (
            "fn main() {\n    for x in { break\n [1] } { }\n}",
            (2, 16, "break"),
            (2, 5, "for"),
        ),
        (
            "fn main() {\n    for x in { continue\n [1] } { }\n}",
            (2, 16, "continue"),
            (2, 5, "for"),
        ),
        // The inner loop is the one whose header holds the jump.
        (
            "fn main() {\n    loop {\n        for x in { continue\n [1] } { }\n    }\n}",
            (3, 20, "continue"),
            (3, 9, "for"),
        ),
    ] {
        let d = diagnostic(src, Code::JumpInLoopHeader, jump, &[(lp.0, lp.1)]);
        let span = d.secondary()[0].0;
        assert_eq!(&src[span.range()], lp.2, "{src}");
    }
}

#[test]
fn break_in_loop_inside_header() {
    clean("fn main() {\n    while { loop { break }\n true } { break }\n}");
}

#[test]
fn statement_after_break() {
    codes(
        "fn main() {\n    loop {\n        break\n        print(1)\n    }\n}",
        &[(Code::UnreachableCode, (4, 9))],
    );
}

#[test]
fn while_true_without_break_is_never() {
    codes(
        "fn f() -> i64 {\n    while true {}\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5))],
    );
}

#[test]
fn parenthesized_true_is_endless() {
    codes(
        "fn f() -> i64 {\n    while (true) {}\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5))],
    );
}

#[test]
fn code_after_endless_loop_is_unreachable() {
    codes(
        "fn main() {\n    while true {}\n    print(1)\n}",
        &[(Code::WhileTrue, (2, 5)), (Code::UnreachableCode, (3, 5))],
    );
}

#[test]
fn return_from_endless_loop() {
    for (src, line) in [
        (
            "fn first_zero(xs: [i64]) -> i64 {\n    let mut i = 0\n    while true {\n        if xs[i] == 0 {\n            return i\n        }\n        i += 1\n    }\n}\nfn main() {}",
            3,
        ),
        (
            "fn f() -> i64 {\n    while true { panic(\"x\") }\n}\nfn main() {}",
            2,
        ),
    ] {
        codes(src, &[(Code::WhileTrue, (line, 5))]);
    }
}

#[test]
fn todo_in_endless_loop() {
    codes(
        "fn f() -> i64 {\n    while true { todo }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5)), (Code::TodoLeft, (2, 18))],
    );
}

#[test]
fn continue_in_endless_loop() {
    codes(
        "fn f() -> i64 {\n    while true { continue }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5))],
    );
}

#[test]
fn inner_break_leaves_only_the_inner_loop() {
    codes(
        "fn f(c: bool, xs: [i64], o: i64?) -> i64 {\n    while true {\n        while c { break }\n        while let y = o { break }\n        for x in xs { break }\n    }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5))],
    );
}

/// Pin: a `break` that targets the loop leaves it finishing.
#[test]
fn break_makes_endless_loop_unit() {
    codes(
        "fn f(c: bool) -> i64 {\n    while true {\n        if c { break }\n    }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5)), (Code::BodyHasNoValue, (5, 1))],
    );
}

/// Pin: a `break` inside a value counts too.
#[test]
fn break_in_a_value_makes_endless_loop_unit() {
    codes(
        "fn f(c: bool) -> i64 {\n    while true {\n        let x = if c { break } else { 1 }\n    }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5)), (Code::BodyHasNoValue, (5, 1))],
    );
}

/// Pin: a `break` counts even where it can never run.
#[test]
fn unreachable_break_still_counts() {
    codes(
        "fn f() -> i64 {\n    while true {\n        return 1\n        break\n    }\n}\nfn main() {}",
        &[
            (Code::WhileTrue, (2, 5)),
            (Code::UnreachableCode, (4, 9)),
            (Code::BodyHasNoValue, (6, 1)),
        ],
    );
}

/// Pin: only the literal `true` is endless.
#[test]
fn only_the_literal_is_endless() {
    for src in [
        "fn f() -> i64 {\n    while 1 == 1 { return 1 }\n}\nfn main() {}",
        "const T = true\nfn f() -> i64 {\n    while T { return 1 }\n}\nfn main() {}",
    ] {
        let line = src.lines().count() - 1;
        codes(src, &[(Code::BodyHasNoValue, (line, 1))]);
    }
}

#[test]
fn failed_endless_body_reports_no_missing_value() {
    codes(
        "fn f() -> i64 {\n    while true { missing }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5)), (Code::BindingNotFound, (2, 18))],
    );
}

/// Pin: a failed body with a `break` stays `unit`.
#[test]
fn failed_body_with_break_stays_unit() {
    codes(
        "fn f() -> i64 {\n    while true {\n        missing\n        break\n    }\n}\nfn main() {}",
        &[
            (Code::WhileTrue, (2, 5)),
            (Code::BindingNotFound, (3, 9)),
            (Code::BodyHasNoValue, (6, 1)),
        ],
    );
}

#[test]
fn break_in_inner_header_does_not_count() {
    codes(
        "fn f() -> i64 {\n    while true {\n        while { break\n true } {}\n    }\n}\nfn main() {}",
        &[(Code::WhileTrue, (2, 5)), (Code::JumpInLoopHeader, (3, 17))],
    );
}

#[test]
fn loop_without_break_is_never() {
    clean("fn f() -> i64 {\n    loop {}\n}\nfn main() {}");
}

#[test]
fn loop_with_bare_break_is_unit() {
    let src = "fn f(c: bool) {\n    loop {\n        if c { break }\n    }\n}\nfn main() {}";
    assert_eq!(loop_type(src), Type::UNIT);
}

/// The type of the `loop` that is the value of `f`'s body in `src`, which checks clean.
fn loop_type(src: &str) -> Type {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("no errors");
    let f = program
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("the source should define `f`");
    let lp = f
        .body
        .value
        .as_ref()
        .expect("the `loop` should be the body's value");
    assert!(matches!(lp.kind, tir::ExprKind::Loop { .. }), "{program}");
    lp.ty
}

#[test]
fn loop_value_is_its_breaks_type() {
    clean("fn f(c: bool) -> i64 {\n    loop {\n        if c { break 1 }\n    }\n}\nfn main() {}");
}

#[test]
fn expected_type_checks_every_break() {
    clean(
        "fn f(c: bool) -> i64? {\n    loop {\n        if c { break None }\n        break 5\n    }\n}\nfn main() {}",
    );
}

/// A `T?` expected after a `T` value widens the loop, as an `if`'s branches join.
#[test]
fn optional_value_after_payload_widens_the_loop() {
    let src = "fn f(c: bool) -> i64? {\n    loop {\n        if c { break 5 }\n        break None\n    }\n}\nfn main() {}";
    assert_eq!(loop_type(src), Type::optional(Type::I64));
}

/// A loop whose join gives an optional wraps its `T` values but not a `never` one, which has no
/// value to wrap.
#[test]
fn widening_leaves_a_never_value_unwrapped() {
    let src = "fn f(c: bool) -> i64? {\n    loop {\n        if c { break panic(\"x\") }\n        if c { break 5 }\n        break None\n    }\n}\nfn main() {}";
    let printed = lowered(src);
    assert!(printed.contains("(wrap 5)"), "{printed}");
    assert!(!printed.contains("(wrap (panic"), "{printed}");
}

/// The walk that puts back the values of a loop's join enters a nested loop only when a `break`
/// in one targets the outer loop: `break loop { ... }` at every level stays linear.
#[test]
fn widening_walk_enters_only_crossed_loops() {
    let entered = |label: &str, inner: &str| {
        let src = format!(
            "fn f(c: bool) -> i64? {{\n    {label}loop {{\n        if c {{ break 1 }}\n        break loop {{\n            {inner}\n            break None\n        }}\n    }}\n}}\nfn main() {{}}"
        );
        WRAP_LOOPS.set(0);
        lowered(&src);
        WRAP_LOOPS.get()
    };
    assert_eq!(entered("", "if c { break 2 }"), 0);
    assert_eq!(entered("outer: ", "if c { break outer None }"), 1);
}

/// The walk that gives each bare `break` a `unit` enters a nested loop only when a `break` in one
/// targets the outer loop: a `unit` loop in each `unit` loop stays linear. Depth 2 shows the
/// nesting; 20 is ten times that.
#[test]
fn bare_break_walk_should_stay_linear_in_nested_loops() {
    let steps = |depth: usize| {
        let mut e = "g()".to_string();
        for _ in 0..depth {
            e = format!("loop {{ if c {{ break g() }}; {e}; break }}");
        }
        VALUE_STEPS.set(0);
        lowered(&format!(
            "fn g() {{}}\nfn f(c: bool) {{ {e} }}\nfn main() {{}}"
        ));
        VALUE_STEPS.get()
    };
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// The walk that puts back a loop's `break` values enters a nested loop only when a `break` in
/// one targets the outer loop: a loop in an array in each loop stays linear. So does the same
/// nest where each inner loop also breaks to the outermost loop, whose walk enters each once.
#[test]
fn value_walk_should_stay_linear_in_nested_loops() {
    let steps = |depth: usize, crossing: bool| {
        let mut e = "1".to_string();
        for level in (0..depth).rev() {
            let label = if crossing && level == 0 {
                "outer: "
            } else {
                ""
            };
            let cross = if crossing && level > 0 {
                "if c { break outer 2 }; "
            } else {
                ""
            };
            e = format!("{label}loop {{ let _x = [{e}]; {cross}break 1 }}");
        }
        VALUE_STEPS.set(0);
        lowered(&format!("fn f(c: bool) -> i64 {{ {e} }}\nfn main() {{}}"));
        VALUE_STEPS.get()
    };
    for crossing in [false, true] {
        assert_near_linear(
            steps(16, crossing),
            steps(40, crossing),
            steps(64, crossing),
        );
    }
}

/// An inner `break` inside an outer `break` value must restore for every nesting shape.
/// It also must not panic when an outer value fails or shares a slot.
#[test]
#[expect(clippy::too_many_lines, reason = "a table of programs, one row each")]
fn break_inside_outer_break_value_should_check_each_nested_shape() {
    let unchanged_rows = [
        (
            "bare inner break alongside valued break, unchanged",
            "fn u() {}\nfn f(c: bool, d: bool) -> i64 {\n    outer: loop {\n        loop {\n            if c { break u() }\n            break outer (if d { break } else { 5 })\n        }\n        break 9\n    }\n}\nfn main() {}",
        ),
        (
            "never outer break value, unchanged",
            "fn f(c: bool) -> i64 {\n    outer: loop {\n        let r = loop {\n            if c { break outer (break 2) }\n            break outer 8\n        }\n        break r\n    }\n}\nfn main() {}",
        ),
        (
            "shared inline and direct outer stash, unchanged",
            "fn f(p: bool, q: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            let rc = c: loop {\n                break a (if p { break b (if q { break c 1 } else { break c 2 }) } else if q { break c 3 } else { 4 })\n            }\n            break rc + 10\n        }\n        break rb + 100\n    }\n}\nfn main() {}",
        ),
        (
            "never outer inside inner break value, unchanged",
            "fn f(p: bool) -> i64 {\n    outer: loop {\n        let r = inner: loop {\n            break inner (if p { break outer (break inner 1) } else { 2 })\n        }\n        break r\n    }\n}\nfn main() {}",
        ),
    ];
    let valid_rows = [
        (
            "basic",
            "fn f(c: bool) -> i64 {\n    outer: loop {\n        let a = loop { break outer (if c { break 2 } else { 5 }) }\n        break a\n    }\n}\nfn main() {}",
        ),
        (
            "optional widening",
            "fn f(c: bool, d: bool) -> i64? {\n    outer: loop {\n        let a: i64? = loop { break outer (if c { break 2 } else if d { break None } else { 5 }) }\n        break a\n    }\n}\nfn main() {}",
        ),
        (
            "3-level cross-stash",
            "fn f(p: bool, q: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            let rc = c: loop {\n                break a (if p { break b (if q { break c 1 } else { 2 }) } else { 3 })\n            }\n            break rc\n        }\n        break rb\n    }\n}\nfn main() {}",
        ),
        (
            "mid-loop break from deeper loop",
            "fn f(c: bool, d: bool) -> i64 {\n    outer: loop {\n        let rm = mid: loop {\n            let rd = loop {\n                if d { break 3 }\n                break outer (if c { break mid 1 } else { 2 })\n            }\n            break rd\n        }\n        break rm\n    }\n}\nfn main() {}",
        ),
        (
            "nested loop inside outer break value",
            "fn f(cond: bool) -> i64 {\n    outer: loop {\n        let rc = c: loop {\n            break outer (d: loop { break d (if cond { break c 1 } else { 2 }) })\n        }\n        break rc\n    }\n}\nfn main() {}",
        ),
        (
            "inner outer inner alternation",
            "fn f(c1: bool, c2: bool) -> i64 {\n    outer: loop {\n        let r = inner: loop {\n            break inner (if c1 { break outer (if c2 { break inner 2 } else { 40 }) } else { 7 })\n        }\n        break r\n    }\n}\nfn main() {}",
        ),
        (
            "two inner breaks in one outer break value",
            "fn f(c: bool, d: bool) -> i64 {\n    outer: loop {\n        let a = loop { break outer (if c { break 2 } else if d { break 3 } else { 5 }) }\n        break a\n    }\n}\nfn main() {}",
        ),
        (
            "never nested",
            "fn f(p: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            let rc = c: loop {\n                break a (if p { break b (break c 1) } else { 3 })\n            }\n            break rc + 10\n        }\n        break rb + 100\n    }\n}\nfn main() {}",
        ),
        (
            "never if branches",
            "fn f(p: bool, q: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            let rc = c: loop {\n                break a (if p { break b (if q { break c 1 } else { break c 4 }) } else { 3 })\n            }\n            break rc + 10\n        }\n        break rb + 100\n    }\n}\nfn main() {}",
        ),
        (
            "chained never",
            "fn f(p: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            let rc = c: loop {\n                let rd = d: loop {\n                    break a (if p { break b (break c (break d 1)) } else { 3 })\n                }\n                break rd + 1\n            }\n            break rc + 10\n        }\n        break rb + 100\n    }\n}\nfn main() {}",
        ),
        (
            "never stashed break through middle loop, gp",
            "fn f(c: bool, d: bool) -> i64 {\n    g: loop {\n        let rt = t: loop {\n            let rp = p: loop {\n                break g (if d { break p (if c { break g (break t 1) } else { 5 }) } else { 7 })\n            }\n            break rp + 10\n        }\n        break rt + 100\n    }\n}\nfn main() {}",
        ),
        (
            "never parent of never stashed break through middle loop, gp4",
            "fn f(c: bool, d: bool) -> i64 {\n    g: loop {\n        let rt = t: loop {\n            let rp = p: loop {\n                if c { break p 5 }\n                break g (if d { break p (break g (break t 1)) } else { 7 })\n            }\n            break rp + 10\n        }\n        break rt + 100\n    }\n}\nfn main() {}",
        ),
        (
            "never stashed break through middle loop with string values, gp5",
            "fn f(tag: string, c: bool, d: bool) -> string {\n    g: loop {\n        let rt = t: loop {\n            let rp = p: loop {\n                break g (if d { break p (if c { break g (break t (tag + \"-t\")) } else { tag + \"-p\" }) } else { tag + \"-g\" })\n            }\n            break rp + \"-rt\"\n        }\n        break rt + \"-rg\"\n    }\n}\nfn main() {}",
        ),
        (
            "open outer break with inner and outer breaks",
            "fn h(p: bool) -> i64 {\n    a: loop {\n        let rb = b: loop {\n            break a (d: loop {\n                let rc = c: loop {\n                    break d (break a (if p { break c 1 } else { break b 2 }))\n                }\n                break rc + 10\n            })\n        }\n        break rb + 100\n    }\n}\nfn main() {}",
        ),
    ];
    for (row, src) in unchanged_rows {
        let (program, ds) = checked(src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        assert!(program.is_some(), "row `{row}`: missing tir");
    }
    let mut failures = Vec::new();
    for (row, src) in valid_rows {
        match std::panic::catch_unwind(|| checked(src)) {
            Ok((program, ds)) => {
                if !ds.is_empty() {
                    failures.push(format!("row `{row}`: {ds:?}"));
                } else if program.is_none() {
                    failures.push(format!("row `{row}`: missing tir"));
                }
            }
            Err(payload) => {
                let message = (payload.downcast_ref::<String>().map(String::as_str))
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("unknown panic");
                failures.push(format!("row `{row}` panicked: {message}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    let error_src = "fn f(c: bool) -> i64 {\n    outer: loop {\n        let a = loop { break outer (if c { break 2 } else { unknown }) }\n        break a\n    }\n}\nfn main() {}";
    codes(error_src, &[(Code::BindingNotFound, (3, 61))]);
    let typed_error_src = "fn g(_x: i64) -> i64 { 0 }\nfn f(c: bool) -> i64 {\n    outer: loop {\n        let a = loop { break outer (if c { break 2 } else { g(unknown) }) }\n        break a\n    }\n}\nfn main() {}";
    codes(typed_error_src, &[(Code::BindingNotFound, (4, 63))]);
}

/// Walking stashed outer `break` values stays linear when inner `break`s sit outside `break l1`.
/// Depth 2 shows the nesting; 20 is ten times that.
#[test]
fn outer_break_value_walk_should_stay_linear_in_nested_loops() {
    let steps = |depth: usize| {
        let big = vec!["1"; depth].join(", ");
        let mut inner = "1".to_string();
        for _ in 0..depth {
            inner = format!("loop {{ if c {{ break 1 }}; let _v = {inner}; break 1 }}");
        }
        let src = format!(
            "fn f(c: bool) -> [i64] {{\n    l1: loop {{\n        if c {{ break l1 [{big}] }}\n        let _n = {inner}\n        break [1]\n    }}\n}}\nfn main() {{}}"
        );
        VALUE_STEPS.set(0);
        lowered(&src);
        VALUE_STEPS.get()
    };
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// Putting back `m` stashed `break`s in one loop stays linear in `m`.
/// Two stashed breaks show the shape; 20 is ten times that.
/// Without `visited` dedup, `m` inner `break`s in one outer value walk that value `m` times.
#[test]
fn many_stashed_breaks_in_one_loop_should_walk_linearly() {
    let steps = |count: usize| {
        let arms =
            vec!["if c { break outer (if d { break inner 1 } else { 0 }) }"; count].join("\n");
        let branches = vec!["if d { break inner 1 }"; count].join(" else ");
        let src = format!(
            "fn f(c: bool, d: bool) -> i64 {{\n    outer: loop {{\n        let r = inner: loop {{\n            {arms}\n            if c {{ break outer ({branches} else {{ 0 }}) }}\n            break 0\n        }}\n        break r\n    }}\n}}\nfn main() {{}}"
        );
        VALUE_STEPS.set(0);
        lowered(&src);
        VALUE_STEPS.get()
    };
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// Resolving a deep chain of `Inline` stashed breaks stays linear via path compression.
/// Depth 2 shows the chain; 20 is ten times that.
#[test]
fn deep_inline_stashed_chain_should_walk_linearly() {
    use std::fmt::Write;
    let steps = |depth: usize| {
        let mut open = String::new();
        let mut close = String::new();
        let mut nested_breaks_open = String::new();
        let mut nested_breaks_close = String::new();
        for i in 0..depth {
            let _ = writeln!(open, "l{i}: loop {{");
            close.push('}');
            let _ = write!(nested_breaks_open, "break l{i} (");
            nested_breaks_close.push(')');
        }
        let inner_branches = vec!["if d { break t 1 }"; depth].join("\n");
        let src = format!(
            "fn f(c: bool, d: bool) -> i64 {{\n    g: loop {{\n        let rt = t: loop {{\n            {open}\n            break g (if c {{ {nested_breaks_open}break g ({{\n{inner_branches}\nloop {{}}\n}}){nested_breaks_close} }} else {{ 0 }})\n            {close}\n        }}\n        break rt\n    }}\n}}\nfn main() {{}}"
        );
        VALUE_STEPS.set(0);
        lowered(&src);
        VALUE_STEPS.get()
    };
    crate::on_compiler_stack(|| assert_near_linear(steps(20), steps(40), steps(60)));
}

/// `??` expects a `T` or a `T?` of its right side, so the loop keeps its values' `i64`.
#[test]
fn loop_after_coalesce_is_its_values_type() {
    clean(
        "fn opt() -> i64? { None }\nfn main() {\n    let x: i64 = opt() ?? loop { break 7 }\n    print(x)\n}",
    );
}

/// A later branch expects the first's type made optional, which a loop does not take on.
#[test]
fn loop_in_a_later_branch_is_its_values_type() {
    clean(
        "fn main() {\n    let c = true\n    let q = if c { loop { break 1 } } else { loop { break 2 } }\n    print(q + 1)\n}",
    );
}

#[test]
fn string_loop_in_a_later_branch_is_not_optional() {
    clean(
        "fn main() {\n    let c = true\n    let s = if c { \"a\" } else { loop { break \"b\" } }\n    print(s.len())\n}",
    );
}

#[test]
fn loop_in_a_later_match_arm_is_its_values_type() {
    clean(
        "fn main() {\n    let c = true\n    let m = match c {\n        true => loop { break 3 }\n        false => loop { break 4 }\n    }\n    print(m + 1)\n}",
    );
}

/// The loop is `never`, so the `1` after it is unreachable.
#[test]
fn never_values_make_loop_never() {
    codes(
        "fn f() -> i64 {\n    loop { break panic(\"x\") }\n    1\n}\nfn main() {}",
        &[(Code::UnreachableCode, (3, 5))],
    );
}

/// A `never` value is no `NoValue`.
#[test]
fn break_never_value_is_allowed() {
    clean(
        "fn f(c: bool) -> i64 {\n    loop {\n        if c { break panic(\"x\") }\n        break 1\n    }\n}\nfn main() {}",
    );
}

#[test]
fn never_value_beside_bare_break_is_unit() {
    let src = "fn f(c: bool) {\n    loop {\n        if c { break }\n        break panic(\"x\")\n    }\n}\nfn main() {}";
    assert_eq!(loop_type(src), Type::UNIT);
}

#[test]
fn failed_value_reports_once() {
    codes(
        "fn f() -> i64 {\n    loop { break missing }\n}\nfn main() {}",
        &[(Code::BindingNotFound, (2, 18))],
    );
}

/// An unknown return type reports once: no `break` value is checked against it. The `break`
/// values still join: `1` and `"x"` do not, and the loop reports at its head, as an `if` of the
/// two does (ADR 0052). `1` and `2` join, so that loop reports nothing.
#[test]
fn unknown_return_type_should_check_no_break_value_against_it() {
    codes(
        "fn f(c: bool) -> Missing {\n    loop {\n        if c { break 1 }\n        break \"x\"\n    }\n}\nfn main() {}",
        &[(Code::UnknownType, (1, 18)), (Code::Mismatch, (2, 5))],
    );
    codes(
        "fn f(c: bool) -> Missing {\n    loop {\n        if c { break 1 }\n        break 2\n    }\n}\nfn main() {}",
        &[(Code::UnknownType, (1, 18))],
    );
}

/// A labeled jump names its target by the loops between them: one, the inner `for`.
#[test]
fn labeled_break_targets_outer_loop() {
    contains(
        "fn f(xs: [i64]) {\n    outer: for x in xs {\n        for y in xs { break outer }\n    }\n}\nfn main() {}",
        &["(break ^1)"],
    );
}

#[test]
fn labeled_continue_depth() {
    contains(
        "fn f(xs: [i64]) {\n    outer: for x in xs {\n        for y in xs { continue outer }\n    }\n}\nfn main() {}",
        &["(continue ^1)"],
    );
}

/// The value of a labeled `break` from an inner loop gives the outer `loop` its type.
#[test]
fn labeled_break_value_from_inner_loop() {
    let src = "fn f(xs: [i64]) {\n    let v = rows: loop {\n        for x in xs {\n            if x > 0 { break rows x }\n        }\n    }\n    let w: i64 = v\n}\nfn main() {}";
    clean(src);
    contains(src, &["(break ^1 x#"]);
}

/// `break outer` from the inner loop makes the outer loop finish, so it is `unit`, not `never`.
#[test]
fn labeled_break_counts_for_outer_never() {
    codes(
        "fn f(xs: [i64]) -> i64 {\n    outer: loop {\n        for x in xs { break outer }\n    }\n}\nfn main() {}",
        &[(Code::BodyHasNoValue, (5, 1))],
    );
}

/// `continue nope` in a header, where no loop label `nope` is open, leaves no loop header, so it
/// is the missing loop label, not E0082, and the header it poisons reports nothing more.
#[test]
fn continue_to_missing_label_in_header_is_missing_label() {
    codes(
        "fn main() {\n    while { continue nope; true } { }\n}",
        &[(Code::MissingLabel, (2, 22))],
    );
}

/// `continue name` outside every loop is the jump outside a loop, not a missing loop label.
#[test]
fn labeled_continue_outside_loop() {
    codes(
        "fn main() {\n    continue nope\n}",
        &[(Code::JumpOutsideLoop, (2, 5))],
    );
}

/// Loops side by side may share a loop label; a labeled loop that no jump names is W0008, whose
/// safe fix deletes the loop label.
#[test]
fn loop_label_should_be_reusable_beside_its_loop_and_warn_when_no_jump_names_it() {
    codes(
        "fn f(c: bool) {\n    a: while c { break a }\n    a: while c { continue a }\n}\nfn main() {}",
        &[],
    );
    let src = "fn f(c: bool) {\n    outer: while c { break }\n}\nfn main() {}";
    codes(src, &[(Code::UnusedLabel, (2, 5))]);
    fix_removes_its_code(src, &diags(src)[0]);
    // A loop's label is open in a nested loop's header too.
    codes(
        "fn f(c: bool) {\n    a: while c {\n        a: while { break a; true } { }\n    }\n}\nfn main() {}",
        &[
            (Code::LabelReused, (3, 9)),
            (Code::JumpInLoopHeader, (3, 20)),
        ],
    );
}

/// `break name` in a `for` is a misspelled loop label only when `name` is close to an open loop
/// label and names nothing in scope; otherwise it is the value the `for` cannot take.
#[test]
fn break_name_is_a_label_only_near_one() {
    codes(
        "fn f() {\n    outer: for x in [1] {\n        break nope\n    }\n}\nfn main() {}",
        &[(Code::BreakValueNotLoop, (3, 15))],
    );
    codes(
        "fn f() {\n    let outr = 1\n    outer: for x in [1] {\n        break outr\n    }\n}\nfn main() {}",
        &[(Code::BreakValueNotLoop, (4, 15))],
    );
}

/// A `break` with a value in a `while` is not checked. It fails only the loops that a `break` in
/// the value may give a value. In the first program the value holds no `break`, so the type
/// error after the `loop` shows. In the second program it names `outer`, so `outer` has no type
/// and nothing more shows. In the third program an unlabeled `break` fails the innermost loop.
#[test]
fn a_skipped_break_value_should_fail_only_the_loops_its_breaks_can_give_a_value() {
    let program = |line: &str| {
        format!("fn main() {{\n    let c = [1].len() == 1\n    {line}\n    print(a + true)\n}}")
    };
    codes(
        &program("let a = loop { while c { break 2 }; break 1 }"),
        &[
            (Code::BreakValueNotLoop, (3, 36)),
            (Code::Mismatch, (4, 15)),
        ],
    );
    codes(
        &program(
            "let a = outer: loop { while c { break (if c { break outer 3 } else { 2 }) }; break 1 }",
        ),
        &[(Code::BreakValueNotLoop, (3, 43))],
    );
    // An unlabeled `break` in the value gives the innermost loop its value, so that loop fails.
    codes(
        "fn main() {\n    let c = [1].len() == 1\n    w: while c {\n        let a = loop { break w (if c { break 2 } else { 3 }) }\n        print(a + 1)\n    }\n}",
        &[(Code::BreakValueNotLoop, (4, 32))],
    );
}

/// The walk over skipped `break` values takes at most one step for each token of the program.
/// `chain(n)` nests `n` skipped values, each in the `if` that `while` needs. So a value that is
/// walked again at each depth makes the count quadratic. The parser stops at 256 levels of
/// nesting, which 30 links stay under: a link adds 3.
#[test]
fn skipped_break_value_token_walk_should_stay_linear() {
    let chain = |n: usize| {
        let value = (0..n).fold("1".to_string(), |inner, _| {
            format!("if c {{ while c {{ break ({inner}) }}; 1 }} else {{ 2 }}")
        });
        format!("fn main() {{\n    let c = [1].len() == 1\n    while c {{ break ({value}) }}\n}}")
    };
    crate::on_compiler_stack(|| {
        let steps = |n: usize| {
            SKIP_TOKEN_STEPS.set(0);
            let source = chain(n);
            let tokens = crate::lexer::lex(&source)
                .expect("the chain lexes")
                .tokens
                .len();
            drop(checked(&source));
            let steps = SKIP_TOKEN_STEPS.get();
            assert!(steps <= tokens, "depth {n}: {steps} steps, {tokens} tokens");
            steps
        };
        assert_near_linear(steps(10), steps(20), steps(30));
    });
}

/// The sources that the fixes of the first diagnostic with `code` give. Each keeps the syntax.
fn fixed_sources(src: &str, code: Code) -> Vec<String> {
    let ds = diags(src);
    let d = ds.iter().find(|d| d.code() == code).expect("the code");
    d.fixes()
        .iter()
        .map(|fix| {
            let fixed = fix.apply(src);
            assert!(
                crate::front_end::syntax_errors(&fixed) <= crate::front_end::syntax_errors(src),
                "{fixed}"
            );
            fixed
        })
        .collect()
}

/// After an unlabeled `break`, the parser reads an open loop label as the `break`'s label, so
/// E0033 does not offer a binding of that name.
#[test]
fn unknown_name_after_break_should_not_offer_a_label_name() {
    let head = "fn main() {\n    let n = \"abc\"\n";
    let fixes = fixed_sources(
        &format!("{head}    n: loop {{ break l.len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes, Vec::<String>::new());
    // The fix replaces a parenthesized name with its parentheses, so it starts the value too.
    let fixes = fixed_sources(
        &format!("{head}    n: loop {{ break (l).len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes, Vec::<String>::new());
    // Another binding is offered in its place.
    let fixes = fixed_sources(
        &format!("{head}    let m = \"abc\"\n    n: loop {{ break l.len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes.len(), 1);
    assert!(fixes[0].contains("break m.len()"), "{fixes:?}");
}

/// A loop that holds `body`, where `o` is an optional `bool` and the loop label is `outer`.
fn in_labeled_loop(body: &str) -> String {
    format!(
        "fn f(o: bool?) {{\n    outer: loop {{\n        {body}\n    }}\n}}\n\nfn main() {{\n    f(None)\n}}\n"
    )
}

/// A `break` that ends the head of an `if`, an `else if`, an `if let` or a `match` would take the
/// `{` after it as its value, so the fix of a misspelled loop label wraps the `break` in
/// parentheses. That holds for E0033 and, in a `for` or a `while`, for E0144.
#[test]
fn label_fix_at_the_end_of_a_head_should_wrap_the_break_in_parentheses() {
    for body in [
        "match o ?? break outeb { _ => print(1) }",
        "if o ?? break outeb { print(1) }",
        "if let x = o ?? break outeb { print(x) }",
        "if true { print(0) } else if o ?? break outeb { print(1) }",
        "let v = if o ?? break outeb { 1 } else { 2 }",
        "match o ?? break outeb   { _ => print(1) }",
        "if o ?? break outeb\r{ print(1) }",
        "if o ?? break outeb\t{ print(1) }",
    ] {
        let src = in_labeled_loop(body);
        assert_eq!(
            fixed_sources(&src, Code::BindingNotFound),
            vec![src.replace("break outeb", "(break outer)")],
            "{body}"
        );
    }
    for body in [
        "for i in 0..3 { if o ?? break outeb { print(i) } }",
        "while true { if o ?? break outeb { print(1) } }",
    ] {
        let src = in_labeled_loop(body);
        assert_eq!(
            fixed_sources(&src, Code::MissingLabel),
            vec![src.replace("break outeb", "(break outer)")],
            "{body}"
        );
    }
}

/// Where the name does not end a head, the `break` parses without parentheses, so the fix of a
/// misspelled loop label only replaces the name. A `continue` takes no value.
#[test]
fn label_fix_outside_a_head_should_not_add_parentheses() {
    for body in [
        "let x = o ?? break outeb",
        "match o { _ => break outeb }",
        "match 1 { _ if o ?? break outeb => print(1); _ => print(2) }",
        "match o ?? (break outeb) { _ => print(1) }",
        "if !(o ?? break outeb) { print(1) }",
        "if (if true { o ?? break outeb } else { true }) { print(1) }",
        "let g = { o ?? break outeb }",
    ] {
        let src = in_labeled_loop(body);
        assert_eq!(
            fixed_sources(&src, Code::BindingNotFound),
            vec![src.replace("outeb", "outer")],
            "{body}"
        );
    }
    let src = in_labeled_loop("if o ?? continue outeb { print(1) }");
    assert_eq!(
        fixed_sources(&src, Code::MissingLabel),
        vec![src.replace("outeb", "outer")]
    );
}

/// A labeled `break` and a parenthesized value read no loop label, so a name that is not a
/// label stays offered.
#[test]
fn unknown_name_after_break_should_offer_a_name_the_parser_does_not_read_as_a_label() {
    let head = "fn main() {\n    let n = \"abc\"\n    m: loop { ";
    for value in ["break m l.len()", "break (l).len()"] {
        let fixes = fixed_sources(&format!("{head}{value} }}\n}}"), Code::BindingNotFound);
        assert_eq!(fixes.len(), 1, "{value}");
    }
    // A name that is not a label stays offered.
    let src = "fn main() {\n    let n = \"abc\"\n    loop { break l.len() }\n}";
    assert_eq!(fixed_sources(src, Code::BindingNotFound).len(), 1);
}

/// A `break` inside the receiver is checked before E0070 is reported, and the outer `break`'s
/// value start is back by then.
#[test]
fn method_as_function_after_break_should_survive_a_nested_break() {
    let src =
        "fn main() {\n    let n = [[1]]\n    let v = n: loop { break len(n[loop { break 0 }]) }\n}";
    let fixes = fixed_sources(src, Code::MethodAsFunction);
    assert_eq!(fixes.len(), 1);
    assert!(
        fixes[0].contains("break (n[loop { break 0 }]).len()"),
        "{fixes:?}"
    );
}

/// E0052 leaves out a function that is an open loop label after an unlabeled `break`.
#[test]
fn unknown_function_after_break_should_not_offer_a_label_name() {
    let src = "fn foo(x: i64) -> i64 { x }\nfn main() {\n    let v = foo: loop { break fop(1) }\n}";
    assert_eq!(
        fixed_sources(src, Code::FunctionNotFound),
        Vec::<String>::new()
    );
    let src =
        "fn foo(x: i64) -> i64 { x }\nfn main() {\n    let v = bar: loop { break bar fop(1) }\n}";
    assert_eq!(fixed_sources(src, Code::FunctionNotFound).len(), 1);
}

/// E0052 gives the prelude name for an alias, unless a loop label has it after a bare `break`.
#[test]
fn alias_after_break_should_not_offer_a_label_name() {
    let src = "fn main() {\n    let v = read_line: loop { break readln() }\n}";
    assert_eq!(
        fixed_sources(src, Code::FunctionNotFound),
        Vec::<String>::new()
    );
}

/// A loop label is excluded only for a bare name at the start of an unlabeled `break`'s value:
/// not elsewhere in the value, not for another name, and not for a labeled `break`.
#[test]
fn fixes_after_break_should_exclude_only_a_label_name_at_the_value_start() {
    let n = "fn main() {\n    let n = \"abc\"\n";
    let enum_ = "enum E {\n    Red\n    Blue\n}\nfn main() {\n";
    let foo = "fn foo(x: i64) -> i64 { x }\nfn main() {\n";
    for (src, code) in [
        // A label name later in the value, and a labeled `break`.
        (
            format!("{n}    n: loop {{ break 0 * l.len() }}\n}}"),
            Code::BindingNotFound,
        ),
        (
            format!("{n}    n: loop {{ m: loop {{ break m l.len() }} }}\n}}"),
            Code::BindingNotFound,
        ),
        (
            format!("{enum_}    let v = E: loop {{ break 1 + Red }}\n}}"),
            Code::BareVariant,
        ),
        (
            format!("{enum_}    let v = F: loop {{ break Red }}\n}}"),
            Code::BareVariant,
        ),
        (
            format!("{foo}    let v = foo: loop {{ break 1 + fop(1) }}\n}}"),
            Code::FunctionNotFound,
        ),
        (
            format!("{foo}    let v = bar: loop {{ break fop(1) }}\n}}"),
            Code::FunctionNotFound,
        ),
        (
            "fn main() {\n    let v = read_line: loop { break 1 + readln() }\n}".into(),
            Code::FunctionNotFound,
        ),
        (
            "fn main() {\n    let v = m: loop { break readln() }\n}".into(),
            Code::FunctionNotFound,
        ),
    ] {
        assert_eq!(fixed_sources(&src, code).len(), 1, "{src}");
    }
}

/// E0070 wraps a receiver that is an open loop label after an unlabeled `break`.
#[test]
fn method_as_function_after_break_should_wrap_a_label_receiver() {
    let head = "fn main() {\n    let n = [1, 2]\n    let v = n: loop { ";
    let fixes = fixed_sources(
        &format!("{head}break len(n) }}\n}}"),
        Code::MethodAsFunction,
    );
    assert_eq!(fixes.len(), 1);
    assert!(fixes[0].contains("break (n).len()"), "{fixes:?}");
    // A labeled `break` needs no parentheses, nor a receiver that is not a label.
    for (label, value) in [("m", "break m len(n)"), ("m", "break len(n)")] {
        let src = format!("{head}{value} }}\n}}").replace("v = n:", &format!("v = {label}:"));
        let fixes = fixed_sources(&src, Code::MethodAsFunction);
        assert!(
            fixes[0].contains(&value.replace("len(n)", "n.len()")),
            "{fixes:?}"
        );
    }
}

/// E0117 offers no fix that writes an enum named like an open loop label after an unlabeled
/// `break`; the diagnostic stays.
#[test]
fn bare_variant_after_break_should_not_offer_a_label_named_enum() {
    let head = "enum E {\n    Red\n    Blue\n}\nfn main() {\n    let v = ";
    let src = format!("{head}E: loop {{ break Red }}\n}}");
    assert!(diags(&src).iter().any(|d| d.code() == Code::BareVariant));
    assert_eq!(fixed_sources(&src, Code::BareVariant), Vec::<String>::new());
    let src = format!("{head}F: loop {{ break F Red }}\n}}");
    assert_eq!(fixed_sources(&src, Code::BareVariant).len(), 1);
}

/// A labeled jump out of a header leaves the endless loop it is in untyped, not `never`, so the
/// header reports neither a missing value nor unreachable code; `E0082-through-loop` covers a
/// `loop`. The failed `while true` still warns, with no fix: writing `loop` could remove the
/// error rather than fix it.
#[test]
fn failed_labeled_jump_leaves_no_never_loop() {
    let src = "fn main() {\n    outer: for r in [1] {\n        while { while true { break outer }; true } { }\n    }\n}";
    codes(
        src,
        &[
            (Code::WhileTrue, (3, 17)),
            (Code::JumpInLoopHeader, (3, 30)),
        ],
    );
    assert_eq!(diags(src)[0].fixes(), []);
}

/// A `break` in a header would leave the loop around the header, so that loop has no type and
/// the code after it is not unreachable; `E0082-leaves-target` covers a labeled `break`.
#[test]
fn header_jump_leaves_target_untyped() {
    codes(
        "fn main() {\n    loop {\n        while { break; true } { }\n    }\n    print(1)\n}",
        &[(Code::JumpInLoopHeader, (3, 17))],
    );
}

/// Each row of `break_help_should_be_given_only_when_its_loop_body_holds_the_jump`: its name,
/// its program with the jump at `@`, the jump, and whether the E0011 has the `( )` help.
const BREAK_HELP_ROWS: [(&str, &str, &str, bool); 21] = [
    // The `break` is in a loop header, or reaches its loop through one.
    (
        "if in the block of a while header",
        "fn f(o: bool?) {\n    while {\n        if @ { print(1) }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "if let in the block of a while header",
        "fn f(o: bool?) {\n    while {\n        if let y = @ { print(y) }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "else if in the block of a while header",
        "fn f(o: bool?, c: bool) {\n    while {\n        if c { print(0) } else if @ { print(1) }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "match in the block of a while header",
        "fn f(o: i64?) {\n    while {\n        match @ {\n            _ => print(1)\n        }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "while header itself",
        "fn f(o: bool?) {\n    while @ {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "if in a for source",
        "fn f(o: bool?) {\n    for i in [{ if @ { print(1) }; 1 }] {\n        print(i)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "if let in a while let value",
        "fn f(o: i64?) {\n    while let x = { if let y = @ { print(y) }; o } {\n        print(x)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "if with no loop",
        "fn f(o: bool?) {\n    if @ { print(1) }\n}",
        "o ?? break",
        false,
    ),
    (
        "match with no loop",
        "fn f(o: i64?) {\n    match @ {\n        _ => print(1)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "loop that closed before the jump",
        "fn f(o: bool?) {\n    while { loop { break }; if @ { print(1) }; true } {\n        print(2)\n    }\n}",
        "o ?? break",
        false,
    ),
    (
        "label of an outer loop, across a while header",
        "fn f(o: bool?) {\n    a: loop {\n        while {\n            if @ { print(1) }\n            true\n        } {\n            print(2)\n        }\n    }\n}",
        "o ?? break a",
        false,
    ),
    (
        "label of the while whose header holds it",
        "fn f(o: bool?) {\n    a: while { if @ { print(1) }; true } {\n        print(2)\n    }\n}",
        "o ?? break a",
        false,
    ),
    (
        "label across a while header, below an inner loop",
        "fn f(o: bool?) {\n    a: loop {\n        while { loop { if @ { print(1) } }; true } {\n            print(2)\n        }\n    }\n}",
        "o ?? break a",
        false,
    ),
    // The `break` is in the body of its loop.
    (
        "if in a loop inside a while header",
        "fn f(o: bool?) {\n    while {\n        loop { if @ { print(1) } }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? break",
        true,
    ),
    (
        "if in a while body",
        "fn f(o: bool?) {\n    while true {\n        if @ { print(1) }\n    }\n}",
        "o ?? break",
        true,
    ),
    (
        "if let in a loop body",
        "fn f(o: bool?) {\n    loop {\n        if let y = @ { print(y) }\n    }\n}",
        "o ?? break",
        true,
    ),
    (
        "else if in a for body",
        "fn f(o: bool?, c: bool) {\n    for i in [1] {\n        if c { print(i) } else if @ { print(1) }\n    }\n}",
        "o ?? break",
        true,
    ),
    (
        "match in a loop body",
        "fn f(o: i64?) {\n    loop {\n        match @ {\n            _ => print(1)\n        }\n    }\n}",
        "o ?? break",
        true,
    ),
    (
        "label of an outer loop, with no header between",
        "fn f(o: bool?) {\n    a: loop {\n        b: while true {\n            c: loop {\n                if @ { print(1) }\n            }\n        }\n    }\n}",
        "o ?? break a",
        true,
    ),
    (
        "return in a while header",
        "fn f(o: bool?) {\n    while {\n        if @ { print(1) }\n        true\n    } {\n        print(2)\n    }\n}",
        "o ?? return",
        true,
    ),
    (
        "return with no loop",
        "fn f(o: bool?) {\n    if @ { print(1) }\n}",
        "o ?? return",
        true,
    ),
];

/// GIVEN a `break` or `return` with no value at the end of an `if`, `if let`, `else if` or `match`
/// header, in each place a loop can be around it, so that the jump takes the body's `{`
/// WHEN the front end reads the program
/// THEN the E0011 has the `( )` help exactly when the `( )` form leaves the `break` in the body of
/// its loop, or the jump is a `return`
/// AND the `( )` form of each helped row checks with no E0082 and no E0038
/// AND the `( )` form of each row with no help gives E0082 or E0038
#[test]
fn break_help_should_be_given_only_when_its_loop_body_holds_the_jump() {
    const MAIN: &str = "\nfn main() {}";
    for (row, template, jump, help) in BREAK_HELP_ROWS {
        let broken = template.replace('@', jump) + MAIN;
        let (_, ds) = crate::front_end::front_end(&broken);
        let first = ds.first().expect("a jump that takes the block is an error");
        assert_eq!(first.code(), Code::Expected, "row `{row}`: {broken}");
        assert_eq!(first.help().is_some(), help, "row `{row}`: {broken}");

        let grouped = template.replace('@', &format!("({jump})")) + MAIN;
        let (_, ds) = crate::front_end::front_end(&grouped);
        let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
        assert!(!codes.contains(&Code::Expected), "row `{row}`: {grouped}");
        let leaves =
            codes.contains(&Code::JumpInLoopHeader) || codes.contains(&Code::JumpOutsideLoop);
        assert_eq!(leaves, !help, "row `{row}`: {grouped}: {codes:?}");
    }
    // The body parses as a block, so `header_body`, not `jump_value`, reports the `match`.
    for (src, help) in [
        (
            "fn f(o: i64?) {\n    loop {\n        match o ?? break { print(1) }\n    }\n}",
            true,
        ),
        (
            "fn f(o: i64?) {\n    while {\n        match o ?? break { print(1) }\n        true\n    } { }\n}",
            false,
        ),
    ] {
        let src = &format!("{src}{MAIN}");
        let (_, ds) = crate::front_end::front_end(src);
        let first = ds.first().expect("a jump that takes the block is an error");
        assert_eq!(first.code(), Code::Expected, "{src}");
        assert_eq!(first.help().is_some(), help, "{src}");
    }
    // A loop that fails to parse leaves no loop open after it: the `break` in the next item has
    // no loop, so it has no help.
    let src = "const C: i64 = loop { let = 1 }\nfn h(o: bool?) {\n    if o ?? break { print(1) }\n}\nfn main() { }";
    let (_, ds) = crate::front_end::front_end(src);
    let at_break: Vec<_> = ds.iter().filter(|d| at(src, d.span()).0 == 3).collect();
    assert_eq!(at_break.len(), 1, "{ds:?}");
    assert!(at_break[0].help().is_none(), "{src}");
}

#[test]
fn shadowing_makes_two_locals() {
    assert_eq!(
        lowered(
            "fn main() {\n    let x = 1\n    if true {\n        let x = true\n        print(x)\n    }\n    print(x)\n}"
        ),
        "(fn main () unit (block (let x#0 1) (if true (block (let x#1 true) (print x#1))) (print x#0)))"
    );
}

#[test]
fn lowers_compound_assign() {
    assert_eq!(
        lowered("fn main() {\n    let mut x = 1\n    x *= 3\n    print(x)\n}"),
        "(fn main () unit (block (let mut x#0 1) (= x#0 (* x#0 3)) (print x#0)))"
    );
}

#[test]
fn lowers_not_equal() {
    assert_eq!(
        lowered("fn f(a: i64) -> bool { a != 1 }\nfn main() {}"),
        "(fn f ((a#0 i64)) bool (block (!= a#0 1)))\n(fn main () unit (block))"
    );
}

/// GIVEN a `return` with a value in a function that declares no return type
/// WHEN the program is checked
/// THEN E0037 points at the value, and a secondary points at the function
/// AND an unsafe fix adds the type
/// BUT there is no fix for `main` or for a method that answers an interface requirement
#[test]
#[expect(clippy::too_many_lines, reason = "a table of programs, one row each")]
fn a_value_returned_from_a_function_with_no_return_type_should_offer_the_type() {
    let row = |id, src: &str, reports| FixRow {
        id,
        src: src.to_owned(),
        reports,
    };
    let five = |value, from, to| {
        Report::new(Code::UnexpectedReturnValue, ("return ", value))
            .secondary(&[("fn ", "five")])
            .fix(false, 1, (from, to))
            .after(After::Clean)
    };
    let no_fix =
        |name| Report::new(Code::UnexpectedReturnValue, ("return ", "5")).secondary(&[name]);
    // The call of `five` in `main` is a `unit` where an `i64` is wanted, while `five` returns
    // none.
    let no_value =
        || Report::new(Code::NoValue, ("let _: i64 = ", "five()")).secondary(&[("fn ", "five")]);
    // A type name that is cut with `...` is no text for a fix: a name of 50 letters, six deep.
    let name = "A".repeat(50);
    let nested = (0..6).fold("i64".to_owned(), |inner, _| format!("{name}<{inner}>"));
    let long_names =
        format!("struct {name}<T> {{ v: T }}\nfn f(x: {nested}) {{ return x }}\nfn main() {{}}");
    // The same, through a chain of aliases of a `Pair`.
    let aliases = "struct Pair<A, B> { a: A\n b: B }\ntype T0 = i64\ntype T1 = Pair<T0, T0>\ntype T2 = Pair<T1, T1>\ntype T3 = Pair<T2, T2>\ntype T4 = Pair<T3, T3>\ntype T5 = Pair<T4, T4>\ntype T6 = Pair<T5, T5>\nfn f(x: T6) { return x }\nfn main() {}";
    let secondary_only = |value| {
        Report::new(Code::UnexpectedReturnValue, ("return ", value)).secondary(&[("fn ", "f")])
    };
    fix_rows(&[
        row(
            "F1",
            "fn five() {\n    return 5\n}\nfn main() { let _: i64 = five() }",
            vec![five("5", "five() {", "five() -> i64 {"), no_value()],
        ),
        row(
            "F2",
            "fn five(){ return 5 }\nfn main() { let _: i64 = five() }",
            vec![five("5", "five(){", "five()-> i64 {"), no_value()],
        ),
        row(
            "F3",
            "struct Q { n: i64\n    fn five(self) { return 5 }\n}\nfn main() {}",
            vec![five("5", "five(self) {", "five(self) -> i64 {")],
        ),
        row(
            "F4",
            "enum E { A\n    fn five(self) { return 5 }\n}\nfn main() {}",
            vec![five("5", "five(self) {", "five(self) -> i64 {")],
        ),
        row(
            "F5",
            "fn five<T>(x: T) { return x }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "x"))
                    .secondary(&[("fn ", "five")])
                    .fix(false, 1, ("(x: T) {", "(x: T) -> T {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "F6",
            "fn five(c: bool) { if c { return 5 }\n    return 6 }\nfn main() {}",
            vec![
                five("5", "bool) {", "bool) -> i64 {"),
                five("6", "bool) {", "bool) -> i64 {"),
            ],
        ),
        row(
            "F7",
            "fn five() { return \"a\" }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "\"a\""))
                    .secondary(&[("fn ", "five")])
                    .fix(false, 1, ("five() {", "five() -> string {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "F8",
            "fn five() { return Some(1) }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "Some(1)"))
                    .secondary(&[("fn ", "five")])
                    .fix(false, 1, ("five() {", "five() -> i64? {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "F9",
            "fn main() { return 5 }",
            vec![no_fix(("fn ", "main"))],
        ),
        row(
            "F10",
            "interface Sh { fn area(self) }\nstruct Q { n: i64 }\nextend Q: Sh { fn area(self) { return 5 } }\nfn main() {}",
            vec![no_fix(("extend Q: Sh { fn ", "area"))],
        ),
        row(
            "F11",
            "interface Sh { fn area(self) }\nstruct Q: Sh { n: i64\n    fn area(self) { return 5 }\n}\nfn main() {}",
            vec![no_fix(("    fn ", "area"))],
        ),
        // After the clash it is not known which function is `main`: neither gets a fix.
        row(
            "F14",
            "fn main() { return 5 }\nfn main() { return 5 }",
            vec![
                no_fix(("fn ", "main")),
                Report::new(Code::DefinedTwice, ("}\nfn ", "main")).secondary(&[("fn ", "main")]),
                Report::new(Code::UnexpectedReturnValue, ("}\nfn main() { return ", "5"))
                    .secondary(&[("}\nfn ", "main")]),
            ],
        ),
        // With no `main`, no function is `main`: the fix stays.
        row(
            "F15",
            "fn five() { return 5 }",
            vec![
                Report::new(Code::NoMain, ("", "")),
                Report::new(Code::UnexpectedReturnValue, ("return ", "5"))
                    .secondary(&[("fn ", "five")])
                    .fix(false, 1, ("{ return 5 }", "-> i64 { return 5 }"))
                    .after(After::Errors(&[Code::NoMain])),
            ],
        ),
        row("F12", &long_names, vec![secondary_only("x")]),
        row("F13", aliases, vec![secondary_only("x")]),
        // A function that returns `unit` accepts `return` of a `unit` value.
        row(
            "F16",
            "fn g() {}\nfn f() { return g() }\nfn main() {}",
            vec![],
        ),
        // A written `-> unit`: the label points at it, and the fix replaces it.
        row(
            "F17",
            "fn f() -> unit { return 5 }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "5"))
                    .secondary(&[("f() -> ", "unit")])
                    .fix(false, 1, ("f() -> unit {", "f() -> i64 {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "F18",
            "fn g() {}\nfn f() -> unit { return g() }\nfn main() {}",
            vec![],
        ),
        // The same through an alias of `unit`.
        row(
            "F19",
            "type U = unit\nfn f() -> U { return 5 }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "5"))
                    .secondary(&[("f() -> ", "U")])
                    .fix(false, 1, ("f() -> U {", "f() -> i64 {"))
                    .after(After::Clean),
            ],
        ),
    ]);
}

#[test]
fn unexpected_return_value_fix_should_omit_open_and_over_depth_types_and_default_ints() {
    use std::fmt::Write;
    let row = |id, src: &str, reports| FixRow {
        id,
        src: src.to_owned(),
        reports,
    };
    let secondary_only = |value| {
        Report::new(Code::UnexpectedReturnValue, ("return ", value)).secondary(&[("fn ", "f")])
    };
    // 257 `.A` steps exceed the parser's depth limit of 256 and `NAME_LIMIT`.
    let mut deep_assoc = String::from(
        "interface I {\n    type A: I\n    fn next(self) -> A\n}\nfn f<T: I>(x0: T) {\n",
    );
    for i in 1..=257 {
        let _ = writeln!(deep_assoc, "    let x{i} = x{}.next()", i - 1);
    }
    deep_assoc.push_str("    return x257\n}\nfn main() {}");
    fix_rows(&[
        row(
            "open None",
            "fn f() { let x = None; return x }\nfn main() {}",
            vec![
                Report::new(Code::CannotInfer, ("let x = ", "None")).help(true),
                secondary_only("x"),
            ],
        ),
        row(
            "open array",
            "fn f() { let xs = []; return xs }\nfn main() {}",
            vec![
                Report::new(Code::CannotInfer, ("let xs = ", "[]")).help(true),
                secondary_only("xs"),
            ],
        ),
        row(
            "open int",
            "fn f() { let n = 1; return n }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "n"))
                    .secondary(&[("fn ", "f")])
                    .fix(false, 1, ("f() {", "f() -> i64 {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "open int with unit return",
            "fn f() -> unit { let n = 1; return n }\nfn main() {}",
            vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "n"))
                    .secondary(&[("f() -> ", "unit")])
                    .fix(false, 1, ("f() -> unit {", "f() -> i64 {"))
                    .after(After::Clean),
            ],
        ),
        row(
            "over-depth associated type",
            &deep_assoc,
            vec![secondary_only("x257")],
        ),
    ]);
}

#[test]
fn unexpected_return_value_fix_should_keep_short_associated_types() {
    fix_rows(&[FixRow {
        id: "two-step associated type, unchanged",
        src: "interface I {\n    type A: I\n    fn next(self) -> A\n}\nfn f<T: I>(x0: T) {\n    let x1 = x0.next()\n    let x2 = x1.next()\n    return x2\n}\nfn main() {}"
            .to_owned(),
        reports: vec![
            Report::new(Code::UnexpectedReturnValue, ("return ", "x2"))
                .secondary(&[("fn ", "f")])
                .fix(false, 1, ("(x0: T) {", "(x0: T) -> T.A.A {"))
                .after(After::Clean),
        ],
    }]);
}

#[test]
fn whole_type_name_should_reject_open_hole_never_cut_and_over_limit_types() {
    joins::with_params("interface I {\n    type A: I\n}\n", "x: i64", |c, _| {
        let iface = (0..c.interfaces.len())
            .find(|&i| c.interfaces[i].name.name == Symbol::intern("I"))
            .map(tir::InterfaceId)
            .expect("the test interface `I` should be declared");
        let open = c.table.fresh(infer::Kind::Any, Span::new(0, 0));
        let hole = Type::intern(TypeKind::Param(
            Symbol::intern("_"),
            crate::types::HOLE_INDEX,
        ));
        let cut = (0..140).fold(Type::I64, |inner, _| Type::array(inner));
        let assoc_chain = |steps: usize| {
            let mut ty = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
            for _ in 0..steps {
                ty = Type::intern(TypeKind::Assoc(ty, iface, TypeArgs::NONE, 0));
            }
            ty
        };
        // 128 `.A` steps give length `1 + 256 = 257 > NAME_LIMIT` without cutting.
        let over_limit = assoc_chain(128);
        // 127 `.A` steps give length `1 + 254 = 255 <= NAME_LIMIT`.
        let within_limit = assoc_chain(127);

        assert_eq!(c.whole_type_name(open), None);
        assert_eq!(c.whole_type_name(Type::optional(open)), None);
        assert_eq!(c.whole_type_name(hole), None);
        assert_eq!(c.whole_type_name(Type::NEVER), None);
        assert_eq!(c.whole_type_name(cut), None);
        assert_eq!(c.whole_type_name(over_limit), None);
        assert!(c.whole_type_name(within_limit).is_some());
        assert_eq!(c.whole_type_name(Type::I64).as_deref(), Some("i64"));
        assert_eq!(
            c.whole_type_name(Type::array(Type::STRING)).as_deref(),
            Some("[string]")
        );
    });
}

#[test]
fn unknown_type_in_signature() {
    diagnostic(
        "fn f(a: str) {}\nfn main() {}",
        Code::UnknownType,
        (1, 9, "str"),
        &[],
    );
}

#[test]
fn comparison_should_be_an_error_when_its_sides_have_different_types() {
    diagnostic(
        "fn main() { print(1 == true) }",
        Code::CannotCompare,
        (1, 19, "1 == true"),
        &[],
    );
}

/// Each wrong type is reported once, at the value: a condition, an operand or an argument.
#[test]
fn wrong_type_should_be_reported_at_the_value_that_has_it() {
    for (row, src, expected) in [
        (
            "if condition",
            "fn main() { if 1 { } }",
            (Code::Mismatch, (1, 16)),
        ),
        (
            "while condition",
            "fn main() { while 1 { } }",
            (Code::Mismatch, (1, 19)),
        ),
        (
            "arithmetic operand",
            "fn main() { print(1 + true) }",
            (Code::Mismatch, (1, 23)),
        ),
        (
            "not operand",
            "fn main() { print(!1) }",
            (Code::Mismatch, (1, 20)),
        ),
        (
            "argument",
            "fn f(a: i64) {}\nfn main() { f(true) }",
            (Code::Mismatch, (2, 15)),
        ),
    ] {
        codes_row(row, src, &[expected]);
    }
}

#[test]
fn arity() {
    diagnostic(
        "fn f(a: i64) {}\nfn main() { f() }",
        Code::ArgumentCount,
        (2, 13, "f()"),
        &[],
    );
    diagnostic(
        "fn f(a: i64, b: i64) {}\nfn main() { f(1) }",
        Code::ArgumentCount,
        (2, 13, "f(1)"),
        &[],
    );
}

#[test]
fn print_should_take_exactly_one_value() {
    for (row, src, code, at) in [
        (
            "no argument",
            "fn main() { print() }",
            Code::PrintArgument,
            (1, 13),
        ),
        (
            "two arguments",
            "fn main() { print(1, 2) }",
            Code::PrintArgument,
            (1, 13),
        ),
        (
            "argument with no value",
            "fn main() { print(if true { 1 }) }",
            Code::NoValue,
            (1, 19),
        ),
    ] {
        codes_row(row, src, &[(code, at)]);
    }
}

#[test]
fn binding_a_unit_should_check_clean() {
    clean("fn g() {}\nfn main() { let x = g() }");
}

#[test]
fn if_without_else_has_no_value() {
    codes(
        "fn main() {\n    let x = if true { 1 }\n}",
        &[(Code::NoValue, (2, 13))],
    );
}

#[test]
fn if_branches_of_two_types_should_report_at_the_if() {
    codes(
        "fn main() {\n    let x = if true { 1 } else { false }\n}",
        &[(Code::Mismatch, (2, 13))],
    );
}

#[test]
fn body_value_type() {
    codes(
        "fn f() -> i64 {\n    true\n}\nfn main() {}",
        &[(Code::Mismatch, (2, 5))],
    );
}

#[test]
fn body_without_value() {
    let src = "fn f() -> i64 {\n    let x = 1\n}\nfn main() {}";
    codes(src, &[(Code::BodyHasNoValue, (3, 1))]);
    assert_eq!(diags(src)[0].span(), Span::new(30, 31));
}

#[test]
fn return_value_type() {
    codes(
        "fn f() -> i64 {\n    return true\n}\nfn main() {}",
        &[(Code::Mismatch, (2, 12))],
    );
}

#[test]
fn return_needs_value() {
    codes(
        "fn f() -> i64 {\n    return\n}\nfn main() {}",
        &[(Code::ReturnNeedsValue, (2, 5))],
    );
}

#[test]
fn return_value_in_unit_fn() {
    codes(
        "fn main() {\n    return 1\n}",
        &[(Code::UnexpectedReturnValue, (2, 12))],
    );
}

#[test]
fn all_paths_return_is_fine() {
    clean(
        "fn sign(n: i64) -> i64 {\n    if n < 0 { return -1 } else { return 1 }\n}\nfn main() {}",
    );
}

#[test]
fn all_paths_of_if_let_return_is_fine() {
    clean(
        "fn f(x: i64?) -> i64 {\n    if let v = x { return v } else { return 0 }\n}\nfn main() {}",
    );
}

#[test]
fn never_as_return_value() {
    codes(
        "fn f(c: bool) -> i64 {\n    return if c { return 1 } else { return 2 }\n}\nfn main() {}",
        &[(Code::NoValue, (2, 12))],
    );
}

#[test]
fn annotated_let_type() {
    codes(
        "fn main() { let x: bool = 1 }",
        &[(Code::Mismatch, (1, 27))],
    );
}

#[test]
fn annotated_let_matches() {
    clean("fn main() {\n    let x: bool = true\n    print(x)\n}");
}

#[test]
fn never_as_initializer() {
    codes(
        "fn f(c: bool) -> i64 {\n    let x = if c { return 1 } else { return 2 }\n    x\n}\nfn main() {}",
        &[(Code::NoValue, (2, 13))],
    );
}

#[test]
fn never_as_condition() {
    codes(
        "fn f(c: bool) -> i64 {\n    while if c { return 1 } else { return 2 } {}\n    1\n}\nfn main() {}",
        &[(Code::NoValue, (2, 11))],
    );
}

#[test]
fn never_as_operand() {
    codes(
        "fn f(c: bool) -> i64 {\n    1 + if c { return 1 } else { return 2 }\n}\nfn main() {}",
        &[(Code::NoValue, (2, 9))],
    );
}

/// A condition of the wrong type leaves the branches' `Never`: the statement after the `if` is
/// unreachable, and the body does not fall through to its end.
#[test]
fn failed_condition_keeps_never() {
    for (head, expected) in [
        (
            "if 1 { return 1 } else { return 2 }",
            (Code::Mismatch, (2, 8)),
        ),
        (
            "if let v = 1 { return 1 } else { return 2 }",
            (Code::UnwrapNeedsOptional, (2, 16)),
        ),
        (
            "if c { return 1 } else if 1 { return 2 } else { return 3 }",
            (Code::Mismatch, (2, 31)),
        ),
    ] {
        codes(
            &format!("fn f(c: bool) -> i64 {{\n    {head}\n    print(3)\n}}\nfn main() {{}}"),
            &[expected, (Code::UnreachableCode, (3, 5))],
        );
    }
}

#[test]
fn statement_after_return() {
    codes(
        "fn main() {\n    return\n    print(1)\n}",
        &[(Code::UnreachableCode, (3, 5))],
    );
}

#[test]
fn block_after_return_is_never() {
    codes(
        "fn f() -> i64 {\n    return 1\n    print(2)\n}\nfn main() {}",
        &[(Code::UnreachableCode, (3, 5))],
    );
}

#[test]
fn neg_needs_a_signed_number() {
    codes("fn main() { print(-true) }", &[(Code::Mismatch, (1, 20))]);
    // An unknown name is reported once: the minus adds nothing beside it.
    codes(
        "fn main() { print(-nope) }",
        &[(Code::BindingNotFound, (1, 20))],
    );
}

#[test]
fn less_should_report_no_operator_for_an_unordered_operand() {
    codes(
        "fn main() { print(true < false) }",
        &[(Code::NoOperator, (1, 19))],
    );
}

/// An operand that fails first leaves the later ones unchecked: one error per operator. The
/// leader `a` of `[] < a` has no `<`, so it is the operand reported. The `[]` before it is held
/// to its type, which it fits. The `[]` of `[] - p` waits for a type, so the `bool` that the
/// operator does not take is reported (call (b) of Task 5d-2).
#[test]
fn operator_should_report_once_after_a_failed_operand() {
    for (operator, code, column) in [
        ("None + p", Code::Mismatch, 46),
        ("[] - p", Code::Mismatch, 51),
        ("[] < a", Code::NoOperator, 51),
    ] {
        let src = format!("fn main() {{ let p = true; let a = [1]; print({operator}) }}");
        codes(&src, &[(code, (1, column))]);
    }
}

#[test]
fn and_needs_bool() {
    codes(
        "fn main() { print(1 && true) }",
        &[(Code::Mismatch, (1, 19))],
    );
}

#[test]
fn a_unit_operand_should_report_no_value() {
    let d = diagnostic(
        "fn g() {}\nfn main() { print(1 + g()) }",
        Code::NoValue,
        (2, 23, "g()"),
        &[(1, 4)],
    );
    assert!(unit_values::names_a_call(&d));
}

#[test]
fn a_unit_argument_should_report_no_value() {
    let d = diagnostic(
        "fn g() {}\nfn f(a: i64) {}\nfn main() { f(g()) }",
        Code::NoValue,
        (3, 15, "g()"),
        &[(1, 4)],
    );
    assert!(unit_values::names_a_call(&d));
}

#[test]
fn separate_namespaces() {
    clean("fn f() -> i64 { 1 }\nfn main() {\n    let f = 2\n    print(f)\n    print(f())\n}");
}

#[test]
fn never_branch_takes_other_type() {
    clean(
        "fn f(c: bool) -> i64 {\n    let x = if c { return 1 } else { 2 }\n    let y = if c { 3 } else { return 4 }\n    x + y\n}\nfn main() {}",
    );
}

#[test]
fn unreachable_warned_once_per_block() {
    codes(
        "fn main() {\n    return\n    print(1)\n    print(2)\n}",
        &[(Code::UnreachableCode, (3, 5))],
    );
}

#[test]
fn statements_after_return_are_checked() {
    codes(
        "fn main() {\n    return\n    print(true + 1)\n}",
        &[(Code::UnreachableCode, (3, 5)), (Code::Mismatch, (3, 11))],
    );
}

#[test]
fn assign_to_let() {
    let src = "fn main() {\n    let n = 0\n    n = 1\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (3, 5, "n = 1"), &[(2, 9)]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(2, 9, "", "mut ".to_string())])]
    );
    fix_removes_its_code(src, &d);
}

#[test]
fn never_assigned_value() {
    codes(
        "fn f(c: bool) -> i64 {\n    let mut x = 0\n    x = if c { return 1 } else { return 2 }\n    x\n}\nfn main() {}",
        &[(Code::NoValue, (3, 9))],
    );
}

/// The secondary label is the declaration that makes the target immutable.
#[test]
fn compound_assign_should_be_an_error_when_its_target_is_immutable() {
    for (row, src, pos, declared) in [
        (
            "let",
            "fn main() {\n    let n = 0\n    n += 1\n}",
            (3, 5, "n += 1"),
            (2, 9),
        ),
        (
            "parameter",
            "fn f(n: i64) {\n    n += 1\n}\nfn main() {}",
            (2, 5, "n += 1"),
            (1, 6),
        ),
    ] {
        diagnostic_row(row, src, Code::AssignToImmutable, pos, &[declared]);
    }
}

/// An unknown target is reported once, and the value is still checked.
#[test]
fn compound_assign_should_report_an_unknown_target_once() {
    for (row, src, expected) in [
        (
            "good value",
            "fn main() {\n    nope += 1\n}",
            vec![(Code::BindingNotFound, (2, 5))],
        ),
        (
            "bad value",
            "fn main() {\n    nope += true + 1\n}",
            vec![(Code::BindingNotFound, (2, 5)), (Code::Mismatch, (2, 13))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
fn assign_type() {
    codes(
        "fn main() {\n    let mut x = 1\n    x = true\n}",
        &[(Code::Mismatch, (3, 9))],
    );
}

#[test]
fn never_reassigned_should_warn_with_a_safe_fix_when_a_let_mut_is_only_read() {
    let src = "fn main() {\n    let mut count = 0\n    print(count)\n}";
    let d = diagnostic(src, Code::NeverReassigned, (2, 13, "count"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(2, 9, "mut ", String::new())])]
    );
    fix_removes_its_code(src, &d);
}

#[test]
fn never_reassigned_should_warn_in_source_order_when_an_inner_scope_ends_first() {
    // The inner scope pops first, so this fails unless warnings are sorted.
    let src = "fn main() {\n    let mut a = 0\n    if true {\n        let mut b = 0\n        print(b)\n    }\n    print(a)\n}";
    codes(
        src,
        &[
            (Code::NeverReassigned, (2, 13)),
            (Code::NeverReassigned, (4, 17)),
        ],
    );
}

#[test]
fn param_has_help_and_no_fix() {
    let src = "fn f(n: i64) { n = 1 }\nfn main() {}";
    let d = diagnostic(src, Code::AssignToImmutable, (1, 16, "n = 1"), &[(1, 6)]);
    assert!(d.help().is_some());
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn for_variable_has_no_fix() {
    let src = "fn main() {\n    for i in 0..3 { i = 1 }\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (2, 21, "i = 1"), &[(2, 9)]);
    assert_eq!(d.help(), None);
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn two_assignments_offer_the_same_edit() {
    let src = "fn main() {\n    let n = 0\n    n = 1\n    n = 2\n    print(n)\n}";
    codes(
        src,
        &[
            (Code::AssignToImmutable, (3, 5)),
            (Code::AssignToImmutable, (4, 5)),
        ],
    );
    let ds = diags(src);
    assert_eq!(ds[0].fixes(), ds[1].fixes());
    assert_eq!(
        fixes(src, &ds[0]),
        [(true, vec![(2, 9, "", "mut ".to_string())])]
    );
}

#[test]
fn variable_reassigned_in_inner_block() {
    clean("fn main() {\n    let mut n = 0\n    if true { n = 1 }\n    print(n)\n}");
}

#[test]
fn class_and_function_share_names() {
    diagnostic(
        "class A {}\nfn A() {}\nfn main() {}",
        Code::DefinedTwice,
        (2, 4, "A"),
        &[(1, 7)],
    );
}

#[test]
fn class_after_function_of_same_name() {
    diagnostic(
        "fn A() {}\nclass A {}\nfn main() {}",
        Code::DefinedTwice,
        (2, 7, "A"),
        &[(1, 4)],
    );
}

#[test]
fn a_class_defined_twice_should_give_only_its_own_error() {
    let src = "class X {\n    a: i64\n}\nclass X {\n    a: bool\n}\nfn main() { X(a: true) }";
    codes(src, &[(Code::DefinedTwice, (4, 7))]);
    let secondary: Vec<_> = diags(src)[0]
        .secondary()
        .iter()
        .map(|(span, _)| at(src, *span))
        .collect();
    assert_eq!(secondary, [(1, 7)]);
}

#[test]
fn duplicate_member() {
    diagnostic(
        "class A {\n    x: i64\n    fn x(self) {}\n}\nfn main() {}",
        Code::DefinedTwice,
        (3, 8, "x"),
        &[(2, 5)],
    );
}

#[test]
fn duplicate_field() {
    diagnostic(
        "class A {\n    fn x(self) {}\n    mut x: i64\n}\nfn main() {}",
        Code::DefinedTwice,
        (3, 9, "x"),
        &[(2, 8)],
    );
}

#[test]
fn builtin_type_as_class() {
    codes("class i64 {}\nfn main() {}", &[(Code::BuiltInName, (1, 7))]);
}

#[test]
fn never_constructed_self() {
    let src = "class Node {\n    next: Node\n}\nfn main() {}";
    let d = diagnostic(src, Code::NeverConstructed, (2, 5, "next"), &[]);
    assert_eq!(fixes(src, &d), [(false, vec![(2, 15, "", "?".to_owned())])]);
    // The unsafe fix breaks the cycle, and the source still parses.
    clean(&applied(src, &d));
}

#[test]
fn never_constructed_cycle_of_two() {
    let src = "class A {\n    b: B\n}\nclass B {\n    a: A\n}\nfn main() {}";
    let d = diagnostic(src, Code::NeverConstructed, (2, 5, "b"), &[]);
    assert_eq!(fixes(src, &d), [(false, vec![(2, 9, "", "?".to_owned())])]);
    clean(&applied(src, &d));
}

#[test]
fn never_constructed_once_per_strongly_connected_component() {
    // `A`, `B` and `C` form one component of two cycles, `E` another; `D` only points in.
    codes(
        "class A {\n    b: B\n    c: C\n}\nclass B {\n    a: A\n}\nclass C {\n    a: A\n}\nclass D {\n    a: A\n}\nclass E {\n    e: E\n}\nfn main() {}",
        &[
            (Code::NeverConstructed, (2, 5)),
            (Code::NeverConstructed, (15, 5)),
        ],
    );
}

/// A class that only points into a cycle, declared first, does not hide the cycle.
#[test]
fn never_constructed_after_a_class_that_points_in() {
    diagnostic(
        "class D {\n    a: A\n}\nclass A {\n    next: A\n}\nfn main() {}",
        Code::NeverConstructed,
        (5, 5, "next"),
        &[],
    );
}

/// The field reported is the one into the cycle, not the first field of a class type.
#[test]
fn never_constructed_names_the_field_into_the_cycle() {
    diagnostic(
        "class Tag {}\nclass A {\n    tag: Tag\n    next: A\n}\nfn main() {}",
        Code::NeverConstructed,
        (4, 5, "next"),
        &[],
    );
}

/// The `?` goes right after the type, whatever spaces surround it.
#[test]
fn never_constructed_fix_follows_the_type_closely() {
    let src = "class A {\n    mut next:   A   \n}\nfn main() {}";
    let d = diagnostic(src, Code::NeverConstructed, (2, 9, "next"), &[]);
    assert_eq!(fixes(src, &d), [(false, vec![(2, 18, "", "?".to_owned())])]);
    clean(&applied(src, &d));
}

/// The class-cycle search reads each field once: a walk from every class, or a table of
/// which class reaches which, reads a chain of classes quadratically.
#[test]
fn class_cycle_search_reads_linearly() {
    let reads = |n: usize| {
        let classes = (0..n)
            .map(|i| format!("class C{i} {{\n    x: C{}\n}}\n", i + 1))
            .collect::<Vec<_>>()
            .concat();
        let src = format!("{classes}class C{n} {{}}\nfn main() {{}}");
        FIELD_READS.set(0);
        assert!(checked(&src).0.is_some());
        FIELD_READS.get()
    };
    assert_near_linear(reads(100), reads(200), reads(300));
}

/// A nested operand sets its exit flag once, from the flags of its direct children. A walk of
/// the whole operand at each level reads a nest of depth `n` in n^2 steps. Each row nests an
/// operand that a later operand must not make `spill_before` walk again: an array literal, a call
/// whose first argument holds an array, and a construction whose first field holds an array.
#[test]
fn nested_operands_should_set_their_exit_flags_in_linear_steps() {
    type Nest = fn(usize) -> String;
    let rows: [(&str, Nest); 3] = [
        ("array literal", |n| {
            format!(
                "fn main() {{\n    let x = {}1{}\n    print(x.len())\n}}",
                "[".repeat(n),
                "]".repeat(n)
            )
        }),
        ("call", |n| {
            format!(
                "fn g(a: [i64], b: [i64]) -> [i64] {{ b }}\nfn main() {{\n    print({}[1]{}.len())\n}}",
                "g([1], ".repeat(n),
                ")".repeat(n)
            )
        }),
        ("construction", |n| {
            format!(
                "class D {{\n    a: [i64]\n    c: D?\n}}\nfn main() {{\n    let x = {}None{}\n    print(x.c == None)\n}}",
                "D(a: [1], c: ".repeat(n),
                ")".repeat(n)
            )
        }),
    ];
    crate::on_compiler_stack(|| {
        for (row, source) in rows {
            let steps = |n: usize| {
                EXIT_STEPS.set(0);
                assert!(
                    checked(&source(n)).0.is_some(),
                    "{row}: depth {n} should check"
                );
                EXIT_STEPS.get()
            };
            assert_near_linear_for(&format!("{row}: "), steps(40), steps(80), steps(120));
        }
    });
}

/// A class of `n` fields and a generic method `g`. Its `main` makes one object `c`. Then it runs
/// the statement `statement(i)` for each `i` below `n`.
fn field_program(n: usize, statement: impl Fn(usize) -> String) -> String {
    let lines = |line: &dyn Fn(usize) -> String| (0..n).map(line).collect::<Vec<_>>().concat();
    let fields = lines(&|i| format!("    mut f{i}: i64\n"));
    let labels = (0..n)
        .map(|i| format!("f{i}: 0"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = lines(&|i| format!("    {}\n", statement(i)));
    format!(
        "class C {{\n{fields}    fn g<T>(self) {{}}\n}}\nfn main() {{\n    let c = C({labels})\n{body}}}\n"
    )
}

/// How many calls of the field lookup helper happened while `src` was checked.
fn field_lookups(src: &str) -> usize {
    FIELD_LOOKUPS.set(0);
    assert!(checked(src).0.is_some(), "{src}");
    FIELD_LOOKUPS.get()
}

/// Each read of a field is one lookup in the field index of its class. A scan of the fields
/// costs `n(n + 1) / 2` steps for `n` reads, which is 2080 for 64. Quadratic cost shows at 2
/// fields, and 64 is more than 10x that.
#[test]
fn field_reads_should_look_up_each_field_in_one_step() {
    let src = field_program(64, |i| format!("c.f{i}"));
    assert_eq!(field_lookups(&src), 64);
}

/// Each assignment to a field is one lookup, as each read is.
#[test]
fn field_assignments_should_look_up_each_field_in_one_step() {
    let src = field_program(64, |i| format!("c.f{i} = {i}"));
    assert_eq!(field_lookups(&src), 64);
}

/// Each call of a generic method checks whether the class has a field of the method's name. That
/// is one lookup, and not a scan of the fields. A scan costs `n x n` steps for `n` calls.
#[test]
fn generic_method_calls_should_look_up_the_fields_in_one_step() {
    let src = field_program(64, |_| "c.g<i64>()".to_owned());
    assert_eq!(field_lookups(&src), 64);
}

/// A call of a name that is a field reports a field-not-method error with one lookup.
#[test]
fn calls_of_a_field_should_look_up_the_field_in_one_step() {
    let src = field_program(64, |i| format!("c.f{i}()"));
    FIELD_LOOKUPS.set(0);
    assert!(checked(&src).0.is_none());
    assert_eq!(FIELD_LOOKUPS.get(), 64);
}

#[test]
fn constructor_missing_label() {
    let src = "class P {\n    x: i64\n}\nfn main() { P(1) }";
    let d = diagnostic(src, Code::ArgumentNeedsLabel, (4, 15, "1"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(4, 15, "", "x: ".to_owned())])]
    );
    fix_removes_its_code(src, &d);
    // The label is the field at the argument's position.
    let src = "class P {\n    x: i64\n    y: bool\n}\nfn main() { P(x: 1, true) }";
    let d = diagnostic(src, Code::ArgumentNeedsLabel, (5, 21, "true"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(5, 21, "", "y: ".to_owned())])]
    );
    fix_removes_its_code(src, &d);
}

#[test]
fn constructor_unknown_label() {
    diagnostic(
        "class P {\n    x: i64\n}\nfn main() { P(z: 1) }",
        Code::NoMember,
        (4, 15, "z"),
        &[],
    );
}

#[test]
fn constructor_out_of_order() {
    diagnostic(
        "class P {\n    x: i64\n    y: i64\n}\nfn main() { P(y: 1, x: 2) }",
        Code::FieldOutOfOrder,
        (5, 15, "y"),
        &[],
    );
}

#[test]
fn constructor_missing_field() {
    diagnostic(
        "class P {\n    x: i64\n    y: i64\n}\nfn main() { P(x: 1) }",
        Code::MissingField,
        (5, 13, "P(x: 1)"),
        &[],
    );
}

#[test]
fn constructor_extra_argument() {
    diagnostic(
        "class P {\n    x: i64\n}\nfn main() { P(x: 1, y: 2) }",
        Code::TooManyArguments,
        (4, 21, "y: 2"),
        &[],
    );
    diagnostic(
        "class P {\n    x: i64\n    y: i64\n}\nfn main() { P(x: 1, y: 2, 3) }",
        Code::TooManyArguments,
        (5, 27, "3"),
        &[],
    );
}

#[test]
fn constructor_field_type() {
    codes(
        "class P {\n    x: i64\n}\nfn main() { P(x: true) }",
        &[(Code::Mismatch, (4, 18))],
    );
}

#[test]
fn label_outside_constructor() {
    diagnostic(
        "fn f(a: i64) {}\nfn main() { f(a: 1) }",
        Code::LabeledArgument,
        (2, 15, "a"),
        &[],
    );
}

/// A labeled argument fails the call, which keeps its result type: a later use is checked.
#[test]
fn a_labeled_call_should_keep_its_result_type() {
    codes(
        "fn f(a: i64) -> i64 { a }\nfn main() {\n    print(f(a: 1) + true)\n}",
        &[(Code::LabeledArgument, (3, 13)), (Code::Mismatch, (3, 21))],
    );
}

/// A constructor keeps its class when its own rule fails and when an argument fails, so a later
/// use is still checked.
#[test]
fn a_constructor_should_keep_its_class_when_it_fails() {
    let class = "class P {\n    x: i64\n    y: i64\n}\n";
    codes(
        &format!("{class}fn main() {{\n    print(P(x: 1).x + true)\n}}"),
        &[(Code::MissingField, (6, 11)), (Code::Mismatch, (6, 23))],
    );
    codes(
        &format!("{class}fn main() {{\n    print(P(x: nope, y: 1).x + true)\n}}"),
        &[(Code::BindingNotFound, (6, 16)), (Code::Mismatch, (6, 32))],
    );
}

#[test]
fn constructor_reports_its_first_mistake_and_later_expression_errors() {
    let class = "class P {\n    x: i64\n    y: i64\n}\n";
    codes(
        &format!("{class}fn main() {{ P(1, nope) }}"),
        &[
            (Code::ArgumentNeedsLabel, (5, 15)),
            (Code::BindingNotFound, (5, 18)),
        ],
    );
    codes(
        &format!("{class}fn main() {{ P(1, 2) }}"),
        &[(Code::ArgumentNeedsLabel, (5, 15))],
    );
}

#[test]
fn each_label_on_a_call_is_reported() {
    codes(
        "fn f(a: i64, b: i64) {}\nfn main() { f(a: 1, b: 2) }",
        &[
            (Code::LabeledArgument, (2, 15)),
            (Code::LabeledArgument, (2, 21)),
        ],
    );
}

#[test]
fn labels_on_unknown_calls_are_not_reported() {
    // The name may have meant the class, whose constructor takes labels.
    codes(
        "class Bucket {\n    value: i64\n}\nfn main() {\n    let t = Bukcet(value: 1)\n}",
        &[(Code::FunctionNotFound, (5, 13))],
    );
}

#[test]
fn labels_on_unknown_methods_are_reported() {
    codes(
        "class P {}\nfn main() { P().missing(x: 1 + true) }",
        &[
            (Code::NoMember, (2, 17)),
            (Code::LabeledArgument, (2, 25)),
            (Code::Mismatch, (2, 32)),
        ],
    );
    codes(
        "fn main() { nope.m(x: 1 + true) }",
        &[
            (Code::BindingNotFound, (1, 13)),
            (Code::LabeledArgument, (1, 20)),
            (Code::Mismatch, (1, 27)),
        ],
    );
}

#[test]
fn unknown_call_arguments_are_still_checked() {
    codes(
        "fn main() { nope(missing) }",
        &[
            (Code::FunctionNotFound, (1, 13)),
            (Code::BindingNotFound, (1, 18)),
        ],
    );
}

#[test]
fn unknown_target_suppresses_never_reassigned() {
    for target in ["totl = 1", "totl += 1", "totl[0] = 1"] {
        codes(
            &format!("fn main() {{\n    let mut total = 0\n    {target}\n    print(total)\n}}"),
            &[(Code::BindingNotFound, (3, 5))],
        );
    }
}

#[test]
fn unknown_target_suppresses_warnings_in_every_open_scope() {
    codes(
        "fn main() {\n    let mut a = 0\n    if true {\n        let mut b = 0\n        nope = 1\n        print(b)\n    }\n    print(a)\n}",
        &[(Code::BindingNotFound, (5, 9))],
    );
}

#[test]
fn later_binding_still_warns() {
    codes(
        "fn main() {\n    nope = 1\n    let mut b = 0\n    print(b)\n}",
        &[
            (Code::BindingNotFound, (2, 5)),
            (Code::NeverReassigned, (3, 13)),
        ],
    );
}

#[test]
fn jump_outside_a_loop_leaves_no_unreachable() {
    for jump in ["break", "continue"] {
        codes(
            &format!("fn main() {{\n    {jump}\n    print(1)\n}}"),
            &[(Code::JumpOutsideLoop, (2, 5))],
        );
    }
}

#[test]
fn jump_outside_a_loop_raises_no_return_error() {
    for jump in ["break", "continue"] {
        for tail in ["", "    print(1)\n"] {
            codes(
                &format!(
                    "fn f() -> i64 {{\n    {jump}\n{tail}}}\nfn main() {{\n    print(f())\n}}"
                ),
                &[(Code::JumpOutsideLoop, (2, 5))],
            );
        }
    }
}

#[test]
fn jump_outside_a_loop_still_checks_what_follows() {
    for jump in ["break", "continue"] {
        codes(
            &format!("fn main() {{\n    {jump}\n    let b: bool = 1\n}}"),
            &[(Code::JumpOutsideLoop, (2, 5)), (Code::Mismatch, (3, 19))],
        );
    }
}

#[test]
fn nested_invalid_jump_leaves_no_unreachable() {
    for jump in ["break", "continue"] {
        codes(
            &format!("fn main() {{\n    if true {{ {jump} }} else {{ {jump} }}\n    print(1)\n}}"),
            &[
                (Code::JumpOutsideLoop, (2, 15)),
                (Code::JumpOutsideLoop, (2, 25 + jump.len())),
            ],
        );
    }
}

/// An invalid jump in an operand or an argument is the flag of the statement, also after the
/// value of that operand is checked: `return` and `if` make the code after them unreachable
/// otherwise.
#[test]
fn an_invalid_jump_in_an_operand_should_leave_no_unreachable_after_the_statement() {
    for stmt in [
        "return n({ break }) + n(1)",
        "if n({ break }) + n(1) == 1 { return 1 } else { return 2 }",
    ] {
        codes_under(
            stmt,
            &format!(
                "fn n(a: i64) -> i64 {{ a }}\nfn g() -> i64 {{\n    {stmt}\n    0\n}}\nfn main() {{}}"
            ),
            None,
            &[Code::JumpOutsideLoop],
        );
    }
}

#[test]
fn bad_return_value_still_warns_about_dead_code() {
    codes(
        "fn f() -> i64 {\n    return 1 + true\n    print(1)\n}\nfn main() {\n    print(f())\n}",
        &[(Code::Mismatch, (2, 16)), (Code::UnreachableCode, (3, 5))],
    );
}

#[test]
fn return_value_in_main_still_warns_about_dead_code() {
    codes(
        "fn main() {\n    return 5\n    print(1)\n}",
        &[
            (Code::UnexpectedReturnValue, (2, 12)),
            (Code::UnreachableCode, (3, 5)),
        ],
    );
}

#[test]
fn failed_branches_that_return_still_warn_about_dead_code() {
    codes(
        "fn main() {\n    if true {\n        print(missing)\n        return\n    } else {\n        return\n    }\n    print(1)\n}",
        &[
            (Code::BindingNotFound, (3, 15)),
            (Code::UnreachableCode, (8, 5)),
        ],
    );
}

/// A call to an unknown name may be a misspelled constructor, whose labels are correct: only
/// the name is reported, and the arguments are still checked.
#[test]
fn misspelled_constructor_is_one_error() {
    codes(
        "class N {\n    v: i64\n}\nfn main() { Nod(v: 1) }",
        &[(Code::FunctionNotFound, (4, 13))],
    );
    codes(
        "fn main() { nope(x: 1 + true) }",
        &[(Code::FunctionNotFound, (1, 13)), (Code::Mismatch, (1, 25))],
    );
}

#[test]
fn print_should_report_labels_and_still_check_its_arguments() {
    codes(
        "fn main() { print(z: 1, 2) }",
        &[
            (Code::PrintArgument, (1, 13)),
            (Code::LabeledArgument, (1, 19)),
        ],
    );
    codes(
        "class E {}\nfn main() { print(z: E()) }",
        &[(Code::LabeledArgument, (2, 19))],
    );
}

#[test]
fn unknown_field() {
    diagnostic(
        "class P {\n    x: i64\n}\nfn main() {\n    let p = P(x: 1)\n    print(p.size)\n}",
        Code::NoMember,
        (6, 13, "size"),
        &[],
    );
}

#[test]
fn a_field_called_as_a_method_should_get_a_safe_fix() {
    let src = "class P {\n    x: i64\n}\nfn main() {\n    let p = P(x: 1)\n    print(p.x())\n}";
    let d = diagnostic(src, Code::FieldNotMethod, (6, 13, "x"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(6, 14, "()", String::new())])]);
    fix_removes_its_code(src, &d);
}

#[test]
fn method_read_as_field() {
    let src = "class P {\n    fn m(self) -> i64 { 1 }\n}\nfn main() {\n    let p = P()\n    print(p.m)\n}";
    let d = diagnostic(src, Code::MethodNotField, (6, 13, "m"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(6, 14, "", "()".to_owned())])]);
    fix_removes_its_code(src, &d);
}

/// A method that takes arguments needs more than `()`, so the fix is unsafe.
#[test]
fn method_with_arguments_read_as_field() {
    let src = "class P {\n    fn m(self, a: i64) -> i64 { a }\n}\nfn main() {\n    let p = P()\n    print(p.m)\n}";
    let d = diagnostic(src, Code::MethodNotField, (6, 13, "m"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(6, 14, "", "()".to_owned())])]
    );
    applied(src, &d);
}

/// `()` would make an assignment target a call, which is no place. Each row is the
/// statement, in a body where `p` is a `P` and `xs` an `[i64]`.
#[test]
fn method_as_assignment_target_has_no_fix() {
    for (stmt, at) in [
        ("p.m = 1", (6, 7, "m")),
        ("p.m += 1", (6, 7, "m")),
        ("p.m[0] = 1", (6, 7, "m")),
        ("xs.len = 1", (6, 8, "len")),
        ("xs.len += 1", (6, 8, "len")),
    ] {
        let src = format!(
            "class P {{\n    mut v: i64\n    fn m(self) -> P {{ self }}\n}}\nfn f(p: P, xs: [i64]) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let d = diagnostic(&src, Code::MethodNotField, at, &[]);
        assert!(d.fixes().is_empty(), "{stmt}: {d:?}");
    }
}

/// A method read on the way to a field that is assigned is a value, so `()` fits there.
#[test]
fn method_in_an_assignment_target_chain_has_a_fix() {
    let src = "class P {\n    mut v: i64\n    fn m(self) -> P {\n        self\n    }\n}\nfn f(p: P) {\n    p.m.v = 1\n}\nfn main() {}";
    let d = diagnostic(src, Code::MethodNotField, (8, 7, "m"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(8, 8, "", "()".to_owned())])]);
    fix_removes_its_code(src, &d);
}

#[test]
fn unknown_method() {
    diagnostic(
        "class P {\n    fn m(self) -> i64 { 1 }\n}\nfn main() {\n    let p = P()\n    print(p.nope())\n}",
        Code::NoMember,
        (6, 13, "nope"),
        &[],
    );
}

#[test]
fn method_through_class_name() {
    codes(
        "class Tree {\n    fn sum(self) -> i64 { 0 }\n}\nfn main() {\n    print(Tree.sum(Tree()))\n}",
        &[(Code::TypeAsValue, (5, 11))],
    );
}

/// The fix is safe when the arguments fit the method as a call `receiver.method(args)` checks
/// them, the receiver's type arguments included; a name that is no method of the receiver stays
/// a missing function.
#[test]
fn method_as_function_should_offer_the_method_call_for_a_class_and_an_enum() {
    let class = "class P {\n    fn add(self, by: i64) -> i64 { by }\n}\nfn main() {\n    let p = P()\n    print(CALL)\n}";
    let optional = "class P {\n    fn add(self, by: i64?) -> i64 { 1 }\n}\nfn main() {\n    let p = P()\n    print(add(p, 1))\n}";
    let own = "class P {\n    fn same<U>(self, u: U) -> U { u }\n}\nfn main() {\n    let p = P()\n    print(same(p, None))\n}";
    let generic = "class B<T> {\n    v: T\n    fn FN\n}\nfn main() {\n    CALL\n}";
    let shape =
        "enum S {\n    A\n    fn size(self) -> i64 { 1 }\n}\nfn main() {\n    print(size(S.A))\n}";
    let generic = |method: &str, call: &str| generic.replace("FN", method).replace("CALL", call);
    let cases = [
        (class.replace("CALL", "add(p, 1)"), (6, 11, "add"), true),
        (class.replace("CALL", "add(p)"), (6, 11, "add"), false),
        (class.replace("CALL", "add(p, true)"), (6, 11, "add"), false),
        (class.replace("CALL", "add(p, 1, 2)"), (6, 11, "add"), false),
        (
            class.replace("CALL", "add(p, // c\n        1)"),
            (6, 11, "add"),
            true,
        ),
        // The real call accepts a `T` for a `T?`.
        (optional.to_string(), (6, 11, "add"), true),
        // The class's type argument is `i64`: no method type parameters are in play.
        (
            generic("size(self) -> i64 { 1 }", "print(size(B(v: 1)))"),
            (6, 11, "size"),
            true,
        ),
        (
            generic("arr(self, xs: [T]) {}", "arr(B(v: 1), [1, 2])"),
            (6, 5, "arr"),
            true,
        ),
        (
            generic("arr(self, xs: [T]) {}", "arr(B(v: 1))"),
            (6, 5, "arr"),
            false,
        ),
        // The method's own type parameter is not known as written.
        (own.to_string(), (6, 11, "same"), false),
        (shape.to_string(), (6, 11, "size"), true),
    ];
    for (src, pos, safe) in cases {
        let d = diagnostic(&src, Code::MethodAsFunction, pos, &[]);
        assert_eq!(d.fixes().len(), 1, "{src}");
        assert_eq!(d.fixes()[0].safe(), safe, "{src}");
        if safe {
            fix_removes_its_code(&src, &d);
        }
    }
    let src = class.replace("CALL", "other(p, 1)");
    codes(&src, &[(Code::FunctionNotFound, (6, 11))]);
    // A method with type parameters of its own still has its arguments checked, once.
    let src = own.replace("same(p, None)", "same(p, nope)");
    codes(
        &src,
        &[
            (Code::MethodAsFunction, (6, 11)),
            (Code::BindingNotFound, (6, 19)),
        ],
    );
    // A bad argument is reported once, with the method call.
    let src = class.replace("CALL", "add(p, nope)");
    codes(
        &src,
        &[
            (Code::MethodAsFunction, (6, 11)),
            (Code::BindingNotFound, (6, 18)),
        ],
    );
}

/// The only diagnostic of `src` is E0070 at `pos` with one fix. Returns whether the fix is safe,
/// and the source it gives.
fn method_fix(src: &str, pos: (usize, usize, &str)) -> (bool, String) {
    let d = diagnostic(src, Code::MethodAsFunction, pos, &[]);
    assert_eq!(d.fixes().len(), 1, "{src}");
    (d.fixes()[0].safe(), d.fixes()[0].apply(src))
}

/// GIVEN a call of a method as a function, with a comment before the first argument, or before
/// or after the comma that follows it
/// WHEN the fix is applied
/// THEN each comment stays, and the fix is safe unless it uses `?.`. A first argument that
/// follows a comment gets parentheses, so that the comment's line break stays inside them
#[test]
fn a_method_as_function_fix_should_keep_each_comment() {
    with_prelude();
    let program = |ret: &str, body: &str| {
        format!(
            "class P {{\n    fn add(self, by: i64) -> i64 {{ by }}\n}}\nfn f(xs: [i64], p: P, q: P?){ret} {{\n    {body}\n}}\nfn main() {{}}"
        )
    };
    // `(return type, written, column of the name, name, fixed, safe)`.
    let rows = [
        (
            "",
            "print(len(// c\n        xs))",
            11,
            "len",
            "print((// c\n        xs).len())",
            true,
        ),
        (
            "",
            "print(add(p, // c\n        1))",
            11,
            "add",
            "print(p.add( // c\n        1))",
            true,
        ),
        (
            "",
            "print(add(p // c\n        , 1))",
            11,
            "add",
            "print(p.add( // c\n        1))",
            true,
        ),
        (
            " -> i64",
            "return len(// c\n        xs)",
            12,
            "len",
            "return (// c\n        xs).len()",
            true,
        ),
        // The `?.` fix is never safe: it skips the call on `None`.
        (
            "",
            "add(q, // c\n        1)",
            5,
            "add",
            "q?.add( // c\n        1)",
            false,
        ),
    ];
    for (ret, body, col, name, fixed, safe) in rows {
        let src = program(ret, body);
        let (found, result) = method_fix(&src, (5, col, name));
        assert_eq!(found, safe, "{body}");
        assert_eq!(result, program(ret, fixed), "{body}");
    }
}

/// A method called by its bare name in a method of its own class points to `self.name(...)`.
/// The fix is safe only when the method call checks: `add(k: i64)` takes one `i64`.
#[test]
fn method_as_function_should_offer_self_for_a_method_of_the_enclosing_class() {
    // `Name` is a class with a similar name, which E0052 offered.
    let head = "class Name {}\nclass P {\n    fn name(self) {}\n    fn add(self, k: i64) -> i64 { k }\n    fn go(self) {\n        ";
    let tail = "\n    }\n}\nfn main() {\n    P().go()\n}";
    for (call, fixed, safe) in [
        ("name()", "self.name()", true),
        ("add(2)", "self.add(2)", true),
        // A comment in the arguments is not deleted, so it does not make the fix unsafe.
        (
            "add(// c\n            2)",
            "self.add(// c\n            2)",
            true,
        ),
        ("add(true)", "self.add(true)", false),
        ("add()", "self.add()", false),
        ("add(1, 2)", "self.add(1, 2)", false),
        ("add(k: 2)", "self.add(k: 2)", false),
        // A method call takes no type arguments (E0137).
        ("add<i64>(2)", "self.add<i64>(2)", false),
        ("name(1)", "self.name(1)", false),
    ] {
        let src = format!("{head}{call}{tail}");
        let (found, fixed_src) = method_fix(&src, (6, 9, call.split(['(', '<']).next().unwrap()));
        assert_eq!(found, safe, "{call}");
        assert_eq!(fixed_src, format!("{head}{fixed}{tail}"), "{call}");
    }
}

/// The same in a method of an enum, and of a generic class, whose type argument is in the
/// parameter types.
#[test]
fn method_as_function_should_offer_self_for_an_enum_and_a_generic_class() {
    let shape = "enum S {\n    A\n    fn size(self) -> i64 { 1 }\n    fn twice(self) -> i64 {\n        size()\n    }\n}\nfn main() {}";
    let (safe, fixed) = method_fix(shape, (5, 9, "size"));
    assert!(safe);
    assert_eq!(fixed, shape.replace("size()\n", "self.size()\n"));
    let generic = "class B<T> {\n    v: T\n    fn put(self, x: T) {}\n    fn go(self, x: T) {\n        CALL\n    }\n}\nfn main() {}";
    for (call, fixed, safe) in [
        ("put(x)", "self.put(x)", true),
        // `1` is no `T`.
        ("put(1)", "self.put(1)", false),
    ] {
        let src = generic.replace("CALL", call);
        let (found, fixed_src) = method_fix(&src, (5, 9, "put"));
        assert_eq!(found, safe, "{call}");
        assert_eq!(fixed_src, generic.replace("CALL", fixed), "{call}");
    }
}

/// When the method of `self` takes as many arguments as the call, and the first argument fits
/// its first parameter, the `self` form wins over the first argument's own method. The first
/// argument is checked without that parameter's type, so no error comes from that type.
#[test]
fn method_as_function_should_prefer_self_when_the_first_argument_fits_its_method() {
    with_prelude();
    let head = "class P {\n    fn pick(self, p: P?) -> i64 { 0 }\n    fn merge(self, o: P) -> i64 { 0 }\n    fn max(self, k: f64) -> f64 { k }\n    fn len(self, xs: [u8]) -> i64 { 0 }\n    fn sum(self, xs: [f64]) -> f64 { 0.0 }\n    fn go(self, other: P, p: P?, a: f64, b: f64, x: i64) {\n        print(";
    let tail = ")\n    }\n}\nfn main() {}";
    for (call, fixed) in [
        // Not `other.merge()` or `p?.pick()`.
        ("merge(other)", "self.merge(other)"),
        ("pick(p)", "self.pick(p)"),
        // Another count of arguments.
        ("max(a, b)", "a.max(b)"),
        // No `256` that does not fit in `u8`, and no `x` that is not an `f64`.
        ("len([256])", "[256].len()"),
        ("sum([1, x])", "[1, x].sum()"),
    ] {
        let src = format!("{head}{call}{tail}");
        let name = call.split('(').next().unwrap();
        let d = diagnostic(&src, Code::MethodAsFunction, (8, 15, name), &[]);
        assert!(d.fixes()[0].safe(), "{call}");
        assert_eq!(
            d.fixes()[0].apply(&src),
            format!("{head}{fixed}{tail}"),
            "{call}"
        );
    }
}

/// A method with a type parameter of its own is never safe: its arguments are not checked
/// against it.
#[test]
fn method_as_function_should_never_offer_a_safe_self_fix_for_a_generic_method() {
    let own = "class P {\n    fn same<U>(self, u: U) -> U { u }\n    fn go(self) {\n        same(1)\n    }\n}\nfn main() {}";
    let (safe, fixed) = method_fix(own, (4, 9, "same"));
    assert!(!safe);
    assert_eq!(fixed, own.replace("same(1)", "self.same(1)"));
}

/// An argument of the `self` form is checked once, the first one too, and a label does not
/// stop the check.
#[test]
fn method_as_function_should_report_each_error_in_a_self_form_argument_once() {
    let src = "class P {\n    fn add(self, k: i64) -> i64 { k }\n    fn go(self) {\n        CALL\n    }\n}\nfn main() {}";
    for (call, column) in [
        ("add(nope)", 13),
        ("add(1, nope)", 16),
        ("add(k: nope)", 16),
    ] {
        codes(
            &src.replace("CALL", call),
            &[
                (Code::MethodAsFunction, (4, 9)),
                (Code::BindingNotFound, (4, column)),
            ],
        );
    }
}

/// An optional receiver whose payload has the method points to `?.`. The fix is never safe,
/// even when the call would check, as `?.` skips the call on `None`.
#[test]
fn method_as_function_should_offer_question_dot_for_an_optional_receiver() {
    let head = "class P {\n    fn name(self) {}\n    fn add(self, k: i64) -> i64 { k }\n}\nenum S {\n    A\n    fn size(self) -> i64 { 1 }\n}\nfn main() {\n    let p: P? = P()\n    let q: P? = None\n    let s: S? = S.A\n    let xs: [i64]? = [1]\n    let x: f64? = 4.0\n    ";
    for (call, fixed) in [
        ("name(p)", "p?.name()"),
        ("add(p, 1)", "p?.add(1)"),
        ("size(s)", "s?.size()"),
        ("len(xs)", "xs?.len()"),
        ("sqrt(x)", "x?.sqrt()"),
        // The receiver needs parentheses, as a plain call's would.
        ("name(p ?? q)", "(p ?? q)?.name()"),
    ] {
        let src = format!("{head}{call}\n}}");
        let (safe, fixed_src) = method_fix(&src, (15, 5, call.split('(').next().unwrap()));
        assert!(!safe, "{call}");
        assert_eq!(fixed_src, format!("{head}{fixed}\n}}"), "{call}");
    }
    // An argument is checked once.
    codes(
        &format!("{head}add(p, nope)\n}}"),
        &[
            (Code::MethodAsFunction, (15, 5)),
            (Code::BindingNotFound, (15, 12)),
        ],
    );
    // A payload without the method has no idiom.
    codes(
        &format!("{head}other(p)\n}}"),
        &[(Code::FunctionNotFound, (15, 5))],
    );
}

/// The first argument's method comes before the `self` form, and an optional first argument's
/// before it too.
#[test]
fn method_as_function_should_prefer_the_first_argument_to_self() {
    let src = "class P {\n    fn name(self) {}\n    fn go(self, q: P, r: P?) {\n        CALL\n    }\n}\nfn main() {}";
    for (call, fixed, safe) in [
        ("name(q)", "q.name()", true),
        ("name(r)", "r?.name()", false),
    ] {
        let (found, fixed_src) = method_fix(&src.replace("CALL", call), (4, 9, "name"));
        assert_eq!(found, safe, "{call}");
        assert_eq!(fixed_src, src.replace("CALL", fixed), "{call}");
    }
}

/// E0052 stays when no method of the class that holds the call has the name: outside a method,
/// in a method of another class, and for a name that is no method.
#[test]
fn unknown_function_should_stay_unknown_when_the_enclosing_class_has_no_such_method() {
    let src = "class P {\n    fn name(self) {}\n}\nclass Q {\n    fn go(self) {\n        CALL\n    }\n}\nfn run() {\n    CALL\n}\nfn main() {}";
    for call in ["name()", "other()"] {
        codes(
            &src.replace("CALL", call),
            &[
                (Code::FunctionNotFound, (6, 9)),
                (Code::FunctionNotFound, (10, 5)),
            ],
        );
    }
}

#[test]
fn function_name_should_report_as_a_value_in_a_binding_and_an_argument() {
    codes(
        "fn g() -> i64 { 1 }\nfn main() {\n    let h = g\n    print(g)\n    print(h)\n}",
        &[(Code::TypeAsValue, (3, 13)), (Code::TypeAsValue, (4, 11))],
    );
}

#[test]
fn unknown_field_type_poisons() {
    codes(
        "class T {\n    mut x: Nope\n}\nfn main() { print(T(x: 1).x + true) }",
        &[(Code::UnknownType, (2, 12))],
    );
}

#[test]
fn method_arity() {
    diagnostic(
        "class P {\n    fn m(self, a: i64) {}\n}\nfn main() { P().m() }",
        Code::ArgumentCount,
        (4, 13, "P().m()"),
        &[],
    );
}

#[test]
fn field_on_i64() {
    codes(
        "fn main() {\n    let x = 1\n    print(x.f)\n}",
        &[(Code::NoMember, (3, 13))],
    );
}

#[test]
fn method_on_i64() {
    codes(
        "fn main() {\n    let x = 1\n    print(x.m())\n}",
        &[(Code::NoMember, (3, 13))],
    );
}

#[test]
fn self_outside_method() {
    codes(
        "fn main() { print(self) }",
        &[(Code::SelfOutsideMethod, (1, 19))],
    );
}

#[test]
fn bare_name_is_not_a_field() {
    codes(
        "class P {\n    x: i64\n    fn m(self) -> i64 { x }\n}\nfn main() {}",
        &[(Code::BindingNotFound, (3, 25))],
    );
}

#[test]
fn assign_bare_field() {
    let src = "class P {\n    x: i64\n}\nfn main() {\n    let p = P(x: 1)\n    p.x = 2\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (6, 5, "p.x = 2"), &[(2, 5)]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(2, 5, "", "mut ".to_string())])]
    );
    fix_removes_its_code(src, &d);
}

#[test]
fn print_should_accept_a_class() {
    clean("class E {}\nfn main() { print(E()) }");
}

#[test]
fn poisoned_receiver_checks_args() {
    codes(
        "fn main() { nope.m(1 + true) }",
        &[(Code::BindingNotFound, (1, 13)), (Code::Mismatch, (1, 24))],
    );
}

#[test]
fn lowers_methods() {
    assert_eq!(
        lowered(
            "class C {\n    mut n: i64\n    fn bump(self, by: i64) {\n        self.n += by\n    }\n}\nfn main() {\n    let c = C(n: 1)\n    c.bump(2)\n    print(c.n)\n}"
        ),
        "(class C (mut n i64))\n\
         (fn C.bump ((self#0 C) (by#1 i64)) unit (block (block (= (. self#0 n) (+ (. self#0 n) by#1)))))\n\
         (fn main () unit (block (let c#0 (new C 1)) (call C.bump c#0 2) (print (. c#0 n))))"
    );
}

#[test]
fn lowers_field_assignments() {
    assert_eq!(
        lowered(
            "class B {\n    mut f: i64\n}\nclass A {\n    mut b: B\n}\nfn mk(a: A) -> A { a }\nfn main() {\n    let a = A(b: B(f: 1))\n    a.b.f = 2\n    mk(a).b = B(f: 3)\n}"
        ),
        "(class B (mut f i64))\n\
         (class A (mut b B))\n\
         (fn mk ((a#0 A)) A (block a#0))\n\
         (fn main () unit (block (let a#0 (new A (new B 1))) (= (. (. a#0 b) f) 2) (= (. (call mk a#0) b) (new B 3))))"
    );
}

#[test]
fn assign_field_type() {
    codes(
        "class P {\n    mut x: i64\n}\nfn main() {\n    let p = P(x: 1)\n    p.x = true\n}",
        &[(Code::Mismatch, (6, 11))],
    );
}

#[test]
fn never_as_print_argument() {
    diagnostic(
        "fn f(c: bool) -> i64 {\n    print(if c { return 1 } else { return 2 })\n    1\n}\nfn main() {}",
        Code::PrintNever,
        (2, 11, "if c { return 1 } else { return 2 }"),
        &[],
    );
}

/// The printed `g` function, once `g`'s source sits between the spill tests' shared classes
/// and functions and an empty `main`.
fn printed_g(g: &str) -> String {
    let src = format!(
        "class B {{}}\nclass P {{\n    mut b: B\n    n: i64\n}}\nfn make() -> B {{ B() }}\nfn f(b: B, n: i64) {{}}\n{g}\nfn main() {{}}"
    );
    lowered(&src)
        .lines()
        .find(|line| line.starts_with("(fn g "))
        .expect("`g` is lowered")
        .to_owned()
}

#[test]
fn no_spill_for_an_assignment_in_a_later_operand() {
    // An assignment is not an exit, so `make()` is not spilled around the `if`.
    assert_eq!(
        printed_g(
            "fn g(c: bool, p: P) {\n    f(make(), if c {\n        p.b = make()\n        1\n    } else {\n        2\n    })\n}"
        ),
        "(fn g ((c#0 bool) (p#1 P)) unit (block (call f (call make) (if c#0 (block (= (. p#1 b) (call make)) 1) (block 2)))))"
    );
}

#[test]
fn spills_call_argument() {
    assert_eq!(
        printed_g("fn g(c: bool) -> i64 {\n    f(make(), if c { return 0 } else { 1 })\n    2\n}"),
        "(fn g ((c#0 bool)) i64 (block (block (let #1 (call make)) (let #2 (if c#0 (block (return 0)) (block 1))) (call f #1 #2)) 2))"
    );
}

#[test]
fn spills_keep_source_order() {
    assert_eq!(
        printed_g(
            "fn one() -> i64 { 1 }\nfn h(a: i64, b: B, n: i64) {}\nfn g(c: bool) -> i64 {\n    h(one(), make(), if c { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (block (let #1 (call one)) (let #2 (call make)) (let #3 (if c#0 (block (return 0)) (block 1))) (call h #1 #2 #3)) 2))"
    );
}

#[test]
fn spills_constructor_argument() {
    assert_eq!(
        printed_g(
            "fn g(c: bool) -> P {\n    P(b: make(), n: if c { return P(b: B(), n: 0) } else { 1 })\n}"
        ),
        "(fn g ((c#0 bool)) P (block (block (let #1 (call make)) (let #2 (if c#0 (block (return (new P (new B) 0))) (block 1))) (new P #1 #2))))"
    );
}

#[test]
fn spills_field_assignment_base() {
    assert_eq!(
        printed_g(
            "fn g(c: bool, p: P) {\n    loop {\n        p.b = if c { break } else { make() }\n    }\n}"
        ),
        "(fn g ((c#0 bool) (p#1 P)) unit (block (loop (block (block (let #2 p#1) (let #3 (if c#0 (block (break)) (block (call make)))) (= (. #2 b) #3))))))"
    );
}

#[test]
fn no_spill_without_exit() {
    assert_eq!(
        printed_g("fn g() {\n    f(make(), 1)\n}"),
        "(fn g () unit (block (call f (call make) 1)))"
    );
}

#[test]
fn no_spill_without_earlier_reference() {
    assert_eq!(
        printed_g("fn g(c: bool) -> i64 {\n    f(if c { return 0 } else { make() }, 1)\n    2\n}"),
        "(fn g ((c#0 bool)) i64 (block (call f (if c#0 (block (return 0)) (block (call make))) 1) 2))"
    );
}

#[test]
fn nested_loop_break_still_spills() {
    assert_eq!(
        printed_g("fn g() {\n    f(make(), if true { loop { break }\n 1 } else { 1 })\n}"),
        "(fn g () unit (block (block (let #0 (call make)) (let #1 (if true (block (loop (block (break))) 1) (block 1))) (call f #0 #1))))"
    );
}

#[test]
fn spills_method_receiver() {
    assert_eq!(
        printed_g(
            "class Q {\n    fn m(self, n: i64) {}\n}\nfn q() -> Q { Q() }\nfn g(c: bool) -> i64 {\n    q().m(if c { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (block (let #1 (call q)) (let #2 (if c#0 (block (return 0)) (block 1))) (call Q.m #1 #2)) 2))"
    );
}

/// `a.f op= e` binds `a` as the assignment's base before `e` runs. The parameter `a` itself is
/// not bound first: `e` cannot change it.
#[test]
fn spills_compound_field_assignment_base() {
    assert_eq!(
        printed_g(
            "class Q {\n    mut k: i64\n}\nfn g(c: bool, q: Q) {\n    loop {\n        q.k += if c { break } else { 1 }\n    }\n}"
        ),
        "(fn g ((c#0 bool) (q#1 Q)) unit (block (loop (block (block (block (let #2 q#1) (let #3 (+ (. q#1 k) (if c#0 (block (break)) (block 1)))) (= (. #2 k) #3)))))))"
    );
}

#[test]
fn spills_every_operand_through_the_last_exit() {
    assert_eq!(
        printed_g(
            "fn one() -> i64 { 1 }\nfn h(b: B, x: i64, y: i64, z: i64) {}\nfn g(c: bool) -> i64 {\n    h(make(), if c { return 0 } else { 1 }, if c { return 1 } else { 2 }, one())\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (block (let #1 (call make)) (let #2 (if c#0 (block (return 0)) (block 1))) (let #3 (if c#0 (block (return 1)) (block 2))) (call h #1 #2 #3 (call one))) 2))"
    );
}

#[test]
fn spills_for_an_exit_in_a_nested_assignment() {
    assert_eq!(
        printed_g(
            "fn g(c: bool) -> i64 {\n    let mut x = 0\n    f(make(), if true {\n        x = if c { return 0 } else { 1 }\n        x\n    } else { 0 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (let mut x#1 0) (block (let #2 (call make)) (let #3 (if true (block (= x#1 (if c#0 (block (return 0)) (block 1))) x#1) (block 0))) (call f #2 #3)) 2))"
    );
}

#[test]
fn no_spill_with_only_scalars_before_the_exit() {
    assert_eq!(
        printed_g(
            "fn one() -> i64 { 1 }\nfn h2(a: i64, n: i64) {}\nfn g(c: bool) -> i64 {\n    h2(one(), if c { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (call h2 (call one) (if c#0 (block (return 0)) (block 1))) 2))"
    );
}

/// A class-optional operand holds a reference, and an `if let` can exit.
#[test]
fn spills_class_optional_before_exit_in_if_let() {
    assert_eq!(
        printed_g(
            "fn maybe() -> B? { None }\nfn h(b: B?, n: i64) {}\nfn g(c: bool, n: B?) -> i64 {\n    h(maybe(), if let x = n { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool) (n#1 B?)) i64 (block (block (let #3 (call maybe)) (let #4 (if-some x#2 n#1 (block (return 0)) (block 1))) (call h #3 #4)) 2))"
    );
}

/// The class the optionals tests share: its `next` field is optional.
const T: &str = "class T {\n    v: i64\n    next: T?\n}\n";

/// Asserts that `f`, lowered after `prefix` and before an empty `main`, prints `part`.
fn f_contains(prefix: &str, f: &str, part: &str) {
    let printed = lowered(&format!("{prefix}{f}\nfn main() {{}}"));
    assert!(printed.contains(part), "{printed}");
}

#[test]
fn none_needs_a_type() {
    diagnostic(
        "fn main() { let x = None }",
        Code::CannotInfer,
        (1, 21, "None"),
        &[],
    );
}

#[test]
fn if_of_two_nones() {
    codes(
        "class T {}\nfn main() {\n    let x = if true { None } else { None }\n}",
        &[(Code::CannotInfer, (3, 23))],
    );
}

#[test]
fn none_for_non_optional() {
    codes(
        "fn main() { let x: i64 = None }",
        &[(Code::Mismatch, (1, 26))],
    );
}

#[test]
fn dot_on_optional() {
    let src = "class T {\n    v: i64\n}\nfn f(node: T?) -> i64? { node.v }\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (4, 26, "node"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(4, 30, ".", "?.".to_owned())])]
    );
    clean(&applied(src, &d));
}

/// The fix replaces the gap between any receiver and its member, for a field and a method.
#[test]
fn may_be_none_fix_follows_any_receiver() {
    let src = "class N {\n    next: N?\n    fn m(self) -> i64 { 1 }\n}\nfn g() -> N? { None }\nfn f(n: N) {\n    let a = n.next.m()\n    let b = g() // here\n        .next\n}\nfn main() {}";
    let ds = diags(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), fixes(src, d))).collect();
    assert_eq!(
        found,
        [
            (
                Code::MayBeNone,
                vec![(false, vec![(7, 19, ".", "?.".to_owned())])]
            ),
            (
                Code::MayBeNone,
                vec![(false, vec![(8, 16, " // here\n        .", "?.".to_owned())])]
            ),
        ]
    );
    for d in &ds {
        applied(src, d);
    }
}

#[test]
fn optional_self_field_is_reported_at_its_path() {
    diagnostic(
        "class N {\n    next: N?\n    v: i64\n    fn m(self) -> i64 { self.next.v }\n}\nfn main() {}",
        Code::MayBeNone,
        (4, 25, "self.next"),
        &[],
    );
}

/// An assignment target can go through `?.`, so the fix of `m.v = 1` is `m?.v = 1`. Each row is a
/// statement in a body where `m` is an `N?`.
#[test]
fn may_be_none_in_an_assignment_target_should_offer_the_fix() {
    for stmt in ["m.v = 1", "m.v += 1", "m.get().v = 1"] {
        let src = format!(
            "class N {{\n    mut v: i64\n    mut items: [i64]\n    o: N?\n    fn get(self) -> N {{\n        self\n    }}\n}}\nfn f(m: N?) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let d = diagnostic(&src, Code::MayBeNone, (10, 5, "m"), &[]);
        assert_eq!(
            fixes(&src, &d),
            [(false, vec![(10, 6, ".", "?.".to_owned())])],
            "{stmt}"
        );
        // The fixed target must parse.
        applied(&src, &d);
    }
}

/// `m.o.v = 1` has an E0062 at `m`, with its fix. `m.o` is untyped (the spec row `p.name`), so
/// the E0062 of the optional field `m.o` waits.
#[test]
fn may_be_none_in_an_assignment_target_should_be_reported_once_with_its_fix() {
    let src =
        "class N {\n    mut v: i64\n    o: N?\n}\nfn f(m: N?) {\n    m.o.v = 1\n}\nfn main() {}";
    let found: Vec<_> = diags(src)
        .iter()
        .map(|d| (d.code(), at(src, d.span()), fixes(src, d)))
        .collect();
    assert_eq!(
        found,
        [(
            Code::MayBeNone,
            (6, 5),
            vec![(false, vec![(6, 6, ".", "?.".to_owned())])]
        )]
    );
}

/// An optional array has no field to hold an array. A `.` checks the field on the array, so the
/// missing field is the error, and the `?.` fix would lead to it. The `?.` fix of E0062 before a
/// `push` stays for a field that exists: the fixtures `E0062-push-optional-field` and
/// `E0062-member-on-payload` pin it.
#[test]
fn push_on_a_missing_field_of_an_optional_array_should_report_the_field_alone() {
    let src = "fn f(xs: [i64]?) {\n    xs.v.push(1)\n}\nfn main() {}";
    codes(src, &[(Code::NoMember, (2, 8))]);
}

/// An unwrapped array is a copy. The unwrap help is given only where the unwrap changes the array
/// that the `push` changes: when the object of a `?.` stores it. The `?.` fix is always offered
/// for one layer of optional.
/// Each row is a program, the place of the error, and whether the help is given; the fixtures
/// `E0062-push*` pin the text.
#[test]
fn push_onto_an_optional_array_should_offer_unwrap_help_only_for_a_stored_array() {
    /// A row: its name, program, the position of E0062, whether it has help, and every wanted code.
    /// No wanted code means E0062 alone.
    type Row = (
        &'static str,
        &'static str,
        (usize, usize, &'static str),
        bool,
        &'static [Wanted],
    );
    let rows: &[Row] = &[
        (
            "local",
            "fn main() {\n    let mut xs: [i64]? = [1]\n    xs.push(2)\n}",
            (3, 5, "xs"),
            false,
            &[],
        ),
        (
            "parameter",
            "fn f(xs: [i64]?) {\n    xs.push(2)\n}\nfn main() {}",
            (2, 5, "xs"),
            false,
            &[(Code::MayBeNone, (2, 5)), (Code::AssignToImmutable, (2, 5))],
        ),
        (
            "immutable local",
            "fn main() {\n    let xs: [i64]? = [1]\n    xs.push(2)\n}",
            (3, 5, "xs"),
            false,
            &[(Code::MayBeNone, (3, 5)), (Code::AssignToImmutable, (3, 5))],
        ),
        (
            "field of optional array type",
            "class H {\n    mut xs: [i64]?\n}\nfn main() {\n    let h = H(xs: [1])\n    h.xs.push(2)\n}",
            (6, 5, "h.xs"),
            false,
            &[],
        ),
        (
            "element",
            "fn main() {\n    let mut ys: [[i64]?] = [[1]]\n    ys[0].push(2)\n}",
            (3, 5, "ys[0]"),
            false,
            &[],
        ),
        (
            "call",
            "fn g() -> [i64]? {\n    [1]\n}\nfn main() {\n    g().push(2)\n}",
            (5, 5, "g()"),
            false,
            &[
                (Code::MayBeNone, (5, 5)),
                (Code::AssignToExpression, (5, 5)),
            ],
        ),
        (
            "array stored by the object of a `?.`",
            "class Bag {\n    mut items: [i64]\n}\nfn add(bag: Bag?) {\n    bag?.items.push(4)\n}\nfn main() {}",
            (5, 5, "bag?.items"),
            true,
            &[],
        ),
        (
            "array stored by an object that spans two lines",
            "class Bag {\n    mut items: [i64]\n}\nfn g(a: i64, b: i64) -> Bag? {\n    None\n}\nfn main() {\n    g(1,\n      2)?.items.push(4)\n}",
            (8, 5, "g(1,\n      2)?.items"),
            false,
            &[],
        ),
        (
            "optional array stored by the object of a `?.`",
            "class H {\n    mut xs: [i64]?\n}\nfn add(h: H?) {\n    h?.xs.push(4)\n}\nfn main() {}",
            (5, 5, "h?.xs"),
            false,
            &[],
        ),
        (
            "array stored by an optional object",
            "class H {\n    mut xs: [i64]\n}\nfn main() {\n    let h: H? = H(xs: [1])\n    h.xs.push(2)\n}",
            (6, 5, "h"),
            true,
            &[],
        ),
    ];
    for &(row, src, pos, help, all) in rows {
        // A write that is not allowed, or a temporary, comes beside E0062.
        let d = if all.is_empty() {
            diagnostic_row(row, src, Code::MayBeNone, pos, &[])
        } else {
            codes_row(row, src, all);
            let (_, ds) = checked(src);
            let d = ds
                .into_iter()
                .find(|d| d.code() == Code::MayBeNone)
                .expect("each row should report E0062");
            assert_eq!(&src[d.span().range()], pos.2, "{row}");
            d
        };
        assert_eq!(d.help().is_some(), help, "{row}");
        let fixes: Vec<_> = d.fixes().iter().map(Fix::safe).collect();
        assert_eq!(fixes, [false], "{row}: one unsafe fix");
    }
}

/// `?.` takes one layer only, so a `push` onto an optional array of an optional gets no `?.` fix.
/// An unwrap gives a copy, which the `push` does not change, and the peeled `push` gives E0021:
/// so it gets no help either. A `.` and a `?.` get none, on a local and on a struct field.
#[test]
fn a_push_onto_a_double_optional_array_should_get_no_help_and_no_fix() {
    let local = "fn main() {\n    let mut xs: [i64]?? = Some(Some([1]))\n    xs.push(2)\n}";
    let local_safe = local.replace("xs.push", "xs?.push");
    let field =
        "struct Node {\n    yy: [i64]??\n}\nfn f(mut n: Node) {\n    n.yy.push(2)\n}\nfn main() {}";
    let field_safe = field.replace("n.yy.push", "n.yy?.push");
    let rows = [
        ("local dot", local, (3, 5, "xs")),
        ("local safe", local_safe.as_str(), (3, 5, "xs")),
        ("field dot", field, (5, 5, "n.yy")),
        ("field safe", field_safe.as_str(), (5, 5, "n.yy")),
    ];
    for (row, src, pos) in rows {
        let d = diagnostic_row(row, src, Code::MayBeNone, pos, &[]);
        assert!(d.help().is_none(), "{row}: {d:?}");
        assert_eq!(fixes(src, &d), [], "{row}");
    }
}

/// A read keeps its unwrap help: a copy is right for a read.
#[test]
fn read_of_an_optional_array_should_offer_the_unwrap_help() {
    let src = "fn main() {\n    let xs: [i64]? = [1]\n    print(xs.len())\n}";
    let d = diagnostic(src, Code::MayBeNone, (3, 11, "xs"), &[]);
    assert!(d.help().is_some());
}

/// An index after the step makes the `?.` fix lead to an index on an optional. So there is no
/// fix, in a target and in a read. Each row is a statement in a body where `m` is an `N?`.
#[test]
fn may_be_none_before_an_index_should_have_no_fix() {
    for stmt in [
        "m.items[0] = 1",
        "m.items[0] += 1",
        "m.get().items[0] = 1",
        "print(m.items[0])",
        "print(m.get().items[0])",
    ] {
        let src = format!(
            "class N {{\n    mut v: i64\n    mut items: [i64]\n    o: N?\n    fn get(self) -> N {{\n        self\n    }}\n}}\nfn f(m: N?) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let col = 5 + stmt.find('m').expect("each row reads `m`");
        let d = diagnostic(&src, Code::MayBeNone, (10, col, "m"), &[]);
        assert!(d.fixes().is_empty(), "{stmt}: {d:?}");
    }
}

/// `m.o.items[0] = 1` has an E0062 at `m`, with no fix. `m.o` is untyped (the spec row `p.name`),
/// so the E0062 of the optional field `m.o` waits.
#[test]
fn may_be_none_before_an_index_should_be_reported_once_with_no_fix() {
    let src = "class N {\n    mut items: [i64]\n    o: N?\n}\nfn f(m: N?) {\n    m.o.items[0] = 1\n}\nfn main() {}";
    let ds = diags(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, [(Code::MayBeNone, (6, 5))]);
    assert!(ds.iter().all(|d| d.fixes().is_empty()), "{ds:?}");
}

/// Inside an assignment target, an argument or an index is an ordinary read, so its own
/// `n.next` keeps the `?.` unsafe fix. Each row is a statement where `n` is an `N`; the last is an
/// argument inside an index. The `rows` rows are an index operand of a write and of a `push`.
#[test]
fn may_be_none_should_keep_its_fix_in_an_argument_or_index_of_an_assignment_target() {
    for stmt in [
        "n.at(n.next.v).v = 1",
        "xs[n.next.v].v = 1",
        "n.rows[n.next.v] = [1]",
        "n.rows[n.next.v].push(1)",
        "g(n.next.v).v = 1",
        "xs[n.at(n.next.v).v].v = 1",
    ] {
        let src = format!(
            "class N {{\n    mut v: i64\n    mut rows: [[i64]]\n    next: N?\n    fn at(self, i: i64) -> N {{\n        self\n    }}\n}}\nfn g(i: i64) -> N {{ N(v: i, rows: [], next: None) }}\nfn f(n: N, xs: [N]) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let col = 5 + stmt.find("n.next").expect("each row reads `n.next`");
        let d = diagnostic(&src, Code::MayBeNone, (11, col, "n.next"), &[]);
        assert_eq!(
            fixes(&src, &d),
            [(false, vec![(11, col + 6, ".", "?.".to_owned())])],
            "{stmt}"
        );
        let left: Vec<_> = diags(&applied(&src, &d))
            .iter()
            .map(Diagnostic::code)
            .collect();
        assert!(!left.contains(&Code::MayBeNone), "{stmt}: {left:?}");
    }
}

/// An array method's arguments are reads, not part of the target. The target itself is
/// ill-typed, so other codes appear; only `MayBeNone` is asserted.
#[test]
fn may_be_none_in_an_array_method_argument_of_a_target_keeps_its_fix() {
    for stmt in [
        "nums.contains(n.next.v).v = 1",
        "nums.len(n.next.v).v = 1",
        "nums.nope(n.next.v).v = 1",
    ] {
        let src = format!(
            "class N {{\n    mut v: i64\n    next: N?\n}}\nfn f(n: N, nums: [i64]) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let col = 5 + stmt.find("n.next").expect("each row reads `n.next`");
        let ds = diags(&src);
        let nones: Vec<_> = ds.iter().filter(|d| d.code() == Code::MayBeNone).collect();
        assert_eq!(nones.len(), 1, "{stmt}: {ds:?}");
        let d = nones[0];
        assert_eq!(at(&src, d.span()), (6, col), "{stmt}");
        assert_eq!(
            fixes(&src, d),
            [(false, vec![(6, col + 6, ".", "?.".to_owned())])],
            "{stmt}"
        );
        let left: Vec<_> = diags(&applied(&src, d))
            .iter()
            .map(Diagnostic::code)
            .collect();
        assert!(!left.contains(&Code::MayBeNone), "{stmt}: {left:?}");
    }
}

/// The receiver `n.next` of the target and the receiver `n.next` of its argument both get a fix.
#[test]
fn may_be_none_in_a_target_chain_and_in_its_argument_should_offer_the_fix() {
    let src = "class N {\n    mut v: i64\n    next: N?\n    fn at(self, i: i64) -> N {\n        self\n    }\n}\nfn f(n: N) {\n    n.next.at(n.next.v).v = 1\n}\nfn main() {}";
    let found: Vec<_> = diags(src)
        .iter()
        .map(|d| (d.code(), at(src, d.span()), fixes(src, d)))
        .collect();
    assert_eq!(
        found,
        [
            (
                Code::MayBeNone,
                (9, 5),
                vec![(false, vec![(9, 11, ".", "?.".to_owned())])]
            ),
            (
                Code::MayBeNone,
                (9, 15),
                vec![(false, vec![(9, 21, ".", "?.".to_owned())])]
            ),
        ]
    );
}

/// The `n.next` of the target and the `k.next` of a read after it both get the unsafe fix.
/// The missing unwrap of `n.next` makes `n.next.next` untyped (the spec row `p.name`), so the
/// E0062 of its `.v` waits.
#[test]
fn may_be_none_in_and_after_an_assignment_target_should_offer_the_fix() {
    let src = "class N {\n    mut v: i64\n    next: N?\n}\nfn f(n: N, k: N) {\n    n.next.next.v = 1\n    print(k.next.v)\n}\nfn main() {}";
    let found: Vec<_> = diags(src)
        .iter()
        .map(|d| (d.code(), at(src, d.span()), fixes(src, d)))
        .collect();
    assert_eq!(
        found,
        [
            (
                Code::MayBeNone,
                (6, 5),
                vec![(false, vec![(6, 11, ".", "?.".to_owned())])]
            ),
            (
                Code::MayBeNone,
                (7, 11),
                vec![(false, vec![(7, 17, ".", "?.".to_owned())])]
            ),
        ]
    );
}

#[test]
fn if_let_needs_optional() {
    codes(
        "fn main() {\n    if let x = 5 {}\n}",
        &[(Code::UnwrapNeedsOptional, (2, 16))],
    );
}

#[test]
fn while_let_needs_optional() {
    codes(
        "fn main() {\n    while let x = 5 {}\n}",
        &[(Code::UnwrapNeedsOptional, (2, 19))],
    );
}

#[test]
fn failed_if_let_binding_poisons() {
    codes(
        "fn main() {\n    if let x = 5 {\n        print(x + true)\n    }\n}",
        &[(Code::UnwrapNeedsOptional, (2, 16))],
    );
}

#[test]
fn if_let_scope() {
    codes(
        &format!(
            "{T}fn f(n: T?) {{\n    if let x = n {{}} else {{ let y = x }}\n}}\nfn main() {{}}"
        ),
        &[(Code::BindingNotFound, (6, 36))],
    );
}

#[test]
fn optional_breaks_the_cycle() {
    clean(&format!("{T}fn main() {{}}"));
}

#[test]
fn none_from_every_source() {
    clean(&format!(
        "{T}fn take(t: T?) {{}}\nfn give() -> T? {{ None }}\nfn main() {{\n    let a: T? = None\n    let b = T(v: 1, next: None)\n    take(None)\n    let mut c: T? = if true {{ None }} else if false {{ None }} else {{ None }}\n    c = None\n    return\n}}\nfn back(c: bool) -> T? {{\n    if c {{ return None }}\n    if let x = give() {{ None }} else {{ None }}\n}}"
    ));
}

#[test]
fn assign_if_let_binding() {
    diagnostic(
        &format!(
            "{T}fn f(n: T?) {{\n    if let x = n {{\n        x = T(v: 1, next: None)\n    }}\n}}\nfn main() {{}}"
        ),
        Code::AssignToImmutable,
        (7, 9, "x = T(v: 1, next: None)"),
        &[(6, 12)],
    );
}

#[test]
fn assign_while_let_binding() {
    diagnostic(
        &format!(
            "{T}fn f(n: T?) {{\n    while let x = n {{\n        x = T(v: 1, next: None)\n    }}\n}}\nfn main() {{}}"
        ),
        Code::AssignToImmutable,
        (7, 9, "x = T(v: 1, next: None)"),
        &[(6, 15)],
    );
}

/// A `None` that its rule rejects fails that rule: what the rule makes is `Error`, so a
/// later use draws nothing. A call that rejects it keeps its result type instead.
#[test]
fn a_rejected_none_should_be_reported_once() {
    let cases = [
        (
            "fn main() {\n    let x = !None\n    print(x + 1)\n}",
            (2, 14),
        ),
        (
            "fn main() {\n    let y = None + 1\n    print(y && true)\n}",
            (2, 13),
        ),
    ];
    for (src, pos) in cases {
        codes(src, &[(Code::Mismatch, pos)]);
    }
    codes(
        "fn f(x: i64) -> i64 { x }\nfn main() {\n    let r = f(None)\n    print(r && true)\n}",
        &[(Code::Mismatch, (3, 15)), (Code::Mismatch, (4, 11))],
    );
    // Each `None` is its own mistake; the `if` that holds them fails the rule too.
    let nested = [
        (
            "fn f(c: bool) {\n    let x = !(if c { None } else { None })\n    print(x + 1)\n}"
                .to_owned(),
            [22, 36].as_slice(),
            2,
        ),
        (
            "fn f(c: bool) {\n    let x = !(if c { if c { None } else { None } } else { None })\n    print(x + 1)\n}"
                .to_owned(),
            &[29, 43, 59],
            2,
        ),
        (
            format!("{T}fn f(n: T?) {{\n    let x = !(if let m = n {{ None }} else {{ None }})\n    print(x + 1)\n}}"),
            &[30, 44],
            6,
        ),
    ];
    for (src, cols, line) in nested {
        let expected: Vec<_> = cols
            .iter()
            .map(|&col| (Code::Mismatch, (line, col)))
            .collect();
        codes(&format!("{src}\nfn main() {{}}"), &expected);
    }
    // A rejected condition or scrutinee keeps the branches' mismatch.
    codes(
        "fn main() {\n    let x = !(if 1 { None } else { None })\n    print(x + 1)\n}",
        &[
            (Code::Mismatch, (2, 18)),
            (Code::Mismatch, (2, 22)),
            (Code::Mismatch, (2, 36)),
        ],
    );
    codes(
        "fn main() {\n    let x = !(if let y = 5 { None } else { None })\n    print(x + 1)\n}",
        &[
            (Code::UnwrapNeedsOptional, (2, 26)),
            (Code::Mismatch, (2, 30)),
            (Code::Mismatch, (2, 44)),
        ],
    );
}

/// An `if let` whose value is not optional fails, and its branches still join: the later use of
/// the `i64` value is checked.
#[test]
fn a_rejected_if_let_subject_should_keep_the_join_of_the_branches() {
    codes(
        "fn main() {\n    let x = if let y = 5 { 1 } else { 2 }\n    print(x && true)\n}",
        &[
            (Code::UnwrapNeedsOptional, (2, 24)),
            (Code::Mismatch, (3, 11)),
        ],
    );
}

/// Branches that are `Error` by their own mistakes did not reject the type the `!` passed
/// down, so the `!` is still `bool`, and a later use is checked against it.
#[test]
fn error_branches_without_mismatch_keep_the_rule_type() {
    codes(
        "fn f(c: bool) {\n    let x = !(if c { nope } else { nope })\n    print(x + 1)\n}\nfn main() {}",
        &[
            (Code::BindingNotFound, (2, 22)),
            (Code::BindingNotFound, (2, 36)),
            (Code::Mismatch, (3, 11)),
        ],
    );
}

/// A body whose tail failed keeps its type, so a `T?` function still wraps its `T` value
/// and nothing more is reported.
#[test]
fn failed_tail_of_an_optional_body_reports_once() {
    codes(
        "fn f(c: bool) -> i64? {\n    let a = 1\n    if c { nope } else { a }\n}\nfn main() {}",
        &[(Code::BindingNotFound, (3, 12))],
    );
}

/// With a type expected, a join that fails is reported at the branch that fits it neither
/// as is nor as its payload, in either order, from a body, a `return` or a `let`.
#[test]
fn failed_join_blames_the_branch_that_does_not_fit() {
    let sites = [
        ("fn f(c: bool) -> T? {\n    ", 5),
        ("fn f(c: bool) -> T? {\n    return ", 12),
        ("fn f(c: bool) {\n    let x: T? = ", 17),
    ];
    let values = [
        ("if c { 1 } else { None }", 7),
        ("if c { None } else { 1 }", 21),
    ];
    for (site, start) in sites {
        for (value, offset) in values {
            codes(
                &format!("{T}{site}{value}\n}}\nfn main() {{}}"),
                &[(Code::Mismatch, (6, start + offset))],
            );
        }
    }
}

/// A `never` branch types no `None` beside it, and a `unit` branch types it as a `unit?`.
#[test]
fn none_beside_unit_or_never_should_join_or_need_a_type() {
    clean(
        "fn g() {}\nfn f(c: bool) {\n    if c { g() } else { None }\n    print(1)\n}\nfn main() {}",
    );
    codes(
        "fn f(c: bool) {\n    if c { return } else { None }\n    print(1)\n}\nfn main() {}",
        &[(Code::CannotInfer, (2, 28))],
    );
}

/// Every position that expects a `T?` wraps a `T`.
#[test]
fn wraps_where_optional_expected() {
    let src = "fn g(x: T?) {}\nfn f(t: T) -> T? {\n    let a: T? = t\n    let mut b: T? = None\n    b = t\n    g(t)\n    let c = T(v: 1, next: t)\n    return t\n}";
    for part in [
        "(let a#1 (wrap t#0))",
        "(= b#2 (wrap t#0))",
        "(call g (wrap t#0))",
        "(new T 1 (wrap t#0))",
        "(return (wrap t#0))",
    ] {
        f_contains(T, src, part);
    }
}

#[test]
fn lowers_else_if_let() {
    f_contains(
        T,
        "fn f(a: T?, b: T?) -> i64 {\n    if let x = a { x.v } else if let y = b { y.v } else { 0 }\n}",
        "(if-some x#2 a#0 (block (. x#2 v)) (block (if-some y#3 b#1 (block (. y#3 v)) (block 0))))",
    );
}

#[test]
fn if_let_shadows() {
    clean(&format!(
        "{T}fn f(node: T?) -> i64 {{\n    if let node = node {{ node.v }} else {{ 0 }}\n}}\nfn main() {{}}"
    ));
}

/// The `?` is not part of the unknown name, and the `None` it would type draws nothing.
#[test]
fn unknown_optional_type_underlines_the_name() {
    let src = "fn main() { let x: Foo? = None }";
    let ds = diags(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::UnknownType);
    assert_eq!(&src[ds[0].span().range()], "Foo");
}

#[test]
fn wraps_a_value_where_optional_expected() {
    f_contains(
        T,
        "fn f() -> T? { T(v: 1, next: None) }",
        "(block (wrap (new T 1 None)))",
    );
}

#[test]
fn joins_if_branches() {
    f_contains(
        T,
        "fn f(c: bool, t: T) -> T? {\n    let x = if c { None } else { t }\n    x\n}",
        "(let x#2 (if c#0 (block None) (block (wrap t#1))))",
    );
}

/// The spec's `if c { t } else { None }`: the value comes first, and its branch is wrapped.
#[test]
fn joins_a_value_then_none() {
    f_contains(
        T,
        "fn f(c: bool, t: T) -> T? {\n    let x = if c { t } else { None }\n    x\n}",
        "(let x#2 (if c#0 (block (wrap t#1)) (block None)))",
    );
}

#[test]
fn wraps_an_if_let_binding_beside_none() {
    f_contains(
        T,
        "fn f(n: T?) {\n    let y = if let x = n { x } else { None }\n}",
        "(let y#2 (if-some x#1 n#0 (block (wrap x#1)) (block None)))",
    );
}

/// A `T` meets a `T?` that is not a bare `None`: the `T` branch is wrapped.
#[test]
fn wraps_a_value_beside_an_optional_call() {
    f_contains(
        T,
        "fn give() -> T? { None }\nfn f(c: bool, t: T) {\n    let x = if c { t } else { give() }\n}",
        "(let x#2 (if c#0 (block (wrap t#1)) (block (call give))))",
    );
}

#[test]
fn lowers_if_let() {
    f_contains(
        T,
        "fn f(n: T?) -> i64 {\n    if let x = n { x.v } else { 0 }\n}",
        "(if-some x#1 n#0 (block (. x#1 v)) (block 0))",
    );
}

#[test]
fn lowers_while_let() {
    f_contains(
        T,
        "fn f(l: T?) -> i64 {\n    let mut n = 0\n    let mut node = l\n    while let x = node {\n        n += 1\n        node = x.next\n    }\n    n\n}",
        "(loop (block (if-some x#3 node#2 (block (= n#1 (+ n#1 1)) (= node#2 (. x#3 next))) (block (break)))))",
    );
}

#[test]
fn safe_call_on_non_optional() {
    let src = "class T {\n    v: i64\n}\nfn f(t: T) -> i64? { t?.v }\nfn main() {}";
    let d = diagnostic(src, Code::SafeAccessNotOptional, (4, 22, "t"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(4, 23, "?.", ".".to_owned())])]
    );
}

/// Each row: the expression, and the text between the receiver and the member that the fix
/// replaces. The rows cover each shape of receiver, a member that is a call, a chain, and a
/// gap with a line break and a comment.
#[test]
fn safe_call_fix_replaces_the_gap_for_each_receiver() {
    let rows = [
        ("mk()?.v", "?."),
        ("mk()?.get()", "?."),
        ("p?.o?.v", "?."),
        ("a[0]?.v", "?."),
        ("(p)?.v", "?."),
        ("p\n        ?.v", "\n        ?."),
        ("p // note\n        ?.v", " // note\n        ?."),
    ];
    for (expr, gap) in rows {
        let src = format!(
            "class T {{\n    v: i64\n    o: T?\n    fn get(self) -> i64 {{ self.v }}\n}}\nfn mk() -> T {{\n    T(v: 1, o: None)\n}}\nfn f(p: T, a: [T]) {{\n    let r = {expr}\n}}\nfn main() {{}}"
        );
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("{src}: {ds:?}")
        };
        assert_eq!(d.code(), Code::SafeAccessNotOptional, "{src}");
        let [fix] = d.fixes() else {
            panic!("{src}: one fix")
        };
        assert!(fix.safe(), "{src}");
        let [edit] = fix.edits() else {
            panic!("{src}: {:?}", fix.edits())
        };
        assert_eq!(edit.replacement(), ".", "{src}");
        assert_eq!(&src[edit.span().range()], gap, "{src}");
        // The edited source parses, and has no `?.` error left.
        let result = applied(&src, d);
        let left: Vec<_> = diags(&result).iter().map(Diagnostic::code).collect();
        assert!(!left.contains(&d.code()), "{result}: {left:?}");
    }
}

/// In `a?.b.c`, the `.c` applies to a `B?`.
#[test]
fn safe_chain_needs_each_step() {
    let src = "class A {\n    b: B\n}\nclass B {\n    c: i64\n}\nfn f(a: A?) -> i64? { a?.b.c }\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (7, 23, "a?.b"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(7, 27, ".", "?.".to_owned())])]
    );
    clean(&applied(src, &d));
}

#[test]
fn coalesce_left_not_optional() {
    codes(
        "fn main() { print(1 ?? 2) }",
        &[(Code::CoalesceNotOptional, (1, 19))],
    );
}

#[test]
fn coalesce_never() {
    clean(
        "fn f(x: i64?, c: bool) -> i64 {\n    x ?? if c { return 0 } else { return 1 }\n}\nfn main() {}",
    );
}

#[test]
fn coalesce_type() {
    codes(
        "fn f(x: i64?) -> i64 { x ?? true }\nfn main() {}",
        &[(Code::Mismatch, (1, 29))],
    );
}

#[test]
fn equal_none_on_non_optional() {
    codes(
        "class T {}\nfn f(x: T) -> bool { x == None }\nfn main() {}",
        &[(Code::NeverNone, (2, 22))],
    );
}

#[test]
fn none_equals_none() {
    codes(
        "fn main() { print(None == None) }",
        &[(Code::CannotInfer, (1, 19))],
    );
}

#[test]
fn comparing_units_should_check_clean() {
    clean("fn g() {}\nfn main() { print(g() == g()) }");
}

#[test]
fn equal_two_classes() {
    codes(
        "class A {}\nclass B {}\nfn f(a: A, b: B) -> bool { a == b }\nfn main() {}",
        &[(Code::CannotCompare, (3, 28))],
    );
}

#[test]
fn is_none() {
    diagnostic(
        "class T {}\nfn f(x: T?) -> bool { x is None }\nfn main() {}",
        Code::IsTestsNone,
        (2, 23, "x is None"),
        &[],
    );
}

#[test]
fn is_on_integers() {
    diagnostic(
        "fn main() { print(1 is 1) }",
        Code::IsNeedsObjects,
        (1, 19, "1"),
        &[],
    );
}

/// The operand that is not an object is blamed, not the whole expression.
#[test]
fn is_blames_the_operand_that_is_not_an_object() {
    diagnostic(
        "class T {}\nfn f(t: T) -> bool { t is 1 }\nfn main() {}",
        Code::IsNeedsObjects,
        (2, 27, "1"),
        &[],
    );
}

/// A side with no path has no help, as `this value == None` is not code.
#[test]
fn is_none_without_a_path_has_no_help() {
    let d = diagnostic(
        "class T {}\nfn make() -> T? { None }\nfn f() -> bool { make() is None }\nfn main() {}",
        Code::IsTestsNone,
        (3, 18, "make() is None"),
        &[],
    );
    assert_eq!(d.help(), None);
}

/// `t == None` does not compile for a `T`, so it is not offered.
#[test]
fn is_none_on_a_plain_object_has_no_help() {
    let d = diagnostic(
        "class T {}\nfn f(t: T) -> bool { t is None }\nfn main() {}",
        Code::IsTestsNone,
        (2, 22, "t is None"),
        &[],
    );
    assert_eq!(d.help(), None);
}

#[test]
fn is_none_checks_the_other_side() {
    codes(
        "fn main() { print(nope is None) }",
        &[
            (Code::IsTestsNone, (1, 19)),
            (Code::BindingNotFound, (1, 19)),
        ],
    );
}

/// Once an operand is `Error`, the later one is not held to `is`.
#[test]
fn is_after_an_error_checks_no_further() {
    codes(
        "fn main() { print(nope is 1) }",
        &[(Code::BindingNotFound, (1, 19))],
    );
}

#[test]
fn is_two_classes() {
    codes(
        "class A {}\nclass B {}\nfn f(a: A, b: B) -> bool { a is b }\nfn main() {}",
        &[(Code::CannotCompare, (3, 28))],
    );
}

/// The other operand is still checked after a `??` or `?.` fails.
#[test]
fn coalesce_left_not_optional_checks_the_right() {
    codes(
        "fn main() { print(1 ?? nope) }",
        &[
            (Code::CoalesceNotOptional, (1, 19)),
            (Code::BindingNotFound, (1, 24)),
        ],
    );
}

#[test]
fn safe_call_on_non_optional_checks_the_member() {
    codes(
        "class T {\n    v: i64\n}\nfn f(t: T) -> i64? { t?.w }\nfn main() {}",
        &[
            (Code::SafeAccessNotOptional, (4, 22)),
            (Code::NoMember, (4, 25)),
        ],
    );
}

/// The member's argument is checked on the plain receiver too.
#[test]
fn safe_call_on_non_optional_checks_the_arguments() {
    codes(
        "class T {\n    fn g(self, x: i64) -> i64 { x }\n}\nfn f(t: T) -> i64? { t?.g(nope) }\nfn main() {}",
        &[
            (Code::SafeAccessNotOptional, (4, 22)),
            (Code::BindingNotFound, (4, 27)),
        ],
    );
}

/// The class the `?.`, `??`, `==` and `is` lowering tests share.
const C: &str =
    "class T {\n    v: i64\n    o: T?\n    fn m(self) {}\n    fn g(self, x: i64) -> i64 { x }\n}\n";

#[test]
fn lowers_safe_field() {
    f_contains(
        C,
        "fn f(t: T?) -> i64? { t?.v }",
        "(if-some #1 t#0 (block (wrap (. #1 v))) (block None))",
    );
}

#[test]
fn safe_optional_field_not_wrapped() {
    f_contains(
        C,
        "fn f(t: T?) -> T? { t?.o }",
        "(if-some #1 t#0 (block (. #1 o)) (block None))",
    );
}

#[test]
fn a_safe_unit_method_call_should_wrap_the_call_in_some() {
    f_contains(
        "struct T {\n    v: i64\n    fn m(self) {}\n}\n",
        "fn f(t: T?) { t?.m() }",
        "(if-some #1 t#0 (block (wrap (call T.m #1))) (block None))",
    );
}

#[test]
fn lowers_safe_method_with_an_argument() {
    f_contains(
        C,
        "fn f(t: T?) -> i64? { t?.g(1) }",
        "(if-some #1 t#0 (block (wrap (call T.g #1 1))) (block None))",
    );
}

#[test]
fn lowers_coalesce() {
    f_contains(
        C,
        "fn f(x: i64?) -> i64 { x ?? 0 }",
        "(if-some #1 x#0 (block #1) (block 0))",
    );
}

#[test]
fn coalesce_with_optional_right() {
    f_contains(
        C,
        "fn f(x: i64?, y: i64?) -> i64? { x ?? y }",
        "(if-some #2 x#0 (block (wrap #2)) (block y#1))",
    );
}

/// A bare `None` on the right takes the left side's type.
#[test]
fn coalesce_with_none_right() {
    f_contains(
        C,
        "fn f(x: i64?) -> i64? { x ?? None }",
        "(if-some #1 x#0 (block (wrap #1)) (block None))",
    );
}

#[test]
fn coalesce_with_none_in_an_if() {
    clean(&format!(
        "{C}fn f(x: i64?, c: bool) -> i64? {{ x ?? if c {{ None }} else {{ 1 }} }}\nfn main() {{}}"
    ));
}

/// `x ?? (y ?? 0)` is an `i64`, which the return type checks.
#[test]
fn coalesce_chain_is_not_optional() {
    clean(&format!(
        "{C}fn f(x: i64?, y: i64?) -> i64 {{ x ?? y ?? 0 }}\nfn main() {{}}"
    ));
}

#[test]
fn equal_wraps_the_plain_side() {
    f_contains(
        C,
        "fn f(a: i64?, b: i64) -> bool { a == b }",
        "(== a#0 (wrap b#1))",
    );
}

/// A bare `None` on the left takes the type of the right side.
#[test]
fn none_on_the_left_takes_the_other_type() {
    f_contains(C, "fn f(t: T?) -> bool { None != t }", "(!= None t#0)");
}

#[test]
fn is_wraps_the_plain_side() {
    f_contains(
        C,
        "fn f(a: T, b: T?) -> bool { a is b }",
        "(is (wrap a#0) b#1)",
    );
}

#[test]
fn spills_is() {
    f_contains(
        C,
        "fn make() -> T { T(v: 0, o: None) }\nfn f(c: bool) -> bool {\n    make() is if c { return false } else { make() }\n}",
        "(block (let #1 (call make)) (let #2 (if c#0 (block (return false)) (block (call make)))) (is #1 #2))",
    );
}

#[test]
fn equal_should_spill_a_counted_operand_before_an_exit() {
    // A `string` is counted, as the class this row once compared.
    f_contains(
        C,
        "fn make() -> string { \"a\" }\nfn f(c: bool) -> bool {\n    make() == if c { return false } else { make() }\n}",
        "(block (let #1 (call make)) (let #2 (if c#0 (block (return false)) (block (call make)))) (== #1 #2))",
    );
}

/// `print` of an `if` with no value is reported at the argument, and a bad argument count on the
/// whole call; an object and an array print.
#[test]
fn print_should_report_a_value_at_the_argument_and_a_count_on_the_call() {
    codes(
        "struct P {\n    x: i64\n}\nfn main() {\n    print(P(x: 1))\n    print(if true { 1 })\n    print([1])\n    print(1, 2)\n}",
        &[(Code::NoValue, (6, 11)), (Code::PrintArgument, (8, 5))],
    );
}

/// Two members of the same kind are "defined twice"; a method and a field of one name name the
/// first one's kind.
#[test]
fn duplicate_member_of_the_same_kind() {
    diagnostic(
        "class A {\n    fn x(self) {}\n    fn x(self) {}\n}\nfn main() {}",
        Code::DefinedTwice,
        (3, 8, "x"),
        &[(2, 8)],
    );
    diagnostic(
        "class A {\n    x: i64\n    x: i64\n}\nfn main() {}",
        Code::DefinedTwice,
        (3, 5, "x"),
        &[(2, 5)],
    );
}

#[test]
fn a_unit_branch_beside_a_value_should_report_no_value() {
    for (src, column) in [
        (
            "fn nothing() {}\nfn main() { let y: i64 = if true { 1 } else { nothing() } }",
            47,
        ),
        (
            "fn nothing() {}\nfn main() { let y: i64 = if true { nothing() } else { 1 } }",
            36,
        ),
        // Without a type expected, the branch with no value is still the one named.
        (
            "fn nothing() {}\nfn main() { let x = if true { nothing() } else { 1 } }",
            31,
        ),
    ] {
        let d = diagnostic_row(src, src, Code::NoValue, (2, column, "nothing()"), &[(1, 4)]);
        assert!(unit_values::names_a_call(&d), "{src}");
    }
}

/// Branches of two other types still report a mismatch.
#[test]
fn value_branches_of_two_types_should_report_a_mismatch() {
    codes(
        "fn main() { let x = if true { 1 } else { false } }",
        &[(Code::Mismatch, (1, 21))],
    );
}

#[test]
fn if_with_two_never_branches_never_produces_a_value() {
    codes(
        "fn f(c: bool) -> i64 {\n    let z = if c { return 1 } else { return 2 }\n    z\n}\nfn main() {}",
        &[(Code::NoValue, (2, 13))],
    );
}

#[test]
fn assigning_to_a_function_names_it() {
    for src in [
        "fn one() {}\nfn main() { one = 2 }",
        "fn one() {}\nfn main() { one += 2 }",
        "fn one() {}\nfn main() { one[0] = 2 }",
    ] {
        diagnostic(src, Code::AssignToFunction, (2, 13, "one"), &[]);
    }
}

/// A local that shadows a function is assigned, not reported.
#[test]
fn local_shadowing_a_function_is_assignable() {
    clean("fn one() {}\nfn main() {\n    let mut one = 1\n    one = 2\n    one += 1\n}");
}

/// The one diagnostic of `src` is `code` at `pos`, with one unsafe fix that replaces its text with
/// `candidate`; applying it parses and leaves no diagnostic of `code`.
fn suggests(src: &str, code: Code, pos: (usize, usize, &str), candidate: &str) {
    let d = diagnostic(src, code, pos, &[]);
    let edit = (pos.0, pos.1, pos.2, candidate.to_owned());
    assert_eq!(fixes(src, &d), [(false, vec![edit])], "{src}");
    let result = applied(src, &d);
    let left: Vec<_> = diags(&result).iter().map(Diagnostic::code).collect();
    assert!(!left.contains(&code), "{result}: {left:?}");
}

/// The one diagnostic of `src` is `code` at `pos`, and has no fix.
fn suggests_nothing(src: &str, code: Code, pos: (usize, usize, &str)) {
    let d = diagnostic(src, code, pos, &[]);
    assert!(d.fixes().is_empty(), "{src}: {d:?}");
}

#[test]
fn missing_function_suggests_the_closest() {
    let src =
        "fn total(xs: [i64]) -> i64 { 0 }\nfn main() {\n    let xs = [1]\n    print(totl(xs))\n}";
    suggests(src, Code::FunctionNotFound, (4, 11, "totl"), "total");
}

#[test]
fn missing_function_should_suggest_a_class_a_builtin_or_a_conversion() {
    for (name, candidate) in [
        ("prnt", "print"),
        ("pnic", "panic"),
        ("i6", "i16"),
        ("u", "u8"),
    ] {
        let src = format!(
            "class Tree {{\n    value: i64\n}}\nfn main() {{\n    let t = 1\n    {name}(t)\n}}"
        );
        suggests(&src, Code::FunctionNotFound, (6, 5, name), candidate);
    }
}

#[test]
fn class_candidate_is_named_a_class() {
    let src = "class Tree {\n    value: i64\n}\nfn main() {\n    let t = Trea(value: 1)\n    print(t.value)\n}";
    suggests(src, Code::FunctionNotFound, (5, 13, "Trea"), "Tree");
}

#[test]
fn missing_binding_suggests_the_closest_open_binding() {
    suggests(
        "fn main() {\n    let total = 1\n    print(totl)\n}",
        Code::BindingNotFound,
        (3, 11, "totl"),
        "total",
    );
    // A parameter, and a binding of an enclosing block, are open.
    suggests(
        "fn f(count: i64) {\n    let total = 1\n    if true {\n        print(totl)\n    }\n}\nfn main() {}",
        Code::BindingNotFound,
        (4, 15, "totl"),
        "total",
    );
    suggests(
        "fn f(count: i64) {\n    let total = 1\n    if true {\n        print(cont)\n    }\n}\nfn main() {}",
        Code::BindingNotFound,
        (4, 15, "cont"),
        "count",
    );
}

#[test]
fn a_binding_that_left_scope_is_not_a_candidate() {
    suggests_nothing(
        "fn main() {\n    if true {\n        let total = 1\n    }\n    print(totl)\n}",
        Code::BindingNotFound,
        (5, 11, "totl"),
    );
}

#[test]
fn assigning_to_a_missing_binding_suggests_the_closest() {
    suggests(
        "fn main() {\n    let mut total = 1\n    totl = 2\n    print(total)\n}",
        Code::BindingNotFound,
        (3, 5, "totl"),
        "total",
    );
}

#[test]
fn missing_type_suggests_the_closest() {
    for (ty, candidate) in [
        ("Bukcet", "Bucket"),
        ("bol", "bool"),
        ("i6", "i64"),
        ("u", "u8"),
    ] {
        let src = format!("class Bucket {{\n    n: i64\n}}\nfn f(b: {ty}) {{}}\nfn main() {{}}");
        suggests(&src, Code::UnknownType, (4, 9, ty), candidate);
    }
}

#[test]
fn missing_type_inside_an_array_or_optional_suggests_the_closest() {
    suggests(
        "class Bucket {\n    n: i64\n}\nfn f(b: [Bukcet]) {}\nfn main() {}",
        Code::UnknownType,
        (4, 10, "Bukcet"),
        "Bucket",
    );
    suggests(
        "class Bucket {\n    n: i64\n}\nfn f(b: Bukcet?) {}\nfn main() {}",
        Code::UnknownType,
        (4, 9, "Bukcet"),
        "Bucket",
    );
}

#[test]
fn missing_field_suggests_the_closest() {
    suggests(
        "class Point {\n    depth: i64\n    height: i64\n}\nfn main() {\n    let p = Point(depth: 1, height: 2)\n    print(p.dept)\n}",
        Code::NoMember,
        (7, 13, "dept"),
        "depth",
    );
}

#[test]
fn missing_constructor_label_suggests_the_closest_field() {
    suggests(
        "class Point {\n    depth: i64\n}\nfn main() {\n    let p = Point(dept: 1)\n    print(p.depth)\n}",
        Code::NoMember,
        (5, 19, "dept"),
        "depth",
    );
}

#[test]
fn missing_method_suggests_the_closest() {
    suggests(
        "class Point {\n    x: i64\n    fn norm(self) -> i64 { 1 }\n}\nfn main() {\n    let p = Point(x: 1)\n    print(p.nrm())\n}",
        Code::NoMember,
        (7, 13, "nrm"),
        "norm",
    );
}

#[test]
fn a_missing_array_method_should_suggest_the_closest_name() {
    with_prelude();
    for (name, candidate) in [("lenn", "len"), ("sm", "sum"), ("contain", "contains")] {
        let src = format!("fn main() {{\n    let xs = [1, 2]\n    print(xs.{name}(1))\n}}");
        suggests(&src, Code::NoMember, (3, 14, name), candidate);
    }
}

#[test]
fn a_field_suggests_no_method_and_a_method_no_field() {
    let class = "class Point {\n    depth: i64\n    fn norm(self) -> i64 { 1 }\n}\nfn main() {\n    let p = Point(depth: 1)\n";
    // `dept` is close to the field `depth`, but is called, so only methods are candidates.
    suggests_nothing(
        &format!("{class}    print(p.dept())\n}}"),
        Code::NoMember,
        (7, 13, "dept"),
    );
    suggests_nothing(
        &format!("{class}    print(p.nrm)\n}}"),
        Code::NoMember,
        (7, 13, "nrm"),
    );
}

#[test]
fn no_suggestion_when_nothing_is_close() {
    let class = "class Point {\n    depth: i64\n}\n";
    for (src, code, pos) in [
        (
            "fn total() {}\nfn main() {\n    print(sum(1))\n}".to_owned(),
            Code::FunctionNotFound,
            (3, 11, "sum"),
        ),
        (
            "fn main() {\n    let total = 1\n    print(price)\n}".to_owned(),
            Code::BindingNotFound,
            (3, 11, "price"),
        ),
        (
            format!("{class}fn f(p: Number) {{}}\nfn main() {{}}"),
            Code::UnknownType,
            (4, 9, "Number"),
        ),
        (
            format!("{class}fn main() {{\n    let p = Point(depth: 1)\n    print(p.height)\n}}"),
            Code::NoMember,
            (6, 13, "height"),
        ),
        (
            "fn main() {\n    let xs = [1]\n    print(xs.count())\n}".to_owned(),
            Code::NoMember,
            (3, 14, "count"),
        ),
    ] {
        suggests_nothing(&src, code, pos);
    }
}

/// A member of a type that has none (an `i64`, or a field of an array) has nothing to suggest.
#[test]
fn members_of_a_memberless_type_suggest_nothing() {
    suggests_nothing(
        "fn main() {\n    let n = 1\n    print(n.lenn)\n}",
        Code::NoMember,
        (3, 13, "lenn"),
    );
    suggests_nothing(
        "fn main() {\n    let xs = [1]\n    print(xs.summ)\n}",
        Code::NoMember,
        (3, 14, "summ"),
    );
}

/// Review Focus 5: a function is never offered for a binding, nor a binding for a function.
#[test]
fn suggestions_keep_to_their_kind() {
    suggests_nothing(
        "fn main() {\n    let total = 1\n    totl()\n}",
        Code::FunctionNotFound,
        (3, 5, "totl"),
    );
    suggests_nothing(
        "fn total() {}\nfn main() {\n    print(totl)\n}",
        Code::BindingNotFound,
        (3, 11, "totl"),
    );
}

#[test]
fn with_body_should_restore_the_outer_body() {
    let src = "";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    checker.body.ret = Some(Type::I64);
    let (inner, finished) = checker.with_body(Body::default(), |c| {
        assert_eq!(c.body.ret, None);
        c.body.ret = Some(Type::BOOL);
        c.body.ret
    });
    assert_eq!(inner, Some(Type::BOOL));
    assert_eq!(finished.ret, Some(Type::BOOL));
    assert_eq!(checker.body.ret, Some(Type::I64));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "with_body must enclose with_table")]
fn with_body_inside_active_table_should_panic() {
    struct UnitWriteBack;
    impl WriteBack for UnitWriteBack {
        fn each_root_mut(&mut self, _f: &mut impl FnMut(&mut tir::Expr)) {}
        fn each_type_mut(&mut self, _f: &mut impl FnMut(&mut Type)) {}
    }
    let src = "";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    drop(checker.with_body_table(Body::default(), |c| {
        drop(c.with_body(Body::default(), |_| {}));
        UnitWriteBack
    }));
}

#[test]
fn with_body_table_should_normalize_expr_assoc() {
    let src = "\
interface Source {
    type Item
}
struct Box {}
extend Box: Source {
    type Item = string
}
struct Pair<A, B> {
    a: A
    b: B
}
fn main() {}
";
    let program = parse_ok(src);
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    let Some(Declared::Known(source)) = checker.names.interface(Symbol::intern("Source")) else {
        panic!("Source should be an interface");
    };
    let Some(Declared::Known(box_id)) = checker.names.struct_id(Symbol::intern("Box")) else {
        panic!("Box should be a struct");
    };
    let Some(Declared::Known(pair_id)) = checker.names.struct_id(Symbol::intern("Pair")) else {
        panic!("Pair should be a struct");
    };
    let box_ty = Type::intern(TypeKind::Struct(box_id, TypeArgs::NONE));
    let assoc_ty = Type::intern(TypeKind::Assoc(box_ty, source, TypeArgs::NONE, 0));
    let (expr, _) = checker.with_body_table(Body::default(), |c| {
        let open = c.table.fresh(infer::Kind::Int, Span::new(0, 1));
        let pair_ty = Type::intern(TypeKind::Struct(
            pair_id,
            TypeArgs::intern(&[assoc_ty, open]),
        ));
        tir::Expr::new(tir::ExprKind::Unit, pair_ty, Span::new(0, 1))
    });
    let expected = Type::intern(TypeKind::Struct(
        pair_id,
        TypeArgs::intern(&[Type::STRING, Type::I64]),
    ));
    assert_eq!(expr.ty, expected);
}
