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

// r[verify attributes.form.arguments@2fbb]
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

// r[verify attributes.form.no-declaration@6491]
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

// r[verify attributes.form.unknown@97c0]
#[test]
fn unknown_attribute_should_list_the_attributes() {
    let src = "@cold\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::UnknownAttribute, (1, 2, "cold"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

#[test]
fn near_miss_should_suggest_known_attribute() {
    let src = "@inlne\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::UnknownAttribute, (1, 2, "inlne"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.unknown@97c0]
#[test]
fn dotted_attribute_should_be_kept_for_later() {
    let src = "@json.derive\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::UnknownAttribute, (1, 2, "json.derive"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.unknown@97c0]
#[test]
fn each_word_kind_should_be_an_unknown_attribute() {
    let rows = [
        ("dotted", "@json.derive\nfn _f() {}\nfn main() {}", (1, 2)),
        ("reserved word", "@pub\nfn _f() {}\nfn main() {}", (1, 2)),
        ("keyword type", "@type\nfn _f() {}\nfn main() {}", (1, 2)),
        (
            "keyword struct",
            "@struct\nfn _f() {}\nfn main() {}",
            (1, 2),
        ),
        (
            "keyword label and all literal kinds",
            "@x(type: \"a\", n: 3, on: true, off: false)\nfn _f() {}\nfn main() {}",
            (1, 2),
        ),
        (
            "fn keyword with semicolon",
            "@fn; fn _f() {}\nfn main() {}",
            (1, 2),
        ),
        (
            "struct keyword above const",
            "@struct\nconst _A = 1; fn _f() {}\nfn main() {}",
            (1, 2),
        ),
    ];
    for (row, src, pos) in rows {
        codes_row(row, src, &[(Code::UnknownAttribute, pos)]);
    }
}

// r[verify attributes.form.duplicate@4517]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers each duplicate-removal span shape"
)]
fn same_attribute_twice_should_delete_the_second() {
    let line_src = "@inline\n@inline\nfn _f() {}\nfn main() {}";
    let d = diagnostic(line_src, Code::AttributeTwice, (2, 1, "@inline"), &[(1, 1)]);
    assert_eq!(
        fixes(line_src, &d),
        [(true, vec![(2, 1, "@inline\n", String::new())])]
    );
    fix_removes_its_code(line_src, &d);

    let semi_src = "@inline; @inline; fn main() {}";
    let d = diagnostic(
        semi_src,
        Code::AttributeTwice,
        (1, 10, "@inline"),
        &[(1, 1)],
    );
    assert_eq!(
        fixes(semi_src, &d),
        [(true, vec![(1, 10, "@inline; ", String::new())])]
    );
    fix_removes_its_code(semi_src, &d);
    let fixed = applied(semi_src, &d);
    assert_eq!(fixed, "@inline; fn main() {}");
    codes(&fixed, &[]);

    let indent_src = "struct _S {\n    @inline\n    @inline\n\n    fn _f(self) {}\n}\nfn main() {}";
    let d = diagnostic(
        indent_src,
        Code::AttributeTwice,
        (3, 5, "@inline"),
        &[(2, 5)],
    );
    assert_eq!(
        fixes(indent_src, &d),
        [(true, vec![(3, 1, "    @inline\n", String::new())])]
    );
    fix_removes_its_code(indent_src, &d);

    let mixed_src = "    @inline; @inline\n    fn _f() {}\nfn main() {}";
    let d = diagnostic(
        mixed_src,
        Code::AttributeTwice,
        (1, 14, "@inline"),
        &[(1, 5)],
    );
    assert_eq!(
        fixes(mixed_src, &d),
        [(true, vec![(1, 14, "@inline\n    ", String::new())])]
    );
    fix_removes_its_code(mixed_src, &d);
    assert_eq!(
        applied(mixed_src, &d),
        "    @inline; fn _f() {}\nfn main() {}"
    );

    let comment_src = "@inline\n@inline // keep\nfn _f() {}\nfn main() {}";
    let d = diagnostic(
        comment_src,
        Code::AttributeTwice,
        (2, 1, "@inline"),
        &[(1, 1)],
    );
    assert_eq!(
        fixes(comment_src, &d),
        [(true, vec![(2, 1, "@inline", String::new())])]
    );
    fix_removes_its_code(comment_src, &d);

    let semi_comment_src = "@inline; @inline; // keep\nfn main() {}";
    let (_, ds) = crate::front_end::front_end(semi_comment_src);
    let d = ds
        .iter()
        .find(|d| d.code() == Code::AttributeTwice)
        .expect("should report AttributeTwice");
    assert_eq!(at(semi_comment_src, d.span()), (1, 10));
    assert_eq!(
        fixes(semi_comment_src, d),
        [(true, vec![(1, 10, "@inline; ", String::new())])]
    );

    let crlf_src = "@inline\r\n@inline\r\nfn _f() {}\r\nfn main() {}";
    let d = diagnostic(crlf_src, Code::AttributeTwice, (2, 1, "@inline"), &[(1, 1)]);
    assert_eq!(
        fixes(crlf_src, &d),
        [(true, vec![(2, 1, "@inline\r\n", String::new())])]
    );
    fix_removes_its_code(crlf_src, &d);

    let next_comment_src = "@inline; @inline\n    // keep\n    fn _f() {}\nfn main() {}";
    let d = diagnostic(
        next_comment_src,
        Code::AttributeTwice,
        (1, 10, "@inline"),
        &[(1, 1)],
    );
    assert_eq!(
        fixes(next_comment_src, &d),
        [(true, vec![(1, 10, "@inline\n", String::new())])]
    );
    let edits: Vec<_> = d.fixes()[0].edits().iter().collect();
    let fixed = apply(next_comment_src, &edits);
    assert_eq!(fixed, "@inline;     // keep\n    fn _f() {}\nfn main() {}");
    assert_eq!(
        front_end_found(&fixed),
        vec![(Code::RedundantSemicolon, (1, 8))]
    );

    let gap_semi_src = "@inline; @inline ; fn _f() {}\nfn main() {}";
    let (_, ds) = crate::front_end::front_end(gap_semi_src);
    let d = ds
        .iter()
        .find(|d| d.code() == Code::AttributeTwice)
        .expect("should report AttributeTwice");
    assert_eq!(
        fixes(gap_semi_src, d),
        [(true, vec![(1, 10, "@inline ; ", String::new())])]
    );
}

#[test]
fn same_attribute_with_matching_or_other_values_should_fix_only_matches() {
    let rows = [
        (
            "equal string",
            "@deprecated(reason: \"a\")\n@deprecated(reason: \"a\")\nfn _f() {}\nfn main() {}",
            true,
        ),
        (
            "equal int",
            "@deprecated(reason: 3)\n@deprecated(reason: 3)\nfn _f() {}\nfn main() {}",
            true,
        ),
        (
            "other int",
            "@deprecated(reason: 3)\n@deprecated(reason: 4)\nfn _f() {}\nfn main() {}",
            false,
        ),
        (
            "equal bool",
            "@deprecated(reason: true)\n@deprecated(reason: true)\nfn _f() {}\nfn main() {}",
            true,
        ),
        (
            "other bool",
            "@deprecated(reason: true)\n@deprecated(reason: false)\nfn _f() {}\nfn main() {}",
            false,
        ),
        (
            "equal word",
            "@deprecated(reason: a)\n@deprecated(reason: a)\nfn _f() {}\nfn main() {}",
            true,
        ),
        (
            "other word",
            "@deprecated(reason: a)\n@deprecated(reason: b)\nfn _f() {}\nfn main() {}",
            false,
        ),
    ];
    for (row, src, has_fix) in rows {
        let (_, ds) = crate::front_end::front_end(src);
        let d = ds
            .iter()
            .find(|d| d.code() == Code::AttributeTwice)
            .unwrap_or_else(|| panic!("row `{row}` should report AttributeTwice: {ds:?}"));
        assert_eq!(
            !d.fixes().is_empty(),
            has_fix,
            "row `{row}`: {:?}",
            d.fixes()
        );
        if has_fix {
            fix_removes_its_code(src, d);
        }
    }
}

// r[verify attributes.form.duplicate@4517]
#[test]
fn same_attribute_with_other_arguments_should_have_no_fix() {
    let src = "@deprecated(reason: \"a\")\n@deprecated(reason: \"b\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(
        src,
        Code::AttributeTwice,
        (2, 1, "@deprecated(reason: \"b\")"),
        &[(1, 1)],
    );
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.conflict@25f4]
// r[verify attributes.inline.conflict@d798]
#[test]
fn inline_and_noinline_should_conflict() {
    let src = "@inline\n@noinline\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeConflict, (2, 1, "@noinline"), &[(1, 1)]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

#[test]
fn duplicate_before_conflict_should_report_both_without_checking_duplicate_args() {
    let src = "@inline\n@noinline\n@inline(always)\nfn _f() {}\nfn main() {}";
    assert_eq!(
        found(src),
        vec![
            (Code::AttributeConflict, (2, 1), vec![(1, 1)]),
            (Code::AttributeTwice, (3, 1), vec![(1, 1)]),
        ]
    );
    let dep_src = "@deprecated(reason: \"a\")\n@deprecated(reasn: \"b\")\nfn _f() {}\nfn main() {}";
    assert_eq!(
        found(dep_src),
        vec![(Code::AttributeTwice, (2, 1), vec![(1, 1)])]
    );
}

// r[verify attributes.inline.no-args@c4fe]
#[test]
fn inline_with_an_argument_should_delete_it() {
    let src = "@inline(always)\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 8, "(always)"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(1, 8, "(always)", String::new())])]
    );
    fix_removes_its_code(src, &d);
}

