//! Attribute parser tests.

use super::*;
use crate::ast::{AttrArg, AttrValue, Item};
use crate::diagnostic::Code;
use crate::source::line_col;

#[test]
fn attributes_should_land_on_each_declaration_kind() {
    let rows = [
        (
            "fn",
            "@deprecated(reason: \"x\")\nfn f() {}",
            "(@ (deprecated (reason \"x\")) (fn f () unit (block)))",
        ),
        (
            "struct",
            "@deprecated(reason: \"x\")\nstruct S {}",
            "(@ (deprecated (reason \"x\")) (struct S))",
        ),
        (
            "enum",
            "@deprecated(reason: \"x\")\nenum E { A }",
            "(@ (deprecated (reason \"x\")) (enum E A))",
        ),
        (
            "const",
            "@deprecated(reason: \"x\")\nconst K: i64 = 1",
            "(@ (deprecated (reason \"x\")) (const K i64 1))",
        ),
        (
            "interface",
            "@deprecated(reason: \"x\")\ninterface I {}",
            "(@ (deprecated (reason \"x\")) (interface I))",
        ),
        (
            "extend",
            "@deprecated(reason: \"x\")\nextend S {}",
            "(@ (deprecated (reason \"x\")) (extend S))",
        ),
        (
            "alias",
            "@deprecated(reason: \"x\")\ntype T = i64",
            "(@ (deprecated (reason \"x\")) (type T i64))",
        ),
        (
            "struct method",
            "struct S {\n    @deprecated(reason: \"x\")\n    fn m(self) {}\n}",
            "(@ (deprecated (reason \"x\")) (fn m (self) unit (block)))",
        ),
        (
            "enum method",
            "enum E {\n    A\n    @deprecated(reason: \"x\")\n    fn m(self) {}\n}",
            "(@ (deprecated (reason \"x\")) (fn m (self) unit (block)))",
        ),
        (
            "extend method",
            "extend S {\n    @deprecated(reason: \"x\")\n    fn m(self) {}\n}",
            "(@ (deprecated (reason \"x\")) (fn m (self) unit (block)))",
        ),
        (
            "field",
            "struct S {\n    @deprecated(reason: \"x\")\n    a: i64\n}",
            "(@ (deprecated (reason \"x\")) (a i64))",
        ),
        (
            "variant",
            "enum E {\n    @deprecated(reason: \"x\")\n    A\n}",
            "(@ (deprecated (reason \"x\")) A)",
        ),
        (
            "requirement",
            "interface I {\n    @deprecated(reason: \"x\")\n    fn m(self)\n}",
            "(@ (deprecated (reason \"x\")) (fn m (self) unit))",
        ),
        (
            "assoc type",
            "interface I {\n    @deprecated(reason: \"x\")\n    type Item\n}",
            "(@ (deprecated (reason \"x\")) (type Item))",
        ),
        (
            "assoc choice",
            "extend S: I {\n    @deprecated(reason: \"x\")\n    type Item = i64\n}",
            "(@ (deprecated (reason \"x\")) (type Item i64))",
        ),
    ];
    for (row, src, want) in rows {
        let printed = program(src);
        if row == "fn" {
            assert_eq!(printed, want, "row `{row}`");
        } else {
            assert!(printed.contains(want), "row `{row}`: {printed}");
        }
    }
}

#[test]
fn each_word_and_literal_kind_should_parse() {
    let rows = [
        (
            "@json.derive\nfn _f() {}",
            "(@ json.derive (fn _f () unit (block)))",
        ),
        ("@test\nfn _f() {}", "(@ test (fn _f () unit (block)))"),
        ("@type\nfn _f() {}", "(@ type (fn _f () unit (block)))"),
        ("@struct\nfn _f() {}", "(@ struct (fn _f () unit (block)))"),
        (
            "@x(type: \"a\", n: 3, on: true, off: false)\nfn _f() {}",
            "(@ (x (type \"a\") (n 3) (on true) (off false)) (fn _f () unit (block)))",
        ),
    ];
    for (src, want) in rows {
        let parsed = parsed(src);
        assert!(
            parsed.diagnostics.is_empty() && parsed.checkable,
            "{src}: {:?}",
            parsed.diagnostics
        );
        assert_eq!(parsed.program.to_string(), want, "{src}");
    }
    let bools = parsed("@x(on: true, off: false)\nfn _f() {}");
    let Item::Function(func) = &bools.program.items[0] else {
        panic!("expected a function");
    };
    assert!(matches!(
        func.attrs[0].args.as_slice(),
        [
            AttrArg {
                value: AttrValue::Bool(true),
                ..
            },
            AttrArg {
                value: AttrValue::Bool(false),
                ..
            },
        ]
    ));
}

