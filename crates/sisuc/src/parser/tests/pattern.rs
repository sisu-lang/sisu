//! Pattern and `match` arm parser tests.

use super::*;
use crate::ast::{ExprKind, Literal, Pattern, PatternKind, StmtKind};
use crate::diagnostic::explanations::{apply_fix, fix_edits};
use crate::diagnostic::{Code, Diagnostic};
use crate::source::line_col;

/// `None` starts a pattern in a `let`. The parser reports nothing for a pattern with no
/// `else`: the checker decides by the value's type.
#[test]
fn let_none_pattern_without_else_should_parse_clean() {
    let parsed = parsed("fn main() {\n    let None = 1\n}");
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert!(parsed.checkable);
}

/// GIVEN a braced `let` pattern (`Rect { w, h }`, labeled, qualified, or lowercase) beside the
/// same `if let` pattern
/// WHEN the parser reads each
/// THEN the `let` gives the same diagnostic as the `if let`: code, span and fix edits (the
/// fixture E0123-braces-let pins the text)
/// AND `let mut` before such a pattern is E0011 at the `mut`
#[test]
fn braced_let_pattern_should_be_reported_as_the_if_let_pattern() {
    for pattern in [
        "Rect { w, h }",
        "Rect { w: a, h: b }",
        "Shape.Re { w, h }",
        "Shape.None { }",
        "x { }",
    ] {
        // `    let ` and ` if let ` are the same width, so the spans agree too.
        let with_let = format!("fn main() {{\n    let {pattern} = s else {{ return }}\n}}");
        let with_if_let = format!("fn main() {{\n if let {pattern} = s {{ }}\n}}");
        let (a, b) = (parse_diagnostic(&with_let), parse_diagnostic(&with_if_let));
        assert_eq!(a.code(), Code::PatternForm, "{with_let}");
        let shape = |d: &Diagnostic| {
            let fixes: Vec<_> = d
                .fixes()
                .iter()
                .map(|f| {
                    let edits: Vec<_> = f
                        .edits()
                        .iter()
                        .map(|e| (e.span(), e.replacement().to_owned()))
                        .collect();
                    (f.safe(), edits)
                })
                .collect();
            (d.code(), d.span(), fixes)
        };
        assert_eq!(shape(&a), shape(&b), "{pattern}");
    }
    assert_eq!(
        expr_err("let mut Rect { w, h } = s else { return }"),
        (Code::Expected, 1, 17)
    );
}

