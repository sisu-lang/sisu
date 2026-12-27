use super::*;
use crate::diagnostic::Code;

#[test]
fn typed_literal_conversion_errors_should_match_se0213() {
    // GIVEN plain conversions whose arguments test SE-0213 boundaries
    // WHEN each program is checked
    // THEN split negatives, non-literals, out-of-range literals, and negated unsigned report
    // the expected codes
    type Case<'a> = (&'a str, &'a [(Code, (usize, usize))]);
    let rows: [Case<'_>; 6] = [
        (
            "fn main() {\n    let a: i8 = i8(-(128))\n    print(a)\n}\n",
            &[(Code::Mismatch, (2, 17))],
        ),
        (
            "fn main() {\n    let x = i8(200)\n    print(x)\n}\n",
            &[(Code::IntegerDoesNotFit, (2, 16))],
        ),
        (
            "fn main() {\n    let x = u8(-1)\n    print(x)\n}\n",
            &[(Code::NegatedU8, (2, 16))],
        ),
        (
            "fn main() {\n    let a: u32 = u32(2 + 3)\n    print(a)\n}\n",
            &[(Code::Mismatch, (2, 18))],
        ),
        (
            "fn main() {\n    let x = f64(9007199254740993)\n    print(x)\n}\n",
            &[(Code::NotExactlyF64, (2, 17))],
        ),
        (
            "fn main() {\n    let x: i64 = i64(2.5)\n    print(x)\n}\n",
            &[(Code::Mismatch, (2, 18))],
        ),
    ];

    for (src, expected) in rows {
        codes(src, expected);
    }
}

#[test]
fn redundant_wrapping_conversion_should_report_e0054() {
    // GIVEN wrapping conversions whose operands already have the target type
    // WHEN each program is checked
    // THEN both report E0054 at the operand with no autofix
    let rows = [
        (
            "fn main() { let a: u32 = 1; let x = u32(wrapping: a); print(x) }\n",
            (1, 51),
        ),
        (
            "fn main() { let x = i64(wrapping: 5); print(x) }\n",
            (1, 35),
        ),
    ];

    for (src, pos) in rows {
        codes(src, &[(Code::AlreadyConverted, pos)]);
        let ds = diags(src);
        assert!(fixes(src, &ds[0]).is_empty(), "{src}");
    }
}

#[test]
fn typed_literal_conversion_should_handle_negative_floats_aliases_and_constants() {
    // GIVEN negative floats, parenthesized negative floats, `-0`, aliases, and constant expressions
    // WHEN each program is checked
    // THEN plain literal forms succeed, `-(2.5)` reports E0054, `i64(-2.5)` returns optional,
    // and large const args never panic
    clean("fn main() { print(f64(-2.5)) }\n");
    clean("fn main() { print(f64((-0.0))) }\n");
    clean("fn main() { print(f64(-0)) }\n");
    clean("fn main() { let x: i64? = i64(-2.5); print(x ?? 0) }\n");
    clean(
        "type U = u32\ntype F = f64\nconst B: U = U(5)\nfn main() {\n    let u = U(5)\n    let f = F(-2.5)\n    let w = U(wrapping: -1)\n    print(B)\n    print(u)\n    print(f)\n    print(w)\n}\n",
    );

    codes(
        "fn main() { print(f64(-(2.5))) }\n",
        &[(Code::AlreadyConverted, (1, 23))],
    );
    codes(
        "fn main() { let x: i64 = i64(-2.5); print(x) }\n",
        &[(Code::Mismatch, (1, 26))],
    );
    codes(
        "const C: u8 = u8(300)\nfn main() { print(C) }\n",
        &[(Code::IntegerDoesNotFit, (1, 18))],
    );
    codes(
        "const A: u64 = 0\nconst C: u8 = u8(9223372036854775808 + A)\nfn main() { print(C) }\n",
        &[(Code::ConversionInConstant, (2, 15))],
    );
}

#[test]
fn non_number_conversion_char_should_report_e0032_without_autofix() {
    // GIVEN a `char` passed to `u32(...)`
    // WHEN the program is checked
    // THEN it reports E0032 at the argument with no autofix
    let src = "fn main() {\n    let c = 'a'\n    let x = u32(c)\n    print(x)\n}\n";
    codes(src, &[(Code::Mismatch, (3, 17))]);
    let ds = diags(src);
    assert!(fixes(src, &ds[0]).is_empty(), "{src}");
}

#[test]
fn wrapping_conversion_with_mut_should_report_e0167_with_safe_fix() {
    // GIVEN wrapping conversions with `mut` before or after the `wrapping:` label
    // WHEN each program is checked
    // THEN each reports E0167 with a safe fix that removes `mut `
    let rows = [
        (
            "fn main() { let mut a: i64 = 300; print(u8(wrapping: mut a)); a += 1; print(a) }\n",
            (1, 54),
            "fn main() { let mut a: i64 = 300; print(u8(wrapping: a)); a += 1; print(a) }\n",
        ),
        (
            "fn main() { let mut a: i64 = 300; print(u8(mut wrapping: a)); a += 1; print(a) }\n",
            (1, 44),
            "fn main() { let mut a: i64 = 300; print(u8(wrapping: a)); a += 1; print(a) }\n",
        ),
        (
            "const C: u8 = u8(wrapping: mut 300)\nfn main() { print(C) }\n",
            (1, 28),
            "const C: u8 = u8(wrapping: 300)\nfn main() { print(C) }\n",
        ),
    ];

    for (src, pos, fixed) in rows {
        codes(src, &[(Code::MutMarkerNotMut, pos)]);
        let ds = diags(src);
        assert!(ds[0].fixes().iter().all(Fix::safe), "{src}");
        assert_eq!(applied(src, &ds[0]), fixed, "{src}");
        clean(fixed);
    }
}

#[test]
fn bare_wrapping_literal_above_i64_should_report_e0040() {
    let src = "fn main() {\n    let x = u32(wrapping: 0xFFFF_FFFF_FFFF_FFFF)\n    print(x)\n}\n";
    codes(src, &[(Code::IntegerDoesNotFit, (2, 27))]);
}