#[test]
fn line_break_after_a_keyword_should_end_the_attribute() {
    for word in ["test", "type", "struct"] {
        let src = format!("@{word}\nfn _f() {{}}");
        let parsed = parsed(&src);
        assert!(
            parsed.diagnostics.is_empty() && parsed.checkable,
            "{word}: {:?}",
            parsed.diagnostics
        );
        assert_eq!(
            parsed.program.to_string(),
            format!("(@ {word} (fn _f () unit (block)))"),
            "{word}"
        );
    }
}

#[test]
fn comments_and_blank_lines_between_attributes_should_keep_the_list() {
    let src = "@inline\n// keep\n\n@deprecated(reason: \"r\")\n\n// also keep\nfn _f() {}";
    assert_eq!(
        program(src),
        "(@ inline (deprecated (reason \"r\")) (fn _f () unit (block)))"
    );
}

#[test]
fn crlf_line_ends_should_end_each_attribute() {
    let src = "@type\r\n@test\r\n@inline\r\nfn _f() {}\r\n";
    assert_eq!(program(src), "(@ type test inline (fn _f () unit (block)))");
}

// r[verify attributes.form.above@3595]
#[test]
fn two_attribute_lines_above_a_method_should_stay_with_it() {
    let src = "struct _S {\n    @inline\n    @deprecated(reason: \"r\")\n    fn _a(self) {}\n    fn _b(self) {}\n}";
    assert_eq!(
        program(src),
        "(struct _S (@ inline (deprecated (reason \"r\")) (fn _a (self) unit (block))) (fn _b (self) unit (block)))"
    );
}

#[test]
fn attribute_above_a_line_that_starts_no_declaration_should_give_one_error() {
    let rows = [
        (
            "@inline\nlet x = 1\nfn main() {}",
            vec![(Code::Expected, (2, 1))],
        ),
        (
            "interface _I {\n@inline\nlet\n}",
            vec![(Code::FieldLet, (3, 1))],
        ),
    ];
    for (src, want) in rows {
        let found: Vec<_> = parsed(src)
            .diagnostics
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(found, want, "{src}");
    }
}

#[test]
fn attribute_argument_forms_should_parse() {
    let rows = [
        (
            "unlabelled argument",
            "@deprecated(\"x\")\nfn _f() {}",
            "(@ (deprecated \"x\") (fn _f () unit (block)))",
        ),
        (
            "word value",
            "@inline(always)\nfn _f() {}",
            "(@ (inline always) (fn _f () unit (block)))",
        ),
        (
            "space before parens and trailing comma",
            "@deprecated (reason: \"x\",)\nfn _f() {}",
            "(@ (deprecated (reason \"x\")) (fn _f () unit (block)))",
        ),
    ];
    for (row, src, want) in rows {
        let parsed = parsed(src);
        assert!(
            parsed.diagnostics.is_empty() && parsed.checkable,
            "row `{row}`: {:?}",
            parsed.diagnostics
        );
        assert_eq!(parsed.program.to_string(), want, "row `{row}`");
    }
}