/// GIVEN a name followed by `{ ... }` at each site where a pattern stands
/// WHEN the parser reads it
/// THEN it reports the braced pattern (E0123) only when a pattern of that site can end at the
/// `}` that closes the `{`: in a `let`, `if let` or `while let`, `=`, `:` or `|`; in a match
/// arm, `=>`, `->`, `if` or `|`, or a line break and then `=>` or `|`; in a sub-pattern, `,`,
/// `)`, `}` or `|`, or a line break and then `,`, `}` or `|`
/// AND otherwise it reports the `{` as a stray token (E0011) with no fix, as `let a { }` does,
/// before it reads anything inside the braces
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row per site and token, so the table reads in one place"
)]
fn a_braced_name_should_be_a_pattern_only_when_a_pattern_can_end_at_its_brace() {
    // (statement, code, line, column of the error)
    let rows: Vec<(String, Code, usize, usize)> =
        vec![
        // A stray `{`: the pattern cannot end at the `}`.
        ("    let a { }".into(), Code::Expected, 2, 11),
        ("    let a { x }".into(), Code::Expected, 2, 11),
        ("    let a {\n    }".into(), Code::Expected, 2, 11),
        ("    let a { w: 1 }".into(), Code::Expected, 2, 11),
        ("    let Shape.Re { }".into(), Code::Expected, 2, 18),
        ("    if let a { } {\n    }".into(), Code::Expected, 2, 14),
        ("    while let a { } {\n    }".into(), Code::Expected, 2, 17),
        ("    if let a { print(a) }".into(), Code::Expected, 2, 14),
        ("    match e { E.P { x } }".into(), Code::Expected, 2, 19),
        // The `{` is the error, and the body after it is not read as patterns.
        ("    if let a {\n        print(a)\n    }".into(), Code::Expected, 2, 14),
        ("    while let a {\n        print(a)\n    }".into(), Code::Expected, 2, 17),
        ("    let a {\n        print(a)\n    }".into(), Code::Expected, 2, 11),
        ("    if let E.P {\n        print(1)\n    }".into(), Code::Expected, 2, 16),
        (
            "    if let a {\n        let b = 1\n        print(b)\n    } else {\n        print(2)\n    }"
                .into(),
            Code::Expected,
            2,
            14,
        ),
        (
            "    if let a {\n        if let b {\n            print(b)\n        }\n    }".into(),
            Code::Expected,
            2,
            14,
        ),
        ("    if let a { x + 1 }".into(), Code::Expected, 2, 14),
        ("    if let a { let b = 1 }".into(), Code::Expected, 2, 14),
        ("    if let a { return }".into(), Code::Expected, 2, 14),
        ("    while let a { x + 1 }".into(), Code::Expected, 2, 17),
        (in_arm("E.P { x }"), Code::Expected, 3, 13),
        // A `;` is no line break: it ends the arm before the `=>`.
        (in_arm("E.P { x }; => print(1)"), Code::Expected, 3, 13),
        // A line break and then another token does not end a sub-pattern.
        (
            in_arm("E.P {\n            x: R { w }\n            y\n        } => print(1)"),
            Code::Expected,
            4,
            18,
        ),
        // A block in an arm is no sub-pattern: it does not keep the state of the pattern.
        (
            "    match e {\n        A(x) => {\n            let a { }\n        }\n    }".into(),
            Code::Expected,
            4,
            19,
        ),
        // After a sub-pattern in a sub-pattern, the outer one is still a sub-pattern.
        (in_arm("Some(S(x) | R { w }) => 1"), Code::PatternForm, 3, 23),
        // After a sub-pattern, the arm is the site again: `|` and then the braced name.
        (in_arm("E.P(x, y) | a { } => 1"), Code::PatternForm, 3, 23),
        // An `if` after a line break starts a statement, not a guard.
        ("    let a { }\n    if true { }".into(), Code::Expected, 2, 11),
        // A token ends a pattern only at its own site. `=>`, `->` and `if` end the pattern
        // of an arm. `=` and `:` end the pattern of a `let`. The site of an outer pattern
        // does not count in a sub-pattern or in an interpolation.
        ("    if let a { } if true { }".into(), Code::Expected, 2, 14),
        ("    if let a { } -> 1".into(), Code::Expected, 2, 14),
        ("    if let a { } => 1".into(), Code::Expected, 2, 14),
        ("    while let a { } if true { }".into(), Code::Expected, 2, 17),
        ("    let a { } if true".into(), Code::Expected, 2, 11),
        ("    let a { } -> 1".into(), Code::Expected, 2, 11),
        ("    if let a { }\n    => 1".into(), Code::Expected, 2, 14),
        (in_arm("a { } = 1 => 2"), Code::Expected, 3, 11),
        (in_arm("a { } : i64 => 2"), Code::Expected, 3, 11),
        (in_arm("E.P(a { } if true) => 2"), Code::Expected, 3, 15),
        (
            in_arm(r#"E.P { "a{ f(if let b { }) }" } => print(1)"#),
            Code::Expected,
            3,
            30,
        ),
        // A guard on the next line: the `{` is the mistake.
        (in_arm("E.P { x }\n        if x > 0 => print(x)"), Code::Expected, 3, 13),
        // A pattern ends at the `}`: one row for each token of the rule.
        ("    let a { } = s".into(), Code::PatternForm, 2, 11),
        ("    let a { } = s else { return }".into(), Code::PatternForm, 2, 11),
        ("    let a {} = 1".into(), Code::PatternForm, 2, 11),
        ("    let R { w }: R = r".into(), Code::PatternForm, 2, 11),
        (in_arm("E.P { x } => print(x)"), Code::PatternForm, 3, 13),
        (in_arm("E.P { x } -> print(x)"), Code::PatternForm, 3, 13),
        (in_arm("E.P { x } if x > 0 => print(x)"), Code::PatternForm, 3, 13),
        (in_arm("E.P { x } | E.Q => print(1)"), Code::PatternForm, 3, 13),
        (in_arm("E.Q | E.P { x } => print(1)"), Code::PatternForm, 3, 19),
        (in_arm("Some(R { w }) => print(w)"), Code::PatternForm, 3, 16),
        (in_arm("Some(R { w }, 1) => print(w)"), Code::PatternForm, 3, 16),
        // The inner pattern is the first one that ends at its `}`.
        (in_arm("E.P { x: R { w } } => print(1)"), Code::PatternForm, 3, 20),
        // A real braced pattern on many lines. The inner pattern is the first one to report.
        (
            in_arm("E.P {\n            x: R { w }\n        } => print(1)"),
            Code::PatternForm,
            4,
            18,
        ),
        (
            in_arm("E.P {\n            x,\n            y\n        } => print(1)"),
            Code::PatternForm,
            3,
            13,
        ),
        (
            in_arm("E.P {\n            x: R {\n                w\n            }\n        } => print(1)"),
            Code::PatternForm,
            4,
            18,
        ),
        (
            in_arm("Some(R {\n            w\n        }) => print(1)"),
            Code::PatternForm,
            3,
            16,
        ),
        (
            "    match o {\n        Some(\n            R {\n                w\n            }\n        ) => print(1)\n    }"
                .into(),
            Code::PatternForm,
            4,
            15,
        ),
        (
            in_arm("E.P {\n            x: R { w },\n            y\n        } => print(1)"),
            Code::PatternForm,
            4,
            18,
        ),
        (
            in_arm("E.P {\n            x: R { w }\n            , y\n        } => print(1)"),
            Code::PatternForm,
            4,
            18,
        ),
        (
            in_arm("E.P {\n            x\n            , y\n        } => print(1)"),
            Code::PatternForm,
            3,
            13,
        ),
        (
            in_arm("E.P {\n            x\n        } | E.Q => print(1)"),
            Code::PatternForm,
            3,
            13,
        ),
        (
            in_arm("E.P {\n            x\n        } if x > 0 => print(x)"),
            Code::PatternForm,
            3,
            13,
        ),
        (
            in_arm("E.P {\n            x | y\n        } => print(1)"),
            Code::PatternForm,
            3,
            13,
        ),
        (
            "    let E.P {\n        x: R { w }\n    } = e else { return }".into(),
            Code::PatternForm,
            3,
            14,
        ),
        (
            "    if let E.P {\n        x: R { w }\n    } = e {\n    }".into(),
            Code::PatternForm,
            3,
            14,
        ),
        (
            "    while let E.P {\n        x,\n        y\n    } = e {\n    }".into(),
            Code::PatternForm,
            2,
            19,
        ),
        (
            "    let R {\n        w\n    }: R = r".into(),
            Code::PatternForm,
            2,
            11,
        ),
        // A `|` ends the pattern of a `let`, and `)` or `,` ends a sub-pattern of a `let`.
        ("    if let a { } | b = e { }".into(), Code::PatternForm, 2, 14),
        ("    if let E.P(a { }, b) = e { }".into(), Code::PatternForm, 2, 18),
        // An arm in an interpolation is an arm again: `=>` ends its pattern.
        (
            in_arm(r#"E.P { "a{ match n { b { } => 1 } }" } => 1"#),
            Code::PatternForm,
            3,
            31,
        ),
        // A line break and then `=>` or `|`: neither can start a statement.
        (in_arm("E.P { x }\n        => print(x)"), Code::PatternForm, 3, 13),
        (in_arm("E.P { x }\n        | E.Q => print(1)"), Code::PatternForm, 3, 13),
        (
            "    match o {\n        Some(\n            R { w }\n        ) => print(w)\n    }"
                .into(),
            Code::PatternForm,
            4,
            15,
        ),
    ];
    for (stmt, code, line, column) in rows {
        let src = format!("fn main() {{\n{stmt}\n}}");
        let d = parse_diagnostic(&src);
        let (got_line, got_column) = line_col(&src, d.span().start());
        assert_eq!(
            (d.code(), got_line, got_column),
            (code, line, column),
            "{src}"
        );
        if code == Code::Expected {
            assert_eq!(&src[d.span().range()], "{", "{src}");
            assert!(d.fixes().is_empty(), "{src}");
        }
    }
    // `let mut` is left as it is: E0011 at the `mut`.
    let src = "fn main() {\n    let mut a { }\n}";
    let d = parse_diagnostic(src);
    assert_eq!(
        (d.code(), line_col(src, d.span().start())),
        (Code::Expected, (2, 9))
    );
    assert_eq!(&src[d.span().range()], "mut");
}

/// GIVEN a name and then `{ ... }` at the end of a block, on one line with the block's `}`
/// WHEN the parser reads it
/// THEN it reports the `{` as a stray token (E0011) with no fix, because no pattern can end
/// at the `}`: the `}` of the block follows
#[test]
fn a_braced_name_at_the_end_of_a_block_should_report_the_brace() {
    let rows = [
        ("fn main() { let a { } }", 19),
        ("fn main() { if let a { } }", 22),
        ("fn main() { while let a { } }", 25),
        ("fn main() { let a { print(a) } }", 19),
        ("fn main() { if let a { print(a) } }", 22),
        ("fn main() { while let a { print(a) } }", 25),
        ("fn main() { if let a { x, y } }", 22),
        ("fn main() { let E.P { x } }", 21),
        ("fn main() { match e { E.P { x } } }", 27),
        ("fn main() { match e { a { } } }", 25),
        ("fn main() { f(if let a { }) }", 24),
        ("fn main() { let a { }, 1 }", 19),
    ];
    for (src, column) in rows {
        let d = parse_diagnostic(src);
        assert_eq!(
            (d.code(), line_col(src, d.span().start())),
            (Code::Expected, (1, column)),
            "{src}"
        );
        assert_eq!(&src[d.span().range()], "{", "{src}");
        assert!(d.fixes().is_empty(), "{src}");
    }
}

/// GIVEN a braced pattern, where a pattern can end at its `}`, that has an error inside
/// WHEN the parser reads it
/// THEN the error inside is the error, as it was before the parser decided at the `{`
/// AND a `;` between the sub-patterns is still an error at the `;`
#[test]
fn an_error_in_a_braced_pattern_should_stay_when_a_pattern_ends_at_its_brace() {
    let arm = |pattern: &str| in_main(&in_arm(pattern));
    let interpolated = Code::InterpolatedPattern;
    let rows = [
        (arm("E.P { x: 1 + 2 } => print(1)"), Code::Expected, 3, 20),
        (arm("E.P { x: y z } => print(1)"), Code::Expected, 3, 20),
        (
            in_main("    let E.P { x: 1 + 2 } = e else { return }"),
            Code::Expected,
            2,
            20,
        ),
        (arm("E.P { Foo::Bar } => print(1)"), Code::MatchIdiom, 3, 18),
        (
            arm("E.P { x: Option<i64>.Some(v) } => print(1)"),
            Code::PatternForm,
            3,
            24,
        ),
        (arm("E.P { R(w: a) } => print(1)"), Code::PatternForm, 3, 17),
        (arm("E.P { \"a{b}\" } => print(1)"), interpolated, 3, 17),
        (arm("E.P { x; y } => print(1)"), Code::Expected, 3, 16),
        (arm("E.P { x;, y } => print(1)"), Code::Expected, 3, 16),
        (
            arm("E.P { x: R { w }; } => print(1)"),
            Code::PatternForm,
            3,
            20,
        ),
    ];
    for (src, code, line, column) in rows {
        let d = first_syntax_diagnostic(&src);
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (code, (line, column)),
            "{src}"
        );
    }
}

/// GIVEN 300 braces nested in a pattern, and 300 after `if let a` that has no `=`
/// WHEN the parser reads them
/// THEN the first reports that the nesting is too deep (E0071), because a pattern can end at
/// its `}`
/// AND the second reports the first `{` as a stray token (E0011), because no pattern can end
/// there
#[test]
fn nested_braces_should_report_the_depth_only_in_a_pattern() {
    let deep = format!("{}x{} => print(1)", "a { ".repeat(300), " }".repeat(300));
    let pattern = in_main(&in_arm(&deep));
    let stmt = format!("    if let {}x{}", "a { ".repeat(300), " }".repeat(300));
    let stray = in_main(&stmt);
    // The parser recurses as deep as the limit allows, which the compiler's own stack holds.
    let (too_deep, stray) = crate::on_compiler_stack(|| {
        let d = parse_diagnostic(&stray);
        (
            parse_diagnostic(&pattern).code(),
            (d.code(), line_col(&stray, d.span().start())),
        )
    });
    assert_eq!(too_deep, Code::NestingTooDeep);
    assert_eq!(stray, (Code::Expected, (2, 14)));
}

/// GIVEN an error in a sub-pattern of one function, and a stray braced name in the next
/// WHEN the parser reads both
/// THEN the second function reports the `{` as a stray token (E0011), because it is not in a
/// sub-pattern
#[test]
fn an_error_in_a_sub_pattern_should_leave_the_next_function_outside_it() {
    let src = "fn f() {\n    match e {\n        A(*) => 1\n    }\n}\nfn main() {\n    let a { }\n}";
    let ds = parsed(src).diagnostics;
    let [_, second] = ds.as_slice() else {
        panic!("{src}: expected two diagnostics, got {ds:?}");
    };
    assert_eq!(
        (second.code(), line_col(src, second.span().start())),
        (Code::Expected, (7, 11))
    );
}

/// GIVEN a name and then `{ ... }` that holds a lexer error
/// WHEN the parser reads it
/// THEN the lexer error is the error, also when the parse error at the `{` is earlier
#[test]
fn a_lexer_error_in_braces_should_come_before_an_error_at_the_brace() {
    let rows: Vec<(String, Code, usize, usize)> = vec![
        (
            in_main(&in_arm("E.P { \"abc } => print(1)")),
            Code::LiteralNotClosed,
            3,
            15,
        ),
        (
            in_main(&in_arm("Some(E.P { \"abc }) => print(1)")),
            Code::LiteralNotClosed,
            3,
            20,
        ),
        (
            in_main(&in_arm("E.P { \"abc\n        } => print(1)")),
            Code::LiteralNotClosed,
            3,
            15,
        ),
        (
            in_main(&in_arm("E.P { 'a } => print(1)")),
            Code::LiteralNotClosed,
            3,
            15,
        ),
        (
            in_main("    let E.P { \"abc } = e"),
            Code::LiteralNotClosed,
            2,
            15,
        ),
        (
            "fn main() {\n    match e {\n        E.P { \"abc".into(),
            Code::LiteralNotClosed,
            3,
            15,
        ),
        (
            in_main(&in_arm("E.P { x) } => print(1)")),
            Code::UnexpectedClosingBracket,
            3,
            16,
        ),
        (
            in_main(&in_arm("E.P { x # } => print(1)")),
            Code::UnexpectedCharacter,
            3,
            17,
        ),
        (
            in_main(&in_arm("E.P { x: 1 + \"abc } => print(1)")),
            Code::LiteralNotClosed,
            3,
            22,
        ),
        (
            in_main("    if let a { print(\"abc) }"),
            Code::LiteralNotClosed,
            2,
            22,
        ),
    ];
    for (src, code, line, column) in rows {
        let d = first_syntax_diagnostic(&src);
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (code, (line, column)),
            "{src}"
        );
    }
}

