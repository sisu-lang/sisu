//! W0012: a function, method, class, enum or constant that no live code uses. W0013: a field
//! that no live code reads, or a variant that no live code builds. W0014: a local or a parameter
//! that nothing reads.

use std::fmt::Write as _;

use super::*;
use crate::check::unused_names;

const W0012: Code = Code::UnusedItem;
const W0013: Code = Code::UnusedMember;
const W0014: Code = Code::UnusedVariable;

/// `old_report` is the only caller of `format_row`, and nothing calls `old_report`.
const CHAIN: &str = "fn format_row() {\n    print(1)\n}\nfn old_report() {\n    format_row()\n}\n";

/// A class `P` with the fields `x` and `y`.
const P: &str = "struct P {\n    x: i64\n    y: i64\n}\n";

/// A class `P` with the field `x`.
const P_X: &str = "struct P {\n    x: i64\n}\n";

/// An enum `Light` with the variants `Red` and `Green`.
const LIGHT: &str = "enum Light {\n    Red\n    Green\n}\n";

/// A class `P` with a field `x` and a method `reset`.
const CLASS_P: &str = "struct P {\n    x: i64\n    fn reset(self) {\n        print(1)\n    }\n}\n";

#[test]
fn function_should_warn_when_nothing_calls_it() {
    judge_unused();
    diagnostic(
        "fn helper() {\n    print(1)\n}\nfn main() {}",
        W0012,
        (1, 4, "helper"),
        &[],
    );
}

#[test]
fn function_should_not_warn_when_a_live_function_also_calls_it() {
    judge_unused();
    assert_eq!(
        found(&format!("{CHAIN}fn main() {{\n    format_row()\n}}")),
        [(W0012, (4, 4), vec![])]
    );
}

#[test]
fn function_should_warn_when_only_it_calls_itself() {
    judge_unused();
    diagnostic(
        "fn f(n: i64) -> i64 {\n    if n == 0 { 0 } else { f(n - 1) }\n}\nfn main() {}",
        W0012,
        (1, 4, "f"),
        &[],
    );
}

#[test]
fn functions_should_warn_when_they_only_call_each_other() {
    judge_unused();
    assert_eq!(
        found("fn a() {\n    b()\n}\nfn b() {\n    a()\n}\nfn main() {}"),
        [(W0012, (1, 4), vec![(5, 5)]), (W0012, (4, 4), vec![(2, 5)])]
    );
}

#[test]
fn method_should_warn_when_nothing_calls_it() {
    judge_unused();
    diagnostic(
        &format!("{CLASS_P}fn main() {{\n    let p = P(x: 1)\n    print(p.x)\n}}"),
        W0012,
        (3, 8, "reset"),
        &[],
    );
}

#[test]
fn class_should_warn_when_only_a_type_names_it() {
    judge_unused();
    // One warning: the unbuilt class hides its dead method.
    diagnostic(
        &format!(
            "{CLASS_P}fn show(p: P?) {{\n    print(p == None)\n}}\nfn main() {{\n    show(None)\n}}"
        ),
        W0012,
        (1, 8, "P"),
        &[(7, 12)],
    );
}

#[test]
fn enum_should_cite_a_dead_build_of_its_variant() {
    judge_unused();
    let src = "enum Light {\n    Red\n    Green\n}\nfn old_report() {\n    let _ = Light.Red\n}\nfn main() {}";
    assert_eq!(
        found(src),
        [(W0012, (1, 6), vec![(6, 13)]), (W0012, (5, 4), vec![])]
    );
}

#[test]
fn enum_should_warn_when_nothing_builds_a_variant() {
    judge_unused();
    // `pick` calls `name`, so only the enum warns.
    diagnostic(
        "enum E {\n    A\n    B\n    fn name(self) -> i64 {\n        1\n    }\n}\nfn pick(e: E?) -> i64 {\n    e?.name() ?? 0\n}\nfn main() {\n    print(pick(None))\n}",
        W0012,
        (1, 6, "E"),
        &[(8, 12)],
    );
}

#[test]
fn enum_should_hide_its_dead_method_when_nothing_builds_a_variant() {
    judge_unused();
    diagnostic(
        "enum E {\n    A\n    B\n    fn name(self) -> i64 {\n        1\n    }\n}\nfn main() {}",
        W0012,
        (1, 6, "E"),
        &[],
    );
}

#[test]
fn items_should_cite_their_own_dead_uses_when_they_are_not_the_first_of_their_kind() {
    judge_unused();
    // `B` is the second class, `Light` comes after the classes and `LIMIT` is the second constant.
    let src = "struct A {\n    x: i64\n}\nstruct B {\n    y: i64\n}\nenum Light {\n    Red\n}\nconst ONE = 1\nconst LIMIT = 10\nfn old_report() {\n    print(B(y: LIMIT).y)\n    print(Light.Red == Light.Red)\n}\nfn main() {\n    print(ONE)\n}";
    assert_eq!(
        found(src),
        [
            (W0012, (1, 8), vec![]),
            (W0012, (4, 8), vec![(13, 11)]),
            (W0012, (7, 6), vec![(14, 11), (14, 24)]),
            (W0012, (11, 7), vec![(13, 16)]),
            (W0012, (12, 4), vec![]),
        ]
    );
}

#[test]
fn chained_calls_should_be_cited_in_check_order_when_they_start_at_one_place() {
    judge_unused();
    // Each call of the chain starts at `node`, and the innermost call is checked first.
    let src = "struct Node {\n    n: i64\n    fn next(self) -> Node {\n        self\n    }\n}\nfn old_report(node: Node) {\n    print(node.next().next().next().next().n)\n}\nfn main() {\n    print(Node(n: 1).n)\n}";
    let (_, ds) = checked(src);
    let cited: Vec<Vec<&str>> = (ds.iter())
        .map(|d| d.secondary().iter().map(|(s, _)| &src[s.range()]).collect())
        .collect();
    assert_eq!(
        cited,
        [
            vec![
                "node.next()",
                "node.next().next()",
                "node.next().next().next()"
            ],
            vec![],
        ]
    );
}

#[test]
fn constant_should_warn_when_nothing_names_it() {
    judge_unused();
    diagnostic(
        "const LIMIT = 10\nfn main() {}",
        W0012,
        (1, 7, "LIMIT"),
        &[],
    );
}

#[test]
fn constant_should_not_warn_when_a_live_constant_names_it() {
    judge_unused();
    clean("const A = 1\nconst B = A + 1\nfn main() {\n    print(B)\n}");
}

#[test]
fn constant_should_warn_when_only_a_dead_function_names_it() {
    judge_unused();
    assert_eq!(
        found("const LIMIT = 10\nfn old_report() {\n    print(LIMIT)\n}\nfn main() {}"),
        [(W0012, (1, 7), vec![(3, 11)]), (W0012, (2, 4), vec![])]
    );
}

/// The second constant is dead beside a live first one, with no `extend` block and with one: each
/// constant is judged at its own place among the owners of uses.
#[test]
fn constant_should_warn_when_a_later_constant_is_unused_beside_a_live_one() {
    judge_unused();
    diagnostic(
        "const A = 1\nconst B = 2\nfn main() {\n    print(A)\n}",
        W0012,
        (2, 7, "B"),
        &[],
    );
    diagnostic(
        &format!(
            "{SHAPE}{CIRCLE}const A = 1.0\nconst B = 2.0\nfn main() {{\n    print(Circle(r: A).area())\n}}"
        ),
        W0012,
        (11, 7, "B"),
        &[],
    );
}

