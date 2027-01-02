//! `u8`: literals typed by context, conversions, and no mixing with `i64`.

use std::fmt::Write as _;

use super::*;

/// A conversion that can fail is an optional of its target; one that cannot is the target.
#[test]
fn conversion_types() {
    for (conversion, ty) in [
        ("u8(n)", "u8?"),
        ("char(n)", "char?"),
        ("i64(u8(n) ?? 0)", "i64"),
        ("i64('a')", "i64"),
    ] {
        let src = format!("fn main() {{\n    let n = 1\n    let x = {conversion}\n}}");
        let (program, ds) = checked(&src);
        assert!(ds.is_empty(), "{src}: {ds:?}");
        let program = program.expect("no errors");
        let x = program.functions[0].locals.last().expect("a local");
        assert_eq!(x.ty.to_string(), ty, "{src}");
    }
}

/// The optional a conversion gives is not its payload: the mismatch gets the help, and no fix,
/// since the default is not known.
#[test]
fn a_conversion_as_its_payload_should_get_help_and_no_fix() {
    for (decl, found) in [("b: u8", "u8(n)"), ("c: char", "char(n)")] {
        let src = format!("fn main() {{\n    let n = 1\n    let {decl} = {found}\n}}");
        let col = 12 + decl.len();
        let d = diagnostic(&src, Code::Mismatch, (3, col, found), &[(3, 12)]);
        assert!(d.help().is_some(), "{d:?}");
        assert_eq!(fixes(&src, &d), []);
    }
    // A plain optional where its payload is expected also gets unwrap help and no fix.
    for (src, found) in [
        ("fn f(m: u8?) {\n    let b: u8 = m\n}\nfn main() {}", "m"),
        (
            "fn g() -> u8? { 1 }\nfn f() {\n    let b: u8 = g()\n}\nfn main() {}",
            "g()",
        ),
    ] {
        let ds = diags(src);
        let [d] = ds.as_slice() else {
            panic!("{src}: {ds:?}")
        };
        assert_eq!(d.code(), Code::Mismatch, "{src}");
        assert_eq!(&src[d.span().range()], found, "{src}");
        assert!(d.help().is_some(), "{src}");
        assert_eq!(fixes(src, d), [], "{src}");
    }
    // A conversion whose optional is not of the type expected gets no unwrap help.
    let src = "fn f(n: i64) {\n    let b: char = u8(n)\n}\nfn main() {}";
    let ds = diags(src);
    let [d] = ds.as_slice() else {
        panic!("{src}: {ds:?}")
    };
    assert_eq!(d.code(), Code::Mismatch, "{src}");
    assert_eq!(&src[d.span().range()], "u8(n)", "{src}");
    assert!(d.help().is_none(), "{src}");
}

