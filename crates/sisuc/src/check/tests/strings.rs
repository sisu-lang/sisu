//! `string`: literals, `+`, comparison, `len()`, and the operators and tests it does not take.

use super::*;
use crate::diagnostic::{NAME_STEPS, string_index_names};

/// `src` with an empty `main` after it.
fn with_main(src: &str) -> String {
    format!("{src}\nfn main() {{}}")
}

/// A function `f` over `params`, whose body is the one statement `body`, on line 2.
fn body(params: &str, body: &str) -> String {
    with_main(&format!("fn f({params}) {{\n    {body}\n}}"))
}

/// Asserts that `src`, whose `f` takes `c: bool, a: string`, binds `a` to one temporary and
/// then the `if` over `c` to another, and applies `op` to the two in that order.
fn spills(src: &str, op: &str) {
    let printed = lowered(src);
    let temporaries = printed
        .split_once("(block (let #")
        .and_then(|(_, rest)| rest.split_once(" a#1) (let #"))
        .and_then(|(a, rest)| Some((a, rest.split_once(" (if c#0")?.0)));
    let Some((a, b)) = temporaries else {
        panic!("no spill in {printed}");
    };
    for id in [a, b] {
        assert!(id.parse::<usize>().is_ok(), "{id} in {printed}");
    }
    assert_ne!(a, b, "{printed}");
    let applied = format!("({op} #{a} #{b})");
    assert!(printed.contains(&applied), "{applied} in {printed}");
}

/// An operand of `+` that exits after a `string` one binds the `string` first.
#[test]
fn concat_spills() {
    spills(
        "fn f(c: bool, a: string, b: string) -> string {\n    a + (if c { return \"\" } else { b })\n}\nfn main() {}",
        "concat",
    );
}

/// A comparison of two `string`s whose right operand exits binds the left one first.
#[test]
fn compare_spills() {
    spills(
        "fn f(c: bool, a: string, b: string) -> bool {\n    a < (if c { return false } else { b })\n}\nfn main() {}",
        "<",
    );
}

/// A part of an interpolation that exits after a `string` part binds the `string` first.
#[test]
fn interpolation_spills() {
    spills(
        "fn f(c: bool, a: string) -> string {\n    \"{a}{ if c { return \"\" } else { 1 } }\"\n}\nfn main() {}",
        "interp",
    );
}

/// A function `g` over `id`, whose body is the statement `stmt` on line 2 and then `0`.
fn in_g(stmt: &str) -> String {
    format!(
        "fn id(x: string) -> string {{ x }}\nfn g() -> i64 {{\n    {stmt}\n    0\n}}\nfn main() {{}}"
    )
}

