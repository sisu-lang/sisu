//! Statement, jump, loop, `let`, and semicolon parser tests.

use super::*;
use crate::ast::{Block, ExprKind, Item, StmtKind};
use crate::diagnostic::explanations::{apply_fix, fix_edits};
use crate::diagnostic::{self, Code, Diagnostic};
use crate::source::line_col;

#[test]
fn typed_let_and_let_mut_should_parse() {
    assert_eq!(
        body("fn main() {\n    let x: i64 = 1\n    let mut y = 2\n}"),
        "(block (let x i64 1) (let mut y 2))"
    );
}

#[test]
fn return_without_value_before_brace_should_parse() {
    assert_eq!(body("fn main() { return }"), "(block (return))");
}

#[test]
fn return_with_value_should_parse() {
    assert_eq!(
        body("fn f() -> i64 {\n    return 1\n}"),
        "(block (return 1))"
    );
}

#[test]
fn break_and_continue_should_parse() {
    assert_eq!(
        body("fn main() {\n    while c {\n        break\n        continue\n    }\n}"),
        "(block (while c (block (break) (continue))))"
    );
}

#[test]
fn loop_should_parse_as_an_expression() {
    assert_eq!(expr("loop { }"), "(loop (block))");
    assert_eq!(expr("let x = loop { }"), "(let x (loop (block)))");
}

/// `break` takes a value only when the next token can start one.
#[test]
fn break_value_should_end_where_a_jump_ends() {
    for (src, printed) in [
        ("break 1", "(break 1)"),
        ("break -1", "(break -1)"),
        ("break\n f()", "(break)"),
        ("break; f()", "(break)"),
        ("break", "(break)"),
    ] {
        assert_eq!(expr(src), printed, "{src}");
    }
    // `,` ends the jump too, so the arm list, not a value, reports it; `E0011-break-arrow`
    // pins `=>`.
    assert_eq!(
        expr_err("match o { 1 => break, _ => x }"),
        (Code::FieldComma, 1, 33)
    );
    // Anything else starts a value, and a value that does not parse is the error.
    assert_eq!(expr_err("break 1 +"), (Code::Expected, 1, 23));
    // No `)` or `]` rows: one right after `break` would close a bracket opened outside the
    // enclosing `{`, which the lexer rejects before parsing.
}

#[test]
fn continue_should_take_no_value() {
    assert_eq!(expr_err("continue 1"), (Code::Expected, 1, 22));
}

/// A loop label prints after its loop's keyword, on each kind of loop and as a value.
#[test]
fn loop_labels_should_parse() {
    for (src, printed) in [
        ("outer: for x in xs { }", "(for :outer x xs (block))"),
        ("outer: while c { }", "(while :outer c (block))"),
        (
            "outer: while let y = o { }",
            "(while-let :outer y o (block))",
        ),
        ("rows: loop { }", "(loop :rows (block))"),
        ("let v = rows: loop { }", "(let v (loop :rows (block)))"),
        // The argument label comes first, so the second name labels the loop.
        (
            "Box(outer: rows: loop { })",
            "(call Box (: outer (loop :rows (block))))",
        ),
        (
            "match x { x => outer: loop { break outer } }",
            "(match x (arm x (loop :outer (block (break :outer)))))",
        ),
    ] {
        assert_eq!(expr(src), printed, "{src}");
    }
    // The lexer joins the line after `:`, so the label and its loop are one statement.
    assert_eq!(
        body("fn main() {\n    outer:\n    for x in xs { }\n}"),
        "(block (for :outer x xs (block)))"
    );
    // Before anything but `loop`, `while` or `for`, `name:` is no label, and the `:` is the
    // error it was before labels.
    assert_eq!(
        parse_err("fn main() {\n    x: i64 = 1\n}"),
        (Code::Expected, 2, 6)
    );
}

/// `name:` before `if`, `match` or `{` is E0145 wherever a labeled loop could stand: a
/// statement, the value of a `let` or an assignment, and an argument after its label. `_:`
/// before a loop is E0145 too, and its safe fix deletes it.
#[test]
fn labels_not_on_loops_should_be_rejected() {
    for (src, at) in [
        (
            "fn main() {\n    x = outer: if c { 1 } else { 2 }\n}",
            (2, 9),
        ),
        (
            "fn main() {\n    x += outer: match c { _ => 1 }\n}",
            (2, 10),
        ),
        ("fn main() {\n    f(n: outer: { 1 })\n}", (2, 10)),
    ] {
        assert_eq!(parse_err(src), (Code::LabelNotOnLoop, at.0, at.1), "{src}");
    }
    assert_eq!(
        fixed("fn main() {\n    _: while c { }\n}"),
        "fn main() {\n    while c { }\n}"
    );
    assert_eq!(
        parse_err("fn main() {\n    _: loop { }\n}"),
        (Code::LabelNotOnLoop, 2, 5)
    );
    // A `=` with no value after it is the missing value, not a loop label.
    assert_eq!(
        parse_err("fn main() {\n    let x =\n}"),
        (Code::Expected, 3, 1)
    );
}

/// After `break`, a name is the loop label only while a loop with that label is open around
/// the jump, its own header included; after `continue`, any name is.
#[test]
fn jump_labels_should_parse_each_labeled_form() {
    for (src, printed) in [
        (
            "outer: for x in xs { break outer -1 }",
            "(for :outer x xs (block (break :outer -1)))",
        ),
        (
            "for x in xs { break outer -1 }",
            "(for x xs (block (break (- outer 1))))",
        ),
        (
            "outer: for x in xs { continue outer }",
            "(for :outer x xs (block (continue :outer)))",
        ),
        (
            "for x in xs { continue outer }",
            "(for x xs (block (continue :outer)))",
        ),
        (
            "outer: while ok(loop { break outer - 1 }) { }",
            "(while :outer (call ok (loop (block (break :outer -1)))) (block))",
        ),
    ] {
        assert_eq!(expr(src), printed, "{src}");
    }
    // A label closes with its loop's body, so a sibling may take it again, and a jump after
    // both reads the name as a value.
    assert_eq!(
        body(
            "fn main() {\n    outer: loop { break outer }\n    outer: loop { break outer }\n    loop { break outer }\n}"
        ),
        "(block (loop :outer (block (break :outer))) (loop :outer (block (break :outer))) (loop (block (break outer))))"
    );
    // A `while` or `for` label, which a statement opens, closes after its body too.
    assert_eq!(
        body("fn main() {\n    outer: for x in xs { }\n    loop { break outer -1 }\n}"),
        "(block (for :outer x xs (block)) (loop (block (break (- outer 1)))))"
    );
}