/// GIVEN a braced pattern with a comment in a gap: after the `{`, between two sub-patterns,
/// after a label or before the `}`
/// WHEN the parser reports it (E0123)
/// THEN the diagnostic has no fix, because the fix would delete the comment
#[test]
fn a_comment_between_the_sub_patterns_of_braces_should_leave_no_fix() {
    let rows = [
        in_main(&in_arm("E.P { x, // c\n            y } => print(x)")),
        in_main(&in_arm("E.P { // c\n            x, y } => print(x)")),
        in_main(&in_arm("E.P { x, y // c\n        } => print(x)")),
        in_main(&in_arm("E.P { w: // c\n            x } => print(x)")),
        in_main(&in_arm(
            "E.P {\n            // c\n            x\n        } => print(x)",
        )),
        in_main(&in_arm(
            "E.P {\n            x\n            // c\n        } => print(x)",
        )),
        in_main(&in_arm(
            "E.P { x,\n            // c\n            y } => print(x)",
        )),
        in_main(&in_arm("E.P { // c\n        } => print(1)")),
        in_main("    let E.P { x, // c\n        y } = e else { return }"),
        in_main("    if let E.P { x, // c\n        y } = e {\n    }"),
    ];
    for src in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::PatternForm, "{src}");
        assert!(d.fixes().is_empty(), "{src}");
    }
}

/// GIVEN a braced pattern on many lines, with a pattern inside, with a comment after another
/// pattern, or with a comment inside a sub-pattern
/// WHEN each fix is applied until no diagnostic is left
/// THEN the source parses and every comment stays
#[test]
fn a_fix_of_braces_should_parse_and_keep_each_other_comment() {
    let rows = [
        (
            in_main(&in_arm(
                "E.P {\n            x,\n            y\n        } => print(x)",
            )),
            in_main(&in_arm("E.P(x, y) => print(x)")),
        ),
        (
            in_main(&in_arm(
                "E.P {\n            x: R { w }\n        } => print(1)",
            )),
            in_main(&in_arm("E.P(R(w)) => print(1)")),
        ),
        (
            in_main(&in_arm(
                "R { w: Some( // keep\n            a), h } => print(h)",
            )),
            in_main(&in_arm("R(Some( // keep\n            a), h) => print(h)")),
        ),
        (in_main("    let a { } = s"), in_main("    let a() = s")),
    ];
    for (src, want) in rows {
        let (got, _) = fixed_until_done(&src);
        assert_eq!(got, want, "{src}");
        assert!(parsed(&got).diagnostics.is_empty(), "{src}");
    }
    // The arm is split by a comment, which no fix joins: the one fix of the braces stays.
    let src = in_main(&in_arm("E.P { x } // c\n        => print(x)"));
    let (now, applied) = fixed_until_done(&src);
    assert_eq!(applied, 1, "{src}");
    assert!(now.contains("// c"), "{now}");
}

/// GIVEN a braced pattern whose sub-pattern is continued by a line that starts with `|`, with
/// a line break or a comment before the `|`
/// WHEN the parser reads it
/// THEN it joins the alternatives and reports the braces (E0123) at the `{`, with one fix
/// AND the fixed source parses, and keeps the comment
/// AND in an arm, a line break and then `|` is still the split arm (`ArmSplit`); the message
/// has one line (the fixture E0123-braces-pipe-line pins the text)
#[test]
fn a_line_break_before_a_pipe_in_braces_should_join_the_alternatives() {
    let rows = [
        in_main(&in_arm(
            "E.P {\n            x\n            | y\n        } => 1",
        )),
        in_main("    let E.P {\n        x\n        | y\n    } = e"),
        in_main(&in_arm("E.P { x\n            | y, z } => 1")),
        in_main(&in_arm("E.P { x // c\n            | y } => 1")),
        in_main(&in_arm("E.P { x\n            | y\n            | z } => 1")),
        in_main(&in_arm("E.P { x,\n            y\n            | z } => 1")),
        // Kept: a `|` at the end of the line already joined them.
        in_main(&in_arm("E.P { x |\n            y } => 1")),
    ];
    for src in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::PatternForm, "{src}");
        assert!(src[d.span().range()].starts_with('{'), "{src}");
        assert!(src[..d.span().start()].ends_with("E.P "), "{src}");
        assert_eq!(d.fixes().len(), 1, "{src}");
        let fixed = apply_fix(&src, &d);
        assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed}");
        if src.contains("// c") {
            assert!(fixed.contains("// c"), "{fixed}");
        }
    }
    // The fix writes the sub-pattern as written.
    let src = in_main(&in_arm(
        "E.P {\n            x\n            | y\n        } => 1",
    ));
    let fixed = apply_fix(&src, &parse_diagnostic(&src));
    assert!(fixed.contains("E.P(x\n            | y) => 1"), "{fixed}");
    // An arm that is not a sub-pattern keeps its split.
    let src = in_main(&in_arm("1\n        | 2 => 1"));
    assert_eq!(parse_diagnostic(&src).code(), Code::ArmSplit, "{src}");
    // After a sub-pattern, the arm is the site again, so the split arm stays.
    let src = in_main(&in_arm("E.P(x, y)\n        | E.Q => 1"));
    assert_eq!(parse_diagnostic(&src).code(), Code::ArmSplit, "{src}");
}

/// `arm` as an arm of a `match`, before the arm `None`.
fn before_none(arm: &str) -> String {
    format!("fn main() {{\n    match o {{\n        {arm}\n        None => print(0)\n    }}\n}}")
}

/// GIVEN a `case` arm with a comment or a line break after `case` or `let`
/// WHEN the parser reports the `case` (E0122)
/// THEN the fix removes `case`, the `let` and the `.` that follow, and keeps each comment
#[test]
fn a_fix_of_case_should_look_past_a_line_break() {
    let rows: [(&str, &[&str]); 6] = [
        (
            "case // c\n        let .Some(x) => print(x)",
            &["case ", "let ", "."],
        ),
        (
            "case\n        let .Some(x) => print(x)",
            &["case\n        ", "let ", "."],
        ),
        (
            "case // c\n\n        let .Some(x) => print(x)",
            &["case ", "let ", "."],
        ),
        (
            "case // a\n        // b\n        let .Some(x) => print(x)",
            &["case ", "let ", "."],
        ),
        (
            "case // c\n        let Some(x) => print(x)",
            &["case ", "let "],
        ),
        (
            "case // c\n        let // d\n        .Some(x) => print(x)",
            &["case ", "let ", "."],
        ),
    ];
    for (arm, want) in rows {
        let src = before_none(arm);
        assert_eq!(removed_text(&src), want, "{src}");
        let d = parse_diagnostic(&src);
        let fixed = apply_fix(&src, &d);
        assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed}");
        for comment in arm.lines().filter_map(|l| l.find("//").map(|at| &l[at..])) {
            assert!(fixed.contains(comment), "{fixed}");
        }
    }
}