/// Optional and narrowing mismatches report E0032 without attaching an autofix.
#[test]
fn optional_and_narrowing_mismatches_should_not_attach_an_autofix() {
    let program =
        |line: &str| format!("fn main() {{\n    let n: i64 = 1\n    let k = 'a'\n    {line}\n}}");
    for declared in [
        "let b: u8? = n",
        "let b: u8 = n",
        "let c: char? = n",
        "let c: char = n",
        "let b: u8? = k",
        "let b: u8 = k",
    ] {
        let src = program(declared);
        let col = declared.len() + 4;
        let d = diagnostic(
            &src,
            Code::Mismatch,
            (4, col, &declared[col - 5..]),
            &[(4, 12)],
        );
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
    // The sides of `??` join at its head. The left side gives its payload, which a conversion
    // does not change, so there is no fix.
    let src = "fn f(o: u8?, n: i64) {\n    print(o ?? n)\n}\nfn main() {}";
    let d = diagnostic(src, Code::Mismatch, (2, 13, "??"), &[(2, 11), (2, 16)]);
    assert_eq!(fixes(src, &d), []);
}

/// Each row covers a mismatch site: argument, return value, field, annotated binding, branch,
/// range bound, comparison, or array element. None attach an autofix under ADR 0054.
#[test]
fn mismatch_forms_should_not_attach_an_autofix() {
    let rows = [
        // `u8` found where `i64` is wanted: an argument, a return value, a field.
        "fn g(n: i64) {}\nfn f(b: u8) {\n    g(b)\n}\nfn main() {}",
        "fn f(b: u8) -> i64 {\n    return b\n}\nfn main() {}",
        "struct P {\n    v: i64\n}\nfn f(b: u8) -> P {\n    P(v: b)\n}\nfn main() {}",
        // An optional `u8` with an `i64`.
        "fn f(n: i64) {\n    let b: u8? = n\n}\nfn main() {}",
        // A call expression.
        "fn n() -> i64 { 1 }\nfn f() {\n    let b: u8? = n()\n}\nfn main() {}",
        // An earlier line holds a multibyte char.
        "// ä\nfn f(n: i64) {\n    let b: u8? = n\n}\nfn main() {}",
        // A branch with a type expected, a range bound.
        "fn f(c: bool, x: i64) -> u8? {\n    if c { x } else { 1 }\n}\nfn main() {}",
        "fn f(b: u8) {\n    for i in 0..b {}\n}\nfn main() {}",
        // No type is expected: comparison, branch, array element.
        "fn f(n: i64, b: u8) {\n    print(n == b)\n}\nfn main() {}",
        "fn f(c: bool, b: u8, n: i64) {\n    let x = if c { n } else { b }\n}\nfn main() {}",
        "fn f(b: u8, n: i64) {\n    let xs = [b, n]\n}\nfn main() {}",
    ];
    for src in rows {
        let ds = diags(src);
        let [d] = ds.as_slice() else {
            panic!("{src}: {ds:?}")
        };
        assert_eq!(d.code(), Code::Mismatch, "{src}");
        assert!(d.fixes().is_empty(), "{src}");
    }
}

#[test]
fn a_mismatch_between_other_types_should_have_no_fix() {
    for (src, pos, written) in [
        ("fn main() { let b: bool = 1 }", (1, 27, "1"), (1, 20)),
        (
            "fn f(n: i64) {\n    let b: bool = n\n}\nfn main() {}",
            (2, 19, "n"),
            (2, 12),
        ),
        (
            "fn f(b: bool) {\n    let n: u8 = b\n}\nfn main() {}",
            (2, 17, "b"),
            (2, 12),
        ),
    ] {
        let d = diagnostic(src, Code::Mismatch, pos, &[written]);
        assert!(d.fixes().is_empty(), "{src}: {:?}", d.fixes());
    }
}

/// An `else if` or `else if let` is no expression to wrap: `else u8(if ...)` would not parse.
#[test]
fn a_mismatch_of_an_else_if_should_have_no_fix() {
    for (src, found, returns) in [
        (
            "fn f(c: bool, d: bool, b: u8) -> i64 {\n    if c { 1 } else if d { b } else { b }\n}\nfn main() {}",
            "if d { b } else { b }",
            (1, 34),
        ),
        (
            "fn f(c: bool, d: u8?, b: u8) -> i64 {\n    if c { 1 } else if let x = d { b } else { b }\n}\nfn main() {}",
            "if let x = d { b } else { b }",
            (1, 33),
        ),
    ] {
        let d = diagnostic(src, Code::Mismatch, (2, 21, found), &[returns]);
        assert!(d.fixes().is_empty(), "{src}: {:?}", d.fixes());
    }
}

#[test]
fn same_type_conversion_should_report_e0054() {
    let src = "fn f(x: i64, b: u8) {\n    print(i64(x))\n    print(u8(b))\n}\nfn main() {}";
    codes(
        src,
        &[
            (Code::AlreadyConverted, (2, 15)),
            (Code::AlreadyConverted, (3, 14)),
        ],
    );
    // Each gains the safe fix that removes the conversion.
    for (conversion, fixed) in [("i64(x)", "x"), ("u8(b)", "b")] {
        let src = format!("fn f(x: i64, b: u8) {{\n    print({conversion})\n}}\nfn main() {{}}");
        let d = &diags(&src)[0];
        let edits: Vec<_> = d.fixes().iter().flat_map(Fix::edits).collect();
        assert!(d.fixes().iter().all(Fix::safe));
        assert!(apply(&src, &edits).contains(&format!("print({fixed})")));
        fix_removes_its_code(&src, d);
    }
    clean("fn main() { print(i64(5)) }\n");
}

/// A string join under an expected `u8` is checked once: its operands are members, and no
/// rollback checks them again. Each `let tK = []` in an operand gives one E0050, and each `+`
/// one E0032 against `u8`, beside the E0050 of each `let mut xK = []`.
#[test]
fn a_string_join_under_u8_should_report_each_operand_once() {
    let n = 5;
    let mut src = String::from("fn main() {\n");
    for k in 0..n {
        writeln!(src, "    let mut x{k} = []").expect("writing to a string should not fail");
    }
    for k in 0..n {
        writeln!(
            src,
            "    let s{k}: u8 = {{ let t{k} = []\n \"a\" }} + \"b\""
        )
        .expect("writing to a string should not fail");
    }
    src.push_str("}\n");
    let ds = diags(&src);
    let count = |code: Code| ds.iter().filter(|d| d.code() == code).count();
    assert_eq!(count(Code::Mismatch), n, "{ds:?}");
    assert_eq!(count(Code::CannotInfer), 2 * n, "{ds:?}");
}

/// GIVEN the negation of a `u8`
/// WHEN the program is checked
/// THEN E0042 reports prose help with no autofix (ADR 0054)
#[test]
fn a_negated_u8_should_offer_a_conversion() {
    let row = |id, body: &'static str, reports| FixRow {
        id,
        src: format!("fn g(x: i64) {{}}\nfn main() {{\n    let a: u8 = 3\n    {body}\n}}"),
        reports,
    };
    let with_help = |at: Needle| vec![Report::new(Code::NegatedU8, at).help(true)];
    let none = |at: Needle| vec![Report::new(Code::NegatedU8, at)];
    fix_rows(&[
        row("N1", "print(-a)", with_help(("print(", "-a"))),
        row("N2", "let b: i64 = -a", with_help(("i64 = ", "-a"))),
        row("N3", "g(-a)", with_help(("g(", "-a"))),
        row("N4", "print(-(a + a))", with_help(("print(", "-(a + a)"))),
        row("N5", "let b: u8 = -a", none(("u8 = ", "-a"))),
        row("N6", "let b: u8 = -3", with_help(("u8 = ", "-3"))),
        row("N7", "print(-a + a)", none(("print(", "-a"))),
        row("N8", "let b: i64? = -a", none(("i64? = ", "-a"))),
        row("N10", "let b: i64 = (-a)", with_help(("i64 = ", "(-a)"))),
        FixRow {
            id: "N9",
            src: "fn h(o: i64?) {\n    let a: u8 = 3\n    print(o ?? -a)\n}\nfn main() {}"
                .to_owned(),
            reports: none(("?? ", "-a")),
        },
    ]);
}

/// GIVEN an integer literal beside a closed `u8` operand: `x == 1`, `o ?? 1` with `o: u8?`, and
///   `n += 1`
/// WHEN each is checked
/// THEN the literal takes `u8` before its check, and no `Int` variable is made
#[test]
fn literal_beside_a_closed_operand_should_make_no_int_variable() {
    for (row, line) in [
        ("x == 1", "let r = x == 1\n    print(r)"),
        ("o ?? 1", "let r = o ?? 1\n    print(r)"),
        ("n += 1", "let mut n = x\n    n += 1\n    print(n)"),
    ] {
        let src = format!(
            "fn f(x: u8, o: u8?) {{\n    {line}\n    print(o == None)\n    print(x)\n}}\n\
             fn main() {{ f(2, None) }}"
        );
        expr::INT_VARIABLES.set(0);
        clean_row(row, &src);
        assert_eq!(expr::INT_VARIABLES.get(), 0, "row `{row}`");
    }
}
