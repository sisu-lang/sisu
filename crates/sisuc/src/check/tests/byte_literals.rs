//! Byte literals (`b'a'`) and byte string literals (`b"..."`, `br"..."`).

use std::sync::Arc;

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
            "fn main() { let x = 0; match x { 0 => 0; b'a' => 1; _ => 2 } }",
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

#[test]
fn byte_and_multiline_edge_cases_should_report_expected_codes() {
    // GIVEN edge cases in byte literals, raw multiline strings, and resumed interpolations
    // WHEN checked through the front end
    // THEN each row reports the expected code and position
    type Row<'a> = (&'a str, &'a [Wanted]);
    let rows: &[Row<'_>] = &[
        (
            "fn main() {\n    let _ = \"\"\"",
            &[(Code::LiteralNotClosed, (2, 13))],
        ),
        (
            "fn main() {\n    let _ = r#\"\"\"\n    open",
            &[(Code::LiteralNotClosed, (2, 13))],
        ),
        (
            "fn main() {\n    let _ = b'a",
            &[(Code::LiteralNotClosed, (2, 13))],
        ),
        (
            "fn main() {\n    let _ = b\"a",
            &[(Code::LiteralNotClosed, (2, 13))],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\n    {x}\"\"\"\n}",
            &[(Code::MultilineStringDelimiter, (4, 8))],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\n    {x}{}\n    \"\"\"\n}",
            &[(Code::EmptyInterpolation, (4, 8))],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\n    {x}}\n    \"\"\"\n}",
            &[(Code::BraceInString, (4, 8))],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\n    {x}\\q\n    \"\"\"\n}",
            &[(Code::UnknownEscape, (4, 8))],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\r\n    {x}\r\n    \"\"\"\n}",
            &[],
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"\"\"\n    {x}",
            &[(Code::LiteralNotClosed, (3, 13))],
        ),
        (
            "fn main() {\n    let _ = \"\"\"\n    {}\n    \"\"\"\n}",
            &[(Code::EmptyInterpolation, (3, 5))],
        ),
        (
            "fn main() {\n    let _ = \"\"\"\n    }\n    \"\"\"\n}",
            &[(Code::BraceInString, (3, 5))],
        ),
        (
            "fn main() {\n    let _ = \"\"\"\n    open",
            &[(Code::LiteralNotClosed, (2, 13))],
        ),
        (
            "fn main() {\n    let _ = b'\\\"'\n    assert(b\"a\\\"b\".len() == 3)\n}",
            &[],
        ),
        (
            "fn main() {\n    let b'a' = 1\n}",
            &[(Code::Expected, (2, 9))],
        ),
        (
            "fn main() {\n    let _ = \"\"\"\n    a\n    \"\"\"[0:1]\n}\n",
            &[(Code::ForeignRange, (4, 10))],
        ),
    ];
    for &(src, expected) in rows {
        let found = front_end_found(src);
        assert_eq!(found, expected, "{src}");
    }
    let b = ast::Literal::Byte(b'A');
    assert_eq!(b.to_string(), "b'\\x41'");
    let e_b = ast::Expr {
        kind: ast::ExprKind::Byte(b'A'),
        span: Span::new(0, 0),
    };
    assert_eq!(e_b.to_string(), "b'\\x41'");
    let e_bs = ast::Expr {
        kind: ast::ExprKind::ByteStr(Arc::from(b"hi".as_slice())),
        span: Span::new(0, 0),
    };
    assert_eq!(e_bs.to_string(), "b\"hi\"");
    let e_raw = ast::Expr {
        kind: ast::ExprKind::ByteStr(Arc::from([0xff_u8, 0xfe].as_slice())),
        span: Span::new(0, 0),
    };
    assert_eq!(e_raw.to_string(), "b\"\\xff\\xfe\"");
}