// r[verify attributes.form.arguments@2fbb]
#[test]
fn unlabelled_reason_should_get_its_label() {
    let src = "@deprecated(\"use g\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 13, "\"use g\""), &[]);
    assert!(d.help().is_some());
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(1, 13, "", "reason: ".to_string())])]
    );
    fix_removes_its_code(src, &d);
}

#[test]
fn unlabelled_invalid_reason_should_get_no_fix() {
    for src in [
        "@deprecated(\"\")\nfn _f() {}\nfn main() {}",
        "@deprecated(\"a\\u{2028}b\")\nfn _f() {}\nfn main() {}",
        "@deprecated(\"a\\u{2029}b\")\nfn _f() {}\nfn main() {}",
    ] {
        let d = diagnostic(
            src,
            Code::AttributeArgument,
            (1, 13, &src[12..src.find(')').expect("closing paren")]),
            &[],
        );
        assert_eq!(d.fixes(), [], "{src}");
    }
}

#[test]
fn unlabelled_integer_should_get_no_fix() {
    let src = "@deprecated(3)\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 13, "3"), &[]);
    assert_eq!(d.fixes(), []);
}

#[test]
fn multiple_unlabelled_arguments_should_get_no_fix() {
    let src = "@deprecated(\"a\", \"b\")\nfn _f() {}\nfn main() {}";
    let (_, ds) = checked(src);
    assert_eq!(
        ds.iter()
            .map(|d| (d.code(), at(src, d.span())))
            .collect::<Vec<_>>(),
        vec![
            (Code::AttributeArgument, (1, 13)),
            (Code::AttributeArgument, (1, 18)),
        ]
    );
    for d in &ds {
        assert_eq!(d.fixes(), []);
    }
}