/// GIVEN a `case` and then a line break and `=>` as an arm
/// WHEN the parser reads it
/// THEN `case` is a binding, as `case => x` is, and the arm is split (ArmSplit): the fix joins
/// the lines, unless a comment lies between
#[test]
fn case_on_its_own_line_before_an_arrow_should_be_a_binding() {
    let rows = [
        ("case\n        => print(1)", (4, 9), 1),
        ("case // c\n        => print(1)", (4, 9), 0),
    ];
    for (arm, position, fixes) in rows {
        let src = before_none(arm);
        let d = parse_diagnostic(&src);
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (Code::ArmSplit, position),
            "{src}"
        );
        assert_eq!(d.fixes().len(), fixes, "{src}");
    }
}

/// GIVEN `case` and then a `;` on its line, or another idiom and then a line break
/// WHEN the parser reads the arm
/// THEN it keeps its error, because the rule for `case` does not reach it
#[test]
fn an_arm_that_is_no_case_line_break_should_keep_its_error() {
    let rows = [
        ("case ; => print(1)", Code::MatchIdiom, (3, 9)),
        ("else\n        => print(1)", Code::MatchIdiom, (3, 9)),
        ("default // c\n        : print(1)", Code::Expected, (3, 21)),
    ];
    for (arm, code, position) in rows {
        let src = before_none(arm);
        let d = parse_diagnostic(&src);
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (code, position),
            "{src}"
        );
    }
}

/// GIVEN a `case` and then a token that starts no pattern, with or without a line break
/// AND a `case` and then a `let` first
/// WHEN the parser reads the arm
/// THEN `case` is a binding only before `=>`, `|`, `if` or `->`
/// AND else it is E0122, which has a fix only when a pattern follows it
/// AND a fix that is there gives a source that parses
#[test]
#[expect(
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "one row per form, so the table reads in one place"
)]
fn case_with_no_pattern_after_it_should_not_lose_the_arm() {
    // (arm, the one diagnostic with its position or none, fixes, the code of the fixed source)
    let rows: [(&str, Option<(Code, (usize, usize))>, usize, Option<Code>); 24] = [
        (
            "case\n        | x => print(1)",
            Some((Code::ArmSplit, (4, 9))),
            1,
            None,
        ),
        (
            "case\n        if true => print(1)",
            Some((Code::ArmSplit, (4, 9))),
            1,
            None,
        ),
        ("case | x => print(1)", None, 0, None),
        ("case if true => print(1)", None, 0, None),
        (
            "case -> print(1)",
            Some((Code::MatchIdiom, (3, 14))),
            1,
            None,
        ),
        (
            "case let => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case\n        let => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case let\n        | x => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        // A token that can follow no pattern in an arm: `case` is no binding, and removing it
        // leaves no pattern.
        (
            "case (x, y) => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case(x) => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case [x] => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case 1.5 => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        (
            "case { x } => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        ("case: print(1)", Some((Code::MatchIdiom, (3, 9))), 0, None),
        (
            "case\n        (x) => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            0,
            None,
        ),
        // Kept: a pattern follows.
        (
            "case 1 => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            None,
        ),
        (
            "case .P(x, y) => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            None,
        ),
        (
            "case let .P(x, y) => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            None,
        ),
        (
            "case // c\n        1 => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            None,
        ),
        (
            "case ..2 => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            Some(Code::Expected),
        ),
        // Kept: a `;` ends the arm, so the fix stays. The `;` that is left is its own warning.
        (
            "case; 1 => print(1)",
            Some((Code::MatchIdiom, (3, 9))),
            1,
            Some(Code::RedundantSemicolon),
        ),
        // Kept: a binding.
        ("case => print(1)", None, 0, None),
        (
            "case\n        => print(1)",
            Some((Code::ArmSplit, (4, 9))),
            1,
            None,
        ),
        ("case if case > 0 => print(case)", None, 0, None),
    ];
    for (arm, want, fixes, fixed_code) in rows {
        let src = before_none(arm);
        let found = parsed(&src).diagnostics;
        let Some((code, position)) = want else {
            assert!(found.is_empty(), "{src}: {found:?}");
            continue;
        };
        let [d] = found.as_slice() else {
            panic!("{src}: expected one diagnostic, got {found:?}");
        };
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (code, position),
            "{src}"
        );
        assert_eq!(d.fixes().len(), fixes, "{src}");
        if fixes > 0 {
            let fixed = apply_fix(&src, d);
            let after: Vec<_> = parsed(&fixed)
                .diagnostics
                .iter()
                .map(Diagnostic::code)
                .collect();
            assert_eq!(after, fixed_code.into_iter().collect::<Vec<_>>(), "{fixed}");
        }
    }
}

/// The text that each edit of each fix of the one error of `src` removes, with the check that
/// no edit replaces it with text.
fn removed_text(src: &str) -> Vec<String> {
    let d = parse_diagnostic(src);
    let mut removed = Vec::new();
    for fix in d.fixes() {
        for edit in fix.edits() {
            assert_eq!(edit.replacement(), "", "{src}");
            removed.push(src[edit.span().range()].to_string());
        }
    }
    removed
}

/// GIVEN each fix that deletes a keyword, label or `mut` to the next token, with a comment in
/// the gap
/// WHEN the parser makes the edits of the fix
/// THEN each edit ends where the comment starts, so the fix keeps the comment
#[test]
fn a_removal_should_keep_a_comment_in_its_gap() {
    let rows: [(&str, &[&str]); 6] = [
        ("fn main() {\n    let mut // c\n    _ = 1\n}", &["mut "]),
        (
            "fn main() {\n    match e {\n        E.P(x: // c\n            a, y: b) => print(a)\n    }\n}",
            &["x: ", "y: "],
        ),
        (
            // The comment touches the `:`.
            "fn main() {\n    match e {\n        E.P(x:// c\n            a, y: b) => print(a)\n    }\n}",
            &["x:", "y: "],
        ),
        ("fn main() {\n    _: // c\n    loop {\n    }\n}", &["_: "]),
        (
            "fn main() {\n    match o {\n        case // c\n        Some(x) => print(x)\n    }\n}",
            &["case "],
        ),
        (
            "fn main() {\n    match o {\n        case let // c\n        .Some(x) => print(x)\n    }\n}",
            &["case ", "let ", "."],
        ),
    ];
    for (src, want) in rows {
        assert_eq!(removed_text(src), want, "{src}");
    }
}

/// GIVEN a pattern with type arguments or labels
/// AND a comment in the text that its fix removes: in the `<...>`, or before a label's `:`
/// WHEN the parser reports it (E0123)
/// THEN the diagnostic has no fix, because the fix would delete the comment
/// AND a comment that the fix does not remove, after the `:` or the type arguments, keeps
/// the fix
/// AND the fixed source keeps that comment
#[test]
fn a_pattern_fix_should_not_delete_a_comment() {
    let rows = [
        (
            in_main(&in_arm("E<i64, // c\n            i64>.P(x, y) => print(x)")),
            (3, 10),
        ),
        (
            in_main("    if let E<i64, // c\n        i64>.P(x, y) = e { }"),
            (2, 13),
        ),
        (
            in_main(&in_arm("E.P(x // c\n            : a, y: b) => print(a)")),
            (3, 13),
        ),
        (
            in_main(&in_arm(
                "E.P(x\n            // c\n            : a, y: b) => print(a)",
            )),
            (3, 13),
        ),
    ];
    for (src, position) in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(
            (d.code(), line_col(&src, d.span().start())),
            (Code::PatternForm, position),
            "{src}"
        );
        assert!(d.fixes().is_empty(), "{src}");
    }
    let kept = [
        in_main(&in_arm("E.P(x: // c\n            a, y: b) => print(a)")),
        in_main(&in_arm(
            "E<i64, i64> // c\n            .P(x, y) => print(x)",
        )),
    ];
    for src in kept {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::PatternForm, "{src}");
        assert_eq!(d.fixes().len(), 1, "{src}");
        assert!(apply_fix(&src, &d).contains("// c"), "{src}");
    }
}