#[test]
fn trailing_attribute_list_should_end_cleanly() {
    let rows = [
        ("at EOF after newline", "@inline\n", ""),
        ("at EOF without newline", "@inline", ""),
        ("reserved word at EOF without newline", "@test", ""),
        (
            "before closing brace on next line",
            "struct _S {\n    a: i64\n    @inline\n}",
            "(struct _S (a i64))",
        ),
        (
            "before closing brace on same line",
            "struct _S { a: i64; @inline }",
            "(struct _S (a i64))",
        ),
    ];
    for (row, src, want) in rows {
        let parsed = parsed(src);
        assert_eq!(parsed.program.to_string(), want, "row `{row}`");
    }
    // Directly checks that `@test` at EOF without a `Newline` token is kept as an attribute.
    parser_at("@test", 0, |p| {
        let attrs = p.attributes(false);
        assert_eq!(attrs.len(), 1, "row `reserved word at EOF`");
        assert!(
            p.attribute_errors.is_empty(),
            "row `reserved word at EOF`: {:?}",
            p.attribute_errors
        );
    });
}

#[test]
fn missing_attribute_name_should_report_at_the_gap() {
    let rows = [
        (
            "lone @ before newline",
            "@\nfn _f() {}",
            vec![(Code::Expected, (1, 2))],
        ),
        ("lone @ before ;", "@;", vec![(Code::Expected, (1, 2))]),
        ("lone @ at EOF", "@", vec![(Code::Expected, (1, 2))]),
        (
            "space after @",
            "@ inline\nfn _f() {}",
            vec![(Code::AttributeForm, (1, 2))],
        ),
        (
            "non-word after @",
            "@1\nfn _f() {}",
            vec![(Code::Expected, (1, 2))],
        ),
        (
            "trailing dot before newline",
            "@a.\nfn _f() {}\nfn main() {}",
            vec![(Code::Expected, (1, 4))],
        ),
        ("trailing dot at EOF", "@a.", vec![(Code::Expected, (1, 4))]),
        (
            "space after dot",
            "@a. b\nfn _f() {}",
            vec![(Code::Expected, (1, 5))],
        ),
        (
            "space before dot",
            "@a .b\nfn _f() {}",
            vec![(Code::Expected, (1, 4))],
        ),
        (
            "non-word after dot",
            "@a.1\nfn _f() {}",
            vec![(Code::Expected, (1, 4))],
        ),
    ];
    for (row, src, want) in rows {
        let found: Vec<_> = parsed(src)
            .diagnostics
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(found, want, "row `{row}`");
    }
    let trailing = parsed("@a.\nfn _f() {}\nfn main() {}");
    assert_eq!(
        trailing.program.to_string(),
        "(fn _f () unit (block))\n(fn main () unit (block))",
        "row `trailing dot keeps following declarations`"
    );
}

#[test]
fn malformed_attribute_arguments_should_recover_to_the_declaration() {
    let rows = [
        (
            "integer too large",
            "@x(n: 18446744073709551616)\nfn _f() {}",
            vec![(Code::IntegerTooLarge, (1, 7))],
        ),
        (
            "non-literal value",
            "@deprecated(reason: -1)\nfn _f() {}",
            vec![(Code::AttributeArgument, (1, 21))],
        ),
        (
            "missing comma",
            "@deprecated(reason: \"x\" y: 1)\nfn _f() {}",
            vec![(Code::Expected, (1, 25))],
        ),
        (
            "missing value",
            "@deprecated(reason: )\nfn _f() {}",
            vec![(Code::Expected, (1, 21))],
        ),
    ];
    for (row, src, want) in rows {
        let parsed = parsed(src);
        let found: Vec<_> = parsed
            .diagnostics
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(found, want, "row `{row}`");
        assert_eq!(
            parsed.program.to_string(),
            "(fn _f () unit (block))",
            "row `{row}`"
        );
    }
}

#[test]
fn stray_tokens_after_an_attribute_should_skip_the_rest_of_the_line() {
    let rows = [
        ("at EOF", "@inline 1", vec![(Code::Expected, (1, 9))]),
        (
            "with multi-line bracket pair",
            "@inline true (a\nb)\nfn _f() {}",
            vec![(Code::Expected, (1, 9))],
        ),
        (
            "before closing brace",
            "struct _S { a: i64; @inline 1 }",
            vec![(Code::Expected, (1, 29))],
        ),
        (
            "before line break without Newline token",
            "@inline +\nfn _f() {}",
            vec![(Code::Expected, (1, 9))],
        ),
    ];
    for (row, src, want) in rows {
        let found: Vec<_> = parsed(src)
            .diagnostics
            .iter()
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(found, want, "row `{row}`");
    }
}