// r[verify attributes.form.arguments@2fbb]
#[test]
fn unknown_label_should_suggest_reason() {
    let src = "@deprecated(reasn: \"x\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 13, "reasn"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);

    let far_src = "@deprecated(zzzzz: \"x\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(far_src, Code::AttributeArgument, (1, 13, "zzzzz"), &[]);
    assert!(d.help().is_none());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.deprecated.reason@033b]
#[test]
fn missing_reason_should_ask_for_one() {
    let src = "@deprecated\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 1, "@deprecated"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.deprecated.reason@033b]
#[test]
fn empty_reason_should_be_rejected() {
    for (src, pos) in [
        (
            "@deprecated(reason: \"\")\nfn _f() {}\nfn main() {}",
            (1, 21, "\"\""),
        ),
        (
            "@deprecated(reason: \"  \")\nfn _f() {}\nfn main() {}",
            (1, 21, "\"  \""),
        ),
    ] {
        let d = diagnostic(src, Code::AttributeArgument, pos, &[]);
        assert!(d.help().is_some());
        assert_eq!(d.fixes(), []);
    }
}

// r[verify attributes.deprecated.reason@033b]
#[test]
fn reason_with_a_line_break_should_be_rejected() {
    for (src, pos) in [
        (
            "@deprecated(reason: \"a\rb\")\nfn _f() {}\nfn main() {}",
            (1, 21, "\"a\rb\""),
        ),
        (
            "@deprecated(reason: \"a\\u{2028}b\")\nfn _f() {}\nfn main() {}",
            (1, 21, "\"a\\u{2028}b\""),
        ),
        (
            "@deprecated(reason: \"a\\u{2029}b\")\nfn _f() {}\nfn main() {}",
            (1, 21, "\"a\\u{2029}b\""),
        ),
    ] {
        let d = diagnostic(src, Code::AttributeArgument, pos, &[]);
        assert!(d.help().is_some(), "{src}");
        assert_eq!(d.fixes(), [], "{src}");
    }
}

// r[verify attributes.deprecated.reason@033b]
#[test]
fn reason_with_a_newline_escape_should_be_rejected() {
    let src = "@deprecated(reason: \"a\\nb\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 21, "\"a\\nb\""), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.deprecated.reason@033b]
#[test]
fn reason_with_an_escape_character_should_be_rejected() {
    let src = "@deprecated(reason: \"\\u{1b}[2J\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(src, Code::AttributeArgument, (1, 21, "\"\\u{1b}[2J\""), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.arguments@2fbb]
#[test]
fn reason_given_twice_should_have_no_fix() {
    let src = "@deprecated(reason: \"a\", reason: \"b\")\nfn _f() {}\nfn main() {}";
    let d = diagnostic(
        src,
        Code::AttributeArgument,
        (1, 26, "reason: \"b\""),
        &[(1, 13)],
    );
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.arguments@2fbb]
#[test]
fn reason_of_another_kind_should_be_rejected() {
    for (src, pos) in [
        (
            "@deprecated(reason: 3)\nfn _f() {}\nfn main() {}",
            (1, 21, "3"),
        ),
        (
            "@deprecated(reason: g)\nfn _f() {}\nfn main() {}",
            (1, 21, "g"),
        ),
        (
            "@deprecated(reason: true)\nfn _f() {}\nfn main() {}",
            (1, 21, "true"),
        ),
    ] {
        let d = diagnostic(src, Code::AttributeArgument, pos, &[]);
        assert!(d.help().is_none());
        assert_eq!(d.fixes(), []);
    }
}

// r[verify attributes.form.target@2f21]
#[test]
fn cannot_go_on_should_name_each_kind() {
    let rows = [
        (
            "struct",
            "@inline\nstruct _S {}\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 8)][..],
        ),
        (
            "enum",
            "@inline\nenum _E { A }\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 6)],
        ),
        (
            "constant",
            "@inline\nconst _A = 1\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 7)],
        ),
        (
            "interface",
            "@inline\ninterface _I {}\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 11)],
        ),
        (
            "method requirement",
            "interface _I {\n    @inline\n    fn m(self)\n}\nfn main() {}",
            (2, 5, "@inline"),
            &[(3, 8)],
        ),
        (
            "type alias",
            "@inline\ntype _A = i64\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 6)],
        ),
        (
            "field",
            "struct _S {\n    @deprecated(reason: \"x\")\n    a: i64\n}\nfn main() {}",
            (2, 5, "@deprecated(reason: \"x\")"),
            &[(3, 5)],
        ),
        (
            "variant",
            "enum _E {\n    @deprecated(reason: \"x\")\n    A\n}\nfn main() {}",
            (2, 5, "@deprecated(reason: \"x\")"),
            &[(3, 5)],
        ),
        (
            "associated type",
            "interface _I {\n    @deprecated(reason: \"x\")\n    type Item\n}\nfn main() {}",
            (2, 5, "@deprecated(reason: \"x\")"),
            &[(3, 10)],
        ),
        (
            "choice",
            "interface _I { type Item }\nstruct _S: _I {\n    @deprecated(reason: \"x\")\n    type Item = i64\n}\nfn main() {}",
            (3, 5, "@deprecated(reason: \"x\")"),
            &[(4, 10)],
        ),
        (
            "extend block",
            "struct _S {}\n@deprecated(reason: \"x\")\nextend _S {}\nfn main() {}",
            (2, 1, "@deprecated(reason: \"x\")"),
            &[(3, 8)],
        ),
        (
            "class",
            "@inline\nclass _C {}\nfn main() {}",
            (1, 1, "@inline"),
            &[(2, 7)],
        ),
        (
            "method of a class",
            "class _C {\n    @inline\n    fn m(self) {}\n}\nfn main() {}",
            (2, 5, "@inline"),
            &[(3, 8)],
        ),
        (
            "field of a class",
            "class _C {\n    @deprecated(reason: \"x\")\n    a: i64\n}\nfn main() {}",
            (2, 5, "@deprecated(reason: \"x\")"),
            &[(3, 5)],
        ),
    ];
    for (row, src, pos, secondary) in rows {
        let d = diagnostic_row(row, src, Code::AttributeNotAllowed, pos, secondary);
        assert!(d.help().is_some(), "row `{row}`");
        assert_eq!(d.fixes(), [], "row `{row}`");
    }
}

