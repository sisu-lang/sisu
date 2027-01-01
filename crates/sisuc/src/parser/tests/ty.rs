//! Type, generic, lookahead scan, and nesting-limit parser tests.

use super::*;
use crate::ast::{Item, StmtKind};
use crate::diagnostic::explanations::fix_edits;
use crate::diagnostic::{Code, Diagnostic};
use crate::lexer::{TokenKind, lex};
use crate::source::line_col;

#[test]
fn optional_types_should_parse() {
    assert_eq!(
        body("fn main() { let x: Tree? = None }"),
        "(block (let x Tree? None))"
    );
    assert_eq!(
        program("fn f(t: Tree?) -> i64? {}"),
        "(fn f ((t Tree?)) i64? (block))"
    );
    // The span runs through the `?`.
    let f = first_fn("fn f() -> Tree? {}");
    assert_eq!(f.ret.expect("has a return type").span, Span::new(10, 15));
}

#[test]
fn generic_declarations_should_parse() {
    let rows = [
        (
            "fn first<T>(xs: [T]) -> T? {}",
            "(fn first<T> ((xs [T])) T? (block))",
        ),
        (
            "fn pair<K, V,>(k: K, v: V) {}",
            "(fn pair<K, V> ((k K) (v V)) unit (block))",
        ),
        (
            "enum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}",
            "(enum Tree<T> Leaf (Node Tree<T> T Tree<T>))",
        ),
        ("const c: Stack<i64>= x", "(const c Stack<i64> x)"),
    ];
    for (src, expected) in rows {
        assert_eq!(program(src), expected, "{src}");
    }
}

#[test]
fn a_bad_type_parameter_list_should_be_rejected() {
    assert_eq!(parse_err("fn f<>() {}"), (Code::Expected, 1, 6));
    // A bound is a type, so a list that ends before it is missing a type.
    assert_eq!(parse_err("fn f<T: >() {}"), (Code::Expected, 1, 9));
    assert_eq!(parse_err("fn f<T: A &>() {}"), (Code::Expected, 1, 12));
    assert_eq!(parse_err("fn f<T: A B>() {}"), (Code::Expected, 1, 11));
}

#[test]
fn generic_types_should_parse() {
    let rows = [
        ("Stack<i64>", "Stack<i64>"),
        ("[Stack<i64>]", "[Stack<i64>]"),
        ("Stack<i64>?", "Stack<i64>?"),
        ("Map<string, [i64]>", "Map<string, [i64]>"),
        ("Map<string, [i64],>", "Map<string, [i64]>"),
        ("Stack<Stack<i64>>", "Stack<Stack<i64>>"),
    ];
    for (ty, expected) in rows {
        let src = format!("fn main() {{ let x: {ty} = y }}");
        assert_eq!(body(&src), format!("(block (let x {expected} y))"), "{src}");
    }
    // A type argument is a type: a number is none.
    assert_eq!(parse_err("fn f(x: Stack<1>) {}"), (Code::Expected, 1, 15));
}

/// `>=` closes the list that ends before it, and the `=` stays for the `let`.
#[test]
fn a_greater_equal_should_close_a_type_argument_list() {
    for (src, expected) in [
        ("let s: Stack<i64>= x", "(let s Stack<i64> x)"),
        ("let t: A<B<i64>>= y", "(let t A<B<i64>> y)"),
        ("let t: A<B<i64>,>= y", "(let t A<B<i64>> y)"),
    ] {
        assert_eq!(expr(src), expected, "{src}");
    }
    // The type ends with its `>`, not with the `>=`.
    let src = "fn main() { let s: Stack<i64>= x }";
    let StmtKind::Let { ty: Some(ty), .. } = &first_fn(src).body.stmts[0].kind else {
        panic!("expected a typed let");
    };
    assert_eq!(&src[ty.span.range()], "Stack<i64>");
    // One `>=` closes one list and leaves the outer list open. What remains of the token is `=`
    // after `>`, wherever an error finds it.
    assert_eq!(expr_err("let t: A<B<i64>= y"), (Code::Expected, 1, 28));
    assert_eq!(expr_err("let t: [A<i64>= y] = z"), (Code::Expected, 1, 27));
    assert_eq!(parse_err("fn f(x: A<i64>= 1) {}"), (Code::Expected, 1, 15));
}

/// A line break after the `>` that closes type arguments ends a statement, as one after a
/// type with none does; inside `( )` it does not, and after a `>` that compares, the line goes
/// on.
#[test]
fn a_line_break_after_type_arguments_should_end_the_statement() {
    for (src, expected) in [
        (
            "fn f(\n    a: Box<i64>\n) {}",
            "(fn f ((a Box<i64>)) unit (block))",
        ),
        (
            "fn f(a: Box<i64>,\n    b: i64) {}",
            "(fn f ((a Box<i64>) (b i64)) unit (block))",
        ),
        (
            "fn f() {\n    let t = Tree<i64>\n        .Leaf\n}",
            "(fn f () unit (block (let t (. Tree<i64> Leaf))))",
        ),
        (
            "fn f() {\n    let b = a >\n        c\n    let d = a >\n        - c\n    let e = (a >\n        c)\n}",
            "(fn f () unit (block (let b (> a c)) (let d (> a (- c))) (let e (> a c))))",
        ),
        // A `{` after a comparison's `>` is its operand, outside parentheses and inside.
        (
            "fn f() {\n    let b = 2 >\n        { 1 }\n    print(2 >\n        { 1 })\n}",
            "(fn f () unit (block (let b (> 2 (block 1))) (call print (> 2 (block 1)))))",
        ),
        // A function's header goes on after its type parameters.
        ("fn f<T>\n(x: T) {}", "(fn f<T> ((x T)) unit (block))"),
        // So does a call's line after its type arguments, though a `:` comes before them,
        // and a comparison's, though one is inside its parentheses.
        (
            "fn f() {\n    let g: i64 = f<i64>\n    (x)\n    let b = g(x: a < c) >\n        d\n}",
            "(fn f () unit (block (let g i64 (call f<i64> x)) (let b (> (call g (: x (< a c))) d))))",
        ),
        // A constant's comparison goes on too.
        ("const b = 2 >\n    1", "(const b (> 2 1))"),
        // A `>=` that closes a type annotation holds its `=`, so a comparison in the value
        // after it goes on, fused, spaced and nested alike.
        (
            "fn f() {\n    let x: Box<i64>= if 2 >\n        1 { y } else { z }\n}",
            "(fn f () unit (block (let x Box<i64> (if (> 2 1) (block y) (block z)))))",
        ),
        (
            "fn f() {\n    let x: Box<i64> = if 2 >\n        1 { y } else { z }\n}",
            "(fn f () unit (block (let x Box<i64> (if (> 2 1) (block y) (block z)))))",
        ),
        (
            "fn f() {\n    let x: Box<Box<i64>>= if 2 >\n        1 { y } else { z }\n}",
            "(fn f () unit (block (let x Box<Box<i64>> (if (> 2 1) (block y) (block z)))))",
        ),
    ] {
        assert_eq!(program(src), expected, "{src}");
    }
    // A header's condition that ends in `>` takes the `{` as its operand, so the error is
    // the missing body, with no join to offer.
    for src in [
        "fn f() {\n    if a >\n    {\n    }\n}",
        "fn f() {\n    while a >\n    {\n    }\n}",
    ] {
        let d = parse_diagnostic(src);
        assert_eq!(d.code(), Code::Expected, "{src}");
        assert!(fix_edits(&d).is_none(), "{src}");
    }
    assert_eq!(parse_err("fn f<T>; (x: T) {}"), (Code::Expected, 1, 8));
    // An error in a split header's body is the only one: the header holds together.
    assert_eq!(
        parse_err("fn f<T>\n(x: T) { let = 1 }"),
        (Code::Expected, 2, 14)
    );
    // Without type parameters, the line break ends the header, as it always has.
    let d = &parsed("fn f\n(x: i64) {}").diagnostics[0];
    assert_eq!((d.code(), d.span().start()), (Code::Expected, 4));
    // As after `i64`: the `=` cannot start the next line, nor the `{`.
    assert_eq!(
        parse_err("fn f() {\n    let s: Box<i64>\n    = x\n}"),
        (Code::Expected, 2, 20)
    );
}