#[test]
fn lexer_error_inside_an_attribute_should_suppress_its_parser_error() {
    let src = "@deprecated(reason: \"x";
    let found: Vec<_> = parsed(src)
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(
        found,
        vec![(Code::LiteralNotClosed, (1, 21))],
        "row `unclosed string inside attribute args`"
    );
}

#[test]
fn attribute_after_an_incomplete_const_should_start_the_next_item() {
    let src = "const _A = 1 +\n@inline\nfn _b() { let _x: i64 = \"s\" }\nfn main() {}";
    let parsed = parsed(src);
    let found: Vec<_> = parsed
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(
        found,
        vec![(Code::Expected, (2, 1))],
        "row `incomplete const`"
    );
    assert_eq!(
        parsed.program.to_string(),
        "(@ inline (fn _b () unit (block (let _x i64 \"s\"))))\n(fn main () unit (block))",
        "row `incomplete const keeps attribute on _b`"
    );
}

// r[verify attributes.form.same-line@ae80]
#[test]
fn attribute_on_the_line_of_its_fn_should_get_a_line_break() {
    let src = "@inline fn _f() {}\nfn main() {}";
    assert_eq!(parse_err(src), (Code::AttributeForm, 1, 1));
    assert_eq!(fixed(src), "@inline\nfn _f() {}\nfn main() {}");
}

// r[verify attributes.form.same-line@ae80]
#[test]
fn two_attributes_on_one_line_should_get_a_line_break() {
    let src =
        "struct _S {\n    @inline @deprecated(reason: \"r\")\n    fn _m(self) {}\n}\nfn main() {}";
    assert_eq!(parse_err(src), (Code::AttributeForm, 2, 5));
    assert_eq!(
        fixed(src),
        "struct _S {\n    @inline\n    @deprecated(reason: \"r\")\n    fn _m(self) {}\n}\nfn main() {}"
    );
}

#[test]
fn field_name_after_an_attribute_should_get_a_line_break() {
    let src = "struct _S { @x a: i64 }\nfn main() {}";
    assert_eq!(parse_err(src), (Code::AttributeForm, 1, 13));
    assert_eq!(fixed(src), "struct _S { @x\na: i64 }\nfn main() {}");
}

#[test]
fn empty_parens_should_be_deleted() {
    let src = "@deprecated()\nfn _f() {}\nfn main() {}";
    let parsed = parsed(src);
    let [d] = parsed.diagnostics.as_slice() else {
        panic!(
            "{src}: expected one diagnostic, got {:?}",
            parsed.diagnostics
        );
    };
    assert_eq!(d.code(), Code::AttributeForm);
    assert_eq!(line_col(src, d.span().start()), (1, 12));
    assert_eq!(fixed(src), "@deprecated\nfn _f() {}\nfn main() {}");
    assert_eq!(
        parsed.program.to_string(),
        "(@ (deprecated) (fn _f () unit (block)))\n(fn main () unit (block))"
    );
}

#[test]
fn empty_parens_should_keep_following_attribute_checks() {
    let same_line = "@inline() fn _f() {}\nfn main() {}";
    let parsed_same = parsed(same_line);
    let found_same: Vec<_> = parsed_same
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(same_line, d.span().start())))
        .collect();
    assert_eq!(
        found_same,
        vec![(Code::AttributeForm, (1, 1)), (Code::AttributeForm, (1, 8))]
    );
    assert_eq!(
        parsed_same.program.to_string(),
        "(@ (inline) (fn _f () unit (block)))\n(fn main () unit (block))"
    );

    let trailing = "fn main() {}\n@inline()";
    let parsed_trailing = parsed(trailing);
    let found_trailing: Vec<_> = parsed_trailing
        .diagnostics
        .iter()
        .map(|d| (d.code(), line_col(trailing, d.span().start())))
        .collect();
    assert_eq!(
        found_trailing,
        vec![
            (Code::AttributeMisplaced, (2, 1)),
            (Code::AttributeForm, (2, 8)),
        ]
    );
}