/// A string literal with a part that never finishes never finishes. E0043 underlines the first
/// such part, as it does for the operand of any other expression, and not the whole literal.
#[test]
fn a_never_part_of_a_literal_as_a_value_should_give_e0043_at_the_part() {
    // Each row: the statement, the text that E0043 underlines, and the codes by position.
    let rows: &[(&str, Option<&str>, &[Code])] = &[
        (
            "let s = \"a{return 1}b\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = \"a{1}b{return 1}c\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = \"a{return 1:>5}b\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = \"a\" + \"{return 1}\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        // A literal inside a part: the inner part, not the inner literal.
        (
            "let s = \"a{ \"b{return 1}\" }c\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = \"a{ \"b{return 1}\":>5}c\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        // The first part wins, also when a later inner literal sets the same slot.
        (
            "let s = \"a{return 1}b{return 2}\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = \"x{ \"b{return 1}\" }{ \"c{return 2}\" }\"",
            Some("return 1"),
            &[Code::NoValue],
        ),
        // A literal of an earlier statement does not move the underline of a part that is not a
        // literal.
        (
            "print(\"p{return 1}\")\n    let s = \"a{ { return 2 } }b\"",
            Some("{ return 2 }"),
            &[Code::PrintNever, Code::NoValue],
        ),
        // A part that is not a literal itself is underlined whole.
        (
            "let s = \"a{ { return 1 } }b\"",
            Some("{ return 1 }"),
            &[Code::NoValue],
        ),
        (
            "let s = id(id(\"a{return 1}\"))",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "let s = (\"a{return 1}b\")",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "match \"a{return 1}b\" {\n        _ => print(1)\n    }",
            Some("return 1"),
            &[Code::NoValue],
        ),
        (
            "if \"a{return 1}b\" { print(1) }",
            Some("return 1"),
            &[Code::NoValue],
        ),
        // The part failed too: the mismatch of the inner `return`, then the literal's E0043.
        (
            "let s = \"a{ {return \"z\"} }b\"",
            Some("{return \"z\"}"),
            &[Code::NoValue, Code::Mismatch],
        ),
    ];
    for &(stmt, under, expected) in rows {
        codes_under(stmt, &in_g(stmt), under, expected);
    }
    codes_under(
        "return in a string function",
        "fn g() -> string {\n    return \"a{return \"x\"}b\"\n}\nfn main() {}",
        Some("return \"x\""),
        &[Code::NoValue],
    );
}

/// A never literal that is the value of a block or an arm, and any other never operand, has the
/// underline it had: the whole expression that never finishes.
#[test]
fn a_never_literal_as_the_value_of_a_block_should_give_e0043_at_the_whole() {
    // Each row: the statement, the text that E0043 underlines, and the codes by position.
    let rows: &[(&str, Option<&str>, &[Code])] = &[
        (
            "let s = { \"a{return 1}b\" }",
            Some("{ \"a{return 1}b\" }"),
            &[Code::NoValue],
        ),
        (
            "let s = match 1 { _ => \"a{return 1}b\" }",
            Some("match 1 { _ => \"a{return 1}b\" }"),
            &[Code::NoValue],
        ),
        // Unchanged: other operands were underlined already.
        ("let s = [1, return 1]", Some("return 1"), &[Code::NoValue]),
        ("let s = 1 + return 1", Some("return 1"), &[Code::NoValue]),
        (
            "let s = if true { return 1 } else { return 2 }",
            Some("if true { return 1 } else { return 2 }"),
            &[Code::NoValue],
        ),
    ];
    for &(stmt, under, expected) in rows {
        codes_under(stmt, &in_g(stmt), under, expected);
    }
}

/// A spec's alignment defaults by type: numbers right, the rest left. Precision needs an `f64`;
/// on an `i64` the safe fix converts it.
#[test]
fn format_spec_should_default_its_alignment_by_type_and_take_a_precision_for_an_f64_only() {
    let params = "n: i64, b: u8, x: f64, s: string, c: char, t: bool";
    for (statement, part) in [
        ("print(\"{n:5}\")", "(fmt n#0 \">5\")"),
        ("print(\"{b:5}\")", "(fmt b#1 \">5\")"),
        ("print(\"{x:5}\")", "(fmt x#2 \">5\")"),
        ("print(\"{s:5}\")", "(fmt s#3 \"<5\")"),
        ("print(\"{c:5}\")", "(fmt c#4 \"<5\")"),
        ("print(\"{t:5}\")", "(fmt t#5 \"<5\")"),
        ("print(\"{n:<5}\")", "(fmt n#0 \"<5\")"),
        ("print(\"{s:^5}\")", "(fmt s#3 \"^5\")"),
        ("print(\"{x:.2}\")", "(fmt x#2 \".2\")"),
        ("print(\"{x:>8.2}\")", "(fmt x#2 \">8.2\")"),
        // `formats` indexes the parts, text pieces included.
        (
            "print(\"a{n}b{x:.2}\")",
            "(interp \"a\" n#0 \"b\" (fmt x#2 \".2\"))",
        ),
    ] {
        contains(&body(params, statement), &[part]);
    }
    let src = body(params, "print(\"{n:.2}\")");
    let d = diagnostic(&src, Code::PrecisionNeedsF64, (2, 14, ":.2"), &[]);
    assert_eq!(fixes(&src, &d), []);
    for statement in [
        "print(\"{s:.2}\")",
        "print(\"{b:.2}\")",
        "print(\"{c:.2}\")",
    ] {
        let src = body(params, statement);
        let d = diagnostic(&src, Code::PrecisionNeedsF64, (2, 14, ":.2"), &[]);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
    // A part that is already reported gets no precision error.
    let params = "xs: [i64]?, n: i64";
    codes(
        &body(params, "print(\"{if true { 1 }:.2}\")"),
        &[(Code::NoValue, (2, 13))],
    );
    codes(
        &body(params, "print(\"{nope:.2}\")"),
        &[(Code::BindingNotFound, (2, 13))],
    );
}

/// `src` with a struct `P` and a function `g` after it, on lines that come after `body`'s.
fn with_items(src: &str) -> String {
    format!("{src}\nstruct P {{\n    name: string\n}}\nfn g(x: i64) -> i64 {{\n    x\n}}")
}

/// A `string` joined to a `print`ed value that is not one: in each row, the statement on line 2,
/// the operand reported, the other operand's secondary label, and the statement the unsafe fix
/// makes of line 2, if there is one.
type ConcatRow<'a> = (
    &'a str,
    (usize, usize, &'a str),
    &'a [(usize, usize)],
    Option<&'a str>,
);

fn concat_rows(rows: &[ConcatRow<'_>]) {
    let params = "s: string, o: string?, c: char, n: i64, xs: [i64], p: P";
    for &(statement, pos, other, fixed) in rows {
        let src = with_items(&body(params, statement));
        let d = diagnostic(&src, Code::Mismatch, pos, other);
        let found = fixes(&src, &d);
        match fixed {
            Some(fixed) => {
                assert_eq!(found.len(), 1, "{src}");
                assert!(!found[0].0, "{src}: the fix is unsafe");
                assert_eq!(applied(&src, &d), with_items(&body(params, fixed)));
            }
            None => assert_eq!(found, [], "{src}"),
        }
    }
}

/// GIVEN a `string` beside an `if` of numbers, which has an open type until the `+` joins it
/// WHEN the program is checked
/// THEN the `if` is reported against the `string`, with the interpolation fix
#[test]
fn string_beside_a_nested_join_should_keep_the_interpolation_fix() {
    let params = "b: bool";
    let src = with_items(&body(params, "print(\"s\" + if b { 1 } else { 2 })"));
    let d = diagnostic(
        &src,
        Code::Mismatch,
        (2, 17, "if b { 1 } else { 2 }"),
        &[(2, 11)],
    );
    let found = fixes(&src, &d);
    assert_eq!(found.len(), 1, "{src}");
    assert_eq!(
        applied(&src, &d),
        with_items(&body(params, "print(\"s{if b { 1 } else { 2 }}\")"))
    );
}

#[test]
fn a_concat_with_another_type_should_report_its_operand_and_fix() {
    concat_rows(&[
        (
            "print(s + c)",
            (2, 15, "c"),
            &[(2, 11)],
            Some("print(\"{s}{c}\")"),
        ),
        (
            "print(1 + s)",
            (2, 11, "1"),
            &[(2, 15)],
            Some("print(\"{1}{s}\")"),
        ),
        // A `char` before a `string` is joined, not arithmetic.
        (
            "print(c + s)",
            (2, 11, "c"),
            &[(2, 15)],
            Some("print(\"{c}{s}\")"),
        ),
        (
            "print(\"count: \" + n)",
            (2, 23, "n"),
            &[(2, 11)],
            Some("print(\"count: {n}\")"),
        ),
        (
            "print(n + \" items\")",
            (2, 11, "n"),
            &[(2, 15)],
            Some("print(\"{n} items\")"),
        ),
        ("print(s + xs)", (2, 15, "xs"), &[(2, 11)], None),
        // A `string?` makes the `+` a join and is the one reported, in either order; the other
        // operand is no `string`, so it gets no label and no fix.
        ("print(o + 1)", (2, 11, "o"), &[], None),
        ("print(1 + o)", (2, 15, "o"), &[], None),
        // A `string` after an operand that is no number still drives.
        (
            "print(true + s)",
            (2, 11, "true"),
            &[(2, 18)],
            Some("print(\"{true}{s}\")"),
        ),
        ("print(xs + s)", (2, 11, "xs"), &[(2, 16)], None),
        ("print(p + s)", (2, 11, "p"), &[(2, 15)], None),
        // So does one under an expected `u8`, in either place.
        (
            "let b: u8 = true + s",
            (2, 17, "true"),
            &[(2, 24)],
            Some("let b: u8 = \"{true}{s}\""),
        ),
        (
            "let b: u8 = s + n",
            (2, 21, "n"),
            &[(2, 17)],
            Some("let b: u8 = \"{s}{n}\""),
        ),
        // A `string` decides the join before an expected `u8` reaches the other operand.
        (
            "let b: u8 = (1 + n) + s",
            (2, 17, "(1 + n)"),
            &[(2, 27)],
            Some("let b: u8 = \"{(1 + n)}{s}\""),
        ),
        // A `[]` or a `None` has no type of its own: it is the literal that cannot be a
        // `string`, beside the `string` it would join, in either place.
        ("let b: u8 = [] + s", (2, 17, "[]"), &[(2, 22)], None),
        ("print(None + s)", (2, 11, "None"), &[(2, 18)], None),
        ("print(s + [])", (2, 15, "[]"), &[(2, 11)], None),
        ("print(s + None)", (2, 15, "None"), &[(2, 11)], None),
        (
            "let b: u8 = 300 + s",
            (2, 17, "300"),
            &[(2, 23)],
            Some("let b: u8 = \"{300}{s}\""),
        ),
    ]);
}

/// A `string?` is the operand reported when a literal comes before it, as when it comes first.
#[test]
fn optional_string_after_literal_should_be_the_one_reported() {
    for (statement, pos) in [
        ("print(None + o)", (2, 18, "o")),
        ("print([] + o)", (2, 16, "o")),
        ("print(1 < o)", (2, 15, "o")),
        ("print(None < o)", (2, 18, "o")),
    ] {
        let src = body("o: string?", statement);
        let d = diagnostic(&src, Code::Mismatch, pos, &[]);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
}

/// Literals, comments, line breaks and statements around the operands decide the unsafe fix.
#[test]
fn concat_mismatch_should_keep_its_layout() {
    concat_rows(&[
        // An interpolated literal joins as a plain one does.
        (
            "print(\"a{s}\" + n)",
            (2, 20, "n"),
            &[(2, 11)],
            Some("print(\"a{s}{n}\")"),
        ),
        // A literal in parentheses is wrapped whole, as any other operand is.
        (
            "print((\"a\") + n)",
            (2, 19, "n"),
            &[(2, 11)],
            Some("print(\"{(\"a\")}{n}\")"),
        ),
        (
            "print(n + (\"a\"))",
            (2, 11, "n"),
            &[(2, 15)],
            Some("print(\"{n}{(\"a\")}\")"),
        ),
        // The unsafe fix would delete the comment between the operands.
        (
            "print(s + // why\n        n)",
            (3, 9, "n"),
            &[(2, 11)],
            None,
        ),
        // A line break between the operands goes with the text the unsafe fix removes.
        (
            "print(s +\n        n)",
            (3, 9, "n"),
            &[(2, 11)],
            Some("print(\"{s}{n}\")"),
        ),
        // Wrapped, an operand that spans lines would break the literal.
        (
            "print(g(1\n    ) + s)",
            (2, 11, "g(1\n    )"),
            &[(3, 9)],
            None,
        ),
        (
            "print(s + (n // c\n    ))",
            (2, 15, "(n // c\n    )"),
            &[(2, 11)],
            None,
        ),
        // A compound assignment is a statement, which a rewrite would break; its place, a local
        // or a field, is the `string`.
        ("let mut t = s\n    t += n", (3, 10, "n"), &[(3, 5)], None),
        (
            "let mut p2 = p\n    p2.name += n",
            (3, 16, "n"),
            &[(3, 5)],
            None,
        ),
        ("print(s - s)", (2, 11, "s"), &[], None),
    ]);
}

/// A join under a `u8` is checked again with no expected type, and a join inside it only once
/// more, so each `u8` parameter around a join adds to the work instead of doubling it.
#[test]
fn nested_joins_check_in_quadratic_time() {
    const LEVELS: usize = 40;
    let mut value = "b".to_owned();
    for _ in 0..LEVELS {
        value = format!("h({value}) + s");
    }
    let src = with_main(&format!(
        "fn h(b: u8) -> u8 {{\n    b\n}}\nfn f(b: u8, s: string) {{\n    let c: u8 = {value}\n}}"
    ));
    let ds = diags(&src);
    assert_eq!(ds.len(), LEVELS, "{ds:?}");
    assert!(ds.iter().all(|d| d.code() == Code::Mismatch), "{ds:?}");
}

/// The operands of an ordering join, and a conflict reports at the operator (Task 5d-2); `==`
/// reports the pair.
#[test]
fn a_string_compared_with_another_type_should_report_at_the_operator() {
    let params = "s: string, n: i64";
    let operands: &[(usize, usize)] = &[(2, 11), (2, 15)];
    for (statement, code, pos, labels) in [
        ("print(s < n)", Code::Mismatch, (2, 13, "<"), operands),
        ("print(n < s)", Code::Mismatch, (2, 13, "<"), operands),
        ("print(s == n)", Code::CannotCompare, (2, 11, "s == n"), &[]),
    ] {
        let src = body(params, statement);
        let d = diagnostic(&src, code, pos, labels);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
}

/// `len()`, `chars()`, `bytes()` and `words()` are the methods; a near miss offers one of them.
#[test]
fn string_methods() {
    for (method, fix) in [
        ("push", None),
        ("lem", Some("len")),
        ("char", Some("chars")),
        ("byte", Some("bytes")),
        ("word", Some("words")),
    ] {
        let src = format!("fn main() {{\n    \"a\".{method}()\n}}");
        let d = diagnostic(&src, Code::NoMember, (2, 9, method), &[]);
        let expected: Vec<FixAt<'_>> = fix
            .map(|fix| (false, vec![(2, 9, method, fix.to_owned())]))
            .into_iter()
            .collect();
        assert_eq!(fixes(&src, &d), expected);
    }
    for method in ["len", "chars", "bytes"] {
        codes(
            &format!("fn main() {{\n    print(\"a\".{method}(1))\n}}"),
            &[(Code::ArgumentCount, (2, 11))],
        );
    }
}

/// `?.` gives an optional array.
#[test]
fn safe_words() {
    let (program, ds) = checked("fn f(s: string?) {\n    let ws = s?.words()\n}\nfn main() {}");
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("no errors");
    assert!(program.to_string().contains("(words "), "{program}");
    assert_eq!(
        program.functions[0].locals.last().expect("a local").ty,
        Type::optional(Type::array(Type::STRING))
    );
}

/// `string(x)` with a `string` is already one, and removing the call is safe. Any other type
/// but `[char]` is a mismatch at the argument: a value that interpolation prints is offered
/// interpolation, as an unsafe fix; any other has no fix.
#[test]
fn string_call() {
    let params = "s: string, t: string, xs: [u8], n: i64, b: u8, c: char, ok: bool, p: P";
    let rows = [
        // (statement, code, the argument, the statement the fix makes if there is one, safe)
        (
            "print(string(s))",
            Code::AlreadyConverted,
            (2, 18, "s"),
            Some(("print(s)", true)),
        ),
        (
            "print(string(\"hi!\"))",
            Code::AlreadyConverted,
            (2, 18, "\"hi!\""),
            Some(("print(\"hi!\")", true)),
        ),
        (
            "print(string(s + t))",
            Code::AlreadyConverted,
            (2, 18, "s + t"),
            Some(("print((s + t))", true)),
        ),
        (
            "print(string(n))",
            Code::Mismatch,
            (2, 18, "n"),
            Some(("print(\"{n}\")", false)),
        ),
        (
            "print(string(1))",
            Code::Mismatch,
            (2, 18, "1"),
            Some(("print(\"{1}\")", false)),
        ),
        (
            "print(string(b))",
            Code::Mismatch,
            (2, 18, "b"),
            Some(("print(\"{b}\")", false)),
        ),
        (
            "print(string(c))",
            Code::Mismatch,
            (2, 18, "c"),
            Some(("print(\"{c}\")", false)),
        ),
        (
            "print(string(ok))",
            Code::Mismatch,
            (2, 18, "ok"),
            Some(("print(\"{ok}\")", false)),
        ),
        (
            "print(string(n + 1))",
            Code::Mismatch,
            (2, 18, "n + 1"),
            Some(("print(\"{n + 1}\")", false)),
        ),
        // A line break after the argument is deleted with the `)`, and leaves a literal on one
        // line.
        (
            "print(string(n\n    ))",
            Code::Mismatch,
            (2, 18, "n"),
            Some(("print(\"{n}\")", false)),
        ),
        // An array of anything but `char`, and a class, have no text to interpolate.
        ("print(string(xs))", Code::Mismatch, (2, 18, "xs"), None),
        ("print(string(p))", Code::Mismatch, (2, 18, "p"), None),
        // The unsafe fix would delete the comment, or put a line break in a literal.
        (
            "print(string(\n        // why\n        n))",
            Code::Mismatch,
            (4, 9, "n"),
            None,
        ),
        (
            "print(string(g(1\n    )))",
            Code::Mismatch,
            (2, 18, "g(1\n    )"),
            None,
        ),
    ];
    for (statement, code, pos, fixed) in rows {
        let src = with_items(&body(params, statement));
        let d = diagnostic(&src, code, pos, &[]);
        let found = fixes(&src, &d);
        match fixed {
            Some((fixed, safe)) => {
                assert_eq!(found.len(), 1, "{src}");
                assert_eq!(found[0].0, safe, "{src}");
                assert_eq!(applied(&src, &d), with_items(&body(params, fixed)));
                // Either fix leaves a program that checks.
                clean(&with_items(&body(params, fixed)));
            }
            None => assert_eq!(found, [], "{src}"),
        }
    }
}

/// A literal in parentheses is still already a `string`: E0054 at the parentheses, and the same
/// fix as for any other value.
#[test]
fn string_of_a_parenthesized_literal_should_be_already_converted() {
    let src = with_items(&body("", "print(string((\"a\")))"));
    let d = diagnostic(&src, Code::AlreadyConverted, (2, 18, "(\"a\")"), &[]);
    let found = fixes(&src, &d);
    assert_eq!(found.len(), 1, "{src}");
    assert!(found[0].0, "{src}");
    assert_eq!(applied(&src, &d), with_items(&body("", "print((\"a\"))")));
}

/// A string literal that never finishes, as an argument of a call that fails for it, is
/// underlined at its first part that never finishes, as it is as a value. A block, a `loop` and an
/// array keep their own span.
#[test]
fn a_never_part_of_a_literal_as_an_argument_should_be_underlined_at_the_part() {
    const V: Code = Code::NoValue;
    const T: Code = Code::TypeArgument;
    const P: Code = Code::PrintNever;
    const L: Code = Code::LabeledArgument;
    const N: Code = Code::BindingNotFound;
    with_prelude();
    let rows: &[(&str, &[(Code, &str)])] = &[
        (r#"pick("a{return 1}b", "c")"#, &[(V, "return 1")]),
        (r#"pick("c", "a{return 1}b")"#, &[(V, "return 1")]),
        (
            r#"pick("a{return 1}b", "x{return 2}y")"#,
            &[(T, "return 1"), (V, "return 2")],
        ),
        (r#"let b = Some("p{return 1}q")"#, &[(T, "return 1")]),
        (r#"let b = id("p{return 1}q")"#, &[(T, "return 1")]),
        (
            r#"let b: string? = Some("p{return 1}q")"#,
            &[(V, "return 1")],
        ),
        (r#"let b = Ok("p{return 1}q")"#, &[(T, "return 1")]),
        (r#"let b = R.A("p{return 1}q")"#, &[(T, "return 1")]),
        (r#"let b = Bx().wrap("p{return 1}q")"#, &[(T, "return 1")]),
        (
            r#"let b = id(x: "p{return 1}q")"#,
            &[(L, "(«x»"), (T, "return 1")],
        ),
        (r#"let b = id(("p{return 1}q"))"#, &[(T, "return 1")]),
        (r#"let b = id("a{1}b{return 1}c")"#, &[(T, "return 1")]),
        (r#"let b = id("a{ "b{return 1}" }c")"#, &[(T, "return 1")]),
        (
            r#"let b = id({ "p{return 1}q" })"#,
            &[(T, r#"{ "p{return 1}q" }"#)],
        ),
        (r#"let b = id(["a{return 1}b"])"#, &[(V, "return 1")]),
        (r#"pick(["a{return 1}b"], ["c"])"#, &[(V, "return 1")]),
        ("let b = id(print(1))", &[]),
        ("pick(print(1), 2)", &[(V, "print(1)")]),
        (r#"print("p{return 1}q")"#, &[(P, "return 1")]),
        (r#"eprint("p{return 1}q")"#, &[(P, "return 1")]),
        (r#"foo(["a{return 1}b"])"#, &[(V, "return 1")]),
        (r#"foo([1, "a{return 1}b"])"#, &[(V, "return 1")]),
        ("foo([print(1)])", &[]),
        (r#"dbg("p{return 1}q")"#, &[(P, "return 1")]),
        (r#"let x = Cell(v: "a{return 1}b")"#, &[(T, "return 1")]),
        (
            r#"let x = Bx().wrap(v: "p{return 1}q")"#,
            &[(L, "(«v»"), (T, "return 1")],
        ),
        (r#"let x = id(id("p{return 1}q"))"#, &[(T, "return 1")]),
        (r#"let x = "a{ id("b{return 1}c") }d""#, &[(T, "return 1")]),
        (r#"if let _l = Some("a{return 1}b") {}"#, &[(T, "return 1")]),
        // The default is a member of the join of `??`, so the interpolation keeps its fix as
        // under `id` alone (Task 5d-2).
        (
            r#"let x = Some(1) ?? id("a{return 1}b")"#,
            &[(T, "return 1")],
        ),
        (
            r#"let x = id("a{nope}b{return 1}c")"#,
            &[(N, "nope"), (T, "return 1")],
        ),
        (
            r#"let x = id(loop { break "a{return 1}b" })"#,
            &[(T, r#"loop { break "a{return 1}b" }"#)],
        ),
    ];
    for &(stmt, expected) in rows {
        codes_texts(&row_program(stmt), stmt, expected);
    }
}

/// The names that the help of a single index of a string writes, for each base: a name that the
/// base holds as a whole word gets the first number from 2 that the base does not hold.
#[test]
fn a_string_index_help_should_name_new_words_that_the_base_does_not_hold() {
    let rows: &[(&str, [&str; 3])] = &[
        ("cs", ["bs", "cs2", "i"]),
        ("bs", ["bs2", "cs", "i"]),
        ("ts[i]", ["bs", "cs", "i2"]),
        ("(cs + cs2)", ["bs", "cs3", "i"]),
        // No whole word: `ics` holds `cs` only inside a longer word.
        ("ics", ["bs", "cs", "i"]),
    ];
    for &(base, names) in rows {
        assert_eq!(string_index_names(base), names, "row `{base}`");
    }
}

/// The search for a fresh name takes steps in proportion to the words of the base, not to their
/// square. The base holds the words `bs`, `bs2` and on, so the search for `bs` tries each number.
/// With N = 100 words, a quadratic search takes 5350, 20700 and 46050 steps for N, 2N and 3N: the
/// second step adds 25350, and `assert_near_linear` allows 10% above the first, 15350. A linear
/// search takes about 2N + 3 steps: each step adds 200, and the limit is 220.
#[test]
fn the_search_for_a_fresh_name_should_read_each_word_once() {
    let steps = |n: usize| {
        let base = (1..=n)
            .map(|i| {
                if i == 1 {
                    "bs".to_owned()
                } else {
                    format!("bs{i}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        NAME_STEPS.set(0);
        let [bs, ..] = string_index_names(&base);
        assert_eq!(bs, format!("bs{}", n + 1));
        NAME_STEPS.get()
    };
    assert_near_linear(steps(100), steps(200), steps(300));
}