#[test]
fn constant_should_cite_its_first_three_dead_uses_in_source_order() {
    judge_unused();
    // `OTHER` is checked before the functions, but its use comes last in the source.
    let src = "const LIMIT = 10\nfn a() {\n    print(LIMIT)\n}\nfn b() {\n    print(LIMIT)\n}\nfn c() {\n    print(LIMIT)\n}\nconst OTHER = LIMIT + 1\nfn main() {}";
    assert_eq!(
        found(src),
        [
            (W0012, (1, 7), vec![(3, 11), (6, 11), (9, 11)]),
            (W0012, (2, 4), vec![]),
            (W0012, (5, 4), vec![]),
            (W0012, (8, 4), vec![]),
            (W0012, (11, 7), vec![]),
        ]
    );
}

#[test]
fn underscore_function_should_not_warn() {
    judge_unused();
    clean("fn _helper() {\n    print(1)\n}\nfn main() {}");
}

#[test]
fn underscore_struct_should_not_warn_when_nothing_builds_it() {
    judge_unused();
    // A struct is never a root, so only the report skips its `_` name.
    clean("struct _Pad {\n    x: i64\n}\nfn main() {}");
}

#[test]
fn underscore_function_should_keep_what_it_calls_live() {
    judge_unused();
    clean(&format!(
        "{}fn main() {{}}",
        CHAIN.replace("old_report", "_old_report")
    ));
}

#[test]
fn dead_function_should_not_warn_when_the_program_has_an_error() {
    judge_unused();
    codes(
        "fn helper() {\n    print(1)\n}\nfn main() {\n    let t = 1\n    let u: i64 = \"a\"\n}",
        &[(Code::Mismatch, (6, 18))],
    );
}

/// `is_judged` names the warnings that the checker keeps back when a program has an error. The
/// program has a dead function, a field that nothing reads and an unused variable.
#[test]
fn is_judged_should_name_the_warnings_that_an_error_stops() {
    judge_unused();
    let src = "struct P {\n    x: i64\n}\nfn dead() {}\nfn main() {\n    let _p = P(x: 1)\n    let u = 1\n}";
    // In order of position: the field, the function, the variable.
    let found: Vec<Code> = diags(src).iter().map(Diagnostic::code).collect();
    assert_eq!(found, [W0013, W0012, W0014], "no error");
    let found = diags(&src.replace("let u = 1", "let u: i64 = \"a\""));
    assert!(
        !found.is_empty() && !found.iter().any(is_judged),
        "{found:?}"
    );
}

#[test]
fn dead_function_should_not_warn_when_its_call_fails() {
    judge_unused();
    // Without the gate, `other` warns: its own check does not fail.
    codes(
        "fn helper() {\n    print(1)\n}\nfn main() {\n    let t = 1\n    helper(1)\n}\nfn other() {\n    print(2)\n}",
        &[(Code::ArgumentCount, (6, 5))],
    );
}

#[test]
fn generic_function_should_not_warn_when_main_calls_it() {
    judge_unused();
    clean("fn first<T>(xs: [T]) -> T {\n    xs[0]\n}\nfn main() {\n    print(first([1, 2]))\n}");
}

#[test]
fn safe_call_should_keep_its_method_live() {
    judge_unused();
    clean(
        "struct Node {\n    n: i64\n    fn size(self) -> i64 {\n        self.n\n    }\n    fn total(self) -> i64 {\n        self.size()\n    }\n}\nfn count(o: Node?) -> i64 {\n    o?.total() ?? 0\n}\nfn main() {\n    print(count(Node(n: 1)))\n}",
    );
}

#[test]
fn field_should_warn_when_code_only_writes_it() {
    judge_unused();
    diagnostic(
        "struct P {\n    x: i64\n    y: i64\n}\nfn main() {\n    let mut p = P(x: 1, y: 2)\n    p.y = 3\n    print(p.x)\n}",
        W0013,
        (3, 5, "y"),
        &[],
    );
}

#[test]
fn field_should_warn_when_code_only_compound_assigns_it() {
    judge_unused();
    diagnostic(
        "struct P {\n    x: i64\n    n: i64\n}\nfn main() {\n    let mut p = P(x: 1, n: 0)\n    p.n += 1\n    print(p.x)\n}",
        W0013,
        (3, 5, "n"),
        &[],
    );
}

/// A comparison reads the fields that the written `eq` reads, and no others: `==` on a class does
/// not read every field, as it did while a class compared its fields.
#[test]
fn field_should_warn_when_the_written_eq_of_a_compared_class_does_not_read_it() {
    judge_unused();
    diagnostic(
        "struct P: Eq {\n    x: i64\n    y: i64\n    fn eq(self, other: Self) -> bool { self.x == other.x }\n}\nfn main() {\n    print(P(x: 1, y: 2) == P(x: 1, y: 3))\n}",
        W0013,
        (3, 5, "y"),
        &[],
    );
}

#[test]
fn safe_field_read_should_read_the_field() {
    judge_unused();
    clean(&format!(
        "{P_X}fn get(o: P?) -> i64 {{\n    o?.x ?? 0\n}}\nfn main() {{\n    print(get(P(x: 1)))\n}}"
    ));
}

#[test]
fn equal_should_read_no_field_when_it_compares_with_none() {
    judge_unused();
    diagnostic(
        &format!(
            "{P_X}fn show(p: P?) {{\n    print(p == None)\n}}\nfn main() {{\n    show(P(x: 1))\n}}"
        ),
        W0013,
        (2, 5, "x"),
        &[],
    );
}

#[test]
fn variant_should_warn_when_only_a_pattern_names_it() {
    judge_unused();
    diagnostic(
        &format!(
            "{LIGHT}fn main() {{\n    let l = Light.Green\n    match l {{\n        Red => print(1)\n        Green => print(2)\n    }}\n}}"
        ),
        W0013,
        (2, 5, "Red"),
        &[],
    );
}

#[test]
fn field_should_warn_when_only_a_dead_function_reads_it() {
    judge_unused();
    assert_eq!(
        found(&format!(
            "{P}fn old_report(p: P) {{\n    print(p.y)\n}}\nfn main() {{\n    let p = P(x: 1, y: 2)\n    print(p.x)\n}}"
        )),
        [(W0013, (3, 5), vec![(6, 11)]), (W0012, (5, 4), vec![])]
    );
}

#[test]
fn variant_should_warn_when_only_a_dead_function_builds_it() {
    judge_unused();
    assert_eq!(
        found(&format!(
            "{LIGHT}fn old_report() -> Light {{\n    Light.Red\n}}\nfn main() {{\n    let l = Light.Green\n    print(l == Light.Green)\n}}"
        )),
        [(W0013, (2, 5), vec![(6, 5)]), (W0012, (5, 4), vec![])]
    );
}

#[test]
fn underscore_field_should_not_warn() {
    judge_unused();
    clean(
        "struct P {\n    x: i64\n    _pad: i64\n}\nfn main() {\n    let p = P(x: 1, _pad: 0)\n    print(p.x)\n}",
    );
}

#[test]
fn variant_should_cite_a_dead_build_of_a_later_variant() {
    judge_unused();
    let src = format!(
        "{LIGHT}fn old_report() -> Light {{\n    Light.Green\n}}\nfn main() {{\n    let l = Light.Red\n    print(l == Light.Red)\n}}"
    );
    assert_eq!(
        found(&src),
        [(W0013, (3, 5), vec![(6, 5)]), (W0012, (5, 4), vec![])]
    );
}

/// `body`, its lines indented, as the body of `f`, which `main` calls.
fn in_f(body: &str) -> String {
    let body: String = body.lines().flat_map(|line| ["    ", line, "\n"]).collect();
    format!("fn f() {{\n{body}}}\nfn main() {{\n    f()\n}}")
}

/// `body`, its lines indented, as the body of `area`, which `main` calls.
fn in_area(body: &str) -> String {
    let body: String = body.lines().flat_map(|line| ["    ", line, "\n"]).collect();
    format!("fn area(w: i64, h: i64) -> i64 {{\n{body}}}\nfn main() {{\n    print(area(1, 2))\n}}")
}