/// A line break in a header's type-parameter list continues only before a name, `,` or `>`.
/// Unclosed lists or other tokens report as before, and `<` still compares.
#[test]
fn a_malformed_type_parameter_list_should_keep_its_diagnostic() {
    // The `{` left open stops the lexer, with its one diagnostic.
    for src in ["fn f<T\n{", "fn f<T>\n{"] {
        let d = lex(src).expect_err("the open `{` should stop the lexer");
        let (line, col) = line_col(src, d.span().start());
        assert_eq!((d.code(), line, col), (Code::BraceOnNewLine, 2, 1), "{src}");
    }
    for (src, expected) in [
        ("fn f<T, 1>(x: T) {}", (Code::Expected, 1, 9)),
        (
            "fn main() {\n    let a = P<\n i64\n>(1)\n}",
            (Code::Expected, 4, 1),
        ),
        // A keyword is no name: it starts the next item.
        ("fn f<T\nfn g() {}", (Code::Expected, 1, 7)),
    ] {
        assert_eq!(parse_err(src), expected, "{src}");
    }
    // Only the `<` after the header's name opens the list, not the one of a return type.
    let src = "fn f() -> Box<\n    i64\n> {}";
    let found: Vec<_> = (parsed(src).diagnostics.iter())
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect();
    assert_eq!(found, [(Code::Expected, (2, 8)), (Code::Expected, (3, 1))]);
    // Nor a `<` that is the third token of another statement.
    assert_eq!(
        program("fn f() -> bool {\n    return a <\n        b\n    print(1)\n}"),
        "(fn f () bool (block (return (< a b)) (call print 1)))"
    );
}

/// The name on the next line goes on with a method's list that is not closed, so the one
/// error is at that name.
#[test]
fn an_unclosed_method_list_should_report_the_name_on_the_next_line() {
    assert_eq!(
        parse_err("struct C {\n    fn m<T\n    x: i64\n}"),
        (Code::Expected, 3, 5)
    );
}

/// A header line that ends in type arguments ends the header. A `{` on the next line is E0004,
/// as after a type with none.
#[test]
fn a_brace_after_a_header_ending_in_type_arguments_should_be_e0004() {
    assert_eq!(
        parse_err("fn f() -> Box<i64>\n{\n}"),
        (Code::BraceOnNewLine, 2, 1)
    );
    // A return type at a line's end ends the header, as `-> i64` does.
    assert_eq!(
        parse_err("fn f() -> Box<i64>\nfn g() {}"),
        (Code::Expected, 1, 19)
    );
    // After another statement too, ended by a line break or a `;`: the header is its own.
    assert_eq!(
        parse_err("const a = 1\nfn f() -> Box<i64>\n{\n}"),
        (Code::BraceOnNewLine, 3, 1)
    );
    assert_eq!(
        parse_err("const a = 1; fn f() -> Box<i64>\n{\n}"),
        (Code::BraceOnNewLine, 2, 1)
    );
    // Inside the header's parentheses too: the statement around them is still the header.
    assert_eq!(
        parse_err("fn f(x: Box<i64>\n{}) {}"),
        (Code::BraceOnNewLine, 2, 1)
    );
    // A split header's brace on its own line gets that error alone.
    assert_eq!(
        parse_err("fn f<T>\n(x: T) -> Box<T>\n{\n}"),
        (Code::BraceOnNewLine, 3, 1)
    );
}