/// GIVEN `return`, `break` and `continue` in the place of an operand
/// WHEN the parser reads them
/// THEN each is an expression, with its loop label and value, that `Display` prints as it
/// printed the statement
#[test]
fn jump_should_parse_as_an_operand() {
    for (src, printed) in [
        ("o ?? return 1", "(?? o (return 1))"),
        ("o ?? break", "(?? o (break))"),
        ("o ?? break outer", "(?? o (break outer))"),
        ("o ?? continue outer", "(?? o (continue :outer))"),
        ("f(return)", "(call f (return))"),
        ("(return)", "(return)"),
        (
            "outer: loop { o ?? break outer }",
            "(loop :outer (block (?? o (break :outer))))",
        ),
        (
            "outer: loop { o ?? break outer 2 }",
            "(loop :outer (block (?? o (break :outer 2))))",
        ),
        (
            "outer: loop { o ?? continue outer }",
            "(loop :outer (block (?? o (continue :outer))))",
        ),
    ] {
        assert_eq!(expr(src), printed, "{src}");
    }
    let function = first_fn("fn main() { outer: loop { o ?? break outer 2 } }");
    let StmtKind::Expr(Expr {
        kind: ExprKind::Loop { body, .. },
        ..
    }) = &function.body.stmts[0].kind
    else {
        panic!("a labeled loop should parse as a loop");
    };
    let StmtKind::Expr(Expr {
        kind: ExprKind::Coalesce { rhs, .. },
        ..
    }) = &body.stmts[0].kind
    else {
        panic!("`o ?? break outer 2` should parse as a coalesce");
    };
    assert!(
        matches!(
            &rhs.kind,
            ExprKind::Break { label: Some(label), value: Some(value), .. }
                if label.name.as_str() == "outer" && matches!(value.kind, ExprKind::Int { magnitude: Some(2), negative: None, .. })
        ),
        "{rhs:?}"
    );
    assert!(rhs.is_jump());
}

/// The `breaks` of the loops in `block`, outer loop first.
fn loop_breaks(block: &Block, found: &mut Vec<bool>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Expr(Expr {
                kind: ExprKind::Loop { body, breaks, .. },
                ..
            }) => {
                found.push(*breaks);
                loop_breaks(body, found);
            }
            StmtKind::While { body, .. } => loop_breaks(body, found),
            _ => {}
        }
    }
}

/// GIVEN a `loop` with a `break`, a `return` or a `continue` in its body, or in a loop in it
/// WHEN the parser reads it
/// THEN a `loop` records `breaks` only when a `break` leaves that loop
#[test]
fn a_loop_should_record_whether_a_break_leaves_it() {
    for (src, expected) in [
        ("loop { }", vec![false]),
        ("loop { break }", vec![true]),
        ("loop { return }", vec![false]),
        ("loop { loop { break } }", vec![false, true]),
        ("outer: loop { loop { break outer } }", vec![true, false]),
        ("loop { while c { break } }", vec![false]),
        ("loop { continue }", vec![false]),
    ] {
        let function = first_fn(&format!("fn main() {{ {src} }}"));
        let mut found = Vec::new();
        loop_breaks(&function.body, &mut found);
        assert_eq!(found, expected, "{src}");
    }
}

/// GIVEN `a ?? return b ?? c`
/// WHEN the parser reads it
/// THEN `return` takes `b ?? c`, everything to its right
#[test]
fn return_should_take_everything_to_its_right() {
    assert_eq!(expr("a ?? return b ?? c"), "(?? a (return (?? b c)))");
}

/// GIVEN a `return` before each token that ends a jump
/// WHEN the parser reads it
/// THEN the `return` takes no value
#[test]
fn jump_with_no_value_should_end_at_jump_ends() {
    for (src, printed) in [
        ("fn main() {\n    return\n}", "(block (return))"),
        ("fn main() { return; 1 }", "(block (return) 1)"),
        ("fn main() { return }", "(block (return))"),
        ("fn main() { f(return, 1) }", "(block (call f (return) 1))"),
        ("fn main() { [return] }", "(block (array (return)))"),
        ("fn main() { f(return) }", "(block (call f (return)))"),
        (
            "fn main() { match x { _ if return => 1 } }",
            "(block (match x (arm _ (if (return)) 1)))",
        ),
    ] {
        assert_eq!(body(src), printed, "{src}");
    }
    // An `else` and the end of the file cannot sit inside a block, so the parser starts at
    // the `return`.
    for src in ["return else", "return"] {
        parser_at(src, 0, |p| {
            let stmt = p.stmt().expect("the statement should parse");
            assert!(
                matches!(
                    stmt.kind,
                    StmtKind::Expr(Expr {
                        kind: ExprKind::Return { value: None, .. },
                        ..
                    })
                ),
                "{src}"
            );
        });
    }
}

/// GIVEN a `return`, `break` or `continue` before each token of an interpolation that can
/// follow an expression
/// WHEN the parser reads it
/// THEN the jump takes no value
#[test]
fn jump_with_no_value_should_end_at_an_interpolation_part() {
    for (src, printed) in [
        (
            r#"print("{o ?? return}")"#,
            r"(call print (interp (?? o (return))))",
        ),
        (
            r#"print("{o ?? break}")"#,
            r"(call print (interp (?? o (break))))",
        ),
        (
            r#"print("{o ?? continue}")"#,
            r"(call print (interp (?? o (continue))))",
        ),
        (
            r#"print("{o ?? return}-{o ?? break}")"#,
            r#"(call print (interp (?? o (return)) "-" (?? o (break))))"#,
        ),
        (
            r#"print("{o ?? return:>4}")"#,
            r#"(call print (interp (fmt (?? o (return)) ">4")))"#,
        ),
        (
            r#"print("{o ?? break 1}")"#,
            r"(call print (interp (?? o (break 1))))",
        ),
    ] {
        assert_eq!(expr(src), printed, "{src}");
    }
}

/// GIVEN a `return` or `break` with the deepest parenthesized value that parses (254 pairs after
/// `return`, 252 after `break` in `loop`)
/// WHEN the parser reads it, and again with one pair more
/// THEN the first parses, and the second is E0071 at the `1` inside the parentheses
/// AND a `return` operand that deep is E0071, not a crash
#[test]
fn jump_statement_should_keep_its_depth_budget() {
    let source = |pairs: usize, head: &str, tail: &str| {
        format!(
            "fn main() {{ {head}{}1{}{tail} }}",
            "(".repeat(pairs),
            ")".repeat(pairs)
        )
    };
    // The code and the column of the first error.
    let first = |src: &str| {
        parsed(src)
            .diagnostics
            .first()
            .map(|d| (d.code(), line_col(src, d.span().start()).1))
    };
    // The parser recurses as deep as the limit allows, which the compiler's own stack holds.
    let found = std::thread::Builder::new()
        .stack_size(crate::STACK_SIZE)
        .spawn(move || {
            let statements = |extra: usize| {
                [
                    first(&source(254 + extra, "return ", "")),
                    first(&source(252 + extra, "loop { break ", " }")),
                ]
            };
            let operand = first(&source(254, "f(return ", ")")).map(|(code, _)| code);
            (statements(0), statements(1), operand)
        })
        .expect("the thread should start")
        .join()
        .expect("the parse should not overflow the stack");
    let too_deep = Code::NestingTooDeep;
    assert_eq!(
        found,
        (
            [None, None],
            [Some((too_deep, 275)), Some((too_deep, 279))],
            Some(too_deep)
        )
    );
}

/// GIVEN a function with the jump statements `return`, `return x`, `break`, `break l 1` and
/// `continue l`
/// WHEN the tree is printed
/// THEN the text is the text of the tree at the branch base, where they were statements
#[test]
fn jump_statement_should_print_as_today() {
    let src = "fn f(x: i64) -> i64 {\n    l: loop {\n        return\n        return x\n        break\n        break l 1\n        continue l\n        break 1\n        continue\n    }\n}";
    assert_eq!(
        program(src),
        "(fn f ((x i64)) i64 (block (loop :l (block (return) (return x) (break) (break :l 1) (continue :l) (break 1) (continue)))))"
    );
}

/// GIVEN `return x = 5`
/// WHEN the parser reads it
/// THEN the error is E0011 at the `=`, as it was when `return` was a statement only
#[test]
fn jump_before_eq_should_keep_its_error() {
    assert_eq!(expr_err("return x = 5"), (Code::Expected, 1, 22));
}

