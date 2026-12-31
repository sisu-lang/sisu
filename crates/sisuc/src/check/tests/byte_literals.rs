//! Byte literals (`b'a'`) and byte string literals (`b"..."`, `br"..."`).

use super::*;

#[test]
fn byte_literals_should_report_type_const_and_pattern_errors() {
    // GIVEN programs that misuse byte literals and byte string literals
    // WHEN checked through the front end
    // THEN each row reports the expected error code and position
    type Row<'a> = (&'a str, &'a [Wanted]);
    let rows: &[Row<'_>] = &[
        (
            "fn main() {\n    let _ = -b'a'\n}",
            &[(Code::NegatedU8, (2, 13))],
        ),
        (
            "fn main() {\n    let x: i64 = b'a'\n}",
            &[(Code::Mismatch, (2, 18))],
        ),
        (
            "const S: i64 = b'S'\nfn main() {}",
            &[(Code::Mismatch, (1, 16))],
        ),
        (
            "const B = b\"hi\"\nfn main() {}",
            &[(Code::ConstantNotKnown, (1, 11))],
        ),
        (
            "const B: [u8] = b\"hi\"\nfn main() {}",
            &[(Code::ConstantType, (1, 10))],
        ),
        (
            "fn main() { for c in b'a'..=b'c' {} }",
            &[(Code::Mismatch, (1, 22)), (Code::Mismatch, (1, 29))],
        ),
        (
            "fn main() { let x = 1; match x { 0 => 0; 0..=b'9' => 1; _ => 2 } }",
            &[(Code::Mismatch, (1, 42))],
        ),
        (
            "fn main() { let x = 1; match x { 0 => 0; b'0'..=b'9' => 1; _ => 2 } }",
            &[(Code::Mismatch, (1, 42))],
        ),
        (
            "fn main() { let bs = b\"hi\"; match bs { b\"hi\" => 1; _ => 0 } }",
            &[(Code::Expected, (1, 40))],
        ),
        (
            "fn main() {\n    let _ = rb\"hi\"\n}",
            &[(Code::Expected, (2, 15))],
        ),
    ];
    for &(src, expected) in rows {
        let found = front_end_found(src);
        assert_eq!(found, expected, "{src}");
    }
}