#[test]
fn type_arguments_in_expressions_should_parse() {
    let rows = [
        ("f<i64>(x)", "(call f<i64> x)"),
        ("f<i64,>(x)", "(call f<i64> x)"),
        ("f<i64?>(x)", "(call f<i64?> x)"),
        ("f<Stack<i64>>(x)", "(call f<Stack<i64>> x)"),
        (
            "Stack<string>(items: [])",
            "(call Stack<string> (: items (array)))",
        ),
        ("Tree<i64>.Leaf", "(. Tree<i64> Leaf)"),
        ("Tree<i64>.Node(x)", "(call (. Tree<i64> Node) x)"),
        ("Option.None", "(. Option None)"),
        ("Option<i64>.None", "(. Option<i64> None)"),
        ("Option.Some(x)", "(call (. Option Some) x)"),
        ("s.map_all<f64>(1.5)", "(call (. s map_all<f64>) 1.5)"),
        ("largest<[i64]>([])", "(call largest<[i64]> (array))"),
        ("a < b > (c)", "(call a<b> c)"),
        ("f(a < b, c > (d))", "(call f (call a<b, c> d))"),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

/// A `<` that no type-argument list and `(` or `.` completes is a comparison.
#[test]
fn a_less_than_should_be_a_comparison_unless_type_arguments_follow() {
    let rows = [
        ("f(a < b, c > d)", "(call f (< a b) (> c d))"),
        ("a < b", "(< a b)"),
        ("x < y.len()", "(< x (call (. y len)))"),
        ("while i < n { }", "(while (< i n) (block))"),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
}

#[test]
fn a_non_list_after_a_less_than_should_keep_its_diagnostic() {
    for (src, code, col) in [
        ("a < b > c", Code::ComparisonDirection, 19),
        ("a < [b] > c", Code::ComparisonDirection, 21),
        ("a < [b, c] > (d)", Code::ComparisonDirection, 24),
        ("a < b c > (d)", Code::Expected, 19),
        ("a < [] > (d)", Code::ComparisonDirection, 20),
        // A field takes no type arguments, so there is nowhere to put these.
        ("a.b<i64>.c", Code::Expected, 21),
    ] {
        assert_eq!(expr_err(src), (code, 1, col), "{src}");
    }
}

/// Whether `type_args_follow` holds at the `<` that is the second token of `src`.
fn follows(src: &str) -> bool {
    parser_at(src, 1, |p| p.type_args_follow())
}

#[test]
fn last_span_after_a_skip_past_the_window_should_be_the_whole_token() {
    // Error recovery moves `pos` past a window that a split cut down.
    let (span, token) = parser_at("fn f() {}\nfn g() {}", 0, |p| {
        p.window = &p.tokens[..2];
        p.pos = 4;
        let token = p.bump().span;
        (p.last_span(), token)
    });
    assert_eq!(span, token);
}

#[test]
fn last_span_after_a_split_greater_equal_should_be_the_equals_half() {
    let span = parser_at("A<i64>= x", 0, |p| {
        p.parse_type().expect("the type parses");
        p.expect(&TokenKind::Eq).expect("the `=` half is left");
        p.last_span()
    });
    assert_eq!((span.start(), span.end()), (6, 7));
}

/// A list nested more than `MAX_DEPTH` levels below its `<` is none, however its nesting is
/// made: the type below `MAX_DEPTH - 1` brackets or lists is the deepest one allowed.
#[test]
fn type_argument_lists_should_end_at_max_depth() {
    for allowed in [true, false] {
        let n = MAX_DEPTH - 1 + usize::from(!allowed);
        let brackets = format!("f<{}i64{}>(x)", "[".repeat(n), "]".repeat(n));
        let lists = format!("f<{}i64{}>(x)", "A<".repeat(n), ">".repeat(n));
        assert_eq!(follows(&brackets), allowed, "{n} brackets");
        assert_eq!(follows(&lists), allowed, "{n} lists");
    }
}

/// A list that scans as one can still be too deep to parse, below the depth of its call.
#[test]
fn type_arguments_should_count_toward_the_nesting_limit() {
    let source = |name: &str, types: &str| {
        let n = MAX_DEPTH - 8;
        format!(
            "fn main() {{ {}{name}<{types}>(x){} }}",
            "(".repeat(n),
            ")".repeat(n)
        )
    };
    let nested = format!("{}i64{}", "[".repeat(9), "]".repeat(9));
    // The parser recurses as deep as the limit allows, which the compiler's own stack holds.
    let codes = crate::on_compiler_stack(|| {
        ["f", "s.f"].map(|name| {
            let fits = parsed(&source(name, "i64")).diagnostics.len();
            (fits, parse_err(&source(name, &nested)).0)
        })
    });
    // One `i64` fits where nine brackets around it do not.
    assert_eq!(codes, [(0, Code::NestingTooDeep); 2]);
}

/// The type arguments of a pattern can be too deep to parse though they scan as a list, and
/// that is the error, not E0123.
#[test]
fn pattern_type_arguments_should_count_toward_the_nesting_limit() {
    let source = |types: &str| {
        let n = MAX_DEPTH - 8;
        format!(
            "fn main() {{ {}match e {{ A<{types}>.B(x) => 1 }}{} }}",
            "(".repeat(n),
            ")".repeat(n)
        )
    };
    let nested = format!("{}i64{}", "[".repeat(9), "]".repeat(9));
    // The parser recurses as deep as the limit allows, which the compiler's own stack holds.
    let codes =
        crate::on_compiler_stack(|| [source("i64"), source(&nested)].map(|src| parse_err(&src).0));
    // One `i64` fits where nine brackets around it do not.
    assert_eq!(codes, [Code::PatternForm, Code::NestingTooDeep]);
}

/// Type arguments and value arguments are siblings in the tree, so the deepest counts in any
/// call form. What follows the call sits above both.
#[test]
fn type_arguments_and_value_arguments_should_be_siblings() {
    fn brackets(n: usize) -> String {
        format!("{}i64{}", "[".repeat(n), "]".repeat(n))
    }
    let access = ".x".repeat(30);
    let cases = [
        // Two lists of 130 brackets side by side are 134 deep, not 264.
        format!("f<{0}>(g<{0}>())", brackets(130)),
        format!("s.f<{0}>(g<{0}>())", brackets(130)),
        // 240 brackets with 30 accesses above them are too deep either way.
        format!("f<{}>(){access}", brackets(240)),
        format!("s.f<{}>(){access}", brackets(240)),
    ];
    // The most brackets that a call of `callee` can hold in its type argument.
    let most = |callee: &str| {
        (0..MAX_DEPTH)
            .take_while(|&n| {
                let src = format!("fn main() {{ {callee}<{}>() }}", brackets(n));
                parsed(&src).diagnostics.is_empty()
            })
            .last()
            .expect("a call without brackets should parse")
    };
    // The parser recurses as deep as the limit allows, which the compiler's own stack holds.
    let (found, free, method) = crate::on_compiler_stack(|| {
        let found = cases.map(|src| {
            parsed(&format!("fn main() {{ {src} }}"))
                .diagnostics
                .first()
                .map(Diagnostic::code)
        });
        (found, most("f"), most("s.f"))
    });
    let too_deep = Some(Code::NestingTooDeep);
    assert_eq!(found, [None, None, too_deep, too_deep]);
    // The receiver is a level of its own, so the method call's arguments sit one lower.
    assert_eq!(free, method + 1);
}

/// What `src`, a statement, makes the nesting report name: the form of the height at which
/// the parser stopped.
fn nesting_form(src: &str) -> &'static str {
    crate::on_compiler_stack(|| {
        parser_at(src, 0, |p| {
            let error = p.stmt().expect_err("the statement should be too deep");
            assert_eq!(error.code(), Code::NestingTooDeep, "{src}");
            match p.depth.form() {
                NestingForm::Tree => "tree",
                NestingForm::Chain => "chain",
                NestingForm::ElseIf => "else if",
                NestingForm::Alias(_) => unreachable!("only the checker makes an alias"),
            }
        })
    })
}

/// The span of the `NestingTooDeep` error of the statement `src`, as byte offsets.
fn nesting_span(src: &str) -> (usize, usize) {
    crate::on_compiler_stack(|| {
        parser_at(src, 0, |p| {
            let error = p.stmt().expect_err("the statement should be too deep");
            assert_eq!(error.code(), Code::NestingTooDeep, "{src}");
            (error.span().start(), error.span().end())
        })
    })
}

/// An `else if` chain reports at the `else if` of the last link on the path, whatever token
/// in its branch passed the limit.
#[test]
fn nesting_report_should_point_at_the_last_else_if() {
    let head = "if a { }";
    let link = " else if a { }";
    let src = format!("{head}{}", link.repeat(300));
    // Two levels sit above the chain, so the `else if` with index `MAX_DEPTH - 2` is the first
    // whose `if` passes the limit. The caret is on its `else if`, not on the `a` that follows.
    let at = head.len() + link.len() * (MAX_DEPTH - 2) + 1;
    assert_eq!(nesting_span(&src), (at, at + "else if".len()));
}

/// An expression that is deep enough to pass the limit under a run of 150 `else if`s.
fn deep_expr() -> String {
    format!("print({}1{})", "(".repeat(100), ")".repeat(100))
}

/// The report points at the last `else if` of the longest run on the deepest path. A shorter
/// run before it, after it, or inside a block under it does not win.
#[test]
fn nesting_report_should_point_at_the_longest_else_if_run() {
    let head = "if a { }";
    let link = " else if a { }";
    let deep = deep_expr();
    let else_if = |src: &str, at: usize| {
        assert_eq!(&src[at..][.."else if".len()], "else if", "{src}");
        (at, at + "else if".len())
    };
    // A run of 200, then a block with a chain of one `else if` that passes the limit.
    let src = format!(
        "{head}{} else if a {{ if a {{ }} else if a {{ {deep} }} }}",
        link.repeat(199)
    );
    let at = head.len() + link.len() * 199 + 1;
    assert_eq!(nesting_span(&src), else_if(&src, at), "run of 200");
    // A run of 150, a block, and a run that is shorter when the limit passes.
    let block = " else { if a { }";
    let src = format!("{head}{}{block}{} }}", link.repeat(150), link.repeat(150));
    let at = head.len() + link.len() * 149 + 1;
    assert_eq!(nesting_span(&src), else_if(&src, at), "first run longer");
    // A run of 20, a block, a run of 150, then a chain of one `else if` that passes the limit.
    // The longest run is not the first run on the path.
    let src = format!(
        "{head}{}{block}{} else if a {{ if a {{ }} else if a {{ {deep} }} }} }}",
        link.repeat(20),
        link.repeat(149)
    );
    let at = head.len() + link.len() * 20 + block.len() + link.len() * 149 + 1;
    assert_eq!(nesting_span(&src), else_if(&src, at), "later run longer");
}

/// Of two equal runs on one path, the report keeps the later one near where the limit passed.
/// Many short runs of the same length give the same. This holds at the base too: it guards the
/// tie rule.
#[test]
fn nesting_report_should_keep_the_later_run_on_a_tie() {
    let head = "if a { }";
    let link = " else if a { }";
    let block = " else { if a { }";
    let deep = deep_expr();
    let src = format!(
        "{head}{}{block}{} else if a {{ {deep} }} }}",
        link.repeat(100),
        link.repeat(99)
    );
    let at = src.rfind("else if").expect("the last `else if`");
    assert_eq!(nesting_span(&src), (at, at + "else if".len()), "two runs");
    // 90 units of a run of 3: the limit passes after about 50 units, and the report is in
    // that unit, not in the first one.
    let unit = format!("{}{block}", link.repeat(3));
    let src = format!("{head}{}{}", unit.repeat(90), " }".repeat(90));
    let (start, end) = nesting_span(&src);
    assert_eq!(&src[start..end], "else if", "{src}");
    assert!(start > head.len() + unit.len() * 40, "reported at {start}");
}

/// A run in a block beside the deepest path never draws the report, even when it is longer.
/// This holds at the base too: it guards the scope of the longest run.
#[test]
fn nesting_report_should_ignore_a_run_beside_the_path() {
    let head = "if a { }";
    let link = " else if a { }";
    let deep = deep_expr();
    // The then-block of the outer `if` holds a run of 200. The path is the run of 160 after it.
    let src = format!(
        "if a {{ {head}{} }}{} else if a {{ {deep} }}",
        link.repeat(200),
        link.repeat(159)
    );
    let at = src.rfind("else if").expect("the last `else if`");
    assert_eq!(nesting_span(&src), (at, at + "else if".len()));
}

/// When `if` is on the line after `else`, the report underlines `else` alone. When `else` and
/// `if` are on one line, it underlines both, however much space is between them.
#[test]
fn nesting_report_should_underline_only_else_across_a_line_break() {
    let head = "if a { }";
    let else_len = "else".len();
    // One run, `if` on the next line, with `\n` and with `\r\n`.
    for line_end in ["\n", "\r\n"] {
        let link = format!(" else{line_end}if a {{ }}");
        let src = format!("{head}{}", link.repeat(300));
        let at = head.len() + link.len() * (MAX_DEPTH - 2) + 1;
        assert_eq!(&src[at..][..else_len], "else", "{src:?}");
        assert_eq!(nesting_span(&src), (at, at + else_len), "{line_end:?}");
    }
    // A run of 150 with a line break in each link, then a block and a shorter run.
    let link = " else\nif a { }";
    let src = format!(
        "{head}{}{}{} }}",
        link.repeat(150),
        " else {\nif a { }",
        link.repeat(150)
    );
    let at = head.len() + link.len() * 149 + 1;
    assert_eq!(&src[at..][..else_len], "else", "{src}");
    assert_eq!(nesting_span(&src), (at, at + else_len), "first run longer");
    // Spaces on one line are no line break: the span stays whole.
    let link = " else    if a { }";
    let src = format!("{head}{}", link.repeat(300));
    let at = head.len() + link.len() * (MAX_DEPTH - 2) + 1;
    assert_eq!(
        nesting_span(&src),
        (at, at + "else    if".len()),
        "one line"
    );
    // A line break right after `if` is outside the span: the span stays whole.
    let link = " else if\na { }";
    let src = format!("{head}{}", link.repeat(300));
    let at = head.len() + link.len() * (MAX_DEPTH - 2) + 1;
    assert_eq!(
        nesting_span(&src),
        (at, at + "else if".len()),
        "break after `if`"
    );
}

/// A chain of operators reports at the token that passed the limit, even under an `else if`.
#[test]
fn nesting_report_of_a_chain_should_stay_on_the_token_that_passed_the_limit() {
    // A chain keeps the report on the token where the limit passed, an operator.
    let chain = vec!["a"; 300].join(" + ");
    let (start, end) = nesting_span(&chain);
    assert_eq!(&chain[start..end], "+");
    assert_eq!(
        start,
        4 * (MAX_DEPTH - 1) + 2,
        "the `+` that passed the limit"
    );
    // An `else if` high on the path does not draw the report when a chain made it deep.
    let mixed = format!("if a {{ }} else if a {{ {chain} }}");
    let (start, end) = nesting_span(&mixed);
    assert_eq!(&mixed[start..end], "+");
}

/// The links of one chain add across the operators, postfix steps and prefix operators on
/// the deepest path; `else if`s and nested brackets have forms of their own. The fixtures
/// `E0071-chain-mixed`, `E0071-chain-prefix`, `E0071-else-if` and `E0071-tree` pin the text.
#[test]
fn nesting_report_should_name_what_made_the_deepest_path_deep() {
    let else_ifs = format!("if a {{ }}{}", " else if a { }".repeat(300));
    for (what, src, form) in [
        ("one operator", vec!["1"; 300].join(" + "), "chain"),
        // The links are in two loops: `*` is in the right side of the first `+`.
        (
            "two operators",
            format!("1 + {}{}", vec!["1"; 130].join(" * "), " + 1".repeat(130)),
            "chain",
        ),
        // Postfix steps, then `+`.
        (
            "postfix then operator",
            format!("a{}{}", ".b()".repeat(150), " + 1".repeat(110)),
            "chain",
        ),
        // `??` and `&&`.
        (
            "coalesce then operator",
            format!("a{}{}", " ?? a".repeat(200), " && a".repeat(60)),
            "chain",
        ),
        ("prefix operators", format!("{}a", "!".repeat(300)), "chain"),
        ("negations", format!("{}a", "- ".repeat(300)), "chain"),
        ("else if chain", else_ifs.clone(), "else if"),
        (
            "else if chain as a value",
            format!("let y = {else_ifs}"),
            "else if",
        ),
        (
            "nested parentheses",
            format!("{}1{}", "(".repeat(300), ")".repeat(300)),
            "tree",
        ),
    ] {
        assert_eq!(nesting_form(&src), form, "{what}");
    }
}

/// Every operand opens a nested scan, so the cutoff at `MAX_DEPTH` is what keeps a chain
/// linear: each token is then scanned by at most `MAX_DEPTH + 1` of them.
#[test]
fn long_comparison_chains_should_scan_linearly() {
    let scanned = |n: usize, unit: &str| {
        let chain = vec![unit; n].join(" < ");
        SCANNED.set(0);
        first_fn(&format!("fn main() {{ print({chain}) }}"));
        SCANNED.get()
    };
    // A parenthesis after each `<` opens a type to scan, and `any` is a name there.
    for unit in ["a", "a < (a)", "a < any"] {
        crate::mir::tests::assert_near_linear(
            scanned(1000, unit),
            scanned(2000, unit),
            scanned(3000, unit),
        );
    }
}

/// Optionals nest, a layer for each `?`: `??` is one token of two layers, so `Tree??` and
/// `Tree? ?` are one type. The span runs through the last `?`.
#[test]
fn optional_types_should_nest() {
    let rows = [
        (
            "fn main() { let x: i64?? = None }",
            "(block (let x i64?? None))",
        ),
        (
            "fn main() { let x: Tree? ? = None }",
            "(block (let x Tree?? None))",
        ),
        (
            "fn main() { let x: Stack<i64>?? = None }",
            "(block (let x Stack<i64>?? None))",
        ),
        (
            "fn main() { let x: i64??? = None }",
            "(block (let x i64??? None))",
        ),
    ];
    for (src, want) in rows {
        assert_eq!(body(src), want, "{src}");
    }
    assert_eq!(
        program("fn f(x: [i64?]??, y: Node? ?) {}"),
        "(fn f ((x [i64?]??) (y Node??)) unit (block))"
    );
    let f = first_fn("fn f() -> Tree?? {}");
    assert_eq!(f.ret.expect("has a return type").span, Span::new(10, 16));
    // After a value, `??` still coalesces.
    assert_eq!(expr("a ?? b"), "(?? a b)");
}

/// `any` is a keyword only before a name in a type, and a type in parentheses is that type.
/// The expression forms read their type arguments through `scan_type`'s lookahead.
#[test]
fn any_types_should_parse_where_a_type_goes() {
    let rows = [
        ("let x: any Shape = y", "(let x any Shape y)"),
        ("let x: (any Shape)? = y", "(let x (any Shape)? y)"),
        ("let x: (any Shape)?? = y", "(let x (any Shape)?? y)"),
        ("let x: [(any Shape)?] = y", "(let x [(any Shape)?] y)"),
        ("let x: [any Shape] = y", "(let x [any Shape] y)"),
        ("let x: (i64) = y", "(let x i64 y)"),
        ("let x: (i64?)? = y", "(let x i64?? y)"),
        ("let x: Stack<any Shape> = y", "(let x Stack<any Shape> y)"),
        (
            "let x: any Convert<Kelvin> = y",
            "(let x any Convert<Kelvin> y)",
        ),
        // `any` with no name after it is a type named `any`.
        ("let x: any = y", "(let x any y)"),
        ("let x: [any]? = y", "(let x [any]? y)"),
        ("f<any Shape>(x)", "(call f<any Shape> x)"),
        ("f<(any Shape)?>(x)", "(call f<(any Shape)?> x)"),
        ("Stack<(any Shape)?>()", "(call Stack<(any Shape)?>)"),
        (
            "Stack<any Convert<Kelvin>>()",
            "(call Stack<any Convert<Kelvin>>)",
        ),
        // `any` after a `.` or in a value position stays a name.
        ("xs.any(f)", "(call (. xs any) f)"),
        ("let any = 1", "(let any 1)"),
        ("any + 1", "(+ any 1)"),
        // The parentheses and `any` are comparisons unless the list is a type's.
        ("f(a < any, b > c)", "(call f (< a any) (> b c))"),
        ("f(a < (b), c > (d))", "(call f (< a b) (> c d))"),
    ];
    for (src, expected) in rows {
        assert_eq!(expr(src), expected, "{src}");
    }
    // `(any Shape)?` starts at its `(` and its `?` ends it; the bare type ends at the `)`.
    let src = "fn main() { let x: (any Shape)? = y }";
    let StmtKind::Let { ty: Some(ty), .. } = &first_fn(src).body.stmts[0].kind else {
        panic!("expected a typed let");
    };
    assert_eq!(&src[ty.span.range()], "(any Shape)?");
    assert_eq!(&src[ty.bare.range()], "(any Shape)");
}

/// `any` binds tighter than `?` and takes one interface.
#[test]
fn any_written_with_a_question_mark_or_an_ampersand_should_be_any_form() {
    for (src, col) in [
        ("fn f(x: any Observer?) {}", 9),
        ("fn f(x: any Observer??) {}", 9),
        ("fn f(x: any Observer???) {}", 9),
        ("fn f(x: [any Shape?]) {}", 10),
        ("fn f(x: any Convert<Kelvin>?) {}", 9),
        ("fn f(x: any A & B) {}", 15),
        ("fn f(x: [any A & B]) {}", 16),
    ] {
        assert_eq!(parse_err(src), (Code::AnyForm, 1, col), "{src}");
    }
    for (src, fixed_src) in [
        ("fn f(x: any Observer?) {}", "fn f(x: (any Observer)?) {}"),
        ("fn f(x: any Observer??) {}", "fn f(x: (any Observer)??) {}"),
        (
            "fn f(x: any Observer???) {}",
            "fn f(x: (any Observer)???) {}",
        ),
        ("fn f(x: [any Shape?]) {}", "fn f(x: [(any Shape)?]) {}"),
    ] {
        assert_eq!(fixed(src), fixed_src, "{src}");
    }
    // Only the optional form has a fix.
    assert_eq!(parse_diagnostic("fn f(x: any A & B) {}").fixes().len(), 0);
}

/// Each `.Name` of a member type adds one tree level, like `?`. A chain up to `MAX_DEPTH`
/// parses, and one more is too deep. A type-argument list holding one scans up to that limit,
/// counting `?` layers too.
#[test]
fn member_types_should_count_toward_the_nesting_limit() {
    let codes = [MAX_DEPTH - 1, MAX_DEPTH].map(|n| {
        parsed(&format!("fn f(x: S{}) {{}}", ".A".repeat(n)))
            .diagnostics
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>()
    });
    assert_eq!(codes, [vec![], vec![Code::NestingTooDeep]]);
    let list = |members: usize, layers: usize| {
        follows(&format!(
            "f<S{}{}>(x)",
            ".A".repeat(members),
            "?".repeat(layers)
        ))
    };
    assert!(follows("f<S.Item>(x)") && follows("f<Self.Item>(x)") && follows("f<Self>(x)"));
    assert!(!follows("f<S.>(x)") && !follows("f<S.1>(x)"));
    assert!(list(MAX_DEPTH - 1, 0) && !list(MAX_DEPTH, 0));
    assert!(list(MAX_DEPTH - 2, 1) && !list(MAX_DEPTH - 2, 2));
    assert!(list(1, MAX_DEPTH - 2) && !list(2, MAX_DEPTH - 2));
    // A list inside a list starts one level deeper.
    let inner = |members: usize| follows(&format!("f<Pair<S{}>>(x)", ".A".repeat(members)));
    assert!(inner(MAX_DEPTH - 2) && !inner(MAX_DEPTH - 1));
}

/// Each `?` is a level of the tree: a type with more layers than `MAX_DEPTH` allows is too
/// deep, and a type argument list with them does not scan as one.
#[test]
fn optional_layers_should_count_toward_the_nesting_limit() {
    let deep = |n: usize| format!("fn main() {{ let x: i64{} = None }}", "?".repeat(n));
    let codes = [MAX_DEPTH - 8, MAX_DEPTH + 1].map(|n| {
        parsed(&deep(n))
            .diagnostics
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>()
    });
    assert_eq!(codes, [vec![], vec![Code::NestingTooDeep]]);
    assert!(follows(&format!("f<i64{}>(x)", "?".repeat(MAX_DEPTH - 1))));
    assert!(!follows(&format!("f<i64{}>(x)", "?".repeat(MAX_DEPTH))));
    assert!(follows("f<i64??>(x)"));
}

#[test]
fn array_types_should_round_trip() {
    assert_eq!(
        program("fn f(a: [i64], b: [Node]?, c: [Node?], d: [[bool]]) {}"),
        "(fn f ((a [i64]) (b [Node]?) (c [Node?]) (d [[bool]])) unit (block))"
    );
}

#[test]
fn array_type_spans_should_cover_brackets() {
    let f = first_fn("fn f(a: [[i64]?]?) {}");
    assert_eq!(f.params[0].ty.span, Span::new(8, 17));
}

#[test]
fn nested_generic_types_and_comparisons_before_shr_should_parse() {
    let header =
        "struct Box<T> { v: T }\ninterface I<T> {}\ninterface J {}\nfn make<T>() -> T? { None }\n";
    let ok_cases = [
        "fn main() {\n    let b: Box<Box<i64>> = Box(v: Box(v: 1))\n}",
        "fn main() {\n    let b: Box<Box<i64>>= Box(v: Box(v: 1))\n}",
        "fn main() {\n    let b: Box<Box<i64,>> = Box(v: Box(v: 1))\n}",
        "fn main() {\n    let b = make<Box<i64,>>()\n}",
        "fn main() {\n    let b: Box<Box<Box<i64>>> = Box(v: Box(v: Box(v: 1)))\n}",
        "fn main() {\n    let b = make<Box<i64>>()\n}",
        "fn main() {\n    let a = 1; let b = 8; let c = 1\n    print(a < b >> (c))\n}",
        "fn main() {\n    let a = 1; let b = 8; let c = 8; let d = 1\n    print(a < b && c >> (d) > 0)\n}",
        "fn main() {\n    let a = 8; let b = 2\n    print(a > b)\n    print(a >> 1 > b)\n}",
        "fn main() {\n    let x = 8 >>\n        1\n}",
        "struct Fields {\n    b: Box<Box<i64>>\n    c: i64\n}\nfn main() {}",
        "fn f<T: I<i64>>(x: T) {}\nfn main() {}",
        "fn g<T: I<Box<i64>>\n& J>(x: T) {}\nfn main() {}",
        "struct Fields {\n    b: Box<Box<i64>>; c: i64\n}\nfn main() {}",
    ];
    for case in ok_cases {
        let src = format!("{header}{case}\n");
        let p = parsed(&src);
        let errors: Vec<_> = p
            .diagnostics
            .iter()
            .filter(|d| d.severity() == crate::Severity::Error)
            .collect();
        assert!(
            errors.is_empty(),
            "expected no errors for:\n{src}\ngot: {errors:?}"
        );
    }
    // Extra closing `>` past a list reports E0011 without underflowing.
    for bad in [
        "fn f<T>>(x: T) {}\nfn main() {}",
        "extend<T>> Box<T> {}\nfn main() {}",
    ] {
        let src = format!("{header}{bad}\n");
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::Expected, "{src}");
    }
    // A `{` on a new line after a `>>` return type reports E0004.
    let src = format!("{header}fn make2() -> Box<Box<i64>>\n{{\n}}\nfn main() {{}}\n");
    let d = parse_diagnostic(&src);
    assert_eq!(d.code(), Code::BraceOnNewLine, "{src}");
}

#[test]
fn scan_list_should_split_shr_eq_and_catch_chained_bitwise_between_comparisons() {
    // GIVEN an expression-position generic list terminated by `>>=`
    let src = "fn main() {\n    let _x = f<Box<i64>>= 1\n}\n";
    // WHEN parsed, type_args_follow splits `>>=` twice before rejecting `=`
    let d = parse_diagnostic(src);
    assert_eq!(d.code(), Code::Expected, "{src}");

    // GIVEN a comparison bracket whose inner operand chains bitwise ops on either side
    for expr in ["a > 0 & b & c > 0", "a > 0 | b & c > 0"] {
        let src = format!("fn main() {{\n    let _x = {expr}\n}}\n");
        let d = parse_diagnostic(&src);
        assert_eq!(d.code(), Code::NeedsParentheses, "{expr}");
    }
}

#[test]
fn function_types_should_parse_modes_grouping_and_optional_niches() {
    // GIVEN type aliases covering empty params, right-associative arrows, optional niches,
    // parenthesized single types, parameter modes, and `unit`
    let cases = [
        ("() -> unit", "() -> unit"),
        ("(i64) -> (i64) -> i64", "(i64) -> (i64) -> i64"),
        ("(() -> unit)?", "(() -> unit)?"),
        ("() -> unit?", "() -> unit?"),
        ("(T)", "T"),
        (
            "(mut [i64], move File) -> unit",
            "(mut [i64], move File) -> unit",
        ),
        ("(unit) -> unit", "(unit) -> unit"),
        ("(i64,) -> unit", "(i64) -> unit"),
    ];
    // WHEN parsed as `type A = <ty>`
    // THEN each alias parses without diagnostics and formats cleanly
    for (written, expected) in cases {
        let src = format!("type A = {written}\nfn main() {{}}\n");
        let p = parsed(&src);
        assert!(p.diagnostics.is_empty(), "{written}: {:?}", p.diagnostics);
        let Item::Alias(alias) = &p.program.items[0] else {
            panic!("expected type alias for {written}");
        };
        assert_eq!(alias.ty.to_string(), expected, "{written}");
    }
    // Check `(() -> unit)?` puts `?` on the outer `TypeExpr`, while `() -> unit?` puts it on
    // `ret`.
    let opt_fn = parsed("type A = (() -> unit)?\nfn main() {}\n");
    let Item::Alias(opt_fn_alias) = &opt_fn.program.items[0] else {
        panic!("expected type alias");
    };
    assert_eq!(opt_fn_alias.ty.optional, 1);
    let opt_ret = parsed("type A = () -> unit?\nfn main() {}\n");
    let Item::Alias(opt_ret_alias) = &opt_ret.program.items[0] else {
        panic!("expected type alias");
    };
    assert_eq!(opt_ret_alias.ty.optional, 0);
    // Check `(mut i64)` without `->` fails cleanly.
    let missing_arrow = parse_diagnostic("type A = (mut i64)\nfn main() {}\n");
    assert_eq!(missing_arrow.code(), Code::Expected);
}

#[test]
fn scan_type_should_accept_function_types_and_keep_comparisons() {
    // GIVEN expression-position generic arguments with function types
    let ok = [
        "fn main() { let _ = Option<(i64) -> i64>.None }\n",
        "fn main() { let _ = Option<() -> unit>.None }\n",
        "fn ignore<T>() -> i64 { 0 }\nfn main() { print(ignore<() -> unit>()) }\n",
        "fn main() { let _ = Option<(mut [i64], move File) -> unit>.None }\n",
        "fn main() { let _ = Option<(i64,) -> unit>.None }\n",
        "fn main() { let _ = Option<(() -> unit)?>.None }\n",
        "fn main() { f(a < (b), c > (d)) }\n",
    ];
    // WHEN parsed
    // THEN each parses without diagnostics
    for src in ok {
        let p = parsed(src);
        assert!(p.diagnostics.is_empty(), "{src}: {:?}", p.diagnostics);
    }
}

#[test]
fn bar_chain_should_parse_flat() {
    // GIVEN result types written with `|`, parentheses, `any`, and function types
    let alias_ty = |written: &str| {
        let src = format!("type T = {written}\nfn main() {{}}\n");
        let p = parsed(&src);
        assert!(p.diagnostics.is_empty(), "{written}: {:?}", p.diagnostics);
        let Item::Alias(alias) = &p.program.items[0] else {
            panic!("expected type alias for {written}");
        };
        alias.ty.clone()
    };
    let name = |s: &str| Symbol::intern(s);

    // WHEN `i64 | A | B` is parsed
    // THEN it produces one flat `TypeKind::Result` with two error entries
    let flat = alias_ty("i64 | A | B");
    assert_eq!(flat.optional, 0);
    let crate::ast::TypeKind::Result { ok, errs } = &flat.kind else {
        panic!("expected flat TypeKind::Result");
    };
    assert!(matches!(ok.kind, crate::ast::TypeKind::Name(s) if s == name("i64")));
    assert_eq!(errs.len(), 2);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("A")));
    assert!(matches!(errs[1].0.kind, crate::ast::TypeKind::Name(s) if s == name("B")));

    // WHEN `(i64 | A) | B` is parsed
    // THEN the inner grouped result stays nested inside `ok`
    let nested = alias_ty("(i64 | A) | B");
    let crate::ast::TypeKind::Result { ok, errs } = &nested.kind else {
        panic!("expected nested TypeKind::Result");
    };
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("B")));
    let crate::ast::TypeKind::Result {
        ok: inner_ok,
        errs: inner_errs,
    } = &ok.kind
    else {
        panic!("expected inner TypeKind::Result in ok");
    };
    assert!(matches!(inner_ok.kind, crate::ast::TypeKind::Name(s) if s == name("i64")));
    assert_eq!(inner_errs.len(), 1);
    assert!(matches!(inner_errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("A")));

    // WHEN `any Display | string` is parsed
    // THEN `any Display` is the success type and `string` is the error type
    let any_ok = alias_ty("any Display | string");
    let crate::ast::TypeKind::Result { ok, errs } = &any_ok.kind else {
        panic!("expected TypeKind::Result for any Display | string");
    };
    assert!(matches!(&ok.kind, crate::ast::TypeKind::Any(inner)
        if matches!(inner.kind, crate::ast::TypeKind::Name(s) if s == name("Display"))));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("string")));

    // WHEN `(() -> unit) | IoError` is parsed
    // THEN the grouped function type is `ok` and `IoError` is `errs[0]`
    let fn_ok = alias_ty("(() -> unit) | IoError");
    let crate::ast::TypeKind::Result { ok, errs } = &fn_ok.kind else {
        panic!("expected TypeKind::Result for (() -> unit) | IoError");
    };
    assert!(matches!(ok.kind, crate::ast::TypeKind::Function { .. }));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("IoError")));
}

