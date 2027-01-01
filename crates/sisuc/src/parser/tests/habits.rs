//! Foreign-language habit diagnostics (`E0206` and `E0033` `null`/`nil`).

use super::*;
use crate::front_end::front_end;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of foreign-language syntax habits covering every E0206 form"
)]
fn foreign_syntax_habits_should_report_e0206_at_offending_token() {
    let cases = [
        ("func", "func main() { print(1) }\n", 1, 1),
        ("def", "def main() { print(1) }\n", 1, 1),
        (
            "impl",
            "struct P { x: i64 }\nimpl P {\n    fn get(self) -> i64 { self.x }\n}\nfn main() {}\n",
            2,
            1,
        ),
        (
            "trait",
            "trait Show {\n    fn show(self) -> string\n}\nfn main() {}\n",
            1,
            1,
        ),
        ("async", "async fn f() -> i64 { 1 }\nfn main() {}\n", 1, 1),
        ("colon_return", "fn f(): i64 { 1 }\nfn main() {}\n", 1, 7),
        ("ref_type", "fn f(p: &i64) {}\nfn main() {}\n", 1, 9),
        ("ref_mut_type", "fn f(p: &mut i64) {}\nfn main() {}\n", 1, 9),
        (
            "elif_inline",
            "fn main() {\n    if true { print(1) } elif false { print(2) }\n}\n",
            2,
            26,
        ),
        (
            "elif_next_line",
            "fn main() {\n    if true {\n        print(1)\n    }\n    elif false {\n        print(2)\n    }\n}\n",
            5,
            5,
        ),
        (
            "elif_let_next_line",
            "fn main() {\n    let o: i64? = None\n    if true {\n        print(1)\n    }\n    elif let Some(x) = o {\n        print(x)\n    }\n}\n",
            6,
            5,
        ),
        (
            "struct_brace",
            "struct P { x: i64 }\nfn main() {\n    let p = P { x: 1 }\n}\n",
            3,
            15,
        ),
        (
            "and_word",
            "fn main() {\n    if true and false { print(1) }\n}\n",
            2,
            13,
        ),
        (
            "or_word",
            "fn main() {\n    if true or false { print(1) }\n}\n",
            2,
            13,
        ),
        (
            "not_word",
            "fn main() {\n    if not false { print(1) }\n}\n",
            2,
            8,
        ),
        (
            "postfix_inc",
            "fn main() {\n    let mut x = 0\n    x++\n}\n",
            3,
            6,
        ),
        (
            "prefix_inc",
            "fn main() {\n    let mut x = 0\n    ++x\n}\n",
            3,
            5,
        ),
        (
            "postfix_dec",
            "fn main() {\n    let mut x = 1\n    x--\n}\n",
            3,
            6,
        ),
        (
            "ternary",
            "fn main() {\n    let x = true ? 1 : 2\n}\n",
            2,
            18,
        ),
        ("try_block", "fn main() {\n    try { print(1) }\n}\n", 2, 5),
        ("try_expr", "fn main() {\n    let x = try f()\n}\n", 2, 13),
        (
            "macro_println",
            "fn main() {\n    println!(\"hi\")\n}\n",
            2,
            5,
        ),
        (
            "macro_vec",
            "fn main() {\n    let xs = vec![1, 2]\n}\n",
            2,
            14,
        ),
        (
            "macro_brace",
            "fn main() {\n    let x = foo!{ 1 }\n}\n",
            2,
            13,
        ),
        (
            "pipe_closure_ident",
            "fn main() {\n    let f = |x| x + 1\n}\n",
            2,
            13,
        ),
        (
            "pipe_closure_typed",
            "fn main() {\n    let f = |x: i64| x + 1\n}\n",
            2,
            13,
        ),
        (
            "pipe_closure_nested_type",
            "fn main() {\n    let f = |xs: [i64], _: bool| -> i64 { 1 }\n}\n",
            2,
            13,
        ),
        (
            "and_block_expr",
            "fn main() {\n    let _ = true and { false }\n}\n",
            2,
            18,
        ),
        (
            "ternary_block_expr",
            "fn main() {\n    let _ = true ? { 1 } : 2\n}\n",
            2,
            18,
        ),
        (
            "pipe_closure_empty",
            "fn main() {\n    let f = || 1\n}\n",
            2,
            13,
        ),
        (
            "if_let_and",
            "fn f(n: i64) -> i64? { Some(n) }\nfn main() {\n    if let x = f(1) and x > 0 { print(x) }\n}\n",
            3,
            21,
        ),
        (
            "while_let_and",
            "fn f(n: i64) -> i64? { Some(n) }\nfn main() {\n    while let x = f(1) and x > 0 { break }\n}\n",
            3,
            24,
        ),
        (
            "if_let_or",
            "fn f(n: i64) -> i64? { Some(n) }\nfn main() {\n    if let x = f(1) or x > 0 { print(x) }\n}\n",
            3,
            21,
        ),
        (
            "if_let_chain_cond_and",
            "fn f(n: i64) -> i64? { Some(n) }\nfn main() {\n    let c = true\n    if let x = f(1) && c and x > 0 { print(x) }\n}\n",
            4,
            26,
        ),
        (
            "if_let_ternary",
            "fn f(n: i64) -> i64? { Some(n) }\nfn main() {\n    if let x = f(1) ? 2 : 3 { print(x) }\n}\n",
            3,
            21,
        ),
    ];

    for (name, src, want_line, want_col) in cases {
        let got = parse_err(src);
        assert_eq!(
            got,
            (Code::ForeignSyntax, want_line, want_col),
            "row `{name}` failed for:\n{src}"
        );
    }
}

