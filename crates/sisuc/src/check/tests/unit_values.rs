//! `unit` is an ordinary value: where it is accepted, and where `E0043` stays.

use super::*;
use crate::lexer::lex;
use crate::parser::parse;

/// A `main` that has `used` on line 12, after the declarations the rows share: a function `g`
/// that returns `unit`, a function `h` over `i64`, an enum `U` with a method, and four bindings.
fn with_use(used: &str) -> String {
    format!(
        "fn g() {{}}\nfn h(a: i64) -> i64 {{ a }}\nenum U {{\n    A\n    fn log(self) {{}}\n}}\nfn main() {{\n    let c = true\n    let x: i64? = None\n    let o: U? = None\n    let n = 1\n    {used}\n}}"
    )
}

/// Whether `d` is an E0043 or an E0031 that names a call of a function of the program as its
/// cause: E0043 has a secondary label at the declaration of that function, and E0031 one at the
/// tail of the body. An `if` without an `else` as the cause adds a help. The fixtures pin the
/// text.
pub(super) fn names_a_call(d: &Diagnostic) -> bool {
    matches!(d.code(), Code::NoValue | Code::BodyHasNoValue)
        && d.secondary().len() == 1
        && d.help().is_none()
}

#[test]
fn unit_use_should_report_its_row() {
    with_prelude();
    let mut red = Vec::new();
    // Each row holds the use, and where E0043 is reported in it: a column after the use's start.
    // It holds the function that the cause says returns `unit`, when it does.
    for (row, used, no_value) in [
        ("typed let", "let x: i64 = g()", Some((13, Some("g")))),
        ("argument", "h(g())", Some((2, Some("g")))),
        ("operand", "1 + g()", Some((4, Some("g")))),
        ("if with no else", "let x = if c { 1 }", Some((8, None))),
        ("untyped let", "let u = g()", None),
        ("print", "print(g())", None),
        ("interpolation", "let s = \"{g()}\"", None),
        ("dbg", "dbg(g())", None),
        ("array of unit", "let xs: [unit] = []", None),
        ("unit fallback", "x ?? g()", Some((5, Some("g")))),
        ("print of if", "print(if c { 1 })", Some((6, None))),
        ("dbg of if", "dbg(if c { 1 })", Some((4, None))),
        ("interpolated if", "\"{if c { 1 }}\"", Some((2, None))),
        ("both branches", "let u = if c { g() } else { g() }", None),
        ("no else", "let u = if c { g() }", None),
        ("no tail", "let u = { let a = 1 }", None),
        ("bare break", "let u = loop { break }", None),
        (
            "match",
            "let u = match n {\n        1 => g()\n        _ => g()\n    }",
            None,
        ),
        ("if let", "let u = if let Some(v) = x { g() }", None),
        ("never branch", "let u = if c { return }", None),
        (
            "none beside unit",
            "let u = if c { g() } else { None }",
            None,
        ),
        ("unit through ?.", "let u = o?.log()", None),
        ("unused unit?", "o?.log()", None),
    ] {
        let wanted: Vec<_> = (no_value.into_iter())
            .map(|(offset, _)| (Code::NoValue, (12, 5 + offset)))
            .collect();
        let src = with_use(used);
        let ds = diags(&src);
        let found: Vec<_> = (ds.iter())
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        if found != wanted {
            red.push(format!("row `{row}`: found {found:?}, wanted {wanted:?}"));
        }
        // The cause names the call: its text is in the fixtures.
        if let (Some((_, call)), [d]) = (no_value, ds.as_slice())
            && names_a_call(d) != call.is_some()
        {
            red.push(format!(
                "row `{row}`: wanted the cause of {call:?}, found {d:?}"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// `while` is a statement, not a value: the parser stops at it, as it does today.
#[test]
fn a_while_should_stay_a_statement() {
    let src = with_use("let u = while c {}");
    let parsed = parse(lex(&src).expect("the source should lex"), false);
    let found: Vec<_> = (parsed.diagnostics.iter())
        .map(|d| (d.code(), at(&src, d.span())))
        .collect();
    assert_eq!(found, [(Code::Expected, (12, 13))]);
}

/// `None` beside a `unit` branch joins to `unit?`, as it does beside an `i64`.
#[test]
fn none_beside_a_unit_branch_should_join_to_an_optional_unit() {
    // `w` takes a `unit?` as it is: a `unit` would be wrapped. The `?.` binds a hidden local.
    for (used, printed) in [
        ("let u = if c { g() } else { None }", "(let w#5 u#4)"),
        ("let u = o?.log()", "(let w#6 u#5)"),
    ] {
        contains(
            &with_use(&format!("{used}\n    let w: unit? = u")),
            &[printed],
        );
    }
}

/// The programs of the fixtures that gave E0059, E0098 and E0138 for a `unit` check clean.
#[test]
fn a_program_that_printed_a_unit_should_check_clean() {
    for (row, src) in [
        (
            "print",
            "fn greet() {\n    print(1)\n}\n\nfn main() {\n    print(greet())\n}\n",
        ),
        (
            "dbg",
            "fn greet() {\n    print(1)\n}\n\nfn main() {\n    dbg(greet())\n}\n",
        ),
        (
            "eprint",
            "fn greet() {\n    print(1)\n}\n\nfn main() {\n    eprint(greet())\n}\n",
        ),
        (
            "interpolation",
            "fn greet() {\n    print(\"hi\")\n}\n\nfn main() {\n    print(\"{greet()}\")\n}\n",
        ),
        (
            "type argument",
            "struct Cell<T> {\n    value: T\n}\n\nfn size(c: Cell<unit>) -> i64 {\n    0\n}\n\nfn main() {}\n",
        ),
    ] {
        clean_row(row, src);
    }
}

/// A body whose last expression is a call that returns `unit`, in a function that returns another
/// type, says which call it is. The fixture `E0031-call-tail` pins the text.
#[test]
fn a_body_that_ends_in_a_unit_call_should_name_the_call() {
    let src = "fn g() {}\nfn five() -> i64 {\n    g()\n}\nfn main() {}";
    let d = diagnostic(src, Code::BodyHasNoValue, (4, 1, "}"), &[(3, 5)]);
    assert!(names_a_call(&d));
}

/// A `main` that has `used` on line 14, after the declarations that the rows share. These are a
/// function `g` that returns `unit`, a function `h` over `i64`, and a generic `id`. Then a generic
/// `k` over `[T?]`, an enum `U` with a method, and four bindings.
fn with_names(used: &str) -> String {
    format!(
        "fn g() {{}}\nfn h(a: i64) -> i64 {{ a }}\nfn id<T>(x: T) -> T {{ x }}\nfn k<T>(xs: [T?]) {{}}\nenum U {{\n    A\n    fn log(self) {{}}\n}}\nfn main() {{\n    let c = true\n    let x: i64? = None\n    let o: U? = None\n    let n = 1\n    {used}\n}}"
    )
}

/// A row of the `with_names` tables: its name, the use, and each report wanted in it. A report
/// is its code and the text whose last start in the use is the report's start. It also says if
/// the report has the note that names a call of a `unit` function.
type UseRow<'a> = (&'a str, String, Vec<(Code, &'a str, bool)>);

/// The reports of `src`: code, line and column, and whether the report names a call as its cause
/// (see `names_a_call`).
fn reports(src: &str) -> Vec<(Code, (usize, usize), bool)> {
    (diags(src).iter())
        .map(|d| (d.code(), at(src, d.span()), names_a_call(d)))
        .collect()
}

/// Checks each row of `rows` in `with_names`, and lists every row that is red.
fn use_rows(rows: &[UseRow<'_>]) {
    rows_in(rows, with_names, 14);
}

/// Checks each row of `rows` in `template`, which puts the use on `line`, and lists every row
/// that is red.
fn rows_in(rows: &[UseRow<'_>], template: fn(&str) -> String, line: usize) {
    with_prelude();
    let mut red = Vec::new();
    for (row, used, wanted) in rows {
        let wanted: Vec<_> = (wanted.iter())
            .map(|&(code, text, note)| {
                let offset = used.rfind(text).expect("each wanted text is in its use");
                (code, (line, 5 + offset), note)
            })
            .collect();
        let src = template(used);
        // A row that makes the checker panic names itself too.
        let Ok(found) = std::panic::catch_unwind(|| reports(&src)) else {
            red.push(format!("row `{row}`: the checker panicked"));
            continue;
        };
        if found != wanted {
            red.push(format!("row `{row}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// An `if` with no `else` whose branch has a value gives no value. Each use of it as a value is
/// E0043 at the `if`, also through a block, a join, a `match` arm or a generic argument. The
/// same holds for `if let`.
#[test]
fn a_valueless_if_should_report_no_value_wherever_its_value_is_used() {
    let shapes = [
        ("let", "let u = if c { 1 }"),
        ("block", "let u = { if c { 1 } }"),
        ("join", "let u = if n == 1 { if c { 1 } } else { g() }"),
        (
            "join with None",
            "let u = if n == 1 { if c { 1 } } else { None }",
        ),
        ("match arm", "let a = match n { 1 => if c { 1 }; _ => g() }"),
        ("generic argument", "let a = id(if c { 1 })"),
        ("nested generic argument", "let a = id(id(if c { 1 }))"),
        ("Some", "let a = Some(if c { 1 })"),
        ("print of a block", "print({ if c { 1 } })"),
        ("dbg of a block", "let a = dbg({ if c { 1 } })"),
        ("interpolated block", "let s = \"{ { if c { 1 } } }\""),
    ];
    let mut rows = Vec::new();
    for (row, used) in shapes {
        rows.push((row.to_string(), used.to_string(), "if c"));
        rows.push((
            format!("{row}, if let"),
            used.replace("if c", "if let Some(v) = x"),
            "if let",
        ));
    }
    let rows: Vec<UseRow<'_>> = (rows.iter())
        .map(|(row, used, at)| {
            (
                row.as_str(),
                used.clone(),
                vec![(Code::NoValue, *at, false)],
            )
        })
        .collect();
    use_rows(&rows);
}

/// A `unit` where a value of another type is wanted is E0043 at the `unit` operand, with the note
/// that names the call. Two `unit` operands, and a `unit` for a call's own type parameter, check
/// clean.
#[test]
fn a_unit_where_another_type_is_wanted_should_report_no_value() {
    let at_g = || vec![(Code::NoValue, "g()", true)];
    let rows: Vec<UseRow<'_>> = vec![
        ("negation", "let a = -g()".into(), at_g()),
        ("conversion", "let a = i64(g())".into(), at_g()),
        ("array, last", "let a = [1, g()]".into(), at_g()),
        ("array, first", "let a = [g(), 1]".into(), at_g()),
        (
            "array beside a bool",
            "let a = [g(), 1 == 1]".into(),
            at_g(),
        ),
        ("less, left", "let a = g() < 1".into(), at_g()),
        ("less, right", "let a = 1 < g()".into(), at_g()),
        ("equal, left", "let a = g() == 1".into(), at_g()),
        ("equal, right", "let a = 1 == g()".into(), at_g()),
        // The next four rows pass before and after the fix of their commit: they pin the report.
        ("typed let", "let y: i64 = g()".into(), at_g()),
        ("argument", "h(g())".into(), at_g()),
        ("arithmetic", "let a = 1 + g()".into(), at_g()),
        ("fallback", "let a = x ?? g()".into(), at_g()),
        ("equal units", "let a = g() == g()".into(), vec![]),
        ("less units", "let a = g() < g()".into(), vec![]),
        ("array of units", "let a = [g(), g()]".into(), vec![]),
        ("generic argument", "let a = id(g())".into(), vec![]),
    ];
    use_rows(&rows);
}

/// A type parameter of the body that is checked is not a hole of a call: a `unit` for it is
/// E0043, with the note.
#[test]
fn a_unit_for_a_type_parameter_of_the_body_should_report_no_value() {
    with_prelude();
    for (row, body, column) in [
        ("typed let", "let y: T = g()\n    x", 16),
        ("optional let", "let y: T? = g()\n    x", 17),
        ("return", "return g()", 12),
    ] {
        let src = format!("fn g() {{}}\nfn f<T>(x: T) -> T {{\n    {body}\n}}\nfn main() {{}}");
        assert_eq!(
            reports(&src),
            [(Code::NoValue, (3, column), true)],
            "row `{row}`"
        );
    }
}

/// `o?.log()`, where `log` returns `unit`, is a `unit?` in every position: a `let unit` of it is
/// E0032, `print` and an interpolation warn as for an `i64?`, and an `i64` gets the mismatch
/// with no note.
#[test]
fn a_safe_call_of_a_unit_method_should_be_an_optional_unit() {
    let unit_of_u = |first: &str| format!("{first}; let v: unit = u");
    let mismatch = || vec![(Code::Mismatch, "u", false)];
    let at_call = || vec![(Code::PrintsOptional, "o?.log()", false)];
    let rows: Vec<UseRow<'_>> = vec![
        ("let", unit_of_u("let u = o?.log()"), mismatch()),
        ("block", unit_of_u("let u = { o?.log() }"), mismatch()),
        (
            "generic argument",
            unit_of_u("let u = id(o?.log())"),
            mismatch(),
        ),
        (
            "join with a unit",
            unit_of_u("let u = if c { o?.log() } else { g() }"),
            mismatch(),
        ),
        ("print", "print(o?.log())".into(), at_call()),
        ("eprint", "eprint(o?.log())".into(), at_call()),
        ("interpolation", "let s = \"{o?.log()}\"".into(), at_call()),
        ("dbg", "let d = dbg(o?.log())".into(), vec![]),
        (
            "i64",
            "let z: i64 = o?.log()".into(),
            vec![(Code::Mismatch, "o?.log()", false)],
        ),
        ("statement", "o?.log()".into(), vec![]),
    ];
    use_rows(&rows);
}

/// A `unit?` binding takes each of these as it is, with no wrap: each is a `unit?` already.
#[test]
fn a_safe_call_of_a_unit_method_should_bind_an_optional_unit() {
    for used in [
        "let u = { o?.log() }",
        "let u = id(o?.log())",
        "let u = if c { o?.log() } else { g() }",
    ] {
        contains(
            &with_names(&format!("{used}\n    let w: unit? = u")),
            &["(let w#6 u#5)"],
        );
    }
}

/// A `unit` element binds `T` of a `[T?]` parameter and lifts to `T?`, as an `i64` element does.
/// A valueless `if` and a `unit` beside an `i64` stay E0043.
#[test]
fn a_unit_element_should_bind_the_type_of_an_optional_array() {
    let rows: Vec<UseRow<'_>> = vec![
        ("two units", "k([g(), g()])".into(), vec![]),
        ("one unit", "k([g()])".into(), vec![]),
        ("Some beside a unit", "k([Some(g()), g()])".into(), vec![]),
        (
            "valueless if",
            "k([if c { 1 }])".into(),
            vec![(Code::NoValue, "if c", false)],
        ),
        (
            "unit beside an i64",
            "k([1, g()])".into(),
            vec![(Code::NoValue, "g()", true)],
        ),
    ];
    use_rows(&rows);
}

/// A valueless `if` where no value is used checks as it did before `unit` became a type: a
/// statement and the body of a `unit` function warn that the `1` is not used. A function that
/// returns `i64` reports that its body has no value. A function that returns `unit?` uses the
/// value of its body, so its valueless `if` is E0043, as in a `let` of type `unit?`.
#[test]
fn a_valueless_if_should_keep_its_reports_where_no_value_is_used() {
    with_prelude();
    for (row, src, wanted) in [
        (
            "statement",
            "fn main() {\n    let c = true\n    if c { 1 }\n}",
            (Code::UnusedValue, (3, 12)),
        ),
        (
            "body of a unit function",
            "fn f(c: bool) { if c { 1 } }\nfn main() {\n    f(true)\n}",
            (Code::UnusedValue, (1, 24)),
        ),
        (
            "body of an i64 function",
            "fn f(c: bool) -> i64 { if c { 1 } }\nfn main() {\n    let a = f(true)\n}",
            (Code::BodyHasNoValue, (1, 35)),
        ),
        (
            "body of a unit? function",
            "fn f(c: bool) -> unit? { if c { 1 } }\nfn main() {\n    let a = f(true)\n}",
            (Code::NoValue, (1, 26)),
        ),
        (
            "body of a unit? function, a string",
            "fn f(c: bool) -> unit? { if c { \"s\" } }\nfn main() {\n    let a = f(true)\n}",
            (Code::NoValue, (1, 26)),
        ),
        (
            "body of a unit? function, if let",
            "fn f() -> unit? { if let x = Some(3) { x } }\nfn main() {\n    let a = f()\n}",
            (Code::NoValue, (1, 19)),
        ),
    ] {
        assert_eq!(reports(src), [(wanted.0, wanted.1, false)], "row `{row}`");
    }
}

/// A `main` that has `used` on line 12, after the declarations that the rows share: an enum `U`
/// with two variants and a method `log`, a function `g` that returns `unit`, and four bindings.
/// `o?.log()` is a `unit?`.
fn with_safe_call(used: &str) -> String {
    format!(
        "enum U {{\n    A\n    B\n    fn log(self) {{}}\n}}\nfn g() {{}}\nfn main() {{\n    let o: U? = None\n    let c = true\n    let n = 1\n    let u = U.A\n    {used}\n}}"
    )
}

/// A statement discards a `unit?` branch or arm beside a block with no value or a `None` arm. It
/// also discards a `unit?` that is the `break` value of its `loop`. Each checks clean, as a `unit`.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table holds a row for each place that discards the value"
)]
fn a_discarded_optional_unit_should_check_clean_beside_a_block_with_no_value() {
    with_prelude();
    let in_main = [
        ("empty else", "if c { o?.log() } else {}"),
        ("else with no tail", "if c { o?.log() } else { let z = 1 }"),
        ("empty then", "if c {} else { o?.log() }"),
        ("if let", "if let Some(v) = o { o?.log() } else {}"),
        ("else if", "if c { o?.log() } else if c {} else {}"),
        ("match on an i64", "match n { 1 => o?.log(); _ => {} }"),
        ("match on an enum", "match u { U.A => o?.log(); U.B => {} }"),
        ("block arm", "match n { 1 => { o?.log() }; _ => {} }"),
        ("while body", "while c { if c { o?.log() } else {}; break }"),
        ("for body", "for i in [1] { if c { o?.log() } else {} }"),
        ("written Some", "if c { Some(g()) } else {}"),
        ("local", "let x: unit? = None; if c { x } else {}"),
        ("None arm", "match n { 1 => o?.log(); _ => None }"),
        (
            "None arm in a for body",
            "for i in [1] { match n { 1 => o?.log(); _ => None } }",
        ),
        ("loop", "loop { break o?.log() }"),
        (
            "loop with a None break",
            "loop { if c { break o?.log() } else { break None } }",
        ),
        ("inner loop", "loop { loop { break o?.log() }; break }"),
        (
            "loop in a branch",
            "if c { loop { break o?.log() } } else {}",
        ),
        (
            "loop in an arm",
            "match n { 1 => loop { break o?.log() }; _ => {} }",
        ),
        ("while with a bare break", "while c { if c { break } }"),
        (
            "else if with no else",
            "if c { o?.log() } else if c { g() }",
        ),
        (
            "else if with an empty block",
            "if c { o?.log() } else if c {}",
        ),
        (
            "arm that is an if",
            "match n { 1 => o?.log(); _ => if c { g() } }",
        ),
        (
            "if in the then branch",
            "if c { if c { g() } } else { o?.log() }",
        ),
        (
            "if after a let in the else branch",
            "if c { o?.log() } else { let z = 1; if c { g() } }",
        ),
        (
            "chain of else ifs",
            "if c { g() } else if c { o?.log() } else if c { g() }",
        ),
        (
            "else if in a for body",
            "for i in [1] { if c { o?.log() } else if c { g() } }",
        ),
        (
            "else if in a while body",
            "while c { if c { o?.log() } else if c { g() }; break }",
        ),
        (
            "else if in a block arm",
            "match n { 1 => { if c { o?.log() } else if c { g() } }; _ => {} }",
        ),
        (
            "else if after a statement",
            "if c { o?.log() } else if c { g() }\n    g()",
        ),
        (
            "else if as the tail of a while body",
            "while c { if c { break }; if c { o?.log() } else if c { g() } }",
        ),
        (
            "else if as the tail of a while let body",
            "while let Some(v) = o { if c { break }; if c { o?.log() } else if c { g() } }",
        ),
        (
            "else if as the tail of a loop body",
            "loop { if c { break }; if c { o?.log() } else if c { g() } }",
        ),
        (
            "else if in the then branch of an if without an else",
            "if c { if c { o?.log() } else if c { g() } }",
        ),
        (
            "else if in the then branch of a dropped if",
            "if c { if c { o?.log() } else if c { g() } } else {}",
        ),
        (
            "else if as an arm that is not a block",
            "match n { 1 => o?.log(); _ => if c { o?.log() } else if c { g() } }",
        ),
    ];
    for (row, used) in in_main {
        clean_row(row, &with_safe_call(used));
    }
    let tail = "fn f(o: U?, n: i64) {\n    match n { 1 => o?.log(); _ => None }\n}";
    clean_row(
        "None arm as a tail",
        &format!("{}\n{tail}", with_safe_call("")),
    );
    for (row, tail) in [
        (
            "else if as the tail of a unit function",
            "fn f(o: U?, c: bool) -> unit {\n    if c { o?.log() } else if c { g() }\n}",
        ),
        (
            "else if as the tail of main",
            "fn f(o: U?, c: bool) {\n    if c { o?.log() } else if c { g() }\n}",
        ),
    ] {
        clean_row(row, &format!("{}\n{tail}", with_safe_call("")));
    }
}

/// A comparison of a `unit` holds the other operands to `unit`, in either order. A `unit?`, a
/// `None` or a `[]` is E0032 at that operand. Only an operand whose type takes no `unit` makes
/// each `unit` operand E0043.
#[test]
fn a_comparison_of_a_unit_should_hold_the_other_operands_to_unit() {
    let rows: Vec<UseRow<'_>> = vec![
        (
            "unit and Some",
            "let a = g() < Some(g())".into(),
            vec![(Code::Mismatch, "Some(g())", false)],
        ),
        (
            "Some and unit",
            "let a = Some(g()) < g()".into(),
            vec![(Code::Mismatch, "Some(g())", false)],
        ),
        (
            "unit and a unit? local",
            "let x = Some(g()); print(g() < x)".into(),
            vec![(Code::Mismatch, "x", false)],
        ),
        (
            "unit? local and unit",
            "let x = Some(g()); let a = x < g()".into(),
            vec![(Code::Mismatch, "x <", false)],
        ),
        (
            "unit and None",
            "let a = g() < None".into(),
            vec![(Code::Mismatch, "None", false)],
        ),
        (
            "None and unit",
            "let a = None < g()".into(),
            vec![(Code::Mismatch, "None", false)],
        ),
        (
            "unit and an empty array",
            "let a = g() < []".into(),
            vec![(Code::Mismatch, "[]", false)],
        ),
        (
            "empty array and unit",
            "let a = [] < g()".into(),
            vec![(Code::Mismatch, "[]", false)],
        ),
        (
            "unit and an i64",
            "let a = g() < 1".into(),
            vec![(Code::NoValue, "g()", true)],
        ),
        (
            "i64 and unit",
            "let a = 1 < g()".into(),
            vec![(Code::NoValue, "g()", true)],
        ),
        (
            "unit equal to an i64",
            "let a = g() == 1".into(),
            vec![(Code::NoValue, "g()", true)],
        ),
        ("two units", "let a = g() < g()".into(), vec![]),
        ("two units equal", "let a = g() == g()".into(), vec![]),
        // The context adds no second report at the comparison.
        (
            "unit and None, for an i64",
            "let a: i64 = g() < None".into(),
            vec![(Code::Mismatch, "None", false)],
        ),
        (
            "unit and Some, for an i64",
            "let a: i64 = g() < Some(g())".into(),
            vec![(Code::Mismatch, "Some(g())", false)],
        ),
        (
            "unit and a unit?, for an i64",
            "let a: i64 = g() < o?.log()".into(),
            vec![(Code::Mismatch, "o?.log()", false)],
        ),
    ];
    rows_in(&rows, with_safe_call, 12);
}

/// A bare `break` beside a `break` whose value is a `unit` gives the loop a `unit`, so the loop is
/// a `unit`. A bare `break` beside a value of another type, a `unit?` too, gives E0043 at the bare
/// `break`.
#[test]
fn a_bare_break_beside_a_unit_break_should_give_the_loop_a_unit() {
    with_prelude();
    let in_f = |body: &str| {
        format!(
            "enum U {{\n    A\n    B\n    fn log(self) {{}}\n}}\nfn g() {{}}\n{body}\nfn main() {{}}"
        )
    };
    assert_eq!(
        loop_type(&in_f(
            "fn f(c: bool) { loop { if c { break g() }; break } }"
        )),
        Type::UNIT
    );
    assert_eq!(
        loop_type(&in_f(
            "fn f(c: bool) { loop { if c { break }; break g() } }"
        )),
        Type::UNIT
    );
    for (row, used) in [
        (
            "unit value first",
            "let x = loop { if c { break g() }; break }",
        ),
        (
            "bare break first",
            "let x = loop { if c { break }; break g() }",
        ),
        ("statement", "loop { if c { break g() }; break }"),
        (
            "labelled outer loop",
            "outer: loop { loop { if c { break outer g() }; break outer } }",
        ),
        (
            "for body",
            "for i in 0..2 { loop { if c { break g() }; break } }",
        ),
    ] {
        clean_row(row, &with_safe_call(used));
    }
    let rows: Vec<UseRow<'_>> = vec![
        (
            "i64 value first",
            "let x = loop { if c { break 5 }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "bare break before an i64",
            "loop { if c { break }; break 5 }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "i64? value first",
            "let x = loop { if c { break Some(1) }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "unit? value",
            "let x = loop { if c { break o?.log() }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "unit? statement",
            "loop { if c { break o?.log() }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
    ];
    rows_in(&rows, with_safe_call, 12);
}

/// The template of `with_safe_call`, with a second `bool` binding `d` in place of `n` and `u`.
fn with_two_conditions(used: &str) -> String {
    format!(
        "enum U {{\n    A\n    B\n    fn log(self) {{}}\n}}\nfn g() {{}}\nfn main() {{\n    let o: U? = None\n    let c = true\n    let d = true\n    {used}\n}}"
    )
}

/// A bare `break` beside a `break` whose value is a `unit` adds no report to an error. The error
/// can be in the body, in the value or in the context of the loop. A bare `break` beside a value
/// that is not a `unit` gives E0043 at the bare `break`, also when the body has an error.
#[test]
fn a_bare_break_beside_a_unit_break_should_add_no_report_to_an_error() {
    let rows: Vec<UseRow<'_>> = vec![
        (
            "error in the body",
            "loop { if c { break g() }; nope; break }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
        (
            "error in the body of a let",
            "let x = loop { if c { break g() }; nope; break }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
        (
            "error in the body before a unit value",
            "loop { if c { break }; nope; break g() }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
        (
            "error in the value",
            "loop { if c { break g(nope) }; break }".into(),
            vec![
                (Code::ArgumentCount, "g(nope)", false),
                (Code::BindingNotFound, "nope", false),
            ],
        ),
        (
            "error in an inner loop",
            "loop { if c { break g() }; loop { nope; break }; break }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
        (
            "error through a label",
            "outer: loop { loop { if c { break outer g() }; nope; break outer } }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
        (
            "unit? value after a unit value",
            "loop { if c { break g() }; if d { break o?.log() }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "i64 value after a unit value",
            "loop { if c { break g() }; if d { break 1 }; break }".into(),
            vec![(Code::NoValue, "break }", false)],
        ),
        (
            "failed coalesce",
            "let _a = missing ?? loop { if c { break g() }; break }".into(),
            vec![(Code::BindingNotFound, "missing", false)],
        ),
        (
            "failed call",
            "let _d = i64(loop { if c { break g() }; break }, 1)".into(),
            vec![(Code::ArgumentCount, "i64(", false)],
        ),
        (
            "i64 value and an error in the body",
            "let x = loop { if c { break 1 }; nope; break }".into(),
            vec![
                (Code::BindingNotFound, "nope", false),
                (Code::NoValue, "break }", false),
            ],
        ),
        (
            "i64 values and an error in the body",
            "let x = loop { if c { break 1 }; nope; break 2 }".into(),
            vec![(Code::BindingNotFound, "nope", false)],
        ),
    ];
    rows_in(&rows, with_two_conditions, 11);
}

/// A `main` that has `used` on line 20, after generic declarations that take a `unit` for `T`
/// beside a `T?` or a `[T]`: functions, a struct, an enum and a method.
fn with_generics(used: &str) -> String {
    format!(
        "fn g() {{}}\nfn opt<T>(o: T?, d: T) -> T {{ o ?? d }}\nfn later<T>(d: T, o: T?) -> T {{ o ?? d }}\nfn listed<T>(o: [T], d: T) -> T {{ d }}\nfn two<T>(a: T?, b: T?, c: T) {{}}\nfn wrapped<T>(_x: T?) {{}}\nstruct P<T> {{\n    a: T?\n    b: T\n}}\nenum Bx<T> {{\n    One(T?)\n    Two(T?, T)\n}}\nstruct K {{\n    n: i64\n    fn m<T>(self, a: T?, b: T) {{}}\n}}\nfn main() {{\n    {used}\n}}"
    )
}

/// A `unit` argument binds `T` before the arguments that wait for it, as a `unit` element does.
/// So a `None` or a `[]` of the same `T` meets `unit`, in any order.
#[test]
fn a_unit_argument_should_bind_its_parameter_before_the_arguments_that_wait() {
    let rows: Vec<UseRow<'_>> = vec![
        ("None first", "print(opt(None, g()))".into(), vec![]),
        ("unit first", "print(later(g(), None))".into(), vec![]),
        ("empty array", "listed([], g())".into(), vec![]),
        // `[None]` is a member of the call: `T` is `unit?`, as in `two(None, None, g())`.
        ("array of None", "listed([None], g())".into(), vec![]),
        ("two None", "two(None, None, g())".into(), vec![]),
        (
            "unit local",
            "let u = g(); print(opt(None, u))".into(),
            vec![],
        ),
        ("struct", "let _p = P(a: None, b: g())".into(), vec![]),
        ("enum variant", "let _b = Bx.Two(None, g())".into(), vec![]),
        ("method", "K(n: 1).m(None, g())".into(), vec![]),
        // This row passes before and after the fix: it pins that a `unit` binds `T` of a `T?`.
        ("optional parameter", "wrapped(g())".into(), vec![]),
    ];
    rows_in(&rows, with_generics, 20);
}

/// A `unit` argument for a `T?` parameter that it binds, or that another `unit` bound, is wrapped,
/// as an `i64` argument is.
#[test]
fn a_unit_argument_for_an_optional_parameter_should_be_wrapped() {
    with_prelude();
    for (row, used) in [
        ("function", "wrapped(g())"),
        ("bound by an earlier unit", "print(later(g(), g()))"),
        ("struct", "let _p = P(a: g(), b: g())"),
        ("enum variant", "let _b = Bx.One(g())"),
        ("method", "K(n: 1).m(g(), g())"),
    ] {
        let printed = lowered(&with_generics(used));
        assert!(
            printed.contains("(wrap (call g))"),
            "row `{row}`: {printed}"
        );
    }
}

/// A call of `unit` is no conversion: `unit` is a type with no value to write, as `bool` is.
#[test]
fn a_call_of_unit_should_report_that_unit_is_a_type() {
    for (row, used) in [
        ("one argument", "let _u = unit(1)"),
        ("no argument", "unit()"),
        ("two arguments", "unit(1, 2)"),
    ] {
        let src = format!("fn main() {{\n    {used}\n}}");
        let column = 5 + used.find("unit").expect("each row calls `unit`");
        assert_eq!(
            reports(&src),
            [(Code::TypeAsValue, (2, column), false)],
            "row `{row}`"
        );
    }
}

/// A function that returns `unit?` and ends with no value is E0031, as one that returns `i64?` is.
/// A `unit` tail lifts to `unit?`, and a `-> unit` body takes any end.
#[test]
fn an_optional_unit_body_with_no_value_should_report_that_it_has_no_value() {
    with_prelude();
    for (row, f, no_value) in [
        ("empty body", "fn f() -> unit? {}", true),
        (
            "if without else",
            "fn f(c: bool) -> unit? { if c { return None } }",
            true,
        ),
        // This row passes before and after the fix: it pins the rule that `unit?` follows.
        ("empty i64? body", "fn f() -> i64? {}", true),
        ("unit tail", "fn f() -> unit? { g() }", false),
        ("Some tail", "fn f() -> unit? { Some(g()) }", false),
        ("None tail", "fn f() -> unit? { None }", false),
        ("empty unit body", "fn f() -> unit {}", false),
        ("unit tail of a unit body", "fn f() -> unit { g() }", false),
    ] {
        let src = format!("fn g() {{}}\n{f}\nfn main() {{}}");
        // E0031 is at the `}` that ends the body.
        let wanted: Vec<_> = (no_value.then_some((Code::BodyHasNoValue, (2, f.len()), false)))
            .into_iter()
            .collect();
        assert_eq!(reports(&src), wanted, "row `{row}`");
    }
}

/// Where `unit` or `unit?` is expected, the `unit` branch fits: the branch of another type is the
/// mistake, E0032 against `unit`.
#[test]
fn a_branch_beside_a_unit_branch_should_be_the_mistake_where_unit_is_expected() {
    let rows: Vec<UseRow<'_>> = vec![
        (
            "if, unit",
            "let a: unit = if c { g() } else { 2 }".into(),
            vec![(Code::Mismatch, "2", false)],
        ),
        (
            "if, unit?",
            "let b: unit? = if c { g() } else { 2 }".into(),
            vec![(Code::Mismatch, "2", false)],
        ),
        (
            "match, unit",
            "let m: unit = match c { true => g(); false => 3 }".into(),
            vec![(Code::Mismatch, "3", false)],
        ),
        // The next three rows pass before and after the fix: they pin the reports beside it.
        (
            "no expected type",
            "let a = if c { g() } else { 2 }".into(),
            vec![(Code::NoValue, "g()", true)],
        ),
        (
            "array",
            "let xs: [unit] = [g(), 2]".into(),
            vec![(Code::Mismatch, "2", false)],
        ),
        (
            "loop",
            "let l: unit = loop { if c { break g() }; break 4 }".into(),
            vec![(Code::Mismatch, "4", false)],
        ),
    ];
    use_rows(&rows);
    with_prelude();
    let tail = "fn f(c: bool) -> unit? { if c { g() } else { 7 } }";
    let src = format!("fn g() {{}}\n{tail}\nfn main() {{}}");
    let column = 1 + tail.find('7').expect("the tail holds a 7");
    assert_eq!(
        reports(&src),
        [(Code::Mismatch, (2, column), false)],
        "function tail"
    );
}

/// The walk that fills the bare `break`s of a `unit` loop leaves a bare `break` of an inner loop
/// alone: that `break` ends the inner loop, which has no value.
#[test]
fn a_bare_break_of_an_inner_loop_should_keep_no_value() {
    with_prelude();
    contains(
        &with_safe_call("loop { if c { break g() }; loop { break }; break }"),
        &["(loop (block (break)))"],
    );
}

/// The cause of E0043 names the call that gives the `unit`, with a secondary label at its
/// declaration. `dbg` returns its argument, so the cause is the call in it.
#[test]
fn the_unit_cause_should_name_the_call_in_dbg() {
    with_prelude();
    for (row, src, declared) in [
        ("call", "g()", vec![(1, 4)]),
        ("dbg of a call", "dbg(g())", vec![(1, 4)]),
        ("dbg of dbg", "dbg(dbg(g()))", vec![(1, 4)]),
        ("dbg of a local", "dbg(u)", vec![]),
    ] {
        let program = format!(
            "fn g() {{}}\nfn main() {{\n    let u = g()\n    let y: i64 = {src}\n    print(u)\n    print(y)\n}}"
        );
        assert_eq!(
            found(&program),
            [(Code::NoValue, (4, 18), declared)],
            "row `{row}`"
        );
    }
}

/// A program with `used` in `main` and `decl` after it, after the declarations that the rows
/// share: a function `g` that returns `unit`, a function `h` over `unit?`, a generic `w` over
/// `T?`, an enum `U` with a method, and four bindings. `decl` is last, so a row finds the end of
/// its body as the last `}`.
fn with_lift(used: &str, decl: &str) -> String {
    format!(
        "fn g() {{}}\nfn h(x: unit?) {{}}\nfn w<T>(x: T?) {{}}\nenum U {{\n    A\n    fn log(self) {{}}\n}}\nfn main() {{\n    let c = false\n    let d = true\n    let o: i64? = None\n    let p: U? = None\n    {used}\n}}\n{decl}"
    )
}

/// A row of the `with_lift` tables: its name, the use, the declaration, and each report wanted
/// in it. A report is its code and the text whose last start in the program is the report's start.
type LiftRow<'a> = (&'a str, &'a str, &'a str, Vec<(Code, &'a str)>);

/// Checks each row of `rows` in `with_lift`, and lists every row that is red.
fn lift_rows(rows: &[LiftRow<'_>]) {
    with_prelude();
    let mut red = Vec::new();
    for (row, used, decl, wanted) in rows {
        let src = with_lift(used, decl);
        let wanted: Vec<_> = (wanted.iter())
            .map(|&(code, text)| {
                let offset = src.rfind(text).expect("each wanted text is in the program");
                (code, line_col(&src, offset))
            })
            .collect();
        let found: Vec<_> = (diags(&src).iter())
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        if found != wanted {
            red.push(format!("row `{row}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// An `if` or an `if let` without an `else` gives no `unit?` value, as it gives no `i64?` value.
/// Where its `unit` lifts to `unit?`, it is E0043 at that `if`. The value can come through a
/// block, a branch, an arm, a `return`, an argument, an element, a `break`, an `==` or a `??`.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table holds a row for each place that lifts the value"
)]
fn an_if_without_else_should_give_no_optional_unit_value() {
    let at = |text| vec![(Code::NoValue, text)];
    let rows = [
        (
            "else if in a body",
            "",
            "fn b(c: bool, d: bool) -> unit? { if c { g() } else if d { g() } }",
            at("if d"),
        ),
        (
            "branch beside None in a body",
            "",
            "fn f(c: bool, d: bool) -> unit? { if c { if d { g() } } else { None } }",
            at("if d"),
        ),
        (
            "return",
            "",
            "fn r(c: bool) -> unit? { return if c { g() } }",
            at("if c"),
        ),
        (
            "match arm beside None",
            "",
            "fn m(c: bool, n: i64) -> unit? { match n { 1 => if c { g() }; _ => None } }",
            at("if c"),
        ),
        ("let", "let y: unit? = if c { g() }", "", at("if c")),
        ("block", "let y: unit? = { if c { g() } }", "", at("if c")),
        (
            "else of a let",
            "let y: unit? = if c { g() } else { if d { g() } }",
            "",
            at("if d"),
        ),
        (
            "branch beside None",
            "let y = if c { if d { g() } } else { None }",
            "",
            at("if d"),
        ),
        ("argument", "h(if c { g() })", "", at("if c")),
        ("generic argument", "w(if c { g() })", "", at("if c")),
        (
            "element",
            "let xs: [unit?] = [if c { g() }]",
            "",
            at("if c"),
        ),
        (
            "break value",
            "let y: unit? = loop { break if c { g() } }",
            "",
            at("if c"),
        ),
        (
            "if let",
            "let y: unit? = if let x = o { g() }",
            "",
            at("if let"),
        ),
        (
            "equal to a unit?",
            "let e = if c { g() } == p?.log()",
            "",
            at("if c"),
        ),
        (
            "a unit? equal to",
            "let e = p?.log() == if c { g() }",
            "",
            at("if c"),
        ),
        (
            "fallback of a unit??",
            "let a: unit?? = None; let z = a ?? if c { g() }",
            "",
            at("if c"),
        ),
        (
            "used else if beside a unit?",
            "let y = if c { p?.log() } else if d { g() }",
            "",
            at("if d"),
        ),
        (
            "if let on an enum",
            "let v = V.B; let y: unit? = if let V.A = v { g() }",
            ENUM_V,
            at("if let"),
        ),
        (
            "if let on an enum as an argument",
            "let v = V.B; h(if let V.A = v { g() })",
            ENUM_V,
            at("if let"),
        ),
        (
            "if let on an enum in a return",
            "",
            "enum V {\n    A\n    B\n}\nfn r(v: V) -> unit? { return if let V.A = v { g() } }",
            at("if let"),
        ),
        (
            "if let on an enum in an else of a body",
            "",
            "enum V {\n    A\n    B\n}\nfn b(c: bool, v: V) -> unit? { if c { g() } else if let V.A = v { g() } }",
            at("if let"),
        ),
        (
            "if let on an enum in an else of a let",
            "let v = V.B; let y: unit? = if let V.A = v { g() } else if let V.B = v { g() }",
            ENUM_V,
            at("if let V.B"),
        ),
        (
            "untyped array beside a unit?",
            "let z = [p?.log(), if c { g() }]",
            "",
            at("if c"),
        ),
    ];
    lift_rows(&rows);
}

/// An enum `V` with two variants, for the `if let` rows of the `with_lift` tables.
const ENUM_V: &str = "enum V {\n    A\n    B\n}";

/// A `unit` value lifts to `unit?` with no report. A body that ends in an `if` without an `else`
/// is E0031, as an `i64?` body is. These rows pass before and after the fix of their
/// commit: they pin the reports beside it.
#[test]
fn a_unit_value_should_lift_and_a_body_if_should_keep_its_report() {
    let rows = [
        (
            "body if",
            "",
            "fn a(c: bool) -> unit? { if c { g() } }",
            vec![(Code::BodyHasNoValue, "}")],
        ),
        (
            "body if that returns",
            "",
            "fn n(c: bool) -> unit? { if c { return None } }",
            vec![(Code::BodyHasNoValue, "}")],
        ),
        (
            "empty body",
            "",
            "fn e() -> unit? {}",
            vec![(Code::BodyHasNoValue, "}")],
        ),
        ("unit tail", "", "fn f() -> unit? { g() }", vec![]),
        ("unit let", "let y: unit? = g()", "", vec![]),
        ("unit block", "let y: unit? = { g() }", "", vec![]),
        ("Some", "let y: unit? = Some(g())", "", vec![]),
        (
            "both branches",
            "let y: unit? = if c { g() } else { g() }",
            "",
            vec![],
        ),
        ("statement", "if c { g() }", "", vec![]),
        (
            "unit body",
            "",
            "fn t(c: bool) -> unit { if c { g() } }",
            vec![],
        ),
        ("safe call in a statement", "if c { p?.log() }", "", vec![]),
        (
            "body if let on an enum",
            "",
            "enum V {\n    A\n    B\n}\nfn a(v: V) -> unit? { if let V.A = v { g() } }",
            vec![(Code::BodyHasNoValue, "}")],
        ),
        (
            "if let on an enum in a statement",
            "let v = V.B; if let V.A = v { g() }",
            ENUM_V,
            vec![],
        ),
        (
            "if let on an enum beside a unit? in a statement",
            "let v = V.B; if c { p?.log() } else if let V.A = v { g() }",
            ENUM_V,
            vec![],
        ),
        (
            "if let on an enum with an else",
            "let v = V.B; let y: unit? = if let V.A = v { g() } else { g() }",
            ENUM_V,
            vec![],
        ),
    ];
    lift_rows(&rows);
}

/// A call of a `unit` function with one argument, where an `i64` is wanted, is E0043 whose cause
/// names that function, with a secondary label at it. Only `dbg` names the call in its argument.
#[test]
fn a_unit_call_with_one_argument_should_name_its_function_in_the_cause() {
    with_prelude();
    let src = "fn k(x: i64) {}\nfn main() {\n    let y: i64 = k(1)\n}";
    assert_eq!(found(src), [(Code::NoValue, (3, 18), vec![(1, 4)])]);
}

/// A program whose `f` holds `used` on line 9, in a `loop`, after the declarations that the rows
/// share: a `unit` function `g`, functions `h` over `ty?` and `hu` over `ty`, a generic `id` and
/// a struct `S` over `ty?`. `items`, on line 6, holds more declarations.
fn with_jump(ty: &str, items: &str, used: &str) -> String {
    format!(
        "fn g() {{}}\nfn h(x: {ty}?) {{}}\nfn hu(x: {ty}) {{}}\nfn id<T>(x: T) -> T {{ x }}\nstruct S {{ x: {ty}? }}\n{items}\nfn f(c: bool, d: bool, n: i64) {{\n    loop {{\n        {used}\n        break\n    }}\n}}\nfn main() {{ f(false, false, 1) }}"
    )
}

/// A row of the `with_jump` tables: its name, its `items`, its use, and each report wanted in it.
/// A report is its code and a text. The last start of that text in the program is its start.
type JumpRow<'a> = (&'a str, &'a str, &'a str, Vec<(Code, &'a str)>);

/// Checks each row of `rows` in `with_jump` over `unit`, and also over `i64` when `twin` is set.
/// The `i64` twin has `2` in place of each `g()`. Lists every row that is red.
fn jump_rows(rows: &[JumpRow<'_>], twin: bool) {
    with_prelude();
    let mut red = Vec::new();
    for (row, items, used, wanted) in rows {
        let mut forms = vec![("unit", with_jump("unit", items, used))];
        if twin {
            let swap = |text: &str| text.replace("unit", "i64").replace("g()", "2");
            forms.push(("i64 twin", with_jump("i64", &swap(items), &swap(used))));
        }
        for (form, src) in forms {
            let wanted: Vec<_> = (wanted.iter())
                .map(|&(code, text)| {
                    let offset = src.rfind(text).expect("each wanted text is in its program");
                    (code, line_col(&src, offset), false)
                })
                .collect();
            let Ok(found) = std::panic::catch_unwind(|| reports(&src)) else {
                red.push(format!("row `{row}`, {form}: the checker panicked"));
                continue;
            };
            if found != wanted {
                red.push(format!(
                    "row `{row}`, {form}: found {found:?}, wanted {wanted:?}"
                ));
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

/// A block that ends with `never` keeps its unreachable tail. No code reads that tail's value,
/// so an `if` without an `else` there is not E0043, and a value there is not W0004. Each row
/// reports only the unreachable code, as its `i64` twin does.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table holds a row for each place that reads the value"
)]
fn a_valueless_if_after_a_jump_should_report_only_unreachable_code() {
    let at_if = || vec![(Code::UnreachableCode, "if d")];
    let rows: Vec<JumpRow<'_>> = vec![
        (
            "jump on its own line",
            "",
            "let u = if c { return\n            if d { 1 } } else { g() }\n        print(u)",
            at_if(),
        ),
        (
            "jump in the else branch",
            "",
            "let u = if c { g() } else { return; if d { 1 } }\n        print(u)",
            at_if(),
        ),
        (
            "jump in a match arm",
            "",
            "let u = match n { 1 => { return; if d { 1 } }; _ => g() }\n        print(u)",
            at_if(),
        ),
        (
            "break",
            "",
            "let u = if c { break; if d { 1 } } else { g() }\n        print(u)",
            at_if(),
        ),
        (
            "continue",
            "",
            "let u = if c { continue; if d { 1 } } else { g() }\n        print(u)",
            at_if(),
        ),
        (
            "panic",
            "",
            "let u = if c { panic(\"x\"); if d { 1 } } else { g() }\n        print(u)",
            at_if(),
        ),
        (
            "let of type unit?",
            "",
            "let _y: unit? = if c { return; if d { g() } } else { g() }",
            at_if(),
        ),
        (
            "argument of type unit?",
            "",
            "h(if c { return; if d { 1 } } else { g() })",
            at_if(),
        ),
        (
            "argument of type unit",
            "",
            "hu(if c { return; if d { 1 } } else { g() })",
            at_if(),
        ),
        (
            "untyped array element",
            "",
            "let a = [if c { return; if d { 1 } } else { g() }, g()]\n        print(a)",
            at_if(),
        ),
        (
            "struct field of type unit?",
            "",
            "let _s = S(x: if c { return; if d { 1 } } else { g() })",
            at_if(),
        ),
        (
            "interpolation",
            "",
            "let u = \"{if c { return; if d { 1 } } else { g() }}\"\n        print(u)",
            at_if(),
        ),
        (
            "if let on a Some",
            "",
            "if let Some(v) = Some(if c { return; if d { 1 } } else { g() }) { print(v) }",
            at_if(),
        ),
        (
            "array fill",
            "",
            "let u = [if c { return; if d { 1 } } else { g() }; 2]\n        print(u)",
            at_if(),
        ),
        (
            "body of a unit? function",
            "fn t(c: bool, d: bool) -> unit? { if c { return None; if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            at_if(),
        ),
        (
            "return in a unit? function",
            "fn t(c: bool, d: bool) -> unit? { return if c { return None; if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            at_if(),
        ),
        (
            "left operand of ==",
            "",
            "let u = (if c { return; if d { 1 } } else { g() }) == g()\n        print(u)",
            at_if(),
        ),
        (
            "right operand of ==",
            "",
            "let u = g() == (if c { return; if d { 1 } } else { g() })\n        print(u)",
            at_if(),
        ),
        (
            "generic argument",
            "",
            "let u = id(if c { return; if d { 1 } } else { g() })\n        print(u)",
            at_if(),
        ),
        (
            "if let after the jump",
            "",
            "let u = if c { return; if let Some(v) = Some(1) { v } } else { g() }\n        print(u)",
            vec![(Code::UnreachableCode, "if let")],
        ),
        (
            "body of a unit function",
            "fn t(c: bool, d: bool) -> unit { if c { panic(\"x\"); if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            at_if(),
        ),
    ];
    jump_rows(&rows, true);
}

/// The reports of an `if` without an `else` that no jump makes unreachable stay. So do those of
/// a `never` value that is read, and of a jump inside a value that the branch reads. This test
/// passes before and after the fix of its commit: it pins the reports.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table holds a row for each place that reads the value"
)]
fn a_valueless_if_that_no_jump_skips_should_keep_its_reports() {
    let no_value = || vec![(Code::NoValue, "if d")];
    let rows: Vec<JumpRow<'_>> = vec![
        (
            "never block as the value",
            "",
            "let u = { return; if d { 1 } }\n        print(u)",
            vec![(Code::NoValue, "{ return"), (Code::UnreachableCode, "if d")],
        ),
        (
            "never block in parentheses",
            "",
            "let u = if c { ({ return; if d { 1 } }) } else { g() }\n        print(u)",
            vec![(Code::UnreachableCode, "if d")],
        ),
        (
            "never match in a branch",
            "",
            "let u = if c { match n { _ => { return; if d { 1 } } } } else { g() }\n        print(u)",
            vec![(Code::UnreachableCode, "if d")],
        ),
        (
            "reachable, else branch",
            "",
            "let u = if c { g() } else { if d { 1 } }\n        print(u)",
            no_value(),
        ),
        (
            "reachable, match arm",
            "",
            "let u = match n { 1 => { if d { 1 } }; _ => g() }\n        print(u)",
            no_value(),
        ),
        (
            "reachable, let of type unit?",
            "",
            "let _y: unit? = if c { if d { g() } } else { g() }",
            no_value(),
        ),
        (
            "reachable, argument of type unit?",
            "",
            "h(if c { if d { 1 } } else { g() })",
            no_value(),
        ),
        (
            "reachable, argument of type unit",
            "",
            "hu(if c { if d { 1 } } else { g() })",
            no_value(),
        ),
        (
            "reachable, untyped array element",
            "",
            "let a = [if c { if d { 1 } } else { g() }, g()]\n        print(a)",
            no_value(),
        ),
        (
            "reachable, struct field",
            "",
            "let _s = S(x: if c { if d { 1 } } else { g() })",
            no_value(),
        ),
        (
            "reachable, interpolation",
            "",
            "let u = \"{if c { if d { 1 } } else { g() }}\"\n        print(u)",
            no_value(),
        ),
        (
            "reachable, if let on a Some",
            "",
            "if let Some(v) = Some(if c { if d { 1 } } else { g() }) { print(v) }",
            no_value(),
        ),
        (
            "reachable, array fill",
            "",
            "let u = [if c { if d { 1 } } else { g() }; 2]\n        print(u)",
            no_value(),
        ),
        (
            "reachable, body of a unit? function",
            "fn t(c: bool, d: bool) -> unit? { if c { if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            no_value(),
        ),
        (
            "reachable, return in a unit? function",
            "fn t(c: bool, d: bool) -> unit? { return if c { if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            no_value(),
        ),
        (
            "reachable, left operand of ==",
            "",
            "let u = (if c { if d { 1 } } else { g() }) == g()\n        print(u)",
            no_value(),
        ),
        (
            "reachable, right operand of ==",
            "",
            "let u = g() == (if c { if d { 1 } } else { g() })\n        print(u)",
            no_value(),
        ),
        (
            "reachable, generic argument",
            "",
            "let u = id(if c { if d { 1 } } else { g() })\n        print(u)",
            no_value(),
        ),
        (
            "reachable, if let",
            "",
            "let u = if c { if let Some(v) = Some(1) { v } } else { g() }\n        print(u)",
            vec![(Code::NoValue, "if let")],
        ),
        (
            "reachable, body of a unit function",
            "fn t(c: bool, d: bool) -> unit { if c { if d { 1 } } else { g() } }",
            "let _v = t(c, d)",
            vec![(Code::UnusedValue, "1 }")],
        ),
    ];
    jump_rows(&rows, false);
}

/// A statement or a `unit` body discards the value of each branch, but not the unreachable tail of
/// a branch that ends with `never`: W0001 reports that tail, and W0004 does not.
#[test]
fn a_value_after_a_jump_should_report_only_unreachable_code_where_it_is_discarded() {
    with_prelude();
    let mut red = Vec::new();
    for (row, src, unused) in [
        (
            "statement",
            "fn g() {}\nfn main() {\n    let c = true\n    if c { return; 5 } else { g() }\n}",
            None,
        ),
        (
            "branch in a body",
            "fn t(c: bool) { if c { return; 5 } else { print(1) } }\nfn main() {\n    t(true)\n}",
            None,
        ),
        (
            "branch beside a value",
            "fn main() {\n    let c = true\n    if c { return; 5 } else { 6 }\n}",
            Some("6 }"),
        ),
    ] {
        let mut wanted = vec![(
            Code::UnreachableCode,
            line_col(src, src.find('5').expect("a 5")),
            false,
        )];
        wanted.extend(unused.map(|text| {
            let offset = src.find(text).expect("the unused text is in the program");
            (Code::UnusedValue, line_col(src, offset), false)
        }));
        let found = reports(src);
        if found != wanted {
            red.push(format!("row `{row}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// A `main` that has `used` on line 18 and writes `p` after it, so `p` is always written. Before
/// it come `items` and the declarations the rows share. The struct `P` has two `mut self`
/// methods: `bump` returns `unit` and `get` returns `i64`. The enum `U` has a method. The
/// function `g` returns `unit`, `h` takes a `unit?` and `k` returns `i64`.
fn with_mut_self(items: &str, used: &str) -> String {
    format!(
        "struct P {{\n    x: i64\n    fn bump(mut self) {{ self.x += 1 }}\n    fn get(mut self) -> i64 {{ self.x += 1; self.x }}\n}}\nenum U {{\n    A\n    fn log(self) {{}}\n}}\nfn g() {{}}\nfn h(x: unit?) {{}}\nfn k() -> i64 {{ 1 }}\n{items}\nfn main() {{\n    let mut p = P(x: 1)\n    let c = false\n    let o: U? = None\n    {used}\n    p.x = 2\n}}"
    )
}

/// A row of the `with_mut_self` table: its name, its `items`, its use, and each report wanted in
/// it. A report is its code, a text whose last start in the program is its start, and whether it
/// names the call as its cause.
type MutSelfRow<'a> = (&'a str, &'a str, &'a str, Vec<(Code, &'a str, bool)>);

/// A call of a `mut self` method gives the value of a call of a function: `p.bump()` is a `unit`
/// value as `g()` is, and `p.get()` an `i64` as `k()` is.
#[test]
fn a_mut_self_call_should_give_the_value_of_a_function_call() {
    let rows: &[MutSelfRow<'_>] = &[
        ("bound", "", "let u = p.bump()", vec![]),
        (
            "typed i64",
            "",
            "let x: i64 = p.bump()",
            vec![(Code::NoValue, "p.bump()", true)],
        ),
        ("typed unit?", "", "let y: unit? = p.bump()", vec![]),
        ("unit? argument", "", "h(p.bump())", vec![]),
        (
            "unit? tail",
            "fn f(mut p: P) -> unit? { p.x = 2; p.bump() }",
            "f(mut p)",
            vec![],
        ),
        (
            "if for unit?",
            "",
            "let y: unit? = if c { p.bump() }",
            vec![(Code::NoValue, "if c", false)],
        ),
        (
            "if for unit? argument",
            "",
            "h(if c { p.bump() })",
            vec![(Code::NoValue, "if c", false)],
        ),
        (
            "dropped join",
            "",
            "if c { o?.log() } else if c { p.bump() }",
            vec![],
        ),
        ("array of unit", "", "let a = [p.bump(), g()]", vec![]),
        (
            "array beside i64",
            "",
            "let a = [p.bump(), 1]",
            vec![(Code::NoValue, "p.bump()", true)],
        ),
        ("equal", "", "let b = p.bump() == g()", vec![]),
        ("interpolation", "", "let s = \"{p.bump()}\"", vec![]),
        ("statement", "", "p.bump()", vec![]),
        (
            "unit tail",
            "fn t(mut p: P) -> unit { p.x = 2; p.bump() }",
            "t(mut p)",
            vec![],
        ),
        ("i64 typed", "", "let x: i64 = p.get()", vec![]),
        (
            "i64 statement",
            "",
            "p.get()",
            vec![(Code::UnusedValue, "p.get()", false)],
        ),
        (
            "after a jump",
            "",
            "let u = if c { return; if c { p.bump() } } else { p.bump() }",
            vec![(Code::UnreachableCode, "if c { p.bump() } }", false)],
        ),
    ];
    mut_self_rows(rows);
}

/// Checks each row of `rows` in `with_mut_self`, as written and with function calls. The second
/// form has `g()` in place of `p.bump()` and `k()` in place of `p.get()`, in the wanted texts too.
/// Lists every row that is red.
fn mut_self_rows(rows: &[MutSelfRow<'_>]) {
    with_prelude();
    let swap = |text: &str| text.replace("p.bump()", "g()").replace("p.get()", "k()");
    let mut red = Vec::new();
    for (row, items, used, wanted) in rows {
        let forms = [
            ("as written", with_mut_self(items, used), false),
            (
                "with functions",
                with_mut_self(&swap(items), &swap(used)),
                true,
            ),
        ];
        for (form, src, swapped) in forms {
            let wanted: Vec<_> = (wanted.iter())
                .map(|&(code, text, note)| {
                    let text = if swapped { swap(text) } else { text.to_owned() };
                    let offset = src
                        .rfind(&text)
                        .expect("each wanted text is in its program");
                    (code, line_col(&src, offset), note)
                })
                .collect();
            let Ok(found) = std::panic::catch_unwind(|| reports(&src)) else {
                red.push(format!("row `{row}`, {form}: the checker panicked"));
                continue;
            };
            if found != wanted {
                red.push(format!(
                    "row `{row}`, {form}: found {found:?}, wanted {wanted:?}"
                ));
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

/// GIVEN `fn g1<T>(xs: [T?])` and an array literal of `unit` values as its argument
/// WHEN no element of another type is in the array
/// THEN `T` is `unit`, as on `main`; a `unit` beside a number is E0043, in each order
#[test]
fn unit_elements_should_bind_an_open_optional_element_type() {
    let decls = "fn g1<T>(xs: [T?]) {}\nfn main() {\n    ";
    let rows: [(&str, &[Wanted]); 4] = [
        ("g1([print(1), print(2)])", &[]),
        ("g1([print(1), None])", &[]),
        ("g1([print(1), 2])", &[(Code::NoValue, (3, 9))]),
        ("g1([2, print(1)])", &[(Code::NoValue, (3, 12))]),
    ];
    for (call, expected) in rows {
        codes_row(call, &format!("{decls}{call}\n}}"), expected);
    }
}

/// Declarations shared by the `Some`, `dbg`, and optional-array tables, with `items` before `main`
/// and `used` inside `main`.
fn with_some_and_dbg(items: &str, used: &str) -> String {
    format!(
        "type UOpt = unit?\ntype Opt<T> = T?\ntype Opt2<T> = Opt<T>\nenum E {{\n    A\n    B\n}}\nenum GBox<T> {{\n    V(T)\n}}\nstruct S {{\n    x: unit?\n}}\nfn g() {{}}\nfn id<T>(x: T) -> T {{ x }}\nfn pick<T>(a: T, b: T) -> T {{ a }}\nfn pair_opt<T>(a: T?, b: T) -> T? {{ a }}\nfn pair_opt_rev<T>(a: T, b: T?) -> T? {{ b }}\nfn pair_opt_two<T>(a: T??, b: T) -> T?? {{ a }}\nfn pair_opt_two_rev<T>(a: T, b: T??) -> T?? {{ b }}\n{items}\nfn main() {{\n    let b = true\n    let c = true\n    let d = true\n    let n = 1\n    let o: unit? = None\n    let e = E.A\n    {used}\n}}"
    )
}

/// One row of the `with_some_and_dbg` tables: row name, extra items, statement in `main`, and
/// wanted reports. Each report is `(code, text)`, at the last start of `text` in the program.
type SomeDbgRow<'a> = (&'a str, &'a str, &'a str, Vec<(Code, &'a str)>);

/// Checks each row of `rows` in `with_some_and_dbg` and lists every failing row.
fn some_dbg_rows(rows: &[SomeDbgRow<'_>]) {
    with_prelude();
    let mut red = Vec::new();
    for (row, items, used, wanted) in rows {
        let src = with_some_and_dbg(items, used);
        let wanted: Vec<_> = (wanted.iter())
            .map(|&(code, text)| {
                let offset = src
                    .rfind(text)
                    .expect("each wanted text should appear in its program");
                (code, line_col(&src, offset), false)
            })
            .collect();
        let Ok(found) = std::panic::catch_unwind(|| reports(&src)) else {
            red.push(format!("row `{row}`: the checker panicked"));
            continue;
        };
        if found != wanted {
            red.push(format!("row `{row}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every failing `Some` form and context"
)]
fn some_of_an_if_without_else_should_report_no_value() {
    let at_c = || vec![(Code::NoValue, "if c")];
    let at_d = || vec![(Code::NoValue, "if d")];
    let at_if_let = || vec![(Code::NoValue, "if let")];
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "typed let",
            "",
            "let _y: unit? = Some(if c { g() })",
            at_c(),
        ),
        ("untyped let", "", "let _y = Some(if c { g() })", at_c()),
        (
            "typed Option.Some",
            "",
            "let _y: unit? = Option.Some(if c { g() })",
            at_c(),
        ),
        (
            "untyped Option.Some",
            "",
            "let _y = Option.Some(if c { g() })",
            at_c(),
        ),
        (
            "typed Option<unit>.Some",
            "",
            "let _y: unit? = Option<unit>.Some(if c { g() })",
            at_c(),
        ),
        (
            "untyped Option<unit>.Some",
            "",
            "let _y = Option<unit>.Some(if c { g() })",
            at_c(),
        ),
        (
            "typed closed alias",
            "",
            "let _y: unit? = UOpt.Some(if c { g() })",
            at_c(),
        ),
        (
            "untyped closed alias",
            "",
            "let _y = UOpt.Some(if c { g() })",
            at_c(),
        ),
        (
            "typed generic alias",
            "",
            "let _y: unit? = Opt.Some(if c { g() })",
            at_c(),
        ),
        (
            "untyped generic alias",
            "",
            "let _y = Opt.Some(if c { g() })",
            at_c(),
        ),
        (
            "member join with Option.Some",
            "",
            "let _a = [Option.Some(if c { if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join with Option<unit>.Some",
            "",
            "let _a = [Option<unit>.Some(if c { if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join with closed alias",
            "",
            "let _a = [UOpt.Some(if c { if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join with generic alias",
            "",
            "let _a = [Opt.Some(if c { if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join direct Some then None",
            "",
            "let _a = [Some(if c { g() }), None]",
            at_c(),
        ),
        (
            "member join None then direct Some",
            "",
            "let _a = [None, Some(if c { g() })]",
            at_c(),
        ),
        (
            "member join nested if in then branch",
            "",
            "let _a = [Some(if c { if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join nested if in else branch",
            "",
            "let _a = [Some(if c { g() } else { if d { g() } }), None]",
            at_d(),
        ),
        (
            "member join None before nested Some",
            "",
            "let _a = [None, Some(if c { if d { g() } } else { g() })]",
            at_d(),
        ),
        (
            "singleton array of nested Some",
            "",
            "let _a = [Some(if c { if d { g() } } else { g() })]",
            at_d(),
        ),
        (
            "member join nested Some then Some(g())",
            "",
            "let _a = [Some(if c { if d { g() } } else { g() }), Some(g())]",
            at_d(),
        ),
        (
            "member join Some(g()) then nested Some",
            "",
            "let _a = [Some(g()), Some(if c { if d { g() } } else { g() })]",
            at_d(),
        ),
        (
            "generic pick nested Some then None",
            "",
            "let _a = pick(Some(if c { if d { g() } } else { g() }), None)",
            at_d(),
        ),
        (
            "generic pick None then nested Some",
            "",
            "let _a = pick(None, Some(if c { if d { g() } } else { g() }))",
            at_d(),
        ),
        (
            "nested Some(Some) beside None",
            "",
            "let _a = [Some(Some(if c { if d { g() } } else { g() })), None]",
            at_d(),
        ),
        (
            "nested Some(Some) beside Some(None)",
            "",
            "let _a = [Some(Some(if c { if d { g() } } else { g() })), Some(None)]",
            at_d(),
        ),
        (
            "nested Some(Some) beside Some(Some(g()))",
            "",
            "let _a = [Some(Some(if c { if d { g() } } else { g() })), Some(Some(g()))]",
            at_d(),
        ),
        (
            "member join settled coalesce inside Some",
            "",
            "let _a = [Some(if c { o ?? if d { g() } } else { g() }), None]",
            at_d(),
        ),
        (
            "member join loop inside Some",
            "",
            "let _a = [Some(loop { break if c { if d { g() } } else { g() } }), None]",
            at_d(),
        ),
        (
            "member join dbg inside Some",
            "",
            "let _a = [Some(dbg(if c { if d { g() } } else { g() })), None]",
            at_d(),
        ),
        (
            "member join enum if let inside Some",
            "",
            "let _a = [Some(if let E.A = e { if c { g() } } else { g() }), None]",
            at_c(),
        ),
        (
            "member join optional if let inside Some",
            "",
            "let _a = [Some(if let _x = o { if c { g() } } else { g() }), None]",
            at_c(),
        ),
        (
            "member join match inside Some",
            "",
            "let _a = [Some(match n { 1 => if c { g() }; _ => g() }), None]",
            at_c(),
        ),
        (
            "return Some",
            "fn f(c: bool) -> unit? { return Some(if c { g() }) }",
            "let _v = f(c)",
            at_c(),
        ),
        (
            "left side of coalesce",
            "",
            "let _a = Some(if c { g() }) ?? g()",
            at_c(),
        ),
        (
            "right side of coalesce",
            "",
            "let _a = o ?? Some(if c { g() })",
            at_c(),
        ),
        (
            "equality operand",
            "",
            "let _a = Some(if c { g() }) == None",
            at_c(),
        ),
        (
            "struct field",
            "",
            "let _a = S(x: Some(if c { g() }))",
            at_c(),
        ),
        (
            "generic enum payload",
            "",
            "let _a = GBox.V(Some(if c { g() }))",
            at_c(),
        ),
        (
            "match arm",
            "",
            "let _a = match n { 1 => Some(if c { g() }); _ => None }",
            at_c(),
        ),
        (
            "if branch",
            "",
            "let _a = if b { Some(if c { g() }) } else { None }",
            at_c(),
        ),
        (
            "loop break",
            "",
            "let _a = loop { break Some(if c { g() }) }",
            at_c(),
        ),
        (
            "if with never branch",
            "",
            "let _a = Some(if c { return })",
            at_c(),
        ),
        ("dropped statement", "", "Some(if c { g() })", at_c()),
        (
            "dropped if branch",
            "",
            "if b { Some(if c { g() }) }",
            at_c(),
        ),
        (
            "labeled Some argument",
            "",
            "let _a = Some(x: if c { g() })",
            vec![(Code::LabeledArgument, "x:"), (Code::NoValue, "if c")],
        ),
        (
            "block inside Some",
            "",
            "let _a = Some({ if c { g() } })",
            at_c(),
        ),
        (
            "optional if let inside Some",
            "",
            "let _a = Some(if let _x = o { g() })",
            at_if_let(),
        ),
        (
            "enum if let inside Some",
            "",
            "let _a = Some(if let E.A = e { g() })",
            at_if_let(),
        ),
        (
            "loop break if inside Some",
            "",
            "let _a = Some(loop { break if c { g() } })",
            at_c(),
        ),
        (
            "direct nested Some(Some)",
            "",
            "let _a = Some(Some(if c { g() }))",
            at_c(),
        ),
        (
            "generic pair_opt with Option.Some",
            "",
            "let _a = pair_opt(Option.Some(if c { if d { g() } } else { g() }), g())",
            at_d(),
        ),
        (
            "generic pair_opt_rev with Option.Some",
            "",
            "let _a = pair_opt_rev(g(), Option.Some(if c { if d { g() } } else { g() }))",
            at_d(),
        ),
        (
            "generic pair_opt with generic alias Some",
            "",
            "let _a = pair_opt(Opt.Some(if c { if d { g() } } else { g() }), g())",
            at_d(),
        ),
        (
            "generic pair_opt_rev with generic alias Some",
            "",
            "let _a = pair_opt_rev(g(), Opt.Some(if c { if d { g() } } else { g() }))",
            at_d(),
        ),
        (
            "generic pair_opt with chained alias Some",
            "",
            "let _a = pair_opt(Opt2.Some(if c { if d { g() } } else { g() }), g())",
            at_d(),
        ),
        (
            "generic pair_opt with Option.Some of dbg",
            "",
            "let _a = pair_opt(Option.Some(dbg(if c { if d { g() } } else { g() })), g())",
            at_d(),
        ),
        (
            "generic pair_opt_two with Some of Option.Some",
            "",
            "let _a = pair_opt_two(Some(Option.Some(if c { if d { g() } } else { g() })), g())",
            at_d(),
        ),
        (
            "generic pair_opt_two_rev with Some of Option.Some",
            "",
            "let _a = pair_opt_two_rev(g(), Some(Option.Some(if c { if d { g() } } else { g() })))",
            at_d(),
        ),
        (
            "generic pair_opt_two with Option.Some of Some",
            "",
            "let _a = pair_opt_two(Option.Some(Some(if c { if d { g() } } else { g() })), g())",
            at_d(),
        ),
        (
            "generic pair_opt_two with Some of dbg of Option.Some",
            "",
            "let _a = pair_opt_two(Some(dbg(Option.Some(if c { if d { g() } } else { g() }))), g())",
            at_d(),
        ),
    ];
    some_dbg_rows(&rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every failing `dbg` form and context"
)]
fn dbg_of_an_if_without_else_should_report_no_value() {
    let at_c = || vec![(Code::NoValue, "if c")];
    let at_d = || vec![(Code::NoValue, "if d")];
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "lifted let",
            "",
            "let _y: unit? = dbg(if c { g() })",
            at_c(),
        ),
        (
            "typed Some of dbg",
            "",
            "let _y: unit? = Some(dbg(if c { g() }))",
            at_c(),
        ),
        (
            "untyped Some of dbg",
            "",
            "let _y = Some(dbg(if c { g() }))",
            at_c(),
        ),
        (
            "unit? function tail",
            "fn f(c: bool) -> unit? { dbg(if c { g() }) }",
            "let _v = f(c)",
            at_c(),
        ),
        (
            "return in unit? function",
            "fn f(c: bool) -> unit? { return dbg(if c { g() }) }",
            "let _v = f(c)",
            at_c(),
        ),
        (
            "lifted nested dbg",
            "",
            "let _y: unit? = dbg(dbg(if c { g() }))",
            at_c(),
        ),
        (
            "lifted loop break dbg",
            "",
            "let _y: unit? = loop { break dbg(if c { g() }) }",
            at_c(),
        ),
        (
            "member join id of dbg",
            "",
            "let _a = [id(dbg(if c { if d { 1 } } else { g() })), None]",
            at_d(),
        ),
        (
            "member join id of nested dbg",
            "",
            "let _a = [id(dbg(dbg(if c { if d { 1 } } else { g() }))), None]",
            at_d(),
        ),
        (
            "array of dbg and unit",
            "",
            "let _a = [dbg(if c { if d { 1 } } else { g() }), g()]",
            at_d(),
        ),
        (
            "if branch with dbg",
            "",
            "let _a = if b { dbg(if c { if d { 1 } } else { g() }) } else { g() }",
            at_d(),
        ),
        (
            "match arm with dbg",
            "",
            "let _a = match n { 1 => dbg(if c { if d { 1 } } else { g() }); _ => g() }",
            at_d(),
        ),
        (
            "member join id of block with dbg",
            "",
            "let _a = [id({ dbg(if c { if d { 1 } } else { g() }) }), None]",
            at_d(),
        ),
        (
            "member join id of if with dbg",
            "",
            "let _a = [id(if b { dbg(if c { if d { 1 } } else { g() }) } else { g() }), None]",
            at_d(),
        ),
        (
            "nested array with dbg",
            "",
            "let _a = [[dbg(if c { if d { 1 } } else { g() }), g()]]",
            at_d(),
        ),
        (
            "equality with dbg",
            "",
            "let _a = dbg(if c { if d { 1 } } else { g() }) == g()",
            at_d(),
        ),
        (
            "generic pick with dbg",
            "",
            "let _a = pick(dbg(if c { if d { 1 } } else { g() }), g())",
            at_d(),
        ),
    ];
    some_dbg_rows(&rows);
}

#[test]
fn array_of_unit_with_if_without_else_should_lift_to_optional_array() {
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "optional array literal",
            "",
            "let _a: [unit]? = [if c { g() }]",
            vec![],
        ),
        (
            "optional array fill",
            "",
            "let _a: [unit]? = [if c { g() }; 2]",
            vec![],
        ),
        (
            "optional nested array",
            "",
            "let _a: [[unit]]? = [[if c { g() }]]",
            vec![],
        ),
        (
            "array of optional unit array",
            "",
            "let _a: [[unit]?] = [[if c { g() }]]",
            vec![],
        ),
        (
            "member join array literal beside None",
            "",
            "let _a = [[if c { g() }], None]",
            vec![],
        ),
        (
            "member join array fill beside None",
            "",
            "let _a = [[if c { g() }; 2], None]",
            vec![],
        ),
    ];
    some_dbg_rows(&rows);
}

#[test]
fn valueless_should_ignore_written_match_with_unit_type() {
    let src = "fn main() {}";
    let program = parse_ok(src);
    let checker = Checker::new(&program, src, "");
    let span = Span::new(0, 1);
    let make_match = |made| {
        let valued_arm = tir::Arm {
            pattern: tir::Pattern {
                kind: tir::PatternKind::Wild,
                span,
            },
            bindings: Vec::new(),
            guard: None,
            body: tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(tir::Expr::new(
                    tir::ExprKind::Int(1),
                    Type::I64,
                    span,
                ))),
                ty: Type::I64,
            },
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        let fallback_arm = tir::Arm {
            pattern: tir::Pattern {
                kind: tir::PatternKind::Wild,
                span,
            },
            bindings: Vec::new(),
            guard: None,
            body: tir::Block {
                stmts: Vec::new(),
                value: None,
                ty: Type::UNIT,
            },
            reachable: true,
            made,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        tir::Expr::new(
            tir::ExprKind::Match {
                scrutinee: Box::new(tir::Expr::new(tir::ExprKind::Int(0), Type::I64, span)),
                temp: tir::LocalId(0),
                arms: vec![valued_arm, fallback_arm],
                cover: None,
                cover_header: None,
            },
            Type::UNIT,
            span,
        )
    };
    assert_eq!(checker.valueless(&make_match(false)), None);
    assert_eq!(checker.valueless(&make_match(true)), Some((span, true)));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every must-pass `Some` and optional-array control row"
)]
fn some_and_array_unit_controls_should_keep_existing_behavior() {
    let at_c = || vec![(Code::NoValue, "if c")];
    let at_d = || vec![(Code::NoValue, "if d")];
    let at_if_let = || vec![(Code::NoValue, "if let")];
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "Some of unit call, unchanged",
            "",
            "let _a = Some(g())",
            vec![],
        ),
        (
            "Some of if with else, unchanged",
            "",
            "let _a = Some(if c { g() } else { g() })",
            vec![],
        ),
        (
            "Some of unit local from if, unchanged",
            "",
            "let u = if c { g() }; let _a = Some(u)",
            vec![],
        ),
        (
            "Some of unit array literal, unchanged",
            "",
            "let _a = Some([if c { g() }])",
            vec![],
        ),
        (
            "Some of unit array fill, unchanged",
            "",
            "let _a = Some([if c { g() }; 2])",
            vec![],
        ),
        (
            "member join Some of unit array beside None, unchanged",
            "",
            "let _a = [Some([if c { g() }]), None]",
            vec![],
        ),
        (
            "member join Some of nested unit array beside None, unchanged",
            "",
            "let _a = [Some([if c { if d { g() } } else { g() }]), None]",
            vec![],
        ),
        (
            "member join Some of unit array fill beside None, unchanged",
            "",
            "let _a = [Some([if c { g() }; 2]), None]",
            vec![],
        ),
        (
            "array of optional unit literal, unchanged",
            "",
            "let _a: [unit?] = [if c { g() }]",
            at_c(),
        ),
        (
            "array of optional unit fill, unchanged",
            "",
            "let _a: [unit?] = [if c { g() }; 2]",
            at_c(),
        ),
        (
            "nested array of optional unit, unchanged",
            "",
            "let _a: [[unit?]] = [[if c { g() }]]",
            at_c(),
        ),
        (
            "optional array of optional unit, unchanged",
            "",
            "let _a: [unit?]? = [if c { g() }]",
            at_c(),
        ),
        (
            "optional array with valued if without else, unchanged",
            "",
            "let _a: [unit]? = [if c { 1 }]",
            at_c(),
        ),
        (
            "optional array with nested valued if without else, unchanged",
            "",
            "let _a: [unit]? = [if c { if d { 1 } } else { g() }]",
            at_d(),
        ),
        (
            "optional array fill with nested valued if without else, unchanged",
            "",
            "let _a: [unit]? = [if c { if d { 1 } } else { g() }; 2]",
            at_d(),
        ),
        (
            "Some of unit if for optional i64, unchanged",
            "",
            "let _y: i64? = Some(if c { g() })",
            at_c(),
        ),
        (
            "nested open array settles to valueless if, unchanged",
            "",
            "let _a = [[if c { if d { 1 } } else { g() }], [g()]]",
            at_d(),
        ),
        (
            "nested open array fill settles to valueless if, unchanged",
            "",
            "let _a = [[if c { if d { 1 } } else { g() }; 2], [g(); 2]]",
            at_d(),
        ),
        (
            "settled array with valueless if branch, unchanged",
            "",
            "let _a = [if c { if d { 1 } } else { g() }]",
            at_d(),
        ),
        (
            "settled array with valueless enum if let branch, unchanged",
            "",
            "let _a = [if c { if let E.A = e { 1 } } else { g() }]",
            at_if_let(),
        ),
        (
            "settled array with valueless optional if let branch, unchanged",
            "",
            "let _a = [if c { if let _x = o { 1 } } else { g() }]",
            at_if_let(),
        ),
        (
            "generic pair_opt with valid Option.Some if-else, unchanged",
            "",
            "let _a = pair_opt(Option.Some(if c { g() } else { g() }), g())",
            vec![],
        ),
        (
            "generic pair_opt with user Some method on unit if, unchanged",
            "struct W {\n    _n: i64\n    fn Some(self, _x: unit) -> unit? { None }\n}",
            "let w = W(_n: 0); let _a = pair_opt(w.Some(if c { g() }), g())",
            vec![],
        ),
        (
            "member join settled generic call inside Some, unchanged",
            "",
            "let _a = [Some(id(g())), None]",
            vec![],
        ),
    ];
    some_dbg_rows(&rows);
}

#[test]
fn return_unit_value_should_be_accepted_and_settle_open_locals() {
    with_prelude();
    let mut red = Vec::new();
    for (row, src, wanted) in [
        (
            "no return type",
            "fn g() {}\nfn f() {\n    return g()\n}\nfn main() { f() }",
            vec![],
        ),
        (
            "explicit unit return",
            "fn g() {}\nfn f() -> unit {\n    return g()\n}\nfn main() { f() }",
            vec![],
        ),
        (
            "unit alias return",
            "type U = unit\nfn g() {}\nfn f() -> U {\n    return g()\n}\nfn main() { f() }",
            vec![],
        ),
        (
            "main without return type",
            "fn g() {}\nfn main() {\n    return g()\n}",
            vec![],
        ),
        (
            "main with unit return",
            "fn g() {}\nfn main() -> unit {\n    return g()\n}",
            vec![],
        ),
        (
            "if without else",
            "fn g() {}\nfn f(c: bool) {\n    return if c { g() }\n}\nfn main() { f(true) }",
            vec![],
        ),
        (
            "if with else",
            "fn g() {}\nfn f(c: bool) {\n    return if c { g() } else { g() }\n}\nfn main() { f(true) }",
            vec![],
        ),
        (
            "open local settled by return then unit annotation",
            "fn main() {\n    let a = None\n    if let x = a { return x }\n    let _: unit? = a\n}",
            vec![],
        ),
        (
            "open local settled by unit annotation then return",
            "fn main() {\n    let a = None\n    let _: unit? = a\n    if let x = a { return x }\n}",
            vec![],
        ),
        (
            "open local settled by return disagrees with i64 annotation",
            "fn main() {\n    let a = None\n    if let x = a { return x }\n    let _: i64? = a\n}",
            vec![(Code::Mismatch, (4, 19), vec![(3, 27)])],
        ),
        (
            "open local settled by return fails waiting bound",
            "interface Show {\n    fn show(self)\n}\nfn need_show<T: Show>(_x: T?) {}\nfn main() {\n    let a = None\n    need_show(a)\n    if let x = a { return x }\n}",
            vec![(Code::NotConform, (7, 5), vec![(4, 17)])],
        ),
        (
            "failed unit call does not cascade E0037",
            "fn g(x: i64) {}\nfn f() {\n    return g(\"bad\")\n}\nfn main() {}",
            vec![(Code::Mismatch, (3, 14), vec![(1, 9)])],
        ),
    ] {
        let got = found(src);
        if got != wanted {
            red.push(format!("row `{row}`: found {got:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn return_unit_value_controls_should_keep_existing_diagnostics() {
    with_prelude();
    fix_rows(&[FixRow {
        id: "settled i64 open local offers i64 fix, unchanged",
        src: "fn f() { let a = None; let _: i64? = a; if let x = a { return x } }\nfn main() {}"
            .to_owned(),
        reports: vec![
            Report::new(Code::UnexpectedReturnValue, ("return ", "x"))
                .secondary(&[("fn ", "f")])
                .fix(false, 1, ("f() {", "f() -> i64 {")),
        ],
    }]);
    let mut red = Vec::new();
    for (row, src, wanted) in [
        (
            "failed non-unit call keeps E0032 and E0037, unchanged",
            "fn h(x: i64) -> i64 { x }\nfn f() {\n    return h(\"bad\")\n}\nfn main() {}",
            vec![
                (Code::UnexpectedReturnValue, (3, 12), vec![(2, 4)]),
                (Code::Mismatch, (3, 14), vec![(1, 9)]),
            ],
        ),
        (
            "valueless if in return stays E0043, unchanged",
            "fn f(c: bool) {\n    return if c { 1 }\n}\nfn main() { f(true) }",
            vec![(Code::NoValue, (2, 12), vec![])],
        ),
        (
            "return panic stays E0043, unchanged",
            "fn f() {\n    return panic(\"stop\")\n}\nfn main() { f() }",
            vec![(Code::NoValue, (2, 12), vec![])],
        ),
        (
            "bare return in main with unit return, unchanged",
            "fn main() -> unit {\n    return\n}",
            vec![],
        ),
        (
            "bare return in unit alias function, unchanged",
            "type U = unit\nfn f() -> U {\n    return\n}\nfn main() { f() }",
            vec![],
        ),
        (
            "main with unit return, unchanged",
            "fn main() -> unit {}",
            vec![],
        ),
        (
            "main with unit alias return, unchanged",
            "type U = unit\nfn main() -> U {}",
            vec![],
        ),
    ] {
        let got = found(src);
        if got != wanted {
            red.push(format!("row `{row}`: found {got:?}, wanted {wanted:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn wrapped_arg_should_match_only_dbg_and_untyped_option_some() {
    // GIVEN calls to `dbg`, `Some`, `Option.Some`, alias `Opt.Some`, and non-matching calls
    let src = "\
type Opt<T> = T?
fn main() {
    let _a = dbg(1)
    let _b = Some(1)
    let _c = Option.Some(1)
    let _d = Opt.Some(1)
    let _e = Option.Some<i64>(1)
    let _f = Option.other(1)
    let _g = w.Some(1)
    let _h = Option<i64>.Some(1)
    let _i = foo(1)
}
";
    let program = parse_ok(src);
    let prelude = prelude_program(PRELUDE_SOURCE);
    let mut checker = Checker::new(&program, src, &prelude.text);
    let option =
        |item: &&ast::Item| matches!(item, ast::Item::Enum(e) if e.name.name == Symbol::OPTION);
    let items: Vec<&ast::Item> = program
        .items
        .iter()
        .chain(prelude.program.items.iter().filter(|item| !option(item)))
        .collect();
    drop(checker.declare_items(&items, program.items.len(), &program.broken));
    let main_fn = program
        .items
        .iter()
        .find_map(|item| match item {
            ast::Item::Function(f) if f.name.name.as_str() == "main" => Some(f),
            _ => None,
        })
        .expect("main function should exist");
    let exprs: Vec<&ast::Expr> = main_fn
        .body
        .stmts
        .iter()
        .map(|stmt| match &stmt.kind {
            ast::StmtKind::Let { init, .. } => init,
            other => panic!("expected let statement, got {other:?}"),
        })
        .collect();
    // WHEN `wrapped_arg` inspects each expression
    let got: Vec<bool> = exprs
        .iter()
        .map(|e| checker.wrapped_arg(e).is_some())
        .collect();
    // THEN only `dbg`, `Some`, `Option.Some`, and untyped `Opt.Some` match
    assert_eq!(
        got,
        vec![true, true, true, true, false, false, false, false, false]
    );
}

#[test]
fn array_branches_should_descend_into_settled_array_and_optional_unit_joins() {
    // GIVEN an array whose settled `if`/`else` element has type `[unit]` holding a valueless `if`
    let src = "\
fn g() {}
fn main() {
    let c = true
    let b = true
    let d = true
    let _a = [if c { [if b { if d { 1 } } else { g() }] } else { [g()] }]
}
";
    // WHEN checked
    let (_, ds) = checked(src);
    // THEN `array_branches` enters the `[unit]` branch join so `without_value` reports E0043
    assert_eq!(
        errors(src, &ds),
        vec![(Code::NoValue, (6, 30))],
        "settled `[unit]` branch join should keep `NeedsWalk`"
    );

    // GIVEN a settled `If` of type `unit?` wrapping a valueless no-`else` `If`
    let empty = "fn main() {}";
    let program = parse_ok(empty);
    let checker = Checker::new(&program, empty, "");
    let span = Span::new(0, 1);
    let valueless_if = tir::Expr::new(
        tir::ExprKind::If {
            cond: Box::new(tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span)),
            then_block: tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(tir::Expr::new(
                    tir::ExprKind::Int(1),
                    Type::I64,
                    span,
                ))),
                ty: Type::I64,
            },
            else_block: None,
            cover: None,
        },
        Type::UNIT,
        span,
    );
    let opt_unit = Type::optional(Type::UNIT);
    let joined = tir::Expr::new(
        tir::ExprKind::If {
            cond: Box::new(tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span)),
            then_block: tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(tir::Expr::new(
                    tir::ExprKind::Wrap(Box::new(valueless_if)),
                    opt_unit,
                    span,
                ))),
                ty: opt_unit,
            },
            else_block: Some(Box::new(tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(tir::Expr::new(
                    tir::ExprKind::None,
                    opt_unit,
                    span,
                ))),
                ty: opt_unit,
            })),
            cover: None,
        },
        opt_unit,
        span,
    );
    // WHEN `array_branches` classifies the settled `unit?` join
    let status = checker.array_branches(&joined);
    // THEN it returns `NeedsWalk`, not `Clean`
    assert!(status == expr::ArrayBranches::NeedsWalk);
}

#[test]
fn array_branches_should_classify_open_valueless_and_clean_loops() {
    let empty = "fn main() {}";
    let program = parse_ok(empty);
    let mut checker = Checker::new(&program, empty, "");
    let make_loop = |ty: Type, span: Span| {
        tir::Expr::new(
            tir::ExprKind::Loop {
                body: tir::Block {
                    stmts: Vec::new(),
                    value: None,
                    ty: Type::UNIT,
                },
                crossed: false,
                cover: None,
            },
            ty,
            span,
        )
    };
    let open_span = Span::new(0, 1);
    let open_ty = checker.table.fresh(infer::Kind::Any, open_span);
    let open_loop = make_loop(open_ty, open_span);
    assert!(checker.array_branches(&open_loop) == expr::ArrayBranches::Open);

    let valueless_span = Span::new(1, 2);
    checker.body.memos.loop_branches.insert(
        valueless_span,
        expr::LoopBranches {
            valueless: Some((valueless_span, false)),
            unlifted: None,
        },
    );
    let valueless_loop = make_loop(Type::UNIT, valueless_span);
    assert!(checker.array_branches(&valueless_loop) == expr::ArrayBranches::NeedsWalk);

    let unlifted_span = Span::new(2, 3);
    checker.body.memos.loop_branches.insert(
        unlifted_span,
        expr::LoopBranches {
            valueless: None,
            unlifted: Some((unlifted_span, false)),
        },
    );
    let unlifted_loop = make_loop(Type::UNIT, unlifted_span);
    assert!(checker.array_branches(&unlifted_loop) == expr::ArrayBranches::Clean);

    let clean_loop = make_loop(Type::UNIT, Span::new(3, 4));
    assert!(checker.array_branches(&clean_loop) == expr::ArrayBranches::Clean);
}

#[test]
fn without_value_should_select_loop_branch_by_mode_and_keep_if_let_flag() {
    let empty = "fn main() {}";
    let program = parse_ok(empty);
    let mut checker = Checker::new(&program, empty, "");
    let loop_span = Span::new(0, 1);
    let valueless_span = Span::new(1, 2);
    let unlifted_span = Span::new(2, 3);
    checker.body.memos.loop_branches.insert(
        loop_span,
        expr::LoopBranches {
            valueless: Some((valueless_span, true)),
            unlifted: Some((unlifted_span, false)),
        },
    );
    let loop_expr = tir::Expr::new(
        tir::ExprKind::Loop {
            body: tir::Block {
                stmts: Vec::new(),
                value: None,
                ty: Type::UNIT,
            },
            crossed: false,
            cover: None,
        },
        Type::UNIT,
        loop_span,
    );
    assert_eq!(checker.valueless(&loop_expr), Some((valueless_span, true)));
    assert_eq!(checker.unlifted(&loop_expr), Some((unlifted_span, false)));
}

#[test]
fn valueless_and_unlifted_should_check_array_literal_and_fill_elements() {
    // GIVEN synthetic `ArrayLit` and `ArrayFill` nodes holding either a valueless no-`else` `if`
    //   (`then` type `i64`) or a `unit`-branch no-`else` `if` (`then` type `unit`)
    let empty = "fn main() {}";
    let program = parse_ok(empty);
    let checker = Checker::new(&program, empty, "");
    let span = Span::new(0, 1);
    let make_no_else = |then_expr: tir::Expr, then_ty: Type| {
        tir::Expr::new(
            tir::ExprKind::If {
                cond: Box::new(tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span)),
                then_block: tir::Block {
                    stmts: Vec::new(),
                    value: Some(Box::new(then_expr)),
                    ty: then_ty,
                },
                else_block: None,
                cover: None,
            },
            Type::UNIT,
            span,
        )
    };
    let valueless_if = || {
        make_no_else(
            tir::Expr::new(tir::ExprKind::Int(1), Type::I64, span),
            Type::I64,
        )
    };
    let unit_if = || {
        make_no_else(
            tir::Expr::new(tir::ExprKind::Unit, Type::UNIT, span),
            Type::UNIT,
        )
    };
    let len = || Box::new(tir::Expr::new(tir::ExprKind::Int(2), Type::I64, span));
    let array_ty = Type::array(Type::UNIT);

    let bad_lit = tir::Expr::new(
        tir::ExprKind::ArrayLit(vec![valueless_if()]),
        array_ty,
        span,
    );
    let bad_fill = tir::Expr::new(
        tir::ExprKind::ArrayFill {
            value: Box::new(valueless_if()),
            len: len(),
        },
        array_ty,
        span,
    );
    let ok_lit = tir::Expr::new(tir::ExprKind::ArrayLit(vec![unit_if()]), array_ty, span);
    let ok_fill = tir::Expr::new(
        tir::ExprKind::ArrayFill {
            value: Box::new(unit_if()),
            len: len(),
        },
        array_ty,
        span,
    );

    // WHEN `valueless` and `unlifted` inspect each array node
    // THEN both reject the valueless `if` element, and `unlifted` accepts the `unit`-branch `if`
    //   because array elements switch from `Lifted` to `Valued`
    for (row, expr) in [("ArrayLit", &bad_lit), ("ArrayFill", &bad_fill)] {
        assert_eq!(
            checker.valueless(expr),
            Some((span, false)),
            "{row} valueless"
        );
        assert_eq!(
            checker.unlifted(expr),
            Some((span, false)),
            "{row} unlifted"
        );
    }
    for (row, expr) in [("ArrayLit", &ok_lit), ("ArrayFill", &ok_fill)] {
        assert_eq!(checker.valueless(expr), None, "{row} valueless");
        assert_eq!(checker.unlifted(expr), None, "{row} unlifted");
    }
}

#[test]
fn own_join_should_descend_into_blocks_and_wrapped_args() {
    // GIVEN block and `Option.Some` expressions wrapping an `if`/`else`
    let src = "\
fn main() {
    let _a = { if true { 1 } else { 2 } }
    let _b = Option.Some({ if true { 1 } else { 2 } })
}
";
    let program = parse_ok(src);
    let checker = Checker::new(&program, src, "");
    let main_fn = program
        .items
        .iter()
        .find_map(|item| match item {
            ast::Item::Function(f) if f.name.name.as_str() == "main" => Some(f),
            _ => None,
        })
        .expect("main function should exist");
    let exprs: Vec<&ast::Expr> = main_fn
        .body
        .stmts
        .iter()
        .map(|stmt| match &stmt.kind {
            ast::StmtKind::Let { init, .. } => init,
            other => panic!("expected let statement, got {other:?}"),
        })
        .collect();
    // WHEN `own_join` inspects each expression
    // THEN both descend through the block and wrapper to `JoinForm::If`
    assert!(matches!(
        checker.own_join(exprs[0]),
        Some((join::JoinForm::If, _))
    ));
    assert!(matches!(
        checker.own_join(exprs[1]),
        Some((join::JoinForm::If, _))
    ));
}

#[test]
fn settled_loop_break_should_report_no_value_in_valued_and_some_contexts() {
    let at_d = || vec![(Code::NoValue, "if d")];
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "return loop with valueless if branch",
            "",
            "return loop { break if c { if d { 1 } } else { g() } }",
            at_d(),
        ),
        (
            "let loop with valueless if branch",
            "",
            "let _x = loop { break if c { if d { 1 } } else { g() } }",
            at_d(),
        ),
        (
            "let loop with second break valueless if branch",
            "",
            "let _x = loop { if c { break g() } else { break if c { if d { 1 } } else { g() } } }",
            at_d(),
        ),
        (
            "array loop first with valueless if branch",
            "",
            "let _x = [loop { break if c { if d { 1 } } else { g() } }, g()]",
            at_d(),
        ),
        (
            "array loop second with valueless if branch",
            "",
            "let _x = [g(), loop { break if c { if d { 1 } } else { g() } }]",
            at_d(),
        ),
        (
            "Some loop with valueless if branch",
            "",
            "let _x = Some(loop { break if c { if d { 1 } } else { g() } })",
            at_d(),
        ),
        (
            "generic id loop with valueless if branch",
            "",
            "let _x = id(loop { break if c { if d { 1 } } else { g() } })",
            at_d(),
        ),
        (
            "array bare break loop with valueless if branch",
            "",
            "let _x = [loop { if c { break if c { if d { 1 } } else { g() } }; break }, g()]",
            at_d(),
        ),
        (
            "Some deferred loop with unit if without else",
            "",
            "let _x = Some(loop { break if c { if d { g() } } else { g() } })",
            at_d(),
        ),
        (
            "Option.Some deferred loop with unit if without else",
            "",
            "let _x = Option.Some(loop { break if c { if d { g() } } else { g() } })",
            at_d(),
        ),
        (
            "Opt.Some deferred loop with unit if without else",
            "",
            "let _x = Opt.Some(loop { break if c { if d { g() } } else { g() } })",
            at_d(),
        ),
        (
            "Some dbg deferred loop with unit if without else",
            "",
            "let _x = Some(dbg(loop { break if c { if d { g() } } else { g() } }))",
            at_d(),
        ),
        (
            "Some nested deferred loop with unit if without else",
            "",
            "let _x = Some(loop { break loop { break if c { if d { g() } } else { g() } } })",
            at_d(),
        ),
        (
            "Some deferred loop first break with unit if without else",
            "",
            "let _x = Some(loop { if c { break if c { if d { g() } } else { g() } } else { break g() } })",
            at_d(),
        ),
        (
            "Some deferred loop second break with unit if without else",
            "",
            "let _x = Some(loop { if c { break g() } else { break if c { if d { g() } } else { g() } } })",
            at_d(),
        ),
        (
            "return print Some to_string deferred loop with unit if without else",
            "",
            "return print(Some(loop { break if c { if d { g() } } else { g() } }).to_string())",
            at_d(),
        ),
    ];
    some_dbg_rows(&rows);
}

#[test]
fn settled_loop_break_controls_should_keep_existing_behavior() {
    let rows: Vec<SomeDbgRow<'_>> = vec![
        (
            "return loop with unit if without else, unchanged",
            "",
            "return loop { break if c { if d { g() } } else { g() } }",
            vec![],
        ),
        (
            "dropped loop statement with valueless if branch, unchanged",
            "",
            "loop { break if c { if d { 1 } } else { g() } }",
            vec![],
        ),
        (
            "dropped join loop with valueless if branch, unchanged",
            "",
            "if c { loop { break if c { if d { 1 } } else { g() } } } else { g() }",
            vec![],
        ),
        (
            "let loop with unit if without else, unchanged",
            "",
            "let _x = loop { break if c { if d { g() } } else { g() } }",
            vec![],
        ),
        (
            "Some loop breaking unit array with if without else, unchanged",
            "",
            "let _x = Some(loop { break [if d { g() }] })",
            vec![],
        ),
    ];
    some_dbg_rows(&rows);
}

/// Shared declarations for the settled `Member`-mode `dbg`, array, open-call, and dropped-join
/// tables. `stmt` starts on line 15, column 5.
fn with_settled_member_context(stmt: &str) -> String {
    format!(
        "enum ValuedEnum {{\n    A(i64)\n    B\n}}\nfn g() {{}}\nfn id<T>(x: T) -> T {{ x }}\nfn main() {{\n    let a = true\n    let b = true\n    let c = true\n    let d = true\n    let oi: i64? = Some(1)\n    let o: unit? = None\n    let e = ValuedEnum.A(1)\n    {stmt}\n}}\nstruct BoxT<T> {{\n    _v: T\n}}\nenum WrapT<T> {{\n    One(T)\n}}\nstruct Cell<T> {{\n    _v: T\n}}\nfn make<T>(x: T) -> BoxT<T> {{ BoxT(_v: x) }}"
    )
}

/// Runs `codes_row` for every row and reports all failing rows together.
fn run_settled_codes_rows(rows: &[(&str, &str, &[Wanted])]) {
    with_prelude();
    let mut red = Vec::new();
    for &(row, stmt, expected) in rows {
        let src = with_settled_member_context(stmt);
        if let Err(err) = std::panic::catch_unwind(|| codes_row(row, &src, expected)) {
            let msg = (err.downcast_ref::<String>().map(String::as_str))
                .or_else(|| err.downcast_ref::<&str>().copied())
                .unwrap_or("row failed");
            red.push(msg.to_string());
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every failing settled Member-mode dbg, array, and coalesce shape"
)]
fn settled_member_dbg_and_arrays_should_reject_valueless_if() {
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "dbg array inner dbg open if",
            "dbg([dbg(if c { if d { 1 } } else { g() })])",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dbg array inner dbg open if beside unit",
            "dbg([dbg(if c { if d { 1 } } else { g() }), g()])",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dbg array unit beside inner dbg open if",
            "dbg([g(), dbg(if c { if d { 1 } } else { g() })])",
            &[(Code::NoValue, (15, 26))],
        ),
        (
            "dbg nested array inner dbg open if",
            "dbg([dbg([if c { if d { 1 } } else { g() }]), [g()]])",
            &[(Code::NoValue, (15, 22))],
        ),
        (
            "dbg nested array unit beside inner dbg open if",
            "dbg([[g()], dbg([if c { if d { 1 } } else { g() }])])",
            &[(Code::NoValue, (15, 29))],
        ),
        (
            "dbg nested array fill inner dbg open if",
            "dbg([dbg([if c { if d { 1 } } else { g() }; 2]), [g(); 2]])",
            &[(Code::NoValue, (15, 22))],
        ),
        (
            "dbg nested array fill unit beside inner dbg open if",
            "dbg([[g(); 2], dbg([if c { if d { 1 } } else { g() }; 2])])",
            &[(Code::NoValue, (15, 32))],
        ),
        (
            "dbg array double inner dbg open if",
            "dbg([dbg(dbg(if c { if d { 1 } } else { g() }))])",
            &[(Code::NoValue, (15, 25))],
        ),
        (
            "double outer dbg array inner dbg open if",
            "dbg(dbg([dbg(if c { if d { 1 } } else { g() })]))",
            &[(Code::NoValue, (15, 25))],
        ),
        (
            "dbg array inner dbg nested no-else if wrapping open if",
            "dbg([dbg(if a { if b { if c { if d { 1 } } else { g() } } } else { g() })])",
            &[(Code::NoValue, (15, 35))],
        ),
        (
            "dbg if then inner dbg open if",
            "dbg(if c { dbg(if c { if d { 1 } } else { g() }) } else { g() })",
            &[(Code::NoValue, (15, 27))],
        ),
        (
            "dbg if else inner dbg open if",
            "dbg(if c { g() } else { dbg(if c { if d { 1 } } else { g() }) })",
            &[(Code::NoValue, (15, 40))],
        ),
        (
            "dbg match first arm inner dbg open if",
            "dbg(match c { true => dbg(if c { if d { 1 } } else { g() }); false => g() })",
            &[(Code::NoValue, (15, 38))],
        ),
        (
            "dbg match second arm inner dbg open if",
            "dbg(match c { true => g(); false => dbg(if c { if d { 1 } } else { g() }) })",
            &[(Code::NoValue, (15, 52))],
        ),
        (
            "dbg array inner dbg open if with if let Some",
            "dbg([dbg(if c { if let Some(n) = oi { n } } else { g() })])",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dbg array inner dbg open if with if let enum",
            "dbg([dbg(if c { if let ValuedEnum.A(n) = e { n } } else { g() })])",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dbg array inner dbg match with valueless if",
            "dbg([dbg(match c { true => if d { 1 }; false => g() })])",
            &[(Code::NoValue, (15, 32))],
        ),
        (
            "dbg array inner dbg block-wrapped valueless if",
            "dbg([dbg(if c { ({ if d { 1 } }) } else { g() })])",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "bare array single open if",
            "[if c { if d { 1 } } else { g() }]",
            &[(Code::NoValue, (15, 13))],
        ),
        (
            "bare array open if beside unit",
            "[if c { if d { 1 } } else { g() }, g()]",
            &[(Code::NoValue, (15, 13))],
        ),
        (
            "bare array unit beside open if",
            "[g(), if c { if d { 1 } } else { g() }]",
            &[(Code::NoValue, (15, 18))],
        ),
        (
            "bare if then inner dbg open if",
            "if c { dbg(if c { if d { 1 } } else { g() }) } else { g() }",
            &[(Code::NoValue, (15, 23))],
        ),
        (
            "bare if else inner dbg open if",
            "if c { g() } else { dbg(if c { if d { 1 } } else { g() }) }",
            &[(Code::NoValue, (15, 36))],
        ),
        (
            "bare match first arm inner dbg open if",
            "match c { true => dbg(if c { if d { 1 } } else { g() }); false => g() }",
            &[(Code::NoValue, (15, 34))],
        ),
        (
            "bare match second arm inner dbg open if",
            "match c { true => g(); false => dbg(if c { if d { 1 } } else { g() }) }",
            &[(Code::NoValue, (15, 48))],
        ),
        (
            "bare loop first break inner dbg open if",
            "loop { if c { break dbg(if c { if d { 1 } } else { g() }) } else { break g() } }",
            &[(Code::NoValue, (15, 36))],
        ),
        (
            "bare loop second break inner dbg open if",
            "loop { if c { break g() } else { break dbg(if c { if d { 1 } } else { g() }) } }",
            &[(Code::NoValue, (15, 55))],
        ),
        (
            "bare loop dbg break beside bare break",
            "loop { if c { break dbg(if c { if d { 1 } } else { g() }) } else { break } }",
            &[(Code::NoValue, (15, 36))],
        ),
        (
            "bare loop bare break beside dbg break",
            "loop { if c { break } else { break dbg(if c { if d { 1 } } else { g() }) } }",
            &[(Code::NoValue, (15, 51))],
        ),
        (
            "bare loop breaking array of open if",
            "loop { if c { break [if c { if d { 1 } } else { g() }] } else { break [g()] } }",
            &[(Code::UnusedValue, (15, 5)), (Code::NoValue, (15, 33))],
        ),
        (
            "bare if array of open if",
            "if c { [if c { if d { 1 } } else { g() }] } else { [g()] }",
            &[(Code::NoValue, (15, 20))],
        ),
        (
            "bare if reversed array of open if",
            "if c { [g()] } else { [if c { if d { 1 } } else { g() }] }",
            &[(Code::NoValue, (15, 35))],
        ),
        (
            "bare if array fill of open if",
            "if c { [if c { if d { 1 } } else { g() }; 2] } else { [g(); 2] }",
            &[(Code::NoValue, (15, 20))],
        ),
        (
            "bare if reversed array fill of open if",
            "if c { [g(); 2] } else { [if c { if d { 1 } } else { g() }; 2] }",
            &[(Code::NoValue, (15, 38))],
        ),
        (
            "bare if Some array of open if",
            "if c { Some([if c { if d { 1 } } else { g() }]) } else { None }",
            &[(Code::NoValue, (15, 25))],
        ),
        (
            "bare if reversed Some array of open if",
            "if c { None } else { Some([if c { if d { 1 } } else { g() }]) }",
            &[(Code::NoValue, (15, 39))],
        ),
        (
            "dropped if lifting array of open if beside None",
            "if c { [if c { if d { 1 } } else { g() }] } else { None }",
            &[(Code::NoValue, (15, 20))],
        ),
        (
            "dropped if lifting array fill of open if beside None",
            "if c { [if c { if d { 1 } } else { g() }; 2] } else { None }",
            &[(Code::NoValue, (15, 20))],
        ),
        (
            "dropped if lifting dbg array of open if beside None",
            "if c { dbg([if c { if d { 1 } } else { g() }]) } else { None }",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "coalesce rhs dbg open if",
            "o ?? dbg(if c { if d { 1 } } else { g() })",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dbg coalesce rhs dbg open if",
            "dbg(o ?? dbg(if c { if d { 1 } } else { g() }))",
            &[(Code::NoValue, (15, 25))],
        ),
        (
            "coalesce rhs bare open if",
            "o ?? (if c { if d { 1 } } else { g() })",
            &[(Code::NoValue, (15, 18))],
        ),
        (
            "dropped if wrapping coalesce bare open if",
            "if c { o ?? (if c { if d { 1 } } else { g() }) } else { g() }",
            &[(Code::NoValue, (15, 25))],
        ),
        (
            "dropped if wrapping coalesce dbg open if",
            "if c { o ?? dbg(if c { if d { 1 } } else { g() }) } else { g() }",
            &[(Code::NoValue, (15, 28))],
        ),
        (
            "coalesce lhs Some array of open if",
            "(if c { Some([if c { if d { 1 } } else { g() }]) } else { None }) ?? [g()]",
            &[(Code::NoValue, (15, 26))],
        ),
        (
            "dbg coalesce lhs Some array of open if",
            "dbg((if c { Some([if c { if d { 1 } } else { g() }]) } else { None }) ?? [g()])",
            &[(Code::NoValue, (15, 30))],
        ),
        (
            "dbg array inner dbg block-wrapped if let Some",
            "dbg([dbg(if c { ({ if let Some(n) = oi { n } }) } else { g() })])",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "dbg array inner dbg block-wrapped if let enum",
            "dbg([dbg(if c { ({ if let ValuedEnum.A(n) = e { n } }) } else { g() })])",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "dropped if wrapping no-else if wrapping array of open if",
            "if c { if d { [if c { if d { 1 } } else { g() }] } } else { g() }",
            &[(Code::NoValue, (15, 27))],
        ),
        (
            "dropped if wrapping generic id Some array of open if",
            "if c { id(Some([if c { if d { 1 } } else { g() }])) } else { None }",
            &[(Code::NoValue, (15, 28))],
        ),
    ];
    run_settled_codes_rows(rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every failing dropped-join lift through dbg, array, and Some"
)]
fn dropped_join_dbg_and_arrays_should_reject_lifted_no_else_if() {
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "dropped if array lift no-else unit if",
            "if c { [if c { g() }, None] } else { [None] }",
            &[(Code::NoValue, (15, 13))],
        ),
        (
            "dropped if reversed array lift no-else unit if",
            "if c { [None] } else { [if c { g() }, None] }",
            &[(Code::NoValue, (15, 29))],
        ),
        (
            "dropped if array lift None before no-else unit if",
            "if c { [None, if c { g() }] } else { [None] }",
            &[(Code::NoValue, (15, 19))],
        ),
        (
            "dropped if dbg array lift no-else unit if",
            "if c { dbg([if c { g() }, None]) } else { [None] }",
            &[(Code::NoValue, (15, 17))],
        ),
        (
            "dropped if array lift dbg no-else unit if",
            "if c { [dbg(if c { g() }), None] } else { [None] }",
            &[(Code::NoValue, (15, 17))],
        ),
        (
            "dropped if array lift None before dbg no-else unit if",
            "if c { [None, dbg(if c { g() })] } else { [None] }",
            &[(Code::NoValue, (15, 23))],
        ),
        (
            "dropped if dbg lift no-else unit if",
            "if c { dbg(if c { g() }) } else { None }",
            &[(Code::NoValue, (15, 16))],
        ),
        (
            "dropped if reversed dbg lift no-else unit if",
            "if c { None } else { dbg(if c { g() }) }",
            &[(Code::NoValue, (15, 30))],
        ),
        (
            "dropped if single-element array lift against None array",
            "if c { [if c { g() }] } else { [None] }",
            &[(Code::NoValue, (15, 13))],
        ),
        (
            "dropped if reversed single-element array lift against None array",
            "if c { [None] } else { [if c { g() }] }",
            &[(Code::NoValue, (15, 29))],
        ),
        (
            "dropped if array fill lift against None fill",
            "if c { [if c { g() }; 2] } else { [None; 2] }",
            &[(Code::NoValue, (15, 13))],
        ),
        (
            "dropped if dbg array fill lift against None fill",
            "if c { [dbg(if c { g() }); 2] } else { [None; 2] }",
            &[(Code::NoValue, (15, 17))],
        ),
        (
            "dropped match array lift no-else unit if",
            "match c { true => [if c { g() }, None]; false => [None] }",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "dropped match dbg lift no-else unit if",
            "match c { true => dbg(if c { g() }); false => None }",
            &[(Code::NoValue, (15, 27))],
        ),
        (
            "dropped loop array lift no-else unit if",
            "loop { if c { break [if c { g() }, None] } else { break [None] } }",
            &[(Code::UnusedValue, (15, 5)), (Code::NoValue, (15, 26))],
        ),
        (
            "dropped loop dbg lift no-else unit if",
            "loop { if c { break dbg(if c { g() }) } else { break None } }",
            &[(Code::NoValue, (15, 29))],
        ),
        (
            "dropped if Some array lift no-else unit if",
            "if c { Some([if c { g() }, None]) } else { None }",
            &[(Code::NoValue, (15, 18))],
        ),
        (
            "dropped if Some lifted no-else unit if beside None",
            "if c { Some(if c { if c { g() } } else { None }) } else { None }",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "dropped if Some lifted valueless if beside None",
            "if c { Some(if c { if d { 1 } } else { None }) } else { None }",
            &[(Code::NoValue, (15, 24))],
        ),
        (
            "dropped if Some dbg lifted valueless if beside None",
            "if c { Some(dbg(if c { if d { 1 } } else { None })) } else { None }",
            &[(Code::NoValue, (15, 28))],
        ),
        (
            "dropped if generic id array lift against None array",
            "if c { id([if c { g() }]) } else { [None] }",
            &[(Code::NoValue, (15, 16))],
        ),
    ];
    run_settled_codes_rows(rows);
}

#[test]
fn dropped_join_open_calls_should_reject_lifted_no_else_if() {
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "dropped if generic struct lift no-else unit if",
            "if c { BoxT(_v: if c { g() }) } else { BoxT(_v: None) }",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dropped if reversed generic struct lift no-else unit if",
            "if c { BoxT(_v: None) } else { BoxT(_v: if c { g() }) }",
            &[(Code::NoValue, (15, 45))],
        ),
        (
            "dropped if generic enum variant lift no-else unit if",
            "if c { WrapT.One(if c { g() }) } else { WrapT.One(None) }",
            &[(Code::NoValue, (15, 22))],
        ),
        (
            "dropped if generic class lift no-else unit if",
            "if c { Cell(_v: if c { g() }) } else { Cell(_v: None) }",
            &[(Code::NoValue, (15, 21))],
        ),
        (
            "dropped if generic call lift no-else unit if",
            "if c { make(if c { g() }) } else { make(None) }",
            &[(Code::NoValue, (15, 17))],
        ),
    ];
    run_settled_codes_rows(rows);
}

#[test]
fn valid_no_else_unit_if_and_dropped_joins_should_stay_accepted() {
    with_prelude();
    let clean_rows = [
        (
            "dbg array inner dbg no-else unit if, unchanged",
            "dbg([dbg(if c { g() })])",
        ),
        (
            "bare dropped if lifting no-else unit if beside None, unchanged",
            "if c { if c { g() } } else { None }",
        ),
        (
            "dropped loop with bare break beside no-else unit if, unchanged",
            "loop { if c { break if c { g() } } else { break } }",
        ),
        (
            "dropped loop with bare break beside open valueless if, unchanged",
            "loop { if c { break if c { if d { 1 } } else { g() } } else { break } }",
        ),
        (
            "dropped if wrapping loop with bare break beside open valueless if, unchanged",
            "if c { loop { if c { break if c { if d { 1 } } else { g() } } else { break } } } else { g() }",
        ),
        (
            "dbg array inner dbg block without value, unchanged",
            "dbg([dbg(if c { ({ let _z = 1 }) } else { g() })])",
        ),
    ];
    for (row, stmt) in clean_rows {
        clean_row(row, &with_settled_member_context(stmt));
    }

    let warning_rows: &[(&str, &str, &[Wanted])] = &[
        (
            "bare dropped if with valueless branch, unchanged",
            "if c { if d { 1 } } else { g() }",
            &[(Code::UnusedValue, (15, 19))],
        ),
        (
            "bare dropped if with Some array of no-else unit if, unchanged",
            "if c { Some([if c { g() }]) } else { None }",
            &[(Code::UnusedValue, (15, 12)), (Code::UnusedValue, (15, 42))],
        ),
        (
            "dropped if lifting array of no-else unit if beside None, unchanged",
            "if c { [if c { g() }] } else { None }",
            &[(Code::UnusedValue, (15, 12)), (Code::UnusedValue, (15, 36))],
        ),
        (
            "dropped if lifting array fill of no-else unit if beside None, unchanged",
            "if c { [if c { g() }; 2] } else { None }",
            &[(Code::UnusedValue, (15, 12)), (Code::UnusedValue, (15, 39))],
        ),
        (
            "dropped if lifting dbg array of no-else unit if beside None, unchanged",
            "if c { dbg([if c { g() }]) } else { None }",
            &[(Code::UnusedValue, (15, 41))],
        ),
        (
            "dbg array inner dbg never block before valueless if, unchanged",
            "dbg([dbg(if c { ({ return; if d { 1 } }) } else { g() })])",
            &[(Code::UnreachableCode, (15, 32))],
        ),
        (
            "bare dropped if with if let Some branch, unchanged",
            "if c { if let Some(n) = oi { n } } else { g() }",
            &[(Code::UnusedValue, (15, 34))],
        ),
        (
            "bare dropped if with if let enum branch, unchanged",
            "if c { if let ValuedEnum.A(n) = e { n } } else { g() }",
            &[(Code::UnusedValue, (15, 41))],
        ),
        (
            "dropped if generic struct of no-else unit if beside unit, unchanged",
            "if c { BoxT(_v: if c { g() }) } else { BoxT(_v: g()) }",
            &[(Code::UnusedValue, (15, 12)), (Code::UnusedValue, (15, 44))],
        ),
    ];
    run_settled_codes_rows(warning_rows);
}

/// Shared declarations for generic `unit`-return inference tests.
const UNIT_RETURN_GENERIC_DECLS: &str = "\
struct C {
    fn get<T>(self) -> T { panic(\"\") }
}
struct S {
    n: i64
    fn get<T>(self) -> T { panic(\"\") }
}
enum E {
    A
    fn get<T>(self) -> T { panic(\"\") }
}
interface I {
    fn get<T>(self) -> T
}
fn make<T>() -> T { panic(\"\") }
fn make_eq<T: Eq>() -> T { panic(\"\") }
fn id<T>(x: T) -> T { x }
fn from_opt<T>(_x: T?) -> T { panic(\"\") }
fn from_arr<T>(_xs: [T]) -> T { panic(\"\") }
fn from_mut<T>(mut x: T) -> T { x = make(); x }
fn pair<T>(_a: T, _b: T) -> T { panic(\"\") }
";

/// Returns the `(line, col)` of the last occurrence of `needle` in `src`.
fn line_and_col_of(src: &str, needle: &str) -> (usize, usize) {
    let offset = src
        .rfind(needle)
        .unwrap_or_else(|| panic!("`{needle}` should appear in {src}"));
    line_col(src, offset)
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every accepting generic unit-return shape"
)]
fn unit_return_should_guide_generic_calls_and_methods() {
    with_prelude();
    let rows: &[(&str, &str, bool)] = &[
        (
            "class generic method in unit return",
            "fn f(c: C) -> unit { return c.get() }",
            true,
        ),
        (
            "free generic function in unit return",
            "fn f() -> unit { return make() }",
            true,
        ),
        ("omitted return type", "fn f() { return make() }", true),
        (
            "main without return type",
            "fn main() { return make() }",
            false,
        ),
        (
            "unit type alias",
            "type U = unit\nfn f() -> U { return make() }",
            true,
        ),
        (
            "struct generic method",
            "fn f(s: S) -> unit { return s.get() }",
            true,
        ),
        (
            "enum generic method",
            "fn f(e: E) -> unit { return e.get() }",
            true,
        ),
        (
            "interface bound generic method",
            "fn f<X: I>(x: X) -> unit { return x.get() }",
            true,
        ),
        (
            "nested generic calls",
            "fn f() -> unit { return id(make()) }",
            true,
        ),
        (
            "generic taking None",
            "fn f() -> unit { return from_opt(None) }",
            true,
        ),
        (
            "generic taking empty array",
            "fn f() -> unit { return from_arr([]) }",
            true,
        ),
        (
            "generic taking Some of generic call",
            "fn f() -> unit { return from_opt(Some(make())) }",
            true,
        ),
        (
            "generic taking two calls",
            "fn f() -> unit { return pair(make(), make()) }",
            true,
        ),
        (
            "if else of generic calls",
            "fn f(c: bool) -> unit { return if c { make() } else { make() } }",
            true,
        ),
        (
            "if let else of generic calls",
            "fn f(o: i64?) -> unit { return if let Some(_v) = o { make() } else { make() } }",
            true,
        ),
        (
            "match of generic calls",
            "fn f(c: bool) -> unit { return match c { true => make(); false => make() } }",
            true,
        ),
        (
            "loop break of generic call",
            "fn f() -> unit { return loop { break make() } }",
            true,
        ),
        (
            "dbg of generic call",
            "fn f() -> unit { return dbg(make()) }",
            true,
        ),
        (
            "block of generic call",
            "fn f() -> unit { return { make() } }",
            true,
        ),
        (
            "parenthesized block of generic call",
            "fn f() -> unit { return ({ make() }) }",
            true,
        ),
        (
            "coalesce with None",
            "fn f() -> unit { return None ?? make() }",
            true,
        ),
        (
            "optional chain with coalesce",
            "fn f(opt_c: C?) -> unit { return opt_c?.get() ?? make() }",
            true,
        ),
        (
            "nested return inside if",
            "fn f(c: bool) -> unit { return if c { return make() } else { make() } }",
            true,
        ),
        (
            "return inside let block",
            "fn f(c: bool) -> unit { let _x = { if c { return make() }; 1 } }",
            true,
        ),
        (
            "return inside open let block",
            "fn f(c: bool) -> unit { let x = { if c { return make() }; None }; let _: i64? = x }",
            true,
        ),
        (
            "return inside open let coalesce restores open let span",
            "fn f() -> unit { let x = None ?? return make(); let _: i64 = x }",
            true,
        ),
        (
            "generic call satisfying Eq bound",
            "fn f() -> unit { return make_eq() }",
            true,
        ),
    ];
    for &(row, body, add_main) in rows {
        let src = if add_main {
            format!("{UNIT_RETURN_GENERIC_DECLS}{body}\nfn main() {{}}")
        } else {
            format!("{UNIT_RETURN_GENERIC_DECLS}{body}")
        };
        clean_row(row, &src);
    }
}

#[test]
fn unit_return_should_disambiguate_bound_methods_via_pick_guide() {
    with_prelude();
    let decls = "\
interface A {
    fn m(self) -> unit
}
interface B {
    fn m(self) -> i64
}
interface AU {
    fn m(self) -> unit?
}
fn id<T>(x: T) -> T { x }
fn make<T>() -> T { panic(\"\") }
";
    for (row, body) in [
        (
            "direct bound method",
            "fn f<X: A & B>(x: X) -> unit { return x.m() }",
        ),
        (
            "bound method in generic call",
            "fn f<X: A & B>(x: X) -> unit { return id(x.m()) }",
        ),
        (
            "bound method in coalesce with open local",
            "fn f<X: A & B>(x: X) -> unit { let o = None; return o ?? x.m() }",
        ),
        (
            "bound method in coalesce with None",
            "fn f<X: A & B>(x: X) -> unit { return None ?? x.m() }",
        ),
        (
            "bound method in if else with generic call",
            "fn f<X: A & B>(x: X, c: bool) -> unit { return if c { x.m() } else { make() } }",
        ),
        (
            "bound method in match with generic call",
            "fn f<X: A & B>(x: X, c: bool) -> unit { return match c { true => x.m(); false => make() } }",
        ),
        (
            "bound method in dbg",
            "fn f<X: A & B>(x: X) -> unit { return dbg(x.m()) }",
        ),
        (
            "bound method in block",
            "fn f<X: A & B>(x: X) -> unit { return { x.m() } }",
        ),
        (
            "bound method prefers unit over optional unit",
            "fn f<X: A & AU>(x: X) -> unit { return x.m() }",
        ),
    ] {
        let src = format!("{decls}{body}\nfn main() {{}}");
        clean_row(row, &src);
    }
}

#[test]
fn unit_return_should_check_bounds_when_inferred_as_unit() {
    with_prelude();
    let decls = "\
interface Show {
    fn show(self)
}
interface Has {
    type Item
}
fn make_show<T: Show>() -> T { panic(\"\") }
fn id<T>(x: T) -> T { x }
fn from_opt_show<T: Show>(_x: T?) -> T { panic(\"\") }
fn take_assoc<T: Has>(_x: T.Item) -> T { panic(\"\") }
";
    for (row, body, needles) in [
        (
            "direct make_show",
            "fn f() -> unit { return make_show() }",
            &["make_show()"][..],
        ),
        (
            "nested id of make_show",
            "fn f() -> unit { return id(make_show()) }",
            &["make_show()"],
        ),
        (
            "dbg of make_show",
            "fn f() -> unit { return dbg(make_show()) }",
            &["make_show()"],
        ),
        (
            "from_opt_show of None",
            "fn f() -> unit { return from_opt_show(None) }",
            &["from_opt_show(None)"],
        ),
        (
            "take_assoc with Has bound",
            "fn f() -> unit { return take_assoc(1) }",
            &["take_assoc(1)"],
        ),
    ] {
        let src = format!("{decls}{body}\nfn main() {{}}");
        let wanted: Vec<Wanted> = needles
            .iter()
            .map(|needle| (Code::NotConform, line_and_col_of(&src, needle)))
            .collect();
        codes_row(row, &src, &wanted);
    }
    let if_src = format!(
        "{decls}fn f(c: bool) -> unit {{ return if c {{ make_show() }} else {{ make_show() }} }}\nfn main() {{}}"
    );
    let first = if_src
        .find("make_show()")
        .expect("first make_show call should exist");
    let second = if_src
        .rfind("make_show()")
        .expect("second make_show call should exist");
    codes_row(
        "if else of make_show",
        &if_src,
        &[
            (Code::NotConform, line_col(&if_src, first)),
            (Code::NotConform, line_col(&if_src, second)),
        ],
    );
}

#[test]
fn unit_return_failed_head_open_joins_should_report_only_head_error() {
    with_prelude();
    for (row, body) in [
        (
            "if failed head with generic calls",
            "fn f() -> unit { return if nope { make() } else { make() } }",
        ),
        (
            "if failed head with None",
            "fn f() -> unit { return if nope { None } else { None } }",
        ),
        (
            "match failed head with generic call",
            "fn f() -> unit { return match nope { _ => make() } }",
        ),
        (
            "if let failed head with generic calls",
            "fn f() -> unit { return if let Some(_v) = nope { make() } else { make() } }",
        ),
    ] {
        let src = format!("{UNIT_RETURN_GENERIC_DECLS}{body}\nfn main() {{}}");
        let pos = line_and_col_of(&src, "nope");
        codes_row(row, &src, &[(Code::BindingNotFound, pos)]);
    }
}

#[test]
fn unit_return_clean_controls_should_stay_clean() {
    with_prelude();
    for (row, body) in [
        (
            "coalesce with open local, unchanged",
            "fn f() -> unit { let o = None; return o ?? make() }",
        ),
        (
            "generic from_mut on unit binding, unchanged",
            "fn f(mut u: unit) -> unit { return from_mut(mut u) }",
        ),
    ] {
        let src = format!("{UNIT_RETURN_GENERIC_DECLS}{body}\nfn main() {{}}");
        clean_row(row, &src);
    }
}

#[test]
fn unit_return_non_unit_controls_should_keep_e0037_and_fixes() {
    with_prelude();
    let unit_fix = |id: &'static str, body: &'static str, expr: &'static str| FixRow {
        id,
        src: format!("{UNIT_RETURN_GENERIC_DECLS}{body}\nfn main() {{}}"),
        reports: vec![
            Report::new(Code::UnexpectedReturnValue, ("return ", expr))
                .secondary(&[("-> ", "unit")])
                .fix(false, 1, ("-> unit {", "-> i64 {")),
        ],
    };
    fix_rows(&[
        unit_fix(
            "generic id of integer, unchanged",
            "fn f() -> unit { return id(5) }",
            "id(5)",
        ),
        unit_fix(
            "if else of integers, unchanged",
            "fn f(c: bool) -> unit { return if c { 1 } else { 2 } }",
            "if c { 1 } else { 2 }",
        ),
        unit_fix(
            "match of integers, unchanged",
            "fn f(c: bool) -> unit { return match c { true => 1; false => 2 } }",
            "match c { true => 1; false => 2 }",
        ),
        unit_fix(
            "loop break of integer, unchanged",
            "fn f() -> unit { return loop { break 1 } }",
            "loop { break 1 }",
        ),
        unit_fix(
            "coalesce with integer, unchanged",
            "fn f(o: i64?) -> unit { return o ?? 1 }",
            "o ?? 1",
        ),
        unit_fix(
            "from_mut of integer binding, unchanged",
            "fn f() -> unit { let mut n = 1; return from_mut(mut n) }",
            "from_mut(mut n)",
        ),
        unit_fix(
            "pair of generic call and integer, unchanged",
            "fn f() -> unit { return pair(make(), 1) }",
            "pair(make(), 1)",
        ),
        unit_fix(
            "valid i64 min literal, unchanged",
            "fn f() -> unit { return -9223372036854775808 }",
            "-9223372036854775808",
        ),
        FixRow {
            id: "local open integer then u8 annotation, unchanged",
            src: "fn f(c: bool) { let n = 1; if c { return n }; let _: u8 = n }\nfn main() {}"
                .to_owned(),
            reports: vec![
                Report::new(Code::UnexpectedReturnValue, ("return ", "n"))
                    .secondary(&[("fn ", "f")])
                    .fix(false, 1, ("f(c: bool) {", "f(c: bool) -> i64 {")),
            ],
        },
    ]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table pins each unchanged error control on unit returns"
)]
fn unit_return_error_controls_should_keep_existing_diagnostics() {
    type ControlRow<'a> = (&'a str, &'a str, &'a [(Code, &'a str)]);
    with_prelude();
    let extra = "\
struct Box<T> { v: T }
struct Pair<A, B> { a: A; b: B }
interface Has { type Item }
interface Show { fn show(self) }
fn make_box<T>() -> Box<T> { panic(\"\") }
fn pair2<A, B>() -> Pair<A, B> { panic(\"\") }
fn get_ab<A, B>() -> B { panic(\"\") }
fn take_assoc_proj<T: Has>(_x: i64) -> T.Item { panic(\"\") }
fn id_show<T: Show>(x: T) -> T { x }
";
    let rows: &[ControlRow<'_>] = &[
        (
            "return None, unchanged",
            "fn f() -> unit { return None }",
            &[(Code::CannotInfer, "None")],
        ),
        (
            "return empty array, unchanged",
            "fn f() -> unit { return [] }",
            &[(Code::CannotInfer, "[]")],
        ),
        (
            "return Option.None, unchanged",
            "fn f() -> unit { return Option.None }",
            &[(Code::CannotInfer, "Option.None")],
        ),
        (
            "return make_box, unchanged",
            "fn f() -> unit { return make_box() }",
            &[(Code::CannotInfer, "make_box")],
        ),
        (
            "return Some of generic call, unchanged",
            "fn f() -> unit { return Some(make()) }",
            &[(Code::CannotInfer, "Some")],
        ),
        (
            "return Option.Some of generic call, unchanged",
            "fn f() -> unit { return Option.Some(make()) }",
            &[(Code::CannotInfer, "Option.Some")],
        ),
        (
            "return array of generic call, unchanged",
            "fn f() -> unit { return [make()] }",
            &[(Code::CannotInfer, "make")],
        ),
        (
            "return if else with make and None, unchanged",
            "fn f(c: bool) -> unit { return if c { make() } else { None } }",
            &[(Code::CannotInfer, "make")],
        ),
        (
            "return optional chain generic method, unchanged",
            "fn f(opt_c: C?) -> unit { return opt_c?.get() }",
            &[(Code::CannotInfer, "get")],
        ),
        (
            "return Ok of generic call, unchanged",
            "fn f() -> unit { return Ok(make()) }",
            &[(Code::CannotInfer, "Ok")],
        ),
        (
            "return two-parameter generic pair, unchanged",
            "fn f() -> unit { return pair2() }",
            &[(Code::CannotInfer, "pair2")],
        ),
        (
            "return generic with non-result parameter, unchanged",
            "fn f() -> unit { return get_ab() }",
            &[(Code::CannotInfer, "get_ab")],
        ),
        (
            "return generic with associated type projection, unchanged",
            "fn f() -> unit { return take_assoc_proj(1) }",
            &[(Code::CannotInfer, "take_assoc_proj")],
        ),
        (
            "discarded generic call tail in unit return, unchanged",
            "fn f() -> unit { make() }",
            &[(Code::CannotInfer, "make")],
        ),
        (
            "discarded generic call tail in omitted return, unchanged",
            "fn f() { make() }",
            &[(Code::CannotInfer, "make")],
        ),
        (
            "return if without else of generic call, unchanged",
            "fn f(c: bool) -> unit { return if c { make() } }",
            &[(Code::CannotInfer, "make")],
        ),
        (
            "return if without else of integer, unchanged",
            "fn f(c: bool) -> unit { return if c { 1 } }",
            &[(Code::NoValue, "if c { 1 }")],
        ),
        (
            "return dbg of if without else, unchanged",
            "fn f(c: bool) -> unit { return dbg(if c { 1 }) }",
            &[(Code::NoValue, "if c { 1 }")],
        ),
        (
            "return conflicting generic pair arguments, unchanged",
            "fn f() -> unit { return pair(1, \"hi\") }",
            &[(Code::Mismatch, "pair")],
        ),
        (
            "return if with failed sibling branch, unchanged",
            "fn f(c: bool) -> unit { return if c { nope } else { make() } }",
            &[(Code::BindingNotFound, "nope")],
        ),
        (
            "return generic bounded integer failing Show, unchanged",
            "fn f() -> unit { return id_show(1) }",
            &[(Code::NotConform, "1")],
        ),
        (
            "return block with open local Int array before make_box, unchanged",
            "fn f() -> unit { return { let _a = [make(), 1]; make_box() } }",
            &[(Code::CannotInfer, "make_box")],
        ),
        (
            "return block with settled string array before make_box, unchanged",
            "fn f() -> unit { return { let _a = [make(), \"x\"]; make_box() } }",
            &[(Code::CannotInfer, "make_box")],
        ),
        (
            "return if with failed head and integer branches, unchanged",
            "fn f() -> unit { return if nope { 1 } else { 2 } }",
            &[
                (Code::UnexpectedReturnValue, "if nope { 1 } else { 2 }"),
                (Code::BindingNotFound, "nope"),
            ],
        ),
    ];
    for &(row, body, wanted) in rows {
        let src = format!("{UNIT_RETURN_GENERIC_DECLS}{extra}{body}\nfn main() {{}}");
        let expected: Vec<Wanted> = wanted
            .iter()
            .map(|&(code, needle)| (code, line_and_col_of(&src, needle)))
            .collect();
        codes_row(row, &src, &expected);
    }
    // Overflow literals fail in lexing or parsing, so run through the full front end.
    let overflow_rows: Vec<ErrorRow<'_>> = [
        (
            "return overflow positive literal, unchanged",
            "fn f() -> unit { return 99999999999999999999999999 }",
            "99999999999999999999999999",
        ),
        (
            "return overflow negative literal, unchanged",
            "fn f() -> unit { return -9223372036854775809 }",
            "-9223372036854775809",
        ),
        (
            "return overflow literal in addition, unchanged",
            "fn f() -> unit { return 1 + 99999999999999999999999999 }",
            "99999999999999999999999999",
        ),
        (
            "return overflow literal in array, unchanged",
            "fn f() -> unit { return [99999999999999999999999999] }",
            "99999999999999999999999999",
        ),
        (
            "return overflow literal in Some, unchanged",
            "fn f() -> unit { return Some(99999999999999999999999999) }",
            "99999999999999999999999999",
        ),
    ]
    .into_iter()
    .map(|(row, body, needle)| {
        let src = format!("{body}\nfn main() {{}}");
        let pos = line_and_col_of(&src, needle);
        (row, src, vec![(Code::IntegerTooLarge, pos)])
    })
    .collect();
    error_rows(&overflow_rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers every valued context for no-else if loops"
)]
fn no_else_if_wrapping_loop_should_reject_valueless_break_in_valued_contexts() {
    with_prelude();
    let valueless_loop =
        "loop { if c { break if c { if d { 1 } } else { g() } } else { break g() } }";
    let decls = "fn g() {}\nfn id<T>(x: T) -> T { x }\nenum E { A(i64); B }\n";
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "primary no-else if wrapping loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = if a {{ {valueless_loop} }} }}"),
            "if d { 1 }",
        ),
        (
            "bare break before valueless break",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { loop { if b { break } else { break if c { if d { 1 } } else { g() } } } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "valueless break before bare break",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { loop { if b { break if c { if d { 1 } } else { g() } } else { break } } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "return wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) -> unit {{ return if a {{ {valueless_loop} }} }}"),
            "if d { 1 }",
        ),
        (
            "dbg wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = dbg(if a {{ {valueless_loop} }}) }}"),
            "if d { 1 }",
        ),
        (
            "coalesce right side wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool, u: unit?) {{ let _u = u ?? (if a {{ {valueless_loop} }}) }}"),
            "if d { 1 }",
        ),
        (
            "generic identity wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = id(if a {{ {valueless_loop} }}) }}"),
            "if d { 1 }",
        ),
        (
            "open local array push of no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let mut _xs = []; _xs.push(if a {{ {valueless_loop} }}) }}"),
            "if d { 1 }",
        ),
        (
            "if let Some wrapping loop",
            format!("fn f(o: i64?, c: bool, d: bool) {{ let _u = if let Some(_v) = o {{ {valueless_loop} }} }}"),
            "if d { 1 }",
        ),
        (
            "enum if let wrapping loop",
            format!("fn f(e: E, c: bool, d: bool) {{ let _u = if let E.A(_v) = e {{ {valueless_loop} }} }}"),
            "if d { 1 }",
        ),
        (
            "inner if let Some inside break",
            "fn f(a: bool, c: bool, o: i64?) { let _u = if a { loop { if c { break if c { if let Some(_x) = o { 1 } } else { g() } } else { break g() } } } }".to_owned(),
            "if let Some(_x) = o { 1 }",
        ),
        (
            "inner enum if let inside break",
            "fn f(a: bool, c: bool, e: E) { let _u = if a { loop { if c { break if c { if let E.A(_x) = e { 1 } } else { g() } } else { break g() } } } }".to_owned(),
            "if let E.A(_x) = e { 1 }",
        ),
        (
            "member-mode loop inside if-else",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if a {{ if b {{ {valueless_loop} }} else {{ g() }} }} }}"),
            "if d { 1 }",
        ),
        (
            "member-mode loop inside match",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if a {{ match b {{\n true => {valueless_loop}\n false => g()\n}} }} }}"),
            "if d { 1 }",
        ),
        (
            "member-mode loop inside if let Some else",
            format!("fn f(a: bool, o: i64?, c: bool, d: bool) {{ let _u = if a {{ if let Some(_v) = o {{ {valueless_loop} }} else {{ g() }} }} }}"),
            "if d { 1 }",
        ),
        (
            "member-mode loop inside enum if let else",
            format!("fn f(a: bool, e: E, c: bool, d: bool) {{ let _u = if a {{ if let E.A(_v) = e {{ {valueless_loop} }} else {{ g() }} }} }}"),
            "if d { 1 }",
        ),
        (
            "member-mode loop with bare break inside if-else",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { if b { loop { if c { break } else { break if c { if d { 1 } } else { g() } } } } else { g() } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "nested loop inside loop",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if a {{ loop {{ if b {{ break {valueless_loop} }} else {{ break g() }} }} }} }}"),
            "if d { 1 }",
        ),
        (
            "labeled break in nested loop",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { outer: loop { loop { if b { break outer if c { if d { 1 } } else { g() } } else { break outer g() } } } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "labeled break inside nested while inside loop",
            "fn f(a: bool, c: bool, d: bool) { let _u = if a { outer: loop { while c { break outer if c { if d { 1 } } else { g() } }; break outer g() } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "valued outer loop breaking no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = loop {{ if c {{ break if a {{ {valueless_loop} }} }} else {{ break g() }} }} }}"),
            "if d { 1 }",
        ),
        (
            "array literal wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = [if a {{ {valueless_loop} }}] }}"),
            "if d { 1 }",
        ),
        (
            "nested array literal wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = [[if a {{ {valueless_loop} }}]] }}"),
            "if d { 1 }",
        ),
        (
            "array fill wrapping no-else if loop",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = [if a {{ {valueless_loop} }}; 2] }}"),
            "if d { 1 }",
        ),
        (
            "array literal inside if-else join",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [if a {{ {valueless_loop} }}] }} else {{ [g()] }} }}"),
            "if d { 1 }",
        ),
        (
            "array fill inside if-else join",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [if a {{ {valueless_loop} }}; 2] }} else {{ [g()] }} }}"),
            "if d { 1 }",
        ),
        (
            "array literal lifted against None",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [if a {{ {valueless_loop} }}] }} else {{ None }} }}"),
            "if d { 1 }",
        ),
        (
            "array element member-mode loop in if-else",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [if a {{ if c {{ {valueless_loop} }} else {{ g() }} }}] }} else {{ [g()] }} }}"),
            "if d { 1 }",
        ),
        (
            "open loop directly in array literal in if-else",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [loop {{ if c {{ break if a {{ {valueless_loop} }} }} else {{ break g() }} }}] }} else {{ [g()] }} }}"),
            "if d { 1 }",
        ),
        (
            "open loop directly in array fill in if-else",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ [loop {{ if c {{ break if a {{ {valueless_loop} }} }} else {{ break g() }} }}; 2] }} else {{ [g()] }} }}"),
            "if d { 1 }",
        ),
        (
            "dropped statement wrapping array of no-else if loop",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ if b {{ [if a {{ {valueless_loop} }}] }} }}"),
            "if d { 1 }",
        ),
        (
            "two-element array with no-else if loop first",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = [if a {{ {valueless_loop} }}, g()] }}"),
            "if d { 1 }",
        ),
        (
            "two-element array with no-else if loop second",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = [g(), if a {{ {valueless_loop} }}] }}"),
            "if d { 1 }",
        ),
        (
            "outer if-else wrapping no-else if loop first",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ if a {{ {valueless_loop} }} }} else {{ g() }} }}"),
            "if d { 1 }",
        ),
        (
            "outer if-else wrapping no-else if loop reversed",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ g() }} else {{ if a {{ {valueless_loop} }} }} }}"),
            "if d { 1 }",
        ),
        (
            "three-branch else if ending in concrete unit",
            format!("fn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ if a {{ {valueless_loop} }} }} else if c {{ if a {{ g() }} }} else {{ g() }} }}"),
            "if d { 1 }",
        ),
        (
            "diverging panic sibling in loop",
            "fn f(a: bool, c: bool, d: bool) { let _u = if a { loop { if c { break if c { if d { 1 } } else { g() } } else { panic(\"boom\") } } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "unit-branch if before valueless if in direct loop",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { loop { if b { break if d { g() } } else { break if c { if d { 1 } } else { g() } } } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "member-mode loop with unit-if break before valueless break",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { if b { loop { if c { break if d { g() } } else { break if c { if d { 1 } } else { g() } } } } else { g() } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "member-mode loop with open break before second break",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { if b { loop { if c { break if c { if d { 1 } } else { g() } } else { break if c { if d { 2 } } else { g() } } } } else { g() } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "member-mode loop with open break and unit break",
            "fn f(a: bool, b: bool, c: bool, d: bool) { let _u = if a { if b { loop { if c { break if c { if d { 1 } } else { g() } } else { break if d { g() } } } } else { g() } } }".to_owned(),
            "if d { 1 }",
        ),
        (
            "Some wrapping no-else if loop blames inner valueless if",
            format!("fn f(a: bool, c: bool, d: bool) {{ let _u = Some(if a {{ {valueless_loop} }}) }}"),
            "if d { 1 }",
        ),
    ];
    for (row, body, needle) in rows {
        let src = format!("{decls}{body}\nfn main() {{}}");
        let pos = line_and_col_of(&src, needle);
        codes_row(row, &src, &[(Code::NoValue, pos)]);
    }
}

