//! A range where it is not allowed (E0023), and an assignment to a range index (E0021).

use super::*;

/// `fn main() { <body> }` with `body` from line 2, at column 5.
fn main_with(body: &str) -> String {
    format!("fn main() {{\n    {body}\n}}")
}

/// GIVEN an assignment to an element of a range index of a string
/// WHEN the program is checked
/// THEN it reports E0068 at the substring, once, and the span is the whole substring `s[0..2]`,
/// not the string `s` alone
#[test]
fn assignment_to_an_element_of_a_string_range_should_be_e0068() {
    let src = main_with("let mut s = \"abc\"\n    s[0..2][0] = 'x'\n    print(s)");
    codes(&src, &[(Code::CannotIndex, (3, 5))]);
    let (_, ds) = checked(&src);
    let span = ds[0].span();
    assert_eq!(&src[span.start()..span.end()], "s[0..2]");
}

/// GIVEN a range given to an array's `get`, whichever bound is missing
/// WHEN the program is checked
/// THEN it reports E0032 at the range, once, and not E0023
#[test]
fn array_get_with_a_range_should_be_e0032_at_the_range() {
    // The prelude's `get` must not answer first.
    with_prelude();
    let rows = [
        ("both bounds", "xs.get(0..1)", "0..1"),
        ("no end", "xs.get(1..)", "1.."),
        ("no start", "xs.get(..2)", "..2"),
        ("no bounds", "xs.get(..)", ".."),
        ("inclusive no end", "xs.get(1..=)", "1..="),
        ("through safe access", "o?.get(0..1)", "0..1"),
    ];
    for (row, call, range) in rows {
        let src = format!(
            "fn main() {{\n    let xs = [1, 2]\n    let o: [i64]? = xs\n    print({call})\n}}"
        );
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("row `{row}`: {ds:?}");
        };
        assert_eq!(d.code(), Code::Mismatch, "row `{row}`");
        assert_eq!(&src[d.span().range()], range, "row `{row}`");
    }
}

/// GIVEN a range given to a method that is not an array's `get`
/// WHEN the program is checked
/// THEN it reports E0023 at the range, once
#[test]
fn method_range_argument_should_be_e0023() {
    with_prelude();
    let rows = [
        ("contains", "xs.contains(..)", ".."),
        ("no end", "xs.contains(1..)", "1.."),
    ];
    for (row, call, range) in rows {
        let src = format!(
            "fn main() {{\n    let xs = [1, 2]\n    let s = \"abc\"\n    print({call})\n}}"
        );
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("row `{row}`: {ds:?}");
        };
        assert_eq!(d.code(), Code::RangeOutsideFor, "row `{row}`");
        assert_eq!(&src[d.span().range()], range, "row `{row}`");
    }
}

/// GIVEN `xs[..][i] op v`
/// WHEN the program is checked
/// THEN it reports E0021, and `xs[..] = ys` keeps E0023
#[test]
fn element_of_a_whole_range_should_be_e0021_and_a_whole_range_target_e0023() {
    let rows = [
        ("assignment", "xs[..][0] = 9", Code::AssignToExpression),
        ("compound", "xs[..][0] += 9", Code::AssignToExpression),
        ("deep", "xs[..][0][1] = 9", Code::AssignToExpression),
        ("whole assignment", "xs[..] = [3]", Code::RangeOutsideFor),
        ("whole compound", "xs[..] += [3]", Code::RangeOutsideFor),
        ("inclusive element", "xs[..=][0] = 9", Code::RangeOutsideFor),
    ];
    for (row, statement, code) in rows {
        let src =
            format!("fn main() {{\n    let mut xs = [[1, 2]]\n    {statement}\n    print(xs)\n}}");
        let found: Vec<_> = diags(&src).iter().map(Diagnostic::code).collect();
        assert_eq!(found, [code], "row `{row}`");
    }
}