#[test]
fn bar_in_a_type_argument_list_should_scan() {
    // GIVEN expression-position calls and paths whose type arguments contain `|`
    let first_expr = |src: &str| {
        let f = first_fn(&format!("fn main() {{ {src} }}"));
        let StmtKind::Expr(expr) = &f.body.stmts[0].kind else {
            panic!("expected expression statement for {src}");
        };
        expr.clone()
    };
    let name = Symbol::intern;

    // WHEN `id<i64 | string>(x)` is parsed
    // THEN its single type argument is a flat `TypeKind::Result`
    let call_simple = first_expr("id<i64 | string>(x)");
    let ExprKind::Call { types, .. } = &call_simple.kind else {
        panic!("expected Call for id<i64 | string>(x)");
    };
    assert_eq!(types.len(), 1);
    assert_eq!(types[0].optional, 0);
    let crate::ast::TypeKind::Result { ok, errs } = &types[0].kind else {
        panic!("expected Result type arg for id<i64 | string>(x)");
    };
    assert!(matches!(ok.kind, crate::ast::TypeKind::Name(s) if s == name("i64")));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("string")));

    // WHEN `id<() -> i64 | string>(f)` is parsed
    // THEN it is a function type returning `i64 | string`, not a result type
    let call_fn_ret = first_expr("id<() -> i64 | string>(f)");
    let ExprKind::Call { types, .. } = &call_fn_ret.kind else {
        panic!("expected Call for id<() -> i64 | string>(f)");
    };
    assert_eq!(types.len(), 1);
    let crate::ast::TypeKind::Function { params, ret } = &types[0].kind else {
        panic!("expected Function type arg for id<() -> i64 | string>(f)");
    };
    assert_eq!(params.as_slice(), []);
    let crate::ast::TypeKind::Result { ok, errs } = &ret.kind else {
        panic!("expected Result return type for id<() -> i64 | string>(f)");
    };
    assert!(matches!(ok.kind, crate::ast::TypeKind::Name(s) if s == name("i64")));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("string")));

    // WHEN `id<(() -> unit) | IoError>(f)` is parsed
    // THEN the grouped function type is `ok` and `IoError` is `errs[0]`
    let call_fn_ok = first_expr("id<(() -> unit) | IoError>(f)");
    let ExprKind::Call { types, .. } = &call_fn_ok.kind else {
        panic!("expected Call for id<(() -> unit) | IoError>(f)");
    };
    assert_eq!(types.len(), 1);
    let crate::ast::TypeKind::Result { ok, errs } = &types[0].kind else {
        panic!("expected Result type arg for id<(() -> unit) | IoError>(f)");
    };
    assert!(matches!(ok.kind, crate::ast::TypeKind::Function { .. }));
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("IoError")));

    // WHEN `id<(i64 | string) | IoError>(x)` is parsed
    // THEN the inner grouped result sits inside `ok` and `IoError` is `errs[0]`
    let call_nested = first_expr("id<(i64 | string) | IoError>(x)");
    let ExprKind::Call { types, .. } = &call_nested.kind else {
        panic!("expected Call for id<(i64 | string) | IoError>(x)");
    };
    assert_eq!(types.len(), 1);
    let crate::ast::TypeKind::Result { ok, errs } = &types[0].kind else {
        panic!("expected outer Result type arg for id<(i64 | string) | IoError>(x)");
    };
    assert_eq!(errs.len(), 1);
    assert!(matches!(errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("IoError")));
    let crate::ast::TypeKind::Result {
        ok: inner_ok,
        errs: inner_errs,
    } = &ok.kind
    else {
        panic!("expected inner Result type arg in ok");
    };
    assert!(matches!(inner_ok.kind, crate::ast::TypeKind::Name(s) if s == name("i64")));
    assert_eq!(inner_errs.len(), 1);
    assert!(matches!(inner_errs[0].0.kind, crate::ast::TypeKind::Name(s) if s == name("string")));

    // WHEN `id<(i64 | string)?>(x)` and `id<i64 | A | B>(x)` are parsed
    // THEN optional grouping and flat `|` chains scan cleanly
    let call_opt = first_expr("id<(i64 | string)?>(x)");
    let ExprKind::Call { types, .. } = &call_opt.kind else {
        panic!("expected Call for id<(i64 | string)?>(x)");
    };
    assert_eq!(types.len(), 1);
    assert_eq!(types[0].optional, 1);
    assert!(matches!(types[0].kind, crate::ast::TypeKind::Result { .. }));

    let call_chain = first_expr("id<i64 | A | B>(x)");
    let ExprKind::Call { types, .. } = &call_chain.kind else {
        panic!("expected Call for id<i64 | A | B>(x)");
    };
    assert_eq!(types.len(), 1);
    let crate::ast::TypeKind::Result { errs, .. } = &types[0].kind else {
        panic!("expected Result type arg for id<i64 | A | B>(x)");
    };
    assert_eq!(errs.len(), 2);
}