/// Asserts that `src` gives one W0014, at `pos`, with no fix.
fn unread_without_fix(src: &str, pos: (usize, usize, &str)) {
    let d = diagnostic(src, W0014, pos, &[]);
    assert!(fixes(src, &d).is_empty(), "{d:?}");
}

/// Asserts that `src` gives one W0014, at `pos`, whose one safe fix replaces the name with `_`.
fn unread_with_fix(src: &str, pos: (usize, usize, &str)) -> Diagnostic {
    let d = diagnostic(src, W0014, pos, &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(pos.0, pos.1, pos.2, "_".to_string())])]
    );
    d
}

#[test]
fn let_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_f("let x = 1"), (2, 9, "x"));
}

#[test]
fn pattern_name_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_with_fix(
        "enum Expr {\n    Add(i64, i64)\n    Num(i64)\n}\nfn f(e: Expr) -> i64 {\n    match e {\n        Add(a, b) => a\n        Num(n) => n\n    }\n}\nfn main() {\n    print(f(Expr.Num(1)) + f(Expr.Add(1, 2)))\n}",
        (7, 16, "b"),
    );
}

#[test]
fn if_let_name_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_with_fix(
        "fn f(o: i64?) {\n    if let v = o { print(1) }\n}\nfn main() {\n    f(None)\n}",
        (2, 12, "v"),
    );
}

#[test]
fn compound_assign_should_not_read_its_target() {
    judge_unused();
    // `diagnostic` asserts the one diagnostic, so no W0002 either.
    unread_without_fix(&in_f("let mut n = 0\nn += 1"), (2, 13, "n"));
}

#[test]
fn assigned_value_should_read_its_target() {
    judge_unused();
    clean(&in_f("let mut n = 0\nn = n + 1"));
}

#[test]
fn element_write_should_not_read_its_array() {
    judge_unused();
    unread_without_fix(&in_f("let mut xs = [1]\nxs[0] = 2"), (2, 13, "xs"));
}

#[test]
fn interpolation_should_read_its_name() {
    judge_unused();
    clean(&in_f("let x = 1\nprint(\"{x}\")"));
}

#[test]
fn underscore_local_should_not_warn() {
    judge_unused();
    clean(&in_f("let _x = 1"));
}

#[test]
fn parameter_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_area("w * w"), (1, 17, "h"));
}

#[test]
fn parameter_should_not_warn_when_its_function_has_todo() {
    judge_unused();
    codes(&in_area("todo"), &[(Code::TodoLeft, (2, 5))]);
}

#[test]
fn local_should_warn_when_its_function_has_todo() {
    judge_unused();
    codes(
        &in_area("let t = 1\ntodo"),
        &[(W0014, (2, 9)), (Code::TodoLeft, (3, 5))],
    );
}

#[test]
fn parameters_should_not_warn_when_both_are_read() {
    judge_unused();
    clean(&in_area("w * h"));
}

#[test]
fn main_parameter_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix("fn main(args: [string]) {\n    print(1)\n}", (1, 9, "args"));
}

#[test]
fn underscore_function_should_judge_its_locals() {
    judge_unused();
    unread_without_fix(
        "fn _old_report() {\n    let t = 1\n}\nfn main() {}",
        (2, 9, "t"),
    );
}

#[test]
fn local_should_not_warn_when_its_function_is_dead() {
    judge_unused();
    codes(
        "fn old_report() {\n    let x = 1\n}\nfn main() {}",
        &[(W0012, (1, 4))],
    );
}

#[test]
fn never_reassigned_should_warn_when_its_function_is_dead() {
    judge_unused();
    codes(
        "fn old_report() {\n    let mut x = 1\n}\nfn main() {}",
        &[(W0012, (1, 4)), (Code::NeverReassigned, (2, 13))],
    );
}

#[test]
fn never_reassigned_should_warn_when_the_program_has_an_error() {
    judge_unused();
    codes(
        "fn helper() {\n    print(1)\n}\nfn main() {\n    let mut m = 1\n    let u: i64 = \"a\"\n}",
        &[(Code::NeverReassigned, (5, 13)), (Code::Mismatch, (6, 18))],
    );
}

#[test]
fn loop_condition_should_read_its_local() {
    judge_unused();
    codes(
        "fn main() {\n    let i = 0\n    while i < 3 { print(1) }\n}",
        &[(Code::UnchangedLoopCondition, (3, 11))],
    );
}

#[test]
fn for_fix_should_leave_a_clean_program() {
    judge_unused();
    let src = in_f("for i in 0..3 { print(1) }");
    let d = unread_with_fix(&src, (2, 9, "i"));
    clean(&applied(&src, &d));
}

#[test]
fn never_reassigned_should_warn_when_its_binding_is_read() {
    judge_unused();
    codes(
        &in_f("let mut k = 1\nprint(k)"),
        &[(Code::NeverReassigned, (2, 13))],
    );
}

#[test]
fn shadowed_local_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_f("let x = 1\nlet x = 2\nprint(x)"), (2, 9, "x"));
}

#[test]
fn or_pattern_fix_should_edit_every_alternative() {
    judge_unused();
    let src = "enum Op {\n    Add(i64, i64)\n    Sub(i64, i64)\n}\nfn f(o: Op) -> i64 {\n    match o {\n        Add(a, b) | Sub(a, b) => a\n    }\n}\nfn main() {\n    print(f(Op.Add(1, 2)) + f(Op.Sub(3, 4)))\n}";
    let d = diagnostic(src, W0014, (7, 16, "b"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(
            true,
            vec![(7, 16, "b", "_".to_string()), (7, 28, "b", "_".to_string())]
        )]
    );
    clean(&applied(src, &d));
}

#[test]
fn compound_assign_should_read_its_value_when_it_names_the_target() {
    judge_unused();
    clean(&in_f("let mut n = 1\nn += n"));
}

#[test]
fn never_reassigned_should_warn_once_when_the_checker_checks_it_twice() {
    judge_unused();
    // An expected `u8` makes the checker check the join, and so the block, again.
    codes(
        "fn main() {\n    let s: u8 = \"a\" + if true {\n        let mut t = 1\n        \"b\"\n    } else {\n        \"c\"\n    }\n}",
        &[(Code::Mismatch, (2, 17)), (Code::NeverReassigned, (3, 17))],
    );
}

/// An interface, and the code that follows.
const SHAPE: &str = "interface Shape {\n    fn area(self) -> f64\n}\n";

/// A method of a conformance is live when its class or enum is built: an interface call names a
/// requirement, so no use of the method itself reaches it, as rustc reports no method of a trait
/// impl of a type it builds.
#[test]
fn conformance_method_should_not_warn_when_its_type_is_built() {
    judge_unused();
    for src in [
        // In the list of a class, in a block of a class, and in a block of an enum.
        "struct Circle: Shape {\n    r: f64\n    fn area(self) -> f64 { self.r }\n}\nfn main() {\n    print(Circle(r: 1.0).r)\n}",
        "struct Circle {\n    r: f64\n}\nextend Circle: Shape {\n    fn area(self) -> f64 { self.r }\n}\nfn main() {\n    print(Circle(r: 1.0).r)\n}",
        "enum Dir {\n    North\n}\nextend Dir: Shape {\n    fn area(self) -> f64 { 1.0 }\n}\nfn main() {\n    let _ = Dir.North\n}",
        "enum Dir: Shape {\n    North\n    fn area(self) -> f64 { 1.0 }\n}\nfn main() {\n    let _ = Dir.North\n}",
    ] {
        // Nothing calls the method or names the interface, so the interface is the one warning:
        // the method of a conformance of a type that is built gives none of its own.
        assert_eq!(
            found(&format!("{SHAPE}{src}")),
            [(W0012, (1, 11), vec![])],
            "{src}"
        );
    }
}

