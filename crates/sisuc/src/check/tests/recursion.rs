//! W0010: a function or a method that calls itself on every path.

use super::*;

/// `fn f(n: i64) -> i64` with `lines` as its body, one to a line, then an empty `main`.
fn f(lines: &[&str]) -> String {
    let body: Vec<_> = lines.iter().map(|line| format!("    {line}")).collect();
    format!(
        "fn f(n: i64) -> i64 {{\n{}\n}}\nfn main() {{}}",
        body.join("\n")
    )
}

/// `program`, then an empty `main`.
fn with_main(program: &str) -> String {
    format!("{program}\nfn main() {{}}")
}

fn warns(src: &str, name: (usize, usize, &str), calls: &[(usize, usize)]) {
    diagnostic(src, Code::UnconditionalRecursion, name, calls);
}

#[test]
fn function_should_warn_when_every_path_calls_itself() {
    warns(&f(&["f(n)"]), (1, 4, "f"), &[(2, 5)]);
}

#[test]
fn function_should_warn_when_a_generic_function_calls_itself() {
    warns(
        &with_main("fn first<T>(xs: [T]) -> T {\n    first(xs)\n}"),
        (1, 4, "first"),
        &[(2, 5)],
    );
}

#[test]
fn if_should_warn_when_both_branches_call_itself() {
    warns(
        &f(&["if n > 0 { f(n - 1) } else { f(n + 1) }"]),
        (1, 4, "f"),
        &[(2, 16), (2, 34)],
    );
}

/// A path that ends, or skips the self-call, before the call stops the warning: a value, a
/// `return`, a `panic`, a short-circuit, a pattern that may not match, a default, a safe call.
#[test]
fn function_should_not_warn_when_a_path_avoids_the_self_call() {
    for (row, src) in [
        (
            "one branch returns a value",
            f(&["if n == 0 { 0 } else { f(n - 1) }"]),
        ),
        (
            "return before the call",
            f(&["if n == 0 { return 0 }", "f(n - 1)"]),
        ),
        (
            "panic before the call",
            f(&["if n < 0 { panic(\"x\") }", "f(n - 1)"]),
        ),
        (
            "call on the right of and",
            with_main("fn f(c: bool) -> bool {\n    c && f(c)\n}"),
        ),
        (
            "call on the right of or",
            with_main("fn f(c: bool) -> bool {\n    c || f(c)\n}"),
        ),
        (
            "one match arm returns a value",
            with_main(
                "enum T {\n    Leaf\n    Node(i64)\n}\nfn f(t: T) -> i64 {\n    match t {\n        Leaf => 0\n        Node(n) => f(t)\n    }\n}",
            ),
        ),
        (
            "call only in the body of if let",
            with_main("fn f(o: i64?) -> i64 {\n    if let x = o { f(o) } else { 0 }\n}"),
        ),
        (
            "call only in the default of a coalesce",
            with_main("fn f(o: i64?) -> i64 {\n    o ?? f(o)\n}"),
        ),
        (
            "call only in a safe call",
            with_main(
                "struct Node {\n    n: i64\n    fn size(self, o: Node?) -> i64 {\n        o?.size(None) ?? 0\n    }\n}",
            ),
        ),
    ] {
        clean_row(row, &src);
    }
}

#[test]
fn todo_should_end_a_path_before_the_self_call() {
    codes(
        &f(&["if n < 0 { todo }", "f(n - 1)"]),
        &[(Code::TodoLeft, (2, 16))],
    );
}

#[test]
fn return_should_warn_when_its_operand_calls_itself() {
    warns(&f(&["return f(n - 1)"]), (1, 4, "f"), &[(2, 12)]);
}

#[test]
fn self_call_should_warn_after_a_plain_statement() {
    warns(&f(&["print(n)", "f(n - 1)"]), (1, 4, "f"), &[(3, 5)]);
}

#[test]
fn self_call_should_warn_inside_an_operand() {
    warns(&f(&["1 + f(n - 1)"]), (1, 4, "f"), &[(2, 9)]);
}

#[test]
fn match_should_warn_when_every_arm_calls_itself() {
    warns(
        &with_main(
            "enum T {\n    Leaf\n    Node(i64)\n}\nfn f(t: T) -> i64 {\n    match t {\n        Leaf => f(t)\n        Node(n) => f(t)\n    }\n}",
        ),
        (5, 4, "f"),
        &[(7, 17), (8, 20)],
    );
}

#[test]
fn loop_should_warn_when_its_body_calls_itself() {
    warns(
        &with_main("fn f() {\n    loop { f() }\n}"),
        (1, 4, "f"),
        &[(2, 12)],
    );
}