/// GIVEN each fix above with no comment in the gap, a comment on the prior line, or a comment
/// after the next token
/// WHEN the parser makes the edits of the fix
/// THEN each edit reaches the next token, as it did before: a comment outside the gap changes
/// nothing
#[test]
fn a_removal_with_no_comment_in_its_gap_should_reach_the_next_token() {
    let rows: [(&str, &[&str]); 5] = [
        (
            "fn main() {\n    // before\n    let mut\n    _ = 1 // later\n}",
            &["mut\n    "],
        ),
        (
            "fn main() {\n    match e {\n        // before\n        E.P(x:\n            a, y: b) => print(a) // later\n    }\n}",
            &["x:\n            ", "y: "],
        ),
        (
            "fn main() {\n    // before\n    _:\n    loop { // later\n    }\n}",
            &["_:\n    "],
        ),
        (
            "fn main() {\n    match o {\n        // before\n        case\n        Some(x) => print(x) // later\n    }\n}",
            &["case\n        "],
        ),
        (
            "fn main() {\n    match o {\n        // before\n        case let\n        .Some(x) => print(x) // later\n    }\n}",
            &["case ", "let\n        ", "."],
        ),
    ];
    for (src, want) in rows {
        assert_eq!(removed_text(src), want, "{src}");
    }
}

/// GIVEN a `let` pattern with a `:` and no type after it
/// WHEN the parser reads it
/// THEN the error is the plain one of the missing type, not the one of a typed `let`
#[test]
fn let_pattern_with_a_colon_and_no_type_should_report_the_missing_type() {
    let src = "fn main() {\n    let Some(w): = o else { return }\n}";
    assert_eq!(parse_err(src), (Code::Expected, 2, 18));
    assert_eq!(parse_diagnostic(src).fixes(), []);
}

#[test]
fn let_patterns_should_parse() {
    let rows = [
        (
            "if let Running(c) = s { c } else { 0 }",
            "(if-let (Running c) s (block c) (block 0))",
        ),
        (
            "while let Cons(h, t) = l { f(h) }",
            "(while-let (Cons h t) l (block (call f h)))",
        ),
        ("if let _ = o {}", "(if-let _ o (block))"),
        ("if let x = o {}", "(if-let x o (block))"),
        (
            "if let Expr.Num(n) = e {} else if let Expr.Idle = e {}",
            "(if-let (Expr.Num n) e (block) (block (if-let Expr.Idle e (block))))",
        ),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

#[test]
fn match_arms_should_parse_each_form_to_its_tree() {
    let rows = [
        (
            "match e {\n    Num(n) => n\n    Add(a, b) => a\n    Expr.Num(_) => 0\n    State.Idle => 1\n    _ => 2\n}",
            "(match e (arm (Num n) n) (arm (Add a b) a) (arm (Expr.Num _) 0) \
             (arm State.Idle 1) (arm _ 2))",
        ),
        (
            "let x = match e {\n    A => 1\n    _ => 2\n}",
            "(let x (match e (arm A 1) (arm _ 2)))",
        ),
        (
            "match s {\n    Running(c) => c.count += 1\n    Idle => x = 2\n    _ => {}\n}",
            "(match s (arm (Running c) (block (+= (. c count) 1))) \
             (arm Idle (block (= x 2))) (arm _ (block)))",
        ),
        (
            "match o {\n    A => return 0\n    B => return\n    C => break\n    _ => continue\n}",
            "(match o (arm A (block (return 0))) (arm B (block (return))) \
             (arm C (block (break))) (arm _ (block (continue))))",
        ),
        (
            "match e {\n    A => {\n        f(1)\n        2\n    }\n    _ => 3\n}",
            "(match e (arm A (block (call f 1) 2)) (arm _ 3))",
        ),
        (
            "match e {\n    Add(Num(n), x) => n\n    _ => 0\n}",
            "(match e (arm (Add (Num n) x) n) (arm _ 0))",
        ),
        (
            "match e {\n    Idle() => 1\n    Expr.Idle() => 2\n    Add(a, b,) => 3\n    None => 4\n}",
            "(match e (arm (Idle ()) 1) (arm (Expr.Idle ()) 2) (arm (Add a b) 3) \
             (arm None 4))",
        ),
        (
            "match o {\n    Option.None => 1\n    Option.Some(n) => n\n}",
            "(match o (arm Option.None 1) (arm (Option.Some n) n))",
        ),
        (
            "match a {\n    A => match b {\n        B => 1\n        _ => 2\n    }\n    _ => 3\n}",
            "(match a (arm A (match b (arm B 1) (arm _ 2))) (arm _ 3))",
        ),
        (
            "match f(x).y {\n    _ => 0\n}",
            "(match (. (call f x) y) (arm _ 0))",
        ),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

/// A line that continues with `.` joins the body above it, as everywhere else (ADR 0001).
#[test]
fn match_newlines_should_parse() {
    assert_eq!(
        expr("match e {\n    A => c\n        .count\n    _ => 0\n}"),
        "(match e (arm A (. c count)) (arm _ 0))"
    );
}

#[test]
fn a_match_with_bad_syntax_should_report_the_token_found() {
    let rows = [
        // A `let` is no arm body.
        ("match e {\n    A => let x = 1\n}", 2, 10),
        // The arrow, the pattern and the variant name are each required.
        ("match e {\n    A 1\n}", 2, 7),
        ("match e {\n    => 1\n}", 2, 5),
        ("match e {\n    E. => 1\n}", 2, 8),
        // One arm per line.
        ("match e {\n    A => 1 B => 2\n}", 2, 12),
        // The braces, the parentheses of a pattern and the value of a `return` close.
        ("match e => 1", 1, 13),
        ("match e {\n    A(a b) => 1\n}", 2, 9),
        ("match e {\n    A => return *\n}", 2, 17),
        ("match e {\n    A { w => 1 }\n}", 2, 7),
        // `::` takes a name, with nothing between its colons.
        ("let c = C::1", 1, 14),
        ("let c = C: :D", 1, 14),
    ];
    for (src, line, col) in rows {
        assert_eq!(
            parse_err(&format!("fn main() {{\n    {src}\n}}")),
            (Code::Expected, line + 1, col),
            "{src}"
        );
    }
}

/// Another language's way of writing a `match`, an enum or a pattern, and a comma after an
/// arm: each at its token, with its fix.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row per idiom, so the table reads in one place"
)]
fn match_errors_should_be_reported() {
    let main = |body: &str| format!("fn main() {{\n{body}\n}}");
    let arm = |arm: &str| main(&format!("    match e {{\n        {arm}\n    }}"));
    // Each row: the source, its code, the position and text of the label, whether the fix
    // is safe, and the source the fix gives.
    let rows = [
        (
            main("    let x = switch e {\n        A => 1\n    }"),
            Code::MatchIdiom,
            (2, 13, "switch"),
            false,
            main("    let x = match e {\n        A => 1\n    }"),
        ),
        (
            main("    switch (e) {\n        A => 1\n    }"),
            Code::MatchIdiom,
            (2, 5, "switch"),
            false,
            main("    match (e) {\n        A => 1\n    }"),
        ),
        (
            main("    return switch e {\n        A => 1\n    }"),
            Code::MatchIdiom,
            (2, 12, "switch"),
            false,
            main("    return match e {\n        A => 1\n    }"),
        ),
        (
            main("    x = switch(e) {\n        A => 1\n    }"),
            Code::MatchIdiom,
            (2, 9, "switch"),
            false,
            main("    x = match(e) {\n        A => 1\n    }"),
        ),
        (
            arm("case A => 1"),
            Code::MatchIdiom,
            (3, 9, "case"),
            false,
            arm("A => 1"),
        ),
        (
            arm("case let .a(x) => 1"),
            Code::MatchIdiom,
            (3, 9, "case"),
            false,
            arm("a(x) => 1"),
        ),
        (
            arm("default: 1"),
            Code::MatchIdiom,
            (3, 9, "default:"),
            true,
            arm("_ => 1"),
        ),
        (
            arm("default:\n            1"),
            Code::MatchIdiom,
            (3, 9, "default:"),
            true,
            arm("_ =>\n            1"),
        ),
        (
            arm("else => 1"),
            Code::MatchIdiom,
            (3, 9, "else"),
            true,
            arm("_ => 1"),
        ),
        (
            arm("A -> 1"),
            Code::MatchIdiom,
            (3, 11, "->"),
            true,
            arm("A => 1"),
        ),
        (
            main("    let x = Color::Red"),
            Code::MatchIdiom,
            (2, 18, "::"),
            true,
            main("    let x = Color.Red"),
        ),
        (
            arm("Color::Red => 1"),
            Code::MatchIdiom,
            (3, 14, "::"),
            true,
            arm("Color.Red => 1"),
        ),
        (
            arm("Rect(w: x, h: y) => 1"),
            Code::PatternForm,
            (3, 14, "w"),
            false,
            arm("Rect(x, y) => 1"),
        ),
        (
            arm("Rect(w:x, h:y) => 1"),
            Code::PatternForm,
            (3, 14, "w"),
            false,
            arm("Rect(x, y) => 1"),
        ),
        (
            arm("Rect(Shape::Wide) => 1"),
            Code::MatchIdiom,
            (3, 19, "::"),
            true,
            arm("Rect(Shape.Wide) => 1"),
        ),
        (
            arm("case .a(x) => 1"),
            Code::MatchIdiom,
            (3, 9, "case"),
            false,
            arm("a(x) => 1"),
        ),
        (
            arm("Rect { w, h } => 1"),
            Code::PatternForm,
            (3, 14, "{ w, h }"),
            false,
            arm("Rect(w, h) => 1"),
        ),
        (
            main("    match e {\n        A => 1,\n        B => 2\n    }"),
            Code::FieldComma,
            (3, 15, ","),
            true,
            main("    match e {\n        A => 1\n        B => 2\n    }"),
        ),
        (
            main("    match e {\n        A => 1, B => 2\n    }"),
            Code::FieldComma,
            (3, 15, ","),
            true,
            main("    match e {\n        A => 1; B => 2\n    }"),
        ),
    ];
    for (src, code, (line, col, text), safe, expected) in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), code, "{src}");
        let span = d.span();
        assert_eq!(
            (line_col(&src, span.start()), &src[span.range()]),
            ((line, col), text),
            "{src}"
        );
        let (fix_safe, _) = fix_edits(&d).expect("each row's error has a fix");
        assert_eq!(fix_safe, safe, "{src}");
        assert_eq!(apply_fix(&src, &d), expected, "{src}");
    }
    // A name `switch`, `case` or `default` is still a name where no idiom fits. In a header,
    // whose `{` belongs to the `if`, `switch` is an ordinary name or call.
    for src in [
        "fn main() {\n    let x = switch\n    let y = switch(1) + 1\n}",
        "fn main() {\n    if switch - 1 > 0 {\n    }\n}",
        "fn main() {\n    if switch[0] == 1 {\n    }\n}",
        "fn main() {\n    if switch(1) {\n    }\n}",
        "fn main() {\n    while switch(1) {\n    }\n}",
        "fn main() {\n    match e {\n        case => 1\n        default => 2\n    }\n}",
    ] {
        parse_ok(src);
    }
    // A statement that fails some other way gets that error: another name or call before
    // the `{`, or no `{` after the expression.
    for src in [
        "fn main() {\n    let x = swap e {\n    }\n}",
        "fn main() {\n    swap(e) {\n    }\n}",
        "fn main() {\n    let x = switch e 1\n}",
        "fn main() {\n    switch(e) 1\n}",
    ] {
        assert_eq!(parse_diagnostic(src).code(), Code::Expected, "{src}");
    }
}