// r[verify attributes.form.empty-parens@5e52]
#[test]
fn one_mistake_should_give_one_diagnostic() {
    let rows = [
        (
            "step 1 before step 3",
            "@inline\n@noinline\nstruct _S {}\nfn main() {}",
            vec![
                (Code::AttributeNotAllowed, (1, 1)),
                (Code::AttributeNotAllowed, (2, 1)),
            ],
        ),
        (
            "step 1 before step 2",
            "@inlne\n@inlne\nfn _f() {}\nfn main() {}",
            vec![
                (Code::UnknownAttribute, (1, 2)),
                (Code::UnknownAttribute, (2, 2)),
            ],
        ),
        (
            "missing reason waits for other argument errors",
            "@deprecated(reasn: \"x\")\nfn _f() {}\nfn main() {}",
            vec![(Code::AttributeArgument, (1, 13))],
        ),
        (
            "missing reason waits for parser",
            "@deprecated()\nfn _f() {}\nfn main() {}",
            vec![(Code::AttributeForm, (1, 12))],
        ),
        (
            "parser skips form check of dropped attribute",
            "fn main() {\n    @inline fn _helper() {}\n}",
            vec![(Code::AttributeMisplaced, (2, 5))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

// r[verify attributes.form.semicolon@266a]
#[test]
fn semicolons_and_attributes_should_give_the_listed_diagnostics() {
    let rows = [
        (
            "separator at start of file",
            "@inline; fn f() -> i64 { 1 } fn main() { print(f()) }",
            vec![],
        ),
        (
            "after item closing brace",
            "fn _a() {} @inline; fn b() {} fn main() { b() }",
            vec![],
        ),
        (
            "after reserved word",
            "@pub; fn _t() {} fn main() {}",
            vec![(Code::UnknownAttribute, (1, 2))],
        ),
        (
            "in type body",
            "struct P { @deprecated(reason: \"x\"); a: i64 } fn main() { print(P(a: 1).a) }",
            vec![(Code::AttributeNotAllowed, (1, 12))],
        ),
        (
            "between item and attribute",
            "fn _a() {}; @inline\nfn _b() {}\nfn main() {}",
            vec![(Code::RedundantSemicolon, (1, 11))],
        ),
        (
            "after const before attribute",
            "const A = 1; @inline\nfn f() -> i64 { A }\nfn main() { print(f()) }",
            vec![],
        ),
        (
            "at end of attribute line",
            "@inline;\nfn _f() {}\nfn main() {}",
            vec![(Code::RedundantSemicolon, (1, 8))],
        ),
        (
            "inside parentheses",
            "@deprecated(reason: \"x\"; ) fn _f() {} fn main() {}",
            vec![(Code::Expected, (1, 24))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn inline_choice_should_be_on_the_signature() {
    let src = "@inline\nfn a() {}\n@noinline\nfn b() {}\nfn c() {}\nfn main() {}";
    let program = parse_ok(src);
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    let choice = |name: &str| {
        let Some(Declared::Known(id)) = checker.names.function(Symbol::intern(name)) else {
            panic!("{name} should be a function");
        };
        checker.signatures[id.0].facts.inlining
    };
    assert_eq!(choice("a"), tir::Inlining::Always);
    assert_eq!(choice("b"), tir::Inlining::Never);
    assert_eq!(choice("c"), tir::Inlining::Default);
}

#[test]
fn attribute_on_extend_class_method_should_be_rejected() {
    let rows = [
        (
            "class",
            "class _C {}\nextend _C {\n    @inline\n    fn _m(self) {}\n}\nfn main() {}",
            (3, 5, "@inline"),
            &[(4, 8)][..],
        ),
        (
            "class through alias",
            "class _C {}\ntype _A = _C\nextend _A {\n    @inline\n    fn _m(self) {}\n}\nfn main() {}",
            (4, 5, "@inline"),
            &[(5, 8)],
        ),
    ];
    for (row, src, pos, secondary) in rows {
        let d = diagnostic_row(row, src, Code::AttributeNotAllowed, pos, secondary);
        assert!(d.help().is_some(), "row `{row}`");
        assert_eq!(d.fixes(), [], "row `{row}`");
    }
}

#[test]
fn invalid_attributes_should_not_record_facts() {
    let src = "\
@inline(always)
fn a() {}
@noinline(never)
fn b() {}
@deprecated(reason: \"ok\", foo: 1)
fn c() {}
@deprecated(reason: \"a\", reason: \"b\")
fn d() {}
fn main() {}
";
    let program = parse_ok(src);
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    let facts = |name: &str| {
        let Some(Declared::Known(id)) = checker.names.function(Symbol::intern(name)) else {
            panic!("{name} should be a function");
        };
        &checker.signatures[id.0].facts
    };
    assert_eq!(facts("a").inlining, tir::Inlining::Default);
    assert_eq!(facts("b").inlining, tir::Inlining::Default);
    assert_eq!(facts("c").deprecated, None);
    assert_eq!(facts("d").deprecated, None);
}

#[test]
fn inline_should_reach_the_tir() {
    let src = "@inline\nfn a() {}\n@noinline\nfn b() {}\nfn c() {}\nfn main() {}";
    contains(
        src,
        &[
            "(fn a (inline always) ()",
            "(fn b (inline never) ()",
            "(fn c ()",
        ],
    );
}

// r[verify attributes.deprecated.uses@646b]
// r[verify attributes.deprecated.requirement@e267]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers all 24 deprecated-use rows"
)]
fn each_use_should_warn_once() {
    let rows = [
        (
            "function call",
            "@deprecated(reason: \"r\")\nfn old() {}\nfn main() { old() }",
            vec![(Code::Deprecated, (3, 13))],
        ),
        (
            "method call",
            "struct S {\n    a: i64\n    @deprecated(reason: \"r\")\n    fn m(self) -> i64 { self.a }\n}\nfn main() { print(S(a: 1).m()) }",
            vec![(Code::Deprecated, (6, 27))],
        ),
        (
            "struct constructor",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nfn main() { let _x = Old(a: 1) }",
            vec![(Code::Deprecated, (3, 22))],
        ),
        (
            "struct type annotation",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nfn _f(_x: Old) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 11))],
        ),
        (
            "struct type argument",
            "struct _Box<T> { v: T }\n@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nfn _f(_x: _Box<Old>) {}\nfn main() {}",
            vec![(Code::Deprecated, (4, 16))],
        ),
        (
            "struct in array type",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nfn _f(_x: [Old]) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 12))],
        ),
        (
            "struct in optional type",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nfn _f(_x: Old?) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 11))],
        ),
        (
            "struct field type",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nstruct _Wrap { f: Old }\nfn main() {}",
            vec![(Code::Deprecated, (3, 19))],
        ),
        (
            "struct payload type",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nenum _E { V(Old) }\nfn main() {}",
            vec![(Code::Deprecated, (3, 13))],
        ),
        (
            "enum type annotation",
            "@deprecated(reason: \"r\")\nenum Old { V }\nfn _f(_x: Old) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 11))],
        ),
        (
            "enum variant path",
            "@deprecated(reason: \"r\")\nenum Old { V }\nfn main() { let _x = Old.V }",
            vec![(Code::Deprecated, (3, 22))],
        ),
        (
            "enum variant call",
            "@deprecated(reason: \"r\")\nenum Old { V(i64) }\nfn main() { let _x = Old.V(1) }",
            vec![(Code::Deprecated, (3, 22))],
        ),
        (
            "constant read",
            "@deprecated(reason: \"r\")\nconst OLD: i64 = 1\nfn main() { print(OLD) }",
            vec![(Code::Deprecated, (3, 19))],
        ),
        (
            "interface bound",
            "@deprecated(reason: \"r\")\ninterface OldI { fn m(self) }\nfn _f<T: OldI>(_x: T) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 10))],
        ),
        (
            "interface conformance",
            "@deprecated(reason: \"r\")\ninterface OldI {}\nstruct _S: OldI {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 12))],
        ),
        (
            "interface as any",
            "@deprecated(reason: \"r\")\ninterface OldI {}\nfn _f(_x: any OldI) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 15))],
        ),
        (
            "interface as any inside another interface",
            "@deprecated(reason: \"r\")\ninterface OldI {}\ninterface _Other { fn m(self, _x: any OldI) }\nfn main() {}",
            vec![(Code::Deprecated, (3, 39))],
        ),
        (
            "bare interface type annotation",
            "@deprecated(reason: \"r\")\ninterface OldI {}\nfn _f(_x: OldI) {}\nfn main() {}",
            vec![
                (Code::Deprecated, (3, 11)),
                (Code::InterfaceAsType, (3, 11)),
            ],
        ),
        (
            "method requirement through bound",
            "interface I {\n    @deprecated(reason: \"r\")\n    fn m(self)\n}\nstruct S: I {\n    fn m(self) {}\n}\nfn f<T: I>(x: T) { x.m() }\nfn main() { f(S()) }",
            vec![(Code::Deprecated, (8, 22))],
        ),
        (
            "method requirement through any",
            "interface I {\n    @deprecated(reason: \"r\")\n    fn m(self)\n}\nstruct S: I {\n    fn m(self) {}\n}\nfn f(x: any I) { x.m() }\nfn main() { f(S()) }",
            vec![(Code::Deprecated, (8, 20))],
        ),
        (
            "type alias annotation",
            "@deprecated(reason: \"r\")\ntype Old = i64\nfn _f(_x: Old) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 11))],
        ),
        (
            "type alias target",
            "@deprecated(reason: \"r\")\ntype Old = i64\ntype _New = Old\nfn main() {}",
            vec![(Code::Deprecated, (3, 13))],
        ),
        (
            "type alias constant type",
            "@deprecated(reason: \"r\")\ntype Old = i64\nconst _C: Old = 1\nfn main() {}",
            vec![(Code::Deprecated, (3, 11))],
        ),
        (
            "type alias of f64 constant",
            "@deprecated(reason: \"use f64\")\ntype F = f64\nfn main() { print(F.pi) }",
            vec![(Code::Deprecated, (3, 19))],
        ),
    ];
    for (row, src, want) in rows {
        codes_row(row, src, &want);
    }
}

