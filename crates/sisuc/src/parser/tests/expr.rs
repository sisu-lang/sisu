//! Expression, operator, literal, and interpolation parser tests.

use super::*;
use crate::ast::{ExprKind, Item, StmtKind};
use crate::diagnostic::Code;
use crate::diagnostic::explanations::{apply_fix, fix_edits};
use crate::parser::expr::format_spec;
use crate::source::line_col;

#[test]
fn float_literal_should_parse_as_an_expression() {
    assert_eq!(
        body("fn main() { 1.5e3 + 0.25 }"),
        "(block (+ 1500.0 0.25))"
    );
    assert_eq!(body("fn main() { -2.5 }"), "(block (- 2.5))");
}

/// A `.` that opens an operand right before a decimal integer is a missing leading zero of a
/// float. This holds wherever an operand stands.
#[test]
fn leading_dot_float_should_be_reported_at_the_dot() {
    for (src, line, col) in [
        ("fn main() {\n    let x = .5\n}", 2, 13),
        ("fn main() {\n    f(.5)\n}", 2, 7),
        ("fn main() {\n    let x = 1 + .5\n}", 2, 17),
        ("fn main() {\n    let x = -.5\n}", 2, 14),
        ("fn main() {\n    let x = .1_0\n}", 2, 13),
    ] {
        assert_eq!(parse_err(src), (Code::FloatNeedsDigits, line, col), "{src}");
    }
}

/// Digits after a field access's `.` are not a name, however many there are.
#[test]
fn digits_after_a_field_dot_should_not_be_a_name() {
    for src in [
        "fn main() {\n    x.5\n}",
        "fn main() {\n    x.99999999999999999999\n}",
    ] {
        assert_eq!(parse_err(src), (Code::Expected, 2, 7), "{src}");
    }
}

#[test]
fn dot_variant_should_preserve_float_error_and_line_continuation() {
    // GIVEN a leading-dot float and a statement followed by a line-initial `.len()`
    // WHEN the parser parses both programs
    // THEN `.5` still reports `FloatNeedsDigits` and `.len()` continues the previous statement
    let float_d = parse_diagnostic("fn main() {\n    let _ = .5\n}");
    assert_eq!(float_d.code(), Code::FloatNeedsDigits);

    let file = parse_ok("fn main() {\n    let xs = [1, 2]\n    .len()\n}");
    let Item::Function(f) = &file.items[0] else {
        panic!("expected function");
    };
    assert_eq!(f.body.stmts.len(), 1);
    let StmtKind::Let { init, .. } = &f.body.stmts[0].kind else {
        panic!("expected let");
    };
    assert!(matches!(init.kind, ExprKind::MethodCall { .. }));
}

/// Anything else after a leading `.` is an expression that is missing.
#[test]
fn leading_dot_without_decimal_integer_should_not_be_a_float() {
    for src in [
        "fn main() {\n    let x = . 5\n}",
        "fn main() {\n    let x = .0x5\n}",
        "fn main() {\n    let x = .+\n}",
    ] {
        assert_eq!(parse_err(src), (Code::Expected, 2, 13), "{src}");
    }
}

/// Each float error has one safe fix that leaves a program that parses; the lexer finds
/// `1.` and the parser `.5`.
#[test]
fn float_errors_should_offer_fixes() {
    for (src, fixed_src) in [
        ("let x = 1.", "let x = 1.0"),
        ("let x = .5", "let x = 0.5"),
        ("let x = .5e3", "let x = 0.5e3"),
    ] {
        let wrap = |s: &str| format!("fn main() {{\n    {s}\n}}");
        assert_eq!(parse_diagnostic(&wrap(src)).code(), Code::FloatNeedsDigits);
        let result = fixed(&wrap(src));
        assert_eq!(result, wrap(fixed_src));
        parse_ok(&result);
    }
}

/// A `char` literal where an expression ends is the unexpected token.
#[test]
fn char_type_name_should_be_unexpected() {
    assert_eq!(
        parse_err("fn main() {\n    let b = 'x' 'y'\n}"),
        (Code::Expected, 2, 17)
    );
}

/// A `-` applied directly to 2^63 is the one literal `i64::MIN`, with the `-` in its span.
#[test]
fn minus_min_magnitude_should_be_one_literal() {
    assert_eq!(
        body("fn main() { -9223372036854775808 }"),
        "(block -9223372036854775808)"
    );
    assert_eq!(
        body("fn main() { -   9_223_372_036_854_775_808 }"),
        "(block -9223372036854775808)"
    );
    let f = first_fn("fn main() { 1 - -9223372036854775808 }");
    let StmtKind::Expr(sum) = &f.body.stmts[0].kind else {
        panic!("expected an expression statement")
    };
    assert_eq!(sum.to_string(), "(- 1 -9223372036854775808)");
    assert_eq!((sum.span.start(), sum.span.end()), (12, 36));
}

/// The magnitude of `i64::MIN` is `i64::MIN` after a `-` in any base, and too large without.
#[test]
fn min_magnitude_in_hex_should_parse_with_and_without_minus() {
    assert_eq!(
        body("fn main() { -0x8000_0000_0000_0000 }"),
        "(block -9223372036854775808)"
    );
    assert_eq!(
        body("fn main() { 0x8000_0000_0000_0000 }"),
        "(block 9223372036854775808)"
    );
}

/// Magnitudes up to `u64::MAX` parse anywhere; postfix links split `-` from the literal.
#[test]
fn min_magnitude_elsewhere_should_parse_and_respect_postfix() {
    for (src, printed) in [
        (
            "fn main() { 9223372036854775808 }",
            "(block 9223372036854775808)",
        ),
        (
            "fn main() { -(9223372036854775808) }",
            "(block (- 9223372036854775808))",
        ),
        (
            "fn main() { 1 - 9223372036854775808 }",
            "(block (- 1 9223372036854775808))",
        ),
        // The `.` and `[` bind tighter than the `-`, so they apply to the literal.
        (
            "fn main() { -9223372036854775808.x }",
            "(block (- (. 9223372036854775808 x)))",
        ),
        (
            "fn main() { -9223372036854775808?.x }",
            "(block (- (?. 9223372036854775808 x)))",
        ),
        (
            "fn main() { -9223372036854775808[0] }",
            "(block (- (index 9223372036854775808 0)))",
        ),
    ] {
        assert_eq!(body(src), printed, "{src}");
    }
}