#[test]
fn while_should_not_warn_when_its_body_may_not_run() {
    clean(&with_main(
        "fn f(n: i64) {\n    let mut i = n\n    while i > 0 {\n        i -= 1\n        f(i)\n    }\n}",
    ));
}

#[test]
fn while_true_should_warn_when_its_body_calls_itself() {
    codes(
        &with_main("fn f() {\n    while true { f() }\n}"),
        &[
            (Code::UnconditionalRecursion, (1, 4)),
            (Code::WhileTrue, (2, 5)),
        ],
    );
}

#[test]
fn while_should_warn_when_its_condition_calls_itself() {
    warns(
        &with_main("fn f() -> i64 {\n    while f() > 0 { }\n    0\n}"),
        (1, 4, "f"),
        &[(2, 11)],
    );
}

#[test]
fn finishing_loop_should_end_a_path_before_the_self_call() {
    clean(&f(&["let mut i = n", "while i > 0 { i -= 1 }", "f(n)"]));
}

#[test]
fn chain_should_not_warn_when_only_a_later_operand_calls_itself() {
    clean(&f(&["if 0 < n < f(n - 1) { 1 } else { 0 }"]));
}

#[test]
fn function_should_not_warn_when_its_signature_has_an_error() {
    codes(
        &with_main("fn f(a: Fooo) -> i64 {\n    f(1)\n}"),
        &[(Code::UnknownType, (1, 9))],
    );
}

/// `NoMain` is reported at the empty span at offset 0, inside `f`'s declaration.
#[test]
fn function_should_warn_when_it_starts_a_file_without_main() {
    codes(
        "fn f(n: i64) -> i64 { f(n) }",
        &[
            (Code::NoMain, (1, 1)),
            (Code::UnconditionalRecursion, (1, 4)),
        ],
    );
}

#[test]
fn main_should_not_warn_when_its_signature_has_an_error() {
    codes(
        "fn main() -> i64 { main() }",
        &[(Code::MainSignature, (1, 4))],
    );
}

#[test]
fn method_should_warn_when_it_calls_itself_on_a_field() {
    warns(
        &with_main(
            "struct Node {\n    kids: [Node]\n    fn size(self) -> i64 { self.kids[0].size() }\n}",
        ),
        (3, 8, "size"),
        &[(3, 28)],
    );
}

#[test]
fn mutual_recursion_should_not_warn() {
    clean(&with_main(
        "fn f(n: i64) -> i64 {\n    g(n)\n}\nfn g(n: i64) -> i64 {\n    f(n)\n}",
    ));
}

/// E0116 leaves a typed tree, so only the error search skips `f`.
#[test]
fn function_should_not_warn_when_its_body_has_an_error() {
    codes(
        &with_main("enum Color { Red }\nfn f(n: i64) -> i64 {\n    let Color = 1\n    f(n)\n}"),
        &[(Code::EnumNamedLocal, (3, 9))],
    );
}

#[test]
fn function_should_not_warn_when_its_body_has_no_typed_tree() {
    codes(&f(&["j += 1", "f(n)"]), &[(Code::BindingNotFound, (2, 5))]);
}

#[test]
fn function_should_warn_when_another_function_has_an_error() {
    codes(
        &with_main("fn f(n: i64) -> i64 {\n    f(n)\n}\nfn g() {\n    let i = 0\n    i = 1\n}"),
        &[
            (Code::UnconditionalRecursion, (1, 4)),
            (Code::AssignToImmutable, (6, 5)),
        ],
    );
}

#[test]
fn fib_bench_should_not_warn() {
    clean(include_str!("../../../../../bench/fib/main.sisu"));
}

/// The warning on `f` sorts before `g`'s error, so the search for `g`'s errors must not see it.
#[test]
fn function_should_not_warn_when_its_error_follows_a_warning() {
    codes(
        &with_main(
            "fn f(n: i64) -> i64 { f(n) }\nenum Color { Red }\nfn g(n: i64) -> i64 {\n    let Color = 1\n    g(n)\n}",
        ),
        &[
            (Code::UnconditionalRecursion, (1, 4)),
            (Code::EnumNamedLocal, (4, 9)),
        ],
    );
}

/// `Leaf.size` and `Node.size` share a name but not a `FuncId`.
#[test]
fn method_should_not_warn_when_it_calls_the_same_name_on_another_class() {
    clean(&with_main(
        "struct Leaf {\n    n: i64\n    fn size(self) -> i64 { self.n }\n}\nstruct Node {\n    child: Leaf\n    fn size(self) -> i64 { self.child.size() }\n}",
    ));
}