#[test]
fn deprecated_function_call_should_name_the_attribute() {
    let src = "@deprecated(reason: \"r\")\nfn old() {}\nfn main() { old() }";
    assert_eq!(found(src), vec![(Code::Deprecated, (3, 13), vec![(1, 1)])]);
}

// r[verify attributes.deprecated.uses@646b]
// r[verify attributes.deprecated.self-use@cd0b]
// r[verify attributes.deprecated.generic-once@fca2]
#[test]
fn uses_should_warn_the_exact_count() {
    let rows = [
        (
            "two written calls",
            "@deprecated(reason: \"r\")\nfn old() {}\nfn main() { old(); old() }",
            vec![(Code::Deprecated, (3, 13)), (Code::Deprecated, (3, 20))],
        ),
        (
            "generic body used twice",
            "@deprecated(reason: \"r\")\nfn old() {}\nfn g<T>(_x: T) { old() }\nfn main() { g(1); g(\"a\") }",
            vec![(Code::Deprecated, (3, 18))],
        ),
        (
            "call inside another deprecated declaration",
            "@deprecated(reason: \"r\")\nfn a() {}\n@deprecated(reason: \"r\")\nfn b() { a() }\nfn main() { b() }",
            vec![(Code::Deprecated, (4, 10)), (Code::Deprecated, (5, 13))],
        ),
        (
            "written type argument of a method call",
            "interface A { fn pick<T>(self, x: T) -> T }\ninterface B { fn pick<T>(self, x: T) -> i64 }\nstruct S {}\nextend S: A { fn pick<T>(self, x: T) -> T { x } }\nextend S: B { fn pick<T>(self, x: T) -> i64 { 0 } }\n@deprecated(reason: \"r\")\nstruct Old {}\nfn main() { let _x: Old = S().pick<Old>(Old()) }",
            vec![
                (Code::Deprecated, (8, 21)),
                (Code::Deprecated, (8, 36)),
                (Code::Deprecated, (8, 41)),
            ],
        ),
        (
            "deprecated constant in a failed generic call waiting argument",
            "@deprecated(reason: \"r\")\nconst OLD: i64 = 1\nfn take<T>(_a: T, _b: T) {}\nfn main() { take(1, match OLD { 1 => 1 + \"a\"; _ => 2 }) }",
            vec![(Code::Deprecated, (4, 27)), (Code::Mismatch, (4, 38))],
        ),
    ];
    for (row, src, want) in rows {
        codes_row(row, src, &want);
    }
}