#[test]
fn interpolation_should_print_as_s_expression() {
    assert_eq!(
        expr(r#"print("a{x}b{ "c" + y }")"#),
        r#"(call print (interp "a" x "b" (+ "c" y)))"#
    );
    // Empty text pieces are dropped.
    assert_eq!(expr(r#"print("{x}{y}")"#), "(call print (interp x y))");
}

/// A part with a spec prints as `fmt`, its spec in the order the grammar gives.
#[test]
fn format_spec_should_print_in_the_order_the_grammar_gives() {
    assert_eq!(
        expr(r#"print("a{x:>8.2}b{y}{z:.1}{w:4}")"#),
        r#"(call print (interp "a" (fmt x ">8.2") "b" y (fmt z ".1") (fmt w "4")))"#
    );
    assert_eq!(
        expr(r#"print("{x:#}")"#),
        r##"(call print (interp (fmt x "#")))"##
    );
}

#[test]
fn format_spec_should_parse_each_part_and_point_each_error_at_the_spec() {
    use crate::ast::Align::{Center, Left, Right};
    let at = Span::new(0, 0);
    for (text, align, width, precision) in [
        (">8.2", Some(Right), Some(8), Some(2)),
        ("<10", Some(Left), Some(10), None),
        ("^5", Some(Center), Some(5), None),
        (".3", None, None, Some(3)),
        ("7", None, Some(7), None),
        ("1000.30", None, Some(1000), Some(30)),
        ("<.0", Some(Left), None, Some(0)),
    ] {
        let spec = format_spec(text, at).expect(text);
        assert_eq!(
            (spec.align, spec.width, spec.precision, spec.pretty),
            (align, width, precision, false),
            "{text}"
        );
    }
    let pretty = format_spec("#", at).expect("#");
    assert_eq!(
        (pretty.align, pretty.width, pretty.precision, pretty.pretty),
        (None, None, None, true)
    );
    // Each error points at the whole spec, its `:` included.
    let (malformed, unsupported, limit) = (
        Code::MalformedFormatSpec,
        Code::UnsupportedFormatSpec,
        Code::FormatSpecLimit,
    );
    for (spec, code) in [
        ("", malformed),
        (">", malformed),
        (".", malformed),
        ("8.", malformed),
        ("^.", malformed),
        ("03", unsupported),
        ("0", unsupported),
        ("+", unsupported),
        ("e", unsupported),
        ("x", unsupported),
        (".2e", unsupported),
        ("*>5", unsupported),
        (" 5", unsupported),
        (">{w}", unsupported),
        ("##", unsupported),
        ("#x", unsupported),
        ("#>8", unsupported),
        (">8#", unsupported),
        (">#8", unsupported),
        ("#.2", unsupported),
        ("#8", unsupported),
        ("#.", malformed),
        ("#2000", unsupported),
        ("#.31", unsupported),
        ("#99999999999999999999", unsupported),
        ("#?", unsupported),
        ("?", unsupported),
        ("1001", limit),
        ("65536", limit),
        ("99999999999999999999", limit),
        (".31", limit),
        (".256", limit),
        ("5.99999999999999999999", limit),
    ] {
        let src = format!("fn main() {{\n    print(\"{{x:{spec}}}\")\n}}");
        let d = parse_diagnostic(&src);
        let (line, col) = line_col(&src, d.span().start());
        assert_eq!((d.code(), line, col), (code, 2, 14), "{spec}");
        assert_eq!(&src[d.span().range()], format!(":{spec}"), "{spec}");
    }
}

/// `#` with an alignment, a width or a precision, in any order, is its own form of E0109, which
/// has a help; two `#` or a `#` with another character are the form that every unsupported
/// spec gets, which has none. The fixture `E0109-pretty` pins the text.
#[test]
fn format_spec_should_give_the_pretty_form_only_for_a_combined_hash() {
    let at = Span::new(0, 0);
    for (text, combined) in [
        ("#>8", true),
        (">8#", true),
        (">#8", true),
        ("#.2", true),
        ("#8", true),
        ("#2000", true),
        ("#.31", true),
        ("#65536.5", true),
        ("##", false),
        ("#x", false),
        ("+", false),
    ] {
        let error = format_spec(text, at).expect_err(text);
        assert_eq!(error.code(), Code::UnsupportedFormatSpec, "{text}");
        assert_eq!(error.help().is_some(), combined, "{text}");
    }
}

/// A `?` after a spec that is right without it, which a Rust user writes, gets a fix that
/// deletes the `?`. Other text with a `?` is the general form, which has none. The fixtures
/// `E0109-debug`, `E0109-debug-hash` and `E0109-debug-width` pin the text and the edit.
#[test]
fn format_spec_should_fix_a_question_mark_after_a_right_spec() {
    for (text, fixed) in [
        ("?", true),
        ("#?", true),
        (">8?", true),
        (".2?", true),
        ("?#", false),
        ("??", false),
        ("#?x", false),
        ("#>?", false),
        (">?", false),
        ("x?", false),
        ("2000?", false),
    ] {
        // The span starts at the `:`, and the fix needs the last byte of the spec.
        let at = Span::new(10, 11 + text.len());
        let error = format_spec(text, at).expect_err(text);
        assert_eq!(error.code(), Code::UnsupportedFormatSpec, "{text}");
        assert_eq!(error.fixes().len(), usize::from(fixed), "{text}");
    }
}

/// A `#` with a limit error in the rest gets a help and no fix. The fixtures `E0109-limit`
/// and `E0109-limit-precision` pin the text.
#[test]
fn format_spec_should_help_a_hash_with_a_limit_error() {
    let at = Span::new(0, 0);
    for text in ["#2000", "#<2000", "#.40", "#2000.40", "#5"] {
        let error = format_spec(text, at).expect_err(text);
        assert_eq!(error.code(), Code::UnsupportedFormatSpec, "{text}");
        assert!(error.help().is_some(), "{text}");
        assert!(error.fixes().is_empty(), "{text}");
    }
}

/// An interpolation holds one expression, which ends at its `}`.
#[test]
fn interpolation_errors_should_be_reported() {
    for (src, col) in [(r#""{x y}""#, 17), (r#""{x +}""#, 18)] {
        assert_eq!(expr_err(src), (Code::Expected, 1, col), "{src}");
    }
}

#[test]
fn char_literal_should_print_as_s_expression() {
    assert_eq!(
        body("fn main() {\n    let c = 'ä'\n    let n = '\\n'\n}"),
        "(block (let c 'ä') (let n '\\n'))"
    );
}

#[test]
fn new_tokens_should_be_errors_where_they_do_not_belong() {
    // `class` reports E0083 (`ReservedWord`); `self` is an expression now.
    assert_eq!(expr_err("class").0, Code::ReservedWord);
    for src in ["let self = 1", ".", "?", "?.", "??"] {
        assert_eq!(expr_err(src).0, Code::Expected, "{src}");
    }
}

#[test]
fn expression_shapes_should_match_the_expected_trees() {
    let rows = [
        ("1 + 2 * 3", "(+ 1 (* 2 3))"),
        ("1 - 2 - 3", "(- (- 1 2) 3)"),
        ("-a * b", "(* (- a) b)"),
        ("!a && b || c", "(|| (&& (! a) b) c)"),
        ("(1 + 2) * 3", "(* (+ 1 2) 3)"),
        ("f(1, g(2))", "(call f 1 (call g 2))"),
        ("a < b", "(< a b)"),
        ("a < b <= c", "(< a b <= c)"),
        ("a > b >= c", "(> a b >= c)"),
        ("a == b < c", "(== a (< b c))"),
        ("a != b", "(!= a b)"),
        ("(a < b) < c", "(< (< a b) c)"),
        ("true && false", "(&& true false)"),
        ("x += 1", "(+= x 1)"),
        ("x %= 2", "(%= x 2)"),
        ("x -= 1", "(-= x 1)"),
        ("x *= 2", "(*= x 2)"),
        ("x /= 2", "(/= x 2)"),
        ("(x) = 1", "(= x 1)"),
        ("a.b.c", "(. (. a b) c)"),
        ("t.insert(1, 2)", "(call (. t insert) 1 2)"),
        (
            "Tree(value: 1, left: x)",
            "(call Tree (: value 1) (: left x))",
        ),
        ("-a.b", "(- (. a b))"),
        ("E()", "(call E)"),
        ("a[i].f = v", "(= (. (index a i) f) v)"),
        ("make().count = 1", "(= (. (call make) count) 1)"),
        ("a.b[i].c[j] = v", "(= (index (. (index (. a b) i) c) j) v)"),
        (
            "make().cells[0] = 1",
            "(= (index (. (call make) cells) 0) 1)",
        ),
        ("a.f += 1", "(+= (. a f) 1)"),
        ("self.left = t", "(= (. self left) t)"),
        ("None", "None"),
        ("f(None)", "(call f None)"),
        ("x ?? 0 < 5", "(< (?? x 0) 5)"),
        ("x ?? 0 + 1", "(?? x (+ 0 1))"),
        ("a ?? b ?? 0", "(?? a (?? b 0))"),
        ("x ?? 0 == 1", "(== (?? x 0) 1)"),
        ("a?.b?.c()", "(call (?. (?. a b) c))"),
        ("a?.b.c", "(. (?. a b) c)"),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

#[test]
fn parenthesized_primary_should_parse() {
    assert_eq!(body("fn main() { (f()) }"), "(block (call f))");
}

#[test]
fn block_expressions_should_parse_in_all_positions() {
    let rows = [
        ("let a = { 1 }", "(let a (block 1))"),
        ("f({ 1 })", "(call f (block 1))"),
        ("1 + { 2 }", "(+ 1 (block 2))"),
        ("if { c } { }", "(if (block c) (block))"),
        ("while { c } { }", "(while (block c) (block))"),
        ("for x in { xs } { }", "(for x (block xs) (block))"),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

#[test]
fn opposite_comparison_directions_should_be_rejected() {
    assert_eq!(expr_err("a < b > c"), (Code::ComparisonDirection, 1, 19));
}

#[test]
fn mixed_chain_directions_should_report_at_the_second_operator() {
    assert_eq!(expr_err("a > b <= c"), (Code::ComparisonDirection, 1, 19));
}

#[test]
fn mixed_equality_operators_should_not_chain() {
    assert_eq!(expr_err("a == b != c"), (Code::EqualityChain, 1, 20));
}

#[test]
fn equality_should_not_chain() {
    assert_eq!(
        parse_err("fn main() { a == b == c }"),
        (Code::EqualityChain, 1, 20)
    );
}

#[test]
fn call_of_a_call_should_parse() {
    assert_eq!(expr_err("f()()"), (Code::Expected, 1, 16));
}

/// `&` is a valid operator token: outside an operator position it reports E0011 (`Expected`)
/// with no fix. Missing right operands after `&` also report E0011.
#[test]
fn prefix_and_incomplete_amp_should_report_expected_not_unexpected_character() {
    for (src, at) in [
        ("fn main() {\n    print(&a)\n}", (2, 11)),
        ("&\nfn main() {}", (1, 1)),
        ("fn main() {\n    let & = 1\n}", (2, 9)),
        ("fn main() {\n    let x & = 1\n}", (2, 11)),
        ("fn f(x: A & B) {}\nfn main() {}", (1, 11)),
        ("fn main() {\n    for & in [1] {}\n}", (2, 9)),
        ("fn main() {\n    match 1 { & => 1 }\n}", (2, 15)),
        // A line start is no operator position: the line break ends the statement.
        ("fn main() {\n    let a = 1\n    & 2\n}", (3, 5)),
        // No operand follows the `&`.
        ("fn main() {\n    print(1 & )\n}", (2, 15)),
        ("fn main() {\n    let a = 1 &\n}", (3, 1)),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}");
        assert_eq!(line_col(src, d.span().start()), at, "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
    let d = parse_diagnostic("fn main() {\n    print(1 & _)\n}");
    assert_eq!(d.code(), Code::UnderscoreValue);
    assert_eq!(
        line_col("fn main() {\n    print(1 & _)\n}", d.span().start()),
        (2, 15)
    );
    assert_eq!(fix_edits(&d), None);
    // After `&` as a binary operator, `{ ... }` parses as a block operand. The enclosing
    // header then reports a missing body or brace.
    for (src, code) in [
        (
            "fn main() {\n    if a & {\n        print(1)\n    }\n}",
            Code::Expected,
        ),
        (
            "fn main() {\n    while a & {\n        print(1)\n    }\n}",
            Code::Expected,
        ),
        (
            "fn main() {\n    for x in [1] & {\n        print(x)\n    }\n}",
            Code::Expected,
        ),
        (
            "fn main() {\n    match a & {\n        _ => 1\n    }\n}",
            Code::Expected,
        ),
        (
            "fn main() {\n    if let x = a & {\n        print(x)\n    }\n}",
            Code::Expected,
        ),
        (
            "fn main() {\n    if a {\n    } else if b & {\n    }\n}",
            Code::Expected,
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), code, "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
    // `a &= 2` and `1 & 18446744073709551616` now parse cleanly.
    assert_eq!(
        parsed("fn main() {\n    let a = 1\n    a &= 2\n}").diagnostics,
        []
    );
    assert_eq!(
        parsed("fn main() {\n    print(1 & 18446744073709551616)\n}").diagnostics,
        []
    );
}

/// `|` is a valid operator token: outside an operator position or without a right operand it
/// reports E0011 (`Expected`) with no fix.
#[test]
fn prefix_and_incomplete_pipe_should_report_expected_not_unexpected_character() {
    for (src, at) in [
        ("fn main() {\n    print(|a)\n}", (2, 11)),
        ("fn main() {\n    let a = |1\n}", (2, 13)),
        ("fn main() {\n    print(1 | )\n}", (2, 15)),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}");
        assert_eq!(line_col(src, d.span().start()), at, "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
}

/// `&` and `|` between two operands now parse as bitwise binary operators.
#[test]
fn infix_amp_and_pipe_should_parse_as_bitwise_operators() {
    for src in [
        "fn main() {\n    print(a & b)\n}",
        "fn main() {\n    print(a | b)\n}",
        "fn main() {\n    if a & b {}\n}",
        "fn main() {\n    return a | b\n}",
        "fn main() {\n    let c = a < b & !c\n}",
        "fn main() {\n    let c = (a + b) | -c\n}",
        "fn main() {\n    let c = a &\n        b\n}",
    ] {
        assert!(parsed(src).diagnostics.is_empty(), "{src}");
    }
}

#[test]
fn array_literals_should_parse() {
    let rows = [
        ("[]", "(array)"),
        ("[1]", "(array 1)"),
        ("[1, 2,]", "(array 1 2)"),
        ("[\n        1,\n        2,\n    ]", "(array 1 2)"),
        ("[0; n]", "(array-fill 0 n)"),
        ("[[1], []]", "(array (array 1) (array))"),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

#[test]
fn indexing_should_chain_and_bind_like_a_postfix() {
    let rows = [
        ("a[i][j]", "(index (index a i) j)"),
        ("a.b[0].c", "(. (index (. a b) 0) c)"),
        ("[1, 2][0]", "(index (array 1 2) 0)"),
        ("-a[0]", "(- (index a 0))"),
        ("a[i + 1]", "(index a (+ i 1))"),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

#[test]
fn array_and_for_syntax_errors_should_report_their_code_and_position() {
    let rows = [
        ("for i in 0..1..2 {}", Code::Expected, 26),
        ("[1; 2, 3]", Code::Expected, 18),
        ("(1; 2)", Code::Expected, 15),
        ("a[]", Code::Expected, 15),
    ];
    for (src, code, col) in rows {
        assert_eq!(expr_err(src), (code, 1, col), "{src}");
    }
}

#[test]
fn range_should_parse_in_each_form() {
    let forms = [
        ("a..b", "(.. a b)"),
        ("a..=b", "(..= a b)"),
        ("a..", "(.. a _)"),
        ("..b", "(.. _ b)"),
        ("..=b", "(..= _ b)"),
        ("..", "(.. _ _)"),
        // Looser than every operator.
        ("a + 1..b * 2", "(.. (+ a 1) (* b 2))"),
        ("a == b..c", "(.. (== a b) c)"),
    ];
    for (range, want) in forms {
        assert_eq!(expr(&format!("f({range})")), format!("(call f {want})"));
        assert_eq!(expr(&format!("xs[{range}]")), format!("(index xs {want})"));
    }
}

#[test]
fn range_end_should_keep_the_literal_error() {
    assert_eq!(
        expr("f(0..18446744073709551616)"),
        "(call f (.. 0 <overflow>))"
    );
}

/// `xs[1:3]` in Python and Go: each form is one E0132 at the `:`, with a fix, and the range it
/// names for the checker. Only `xs[:]` has a safe fix: the parser cannot see the type of the
/// base, so `..` may count bytes, and may stop the program, where Python clamps. A step is
/// E0011.
#[test]
fn colon_slice_should_recover_as_the_range_it_names() {
    let rows = [
        ("xs[1:3]", (1, 17), "(index xs (.. 1 3))", "xs[1..3]"),
        ("xs[1:]", (1, 17), "(index xs (.. 1 _))", "xs[1..]"),
        ("xs[:3]", (1, 16), "(index xs (.. _ 3))", "xs[..3]"),
        ("xs[:]", (1, 16), "xs", "xs"),
        // A zero bound is not negative.
        ("xs[:0]", (1, 16), "(index xs (.. _ 0))", "xs[..0]"),
        ("xs[0:]", (1, 17), "(index xs (.. 0 _))", "xs[0..]"),
        (
            "f()[1:n]",
            (1, 18),
            "(index (call f) (.. 1 n))",
            "f()[1..n]",
        ),
    ];
    for (src, at, tree, fixed) in rows {
        let program = format!("fn main() {{ {src} }}");
        let parsed = parsed(&program);
        let [d] = parsed.diagnostics.as_slice() else {
            panic!(
                "{src}: expected one diagnostic, got {:?}",
                parsed.diagnostics
            );
        };
        assert_eq!(d.code(), Code::ForeignRange, "{src}");
        assert_eq!(line_col(&program, d.span().start()), at, "{src}");
        let (safe, _) = fix_edits(d).expect("the colon form has a fix");
        assert_eq!(safe, src == "xs[:]", "{src}");
        let fixed = format!("fn main() {{ {fixed} }}");
        assert_eq!(apply_fix(&program, d), fixed);
        // Each fix gives a range that parses with no diagnostic.
        assert_eq!(parsed_fixed(&fixed), 0, "{src}");
        let Some(Item::Function(f)) = parsed.program.items.first() else {
            panic!("{src}: expected a function");
        };
        assert_eq!(f.body.stmts[0].to_string(), tree, "{src}");
    }
    // A step, and a bound that is a range, which `..` would chain, have no colon form.
    for src in [
        "xs[::2]",
        "xs[1:2:3]",
        "xs[1::2]",
        "xs[0:1..2]",
        "xs[0..1:2]",
        "xs[0..1:]",
        "xs[:0..=2]",
        "xs[0..1:2..3]",
        "xs[(0..1):2]",
    ] {
        assert_eq!(expr_err(src).0, Code::Expected, "{src}");
    }
}

/// Python counts a negative colon bound from the end, and Sisu has no negative index. The report
/// has no fix or rewrite because the parser cannot see the base type or whether a bound changes
/// the base. The wording is pinned in `tests/diagnostics/E0132-colon-negative.sisu`.
#[test]
fn colon_slice_with_a_negative_bound_should_have_no_fix() {
    for src in [
        "xs[:-1]",
        "xs[-2:]",
        "xs[-3:-1]",
        "s[:-1]",
        "xs[:-n]",
        "xs[:-(n + 1)]",
        "xs[:(-1)]",
        "xs[1:-1]",
        "c.xs[:-1]",
        "xss[0][:-1]",
        "xs[:-a * b]",
        "xs[:-1 + n]",
        "xs[:-1 < n]",
        "xs[:--1]",
        "xs[-3:-a * b]",
        "xs[:-9223372036854775808]",
        "xs[{ xs = [7]; 0 }:-1]",
        "self.xs[:-1]",
        "f()[:-1]",
        "f().xs[:-1]",
        "xs[1..][:-1]",
    ] {
        let d = parse_diagnostic(&format!("fn main() {{ {src} }}"));
        assert_eq!(d.code(), Code::ForeignRange, "{src}");
        assert!(d.fixes().is_empty(), "{src}");
    }
}

/// Python counts a negative colon bound from the end, and Sisu has no negative index: the
/// report points at the first negative bound, with its whole span, not at the `:`. The
/// table gives each row's column and length on line 1, after `fn main() { ` (12 characters).
#[test]
fn colon_slice_with_a_negative_bound_should_point_at_the_bound() {
    let rows = [
        ("xs[:-1]", 17, 2),
        ("xs[-2:]", 16, 2),
        ("xs[-3:-1]", 16, 2),
        ("xs[-2:-1]", 16, 2),
        ("s[:-1]", 16, 2),
        ("xs[:-n]", 17, 2),
        ("xs[:-(n + 1)]", 17, 8),
        ("xs[:(-1)]", 17, 4),
        ("xs[1:-1]", 18, 2),
        ("xs[0:--1]", 18, 3),
        ("c.xs[:-1]", 19, 2),
        ("xss[0][:-1]", 21, 2),
        ("xs[:-a * b]", 17, 6),
        ("xs[:-1 + n]", 17, 6),
        ("xs[:-1 < n]", 17, 6),
        ("xs[:--1]", 17, 3),
        ("xs[-3:-a * b]", 16, 2),
        ("xs[:-9223372036854775808]", 17, 20),
        ("xs[{ xs = [7]; 0 }:-1]", 32, 2),
        ("self.xs[:-1]", 22, 2),
        ("f()[:-1]", 18, 2),
        ("f().xs[:-1]", 21, 2),
        ("xs[1..][:-1]", 22, 2),
        // A bound on two lines: the span covers both.
        ("xs[1:-f(\n 1)]", 18, 7),
    ];
    for (src, col, len) in rows {
        let program = format!("fn main() {{ {src} }}");
        let d = parse_diagnostic(&program);
        assert_eq!(d.code(), Code::ForeignRange, "{src}");
        let (start, end) = (d.span().start(), d.span().end());
        assert_eq!(line_col(&program, start), (1, col), "{src}");
        assert_eq!(end - start, len, "{src}");
    }
}

fn statement_place(src: &str) -> bool {
    let f = first_fn(&format!("fn main() {{ {src} }}"));
    let StmtKind::Expr(e) = &f.body.stmts[0].kind else {
        panic!("{src}: expected an expression");
    };
    is_place(e)
}

#[test]
fn range_index_should_not_be_a_place() {
    assert!(!statement_place("xs[1..3]"));
    assert!(!statement_place("xs[1..][0]"));
    // A field of an element of a range index is the shared object's, as for a class element.
    assert!(statement_place("xs[..1][0].n"));
    assert!(statement_place("xs[0]"));
}

#[test]
fn range_target_should_parse_as_an_assignment() {
    let rows = [
        ("xs[0..2] = [7, 8]", "(= (index xs (.. 0 2)) (array 7 8))"),
        ("xs[1..][0] += 5", "(+= (index (index xs (.. 1 _)) 0) 5)"),
        ("s[0..=1] += \"x\"", "(+= (index s (..= 0 1)) \"x\")"),
        (
            "xs[..1][0].n = 9",
            "(= (. (index (index xs (.. _ 1)) 0) n) 9)",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
    assert_eq!(expr_err("f() = 1").0, Code::AssignToExpression);
}

/// `todo` is a keyword, so where a name goes it is reported as any other keyword is.
#[test]
fn todo_should_not_be_a_name() {
    for (src, line, col) in [
        ("fn main() {\n    let todo = 1\n}", 2, 9),
        ("fn todo() {}", 1, 4),
    ] {
        assert_eq!(parse_err(src), (Code::Expected, line, col), "{src}");
    }
}

#[test]
fn todo_forms_should_parse() {
    for (expr, expected) in [
        ("todo", "(todo)"),
        ("todo(\"why\")", "(todo \"why\")"),
        ("todo(\"a\", \"b\")", "(todo \"a\" \"b\")"),
    ] {
        let src = format!("fn main() {{\n    {expr}\n}}");
        assert_eq!(body(&src), format!("(block {expected})"), "{src}");
    }
    // A `todo` that ends the file has fewer than three tokens after it.
    parse_ok("fn main() {}\nconst X = todo");
    // The arguments are a call's, with its errors.
    assert_eq!(
        parse_err("fn main() {\n    todo(1 2)\n}"),
        (Code::Expected, 2, 12)
    );
}

/// Each other way of writing `todo`: the error's position, and the line its fix makes.
#[test]
fn todo_misspelled_should_be_reported() {
    for (line, col, after) in [
        ("todo()", 9, "todo"),
        ("todo!", 9, "todo"),
        ("todo!(\"why\")", 9, "todo(\"why\")"),
        ("todo!()", 9, "todo"),
        ("(todo!)", 10, "(todo)"),
        ("(todo!(\"why\"))", 10, "(todo(\"why\"))"),
    ] {
        let src = format!("fn main() {{\n    {line}\n}}");
        assert_eq!(parse_err(&src), (Code::TodoForm, 2, col), "{src}");
        assert_eq!(fixed(&src), format!("fn main() {{\n    {after}\n}}"));
    }
}

/// A removal that would join `todo` to the word after it, as `todo!x` to `todox`, is an
/// unsafe fix; a symbol after it keeps the fix safe.
#[test]
fn todo_fix_before_a_word_should_be_unsafe() {
    for (line, safe) in [
        ("todo!x", false),
        ("todo!0e", false),
        ("todo()_", false),
        ("todo!()y", false),
        ("todo!+1", true),
    ] {
        let src = format!("fn main() {{\n    {line}\n}}");
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::TodoForm, "{src}");
        assert_eq!(fix_edits(&d).map(|(s, _)| s), Some(safe), "{src}");
    }
}

/// The line check looks only at the breaks between the keyword and the `!`, however many
/// breaks come before the keyword.
#[test]
fn todo_bang_after_many_lines_should_report() {
    let src = "fn main() {\n\n\n\n    todo!\n}";
    assert_eq!(parse_err(src), (Code::TodoForm, 5, 9), "{src}");
}

/// `.config/nextest.toml` kills this test after 30 s, matching it by name: a rename must
/// update the override there. Each `todo!` once scanned the file's line breaks, so many of
/// them were quadratic.
#[test]
fn many_todo_bangs_should_parse_in_linear_time() {
    const ITEMS: usize = 100_000;
    let parsed = parsed(&"fn f() {\n    todo!\n}\n".repeat(ITEMS));
    assert_eq!(parsed.diagnostics.len(), ITEMS);
    assert!(
        parsed
            .diagnostics
            .iter()
            .all(|d| d.code() == Code::TodoForm)
    );
}

/// A call `switch(...)` is parsed once. Trying C's `switch e {` first and reparsing the call
/// would take exponential time in nesting depth. This test would then hang instead of failing.
#[test]
fn nested_switch_calls_should_parse_in_linear_time() {
    const DEPTH: usize = 32;
    parse_ok(&format!(
        "fn main() {{\n    let x = {}1{}\n}}\n",
        "switch(".repeat(DEPTH),
        ")".repeat(DEPTH)
    ));
}

/// Inside parentheses no line break ends `todo`, so it takes the message on the next line.
/// Outside them the break ends it (`todo_ends_at_the_line` in the checker's tests).
#[test]
fn todo_should_take_a_message_on_the_next_line_in_parentheses() {
    assert_eq!(
        body("fn main() {\n    (todo\n     (\"why\"))\n}"),
        "(block (todo \"why\"))"
    );
}

/// A `!` on a later line is not part of `todo`, even inside parentheses, where no line break
/// ends it: the `todo` is bare, and the `!` is where its `)` should be.
#[test]
fn todo_bang_on_the_next_line_should_report() {
    for rest in ["!", "!()", "!(\"why\")"] {
        let src = format!("fn main() {{\n    (todo\n     {rest})\n}}");
        assert_eq!(parse_err(&src), (Code::Expected, 3, 6), "{src}");
    }
}

/// The label, the `mut` keyword and the value of the only argument of the call in `main`.
fn only_arg(src: &str) -> (Option<String>, Option<Span>, String) {
    let function = first_fn(src);
    let StmtKind::Expr(Expr {
        kind: ExprKind::Call { args, .. },
        ..
    }) = &function.body.stmts[0].kind
    else {
        panic!("{src}: the first statement should be a call");
    };
    let [arg] = args.as_slice() else {
        panic!("{src}: the call should have one argument");
    };
    (
        arg.label.as_ref().map(|l| l.name.as_str().to_string()),
        arg.mut_keyword,
        arg.value.to_string(),
    )
}

/// GIVEN a call with `mut` before the value, after the label and before the label
/// WHEN the parser reads it
/// THEN `mut_keyword` is the span of the keyword, with the label and the value as written
#[test]
fn mut_argument_should_parse_in_each_form() {
    for (call, label, value) in [
        ("f(mut b.cells)", None, "(. b cells)"),
        ("f(cells: mut xs)", Some("cells"), "xs"),
        ("f(mut cells: xs)", Some("cells"), "xs"),
    ] {
        let src = format!("fn main() {{ {call} }}");
        let keyword = src.find("mut").expect("the call has a `mut`");
        let (got_label, got_keyword, got_value) = only_arg(&src);
        assert_eq!(got_label.as_deref(), label, "{call}");
        assert_eq!(got_keyword, Some(Span::new(keyword, keyword + 3)), "{call}");
        assert_eq!(got_value, value, "{call}");
    }
    assert_eq!(only_arg("fn main() { f(xs) }").1, None);
}

/// GIVEN a call with a `mut` argument, with and without a label
/// WHEN the program prints
/// THEN the argument shows its `mut`
#[test]
fn mut_argument_should_print_with_its_mut() {
    assert_eq!(
        body("fn main() { f(mut xs, a: mut ys) }"),
        "(block (call f (mut xs) (: a (mut ys))))"
    );
}

/// GIVEN `mut` before a `let` initializer or other operands, followed by spaces, tabs, a comment,
/// a line break, or EOF
/// WHEN the parser reads it
/// THEN it reports E0168 at the keyword, once, with the binding help for a `let` with no `mut`
/// AND the safe fix removes `mut` and the spaces and tabs after it, not a comment or a break
#[test]
fn mut_outside_an_argument_should_be_reported() {
    for (src, fixed, binding) in [
        (
            "fn main() {\n    let y = mut   x\n}",
            "fn main() {\n    let y = x\n}",
            true,
        ),
        (
            "fn main() {\n    let y = mut\t\tx\n}",
            "fn main() {\n    let y = x\n}",
            true,
        ),
        (
            "fn main() {\n    let y: i64 = mut x\n}",
            "fn main() {\n    let y: i64 = x\n}",
            true,
        ),
        (
            "fn main() {\n    let Some(y) = mut x else { return }\n}",
            "fn main() {\n    let Some(y) = x else { return }\n}",
            true,
        ),
        // `let mut` already binds a variable, and a block `const` has no `let`.
        (
            "fn main() {\n    let mut y = mut x\n}",
            "fn main() {\n    let mut y = x\n}",
            false,
        ),
        (
            "fn main() {\n    const X = mut 1\n}",
            "fn main() {\n    const X = 1\n}",
            false,
        ),
        ("const X = mut 1\n", "const X = 1\n", false),
        ("const X = mut", "const X = ", false),
        (
            "fn main() {\n    return mut x\n}",
            "fn main() {\n    return x\n}",
            false,
        ),
        (
            "fn main() {\n    let y = -mut(x)\n}",
            "fn main() {\n    let y = -(x)\n}",
            false,
        ),
        // A comment and a line break stay: the fix removes `mut ` alone.
        (
            "fn main() {\n    let y = mut // keep\n    x\n}",
            "fn main() {\n    let y = // keep\n    x\n}",
            true,
        ),
        (
            "fn main() {\n    return mut\n}",
            "fn main() {\n    return \n}",
            false,
        ),
        (
            "fn main() {\r\n    let y = mut \r\n x\r\n}",
            "fn main() {\r\n    let y = \r\n x\r\n}",
            true,
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::MutNotArgument, "{src}");
        // The last `mut`, which is the one that no argument owns.
        let keyword = src.rfind("mut").expect("the program has a `mut`");
        assert_eq!(d.span(), Span::new(keyword, keyword + 3), "{src}");
        assert_eq!(d.help().is_some(), binding, "{src}");
        assert_eq!(apply_fix(src, &d), fixed, "{src}");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "{src}");
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row of the table for each case")]
fn repeated_mut_outside_an_argument_should_be_removed_together() {
    for (name, src, fixed, binding, marker) in [
        (
            "let mut initializer",
            "fn main() {\n    let mut y = mut mut x\n}",
            "fn main() {\n    let mut y = x\n}",
            false,
            "mut mut x",
        ),
        (
            "let initializer",
            "fn main() {\n    let y = mut mut x\n}",
            "fn main() {\n    let y = x\n}",
            true,
            "mut mut x",
        ),
        (
            "three muts with mixed tabs and spaces",
            "fn main() {\n    let y = mut\t  mut   mut x\n}",
            "fn main() {\n    let y = x\n}",
            true,
            "mut\t  mut",
        ),
        (
            "tabs between and after repeated mut",
            "fn main() {\n    let y = mut\tmut\tx\n}",
            "fn main() {\n    let y = x\n}",
            true,
            "mut\tmut",
        ),
        (
            "zero trailing gap before parenthesized operand",
            "fn main() {\n    let y = mut mut(x)\n}",
            "fn main() {\n    let y = (x)\n}",
            true,
            "mut mut(x)",
        ),
        (
            "typed let initializer",
            "fn main() {\n    let y: i64 = mut mut x\n}",
            "fn main() {\n    let y: i64 = x\n}",
            true,
            "mut mut x",
        ),
        (
            "let-else pattern initializer",
            "fn main() {\n    let Some(y) = mut mut Some(1) else { return }\n}",
            "fn main() {\n    let Some(y) = Some(1) else { return }\n}",
            true,
            "mut mut Some(1)",
        ),
        (
            "if-let initializer",
            "fn main() {\n    if let Some(y) = mut mut Some(1) { print(y) }\n}",
            "fn main() {\n    if let Some(y) = Some(1) { print(y) }\n}",
            false,
            "mut mut Some(1)",
        ),
        (
            "block const initializer",
            "fn main() {\n    const X = mut mut 1\n}",
            "fn main() {\n    const X = 1\n}",
            false,
            "mut mut 1",
        ),
        (
            "top-level const initializer",
            "const X = mut mut 1\n",
            "const X = 1\n",
            false,
            "mut mut 1",
        ),
        (
            "top-level const at end of file",
            "fn main() {}\nconst X = mut mut",
            "fn main() {}\nconst X = ",
            false,
            "mut mut",
        ),
        (
            "return operand",
            "fn main() {\n    return mut mut 1\n}",
            "fn main() {\n    return 1\n}",
            false,
            "mut mut 1",
        ),
        (
            "negated operand",
            "fn main() {\n    let y = -mut mut x\n}",
            "fn main() {\n    let y = -x\n}",
            false,
            "mut mut x",
        ),
        (
            "array element operand",
            "fn main() {\n    let y = [mut mut x]\n}",
            "fn main() {\n    let y = [x]\n}",
            false,
            "mut mut x",
        ),
        (
            "positional mut call argument",
            "fn main() {\n    f(mut mut mut x)\n}",
            "fn main() {\n    f(mut x)\n}",
            false,
            "mut mut x",
        ),
        (
            "labeled mut call argument",
            "fn main() {\n    f(a: mut mut mut x)\n}",
            "fn main() {\n    f(a: mut x)\n}",
            false,
            "mut mut x",
        ),
        (
            "mut before label and repeated mut value",
            "fn main() {\n    f(mut a: mut mut x)\n}",
            "fn main() {\n    f(mut a: x)\n}",
            false,
            "mut mut x",
        ),
        (
            "repeated mut before newline",
            "fn main() {\n    let y = mut mut\n}",
            "fn main() {\n    let y = \n}",
            true,
            "mut mut\n",
        ),
        (
            "repeated mut before comment",
            "fn main() {\n    let mut y = mut mut // keep\n    mut x\n}",
            "fn main() {\n    let mut y = // keep\n    mut x\n}",
            false,
            "mut mut //",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::MutNotArgument, "row `{name}`");
        let keyword = src
            .find(marker)
            .unwrap_or_else(|| panic!("row `{name}`: marker `{marker}` not found"));
        assert_eq!(d.span(), Span::new(keyword, keyword + 3), "row `{name}`");
        assert_eq!(d.help().is_some(), binding, "row `{name}`");
        assert_eq!(apply_fix(src, &d), fixed, "row `{name}`");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "row `{name}`");
    }
}

#[test]
fn mut_outside_an_argument_should_keep_single_removal_outside_a_run() {
    for (name, src, fixed, binding, marker) in [
        (
            "comment between mut keywords, unchanged",
            "fn main() {\n    let y = mut // keep\n    mut x\n}",
            "fn main() {\n    let y = // keep\n    mut x\n}",
            true,
            "mut //",
        ),
        (
            "newline between mut keywords, unchanged",
            "fn main() {\n    let y = mut\n    mut x\n}",
            "fn main() {\n    let y = \n    mut x\n}",
            true,
            "mut\n",
        ),
        (
            "lexer error between mut keywords, unchanged",
            "fn main() {\n    let y = mut $ mut x\n}",
            "fn main() {\n    let y = $ mut x\n}",
            true,
            "mut $",
        ),
        (
            "semicolon between mut keywords, unchanged",
            "fn main() {\n    let y = mut; mut x\n}",
            "fn main() {\n    let y = ; mut x\n}",
            true,
            "mut;",
        ),
        (
            "non-ASCII space between mut keywords, unchanged",
            "fn main() {\n    let y = mut\u{00A0}mut x\n}",
            "fn main() {\n    let y = \u{00A0}mut x\n}",
            true,
            "mut\u{00A0}",
        ),
        (
            "call argument consumes first mut, unchanged",
            "fn main() {\n    f(mut mut x)\n}",
            "fn main() {\n    f(mut x)\n}",
            false,
            "mut x",
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::MutNotArgument, "row `{name}`");
        let keyword = src
            .find(marker)
            .unwrap_or_else(|| panic!("row `{name}`: marker `{marker}` not found"));
        assert_eq!(d.span(), Span::new(keyword, keyword + 3), "row `{name}`");
        assert_eq!(d.help().is_some(), binding, "row `{name}`");
        assert_eq!(apply_fix(src, &d), fixed, "row `{name}`");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| safe), "row `{name}`");
    }
}

/// `**` is Python's, and an error here, at the `**`. The unsafe fix is `l.pow(r)`, offered only
/// when both sides are plain operands, and never for an assignment or a second `**`.
#[test]
fn power_operator_should_report_and_offer_fixes() {
    let wrap = |expr: &str| format!("fn main() {{\n    let _ = {expr}\n}}");
    let rows = [
        ("x ** 2", Some("x.pow(2)")),
        ("x ** y", Some("x.pow(y)")),
        ("2.0 ** x", Some("2.0.pow(x)")),
        ("a.b ** f(c)", Some("a.b.pow(f(c))")),
        ("a.m() ** xs[0]", Some("a.m().pow(xs[0])")),
        ("(a + b) ** 2", Some("(a + b).pow(2)")),
        ("((a) + b) ** 2", Some("((a) + b).pow(2)")),
        ("x ** (a + b)", Some("x.pow((a + b))")),
        ("2 ** 10", None),
        ("None ** 2", None),
        ("x ** 2 ** 3", None),
        ("x ** -1", None),
        ("-x ** 2", None),
        // `**` binds as `*` does, so only its own operands matter.
        ("a + b ** 2", Some("a + b.pow(2)")),
        ("x ** a + b", Some("x.pow(a) + b")),
        // Parentheses around a whole product are not around its last factor.
        ("(a) * (b) ** 2", None),
        ("a * (b) ** 2", None),
    ];
    for (expr, fixed) in rows {
        let src = wrap(expr);
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::PowerOperator, "{src}");
        let (line, col) = line_col(&src, d.span().start());
        let found = &src[d.span().range()];
        assert_eq!(
            (line, col, found),
            (2, 13 + expr.find("**").expect("has `**`"), "**"),
            "{src}"
        );
        match fixed {
            Some(fixed) => {
                let (safe, _) = fix_edits(&d).expect("the error has a fix");
                assert!(!safe, "{src}");
                assert_eq!(apply_fix(&src, &d), wrap(fixed));
                parse_ok(&wrap(fixed));
            }
            None => assert!(fix_edits(&d).is_none(), "{src}"),
        }
    }
    // `**` where no operand starts, and no right side, are the parser's own errors.
    assert_eq!(
        parse_err("fn main() {\n    let ** = 1\n}"),
        (Code::Expected, 2, 9)
    );
    assert_eq!(
        parse_err("fn main() {\n    let _ = x **\n}"),
        (Code::Expected, 3, 1)
    );
    // An assignment is no `pow` call, and `=` after `**` is not reported again.
    let src = "fn main() {\n    let mut x = 1.0\n    x **= 2\n}";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::PowerOperator);
    assert_eq!(line_col(src, d.span().start()), (3, 7));
    assert!(fix_edits(&d).is_none());
}

#[test]
fn bitwise_tokens_should_integrate_with_ranges_labels_power_and_bounds() {
    // `0..~x` parses as a range ending in `(~ x)`.
    let p = parsed("fn main() {\n    let r = 0..~x\n}\n");
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    assert!(
        format!("{}", p.program).contains("(.. 0 (~ x))"),
        "got AST: {}",
        p.program
    );
    // `outer: loop { break outer & 1 }` reports `LabelClash`.
    let d = parse_diagnostic("fn main() {\n    outer: loop {\n        break outer & 1\n    }\n}\n");
    assert_eq!(d.code(), Code::LabelClash);
    // `a + b ** c` reports `PowerOperator` with `b ** c` bound tighter than `+`.
    let src = "fn main() {\n    let x = a + b ** c\n}\n";
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::PowerOperator);
    assert_eq!(
        apply_fix(src, &d),
        "fn main() {\n    let x = a + b.pow(c)\n}\n"
    );
    // Prefix `&` and line-start `|` report `Expected` (E0011), not `E0010`.
    for src in [
        "fn main() {\n    let p = &n\n}\n",
        "fn main() {\n    | 1\n}\n",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}");
    }
    // `>>=` closes two generic lists before `=`.
    let p = parsed(
        "struct Box<T> { v: T }\nfn main() {\n    let b: Box<Box<i64>>= Box(v: Box(v: 1))\n}\n",
    );
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
}

#[test]
fn closure_forms_should_parse_to_ast() {
    for (src, want) in [
        (
            "let f = x => x + 1",
            "(block (let f (closure (x) (+ x 1))))",
        ),
        (
            "let f = (a, b) => a + b",
            "(block (let f (closure (a b) (+ a b))))",
        ),
        (
            "let f = (a, b,) => a + b",
            "(block (let f (closure (a b) (+ a b))))",
        ),
        (
            "let f = () => print(\"hi\")",
            "(block (let f (closure () (call print \"hi\"))))",
        ),
        (
            "let f = (x: i64) => x * 2",
            "(block (let f (closure (x: i64) (* x 2))))",
        ),
        (
            "let f = (mut m) => m",
            "(block (let f (closure (mut m) m)))",
        ),
        (
            "let f = (mut m: Model) => m",
            "(block (let f (closure (mut m: Model) m)))",
        ),
        (
            "let f = (move f) => f.close()",
            "(block (let f (closure (move f) (call (. f close)))))",
        ),
        (
            "let f = (move f: File) => f",
            "(block (let f (closure (move f: File) f)))",
        ),
        ("let f = _ => 0", "(block (let f (closure (_) 0)))"),
        ("_ => 0", "(block (closure (_) 0))"),
        (
            "let f = (_: i64, x) => x",
            "(block (let f (closure (_: i64 x) x)))",
        ),
        (
            "let f = (mut _) => 0",
            "(block (let f (closure (mut _) 0)))",
        ),
        (
            "let f = x => y => x + y",
            "(block (let f (closure (x) (closure (y) (+ x y)))))",
        ),
        (
            "let f = (g: (mut [i64], move File) -> i64, m: Map<string, [i64]>, o: i64?) => g",
            "(block (let f (closure (g: (mut [i64], move File) -> i64 m: Map<string, [i64]> o: i64?) g)))",
        ),
        (
            "let f = (x: (i64)) => x",
            "(block (let f (closure (x: i64) x)))",
        ),
        (
            "let f = (x: i64) => (x + 1)",
            "(block (let f (closure (x: i64) (+ x 1))))",
        ),
        (
            "f(cb: x => x + 1)",
            "(block (call f (: cb (closure (x) (+ x 1)))))",
        ),
        (
            "let f = (x: Option<Option<i64>>) => x",
            "(block (let f (closure (x: Option<Option<i64>>) x)))",
        ),
    ] {
        assert_eq!(body(&format!("fn main() {{ {src} }}")), want, "{src}");
    }
}

#[test]
fn closure_block_and_assignment_bodies_should_parse() {
    assert_eq!(
        body("fn main() {\n    let f = x => {\n        let y = x * 2\n        y + 1\n    }\n}"),
        "(block (let f (closure (x) (block (let y (* x 2)) (+ y 1)))))"
    );
    assert_eq!(
        body("fn main() { let f = x => count = x }"),
        "(block (let f (closure (x) (block (= count x)))))"
    );
    assert_eq!(
        body("fn main() { let f = (mut count, n) => count += n }"),
        "(block (let f (closure (mut count n) (block (+= count n)))))"
    );
    assert_eq!(
        body("fn main() { let f = x => return x + 1 }"),
        "(block (let f (closure (x) (block (return (+ x 1))))))"
    );
}

#[test]
fn closure_line_break_after_arrow_should_continue_body() {
    assert_eq!(
        body("fn main() {\n    let f = x =>\n        x + 1\n}"),
        "(block (let f (closure (x) (+ x 1))))"
    );
    assert_eq!(
        body("fn main() {\n    let f = (a, b) =>\n        {\n            a + b\n        }\n}"),
        "(block (let f (closure (a b) (block (+ a b)))))"
    );
    assert_eq!(
        parse_err("fn main() {\n    let f = x => ; 1\n}").0,
        Code::Expected
    );
}

#[test]
fn bare_mode_and_type_closures_should_fail_to_parse() {
    for src in [
        "fn main() { let f = mut x => x + 1 }",
        "fn main() { let f = move x => x }",
        "fn main() { mut x => x + 1 }",
        "fn main() { move x => x }",
        "fn main() { f(mut x => x + 1) }",
        "fn main() { f(move x => x) }",
        "fn main() { let f = x: i64 => x * 2 }",
        "fn main() { let f = (mut) => 0 }",
        "fn main() { let f = (move) => 0 }",
    ] {
        let p = parsed(src);
        assert!(!p.diagnostics.is_empty(), "{src}");
    }
}

#[test]
fn match_guard_should_block_closures_only_at_depth_zero() {
    assert_eq!(
        body("fn main() { match v { Some(x) if y => z } }"),
        "(block (match v (arm (Some x) (if y) z)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if (y) => z } }"),
        "(block (match v (arm (Some x) (if y) z)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if a && b => c } }"),
        "(block (match v (arm (Some x) (if (&& a b)) c)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if xs.any(y => y > x) => 1 } }"),
        "(block (match v (arm (Some x) (if (call (. xs any) (closure (y) (> y x)))) 1)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if (y => y + 1).ok() => 2 } }"),
        "(block (match v (arm (Some x) (if (call (. (closure (y) (+ y 1)) ok))) 2)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if { let f = y => y; f(x) } => 3 } }"),
        "(block (match v (arm (Some x) (if (block (let f (closure (y) y)) (call f x))) 3)))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) => y => y + 1 } }"),
        "(block (match v (arm (Some x) (closure (y) (+ y 1)))))"
    );
    assert_eq!(
        body("fn main() { match v { Some(x) if match w { A => y => y } => 1 } }"),
        "(block (match v (arm (Some x) (if (match w (arm A (closure (y) y)))) 1)))"
    );
    assert_eq!(
        body("fn main() { match (x => x) { _ => 1 } }"),
        "(block (match (closure (x) x) (arm _ 1)))"
    );
    assert_eq!(
        parse_err("fn main() { match x => 1 }"),
        (Code::Expected, 1, 21)
    );
    assert_eq!(
        parse_err("fn main() { match v { Some(x) if _ => 0 } }").0,
        Code::UnderscoreValue
    );
}

#[test]
fn closure_body_should_clear_outer_labels_and_restore_outer_loops() {
    let f = first_fn("fn main() { outer: loop { let f = () => break outer } }");
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (break outer)))))))"
    );
    let StmtKind::Expr(Expr {
        kind: ExprKind::Loop { breaks, .. },
        ..
    }) = &f.body.stmts[0].kind
    else {
        panic!("expected a loop");
    };
    assert!(!breaks);

    let f = first_fn(
        "fn main() { outer: loop { let f = (outer: i64) => { loop { break outer + 1 } } } }",
    );
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure (outer: i64) (block (loop (block (break (+ outer 1))))))))))"
    );

    let f = first_fn("fn main() { outer: loop { let f = () => break outer() } }");
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (break (call outer))))))))"
    );

    let f = first_fn(
        "fn main() { outer: loop { let f = () => { let outer = 42\n loop { break outer + 1 } } } }",
    );
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (let outer 42) (loop (block (break (+ outer 1))))))))))"
    );

    let f = first_fn("fn main() { outer: loop { let f = () => continue outer } }");
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (continue :outer)))))))"
    );

    let f =
        first_fn("fn main() { outer: loop { let f = () => { inner: loop { break inner 1 } } } }");
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (loop :inner (block (break :inner 1)))))))))"
    );

    let f = first_fn(
        "fn main() { outer: loop { let f = () => { let g = () => break outer }; break outer 1 } }",
    );
    assert_eq!(
        f.body.to_string(),
        "(block (loop :outer (block (let f (closure () (block (let g (closure () (block (break outer))))))) (break :outer 1))))"
    );
    let StmtKind::Expr(Expr {
        kind: ExprKind::Loop { breaks, .. },
        ..
    }) = &f.body.stmts[0].kind
    else {
        panic!("expected a loop");
    };
    assert!(breaks);
}

