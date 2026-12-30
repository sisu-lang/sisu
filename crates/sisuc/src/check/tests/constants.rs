//! Top-level constants: folded at compile time in source order, and used as their literal.

use super::*;

/// `src`, with an empty `main` after it unless it has one.
fn with_main(src: &str) -> String {
    if src.contains("fn main") {
        src.to_string()
    } else {
        format!("{src}\nfn main() {{}}")
    }
}

/// A source, with an empty `main` unless it has one, and its exact codes with positions.
type Row<'a> = (&'a str, &'a [(Code, (usize, usize))]);

/// Asserts each row.
fn rows(rows: &[Row<'_>]) {
    for (src, expected) in rows {
        codes(&with_main(src), expected);
    }
}

/// A `string` constant folds `+` and chains as run time does, and each use is its literal.
#[test]
fn const_string() {
    contains(
        "const G = \"good\" + \"bye\"\nconst S: string = \"x\"\nconst L = \"a\" < \"b\" < \"c\"\nconst K = \"b\" < \"a\" < \"c\"\nfn main() {\n    let n = 1\n    print(G)\n    print(G)\n    print(S)\n    print(L)\n    print(K)\n}",
        // A chain's locals stay with the constant: `main`'s first local is still 0.
        &[
            "(let n#0 1) (print \"goodbye\") (print \"goodbye\") (print \"x\") (print true) (print false)",
        ],
    );
    rows(&[
        (
            "const G = \"a\"\nconst N = G.len()",
            &[(Code::ConstantNotKnown, (2, 11))],
        ),
        ("const P = \"a\" + 1", &[(Code::Mismatch, (1, 17))]),
    ]);
    // Interpolation is not known at compile time, so it is not offered.
    let src = with_main("const P = \"a\" + 1");
    let d = diagnostic(&src, Code::Mismatch, (1, 17, "1"), &[(1, 11)]);
    assert_eq!(fixes(&src, &d), []);
}

/// E0032 on a constant reports without an autofix under ADR 0054.
#[test]
fn mismatch_on_constant_should_report_without_autofix() {
    for src in [
        "const A: u8 = 1\nfn main() { let b: i64 = A }",
        "const A = 1\nfn main() { let b: u8? = A }",
    ] {
        let ds = diags(src);
        let [d] = ds.as_slice() else {
            panic!("{src}: {ds:?}");
        };
        assert_eq!(d.code(), Code::Mismatch);
        assert!(d.fixes().is_empty(), "{src}");
    }
}

/// A conversion that can fail is an error in a constant, at the call, and nothing else is: the
/// call is typed as its payload. The safe fix writes the literal, when the call is the whole
/// value and the argument converts to a value the literal can show without an escape.
#[test]
fn conversion_in_constant_should_report_and_offer_safe_literal_fixes() {
    // The source, the codes it reports, and the program the fix gives, if there is one.
    type Case<'a> = (&'a str, &'a [(Code, (usize, usize))], Option<&'a str>);
    let error = |col| (Code::ConversionInConstant, (1, col));
    let rows: [Case<'_>; 22] = [
        // SE-0213 literal arguments return the plain type and are valid in constants.
        ("const B = u8(200)", &[], None),
        (
            "const C = char(65)",
            &[error(11)],
            Some("const C: char = 'A'"),
        ),
        ("const B: u8 = u8(200)", &[], None),
        // `'` and `\` need an escape, and a value that is not ASCII graphic is not offered.
        ("const C = char(39)", &[error(11)], None),
        ("const C = char(92)", &[error(11)], None),
        ("const C = char(32)", &[error(11)], None),
        ("const C = char(0xD7FF)", &[error(11)], None),
        // A literal argument that does not fit reports E0040 instead of E0100.
        (
            "const B = u8(300)",
            &[(Code::IntegerDoesNotFit, (1, 14))],
            None,
        ),
        // An argument that does not fold, or has its own error, gives no fix.
        ("const B = u8(1 / 0)", &[error(11)], None),
        (
            "const B = u8(1 + true)",
            &[error(11), (Code::Mismatch, (1, 18))],
            None,
        ),
        ("const B = u8(-1)", &[(Code::NegatedU8, (1, 14))], None),
        (
            "const B = u8(-(-9223372036854775808 % -1))",
            &[error(11)],
            None,
        ),
        ("const C = char(0xD800)", &[error(11)], None),
        ("const C = char(0x110000)", &[error(11)], None),
        // A declared type other than the target: `u8(200)` is plain `u8`, so only E0032 fires.
        (
            "const C: char = u8(200)",
            &[(Code::Mismatch, (1, 17))],
            None,
        ),
        ("const B = u8(200) + 1", &[], None),
        // Non-literal fallible conversions still enforce E0100 guards on target, whole value,
        // and short-circuited `&&` operands.
        (
            "const C: char = u8(1 + 0)",
            &[error(17), (Code::Mismatch, (1, 17))],
            None,
        ),
        ("const B = u8(1 + 0) + 1", &[error(11)], None),
        (
            "const B = false && u8(1 + 0) == u8(2 + 0)",
            &[error(20), error(33)],
            None,
        ),
        // A fallible conversion of another constant reports E0100 even when the value fits.
        (
            "const A: i64 = 5\nconst B = u8(A)\nfn main() { let x: u8 = B }",
            &[(Code::ConversionInConstant, (2, 11))],
            Some("const A: i64 = 5\nconst B: u8 = 5\nfn main() { let x: u8 = B }"),
        ),
        // A literal argument is no longer E0054; non-literal errors inside still fire.
        ("const N = i64(2)", &[], None),
        (
            "const M: u8 = 200\nconst N = i64(M + M)",
            &[(Code::ConstantPanics, (2, 15))],
            None,
        ),
    ];
    for (src, expected, fixed) in rows {
        let src = with_main(src);
        codes(&src, expected);
        let ds = diags(&src);
        match fixed {
            Some(fixed) => {
                let fixed = with_main(fixed);
                assert!(ds[0].fixes().iter().all(Fix::safe), "{src}");
                assert_eq!(applied(&src, &ds[0]), fixed);
                clean(&fixed);
            }
            None => assert!(
                ds.iter()
                    .filter(|d| d.code() == Code::ConversionInConstant)
                    .all(|d| d.fixes().is_empty()),
                "{src}"
            ),
        }
    }
}