// r[verify attributes.deprecated.member-on-value@1233]
// r[verify attributes.deprecated.self-use@cd0b]
// r[verify attributes.deprecated.not-uses@fa5c]
// r[verify attributes.deprecated.requirement@e267]
// r[verify attributes.deprecated.main@29d8]
#[test]
fn unwritten_uses_should_not_warn() {
    let rows = [
        (
            "method call and field read on deprecated struct value",
            "@deprecated(reason: \"r\")\nstruct Old {\n    a: i64\n    fn m(self) -> i64 { self.a }\n}\nfn main() { let p = Old(a: 1); print(p.m()); print(p.a) }",
            vec![(Code::Deprecated, (6, 21))],
        ),
        (
            "direct call to method matching deprecated requirement",
            "interface I {\n    @deprecated(reason: \"r\")\n    fn m(self)\n}\nstruct S: I {\n    fn m(self) {}\n}\n@deprecated(reason: \"r\")\nfn old() {}\nfn main() { S().m(); old() }",
            vec![(Code::Deprecated, (10, 22))],
        ),
        (
            "use inside deprecated function",
            "@deprecated(reason: \"r\")\nfn old(n: i64) -> i64 {\n    if n == 0 { 0 } else { old(n - 1) }\n}\nfn main() { print(old(1)) }",
            vec![(Code::Deprecated, (5, 19))],
        ),
        (
            "method of deprecated struct calls another method",
            "@deprecated(reason: \"r\")\nstruct Old {\n    a: i64\n    fn helper(self) -> i64 { self.a }\n    fn m(self) -> i64 { self.helper() }\n}\nfn main() { print(Old(a: 1).m()) }",
            vec![(Code::Deprecated, (7, 19))],
        ),
        (
            "bare pattern of deprecated enum",
            "@deprecated(reason: \"r\")\nenum Old { V(i64) }\nfn main() {\n    let x = Old.V(1)\n    match x { V(n) => print(n) }\n}",
            vec![(Code::Deprecated, (4, 13))],
        ),
        (
            "qualified pattern of deprecated enum",
            "@deprecated(reason: \"r\")\nenum Old { V(i64) }\nfn main() {\n    let x = Old.V(1)\n    match x { Old.V(n) => print(n) }\n}",
            vec![(Code::Deprecated, (4, 13))],
        ),
        (
            "extend block of deprecated struct",
            "@deprecated(reason: \"r\")\nstruct Old { a: i64 }\nextend Old {\n    fn m(self) -> i64 { self.a }\n}\nfn main() { print(Old(a: 1).m()) }",
            vec![(Code::Deprecated, (6, 19))],
        ),
        (
            "extend block of deprecated enum",
            "@deprecated(reason: \"r\")\nenum Old { V }\nextend Old {\n    fn m(self) -> Old { Old.V }\n}\nfn main() { let _x = Old.V.m() }",
            vec![(Code::Deprecated, (6, 22))],
        ),
        (
            "implicit display call in print",
            "struct P {\n    a: i64\n    @deprecated(reason: \"r\")\n    fn to_string(self) -> string { \"p\" }\n}\n@deprecated(reason: \"r\")\nfn old() {}\nfn main() { print(P(a: 1)); old() }",
            vec![(Code::Deprecated, (8, 29))],
        ),
        (
            "poisoned duplicate declaration",
            "@deprecated(reason: \"r\")\nfn dup() {}\nfn dup() {}\n@deprecated(reason: \"r\")\nfn old() {}\nfn main() { dup(); old() }",
            vec![(Code::DefinedTwice, (3, 4)), (Code::Deprecated, (6, 20))],
        ),
        (
            "deprecated main",
            "@deprecated(reason: \"r\")\nfn old() {}\n@deprecated(reason: \"r\")\nfn main() { old() }",
            vec![(Code::Deprecated, (4, 13))],
        ),
        (
            "any OldI inside requirement of deprecated OldI",
            "@deprecated(reason: \"r\")\ninterface OldI { fn m(self, _x: any OldI) }\nfn _f(_x: any OldI) {}\nfn main() {}",
            vec![(Code::Deprecated, (3, 15))],
        ),
        (
            "self-referential deprecated enum",
            "@deprecated(reason: \"r\")\nenum Old { Leaf; Node([Old]) }\nfn main() { let _x = Old.Leaf }",
            vec![(Code::Deprecated, (3, 22))],
        ),
        (
            "self-referential deprecated struct",
            "@deprecated(reason: \"r\")\nstruct Old {\n    a: i64\n    fn merge(self, o: Old) -> Old { o }\n}\nfn main() { let _x = Old(a: 1) }",
            vec![(Code::Deprecated, (6, 22))],
        ),
        (
            "extend deprecated struct with deprecated interface",
            "@deprecated(reason: \"r\")\nstruct _Old { a: i64 }\n@deprecated(reason: \"r\")\ninterface OldI {}\nextend _Old: OldI {}\nfn main() {}",
            vec![(Code::Deprecated, (5, 14))],
        ),
        (
            "cyclic deprecated constant",
            "@deprecated(reason: \"r\")\nconst C: i64 = C\n@deprecated(reason: \"r\")\nfn old() {}\nfn main() { old() }",
            vec![(Code::ConstantOrder, (2, 16)), (Code::Deprecated, (5, 13))],
        ),
        (
            "cyclic deprecated type alias",
            "@deprecated(reason: \"r\")\ntype Loop = Loop\n@deprecated(reason: \"r\")\nfn old() {}\nfn main() { old() }",
            vec![(Code::AliasCycle, (2, 6)), (Code::Deprecated, (5, 13))],
        ),
    ];
    for (row, src, want) in rows {
        codes_row(row, src, &want);
    }
}