#[test]
fn closure_body_should_forward_right_operand() {
    let else_src = "fn main() {\n    let f = x =>\n        if true { 1 }\n    else { 2 }\n}";
    let else_diag = parse_diagnostic(else_src);
    assert_eq!(else_diag.code(), Code::ElseOnNewLine);
    assert_eq!(line_col(else_src, else_diag.span().start()), (4, 5));
    assert_eq!(fix_edits(&else_diag), None);

    let jump_src = "fn main() {\n    if x => 1 ?? return {\n        f()\n    }\n}";
    let jump_diag = parse_diagnostic(jump_src);
    assert_eq!(jump_diag.code(), Code::Expected);
    assert_eq!(line_col(jump_src, jump_diag.span().start()), (2, 18));
    assert!(jump_diag.help().is_some());
}

#[test]
fn closure_follows_should_scan_nested_parens_linearly() {
    let steps = |n: usize| {
        let src = format!("fn main() {{ {}x{} }}", "(".repeat(n), ")".repeat(n));
        CLOSURE_SCANNED.set(0);
        let p = parsed(&src);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        CLOSURE_SCANNED.get()
    };
    assert!(steps(8) > 0, "closure_follows should count scanned tokens");
    crate::mir::tests::assert_near_linear_at(8, steps);

    let nested_closure = |n: usize| {
        let src = format!("fn main() {{ {}x => x{} }}", "(".repeat(n), ")".repeat(n));
        CLOSURE_SCANNED.set(0);
        let p = parsed(&src);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
        CLOSURE_SCANNED.get()
    };
    assert!(
        nested_closure(8) > 0,
        "closure_follows should count scanned tokens"
    );
    crate::mir::tests::assert_near_linear_at(8, nested_closure);
}