/// GIVEN a range that is an error for good, on a base that is wrong
/// WHEN the program is checked
/// THEN the base reports its own mistake, and the range its own
#[test]
fn range_error_for_good_should_check_its_base() {
    for (row, body) in [
        ("whole target", "ys[..] = [1]"),
        ("whole read", "print(ys[..])"),
        ("inclusive whole", "print(ys[..=])"),
        ("no end", "print(ys[1..=])"),
    ] {
        let found = codes_of(&main_with(body));
        let codes: Vec<_> = found.iter().map(|f| f.0).collect();
        assert_eq!(
            codes,
            [Code::BindingNotFound, Code::RangeOutsideFor],
            "row `{row}`"
        );
    }
}

fn codes_of(src: &str) -> Vec<(Code, (usize, usize))> {
    diags(src)
        .iter()
        .map(|d| (d.code(), at(src, d.span())))
        .collect()
}

/// GIVEN a range index of an array
/// WHEN the program is checked
/// THEN it has the type of the array, with every bound an `i64`
#[test]
fn range_index_of_an_array_should_have_the_array_type() {
    let (program, ds) = checked(&main_with(
        "let xs = [1, 2, 3]\n    let a = xs[1..]\n    let b = xs[..=1]\n    print(a)\n    print(b)",
    ));
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("the program should check");
    let printed = program.to_string();
    assert!(printed.contains("(slice "), "{printed}");
    assert!(printed.contains("(slice..= "), "{printed}");
}

/// GIVEN an item that does not parse (E0011), and a string `get` whose argument is a use of that
///   item
/// WHEN the program is checked
/// THEN only the parse error reports
///   (the use is untyped because of it, so "a string's `get` takes a range" is no true error)
/// AND this holds for a call, a literal string, an optional chain, a local bound to a call
/// AND this holds for a `const`, a type, a class and a `mut` argument
#[test]
fn a_use_of_a_broken_item_should_add_no_string_get_error() {
    let parse = |at: (usize, usize)| vec![(Code::Expected, at)];
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "a function",
            "fn f(x i64) -> i64 { 1 }\nfn main() {\n  let s = \"abc\"\n  print(s.get(f))\n}\n".into(),
            parse((1, 8)),
        ),
        (
            "a call of it",
            "fn f(x i64) -> i64 { 1 }\nfn main() {\n  let s = \"abc\"\n  print(s.get(f(1)))\n}\n".into(),
            parse((1, 8)),
        ),
        (
            "a literal string",
            "fn f(x i64) -> i64 { 1 }\nfn main() {\n  print(\"abc\".get(f))\n}\n".into(),
            parse((1, 8)),
        ),
        (
            "an optional chain",
            "struct N {\n    name: string\n}\nfn f(x i64) -> i64 { 1 }\nfn sn() -> N? { N(name: \"a\") }\nfn g() -> string? {\n  sn()?.name?.get(f)\n}\nfn main() { print(g() ?? \"\") }\n".into(),
            parse((4, 8)),
        ),
        (
            "a struct",
            "struct C {\n    x i64\n}\nfn main() {\n  let s = \"abc\"\n  print(s.get(C))\n}\n".into(),
            parse((2, 7)),
        ),
        (
            "a type that is cut off",
            "fn h() {}\ntype T = \nfn main() {\n    let s = \"abc\"\n    print(s.get(T))\n}\n".into(),
            parse((3, 1)),
        ),
        (
            "a local bound to a broken call",
            "fn f(x i64) -> i64 { 1 }\nfn main() {\n    let s = \"abc\"\n    let r = f(1)\n    print(s.get(r))\n}\n".into(),
            parse((1, 8)),
        ),
        (
            "a const",
            "const K i64 = 1\nfn main() {\n  let s = \"abc\"\n  print(s.get(K))\n}\n".into(),
            parse((1, 9)),
        ),
        (
            "a mut argument",
            "fn f(x i64) -> i64 { 1 }\nfn take(mut s: string) {}\nfn main() {\n    let mut s = \"abc\"\n    take(mut s.get(f))\n}\n".into(),
            vec![(Code::Expected, (1, 8)), (Code::MutArgumentNotPlace, (5, 14))],
        ),
    ];
    error_rows(&rows);
}