#[test]
fn deprecated_sibling_method_inside_deprecated_struct_should_warn() {
    let src = "@deprecated(reason: \"r\")\nstruct Old {\n    a: i64\n    @deprecated(reason: \"r2\")\n    fn helper(self) -> i64 { self.a }\n    fn m(self) -> i64 { self.helper() }\n}\nfn main() { print(Old(a: 1).m()) }";
    codes(
        src,
        &[(Code::Deprecated, (6, 30)), (Code::Deprecated, (8, 19))],
    );
}

// r[verify attributes.form.space@0524]
#[test]
fn space_around_an_attribute_should_give_the_listed_diagnostics() {
    let rows = [
        (
            "space before parens",
            "@deprecated (reason: \"x\")\nfn old() {}\nfn main() { old() }",
            vec![(Code::Deprecated, (3, 13))],
        ),
        (
            "space after at sign",
            "@ deprecated(reason: \"x\")\nfn old() {}\nfn main() { old() }",
            vec![(Code::AttributeForm, (1, 2)), (Code::Deprecated, (3, 13))],
        ),
    ];
    for (row, src, want) in rows {
        assert_eq!(front_end_found(src), want, "row `{row}`");
    }
}

#[test]
fn deprecated_class_should_not_warn_at_its_use() {
    let src = "@deprecated(reason: \"x\")\nclass C {}\nfn main() { let _c = C() }";
    codes(src, &[(Code::AttributeNotAllowed, (1, 1))]);
}

#[test]
fn local_with_a_deprecated_name_should_not_warn() {
    let src = "@deprecated(reason: \"r\")\nconst OLD: i64 = 1\nfn main() {\n    let OLD = 2\n    print(OLD)\n}";
    codes(src, &[]);
}

#[test]
fn deprecated_f64_alias_in_math_idiom_should_warn() {
    let src = "@deprecated(reason: \"use f64\")\ntype F = f64\nfn main() { print(F.sin(1.0)) }";
    codes(
        src,
        &[(Code::MathIdiom, (3, 19)), (Code::Deprecated, (3, 19))],
    );
}