#[test]
fn closure_expr_should_pass_check_without_stage_two_gate() {
    let src = "fn main() {\n    let f = x => x + 1\n    let _ = f(1)\n}";
    let (program, ds) = crate::front_end::front_end(src);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
}

/// GIVEN `?.`, `? .`, and `?\n.` before a field or method call
/// WHEN the parser reads each expression
/// THEN all of them produce a safe field or method call node
#[test]
fn question_then_dot_should_read_as_one_operator() {
    for src in [
        "fn main() { read_file(p)?.len() }",
        "fn main() { read_file(p)? .len() }",
        "fn main() { read_file(p)?\n.len() }",
    ] {
        let f = first_fn(src);
        let [stmt] = f.body.stmts.as_slice() else {
            panic!("{src}: expected one statement");
        };
        let StmtKind::Expr(e) = &stmt.kind else {
            panic!("{src}: expected an expression statement");
        };
        match &e.kind {
            ExprKind::MethodCall { method, safe, .. } => {
                assert_eq!(method.name.as_str(), "len", "{src}");
                assert!(safe, "{src}: expected safe method call");
            }
            other => panic!("{src}: expected MethodCall, found {other:?}"),
        }
    }
    for src in ["fn main() { opt? .x }", "fn main() { opt?\n.x }"] {
        let f = first_fn(src);
        let [stmt] = f.body.stmts.as_slice() else {
            panic!("{src}: expected one statement");
        };
        let StmtKind::Expr(e) = &stmt.kind else {
            panic!("{src}: expected an expression statement");
        };
        match &e.kind {
            ExprKind::Field { name, safe, .. } => {
                assert_eq!(name.name.as_str(), "x", "{src}");
                assert!(safe, "{src}: expected safe field access");
            }
            other => panic!("{src}: expected Field, found {other:?}"),
        }
    }
}

