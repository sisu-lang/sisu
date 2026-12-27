//! Full-range integer literals, negative literals, and unsigned negation.

use super::*;

#[test]
fn out_of_range_integer_literals_should_report_e0040_or_e0009() {
    // GIVEN statements with integer literals past each width's range or past all integer widths
    let rows = [
        ("let x: i8 = 128", Code::IntegerDoesNotFit, (2, 17)),
        ("let x: i8 = -129", Code::IntegerDoesNotFit, (2, 17)),
        ("let x: u16 = 65536", Code::IntegerDoesNotFit, (2, 18)),
        ("let x: i8 = 0xFF", Code::IntegerDoesNotFit, (2, 17)),
        ("let x: i8 = -0xFF", Code::IntegerDoesNotFit, (2, 17)),
        ("let x: i16 = 0x8000", Code::IntegerDoesNotFit, (2, 18)),
        (
            "let x = 9223372036854775808",
            Code::IntegerDoesNotFit,
            (2, 13),
        ),
        (
            "let x = 0xFFFF_FFFF_FFFF_FFFF",
            Code::IntegerDoesNotFit,
            (2, 13),
        ),
        (
            "let x: u64 = 18446744073709551616",
            Code::IntegerTooLarge,
            (2, 18),
        ),
    ];

    // WHEN `sisu check` runs on each program
    // THEN each reports the expected code and primary position
    for (stmt, code, at) in rows {
        let src = format!("fn main() {{\n    {stmt}\n}}");
        codes(&src, &[(code, at)]);
    }
}

#[test]
fn literal_in_u16_join_should_report_e0040() {
    // GIVEN a `u16` local compared with a literal above `u16` max
    let src = "fn main() {\n    let a: u16 = 1000\n    print(a < 70000)\n}";

    // WHEN `sisu check` runs on it
    // THEN it reports E0040 at the literal
    codes(src, &[(Code::IntegerDoesNotFit, (3, 15))]);
}

#[test]
fn unsigned_negation_should_report_e0042() {
    // GIVEN a negative literal for `u32` and unary `-` on a `u64` value
    let rows = [
        ("let x: u32 = -1", (2, 18)),
        ("let y: u64 = 5; print(-y)", (2, 27)),
    ];

    // WHEN `sisu check` runs on each program
    // THEN each reports E0042 with no autofix
    for (stmt, at) in rows {
        let src = format!("fn main() {{\n    {stmt}\n}}");
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("{src}: expected one diagnostic, got {ds:?}");
        };
        assert_eq!(d.code(), Code::NegatedU8, "{src}");
        assert_eq!(line_col(&src, d.span().start()), at, "{src}");
        assert_eq!(d.fixes(), [], "{src}");
    }
}

#[test]
fn negative_literals_should_respect_whitespace_parens_and_unsigned_zero() {
    // GIVEN negative literals with whitespace, comments, line breaks, parens, and `-0`
    let valid = [
        "fn main() {\n    let x: i8 = -128\n}",
        "fn main() {\n    let x: i8 = - 128\n}",
        "fn main() {\n    let x: i8 = -\n128\n}",
        "fn main() {\n    let x: i8 = - // comment\n128\n}",
        "fn main() {\n    let x: i8 = -0x80\n}",
        "fn main() {\n    let x: i8 = -0\n}",
        "fn main() {\n    let x: f64 = -0\n}",
        "fn main() {\n    let x = [-0, 0.0]\n}",
        "fn main() {\n    let x = [0.0, -0]\n}",
        "fn main() {\n    let x: u64 = 18446744073709551615\n}",
        "fn main() {\n    let x = 9223372036854775808\n    let y: u64 = x\n}",
    ];

    // WHEN valid forms are checked
    // THEN no diagnostic is reported
    for src in valid {
        clean(src);
    }

    // GIVEN rejected forms with whitespace, parens, unsigned `-0`, and narrow hex
    let invalid = [
        (
            "fn main() {\n    let x: i8 = - 129\n}",
            &[(Code::IntegerDoesNotFit, (2, 17))][..],
        ),
        (
            "fn main() {\n    let x: i8 = -(128)\n}",
            &[(Code::IntegerDoesNotFit, (2, 18))][..],
        ),
        (
            "fn main() {\n    let x: i8 = -0xFF\n}",
            &[(Code::IntegerDoesNotFit, (2, 17))][..],
        ),
        (
            "fn main() {\n    let x: u8 = -0\n}",
            &[(Code::NegatedU8, (2, 17))][..],
        ),
        (
            "fn main() {\n    let x: u16 = -0\n}",
            &[(Code::NegatedU8, (2, 18))][..],
        ),
        (
            "fn main() {\n    let x: u32 = -0\n}",
            &[(Code::NegatedU8, (2, 18))][..],
        ),
        (
            "fn main() {\n    let x: u64 = -0\n}",
            &[(Code::NegatedU8, (2, 18))][..],
        ),
    ];

    // WHEN rejected forms are checked
    // THEN each reports the expected diagnostic code and position
    for (src, want) in invalid {
        codes(src, want);
    }
}

#[test]
fn const_error_initializer_should_not_panic() {
    // GIVEN constants whose initializers fail literal range checks in either operand order
    let rows = [
        (
            "const A: u8 = 1\nconst B: u8 = 256 + A\nfn main() {}",
            &[(Code::IntegerDoesNotFit, (2, 15))][..],
        ),
        (
            "const A: u8 = 1\nconst B: u8 = A + 256\nfn main() {}",
            &[(Code::IntegerDoesNotFit, (2, 19))][..],
        ),
        (
            "const A = 1\nconst B = 9223372036854775808 + A\nfn main() {}",
            &[(Code::IntegerDoesNotFit, (2, 11))][..],
        ),
        (
            "const A = 1\nconst B = A + 9223372036854775808\nfn main() {}",
            &[(Code::IntegerDoesNotFit, (2, 15))][..],
        ),
    ];

    // WHEN `sisu check` runs on each constant
    // THEN it reports E0040 cleanly without panicking in constant evaluation
    for (src, want) in rows {
        codes(src, want);
    }
}