/// A conformance method that live code calls before its class is built is live already.
#[test]
fn conformance_method_should_not_warn_when_a_root_calls_it_before_its_class_is_built() {
    judge_unused();
    clean(&format!(
        "{SHAPE}fn main() {{\n    print(Circle(r: 1.0).r)\n}}\nfn _show(c: Circle) -> f64 {{\n    c.area()\n}}\nstruct Circle: Shape {{\n    r: f64\n    fn area(self) -> f64 {{ self.r }}\n}}"
    ));
}

/// What only the method of a conformance of an unbuilt class calls is not live: the method is
/// not, so rustc reports the helper, and the class is reported, not its method.
#[test]
fn helper_should_warn_when_only_the_conformance_method_of_an_unbuilt_class_calls_it() {
    judge_unused();
    let src = format!(
        "{SHAPE}fn helper() -> f64 {{\n    1.0\n}}\nstruct Circle: Shape {{\n    r: f64\n    fn area(self) -> f64 {{ helper() }}\n}}\nfn main() {{}}"
    );
    assert_eq!(
        found(&src),
        [
            (W0012, (1, 11), vec![]),
            (W0012, (4, 4), vec![(9, 28)]),
            (W0012, (7, 8), vec![])
        ]
    );
}

/// A block with no live method is unused when its type is built: the block is reported, and its
/// methods are not. An unbuilt type is the one reported. A call is a use, whichever block holds
/// the method.
#[test]
fn extend_block_should_warn_only_when_its_type_is_built() {
    judge_unused();
    let block = "extend Circle {\n    fn grow(self) -> f64 { 1.0 }\n}\n";
    let class = "struct Circle {\n    r: f64\n}\n";
    diagnostic(
        &format!("{class}{block}fn main() {{\n    print(Circle(r: 1.0).r)\n}}"),
        W0012,
        (4, 1, "extend Circle"),
        &[],
    );
    diagnostic(
        &format!("{class}{block}fn main() {{}}"),
        W0012,
        (1, 8, "Circle"),
        &[],
    );
    clean(&format!(
        "{class}{block}fn main() {{\n    let c = Circle(r: 1.0)\n    print(c.grow() + c.r)\n}}"
    ));
}

/// A generic class `Crate`, and a block of it with a bound, a live method `live` and a dead method
/// `spare`, and a `main` that calls `live` on a `Circle`.
const CRATE_T: &str = "struct Crate<T> {\n    inner: T\n}\n";
const LIVE_BLOCK: &str = "extend<T: Shape> Crate<T> {\n    fn live(self) -> f64 { self.inner.area() }\n    fn spare(self) -> f64 { 1.0 }\n}\n";
const CALLS_LIVE: &str = "fn main() {\n    print(Crate(inner: Circle(r: 1.0)).live())\n}";

/// A block with a live method is live, so a dead method of it is reported by itself.
#[test]
fn extend_block_should_be_live_when_one_of_its_methods_is_live() {
    judge_unused();
    diagnostic(
        &format!("{SHAPE}{CIRCLE}{CRATE_T}{LIVE_BLOCK}{CALLS_LIVE}"),
        W0012,
        (15, 8, "spare"),
        &[],
    );
}

/// The second block is dead and the first is live: only the second is reported, beside the dead
/// method of the first.
#[test]
fn extend_blocks_of_one_type_should_be_judged_one_by_one() {
    judge_unused();
    assert_eq!(
        found(&format!(
            "{SHAPE}{CIRCLE}{CRATE_T}{LIVE_BLOCK}extend<T> Crate<T> {{\n    fn other(self) -> i64 {{ 1 }}\n}}\n{CALLS_LIVE}"
        )),
        [(W0012, (15, 8), vec![]), (W0012, (17, 1), vec![])]
    );
}

/// An enum with a dead block is judged as a class is: the block is reported, and the interface
/// that only it names.
#[test]
fn extend_block_of_an_enum_should_be_judged_as_one_of_a_class_is() {
    judge_unused();
    let maybe = "enum Maybe<T> {\n    Has(T)\n    No\n}\nextend<T: Shape> Maybe<T> {\n    fn spare(self) -> f64 { 1.0 }\n}\n";
    assert_eq!(
        found(&format!(
            "{SHAPE}{maybe}fn main() {{\n    let m: Maybe<i64> = Maybe.Has(1)\n    print(m == Maybe.No)\n}}"
        )),
        [(W0012, (1, 11), vec![(8, 11)]), (W0012, (8, 1), vec![])]
    );
}

/// A name that starts with `_` keeps its block live, so only the dead method beside it is reported.
#[test]
fn extend_block_should_be_live_when_one_of_its_methods_starts_with_underscore() {
    judge_unused();
    diagnostic(
        "struct Crate {\n    n: i64\n}\nextend Crate {\n    fn _keep(self) -> i64 { 1 }\n    fn spare(self) -> i64 { 2 }\n}\nfn main() {\n    print(Crate(n: 1).n)\n}",
        W0012,
        (6, 8, "spare"),
        &[],
    );
}

/// A call of a method of a dead block in dead code is a use of the block: the warning cites it,
/// whether the caller is a function or a method of another dead block. A call from inside the
/// block itself is not cited.
#[test]
fn extend_block_should_cite_the_calls_of_its_methods_in_dead_code() {
    judge_unused();
    let class = "struct Crate {\n    n: i64\n}\n";
    let main = "fn main() {\n    print(Crate(n: 1).n)\n}";
    assert_eq!(
        found(&format!(
            "{class}extend Crate {{\n    fn grow(self) -> i64 {{ self.n + 1 }}\n}}\nfn unused(c: Crate) -> i64 {{\n    c.grow()\n}}\n{main}"
        )),
        [(W0012, (4, 1), vec![(8, 5)]), (W0012, (7, 4), vec![])]
    );
    assert_eq!(
        found(&format!(
            "{class}extend Crate {{\n    fn a(self) -> i64 {{ self.b() }}\n}}\nextend Crate {{\n    fn b(self) -> i64 {{ self.a() }}\n}}\n{main}"
        )),
        [
            (W0012, (4, 1), vec![(8, 25)]),
            (W0012, (7, 1), vec![(5, 25)])
        ]
    );
    assert_eq!(
        found(&format!(
            "{class}extend Crate {{\n    fn a(self) -> i64 {{ self.b() }}\n    fn b(self) -> i64 {{ 1 }}\n}}\n{main}"
        )),
        [(W0012, (4, 1), vec![])]
    );
}

/// Each block is judged by its own place among the blocks: the third of three is live, and the
/// two before it are not, and the bounds of two dead blocks are two uses of one interface.
#[test]
fn extend_block_should_be_judged_by_its_own_place_among_blocks() {
    judge_unused();
    let crate_ = "struct Crate<T> {\n    inner: T\n}\n";
    let dead =
        |name: &str| format!("extend<T> Crate<T> {{\n    fn {name}(self) -> i64 {{ 1 }}\n}}\n");
    let live = "extend<T: Shape> Crate<T> {\n    fn live(self) -> f64 { self.inner.area() }\n}\n";
    let main = "fn main() {\n    print(Crate(inner: Circle(r: 1.0)).live())\n}";
    assert_eq!(
        found(&format!(
            "{SHAPE}{CIRCLE}{crate_}{}{}{live}{main}",
            dead("first"),
            dead("second")
        )),
        [(W0012, (13, 1), vec![]), (W0012, (16, 1), vec![])]
    );
    let bound = |name: &str| {
        format!("extend<T: Shape> Crate<T> {{\n    fn {name}(self) -> i64 {{ 1 }}\n}}\n")
    };
    assert_eq!(
        found(&format!(
            "{SHAPE}{crate_}{}{}fn main() {{\n    print(Crate(inner: 1).inner)\n}}",
            bound("first"),
            bound("second")
        )),
        [
            (W0012, (1, 11), vec![(7, 11), (10, 11)]),
            (W0012, (7, 1), vec![]),
            (W0012, (10, 1), vec![])
        ]
    );
}