#[test]
fn comparison_should_keep_its_parse() {
    // GIVEN expressions with `<`, `|`, and `>` that stay comparisons
    let first_expr = |src: &str| {
        let f = first_fn(&format!("fn main() {{ {src} }}"));
        let StmtKind::Expr(expr) = &f.body.stmts[0].kind else {
            panic!("expected expression statement for {src}");
        };
        expr.clone()
    };
    let name = Symbol::intern;

    // WHEN `f(a < b, c > d)` and `f(a < (b), c > (d))` are parsed
    // THEN each stays a call with two comparison arguments
    for src in ["f(a < b, c > d)", "f(a < (b), c > (d))"] {
        let e = first_expr(src);
        let ExprKind::Call { args, .. } = &e.kind else {
            panic!("expected Call for {src}");
        };
        assert_eq!(args.len(), 2, "{src}");
        assert!(
            matches!(args[0].value.kind, ExprKind::Compare { .. }),
            "{src}"
        );
        assert!(
            matches!(args[1].value.kind, ExprKind::Compare { .. }),
            "{src}"
        );
    }

    // WHEN `x < y | z.len()` is parsed
    // THEN `|` binds tighter than `<` so it stays a comparison whose right side is `y | z.len()`
    let e = first_expr("x < y | z.len()");
    let ExprKind::Compare { ops, operands, .. } = &e.kind else {
        panic!("expected Compare for x < y | z.len()");
    };
    assert_eq!(ops, &[crate::ast::CompareOp::Lt]);
    assert_eq!(operands.len(), 2);
    let ExprKind::Binary { op, lhs, rhs, .. } = &operands[1].kind else {
        panic!("expected Binary rhs for x < y | z.len()");
    };
    assert_eq!(*op, crate::ast::BinaryOp::BitOr);
    assert!(matches!(lhs.kind, ExprKind::Name(s) if s == name("y")));
    assert!(matches!(rhs.kind, ExprKind::MethodCall { .. }));

    // WHEN `a < b | c > d` is parsed (no `(` or `.` after `>`)
    // THEN the parser reports E0195 because it stays two comparisons joined by `|`
    let d = parse_diagnostic("fn main() { a < b | c > d }");
    assert_eq!(d.code(), Code::NeedsParentheses);

    // Changed expectations (ADR 0059 Option A): accepting `|` inside `<...>` matches the
    // existing ambiguity of `f(a < b, d > (e))`, so both below parse as `a<..., d>(e)`.
    for src in ["f(a < b | c, d > (e))", "f(a < (b | c), d > (e))"] {
        let e = first_expr(src);
        let ExprKind::Call { callee, args, .. } = &e.kind else {
            panic!("expected Call for {src}");
        };
        assert_eq!(callee.name, name("f"), "{src}");
        assert_eq!(args.len(), 1, "{src}");
        let ExprKind::Call {
            callee: inner_callee,
            types,
            args: inner_args,
            ..
        } = &args[0].value.kind
        else {
            panic!("expected inner Call a<..., d>(e) for {src}");
        };
        assert_eq!(inner_callee.name, name("a"), "{src}");
        assert_eq!(types.len(), 2, "{src}");
        assert!(
            matches!(types[0].kind, crate::ast::TypeKind::Result { .. }),
            "{src}"
        );
        assert!(
            matches!(types[1].kind, crate::ast::TypeKind::Name(s) if s == name("d")),
            "{src}"
        );
        assert_eq!(inner_args.len(), 1, "{src}");
    }
}

#[test]
fn scan_of_a_bar_chain_should_stay_linear() {
    // GIVEN long `|` chains in type-argument lists and in comparison chains
    let scanned_type_arg = |n: usize| {
        let chain = vec!["i64"; n].join(" | ");
        SCANNED.set(0);
        first_fn(&format!("fn main() {{ id<{chain}>(x) }}"));
        SCANNED.get()
    };
    let scanned_cmp = |n: usize| {
        let chain = vec!["a < a"; n].join(" | ");
        SCANNED.set(0);
        drop(parsed(&format!("fn main() {{ print({chain}) }}")));
        SCANNED.get()
    };
    // WHEN scanned at sizes 1000, 2000, and 3000
    // THEN the token scan count stays linear
    crate::mir::tests::assert_near_linear(
        scanned_type_arg(1000),
        scanned_type_arg(2000),
        scanned_type_arg(3000),
    );
    crate::mir::tests::assert_near_linear(scanned_cmp(1000), scanned_cmp(2000), scanned_cmp(3000));
}