/// Literals, ranges, alternatives and guards in an arm, and a line that continues.
#[test]
fn pattern_forms_should_parse() {
    let rows = [
        ("0 => 1", "(arm 0 1)"),
        ("-1 => 1", "(arm -1 1)"),
        // The first arm: a later line that starts with `- ` is E0002, as in an expression.
        ("- 1 => 1", "(arm -1 1)"),
        ("-0 => 1", "(arm -0 1)"),
        ("-9223372036854775808 => 1", "(arm -9223372036854775808 1)"),
        ("'a' => 1", "(arm 'a' 1)"),
        ("\"yes\" => 1", "(arm \"yes\" 1)"),
        ("true => 1", "(arm true 1)"),
        ("1..=4 => 1", "(arm (..= 1 4) 1)"),
        ("0..10 => 1", "(arm (.. 0 10) 1)"),
        ("'A'..='Z' => 1", "(arm (..= 'A' 'Z') 1)"),
        ("-9..=-1 => 1", "(arm (..= -9 -1) 1)"),
        ("0..n => 1", "(arm (.. 0 n) 1)"),
        ("LIMIT..=10 => 1", "(arm (..= LIMIT 10) 1)"),
        ("lo..10 => 1", "(arm (.. lo 10) 1)"),
        ("LO..=HI => 1", "(arm (..= LO HI) 1)"),
        ("lo..hi | 0 => 1", "(arm (| (.. lo hi) 0) 1)"),
        ("A | B => 1", "(arm (| A B) 1)"),
        ("0 | 1 | 2 => 1", "(arm (| 0 1 2) 1)"),
        (
            "'a'..='z' | 'A'..='Z' => 1",
            "(arm (| (..= 'a' 'z') (..= 'A' 'Z')) 1)",
        ),
        (
            "Add(Num(0) | Num(1), x) => 1",
            "(arm (Add (| (Num 0) (Num 1)) x) 1)",
        ),
        ("A | B if c => 1", "(arm (| A B) (if c) 1)"),
        ("n if n > 0 => 1", "(arm n (if (> n 0)) 1)"),
        // A line that ends in `|` continues, so these are one arm.
        ("A |\n        B => 1", "(arm (| A B) 1)"),
        (
            "Num(n) =>\n        if c { 1 } else { 2 }",
            "(arm (Num n) (if c (block 1) (block 2)))",
        ),
    ];
    for (arm, want) in rows {
        let src = format!("match e {{\n    {arm}\n}}");
        assert_eq!(expr(&src), format!("(match e {want})"), "{arm}");
    }
}

/// The pattern of each arm of `arms`, the arms of a `match` in `main`.
fn arm_patterns(arms: &str) -> (String, Vec<Pattern>) {
    let src = format!("fn main() {{\n    match e {{\n{arms}\n    }}\n}}");
    let f = first_fn(&src);
    let StmtKind::Expr(Expr {
        kind: ExprKind::Match { arms, .. },
        ..
    }) = &f.body.stmts[0].kind
    else {
        panic!("expected a match");
    };
    let patterns = arms.iter().map(|arm| arm.pattern.clone()).collect();
    (src, patterns)
}

/// Each pattern's span covers its own text: `-` and the digits, the whole range, the whole
/// alternation.
#[test]
fn pattern_spans_should_cover_their_tokens() {
    let (src, patterns) = arm_patterns("        - 1 | 3..=4 | 'a'..n => 1");
    let PatternKind::Or(alternatives) = &patterns[0].kind else {
        panic!("expected alternatives");
    };
    let text = |p: &Pattern| &src[p.span.range()];
    assert_eq!(text(&patterns[0]), "- 1 | 3..=4 | 'a'..n");
    let written: Vec<&str> = alternatives.iter().map(text).collect();
    assert_eq!(written, ["- 1", "3..=4", "'a'..n"]);
}

/// A negative literal holds its signed value, the `-`'s span and the digits' span; the
/// printer shows only the magnitude and the sign, so it cannot tell them apart.
#[test]
fn literal_values_should_record_sign_and_digits() {
    let (src, patterns) = arm_patterns(
        "        5 => 1\n        -5 => 1\n        -0 => 1\n        -9223372036854775808 => 1",
    );
    let ints: Vec<_> = patterns
        .iter()
        .map(|p| {
            let PatternKind::Literal(Literal::Int {
                magnitude,
                text,
                negative,
            }) = &p.kind
            else {
                panic!("expected an integer literal");
            };
            (
                crate::ast::signed_int(*magnitude, *negative),
                &src[text.range()],
                negative.map(|minus| &src[minus.range()]),
            )
        })
        .collect();
    assert_eq!(
        ints,
        [
            (Some(5), "5", None),
            (Some(-5), "5", Some("-")),
            (Some(0), "0", Some("-")),
            (Some(i128::from(i64::MIN)), "9223372036854775808", Some("-")),
        ]
    );
}