/// A class that conforms to `Shape` with an `area` that nothing calls, and `main` that builds it.
const CIRCLE: &str = "struct Circle {\n    r: f64\n}\nextend Circle: Shape {\n    fn area(self) -> f64 { self.r }\n}\n";

/// An interface that nothing names is unused, and so is one that only a conformance names: a
/// conformance dispatches nothing. The methods of the conformance of a type that is built are live,
/// so they give no warning of their own. A bound in dead code names the interface for no live
/// code, and the warning cites it.
#[test]
fn interface_should_warn_when_no_live_code_names_or_calls_it() {
    judge_unused();
    diagnostic(
        &format!("{SHAPE}fn main() {{}}"),
        W0012,
        (1, 11, "Shape"),
        &[],
    );
    // Only `extend Circle: Shape` names it, and `Circle` is built.
    diagnostic(
        &format!("{SHAPE}{CIRCLE}fn main() {{\n    print(Circle(r: 1.0).r)\n}}"),
        W0012,
        (1, 11, "Shape"),
        &[],
    );
    // Only a dead function's bound names it: the warning cites the bound.
    assert_eq!(
        found(&format!(
            "{SHAPE}fn dead<T: Shape>(x: T) -> T {{ x }}\nfn main() {{}}"
        )),
        [(W0012, (1, 11), vec![(4, 12)]), (W0012, (4, 4), vec![])]
    );
    // The block of a type that is built and whose methods are all dead is reported. The bound
    // is one use of the interface, not one for each method.
    assert_eq!(
        found(&format!(
            "{SHAPE}struct Crate<T> {{\n    inner: T\n}}\nextend<T: Shape> Crate<T> {{\n    fn spelled(self) -> i64 {{ 1 }}\n    fn second(self) -> i64 {{ 2 }}\n}}\nfn main() {{\n    print(Crate(inner: 1).inner)\n}}"
        )),
        [(W0012, (1, 11), vec![(7, 11)]), (W0012, (7, 1), vec![])]
    );
    // The same for a block with no method.
    assert_eq!(
        found(&format!(
            "{SHAPE}struct Crate<T> {{\n    inner: T\n}}\nextend<T: Shape> Crate<T> {{\n}}\nfn main() {{\n    print(Crate(inner: 1).inner)\n}}"
        )),
        [(W0012, (1, 11), vec![(7, 11)]), (W0012, (7, 1), vec![])]
    );
    // The class is never built, so it is the one reported, and the bound is one use.
    assert_eq!(
        found(&format!(
            "{SHAPE}struct Crate<T> {{\n    inner: T\n}}\nextend<T: Shape> Crate<T> {{\n    fn one(self) -> i64 {{ 1 }}\n    fn two(self) -> i64 {{ 2 }}\n}}\nfn main() {{}}"
        )),
        [(W0012, (1, 11), vec![(7, 11)]), (W0012, (4, 8), vec![])]
    );
    assert_eq!(
        found(&format!(
            "{SHAPE}struct Crate<T> {{\n    inner: T\n}}\nextend<T: Shape> Crate<T> {{\n}}\nfn main() {{}}"
        )),
        [(W0012, (1, 11), vec![(7, 11)]), (W0012, (4, 8), vec![])]
    );
    // A conformance block names the interface in dead code only: its class is built in dead code.
    assert_eq!(
        found(&format!(
            "{SHAPE}interface Marker {{\n}}\nstruct Crate<T> {{\n    inner: T\n}}\nextend<T: Shape> Crate<T>: Marker {{\n}}\nfn unused() {{\n    let c = Crate(inner: 1)\n    print(c.inner)\n}}\nfn main() {{}}"
        )),
        [
            (W0012, (1, 11), vec![(9, 11)]),
            (W0012, (4, 11), vec![]),
            (W0012, (6, 8), vec![(12, 13)]),
            (W0012, (11, 4), vec![])
        ]
    );
}

/// An interface that live code names in a bound, calls through a requirement or a method of a
/// conformance, or that a used interface names, is used.
#[test]
fn interface_should_not_warn_when_live_code_uses_it() {
    judge_unused();
    let circle = |rest: &str| format!("{SHAPE}{CIRCLE}{rest}");
    for src in [
        // (a) A live function's bound, a live method's bound, and a built class's bound.
        circle("fn total<T: Shape>(_x: T) -> f64 {\n    1.0\n}\nfn main() {\n    print(total(Circle(r: 1.0)))\n}"),
        circle("extend Circle {\n    fn fit<T: Shape>(self, _x: T) -> f64 { 1.0 }\n}\nfn main() {\n    let c = Circle(r: 1.0)\n    print(c.fit(c))\n}"),
        circle("struct Sorted<T: Shape> {\n    items: [T]\n}\nfn main() {\n    let s: Sorted<Circle> = Sorted(items: [Circle(r: 1.0)])\n    print(s.items.len())\n}"),
        // (a) A live method's block names it in a bound of the block's parameter: for a plain
        // block, for a conformance block, and beside the bound of a generic method.
        circle("struct Crate<T> {\n    inner: T\n}\nextend<T: Shape> Crate<T> {\n    fn spelled(self) -> f64 { self.inner.area() }\n}\nfn main() {\n    print(Crate(inner: Circle(r: 1.0)).spelled())\n}"),
        circle("interface Other {\n    fn other(self) -> f64\n}\nstruct Crate<T> {\n    inner: T\n}\nextend<T: Shape> Crate<T>: Other {\n    fn other(self) -> f64 { self.inner.area() }\n}\nfn main() {\n    print(Crate(inner: Circle(r: 1.0)).other())\n}"),
        circle("struct Crate<T> {\n    inner: T\n}\nextend<T> Crate<T> {\n    fn spelled<U: Shape>(self, _u: U) -> i64 { 3 }\n}\nfn main() {\n    let c = Crate(inner: 1)\n    print(c.inner)\n    print(c.spelled(Circle(r: 1.0)))\n}"),
        // (a) The bound of a block with no live method names it when the block conforms a built
        // class or enum: no method names the bound.
        circle("interface Marker {\n}\nstruct Crate<T> {\n    inner: T\n}\nextend<T: Shape> Crate<T>: Marker {\n}\nfn want<X: Marker>(_x: X) -> i64 {\n    2\n}\nfn main() {\n    let c = Crate(inner: Circle(r: 1.0))\n    print(c.inner.r)\n    print(want(c))\n}"),
        circle("interface Marker {\n}\nenum Maybe<T> {\n    Has(T)\n    No\n}\nextend<T: Shape> Maybe<T>: Marker {\n}\nfn want<X: Marker>(_x: X) -> i64 {\n    2\n}\nfn main() {\n    let m: Maybe<Circle> = Maybe.No\n    print(want(m))\n    print(want(Maybe.Has(Circle(r: 1.0))))\n}"),
        // (b) A method of a conformance, with no bound: the call selects it.
        circle("fn main() {\n    print(Circle(r: 1.0).area())\n}"),
        // A method of the body that meets a requirement of a listed interface.
        format!("{SHAPE}struct Disc: Shape {{\n    r: f64\n    fn area(self) -> f64 {{ self.r }}\n}}\nfn main() {{\n    print(Disc(r: 1.0).area())\n}}"),
        // (c) An interface that a used interface inherits.
        "interface Named {\n    fn name(self) -> string\n}\ninterface Shape: Named {\n    fn area(self) -> f64\n}\nstruct Disc: Shape {\n    fn name(self) -> string { \"d\" }\n    fn area(self) -> f64 { 1.0 }\n}\nfn total<T: Shape>(_x: T) -> f64 {\n    1.0\n}\nfn main() {\n    print(total(Disc()))\n}".to_string(),
        // (c) An interface that the bound of a used requirement's own parameter names.
        "interface Same {\n    fn same(self, other: Self) -> bool\n}\ninterface Mapper {\n    fn map<U: Same>(self, x: U) -> U\n}\nstruct Id: Mapper {\n    fn map<U: Same>(self, x: U) -> U { x }\n}\nfn use_mapper<T: Mapper>(_m: T) -> i64 {\n    1\n}\nfn main() {\n    print(use_mapper(Id()))\n}".to_string(),
        // A name that starts with `_` is kept on purpose.
        "interface _Shape {\n    fn area(self) -> f64\n}\nfn main() {}".to_string(),
    ] {
        clean(&src);
    }
}