#[test]
fn nested_self_call_should_mark_only_the_inner_call() {
    warns(&f(&["f(f(n))"]), (1, 4, "f"), &[(2, 7)]);
}

#[test]
fn and_should_warn_when_its_left_side_calls_itself() {
    warns(
        &with_main("fn f(c: bool) -> bool {\n    f(c) && c\n}"),
        (1, 4, "f"),
        &[(2, 5)],
    );
}

/// The inner call is found first, but it starts after the outer one.
#[test]
fn secondaries_should_be_in_source_order_when_an_argument_calls_itself() {
    warns(
        &f(&["f(if n > 0 { f(0) } else { 0 })"]),
        (1, 4, "f"),
        &[(2, 5), (2, 18)],
    );
}

/// The index runs before the value, so `f(2)` never runs.
#[test]
fn element_write_should_mark_the_call_that_runs_first() {
    warns(
        &f(&["let mut xs = [0]", "xs[f(1)] = f(2)", "0"]),
        (1, 4, "f"),
        &[(3, 8)],
    );
}

/// `g` comes first, so the search for `f`'s errors starts after `g`'s error.
#[test]
fn function_should_warn_when_an_earlier_function_has_an_error() {
    codes(
        &with_main("fn g() {\n    let i = 0\n    i = 1\n}\nfn f(n: i64) -> i64 {\n    f(n)\n}"),
        &[
            (Code::AssignToImmutable, (3, 5)),
            (Code::UnconditionalRecursion, (5, 4)),
        ],
    );
}

/// The right side of the first `&&` runs before any self-call, and the last one only after one.
#[test]
fn and_should_mark_its_right_side_only_when_no_self_call_ran_before() {
    warns(
        &with_main(
            "fn f(c: bool) -> bool {\n    let a = c && f(c)\n    let b = f(c)\n    c && f(c)\n}",
        ),
        (1, 4, "f"),
        &[(2, 18), (3, 13)],
    );
}

/// The third operand of the first chain runs before any self-call, and of the last one only
/// after one.
#[test]
fn chain_should_mark_a_later_operand_only_when_no_self_call_ran_before() {
    warns(
        &f(&[
            "let a = 0 < n < f(n)",
            "let b = f(n)",
            "if 0 < n < f(n) { 1 } else { 0 }",
        ]),
        (1, 4, "f"),
        &[(2, 21), (3, 13)],
    );
}

/// Every self-call after the first statement runs only after one, inside each kind of node
/// that passes `open` on: a place, an array, `if`, a loop body, `match` and its guard.
#[test]
fn self_call_should_not_be_marked_after_a_self_call_on_every_path() {
    warns(
        &f(&[
            "let mut xs = [0]",
            "xs[0] = f(n)",
            "xs[f(n)] = 1",
            "let ys = [f(n)]",
            "let a = if n > 0 { f(n) } else { f(n) }",
            "for i in 0..n { let d = f(i) }",
            "match n {",
            "    0 if n > 1 => f(n)",
            "    _ => 0",
            "}",
        ]),
        (1, 4, "f"),
        &[(3, 13)],
    );
}

/// `fn f(n: i64) -> bool` whose body is a `match` on `n` with `arms`, one to a line.
fn guarded(arms: &[&str]) -> String {
    let arms: Vec<_> = arms.iter().map(|arm| format!("        {arm}")).collect();
    with_main(&format!(
        "fn f(n: i64) -> bool {{\n    match n {{\n{}\n    }}\n}}",
        arms.join("\n")
    ))
}

/// A pattern that always matches runs its guard before every later arm.
#[test]
fn guard_should_end_every_later_path_after_a_pattern_that_always_matches() {
    for pattern in ["_", "m", "0 | _"] {
        let src = guarded(&[&format!("{pattern} if f(n) => f(1)"), "_ => f(2)"]);
        let at = 9 + pattern.len() + 4;
        warns(&src, (1, 4, "f"), &[(3, at)]);
    }
}

#[test]
fn guard_should_warn_when_it_calls_itself_before_every_arm() {
    warns(
        &guarded(&["_ if f(n) => true", "_ => false"]),
        (1, 4, "f"),
        &[(3, 14)],
    );
}

/// An arm with no guard and a pattern that always matches ends every path: no later arm runs.
#[test]
fn unreachable_arm_should_not_be_marked() {
    assert_eq!(
        found(&guarded(&["_ => f(0)", "_ => f(1)"])),
        [
            (Code::UnconditionalRecursion, (1, 4), vec![(3, 14)]),
            (Code::UnreachableArm, (4, 9), vec![(3, 9)]),
        ]
    );
}