/// GIVEN each header kind (`if`, `if let`, `else if`, `while`, `while let`, `for`, `match`)
/// ending in valueless `return` or `break` before `{`
/// WHEN the parser reads it
/// THEN the error is E0011 at the jump, not after the body
/// AND the error suggests `( )`, except for `break` in a loop header (E0082) or outside every
/// loop (E0038)
/// AND a `continue`, which takes no value, and the same header with the jump in `( )` parse
#[test]
fn jump_that_takes_a_header_block_should_be_reported_at_the_jump() {
    let body = "{\n        f()\n    }";
    let rows = [
        ("if o ?? return", 13, true),
        ("if let Some(x) = o ?? return", 27, true),
        ("if c { f() } else if o ?? break", 31, false),
        ("while o ?? return", 16, true),
        ("while o ?? break", 16, false),
        ("while let Some(x) = o ?? break", 30, false),
        ("while let Some(x) = o ?? return", 30, true),
        ("for x in xs ?? return", 20, true),
        ("for x in xs ?? break", 20, false),
        ("for x in 0..n ?? break", 22, false),
        ("outer: while o ?? break outer", 23, false),
        ("match o ?? return", 16, true),
        ("match o ?? break", 16, false),
    ];
    for (header, column, help) in rows {
        let src = format!("fn main() {{\n    {header} {body}\n}}");
        assert_eq!(parse_err(&src), (Code::Expected, 2, column), "{src}");
        let found = parse_diagnostic(&src).help().is_some();
        assert_eq!(found, help, "{src}");
    }
    // A `match` has arms, not statements, in its body.
    let arms = "fn main() {\n    match o ?? return {\n        _ => f()\n    }\n}";
    assert_eq!(parse_err(arms), (Code::Expected, 2, 16));
    for header in [
        "while o ?? continue",
        "while o ?? continue outer",
        "for x in xs ?? continue",
        "if (o ?? return)",
        "for x in (xs ?? return)",
        "while (o ?? break)",
    ] {
        let src = format!("fn main() {{\n    {header} {body}\n}}");
        assert!(parsed(&src).diagnostics.is_empty(), "{src}");
    }
    assert_eq!(
        parsed("fn main() {\n    match (o ?? return) {\n        _ => f()\n    }\n}").diagnostics,
        Vec::new(),
    );
}

/// GIVEN a `match` header with a `return` or `break` whose value fails without starting with
/// `{`, or with `{` inside a bracket
/// WHEN the parser reads it
/// THEN the error is the plain one of the value, not the error of a jump that took the block
#[test]
fn jump_value_error_should_stay_plain_when_the_jump_took_no_block() {
    for jump in ["return", "break"] {
        // The value starts with `+`, not `{`, and the `{` after it is a block.
        let plus = format!("fn main() {{\n    match {jump} + {{\n        _ => f()\n    }}\n}}");
        // The `(` is open at the jump, so the block is inside it.
        let bracket = format!(
            "fn main() {{\n    match ({jump} {{\n        _\n    }}) {{\n        _ => f()\n    }}\n}}"
        );
        for (src, code, line) in [
            (plus, Code::Expected, 2),
            (bracket, Code::UnderscoreValue, 3),
        ] {
            let diagnostic = parse_diagnostic(&src);
            let (found, at, _) = parse_err(&src);
            assert_eq!((found, at), (code, line), "{src}");
            assert!(diagnostic.help().is_none(), "{src}");
        }
    }
}

#[test]
fn while_loop_should_parse() {
    assert_eq!(
        body("fn main() {\n    while c { f() }\n}"),
        "(block (while c (block (call f))))"
    );
}

#[test]
fn else_if_chain_should_parse() {
    assert_eq!(
        body("fn main() { if a { 1 } else if b { 2 } else { 3 } }"),
        "(block (if a (block 1) (block (if b (block 2) (block 3)))))"
    );
}

#[test]
fn multiline_call_args_should_parse() {
    assert_eq!(
        body("fn main() {\n    f(1,\n      2)\n}"),
        "(block (call f 1 2))"
    );
}

#[test]
fn else_on_new_line_should_offer_a_fix() {
    // After an `if` or `if let` without `else`, the gap after the `}` becomes one space.
    for (src, position, gap) in [
        (
            "fn main() {\n    if a {\n    }\n    else {\n    }\n}",
            (4, 5),
            (28, 33),
        ),
        (
            "fn main() {\n    if let n = x {\n    }\n    else {\n    }\n}",
            (4, 5),
            (36, 41),
        ),
        (
            "fn main() {\n    if a {}\n    else if b {}\n}",
            (3, 5),
            (23, 28),
        ),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::ElseOnNewLine, "{src}");
        assert_eq!(line_col(src, d.span().start()), position, "{src}");
        assert_eq!(
            fix_edits(&d),
            Some((true, vec![(gap.0, gap.1, " ".to_string())])),
            "{src}"
        );
    }
}

#[test]
fn safe_else_fix_should_remove_the_error() {
    let src = "fn main() {\n    if let n = x {\n        print(n)\n    }\n    else if b {\n        print(2)\n    }\n}\n";
    let result = fixed(src);
    assert_eq!(
        result,
        "fn main() {\n    if let n = x {\n        print(n)\n    } else if b {\n        print(2)\n    }\n}\n"
    );
    parse_ok(&result);
}

#[test]
fn else_on_new_line_should_be_unsafe_over_a_comment() {
    // The join would delete the comment.
    let src = "fn main() {\n    if a {\n    } // done\n    else {\n    }\n}";
    let d = parse_diagnostic(src);
    assert_eq!(
        (d.code(), line_col(src, d.span().start())),
        (Code::ElseOnNewLine, (4, 5))
    );
    assert!(fix_edits(&d).is_some_and(|(safe, _)| !safe));
}

#[test]
fn else_on_new_line_should_have_no_fix_after_anything_else() {
    for src in [
        // A loop's `}` cannot take an `else`.
        "fn main() {\n    while a {\n    }\n    else {\n    }\n}",
        // The `if` already has its `else`.
        "fn main() {\n    if a {\n    } else {\n    }\n    else {\n    }\n}",
        "fn main() {\n    if a {\n    } else if b {\n    }\n    else {\n    }\n}",
        // Nothing before it.
        "fn main() {\n    else {\n    }\n}",
        "fn main() {\n    print(1)\n    else {\n    }\n}",
        // The `else` has no block to open.
        "fn main() {\n    if a {\n    }\n    else b\n}",
        // The `else` belongs to the `if` inside the `let`: the `if` wording, with no join.
        "fn main() {\n    let x = if a { 1 }\n    else { 2 }\n}",
        "fn main() {\n    let x = if a { 1 } else if b { 2 }\n    else { 3 }\n}",
        // A `let` value that ends in `}` would read the joined `else` as its own (E0173).
        "fn main() {\n    let x = { 1 }\n    else {\n    }\n}",
        // A typed `let` whose value ends in an `if` without `else`: the `else` is the `if`'s.
        // (A typed `let` with another value reports its type: E0011.)
        "fn main() {\n    let x: i64 = if a { 1 }\n    else { 2 }\n}",
        "fn main() {\n    let mut x: i64 = if a { 1 }\n    else { 2 }\n}",
        // A `let ... else` has no `else if`.
        "fn main() {\n    let x = o\n    else if a {\n    }\n}",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::ElseOnNewLine, "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
}

#[test]
fn else_on_new_line_after_a_let_should_join_it_to_the_value() {
    // The gap from the end of the value to the `else` becomes one space.
    for src in [
        "fn main() {\n    let x = o\n    else { return }\n}",
        "fn main() {\n    let mut x = o\n    else { return }\n}",
        "fn main() {\n    let Some(x) = o\n    else { return }\n}",
        "fn main() {\n    let E.A = o\n    else { return }\n}",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::ElseOnNewLine, "{src}");
        let else_at = src.find("else").expect("the source should hold an `else`");
        assert_eq!(d.span().start(), else_at, "{src}");
        let gap = src.find("= o").expect("the source should hold the value") + 3;
        assert_eq!(
            fix_edits(&d),
            Some((true, vec![(gap, else_at, " ".to_string())])),
            "{src}"
        );
    }
}