/// A generic interface is used by a call that selects a method of its conformance.
#[test]
fn generic_interface_should_not_warn_when_a_call_selects_its_conformance() {
    judge_unused();
    for src in [
        // The program of the language specification.
        "interface Convert<T> {\n    fn convert(self) -> T\n}\nstruct Fahrenheit {\n    d: f64\n}\nstruct Celsius {\n    d: f64\n}\nextend Celsius: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\nfn main() {\n    let f: Fahrenheit = Celsius(d: 1.0).convert()\n    print(f.d)\n}",
        // The `Transform` example of the generics reference.
        "struct Celsius {\n    degrees: f64\n}\nstruct Fahrenheit {\n    degrees: f64\n}\ninterface Transform<T> {\n    fn transform(self) -> T\n}\nextend Celsius: Transform<Fahrenheit> {\n    fn transform(self) -> Fahrenheit {\n        Fahrenheit(degrees: self.degrees * 1.8 + 32.0)\n    }\n}\nfn main() {\n    let f: Fahrenheit = Celsius(degrees: 100.0).transform()\n    print(f.degrees)\n}",
    ] {
        clean(src);
    }
}

/// An interface that only the bound of a used interface's own type parameter names is used: the
/// conformance that meets the bound names it too, and a conformance is no use.
#[test]
fn interface_should_not_warn_when_the_bound_of_a_used_interfaces_parameter_names_it() {
    judge_unused();
    clean(
        "interface Same {\n    fn same(self, other: Self) -> bool\n}\ninterface Feed<T: Same> {\n    fn feed(self, x: T) -> i64\n}\nstruct A {\n    n: i64\n}\nextend A: Same {\n    fn same(self, other: A) -> bool { self.n == other.n }\n}\nstruct B {\n    m: i64\n}\nextend B: Feed<A> {\n    fn feed(self, x: A) -> i64 { self.m + x.n }\n}\nfn run<T: Feed<A>>(x: T, a: A) -> i64 {\n    x.feed(a)\n}\nfn main() {\n    print(run(B(m: 1), A(n: 2)))\n}",
    );
}

/// An interface that only the bound of a used interface's associated type names is used: the
/// class that is the item conforms to it, and a conformance is no use.
#[test]
fn interface_should_not_warn_when_the_bound_of_a_used_interfaces_associated_type_names_it() {
    judge_unused();
    clean(
        "interface Same {\n    fn same(self, other: Self) -> bool\n}\ninterface Source {\n    type Item: Same\n    fn next(self) -> Item?\n}\nstruct Tag: Same {\n    id: i64\n    fn same(self, other: Tag) -> bool { self.id == other.id }\n}\nstruct Countdown: Source {\n    type Item = Tag\n    n: i64\n    fn next(self) -> Item? { if self.n > 0 { Tag(id: self.n) } else { None } }\n}\nfn first_of<S: Source>(s: S) -> S.Item? {\n    s.next()\n}\nfn main() {\n    print(first_of(Countdown(n: 1)) == None)\n    print(Tag(id: 1).id)\n}",
    );
}

/// An `any` type that live code names uses its interface: in a signature, in the type of a field
/// or a payload of a type that is built, in the type that an alias gives, in a requirement of a
/// used interface, and in an associated type of a conformance.
#[test]
fn interface_should_not_warn_when_live_code_names_it_in_an_any_type() {
    judge_unused();
    let named = "interface Named {\n    fn name(self) -> string\n}\n";
    for (row, rest) in [
        (
            "parameter",
            "fn show(x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(show(None)) }",
        ),
        (
            "return type",
            "fn mk() -> (any Named)? { None }\nfn main() { let _x = mk() }",
        ),
        (
            "method of a class",
            "struct B {\n    fn get(self, x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\n}\nfn main() { print(B().get(None)) }",
        ),
        (
            "method of an extend block",
            "struct B {}\nextend B {\n    fn get(self, x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\n}\nfn main() { print(B().get(None)) }",
        ),
        (
            "field of a built class",
            "struct H { n: (any Named)? }\nfn main() { let h = H(n: None)\nprint(h.n == None) }",
        ),
        (
            "payload of a built enum",
            "enum E { A((any Named)?) }\nfn main() { let _e = E.A(None) }",
        ),
        (
            "alias in a body",
            "type A = any Named\nfn main() { let _x: A? = None }",
        ),
        (
            "alias in a parameter",
            "type A = any Named\nfn f(x: A?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(f(None)) }",
        ),
        (
            "requirement of a used interface",
            "interface Box {\n    fn get(self) -> (any Named)?\n}\nfn f(x: (any Box)?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(f(None)) }",
        ),
        (
            "associated type of a conformance that a method does not name",
            "interface Src {\n    type Item\n}\nstruct B: Src {\n    type Item = (any Named)?\n}\nfn main() { let _b = B() }",
        ),
    ] {
        let src = format!("{named}{rest}");
        let ds = found(&src);
        // `Src` is no use of a conformance, so it is the one warning of the last row.
        let named_warned = ds.iter().any(|d| d.0 == W0012 && d.1 == (1, 11));
        assert!(!named_warned, "{row}: {ds:?}");
    }
}

/// An alias that gives `any I<T>` uses `I` where a body names the alias, so only `Named`, which
/// nothing names, is unused.
#[test]
fn generic_interface_should_not_warn_when_live_code_names_it_through_an_alias() {
    judge_unused();
    assert_eq!(
        found(
            "interface Named {\n    fn name(self) -> string\n}\ninterface I<T: Eq> {}\ntype A<T> = any I<T>\nfn main() { let _x: A<i64>? = None }"
        ),
        [(W0012, (1, 11), vec![])]
    );
}

/// The interface of an `any` type is not used when its type is held by code that is not live: a
/// class that nothing builds, and a function that nothing calls. The warning cites the function.
#[test]
fn interface_should_warn_when_only_dead_code_names_it_in_an_any_type() {
    judge_unused();
    let named = "interface Named {\n    fn name(self) -> string\n}\n";
    assert_eq!(
        found(&format!(
            "{named}struct H {{ n: (any Named)? }}\nfn main() {{}}"
        )),
        [(W0012, (1, 11), vec![]), (W0012, (4, 8), vec![])]
    );
    assert_eq!(
        found(&format!(
            "{named}fn show(x: (any Named)?) -> i64 {{ if let _ = x {{ 1 }} else {{ 0 }} }}\nfn main() {{}}"
        )),
        [(W0012, (1, 11), vec![(4, 17)]), (W0012, (4, 4), vec![])]
    );
    // One interface in two `any` types of one written type is cited at each, as in a body.
    assert_eq!(
        found(
            "interface I<T> {}\nenum P<A, B> { X(A, B) }\nfn dead(x: P<any I<i64>, any I<bool>>?) {}\nfn main() {}"
        ),
        [
            (W0012, (1, 11), vec![(3, 18), (3, 30)]),
            (W0012, (2, 6), vec![(3, 12)]),
            (W0012, (3, 4), vec![])
        ]
    );
}