/// GIVEN `x??` with nothing following on the line
/// WHEN the parser reads it
/// THEN it reports E0011 with help
#[test]
fn double_question_at_the_end_of_a_line_should_suggest_parentheses() {
    for (src, line, col) in [
        ("fn main() {\n    x??\n}\n", 3, 1),
        ("fn main() {\n    x??\n    let y = 1\n}\n", 3, 5),
        ("fn main() {\n    let a = (x??)\n}\n", 2, 17),
        ("fn main() {\n    x??;\n}\n", 2, 8),
    ] {
        let diag = parse_diagnostic(src);
        assert_eq!(diag.code(), Code::Expected, "{src}");
        assert_eq!(line_col(src, diag.span().start()), (line, col), "{src}");
        assert!(diag.help().is_some(), "{src}: expected help on E0011");
    }
}

/// GIVEN `fail "a: " + t` and `x ?? fail a ?? b`
/// WHEN the parser reads each expression
/// THEN `fail` takes the whole remaining expression as its operand
#[test]
fn fail_should_take_the_rest_of_the_expression() {
    use crate::ast::BinaryOp;

    let f = first_fn(r#"fn main() { fail "a: " + t }"#);
    let [StmtKind::Expr(e)] = f.body.stmts.iter().map(|s| &s.kind).collect::<Vec<_>>()[..] else {
        panic!("expected one expression statement");
    };
    let ExprKind::Fail { operand, .. } = &e.kind else {
        panic!("expected Fail, found {:?}", e.kind);
    };
    assert!(matches!(
        &operand.kind,
        ExprKind::Binary {
            op: BinaryOp::Add,
            lhs,
            rhs,
            ..
        } if matches!(&lhs.kind, ExprKind::Str(s) if s == "a: ")
            && matches!(&rhs.kind, ExprKind::Name(n) if n.as_str() == "t")
    ));

    let f = first_fn("fn main() { x ?? fail a ?? b }");
    let [StmtKind::Expr(e)] = f.body.stmts.iter().map(|s| &s.kind).collect::<Vec<_>>()[..] else {
        panic!("expected one expression statement");
    };
    let ExprKind::Coalesce { lhs, rhs, .. } = &e.kind else {
        panic!("expected Coalesce, found {:?}", e.kind);
    };
    assert!(matches!(&lhs.kind, ExprKind::Name(n) if n.as_str() == "x"));
    let ExprKind::Fail { operand, .. } = &rhs.kind else {
        panic!("expected Fail on rhs of `??`, found {:?}", rhs.kind);
    };
    assert!(matches!(
        &operand.kind,
        ExprKind::Coalesce { lhs, rhs, .. }
            if matches!(&lhs.kind, ExprKind::Name(n) if n.as_str() == "a")
                && matches!(&rhs.kind, ExprKind::Name(n) if n.as_str() == "b")
    ));
}

/// GIVEN `r?[0]` and `r?[0..1]`
/// WHEN the parser reads each expression
/// THEN postfix `?` binds inside the index or slice instead of starting a ternary
#[test]
fn postfix_index_and_slice_after_question_should_parse_as_try() {
    let f = first_fn("fn f(r: [i64] | string) -> i64 | string { r?[0] }");
    let [StmtKind::Expr(e)] = f.body.stmts.iter().map(|s| &s.kind).collect::<Vec<_>>()[..] else {
        panic!("expected one expression statement");
    };
    let ExprKind::Index { base, index } = &e.kind else {
        panic!("expected Index, found {:?}", e.kind);
    };
    assert!(
        matches!(&base.kind, ExprKind::Try { operand, .. } if matches!(&operand.kind, ExprKind::Name(n) if n.as_str() == "r")),
        "expected Try base, found {:?}",
        base.kind
    );
    assert!(matches!(
        &index.kind,
        ExprKind::Int {
            magnitude: Some(0),
            negative: None,
            ..
        }
    ));

    let f = first_fn("fn f(r: [i64] | string) -> [i64] | string { r?[0..1] }");
    let [StmtKind::Expr(e)] = f.body.stmts.iter().map(|s| &s.kind).collect::<Vec<_>>()[..] else {
        panic!("expected one expression statement");
    };
    let ExprKind::Index { base, index } = &e.kind else {
        panic!("expected Index, found {:?}", e.kind);
    };
    assert!(
        matches!(&base.kind, ExprKind::Try { operand, .. } if matches!(&operand.kind, ExprKind::Name(n) if n.as_str() == "r")),
        "expected Try base, found {:?}",
        base.kind
    );
    let ExprKind::Range(range) = &index.kind else {
        panic!("expected Range index, found {:?}", index.kind);
    };
    assert!(!range.inclusive);
    assert!(matches!(
        range.start.as_deref().map(|s| &s.kind),
        Some(ExprKind::Int {
            magnitude: Some(0),
            negative: None,
            ..
        })
    ));
    assert!(matches!(
        range.end.as_deref().map(|e| &e.kind),
        Some(ExprKind::Int {
            magnitude: Some(1),
            negative: None,
            ..
        })
    ));
}

/// GIVEN `start()?..end()?` and `start()?..=end()?`
/// WHEN the parser reads each expression
/// THEN `?` parses as postfix `Try` on the range bounds instead of `?.`
#[test]
fn postfix_question_before_range_should_parse_as_try_range() {
    for (src, inclusive) in [
        ("fn f() { start()?..end()? }", false),
        ("fn f() { start()?..=end()? }", true),
    ] {
        let f = first_fn(src);
        let [StmtKind::Expr(value)] = f.body.stmts.iter().map(|s| &s.kind).collect::<Vec<_>>()[..]
        else {
            panic!("expected one expression statement for {src}");
        };
        let ExprKind::Range(range) = &value.kind else {
            panic!("expected Range for {src}, found {:?}", value.kind);
        };
        assert_eq!(range.inclusive, inclusive, "{src}");
        assert!(
            matches!(
                range.start.as_deref().map(|e| &e.kind),
                Some(ExprKind::Try { .. })
            ),
            "expected Try start for {src}, found {:?}",
            range.start
        );
        assert!(
            matches!(
                range.end.as_deref().map(|e| &e.kind),
                Some(ExprKind::Try { .. })
            ),
            "expected Try end for {src}, found {:?}",
            range.end
        );
    }
}

// GIVEN `if` headers using `is` with a body brace, a nested braced pattern, and an open range
// WHEN the parser parses each program
// THEN the body brace stays the `if` body, the nested braced pattern reports E0123,
// and the open range reports E0011
#[test]
fn if_is_header_should_keep_body_brace_and_reject_nested_braced_pattern() {
    let ok_src =
        "enum S { Idle; Busy }\nfn main() {\n    let s = S.Idle\n    if s is Idle { print(1) }\n}";
    let parsed_ok = parsed(ok_src);
    assert!(
        parsed_ok.diagnostics.is_empty(),
        "{:?}",
        parsed_ok.diagnostics
    );

    let nested_src = "enum S { Idle; Busy }\nfn main() {\n    let s = S.Idle\n    if s is Some(Rect { w, h }) { print(1) }\n}";
    let nested_diag = parse_diagnostic(nested_src);
    assert_eq!(nested_diag.code(), Code::PatternForm);

    let range_src = "fn main() {\n    let x = 1\n    if x is 0.. { }\n}";
    let range_diag = parse_diagnostic(range_src);
    assert_eq!(range_diag.code(), Code::Expected);
}

#[test]
fn is_and_let_chain_parser_should_handle_parenthesized_compare_power_and_or() {
    let paren_cmp = parsed("fn main() { let _ = (1 < 2) is true }");
    assert!(
        paren_cmp.diagnostics.is_empty(),
        "{:?}",
        paren_cmp.diagnostics
    );

    let power_after_is = parsed("fn main() { let _ = 1 is 1 ** 2 }");
    assert!(
        power_after_is
            .diagnostics
            .iter()
            .any(|d| d.code() == Code::Expected),
        "{:?}",
        power_after_is.diagnostics
    );

    let or_then_let = parse_diagnostic("fn main() { if true || let a = None {} }");
    assert_eq!(or_then_let.code(), Code::LetChainOr);

    let or_plain = parsed("fn main() { if true || false {} }");
    assert!(
        or_plain.diagnostics.is_empty(),
        "{:?}",
        or_plain.diagnostics
    );

    let and_flatten = parsed("fn main() { if true && false && let a = None {} }");
    assert!(
        and_flatten.diagnostics.is_empty(),
        "{:?}",
        and_flatten.diagnostics
    );

    let dot_at_zero = parsed(".A");
    assert!(
        dot_at_zero
            .diagnostics
            .iter()
            .any(|d| d.code() == Code::Expected),
        "{:?}",
        dot_at_zero.diagnostics
    );
}