#[test]
fn test_attribute_forms_should_pass_check_without_main() {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let rows = [
        ("bare", "@test\nfn t() {}", None, None, None),
        (
            "explicit unit",
            "@test\nfn t() -> unit {}",
            None,
            None,
            None,
        ),
        (
            "timeout",
            "@test(timeout: 5)\nfn t() {}",
            Some(5),
            None,
            None,
        ),
        (
            "panic",
            "@test(panic: \"overflow\")\nfn t() {}",
            None,
            Some("overflow"),
            None,
        ),
        (
            "skip",
            "@test(skip: \"not ready\")\nfn t() {}",
            None,
            None,
            Some("not ready"),
        ),
        (
            "multiple modifiers",
            "@test(timeout: 3, panic: \"bounds\")\nfn t() {}",
            Some(3),
            Some("bounds"),
            None,
        ),
    ];
    for (row, src, timeout_secs, panic, skip) in rows {
        let (program, ds) =
            check_with_mode(&parse_ok(src), &prelude, src, &[], tir::CompileMode::Check);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        let program = program.unwrap_or_else(|| panic!("row `{row}` should check"));
        let test = program.functions[0]
            .test
            .as_ref()
            .unwrap_or_else(|| panic!("row `{row}` should carry TestAttr"));
        assert_eq!(at(src, test.attr), (1, 1), "row `{row}`");
        assert_eq!(test.timeout_secs, timeout_secs, "row `{row}`");
        assert_eq!(test.panic.as_deref(), panic, "row `{row}`");
        assert_eq!(test.skip.as_deref(), skip, "row `{row}`");
    }
}

#[test]
fn returning_value_from_test_should_not_suggest_return_type() {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let src = "@test\nfn t() { return 1 }\nfn main() {}";
    let (_, ds) = check_with_mode(&parse_ok(src), &prelude, src, &[], tir::CompileMode::Check);
    let d = ds
        .iter()
        .find(|d| d.code() == Code::UnexpectedReturnValue)
        .unwrap_or_else(|| panic!("should report E0037: {ds:?}"));
    assert_eq!(d.fixes(), []);
}

#[test]
fn invalid_test_attribute_targets_and_args_should_report_errors() {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let rows = [
        (
            "method",
            "struct S {\n@test\nfn m(self) {}\n}\nfn main() {}",
            Code::AttributeNotAllowed,
            (2, 1),
        ),
        (
            "constant",
            "@test\nconst X = 1\nfn main() {}",
            Code::AttributeNotAllowed,
            (1, 1),
        ),
        (
            "zero timeout",
            "@test(timeout: 0)\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 16),
        ),
        (
            "overflow timeout",
            "@test(timeout: 4294967296)\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 16),
        ),
        (
            "empty panic",
            "@test(panic: \"\")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 14),
        ),
        (
            "line break panic",
            "@test(panic: \"a\\nb\")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 14),
        ),
        (
            "control char panic",
            "@test(panic: \"a\\t\")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 14),
        ),
        (
            "blank skip",
            "@test(skip: \"  \")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 13),
        ),
        (
            "line break skip",
            "@test(skip: \"a\\nb\")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 13),
        ),
        (
            "control char skip",
            "@test(skip: \"a\\t\")\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 13),
        ),
        (
            "unknown label",
            "@test(unknown: 1)\nfn t() {}\nfn main() {}",
            Code::AttributeArgument,
            (1, 7),
        ),
    ];
    for (row, src, code, pos) in rows {
        let (_, ds) = check_with_mode(&parse_ok(src), &prelude, src, &[], tir::CompileMode::Check);
        let got: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), at(src, d.span())))
            .collect();
        assert_eq!(got, vec![(code, pos)], "row `{row}`: {ds:?}");
    }
}

#[test]
fn invalid_test_signatures_and_calls_should_report_errors() {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let rows = [
        (
            "test on main",
            "@test\nfn main() {}",
            Code::TestOnMain,
            (2, 4),
            (1, 1),
        ),
        (
            "generic test",
            "@test\nfn t<T>() {}",
            Code::TestSignature,
            (2, 5),
            (1, 1),
        ),
        (
            "test with params",
            "@test\nfn t(x: i64) {}",
            Code::TestSignature,
            (2, 5),
            (1, 1),
        ),
        (
            "non-unit return",
            "@test\nfn t() -> i64 { 1 }",
            Code::TestSignature,
            (2, 11),
            (1, 1),
        ),
        (
            "call from main",
            "@test\nfn t() {}\nfn main() { t() }",
            Code::CallToTest,
            (3, 13),
            (1, 1),
        ),
        (
            "call from test",
            "@test\nfn a() {}\n@test\nfn b() { a() }",
            Code::CallToTest,
            (4, 10),
            (1, 1),
        ),
    ];
    for (row, src, code, pos, secondary) in rows {
        let (_, ds) = check_with_mode(&parse_ok(src), &prelude, src, &[], tir::CompileMode::Check);
        let got: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| {
                (
                    d.code(),
                    at(src, d.span()),
                    d.secondary()
                        .iter()
                        .map(|&(sp, _)| at(src, sp))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![(code, pos, vec![secondary])],
            "row `{row}`: {ds:?}"
        );
    }
}

#[test]
fn helpers_used_only_by_tests_should_stay_live_in_all_modes() {
    let prelude = prelude_program(PRELUDE_SOURCE);
    let src = "fn prod() -> i64 { 1 }\n\
fn main() { print(prod()) }\n\
fn helper() -> i64 { 2 }\n\
fn skipped_helper() -> i64 { 3 }\n\
@test\nfn t() { assert(helper() == 2) }\n\
@test(skip: \"later\")\nfn s() { assert(skipped_helper() == 3) }\n";
    for mode in [
        tir::CompileMode::Check,
        tir::CompileMode::Program,
        tir::CompileMode::Test,
        tir::CompileMode::Verify,
    ] {
        let (program, ds) = check_with_mode(&parse_ok(src), &prelude, src, &[], mode);
        assert!(program.is_some(), "mode `{mode:?}`: {ds:?}");
        assert!(ds.is_empty(), "mode `{mode:?}`: {ds:?}");
    }
}