/// A type argument of an alias records its own `any` type where it is written, so the use of the
/// alias adds none: the warning cites `Named` once.
#[test]
fn interface_should_be_cited_once_when_an_alias_argument_names_it_in_dead_code() {
    judge_unused();
    assert_eq!(
        found(
            "interface Named {\n    fn name(self) -> string\n}\ntype Opt<T> = T?\nfn dead() { let _x: Opt<any Named> = None }\nfn main() {}"
        ),
        [(W0012, (1, 11), vec![(5, 29)]), (W0012, (5, 4), vec![])]
    );
}

/// An interface of the prelude is out of the user's sight: nothing in it is unused, as nothing
/// else in the prelude is.
#[test]
fn prelude_interface_should_not_warn_when_nothing_uses_it() {
    judge_unused();
    let prelude = prelude_program("interface Stock {\n    fn stock(self) -> i64\n}\n");
    let src = "fn main() {}";
    let (_, ds) = check(&parse_ok(src), &prelude, src, &[]);
    assert!(ds.is_empty(), "{ds:?}");
}

/// A write to a field does not read it, and nor does a `push` onto it.
#[test]
fn field_should_warn_when_live_code_only_pushes_onto_it() {
    judge_unused();
    diagnostic(
        "struct P {\n    xs: [i64]\n}\nfn f(mut p: P) {\n    p.xs.push(2)\n}\nfn main() {\n    let mut p = P(xs: [1])\n    f(mut p)\n    let _ = p\n}",
        W0013,
        (2, 5, "xs"),
        &[],
    );
}

/// A `push` onto an element names the field of the array without reading it. It reads the fields
/// of the index. So `b` is only pushed onto and warns, and `c` is read and does not.
#[test]
fn field_should_warn_when_live_code_only_pushes_onto_one_of_its_elements() {
    judge_unused();
    diagnostic(
        "struct P {\n    b: [[i64]]\n    c: i64\n}\nfn main() {\n    let mut p = P(b: [[1]], c: 0)\n    p.b[p.c].push(2)\n}",
        W0013,
        (2, 5, "b"),
        &[],
    );
}

/// How many types the W0013 walk of `dbg` read for `src`, which holds a field that nothing reads.
fn shown_visits(src: &str) -> usize {
    judge_unused();
    unused_names::SHOWN_VISITS.set(0);
    let ds = diags(src);
    assert!(
        ds.iter().any(|d| d.code() == W0013),
        "the program should hold a field that nothing reads: {ds:?}"
    );
    unused_names::SHOWN_VISITS.get()
}

/// The chain `E0<T>` to `E{n-1}<T>`: `Ek` has the variants `A([E(k+1)<[T]>])` and
/// `B(E(k+1)<T?>)`, so the instances of the next enum double at each level. The last enum holds
/// the class `P` and the parameter. `main` builds `E0<i64>` and shows it with `dbg`.
fn enum_chain(n: usize) -> String {
    let mut src = String::from("struct P {\n    x: i64\n}\n");
    for k in 0..n - 1 {
        let next = k + 1;
        writeln!(
            src,
            "enum E{k}<T> {{\n    A([E{next}<[T]>])\n    B(E{next}<T?>)\n    Z\n}}"
        )
        .expect("writing to a `String` should succeed");
    }
    let last = n - 1;
    writeln!(src, "enum E{last}<T> {{\n    A(P)\n    B(T)\n}}")
        .expect("writing to a `String` should succeed");
    src + "fn main() {\n    let _p = P(x: 1)\n    let e: E0<i64> = E0.Z\n    dbg(e)\n}"
}

/// The walk reads the structure of the operand and each enum declaration once, not the instances
/// that the declarations make, which double at each level of the chain. Each level costs 5: 3 types
/// that the walk reads and 2 payloads that the declaration walk pushes. A second walk of a
/// declaration pushes its payloads again, so the count grows with the instances.
#[test]
fn shown_by_dbg_should_visit_each_enum_declaration_once() {
    let (short, long) = (6, 12);
    let (few, many) = (
        shown_visits(&enum_chain(short)),
        shown_visits(&enum_chain(long)),
    );
    assert!(
        many - few <= 5 * (long - short),
        "{few} types for {short} enums and {many} types for {long} enums"
    );
    assert!(many > few, "each enum should be read: {few} and {many}");
}

/// The chain `S0<T>` to `S{n-1}<T>` of structs, as `class_chain` is of classes. `Sk` holds
/// `[S(k+1)<[T]>]` and `[S(k+1)<T?>]`. So the instances of the next struct double at each level.
/// The last struct holds `T`. `Unread` is built and nothing reads its field `u`, so the walk runs.
/// `main` builds `S0<i64>` and shows it with `body`.
fn struct_chain(n: usize, body: &str) -> String {
    let mut src = String::new();
    for k in 0..n - 1 {
        let next = k + 1;
        writeln!(
            src,
            "struct S{k}<T> {{\n    a: [S{next}<[T]>]\n    b: [S{next}<T?>]\n}}"
        )
        .expect("writing to a `String` should succeed");
    }
    let last = n - 1;
    writeln!(src, "struct S{last}<T> {{\n    x: T\n}}")
        .expect("writing to a `String` should succeed");
    src + "struct Unread { u: i64 }\n"
        + &format!(
            "fn main() {{\n    let _u = Unread(u: 1)\n    let s: S0<i64> = S0(a: [], b: [])\n    {body}\n}}"
        )
}

/// The struct `W<T>` of `n` fields, and one generic constructor `mk`. `main` prints `n` instances
/// of `W`. Their type arguments are `i64` in `n` different arrays. `Unread` is built and nothing
/// reads its field.
fn wide_instances(n: usize) -> String {
    let fields: Vec<String> = (0..n).map(|k| format!("f{k}: T")).collect();
    let labels: Vec<String> = (0..n).map(|k| format!("f{k}: x")).collect();
    let mut src = format!("struct W<T> {{ {} }}\n", fields.join("; "));
    writeln!(src, "fn mk<T>(x: T) -> W<T> {{ W({}) }}", labels.join(", "))
        .expect("writing to a `String` should succeed");
    writeln!(
        src,
        "struct Unread {{ u: i64 }}\nfn main() {{\n    let _u = Unread(u: 1)"
    )
    .expect("writing to a `String` should succeed");
    for k in 0..n {
        writeln!(src, "    print(mk({}1{}))", "[".repeat(k), "]".repeat(k))
            .expect("writing to a `String` should succeed");
    }
    src + "}"
}

/// The walk reads a declaration once for all its printed instances. So a wide declaration with
/// many instances costs the sum of their sizes, not their product.
#[test]
fn shown_walk_should_read_a_wide_declaration_once_for_all_its_instances() {
    let visits = |n| shown_visits(&wide_instances(n));
    assert_near_linear(visits(10), visits(20), visits(30));
}

/// The walk of a shown struct reads the structure of the operand and each struct declaration once.
/// It does not read the instances that the declarations make, which double at each level of the
/// chain. This holds for a generated `print`, for `==` and for `dbg`.
#[test]
fn shown_walk_should_visit_each_struct_declaration_once() {
    for body in ["print(s)", "dbg(s)"] {
        let visits = |n| shown_visits(&struct_chain(n, body));
        assert_near_linear(visits(20), visits(40), visits(60));
    }
    // The proof of a generated `==` grows with the instances, so this chain is shorter.
    let visits = |n| shown_visits(&struct_chain(n, "print(s == s)"));
    assert_near_linear(visits(4), visits(8), visits(12));
}

/// An alias body that names `any I` uses `I`, also when nothing uses the alias. A body with no
/// interface is the control: `I` stays unused.
#[test]
fn an_interface_that_an_alias_names_should_count_as_used() {
    judge_unused();
    let head = "interface I {\n    fn m(self) -> i64\n}\n";
    for (row, alias) in [
        ("any", "type B = any I"),
        ("an array", "type B = [any I]"),
        ("an optional", "type B = (any I)?"),
    ] {
        clean_row(row, &format!("{head}{alias}\nfn main() {{}}"));
    }
    diagnostic_row(
        "no interface",
        &format!("{head}type B<T> = [T]\nfn main() {{}}"),
        W0012,
        (1, 11, "I"),
        &[],
    );
}