#[test]
fn space_after_at_should_be_deleted() {
    let src = "@ inline\nfn _f() {}\nfn main() {}";
    assert_eq!(parse_err(src), (Code::AttributeForm, 1, 2));
    assert_eq!(fixed(src), "@inline\nfn _f() {}\nfn main() {}");
}

// r[verify attributes.form.label-colon@d17d]
#[test]
fn equals_after_a_label_should_become_a_colon() {
    let src = "@deprecated(reason = \"x\")\nfn _f() {}\nfn main() {}";
    assert_eq!(parse_err(src), (Code::AttributeForm, 1, 20));
    assert_eq!(
        fixed(src),
        "@deprecated(reason : \"x\")\nfn _f() {}\nfn main() {}"
    );
}

#[test]
fn space_before_paren_should_be_allowed() {
    let src = "@deprecated (reason: \"x\")\nfn _f() {}\nfn main() {}";
    let parsed = parsed(src);
    assert!(
        parsed.diagnostics.is_empty() && parsed.checkable,
        "{src}: {:?}",
        parsed.diagnostics
    );
}

#[test]
fn at_alone_on_its_line_should_expect_a_name() {
    let rows = [
        ("plain", "@\nfn _f() {}\nfn main() {}", (1, 2)),
        (
            "with comment",
            "@   // note\nfn _f() {}\nfn main() {}",
            (1, 12),
        ),
        ("crlf", "@\r\nfn _f() {}\r\nfn main() {}", (1, 2)),
    ];
    for (row, src, want) in rows {
        let parsed = parsed(src);
        let [d] = parsed.diagnostics.as_slice() else {
            panic!("row `{row}`: {:?}", parsed.diagnostics);
        };
        assert_eq!(d.code(), Code::Expected, "row `{row}`");
        assert_eq!(line_col(src, d.span().start()), want, "row `{row}`");
        assert!(d.span().range().is_empty(), "row `{row}`");
        assert!(d.fixes().is_empty(), "row `{row}`");
        assert!(
            parsed
                .program
                .to_string()
                .contains("(fn _f () unit (block))"),
            "row `{row}`: {}",
            parsed.program
        );
    }
}

#[test]
fn token_after_a_lone_at_should_be_found() {
    let rows = [
        (
            "paren",
            "@(reason: \"x\")\nfn _f() {}\nfn main() {}",
            (1, 2),
        ),
        ("int", "@1\nfn _f() {}\nfn main() {}", (1, 2)),
        ("string", "@\"x\"\nfn _f() {}\nfn main() {}", (1, 2)),
        ("at", "@@inline\nfn _f() {}\nfn main() {}", (1, 2)),
        (
            "at inside struct",
            "struct _S {\n    @@inline\n    a: i64\n}\nfn main() {}",
            (2, 6),
        ),
    ];
    for (row, src, want) in rows {
        let parsed = parsed(src);
        let [d] = parsed.diagnostics.as_slice() else {
            panic!("row `{row}`: {:?}", parsed.diagnostics);
        };
        assert_eq!(d.code(), Code::Expected, "row `{row}`");
        assert_eq!(line_col(src, d.span().start()), want, "row `{row}`");
        assert!(d.fixes().is_empty(), "row `{row}`");
        if row != "at inside struct" {
            assert!(
                parsed
                    .program
                    .to_string()
                    .contains("(fn _f () unit (block))"),
                "row `{row}`: {}",
                parsed.program
            );
        }
    }
}

#[test]
fn trailing_at_should_find_eof() {
    let src = "fn main() {}@";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::Expected);
    assert_eq!(line_col(src, d.span().start()), (1, 14));
    assert_eq!(d.fixes(), []);
}

