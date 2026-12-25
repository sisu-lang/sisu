//! Recovery around attribute lists in the front end.

use super::*;

#[test]
fn syntax_error_in_an_attributed_member_should_break_only_it() {
    let rows = [
        (
            "member",
            "struct _S {\n    @inline\n    fn _a(self) { let = 1 }\n    fn _b(self) { let _x: i64 = \"s\" }\n}\nfn main() {}",
            vec![(Code::Expected, (3, 23)), (Code::Mismatch, (4, 33))],
        ),
        (
            "item",
            "@inline\nfn _a() { let = 1 }\nfn _b() { let _x: i64 = \"s\" }\nfn main() {}",
            vec![(Code::Expected, (2, 15)), (Code::Mismatch, (3, 25))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn stray_token_after_an_attribute_should_be_skipped() {
    let src = "@inline 1\nfn _f() { let _x: i64 = \"s\" }\nfn main() {}";
    assert_eq!(
        front_end_found(src),
        vec![(Code::Expected, (1, 9)), (Code::Mismatch, (2, 25))]
    );
}

#[test]
fn lexer_error_in_an_attribute_should_break_the_item_only() {
    let rows = [
        (
            "top-level function",
            "@deprecated(reason: \"a\\qb\")\nfn _f() {}\nfn _g() { let _x: i64 = \"s\" }\nfn main() {}",
            vec![(Code::UnknownEscape, (1, 23)), (Code::Mismatch, (3, 25))],
        ),
        (
            "struct",
            "@deprecated(reason: \"a\\qb\")\nstruct _S { a: i64 }\nfn main() {}",
            vec![(Code::UnknownEscape, (1, 23))],
        ),
        (
            "field",
            "struct _S {\n    @deprecated(reason: \"a\\qb\")\n    a: i64\n}\nfn main() {}",
            vec![(Code::UnknownEscape, (2, 27))],
        ),
        (
            "method",
            "struct _S {\n    @deprecated(reason: \"a\\qb\")\n    fn _a(self) {}\n    fn _b(self) { let _x: i64 = \"s\" }\n}\nfn main() {}",
            vec![(Code::UnknownEscape, (2, 27)), (Code::Mismatch, (4, 33))],
        ),
        (
            "unnamed broken item",
            "@deprecated(reason: \"a\\qb\")\nlet x = 1\nfn main() {}",
            vec![(Code::UnknownEscape, (1, 23))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn malformed_argument_should_leave_the_declaration_checked() {
    let rows = [
        (
            "interpolated string",
            "@deprecated(reason: \"use {g}\")\nfn _f() { let _x: i64 = \"s\" }\nfn main() {}",
            vec![
                (Code::AttributeArgument, (1, 26)),
                (Code::Mismatch, (2, 25)),
            ],
        ),
        (
            "negative number",
            "@deprecated(reason: -1)\nfn _f() { let _x: i64 = \"s\" }\nfn main() {}",
            vec![
                (Code::AttributeArgument, (1, 21)),
                (Code::Mismatch, (2, 25)),
            ],
        ),
        (
            "stray token",
            "@inline 1\nfn _f() { let _x: i64 = \"s\" }\nfn main() {}",
            vec![(Code::Expected, (1, 9)), (Code::Mismatch, (2, 25))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn attribute_that_marks_nothing_should_keep_the_type_error() {
    let rows = [
        (
            "before closing brace",
            "struct _C { fn _a(self) { let _x: i64 = \"s\" }\n@inline\n}\nfn main() {}",
            vec![
                (Code::Mismatch, (1, 41)),
                (Code::AttributeMisplaced, (2, 1)),
            ],
        ),
        (
            "at EOF",
            "fn main() {}\nfn _a() { let _x: i64 = \"s\" }\n@inline",
            vec![
                (Code::Mismatch, (2, 25)),
                (Code::AttributeMisplaced, (3, 1)),
            ],
        ),
        (
            "before closing brace on same line",
            "struct _C { a: i64; @inline }\nfn main() { let _x: i64 = \"s\" }",
            vec![
                (Code::AttributeMisplaced, (1, 21)),
                (Code::Mismatch, (2, 27)),
            ],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn trailing_attribute_without_newline_should_mark_nothing() {
    let src = "fn main() {}\n@inline";
    assert_eq!(
        front_end_found(src),
        vec![(Code::AttributeMisplaced, (2, 1))]
    );
}

#[test]
fn empty_parens_should_give_one_error() {
    let src = "@deprecated()\nfn _f() {}\nfn main() {}";
    assert_eq!(front_end_found(src), vec![(Code::AttributeForm, (1, 12))]);
}