/// The places of every secondary label in the warning of the item `item`, as (line, column): the
/// type that names it and each cited use.
fn secondaries_at(src: &str, item: &str) -> Vec<(usize, usize)> {
    let (_, ds) = checked(src);
    let mut warnings = ds
        .iter()
        .filter(|d| d.code() == W0012 && &src[d.span().range()] == item);
    let d = warnings.next().expect("the item should get a W0012");
    assert!(warnings.next().is_none(), "one W0012 for `{item}`");
    d.secondary()
        .iter()
        .map(|(span, _)| at(src, *span))
        .collect()
}

/// A row of the table below: the program, the item, and the places of its secondary labels.
type NamedRow = (&'static str, String, &'static str, Vec<(usize, usize)>);

/// A struct or an enum that nothing builds gets a label at the earliest type that names it. The
/// name is outside the item's own declaration. So the help can say that a deletion of the item
/// takes that type with it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "a table of rows, each one program and its labels"
)]
fn an_unbuilt_type_that_a_type_names_should_point_at_the_name() {
    judge_unused();
    let c = "struct C {\n    n: i64\n}\n";
    let e = "enum E {\n    A\n}\n";
    let main = "fn main() {}";
    let rows: Vec<NamedRow> = vec![
        (
            "a live function",
            format!(
                "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 9)],
        ),
        (
            "a dead function",
            format!("{c}fn f(x: C) -> i64 {{\n    x.n\n}}\n{main}"),
            "C",
            vec![(4, 9)],
        ),
        (
            "an alias",
            format!("{c}type B = C\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an alias of an alias",
            format!("{c}type A = C\ntype B = A\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "a generic struct in an alias",
            format!("struct C<T> {{\n    n: T\n}}\ntype B = C<i64>\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an enum in an alias",
            format!("{e}type B = E\n{main}"),
            "E",
            vec![(4, 10)],
        ),
        (
            "an alias that a live function names",
            format!(
                "{c}type B = C\nfn f(x: B?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 10)],
        ),
        (
            "its own field",
            format!("struct C {{\n    next: [C]\n}}\n{main}"),
            "C",
            vec![],
        ),
        (
            "its own method",
            format!("enum E {{\n    A\n    fn g(self) -> E {{\n        E.A\n    }}\n}}\n{main}"),
            "E",
            vec![(4, 9)],
        ),
        (
            "its own extend block",
            format!(
                "{c}extend C {{\n    fn g(self) -> i64 {{\n        1\n    }}\n    fn h(self) -> C? {{\n        None\n    }}\n}}\n{main}"
            ),
            "C",
            vec![],
        ),
        (
            "a type argument of a call",
            format!("{c}fn g<T>() -> i64 {{\n    1\n}}\nfn main() {{\n    print(g<C>())\n}}"),
            "C",
            vec![(8, 13)],
        ),
        (
            "a typed let",
            format!("{c}fn main() {{\n    let x: C? = None\n    print(x == None)\n}}"),
            "C",
            vec![(5, 12)],
        ),
        (
            "an interface requirement",
            format!("{c}interface I {{\n    fn g(self) -> C?\n}}\n{main}"),
            "C",
            vec![(5, 19)],
        ),
        (
            "an array of optionals",
            format!("{c}fn f(x: [C?]) -> i64 {{\n    1\n}}\nfn main() {{\n    print(f([]))\n}}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an alias with a parameter",
            format!("{c}type A<T> = [T]\ntype B = A<C>\n{main}"),
            "C",
            vec![(5, 12)],
        ),
        (
            "a method of another struct",
            format!(
                "{c}struct D {{\n    n: i64\n    fn g(self, x: C) -> i64 {{\n        1\n    }}\n}}\nfn main() {{\n    print(D(n: 1).n)\n}}"
            ),
            "C",
            vec![(6, 19)],
        ),
        (
            "the first of two names",
            format!(
                "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\ntype B = C\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 9)],
        ),
        (
            "an alias before the function",
            format!(
                "{c}type B = C\nfn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 10)],
        ),
    ];
    for (row, src, item, want) in rows {
        assert_eq!(secondaries_at(&src, item), want, "{}", named(row));
    }
    // A struct that live code builds gets no warning, whatever names it.
    clean_row(
        "a built struct",
        &format!(
            "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    let c = C(n: 1)\n    print(c.n)\n    print(f(c))\n}}"
        ),
    );
    // The label comes with the cited use: the type names `E` and the dead function builds it.
    let src = format!("{e}fn f() -> E {{\n    E.A\n}}\n{main}");
    assert_eq!(
        found(&src),
        [
            (W0012, (1, 6), vec![(4, 11), (5, 5)]),
            (W0012, (4, 4), vec![])
        ]
    );
}

/// The W0013 of `src`.
fn unread_fields(src: &str) -> Vec<Found> {
    found(src).into_iter().filter(|f| f.0 == W0013).collect()
}

/// A struct that generated code shows has each field read, through `print` and through a generic
/// call with a `Display` bound. `dbg` shows a field too, and that is not a read: its warning names
/// the `dbg`.
#[test]
fn shown_type_should_count_a_field_as_read() {
    judge_unused();
    // GIVEN a struct whose field no code reads by name
    let decl = "struct Point {\n    x: i64\n}\nfn show<T: Display>(t: T) {\n    print(t)\n}\n";
    for body in ["print(p)", "show(p)"] {
        // WHEN the value is shown by generated code
        let src = format!("{decl}fn main() {{\n    let p = Point(x: 1)\n    {body}\n}}");
        // THEN the field is read
        assert_eq!(unread_fields(&src), [], "{body}");
    }
    let src = format!("{decl}fn main() {{\n    let p = Point(x: 1)\n    dbg(p)\n}}");
    assert_eq!(unread_fields(&src), [(W0013, (2, 5), vec![(9, 5)])]);
}

/// A call may show its type argument, so each field of a struct that is the type argument is
/// read. This holds when a join decides the type after the call, whether the argument is an
/// optional of the variable or the bare variable.
#[test]
fn field_should_count_as_read_through_an_inferred_type_argument() {
    judge_unused();
    // GIVEN a call whose type argument is an open variable until the array's join gives it `Point`
    let decl = "struct Point {\n    x: i64\n}\n";
    for (calls, body) in [
        (
            "fn id<T>(v: T) -> T { v }\n\
            fn first<T>(_xs: [T]) -> T? { None }\n\
            fn make<T>(_c: bool) -> [T] { [] }\n",
            "let _a = [id(first(make(true))), Point(x: 1)]",
        ),
        (
            "fn mk<T>(_c: bool) -> T { panic(\"x\") }\n",
            "let a = [mk(true), Point(x: 1)]\n    print(a.len())",
        ),
    ] {
        // WHEN the program is checked
        let src = format!("{decl}{calls}fn main() {{\n    {body}\n}}");
        // THEN the field `x` is read
        assert_eq!(unread_fields(&src), [], "{body}");
    }
}

/// `dbg` shows a field that a join types after the call, and that is not a read: the warning
/// names the `dbg`, as it does for a type that is known at the call.
#[test]
fn dbg_should_label_a_field_when_a_join_decides_its_type() {
    judge_unused();
    // GIVEN a `dbg` of an empty array whose element type the array's join decides
    let src = "struct Point {\n    x: i64\n}\nfn main() {\n    let a = [dbg([]), [Point(x: 1)]]\n    print(a.len())\n}";
    // WHEN the program is checked
    // THEN the field `x` is not read, and the warning names the `dbg`
    assert_eq!(unread_fields(src), [(W0013, (2, 5), vec![(5, 14)])]);
}