#[test]
fn for_inclusive_range_should_parse() {
    let rows = [
        ("for i in 1..=3 {}", "(for i (..= 1 3) (block))"),
        ("for i in 0..=n + 1 {}", "(for i (..= 0 (+ n 1)) (block))"),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

/// The code and position of each error in a pattern, a range or a `|`, and its fix.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row per error, so the table reads in one place"
)]
fn pattern_errors_should_report_the_code_position_and_fix() {
    let main = |body: &str| format!("fn main() {{\n    {body}\n}}");
    let arm = |arm: &str| main(&format!("match e {{\n        {arm}\n    }}"));
    // Each row: the source, the code and position of the error, and its fix: whether it is
    // safe, and the source it gives.
    let rows = [
        (
            main("for i in 0..<n {}"),
            Code::ForeignRange,
            (2, 15),
            Some((true, main("for i in 0..n {}"))),
        ),
        (
            arm("0..<9 => 1"),
            Code::ForeignRange,
            (3, 10),
            Some((true, arm("0..9 => 1"))),
        ),
        (arm("1...5 => 1"), Code::ForeignRange, (3, 10), None),
        (main("let r = 1...5"), Code::ForeignRange, (2, 14), None),
        // The fix would leave a range outside `for`.
        (main("let r = 0..<3"), Code::ForeignRange, (2, 14), None),
        // A gap after `..` makes the `<` or `.` the end's own first token.
        (main("for i in 0.. <n {}"), Code::Expected, (2, 18), None),
        (main("for i in 0.. .n {}"), Code::Expected, (2, 18), None),
        // A start that is no literal or bare name, and an end that starts a path or a call:
        // at its first token.
        (arm("f(1)..2 => 1"), Code::Expected, (3, 9), None),
        (arm("_..2 => 1"), Code::Expected, (3, 9), None),
        (arm("A.B..2 => 1"), Code::Expected, (3, 9), None),
        (arm("0..f(1) => 1"), Code::Expected, (3, 12), None),
        (arm("0..A.B => 1"), Code::Expected, (3, 12), None),
        // A range of another language is reported whatever its end is.
        (main("let r = 1...*"), Code::ForeignRange, (2, 14), None),
        (main("for i in 0..<* {}"), Code::ForeignRange, (2, 15), None),
        (arm("1...* => 1"), Code::ForeignRange, (3, 10), None),
        (arm("1..<* => 1"), Code::ForeignRange, (3, 10), None),
        // A later arm that starts with `- ` is E0002, as a line of an expression does.
        (
            main("match e {\n        0 => 1\n        - 1 => 2\n    }"),
            Code::LeadingBinaryMinus,
            (4, 9),
            None,
        ),
        (arm("0..* => 1"), Code::Expected, (3, 12), None),
        (arm("-x => 1"), Code::Expected, (3, 10), None),
        // The error of a bound, an alternative, a guard or an end that fails to parse.
        (arm("A | * => 1"), Code::Expected, (3, 13), None),
        (arm("A if * => 1"), Code::Expected, (3, 14), None),
        (main("let r = 1..."), Code::ForeignRange, (2, 14), None),
        (arm("1.5 => 1"), Code::Expected, (3, 9), None),
        // A `|` that starts an operand reports E0011 (`Expected`) with no fix.
        (main("let y = |true"), Code::Expected, (2, 13), None),
        // A line starting with `|`, `=>` or a guard `if` continues the arm above. The fix joins it
        // across blank lines unless a comment would swallow it.
        (
            arm("A\n        | B => 1"),
            Code::ArmSplit,
            (4, 9),
            Some((true, arm("A | B => 1"))),
        ),
        (
            arm("A\n        => 1"),
            Code::ArmSplit,
            (4, 9),
            Some((true, arm("A => 1"))),
        ),
        (
            arm("A\n        if c => 1"),
            Code::ArmSplit,
            (4, 9),
            Some((true, arm("A if c => 1"))),
        ),
        (
            arm("A if c\n        => 1"),
            Code::ArmSplit,
            (4, 9),
            Some((true, arm("A if c => 1"))),
        ),
        (
            arm("A\n\n        => 1"),
            Code::ArmSplit,
            (5, 9),
            Some((true, arm("A => 1"))),
        ),
        (arm("A // note\n        => 1"), Code::ArmSplit, (4, 9), None),
        // An arm above that is complete has nothing to continue: the line reads as an arm.
        (
            main("match e {\n        A => 1\n        | B => 2\n    }"),
            Code::Expected,
            (4, 9),
            None,
        ),
        (
            main("match e {\n        A => 1\n        => 2\n    }"),
            Code::Expected,
            (4, 9),
            None,
        ),
        (
            main("match e {\n        1 => 1\n        if n > 0 => 1\n    }"),
            Code::Expected,
            (4, 9),
            None,
        ),
        (
            arm("\"{x}\" => 1"),
            Code::InterpolatedPattern,
            (3, 10),
            None,
        ),
        (
            arm("\"a{x:4}b\" => 1"),
            Code::InterpolatedPattern,
            (3, 11),
            None,
        ),
        // An interpolation that does not parse reports that first.
        (arm("\"{*}\" => 1"), Code::Expected, (3, 11), None),
        (arm("\"{x y}\" => 1"), Code::Expected, (3, 13), None),
        // A line that does not continue the arm leaves its `=>` missing.
        (arm("A\n        B => 1"), Code::Expected, (3, 10), None),
        // A pattern takes no type arguments; the fix removes them, whatever the pattern is.
        (
            arm("Option<i64>.Some(v) => 1"),
            Code::PatternForm,
            (3, 15),
            Some((true, arm("Option.Some(v) => 1"))),
        ),
        (
            arm("Wrap<i64>(v) => 1"),
            Code::PatternForm,
            (3, 13),
            Some((true, arm("Wrap(v) => 1"))),
        ),
        (
            arm("Option<Map<i64, string>>.Some(v) => 1"),
            Code::PatternForm,
            (3, 15),
            Some((true, arm("Option.Some(v) => 1"))),
        ),
        // A `<` that no type-argument list explains keeps the `=>` error.
        (arm("A<B => 1"), Code::Expected, (3, 10), None),
    ];
    for (src, code, position, fix) in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), code, "{src}");
        assert_eq!(line_col(&src, d.span().start()), position, "{src}");
        let found = fix_edits(&d).map(|(safe, _)| (safe, apply_fix(&src, &d)));
        assert_eq!(found, fix, "{src}");
    }
}

/// `_` is no value, and `let _ =` is no arm body, so the error has no fix.
#[test]
fn underscore_arm_body_should_have_no_fix() {
    let src = "fn main() {\n    match e {\n        A => _ = f()\n    }\n}";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::UnderscoreValue);
    assert_eq!(line_col(src, d.span().start()), (3, 14));
    assert_eq!(fix_edits(&d), None);
}

#[test]
fn let_pattern_should_require_a_pattern() {
    let rows = [
        ("if let 1.5 = x {}", 20),
        ("while let 1.5 = x {}", 23),
        ("if let n x {}", 22),
        ("if let = n {}", 20),
        ("if let x = * {}", 24),
    ];
    for (src, col) in rows {
        assert_eq!(expr_err(src), (Code::Expected, 1, col), "{src}");
    }
}

/// GIVEN a range pattern with one bound, a literal or a name, at each site that has patterns
/// WHEN the parser reads it
/// THEN it reports one error (E0011) over the operator and the bound, with no fix
/// AND a range whose end is no bound keeps its error, and a foreign operator is E0132
/// AND the fixtures E0011-range-pattern-no-start, -no-end and -forms pin the text
#[test]
fn a_range_pattern_with_one_bound_should_get_one_error_over_the_range_with_no_fix() {
    let arm = |arm: &str| {
        format!(
            "fn f(e: E, n: i64, c: char, lo: i64) {{\n    match n {{\n        {arm}\n        _ => print(2)\n    }}\n}}"
        )
    };
    let body = |stmts: &str| format!("fn f(x: i64) {{\n{stmts}\n}}");
    // (source, code, the text under the span)
    let rows: Vec<(String, Code, &str)> = vec![
        (arm("..2 => print(1)"), Code::Expected, "..2"),
        (arm("..=2 => print(1)"), Code::Expected, "..=2"),
        (arm("5.. => print(1)"), Code::Expected, "5.."),
        (arm("5..= => print(1)"), Code::Expected, "5..="),
        (arm(".. => print(1)"), Code::Expected, ".."),
        (arm("1 | ..2 => print(1)"), Code::Expected, "..2"),
        (arm("5.. | 7 => print(1)"), Code::Expected, "5.."),
        (arm("5.. if true => print(1)"), Code::Expected, "5.."),
        (arm("5..\n        => print(1)"), Code::Expected, "5.."),
        (arm("E.P(..2, y) => print(1)"), Code::Expected, "..2"),
        (arm("E.P(5.., y) => print(1)"), Code::Expected, "5.."),
        (arm("E.P(x, 5..) => print(1)"), Code::Expected, "5.."),
        (arm("'a'.. => print(1)"), Code::Expected, "'a'.."),
        (arm("..'z' => print(1)"), Code::Expected, "..'z'"),
        (arm("lo.. => print(1)"), Code::Expected, "lo.."),
        (arm("..lo => print(1)"), Code::Expected, "..lo"),
        (arm("-5.. => print(1)"), Code::Expected, "-5.."),
        (arm("..-5 => print(1)"), Code::Expected, "..-5"),
        (
            body("    let 5.. = x else { return }"),
            Code::Expected,
            "5..",
        ),
        (body("    if let ..2 = x { }"), Code::Expected, "..2"),
        (body("    while let 5.. = x { }"), Code::Expected, "5.."),
        // A bound that is no literal or name: the range has the one bound that is there.
        (arm("..foo(1) => print(1)"), Code::Expected, ".."),
        (arm("..- => print(1)"), Code::Expected, ".."),
        (arm(".. <5 => print(1)"), Code::Expected, ".."),
        // Unchanged: the end is a call, so the literal error names it.
        (arm("5..foo(1) => print(1)"), Code::Expected, "foo"),
        // A foreign operator with no start is E0132, as after a start.
        (arm("..<5 => print(1)"), Code::ForeignRange, "..<"),
        (arm("...5 => print(1)"), Code::ForeignRange, "..."),
        // Unchanged.
        (arm("5..< => print(1)"), Code::ForeignRange, "..<"),
        (arm("5... => print(1)"), Code::ForeignRange, "..."),
    ];
    for (src, code, under) in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), code, "{src}");
        assert_eq!(&src[d.span().range()], under, "{src}");
        assert!(d.fixes().is_empty(), "{src}");
    }
}