#[test]
fn else_on_new_line_after_a_let_should_not_join_over_a_comment() {
    for src in [
        "fn main() {\n    let x = o // c\n    else { return }\n}",
        "fn main() {\n    let x = o\n    // c\n    else { return }\n}",
        "fn main() {\n    let E.A = o // c\n    else { return }\n}",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::ElseOnNewLine, "{src}");
        assert!(fix_edits(&d).is_some_and(|(safe, _)| !safe), "{src}");
    }
}

#[test]
fn two_statements_on_one_line_should_be_rejected() {
    assert_eq!(
        parse_err("fn main() { let x = 1 2 }"),
        (Code::Expected, 1, 23)
    );
}

#[test]
fn block_statement_should_parse() {
    for (src, line, col) in [
        ("fn main() {\n    { 1 }\n}", 2, 5),
        ("fn main() {\n    if c { {1} }\n}", 2, 12),
    ] {
        assert_eq!(parse_err(src), (Code::BlockAsStatement, line, col), "{src}");
    }
}

#[test]
fn compound_assignment_spans_should_cover_statement() {
    let tree = first_fn("fn main() { x += 1 }");
    let stmt = &tree.body.stmts[0];
    assert_eq!(stmt.span, Span::new(12, 18));
    assert!(
        matches!(stmt.kind, StmtKind::CompoundAssign { .. }),
        "{stmt}"
    );
}

#[test]
fn assignment_through_safe_access_should_parse() {
    for src in [
        "a?.b = 1",
        "a?.b.c = 1",
        "a?.b += 1",
        "a?.m().c = 1",
        "a?.b.m().c = 1",
        "xs?.items[0].f = 1",
        "xs?.items[0].f += 1",
        "xs?.a[0] = 1",
    ] {
        parse_ok(&format!("fn main() {{ {src} }}"));
    }
}

#[test]
fn assigning_to_self_should_be_rejected() {
    for src in ["self = 1", "self += 1"] {
        let full = format!("fn main() {{ {src} }}");
        assert_eq!(parse_err(&full), (Code::AssignToSelf, 1, 13), "{src}");
        let span = parse_diagnostic(&full).span();
        assert_eq!(span.end() - span.start(), 4, "{src}");
    }
}

#[test]
fn assigning_to_expression_should_be_rejected() {
    for src in ["1 + 2 = 3", "f()[0] = 1"] {
        assert_eq!(expr_err(src), (Code::AssignToExpression, 1, 13), "{src}");
    }
}

#[test]
fn const_statement_fix_should_leave_a_let_that_parses() {
    for (src, want) in [
        ("fn f() { const C = 1 }", "fn f() { let C = 1 }"),
        ("fn f() { const mut C = 1 }", "fn f() { let mut C = 1 }"),
        ("fn f() { const _: u8 = 1 }", "fn f() { let _: u8 = 1 }"),
    ] {
        let fixed = fixed(src);
        assert_eq!(fixed, want);
        assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed}");
    }
}

#[test]
fn underscore_should_bind_after_let_and_for() {
    for src in [
        "fn main() { let _ = 1 }",
        "fn main() { let _: i64 = 1 }",
        "fn main() { for _ in 0..3 {} }",
        "fn main() { for _ in xs {} }",
    ] {
        assert!(parsed(src).diagnostics.is_empty(), "{src}");
    }
}

#[test]
fn mut_on_underscore_fix_should_leave_a_let_that_parses() {
    for (src, want) in [
        ("fn main() { let mut _ = 1 }", "fn main() { let _ = 1 }"),
        (
            "fn main() { let mut _: i64 = 1 }",
            "fn main() { let _: i64 = 1 }",
        ),
    ] {
        let fixed = fixed(src);
        assert_eq!(fixed, want);
        assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed}");
    }
    // A `let` that does not parse, or does not end its line, reports its own error first and
    // offers no fix: applying one would leave the same error behind.
    assert_eq!(
        parse_err("fn main() { let mut _ }"),
        (Code::Expected, 1, 23)
    );
    assert_eq!(
        parse_err("fn main() { let mut _ = 1 2 }"),
        (Code::Expected, 1, 27)
    );
    // The fixed source reports the same error, four columns (`mut `) earlier.
    assert_eq!(
        parse_err("fn main() { let _ = 1 2 }"),
        (Code::Expected, 1, 23)
    );
}

#[test]
fn assigning_to_underscore_should_offer_let_only_when_value_parses() {
    for (src, want) in [
        ("fn main() { _ = f() }", "fn main() { let _ = f() }"),
        ("fn main() {\n    _ = 1\n}", "fn main() {\n    let _ = 1\n}"),
    ] {
        let fixed = fixed(src);
        assert_eq!(fixed, want);
        assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed}");
    }
    for src in [
        "fn main() { _ += 1 }",
        "fn main() { _[0] = 1 }",
        "fn main() { _ == 1 }",
        "fn main() { _ = 1 2 }",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::UnderscoreValue, "{src}");
        assert!(fix_edits(&d).is_none(), "{src}");
    }
    // The value's own error comes first.
    assert_eq!(parse_err("fn main() { _ = 1 + }"), (Code::Expected, 1, 21));
}

#[test]
fn assign_to_method_call_should_be_rejected() {
    assert_eq!(expr_err("t.m() = 1"), (Code::AssignToExpression, 1, 13));
}

#[test]
fn if_let_chain_should_parse() {
    assert_eq!(
        body("fn main() { if let n = node { a } else if let m = other { b } else { c } }"),
        "(block (if-let n node (block a) (block (if-let m other (block b) (block c)))))"
    );
    assert_eq!(
        body("fn main() { if let n = node { a } }"),
        "(block (if-let n node (block a)))"
    );
    assert_eq!(
        body("fn main() { if let n = node { a } else if c { b } }"),
        "(block (if-let n node (block a) (block (if c (block b)))))"
    );
}

#[test]
fn while_let_should_parse() {
    assert_eq!(
        body("fn main() { while let n = node { f(n) } }"),
        "(block (while-let n node (block (call f n))))"
    );
}