#[test]
fn no_else_if_wrapping_loop_should_keep_valid_controls() {
    let rows = [
        (
            "unit-branch if in no-else if loop, unchanged",
            "fn g() {}\nfn f(a: bool, c: bool, d: bool) {\n    let _u = if a { loop { if c { break if c { if d { g() } } else { g() } } else { break g() } } }\n}\nfn main() {\n    f(true, true, true)\n}",
        ),
        (
            "dropped statement no-else if loop, unchanged",
            "fn g() {}\nfn f(a: bool, c: bool, d: bool) {\n    if a { loop { if c { break if c { if d { 1 } } else { g() } } else { break g() } } }\n}\nfn main() {\n    f(true, true, true)\n}",
        ),
        (
            "array in if-else holding unlifted-only loop, unchanged",
            "fn g() {}\nfn f(a: bool, b: bool, c: bool, d: bool) {\n    let _u = if b { [if a { loop { if c { break if d { g() } } else { break g() } } }] } else { [g()] }\n}\nfn main() {\n    f(true, true, true, true)\n}",
        ),
    ];
    for (row, src) in rows {
        clean_row(row, src);
    }
}

#[test]
fn no_else_if_wrapping_loop_should_keep_lifted_controls() {
    let valueless_loop =
        "loop { if c { break if c { if d { 1 } } else { g() } } else { break g() } }";
    let rows = [
        (
            "direct lifted loop with unit-branch if, unchanged",
            "fn g() {}\nfn f(b: bool, d: bool) { let _u: unit? = loop { if b { break if d { g() } } else { break g() } } }\nfn main() {}".to_owned(),
            "if d { g() }",
        ),
        (
            "member-mode lifted loop with unit-branch if, unchanged",
            "fn g() {}\nfn f(a: bool, b: bool, d: bool) { let _u = if a { loop { if b { break if d { g() } } else { break g() } } } else { None } }\nfn main() {}".to_owned(),
            "if d { g() }",
        ),
        (
            "optional unit then block blames outer if, unchanged",
            "fn g() {}\nfn f(a: bool, c: bool, d: bool) { let _u = if a { loop { if c { break if d { g() } } else { break None } } } }\nfn main() {}".to_owned(),
            "if a",
        ),
        (
            "lifted outer if-else blames outer if, unchanged",
            format!("fn g() {{}}\nfn f(a: bool, b: bool, c: bool, d: bool) {{ let _u = if b {{ if a {{ {valueless_loop} }} }} else {{ None }} }}\nfn main() {{}}"),
            "if a",
        ),
    ];
    for (row, src, needle) in rows {
        let pos = line_and_col_of(&src, needle);
        codes_row(row, &src, &[(Code::NoValue, pos)]);
    }
}