#[test]
fn stray_token_after_an_attribute_should_have_no_fix() {
    for (row, src) in [
        ("int", "@inline 1\nfn _f() {}\nfn main() {}"),
        (
            "identifier at top level",
            "@inline foo\nfn _f() {}\nfn main() {}",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "row `{row}`");
        assert_eq!(line_col(src, d.span().start()), (1, 9), "row `{row}`");
        assert_eq!(d.fixes(), [], "row `{row}`");
    }
}

// r[verify attributes.form.no-declaration@6491]
#[test]
fn attribute_in_a_body_should_mark_no_declaration() {
    for (row, src, want_text) in [
        ("plain", "fn main() {\n    @inline fn _h() {}\n}", "@inline"),
        ("dotted", "fn main() {\n    @a.b fn _h() {}\n}", "@a.b"),
        (
            "with args",
            "fn main() {\n    @deprecated(reason: \"x\") fn _h() {}\n}",
            "@deprecated(reason: \"x\")",
        ),
        (
            "dotted with args",
            "fn main() {\n    @a.b(x: 1) fn _h() {}\n}",
            "@a.b(x: 1)",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::AttributeMisplaced, "row `{row}`");
        assert_eq!(line_col(src, d.span().start()), (2, 5), "row `{row}`");
        assert_eq!(&src[d.span().range()], want_text, "row `{row}`");
        assert_eq!(d.fixes(), [], "row `{row}`");
    }
}

// r[verify attributes.form.no-declaration@6491]
#[test]
fn attribute_before_a_parameter_should_mark_no_declaration() {
    let src = "fn _g(@inline _x: i64) {}\nfn main() {}";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::AttributeMisplaced);
    assert_eq!(line_col(src, d.span().start()), (1, 7));
    assert_eq!(src[d.span().range()].to_string(), "@inline");
    assert_eq!(d.fixes(), []);
}

// r[verify attributes.form.no-declaration@6491]
#[test]
fn attribute_in_an_expression_should_mark_no_declaration() {
    let src = "fn main() {\n    let _x = @inline 1\n}";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::AttributeMisplaced);
    assert_eq!(line_col(src, d.span().start()), (2, 14));
    assert_eq!(src[d.span().range()].to_string(), "@inline");
    assert_eq!(d.fixes(), []);
}

#[test]
fn interpolated_reason_should_explain_plain_strings() {
    for (row, src, pos, want_text) in [
        (
            "single",
            "@deprecated(reason: \"use {g}\")\nfn _f() {}\nfn main() {}",
            (1, 26),
            "{g}",
        ),
        (
            "multiple",
            "@deprecated(reason: \"{a}{b}\")\nfn _f() {}\nfn main() {}",
            (1, 22),
            "{a}",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::AttributeArgument, "row `{row}`");
        assert_eq!(line_col(src, d.span().start()), pos, "row `{row}`");
        assert_eq!(&src[d.span().range()], want_text, "row `{row}`");
        assert_eq!(d.fixes(), [], "row `{row}`");
        assert!(d.help().is_some(), "row `{row}`");
    }
}

#[test]
fn negative_argument_should_not_be_a_literal() {
    let src = "@x(n: -1)\nfn _f() {}\nfn main() {}";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::AttributeArgument);
    assert_eq!(line_col(src, d.span().start()), (1, 7));
    assert_eq!(d.fixes(), []);
}

#[test]
fn integer_above_u64_should_be_e0009() {
    let src = "@x(n: 18446744073709551616)\nfn _f() {}\nfn main() {}";
    assert_eq!(parse_err(src), (Code::IntegerTooLarge, 1, 7));
    let ok_src = "@x(n: 18446744073709551615)\nfn _f() {}\nfn main() {}";
    assert_eq!(parsed(ok_src).diagnostics, []);
}

#[test]
fn unclosed_attribute_paren_should_be_e0003() {
    let src = "@deprecated(reason: \"x\"\nfn _f() {}\nfn main() {}";
    let ds = crate::on_compiler_stack(|| crate::front_end::front_end(src).1);
    let [d] = ds.as_slice() else {
        panic!("{src}: expected one diagnostic, got {ds:?}");
    };
    assert_eq!(d.code(), Code::UnclosedBracket);
    assert_eq!(line_col(src, d.span().start()), (1, 12));
}

