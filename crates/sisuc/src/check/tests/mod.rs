use std::sync::OnceLock;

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
mod arrays;
mod assoc_bindings;
mod attributes;
mod bitwise;
mod byte_literals;
mod cases;
mod chars;
mod closures;
mod conformances;
mod constants;
mod conversions;
mod dot_variant;
mod enums;
mod extend;
mod fail;
mod failed_bounds;
mod failed_branches;
mod failed_calls;
mod floats;
mod for_loops;
mod function_values;
mod generics;
mod integer_literals;
pub(crate) mod interfaces;
mod is_pattern;
mod iterators;
pub(super) mod joins;
mod let_chains;
mod let_else;
pub(super) mod let_inference;
mod let_open;
mod loop_condition;
mod moves;
mod mut_args;
mod mut_self;
mod names;
mod no_copy;
mod no_value;
mod numeric_ops;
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
mod results;
mod shadowing;
mod strings;
mod structs;
mod u8;
mod unit_values;
mod unused;
mod unused_names;

/// The `PARAM_STEPS` that checking `LANG_SOURCE` and `HIDDEN_SOURCE` takes.
/// `LANG_SOURCE` takes 38 steps: `Display` (3), `Eq` (3), `Ord` (4), `NoCopy` (2),
/// `Iterator` (3), `Iterable` (6), `Error` (5), `Convert<T>` (6), and `Range<T>` (6).
/// Each interface uses 2 base steps for `Self`, and `Range<T>` uses 1 base step for `T`.
/// `HIDDEN_SOURCE` takes 334 steps across `$ArrayIter<T>`, `$MapIter<U, T, I>`,
/// `$FilterIter<T, I>`, `$TakeIter<T, I>`, `$TakeWhileIter<T, I>`, `$FilterSomeIter<T, I>`,
/// `extend Iterable`, `[T]: Iterable`, `Range<i64>: Iterator`, and `Range<T>: Display`.
/// Total: 38 + 334 = 372.
const LANG_PARAM_STEPS: usize = 372;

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
    static EMPTY_PRELUDE: OnceLock<PreludeProgram> = OnceLock::new();
    static STD_PRELUDE: OnceLock<PreludeProgram> = OnceLock::new();
    let owned;
    let prelude = match PRELUDE.get() {
        None => EMPTY_PRELUDE.get_or_init(|| prelude_program("")),
        Some(text) if text == PRELUDE_SOURCE => {
            STD_PRELUDE.get_or_init(|| prelude_program(PRELUDE_SOURCE))
        }
        Some(text) => {
            owned = prelude_program(text);
            &owned
        }
    };
    let (program, mut ds) = check(&parse_ok(src), prelude, src, &[]);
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
    let program = program.expect("no errors");
    let full = program.to_string();
    let hidden_prefix = [
        "(struct Range ",
        "(struct $ArrayIter ",
        "(struct $MapIter ",
        "(struct $FilterIter ",
        "(struct $TakeIter ",
        "(struct $TakeWhileIter ",
        "(struct $FilterSomeIter ",
        "(fn $ArrayIter",
        "(fn $MapIter",
        "(fn $FilterIter",
        "(fn $TakeIter",
        "(fn $TakeWhileIter",
        "(fn $FilterSomeIter",
        "(fn Self.source ",
        "(fn Self.Iterable.",
        "(fn [T].Iterable.",
        "(fn Range<",
    ];
    full.lines()
        .filter(|line| !hidden_prefix.iter().any(|p| line.starts_with(p)))
        .collect::<Vec<_>>()
        .join("\n")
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
fn missing_main() {
    let src = "fn f() {}";
    diagnostic(src, Code::NoMain, (1, 1, ""), &[]);
    assert_eq!(diags(src)[0].span(), Span::new(0, 0));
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

#[test]
fn block_scope_ends() {
    let printed = lowered(
        "fn main() {\n    let y = 1\n    let x = { let y = 2\n y }\n    print(y)\n    print(x)\n}",
    );
    assert!(printed.contains("(print y#0) (print x#2)"), "{printed}");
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
pub(super) const ROW_ITEMS: &str = "fn pick<T>(a: T, b: T) {}\nfn id<T>(x: T) -> T { x }\nfn foo<T>(xs: [T?]) {}\nstruct Cell<T> {\n    v: T\n}\nstruct Bx {\n    fn wrap<T>(self, v: T) -> T { v }\n}\nenum R<T> {\n    A(T)\n}\n";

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
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\nfn mk2<X>() -> Two<X, bool> { panic(\"no\") }\n\nfn main() {\n    let y: i64 = {\n        return\n        mk2()\n    }\n    print(y)\n}\n";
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
fn loop_with_bare_break_should_have_unit_type() {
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
    assert_near_linear(steps(20), steps(40), steps(60));
}

#[test]
fn never_value_beside_bare_break_is_unit() {
    let src = "fn f(c: bool) {\n    loop {\n        if c { break }\n        break panic(\"x\")\n    }\n}\nfn main() {}";
    assert_eq!(loop_type(src), Type::UNIT);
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
    let head = "fn main() {\n    let na = \"abc\"\n";
    let fixes = fixed_sources(
        &format!("{head}    na: loop {{ break nb.len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes, Vec::<String>::new());
    // The fix replaces a parenthesized name with its parentheses, so it starts the value too.
    let fixes = fixed_sources(
        &format!("{head}    na: loop {{ break (nb).len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes, Vec::<String>::new());
    // Another binding is offered in its place.
    let fixes = fixed_sources(
        &format!("{head}    let nc = \"abc\"\n    na: loop {{ break nb.len() }}\n}}"),
        Code::BindingNotFound,
    );
    assert_eq!(fixes.len(), 1);
    assert!(fixes[0].contains("break nc.len()"), "{fixes:?}");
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
    let head = "fn main() {\n    let na = \"abc\"\n    ma: loop { ";
    for value in ["break ma nb.len()", "break (nb).len()"] {
        let fixes = fixed_sources(&format!("{head}{value} }}\n}}"), Code::BindingNotFound);
        assert_eq!(fixes.len(), 1, "{value}");
    }
    // A name that is not a label stays offered.
    let src = "fn main() {\n    let na = \"abc\"\n    loop { break nb.len() }\n}";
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
    let n = "fn main() {\n    let na = \"abc\"\n";
    let enum_ = "enum E {\n    Red\n    Blue\n}\nfn main() {\n";
    let foo = "fn foo(x: i64) -> i64 { x }\nfn main() {\n";
    for (src, code) in [
        // A label name later in the value, and a labeled `break`.
        (
            format!("{n}    na: loop {{ break 0 * nb.len() }}\n}}"),
            Code::BindingNotFound,
        ),
        (
            format!("{n}    na: loop {{ ma: loop {{ break ma nb.len() }} }}\n}}"),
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
fn body_without_value_should_report_at_closing_brace() {
    let src = "fn f() -> i64 {\n    let x = 1\n}\nfn main() {}";
    codes(src, &[(Code::BodyHasNoValue, (3, 1))]);
    assert_eq!(diags(src)[0].span(), Span::new(30, 31));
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
fn assign_to_let_should_offer_safe_mut_fix() {
    let src = "fn main() {\n    let n = 0\n    n = 1\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (3, 5, "n = 1"), &[(2, 9)]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(2, 9, "", "mut ".to_string())])]
    );
    fix_removes_its_code(src, &d);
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
fn param_assignment_should_have_help_and_no_fix() {
    let src = "fn f(n: i64) { n = 1 }\nfn main() {}";
    let d = diagnostic(src, Code::AssignToImmutable, (1, 16, "n = 1"), &[(1, 6)]);
    assert!(d.help().is_some());
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn for_variable_assignment_should_have_no_fix() {
    let src = "fn main() {\n    for i in 0..3 { i = 1 }\n}";
    let d = diagnostic(src, Code::AssignToImmutable, (2, 21, "i = 1"), &[(2, 9)]);
    assert_eq!(d.help(), None);
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn two_assignments_should_offer_the_same_edit() {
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
fn a_class_defined_twice_should_give_only_its_own_error() {
    let src = "struct X {\n    a: i64\n}\nstruct X {\n    a: bool\n}\nfn main() { X(a: true) }";
    codes(src, &[(Code::DefinedTwice, (4, 8))]);
    let secondary: Vec<_> = diags(src)[0]
        .secondary()
        .iter()
        .map(|(span, _)| at(src, *span))
        .collect();
    assert_eq!(secondary, [(1, 8)]);
}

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
                "struct D {{\n    a: [i64]\n    c: D?\n}}\nfn main() {{\n    let x = {}None{}\n    print(x.c == None)\n}}",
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

/// A struct of `n` fields and a generic method `g`. Its `main` makes one value `c`. Then it runs
/// the statement `statement(i)` for each `i` below `n`.
fn field_program(n: usize, statement: impl Fn(usize) -> String) -> String {
    let lines = |line: &dyn Fn(usize) -> String| (0..n).map(line).collect::<Vec<_>>().concat();
    let fields = lines(&|i| format!("    f{i}: i64\n"));
    let labels = (0..n)
        .map(|i| format!("f{i}: 0"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = lines(&|i| format!("    {}\n", statement(i)));
    format!(
        "struct C {{\n{fields}    fn g<T>(self) {{}}\n}}\nfn main() {{\n    let mut c = C({labels})\n{body}}}\n"
    )
}

/// How many calls of the field lookup helper happened while `src` was checked.
fn field_lookups(src: &str) -> usize {
    FIELD_LOOKUPS.set(0);
    assert!(checked("fn main() {}").0.is_some());
    let base = FIELD_LOOKUPS.get();
    FIELD_LOOKUPS.set(0);
    assert!(checked(src).0.is_some(), "{src}");
    FIELD_LOOKUPS.get() - base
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
    assert!(checked("fn main() {}").0.is_some());
    let base = FIELD_LOOKUPS.get();
    FIELD_LOOKUPS.set(0);
    assert!(checked(&src).0.is_none());
    assert_eq!(FIELD_LOOKUPS.get() - base, 64);
}

#[test]
fn constructor_missing_label_should_be_reported() {
    let src = "struct P {\n    x: i64\n}\nfn main() { P(1) }";
    let d = diagnostic(src, Code::ArgumentNeedsLabel, (4, 15, "1"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(4, 15, "", "x: ".to_owned())])]
    );
    fix_removes_its_code(src, &d);
    // The label is the field at the argument's position.
    let src = "struct P {\n    x: i64\n    y: bool\n}\nfn main() { P(x: 1, true) }";
    let d = diagnostic(src, Code::ArgumentNeedsLabel, (5, 21, "true"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(5, 21, "", "y: ".to_owned())])]
    );
    fix_removes_its_code(src, &d);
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
fn a_field_called_as_a_method_should_get_a_safe_fix() {
    let src = "struct P {\n    x: i64\n}\nfn main() {\n    let p = P(x: 1)\n    print(p.x())\n}";
    let d = diagnostic(src, Code::FieldNotMethod, (6, 13, "x"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(6, 14, "()", String::new())])]);
    fix_removes_its_code(src, &d);
}

#[test]
fn method_read_as_field_should_be_reported() {
    let src = "struct P {\n    fn m(self) -> i64 { 1 }\n}\nfn main() {\n    let p = P()\n    print(p.m)\n}";
    let d = diagnostic(src, Code::MethodNotField, (6, 13, "m"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(6, 14, "", "()".to_owned())])]);
    fix_removes_its_code(src, &d);
}

/// A method that takes arguments needs more than `()`, so the fix is unsafe.
#[test]
fn method_with_arguments_read_as_field_should_be_reported() {
    let src = "struct P {\n    fn m(self, a: i64) -> i64 { a }\n}\nfn main() {\n    let p = P()\n    print(p.m)\n}";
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
fn method_as_assignment_target_should_have_no_fix() {
    for (stmt, at) in [
        ("p.m = 1", (6, 7, "m")),
        ("p.m += 1", (6, 7, "m")),
        ("p.m[0] = 1", (6, 7, "m")),
        ("xs.len = 1", (6, 8, "len")),
        ("xs.len += 1", (6, 8, "len")),
    ] {
        let src = format!(
            "struct P {{\n    v: i64\n    fn m(self) -> P {{ self }}\n}}\nfn f(p: P, xs: [i64]) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let d = diagnostic(&src, Code::MethodNotField, at, &[]);
        assert!(d.fixes().is_empty(), "{stmt}: {d:?}");
    }
}

/// A method read on the way to a field that is assigned is a value, so `()` fits there.
#[test]
fn method_in_an_assignment_target_chain_should_have_a_fix() {
    let src = "struct P {\n    v: i64\n    fn m(self) -> P {\n        self\n    }\n}\nfn f(mut p: P) {\n    p.m.v = 1\n}\nfn main() {}";
    let d = diagnostic(src, Code::MethodNotField, (8, 7, "m"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(8, 8, "", "()".to_owned())])]);
    fix_removes_its_code(src, &d);
}

/// The fix is safe when the arguments fit the method as a call `receiver.method(args)` checks
/// them, the receiver's type arguments included; a name that is no method of the receiver stays
/// a missing function.
#[test]
fn method_as_function_should_offer_the_method_call_for_a_class_and_an_enum() {
    let class = "struct P {\n    fn add(self, by: i64) -> i64 { by }\n}\nfn main() {\n    let p = P()\n    print(CALL)\n}";
    let optional = "struct P {\n    fn add(self, by: i64?) -> i64 { 1 }\n}\nfn main() {\n    let p = P()\n    print(add(p, 1))\n}";
    let own = "struct P {\n    fn same<U>(self, u: U) -> U { u }\n}\nfn main() {\n    let p = P()\n    print(same(p, None))\n}";
    let generic = "struct B<T> {\n    v: T\n    fn FN\n}\nfn main() {\n    CALL\n}";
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
            "struct P {{\n    fn add(self, by: i64) -> i64 {{ by }}\n}}\nfn f(xs: [i64], p: P, q: P?){ret} {{\n    {body}\n}}\nfn main() {{}}"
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
    let head = "struct Name {}\nstruct P {\n    fn name(self) {}\n    fn add(self, k: i64) -> i64 { k }\n    fn go(self) {\n        ";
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
    let generic = "struct B<T> {\n    v: T\n    fn put(self, x: T) {}\n    fn go(self, x: T) {\n        CALL\n    }\n}\nfn main() {}";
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
    let head = "struct P {\n    fn pick(self, p: P?) -> i64 { 0 }\n    fn merge(self, o: P) -> i64 { 0 }\n    fn max(self, k: f64) -> f64 { k }\n    fn len(self, xs: [u8]) -> i64 { 0 }\n    fn sum(self, xs: [f64]) -> f64 { 0.0 }\n    fn go(self, other: P, p: P?, a: f64, b: f64, x: i64) {\n        print(";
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
    let own = "struct P {\n    fn same<U>(self, u: U) -> U { u }\n    fn go(self) {\n        same(1)\n    }\n}\nfn main() {}";
    let (safe, fixed) = method_fix(own, (4, 9, "same"));
    assert!(!safe);
    assert_eq!(fixed, own.replace("same(1)", "self.same(1)"));
}

/// An optional receiver whose payload has the method points to `?.`. The fix is never safe,
/// even when the call would check, as `?.` skips the call on `None`.
#[test]
fn method_as_function_should_offer_question_dot_for_an_optional_receiver() {
    let head = "struct P {\n    fn name(self) {}\n    fn add(self, k: i64) -> i64 { k }\n}\nenum S {\n    A\n    fn size(self) -> i64 { 1 }\n}\nfn main() {\n    let p: P? = P()\n    let q: P? = None\n    let s: S? = S.A\n    let xs: [i64]? = [1]\n    let x: f64? = 4.0\n    ";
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
    let src = "struct P {\n    fn name(self) {}\n    fn go(self, q: P, r: P?) {\n        CALL\n    }\n}\nfn main() {}";
    for (call, fixed, safe) in [
        ("name(q)", "q.name()", true),
        ("name(r)", "r?.name()", false),
    ] {
        let (found, fixed_src) = method_fix(&src.replace("CALL", call), (4, 9, "name"));
        assert_eq!(found, safe, "{call}");
        assert_eq!(fixed_src, src.replace("CALL", fixed), "{call}");
    }
}

/// The printed `g` function, once `g`'s source sits between the spill tests' shared classes
/// and functions and an empty `main`.
fn printed_g(g: &str) -> String {
    let src = format!(
        "struct B {{ s: string }}\nstruct P {{\n    b: B\n    n: i64\n}}\nfn make() -> B {{ B(s: \"\") }}\nfn f(b: B, n: i64) {{}}\n{g}\nfn main() {{}}"
    );
    lowered(&src)
        .lines()
        .find(|line| line.starts_with("(fn g "))
        .expect("`g` is lowered")
        .to_owned()
}

#[test]
fn later_assignment_operand_should_not_spill() {
    // An assignment is not an exit, so `make()` is not spilled around the `if`.
    assert_eq!(
        printed_g(
            "fn g(c: bool, mut p: P) {\n    f(make(), if c {\n        p.b = make()\n        1\n    } else {\n        2\n    })\n}"
        ),
        "(fn g ((c#0 bool) (mut p#1 P)) unit (block (call f (call make) (if c#0 (block (= (. p#1 b) (call make)) 1) (block 2)))))"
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
fn constructor_argument_should_spill_before_exit() {
    assert_eq!(
        printed_g(
            "fn g(c: bool) -> P {\n    P(b: make(), n: if c { return P(b: B(s: \"\"), n: 0) } else { 1 })\n}"
        ),
        "(fn g ((c#0 bool)) P (block (block (let #1 (call make)) (let #2 (if c#0 (block (return (struct P (struct B \"\") 0))) (block 1))) (struct P #1 #2))))"
    );
}

#[test]
fn field_assignment_base_should_lower_on_struct_param() {
    assert_eq!(
        printed_g(
            "fn g(c: bool, mut p: P) {\n    loop {\n        p.b = if c { break } else { make() }\n    }\n}"
        ),
        "(fn g ((c#0 bool) (mut p#1 P)) unit (block (loop (block (= (. p#1 b) (if c#0 (block (break)) (block (call make))))))))"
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
fn method_receiver_should_spill_before_exit() {
    assert_eq!(
        printed_g(
            "struct Q {\n    s: string\n    fn m(self, n: i64) {}\n}\nfn q() -> Q { Q(s: \"\") }\nfn g(c: bool) -> i64 {\n    q().m(if c { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool)) i64 (block (block (let #1 (call q)) (let #2 (if c#0 (block (return 0)) (block 1))) (call Q.m #1 #2)) 2))"
    );
}

/// `a.f op= e` binds `a` as the assignment's base before `e` runs. The parameter `a` itself is
/// not bound first: `e` cannot change it.
#[test]
fn compound_field_assignment_should_lower_on_struct_param() {
    assert_eq!(
        printed_g(
            "struct Q {\n    k: i64\n    s: string\n}\nfn g(c: bool, mut q: Q) {\n    loop {\n        q.k += if c { break } else { 1 }\n    }\n}"
        ),
        "(fn g ((c#0 bool) (mut q#1 Q)) unit (block (loop (block (block (= (. q#1 k) (+ (. q#1 k) (if c#0 (block (break)) (block 1)))))))))"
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
fn if_let_should_spill_class_optional_before_exit() {
    assert_eq!(
        printed_g(
            "fn maybe() -> B? { None }\nfn h(b: B?, n: i64) {}\nfn g(c: bool, n: B?) -> i64 {\n    h(maybe(), if let x = n { return 0 } else { 1 })\n    2\n}"
        ),
        "(fn g ((c#0 bool) (n#1 B?)) i64 (block (block (let #3 (call maybe)) (let #4 (if (&& (let-some x#2 n#1)) (block (return 0)) (block 1))) (call h #3 #4)) 2))"
    );
}

/// The struct the optionals tests share: its `next` field is optional.
const T: &str = "struct T {\n    v: i64\n    next: T?\n}\n";

/// Asserts that `f`, lowered after `prefix` and before an empty `main`, prints `part`.
fn f_contains(prefix: &str, f: &str, part: &str) {
    let printed = lowered(&format!("{prefix}{f}\nfn main() {{}}"));
    assert!(printed.contains(part), "{printed}");
}

#[test]
fn dot_on_optional_should_report_may_be_none() {
    let src = "struct T {\n    v: i64\n}\nfn f(node: T?) -> i64? { node.v }\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (4, 26, "node"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(4, 30, ".", "?.".to_owned())])]
    );
    clean(&applied(src, &d));
}

/// The fix replaces the gap between any receiver and its member, for a field and a method.
#[test]
fn may_be_none_fix_should_follow_any_receiver() {
    let src = "struct N {\n    next: N?\n    fn m(self) -> i64 { 1 }\n}\nfn g() -> N? { None }\nfn f(n: N) {\n    let a = n.next.m()\n    let b = g() // here\n        .next\n}\nfn main() {}";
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

/// An assignment target can go through `?.`, so the fix of `m.v = 1` is `m?.v = 1`. Each row is a
/// statement in a body where `m` is an `N?`.
#[test]
fn may_be_none_in_an_assignment_target_should_offer_the_fix() {
    for stmt in ["m.v = 1", "m.v += 1", "m.get().v = 1"] {
        let src = format!(
            "struct N {{\n    v: i64\n    items: [i64]\n    o: i64?\n    fn get(self) -> N {{\n        self\n    }}\n}}\nfn f(m: N?) {{\n    {stmt}\n}}\nfn main() {{}}"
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
        "struct N {\n    v: i64\n    o: N?\n}\nfn f(mut m: N?) {\n    m.o.v = 1\n}\nfn main() {}";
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
            "struct H {\n    xs: [i64]?\n}\nfn main() {\n    let mut h = H(xs: [1])\n    h.xs.push(2)\n}",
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
            "struct Bag {\n    items: [i64]\n}\nfn add(mut bag: Bag?) {\n    bag?.items.push(4)\n}\nfn main() {}",
            (5, 5, "bag?.items"),
            false,
            &[],
        ),
        (
            "optional array stored by the object of a `?.`",
            "struct H {\n    xs: [i64]?\n}\nfn add(mut h: H?) {\n    h?.xs.push(4)\n}\nfn main() {}",
            (5, 5, "h?.xs"),
            false,
            &[],
        ),
        (
            "array stored by an optional object",
            "struct H {\n    xs: [i64]\n}\nfn main() {\n    let mut h: H? = H(xs: [1])\n    h.xs.push(2)\n}",
            (6, 5, "h"),
            false,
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
            "struct N {{\n    v: i64\n    items: [i64]\n    o: i64?\n    fn get(self) -> N {{\n        self\n    }}\n}}\nfn f(m: N?) {{\n    {stmt}\n}}\nfn main() {{}}"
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
    let src = "struct N {\n    items: [i64]\n    o: N?\n}\nfn f(mut m: N?) {\n    m.o.items[0] = 1\n}\nfn main() {}";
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
        let n_param = if stmt.starts_with("n.rows") {
            "mut n: N"
        } else {
            "n: N"
        };
        let xs_param = if stmt.starts_with("xs[") {
            "mut xs: [N]"
        } else {
            "xs: [N]"
        };
        let src = format!(
            "struct N {{\n    v: i64\n    rows: [[i64]]\n    next: N?\n    fn at(self, i: i64) -> N {{\n        self\n    }}\n}}\nfn g(i: i64) -> N {{ N(v: i, rows: [], next: None) }}\nfn f({n_param}, {xs_param}) {{\n    {stmt}\n}}\nfn main() {{}}"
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
fn may_be_none_in_an_array_method_argument_of_a_target_should_keep_its_fix() {
    for stmt in [
        "nums.contains(n.next.v).v = 1",
        "nums.len(n.next.v).v = 1",
        "nums.nope(n.next.v).v = 1",
    ] {
        let src = format!(
            "struct N {{\n    v: i64\n    next: N?\n}}\nfn f(mut n: N, nums: [i64]) {{\n    {stmt}\n}}\nfn main() {{}}"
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
    let src = "struct N {\n    v: i64\n    next: N?\n    fn at(self, i: i64) -> N {\n        self\n    }\n}\nfn f(n: N) {\n    n.next.at(n.next.v).v = 1\n}\nfn main() {}";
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
    let src = "struct N {\n    v: i64\n    next: N?\n}\nfn f(mut n: N, k: N) {\n    n.next.next.v = 1\n    print(k.next.v)\n}\nfn main() {}";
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

/// Every position that expects a `T?` wraps a `T`.
#[test]
fn optional_positions_should_wrap_values() {
    let src = "fn g(x: T?) {}\nfn f(t: T) -> T? {\n    let a: T? = t\n    let mut b: T? = None\n    b = t\n    g(t)\n    let c = T(v: 1, next: t)\n    return t\n}";
    for part in [
        "(let a#1 (wrap t#0))",
        "(= b#2 (wrap t#0))",
        "(call g (wrap t#0))",
        "(struct T 1 (wrap t#0))",
        "(return (wrap t#0))",
    ] {
        f_contains(T, src, part);
    }
}

#[test]
fn else_if_let_should_lower_to_nested_if_clauses() {
    f_contains(
        T,
        "fn f(a: T?, b: T?) -> i64 {\n    if let x = a { x.v } else if let y = b { y.v } else { 0 }\n}",
        "(if (&& (let-some x#2 a#0)) (block (. x#2 v)) (block (if (&& (let-some y#3 b#1)) (block (. y#3 v)) (block 0))))",
    );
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
fn optional_return_should_wrap_a_struct_value() {
    f_contains(
        T,
        "fn f() -> T? { T(v: 1, next: None) }",
        "(block (wrap (struct T 1 None)))",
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
fn if_let_binding_beside_none_should_wrap_in_some() {
    f_contains(
        T,
        "fn f(n: T?) {\n    let y = if let x = n { x } else { None }\n}",
        "(let y#2 (if (&& (let-some x#1 n#0)) (block (wrap x#1)) (block None)))",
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
fn if_let_should_lower_to_if_clause() {
    f_contains(
        T,
        "fn f(n: T?) -> i64 {\n    if let x = n { x.v } else { 0 }\n}",
        "(if (&& (let-some x#1 n#0)) (block (. x#1 v)) (block 0))",
    );
}

#[test]
fn while_let_should_lower_to_loop_with_if_clause() {
    f_contains(
        T,
        "fn f(l: T?) -> i64 {\n    let mut n = 0\n    let mut node = l\n    while let x = node {\n        n += 1\n        node = x.next\n    }\n    n\n}",
        "(loop (block (if (&& (let-some x#3 node#2)) (block (= n#1 (+ n#1 1)) (= node#2 (. x#3 next))) (block (break)))))",
    );
}

#[test]
fn safe_call_on_non_optional_should_be_reported() {
    let src = "struct T {\n    v: i64\n}\nfn f(t: T) -> i64? { t?.v }\nfn main() {}";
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
fn safe_call_fix_should_replace_the_gap_for_each_receiver() {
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
            "struct T {{\n    v: i64\n    o: T?\n    fn get(self) -> i64 {{ self.v }}\n}}\nfn mk() -> T {{\n    T(v: 1, o: None)\n}}\nfn f(p: T, a: [T]) {{\n    let r = {expr}\n}}\nfn main() {{}}"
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
fn safe_chain_should_need_each_step() {
    let src = "struct A {\n    b: B\n}\nstruct B {\n    c: i64\n}\nfn f(a: A?) -> i64? { a?.b.c }\nfn main() {}";
    let d = diagnostic(src, Code::MayBeNone, (7, 23, "a?.b"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(7, 27, ".", "?.".to_owned())])]
    );
    clean(&applied(src, &d));
}

/// The struct the `?.`, `??` and `==` lowering tests share.
const C: &str = "struct U {}\nstruct T {\n    v: i64\n    o: U?\n    fn m(self) {}\n    fn g(self, x: i64) -> i64 { x }\n}\n";

#[test]
fn lowers_safe_field() {
    f_contains(
        C,
        "fn f(t: T?) -> i64? { t?.v }",
        "(if-some #1 t#0 (block (wrap (. #1 v))) (block None))",
    );
}

#[test]
fn safe_optional_field_should_not_be_wrapped() {
    f_contains(
        C,
        "fn f(t: T?) -> U? { t?.o }",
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
fn equal_should_spill_a_counted_operand_before_an_exit() {
    // A `string` is counted, as the class this row once compared.
    f_contains(
        C,
        "fn make() -> string { \"a\" }\nfn f(c: bool) -> bool {\n    make() == if c { return false } else { make() }\n}",
        "(block (let #1 (call make)) (let #2 (if c#0 (block (return false)) (block (call make)))) (== #1 #2))",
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
fn missing_function_should_suggest_a_type_builtin_or_conversion() {
    for (name, candidate) in [
        ("prnt", "print"),
        ("pnic", "panic"),
        ("i6", "i16"),
        ("u", "u8"),
    ] {
        let src = format!(
            "struct Tree {{\n    value: i64\n}}\nfn main() {{\n    let t = 1\n    {name}(t)\n}}"
        );
        suggests(&src, Code::FunctionNotFound, (6, 5, name), candidate);
    }
}

#[test]
fn missing_function_should_not_suggest_struct_for_unlabeled_call_or_language_struct() {
    suggests_nothing(
        "fn main() {\n    for i in range(3) {\n        print(i)\n    }\n}",
        Code::FunctionNotFound,
        (2, 14, "range"),
    );
    suggests_nothing(
        "fn main() {\n    let _ = range()\n}",
        Code::FunctionNotFound,
        (2, 13, "range"),
    );
    suggests_nothing(
        "struct Widget {\n    x: i64\n}\nfn main() {\n    let _ = widget(1)\n}",
        Code::FunctionNotFound,
        (5, 13, "widget"),
    );
    suggests(
        "struct Widget {\n    x: i64\n}\nfn main() {\n    let _ = widget(x: 1)\n}",
        Code::FunctionNotFound,
        (5, 13, "widget"),
        "Widget",
    );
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
fn assigning_to_a_missing_binding_suggests_the_closest() {
    suggests(
        "fn main() {\n    let mut total = 1\n    totl = 2\n    print(total)\n}",
        Code::BindingNotFound,
        (3, 5, "totl"),
        "total",
    );
}

#[test]
fn missing_type_should_suggest_the_closest() {
    for (ty, candidate) in [
        ("Bukcet", "Bucket"),
        ("bol", "bool"),
        ("i6", "i64"),
        ("u", "u8"),
    ] {
        let src = format!("struct Bucket {{\n    n: i64\n}}\nfn f(b: {ty}) {{}}\nfn main() {{}}");
        suggests(&src, Code::UnknownType, (4, 9, ty), candidate);
    }
}

#[test]
fn missing_type_inside_an_array_or_optional_should_suggest_the_closest() {
    suggests(
        "struct Bucket {\n    n: i64\n}\nfn f(b: [Bukcet]) {}\nfn main() {}",
        Code::UnknownType,
        (4, 10, "Bukcet"),
        "Bucket",
    );
    suggests(
        "struct Bucket {\n    n: i64\n}\nfn f(b: Bukcet?) {}\nfn main() {}",
        Code::UnknownType,
        (4, 9, "Bukcet"),
        "Bucket",
    );
}

#[test]
fn missing_field_should_suggest_the_closest() {
    suggests(
        "struct Point {\n    depth: i64\n    height: i64\n}\nfn main() {\n    let p = Point(depth: 1, height: 2)\n    print(p.dept)\n}",
        Code::NoMember,
        (7, 13, "dept"),
        "depth",
    );
}

#[test]
fn missing_constructor_label_should_suggest_the_closest_field() {
    suggests(
        "struct Point {\n    depth: i64\n}\nfn main() {\n    let p = Point(dept: 1)\n    print(p.depth)\n}",
        Code::NoMember,
        (5, 19, "dept"),
        "depth",
    );
}

#[test]
fn missing_method_should_suggest_the_closest() {
    suggests(
        "struct Point {\n    x: i64\n    fn norm(self) -> i64 { 1 }\n}\nfn main() {\n    let p = Point(x: 1)\n    print(p.nrm())\n}",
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
fn with_body_should_restore_the_outer_body() {
    let src = "";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    checker.body.state.ret = Some(Type::I64);
    let (inner, finished) = checker.with_body(Body::default(), |c| {
        assert_eq!(c.body.state.ret, None);
        c.body.state.ret = Some(Type::BOOL);
        c.body.state.ret
    });
    assert_eq!(inner, Some(Type::BOOL));
    assert_eq!(finished.state.ret, Some(Type::BOOL));
    assert_eq!(checker.body.state.ret, Some(Type::I64));
}

#[test]
fn with_expr_flags_should_restore_outer_flags_on_err() {
    let src = "fn main() {}";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    checker.body.hints.flags.indexed = false;
    checker.body.hints.flags.dropped_join = true;
    let res: Result<(), ()> = checker.with_expr_flags(
        |flags| {
            flags.indexed = true;
            flags.dropped_join = false;
        },
        |c| {
            assert!(c.body.hints.flags.indexed);
            assert!(!c.body.hints.flags.dropped_join);
            Err(())
        },
    );
    assert!(res.is_err());
    assert!(!checker.body.hints.flags.indexed);
    assert!(checker.body.hints.flags.dropped_join);
}

#[test]
fn table_state_restore_should_remove_rolled_back_deferred_move_only_reads() {
    // GIVEN a saved `TableState` mark before recording a deferred move-only read
    let mut state = TableState::default();
    let kept = Span::new(1, 2);
    state.deferred_move_only_reads.insert(kept);
    state.deferred_move_only_log.push(kept);
    let mark = state.take_for_speculation();
    let rolled_back = Span::new(3, 4);
    state.deferred_move_only_reads.insert(rolled_back);
    state.deferred_move_only_log.push(rolled_back);
    // WHEN `TableState::restore` rolls back to the saved mark
    state.restore(mark);
    // THEN only the post-mark span is removed from `deferred_move_only_reads`
    assert!(state.deferred_move_only_reads.contains(&kept));
    assert!(!state.deferred_move_only_reads.contains(&rolled_back));
    assert_eq!(state.deferred_move_only_log, vec![kept]);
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

#[test]
fn error_spans_should_keep_zero_width_errors_and_exclude_no_main() {
    let (_, e0011_ds) = crate::front_end::checked("struct FloatWrap<T> {\n    v\n}\nfn main() {}");
    assert_eq!(e0011_ds.len(), 1);
    assert_eq!(e0011_ds[0].code(), Code::Expected);
    assert_eq!(e0011_ds[0].span(), Span::new(27, 27));
    let zero_width_e0011 = e0011_ds.into_iter().next().expect("one E0011 diagnostic");

    let (_, no_main_ds) = checked("fn f() {}");
    assert_eq!(no_main_ds.len(), 1);
    assert_eq!(no_main_ds[0].code(), Code::NoMain);
    assert_eq!(no_main_ds[0].span(), Span::new(0, 0));
    let no_main = no_main_ds
        .into_iter()
        .next()
        .expect("one NoMain diagnostic");

    let zero_width_warning = reports::warning(Span::new(15, 15));
    assert_eq!(
        error_spans(&[
            zero_width_e0011.clone(),
            no_main.clone(),
            zero_width_warning.clone(),
        ]),
        vec![Span::new(27, 27)]
    );

    let unsorted = [
        zero_width_e0011,
        no_main,
        zero_width_warning,
        Diagnostic::for_test(Span::new(30, 30), &[], &[]),
        Diagnostic::for_test(Span::new(10, 12), &[], &[]),
        Diagnostic::for_test(Span::new(10, 10), &[], &[]),
    ];
    assert_eq!(
        error_spans(&unsorted),
        vec![
            Span::new(10, 12),
            Span::new(10, 10),
            Span::new(27, 27),
            Span::new(30, 30),
        ]
    );

    let spans = [Span::new(15, 15)];
    assert!(starts_in(&spans, Span::new(10, 20)));
    assert!(!starts_in(&spans, Span::new(20, 30)));
    assert!(!starts_in(&spans, Span::new(0, 15)));
}

#[test]
fn zero_width_parse_error_should_suppress_cascading_range_mismatch() {
    let src = "struct S {\n    v\n}\nfn main() {\n    let _ = \"a\".get(None)\n}";
    let (_, ds) = crate::front_end::checked(src);
    assert_eq!(errors(src, &ds), vec![(Code::Expected, (2, 6))]);
}

#[test]
fn error_spans_should_keep_unconditional_recursion_warning_for_no_main_and_outside_zero_width_error()
 {
    let rows = [
        (
            "no_main_at_offset_0, unchanged",
            "fn f() {\n    f()\n}",
            &[Code::NoMain, Code::UnconditionalRecursion][..],
        ),
        (
            "zero_width_error_before_function, unchanged",
            "struct S {\n    v\n}\nfn f() {\n    f()\n}\nfn main() {}",
            &[Code::Expected, Code::UnconditionalRecursion][..],
        ),
    ];
    for (name, src, expected) in rows {
        let (_, ds) = crate::front_end::checked(src);
        let found: Vec<Code> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(found, expected, "row `{name}`");
    }
}

#[test]
fn literal_negative_array_index_should_report_e0132_on_read_and_write() {
    let read_src = "struct Box { xs: [i64] }\nfn make() -> [i64] { [1, 2] }\nfn main() {\n    let a = [1, 2]\n    let b = Box(xs: [1, 2])\n    print(a[-1])\n    print(a[-(1)])\n    print(b.xs[-1])\n    print(make()[-2])\n    print(a[-9223372036854775808])\n}\n";
    let ds = diags(read_src);
    let positions: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(read_src, d.span())))
        .collect();
    assert_eq!(
        positions,
        [
            (Code::ForeignRange, (6, 13)),
            (Code::ForeignRange, (7, 13)),
            (Code::ForeignRange, (8, 16)),
            (Code::ForeignRange, (9, 18)),
            (Code::ForeignRange, (10, 13)),
        ]
    );
    assert!(ds.iter().all(|d| d.help().is_some()));

    let write_src = "fn main() {\n    let mut a = [1, 2]\n    a[-1] = 3\n    print(a[0])\n}\n";
    codes(write_src, &[(Code::ForeignRange, (3, 7))]);

    // Valid controls: `-0` is zero, and dynamic negative variables stay run-time checks.
    for valid in [
        "fn main() {\n    let a = [1, 2]\n    print(a[-0])\n}\n",
        "fn main() {\n    let a = [1, 2]\n    let i = -1\n    print(a[i])\n}\n",
    ] {
        assert_eq!(diags(valid), [], "{valid}");
    }
}

#[test]
fn argument_count_should_attach_callee_signature_and_prelude_note() {
    let user_few = "fn greet(name: string, mut times: i64) -> string {\n    times += 1\n    name\n}\nfn main() {\n    print(greet(\"Ada\"))\n}\n";
    let d = diagnostic(
        user_few,
        Code::ArgumentCount,
        (6, 11, "greet(\"Ada\")"),
        &[(1, 4)],
    );
    assert_eq!(d.notes().len(), 0);

    let user_many =
        "fn greet(name: string) -> string { name }\nfn main() {\n    print(greet(\"Ada\", 2))\n}\n";
    let d = diagnostic(
        user_many,
        Code::ArgumentCount,
        (3, 11, "greet(\"Ada\", 2)"),
        &[(1, 4)],
    );
    assert_eq!(d.notes().len(), 0);

    let iface = "interface Adder {\n    fn add(self, a: i64, b: i64) -> i64\n}\nfn f<T: Adder>(t: T) -> i64 {\n    t.add(1)\n}\nfn main() {}\n";
    diagnostic(iface, Code::ArgumentCount, (5, 5, "t.add(1)"), &[(2, 8)]);

    let move_and_broken = "struct S: NoCopy { v: i64 }\nfn take(move s: S) { print(s.v) }\nfn bad(x: Nope) {}\nfn main() {\n    take()\n    bad()\n}\n";
    let ds = diags(move_and_broken);
    let counts: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::ArgumentCount)
        .map(|d| at(move_and_broken, d.span()))
        .collect();
    assert_eq!(counts, [(5, 5), (6, 5)]);

    // Prelude method: never points into the prelude; emits a note when parameters are omitted.
    let (_, ds) = checked_with(
        PRELUDE_SOURCE,
        "fn main() {\n    let xs = [1, 2]\n    print(xs.contains())\n}\n",
    );
    let [d] = ds.as_slice() else {
        panic!("expected one E0053, got {ds:?}")
    };
    assert_eq!(d.code(), Code::ArgumentCount);
    assert_eq!(d.secondary(), []);
    assert_eq!(d.notes().len(), 1);

    let (_, ds) = checked_with(
        PRELUDE_SOURCE,
        "fn main() {\n    let xs = [1, 2]\n    print(xs.contains(1, 2))\n}\n",
    );
    let [d] = ds.as_slice() else {
        panic!("expected one E0053, got {ds:?}")
    };
    assert_eq!(d.code(), Code::ArgumentCount);
    assert_eq!(d.secondary(), []);
    assert_eq!(d.notes().len(), 0);
}

#[test]
fn argument_count_should_scale_linearly_with_calls_and_params() {
    crate::mir::tests::assert_near_linear_at(16, |n| {
        let params: String = (0..n)
            .map(|i| format!("p{i}: i64"))
            .collect::<Vec<_>>()
            .join(", ");
        let calls: String = (0..n).map(|_| "    g()\n".to_string()).collect();
        let src = format!("fn g({params}) {{}}\nfn main() {{\n{calls}}}\n");
        call::MISSING_PARAM_STEPS.set(0);
        let ds = diags(&src);
        assert_eq!(ds.len(), n);
        call::MISSING_PARAM_STEPS.get()
    });
}

#[test]
fn panic_with_optional_string_should_get_unwrap_help() {
    let src = "fn f(s: string?) {\n    panic(s)\n}\nfn main() {}\n";
    let d = diagnostic(src, Code::Mismatch, (2, 11, "s"), &[]);
    assert!(d.help().is_some());
}

#[test]
fn nearby_function_name_should_override_foreign_range_help() {
    let src = "fn rang(n: i64) -> i64 { n }\nfn main() {\n    print(range(3))\n}\n";
    let d = diagnostic(src, Code::FunctionNotFound, (3, 11, "range"), &[]);
    assert_eq!(d.fixes().len(), 1);
}