#[test]
fn foreign_syntax_valid_controls_should_keep_valid_sisu() {
    // Valid Sisu programs that reuse habit words as ordinary identifiers or valid syntax.
    let valid = [
        (
            "var_named_null",
            "fn main() { let null = 1; print(null) }\n",
        ),
        ("var_named_nil", "fn main() { let nil = 0; print(nil) }\n"),
        ("var_named_and", "fn main() { let and = 1; print(and) }\n"),
        ("var_named_or", "fn main() { let or = 1; print(or) }\n"),
        (
            "var_named_not",
            "fn main() { let not = true; if not { print(1) } }\n",
        ),
        (
            "not_indexed",
            "fn main() { let mut not = [1, 2]; not[0] = 3; print(not[0]) }\n",
        ),
        (
            "not_subtracted",
            "fn main() { let not = 5; print(not - 1) }\n",
        ),
        (
            "not_called",
            "fn not(x: i64) -> i64 { x }\nfn main() { print(not(1)) }\n",
        ),
        (
            "var_named_try",
            "fn main() { let try = true; if try { print(1) } }\n",
        ),
        (
            "try_indexed",
            "fn main() { let mut try = [1, 2]; try[0] = 3; print(try[0]) }\n",
        ),
        (
            "try_subtracted",
            "fn main() { let try = 5; print(try - 1) }\n",
        ),
        (
            "try_called",
            "fn try(x: i64) -> i64 { x }\nfn main() { print(try(1)) }\n",
        ),
        (
            "var_named_elif",
            "fn main() {\n    let mut elif = 1\n    if true { print(1) }\n    elif = 2\n    print(elif)\n}\n",
        ),
        (
            "elif_called_after_open_if",
            "fn elif(x: i64) { print(x) }\nfn main() {\n    if true { print(1) }\n    elif(2)\n}\n",
        ),
        (
            "elif_indexed_after_open_if",
            "fn main() {\n    let mut elif = [1, 2]\n    if true { print(1) }\n    elif[0] = 7\n    print(elif[0])\n}\n",
        ),
        (
            "elif_subtracted_after_open_if",
            "fn f(elif: i64) -> i64 {\n    if elif > 3 { print(1) }\n    elif - 1\n}\nfn main() { print(f(2)) }\n",
        ),
        (
            "elif_called_after_open_else_if",
            "fn elif(x: i64) { print(x) }\nfn main() {\n    if false { print(0) } else if true { print(1) }\n    elif(2)\n}\n",
        ),
        (
            "upper_const_in_if",
            "const OK = true\nfn main() { if OK { print(1) } }\n",
        ),
        ("sub_negative", "fn main() { let x = 1 - -2; print(x) }\n"),
        (
            "sub_negative_tight",
            "fn main() { let x = 1--2; print(x) }\n",
        ),
        ("add_plain", "fn main() { let x = 1 + 2; print(x) }\n"),
        (
            "field_named_def",
            "struct S { def: i64 }\nfn main() { let s = S(def: 1); print(s.def) }\n",
        ),
    ];
    for (name, src) in valid {
        let (_, diags) = front_end(src);
        assert!(diags.is_empty(), "valid row `{name}` failed: {diags:?}");
    }
}

#[test]
fn foreign_syntax_plain_controls_should_stay_e0011() {
    // Broken inputs that are NOT foreign habits stay E0011.
    let plain_e0011 = [
        ("prefix_pipe_true", "fn main() { let _ = |true }\n"),
        ("bare_oror", "fn main() { let _ = || }\n"),
        ("unclosed_pipe", "fn main() { let _ = |x }\n"),
        ("pipe_bad_after", "fn main() { let _ = (|x|) }\n"),
        ("pipe_unmatched_close", "fn main() { let _ = |x>| 1 }\n"),
        (
            "pipe_deep_brackets",
            "fn main() { let _ = |x: (((((((((i64)))))))))| 1 }\n",
        ),
        ("pipe_bad_inner_token", "fn main() { let _ = |x + y| 1 }\n"),
        ("dangling_and", "fn main() { let _ = true and }\n"),
        ("dangling_question", "fn main() { let _ = true ? }\n"),
        ("spaced_plus_plus", "fn main() { let _ = 1 + + 2 }\n"),
        ("unary_spaced_plus_plus", "fn main() { let _ = + + 1 }\n"),
        ("spaced_macro_bang", "fn main() { println !(\"hi\") }\n"),
        (
            "ident_after_if_block",
            "fn main() { if true { print(1) } foo }\n",
        ),
        (
            "and_before_header_brace",
            "fn main() { if true and { print(1) } }\n",
        ),
        (
            "question_before_header_brace",
            "fn main() { if true ? { print(1) } }\n",
        ),
        (
            "elif_after_non_if",
            "fn main() {\n    let x = 1\n    elif true { print(1) }\n}\n",
        ),
        (
            "elif_after_closed_if",
            "fn main() {\n    if true { print(1) } else { print(2) }\n    elif false { print(3) }\n}\n",
        ),
        ("unknown_item_ident", "something main() {}\n"),
    ];
    for (name, src) in plain_e0011 {
        let (code, _, _) = parse_err(src);
        assert_eq!(code, Code::Expected, "plain row `{name}` got {code:?}");
    }
    // Over 64 tokens after `|` hits the bounded lookahead cap and stays E0011.
    let many_params = format!(
        "fn main() {{ let _ = |{}| 1 }}\n",
        (0..40)
            .map(|i| format!("p{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(parse_err(&many_params).0, Code::Expected);
}