#[test]
fn semicolon_inside_parens_should_drop_the_attribute() {
    for (row, src, want_col) in [
        (
            "colon",
            "@deprecated(reason: \"x\"; ) fn _f() {}\nfn main() {}",
            24,
        ),
        (
            "equals",
            "@deprecated(reason = \"x\"; ) fn _f() {}\nfn main() {}",
            25,
        ),
    ] {
        assert_eq!(parse_err(src), (Code::Expected, 1, want_col), "row `{row}`");
    }
}

#[test]
fn open_literal_in_an_attribute_should_give_one_error() {
    let src = "@deprecated(reason: \"x";
    assert_eq!(parse_err(src), (Code::LiteralNotClosed, 1, 21));
}

/// GIVEN an attribute whose `(` stays open through a trailing line break
/// WHEN the front end checks and renders the diagnostics
/// THEN it does not panic on a labelled span ending with `\n`
#[test]
fn misplaced_unclosed_attribute_before_newline_should_render() {
    let cases = [
        "fn main() {\n    let xs = [n, 3]\n    p??r@nt(\"{x\"{xs:#\0\0\0<\n}\n",
        "fn f() {\n    let mu@deprecated(reason: \"a\n    print(xs)\n}\nfn main() {}\n",
        "struct S {\n    @deprecated(reason: \"a\n}\nfn main() {}\n",
    ];
    for src in cases {
        let ds = crate::on_compiler_stack(|| crate::front_end::front_end(src).1);
        let lines = crate::source::LineIndex::new(src);
        assert!(!ds.is_empty(), "expected diagnostics for {src:?}");
        for d in &ds {
            assert!(
                !d.render("test.sisu", src, &lines, false).is_empty(),
                "rendered diagnostic should not be empty"
            );
        }
    }
}

#[test]
fn misplaced_attribute_span_and_argument_recovery_should_handle_edge_forms() {
    // Exercise `attr_span_from` across EOF, dotted segments, spaces before/after `.`,
    // non-word after `.`, newline before `(`, and unclosed `(`.
    let span_cases = [
        ("at EOF", "fn f() { @"),
        ("dotted", "fn f() { @a.b }"),
        ("space before dot", "fn f() { @a .b }"),
        ("trailing dot at EOF", "fn f() { @a."),
        ("space after dot", "fn f() { @a. b }"),
        ("non-word after dot", "fn f() { @a.1 }"),
        ("paren on next line", "fn f() { @a\n(1) }"),
        ("unclosed paren at EOF", "fn f() { @a(1"),
    ];
    for (row, src) in span_cases {
        let ds = crate::on_compiler_stack(|| crate::front_end::front_end(src).1);
        assert!(!ds.is_empty(), "row `{row}` should report a diagnostic");
    }

    // Exercise `attr_interpolated_arg` (unclosed at EOF, nested braces, multi-part)
    // and `attr_non_literal_arg` (nested parens, EOF before closing `)`).
    let arg_cases = [
        (
            "nested braces in interpolation",
            "@a(k: \"{if true { 1 } else { 2 }}-{3}\")\nfn f() {}",
            Code::AttributeArgument,
        ),
        (
            "unclosed interpolation at EOF",
            "@a(k: \"{x",
            Code::LiteralNotClosed,
        ),
        (
            "non-literal nested parens",
            "@a(k: (1 + 2), m: 3)\nfn f() {}",
            Code::AttributeArgument,
        ),
        ("non-literal at EOF", "@a(k: 1 + 2", Code::UnclosedBracket),
    ];
    for (row, src, want) in arg_cases {
        let ds = crate::on_compiler_stack(|| crate::front_end::front_end(src).1);
        assert!(
            ds.iter().any(|d| d.code() == want),
            "row `{row}`: expected {want:?}, got {ds:?}"
        );
    }
}