/// W0006 proves the second `0` arm unreachable, so its body is no path: a self-call there is not
/// marked, and a base case there does not hide the warning.
#[test]
fn arm_should_not_count_when_an_earlier_arm_covers_its_pattern() {
    for body in ["f(1)", "0"] {
        let src = with_main(&format!(
            "fn f(n: i64) -> i64 {{\n    match n {{\n        0 => f(0)\n        0 => {body}\n        _ => f(2)\n    }}\n}}"
        ));
        assert_eq!(
            found(&src),
            [
                (Code::UnconditionalRecursion, (1, 4), vec![(3, 14), (5, 14)]),
                (Code::UnreachableArm, (4, 9), vec![(3, 9)]),
            ],
            "{body}"
        );
    }
}

/// The guard may be false, so a path goes on to the base case after it.
#[test]
fn guard_should_not_end_later_paths_when_it_does_not_call_itself() {
    clean(&guarded(&["_ if n > 0 => f(n)", "_ => false"]));
}

/// A pattern that may not match lets a path skip its guard.
#[test]
fn guard_should_not_end_later_paths_after_a_pattern_that_may_not_match() {
    for pattern in ["0", "0 | 1"] {
        clean(&guarded(&[
            &format!("{pattern} if f(n) => true"),
            "_ => false",
        ]));
    }
}

/// The parser keeps a function with a format-spec error, but the error still counts against it.
#[test]
fn function_should_not_warn_when_its_body_has_a_format_spec_error() {
    let src = f(&["print(\"{n:zz}\")", "f(n)"]);
    assert_eq!(front_end_codes(&src), [Code::UnsupportedFormatSpec]);
}

/// A lexer error that starts at the byte after the function's `}` is not inside it.
#[test]
fn function_should_warn_when_an_error_starts_right_after_it() {
    let src = f(&["f(n)"]).replacen("}\n", "}$\n", 1);
    assert_eq!(
        front_end_codes(&src),
        [Code::UnconditionalRecursion, Code::UnexpectedCharacter]
    );
}

/// The `else` block of a `let ... else` runs on a failed test only, so a call there is no
/// unconditional call; a call in the value runs on every path.
#[test]
fn let_else_should_warn_only_for_a_call_in_its_value() {
    let src = |line: &str| {
        format!("fn f(o: i64?) -> i64? {{\n    {line}\n    Some(v)\n}}\nfn main() {{}}")
    };
    assert_eq!(diags(&src("let v = o else { return f(o) }")), Vec::new());
    warns(
        &src("let v = f(o) else { return None }"),
        (1, 4, "f"),
        &[(2, 13)],
    );
}

/// `fn f(n: i64, mut xs: [i64]) -> i64` with `lines` as its body, then an empty `main`.
fn with_mut_param(lines: &[&str]) -> String {
    let body: Vec<_> = lines.iter().map(|line| format!("    {line}")).collect();
    format!(
        "fn f(n: i64, mut xs: [i64]) -> i64 {{\n    xs[0] = n\n{}\n}}\nfn main() {{}}",
        body.join("\n")
    )
}

/// GIVEN a function with a `mut` parameter whose body is a call of itself with a `mut` argument
/// WHEN it is checked
/// THEN the function warns, and the call is the call it names
#[test]
fn function_should_warn_when_it_calls_itself_with_a_mut_argument() {
    warns(
        &with_mut_param(&["f(n - 1, mut xs)"]),
        (1, 4, "f"),
        &[(3, 5)],
    );
}

/// GIVEN a call of the function itself with a `mut` argument as a statement, then a second one
/// WHEN the function is checked
/// THEN the warning names the first call only: the path already recurses before the second
#[test]
fn function_should_name_the_first_self_call_before_a_mut_call() {
    warns(
        &with_mut_param(&["let _ = f(n - 1, mut xs)", "f(n - 2, mut xs)"]),
        (1, 4, "f"),
        &[(3, 13)],
    );
}

/// GIVEN a recursive call inside a post-move-only `mut` argument index expression
/// WHEN the function is checked
/// THEN the warning names the recursive call inside `MutArg.setup`
#[test]
fn mut_arg_setup_should_report_unconditional_recursion() {
    let src = "struct File: NoCopy { name: string }\n\
               fn two(f: File, mut x: i64) -> i64 { x += f.name.len(); x }\n\
               fn boom(f: File, mut xs: [i64]) -> i64 {\n    two(f, mut xs[boom(f, mut xs)])\n}\n\
               fn main() {}";
    warns(src, (3, 4, "boom"), &[(4, 19)]);
}