/// The text of an E0123 message goes on one line, but the replacement of its fix is the source
/// as written: a comment inside a sub-pattern, and its line break, stay. The wording of the
/// messages is pinned in `tests/diagnostics/E0123-multiline.sisu`.
#[test]
fn braces_pattern_fix_should_keep_its_replacement_as_written() {
    let program = "fn main() {\n    match r {\n        R { w: Some( // keep me\n            a), h } => print(h)\n        _ => print(0)\n    }\n}";
    let d = parse_diagnostic(program);
    assert_eq!(d.code(), Code::PatternForm);
    let (safe, edits) = fix_edits(&d).expect("the braces form has a fix");
    assert!(!safe);
    let [(start, end, replacement)] = edits.as_slice() else {
        panic!("expected one edit, got {edits:?}");
    };
    assert_eq!(replacement, "(Some( // keep me\n            a), h)");
    assert_eq!(
        &program[*start..*end],
        " { w: Some( // keep me\n            a), h }"
    );
}

#[test]
fn semicolon_before_an_arrow_should_not_be_an_arm_split() {
    assert_eq!(
        parse_err("fn main() { match 1 { 1; => 2 } }"),
        (Code::Expected, 1, 24)
    );
}

#[test]
fn case_with_skipped_character_should_keep_character_and_report_both() {
    let wrap_arm = |arm_src: &str| {
        format!(
            "enum E {{\n    P(x: i64, y: i64)\n    Q\n}}\nfn f(e: E) {{\n    match e {{\n        {arm_src}\n    }}\n}}\nfn main() {{}}"
        )
    };
    let rows = [
        (
            "case $ x",
            wrap_arm("case $ x => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 14))],
            Some((0, false, wrap_arm("$ x => print(1)"))),
        ),
        (
            "case let $ x",
            wrap_arm("case let $ x => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 18))],
            Some((0, false, wrap_arm("$ x => print(1)"))),
        ),
        (
            "case let .$ A(x)",
            wrap_arm("case let .$ A(x) => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 19))],
            Some((0, false, wrap_arm("$ A(x) => print(1)"))),
        ),
        (
            "case $ let x",
            wrap_arm("case $ let x => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 14))],
            Some((0, false, wrap_arm("$ x => print(1)"))),
        ),
        (
            "case $ .P(x, y)",
            wrap_arm("case $ .P(x, y) => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 14))],
            Some((0, false, wrap_arm("$ P(x, y) => print(1)"))),
        ),
        (
            "case let $",
            wrap_arm("case let $ => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (7, 18))],
            None,
        ),
        (
            "case newline $ x",
            wrap_arm("case\n        $ x => print(1)"),
            vec![(Code::MatchIdiom, (7, 9)), (Code::UnexpectedCharacter, (8, 9))],
            Some((0, false, wrap_arm("$ x => print(1)"))),
        ),
        (
            "case $ x in struct method",
            "enum E {\n    P(x: i64, y: i64)\n    Q\n}\nstruct S {\n    fn f(self, e: E) {\n        match e {\n            case $ x => print(1)\n        }\n    }\n}\nfn main() {}".to_string(),
            vec![(Code::MatchIdiom, (8, 13)), (Code::UnexpectedCharacter, (8, 18))],
            Some((
                0,
                false,
                "enum E {\n    P(x: i64, y: i64)\n    Q\n}\nstruct S {\n    fn f(self, e: E) {\n        match e {\n            $ x => print(1)\n        }\n    }\n}\nfn main() {}".to_string(),
            )),
        ),
        (
            "case $ binding, unchanged",
            wrap_arm("case $ => print(1)"),
            vec![(Code::UnexpectedCharacter, (7, 14))],
            None,
        ),
    ];
    assert_diagnostic_fix_table(&rows);
}

#[test]
fn removal_end_should_stop_before_a_lexer_error() {
    let rows = [(
        "struct mut $ x",
        "struct S {\n    mut $ x: i64\n}".to_string(),
        vec![
            (Code::StructFieldMut, (2, 5)),
            (Code::UnexpectedCharacter, (2, 9)),
        ],
        Some((0, true, "struct S {\n    $ x: i64\n}".to_string())),
    )];
    assert_diagnostic_fix_table(&rows);
}

#[test]
fn range_pattern_across_skipped_character_should_report_unexpected_character() {
    let wrap_arm = |arm_src: &str| {
        format!(
            "enum E {{\n    P(x: i64, y: i64)\n    Q\n}}\nfn f(e: E) {{\n    match e {{\n        {arm_src}\n        _ => print(2)\n    }}\n}}\nfn main() {{}}"
        )
    };
    let wrap_fn = |stmt: &str| {
        format!(
            "enum E {{\n    P(x: i64, y: i64)\n    Q\n}}\nfn f(e: E) {{\n    {stmt}\n}}\nfn main() {{}}"
        )
    };
    let rows = [
        (
            "variant rest $ ..",
            wrap_arm("E.P(x, rest $ ..) => print(x)"),
        ),
        (
            "variant rest $ ..=",
            wrap_arm("E.P(x, rest $ ..=) => print(x)"),
        ),
        (
            "variant rest $ ..5, unchanged",
            wrap_arm("E.P(x, rest $ ..5) => print(x)"),
        ),
        (
            "variant rest $ ..., unchanged",
            wrap_arm("E.P(x, rest $ ...) => print(x)"),
        ),
        (
            "variant rest $ ..<, unchanged",
            wrap_arm("E.P(x, rest $ ..<) => print(x)"),
        ),
        (
            "let else rest $ ..",
            wrap_fn("let E.P(x, rest $ ..) = e else { return }"),
        ),
        (
            "if let rest $ ..",
            wrap_fn("if let E.P(x, rest $ ..) = e {}"),
        ),
        ("arm rest $ ..", wrap_arm("rest $ .. => print(1)")),
        ("arm 1 $ ..", wrap_arm("1 $ .. => print(1)")),
        ("arm -1 $ ..", wrap_arm("-1 $ .. => print(1)")),
        ("arm _ $ ..", wrap_arm("_ $ .. => print(1)")),
        ("arm E.Q $ ..", wrap_arm("E.Q $ .. => print(1)")),
        ("arm None $ ..", wrap_arm("None $ .. => print(1)")),
    ];
    for (name, src) in rows {
        let ds = parsed(&src).diagnostics;
        let at_pos = src.find('$').expect("row should contain `$`");
        let want_pos = line_col(&src, at_pos);
        let got: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), line_col(&src, d.span().start())))
            .collect();
        assert_eq!(got, [(Code::UnexpectedCharacter, want_pos)], "row `{name}`");
        assert!(ds[0].help().is_none(), "row `{name}` should have no help");
        assert!(
            fix_edits(&ds[0]).is_none(),
            "row `{name}` should have no fix"
        );
    }
}

#[test]
fn ellipsis_sub_pattern_should_report_three_character_span() {
    let wrap_arm = |arm_src: &str| {
        format!(
            "enum E {{\n    P(x: i64, y: i64)\n    Q\n}}\nfn f(e: E) {{\n    match e {{\n        {arm_src}\n        _ => print(2)\n    }}\n}}\nfn main() {{}}"
        )
    };
    let wrap_fn = |stmt: &str| {
        format!(
            "enum E {{\n    P(x: i64, y: i64)\n    Q\n}}\nfn f(e: E) {{\n    {stmt}\n}}\nfn main() {{}}"
        )
    };
    let rows = [
        (
            "after field",
            wrap_arm("E.P(x, ...) => print(x)"),
            Code::Expected,
            "...",
        ),
        (
            "before field",
            wrap_arm("E.P(..., y) => print(y)"),
            Code::Expected,
            "...",
        ),
        (
            "if let",
            wrap_fn("if let E.P(x, ...) = e {}"),
            Code::Expected,
            "...",
        ),
        (
            "let else",
            wrap_fn("let E.P(x, ...) = e else { return }"),
            Code::Expected,
            "...",
        ),
        (
            "in braces",
            wrap_arm("E.P { x, ... } => print(x)"),
            Code::Expected,
            "...",
        ),
        (
            "rust rest .., unchanged",
            wrap_arm("E.P(x, ..) => print(x)"),
            Code::Expected,
            "..",
        ),
        (
            "arm ellipsis, unchanged",
            wrap_arm("... => print(1)"),
            Code::ForeignRange,
            "...",
        ),
    ];
    for (name, src, want_code, want_text) in rows {
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), want_code, "row `{name}`");
        assert_eq!(&src[d.span().range()], want_text, "row `{name}`");
        assert!(fix_edits(&d).is_none(), "row `{name}`");
    }
}