/// Each form of `let ... else` reads the pattern as `if let` does.
#[test]
fn let_else_should_parse_each_form() {
    let rows = [
        (
            "let v = o else { return }",
            "(let-else v o (block (return)))",
        ),
        (
            "let _ = o else { return }",
            "(let-else _ o (block (return)))",
        ),
        (
            "let mut n = o else { return }",
            "(let-else mut n o (block (return)))",
        ),
        (
            "let Circle(r) = s else { return 0.0 }",
            "(let-else (Circle r) s (block (return 0.0)))",
        ),
        (
            "let Circle(r) | Square(r) = s else { return 0.0 }",
            "(let-else (| (Circle r) (Square r)) s (block (return 0.0)))",
        ),
        (
            "let None = o else { return }",
            "(let-else None o (block (return)))",
        ),
        (
            "let Shape.Dot = s else { return 0 }",
            "(let-else Shape.Dot s (block (return 0)))",
        ),
        (
            "let Option.None = o else { return }",
            "(let-else Option.None o (block (return)))",
        ),
        (
            "let Shape.Dot | Shape.Line = s else { return 0 }",
            "(let-else (| Shape.Dot Shape.Line) s (block (return 0)))",
        ),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

/// The `}` rule looks at the last token of the value, and only there: `)` and `]` end values
/// that hold a block.
#[test]
fn let_else_brace_rule_should_look_only_at_the_last_token() {
    for src in [
        "let v = f(if c { a } else { b }) else { return }",
        "let v = xs[{ 0 }] else { return }",
    ] {
        assert!(expr(src).starts_with("(let-else v "), "{src}");
    }
    for (src, col) in [
        ("let v = o ?? { p } else { return }", 21),
        ("let Some(v) = match k { _ => o } else { return }", 27),
        ("let v = { o } else { return }", 21),
        ("let v = loop { break o } else { return }", 21),
    ] {
        assert_eq!(
            expr_err(src),
            (Code::LetElseValueEndsInBrace, 1, col),
            "{src}"
        );
    }
    let d = parse_diagnostic("fn main() {\n    let v = o ?? { p } else { return }\n}");
    assert_eq!(
        fix_edits(&d).map(|(safe, edits)| (safe, edits.len())),
        Some((true, 2))
    );
    assert_eq!(
        fixed("fn main() {\n    let v = o ?? { p } else { return }\n}"),
        "fn main() {\n    let v = (o ?? { p }) else { return }\n}"
    );
}

/// A jump with no value stops before `else`, so it is the value's last operand.
#[test]
fn let_else_should_follow_a_jump_with_no_value() {
    assert_eq!(
        expr("let v = o ?? return else { return }"),
        "(let-else v (?? o (return)) (block (return)))"
    );
    assert_eq!(
        expr("let v = o ?? break else { break }"),
        "(let-else v (?? o (break)) (block (break)))"
    );
}

/// A `let` with no `else` and a name parses as it did before let-else; the errors of the other
/// forms keep the base text, code and position.
#[test]
fn let_without_else_should_parse_as_today() {
    for src in [
        "let x = 1",
        "let x: i64 = 1",
        "let _ = f()",
        "let mut x = 1",
        "let x = if c { 1 } else { return 0 }",
    ] {
        assert!(expr(src).starts_with("(let "), "{src}");
    }
    for (src, code, col) in [
        ("let = 1", Code::Expected, 17),
        ("let loop = 1", Code::Expected, 17),
        ("let p.x = 5", Code::Expected, 18),
        ("let mut p.x = 5", Code::Expected, 22),
        ("let Shape.Dot = s", Code::Expected, 22),
        // A value that fails to parse is no reason to hide the `.`: no `else` can follow it.
        ("let Shape.Dot = 1 +", Code::Expected, 22),
        ("let p.x = 1 + * 2", Code::Expected, 18),
        ("let Shape.Dot =", Code::Expected, 22),
        ("let Option.None = 1 +", Code::Expected, 23),
        (
            "let Shape.Dot = if c { 1 } else { 2 } +",
            Code::Expected,
            22,
        ),
    ] {
        assert_eq!(expr_err(src), (code, 1, col), "{src}");
    }
    // The `else` that follows makes it a `let ... else` with a bad value: the value's error.
    for (src, col) in [
        ("let Shape.Dot = mk(1 +) else { return }", 35),
        ("let Shape.Dot = s + else { return }", 33),
        ("let Option.None = o. else { return }", 34),
        (
            "let Shape.Dot = if c { 1 + } else { 2 } else { return }",
            40,
        ),
        ("let Shape.Dot = f({ 1 + }) else { return }", 37),
    ] {
        assert_eq!(expr_err(src), (Code::Expected, 1, col), "{src}");
    }
    // An `else` on the next line, or in another statement, is no part of the `let`.
    for src in [
        "fn main() {\n    let Shape.Dot = (1 +)\n    else { return }\n}",
        "fn main() {\n    let Shape.Dot = (1 +); if c { 1 } else { 2 }\n}",
    ] {
        assert_eq!(parse_err(src), (Code::Expected, 2, 14), "{src}");
    }
}

/// GIVEN a typed `let ... else` (name, `mut`, `_`, pattern, or qualified) with `else` on the
/// same or next line
/// WHEN the parser reads it
/// THEN the error is E0011 at the `: type`, with one fix that removes it
/// AND the fix is unsafe: the parser stops at the type, so the fixed source can still fail
/// AND the fix also joins an `else` on a later line to the value, when an edit can
/// AND the fixed source has the errors in `after`
/// AND a `let` with a type and no `else`, and a `const`, report nothing
#[test]
fn let_else_with_a_type_should_be_reported_at_the_type() {
    // The columns: the `let`, the text of the type with its colon, and the codes that the
    // fixed source reports.
    let rows = [
        ("let w: i64 = o else { return }", ": i64", vec![]),
        ("let mut w: i64 = o else { return }", ": i64", vec![]),
        ("let _: i64 = o else { return }", ": i64", vec![]),
        ("let Some(w): i64? = o else { return }", ": i64?", vec![]),
        ("let Shape.Sq: Shape = e else { return }", ": Shape", vec![]),
        // The fix joins the `else` to the value, so that the fixed source has no E0006: two
        // edits. The gap can hold a comment or a blank line.
        ("let w: i64 = o\n    else { return }", ": i64", vec![]),
        (
            "let Some(w): i64? = o\n    else { return }",
            ": i64?",
            vec![],
        ),
        (
            "let w: i64 = o\n    // why\n    else { return }",
            ": i64",
            vec![],
        ),
        ("let w: i64 = o\n\n    else { return }", ": i64", vec![]),
        // No edit can repair these: the fixed source has the `else` on its own line, which is
        // E0006, and the fix has one edit.
        (
            "let x: i64 = { 1 }\n    else { return }",
            ": i64",
            vec![Code::ElseOnNewLine],
        ),
        (
            "let w: i64 = o\n    else return",
            ": i64",
            vec![Code::ElseOnNewLine],
        ),
        // Controls: an `else` on the line already, and no `=`, give one edit.
        (
            "let Some(w): i64? = o else return\n    else { x }",
            ": i64?",
            vec![Code::Expected],
        ),
        (
            "let Some(w): i64?\n    else { return }",
            ": i64?",
            vec![Code::Expected],
        ),
        // The span of the type covers a `( )`, and a `>` that a `>=` closes.
        ("let w: (i64) = o else { return }", ": (i64)", vec![]),
        ("let w: (i64) = o\n    else { return }", ": (i64)", vec![]),
        ("let w: Box<i64>= o else { return }", ": Box<i64>", vec![]),
        ("let Some(w): (i64) = o else { return }", ": (i64)", vec![]),
        (
            "let Some(w): Box<i64>= o else { return }",
            ": Box<i64>",
            vec![],
        ),
        // A pattern with no `else` reports the type first. Then the checker, not the parser,
        // reports the pattern (E0174).
        ("let Some(w): i64? = o", ": i64?", vec![]),
        // The type comes first: the `mut` is reported once the type is gone.
        (
            "let mut _: i64 = o else { return }",
            ": i64",
            vec![Code::MutOnUnderscore],
        ),
        // The rest of the statement has an error that the parser has not read yet.
        (
            "let x: i64 = { 1 } else { return }",
            ": i64",
            vec![Code::LetElseValueEndsInBrace],
        ),
        (
            "let x: i64 = if c { 1 } else { 2 } else { return }",
            ": i64",
            vec![Code::LetElseValueEndsInBrace],
        ),
        (
            "let Some(w): i64 = { 1 } else { return }",
            ": i64",
            vec![Code::LetElseValueEndsInBrace],
        ),
        ("let x: i64 = o else", ": i64", vec![Code::Expected]),
        ("let x: i64 = o else return", ": i64", vec![Code::Expected]),
        (
            "let x: i64 = o else { return } x",
            ": i64",
            vec![Code::Expected],
        ),
    ];
    for (line, ty, after) in rows {
        let src = format!("fn main() {{\n    {line}\n}}");
        let d = parse_diagnostic(&src);
        let at = d.span();
        assert_eq!(&src[at.start()..at.end()], ty, "{src}");
        assert_eq!(d.fixes().len(), 1, "{src}");
        let (safe, edits) = fix_edits(&d).expect("the error has a fix");
        assert!(!safe, "{src}");
        // A fix that joins an `else` on a later line has two edits. Each row with a line
        // break and no error after the fix is such a row.
        let joins = line.contains('\n') && after.is_empty();
        assert_eq!(edits.len(), if joins { 2 } else { 1 }, "{src}");
        let fixed = apply_fix(&src, &d);
        let found: Vec<_> = parsed(&fixed)
            .diagnostics
            .iter()
            .map(Diagnostic::code)
            .collect();
        assert_eq!(found, after, "{fixed}");
    }
    for src in [
        "fn main() {\n    let w: i64 = o\n}",
        "const C: i64 = 1\nfn main() {}",
    ] {
        assert!(parsed(src).diagnostics.is_empty(), "{src}");
    }
}

/// GIVEN a qualified `let`, as `let a.b`, with a type and no `else` on its line or the next
/// WHEN the parser reads it
/// THEN the first mistake is the `.`: E0011 "expected `=`, found `.`", as for a `let` with a
/// name and no type
/// AND with an `else` on the line, the error is the type; with one on the next line, it is
/// the type too, and its fix joins the `else`
#[test]
fn qualified_let_with_a_type_and_no_else_should_report_the_dot() {
    for (line, col) in [
        ("let a.b: i64 = 5", 10),
        ("let a.b: = 5", 10),
        ("let a.b: i64", 10),
        ("let Shape.Sq: Shape = e", 14),
        ("let mut a.b: i64 = 5", 14),
    ] {
        let src = format!("fn main() {{\n    {line}\n}}");
        assert_eq!(parse_err(&src), (Code::Expected, 2, col), "{src}");
    }
    for (line, after) in [
        ("let Shape.Sq: Shape = e else { return }", vec![]),
        ("let Shape.Sq: Shape = e\n    else { return }", vec![]),
    ] {
        let src = format!("fn main() {{\n    {line}\n}}");
        let d = parse_diagnostic(&src);
        assert_eq!(&src[d.span().start()..d.span().end()], ": Shape", "{src}");
        let fixed = apply_fix(&src, &d);
        let found: Vec<_> = parsed(&fixed)
            .diagnostics
            .iter()
            .map(Diagnostic::code)
            .collect();
        assert_eq!(found, after, "{fixed}");
    }
    let src = "fn main() {\n    let Shape.Sq: Shape = e\n    else { return }\n}";
    assert_eq!(
        apply_fix(src, &parse_diagnostic(src)),
        "fn main() {\n    let Shape.Sq = e else { return }\n}"
    );
}

/// GIVEN a typed `let ... else` with CRLF line endings and the `else` on the next line
/// WHEN the fix is applied
/// THEN the fixed source parses with no error
/// AND it holds no `\r` that a `\n` does not follow
#[test]
fn a_let_type_fix_should_join_across_crlf() {
    let src = "fn main() {\r\n    let w: i64 = o\r\n    else { return }\r\n}";
    let fixed = apply_fix(src, &parse_diagnostic(src));
    assert_eq!(fixed, "fn main() {\r\n    let w = o else { return }\r\n}");
    assert!(parsed(&fixed).diagnostics.is_empty(), "{fixed:?}");
    assert!(!fixed.replace("\r\n", "").contains('\r'), "{fixed:?}");
}

/// A pattern that is not a name and has no `else` is no parse error: the parser keeps it as
/// a `let ... else` with no block, and the checker reports it by the value's type.
#[test]
fn let_pattern_without_else_should_be_kept_with_no_report() {
    let src = "fn main() {\n    let Some(v) = o\n    print(v)\n}";
    let parsed = parsed(src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert!(parsed.checkable);
    assert_eq!(parsed.program.broken, []);
    let [Item::Function(main)] = parsed.program.items.as_slice() else {
        panic!("expected `main` alone, found {:?}", parsed.program.items);
    };
    assert!(
        matches!(
            main.body.stmts.first().map(|s| &s.kind),
            Some(StmtKind::LetElse {
                else_block: None,
                ..
            })
        ),
        "the first statement should be a `let ... else` with no block"
    );
}

/// `let mut` before a pattern that is not a name is E0011 at the `mut`; a qualified variant
/// with no payload keeps the error of `let mut p.x`.
#[test]
fn let_mut_before_a_pattern_should_be_an_error_at_mut() {
    for src in [
        "let mut Some(v) = o else { return }",
        "let mut None = o else { return }",
        "let mut 1 = o else { return }",
        "let mut A(v) | B(v) = o else { return }",
    ] {
        assert_eq!(expr_err(src), (Code::Expected, 1, 17), "{src}");
    }
    assert_eq!(
        expr_err("let mut Shape.Dot = s else { return }"),
        (Code::Expected, 1, 26)
    );
    assert_eq!(
        expr_err("let mut _ = o else { return }"),
        (Code::MutOnUnderscore, 1, 21)
    );
}

#[test]
fn for_loops_should_parse() {
    let rows = [
        ("for x in xs {}", "(for x xs (block))"),
        ("for i in 2..n + 1 {}", "(for i (.. 2 (+ n 1)) (block))"),
        (
            "for i in 0..xs.len() {}",
            "(for i (.. 0 (call (. xs len))) (block))",
        ),
        (
            "for x in [1, 2] { f(x) }",
            "(for x (array 1 2) (block (call f x)))",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

#[test]
fn brace_after_dots_should_start_the_body_in_each_header() {
    let rows = [
        ("for i in 0.. { }", "(for i (.. 0 _) (block))"),
        ("if x == 0.. { }", "(if (.. (== x 0) _) (block))"),
        ("while x == 0.. { }", "(while (.. (== x 0) _) (block))"),
        ("match x.. { }", "(match (.. x _))"),
        (
            "if let Some(y) = x.. { }",
            "(if-let (Some y) (.. x _) (block))",
        ),
        (
            "while let Some(y) = x.. { }",
            "(while-let (Some y) (.. x _) (block))",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

#[test]
fn brace_after_dots_should_be_an_end_inside_brackets() {
    let rows = [
        (
            "if xs[0..{ 2 }].len() == 2 { }",
            "(if (== (call (. (index xs (.. 0 (block 2))) len)) 2) (block))",
        ),
        (
            "while f(0..{ 2 }) { }",
            "(while (call f (.. 0 (block 2))) (block))",
        ),
        (
            "let r = xs[0..{ 2 }]",
            "(let r (index xs (.. 0 (block 2))))",
        ),
        (
            "if { let r = 0..{ 2 }; true } { }",
            "(if (block (let r (.. 0 (block 2))) true) (block))",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

/// An interpolation is a bracket: a `{` after dots in it is an end, and a block in it is read
/// as in any other bracket, inside a header too.
#[test]
fn brace_after_dots_should_be_an_end_inside_an_interpolation_in_a_header() {
    let rows = [
        (
            r#"if s == "{0..{ 1 }}" { }"#,
            r"(if (== s (interp (.. 0 (block 1)))) (block))",
        ),
        (
            r#"if s == "{ { 1 } }" { }"#,
            r"(if (== s (interp (block 1))) (block))",
        ),
        (
            r#"for i in 0.."{ { 1 } }".len() { }"#,
            r"(for i (.. 0 (call (. (interp (block 1)) len))) (block))",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(expr(src), want, "{src}");
    }
}

/// The header flag is restored when a header fails to parse, so the next item reads a block
/// as an end again.
#[test]
fn brace_after_dots_should_be_an_end_after_an_error_in_a_header() {
    let parsed = parsed("fn f() { for i in 0..* {} }\nfn main() { let r = 0..{ 2 } }");
    let [d] = parsed.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {:?}", parsed.diagnostics);
    };
    assert_eq!(
        line_col("fn f() { for i in 0..* {} }", d.span().start()),
        (1, 22)
    );
}

#[test]
fn redundant_semicolon_should_offer_a_fix() {
    for (src, position, at, replacement) in [
        ("fn main() {\n    let x = 1;\n}", (2, 14), 25, ""),
        ("fn main() { let x = 1; }", (1, 22), 21, ""),
        (
            "fn main() {\n    print(1); // done\n    print(2)\n}",
            (2, 13),
            24,
            "",
        ),
        ("interface I {};", (1, 15), 14, ""),
        ("extend C {};", (1, 12), 11, ""),
        // `return;` has no value.
        ("fn main() { return; }", (1, 19), 18, ""),
        ("fn main() { ; }", (1, 13), 12, ""),
        // Removing the `;` alone would join `}` and `fn`.
        ("fn f() {};fn main() {}", (1, 10), 9, " "),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::RedundantSemicolon, "{src}");
        assert_eq!(line_col(src, d.span().start()), position, "{src}");
        assert_eq!(
            fix_edits(&d),
            Some((true, vec![(at, at + 1, replacement.to_string())])),
            "{src}"
        );
        assert!(d.help().is_none(), "{src}");
    }
}

#[test]
fn every_redundant_semicolon_fix_should_apply_at_once() {
    let src = "fn main() {\n    let x = 1;\n    let y = x + 1; // two\n    print(y);\n}\n";
    // A warning breaks no item, so all three `;`s of `main` are reported together.
    let ds = parsed(src).diagnostics;
    let found: Vec<_> = (ds.iter())
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(
        found,
        [(2, 14), (3, 18), (4, 13)].map(|at| (Code::RedundantSemicolon, at))
    );
    let edits: Vec<_> = ds
        .iter()
        .flat_map(|d| d.fixes().iter().flat_map(diagnostic::Fix::edits))
        .collect();
    let fixed = diagnostic::explanations::apply(src, &edits);
    assert_eq!(
        fixed,
        "fn main() {\n    let x = 1\n    let y = x + 1 // two\n    print(y)\n}\n"
    );
    parse_ok(&fixed);
}

#[test]
fn semicolon_mid_line_should_separate_statements() {
    // A complete statement, then more code on the line.
    for src in [
        "fn main() { let x = 1; let y = 2 }",
        "struct A {\n    x: i64; y: i64\n}",
        // A `>` that closes a field's type arguments ends the field, as `i64` does.
        "struct D { c: Box<i64>; n: i64 }",
        "struct D { c: Box<Box<i64>>; n: i64 }",
        "fn main() { let b: Box<i64> = x; let n = 1 }",
    ] {
        parse_ok(src);
    }
    // At a line's end the `;` is redundant there, as after `i64`.
    let src = "struct D {\n    c: Box<i64>;\n    n: i64\n}";
    let codes: Vec<_> = parsed(src)
        .diagnostics
        .iter()
        .map(Diagnostic::code)
        .collect();
    assert_eq!(codes, [Code::RedundantSemicolon], "{src}");
}

#[test]
fn doubled_semicolon_should_be_redundant_twice() {
    let src = "fn main() { let x = 1;; }";
    let ds = parsed(src).diagnostics;
    let found: Vec<_> = (ds.iter())
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(
        found,
        [(1, 22), (1, 23)].map(|at| (Code::RedundantSemicolon, at))
    );
    for d in &ds {
        assert!(fix_edits(d).is_some_and(|(safe, _)| safe), "{d:?}");
    }
}

/// Removing every `;` of a run leaves one space where the run touches code on each side, and
/// none at the end of a line; removing any one alone also keeps the tokens apart.
#[test]
fn a_run_of_redundant_semicolons_should_leave_one_space() {
    for (src, alone, all) in [
        (
            "fn main() {\n    let x = 1;;\n}",
            vec!["fn main() {\n    let x = 1;\n}"; 2],
            "fn main() {\n    let x = 1\n}",
        ),
        (
            "fn main() { return;;else { } }",
            vec![
                "fn main() { return ;else { } }",
                "fn main() { return;else { } }",
            ],
            "fn main() { return else { } }",
        ),
        // The first `;` separates and stays; the space goes after it.
        (
            "fn main() { a;;b }",
            vec!["fn main() { a; b }"],
            "fn main() { a; b }",
        ),
        (
            "fn f() {};;fn main() {}",
            vec!["fn f() {} ;fn main() {}", "fn f() {};fn main() {}"],
            "fn f() {} fn main() {}",
        ),
    ] {
        let ds: Vec<_> = (parsed(src).diagnostics.into_iter())
            .filter(|d| d.code() == Code::RedundantSemicolon)
            .collect();
        let each: Vec<_> = ds.iter().map(|d| apply_fix(src, d)).collect();
        assert_eq!(each, alone, "{src}");
        assert!(
            (ds.iter()).all(|d| fix_edits(d).is_some_and(|(safe, _)| safe)),
            "{src}"
        );
        let edits: Vec<_> = (ds.iter())
            .flat_map(|d| d.fixes().iter().flat_map(diagnostic::Fix::edits))
            .collect();
        assert_eq!(diagnostic::explanations::apply(src, &edits), all, "{src}");
    }
}

#[test]
fn semicolon_in_an_interpolation_should_be_an_error() {
    // An interpolation holds one expression: its `;` separates nothing.
    assert_eq!(
        parse_err(r#"fn main() { print("{a; b}") }"#),
        (Code::Expected, 1, 22)
    );
}

#[test]
fn semicolon_after_a_const_should_separate() {
    // A `const`'s value may go on, so a `;` after it is needed on one line.
    parse_ok("const X = if c { 1 } else { 2 }; fn main() {}");
}

#[test]
fn semicolon_before_a_top_level_brace_should_be_kept() {
    // One error at the `;`: the `{ }` after it is not taken for a second, broken item.
    assert_eq!(parse_err("fn main(); { }"), (Code::Expected, 1, 10));
    assert_eq!(parse_err("enum E; { A }"), (Code::Expected, 1, 7));
}

#[test]
fn semicolon_after_complete_item_should_separate_top_level_brace() {
    // After a complete `const` or item the `;` separates, so the error is at the `{`.
    assert_eq!(
        parse_err("const X = 1; { }\nfn main() {}"),
        (Code::Expected, 1, 14)
    );
    assert_eq!(parse_err("fn main() {}; { }"), (Code::Expected, 1, 15));
}

#[test]
fn semicolon_beside_a_continuation_should_parse() {
    // Removing either `;` would join `x` and `?.f()`, so neither is called redundant.
    for (src, at) in [
        ("fn main() {\n    x\n    ; ?.f()\n}", (3, 5)),
        ("fn main() {\n    x;\n    ?.f()\n}", (3, 5)),
    ] {
        assert_eq!(parse_err(src), (Code::Expected, at.0, at.1), "{src}");
    }
}

#[test]
fn semicolon_before_else_should_be_redundant() {
    assert_eq!(
        parse_err("fn main() {\n    if true { print(1) }; else { print(2) }\n}"),
        (Code::RedundantSemicolon, 2, 25)
    );
}

/// A join deletes its gap, so over a redundant `;` it would delete that `;`'s W0007 too:
/// the `else` join is unsafe there, and no arm join is offered.
#[test]
fn else_join_should_work_over_a_redundant_semicolon() {
    for (src, semicolon, code, at, safe) in [
        (
            "fn main() {\n    if a {\n    };\n    else {\n    }\n}",
            (3, 6),
            Code::ElseOnNewLine,
            (4, 5),
            Some(false),
        ),
        (
            "fn main() {\n    match e {\n        A;\n        => 1\n    }\n}",
            (3, 10),
            Code::ArmSplit,
            (4, 9),
            None,
        ),
    ] {
        let ds = parsed(src).diagnostics;
        let found: Vec<_> = (ds.iter())
            .map(|d| (d.code(), line_col(src, d.span().start())))
            .collect();
        assert_eq!(
            found,
            [(Code::RedundantSemicolon, semicolon), (code, at)],
            "{src}"
        );
        let safe_join = fix_edits(&ds[1]).map(|(safe, _)| safe);
        assert_eq!(safe_join, safe, "{src}");
    }
}

#[test]
fn block_value_should_be_kept_past_a_semicolon() {
    let parsed = parsed("fn main() { let y = { x; } }");
    assert_eq!(
        parsed.program.to_string(),
        "(fn main () unit (block (let y (block x))))"
    );
    let codes: Vec<Code> = parsed.diagnostics.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, [Code::RedundantSemicolon]);
}

#[test]
fn semicolon_elsewhere_should_be_an_expected_error() {
    // Not after a complete statement: the parser wanted something else there.
    for (src, col) in [
        ("fn main() { let x = ; }", 21),
        ("fn main() { [1; 2; 3] }", 18),
        ("fn main() { f(1; 2) }", 16),
        // A `>` that compares does not end a statement, nor one that closes a header's list.
        ("fn main() { let x = a >; }", 24),
        ("fn f<T>; (x: T) {}", 8),
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}");
        assert_eq!(line_col(src, d.span().start()), (1, col), "{src}");
        assert!(d.help().is_none(), "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
}

#[test]
fn var_should_be_reserved_everywhere() {
    let var = Code::Var;
    assert_eq!(parse_err("fn main() {\n    var x = 1\n}"), (var, 2, 5));
    assert_eq!(parse_err("fn var() {}"), (var, 1, 4));
    assert_eq!(parse_err("fn main() { let var = 1 }"), (var, 1, 17));
    assert_eq!(parse_err("struct P {\n    var hp: i64\n}"), (var, 2, 5));
}

#[test]
fn var_should_have_a_help_and_no_fix() {
    // The binding and the field each name their own idiom.
    let binding = parse_diagnostic("fn main() {\n    var x = 1\n}");
    let field = parse_diagnostic("struct P {\n    var hp: i64\n}");
    for d in [&binding, &field] {
        assert!(d.help().is_some());
        assert_eq!(fix_edits(d), None);
    }
}

#[test]
fn reserved_words_should_be_errors_where_a_name_goes() {
    // One row per place that wants a name or an expression.
    for (src, line, col) in [
        ("fn main() {\n    let class = 1\n}", 2, 9),
        ("struct C {\n    as: i64\n}", 2, 5),
        ("fn main() {\n    print(p.class)\n}", 2, 13),
        ("import x", 1, 1),
    ] {
        assert_eq!(parse_err(src), (Code::ReservedWord, line, col), "{src}");
    }
    assert_eq!(
        parse_err("struct C {\n    move: i64\n}"),
        (Code::Expected, 2, 5)
    );
}

#[test]
fn echo_should_parse_as_a_name() {
    parse_ok("fn main() {\n    let echo = 1\n    print(echo)\n}");
}

#[test]
fn mut_before_a_reserved_word_should_be_expected() {
    assert_eq!(parse_err("fn f(mut type: i64) {}"), (Code::Expected, 1, 6));
}

#[test]
fn mut_should_be_a_keyword() {
    assert_eq!(
        parse_err("fn main() { let mut = 1 }"),
        (Code::Expected, 1, 21)
    );
}

/// GIVEN a `mut` that starts a statement, in a function and in a block
/// WHEN the parser reads it
/// THEN it reports E0011 at the keyword, with no fix: it may be a declaration with no `let`
#[test]
fn mut_at_a_statement_start_should_be_expected_with_no_fix() {
    for src in [
        "fn main() {\n    mut x = 1\n}",
        "fn main() {\n    mut x\n}",
        "fn main() {\n    mut x.f = 1\n}",
        "fn main() {\n    if true {\n        mut x = 1\n    }\n}",
    ] {
        let d = parse_diagnostic(src);
        let keyword = src.find("mut").expect("the program has a `mut`");
        assert_eq!(d.code(), Code::Expected, "{src}");
        assert_eq!(d.span(), Span::new(keyword, keyword + 3), "{src}");
        assert_eq!(fix_edits(&d), None, "{src}");
    }
}

// GIVEN a `let`-chain header containing `return` or `break` before `&& let` or `&& cond`
// WHEN the parser parses it without parentheses around the jump
// THEN `jump_value` clears `stop_before_let` so the jump binds across the trailing `&&`
#[test]
fn jump_in_let_chain_header_should_bind_across_and_let() {
    let src =
        "fn f(o: i64?, p: i64?) -> i64 { if (o ?? return 0) == 0 && let y = p { y } else { 1 } }";
    let parsed = parse(lex(src).expect("source should lex"), false);
    assert!(
        parsed.diagnostics.is_empty(),
        "{src}: {:?}",
        parsed.diagnostics
    );
    for src in [
        "fn f(o: bool?, p: i64?) { if o ?? return false && let y = p { } }",
        "fn f(o: i64?, p: i64?) { if let x = o ?? return 0 && let y = p { } }",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}: {d:?}");
        assert_eq!(&src[d.span().start()..d.span().end()], "let", "{src}");
    }
    let src = "fn f(o: i64?) { if let x = o ?? return 0 && x > 0 { } }";
    let parsed = parse(lex(src).expect("source should lex"), false);
    let printed = parsed.program.to_string();
    assert!(
        parsed.diagnostics.is_empty() && printed.contains("(return (&& 0 (> x 0)))"),
        "{src}: got `{printed}` diags={:?}",
        parsed.diagnostics
    );
}
