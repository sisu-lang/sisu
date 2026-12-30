use super::*;
use crate::diagnostic::Code;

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
