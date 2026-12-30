//! Generic declarations: the scopes of type parameters, type arguments in types and
//! expressions, what a value of a type parameter may do, and which generic enums can be built.

use super::parity::parity_found;
use super::*;
use crate::check::generic::{FORGET_OPEN_STEPS, OPEN_WAIT_STEPS};
use crate::check::infer::{DROP_HELD_STEPS, MASK_PLACE_ASSOC_STEPS};
use crate::check::join::{PUT_BACK_STEPS, VALUE_STEPS};
use crate::mir::tests::assert_near_linear_at;

/// The structs the rows name, and an empty `main`, after the line a row tests.
const DECLS: &str = "struct Cell<T> {\n    value: T\n    next: Cell<T>?\n}\nstruct Stack<T> {\n    top: Cell<T>?\n}\nstruct Point {\n    x: i64\n}\nfn main() {}";

/// `line` on line 1, then `DECLS`.
pub(super) fn with_decls(line: &str) -> String {
    format!("{line}\n{DECLS}")
}

#[test]
fn generic_declarations_should_check_clean() {
    for src in [
        "fn id<T>(x: T) -> T { x }",
        "fn wrap<T>(x: T) -> [T] { [x] }",
        "fn first<T>(xs: [T]) -> T? { if xs.len() == 0 { return None }\n xs[0] }",
        "fn none<T>(x: T?) -> bool { x == None }",
        "fn none<T>(x: T?) -> bool { x == Option.None }",
        "fn none<T>(x: T?) -> bool { Option.None == x }",
        "fn none<T>(x: T?) -> bool { x == Option<T>.None }",
        "fn none<T>(x: T?) -> bool { Option<T>.None != x }",
        // Only `Option.Some` is `Some`: a method of that name gives its own type.
        "struct C {\n    n: i64\n    fn Some(self, _x: i64?) -> i64 { self.n }\n}\nfn f(c: C) -> i64 {\n    let r = id(c.Some(None))\n    r\n}\nfn id<T>(x: T) -> T { x }",
        "enum Wrap<T> { W(T) }",
        "struct Queue<T> {\n    front: Cell<T>?\n    fn peek(self) -> Cell<T>? { self.front }\n    fn empty(self) -> bool { self.front == None }\n}",
        "enum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}",
        "struct Holder<T> {\n    value: T\n    fn get(self) -> T { self.value }\n    fn pair<U>(self, u: U) -> [U] { [u] }\n}",
        "fn id<Point>(x: Point) -> Point { x }",
        "fn f(s: Stack<i64>, t: [Stack<[i64]>]) {}",
        "fn f(s: Stack<[i64?]>) {}",
        "fn f(s: Stack<i64>) -> Cell<i64>? { s.top }",
        // A field is assigned the type the receiver's arguments make it, as it is read.
        "struct Box<T> {\n    v: T\n}\nfn f<U>(mut b: Box<U>, u: U) { b.v = u }",
        "struct Box<T> {\n    v: T\n}\nfn f(mut b: Box<i64>) { b.v = 1 }",
        "struct Box<T> {\n    v: T\n}\nfn f(mut b: Box<i64>) { b.v += 1 }",
        "struct Box<T> {\n    v: T\n}\nfn f(mut b: Box<[i64]>) { b.v[0] += 1 }",
        "fn f<T>(n: i64) -> [T?] { [None; n] }",
        "fn g<T>(xs: [T]) -> [[T]] { [xs; 2] }",
        "fn g(a: i64, b: i64, c: i64, d: i64) { f((a < b), c > (d)) }\nfn f(x: bool, y: bool) {}",
        // A qualified variant pattern names the enum, whatever its arguments.
        "enum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}\nfn count<T>(t: Tree<T>) -> i64 {\n    match t {\n        Tree.Leaf => 0\n        Tree.Node(_, _, _) => 1\n    }\n}",
        "enum Opt<T> {\n    No\n    Yes(T)\n    fn none(self) -> bool {\n        match self {\n            Opt.No => true\n            Opt.Yes(_) => false\n        }\n    }\n}",
    ] {
        clean(&with_decls(src));
    }
}

#[test]
fn type_parameter_lists_should_check_clean_over_many_lines() {
    for src in [
        "fn f<\n    T\n>(x: T) -> T {\n    x\n}",
        "struct C<\n    T,\n    U\n> {\n    a: T\n    b: U\n}",
        "enum E<\n    T\n> {\n    A(T)\n}",
    ] {
        clean(&with_decls(src));
    }
}

/// `tir` names each declaration's type parameters, a method's owner's before its own.
#[test]
fn type_parameters_should_reach_tir() {
    contains(
        &with_decls(
            "struct Holder<T> {\n    value: T\n    fn pair<U>(self, u: U) -> [U] { [u] }\n}\nenum Opt<T> {\n    No\n    Yes(T)\n    fn pick<U>(self, u: U) -> U { u }\n}",
        ),
        &[
            "(struct Holder (value T))",
            "(struct Stack (top Cell<T>?))",
            "(enum Opt<T> No (Yes T))",
            "(fn Holder<T>.pair<U> ((self#0 Holder<T>) (u#1 U)) [U] ",
            "(fn Opt<T>.pick<U> ((self#0 Opt<T>) (u#1 U)) U ",
        ],
    );
}

/// A value whose type names a parameter may be counted, so an exit after it spills it, as
/// does a generic enum, counted for its parameter.
#[test]
fn values_of_parameter_types_should_spill() {
    contains(
        "fn g<T>(x: T, c: bool) {\n    g(x, if c { return } else { false })\n}\nfn main() {}",
        &["(let #2 x#0)"],
    );
    contains(
        "enum Wrap<T> { W(T) }\nfn k(w: Wrap<string>, n: i64) {}\nfn h(w: Wrap<string>, c: bool) {\n    k(w, if c { return } else { 0 })\n}\nfn main() {}",
        &["(let #2 w#0)"],
    );
}

#[test]
fn type_arguments_that_do_not_fit_a_type_should_be_reported() {
    let arguments = |at| vec![(Code::TypeArguments, at)];
    let argument = vec![(Code::TypeArgument, (1, 15))];
    for (line, expected) in [
        ("fn f(s: Stack) {}", arguments((1, 9))),
        ("fn f(s: Stack<i64, i64>) {}", arguments((1, 14))),
        ("fn f(p: Point<i64>) {}", arguments((1, 14))),
        ("fn f(s: Stack<unit>) {}", vec![]),
        ("fn f(s: Stack<never>) {}", argument),
        ("fn f(s: Stack<Zz>) {}", vec![(Code::UnknownType, (1, 15))]),
        ("fn f(w: Wrap) {}\nenum Wrap<T> { W(T) }", arguments((1, 9))),
        (
            "fn f(p: Pair<i64>) {}\nstruct Pair<A, B> { a: A }",
            arguments((1, 13)),
        ),
        (
            "fn f(p: Pair) {}\nstruct Pair<A, B> { a: A }",
            arguments((1, 9)),
        ),
    ] {
        codes(&with_decls(line), &expected);
    }
    // The missing list is reported at the name, without its `?`.
    diagnostic(
        &with_decls("fn f(s: Stack?) {}"),
        Code::TypeArguments,
        (1, 9, "Stack"),
        &[],
    );
}

/// A non-generic name's list is deleted, in a type and in an expression alike.
#[test]
fn type_arguments_on_a_non_generic_name_should_be_removed() {
    for (line, at) in [
        ("fn f(p: Point<i64>) {}", (1, 14)),
        ("fn g() -> Point { Point<i64>(x: 1) }", (1, 24)),
    ] {
        let src = with_decls(line);
        let d = diagnostic(&src, Code::TypeArguments, (at.0, at.1, "<i64>"), &[]);
        assert_eq!(
            fixes(&src, &d),
            [(true, vec![(at.0, at.1, "<i64>", String::new())])]
        );
        fix_removes_its_code(&src, &d);
    }
}

/// `a<b, c>(d)` calls `a`, which is a value: one diagnostic, at the value, and the arguments
/// are not resolved.
#[test]
fn type_arguments_on_a_value_should_report_only_the_value() {
    with_prelude();
    let src = "fn g(a: i64, b: i64, c: i64, d: i64) { f(a < b, c > (d)) }\nfn f(x: bool) {}\nfn main() {}";
    let d = diagnostic(src, Code::TypeArguments, (1, 42, "a"), &[]);
    assert!(d.help().is_some());
    assert_eq!(d.fixes(), []);
    let src = with_decls("fn g(p: Point, a: i64, b: i64, c: i64) -> bool { p.x < a, b > (c) }");
    diagnostic(&src, Code::TypeArguments, (1, 50, "p.x"), &[]);
    // Before a `.`, the list cannot be two comparisons, so there is nothing to compare.
    for (line, at) in [
        ("fn g(xs: [i64]) -> i64 { xs<i64>.len() }", (1, 26, "xs")),
        ("fn g(p: Point) -> i64 { p<i64>.x }", (1, 25, "p")),
    ] {
        let d = diagnostic(&with_decls(line), Code::TypeArguments, at, &[]);
        assert!(d.help().is_none(), "{line}");
    }
    // Nor when the first argument is a type that cannot be a value.
    for (line, at) in [
        ("fn g(p: Point) { p.x<i64>(1) }", (1, 18, "p.x")),
        ("fn g(a: i64) { a<[i64]>(1) }", (1, 16, "a")),
        ("fn g(a: i64) { a<i64?>(1) }", (1, 16, "a")),
        ("fn g(a: i64) { a<Point<i64>>(1) }", (1, 16, "a")),
        // A class, an enum or a type parameter names a type too.
        ("fn g(p: Point) { p.x<Point>(1) }", (1, 18, "p.x")),
        (
            "fn g(p: Point) { p.x<Color>(1) }\nenum Color { Red }",
            (1, 18, "p.x"),
        ),
        ("fn g<T>(p: Point) { p.x<T>(1) }", (1, 21, "p.x")),
        (
            "fn g(p: Point) { U.A<Point>(p) }\nenum U { A }",
            (1, 18, "U.A"),
        ),
    ] {
        let d = diagnostic(&with_decls(line), Code::TypeArguments, at, &[]);
        assert!(d.help().is_none(), "{line}");
    }
    // A local of that name is a value.
    let line = "fn g(p: Point, Point: i64) { p.x<Point>(1) }";
    let d = diagnostic(&with_decls(line), Code::TypeArguments, (1, 30, "p.x"), &[]);
    assert!(d.help().is_some());
    // A built-in's method is compared as its result: the help calls one that takes no
    // arguments, and the call it writes checks. One that takes arguments has no help.
    let both = "fn both(x: bool, y: bool) -> bool { x && y }\nfn main() {}";
    let src = format!("fn g(a: [i64], b: i64) -> bool {{ both(a.len < b, b > (1)) }}\n{both}");
    let d = diagnostic(&src, Code::TypeArguments, (1, 39, "a.len"), &[]);
    assert!(d.help().is_some());
    clean(&format!(
        "fn g(a: [i64], b: i64) -> bool {{ both((a.len() < b), b > (1)) }}\n{both}"
    ));
    let src = format!("fn g(a: [i64], b: i64) -> bool {{ both(a.contains < b, b > (1)) }}\n{both}");
    let d = diagnostic(&src, Code::TypeArguments, (1, 39, "a.contains"), &[]);
    assert!(d.help().is_none());
    // A local that takes the name `math` is a value, whose field is compared.
    codes(
        &with_decls(
            "fn g(p: Point, a: i64, b: i64, c: i64) -> bool {\n    let math = p\n    math.x < a, b > (c)\n}",
        ),
        &[(Code::TypeArguments, (3, 5))],
    );
}

/// A pattern's qualifier that names a type other than an enum fits no enum.
#[test]
fn a_struct_qualifier_should_fit_no_enum() {
    codes(
        "struct K {\n    x: i64\n}\nenum E { A }\nfn f(e: E) -> i64 {\n    match e {\n        K.A => 1\n        _ => 0\n    }\n}\nfn main() {}",
        &[(Code::Mismatch, (7, 9))],
    );
}

/// The declarations the misread-comparison tests call.
const MISREAD_DECLS: &str = "enum E { A(bool, bool) }\nstruct K {\n    fn m(self, x: bool, y: bool) {}\n}\nstruct C {\n    x: bool\n    y: bool\n}\nfn g(x: i64) -> i64 { x }\nfn h(x: bool, y: bool) -> bool { x }\nfn p(x: bool, y: bool) {}\nfn main() {}";

/// Any `a<b, c>(d)` that does not check hides the count, whatever `a` is: a member of a type
/// that is a value, and a built-in's method, are compared, and an unknown name is reported
/// alone. One that checks, or a list without a comma, does not.
#[test]
fn a_failed_list_with_a_comma_should_hide_the_count() {
    with_prelude();
    let decls = MISREAD_DECLS;
    for (line, expected) in [
        // A method of the prelude's `extend i64` is a number's method too.
        (
            "fn f(a: i64, b: i64) -> bool { h(a.max < b, b > (1)) }",
            vec![(Code::TypeArguments, (1, 34))],
        ),
        (
            "fn f(x: f64) -> bool { h(f64.pi < x, x > (1.0)) }",
            vec![(Code::TypeArguments, (1, 26))],
        ),
        (
            "fn f(b: i64) -> bool { h(U.A < b, b > (1)) }\nenum U { A }",
            vec![(Code::TypeArguments, (1, 26))],
        ),
        // A string's method and a number's are compared, as an array's is.
        (
            "fn f(s: string, b: i64) -> bool { h(s.len < b, b > (1)) }",
            vec![(Code::TypeArguments, (1, 37))],
        ),
        (
            "fn f(x: f64, b: f64) -> bool { h(x.sqrt < b, b > (1.0)) }",
            vec![(Code::TypeArguments, (1, 34))],
        ),
        // A built-in's member that is no method is reported unknown, whatever follows it.
        (
            "fn f(a: [i64], b: i64) -> bool { h(a.nope < b, b > (1)) }",
            vec![(Code::NoMember, (1, 38))],
        ),
        (
            "fn f(s: string, b: i64) -> bool { h(s.nope < b, b > (1)) }",
            vec![(Code::NoMember, (1, 39))],
        ),
        // A list without a comma after a built-in's method, or one after another receiver's
        // method, takes no type arguments.
        (
            "fn f(a: [i64], b: i64) -> i64 { a.len<b>() }",
            vec![(Code::TypeArguments, (1, 38))],
        ),
        (
            "fn f(k: K, a: bool) { k.m<C, C>(a, a) }",
            vec![(Code::TypeArguments, (1, 26))],
        ),
        (
            "fn f(b: i64) -> bool { h(undefined < b, b > (1)) }",
            vec![(Code::FunctionNotFound, (1, 26))],
        ),
        (
            "fn f(a: [i64], b: i64) -> bool { h(a.len < b, b > (1)) }",
            vec![(Code::TypeArguments, (1, 36))],
        ),
        (
            "fn f() -> bool { h(undefined<i64>(1)) }",
            vec![
                (Code::ArgumentCount, (1, 18)),
                (Code::FunctionNotFound, (1, 20)),
            ],
        ),
        (
            "fn f() -> bool { h(two<i64, bool>(1, true)) }\nfn two<T, U>(t: T, u: U) -> bool { true }",
            vec![(Code::ArgumentCount, (1, 18))],
        ),
    ] {
        codes(&format!("{line}\n{decls}"), &expected);
    }
}

/// Lists such as `<i64, bool>` cannot be comparisons. Their inner errors do not hide the errors
/// of the outer call. A list whose ends name no type could be comparisons, and it keeps the
/// outer errors hidden.
#[test]
fn accepted_type_arguments_should_keep_outer_errors() {
    let decls = "fn h(a: bool, b: bool) -> bool { a }\nfn two<T, U>(t: T, u: U) -> bool { true }\nfn three<T, U, V>(t: T, u: U, v: V) -> bool { true }\nstruct C {\n    v: i64\n}\nstruct Box<T> {\n    v: T\n    fn two<U, V>(self, u: U, v: V) -> bool { true }\n}\nfn main() {}";
    for (line, expected) in [
        (
            "fn f() { print(h(two<i64, bool>(1, \"x\"))) }",
            vec![(Code::ArgumentCount, (1, 16)), (Code::Mismatch, (1, 36))],
        ),
        (
            "fn f() { print(h(two<i64, bool>(1))) }",
            vec![
                (Code::ArgumentCount, (1, 16)),
                (Code::ArgumentCount, (1, 18)),
            ],
        ),
        (
            "fn f(b: Box<i64>) { print(h(b.two<i64, bool>(1, \"x\"))) }",
            vec![(Code::ArgumentCount, (1, 27)), (Code::Mismatch, (1, 49))],
        ),
        (
            "fn f(b: Box<i64>) { print(h(b.two<i64, bool>(1))) }",
            vec![
                (Code::ArgumentCount, (1, 27)),
                (Code::ArgumentCount, (1, 29)),
            ],
        ),
        // An array type is no name, so it cannot join a comparison.
        (
            "fn f() { h(two<[i64], [bool]>([1])) }",
            vec![
                (Code::ArgumentCount, (1, 10)),
                (Code::ArgumentCount, (1, 12)),
            ],
        ),
        // A name that is a class names a type, even when a local takes its spelling.
        (
            "fn f() {\n    let C = 0\n    h(two<C, C>(1, C))\n}",
            vec![
                (Code::ArgumentCount, (3, 5)),
                (Code::Mismatch, (3, 17)),
                (Code::Mismatch, (3, 20)),
            ],
        ),
        (
            "fn f() {\n    let C = 0\n    h(three<C, bool, C>(1, true, C))\n}",
            vec![
                (Code::ArgumentCount, (3, 5)),
                (Code::Mismatch, (3, 25)),
                (Code::Mismatch, (3, 34)),
            ],
        ),
    ] {
        codes(&format!("{line}\n{decls}"), &expected);
    }
}

/// Comparisons misread as a call take the commas of the argument list they sit in, which then
/// has its count of arguments not reported: a function's, a variant's, a method's or a class's,
/// and wherever operators put the comparison in its argument. A list around that one, or around
/// a block that holds the comparison, still has its count reported.
#[test]
fn a_misread_comparison_should_hide_only_the_count_of_its_own_list() {
    let decls = MISREAD_DECLS;
    let misread = |col| (Code::TypeArguments, (1, col));
    let count = (Code::ArgumentCount, (1, 40));
    for (line, expected) in [
        (
            "fn f(a: i64, b: i64, c: i64, d: i64) -> E { E.A(a < b, c > (d)) }",
            vec![misread(49)],
        ),
        (
            "fn f(k: K, a: i64, b: i64, c: i64, d: i64) { k.m(a < b, c > (d)) }",
            vec![misread(50)],
        ),
        (
            "fn f(a: i64, b: i64, c: i64, d: i64) { g(1, { h(a < b, c > (d))\n 2 }) }",
            vec![count, misread(49)],
        ),
        (
            "fn f(a: i64, b: i64, c: i64, d: i64) { g(1, 2, h(a < b, c > (d))) }",
            vec![count, misread(50)],
        ),
    ] {
        codes(&format!("{line}\n{decls}"), &expected);
    }
    // Each row and the row its help corrects, which checks clean.
    let head = "fn f(a: i64, b: i64, c: i64, d: i64, x: bool?) -> C {\n    ";
    let body = |call: &str| {
        // A call of `p` is a statement before the `C` the function returns.
        let tail = if call.starts_with('p') {
            "\n    C(x: true, y: true)"
        } else {
            ""
        };
        format!("{head}{call}{tail}\n}}\n{decls}")
    };
    for (misread, corrected) in [
        ("p(true && a < b, c > (d))", "p(true && (a < b), c > (d))"),
        ("p(1 + a < b, c > (d))", "p((1 + a < b), c > (d))"),
        ("p(-a < b, c > (d))", "p((-a < b), c > (d))"),
        (
            "p(!(a == 1) == a < b, c > (d))",
            "p(!(a == 1) == (a < b), c > (d))",
        ),
        ("p(x ?? a < b, c > (d))", "p(x ?? (a < b), c > (d))"),
        ("p(0 < a < b, c > (d))", "p((0 < a < b), c > (d))"),
        (
            "p(1 + a < b, c > (d) && true)",
            "p((1 + a < b), c > (d) && true)",
        ),
        ("C(x: a < b, c > (d))", "C(x: (a < b), y: c > (d))"),
    ] {
        let col = misread
            .find("a < b")
            .expect("the row should compare `a < b`")
            + 5;
        codes(&body(misread), &[(Code::TypeArguments, (2, col))]);
        clean(&body(corrected));
    }
}

#[test]
fn values_of_parameter_types_should_have_no_operators() {
    with_prelude();
    let lacks = |at| vec![(Code::ParamLacks, at)];
    for (src, expected) in [
        ("fn f<T>(a: T, b: T) -> bool { a < b }", lacks((1, 31))),
        ("fn f<T>(a: T, b: T) -> bool { a == b }", lacks((1, 31))),
        ("fn f<T>(a: T, b: T) -> bool { a != b }", lacks((1, 31))),
        ("fn f<T>(a: T, b: T) -> bool { a + b }", lacks((1, 31))),
        ("fn f<T>(a: T, b: T) -> bool { -a }", lacks((1, 32))),
        ("fn f<T>(a: T, b: T) -> bool { [a] == [b] }", lacks((1, 31))),
        (
            "fn f<T>(a: T, b: i64) -> bool { b < a }",
            vec![(Code::CannotCompare, (1, 33))],
        ),
        (
            "fn f<T>(xs: [T], a: T) -> bool { xs.contains(a) }",
            vec![(Code::NotConform, (1, 34))],
        ),
        (
            "fn f<T>(a: T, b: T) -> i64 { a.len() }",
            vec![(Code::NoMember, (1, 32))],
        ),
        (
            "fn f<T>(a: T, b: T) -> i64 { a.x }",
            vec![(Code::NoMember, (1, 32))],
        ),
        // Only the comparison is reported: `b` is still a `bool`.
        (
            "fn f<T>(a: T) -> T {\n    let b = a < a\n    if b { return a }\n    a\n}",
            lacks((2, 13)),
        ),
        // A type parameter is found before a class of its name.
        (
            "fn f<Point>(x: Point) -> i64 { x.x }",
            vec![(Code::NoMember, (1, 34))],
        ),
    ] {
        codes(&with_decls(src), &expected);
    }
}

#[test]
fn main_should_take_no_type_parameters() {
    let src = "fn main<T>() {}";
    let d = diagnostic(src, Code::MainSignature, (1, 8, "<T>"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(1, 8, "<T>", String::new())])]);
    fix_removes_its_code(src, &d);
    // The fix would leave `T` naming nothing.
    let src = "fn main<T>() { let x: T? = None }";
    let d = diagnostic(src, Code::MainSignature, (1, 8, "<T>"), &[]);
    assert_eq!(d.fixes(), []);
    // A string or a comment that holds the name does not use it.
    let src = "fn main<T>() {\n    print(\"T\") // T\n}";
    let d = diagnostic(src, Code::MainSignature, (1, 8, "<T>"), &[]);
    assert_eq!(fixes(src, &d), [(true, vec![(1, 8, "<T>", String::new())])]);
}

#[test]
fn type_parameter_names_should_not_clash() {
    for (src, expected) in [
        ("fn f<i64>() {}", vec![(Code::BuiltInName, (1, 6))]),
        ("fn f<T, T>() {}", vec![(Code::DefinedTwice, (1, 9))]),
        (
            "struct Holder<T> {\n    value: T\n    fn get<T>(self) -> T { self.value }\n}",
            vec![(Code::DefinedTwice, (3, 12))],
        ),
        // A reported parameter binds to nothing at a call, and is not reported again there.
        (
            "fn f<T, T>(x: T) -> T { x }\nfn g() {\n    print(f(1))\n}",
            vec![(Code::DefinedTwice, (1, 9))],
        ),
        (
            "fn f<i64, T>(x: T) -> T { x }\nfn g() {\n    print(f(1))\n}",
            vec![(Code::BuiltInName, (1, 6))],
        ),
        (
            "struct Box<T> {\n    v: T\n    fn m<T>(self, x: T) -> T { x }\n}\nfn g(b: Box<i64>) {\n    print(b.m(2))\n}",
            vec![(Code::DefinedTwice, (3, 10))],
        ),
        (
            "struct Box<T, T> {\n    v: T\n}\nfn g() {\n    print(Box(v: 1).v)\n}",
            vec![(Code::DefinedTwice, (1, 15))],
        ),
        (
            "enum E<T, T> {\n    A(T)\n}\nfn g() {\n    let e = E.A(1)\n}",
            vec![(Code::DefinedTwice, (1, 11))],
        ),
        // One that is not reported still is.
        (
            "fn f<i64, T>() -> [T] { [] }\nfn g() {\n    print(f().len())\n}",
            vec![(Code::BuiltInName, (1, 6)), (Code::CannotInfer, (3, 11))],
        ),
    ] {
        codes(&format!("{src}\nfn main() {{}}"), &expected);
    }
    // A class's parameters are out of scope after it, here with no function after the class to
    // reset the scope.
    codes(
        "fn main() {}\nstruct C<T> {\n    x: T\n}\nconst N: T = 1",
        &[(Code::UnknownType, (5, 10))],
    );
}

/// Which generic enums can be built depends on which of their arguments can: `Two<Expr>` only
/// if `Expr` can, and `Nest<T>` needs a `Nest<[T]>`, which needs what it does.
#[test]
fn generic_enums_should_be_built_only_from_arguments_that_can_be() {
    for (src, expected) in [
        (
            "enum Two<T> { Both(T, T) }\nenum Expr { Pair(Two<Expr>) }",
            vec![(Code::NeverConstructed, (2, 6))],
        ),
        (
            "enum Two<T> { Both(T, T) }\nenum Expr {\n    Lit(i64)\n    Pair(Two<Expr>)\n}",
            vec![],
        ),
        (
            "enum Nest<T> { A(Nest<[T]>) }",
            vec![(Code::NeverConstructed, (1, 6))],
        ),
        // `Ignore<Bad>` can be built, so `E` does not need a `Bad` and is reported on its own.
        (
            "enum Ignore<T> { A }\nenum Bad { A(Bad) }\nenum E { A(E, Ignore<Bad>) }",
            vec![
                (Code::NeverConstructed, (2, 6)),
                (Code::NeverConstructed, (3, 6)),
            ],
        ),
        // An argument a declaration ignores need not be buildable, and one that becomes
        // buildable later changes which application a field holds.
        (
            "enum Opt<T> {\n    No\n    Yes(T)\n}\nenum List {\n    Cons(i64, Opt<List>)\n}",
            vec![],
        ),
        ("enum Ignore<T> { A }\nenum E { A(Ignore<E>) }", vec![]),
        // Building `E` counts the field that consulted it twice as buildable once.
        (
            "enum E { A(i64) }\nenum Two<T, U> { A(T, U) }\nenum Bad { A(Two<E, E>, Bad) }",
            vec![(Code::NeverConstructed, (3, 6))],
        ),
        (
            "enum Pair<T> { P(T, T) }\nenum Tree {\n    Leaf\n    Node(Pair<Tree>)\n}",
            vec![],
        ),
        (
            "enum Ignore<T> { A }\nenum Bad { A(Bad) }\nenum Good { A(Ignore<Bad>) }",
            vec![(Code::NeverConstructed, (2, 6))],
        ),
    ] {
        codes(&format!("{src}\nfn main() {{}}"), &expected);
    }
}

/// A key requested after `run` ends is built like keys in `run`.
/// Structs that need it are reported like other structs.
#[test]
fn generic_keys_found_after_the_fixed_point_should_be_built_before_they_are_read() {
    for (src, expected) in [
        // `needs` adds the key `C<X, N>` after `run`, with `X` built late. That key is built.
        // So the chain skips `N.c`, reports `N` through `N.w`, and does not stop at `C`.
        (
            "struct Y {\n}\nstruct X {\n    y: Y\n}\nstruct C<A, B> {\n    y: Y\n}\nstruct W<T> {\n    t: T\n}\nstruct N {\n    c: C<X, N>\n    w: W<N>\n}",
            vec![(Code::NeverConstructed, (12, 8))],
        ),
        // The flags of this key changed after its field was found buildable. The chain asks
        // for `C<X, N>` with `X` built, but `run` interned only `C<X, N>` with `X` not built.
        (
            "struct Y {\n}\nstruct X {\n    y: Y\n}\nstruct C<A, B> {\n}\nstruct W<T> {\n    c: C<X, T>\n    t: T\n}\nstruct N {\n    w: W<N>\n}",
            vec![(Code::NeverConstructed, (12, 8))],
        ),
        // `U` needs nothing but itself once `C<X, Bad>` is known to be built. A late key that
        // stays unbuilt makes `U` seem to need `Bad`, and then `U` is not reported.
        (
            "struct Y {\n}\nstruct X {\n    y: Y\n}\nstruct C<A, B> {\n    y: Y\n}\nstruct W<T> {\n    t: T\n}\nstruct Bad {\n    w: W<Bad>\n}\nstruct U {\n    c: C<X, Bad>\n    w: W<U>\n}",
            vec![
                (Code::NeverConstructed, (12, 8)),
                (Code::NeverConstructed, (15, 8)),
            ],
        ),
        // The two programs of issue 178, in which only `K3` and only `K5` cannot be built.
        (
            "struct P {\n}\nstruct Q {\n}\nstruct K0<T0> {\n    f1: K2<K1<P, Q>, K2<[T0], T0>>\n}\nstruct K1<T0, T1> {\n}\nstruct K2<T0, T1> {\n}\nstruct K3<T0, T1> {\n    f1: K4<K3<T1, K0<T0>>, K1<Q, [T0]>>\n}\nstruct K4<T0, T1> {\n    f0: K1<K1<K3<T1, P>, K0<Q>>, K3<T1, T1>>\n    f1: T0\n}",
            vec![(Code::NeverConstructed, (12, 8))],
        ),
        (
            "struct P {\n}\nstruct Q {\n}\nstruct K0 {\n}\nstruct K1<T0, T1, T2> {\n}\nstruct K2<T0, T1, T2> {\n    f0: K1<K3<[T1], T2>, K1<K1<T2, T2, T0>, i64, T0>, [K3<T1, T0>]>\n}\nenum K3<T0, T1> {\n}\nstruct K4<T0, T1> {\n    f0: T0\n}\nstruct K5<T0> {\n    f0: K2<K4<K1<P, P, T0>, K0>, K5<i64>, K1<[Q], [i64], [Q]>>\n    f1: K4<K5<K0>, K1<K3<T0, T0>, [P], K0>>\n}",
            vec![
                (Code::EmptyEnum, (12, 6)),
                (Code::NeverConstructed, (17, 8)),
            ],
        ),
    ] {
        codes(&format!("{src}\nfn main() {{}}"), &expected);
    }
}

/// A field that cannot be built yet is scanned again only once a key it consulted is built, so
/// an enum of `n` fields, each of an enum built later or of a class wrapping one, costs a few
/// scans per field.
#[test]
fn the_can_be_built_fixed_point_should_scan_linearly() {
    let scans = |n: usize, wrap: &str| {
        let names: Vec<String> = (0..n).map(|i| format!("E{i}")).collect();
        let fields: Vec<String> = names.iter().map(|name| wrap.replace('_', name)).collect();
        let src = format!(
            "struct Box<T> {{\n    v: T\n}}\nenum {} {{ A(i64) }}\nenum Root {{ A({}) }}\nfn main() {{}}",
            names.join(" { A(i64) }\nenum "),
            fields.join(", ")
        );
        crate::check::enums::SCANS.set(0);
        clean(&src);
        crate::check::enums::SCANS.get()
    };
    for wrap in ["_", "Box<_>"] {
        assert_near_linear(scans(4, wrap), scans(8, wrap), scans(12, wrap));
    }
}

/// The text of `P` and the chain `A0 = P<i64, i64>` to `An = P<An-1, An-1>`. These are `n + 1`
/// types that name each other twice. A walk that follows every path through `An` reads 2^n of them.
fn alias_chain(p: &str, n: usize) -> String {
    let links = (1..=n)
        .map(|i| format!("type A{i} = P<A{}, A{}>\n", i - 1, i - 1))
        .collect::<Vec<_>>()
        .concat();
    format!("{p}\ntype A0 = P<i64, i64>\n{links}")
}

const CLASS_P: &str = "struct P<A, B> {\n    a: A\n    b: B\n}";
const ENUM_P: &str = "enum P<A, B> {\n    X(A)\n    Y(B)\n}";

/// The chain `B0<T> = P<T, T>` to `Bn<T> = P<Bn-1<T>, Bn-1<T>>`, with a parameter at the leaves.
fn parameter_chain(p: &str, n: usize) -> String {
    let links = (1..=n)
        .map(|i| format!("type B{i}<T> = P<B{}<T>, B{}<T>>\n", i - 1, i - 1))
        .collect::<Vec<_>>()
        .concat();
    format!("{p}\ntype B0<T> = P<T, T>\n{links}")
}

/// Each type walk of the checker visits each distinct type of its unit once. So the steps for
/// a chain of `n` aliases grow in step with `n`. A walk that follows every path through a type
/// visits the last alias 2^n times. The sizes are 4, 8 and 12. At the old walks the steps of
/// "enum payload" are 139, 2059 and 32779, so a failure is clear. A size of 24 takes minutes in a
/// debug build. Each row has a walk that alone breaks the growth when it follows every path.
/// The walks are `Buildable::buildable` in "class field" (`run`) and in "E0027 leaf" (`deps` and
/// `needs`), and `Buildable::reached` in "E0027 chain". They are also `holds` in "W0011 on an
/// array", and `inline_enums` and `names_itself` in "generic enum payload". `named` and
/// `holds_table` break every row whose chain is in a field or a payload. The row "wrapper chain"
/// breaks `holds_table` alone and "wrapper chain under W0011" breaks `holds` alone, as each
/// unwraps before it looks up.
#[test]
fn declaration_type_walks_should_visit_each_distinct_type_once() {
    type Program = fn(usize) -> String;
    let rows: [(&str, Program); 12] = [
        ("enum payload", |n| {
            alias_chain(ENUM_P, n) + &format!("enum E {{\n    V(A{n})\n    W\n}}\nfn main() {{}}")
        }),
        ("class field", |n| {
            alias_chain(CLASS_P, n) + &format!("struct C {{\n    v: A{n}\n}}\nfn main() {{}}")
        }),
        ("optional class field", |n| {
            alias_chain(CLASS_P, n) + &format!("struct C {{\n    v: A{n}?\n}}\nfn main() {{}}")
        }),
        ("array payload", |n| {
            alias_chain(ENUM_P, n) + &format!("enum E {{\n    V([A{n}])\n    W\n}}\nfn main() {{}}")
        }),
        ("generic argument", |n| {
            alias_chain(ENUM_P, n)
                + &format!(
                    "struct W<T> {{\n    t: T?\n}}\nenum E {{\n    V(W<A{n}>)\n    U\n}}\nfn main() {{}}"
                )
        }),
        ("parameter at the leaves", |n| {
            parameter_chain(CLASS_P, n)
                + &format!(
                    "struct C<T> {{\n    v: B{n}<T>\n}}\nstruct D {{\n    c: C<D>?\n}}\nfn main() {{}}"
                )
        }),
        ("generic enum payload", |n| {
            parameter_chain(ENUM_P, n)
                + &format!("enum C<T> {{\n    V(B{n}<T>)\n    W\n}}\nfn main() {{}}")
        }),
        ("W0011 on an array", |n| {
            let eq = "extend<A: Eq, B: Eq> P<A, B>: Eq {\n    fn eq(self, other: P<A, B>) -> bool {\n        false\n    }\n}\n";
            alias_chain(ENUM_P, n)
                + eq
                + &format!(
                    "fn h(x: [A{n}], y: [A{n}]) -> bool {{\n    let mut i = 0\n    while x == y {{\n        i = i + 1\n    }}\n    i > 0\n}}\nfn main() {{}}"
                )
        }),
        ("E0027 leaf", |n| {
            let chain = alias_chain(CLASS_P, n).replace("P<i64, i64>", "P<Bad, Bad>");
            format!(
                "enum Bad {{\n    V(Bad)\n}}\n{chain}struct C {{\n    v: A{n}\n}}\nfn main() {{}}"
            )
        }),
        ("E0027 chain", |n| {
            alias_chain(CLASS_P, n) + &format!("struct C {{\n    v: P<C, A{n}>\n}}\nfn main() {{}}")
        }),
        // `Ln` is `n` arrays of `i64` and `Rn` is `P<Rn-1, Ln>`. `n` types share the wrapper chain
        // of `Ln`. So a walk that unwraps each use of it again does work in step with `n * n`.
        ("wrapper chain", |n| {
            let links = (1..=n)
                .map(|i| {
                    format!(
                        "type L{i} = [L{}]\ntype R{i} = P<R{}, L{i}>\n",
                        i - 1,
                        i - 1
                    )
                })
                .collect::<Vec<_>>()
                .concat();
            format!(
                "{CLASS_P}\ntype L0 = i64\ntype R0 = i64\n{links}struct C {{\n    v: R{n}\n}}\nfn main() {{}}"
            )
        }),
        // The same chains with `==` on arrays of `Rn`, so that `holds` reads the chain too.
        ("wrapper chain under W0011", |n| {
            let eq = "extend<A: Eq, B: Eq> P<A, B>: Eq {\n    fn eq(self, other: P<A, B>) -> bool {\n        false\n    }\n}\n";
            let links = (1..=n)
                .map(|i| {
                    format!(
                        "type L{i} = [L{}]\ntype R{i} = P<R{}, L{i}>\n",
                        i - 1,
                        i - 1
                    )
                })
                .collect::<Vec<_>>()
                .concat();
            format!(
                "{ENUM_P}\n{eq}type L0 = i64\ntype R0 = i64\n{links}fn h(x: [R{n}], y: [R{n}]) -> bool {{\n    let mut i = 0\n    while x == y {{\n        i = i + 1\n    }}\n    i > 0\n}}\nfn main() {{}}"
            )
        }),
    ];
    let steps = |program: Program, n: usize| {
        crate::check::enums::TYPE_WALK_STEPS.set(0);
        let src = program(n);
        // The rows with a diagnostic read the count too: a program with an error or a warning
        // still runs every walk.
        diags(&src);
        crate::check::enums::TYPE_WALK_STEPS.get()
    };
    for (row, program) in rows {
        assert_near_linear_for(
            &format!("{row}: "),
            steps(program, 4),
            steps(program, 8),
            steps(program, 12),
        );
    }
}

/// The enum `Bad` has a payload of its own type, so no value of it exists. The class `C` holds
/// `A4`, a chain of aliases of `P<Bad, Bad>`. Only `Bad` gets the error, at its name: the chain
/// of aliases adds no other declaration to what `C` needs.
#[test]
fn never_constructed_should_be_reported_through_an_alias_chain() {
    let src = alias_chain(CLASS_P, 4).replace("P<i64, i64>", "P<Bad, Bad>");
    codes(
        &format!("enum Bad {{\n    V(Bad)\n}}\n{src}struct C {{\n    v: A4\n}}\nfn main() {{}}"),
        &[(Code::NeverConstructed, (1, 6))],
    );
}

/// `C` needs `Bad` only through `W<Bad>`, an application that can be built whatever its argument
/// is. So `W<Bad>` adds no `Bad` to what `E` needs, and `E`, which needs only itself, is reported
/// as well as `Bad`.
#[test]
fn never_constructed_should_ignore_arguments_of_an_application_that_can_be_built() {
    codes(
        "enum Bad {\n    V(Bad)\n}\nstruct W<A> {\n    x: i64\n}\nenum E {\n    V(W<Bad>, E)\n}\nfn main() {}",
        &[
            (Code::NeverConstructed, (1, 6)),
            (Code::NeverConstructed, (7, 6)),
        ],
    );
}

/// The array `[A4]` holds no class and no poison type. So `x == y` in a `while` that no statement
/// changes gets W0011 at the condition. `judge_unused` keeps the two warnings for the enum that
/// nothing builds and the function that nothing calls.
#[test]
fn an_unchanged_condition_should_be_reported_on_an_alias_chain_array() {
    judge_unused();
    let eq = "extend<A: Eq, B: Eq> P<A, B>: Eq {\n    fn eq(self, other: P<A, B>) -> bool {\n        false\n    }\n}\n";
    let src = alias_chain(ENUM_P, 4)
        + eq
        + "fn h(x: [A4], y: [A4]) -> bool {\n    let mut i = 0\n    while x == y {\n        i = i + 1\n    }\n    i > 0\n}\nfn main() {}";
    codes(
        &src,
        &[
            (Code::UnusedItem, (1, 6)),
            (Code::UnusedItem, (15, 4)),
            (Code::UnchangedLoopCondition, (17, 11)),
        ],
    );
}

/// A list after a name that takes none is reported at the list in every expression form, and
/// one after a value at the value.
#[test]
fn type_arguments_in_expressions_should_be_reported_at_the_list() {
    let arguments = |at| vec![(Code::TypeArguments, at)];
    for (src, expected) in [
        ("fn g() { print<i64>(1) }", arguments((1, 15))),
        (
            "fn g(xs: [i64]) -> i64 { xs.len<i64>() }",
            arguments((1, 32)),
        ),
        (
            "fn g(xs: [i64]) -> i64 { xs<i64>.len() }",
            arguments((1, 26)),
        ),
        ("fn g(p: Point) -> i64 { p<i64>.x }", arguments((1, 25))),
        (
            "fn h() -> i64 { 1 }\nfn g() -> i64 { h<i64>() }",
            arguments((2, 18)),
        ),
        (
            "const N = 1\nfn g(a: i64) -> bool { N<a>(1) }",
            arguments((2, 24)),
        ),
        (
            "struct K {\n    fn m(self) -> i64 { 1 }\n}\nfn g(k: K) -> i64 { k.m<i64>() }",
            arguments((4, 24)),
        ),
        ("enum E { A }\nfn g() -> E { E<i64>.A }", arguments((2, 16))),
        ("fn g(x: i64) -> f64 { f64<i64>(x) }", arguments((1, 26))),
        (
            "fn g() -> f64 { math.sqrt<f64>(2.0) }",
            vec![(Code::MathIdiom, (1, 17)), (Code::TypeArguments, (1, 26))],
        ),
        (
            "fn g(b: bool) { b.m<i64>() }",
            vec![(Code::NoMember, (1, 19))],
        ),
        (
            "fn g(p: Point) { p.m<i64>() }",
            vec![(Code::NoMember, (1, 20))],
        ),
        (
            "fn g() { zz<i64>(1) }",
            vec![(Code::FunctionNotFound, (1, 10))],
        ),
        (
            "fn g() { zz.m<i64>() }",
            vec![(Code::BindingNotFound, (1, 10))],
        ),
        ("fn g() -> i64 { \"s\".len<i64>() }", arguments((1, 24))),
        (
            "fn g(xs: [i64]) -> i64 { xs<i64>.len<i64>() }",
            arguments((1, 26)),
        ),
        (
            "fn g() -> i64 { Point<i64>.x }",
            vec![(Code::TypeAsValue, (1, 17)), (Code::TypeArguments, (1, 22))],
        ),
        (
            "enum E { A }\nfn g() { E<i64>() }",
            vec![(Code::TypeAsValue, (2, 10)), (Code::TypeArguments, (2, 11))],
        ),
        (
            "enum E { A(i64) }\nfn g() -> E { E.A<i64>(1) }",
            arguments((2, 18)),
        ),
        (
            "enum E {\n    A\n    fn m(self) -> i64 { 1 }\n}\nfn g() -> i64 { E<i64>.m<i64>() }",
            vec![
                (Code::TypeArguments, (5, 18)),
                (Code::MemberKind, (5, 24)),
                (Code::TypeArguments, (5, 25)),
            ],
        ),
        (
            "enum E {\n    A\n    fn m(self) -> i64 { 1 }\n}\nfn g(e: E) -> i64 { e.m<i64>() }",
            arguments((5, 24)),
        ),
        (
            "enum E {\n    A\n    fn m(self) -> i64 { 1 }\n}\nfn g() -> i64 { E.m<i64>() }",
            vec![(Code::MemberKind, (5, 19)), (Code::TypeArguments, (5, 20))],
        ),
    ] {
        codes(&with_decls(src), &expected);
    }
}

/// A member the receiver does not have is reported alone, and so is a path's receiver that is
/// no idiom: no list is reported after either.
#[test]
fn an_unknown_member_should_be_reported_alone() {
    for (src, expected) in [
        (
            "fn g() { [1].what<i64>() }",
            vec![(Code::NoMember, (1, 14))],
        ),
        (
            "fn g() { \"s\".what<i64>() }",
            vec![(Code::NoMember, (1, 14))],
        ),
        ("fn g() { 1.what<i64>() }", vec![(Code::NoMember, (1, 12))]),
        (
            "enum E { A }\nfn g() { E.nope<i64>() }",
            vec![(Code::UnknownVariant, (2, 12))],
        ),
        (
            "fn g() { math.nope<f64>(1.0) }",
            vec![(Code::BindingNotFound, (1, 10))],
        ),
        (
            "fn g() { f64.nope<f64>(1.0) }",
            vec![(Code::TypeAsValue, (1, 10))],
        ),
        (
            "fn g() { i64.abs<i64>(1) }",
            vec![(Code::TypeAsValue, (1, 10))],
        ),
    ] {
        codes(&with_decls(src), &expected);
    }
}

/// The generic declarations the inference rows call, after `DECLS`.
const GENERIC: &str = "fn id<T>(x: T) -> T { x }\nfn first<T>(xs: [T]) -> T? {\n    if xs.len() == 0 { return None }\n    xs[0]\n}\nfn pair<T>(a: T, b: T) -> [T] { [a, b] }\nfn opt<T>(x: T?) -> T? { x }\nfn wrap<T>(x: T) -> [T] { [x] }\nfn make<T>() -> [T] { [] }\nfn make_ints() -> [i64] { [1] }\nfn fill<T>(xs: [T], s: Stack<T>) {}\nfn take<U>(x: U, n: i64) {}\nstruct Pile<T> {\n    top: Cell<T>?\n    fn push(mut self, x: T) { self.top = Cell(value: x, next: self.top) }\n}\nstruct Box<T> {\n    v: T\n    fn map_all<U>(self, u: U) -> [U] { [u] }\n    fn make<U>(self) -> [U] { [] }\n}\nenum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}\nenum Opt2<T> {\n    S(T)\n    N\n}\nenum Wrap<T> { W(T) }\nenum E<T> {\n    A(T)\n    fn map<U>(self, u: U) -> [U] { [u] }\n}";

/// `line` on line 1, then `GENERIC` and `DECLS`.
pub(super) fn with_generics(line: &str) -> String {
    format!("{line}\n{GENERIC}\n{DECLS}")
}

/// The type arguments of the first call of `callee` in `src`'s `tir`, before `mono`, then the
/// call's type, each as a program writes it. `callee` names a function (`Box.map_all` for a
/// method), or a class or an enum, whose construction's arguments are its type's.
fn call_types(src: &str, callee: &str) -> Vec<String> {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("a program without diagnostics should have a tir");
    let mut exprs = Vec::new();
    for function in &program.functions {
        function.body.exprs(&mut exprs);
    }
    let call = exprs.into_iter().find_map(|e| {
        let (name, types) = match (&e.kind, e.ty.kind()) {
            (tir::ExprKind::Call { func, types, .. }, _) => {
                (&program.functions[func.0].name, *types)
            }
            (tir::ExprKind::Struct { .. }, TypeKind::Struct(id, args)) => {
                (&program.structs[id.0].name, args)
            }
            (tir::ExprKind::Variant { .. }, TypeKind::Enum(id, args)) => {
                (&program.enums[id.0].name, args)
            }
            _ => return None,
        };
        (name == callee).then_some((types, e.ty))
    });
    let (types, ty) = call.unwrap_or_else(|| panic!("`{callee}` should be called in {src}"));
    let mut names: Vec<_> = types.get().iter().map(|&t| program.type_name(t)).collect();
    names.push(program.type_name(ty));
    names
}

/// Each row's `callee` is called with the type arguments and type after it (see `call_types`).
pub(super) fn infers(rows: &[(&str, &str, &[&str])]) {
    for &(line, callee, expected) in rows {
        assert_eq!(call_types(&with_generics(line), callee), expected, "{line}");
    }
}

/// Arguments and a method's receiver bind the callee's type parameters, or written type
/// arguments give them; the result's type is the return type with them substituted.
#[test]
fn arguments_should_bind_type_parameters() {
    infers(&[
        (
            "fn g() -> i64? { first([3, 9, 2]) }",
            "first",
            &["i64", "i64?"],
        ),
        (
            "fn g() {\n    let x = first([3, 9, 2])\n}",
            "first",
            &["i64", "i64?"],
        ),
        (
            "fn g() -> string? { first<string>([]) }",
            "first",
            &["string", "string?"],
        ),
        (
            "fn g(x: [string]) -> string? { first(x) }",
            "first",
            &["string", "string?"],
        ),
        (
            "fn g() -> Cell<i64> { Cell(value: 1, next: None) }",
            "Cell",
            &["i64", "Cell<i64>"],
        ),
        (
            "fn g() -> Stack<i64> { Stack<i64>(top: None) }",
            "Stack",
            &["i64", "Stack<i64>"],
        ),
        // `Pile.push` builds a `Cell<T>` of its own parameter.
        ("fn g() {}", "Cell", &["T", "Cell<T>"]),
        (
            "fn g(mut s: Pile<string>) { s.push(\"a\") }",
            "Pile.push",
            &["string", "unit"],
        ),
        (
            "fn g() -> [string] { Box(v: 1).map_all(\"a\") }",
            "Box.map_all",
            &["i64", "string", "[string]"],
        ),
        (
            "fn g() -> [f64] { Box(v: 1).map_all<f64>(2.5) }",
            "Box.map_all",
            &["i64", "f64", "[f64]"],
        ),
        (
            "fn g() -> [string] { E.A(1).map(\"a\") }",
            "E.map",
            &["i64", "string", "[string]"],
        ),
        (
            "fn g() -> Tree<i64> { Tree.Node(Tree.Leaf, 5, Tree.Leaf) }",
            "Tree",
            &["i64", "Tree<i64>"],
        ),
        (
            "fn g() -> Tree<i64> { Tree<i64>.Leaf }",
            "Tree",
            &["i64", "Tree<i64>"],
        ),
        (
            "enum Ignore<T> { A }\nenum F { A(Ignore<F>) }\nfn g() -> F { F.A(Ignore.A) }",
            "Ignore",
            &["F", "Ignore<F>"],
        ),
        // Written type arguments follow the receiver's.
        (
            "struct Duo<T> {\n    v: T\n    fn both<A, B>(self, a: A, b: B) -> B { b }\n}\nfn g() -> string { Duo(v: true).both<i64, string>(1, \"s\") }",
            "Duo.both",
            &["bool", "i64", "string", "string"],
        ),
        // A type argument that names no parameter must be the argument's.
        (
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn snd<T>(t: Two<T, i64>) -> T { t.a }\nfn g(t: Two<string, i64>) -> string { snd(t) }",
            "snd",
            &["string", "string"],
        ),
        (
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn g() {\n    let t = Two(a: 1, b: \"s\")\n}",
            "Two",
            &["i64", "string", "Two<i64, string>"],
        ),
        (
            "enum Lab<T> { P(x: T, y: T) }\nfn g() {\n    let p = Lab.P(x: 1, y: 2)\n}",
            "Lab",
            &["i64", "Lab<i64>"],
        ),
    ]);
}

/// The expected type binds what no other argument does.
#[test]
fn the_expected_type_should_bind_the_rest() {
    infers(&[
        (
            "fn g() {\n    let s: Stack<string> = Stack(top: None)\n}",
            "Stack",
            &["string", "Stack<string>"],
        ),
        (
            "fn g() {\n    let t: Tree<string> = Tree.Leaf\n}",
            "Tree",
            &["string", "Tree<string>"],
        ),
        ("fn g() {\n    let x: f64 = id(1)\n}", "id", &["f64", "f64"]),
        (
            "fn g() {\n    let xs: [i64] = id(make())\n}",
            "make",
            &["i64", "[i64]"],
        ),
        // What of the return type meets the expected type binds, each part on its own.
        (
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn two<A, B>(x: A, y: B) -> Two<A, B> { Two(a: x, b: y) }\nfn g() {\n    let x: Two<f64, [i64]> = two(1, [])\n}",
            "two",
            &["f64", "[i64]", "Two<f64, [i64]>"],
        ),
    ]);
}

/// An optional expected type binds a type parameter whole only for an argument that waits
/// for it. Else it binds the payload: `y ?? id(2)` gives the `P` that `y ?? 2` gives.
#[test]
fn an_optional_expected_type_should_bind_the_payload_unless_an_argument_waits() {
    infers(&[
        (
            "fn g() {\n    let x: i64? = id(5)\n}",
            "id",
            &["i64", "i64"],
        ),
        ("fn g(y: i64?) -> i64 { y ?? id(2) }", "id", &["i64", "i64"]),
        (
            "fn g(y: i64?, c: bool) -> i64 { y ?? (if c { id(2) } else { 3 }) }",
            "id",
            &["i64", "i64"],
        ),
        (
            "fn g(y: i64?) -> i64? { y ?? id(None) }",
            "id",
            &["i64?", "i64?"],
        ),
        (
            "fn pick<T>(a: T, b: T) -> T { a }\nfn g(y: i64?) -> i64? { y ?? pick(5, None) }",
            "pick",
            &["i64?", "i64?"],
        ),
    ]);
}

/// A generic call whose arguments cannot bind one of its type parameters needs its context,
/// whatever its arguments are: the context of an outer generic call fixes the parameter.
#[test]
fn a_call_whose_arguments_cannot_bind_a_parameter_should_wait_for_context() {
    let pair = "struct Tag<T, U> {\n    a: T\n}\n";
    let bag = "struct Bag<T> {\n    v: T\n    fn conv<U>(self, n: i64) -> [U] { [] }\n}\n";
    infers(&[
        // A function whose return type alone names a parameter.
        (
            "fn conv<T, U>(x: T) -> [U] { [] }\nfn g() {\n    let r: [string] = id(conv(1))\n}",
            "conv",
            &["i64", "string", "[string]"],
        ),
        // A class whose fields leave a parameter unnamed.
        (
            &format!("{pair}fn g() {{\n    let r: Tag<i64, string> = id(Tag(a: 1))\n}}"),
            "Tag",
            &["i64", "string", "Tag<i64, string>"],
        ),
        // A method names its owner's parameters through its receiver, not its own.
        (
            &format!("{bag}fn g(b: Bag<i64>) {{\n    let r: [string] = id(b.conv(1))\n}}"),
            "Bag.conv",
            &["i64", "string", "[string]"],
        ),
        // A variant of a generic enum, which names one of its two parameters.
        (
            "enum R<T, E> {\n    O(T)\n    X(E)\n}\nfn g() {\n    let r: R<i64, string> = id(R.O(1))\n}",
            "R",
            &["i64", "string", "R<i64, string>"],
        ),
    ]);
    clean(&with_decls(
        "enum R<T, E> {\n    O(T)\n    X(E)\n}\nfn g() {\n    let r: R<R<i64, string>, string> = R.O(R.X(\"x\"))\n}",
    ));
}

/// The context of an outer call binds only what the type of the inner call names: a type
/// parameter that no argument and not the type of the call names stays unbound, and is reported
/// at the inner call, not at the outer one.
#[test]
fn an_unnamed_parameter_should_be_reported_at_its_own_call() {
    let keep = "struct Bag<T> {\n    v: T\n    fn keep<U, V>(self, u: U) -> U { u }\n}\n";
    for (src, expected) in [
        (
            "fn f<T, U>(x: T) -> T { x }\nfn g() {\n    let r = id(f(1))\n}".to_string(),
            vec![(Code::CannotInfer, (3, 16))],
        ),
        (
            format!("{keep}fn g(b: Bag<i64>) {{\n    let s = id(b.keep(\"a\"))\n}}"),
            vec![(Code::CannotInfer, (6, 18))],
        ),
        // The duplicate is reported once: the second `T` is a name nothing uses.
        (
            "fn f<T, T>(x: T) -> T { x }\nfn g() {\n    let r = id(f(1))\n}".to_string(),
            vec![(Code::DefinedTwice, (1, 9))],
        ),
        // A parameter that only the return type names is open, but `U` is not: `f` reports it.
        (
            "fn f<T, U, V>(x: T) -> [V] { [] }\nfn g() {\n    let r = id(f(1))\n}".to_string(),
            vec![(Code::CannotInfer, (3, 16))],
        ),
        // A broken name is skipped, so that the other `T`, which only the return type names,
        // still waits for its context.
        (
            "fn f<T, T>(x: i64) -> T { todo }\nfn g() {\n    let r: i64 = id(f(1))\n}".to_string(),
            vec![(Code::DefinedTwice, (1, 9)), (Code::TodoLeft, (1, 27))],
        ),
        // A broken name in a struct, an enum or a built-in name is reported once, at its
        // declaration, and no call waits for it.
        (
            "struct Tag<T, T> {\n    a: T\n}\nfn g() {\n    let r = id(Tag(a: 1))\n}".to_string(),
            vec![(Code::DefinedTwice, (1, 15))],
        ),
        (
            "enum Pick<T, T> {\n    O(T)\n}\nfn g() {\n    let r = id(Pick.O(1))\n}".to_string(),
            vec![(Code::DefinedTwice, (1, 14))],
        ),
        (
            "struct Tag<T, i64> {\n    a: T\n}\nfn g() {\n    let r = id(Tag(a: 1))\n}".to_string(),
            vec![(Code::BuiltInName, (1, 15))],
        ),
    ] {
        codes(&with_generics(&src), &expected);
    }
}

/// A method names its owner's parameters through its receiver, and `Option.Some` is `Some`: an
/// outer call needs no context for either.
#[test]
fn a_call_that_binds_its_parameters_should_not_wait_for_context() {
    clean(&with_generics(
        "struct Bag<T> {\n    v: T\n    fn keep<U>(self, u: U) -> T { self.v }\n}\nfn g(b: Bag<i64>) {\n    let s = id(b.keep(\"a\"))\n}",
    ));
    clean(&with_generics(
        "fn g() {\n    let b = id(Option.Some(1))\n}",
    ));
}

/// The search for the type parameters that a call's parameter types name visits each type once.
/// So it grows with the declaration, not with the square of its type parameters. `call_work`
/// counts the work of the join of the call, which looks at each parameter and its arguments once.
#[test]
fn named_parameters_should_be_found_in_one_walk() {
    let marked = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("x{i}: T{i}")).collect();
        let src = format!(
            "fn id<T>(x: T) -> T {{ x }}\nfn f<{}>({}) -> T0 {{ x0 }}\nfn main() {{\n    let r: i64 = id(f({}))\n}}",
            types.join(", "),
            params.join(", "),
            vec!["1"; n].join(", "),
        );
        call_work(&src)
    };
    assert_near_linear(marked(100), marked(200), marked(300));
    // A type without a parameter is not walked again at each call: the declaration and the
    // number of calls grow together.
    let repeated = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("P{i}")).collect();
        let src = format!(
            "fn id<T>(x: T) -> T {{ x }}\nstruct C<{}> {{}}\nfn f<T>(x: T, c: C<{}>) -> T {{ x }}\nfn g(c: C<{}>) {{\n{}}}\nfn main() {{}}",
            types.join(", "),
            vec!["i64"; n].join(", "),
            vec!["i64"; n].join(", "),
            "    let _ = id(f(1, c))\n".repeat(n),
        );
        call_work(&src)
    };
    assert_near_linear(repeated(100), repeated(200), repeated(300));
    // A call that does not fit its declaration is not walked at all: a function, a method, a
    // class and a variant.
    let src = format!(
        "fn id<T>(x: T) -> T {{ x }}\nfn f<T>(x: T) -> T {{ x }}\nstruct Bag<T> {{\n    v: T\n    fn keep<U>(self, u: U) -> T {{ self.v }}\n}}\nenum Pick<T> {{ O(T) }}\nfn main(b: Bag<i64>) {{\n{}}}",
        "    let r: i64 = id(f())\n    let s: i64 = id(b.keep())\n    let t: Bag<i64> = id(Bag())\n    let u: Pick<i64> = id(Pick.O())\n".repeat(20),
    );
    generic::MARKED.set(0);
    checked(&src);
    assert_eq!(generic::MARKED.get(), 0);
    // `Ok` and `Err`, which the prelude declares, too. Its `extend i64` names its target in a
    // walk of its own, which a program with no call adds as well.
    with_prelude();
    generic::MARKED.set(0);
    checked("fn main() {}");
    let blocks = generic::MARKED.get();
    let src = format!(
        "fn id<T>(x: T) -> T {{ x }}\nfn main() {{\n{}}}",
        "    let r: Result<i64, string> = id(Ok())\n".repeat(20),
    );
    generic::MARKED.set(0);
    checked(&src);
    assert_eq!(generic::MARKED.get(), blocks);
}

/// A call of a method with type parameters of its own, on a local or a field of one, waits for
/// context as a call of a generic function does.
#[test]
fn generic_methods_should_wait_for_context() {
    infers(&[
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(b.make())\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = b.make()\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "struct Holder {\n    b: Box<i64>\n}\nfn g(h: Holder) {\n    let xs: [i64] = id(h.b.make())\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn g(e: E<i64>) {\n    let xs: [[string]] = id(e.map([]))\n}",
            "E.map",
            &["i64", "[string]", "[[string]]"],
        ),
        // `?.` calls the method on the payload, which waits as a plain receiver does.
        (
            "fn g(b: Box<i64>?) {\n    let xs: [i64]? = opt(b?.make())\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        // Any receiver is checked ahead of the call, once: a temporary, a call's result, `self`.
        (
            "fn g() {\n    let xs: [i64] = id(Box(v: 1).make())\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn mk() -> Box<i64> { Box(v: 1) }\nfn g() {\n    let xs: [i64] = id(mk().make())\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "struct Cup<T> {\n    v: T\n    fn make<U>(self) -> [U] { [] }\n    fn all(self) -> [i64] { id(self.make()) }\n}",
            "Cup.make",
            &["T", "i64", "[i64]"],
        ),
        (
            "fn g(b: Box<i64>, c: bool) {\n    let xs: [i64] = id(if c { b.make() } else { [] })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        // Each receiver checked ahead is kept for its own method.
        (
            "fn g(b: Box<i64>, e: E<i64>) {\n    let xs: [[[i64]]] = pair(b.make(), e.map(make()))\n}",
            "E.map",
            &["i64", "[i64]", "[[i64]]"],
        ),
        // A block's value is ranked in the block's scope, which its `let`s are in.
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id({ let n = 1; b.make() })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn g(c: i64) {\n    let xs: [i64] = id({ let c = Box(v: 1); c.make() })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        // Each call that ranks the block ranks its value in that scope.
        (
            "fn g() {\n    let xs: [i64] = id(id({ let c = Box(v: 1); c.make() }))\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        // A method without type parameters of its own takes its receiver's, so does not wait.
        (
            "struct Jar<T> {\n    v: T\n    fn put(self, xs: [T]) -> [T] { xs }\n}\nfn g(j: Jar<i64>) {\n    let xs = id(j.put([]))\n}",
            "Jar.put",
            &["i64", "[i64]"],
        ),
        // A variant waits whether its payload is labeled or not.
        (
            "enum Tag<T> { P(x: [T]) }\nfn g() {\n    let p: Tag<i64> = id(Tag.P(x: []))\n}",
            "Tag",
            &["i64", "Tag<i64>"],
        ),
        (
            "fn g() {\n    let w: Wrap<[i64]> = id(Wrap.W([]))\n}",
            "Wrap",
            &["[i64]", "Wrap<[i64]>"],
        ),
    ]);
    // `?.` on a value that is not optional is reported once, and the method still waits.
    let src = "fn g(b: Box<i64>) {\n    let xs: [i64]? = opt(b?.make())\n}";
    codes(
        &with_generics(src),
        &[(Code::SafeAccessNotOptional, (2, 26))],
    );
}

/// An `if let` and a `match` wait as an `if` does, each branch ranked in the scope that holds
/// what its pattern binds.
#[test]
fn if_let_and_match_should_wait_for_context() {
    infers(&[
        (
            "fn g(b: Box<i64>, o: i64?) {\n    let xs: [i64] = id(if let n = o { b.make() } else { [] })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn g(o: Box<i64>?) {\n    let xs: [i64] = id(if let n = o { n.make() } else { [] })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "fn g(o: Box<i64>?) {\n    let xs: [i64] = id(id(if let n = o { n.make() } else { [] }))\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "enum Slot {\n    Has(Box<i64>)\n    Empty\n}\nfn g(b: Box<i64>, e: Slot) {\n    let xs: [i64] = id(match e {\n        Has(x) => []\n        Empty => b.make()\n    })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "enum Slot {\n    Has(Box<i64>)\n    Empty\n}\nfn g(e: Slot) {\n    let xs: [i64] = id(match e {\n        Has(x) => x.make()\n        Empty => []\n    })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "enum Slot {\n    Has(Box<i64>)\n    Empty\n}\nfn g(e: Slot) {\n    let xs: [i64] = id(match e {\n        Has(x) => {\n            let y = 1\n            x.make()\n        }\n        Empty => []\n    })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
        (
            "enum Slot {\n    Has(Box<i64>)\n    Empty\n}\nfn g(e: Slot) {\n    let xs: [i64] = id(match e {\n        Has(x) if x.v > 0 => x.make()\n        _ => []\n    })\n}",
            "Box.make",
            &["i64", "i64", "[i64]"],
        ),
    ]);
    // A guard sees the pattern's `x`, not the `x` its body declares after it.
    let arm = "Has(x) if x.v > 0 => {\n            let x = 1\n            [x]\n        }";
    let missing = "Has(x) if y > 0 => {\n            let y = 1\n            [y]\n        }";
    for (open, close) in [("id(", ")"), ("id(id(", "))")] {
        let src = |arm: &str| {
            format!(
                "enum Slot {{\n    Has(Box<i64>)\n    Empty\n}}\nfn g(e: Slot) {{\n    let xs: [i64] = {open}match e {{\n        {arm}\n        _ => []\n    }}{close}\n}}"
            )
        };
        clean(&with_generics(&src(arm)));
        codes(
            &with_generics(&src(missing)),
            &[(Code::BindingNotFound, (7, 19))],
        );
    }
}

/// Ranking an `if let` or a `match` checks its value and binds each ranked branch's pattern
/// once: what the pattern reports, it reports once, and each name it binds is one local.
#[test]
fn ranked_patterns_should_report_and_bind_once() {
    const SLOT: &str =
        "enum Slot {\n    Has(Box<i64>)\n    Empty\n}\nenum One { Only(Box<i64>) }\n";
    for (body, expected) in [
        (
            "fn g(b: Box<i64>, e: Slot) {\n    let xs: [i64] = id(if let Slot.Nope(x) = e { b.make() } else { [] })\n}",
            vec![(Code::UnknownVariant, (7, 36))],
        ),
        (
            "fn g(b: Box<i64>, e: Slot) {\n    let xs: [i64] = id(match e {\n        Nope(x) => b.make()\n        _ => []\n    })\n}",
            vec![(Code::UnknownVariant, (8, 9))],
        ),
        // A block arm's body starts at `(`, but ranking and the check keep it by its block.
        (
            "fn g(b: Box<i64>, e: Slot) {\n    let xs: [i64] = id(match e {\n        Nope(x) => ({ b.make() })\n        _ => []\n    })\n}",
            vec![(Code::UnknownVariant, (8, 9))],
        ),
        (
            "fn g(e: One) {\n    let xs: [i64] = id(if let Only(x) = e { x.make() } else { [] })\n}",
            vec![(Code::AlwaysMatches, (7, 31))],
        ),
        // The value and the scrutinee are checked once, by ranking.
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(if let n = nope { b.make() } else { [] })\n}",
            vec![(Code::BindingNotFound, (7, 35))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(match nope {\n        Has(x) => b.make()\n        _ => []\n    })\n}",
            vec![(Code::BindingNotFound, (7, 30))],
        ),
    ] {
        codes(&with_generics(&format!("{SLOT}{body}")), &expected);
    }
    for (body, name) in [
        (
            "fn g(o: Box<i64>?) {\n    let xs: [i64] = id(if let n = o { n.make() } else { [] })\n}",
            "n",
        ),
        (
            "fn g(o: Box<i64>?) {\n    let xs: [i64] = id(id(if let n = o { n.make() } else { [] }))\n}",
            "n",
        ),
        (
            "fn g(e: Slot) {\n    let xs: [i64] = id(id(match e {\n        Has(x) if x.v > 0 => x.make()\n        _ => []\n    }))\n}",
            "x",
        ),
        (
            "fn g(e: Slot) {\n    let xs: [i64] = id(match e {\n        Has(x) => ({ x.make() })\n        _ => []\n    })\n}",
            "x",
        ),
    ] {
        let (program, ds) = checked(&with_generics(&format!("{SLOT}{body}")));
        assert!(ds.is_empty(), "{body}: {ds:?}");
        let program = program.expect("a program without diagnostics should have a tir");
        let g = program.functions.iter().find(|f| f.name == "g");
        let g = g.expect("the program should hold `g`");
        let bound = g.locals.iter().filter(|l| l.name.as_deref() == Some(name));
        assert_eq!(bound.count(), 1, "{body}");
    }
}

/// A `match` or an `if` that waits for context is still checked when the call cannot infer its
/// type parameter. It reports its own mistakes beside the call's, and its branches do not report
/// what the call reports.
#[test]
fn a_waiting_branch_of_a_failed_call_should_report_its_own_mistakes() {
    for (body, expected) in [
        (
            "fn g() {\n    let xs = id(match 1.0 { _ => [] })\n}",
            vec![(Code::CannotMatch, (2, 23))],
        ),
        // A missing arm is no failed type (ADR 0049), so the call cannot infer the element.
        (
            "fn g() {\n    let ys = id(match true { true => [] })\n}",
            vec![(Code::CannotInfer, (2, 14)), (Code::NonExhaustive, (2, 17))],
        ),
        // A failed condition poisons the `if`, so neither its join nor the call reports a second
        // mistake (ADR 0049).
        (
            "fn g() {\n    let xs = id(if 1.0 { [] } else { [] })\n}",
            vec![(Code::Mismatch, (2, 20))],
        ),
        // What fails inside the branch for the call's failure is not reported again.
        (
            "fn g() {\n    let xs = id(match true { _ => [id([])] })\n}",
            vec![(Code::CannotInfer, (2, 14))],
        ),
        (
            "fn g() {\n    let xs = id([[[]]])\n}",
            vec![(Code::CannotInfer, (2, 14))],
        ),
        (
            "fn g() {\n    let xs = id([id([])])\n}",
            vec![(Code::CannotInfer, (2, 14))],
        ),
    ] {
        codes(&with_generics(body), &expected);
    }
}

/// Each binding is checked once, and a failed one undoes only what it bound. So the work of
/// inference grows with a call's type parameters, not with their square. The join of each
/// parameter tests its one argument as its one candidate.
#[test]
fn inference_should_check_each_binding_once() {
    let visits = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("x{i}: T{i}")).collect();
        let src = format!(
            "fn f<{}>({}) {{}}\nfn main() {{ f({}) }}",
            types.join(", "),
            params.join(", "),
            vec!["true"; n].join(", ")
        );
        join::CANDIDATES.set(0);
        clean(&src);
        join::CANDIDATES.get()
    };
    assert_eq!(visits(64), 64);
    assert_eq!(visits(128), 128);
}

/// A call whose `n` parameters each have a bound, and whose arguments bind them one by one. Each
/// binding checks its own bound, so the substitution list that the check reads is built once for
/// the call and changes one entry for each binding. A list built again for each binding makes the
/// work grow with the square of `n`. `call_work` counts the work of the call.
#[test]
fn early_bound_checks_should_build_the_substitution_list_once() {
    let listed = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}: I")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("_a{i}: T{i}")).collect();
        let src = format!(
            "interface I {{\n}}\nstruct W: I {{\n}}\n\
             fn h<{}>({}) {{}}\nfn main() {{\n    let w = W()\n    h({})\n}}",
            types.join(", "),
            params.join(", "),
            vec!["w"; n].join(", ")
        );
        call_work(&src)
    };
    assert!(listed(1) > 0, "the counters should count the work");
    assert_near_linear(listed(100), listed(200), listed(300));
}

/// A call whose `n` parameters each have a bound `K<Z>`, which waits until the last argument binds
/// `Z`. Each waiting bound moves once to the list of `Z` and is checked once. Taking the whole list
/// of waiting bounds for each binding makes the work grow with the square of `n`. `call_work`
/// counts the work of the call.
#[test]
fn waiting_bounds_should_be_looked_at_once_for_each_parameter_they_name() {
    let examined = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}: K<Z>")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("_a{i}: T{i}")).collect();
        let src = format!(
            "interface K<X> {{\n}}\nstruct V: K<i64> {{\n}}\n\
             fn h<Z, {}>({}, _z: Z) {{}}\nfn main() {{\n    let v = V()\n    h({}, 1)\n}}",
            types.join(", "),
            params.join(", "),
            vec!["v"; n].join(", ")
        );
        call_work(&src)
    };
    assert!(examined(1) > 0, "the counters should count the work");
    assert_near_linear(examined(100), examined(200), examined(300));
}

/// A call of `shape<A, B>(p: P<A, B>)` on a chain of `k + 1` aliases, each of which names the one
/// before it twice: `k + 1` distinct types, but `2^k` paths. After the join of `A`, the place of
/// `B` holds the chain at `A`. So a search for the part at `B` that walks into that closed part
/// visits each path, and the work grows with `2^k`.
#[test]
fn the_part_at_a_parameter_should_be_found_in_linear_work_on_an_alias_chain() {
    let steps = |k: usize| {
        let aliases: Vec<String> = (1..=k)
            .map(|i| format!("type A{i} = P<A{}, A{}>", i - 1, i - 1))
            .collect();
        let lets: Vec<String> = (1..=k)
            .map(|i| format!("    let a{i}: A{i} = P.X(a{})", i - 1))
            .collect();
        let src = format!(
            "enum P<A, B> {{\n    X(A)\n    Y(B)\n}}\ntype A0 = P<i64, i64>\n{}\n\
             fn shape<A, B>(p: P<A, B>) -> i64 {{\n    match p {{\n        P.X(_) => 1\n        \
             P.Y(_) => 2\n    }}\n}}\n\
             fn main() {{\n    let a0: A0 = P.Y(2)\n{}\n    print(shape(a{k}))\n}}",
            aliases.join("\n"),
            lets.join("\n"),
        );
        join::PART_STEPS.set(0);
        clean(&src);
        join::PART_STEPS.get()
    };
    let (eight, sixteen) = (steps(8), steps(16));
    assert_at_most_doubles(eight, sixteen);
    assert_at_most_doubles(sixteen, steps(32));
}

/// GIVEN `q ?? S(f0: [0], ...)` with `q: S<i64, ...>?` and a struct `S` of 8 and of 16 type
/// parameters, and the same `S(...)` under the written type `S<i64, ...>?`
/// WHEN each is checked
/// THEN the closed form of each parameter takes its part of the hint or of the written type
/// AND no join walks the whole result of the call
#[test]
fn a_call_under_a_hint_or_a_written_optional_should_walk_no_result_for_a_closed_form() {
    for n in [8, 16] {
        let params: Vec<String> = (0..n).map(|i| format!("A{i}")).collect();
        let fields: Vec<String> = (0..n).map(|i| format!("f{i}: [A{i}]")).collect();
        let args: Vec<String> = (0..n).map(|i| format!("f{i}: [{i}]")).collect();
        let ty = format!("S<{}>", vec!["i64"; n].join(", "));
        let src = format!(
            "struct S<{}> {{ {} }}\nfn main() {{\n    let q: {ty}? = None\n    \
             let r = q ?? S({})\n    let w: {ty}? = S({})\n    print(r.f0.len())\n    \
             print(w ?? r)\n}}\n",
            params.join(", "),
            fields.join("; "),
            args.join(", "),
            args.join(", "),
        );
        join::REQUIRED_JOINS.set(0);
        clean(&src);
        assert_eq!(join::REQUIRED_JOINS.get(), 0, "{n} type parameters");
    }
}

/// GIVEN a generic call whose argument is an `if` or a `match` of a struct and `None`
/// AND the call is under a written optional of an `any` type
/// WHEN the program is checked
/// THEN it is valid, as the `if` alone is: the branches convert to the written type (spec, the
///   unify rule)
#[test]
fn a_branch_join_argument_under_a_written_optional_any_should_convert_as_its_branches() {
    let decls = "interface Seen { fn seen(self) -> i64 }\nstruct Eye: Seen {\n    v: i64\n    \
                 fn seen(self) -> i64 { self.v }\n}\nenum E { A; B }\nfn id<T>(x: T) -> T { x }\n\
                 fn tso(x: (any Seen)?) -> i64 { if let Some(s) = x { s.seen() } else { 0 - 1 } }\n";
    for row in [
        "dbg(tso(id(if c { Eye(v: 2) } else { None })))",
        "dbg(tso(id(if c { None } else { Eye(v: 2) })))",
        "let x: (any Seen)? = id(if c { Eye(v: 2) } else { None })",
        "let x: (any Seen)? = id(if c { Some(Eye(v: 2)) } else { None })",
        "dbg(tso(id(match e { E.A => Eye(v: 2); _ => None })))",
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let c = [1].len() == 2\n    let e = E.B\n    {row}\n}}"
        );
        clean_row(row, &src);
    }
}

/// GIVEN a constructor with `n` type parameters under a written type, called with literals and
///   with arrays of literals
/// WHEN the program is checked
/// THEN the work grows linearly in `n`: the part of the written type at each parameter is found
///   in one walk, not in a walk of the whole result for each parameter
#[test]
fn a_constructor_under_a_written_type_should_cost_linear_work_in_its_parameters() {
    let work = |n: usize, value: &str, written: &str| {
        let params: Vec<_> = (0..n).map(|i| format!("A{i}")).collect();
        let fields: Vec<_> = (0..n).map(|i| format!("    a{i}: A{i}")).collect();
        let args: Vec<_> = (0..n).map(|i| format!("a{i}: {value}")).collect();
        let src = format!(
            "struct Tup<{}> {{\n{}\n}}\nfn main() {{\n    let _t: Tup<{}> = Tup({})\n}}",
            params.join(", "),
            fields.join("\n"),
            vec![written; n].join(", "),
            args.join(", "),
        );
        // Each read of a type counts: a walk of the result reads each of its parameters.
        crate::types::READS.set(0);
        call_work(&src) + crate::types::READS.get()
    };
    for (value, written) in [("1", "i64"), ("[Some(1), None]", "[i64?]")] {
        assert_near_linear(
            work(100, value, written),
            work(200, value, written),
            work(300, value, written),
        );
    }
}

/// The work of checking `src`: the steps of the type walks, the snapshots, the types rebuilt, the
/// variables made and the `...` written in the examples of E0050. A guard of a generic call's cost
/// reads it.
fn call_work(src: &str) -> usize {
    generic::TYPE_STEPS.set(0);
    generic::EXAMPLE_DOTS.set(0);
    infer::SNAPSHOTS.set(0);
    infer::REBUILDS.set(0);
    infer::MADE.set(0);
    clean(src);
    generic::TYPE_STEPS.get()
        + generic::EXAMPLE_DOTS.get()
        + infer::SNAPSHOTS.get()
        + infer::REBUILDS.get()
        + infer::MADE.get()
}

/// `call_work` for a program that may have diagnostics: the work, and the count of diagnostics.
fn checked_work(src: &str) -> (usize, usize) {
    generic::TYPE_STEPS.set(0);
    infer::SNAPSHOTS.set(0);
    infer::REBUILDS.set(0);
    infer::MADE.set(0);
    let (_, ds) = checked(src);
    let work = generic::TYPE_STEPS.get()
        + infer::SNAPSHOTS.get()
        + infer::REBUILDS.get()
        + infer::MADE.get();
    (work, ds.len())
}

/// Asserts that `two` is at most two times `one`, plus a small constant. `one` is the work for an
/// input of size `n`, and `two` the work for size `2n`. So the work grows linearly with `n`.
fn assert_at_most_doubles(one: usize, two: usize) {
    assert_at_most_doubles_for("", one, two);
}

/// `assert_at_most_doubles` for a table row: a failure message starts with `row`.
fn assert_at_most_doubles_for(row: &str, one: usize, two: usize) {
    assert!(one > 0, "{row}the counters should count the work");
    assert!(
        two <= 2 * one + 64,
        "{row}{one} steps for n, {two} for 2n: more than two times"
    );
}

/// A generic value nested `depth` levels deep, whose type holds an open variable at each level:
/// the literal `1` is an open `Int`, and `None` an open `Any`. Each level binds a variable. A table
/// that rebuilds the whole type again after each bind makes the work grow with the square of the
/// depth. So does an occurs check that walks the whole type at each bind. The work counts the
/// types rebuilt and walked.
#[test]
fn a_deep_generic_value_should_cost_linear_work_in_its_depth() {
    crate::on_compiler_stack(|| {
        let nest = |depth: usize, wrap: &dyn Fn(String) -> String, core: &str| {
            (0..depth).fold(core.to_string(), |inner, _| wrap(inner))
        };
        let pair = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n";
        let reads = "\n    let _a = v.a\n    print(v.b)\n}";
        let rows: [(&str, &dyn Fn(usize) -> String); 4] = [
            ("leaf 1: ", &|d| {
                let v = nest(d, &|s| format!("Pair(a: {s}, b: 1)"), "1");
                format!("{pair}fn main() {{\n    let v = {v}{reads}")
            }),
            ("leaf None: ", &|d| {
                let v = nest(d, &|s| format!("Pair(a: {s}, b: 1)"), "None");
                format!("{pair}fn main() {{\n    let v = {v}{reads}")
            }),
            ("W(a: ...): ", &|d| {
                let v = nest(d, &|s| format!("W(a: {s})"), "1");
                format!(
                    "struct W<A> {{\n    a: A\n}}\nfn main() {{\n    let v = {v}\n    print(v.a)\n}}"
                )
            }),
            ("two(..., 1): ", &|d| {
                let v = nest(d, &|s| format!("two({s}, 1)"), "1");
                format!(
                    "{pair}fn two<A, B>(a: A, b: B) -> Pair<A, B> {{\n    Pair(a: a, b: b)\n}}\n\
                     fn main() {{\n    let v = {v}{reads}"
                )
            }),
        ];
        for (row, src) in rows {
            let work = |depth: usize| {
                infer::WALKED.set(0);
                let (work, reports) = checked_work(&src(depth));
                (work + infer::WALKED.get(), reports)
            };
            let ((sixty, one), (hundred_twenty, two), (two_hundred_forty, three)) =
                (work(60), work(120), work(240));
            assert_eq!(
                (one, two),
                (three, three),
                "{row}the same reports at each depth"
            );
            assert_at_most_doubles_for(row, sixty, hundred_twenty);
            assert_at_most_doubles_for(row, hundred_twenty, two_hundred_forty);
        }
    });
}

/// The constructor of a struct with `k` type parameters, one small argument for each. Its result
/// type names each parameter. A join that walks the whole result type, or builds it again, for
/// each parameter makes the work grow with the square of `k`. The second row writes the type of
/// the result, so each join also reads its part of the written type.
#[test]
fn a_wide_constructor_should_cost_linear_work_in_its_parameters() {
    let program = |k: usize, written: bool| {
        let params: Vec<String> = (0..k).map(|i| format!("A{i}")).collect();
        let fields: Vec<String> = (0..k).map(|i| format!("    _f{i}: A{i}\n")).collect();
        let args: Vec<String> = (0..k).map(|i| format!("_f{i}: 1")).collect();
        let ty = if written {
            format!(": Tup<{}>", vec!["i64"; k].join(", "))
        } else {
            String::new()
        };
        format!(
            "struct Tup<{}> {{\n{}}}\nfn main() {{\n    let _v{ty} = Tup({})\n}}",
            params.join(", "),
            fields.concat(),
            args.join(", "),
        )
    };
    for (row, written) in [("inferred: ", false), ("written: ", true)] {
        let work = |k: usize| call_work(&program(k, written));
        assert_near_linear_for(row, work(100), work(200), work(300));
    }
}

/// One argument at a parameter type that names each of the `k` parameters of the callee. Each
/// join reads the argument's part at its parameter. A join that converts the whole argument again
/// makes the work grow with the square of `k`. In the first row the argument is closed. In the
/// second row a second argument is open at each part, and the closed one decides each part.
#[test]
fn a_wide_member_should_cost_linear_work_in_its_parameters() {
    let program = |k: usize, open: bool| {
        let list = |name: &str| (0..k).map(|i| format!("{name}{i}")).collect::<Vec<_>>();
        let fields: Vec<String> = (0..k).map(|i| format!("    _f{i}: A{i}\n")).collect();
        let tup = |name: &str| format!("Tup<{}>", list(name).join(", "));
        let (made, params, args) = if open {
            (
                format!(
                    "fn mkall<{}>() -> {} {{ panic(\"e\") }}\n",
                    list("X").join(", "),
                    tup("X")
                ),
                format!("_c: {}, _d: {}", tup("T"), tup("T")),
                "mkall(), mkt()",
            )
        } else {
            (String::new(), format!("_c: {}", tup("T")), "mkt()")
        };
        format!(
            "struct {} {{\n{}}}\n\
             fn mkt() -> Tup<{}> {{ panic(\"e\") }}\n\
             {made}\
             fn gk<{}>({params}) -> i64 {{ 0 }}\n\
             fn main() {{\n    print(gk({args}))\n}}",
            tup("A"),
            fields.concat(),
            vec!["i64"; k].join(", "),
            list("T").join(", "),
        )
    };
    for (row, open) in [("closed: ", false), ("open: ", true)] {
        let work = |k: usize| call_work(&program(k, open));
        assert_near_linear_for(row, work(100), work(200), work(300));
    }
}

/// A call with `k` type parameters as the argument of an outer call: `id(mk(1, ...))` and
/// `g(mk(1, ...), 1, ...)`. Each parameter of `mk` stays open until the outer call decides it, and
/// the program has no error. A call can make the text of an E0050 for each open parameter before
/// a report needs it. Each text writes one `...` for each parameter, so the work then grows with
/// the square of `k`. So does a join that resolves the type of `mk(...)` for each parameter.
#[test]
fn an_inner_call_with_open_parameters_should_cost_linear_work_in_its_parameters() {
    let program = |k: usize, outer: &str| {
        let list = |name: &str| (0..k).map(|i| format!("{name}{i}")).collect::<Vec<_>>();
        let fields: Vec<String> = (0..k).map(|i| format!("    _f{i}: A{i}\n")).collect();
        let tup = |name: &str| format!("Tup<{}>", list(name).join(", "));
        let params: Vec<String> = (0..k).map(|i| format!("_x{i}: T{i}")).collect();
        let ones = vec!["1"; k].join(", ");
        let (callee, call) = if outer == "id" {
            (
                "fn id<T>(x: T) -> T { x }\n".to_string(),
                format!("id(mk({ones}))"),
            )
        } else {
            let more: Vec<String> = (0..k).map(|i| format!("_y{i}: T{i}")).collect();
            (
                format!(
                    "fn g<{}>(_t: {}, {}) -> i64 {{ 0 }}\n",
                    list("T").join(", "),
                    tup("T"),
                    more.join(", ")
                ),
                format!("g(mk({ones}), {ones})"),
            )
        };
        format!(
            "struct {} {{\n{}}}\n\
             fn mk<{}>({}) -> {} {{ panic(\"e\") }}\n\
             {callee}\
             fn main() {{\n    let _t = {call}\n}}",
            tup("A"),
            fields.concat(),
            list("T").join(", "),
            params.join(", "),
            tup("T"),
        )
    };
    for row in ["id", "g"] {
        // The visits that the memo of `resolve` answers count too: a resolve of the whole result
        // for each parameter visits each of its `k` parts.
        let work = |k: usize| {
            infer::VISITS.set(0);
            call_work(&program(k, row)) + infer::VISITS.get()
        };
        assert_near_linear_for(&format!("{row}: "), work(100), work(200), work(300));
    }
}

/// One call with `n` literal arguments at one parameter `T: Ord`. Each literal part of the join is
/// examined a fixed number of times, so the work grows with `n`, not with its square. A check of
/// each literal part against all the other parts makes the work grow with the square of `n`.
#[test]
fn a_call_with_many_literal_arguments_under_a_bound_should_cost_linear_work() {
    let work = |n: usize| {
        let params: Vec<_> = (0..n).map(|i| format!("_x{i}: T")).collect();
        let args: Vec<_> = (1..=n).map(|i| i.to_string()).collect();
        call_work(&format!(
            "fn f<T: Ord>({}) -> T {{ _x0 }}\nfn main() {{\n    print(f({}))\n}}",
            params.join(", "),
            args.join(", ")
        ))
    };
    assert_at_most_doubles(work(800), work(1600));
}

/// One call with `n` type parameters and one literal argument for each. The join of each
/// parameter looks only at its own arguments. Its substitution list is not built again. So the
/// work grows with `n`, not with its square.
#[test]
fn a_call_with_many_type_parameters_should_cost_linear_work() {
    let work = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("_x{i}: T{i}")).collect();
        let args: Vec<_> = (1..=n).map(|i| i.to_string()).collect();
        call_work(&format!(
            "fn f<{}>({}) -> T0 {{ _x0 }}\nfn main() {{\n    print(f({}))\n}}",
            types.join(", "),
            params.join(", "),
            args.join(", ")
        ))
    };
    assert_at_most_doubles(work(400), work(800));
}

/// An element pattern `depth` arrays deep, so a walk of it for each element would show. Once the
/// first element binds `T`, a later one adds one step, at each depth. Each `P<i64, bool>` before
/// it is a member of the call's join that does not fit: the call gives one mismatch at its head
/// (ADR 0052), and the work grows linearly with the count of such elements.
#[test]
fn array_elements_should_meet_a_bound_element_type_with_no_new_walk() {
    let work = |depth: usize, elements: &str| {
        let (open, close) = ("[".repeat(depth), "]".repeat(depth));
        checked_work(&format!(
            "struct P<A, B> {{\n    a: A\n    b: B\n}}\n\
             fn take<T>(xs: [{open}P<T, T>?{close}]) -> i64 {{ xs.len() }}\n\
             fn main() {{\n    let b: {open}P<i64, bool>?{close} = {open}P(a: 1, b: true){close}\n    \
             let x: {open}P<i64, i64>?{close} = {open}P(a: 1, b: 2){close}\n    \
             print(take([{elements}]))\n}}"
        ))
    };
    let added = |depth: usize| {
        let (one, clean_one) = work(depth, "x");
        let (more, clean_more) = work(depth, &vec!["x"; 101].join(", "));
        assert_eq!((clean_one, clean_more), (0, 0));
        more - one
    };
    assert_eq!(added(20), added(40));
    let bad = |n: usize| {
        let (steps, mismatches) = work(20, &format!("{}x", "b, ".repeat(n)));
        assert_eq!(mismatches, 1);
        steps
    };
    assert_near_linear(bad(100), bad(200), bad(300));
}

/// Each waiting argument is a generic call for a parameter of its own, which its context binds.
/// The join looks at each parameter type a fixed number of times. So the work grows with the
/// arguments, not with their square.
#[test]
fn waiting_arguments_should_cost_the_same_walk_each() {
    with_prelude();
    let walked = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n)
            .map(|i| format!("x{i}: Result<T{i}, string>"))
            .collect();
        let src = format!(
            "fn f<{}>({}) {{}}\nfn main() {{ f({}) }}",
            types.join(", "),
            params.join(", "),
            vec!["Ok(1)"; n].join(", ")
        );
        call_work(&src)
    };
    assert_near_linear(walked(50), walked(100), walked(150));
}

/// A failed `mut` non-result argument checks only its own parameter's join members, so `n` such
/// arguments in an open `let` cost linear work in `n`.
#[test]
fn failed_mut_non_result_arguments_in_open_let_should_scale_linearly() {
    let work = |n: usize| {
        let (open, close) = ("[".repeat(20), "]".repeat(20));
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n)
            .map(|i| format!("mut a{i}: {open}T{i}{close}"))
            .collect();
        let args = vec!["mut 1"; n].join(", ");
        let assigns: Vec<_> = (0..n).map(|i| format!("    a{i} = a{i}\n")).collect();
        let src = format!(
            "fn f<{}>({}) -> i64 {{\n{}    1\n}}\nfn main() {{\n    let x = f({args})\n    let _ = x\n}}\n",
            types.join(", "),
            params.join(", "),
            assigns.concat(),
        );
        let (steps, reports) = checked_work(&src);
        assert_eq!(reports, n, "expected {n} errors, got {reports}");
        steps
    };
    assert_near_linear(work(20), work(40), work(60));
}

/// A call that leaves type parameters unbound looks at each declared name once to find the
/// reported ones, so its work grows with them, not with their square; a call that binds them
/// all looks at none.
#[test]
fn reported_type_parameters_should_be_found_in_one_pass() {
    let scanned = |n: usize, args: &str| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<_> = (0..n).map(|i| format!("x{i}: T{i}")).collect();
        let src = format!(
            "fn f<{}>({}) {{}}\nfn main() {{ f({args}) }}",
            types.join(", "),
            params.join(", "),
        );
        generic::SCANNED.set(0);
        checked(&src);
        generic::SCANNED.get()
    };
    let none = |n: usize| vec!["[]"; n].join(", ");
    assert_eq!(scanned(500, &none(500)), 500);
    assert_eq!(scanned(1000, &none(1000)), 1000);
    assert_eq!(scanned(500, &vec!["true"; 500].join(", ")), 0);
}

/// A type parameter is found in one step, however many a body declares: indexing them is one
/// step each, and each lookup, by a type or by a type argument that may be a value, is one more.
#[test]
fn type_parameters_should_be_found_in_one_step() {
    let steps = |n: usize| {
        let types: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let src = format!(
            "fn f<{}>(a: i64, x: T{}) {{\n{}}}\nfn main() {{}}",
            types.join(", "),
            n - 1,
            "a<Missing>(1)\n".repeat(n),
        );
        PARAM_STEPS.set(0);
        checked(&src);
        PARAM_STEPS.get()
    };
    assert_eq!(steps(500), 1502 + LANG_PARAM_STEPS);
    assert_eq!(steps(1000), 3002 + LANG_PARAM_STEPS);
}

/// Work kept ahead of a call is found by its span in a fixed number of steps. So finding it grows
/// with the call's arguments, not with their square: one step for each receiver and one for each
/// block.
#[test]
fn work_kept_ahead_should_be_found_in_steps_that_grow_with_the_arguments() {
    let inspected = |n: usize, arg: &str, ty: &str| {
        let params: Vec<_> = (0..n).map(|i| format!("x{i}: T")).collect();
        let src = with_generics(&format!(
            "fn many<T>({}) -> T {{ x0 }}\nfn g(b: Box<i64>) {{\n    let x: {ty} = many({})\n}}",
            params.join(", "),
            vec![arg; n].join(", ")
        ));
        generic::INSPECTED.set(0);
        clean(&src);
        generic::INSPECTED.get()
    };
    for (arg, ty, each) in [("b.make()", "[i64]", 1), ("{ let n = true; n }", "bool", 1)] {
        assert_eq!(inspected(64, arg, ty), 64 * each, "{arg}");
        assert_eq!(inspected(128, arg, ty), 128 * each, "{arg}");
    }
}

/// A literal-like argument takes its type from the others, as an array literal's element
/// does from its neighbours.
#[test]
fn literal_like_arguments_should_follow_the_others() {
    infers(&[
        ("fn g() -> [i64] { pair(1, 2) }", "pair", &["i64", "[i64]"]),
        (
            "fn g() -> [f64] { pair(1, 2.5) }",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g() -> [f64] { pair(2.5, 1) }",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g() -> [f64] { pair(-1, 2.5) }",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g(x: f64) -> [f64] { pair(x, 1) }",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g() -> [[i64]] { pair(make_ints(), []) }",
            "pair",
            &["[i64]", "[[i64]]"],
        ),
        (
            "fn g() {\n    let xs: [f64] = id([1, 2])\n}",
            "id",
            &["[f64]", "[f64]"],
        ),
        (
            "fn g() {\n    let xs: [f64?] = id([1, None])\n}",
            "id",
            &["[f64?]", "[f64?]"],
        ),
        (
            "fn g(s: Stack<f64>) { fill([1, 2], s) }",
            "fill",
            &["f64", "unit"],
        ),
        (
            "fn g(x: f64) {\n    let xs = pair(1, -x)\n}",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g() {\n    let xs = pair(1 + 2, 2.5)\n}",
            "pair",
            &["f64", "[f64]"],
        ),
        (
            "fn g(x: f64) {\n    let xs = pair([1], [1, x])\n}",
            "pair",
            &["[f64]", "[[f64]]"],
        ),
    ]);
}

/// The generic functions that the rows of the two tests below call.
const TRANSPARENT_DECLS: &str = "fn id<T>(x: T) -> T { x }\n\
    fn pick<T>(a: T, b: T) -> T { a }\n\
    enum Two<A, B> { P(A, B) }\n\
    fn mk<A, B>(a: A, b: B) -> Two<A, B> { Two.P(a, b) }\n\
    fn opt<T>(x: T) -> T? { Some(x) }\n\
    fn none_of<T>(x: i64) -> T? { None }\n\
    fn bound<T: Ord>(a: T?, b: T) -> T { b }\n";

/// A value that passes its context to its parts (`dbg`, a block, an `if`, a `match`, a generic
/// call, an array literal) ranks as its parts do, so an integer literal under it is typed by the
/// call that holds it. Each row is one statement of a `main` that has `c: bool` and `x: u8`.
#[test]
fn literals_under_a_transparent_form_should_take_the_type_of_the_call() {
    // `Result`, `Ok` and `dbg` are the prelude's.
    with_prelude();
    for row in [
        "let r: Result<[u8], bool> = Ok(dbg([1]))",
        "let r: Result<bool, [u8]> = Err(({ [1] }))",
        "let r: Result<u8, bool> = Ok(dbg(1))",
        "let r: Result<u8, bool> = Ok({ 1 })",
        "let r: Result<u8, bool> = Ok(if c { 1 } else { 2 })",
        "let r: Result<u8, bool> = Ok(match c {\n true => 1\n false => 2\n })",
        "let r: Result<[u8], bool> = Ok(if c { [1] } else { [2] })",
        "let r: Result<[u8], bool> = Ok([dbg(1)])",
        "let r: Result<[u8], bool> = Ok([{ 1 }])",
        "let r: u8 = id(dbg(1))",
        "let r: u8 = id({ 1 })",
        "let r: u8 = id(if c { 1 } else { 2 })",
        "let r: [u8] = id(dbg([1]))",
        "let r: u8 = id(id(1))",
        "let r: u8?? = Some(Some(1))",
        "let r: Result<u8?, bool> = Ok(Some(1))",
        "let r: Result<u8??, bool> = Ok(Some(Some(1)))",
        "let r: Result<u8?, bool> = Ok(if c { 1 } else { None })",
        // A literal under a call that makes an optional meets the whole optional context.
        "let r: u8? = id(Some(1))",
        "let r: u8? = id(dbg(Some(1)))",
        "let r: u8? = id({ Some(1) })",
        "let r: u8? = id(if c { Some(1) } else { None })",
        "let r: u8? = id(if c { 1 } else { None })",
        "let r: u8? = id(id(Some(1)))",
        "let r: u8? = id(match c {\n true => Some(1)\n false => None\n })",
        "let y: u8? = None\n    let r: u8? = id(if let v = y { print(v)\n Some(1) } else { None })",
        // A generic callee whose declared return type is an optional makes one, as `Some` does.
        "let r: u8? = id(opt(1))",
        "let r: u8? = id(if c { 1 } else { none_of(5) })",
        "let r: u8? = id(match c {\n true => 1\n false => none_of(5)\n })",
        // Only an argument of the bare parameter counts: `T?` takes the payload of `Some(1)`.
        "let r: u8? = bound(Some(1), 2)",
        // A literal alone meets the payload, and the call wraps it.
        "let r: u8? = id(1)",
        "let y: i64? = None\n    let r: i64 = y ?? id(2)",
        "let y: i64? = None\n    let r: i64 = y ?? id(dbg(2))",
        "let r: Two<u8, i64> = mk(id(5), 1)",
    ] {
        let src = format!(
            "{TRANSPARENT_DECLS}fn main() {{\n    let c = true\n    let x: u8 = 3\n    {row}\n}}"
        );
        clean_row(row, &src);
    }
}

/// A literal does not outrank a concrete argument, whatever form holds it: the concrete one
/// binds the parameter first.
#[test]
fn a_concrete_argument_should_bind_before_a_literal_under_a_transparent_form() {
    // `Result`, `Ok` and `dbg` are the prelude's.
    with_prelude();
    for row in [
        "pick(dbg(1), x)",
        "pick({ 1 }, x)",
        "pick(x, id(1))",
        "pick(1, x)",
    ] {
        let src = format!(
            "{TRANSPARENT_DECLS}fn main() {{\n    let x: u8 = 3\n    let r: u8 = {row}\n}}"
        );
        clean_row(row, &src);
    }
    let src = format!("{TRANSPARENT_DECLS}fn main() {{\n    let r = pick(1, \"s\")\n}}");
    let line = TRANSPARENT_DECLS.lines().count() + 2;
    codes(&src, &[(Code::Mismatch, (line, 13))]);
    // The literal under `dbg` is a member of the join too, so the call reports the conflict.
    let src = format!("{TRANSPARENT_DECLS}fn main() {{\n    let r = pick(dbg(1), \"s\")\n}}");
    codes(&src, &[(Code::Mismatch, (line, 13))]);
}

/// A call whose declared return type names none of its own type parameters has a type that its
/// arguments do not give: a method that returns the type parameter of its receiver, or a function
/// that returns a concrete type. It ranks as a call of a callee that is not generic does, so the
/// outer call meets it whole (`u8?`), not its literal arguments.
#[test]
fn a_call_whose_type_its_arguments_do_not_give_should_rank_concrete() {
    with_prelude();
    let decls = "fn id<T>(x: T) -> T { x }\n\
        fn pick<T>(a: T, b: T) -> T { a }\n\
        fn len_of<T>(xs: [T]) -> i64 { 0 }\n\
        struct Bx<T> {\n    v: T\n\
        fn get<U>(self, u: U) -> T { self.v }\n\
        fn put<U>(self, x: T, u: U) -> T { x }\n}\n";
    // The requirement call is in `f`, which the other rows do not need.
    let bound = "interface G<A> {\n    fn rget<U>(self, u: U) -> A\n}\n\
        struct C {}\n\
        extend C: G<u8?> {\n    fn rget<U>(self, u: U) -> u8? { Some(4) }\n}\n\
        fn f<X: G<u8?>>(x: X) -> u8 {\n    let r: u8? = id(x.rget(1))\n    r ?? 0\n}\n";
    for (row, more) in [
        ("let r: u8? = id(bx.get(1))", ""),
        ("let r: u8? = id(bx.get(Some(1)))", ""),
        ("let r: u8? = id(bx.put(1, 5))", ""),
        ("let r: u8 = f(C())", bound),
        ("let r: u8? = pick(bx.get(1), 2)", ""),
    ] {
        let src = format!(
            "{decls}{more}fn main() {{\n    let v: u8? = Some(3)\n    let bx = Bx(v: v)\n    {row}\n}}"
        );
        clean_row(row, &src);
    }
    // The call is `i64` whatever its argument is. So its type and the `u8` of `x` are the
    // conflict of `pick`'s join, at its head (ADR 0052). A local `ys` for `[1]` gives the same.
    let src =
        format!("{decls}fn main() {{\n    let x: u8 = 3\n    let r = pick(len_of([1]), x)\n}}");
    let line = decls.lines().count() + 3;
    codes(&src, &[(Code::Mismatch, (line, 13))]);
}

/// A call of a method, or of a requirement of a bound, that returns `U?` makes an optional by
/// itself, as `Some(...)` and a function that returns `T?` do. The call that holds it meets an
/// optional context whole (`u8?`). An argument of the call that holds it can be at a later place
/// than the first.
#[test]
fn a_method_that_returns_an_optional_should_make_the_call_that_holds_it_optional() {
    with_prelude();
    let decls = "fn id<T>(x: T) -> T { x }\n\
        fn pick<T>(a: T, b: T) -> T { a }\n\
        fn pick3<T>(a: T, b: T, c: T) -> T { a }\n\
        struct Bx<T> {\n    v: T\n    fn mk<U>(self, u: U) -> U? { Some(u) }\n}\n\
        interface G {\n    fn ropt<U>(self, u: U) -> U?\n}\n\
        struct C {}\n\
        extend C: G {\n    fn ropt<U>(self, u: U) -> U? { Some(u) }\n}\n\
        fn f<X: G>(x: X) -> u8? { id(x.ropt(1)) }\n";
    for row in [
        // A method of the receiver's class.
        "let r: u8? = id(bx.mk(1))",
        // A requirement of a bound, in the body of `f` above.
        "let r: u8? = f(C())",
        // The optional argument is at the second and the third place.
        "let r: u8? = pick(1, Some(2))",
        "let r: u8? = pick3(1, 2, Some(3))",
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let bx = Bx(v: 1)\n    {row}\n    print(\"{{r ?? 0}}\")\n}}"
        );
        clean_row(row, &src);
    }
}

/// With no context, the arguments that hold an optional are checked before a plain literal beside
/// them, so the parameter is the optional type and the literal fits it. Before, the literal bound
/// the parameter to `i64` first and the optional was rejected. A value holds an optional inside an
/// array, and in a call that has such an argument at a place whose type names a type parameter
/// that the return type names too: `wrap(Some(2))`, `unbox(Bx(v: Some(2)))`. The order of the
/// arguments, and a context of `i64?` or `u8?`, make no difference. A `Some` that the callee does
/// not return (`k2(Some(1), [2])`) does not make its call hold an optional.
#[test]
fn an_optional_argument_should_bind_before_a_plain_literal() {
    with_prelude();
    let decls = "fn pick<T>(a: T, b: T) -> T { a }\n\
        fn pick3<T>(a: T, b: T, c: T) -> T { a }\n\
        fn opt<T>(x: T) -> T? { Some(x) }\n\
        fn id<T>(x: T) -> T { x }\n\
        fn k<T>(a: T, b: [T]) -> T { a }\n\
        fn first<T>(xs: [T]) -> T { xs[0] }\n\
        fn k2<T, U>(a: T, b: U) -> U { b }\n\
        fn h<T>(a: T, b: T?) -> T { a }\n\
        fn wrap<T>(x: T) -> [T] { [x] }\n\
        fn g<T>(xs: [T]) -> [T] { xs }\n\
        fn two<T>(a: T, b: i64) -> [T] { [a] }\n\
        fn mk<T>(x: T) -> Bx<T> { Bx(v: x) }\n\
        fn unbox<T>(b: Bx<T>) -> T { b.v }\n\
        struct Bx<T> {\n    v: T\n}\n\
        fn snd<T>(_a: i64, b: T) -> [T] { [b] }\n\
        struct P2<T> {\n    a: i64\n    b: T\n}\n\
        fn second<T>(p: P2<T>) -> T { p.b }\n\
        enum Holds<T> {\n    Full(T)\n}\n\
        fn get<T>(h: Holds<T>) -> T {\n    match h {\n        Holds.Full(v) => v\n    }\n}\n\
        interface W {\n    fn wrap<T>(self, x: T) -> [T]\n}\n\
        struct Wc: W {\n    fn wrap<T>(self, x: T) -> [T] { [x] }\n}\n\
        fn via<X: W>(w: X) -> i64? {\n    let x = pick([1], w.wrap(Some(2)))\n    x[0]\n}\n\
        struct Holder {\n    fn pick<T>(self, a: T, b: T) -> T { a }\n\
        fn wrap<T>(self, x: T) -> [T] { [x] }\n}\n";
    // The reversed orders passed before this change: they are controls.
    for row in [
        "let v = pick(1, Some(2))",
        "let v = pick(1, opt(2))",
        "let v = pick(1, dbg(Some(2)))",
        "let v = pick(1, { Some(2) })",
        "let v = pick(Some(2), 1)",
        "let v = pick(opt(2), 1)",
        "let v = pick3(1, 2, Some(3))",
        "let v = pick3(1, Some(2), 3)",
        "let v = pick3(Some(1), 2, 3)",
        "let v = h(1, Some(2))",
        "let v = holder.pick(1, Some(2))",
        "let v: i64? = pick(1, Some(2))",
        "let v: u8? = pick(1, Some(2))",
        "let v: u8? = pick3(1, 2, Some(3))",
        "let v: u8? = holder.pick(1, opt(2))",
        // The optional is inside an array literal, or in a value that passes one on.
        "let v = pick([Some(2)], [1])",
        "let v = pick([[Some(2)]], [[1]])",
        "let v: [i64?] = pick([1], [Some(2)])",
        "let v: [u8?] = pick([1], [Some(2)])",
        // A call that wraps the optional in an array, a class or an enum.
        "let v = pick([1], wrap(Some(2)))",
        "let v = pick([1], wrap(opt(2)))",
        "let v = pick([1], two(Some(2), 1))",
        "let v = pick(Bx(v: 1), mk(Some(2)))",
        "let v = pick(1, unbox(Bx(v: Some(2))))",
        "let v = pick(1, first(wrap(Some(2))))",
        "let v = k(1, wrap(Some(2)))",
        "let v: i64? = pick(1, unbox(Bx(v: Some(2))))",
        "let v: u8? = k(1, wrap(Some(2)))",
        // The optional is at a later place than the first, in a constructor field, in an enum
        // payload, in a generic method, in a requirement of a bound (in `via`), and in `dbg`.
        "let v = pick([1], snd(0, Some(2)))",
        "let v = pick(1, second(P2(a: 0, b: Some(2))))",
        "let v = pick(1, get(Holds.Full(Some(2))))",
        "let v = pick([1], holder.wrap(Some(2)))",
        "let v = via(Wc())",
        // The reversed orders passed before this change: they are controls.
        "let v = pick(wrap(Some(2)), [1])",
        "let v = pick(g([Some(2)]), [1])",
        "let v = pick(unbox(Bx(v: Some(2))), 1)",
        "let v = pick(mk(Some(2)), Bx(v: 1))",
        // The `Some` is not returned, so the call holds no optional: the array binds first.
        "let v = pick([1], k2(Some(1), [2]))",
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let c = true\n    let holder = Holder()\n    {row}\n}}"
        );
        clean_row(row, &src);
    }
    for (row, wanted) in [
        ("let v = pick(1, if c { 2 } else { None })", vec![]),
        (
            "let v = pick(1, match c {\n true => Some(2)\n false => None\n })",
            vec![],
        ),
        ("let v = pick(if c { 2 } else { None }, 1)", vec![]),
        ("let v = pick([1], [Some(2)])", vec![]),
        ("let v = pick([1], [None, Some(2)])", vec![]),
        ("let v = pick([[1]], [[Some(2)]])", vec![]),
        ("let v = pick([1], id([Some(2)]))", vec![]),
        ("let v = k(1, [Some(2)])", vec![]),
        ("let v = pick([1], wrap(if c { 2 } else { None }))", vec![]),
        ("let v = pick([[1]], wrap([Some(2)]))", vec![]),
        ("let v = pick([1], g([Some(2)]))", vec![]),
        ("let v = pick([1], dbg([Some(2)]))", vec![]),
        ("let v = pick(k2(Some(1), [2]), [Some(3)])", vec![]),
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let c = true\n    let holder = Holder()\n    {row}\n}}"
        );
        let wanted: Vec<_> = (wanted.into_iter())
            .map(|(code, text)| (code, in_row(&src, row, text)))
            .collect();
        codes(&src, &wanted);
    }
}

/// The declarations of the rows that rank a call from the places of its returned parameter. `x` is
/// a `u8` in `main`.
const PLACES_DECLS: &str = "fn k2<T, U>(_a: T, b: U) -> U { b }\n\
    fn h<T>(a: T, _b: T?) -> T { a }\n\
    fn pick<T>(_a: T, b: T) -> T { b }\n\
    fn opt<T>(x: T) -> T? { Some(x) }\n\
    fn id<T>(x: T) -> T { x }\n\
    fn g<T>(a: T, _xs: [T?]) -> T { a }\n\
    struct Bx<T> {\n    v: T?\n}\n\
    fn gb<T>(a: T, _b: Bx<T?>) -> T { a }\n\
    fn q<T>(a: T, _b: T?) -> T? { Some(a) }\n\
    struct Mk {\n    n: i64\n    fn o<T>(self, x: T) -> T? { Some(x) }\n}\n";

/// `row` in a `main` that has `x: u8`, after the `PLACES_DECLS`. It is the only statement, so its
/// text is at the line `decls + 3`.
fn places_main(row: &str) -> String {
    format!("{PLACES_DECLS}fn main() {{\n    let x: u8 = 3\n    {row}\n}}")
}

/// The place of `needle` in `row`, which `places_main` put in `src`.
fn in_row(src: &str, row: &str, needle: &str) -> (usize, usize) {
    let start = src.rfind(row).expect("the program should hold the row");
    let inside = row.find(needle).expect("the row should hold the text");
    line_col(src, start + inside)
}

/// Only an argument at a place of the returned type parameter gives a call its type. `k2(a, b)`
/// returns `b`, so it ranks as `id(b)` ranks, whatever `a` is: a literal, a `u8`, an array, a
/// string or a `None`. Before, the `1` of `k2(1, 2)` made the call `Concrete` with `U = i64`, and
/// `[x, k2(1, 2)]` was rejected. The rows with `id` are controls: they passed before. A `k2` row
/// has the result of its `id` row.
#[test]
fn a_call_should_rank_from_the_places_of_its_returned_parameter() {
    with_prelude();
    for (row, expected) in [
        ("print([x, k2(1, 2)])", None),
        ("print([x, k2(x, 2)])", None),
        ("print([[x], k2(1, [])])", None),
        ("print(k2(1, 2) + x)", None),
        ("print([k2(1, 2), x])", None),
        ("print([x, k2(1, x)])", None),
        ("print([x, k2(\"s\", 2)])", None),
        ("print([k2(1, 2), 2.5])", None),
        ("print([k2(x, 2), x])", None),
        ("print([x, k2([1], 2)])", None),
        ("print([x, k2(1, None)])", None),
        // The elements are a join (Task 5c): the literal in `Some(1)` or `opt(1)` takes the `u8`
        // of `x` (the unify rule), as in `if c { Some(1) } else { x }`, and `x` converts.
        ("print([Some(1), x])", None),
        ("print([opt(1), x])", None),
        // The literal at the returned place still has to fit the type that the others give.
        (
            "print([x, k2(1, 300)])",
            Some((Code::IntegerDoesNotFit, "300")),
        ),
        // Nothing gives `T`, which the call returns: it is reported.
        ("print([x, k2(None, 2)])", Some((Code::CannotInfer, "k2"))),
        // The controls.
        ("print([x, id(2)])", None),
        ("print([[x], id([])])", None),
        ("print(id(2) + x)", None),
        ("print([id(2), x])", None),
        ("print([x, id(None)])", None),
        (
            "print([x, id(300)])",
            Some((Code::IntegerDoesNotFit, "300")),
        ),
    ] {
        let src = places_main(row);
        let found = expected.map(|(code, needle)| (code, in_row(&src, row, needle)));
        codes_row(row, &src, found.as_slice());
    }
}

/// An optional at a place `T?` fills that `?`: it does not make `T` an optional, so the call that
/// has it does not hold an optional (see `Ranked::holds_optional`). `pick(h(1, Some(2)), Some(3))`
/// binds `T = i64?` from `Some(3)`, as the reversed order does. Before, the `Some(2)` made the `h`
/// call hold an optional, `pick` checked it first and bound `T = i64`, and `Some(3)` was rejected
/// (#325). An optional at a place `[T?]` or `Bx<T?>` fills the same `?`.
#[test]
fn an_optional_at_a_lifted_place_should_not_make_the_call_hold_one() {
    with_prelude();
    for row in [
        "print(pick(h(1, Some(2)), Some(3)) ?? 0)",
        "print(pick(h(1, None), Some(3)) ?? 0)",
        "print(pick(g(1, [Some(2)]), Some(3)) ?? 0)",
        "print(pick(gb(1, Bx(v: Some(2))), Some(3)) ?? 0)",
        // The reversed order and the controls passed before.
        "print(pick(Some(3), h(1, Some(2))) ?? 0)",
        "print(pick(Some(3), g(1, [Some(2)])) ?? 0)",
        "print(pick(Some(3), gb(1, Bx(v: Some(2)))) ?? 0)",
        "let v: i64? = h(1, Some(2))\n    print(v ?? 0)",
        "let v: i64? = h(1, None)\n    print(v ?? 0)",
        "let v: i64? = g(1, [Some(2)])\n    print(v ?? 0)",
        // A `T` place that holds the optional still does.
        "print(pick(id(Some(2)), 3) ?? 0)",
    ] {
        clean_row(row, &places_main(row));
    }
}

/// A value that makes an optional inside its optional is `Ranked::nested`: `Some(Some(2))`,
/// `opt(Some(2))`, and a `Some` of an `if`, a call or a `dbg` that makes an optional. A call
/// that returns `T` and has a nested argument at a place `T?` is an optional, for the optional
/// at that place is the `T` that the call returns. So a context `i64?` meets its return type
/// whole, and `h(1, Some(Some(2)))` is valid. Before, the context met the payload, `T = i64`, and
/// the argument was rejected (#325).
#[test]
fn a_nested_optional_at_a_lifted_place_should_make_the_call_an_optional() {
    with_prelude();
    for row in [
        "let v: i64? = h(1, Some(Some(2)))\n    print(v ?? 0)",
        "let v: i64? = h(1, opt(Some(2)))\n    print(v ?? 0)",
        "let v: i64? = h(1, Some(h(Some(2), None)))\n    print(v ?? 0)",
        "let v: i64? = h(1, id(Some(Some(2))))\n    print(v ?? 0)",
        "let v: i64? = h(1, dbg(Some(Some(2))))\n    print(v ?? 0)",
        "let v: i64? = h(1, Some(None))\n    print(v ?? 0)",
        "let v: u8? = h(1, Some(Some(2)))\n    print(v ?? 0)",
        // The context is an optional of an optional, so its payload is the optional that `T`
        // is. Meeting the context whole would make `T = i64??` and reject the `1`.
        "let v: i64?? = h(1, Some(Some(2)))\n    print((v ?? None) ?? 0)",
        "let v: u8?? = h(1, Some(Some(2)))\n    print((v ?? None) ?? 0)",
        "let v: i64?? = h(1, opt(Some(2)))\n    print((v ?? None) ?? 0)",
        // A context with more optionals than `q` makes meets its payload, so `T = i64?`.
        "let v: i64??? = q(1, Some(Some(2)))\n    print(((v ?? None) ?? None) ?? 0)",
        // A safe call flattens only the optional that it adds, so `m?.o(Some(2))` is an `i64??`.
        "let m: Mk? = Some(Mk(n: 1))\n    let v: i64? = h(1, m?.o(Some(2)))\n    print(v ?? 0)",
        // Both are optionals, and `Some(2)` fills the `?`.
        "let v: i64?? = h(Some(1), Some(Some(2)))\n    print((v ?? None) ?? 0)",
        // The call is an optional beside `pick`, so a plain argument is an optional beside it.
        "print(pick(h(1, Some(Some(2))), 3) ?? 0)",
        "print(pick(h(1, Some(Some(2))), Some(3)) ?? 0)",
        "print(pick(1, h(1, Some(Some(2)))) ?? 0)",
        // The element of the array is a member of the call's join (Task 5c), as the `Some` of `h`
        // is: `T = i64?`, and the `1` converts.
        "let v: i64? = g(1, [Some(Some(2))])\n    print(v ?? 0)",
    ] {
        clean_row(row, &places_main(row));
    }
    for (row, wanted) in [
        (
            "let v: i64? = h(1, Some(if x > 0 { Some(2) } else { None }))\n    print(v ?? 0)",
            vec![],
        ),
        // S25 in the spec: one E0032, as the closed result needs two wraps
        (
            "let v: i64?? = h(1, Some(2))\n    print((v ?? None) ?? 0)",
            vec![(Code::Mismatch, "h(1")],
        ),
    ] {
        let src = places_main(row);
        let wanted: Vec<_> = (wanted.into_iter())
            .map(|(code, text)| (code, in_row(&src, row, text)))
            .collect();
        codes(&src, &wanted);
    }
}

/// A call that returns `T?` is an optional of an optional when its argument at a place `T` is an
/// optional. A context `i64??` meets its return type whole, so `T = i64?`. Before, the context
/// met the payload, and `opt(Some(2))` was rejected.
#[test]
fn a_call_that_returns_an_optional_parameter_should_meet_a_nested_optional_context() {
    with_prelude();
    for row in [
        "let w: i64?? = opt(Some(2))\n    print((w ?? None) ?? 0)",
        "let w: i64?? = Mk(n: 1).o(Some(2))\n    print((w ?? None) ?? 0)",
        "let w: i64?? = q(1, Some(2))\n    print((w ?? None) ?? 0)",
        // A nested optional at the place `T?` makes `T` an optional: the context meets the return
        // type whole when it has two optionals, and its payload when it has more.
        "let w: i64?? = q(1, Some(Some(2)))\n    print((w ?? None) ?? 0)",
        "let w: i64?? = q(1, opt(Some(2)))\n    print((w ?? None) ?? 0)",
        "let w: i64??? = q(1, opt(Some(2)))\n    print(((w ?? None) ?? None) ?? 0)",
        // An optional at a place `T` proves only that `T` is an optional, so the call makes two
        // optionals at least. A context with more optionals meets its payload.
        "let v: i64??? = q(Some(1), Some(2))\n    print(v != None)",
        "let v: i64???? = q(Some(1), Some(Some(Some(2))))\n    print(v != None)",
        "let v: i64??? = q(opt(1), Some(2))\n    print(v != None)",
        "let m: Mk? = Some(Mk(n: 1))\n    let v: i64??? = q(m?.o(1), Some(2))\n    print(v != None)",
    ] {
        clean_row(row, &places_main(row));
    }
    // AND each row of the S25 list in the spec is one E0032 at the call: the closed result needs
    // two wraps, and the open form fails
    for (row, call) in [
        (
            "let v: i64???? = q(Some(1), Some(Some(2)))\n    print(v != None)",
            "q(",
        ),
        (
            "let v: i64???? = q(Some(1), opt(Some(2)))\n    print(v != None)",
            "q(",
        ),
        (
            "let v: i64??? = h(opt(1), opt(Some(2)))\n    print(v != None)",
            "h(",
        ),
        (
            "let m: Mk? = Some(Mk(n: 1))\n    let v: i64??? = h(m?.o(1), opt(Some(2)))\n    print(v != None)",
            "h(",
        ),
    ] {
        let src = places_main(row);
        codes(&src, &[(Code::Mismatch, in_row(&src, row, call))]);
    }
}

/// A context of `i64?` or `u8?` meets the return type whole, and not its payload, when an argument
/// holds the optional at a place of the returned parameter. The place can be in an array or a
/// class, also in a call that is the argument. Before, the context met the payload, and
/// `Some(1)` was rejected.
#[test]
fn a_context_should_meet_a_call_whose_argument_holds_an_optional() {
    with_prelude();
    let decls = "fn first<T>(xs: [T]) -> T { xs[0] }\n\
        fn k<T>(a: T, b: [T]) -> T { a }\n\
        fn wrap<T>(x: T) -> [T] { [x] }\n\
        fn unbox<T>(b: Bx<T>) -> T { b.v }\n\
        struct Bx<T> {\n    v: T\n}\n";
    for row in [
        "let v: i64? = first([Some(1)])",
        "let v: u8? = first([Some(1)])",
        "let v: i64? = unbox(Bx(v: Some(1)))",
        "let v: u8? = unbox(Bx(v: Some(1)))",
        "let v: i64? = first(wrap(Some(1)))",
        "let v: u8? = first(wrap(Some(1)))",
        "let v: i64? = k(1, wrap(Some(2)))",
    ] {
        let src = format!("{decls}fn main() {{\n    {row}\n}}");
        clean_row(row, &src);
    }
    let row = "let v: i64? = k(1, [Some(2)])";
    let src = format!("{decls}fn main() {{\n    {row}\n}}");
    codes(&src, &[]);
}

/// A safe call (`receiver?.method(...)`) has an optional result, whatever the method returns, so
/// the call that holds it meets an optional context whole (`i64?`). Before, only a method that
/// returns an optional counted, and `id(b?.m(1))` reported "expected `i64`, found `i64?`".
#[test]
fn a_safe_call_should_make_the_call_that_holds_it_optional() {
    with_prelude();
    let decls = "fn id<T>(x: T) -> T { x }\n\
        fn pick<T>(a: T, b: T) -> T { a }\n\
        struct B {\n    fn m<T>(self, x: T) -> T { x }\n}\n\
        interface R {\n    fn r<T>(self, x: T) -> T\n}\n\
        struct Q: R {\n    fn r<T>(self, x: T) -> T { x }\n}\n\
        fn via<X: R>(x: X?) -> i64? { id(x?.r(1)) }\n";
    for row in [
        "let r: i64? = id(b?.m(1))",
        "let r: u8? = id(b?.m(1))",
        "let r = id(b?.m(1))",
        "let r: i64? = id(dbg(b?.m(1)))",
        "let r: i64? = id({ b?.m(1) })",
        "let r: i64? = id(if c { b?.m(1) } else { 1 })",
        "let r: i64? = pick(1, b?.m(1))",
        "let r: i64? = pick(b?.m(1), 1)",
        "let r: i64? = pick(None, b?.m(1))",
        "let r = pick(1, b?.m(1))",
        "let r = [b?.m(1), 2]",
        "let r = b?.m(1) == 2",
        "let r = via(q)",
    ] {
        let src = format!(
            "{decls}fn main() {{\n    let c = true\n    let b: B? = B()\n    let q: Q? = Q()\n    {row}\n}}"
        );
        clean_row(row, &src);
    }
}

/// A name that a branch binds hides an outer local of the same name while ranking, as it does
/// while checking: the call on the branch's local is the one that runs, and the outer local has
/// no method `m` to be checked against it.
#[test]
fn a_branch_local_should_hide_an_outer_local_while_ranking() {
    with_prelude();
    for row in [
        "let r: u8? = id(if c {\n let b = B()\n none_of(b.m(5))\n } else {\n Some(1)\n })",
        "let r: u8? = id(match o {\n Some(b) => none_of(b.m(5))\n None => Some(1)\n })",
        "let r: u8? = id(if let b = o {\n none_of(b.m(5))\n } else {\n Some(1)\n })",
    ] {
        let src = format!(
            "{TRANSPARENT_DECLS}struct A {{\n    x: i64\n}}\n\
             struct B {{\n    fn m<T>(self, x: T) -> T {{ x }}\n}}\n\
             fn main() {{\n    let c = true\n    let o: B? = B()\n    let b = A(x: 1)\n    {row}\n    print(\"{{b.x}}\")\n}}"
        );
        clean_row(row, &src);
    }
}

/// A `T?` parameter takes an optional's payload, or a value the call wraps.
#[test]
fn an_optional_parameter_should_take_the_payload() {
    infers(&[
        ("fn g() -> i64? { opt(5) }", "opt", &["i64", "i64?"]),
        ("fn g(n: i64?) -> i64? { opt(n) }", "opt", &["i64", "i64?"]),
        ("fn g() {\n    let x = opt(5)\n}", "opt", &["i64", "i64?"]),
    ]);
}

/// An argument that needs context is checked against its parameter once the others bind it.
#[test]
fn arguments_that_need_context_should_wait_for_it() {
    infers(&[
        (
            "fn g() {\n    let xs: [i64] = id(id([]))\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        (
            "fn g(c: bool) {\n    let xs: [i64] = id(if c { [] } else { [] })\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        (
            "fn g(c: bool) -> [i64] {\n    let xs: [i64] = id(if c { return [] } else { [] })\n    xs\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        (
            "fn g() {\n    let xs: [i64] = id({ [] })\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        (
            "fn g() {\n    let xs: [[i64]] = id([[], []])\n}",
            "id",
            &["[[i64]]", "[[i64]]"],
        ),
        (
            "fn g() {\n    let s: Stack<i64> = id(Stack(top: None))\n}",
            "id",
            &["Stack<i64>", "Stack<i64>"],
        ),
        (
            "fn g() {\n    let w: Wrap<[i64]> = id(Wrap.W([]))\n}",
            "Wrap",
            &["[i64]", "Wrap<[i64]>"],
        ),
    ]);
}

/// An argument with no `[]`, `None` or generic name to bind binds on its own, whatever its
/// form.
#[test]
fn other_arguments_should_bind_on_their_own() {
    infers(&[
        (
            "fn g() {\n    let x = id(make_ints())\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        // A call given its type arguments.
        (
            "fn g() {\n    let x = id(make<i64>())\n}",
            "id",
            &["[i64]", "[i64]"],
        ),
        (
            "fn g(xs: [i64]) {\n    let n = id(xs.len())\n}",
            "id",
            &["i64", "i64"],
        ),
        (
            "fn g(c: bool) {\n    let n = id(if c { 1 } else { 2 })\n}",
            "id",
            &["i64", "i64"],
        ),
        (
            "fn g(b: Box<i64>) {\n    let x = id(b.v)\n}",
            "id",
            &["i64", "i64"],
        ),
    ]);
}

/// Whether an argument needs context goes by what its names resolve to: the innermost binding
/// in scope for a call's callee, and a local before a variant.
#[test]
fn context_should_follow_name_resolution() {
    codes(
        &with_generics(
            "fn g() {\n    let make = 42\n    print(make)\n    let xs: [i64] = id(make())\n}",
        ),
        &[(Code::FunctionNotFound, (4, 24))],
    );
    infers(&[(
        "fn g() -> i64 {\n    let Leaf = 1\n    id(Leaf)\n}",
        "id",
        &["i64", "i64"],
    )]);
}

/// Inside a generic body, the caller's parameters are fixed types that bind the callee's.
#[test]
fn callee_params_should_not_be_the_callers() {
    infers(&[
        (
            "fn g<T>(xs: [T]) -> T? { first(xs) }",
            "first",
            &["T", "T?"],
        ),
        ("fn h<T>(x: T) -> [T] { wrap(x) }", "wrap", &["T", "[T]"]),
    ]);
}

/// A field, a method's signature and a pattern's payload take the receiver's or the
/// scrutinee's arguments, and coverage splits the substituted payload.
#[test]
fn members_and_patterns_should_substitute_the_arguments() {
    for line in [
        "fn g(s: Stack<string>) -> Cell<string>? { s.top }",
        "fn g(mut s: Stack<i64>) { s.top = None }",
        "fn g(o: Opt2<bool>) -> i64 {\n    match o {\n        Opt2.S(true) => 1\n        Opt2.S(false) => 2\n        Opt2.N => 3\n    }\n}",
        "fn g(o: Opt2<i64>) -> i64 {\n    match o {\n        Opt2.S(n) => n\n        Opt2.N => 0\n    }\n}",
        "struct Q<T> {\n    v: T\n    fn put(self, x: T) {}\n}\nfn g(q: Q<i64>) { q.put(1) }",
    ] {
        clean(&with_generics(line));
    }
}

/// An argument that may exit after one whose type names a parameter, or a generic enum's
/// variant, spills it, as for a call of a declaration that is not generic.
#[test]
fn generic_calls_should_spill_their_arguments() {
    contains(
        &with_generics("fn h<T>(x: T, c: bool) {\n    take(x, if c { return } else { 0 })\n}"),
        &["(let #2 x#0)"],
    );
    contains(
        &with_generics(
            "fn k(w: Wrap<string>, n: i64) {}\nfn h(s: string, c: bool) {\n    k(Wrap.W(s), if c { return } else { 0 })\n}",
        ),
        &["(let #2 (variant Wrap.W s#0))"],
    );
}

/// A generic call that cannot bind a parameter, or whose argument or list cannot fit, reports
/// that once, and so does each mistake a call of a declaration that is not generic can make.
#[test]
fn a_generic_call_that_does_not_check_should_report_once() {
    let infer = |at| vec![(Code::CannotInfer, at)];
    let arguments = |at| vec![(Code::TypeArguments, at)];
    let argument = |at| vec![(Code::TypeArgument, at)];
    for (line, expected) in [
        // The expected type fits the result alone, and `n` contradicts it.
        (
            "fn g() {\n    let n: i64 = 1\n    let x: f64 = id(n)\n}",
            vec![(Code::Mismatch, (3, 21))],
        ),
        ("fn g() {\n    let x = first([])\n}", infer((2, 13))),
        ("fn g() {\n    let t = Tree.Leaf\n}", infer((2, 13))),
        ("fn g() {\n    let x = id(make())\n}", infer((2, 13))),
        (
            "fn g(b: Box<i64>) {\n    let x = b.map_all([])\n}",
            infer((2, 15)),
        ),
        // An argument that cannot fit its parameter binds nothing, and is the call's error.
        (
            "fn g() {\n    let x = first(5)\n}",
            vec![(Code::Mismatch, (2, 19))],
        ),
        // Arguments that conflict for one parameter are the call's error.
        (
            "fn g() {\n    let x = pair(1, \"a\")\n}",
            vec![(Code::Mismatch, (2, 13))],
        ),
        (
            "fn g() {\n    let x = id(Leaf)\n}",
            vec![(Code::CannotInfer, (2, 13)), (Code::BareVariant, (2, 16))],
        ),
        (
            "fn f<T>(o: Opt2<T>) -> i64 {\n    match o { Opt2.N => 0 }\n}",
            vec![(Code::NonExhaustive, (2, 5))],
        ),
        (
            "fn g() -> Tree<i64> { Tree.Node<i64>(Tree.Leaf, 5, Tree.Leaf) }",
            arguments((1, 32)),
        ),
        (
            "fn g() {\n    let x = first<i64, string>([])\n}",
            arguments((2, 18)),
        ),
        // Only `Option` has the variants `Some` and `None`.
        (
            "fn g() {\n    let x = Tree.Some<i64>(1)\n}",
            vec![(Code::UnknownVariant, (2, 18))],
        ),
        (
            "fn g(c: Cell<i64>?) -> bool {\n    Tree<i64>.None == c\n}",
            vec![(Code::UnknownVariant, (2, 15))],
        ),
        (
            "fn g() {\n    let x = Box(v: 1).map_all<f64, f64>(2.5)\n}",
            arguments((2, 30)),
        ),
        // `never` binds only what nothing else does.
        (
            "fn g() {\n    let x = id(panic(\"x\"))\n}",
            argument((2, 16)),
        ),
        (
            "fn g() {\n    let x = pair(panic(\"x\"), 1)\n}",
            vec![(Code::NoValue, (2, 18))],
        ),
        // A variant's base is a type, which no assignment takes.
        (
            "fn g() {\n    Tree<i64>.Leaf = 1\n}",
            vec![(Code::TypeAsValue, (2, 5))],
        ),
        (
            "fn g() {\n    let x = id(1, 2)\n}",
            vec![(Code::ArgumentCount, (2, 13))],
        ),
        (
            "fn g() {\n    let x = id(x: 1)\n}",
            vec![(Code::LabeledArgument, (2, 16))],
        ),
        (
            "fn g() {\n    let c = Cell(value: 1)\n}",
            vec![(Code::MissingField, (2, 13))],
        ),
        (
            "fn g() {\n    let c = Cell(next: None, value: 1)\n}",
            vec![(Code::FieldOutOfOrder, (2, 18))],
        ),
        (
            "fn g() {\n    let t = Tree.Node(Tree.Leaf, 5)\n}",
            vec![(Code::ArgumentCount, (2, 13))],
        ),
    ] {
        codes(&with_generics(line), &expected);
    }
}

/// The new form of `CannotInfer` is at the callee's name, with a help, and so is the list on a
/// variant.
#[test]
fn cannot_infer_should_be_reported_at_the_callee_name() {
    let src = with_generics("fn g() {\n    let x = first([])\n}");
    let d = diagnostic(&src, Code::CannotInfer, (2, 13, "first"), &[]);
    assert!(d.help().is_some());
    let src = with_generics("fn g() {\n    let t = Tree.Leaf\n}");
    diagnostic(&src, Code::CannotInfer, (2, 13, "Tree.Leaf"), &[]);
    let src = with_generics("fn g() -> Tree<i64> { Tree.Node<i64>(Tree.Leaf, 5, Tree.Leaf) }");
    let d = diagnostic(&src, Code::TypeArguments, (1, 32, "<i64>"), &[]);
    assert!(d.help().is_some());
}

/// An argument that binds a type parameter apart from the call's context is reported at the
/// argument, in every kind of generic call, and the call adds no error of its own.
#[test]
fn an_argument_that_contradicts_the_context_should_be_reported_at_the_argument() {
    with_prelude();
    for (line, at) in [
        // A built-in variant, a function, a user variant, a class and a method.
        (
            "fn g() {\n    let r: Result<i64, string> = Ok(\"x\")\n}",
            (2, 37, "\"x\""),
        ),
        (
            "fn g() {\n    let r: Result<i64, string> = Ok(1.5)\n}",
            (2, 37, "1.5"),
        ),
        ("fn g(n: i64) {\n    let b: string = id(n)\n}", (2, 24, "n")),
        (
            "fn g(n: i64) {\n    let o: Opt2<string> = Opt2.S(n)\n}",
            (2, 34, "n"),
        ),
        (
            "fn g(n: i64) {\n    let c: Box<string> = Box(v: n)\n}",
            (2, 33, "n"),
        ),
        (
            "fn g(b: Box<i64>, n: i64) {\n    let r: [string] = b.map_all(n)\n}",
            (2, 33, "n"),
        ),
    ] {
        let src = with_generics(line);
        diagnostic(&src, Code::Mismatch, at, &[]);
    }
}

/// A blamed argument leaves one error for the call: the later arguments meet the type that the
/// context gives, and an argument that was rejected before keeps the call as it is.
#[test]
fn a_blamed_argument_should_be_the_only_error_of_its_call() {
    let pick = "fn pick<T>(a: T, b: T) -> T {\n    a\n}\n";
    for (body, at, secondary) in [
        // `1`, `None` and `[]` meet the `T` of the context, not the `string` that `s` bound.
        (
            "fn g(s: string) {\n    let x: [i64] = pair(s, 1)\n}",
            (5, 25, "s"),
            &[][..],
        ),
        (
            "fn g(s: string) {\n    let x: [i64?] = pair(s, None)\n}",
            (5, 26, "s"),
            &[],
        ),
        (
            "fn g(s: string) {\n    let x: [[i64]] = pair(s, [])\n}",
            (5, 27, "s"),
            &[],
        ),
        // `n` was rejected beside `s` already, which is the only error. The argument that bound
        // `T` has the label.
        (
            "fn g(s: string, n: i64) {\n    let x: [i64] = pair(s, n)\n}",
            (5, 28, "n"),
            &[(5, 25)],
        ),
        (
            "fn g(s: string, n: i64) {\n    let x: string = pick(n, s)\n}",
            (5, 29, "s"),
            &[(5, 26)],
        ),
    ] {
        let src = with_generics(&format!("{pick}{body}"));
        diagnostic(&src, Code::Mismatch, at, secondary);
    }
    // `B` has no part in the context, so the join of `s` and `1` has no direction: one E0032 at
    // the call (ADR 0052). `n` gets the directed report from the context.
    let src = with_generics(
        "fn two_b<A, B>(a: A, b: B, c: B) -> [A] {\n    [a]\n}\nfn g(n: i64, s: string) {\n    let x: [string] = two_b(n, s, 1)\n}",
    );
    codes(
        &src,
        &[(Code::Mismatch, (5, 23)), (Code::Mismatch, (5, 29))],
    );
    // `panic` never finishes, so it has no value, and no type to blame.
    let src = with_generics(&format!(
        "{pick}fn g(n: i64) {{\n    let x: [string] = pair(panic(\"x\"), n)\n}}"
    ));
    codes(&src, &[(Code::NoValue, (5, 28)), (Code::Mismatch, (5, 40))]);
    // A `unit` argument has no value, which its own error says.
    let src = with_generics(&format!(
        "{pick}fn u() {{}}\nfn g(n: i64) {{\n    let x: [string] = pair(u(), n)\n}}"
    ));
    codes(&src, &[(Code::NoValue, (6, 28)), (Code::Mismatch, (6, 33))]);
}

/// Type arguments that the call writes are the call's own, so a mismatch with the context stays
/// at the call.
#[test]
fn a_call_with_written_type_arguments_should_report_a_mismatch_at_the_call() {
    for (body, at) in [
        (
            "fn g(n: i64) {\n    let x: f64 = id<i64>(n)\n}",
            (2, 18, "id<i64>(n)"),
        ),
        (
            "fn g(n: i64) {\n    let x: string = id<i64>(n)\n}",
            (2, 21, "id<i64>(n)"),
        ),
        (
            "fn g(n: i64) {\n    let x: Box<f64> = Box<i64>(v: n)\n}",
            (2, 23, "Box<i64>(v: n)"),
        ),
    ] {
        let src = with_generics(body);
        diagnostic(&src, Code::Mismatch, at, &[(2, 12)]);
    }
}

/// Only an argument that contradicts the context is reported: one that fits, or that no
/// parameter of the context reaches, is not. The context meets the type of the call whole, or
/// by its payload.
#[test]
fn an_argument_that_fits_the_context_should_not_be_reported() {
    let two = "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn both<A, B>(a: A, b: B) -> Two<A, B> {\n    Two(a: a, b: b)\n}\nfn first_of<A, B>(a: A, b: B) -> [A] {\n    [a]\n}\n";
    for (body, at) in [
        // `s` fits `string`, which the context gives `B`.
        (
            "fn g(n: i64, s: string) {\n    let x: Two<f64, string> = both(n, s)\n}",
            (12, 36, "n"),
        ),
        // The context gives `B` nothing, and `s` binds it.
        (
            "fn g(n: i64, s: string) {\n    let x: [string] = first_of(n, s)\n}",
            (12, 32, "n"),
        ),
        // The type of the call meets the payload of an optional context.
        (
            "fn g(s: string) {\n    let x: [i64]? = wrap(s)\n}",
            (12, 26, "s"),
        ),
        // The context is an optional that the argument's type is not.
        (
            "fn g(s: string) {\n    let x: i64? = id(s)\n}",
            (12, 22, "s"),
        ),
    ] {
        let src = with_generics(&format!("{two}{body}"));
        diagnostic(&src, Code::Mismatch, at, &[]);
    }
}

/// A context that the call's type can meet, whole or by its payload, leaves a call clean, and one
/// it cannot meet by itself keeps the error at the call.
#[test]
fn a_context_that_fits_or_does_not_fit_alone_should_keep_its_report() {
    clean(&with_generics(
        "fn g(z: i64?) {\n    let y: i64?? = id(z)\n}",
    ));
    clean(&with_generics("fn g() {\n    let x: i64? = id(5)\n}"));
    clean(&with_generics("fn g(n: i64) {\n    let x: i64? = id(n)\n}"));
    // `[T]` meets no `string`, so the context says nothing of the argument.
    let src = with_generics("fn g(n: i64) {\n    let s: string = wrap(n)\n}");
    diagnostic(&src, Code::Mismatch, (2, 21, "wrap(n)"), &[(2, 12)]);
    // `T?` meets a value that is not optional, which a result cannot: `string?` is no `string`.
    let src = with_generics("fn g(ns: [i64]) {\n    let x: string = first(ns)\n}");
    diagnostic(&src, Code::Mismatch, (2, 21, "first(ns)"), &[(2, 12)]);
    let src = with_generics("fn g(ns: [string]) {\n    let x: string = first(ns)\n}");
    diagnostic(&src, Code::Mismatch, (2, 21, "first(ns)"), &[(2, 12)]);
    // `n` is a whole argument at a place of `T`: when the closed form fails, the call opens at
    // `T = i64?`, and `n` wraps once (Q19, "Open when closed fails"). Valid; `main` gave E0032.
    clean(&with_generics(
        "fn g(n: i64) {\n    let xs: [i64?] = wrap(n)\n}",
    ));
}

/// A type parameter and a built-in type take no type arguments.
#[test]
fn parameters_and_built_ins_should_take_no_type_arguments() {
    codes(
        "fn g<T>(x: T<i64>, y: i64<bool>) {}\nfn main() {}",
        &[
            (Code::TypeArguments, (1, 13)),
            (Code::TypeArguments, (1, 26)),
        ],
    );
}

/// A generic call's arguments in each form reach the report of a non-generic one, and an
/// argument whose type cannot fit its parameter's leaves the parameter to the others.
#[test]
fn generic_arguments_that_do_not_check_should_report_as_other_arguments() {
    let two = "struct Two<A, B> {\n    a: A\n    b: B\n}\n";
    for (line, expected) in [
        // A method that takes no type arguments of its own is reported once.
        (
            "fn g(mut p: Pile<i64>) {\n    p.push<i64>(1)\n}".to_string(),
            vec![(Code::TypeArguments, (2, 11))],
        ),
        // A variant's misplaced list leaves nothing to infer.
        (
            "fn g() {\n    let x = id(Wrap.W<i64>([]))\n}".into(),
            vec![(Code::TypeArguments, (2, 22))],
        ),
        // A unification that fails part way undoes what it bound, which `1` then binds.
        (
            format!(
                "{two}fn same<T>(t: Two<T, T>, x: T) {{}}\nfn g(t: Two<string, bool>) {{\n    same(t, 1)\n}}"
            ),
            vec![(Code::Mismatch, (7, 10))],
        ),
        // A parameter's type that is not found may be what would have bound it.
        (
            "fn f<T>(x: Nope<T>) -> T { panic(\"x\") }\nfn g() {\n    let y = f(1)\n}".into(),
            vec![(Code::UnknownType, (1, 12))],
        ),
        (
            "struct Bad<T> {\n    v: Nope<T>\n}\nfn g() {\n    let b = Bad(v: 1)\n}".into(),
            vec![(Code::UnknownType, (2, 8))],
        ),
        // The expected type fits the result alone, and `n` for `A` is reported against it.
        (
            format!(
                "{two}fn both<A, B>(a: A, b: B) -> Two<A, B> {{ Two(a: a, b: b) }}\nfn g(n: i64) {{\n    let x: Two<f64, [i64]> = both(n, [])\n}}"
            ),
            vec![(Code::Mismatch, (7, 35))],
        ),
        (
            "fn g() {\n    let x = Wrap.W([])\n}".into(),
            vec![(Code::CannotInfer, (2, 13))],
        ),
        // A variant that fits waits for the call around it, which reports.
        (
            "fn g() {\n    let x = id(Wrap.W([]))\n}".into(),
            vec![(Code::CannotInfer, (2, 13))],
        ),
        // A block with no tail is a `unit`, which binds `T`.
        ("fn g() {\n    let x = id({ let y = 1 })\n}".into(), vec![]),
        (
            "fn bad<T>(x: T, y: Nope) {}\nfn g() {\n    bad(1, 2)\n}".into(),
            vec![(Code::UnknownType, (1, 20))],
        ),
        (
            format!(
                "{two}fn f(a: i64, b: i64, c: i64, d: i64) {{\n    let x = Two(a: a < b, c > (d))\n}}"
            ),
            vec![(Code::TypeArguments, (6, 20))],
        ),
        (
            "fn both<T>(b: Box<T>, x: T) {}\nfn g() {\n    both(Pile<string>(top: None), 1)\n}"
                .into(),
            vec![(Code::Mismatch, (3, 10))],
        ),
        (
            "fn both<T>(o: Opt2<T>, x: T) {}\nfn g() {\n    both(Wrap.W(\"a\"), 1)\n}".into(),
            vec![(Code::Mismatch, (3, 10))],
        ),
        // A labeled variant is an error, and a missing name too. A call with a missing name has
        // a failed part, so it is untyped (the call row of S14), and the `let` adds no mismatch.
        (
            "fn g() {\n    let n: i64 = Wrap.W(x: 1)\n}".into(),
            vec![(Code::LabeledArgument, (2, 25))],
        ),
        (
            "fn g() {\n    let n: i64 = Tree.Node(Tree<i64>.Leaf, nope, Tree.Leaf)\n}".into(),
            vec![(Code::BindingNotFound, (2, 44))],
        ),
        (
            "fn g() {\n    let n: i64 = Cell(value: 1, next: nope)\n}".into(),
            vec![(Code::BindingNotFound, (2, 39))],
        ),
        (
            "enum Mix<T> { M(x: T, T) }\nfn g() {\n    let m = Mix.M(x: 1, 2)\n}".into(),
            vec![(Code::MixedLabels, (1, 23))],
        ),
        (
            "enum Lab<T> { P(x: T, y: T) }\nfn g() {\n    let p = Lab.P(y: 1, x: 2)\n}".into(),
            vec![(Code::FieldOutOfOrder, (3, 19))],
        ),
        (
            "fn g() {\n    let x = E.map<string>(\"a\")\n}".into(),
            vec![(Code::MemberKind, (2, 15))],
        ),
    ] {
        codes(&with_generics(&line), &expected);
    }
}

/// A generic method's call that cannot check reports once, whether it waits for context or
/// its receiver's type is not known.
#[test]
fn a_generic_method_call_that_does_not_check_should_report_once() {
    for (line, expected) in [
        // The generic method waits for `id`, which nothing binds.
        (
            "fn g(b: Box<i64>) {\n    let x = id(b.map_all([]))\n}".to_string(),
            vec![(Code::CannotInfer, (2, 13))],
        ),
        // The statements before a waiting block's value are checked, even when nothing binds.
        (
            "fn g(b: Box<i64>) {\n    let _ = id({ let n = nope; b.make() })\n}".into(),
            vec![
                (Code::CannotInfer, (2, 13)),
                (Code::BindingNotFound, (2, 26)),
            ],
        ),
        // A receiver whose type is not known waits for nothing, and reports its own error.
        (
            "fn g() {\n    let xs: [i64] = id(nope.b.make())\n}".into(),
            vec![(Code::BindingNotFound, (2, 24))],
        ),
        (
            "fn g(n: i64) {\n    let xs: [i64] = id(n.b.make())\n}".into(),
            vec![(Code::NoMember, (2, 26))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(b.nope.make())\n}".into(),
            vec![(Code::NoMember, (2, 26))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(b.nope())\n}".into(),
            vec![(Code::NoMember, (2, 26))],
        ),
        (
            "fn g() {\n    let xs: [i64] = id(nope.make())\n}".into(),
            vec![(Code::BindingNotFound, (2, 24))],
        ),
        // Each call's ranking finds the receiver checked already.
        (
            "fn g() {\n    let xs: [i64] = id(id(nope.b.make()))\n}".into(),
            vec![(Code::BindingNotFound, (2, 27))],
        ),
    ] {
        codes(&with_generics(&line), &expected);
    }
}

/// Ranking an argument checks a method's receiver, and the statements before a block's value,
/// once: what checking the argument reports, it reports once.
#[test]
fn work_done_ahead_should_not_be_done_again() {
    for (line, expected) in [
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id({ let n = nope; b.make() })\n}",
            vec![(Code::BindingNotFound, (2, 34))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [[i64]] = id([{ let n = nope; b.make() }])\n}",
            vec![(Code::BindingNotFound, (2, 37))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [i64] = id(id({ let n = nope; b.make() }))\n}",
            vec![(Code::BindingNotFound, (2, 37))],
        ),
        (
            "fn g(b: Box<i64>, c: bool) {\n    let xs: [i64] = id(if c { let n = nope; b.make() } else { let m = 1; b.make() })\n}",
            vec![(Code::BindingNotFound, (2, 39))],
        ),
        // A join checked again checks again what its first check ranked ahead. The closed
        // `string` of `f` is a typed poisoned left (the call row of S14), so the join is a
        // `string` and `let n: u8` reports it.
        (
            "struct Bx {\n    fn make<U>(self) -> [U] { [] }\n}\nfn f<T>(x: T) -> string { \"\" }\nfn g() {\n    let n: u8 = f(({ nope; Bx() }).make()) + \"x\"\n}",
            vec![
                (Code::CannotInfer, (6, 17)),
                (Code::Mismatch, (6, 17)),
                (Code::BindingNotFound, (6, 22)),
            ],
        ),
    ] {
        codes(&with_generics(line), &expected);
    }
}

/// A path before the `.` is not checked as a value, so a call on it does not wait.
#[test]
fn calls_on_paths_should_not_wait() {
    for (line, expected) in [
        (
            "fn g() {\n    let x = id(math.sqrt(2.0))\n}",
            vec![(Code::MathIdiom, (2, 16))],
        ),
        (
            "fn g() {\n    let t = id(Tree<i64>.Node(Tree.Leaf, 1, Tree.Leaf))\n}",
            vec![],
        ),
    ] {
        codes(&with_generics(line), &expected);
    }
}

/// An argument that would wait for context, with a call whose shape or declaration is wrong,
/// reports that, not the enclosing call's inference: it is checked with context when there is
/// some, else on its own.
#[test]
fn waiting_calls_should_report_their_own_shape() {
    for (line, expected) in [
        // A wrong count, or a label, of a function's, a method's, a class's or a variant's.
        (
            "fn g() {\n    let x = id(first())\n}",
            vec![(Code::ArgumentCount, (2, 16))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let x = id(b.map_all())\n}",
            vec![(Code::ArgumentCount, (2, 16))],
        ),
        (
            "fn g() {\n    let x = id(Box())\n}",
            vec![(Code::MissingField, (2, 16))],
        ),
        (
            "fn g() {\n    let x = id(Wrap.W())\n}",
            vec![(Code::ArgumentCount, (2, 16))],
        ),
        // With context, a wrong shape reports only itself.
        (
            "fn g() {\n    let x: [i64]? = id(first(xs: []))\n}",
            vec![(Code::LabeledArgument, (2, 30))],
        ),
        (
            "fn g(b: Box<i64>) {\n    let xs: [[i64]] = id(b.map_all(u: []))\n}",
            vec![(Code::LabeledArgument, (2, 36))],
        ),
        (
            "fn g() {\n    let w: Wrap<[i64]> = id(Wrap.W(x: []))\n}",
            vec![(Code::LabeledArgument, (2, 36))],
        ),
        (
            "enum Tag<T> { P(x: [T]) }\nfn g() {\n    let p: Tag<i64> = id(Tag.P(y: []))\n}",
            vec![(Code::NoMember, (3, 32))],
        ),
        (
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn g() {\n    let t: Two<[i64], [i64]> = id(Two(b: [], a: []))\n}",
            vec![(Code::FieldOutOfOrder, (6, 39))],
        ),
        (
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn g() {\n    let t = id(Two(b: [], a: []))\n}",
            vec![(Code::FieldOutOfOrder, (6, 20))],
        ),
        // Without, a labeled argument is still checked, as in the call alone.
        (
            "fn g() {\n    let _ = id(first(xs: []))\n}",
            vec![
                (Code::CannotInfer, (2, 16)),
                (Code::LabeledArgument, (2, 22)),
            ],
        ),
        (
            "fn g(b: Box<i64>) {\n    let _ = id(b.map_all(u: []))\n}",
            vec![
                (Code::CannotInfer, (2, 18)),
                (Code::LabeledArgument, (2, 26)),
            ],
        ),
        (
            "fn g() {\n    let x = id(Box(w: []))\n}",
            vec![(Code::NoMember, (2, 20))],
        ),
        (
            "fn g() {\n    let t = id(Tree.Leaf())\n}",
            vec![(Code::VariantForm, (2, 25))],
        ),
        (
            "enum Mix<T> { M(x: T, T) }\nfn g() {\n    let m = id(Mix.M(x: [], []))\n}",
            vec![(Code::MixedLabels, (1, 23))],
        ),
        // A parameter's or the return type that is not found poisons the call.
        (
            "fn f<T>(x: Nope<T>) -> [T] { [] }\nfn g() {\n    let y = id(f([]))\n}",
            vec![(Code::UnknownType, (1, 12))],
        ),
        (
            "fn f<T>(x: [T]) -> Nope<T> {}\nfn g() {\n    let y = id(f([]))\n}",
            vec![(Code::UnknownType, (1, 20))],
        ),
        (
            "fn f<T>(x: [T]) -> Nope<T> {}\nfn g() {\n    let y = f([])\n}",
            vec![(Code::UnknownType, (1, 20))],
        ),
        (
            "struct Bin {\n    fn put<U>(self, x: Nope<U>) -> [U] { [] }\n}\nfn g(b: Bin) {\n    let x = id(b.put([]))\n}",
            vec![(Code::UnknownType, (2, 24))],
        ),
        (
            "struct Bin {\n    fn put<U>(self, x: [U]) -> Nope<U> {}\n}\nfn g(b: Bin) {\n    let x = id(b.put([]))\n}",
            vec![(Code::UnknownType, (2, 32))],
        ),
        (
            "struct Bad<T> {\n    v: Nope<T>\n}\nfn g() {\n    let b = id(Bad(v: []))\n}",
            vec![(Code::UnknownType, (2, 8))],
        ),
        (
            "enum Bad<T> { P(Nope<T>) }\nfn g() {\n    let b = id(Bad.P([]))\n}",
            vec![(Code::UnknownType, (1, 17))],
        ),
    ] {
        codes(&with_generics(line), &expected);
    }
}

/// A named open `let` whose waiting inner call fails reports only the inner primary error.
#[test]
fn named_open_let_waiting_call_errors_should_defer_e0050() {
    let rows: [(&str, &str, Vec<Wanted>); 3] = [
        (
            "failed statement in waiting block inside id",
            "fn g(b: Box<i64>) {\n    let x = id({ let n = nope; b.make() })\n}",
            vec![(Code::BindingNotFound, (2, 26))],
        ),
        (
            "labeled argument in waiting function call inside id",
            "fn g() {\n    let x = id(first(xs: []))\n}",
            vec![(Code::LabeledArgument, (2, 22))],
        ),
        (
            "labeled argument in waiting method call inside id",
            "fn g(b: Box<i64>) {\n    let x = id(b.map_all(u: []))\n}",
            vec![(Code::LabeledArgument, (2, 26))],
        ),
    ];
    for (row, line, expected) in rows {
        codes_row(row, &with_generics(line), &expected);
    }
}

/// An instantiation that gives a declaration a type argument that grows, on a cycle back to that
/// declaration, is one error per cycle: at the first growing instantiation, with a note at each
/// other instantiation of the shortest way back. A cycle whose arguments do not grow, and a
/// growing one that does not come back, are clean, and so is a class whose method makes a
/// bigger instance of it.
#[test]
fn growing_instantiation_cycles_should_be_one_error_each() {
    for (src, at, notes) in [
        ("fn f<T>(x: T) { f([x]) }", (1, 17), vec![]),
        (
            "fn f<T>(x: T) { g([x]) }\nfn g<T>(x: T) { f(x) }",
            (1, 17),
            vec![(2, 17)],
        ),
        ("enum Nest<T> { A(Nest<[T]>)\n B }", (1, 18), vec![]),
        ("fn f<T>(x: T) { let y: [T] = [x]\n f(y) }", (2, 2), vec![]),
        // A method is its own declaration, its struct's parameters first.
        (
            "struct C<T> {\n    v: T\n    fn m(self) { C(v: [self.v]).m() }\n}",
            (3, 18),
            vec![],
        ),
        // A call inside an assigned place.
        (
            "fn f<T>(x: T) -> i64 {\n    let mut xs = [0]\n    xs[f([x])] = 1\n    0\n}",
            (3, 8),
            vec![],
        ),
        // `U` grows into `T` and `T` comes back into `U` at the same call, noted once.
        ("fn f<T, U>(x: T, y: U) { f(y, [x]) }", (1, 26), vec![]),
        // Each parameter grows into itself at one call, reported once.
        ("fn f<T, U>(x: T, y: U) { f([x], [y]) }", (1, 26), vec![]),
        (
            "struct Cell<T> {\n    v: T\n    fn spread<U>(self, x: U) { Cell(v: [self.v]).spread([x]) }\n}",
            (3, 32),
            vec![],
        ),
        // The way back is the shortest: `g` calls `f` directly as well as through `h`.
        (
            "fn f<T>(x: T) { g([x]) }\nfn g<T>(x: T) {\n    h(x)\n    f(x)\n}\nfn h<T>(x: T) { f(x) }",
            (1, 17),
            vec![(4, 5)],
        ),
        // Shortest by calls, however deep the arguments on the way: `f([[[[x]]]])` back from
        // `g` directly, not through `h`, before it and after it.
        (
            "fn f<T>(x: T) { g([x]) }\nfn g<T>(x: T) {\n    f([[[[x]]]])\n    h(x)\n}\nfn h<T>(x: T) { f(x) }",
            (1, 17),
            vec![(3, 5)],
        ),
        (
            "fn f<T>(x: T) { g([x]) }\nfn g<T>(x: T) {\n    h(x)\n    f([[[x]]])\n}\nfn h<T>(x: T) { f(x) }",
            (1, 17),
            vec![(4, 5)],
        ),
        // An argument mentions a parameter inside an enum.
        (
            "enum E<T> { A(T)\n B }\nenum N<T> { A(N<E<T>>)\n B }",
            (3, 15),
            vec![],
        ),
        // Calls inside a guard, a loop and an appended value.
        (
            "fn f<T>(x: T) -> bool {\n    match 1 {\n        n if f([x]) => true\n        _ => false\n    }\n}",
            (3, 14),
            vec![],
        ),
        // An enum's method, its enum's parameters first.
        (
            "enum E<T> {\n    A(T)\n    B\n    fn m(self, x: T) { E.A([x]).m([x]) }\n}",
            (4, 24),
            vec![],
        ),
        (
            "fn f<T>(x: T) {\n    loop {\n        f([x])\n    }\n}",
            (3, 9),
            vec![],
        ),
        (
            "fn f<T>(x: T) -> string {\n    let mut xs = [\"\"]\n    xs[0] = xs[0] + f([x])\n    xs[0]\n}",
            (3, 21),
            vec![],
        ),
    ] {
        assert_eq!(
            found(&format!("{src}\nfn main() {{}}")),
            [(Code::InstantiationCycle, at, notes)],
            "{src}"
        );
    }
    for src in [
        "fn f<T>(x: T, n: i64) { if n > 0 { f(x, n - 1) } }",
        "fn f<T>(x: T) { g(x) }\nfn g<T>(x: T) { f(x) }",
        "enum Tree<T> { Leaf\n Node(Tree<T>, T, Tree<T>) }",
        "fn f<T>(x: T) { g([x]) }\nfn g<T>(x: T) {}",
        "struct C<T> { v: T\n fn up(self) -> C<[T]> { C(v: [self.v]) } }\nfn g() -> C<[i64]> { C(v: 1).up() }",
        "fn f<T, U>(x: T, y: U, n: i64) { if n > 0 { f(y, x, n - 1) } }",
    ] {
        clean(&format!("{src}\nfn main() {{}}"));
    }
}

/// Instantiation cycles beside each other and beside other errors.
#[test]
fn instantiation_cycles_should_be_reported_beside_other_errors() {
    // Each parameter grows into itself at a call of its own, reported at each.
    codes(
        "fn f<T, U>(x: T, y: U) {\n    f([x], y)\n    f(x, [y])\n}\nfn main() {}",
        &[
            (Code::InstantiationCycle, (2, 5)),
            (Code::InstantiationCycle, (3, 5)),
        ],
    );
    // A declaration no value can be built of has that error alone.
    codes(
        "enum Nest<T> { A(Nest<[T]>) }\nfn main() {}",
        &[(Code::NeverConstructed, (1, 6))],
    );
}

/// `tir` writes a call's type arguments as a program writes them, a class by its name.
#[test]
fn call_type_arguments_should_name_their_classes_in_tir() {
    contains(
        "struct Box<T> {\n    v: T\n}\nfn id<T>(x: T) -> T { x }\nfn main() {\n    print(id(Box(v: 1)).v)\n}",
        &["(call id<Box<i64>> "],
    );
}

/// Parameters of array types whose elements are optional, and `main`.
const OPTIONAL_ELEMENTS: &str = "fn g1<T>(xs: [T?]) -> i64 { 0 }\nfn g3<T>(xs: [[T]]) -> i64 { 0 }\nfn g4<T>(xs: [[T?]]) -> i64 { 0 }\nfn g5<T>(xs: [T]) -> i64 { 0 }\nfn main() {}";

/// `body` in a function of `b: u8`, `x: i64` and `ys: [i64]`, on lines 2 on, then
/// `OPTIONAL_ELEMENTS`.
fn with_optional_elements(body: &str) -> String {
    format!("fn h(b: u8, x: i64, ys: [i64]) -> i64 {{\n    {body}\n}}\n{OPTIONAL_ELEMENTS}")
}

/// An array literal checked against a parameter that names an unbound type parameter in an
/// optional element binds it from the elements, and wraps the ones that need it.
#[test]
fn generic_array_literals_should_take_optional_elements() {
    for (call, callee, expected) in [
        ("g1([1, 2])", "g1", "i64"),
        ("g1([[1]])", "g1", "[i64]"),
        ("g1([1, None])", "g1", "i64"),
        ("g1([None, 1])", "g1", "i64"),
        // A literal takes the type of the concrete element, whichever comes first.
        ("g3([[], [1]])", "g3", "i64"),
        ("g4([[1]])", "g4", "i64"),
        ("g4([[None, 1]])", "g4", "i64"),
        ("g4([[], [1]])", "g4", "i64"),
        // A parameter that is no array of optionals keeps the join.
        ("g5([1, None])", "g5", "i64?"),
        ("g1([b, 1])", "g1", "u8"),
        ("g1([1, b])", "g1", "u8"),
    ] {
        let found = call_types(&with_optional_elements(call), callee);
        assert_eq!(found, [expected, "i64"], "{call}");
    }
}

/// A mistake in an array literal that takes optional elements is reported once, where it is.
#[test]
fn generic_array_literals_should_report_each_mistake_once() {
    for (body, expected) in [
        ("g1([None, None])", vec![(Code::CannotInfer, (2, 5))]),
        ("g1([nope, None])", vec![(Code::BindingNotFound, (2, 9))]),
        (
            "g1([nope, None, []])",
            vec![(Code::BindingNotFound, (2, 9))],
        ),
        // The elements are members of the call's join: one E0032 at its head (ADR 0052).
        ("g1([b, x])", vec![(Code::Mismatch, (2, 5))]),
        // An array is invariant: a variable of `[i64]` is not a `[i64?]`.
        (
            "let zs = [1, 2]\n    g1(zs)",
            vec![(Code::Mismatch, (3, 8))],
        ),
        ("g1(ys)", vec![(Code::Mismatch, (2, 8))]),
        // A `unit` element binds `T` as any other element does. Beside an element of another
        // type, it is reported where it is.
        ("g1([print(1), 2])", vec![(Code::NoValue, (2, 9))]),
        ("g1([2, print(1)])", vec![(Code::NoValue, (2, 12))]),
        ("g1([print(1), print(2)])", vec![]),
        ("g1([print(1), None])", vec![]),
        ("g4([print(1)])", vec![(Code::NoValue, (2, 9))]),
        (
            "g1([if x > 0 { return 0 } else { return 1 }, 1])",
            vec![(Code::NoValue, (2, 9))],
        ),
        (
            "g1([1, if x > 0 { return 0 } else { return 1 }])",
            vec![(Code::NoValue, (2, 12))],
        ),
        // The `[1]` after it binds `T`, so the `[None]` before it is no mistake (#300).
        ("g4([[None], [1]])", vec![]),
        // Nothing binds `T`: the call reports it, once.
        ("g4([[None], [None]])", vec![(Code::CannotInfer, (2, 5))]),
    ] {
        codes(&with_optional_elements(body), &expected);
    }
}

/// `f` takes a parameter that its argument only partly fixes: `string` is fixed, `T` is not.
const PARTLY_BOUND: &str = "fn f<T>(r: Result<T, string>) -> T { panic(\"e\") }\n";

/// An argument that waits for context, and is itself a generic call, binds the rest of a
/// partly bound parameter: `Ok(1)` takes `string` from `f`'s parameter, and `f` takes `T` from
/// `Ok(1)`.
#[test]
fn waiting_generic_call_should_bind_the_rest_of_a_partly_bound_parameter() {
    with_prelude();
    let src = format!("{PARTLY_BOUND}fn main() {{\n    let x = f(Ok(1))\n    print(x)\n}}");
    assert_eq!(call_types(&src, "f"), ["i64", "i64"]);
}

/// A call of `f` with a method call as the waiting argument, for a callee that is not a
/// variant: the argument is a generic call of any kind.
#[test]
fn waiting_generic_method_call_should_bind_the_rest_of_a_partly_bound_parameter() {
    with_prelude();
    let src = "fn f<T>(r: Result<T, string>) -> T { panic(\"e\") }\n\
               struct Maker {\n    fn make<U, E>(self, u: U) -> Result<U, E> { Ok(u) }\n}\n\
               fn main() {\n    let m = Maker()\n    let x = f(m.make(1))\n    print(x)\n}";
    assert_eq!(call_types(src, "f"), ["i64", "i64"]);
}

/// `T` sits below the top of the parameter type, so the context for `Ok` is `Result<[_], string>`
/// and its `T` meets `[_]`, a type with a hole: the hole binds nothing.
#[test]
fn hole_below_the_top_of_a_parameter_should_bind_nothing() {
    with_prelude();
    let src = "fn f<T>(r: Result<[T], string>) -> [T] { panic(\"e\") }\n\
               fn main() {\n    let x = f(Ok([1]))\n    print(x.len())\n}";
    assert_eq!(call_types(src, "f"), ["i64", "[i64]"]);
}

/// An `if` whose branches wait is a member of the call's join (ADR 0052): its branches bind `T`
/// as `f(Ok(1))` does.
#[test]
fn waiting_branch_should_bind_a_partly_bound_parameter_as_its_branches_do() {
    with_prelude();
    let src = format!(
        "{PARTLY_BOUND}fn main() {{\n    let c = true\n    let x = f(if c {{ Ok(1) }} else {{ Ok(2) }})\n    print(x)\n}}"
    );
    assert_eq!(call_types(&src, "f"), ["i64", "i64"]);
}

/// The context for an inner call has a hole where the outer call binds nothing yet. A part of
/// the inner call's return type that names no parameter (`i64`) meets that hole and binds
/// nothing from it.
#[test]
fn context_hole_should_meet_a_return_type_part_that_names_no_parameter() {
    with_prelude();
    let src = format!(
        "{PARTLY_BOUND}fn mk<E>() -> Result<i64, E> {{ panic(\"e\") }}\n\
         fn main() {{\n    let x = f(mk())\n    print(x)\n}}"
    );
    assert_eq!(call_types(&src, "f"), ["i64", "i64"]);
    assert_eq!(call_types(&src, "mk"), ["string", "Result<i64, string>"]);
}

/// `Result<T?, string>` gives `Ok` the context `Result<_?, string>`: its `T` meets `_?`, a part
/// that holds a hole, and binds nothing.
#[test]
fn parameter_of_a_return_type_should_meet_a_part_that_holds_a_hole() {
    with_prelude();
    let src = "fn g<T>(r: Result<T?, string>) -> T { panic(\"e\") }\n\
               fn main() {\n    let x = g(Ok(Some(1)))\n    print(x)\n}";
    assert_eq!(call_types(src, "g"), ["i64", "i64"]);
}

/// A call whose return type has a structure of its own where the context has a hole (`[U]`
/// against `_`) binds nothing from it: `U` is left for the call to report.
#[test]
fn context_hole_should_leave_a_parameter_below_it_unbound() {
    with_prelude();
    let src = format!(
        "{PARTLY_BOUND}fn mk_all<U, E>() -> Result<[U], E> {{ panic(\"e\") }}\n\
         fn main() {{\n    let x = f(mk_all())\n    print(x)\n}}"
    );
    codes(&src, &[(Code::CannotInfer, (4, 15))]);
}

/// A parameter type of `[T]` gives `Ok` an array context that it cannot meet: the error is
/// E0032 at `Ok(1)`, the whole argument, and `Ok` reports no `E`.
#[test]
fn context_that_no_variant_meets_should_be_reported_as_a_mismatch_at_the_argument() {
    with_prelude();
    let src = "fn take<T>(xs: [T]) -> T { panic(\"e\") }\n\
               fn main() {\n    let x = take(Ok(1))\n    print(x)\n}";
    codes(src, &[(Code::Mismatch, (3, 18))]);
}

/// A call whose return type conflicts with a bound part of the context (`string` against
/// `bool`) is reported at the call as a mismatch, and `mk` reports no `E`.
#[test]
fn waiting_call_that_conflicts_in_a_bound_part_should_mismatch_at_the_call() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               fn f<T>(p: Two<T, bool>) {}\n\
               fn mk<E>() -> Two<E, string> { panic(\"e\") }\n\
               fn main() {\n    f(mk())\n}";
    codes(src, &[(Code::Mismatch, (8, 7))]);
}

/// A part of the return type that names no parameter, but meets a part of the context that
/// holds a hole, must still meet its structure: `Result<i64, i64>` against `Result<T, string>`
/// and `Result<E, bool>` against `Result<_, string>` clash, so each call is a mismatch and
/// `mk` reports no `E`.
#[test]
fn no_parameter_part_should_not_meet_a_value_that_holds_a_hole() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               fn f<T, U>(p: Two<Result<T, string>, U>) -> T { panic(\"e\") }\n\
               fn mk<E>() -> Two<Result<i64, i64>, [E]> { panic(\"e\") }\n\
               fn main() {\n    let x = f(mk())\n    print(x)\n}";
    codes(src, &[(Code::Mismatch, (8, 15))]);
    let src = "fn f<T>(r: Result<T, string>) -> T { panic(\"e\") }\n\
               fn mk<E>() -> Result<E, bool> { panic(\"e\") }\n\
               fn main() {\n    let x = f(mk())\n    print(x)\n}";
    codes(src, &[(Code::Mismatch, (4, 15))]);
}

/// A call whose own return type is optional cannot meet a context that is not optional, where
/// it holds a hole. The call reports E0032 at itself, as a safe call does, and `mk` reports no
/// `E`.
#[test]
fn optional_result_should_mismatch_a_context_that_is_not_optional() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               fn f<T>(r: Two<T, string>) {}\n\
               fn mk<E>() -> Two<E, string>? { panic(\"e\") }\n\
               fn main() {\n    f(mk())\n}";
    codes(src, &[(Code::Mismatch, (8, 7))]);
}

/// A safe call has an optional result, so a context that is not optional cannot meet it: one
/// E0032 at the call, and the method reports no `E`.
#[test]
fn safe_call_should_mismatch_a_context_that_is_not_optional() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               struct Maker {\n    n: i64\n    fn make<E>(self) -> Two<E, string> { panic(\"e\") }\n}\n\
               fn f<T>(r: Two<T, string>) {}\n\
               fn main() {\n    let m: Maker? = None\n    f(m?.make())\n}";
    codes(src, &[(Code::Mismatch, (12, 7))]);
}

/// The declarations and the row of a call with no value, in `f`: `f` takes an array, so a call that
/// waits for its type would get a context from it. The call is at the line `decls + 3`, after
/// `lets`.
fn no_value_main(decls: &str, lets: &str, call: &str) -> (String, usize) {
    let src = format!("{decls}fn f<T>(r: [T]) {{}}\nfn main() {{\n    {lets}{call}\n}}");
    (src, decls.lines().count() + 3 + lets.matches('\n').count())
}

/// A call with no value is E0043, as a call with its type written is. It is not a mismatch of
/// `unit`. A safe call of such a method is a `unit?`, a value, so it is a mismatch.
#[test]
fn call_with_no_value_should_report_no_value() {
    with_prelude();
    let maker = "struct Maker {\n    n: i64\n    fn make<E>(self, x: E?) {}\n}\n";
    let (fun, m) = ("fn mk<E>(x: E?) {}\n", "let m: Maker? = None\n    ");
    for (decls, lets, call, code) in [
        (fun, "", "f(mk(Some(1)))", Code::NoValue),
        (fun, "", "f(mk<i64>(None))", Code::NoValue),
        (maker, m, "f(m?.make(Some(1)))", Code::Mismatch),
        (maker, m, "f(m?.make<i64>(None))", Code::Mismatch),
    ] {
        let (src, line) = no_value_main(decls, lets, call);
        codes_row(call, &src, &[(code, (line, 7))]);
    }
}

/// A call whose arguments do not give its type is checked alone, with no context. It reports the
/// `E` that it cannot infer first (`mk(None)`), as `let v = mk(None)` does. The results of `mk`
/// and of `m?.make` name no parameter, so they are typed (the call row of S14). So `f` reports
/// that `mk(None)` has no value, and that `m?.make(None)`, a `unit?`, is not a `[T]`.
#[test]
fn a_call_whose_arguments_do_not_give_its_type_should_report_its_parameter() {
    with_prelude();
    let maker = "struct Maker {\n    n: i64\n    fn make<E>(self, x: E?) {}\n}\n";
    let (fun, m) = ("fn mk<E>(x: E?) {}\n", "let m: Maker? = None\n    ");
    let (src, line) = no_value_main(fun, "", "f(mk(None))");
    codes_row(
        "f(mk(None))",
        &src,
        &[(Code::CannotInfer, (line, 7)), (Code::NoValue, (line, 7))],
    );
    let (src, line) = no_value_main(maker, m, "f(m?.make(None))");
    codes_row(
        "f(m?.make(None))",
        &src,
        &[(Code::Mismatch, (line, 7)), (Code::CannotInfer, (line, 10))],
    );
}

/// `mk` has a mistake of its own, an argument of the wrong type, and a result that cannot meet
/// the context. It reports the argument only: the mismatch of the result would be a second error
/// for one mistake.
#[test]
fn waiting_call_with_its_own_mistake_should_report_only_that_mistake() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               fn f<T>(p: Two<T, bool>) {}\n\
               fn mk<E>(n: i64) -> Two<E, string> { panic(\"e\") }\n\
               fn main() {\n    f(mk(\"x\"))\n}";
    codes(src, &[(Code::Mismatch, (8, 10))]);
}

/// `Ok(Ok(1))` for `[T]`: the outer `Ok` waits for its argument, which gets no context, so the
/// outer `Ok` reports the mismatch at itself, and the inner `Ok` reports nothing.
#[test]
fn nested_waiting_call_that_cannot_fit_should_mismatch_once_at_the_outer_call() {
    with_prelude();
    let src = "fn take<T>(xs: [T]) -> T { panic(\"e\") }\n\
               fn main() {\n    let x = take(Ok(Ok(1)))\n    print(x)\n}";
    codes(src, &[(Code::Mismatch, (3, 18))]);
}

/// `Some(...)` checks its argument against the payload of its expected type with no binding,
/// so a hole in a context would reach its diagnostics and its type. When the argument is `None`
/// or `[]`, the context fixes nothing: the call waits, as before, and `f` reports its `T`. A
/// leak would give a mismatch or a panic.
#[test]
fn some_of_none_or_an_empty_array_should_leave_the_parameter_uninferred() {
    with_prelude();
    for (decls, call) in [
        ("fn f<T>(x: T?) -> T { panic(\"e\") }\n", "f(Some(None))"),
        (
            "fn f<T>(x: T?) -> T { panic(\"e\") }\n",
            "f(Option.Some(None))",
        ),
        ("fn f<T>(x: [T]?) -> T { panic(\"e\") }\n", "f(Some([]))"),
    ] {
        let src = format!("{decls}fn main() {{\n    let y = {call}\n    print(y)\n}}");
        let line = decls.lines().count() + 2;
        codes(&src, &[(Code::CannotInfer, (line, 13))]);
    }
}

/// When the argument of `Some(...)` is a call, the call binds its own parameter from the
/// context. So `Some(Ok(1))` binds `T` of `f` as `i64`.
#[test]
fn some_of_a_call_should_bind_from_a_partly_bound_parameter() {
    with_prelude();
    let src = "fn f<T>(x: Result<T, string>?) -> T { panic(\"e\") }\n\
               fn main() {\n    let y = f(Some(Ok(1)))\n    print(y)\n}";
    assert_eq!(call_types(src, "f"), ["i64", "i64"]);
}

/// `mk()` gets a context and binds `T`, which a `Some([])` before it waited for: the sweep
/// that follows checks that `Some([])` against `[i64]?`, so the call has no error.
#[test]
fn some_should_be_checked_once_a_later_waiting_call_binds_its_parameter() {
    with_prelude();
    let src = "fn g<T>(x: [T]?, r: Result<T, string>) -> T { panic(\"e\") }\n\
               fn mk<E>() -> Result<i64, E> { panic(\"e\") }\n\
               fn main() {\n    let y = g(Some([]), mk())\n    print(y)\n}";
    assert_eq!(call_types(src, "g"), ["i64", "i64"]);
}

/// Each row writes `T.Item` in the first parameter, through an array, an optional, a class, an
/// enum or not at all, and gives it a generic call. The second argument is a call that waits for
/// the `U` that the third gives, and then binds `T`.
#[test]
fn an_associated_type_argument_should_wait_for_the_argument_that_binds_its_base() {
    const DECLS: &str = "interface I {\n    type Item\n}\n\
        enum Wrap<T> {\n    N\n    X(T)\n}\n\
        struct Box<T> {\n    value: T\n}\n\
        struct W<T>: I {\n    type Item = Wrap<T>\n}\n\
        enum Two<A, B> {\n    P(A, B)\n}\n\
        fn pair<E>(x: W<i64>) -> Two<W<i64>, E?> { Two.P(x, None) }\n\
        fn id<X>(x: X) -> X { x }\n";
    for (param, arg) in [
        ("T.Item", "id(item)"),
        ("[T.Item]", "id([item])"),
        ("T.Item?", "id(some)"),
        ("Box<T.Item>", "Box(value: item)"),
        ("Wrap<T.Item>", "Wrap.X(item)"),
    ] {
        let src = format!(
            "{DECLS}fn f<T: I, U>(_a: {param}, _b: Two<T, U>, _c: U) {{}}\n\
             fn main() {{\n    let w: W<i64> = W()\n    let item: Wrap<i64> = Wrap.N\n    \
             let some: Wrap<i64>? = None\n    let n: i64? = 1\n    f({arg}, pair(w), n)\n}}"
        );
        clean_row(param, &src);
    }
}

/// A variant built from integer literals ranks as a literal does, so it joins with a concrete
/// argument beside it. The conflict is one report at the call, as for a bare `5`. It is not a
/// failed bound of the `i64` that the pair would bind alone.
#[test]
fn a_variant_of_literals_should_take_its_type_from_a_concrete_argument() {
    for (decls, call, col) in [
        (
            "fn h<T: I>(_p: Two<T, T.Item>, _a: T) {}\n",
            "h(Two.P(5, 7), W())",
            5,
        ),
        ("fn h<T: I>(_a: T, _b: T) {}\n", "h(5, W())", 5),
    ] {
        let (src, line) = assoc_program(decls, call);
        codes_row(
            &format!("{decls}{call}"),
            &src,
            &[(Code::Mismatch, (line, col))],
        );
    }
}

/// The declarations of the tests below: `W` and `P` choose `Item` for the interfaces `I` and
/// `Holds<i64>`.
const ASSOC_DECLS: &str = "interface I {\n    type Item\n}\n\
    interface Holds<Y> {\n    type Item\n}\n\
    enum Wrap<T> {\n    N\n    X(T)\n}\n\
    enum Two<A, B> {\n    P(A, B)\n}\n\
    struct W: I {\n    type Item = i64\n}\n\
    struct P: Holds<i64> {\n    type Item = string\n}\n\
    fn five() -> i64 { 5 }\n";

/// The `main` of `ASSOC_DECLS` and `decls` that holds `call`, and the line of `call`.
fn assoc_program(decls: &str, call: &str) -> (String, usize) {
    let line = (ASSOC_DECLS.lines().count() + decls.lines().count()) + 2;
    (
        format!("{ASSOC_DECLS}{decls}fn main() {{\n    {call}\n}}"),
        line,
    )
}

/// A parameter type that names a parameter outside an associated type too, in either order, in a
/// nested type, through the bound's interface arguments, in an array or an optional, binds the
/// parameter itself: its argument does not wait, so it is a local, a literal or a call.
#[test]
fn an_argument_should_bind_a_parameter_named_outside_an_associated_type() {
    for (decls, call) in [
        ("fn h<T: I>(_p: Two<T, T.Item>) {}\n", "h(Two.P(W(), 7))"),
        ("fn h<T: I>(_p: Two<T.Item, T>) {}\n", "h(Two.P(7, W()))"),
        (
            "fn h<T: I>(_p: Wrap<Two<T.Item, Wrap<T>>>) {}\n",
            "h(Wrap.X(Two.P(7, Wrap.X(W()))))",
        ),
        (
            "fn h<S: Holds<U>, U>(_s: S, _p: Two<S.Item, U>) {}\n",
            "h(P(), Two.P(\"a\", 4))",
        ),
        (
            "fn h<T: I>(_p: Two<T, T.Item>) {}\n",
            "let p = Two.P(W(), 7)\n    h(p)",
        ),
        (
            "fn h<T: I>(_p: [Two<T, T.Item>]) {}\n",
            "h([Two.P(W(), 7)])",
        ),
        ("fn h<T: I>(_p: Two<T, T.Item>?) {}\n", "h(Two.P(W(), 7))"),
    ] {
        let (src, _) = assoc_program(decls, call);
        clean_row(&format!("{decls}{call}"), &src);
    }
}

/// An argument that disagrees with the type its parameter fixes is reported at the argument,
/// and a parameter that only an associated type names stays uninferred. A parameter bound to a
/// type that does not conform reports its bound alone.
#[test]
fn an_associated_type_argument_should_report_its_own_mistake() {
    /// The declarations, the call, and the codes with their columns on the call's line.
    type Row<'a> = (&'a str, &'a str, &'a [(Code, usize)]);
    let rows: &[Row<'_>] = &[
        (
            "fn h<T: I>(_p: Two<T, T.Item>) {}\n",
            "h(Two.P(W(), \"x\"))",
            &[(Code::Mismatch, 7)],
        ),
        (
            "fn h<T: I>(_p: Two<T.Item, T>) {}\n",
            "h(Two.P(\"x\", W()))",
            &[(Code::Mismatch, 7)],
        ),
        (
            "fn h<S: Holds<U>, U>(_s: S, _p: Two<S.Item, U>) {}\n",
            "h(P(), Two.P(5, 4))",
            &[(Code::Mismatch, 12)],
        ),
        (
            "fn h<S: Holds<U>, U>(_s: S, _w: Wrap<S.Item>) {}\n",
            "h(P(), Wrap.X(\"a\"))",
            &[(Code::CannotInfer, 5)],
        ),
        (
            "fn h<T: I>(_p: Two<T, T.Item>) {}\n",
            "h(Two.P(5, 7))",
            &[(Code::NotConform, 7)],
        ),
        (
            "fn h<T: I>(_p: Two<T.Item, T>) {}\n",
            "h(Two.P(7, 5))",
            &[(Code::NotConform, 7)],
        ),
        // After a failed bound, no later argument is checked against the type that does not
        // exist, in an array of optionals or in a second parameter.
        (
            "fn h<T: I>(_p: [Two<T, T.Item>?]) {}\n",
            // E0154 of an array argument is at the call (ADR 0052).
            "h([None, Two.P(5, 7)])",
            &[(Code::NotConform, 5)],
        ),
        (
            "fn h<T: I>(_p: [Two<T, T.Item>?]) {}\n",
            // The elements are members of the join of `T`, so their conflict is the report, at
            // the call (ADR 0052).
            "h([Two.P(5, 7), Two.P(W(), 8)])",
            &[(Code::Mismatch, 5)],
        ),
        (
            "fn h<T: I>(_p: Two<T, T.Item>, _q: Two<T, T.Item>) {}\n",
            // `five()`, not a literal: a literal takes its type from the `W()` that binds `T`.
            "h(Two.P(five(), 7), Two.P(W(), 8))",
            &[(Code::NotConform, 7)],
        ),
        // An argument for a type built from the parameter whose bound failed is not checked.
        (
            "fn h<T: I, U>(_p: Two<T, T.Item>, _a: Two<T, U>, _b: Two<T.Item, U>) {}\n",
            "h(Two.P(five(), 7), Two.P(W(), 1), Two.P(1, 1))",
            &[(Code::NotConform, 7)],
        ),
        // A parameter that is not bound yet when the bound fails is still bound by the next
        // arguments. The conflict of its arguments is reported at the call.
        (
            "fn h<T: I, U>(_p: Two<T, T.Item>, _a: U, _b: U) {}\n",
            "h(Two.P(five(), 7), 1, \"s\")",
            &[(Code::Mismatch, 5), (Code::NotConform, 7)],
        ),
        // A pattern that names no parameter with a failed bound still reports its mismatch.
        (
            "fn h<T: I, S: I, U, V>(_p: Two<T, T.Item>, _s: S, _a: U, _b: Two<Two<U, V>, i64>) {}\n",
            "h(Two.P(five(), 7), W(), true, Two.P(Two.P(\"s\", 1), 2))",
            &[(Code::Mismatch, 5), (Code::NotConform, 7)],
        ),
        (
            "fn h<T: I, U>(_p: Two<T, T.Item>, _a: Wrap<U>, _b: Wrap<U>) {}\n",
            "h(Two.P(five(), 7), Wrap.X(five()), Wrap.X(\"s\"))",
            &[(Code::Mismatch, 5), (Code::NotConform, 7)],
        ),
    ];
    for &(decls, call, expected) in rows {
        let (src, line) = assoc_program(decls, call);
        let expected: Vec<_> = expected
            .iter()
            .map(|&(code, col)| (code, (line, col)))
            .collect();
        codes_row(&format!("{decls}{call}"), &src, &expected);
    }
}

/// The declarations of the tests below. `Two`, `Box` and `G` build a type from two parts, by an
/// enum variant, a class and a method; `mk` and `id` are generic calls, and `pr` leaves `F` to
/// its context. `W` chooses `Item` for the interface `I`.
const PARTIAL_DECLS: &str = "enum Two<A, B> {\n    P(A, B)\n}\n\
    struct Box<A, B> {\n    a: A\n    b: B\n}\n\
    struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
    enum Other<A, B> {\n    Q(A, B)\n}\n\
    struct C {\n    fn m<A, B>(self, a: A, b: B) -> Two<A, B> {\n        Two.P(a, b)\n    }\n}\n\
    struct G<T> {\n    fn pair<B>(self, a: T, b: B) -> Two<T, B> {\n        Two.P(a, b)\n    }\n}\n\
    fn mk<A, B>(a: A, b: B) -> Two<A, B> { Two.P(a, b) }\n\
    fn okr<E>(x: E) -> Result<E, i64> { Ok(x) }\n\
    fn id<T>(x: T) -> T { x }\n\
    fn pr<E, F>(x: E) -> Two<E, F>? { None }\n\
    interface I {\n    type Item\n}\n\
    struct W: I {\n    type Item = i64\n}\n";

/// A row of a table of the partial-context tests. It has the declarations after `PARTIAL_DECLS`
/// and the lines of `main`. It also has the codes, each with the text of the last line where it
/// is reported.
type PartialRow<'a> = (&'a str, &'a str, &'a [(Code, &'a str)]);

/// Checks each row: the program's codes are exactly these, at the first place the text is found in
/// the last line of `main`. A row with no code checks clean.
fn check_partial_rows(rows: &[PartialRow<'_>]) {
    with_prelude();
    for &(decls, body, expected) in rows {
        let src = format!(
            "{PARTIAL_DECLS}{decls}fn main() {{\n    {}\n}}",
            body.replace('\n', "\n    ")
        );
        let line = PARTIAL_DECLS.lines().count() + decls.lines().count() + 1 + body.lines().count();
        let last = body.lines().last().expect("a row should have a call");
        let expected: Vec<_> = expected
            .iter()
            .map(|&(code, at)| {
                let col = 4
                    + last
                        .find(at)
                        .unwrap_or_else(|| panic!("`{at}` in `{last}`"))
                    + 1;
                (code, (line, col))
            })
            .collect();
        codes_row(&format!("{decls}{body}"), &src, &expected);
    }
}

/// The rows of `a_partly_bound_parameter_should_report_the_part_that_is_wrong`.
const PART_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    const S: &str = "\"s\"";
    &[
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let d: D? = D()\nh(true, d?.m2(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let d: D? = D()\nh(true, id(d?.m2(\"s\")))",
            &[(Mismatch, "h(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: [Two<U, V>?]) {}\n",
            "let d: D? = D()\nh(true, [d?.m2(\"s\")])",
            &[(Mismatch, "h(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: Two<U, V>??) {}\n",
            "let d: D? = D()\nh(true, Some(d?.m2(\"s\")))",
            &[(Mismatch, "h(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn hn<U, V>(a: U, b: Two<Two<U, V>?, i64>) {}\n",
            "let d: D? = D()\nhn(true, Two.P(d?.m2(\"s\"), 2))",
            &[(Mismatch, "hn(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, Two.P(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Box<U, V>) {}\n",
            "h(true, Box(a: \"s\", b: 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, mk(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Two.P(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, [Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, [Two.P(true, 1), Two.P(\"s\", 2)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Some(Two.P(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "h(true, Two.P(Two.P(\"s\", 1), 2))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "h(true, mk(mk(\"s\", 1), 2))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>?]) {}\n",
            "h(true, [Some(Two.P(\"s\", 1))])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Result<U, V>) {}\n",
            "h(true, okr(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, pr(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, C().m(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Option.Some(Two.P(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h2<U, V>(a: U, b: Two<U, V>, c: Two<U, V>) {}\n",
            "h2(true, Two.P(true, 1), Two.P(true, \"x\"))",
            &[(Mismatch, "h2(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, id(Two.P(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, id(Some(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Some(id(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [[Two<U, V>]]) {}\n",
            "h(true, [[Two.P(\"s\", 1)]])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let c: C? = C()\nh(true, c?.m(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>??) {}\n",
            "h(true, Some(Some(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>??) {}\n",
            "h(true, id(Some(Some(Two.P(\"s\", 1)))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [[Two<U, V>?]]) {}\n",
            "h(true, [[None, Some(Two.P(\"s\", 1))]])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [[Two<U, V>?]]) {}\n",
            "h(true, [[Some(Two.P(true, 1)), None], [Some(Two.P(false, \"x\"))]])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn fix<A>(x: A) -> Two<i64, A> { Two.P(1, x) }\nfn h<U, V>(c: V, b: Two<U, V>) {}\n",
            "h(true, fix(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn fix<A>(x: A) -> [Two<i64, A>] { [] }\nfn h<U, V>(c: V, b: [Two<U, V>]) {}\n",
            "h(true, fix(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn fix<A>(x: A) -> Two<i64, A>? { None }\nfn h<U, V>(c: V, b: Two<U, V>?) {}\n",
            "h(true, fix(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn fix<A>(x: A) -> Box<i64, A> { Box(a: 1, b: x) }\nfn h<U, V>(c: V, b: Box<U, V>) {}\n",
            "h(true, fix(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "struct Sb<A, B> {\n    a: A\n    b: B\n}\nfn fix<A>(x: A) -> Sb<i64, A> { Sb(a: 1, b: x) }\nfn h<U, V>(c: V, b: Sb<U, V>) {}\n",
            "h(true, fix(\"s\"))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn mk_array<A, B>(a: A, b: B) -> [Two<A, B>] { [] }\nfn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, mk_array(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn mk_some<A, B>(a: A, b: B) -> Two<A, B>? { None }\nfn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, mk_some(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, Two<V, i64>>) {}\n",
            "h(true, Two.P(\"s\", Two.P(1, \"x\")))",
            &[(Mismatch, S)],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, Two<V, i64>>) {}\n",
            "h(true, Two.P(true, Two.P(1, \"x\")))",
            &[(Mismatch, "Two.P(true")],
        ),
        (
            "fn h<U, V>(a: U, b: Box<U, Box<V, i64>>) {}\n",
            "h(true, Box(a: \"s\", b: Box(a: 1, b: \"x\")))",
            &[(Mismatch, S)],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, Two<V, i64>?>) {}\n",
            "h(true, Two.P(\"s\", Some(Two.P(1, \"x\"))))",
            &[(Mismatch, S)],
        ),
        (
            "fn h<T: I, U>(_a: U, _b: [Two<U, T.Item>], _c: T) {}\n",
            "h(true, [Two.P(\"s\", 7)], W())",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<T: I, U>(_a: U, _b: Two<U, T.Item>?, _c: T) {}\n",
            "h(true, Some(Two.P(\"s\", 7)), W())",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<T: I, U, V>(_a: U, _b: Two<U, Two<V, T.Item>>, _c: T) {}\n",
            "h(true, Two.P(\"s\", Two.P(1, 7)), W())",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<T: I, U, V>(_a: Two<T, T.Item>, _b: U, _c: [Two<U, V>]) {}\n",
            "h(Two.P(W(), 7), true, [Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn hn<U, V>(a: U, b: Two<Two<U, V>?, i64>) {}\n",
            "let c: C? = C()\nhn(true, Two.P(c?.m(\"s\", 1), 2))",
            &[(Mismatch, "hn(")],
        ),
        (
            "fn h3<U, V>(a: U, b: V, c: Two<U, V>?) {}\n",
            "let c: C? = C()\nh3(true, 1, c?.m(\"s\", None))",
            &[(Mismatch, "h3(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>??) {}\n",
            "let c: C? = C()\nh(true, Some(c?.m(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>?]) {}\n",
            "let c: C? = C()\nh(true, [c?.m(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let c: C? = C()\nh(true, id(c?.m(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, dbg(Two.P(\"s\", 1)))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, dbg(dbg(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Some(dbg(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, dbg(Some(Two.P(\"s\", 1))))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, [dbg(Two.P(\"s\", 1))])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nh(true, [Two.P(\"s\", 1), t])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nh(true, [t, Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nh(true, [t, t, Two.P(\"s\", 1), t])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nlet ts = [t]\nh(true, [Two.P(\"s\", 1), ts[0]])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\nfn mk0() -> Two<bool, i64> { Two.P(true, 1) }\n",
            "h(true, [mk0(), Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn hn<U, V>(a: U, b: [[Two<U, V>]]) {}\n",
            "let t = Two.P(true, 1)\nhn(true, [[t], [Two.P(\"s\", 1), t]])",
            &[(Mismatch, "hn(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>?]) {}\n",
            "let t = Two.P(true, 1)\nh(true, [t, None, Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nlet u = Two.P(\"x\", 1)\nh(true, [t, u])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let t = Two.P(true, 1)\nh(true, [Two.P(true, 1), t, Two.P(\"s\", 2)])",
            &[(Mismatch, "h(")],
        ),
    ]
};

/// An argument for a parameter that the call binds in part, `b: Two<U, V>` once `a` binds `U`,
/// is checked against what the call binds, with a hole for the rest. So a mistake is reported at
/// the part that is wrong, not at the whole argument against a type that names the callee's `V`.
/// The argument is a call, a construction or a method call. A safe call is one only for an
/// optional parameter. The same holds under `Some` and in a call that returns its argument. In an
/// array, the elements are members of the call's join, which reports at the head of the call
/// (ADR 0052). An array element that takes no context, such as a local variable, does not stop
/// the others from taking it.
#[test]
fn a_partly_bound_parameter_should_report_the_part_that_is_wrong() {
    check_partial_rows(PART_ROWS);
}

/// The rows of `a_partly_bound_parameter_should_accept_an_argument_that_fits_it`.
const VALID_ROWS: &[PartialRow<'static>] = {
    &[
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let x: u8 = 3\nh(x, Two.P(5, \"x\"))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let x: u8 = 3\nh(x, [Two.P(5, \"x\")])",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let x: u8 = 3\nh(x, Some(Two.P(5, \"x\")))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "let x: u8 = 3\nh(x, Two.P(Two.P(5, \"x\"), 2))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, G<bool>().pair(true, 1))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let c: C? = C()\nh(true, c?.m(true, 1))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]?) {}\n",
            "h(true, Some([Two.P(true, 1)]))",
            &[],
        ),
        (
            "fn mk_array<A, B>(a: A, b: B) -> [Two<A, B>] { [] }\nfn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let x: u8 = 3\nh(x, mk_array(5, \"x\"))",
            &[],
        ),
        (
            "fn h<T: I, U, V>(_a: Two<T, T.Item>, _b: U, _c: [Two<U, V>]) {}\n",
            "h(Two.P(W(), 7), true, [Two.P(true, 1)])",
            &[],
        ),
        (
            "fn hn<U, V>(a: U, b: Two<Two<U, V>?, i64>) {}\n",
            "let c: C? = C()\nhn(true, Two.P(c?.m(true, 1), 2))",
            &[],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>?]) {}\nfn mk0() -> Two<bool, i64> { Two.P(true, 1) }\n",
            "let t = Two.P(true, 1)\nh(true, [None, t, Two.P(false, 2), mk0()])",
            &[],
        ),
        (
            "fn hn<U, V>(a: U, b: [[Two<U, V>]]) {}\n",
            "let t = Two.P(true, 1)\nhn(true, [[], [t, Two.P(false, 2)], [t]])",
            &[],
        ),
        // The element type of `mk2` is a bare parameter that no argument binds. The context
        // of the call hints it, so its literal still goes to `inferred_array`.
        (
            "fn mk2<T>(xs: [T]) -> [T] { panic(\"e\") }\nfn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let x: u8 = 3\nh(x, mk2([Two.P(5, \"x\")]))",
            &[],
        ),
        (
            "fn h3<U, V>(a: U, b: V, c: Two<U, V>?) {}\n",
            "let c: C? = C()\nh3(true, 1, c?.m(true, None))",
            &[],
        ),
    ]
};

/// An argument that fits a parameter bound in part checks. Its literals take the bound type, a
/// `u8` here, as they do for a parameter that the call binds in full.
#[test]
fn a_partly_bound_parameter_should_accept_an_argument_that_fits_it() {
    check_partial_rows(VALID_ROWS);
}

/// The rows of `a_partly_bound_parameter_should_report_the_whole_argument_without_context`.
const WHOLE_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let d: D? = D()\nh(true, d?.m2(\"s\"))",
            &[(Mismatch, "\"s\"")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, Some(Two.P(\"s\", 1)))",
            &[(Mismatch, "Some(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, Two.P(\"s\", 1))",
            &[(Mismatch, "Two.P(")],
        ),
        // The `if` enters the early join (ADR 0052), so E0032 is at the call head.
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, if true { Two.P(\"s\", 1) } else { Two.P(true, 2) })",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, G<string>().pair(\"s\", 1))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]?) {}\n",
            "h(true, Some([Two.P(\"s\", 1)]))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]?) {}\n",
            "h(true, [Two.P(\"s\", 1)])",
            &[(Mismatch, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Pair<U, Pair<V, i64>>) {}\n",
            "h(true, Box(a: true, b: Pair(a: 1, b: \"x\")))",
            &[(Mismatch, "Box(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, Two<V, i64>>) {}\n",
            "h(true, Other.Q(true, Two.P(1, \"x\")))",
            &[(Mismatch, "Other.Q(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<Pair<U, V>, i64>) {}\n",
            "let x: Box<bool, i64> = Box(a: true, b: 2)\nh(true, G<Box<bool, i64>>().pair(x, \"s\"))",
            &[(Mismatch, "\"s\"")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<Other<U, V>, i64>) {}\n",
            "let x: Two<bool, i64> = Two.P(true, 2)\nh(true, G<Two<bool, i64>>().pair(x, \"s\"))",
            &[(Mismatch, "\"s\"")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let c: C? = C()\nh(true, c?.m(\"s\", 1))",
            &[(Mismatch, "\"s\"")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let c: C? = C()\nh(true, c?.m(true, 1))",
            &[(Mismatch, "c?.m(")],
        ),
        (
            "fn hn<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "let c: C? = C()\nhn(true, Two.P(c?.m(\"s\", 1), 2))",
            &[(Mismatch, "Two.P(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let c: C? = C()\nh(true, Some(c?.m(\"s\", 1)))",
            &[(Mismatch, "Some(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let c: C? = C()\nh(true, [c?.m(\"s\", 1)])",
            &[(Mismatch, "c?.m(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let c: C? = C()\nh(true, id(c?.m(\"s\", 1)))",
            &[(Mismatch, "id(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, dbg([Two.P(\"s\", 1)]))",
            &[(Mismatch, "h(")],
        ),
    ]
};

/// An argument that gets no context is reported as a whole, or at the call head on an early join.
/// Its shape can be wrong, as an optional for a plain parameter, or it can return another nominal
/// type. A direct safe call reports its wrong argument (`"s"`), while nested safe calls report the
/// call or enclosing form.
#[test]
fn a_partly_bound_parameter_should_report_the_whole_argument_without_context() {
    check_partial_rows(WHOLE_ROWS);
}

/// The rows of the test with the name
/// `a_partly_bound_parameter_should_report_cannot_infer_when_the_context_fixes_nothing`.
const INFER_ROWS: &[PartialRow<'static>] = {
    use Code::{CannotInfer, Mismatch};
    &[
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, pr(true))",
            &[(CannotInfer, "pr(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, Two.P(true, None))",
            &[(CannotInfer, "Two.P(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>?) {}\n",
            "h(true, Some(None))",
            &[(Mismatch, "Some(")],
        ),
        (
            "fn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "h(true, [])",
            &[(CannotInfer, "h(")],
        ),
        (
            "fn h<U, V>(a: U, b: Two<U, V>??) {}\n",
            "h(true, Some(Some(None)))",
            &[(Mismatch, "Some(")],
        ),
    ]
};

/// A context that holds no type for the parameter that is left leaves it to be reported as
/// cannot infer.
#[test]
fn a_partly_bound_parameter_should_report_cannot_infer_when_the_context_fixes_nothing() {
    check_partial_rows(INFER_ROWS);
}

/// The rows of `a_safe_call_that_waits_for_a_plain_context_should_get_no_context`.
const SAFE_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "let d: D? = D()\nh(true, id(d?.m2(\"s\")))",
            &[(Mismatch, "id(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn h<U, V>(a: U, b: [Two<U, V>]) {}\n",
            "let d: D? = D()\nh(true, [d?.m2(\"s\")])",
            &[(Mismatch, "d?.m2(")],
        ),
        (
            "struct D { fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") } }\nfn hn<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "let d: D? = D()\nhn(true, Two.P(d?.m2(\"s\"), 2))",
            &[(Mismatch, "Two.P(")],
        ),
        (
            "fn h3<U, V>(a: U, b: V, c: Two<U, V>) {}\n",
            "let c: C? = C()\nh3(true, 1, c?.m(\"s\", None))",
            &[(Mismatch, "\"s\"")],
        ),
    ]
};

/// A safe call has an optional value, so a plain context cannot meet it. When `U` and `V` are
/// already bound, the direct safe call reports its wrong argument (`"s"`). When `V` is still open
/// inside an enclosing form, the mismatch reports `"id("`, `"d?.m2("`, or `"Two.P("`.
#[test]
fn a_safe_call_that_waits_for_a_plain_context_should_get_no_context() {
    check_partial_rows(SAFE_ROWS);
}

/// The rows of
/// `a_waiting_call_at_a_mismatching_bare_type_parameter_should_report_the_outer_call`.
const BARE_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[
        (
            "fn k2<A>() -> Two<string, A> { panic(\"e\") }\nfn ho<U, V>(a: U, b: Two<U, V>?) {}\n",
            "ho(true, Some(k2()))",
            &[(Mismatch, "ho(")],
        ),
        (
            "fn k2<A>() -> Two<string, A> { panic(\"e\") }\nfn hn<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n",
            "hn(true, Two.P(k2(), 2))",
            &[(Mismatch, "hn(")],
        ),
        (
            "fn k2<A>() -> Two<string, A> { panic(\"e\") }\nfn h<U, V>(a: U, b: Two<U, V>) {}\n",
            "h(true, id(k2()))",
            &[(Mismatch, "h(")],
        ),
        (
            "fn k3<A>() -> Two<string, A>? { panic(\"e\") }\nfn ho<U, V>(a: U, b: Two<U, V>?) {}\n",
            "ho(true, id(k3()))",
            &[(Mismatch, "ho(")],
        ),
        (
            "struct K { fn k4<A>(self) -> Two<string, A> { panic(\"e\") } }\nfn ho<U, V>(a: U, b: Two<U, V>?) {}\n",
            "let kk: K? = K()\nho(true, id(kk?.k4()))",
            &[(Mismatch, "ho(")],
        ),
        (
            "struct K { fn k4<A>(self) -> Two<string, A> { panic(\"e\") } }\nfn hno<U, V>(a: U, b: Two<Two<U, V>?, i64>) {}\n",
            "let kk: K? = K()\nhno(true, Two.P(kk?.k4(), 2))",
            &[(Mismatch, "hno(")],
        ),
    ]
};

/// A waiting call whose fixed type conflicts with the outer argument enters the early join.
/// The mismatch then reports E0032 at the outer call head instead of leaving an unbound parameter.
#[test]
fn a_waiting_call_at_a_mismatching_bare_type_parameter_should_report_the_outer_call() {
    check_partial_rows(BARE_ROWS);
}

/// The rows of `an_expected_type_with_no_hole_should_give_no_hint`.
const NO_HOLE_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[(
        "",
        "let n: i64 = 5\nlet t: Two<u8, i64> = mk(id(n), 1)",
        &[(Mismatch, "id(n)")],
    )]
};

/// The expected type of a call that has no hole is no hint: the arguments of the call get no
/// context from it.
#[test]
fn an_expected_type_with_no_hole_should_give_no_hint() {
    check_partial_rows(NO_HOLE_ROWS);
}

/// The rows of `an_argument_with_labels_out_of_order_should_report_only_the_order`.
const ORDER_ROWS: &[PartialRow<'static>] = {
    use Code::FieldOutOfOrder;
    &[(
        "fn h<U, V>(a: U, b: Box<U, V>) {}\n",
        "h(true, Box(b: 1, a: \"s\"))",
        &[(FieldOutOfOrder, "b: 1")],
    )]
};

/// A construction with its labels out of order reports the order alone.
#[test]
fn an_argument_with_labels_out_of_order_should_report_only_the_order() {
    check_partial_rows(ORDER_ROWS);
}

/// The rows of `a_failed_bound_should_not_hide_the_part_that_is_wrong`.
const BOUND_ROWS: &[PartialRow<'static>] = {
    use Code::{Mismatch, NotConform};
    &[(
        "fn h<T: I, U, V>(_a: Two<T, T.Item>, _b: U, _c: Two<U, V>) {}\n",
        "h(Two.P(5, 7), true, Two.P(\"s\", 1))",
        &[(Mismatch, "h("), (NotConform, "Two.P(5")],
    )]
};

/// A failed bound is reported, and the conflict of the arguments for a later parameter is still
/// reported, at the call.
#[test]
fn a_failed_bound_should_not_hide_the_part_that_is_wrong() {
    check_partial_rows(BOUND_ROWS);
}

/// A call that waits inside a call that waits binds the parameter from the inner call's value:
/// `Ok(Ok(1))` for `Result<Result<T, bool>, string>` binds `T = i64`, and `Ok(Ok("s"))` binds
/// `T = string`. The outer call gives the inner one its context, with a hole for `T`.
#[test]
fn a_waiting_call_inside_a_waiting_call_should_bind_the_parameter() {
    with_prelude();
    for (arg, ty) in [("Ok(Ok(1))", "i64"), ("Ok(Ok(\"s\"))", "string")] {
        let src = format!(
            "fn f<T>(r: Result<Result<T, bool>, string>) {{}}\nfn main() {{\n    f({arg})\n}}"
        );
        assert_eq!(call_types(&src, "f"), [ty, "unit"], "{arg}");
    }
}

/// The join of the call looks at each element of an array literal once, and gives each element
/// its context with no new walk. So the work for an array literal of generic calls grows with the
/// elements, not with their square. Each element is a call that the context reaches.
#[test]
fn array_literal_context_should_cost_one_step_for_each_element() {
    let steps = |n: usize| {
        let src = format!(
            "enum Two<A, B> {{\n    P(A, B)\n}}\n\
             fn h<U, V>(a: U, b: [Two<U, V>]) {{}}\n\
             fn main() {{\n    h(true, [{}])\n}}",
            vec!["Two.P(true, 1)"; n].join(", ")
        );
        call_work(&src)
    };
    assert_near_linear(steps(100), steps(200), steps(300));
}

/// An array literal nested `d` deep, for a parameter that is `d` arrays deep. The join of the
/// call gives each level its element context with no new walk. So the work grows with the depth,
/// not with its square. `call_work` counts the work of the call.
#[test]
fn nested_array_literal_context_should_cost_one_step_for_each_level() {
    let steps = |depth: usize| {
        let src = format!(
            "enum Two<A, B> {{\n    P(A, B)\n}}\n\
             fn h<U, V>(a: U, b: {}Two<U, V>{}) {{}}\n\
             fn main() {{\n    h(true, {}Two.P(true, 1){})\n}}",
            "[".repeat(depth),
            "]".repeat(depth),
            "[".repeat(depth),
            "]".repeat(depth),
        );
        call_work(&src)
    };
    assert!(steps(1) > 0, "the counters should count the work");
    assert_near_linear(steps(10), steps(20), steps(30));
}

/// As the test above, but each level also holds a local variable, which takes no context. Each
/// level is a join of its elements, and the join of a level does not make the types of the levels
/// below it again. So the work grows with the depth, not with its square. `call_work` counts the
/// work of the call.
#[test]
fn nested_array_literal_with_local_variables_should_cost_one_step_for_each_level() {
    let steps = |depth: usize| {
        let body: String = (0..depth)
            .map(|level| match level {
                0 => "    let t0 = Two.P(true, 1)\n".to_string(),
                _ => format!("    let t{level} = [t{}]\n", level - 1),
            })
            .collect();
        let literal = (1..depth).fold("[Two.P(true, 1), t0]".to_string(), |inner, level| {
            format!("[{inner}, t{level}]")
        });
        let src = format!(
            "enum Two<A, B> {{\n    P(A, B)\n}}\n\
             fn h<U, V>(a: U, b: {}Two<U, V>{}) {{}}\n\
             fn main() {{\n{body}    h(true, {literal})\n}}",
            "[".repeat(depth),
            "]".repeat(depth),
        );
        call_work(&src)
    };
    assert!(steps(1) > 0, "the counters should count the work");
    assert_near_linear(steps(10), steps(20), steps(30));
}

/// A chain of `Some(...)` `d` deep, for an optional parameter that is `d` deep. Each `Some` is a
/// call, and the call of a level does not make the types of the levels below it again. So the
/// work grows with the depth, not with its square. `call_work` counts the work of the call.
#[test]
fn nested_some_context_should_cost_one_step_for_each_level() {
    with_prelude();
    let steps = |depth: usize| {
        let src = format!(
            "enum Two<A, B> {{\n    P(A, B)\n}}\n\
             fn h<U, V>(a: U, b: Two<U, V>{}) {{}}\n\
             fn main() {{\n    h(true, {}Two.P(true, 1){})\n}}",
            "?".repeat(depth),
            "Some(".repeat(depth),
            ")".repeat(depth),
        );
        call_work(&src)
    };
    assert!(steps(1) > 0, "the counters should count the work");
    assert_near_linear(steps(10), steps(20), steps(30));
}

/// GIVEN a generic call nested 20, 40 and 60 deep as the argument of a generic call: `id(...)`,
///   `id([...])`, `k(1, ...)` and `id(-(...))`
/// WHEN each is checked
/// THEN the expressions that `takes_member` walks grow in step with the depth: a call checked
///   inside its join takes the answer kept for its argument, and walks it no second time
#[test]
fn nested_generic_calls_should_walk_each_argument_for_its_join_once() {
    crate::on_compiler_stack(|| {
        with_prelude();
        let walks = |(open, close): (&str, &str), depth: usize| {
            let src = format!(
                "fn k<T>(a: T, b: T) -> T {{ b }}\nfn id<T>(x: T) -> T {{ x }}\n\
                 fn main() {{\n    let v = {}1{}\n    print(v)\n}}",
                open.repeat(depth),
                close.repeat(depth),
            );
            generic::MEMBER_WALKS.set(0);
            clean(&src);
            generic::MEMBER_WALKS.get()
        };
        for row in [
            ("id(", ")"),
            ("id([", "])"),
            ("k(1, ", ")"),
            ("id(-(", "))"),
        ] {
            assert_near_linear_for(
                &format!("{row:?}: "),
                walks(row, 20),
                walks(row, 40),
                walks(row, 60),
            );
        }
    });
}

/// GIVEN a struct of 20, 40 and 60 type parameters, built under its written type
/// WHEN each is checked
/// THEN the entries that `note_lone_arg` reads, writes and adds grow in step with the parameters:
///   it notes each argument at the index of its parameter, and reads no other entry
#[test]
fn a_constructor_of_many_type_parameters_should_note_each_lone_argument_once() {
    let steps = |k: usize| {
        let params: Vec<String> = (0..k).map(|i| format!("A{i}")).collect();
        let fields = (0..k).fold(String::new(), |text, i| text + &format!("    f{i}: A{i}\n"));
        let written = vec!["i64"; k].join(", ");
        let given: Vec<String> = (0..k).map(|i| format!("f{i}: 1")).collect();
        let src = format!(
            "struct Tup<{}> {{\n{fields}}}\nfn main() {{\n    let t: Tup<{written}> = Tup({})\n    \
             print(t.f0)\n}}",
            params.join(", "),
            given.join(", "),
        );
        generic::LONE_STEPS.set(0);
        clean(&src);
        generic::LONE_STEPS.get()
    };
    assert!(steps(2) > 0, "the counter should count the notes");
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// A generic call nested `d` deep, as an argument of a generic call, and a join or an operator
/// nested so. Each argument, element, branch and operand of these rows is a member of its join
/// (Tasks 5c and 5d-2), so no level ranks its siblings: the count of rank steps is the same at
/// each depth. `body.memos.ranked` would answer a second rank of a span. The depths are far below
/// the nesting limit of the parser (256).
#[test]
fn nested_generic_calls_should_rank_each_expression_once() {
    crate::on_compiler_stack(|| {
        with_prelude();
        // The statement is `before`, then `open` repeated `depth` times, `inner`, `close` likewise.
        let steps = |(before, open, inner, close): (&str, &str, &str, &str), depth: usize| {
            let src = format!(
                "fn k<T>(a: T, b: T) -> T {{ b }}\nfn id<T>(x: T) -> T {{ x }}\n\
             fn k2<T, U>(a: T, b: U) -> U {{ b }}\n\
             fn main() {{\n    let c = true\n    let x: u8 = 3\n    {before}{}{inner}{}\n}}",
                open.repeat(depth),
                close.repeat(depth),
            );
            generic::RANK_STEPS.set(0);
            clean(&src);
            generic::RANK_STEPS.get()
        };
        for row in [
            ("let r: u8 = ", "k(1, ", "1", ")"),
            ("let r: u8? = ", "id(", "1", ")"),
            ("let r: u8? = ", "k(Some(1), ", "None", ")"),
            // Only the second argument gives the call its type. The first row nests at that place,
            // and the second at the place that is not carried, which ranking does not walk.
            ("let r: u8 = ", "k2(x, ", "1", ")"),
            ("let r: u8 = ", "k2(", "1", ", 1)"),
        ] {
            assert_eq!(steps(row, 60), steps(row, 1), "{row:?}");
        }
        // An array in an array, an `if` in an `if`, an operator in an operator. Each level recurses
        // deeper than a call does, and 60 levels overflow the stack of a debug test thread, so the
        // depths are smaller.
        for row in [
            ("let r = ", "[1, ", "1", "].len()"),
            ("let r = ", "if c { x } else { ", "1", " }"),
            ("let r = ", "x + (", "1", ")"),
            ("let r = ", "{ 1 } + (", "x", ")"),
        ] {
            assert_eq!(steps(row, 30), steps(row, 1), "{row:?}");
        }
    });
}

/// An operator nested `d` deep, over integer literals, in an argument of `id`, with a loop as
/// its leaf. Before Task 5e the argument was ranked, and a walk that was not kept read each
/// operand again at each level: the work grew with the square of the depth (#367). Now the loop
/// is a member of the call's join, as each other form is (ADR 0052). So the join's walk of value
/// positions (`VALUE_STEPS`) counts the work. The context can be a type. The depths are far below
/// the nesting limit of the parser (256), and small enough for the stack of a debug test thread.
#[test]
fn nested_int_literals_should_be_walked_once() {
    crate::on_compiler_stack(|| {
        // The statement is `before`, then `open` repeated `depth` times, `inner`, `close` likewise,
        // in an argument of `id`.
        let steps = |(before, open, inner, close): (&str, &str, &str, &str), depth: usize| {
            let src = format!(
                "fn id<T>(x: T) -> T {{ x }}\nfn main() {{\n    let y = 1\n    {before}id({}{inner}{})\n    print(y)\n}}",
                open.repeat(depth),
                close.repeat(depth),
            );
            VALUE_STEPS.set(0);
            clean(&src);
            VALUE_STEPS.get()
        };
        for row in [
            ("let r = ", "1 + (", "loop { break 1 }", ")"),
            ("let r = ", "(", "loop { break 1 }", ") + 1"),
            ("let r = ", "1 + (", "loop { break y }", ")"),
            ("let r: i64 = ", "1 + (", "loop { break 1 }", ")"),
        ] {
            assert!(
                steps(row, 2) > 0,
                "{row:?}: the counter should count the walk"
            );
            assert_near_linear_for(
                &format!("{row:?}: "),
                steps(row, 10),
                steps(row, 20),
                steps(row, 30),
            );
        }
    });
}

/// An argument of `id` is a chain of `+` over integer literals. A name is at its start, and a
/// mismatched operand is at its end (E0032). The checker ranks the argument, and `int_literal`
/// answers for the subtree of each level of the chain. A walk that is not kept reads the operands
/// of each level again: the work grows with the square of the length (#367). The lengths stay
/// below the nesting limit of the parser (256).
#[test]
fn int_literals_of_a_mismatched_argument_should_be_walked_once() {
    crate::on_compiler_stack(|| {
        let steps = |length: usize| {
            let src = format!(
                "fn id<T>(x: T) -> T {{ x }}\nfn main() {{\n    let y = 1\n    let a: [i64]? = None\n    let r = id(y{} + a?.len())\n}}",
                " + 1".repeat(length),
            );
            INT_LITERAL_STEPS.set(0);
            drop(diags(&src));
            INT_LITERAL_STEPS.get()
        };
        assert_near_linear(steps(60), steps(120), steps(180));
    });
}

/// The program of `a_nested_array_literal_should_resolve_its_type_a_linear_number_of_times`: an
/// array literal `depth` deep, for a parameter type with `end` at its end. `bottom` is what the
/// innermost level holds, and `setup` is the line before the call.
fn nested_array_program(depth: usize, end: &str, bottom: &str, setup: &str) -> String {
    let (open, close) = ("[".repeat(depth), "]".repeat(depth));
    format!(
        "enum Two<A, B> {{\n    P(A, B)\n}}\n\
         fn mk<A>(a: A) -> Two<A, i64> {{ Two.P(a, 1) }}\n\
         fn f<T>(_x: {open}{end}{close}) {{}}\n\
         fn main() {{\n    {setup}\n    f({open}{bottom}{close})\n}}"
    )
}

/// An array literal `d` deep, for a parameter type `d` arrays deep that names `T` at its end.
/// Each level takes the context of its element from the level above, and its bound element type
/// from the level below, so no level walks the type below it. The work grows with the depth, not
/// with its square (#301). The depths are far below the nesting limit of the parser, and small
/// enough for the stack of a debug test thread. The literal is refused when an element at the
/// bottom takes no context, a local variable or a `None`. Each level then still takes its
/// context from the level above, and does not walk the type below it. `call_work` counts the work
/// of the call.
#[test]
fn a_nested_array_literal_should_resolve_its_type_a_linear_number_of_times() {
    crate::on_compiler_stack(|| {
        with_prelude();
        for (end, bottom, setup) in [
            ("Two<T, i64>", "mk(true)", ""),
            ("Two<T, i64>", "y", "let y = mk(true)"),
            ("Two<T, i64>?", "mk(true), None", ""),
        ] {
            let walked = |depth: usize| call_work(&nested_array_program(depth, end, bottom, setup));
            assert!(
                walked(1) > 0,
                "{bottom}: the counters should count the work"
            );
            assert_near_linear_for(&format!("{bottom}: "), walked(20), walked(40), walked(60));
        }
    });
}

/// The declarations that the rows of `nested_array_literals_should_keep_their_types` share. Each
/// `f` takes an array of arrays with a type that names `T` at its end.
const NESTED_ARRAY_DECLS: &str = "enum Two<A, B> {\n    P(A, B)\n}\n\
    fn mk<A>(a: A) -> Two<A, i64> { Two.P(a, 1) }\n\
    fn mk2<A>(a: A) -> Two<A, A> { Two.P(a, a) }\n\
    fn id<T>(x: T) -> T { x }\n\
    fn f<T>(_x: [[Two<T, i64>]]) -> i64 { 0 }\n\
    fn fopt<T>(_x: [[Two<T, i64>?]]) -> i64 { 0 }\n\
    fn fto<T>(_x: [[T?]]) -> i64 { 0 }\n\
    fn f2<T>(_x: [[Two<T, T>]]) -> i64 { 0 }\n\
    fn f3<T>(_x: [[[Two<T, i64>]]]) -> i64 { 0 }\n\
    fn fs<T>(_x: [[Two<T, i64>]]?) -> i64 { 0 }\n\
    interface I {\n    type Item\n}\n\
    struct W: I {\n    type Item = i64\n}\n\
    struct V: I {\n    type Item = bool\n}\n\
    fn mkw() -> Two<i64, W> { Two.P(1, W()) }\n\
    fn mkv() -> Two<bool, V> { Two.P(true, V()) }\n\
    fn fa<T: I>(_x: [[Two<T.Item, T>]]) -> i64 { 0 }\n\
    fn fb<T: I>(_x: [[Two<T.Item, T>?]]) -> i64 { 0 }\n\
    fn idl<T>(xs: [T]) -> [T] { xs }\n\
    fn gl<T>(_c: [[Two<T, i64>]], _d: T) -> i64 { 0 }\n\
    fn gl2<T>(_c: [[Two<T, i64>]], _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkb<E>() -> Result<bool, E> { Ok(true) }\n";

/// The rows of `nested_array_literals_should_keep_their_types`: a body, and the codes, each with
/// the text of the last line where it is reported. The output of each row is the same as before
/// a level took its context and its bound type from the levels next to it (#301).
const NESTED_ARRAY_ROWS: &[(&str, &[(Code, &str)])] = {
    use Code::{CannotInfer, Mismatch};
    &[
        // The type at the end binds `T`, and each level has the type of the one inside.
        ("print(f([[mk(true)]]))", &[]),
        ("print(f3([[[mk(true)]]]))", &[]),
        // An optional element type, with a `None` beside the call or in a level of its own.
        ("print(fopt([[mk(true)]]))", &[]),
        ("print(fopt([[mk(true), None]]))", &[]),
        ("print(fopt([[None, mk(true)]]))", &[]),
        ("print(fopt([[None], [mk(true)]]))", &[]),
        // `T?` at the bottom takes a value that is not optional, and a `None`.
        ("print(fto([[mk(true)]]))", &[]),
        ("print(fto([[1, None]]))", &[]),
        ("print(fto([[None], [1]]))", &[]),
        ("print(fto([[Some(1), None]]))", &[]),
        ("print(fto([[1], [Some(2)]]))", &[]),
        ("print(fto([[None]]))", &[(CannotInfer, "fto(")]),
        // A level with two elements, and one where an element is `[]`.
        ("print(f([[mk(true)], [mk(false)]]))", &[]),
        ("print(f([[mk(true)], []]))", &[]),
        ("print(f([[], [mk(true)]]))", &[]),
        ("print(f3([[[mk(true)], []], [[mk(false)]]]))", &[]),
        ("print(f([[]]))", &[(CannotInfer, "f(")]),
        ("print(f([[], []]))", &[(CannotInfer, "f(")]),
        // The second element disagrees, at the bottom or one level up: one E0032, at the head of
        // the call, as a nested join reports at the outer head (ADR 0052).
        ("print(f([[mk(true)], [mk(1)]]))", &[(Mismatch, "f(")]),
        (
            "print(f([[mk(true), mk(1)], [mk(false)]]))",
            &[(Mismatch, "f(")],
        ),
        ("print(f3([[[mk(true)], [mk(2)]]]))", &[(Mismatch, "f3(")]),
        ("print(fto([[1], [\"s\"]]))", &[(Mismatch, "fto(")]),
        // An element type that names `T` at two places.
        ("print(f2([[mk2(true)]]))", &[]),
        ("print(f2([[mk(true)]]))", &[(Mismatch, "f2(")]),
        ("print(f2([[mk2(true)], [mk2(1)]]))", &[(Mismatch, "f2(")]),
        // The same depth under `Some(...)` and under a generic call.
        ("print(fs(Some([[mk(true)]])))", &[]),
        ("print(f(id([[mk(true)]])))", &[]),
        // An associated type in the element type is replaced in the bound type of each level.
        ("print(fa([[mkw()]]))", &[]),
        ("print(fa([[mkw(), mkw()], [mkw()]]))", &[]),
        ("print(fb([[mkw(), None]]))", &[]),
        ("print(fa([[mkw()], [mkv()]]))", &[(Mismatch, "fa(")]),
        // The context of the call holds a hole, which hints `T`. So the outer literal goes to
        // `inferred_array`, and its element type is `T`, not an array.
        ("print(gl(idl([[mk(true)]]), true))", &[]),
        ("print(gl2(idl([[mk(true)], [mk(false)]]), mkb()))", &[]),
        // An element that is a local variable takes no context, and binds or meets the type.
        ("let x = [mk(true)]\nprint(f([x]))", &[]),
        ("let x = [mk(true)]\nprint(f([[mk(false)], x]))", &[]),
        (
            "let x = [mk(1)]\nprint(f([[mk(false)], x]))",
            &[(Mismatch, "f(")],
        ),
        // A local variable at the bottom refuses the literals above it. Each level
        // still takes its context from the level above.
        ("let y = mk(true)\nprint(f3([[[y]]]))", &[]),
        (
            "let y = mk(true)\nprint(f3([[[mk(false)], [y]], [[mk(true)]]]))",
            &[],
        ),
        (
            "let y = mk(true)\nprint(f3([[[mk(false)], [y]], [[mk(1)]]]))",
            &[(Mismatch, "f3(")],
        ),
    ]
};

/// An array literal in an array literal gets the context of its element from the context of the
/// literal around it, and its bound element type from the literal inside. Both are the same as
/// the walks of the element type that they replace (#301).
#[test]
fn nested_array_literals_should_keep_their_types() {
    with_prelude();
    for &(body, expected) in NESTED_ARRAY_ROWS {
        let src = format!(
            "{NESTED_ARRAY_DECLS}fn main() {{\n    {}\n}}",
            body.replace('\n', "\n    ")
        );
        let line = NESTED_ARRAY_DECLS.lines().count() + 1 + body.lines().count();
        let last = body.lines().last().expect("a row should have a call");
        let expected: Vec<_> = expected
            .iter()
            .map(|&(code, at)| {
                let col = 4
                    + last
                        .find(at)
                        .unwrap_or_else(|| panic!("`{at}` in `{last}`"))
                    + 1;
                (code, (line, col))
            })
            .collect();
        codes_row(body, &src, &expected);
    }
}

/// The declarations that the rows of the failed bound tests share. `J` is an interface that no type
/// conforms to, and `V` conforms to `K<i64>` only. `none` and `two` are calls that only their
/// context can bind.
const REJECT_DECLS: &str = "interface J {\n}\n\
    interface K<X> {\n}\n\
    struct V: K<i64> {\n}\n\
    struct Plain {\n    d: any Display\n}\n\
    fn none<T>() -> T? { None }\n\
    fn two<A, B>() -> Two<A, B> { panic(\"e\") }\n";

/// A row of `PartialRow`, with the declarations that it follows written before its own.
type SharedRow<'a> = (String, &'a str, &'a [(Code, &'a str)]);

/// `check_partial_rows`, with `shared` before the declarations of each row.
fn check_rows_after(shared: &str, rows: &[PartialRow<'_>]) {
    let rows: Vec<SharedRow<'_>> = rows
        .iter()
        .map(|&(decls, body, expected)| (format!("{shared}{decls}"), body, expected))
        .collect();
    let rows: Vec<PartialRow<'_>> = rows
        .iter()
        .map(|(decls, body, expected)| (decls.as_str(), *body, *expected))
        .collect();
    check_partial_rows(&rows);
}

/// The rows of `a_failed_bound_should_not_check_a_later_argument_against_the_rejected_type`.
const REJECT_ROWS: &[PartialRow<'static>] = {
    use Code::{Mismatch, NotConform};
    const P: &str = "Two.P(n";
    &[
        // The first argument binds `T` to `i64`. `I` has no conformance for it.
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, T.Item>, _a: T) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I, U>(_p: Two<T, i64>, _a: Two<T, U>) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), Two.P(W(), 1))",
            &[(NotConform, P)],
        ),
        // The parameter is in an array, an optional and a nested call.
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: [T]) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), [W(), W()])",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: [[T]]) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), [[W()], [W()]])",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: [T?]) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), [Some(W()), None])",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T?) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), Some(W()))",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), id(W()))",
            &[(NotConform, P)],
        ),
        // Two arguments after it, and one that is wrong in its own right.
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T, _b: T) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W(), \"s\")",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T, _b: bool) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W(), 1)",
            &[(NotConform, P), (Mismatch, "1)")],
        ),
        // Each bound that fails is reported, and each parameter that has one is rejected.
        (
            "fn h<T: I, U: J>(_p: Two<T, U>, _a: T, _b: U) {}\n",
            "let n: i64 = 5\nh(Two.P(n, true), W(), false)",
            &[(NotConform, P), (NotConform, P)],
        ),
        (
            "fn h<T: I & J>(_p: Two<T, i64>, _a: T) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W())",
            &[(NotConform, P), (NotConform, P)],
        ),
        (
            "fn h<T: I & J>(_p: Two<T, i64>, _a: T) {}\n",
            "h(Two.P(W(), 7), W())",
            &[(NotConform, "Two.P(W")],
        ),
        // A second bound of the rejected parameter waits for `U`. It is not checked when `U` binds.
        (
            "fn h<T: I & K<U>, U>(_a: T, _b: U) {}\n",
            "let a = 5\nlet b = \"s\"\nh(a, b)",
            &[(NotConform, "a")],
        ),
        // The bound names another parameter.
        (
            "fn h<T: K<U>, U>(_a: T, _b: U, _c: Two<T, U>) {}\n",
            "h(5, \"s\", Two.P(V(), \"t\"))",
            &[(NotConform, "Two.P(V")],
        ),
        // The type argument is written.
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T) {}\n",
            "let n: i64 = 5\nh<i64>(Two.P(n, 7), W())",
            &[(NotConform, "i64")],
        ),
        (
            "fn f<T: Eq>(_a: T, _b: T) {}\n",
            "f(Plain(d: 1), 5)",
            &[(NotConform, "Plain(d: 1)")],
        ),
        // A method, a method of a generic struct, a safe call, a construction and a variant.
        (
            "struct Bx {\n    fn m<T: I>(self, _p: Two<T, i64>, _a: T) {}\n}\n",
            "let n: i64 = 5\nBx().m(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "struct Gr<X> {\n    x: X\n    fn m<U: I>(self, _p: Two<U, i64>, _a: U) {}\n}\n",
            "let n: i64 = 5\nGr(x: true).m(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "struct Sf {\n    fn m<T: I>(self, _p: Two<T, i64>, _a: T) {}\n}\n",
            "let n: i64 = 5\nlet o: Sf? = Sf()\no?.m(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "struct Hold<T: I> {\n    p: Two<T, i64>\n    a: T\n}\n",
            "let n: i64 = 5\nHold(p: Two.P(n, 7), a: W())",
            &[(NotConform, P)],
        ),
        (
            "enum En<T: I> {\n    V(Two<T, i64>, T)\n}\n",
            "let n: i64 = 5\nEn.V(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
    ]
};

/// A parameter whose bound fails is rejected: no argument after it is asked for the type that the
/// bound rejected, so the failed bound is the call's only error for that parameter.
#[test]
fn a_failed_bound_should_not_check_a_later_argument_against_the_rejected_type() {
    check_rows_after(REJECT_DECLS, REJECT_ROWS);
}

/// The rows of `an_argument_after_a_failed_bound_should_report_the_part_that_is_wrong`.
const REJECT_PART_ROWS: &[PartialRow<'static>] = {
    use Code::{Mismatch, NotConform};
    const P: &str = "Two.P(n";
    &[
        // `U` is not rejected: the arguments that bind it join, and their conflict is reported
        // at the call.
        (
            "fn h<T: I, U>(_p: Two<T, T.Item>, _a: U, _b: Two<U, T.Item>) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), true, Two.P(\"s\", 3))",
            &[(Mismatch, "h("), (NotConform, P)],
        ),
        (
            "fn h<T: I, S: I, U>(_p: Two<T, T.Item>, _s: S, _a: U, _b: Two<U, S.Item>) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), W(), true, Two.P(\"s\", 2))",
            &[(Mismatch, "h("), (NotConform, P)],
        ),
        (
            "fn h<T: I, U>(_p: Two<T, i64>, _a: Two<T, U>, _b: U) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), Two.P(W(), 1), \"s\")",
            &[(Mismatch, "h("), (NotConform, P)],
        ),
        // The elements of the array are members of the join of `U` (Task 5c): one report at the
        // call that names `1`, `2` and `"s"`, as the nested join rule gives.
        (
            "fn h<T: I, U>(_p: Two<T, i64>, _a: [Two<T, U>], _b: U) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), [Two.P(W(), 1), Two.P(W(), 2)], \"s\")",
            &[(Mismatch, "h("), (NotConform, P)],
        ),
        // The part that is not the rejected parameter must still meet the parameter's type.
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: Two<T, bool>) {}\n",
            "let n: i64 = 5\nlet t = Two.P(W(), 1)\nh(Two.P(n, 7), t)",
            &[(NotConform, P), (Mismatch, "t)")],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: Two<T, bool>) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), mk(W(), 1))",
            &[(NotConform, P), (Mismatch, "1)")],
        ),
    ]
};

/// A rejected parameter meets every type. The other parts of the argument, and the other
/// parameters of the call, are still checked.
#[test]
fn an_argument_after_a_failed_bound_should_report_the_part_that_is_wrong() {
    check_rows_after(REJECT_DECLS, REJECT_PART_ROWS);
}

/// The rows of `a_call_that_waits_for_a_rejected_parameter_should_report_no_inference_error`.
const REJECT_WAIT_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[
        (
            "fn h<T: I>(_p: T, _a: T?) {}\n",
            "h(5, none())",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: [T?]) {}\n",
            "h(5, [none()])",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: Two<T, i64>) {}\n",
            "h(5, two())",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: Two<T, T>) {}\n",
            "h(5, two())",
            &[(NotConform, "5")],
        ),
    ]
};

/// The context of a call that waits holds `REJECTED` for a rejected parameter. The call rejects its
/// own parameter there, and the failed bound is the cause, so the call adds no E0050.
#[test]
fn a_call_that_waits_for_a_rejected_parameter_should_report_no_inference_error() {
    check_rows_after(REJECT_DECLS, REJECT_WAIT_ROWS);
}

/// The rows of the test of a call that waits for another parameter, below.
const OTHER_WAIT_ROWS: &[PartialRow<'static>] = {
    use Code::{CannotInfer, NotConform};
    &[
        (
            "fn h<T: I, U>(_p: Two<T, i64>, _a: U?) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), none())",
            &[(CannotInfer, "h("), (NotConform, "Two.P(n")],
        ),
        (
            "fn h<T: I, U>(_p: Two<T, i64>, _a: [U?]) {}\n",
            // The element is a member of the join of `U` (Task 5c): the call reports, as above.
            "let n: i64 = 5\nh(Two.P(n, 7), [none()])",
            &[(CannotInfer, "h("), (NotConform, "Two.P(n")],
        ),
    ]
};

/// The context of a call that waits for `U` holds `HOLE` for `U`, which no bound rejected. The
/// call cannot bind it, and nothing else reports that, so the call keeps its E0050 after a failed
/// bound of `T`. A call in an array argument is a member of the outer call's join. So the outer
/// call gives that E0050 at its head (ADR 0052).
#[test]
fn a_call_that_waits_for_another_parameter_should_still_report_its_own_inference_error() {
    check_rows_after(REJECT_DECLS, OTHER_WAIT_ROWS);
}

/// The rows of `a_rejected_part_of_a_context_should_reject_the_parameter_of_a_nested_call`.
const NESTED_REJECT_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[
        // A call that has not failed itself passes the context on: `id` gives it to `none`.
        (
            "fn h<T: I>(_p: T, _a: T?) {}\n",
            "h(5, id(none()))",
            &[(NotConform, "5")],
        ),
        (
            "struct Gm {\n    fn m<X>(self, x: X) -> X { x }\n}\n\
             fn h<T: I>(_p: T, _a: T?) {}\n",
            "h(5, Gm().m(none()))",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: [T?]) {}\n",
            "h(5, [id(none())])",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: Two<T, i64>) {}\n",
            "h(5, id(two()))",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T?) {}\n",
            "let n: i64 = 5\nh(Two.P(n, 7), id(none()))",
            &[(NotConform, "Two.P(n")],
        ),
        // A bare `T` is the whole context, so the call meets `REJECTED` itself. It rejects each
        // parameter that its result names, and meets a part that names none.
        (
            "fn h<T: I>(_p: T, _a: T) {}\n",
            "h(5, none())",
            &[(NotConform, "5")],
        ),
        (
            "fn arr<X>() -> [X] { panic(\"e\") }\nfn h<T: I>(_p: T, _a: T) {}\n",
            "h(5, arr())",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: T) {}\n",
            "h(5, two())",
            &[(NotConform, "5")],
        ),
        (
            "fn bx<A, B>() -> Box<A, B> { panic(\"e\") }\nfn h<T: I>(_p: T, _a: T) {}\n",
            "h(5, bx())",
            &[(NotConform, "5")],
        ),
        (
            "fn two_i<A>() -> Two<A, i64> { panic(\"e\") }\nfn h<T: I>(_p: T, _a: T) {}\n",
            "h(5, two_i())",
            &[(NotConform, "5")],
        ),
        // `Some`, a variant and a safe call pass the context on to their parts.
        (
            "fn h<T: I>(_p: T, _a: T?) {}\n",
            "h(5, Some(none()))",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: Two<T, i64>) {}\n",
            "let n = 5\nh(n, Two.P(none(), 1))",
            &[(NotConform, "n")],
        ),
        // A context that holds `REJECTED` inside, and no `HOLE`, rejects each parameter that a
        // call in an argument binds there: no type stands for the part, so the call reports
        // nothing for it.
        (
            "fn any<X>() -> X { panic(\"e\") }\nfn h<T: I>(_p: T, _a: [T]) {}\n",
            "h(5, any())",
            &[(NotConform, "5")],
        ),
        (
            "fn any<X>() -> X { panic(\"e\") }\nfn h<T: I>(_p: T, _a: Two<T, i64>) {}\n",
            "h(5, any())",
            &[(NotConform, "5")],
        ),
        (
            "fn any<X>() -> X { panic(\"e\") }\nfn h<T: I>(_p: T, _a: [[T]]) {}\n",
            "h(5, [any()])",
            &[(NotConform, "5")],
        ),
        (
            "fn h<T: I>(_p: T, _a: [T?]) {}\n",
            "h(5, id([none()]))",
            &[(NotConform, "5")],
        ),
        (
            "fn any<X>() -> X { panic(\"e\") }\nfn h<T: I>(_p: T, _a: [T]) {}\n",
            "h(5, dbg(any()))",
            &[(NotConform, "5")],
        ),
        (
            "struct Sf {\n    fn m<X>(self, x: X?) -> X? { None }\n}\n\
             fn h<T: I>(_p: T, _a: [T?]?) {}\n",
            "let o: Sf? = Sf()\nh(5, o?.m(none()))",
            &[(NotConform, "5")],
        ),
        // `T` meets `HOLE` in one part of the callee's pattern and `REJECTED` in another: the
        // rejected part decides, whichever comes first.
        (
            "fn same<X>() -> Two<X, X> { panic(\"e\") }\n\
             fn h<T: I, U>(_p: T, _a: Two<[U], [T]>) {}\n",
            "h(5, same())",
            &[(NotConform, "5")],
        ),
        (
            "fn same<X>() -> Two<X, X> { panic(\"e\") }\n\
             fn h<T: I, U>(_p: T, _a: Two<[T], [U]>) {}\n",
            "h(5, same())",
            &[(NotConform, "5")],
        ),
        (
            "fn same<X>() -> Two<X, X> { panic(\"e\") }\n\
             fn h<T: I, U>(_p: T, _a: Two<U?, T?>) {}\n",
            "h(5, same())",
            &[(NotConform, "5")],
        ),
    ]
};

/// A context holds `REJECTED` where a parameter's bound failed. A call in an argument that gets it
/// rejects its own parameter at that place, however many calls the context passes through, and
/// reports nothing for it: the failed bound is the fault.
#[test]
fn a_rejected_part_of_a_context_should_reject_the_parameter_of_a_nested_call() {
    check_rows_after(REJECT_DECLS, NESTED_REJECT_ROWS);
}

/// The rows of `an_unbound_part_next_to_a_rejected_one_should_keep_its_inference_error`.
const UNBOUND_NEXT_ROWS: &[PartialRow<'static>] = {
    use Code::{CannotInfer, NotConform};
    &[
        // `B` of `two_p` sits at `U`, which no bound rejected.
        (
            "struct P {}\n\
             fn two_p<B>() -> Two<P, B> { panic(\"e\") }\n\
             fn h<T: I, U>(_a: T, _b: Two<T, U>) {}\n",
            "h(P(), two_p())",
            &[(CannotInfer, "h("), (NotConform, "P()")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: Two<T, U>?) {}\n",
            "h(5, dbg(none()))",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn g<A, B>(_x: B?) -> A? { None }\n\
             fn h<T: I>(_p: T, _a: T?) {}\n",
            "h(5, g(none()))",
            &[(NotConform, "5"), (CannotInfer, "none()")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: U?) {}\n",
            "h(5, id(none()))",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: U?) {}\n",
            "h(5, none())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        // One call has a rejected parameter and an unbound one, in both orders: `A` is rejected
        // and `B` is not, or the reverse.
        (
            "fn h<T: I, U>(_p: T, _a: Two<T, U>) {}\n",
            "h(5, two())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: Two<U, T>) {}\n",
            "h(5, two())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: [Two<T, U>]) {}\n",
            // The element is a member of the join of `U` (Task 5c): the call reports, as above.
            "h(5, [two()])",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: Two<T, U>) {}\n",
            "h(5, id(two()))",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        // `A` of `two` sits in `[T]`, a part that holds `REJECTED` and no `HOLE`; `B` sits at `U`.
        // The call keeps the E0050 of the parameter that is not rejected-only, whichever comes
        // first.
        (
            "fn h<T: I, U>(_p: T, _a: Two<[T], U>) {}\n",
            "h(5, two())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn h<T: I, U>(_p: T, _a: Two<U, [T]>) {}\n",
            "h(5, two())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        // A part that holds both holes is not rejected-only.
        (
            "fn h<T: I, U>(_p: T, _a: Two<[T], U>?) {}\n",
            "h(5, none())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
        (
            "fn any<X>() -> X { panic(\"e\") }\nfn h<T: I, U>(_p: T, _a: [T], _b: U?) {}\n",
            "h(5, any(), none())",
            &[(CannotInfer, "h("), (NotConform, "5")],
        ),
    ]
};

/// A part of a context that no bound rejected is `HOLE`, not `REJECTED`. A nested call that it
/// leaves with a parameter unbound still reports E0050, next to the failed bound; in an array
/// argument, the outer call gives it at its head (ADR 0052). So does a call that has a rejected
/// parameter and an unbound one.
#[test]
fn an_unbound_part_next_to_a_rejected_one_should_keep_its_inference_error() {
    check_rows_after(REJECT_DECLS, UNBOUND_NEXT_ROWS);
}

/// The rows of `a_call_that_rejected_a_parameter_should_blame_no_argument_for_its_expected_type`.
const NO_BLAME_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[
        (
            "fn h<T: I, U>(p: Two<T, U>) -> Two<T, U> { p }\n",
            "let n: i64 = 5\nlet x: Two<Plain, bool> = h(Two.P(n, 7))",
            &[(NotConform, "Two.P(n")],
        ),
        (
            "fn h<T: I, U>(p: Two<T, U>) -> Two<T, U> { p }\n",
            "let n: i64 = 5\nlet x: Two<W, bool> = h(Two.P(n, 7))",
            &[(NotConform, "Two.P(n")],
        ),
    ]
};

/// The expected type does not meet the result of a call whose parameter `T` is rejected, as `U`
/// is `i64` and the expected type says `bool`. The failed bound is the fault: the call blames no
/// argument, and so reports the bound once.
#[test]
fn a_call_that_rejected_a_parameter_should_blame_no_argument_for_its_expected_type() {
    check_rows_after(REJECT_DECLS, NO_BLAME_ROWS);
}

/// The declarations that the rows of `a_context_that_fails_a_bound_should_blame_no_argument`
/// share. `Vi` conforms to `I`, as `W` does.
const CONTEXT_BOUND_DECLS: &str = "struct Vi: I {\n    type Item = bool\n}\n\
    struct Gr<X: I> {\n    x: X\n    fn n<U: I>(self, a: U) -> X { self.x }\n}\n\
    struct Bx {\n    fn m<T: I>(self, a: T) -> T { a }\n}\n\
    fn h<T: I>(a: T, _p: Two<T, i64>) -> T { a }\n\
    fn hb<T>(a: T, _p: Two<T, i64>) -> T { a }\n\
    fn g<T: I>(a: T) -> T { a }\n\
    fn g2<T: I>(a: T, _b: T) -> T { a }\n\
    fn hk1<T: K<U>, U>(_a: T) -> Two<T, U> { panic(\"e\") }\n\
    fn hk2<T: K<U>, U>(a: T) -> T { a }\n";

/// The rows of `a_context_that_fails_a_bound_should_blame_no_argument`.
const CONTEXT_BOUND_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[
        // The required type is the only candidate for `T`, so the call opens at `i64`. Each
        // member that does not convert to it gets the directed report: `W()`, not `5`.
        ("", "let _x: i64 = h(W(), Two.P(5, 7))", &[(Mismatch, "W(")]),
        // `i64` breaks the bound of `T`, and the one member is closed: the call reports as a
        // whole, as on `main`.
        ("", "let _x: i64 = g(W())", &[(Mismatch, "g(W())")]),
        ("", "let _x: i64? = g2(W(), W())", &[(Mismatch, "g2(")]),
        // The call decides `T = V` and `U` from the bound before the context, so the context
        // meets the result at its top.
        (
            "",
            "let _x: Two<i64, bool> = hk1(V())",
            &[(Mismatch, "V()")],
        ),
        // The context leaves `U` open, so the bound waits, and the context fits as before.
        ("", "let _x: i64 = hk2(V())", &[(Mismatch, "V()")]),
        // A method with a bound of its own parameter, by the same rule.
        (
            "",
            "let _x: i64 = Bx().m(W())",
            &[(Mismatch, "Bx().m(W())")],
        ),
        // A context that fails a bound of a parameter that it binds blames no argument, also an
        // argument whose own parameter it binds right. The call keeps `A = W` and `B = W`.
        (
            "fn p3<A: I, B: I>(a: A, b: B) -> Two<A, B> { panic(\"e\") }\n",
            "let _x: Two<i64, V> = p3(W(), W())",
            &[(Mismatch, "p3(W(), W())")],
        ),
        // Control rows: the context passes every bound, or the parameter has none, so the
        // arguments that it contradicts are still blamed.
        (
            "",
            "let _x: i64 = hb(W(), Two.P(5, 7))",
            &[(Mismatch, "W()")],
        ),
        // The call decides `T` from its arguments first, so the context meets the result once.
        ("", "let _x: Vi = g2(W(), W())", &[(Mismatch, "g2(")]),
        // The join of `W` and `Vi` fails, and each argument is a member of it.
        (
            "",
            "let _x: i64 = g2(W(), Vi())",
            &[(Mismatch, "W()"), (Mismatch, "Vi()")],
        ),
        // The bound of the receiver's class is not the context's: it binds only the method's own
        // parameters.
        (
            "",
            "let _x: i64 = Gr(x: W()).n(W())",
            &[(Mismatch, "Gr(x: W()).n(W())")],
        ),
    ]
};

/// A context that fails the bound of a parameter that it binds is not a type that the parameter
/// can have, so no argument is to blame for not being it. The bound check that follows would
/// report the type that the blame set, and the call keeps the type of its argument.
#[test]
fn a_context_that_fails_a_bound_should_blame_no_argument() {
    check_rows_after(
        &format!("{REJECT_DECLS}{CONTEXT_BOUND_DECLS}"),
        CONTEXT_BOUND_ROWS,
    );
}

/// Classes that conform to `K` for a type that holds the parameter of a bound: the arguments of
/// the bound name the parameter in an array, an optional, an enum and a class.
const WAIT_SHAPE_DECLS: &str = "struct Va: K<[i64]> {\n}\n\
    struct Vo: K<i64?> {\n}\n\
    struct Vt: K<Two<i64, bool>> {\n}\n\
    struct Vc: K<Box<i64, bool>> {\n}\n";

/// The rows of `a_bound_that_names_a_parameter_in_a_larger_type_should_wait_for_it`.
const WAIT_SHAPE_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[
        // The first argument binds `T`, and the bound waits for `U`, which the last binds.
        ("fn h<T: K<[U]>, U>(_a: T, _b: U) {}\n", "h(Va(), 1)", &[]),
        ("fn h<T: K<U?>, U>(_a: T, _b: U) {}\n", "h(Vo(), 1)", &[]),
        (
            "fn h<T: K<Two<U, bool>>, U>(_a: T, _b: U) {}\n",
            "h(Vt(), 1)",
            &[],
        ),
        (
            "fn h<T: K<Box<U, bool>>, U>(_a: T, _b: U) {}\n",
            "h(Vc(), 1)",
            &[],
        ),
        // The bound fails once `U` is bound, and is reported at the argument for `T`.
        (
            "fn h<T: K<[U]>, U>(_a: T, _b: U) {}\n",
            "h(Plain(d: 1), 1)",
            &[(NotConform, "Plain(d: 1)")],
        ),
    ]
};

/// A bound waits for the first parameter that its arguments name, wherever they name it. It is
/// checked when the call binds that parameter, and not before.
#[test]
fn a_bound_that_names_a_parameter_in_a_larger_type_should_wait_for_it() {
    check_rows_after(
        &format!("{REJECT_DECLS}{WAIT_SHAPE_DECLS}"),
        WAIT_SHAPE_ROWS,
    );
}

/// The rows of `a_bound_that_names_an_associated_type_of_a_rejected_parameter_should_add_no_error`.
const REJECTED_BASE_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[(
        "fn h<T: I, U: K<T.Item>>(_p: Two<T, U>) {}\n",
        "h(Two.P(Plain(d: 1), V()))",
        &[(NotConform, "Two.P(Plain")],
    )]
};

/// One argument binds `T` and `U` together, and the bound of `T` fails. The bound of `U` names
/// `T.Item`, which has no type, as `Plain` has no conformance. The failed bound of `T` is the
/// only error: the bound of `U` has nothing to wait for.
#[test]
fn a_bound_that_names_an_associated_type_of_a_rejected_parameter_should_add_no_error() {
    check_rows_after(REJECT_DECLS, REJECTED_BASE_ROWS);
}

/// The rows of `a_failed_bound_should_come_before_a_mismatch_with_the_expected_type`.
const REJECT_EXPECTED_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    const P: &str = "Two.P(n";
    &[
        (
            "fn h<T: I>(_p: Two<T, i64>) -> T? { None }\n",
            "let n: i64 = 5\nlet x: W? = h(Two.P(n, 7))",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, T.Item>) -> T? { None }\n",
            "let n: i64 = 5\nlet x: W? = h(Two.P(n, 7))",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, a: T) -> T { a }\n",
            "let n: i64 = 5\nlet x: i64 = h(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, a: [T]) -> [T] { a }\n",
            "let n: i64 = 5\nlet x: [W] = h(Two.P(n, 7), [W()])",
            &[(NotConform, P)],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, a: T) -> Two<T, T> { Two.P(a, a) }\n",
            "let n: i64 = 5\nlet x: Two<W, W> = h(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
        (
            "struct Sf {\n    fn m<T: I>(self, _p: Two<T, i64>, _a: T) -> T? { None }\n}\n",
            "let n: i64 = 5\nlet o: Sf? = Sf()\nlet x: W? = o?.m(Two.P(n, 7), W())",
            &[(NotConform, P)],
        ),
    ]
};

/// An expected type does not bind the parameter of a call whose bound failed: the failed bound is
/// reported, and the mismatch with the expected type is not.
#[test]
fn a_failed_bound_should_come_before_a_mismatch_with_the_expected_type() {
    check_rows_after(REJECT_DECLS, REJECT_EXPECTED_ROWS);
}

/// The rows of `a_bound_that_the_expected_type_binds_should_give_one_error_when_it_fails`.
const EXPECTED_BOUND_ROWS: &[PartialRow<'static>] = {
    use Code::NotConform;
    &[
        // The expected type binds `T` for the whole call, and the bound fails at the call.
        (
            "fn mkb<T: I>() -> Two<T, i64>? { None }\n",
            "let x: Two<i64, i64>? = mkb()",
            &[(NotConform, "mkb()")],
        ),
    ]
};

/// A parameter that the expected type binds, and no argument, is checked at the call. When its
/// bound fails, the call reports E0154 alone, at the call.
#[test]
fn a_bound_that_the_expected_type_binds_should_give_one_error_when_it_fails() {
    check_rows_after(REJECT_DECLS, EXPECTED_BOUND_ROWS);
}

/// The rows of `a_bound_that_holds_should_leave_the_arguments_after_it_checked`.
const HELD_BOUND_ROWS: &[PartialRow<'static>] = {
    use Code::Mismatch;
    &[
        // `W` binds `T` first, so the pair is what is wrong.
        (
            "fn h<T: I>(_a: T, _p: Two<T, i64>) {}\n",
            "h(W(), Two.P(5, 7))",
            &[(Mismatch, "h(")],
        ),
        // The receiver binds `T`, and no bound of the method is there to fail. The associated
        // type is still replaced.
        (
            "struct Gi<T: I> {\n    x: T\n    fn m(self, _a: T.Item) {}\n}\n",
            "Gi(x: W()).m(5)\nGi(x: W()).m(\"s\")",
            &[(Mismatch, "\"s\"")],
        ),
        (
            "fn h<T: I>(_p: Two<T, i64>, _a: T) {}\n",
            "h(Two.P(W(), 7), W())\nh(Two.P(W(), 7), 5)",
            &[(Mismatch, "h(")],
        ),
    ]
};

/// A bound that holds, or one that no argument rejects, changes nothing for the arguments after
/// it.
#[test]
fn a_bound_that_holds_should_leave_the_arguments_after_it_checked() {
    check_rows_after(REJECT_DECLS, HELD_BOUND_ROWS);
}

/// An array literal whose element makes an optional is no optional itself: the call that holds it
/// meets an optional context by its payload, and wraps the value, so `T` is the array.
#[test]
fn an_array_literal_should_not_make_the_call_that_holds_it_optional() {
    infers(&[
        (
            "fn g() { let r: [i64?]? = id([Some(1)]) }",
            "id",
            &["[i64?]", "[i64?]"],
        ),
        (
            "fn g(c: bool) { let r: [i64?]? = id([if c { 1 } else { None }]) }",
            "id",
            &["[i64?]", "[i64?]"],
        ),
    ]);
}

/// An element that is a call of `dbg` with a type argument does not fit its declaration. So it
/// keeps the order of a call, also when the array is the argument of a generic call. It is checked
/// first, with no expected type, and gives E0137 only: it is a poisoned member of the call's join,
/// which reports nothing more, neither a mismatch with the other element nor its own `[]` (S7).
#[test]
fn a_call_that_does_not_fit_should_be_checked_first_in_an_array_argument() {
    with_prelude();
    let src =
        with_generics("fn g() {\n    take_all([dbg<i64>([]), [1]])\n}\nfn take_all<T>(xs: [T]) {}");
    codes(&src, &[(Code::TypeArguments, (2, 18))]);
}

/// The declarations that the rows of
/// `a_waiting_call_should_wait_for_a_later_argument_that_binds_its_context` share. `mk2` and `mk`
/// leave `X` and `E` to their context. `g` takes a call and then the argument that binds its
/// parameter. `gr`, `gb` and `gv` take a call that binds some of its own parameters.
const WAIT_CALL_DECLS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
    struct Bx<A, B> {\n    a: A\n}\n\
    fn mk<E>() -> Result<i64, E> { Ok(1) }\n\
    fn mks<E>() -> Result<string, E> { Ok(\"s\") }\n\
    fn mk2<X>() -> Two<X, bool> { panic(\"e\") }\n\
    fn id<T>(x: T) -> T { x }\n\
    fn g<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gr<T>(_c: Result<bool, T>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gb<T>(_c: Bx<i64, T>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn g3<T, U>(_c: Two<T, bool>, _e: Two<U, T>, _d: Result<U, string>) -> i64 { 0 }\n\
    enum Mb<T, U> { A(T) }\n\
    fn gv<U>(_c: Mb<i64, U>, _d: Result<U, string>) -> i64 { 0 }\n\
    fn g2<T>(_c: Two<T, bool>, _e: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    interface I {\n    type Item\n}\n\
    struct W: I {\n    type Item = i64\n}\n\
    fn mkw<E>() -> Result<W, E> { Ok(W()) }\n\
    fn ga<T: I>(_c: Two<T.Item, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkv<X>() -> Two<i64, X> { panic(\"e\") }\n\
    fn mkt<X>() -> Two<X, i64> { panic(\"e\") }\n\
    fn mkr<X>() -> Two<i64, Two<X, bool>> { panic(\"e\") }\n\
    fn mkd<X>() -> Two<X, X> { panic(\"e\") }\n\
    fn mkp<X>() -> Two<X, bool>? { None }\n\
    fn gq<T, U>(_a: Two<T, bool>, _b: Two<T, U>, _c: Result<U, string>) -> i64 { 0 }\n\
    fn gq2<T, U>(_b: Two<T, U>, _a: Two<T, bool>, _c: Result<U, string>) -> i64 { 0 }\n\
    fn gtu<T, U>(_c: Two<T, U>, _d: Result<U, string>) -> i64 { 0 }\n\
    fn gn<T>(_c: Two<T, Two<T, bool>>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gd<T, U>(_c: Two<T, U>, _d: Result<U, string>, _e: Result<T, string>) -> i64 { 0 }\n\
    fn gp<T>(_c: Two<T, bool>?, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gl<T>(_c: [Two<T, bool>], _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkl<X>() -> [Two<X, bool>] { [] }\n\
    fn mkxw<X>() -> Two<X, W> { panic(\"e\") }\n\
    fn gaa<T: I>(_c: Two<T.Item, T>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkn<X: I>() -> Two<X.Item, bool> { panic(\"e\") }\n\
    fn gnn<T>(_c: Two<Two<T, bool>, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gn2<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkx<X>() -> X { panic(\"e\") }\n\
    fn mkla<X>() -> [Two<i64, X>] { [] }\n\
    fn mkt2<E>() -> Result<Two<i64, i64>, E> { panic(\"e\") }\n\
    fn gla<T>(_c: [T], _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkxx<X>() -> Two<Two<X, bool>, W> { panic(\"e\") }\n\
    interface Holds<Y> {\n    type Item\n}\n\
    struct H: Holds<string> {\n    type Item = i64\n}\n\
    fn mkh<E>() -> Result<H, E> { Ok(H()) }\n\
    fn mkxh<X>() -> Two<X, H> { panic(\"e\") }\n\
    fn gh<T: Holds<U>, U>(_c: Two<T.Item, T>, _d: Result<T, string>, _e: Result<U, string>) -> i64 { 0 }\n\
    fn mkxa<X>() -> Two<X, Two<H, string>> { panic(\"e\") }\n\
    fn gh2<T: Holds<U>, U>(_c: Two<T.Item, Two<T, U>>, _d: Result<T, string>, _e: Result<U, string>) -> i64 { 0 }\n\
    fn mkdv<X>() -> Two<X, Two<X, i64>> { panic(\"e\") }\n\
    fn fc<T, U, V>(_c: Two<V, bool>, _a: Two<T, Two<U, V>>, _b: Result<T, string>) -> i64 { 0 }\n\
    fn fc2<T, U, V>(_a: Two<T, Two<U, V>>, _c: Two<V, bool>, _b: Result<T, string>) -> i64 { 0 }\n\
    fn mky<X, Y>(y: Y) -> Two<X, Y> { panic(\"e\") }\n\
    fn gy<T, U>(_c: Two<T, [U]>, _d: Result<T, string>, _e: Result<U, string>) -> i64 { 0 }\n\
    fn gw2<T, U>(_a: Two<U, bool>, _c: Two<T, [U]>, _d: Result<T, string>) -> i64 { 0 }\n\
    struct WV: I {\n    type Item = [i64]\n}\n\
    fn mkwv<E>() -> Result<WV, E> { Ok(WV()) }\n\
    fn mkb<X, Y>(y: Y) -> Two<X, [Y]> { panic(\"e\") }\n\
    fn gz<T: I>(_c: Two<T, T.Item>, _d: Result<T, string>) -> i64 { 0 }\n\
    type BX<X> = Bx<i64, X>\n\
    type MB<X> = Mb<i64, X>\n";

/// The rows of `a_waiting_call_should_wait_for_a_later_argument_that_binds_its_context`: a body,
/// and the codes, each with the text of the line where it is reported.
const WAIT_CALL_ROWS: &[(&str, &[(Code, &str)])] = {
    use Code::{CannotInfer, Mismatch};
    &[
        // The later argument binds `T`, and the call before it gets `Two<i64, bool>`.
        ("print(g(mk2(), mk()))", &[]),
        // `Ok(true)` leaves `E`; `mk()` binds `T`. A construction waits too.
        ("print(gr(Ok(true), mk()))", &[]),
        ("print(gb(Bx(a: 1), mk()))", &[]),
        // `mk()` binds `U`, which wakes the second `mk2()`; that binds `T`, which wakes the
        // first.
        ("print(g3(mk2(), mk2(), mk()))", &[]),
        ("print(g(mk2(), mks()))", &[]),
        // A variant that leaves `U` waits too, and so do the alias of a class and the variant of
        // an alias of an enum.
        ("print(gv(Mb.A(1), mk()))", &[]),
        ("print(gb(BX(a: 1), mk()))", &[]),
        ("print(gv(MB.A(1), mk()))", &[]),
        // One binding wakes two calls.
        ("print(g2(mk2(), mk2(), mk()))", &[]),
        // A call with written type arguments does not wait. A parameter type that names `T`
        // only under an associated type waits for the other arguments, as it did.
        ("print(g(mk2<i64>(), mk()))", &[]),
        ("print(ga(mk2(), mkw()))", &[]),
        ("let r: i64 = g(mk2(), Ok(1))\nprint(r)", &[]),
        // Nothing binds `T`: both calls wait for it, and the sweep ends. They are checked in
        // order, with no wait, as before.
        (
            "print(g(mk2(), mk2()))",
            &[(CannotInfer, "mk2()"), (Mismatch, "mk2())")],
        ),
        (
            "print(g(mk2(), Err(\"e\")))",
            &[(CannotInfer, "mk2()"), (CannotInfer, "Err")],
        ),
        // A call waits for the parameters at the places of its own open parameter, not for the
        // first one that the parameter type names. `mkv()` has `X` under `U`, and `mks()` binds
        // `U`; both orders check.
        ("print(gq(mk2(), mkv(), mks()))", &[]),
        ("print(gq2(mkv(), mk2(), mks()))", &[]),
        // An open parameter at two places waits for both. When only `U` is bound, the call is
        // checked when the sweep ends and still sees `U`. When both are bound, the two `mks()`
        // wake it.
        ("print(gtu(mkd(), mks()))", &[]),
        ("print(gd(mkd(), mks(), mks()))", &[]),
        // An optional parameter type: the call meets the payload of the context, or its own
        // optional meets the optional.
        ("print(gp(mkp(), mk()))", &[]),
        ("print(gp(mk2(), mk()))", &[]),
        // An array type, and an associated type in the parameter type next to a plain `T`.
        ("print(gl(mkl(), mk()))", &[]),
        ("print(gaa(mkxw(), mkw()))", &[]),
        // An associated type in the type of the call binds nothing, so the call waits for
        // nothing and reports its parameter, as it did.
        ("print(gnn(mkn(), mk()))", &[(CannotInfer, "mkn()")]),
        ("print(gn2(mkn(), mk()))", &[(CannotInfer, "mkn()")]),
        // A call that returns a bare `X` waits for the parameters under its context. A call
        // that returns an array, a parameter type of a bare `T`, and an associated type that
        // names another parameter.
        ("print(g(mkx(), mk()))", &[]),
        ("print(gla(mkla(), mkt2()))", &[]),
        ("print(gh(mkxh(), mkh(), mks()))", &[]),
        // `T.Item` has an interface argument, `U`. `unbound_params` reaches it.
        ("print(gh2(mkxa(), mkh(), mks()))", &[]),
        // The fault is a mismatch (`Two<X, bool>` where `i64` is expected, once `mkw()` binds
        // `T`), so the call reports it, and not E0050 for `X` (#346).
        ("print(gaa(mkxx(), mkw()))", &[(Mismatch, "mkxx()")]),
        // `mkdv()` waits for `T` and `U`, its `X` at two places. Only `mk()` binds `T`, and no
        // argument binds `U`, so nothing wakes it: it is checked when the sweep ends, in order.
        // In `fc` and `fc2`, `mk2()` takes the `V` that `mkdv()` binds, in each order: another
        // member gives the type argument (ADR 0052).
        ("print(fc(mk2(), mkdv(), mk()))", &[]),
        ("print(fc2(mkdv(), mk2(), mk()))", &[]),
        // A call that nothing wakes is checked when the sweep ends, with what the later
        // arguments bound. `mkv()` has `X` under `T`, and `mks()` binds `U`: the call checks.
        // `mkt()` has `i64` under `U`, which `mks()` binds to `string`: the conflict of `U` is
        // true, and the call reports it.
        ("print(gtu(mkv(), mks()))", &[]),
        ("print(gtu(mkt(), mks()))", &[(Mismatch, "gtu(")]),
        // A part of the call's type is a parameter that its own argument binds (`Y`), not an open
        // one. It waits for `T` only. At an associated type of the outer call, the same
        // part names no open parameter.
        ("print(gy(mky([1]), mk(), mk()))", &[]),
        // `mk2()` names `U` at the place of a bare `T` in `Two<T, [U]>`: `needed_params` tests
        // whether that parameter is unbound.
        ("print(gw2(mk2(), mky([1]), mk()))", &[]),
        ("print(gz(mkb(1), mkwv()))", &[]),
        // The arguments of an alias of a class do not fit it: the call reports that and waits for
        // nothing.
        (
            "print(gb(BX(a: 1, c: 2), mk()))",
            &[(Code::TooManyArguments, "c: 2")],
        ),
        // A woken call that disagrees with the argument that woke it is a conflict of the join,
        // and the call reports it.
        ("print(gn(mkr(), mks()))", &[(Mismatch, "gn(")]),
        // A call under another call takes the type argument that another member gives too.
        ("print(g(id(mk2()), mk()))", &[]),
        // A call that is wrong for its parameter reports the mismatch, as it did.
        (
            "print(g(mk(), mk2()))",
            &[(Mismatch, "mk()"), (Mismatch, "mk2())")],
        ),
    ]
};

/// An argument that is a call and leaves a parameter to its context waits for the parameter of
/// the outer call that its context lacks, when a later argument binds that one (#217). A call
/// that nothing wakes is checked when the sweep ends, in order, with what the later arguments
/// bound: when it binds what an earlier call needs, that call reports E0050 (the `fc` rows).
#[test]
fn a_waiting_call_should_wait_for_a_later_argument_that_binds_its_context() {
    with_prelude();
    for &(body, expected) in WAIT_CALL_ROWS {
        let src = format!(
            "{WAIT_CALL_DECLS}fn main() {{\n    {}\n}}",
            body.replace('\n', "\n    ")
        );
        let line = WAIT_CALL_DECLS.lines().count() + 1 + body.lines().count();
        let last = body.lines().last().expect("a row should have a call");
        let expected: Vec<_> = expected
            .iter()
            .map(|&(code, at)| {
                let col = 4
                    + last
                        .find(at)
                        .unwrap_or_else(|| panic!("`{at}` in `{last}`"))
                    + 1;
                (code, (line, col))
            })
            .collect();
        codes_row(body, &src, &expected);
    }
}

/// Calls that wait, in chains of three sizes (20, 40 and 60; 100, 200 and 300), far above the
/// smallest chain that shows the cost. Each is linear in its size, where a sweep that tests every
/// waiting call after each binding, or files a call under one parameter at a time, is not.
///
/// The first chain is `n` waiting calls, `a0` to `a{n-1}`, and a last argument that binds the
/// parameter of the last one. Place `i` has the type `Two<T{i+1}, T{i}>`, so it waits for
/// `T{i+1}`, which place `i+1` binds when it is checked. The last argument wakes the waiting calls
/// from the end to the start. Each call is tested once.
///
/// The second is one waiting call with the type `Tup<T0, ..., T{k-1}>` whose `X` sits under the
/// last parameter, and `k` later arguments that each bind one parameter. The call waits for
/// `T{k-1}` only, so it is tested once, where a call that waits for the first unbound parameter,
/// and moves on at each binding, builds a context of size `k` `k` times.
///
/// The third is one waiting call that waits for all `k` parameters of `Tup<T0, ..., T{k-1}>`,
/// which its context names in a shuffled order. The call is parked and woken in a linear number of
/// steps. `call_work` counts the work of each chain.
#[test]
fn waiting_calls_should_be_tested_a_linear_number_of_times() {
    with_prelude();
    let steps = |n: usize| {
        let names: Vec<String> = (0..=n).map(|i| format!("T{i}")).collect();
        let params: Vec<String> = (0..n)
            .map(|i| format!("a{i}: Two<T{}, T{i}>", i + 1))
            .chain([format!("z: Result<T{n}, string>")])
            .collect();
        let args = vec!["mk2()"; n].join(", ");
        let src = format!(
            "struct Two<A, B> {{\n    a: A\n    b: B\n}}\n\
             fn mk<E>() -> Result<i64, E> {{ Ok(1) }}\n\
             fn mk2<X>() -> Two<X, bool> {{ panic(\"e\") }}\n\
             fn c<{}>({}) -> i64 {{ 0 }}\n\
             fn main() {{\n    print(c({args}, mk()))\n}}",
            names.join(", "),
            params.join(", "),
        );
        call_work(&src)
    };
    assert!(steps(1) > 0, "the counters should count the work");
    assert_near_linear(steps(20), steps(40), steps(60));
    let wide = |k: usize| {
        let list = |name: &str| (0..k).map(|i| format!("{name}{i}")).collect::<Vec<_>>();
        let fields: Vec<String> = (0..k).map(|i| format!("    f{i}: A{i}\n")).collect();
        let built: Vec<String> = (0..k)
            .map(|i| if i + 1 == k { "X" } else { "i64" }.to_string())
            .collect();
        let params: Vec<String> = (0..k)
            .map(|i| format!("_d{i}: Result<T{i}, string>"))
            .collect();
        let src = format!(
            "struct Tup<{}> {{\n{}}}\n\
             fn mk<E>() -> Result<i64, E> {{ Ok(1) }}\n\
             fn mkz<X>() -> Tup<{}> {{ panic(\"e\") }}\n\
             fn gk<{}>(_c: Tup<{}>, {}) -> i64 {{ 0 }}\n\
             fn main() {{\n    print(gk(mkz(), {}))\n}}",
            list("A").join(", "),
            fields.concat(),
            built.join(", "),
            list("T").join(", "),
            list("T").join(", "),
            params.join(", "),
            vec!["mk()"; k].join(", "),
        );
        call_work(&src)
    };
    assert_near_linear(wide(100), wide(200), wide(300));
    // `mkw()` waits for all `k` parameters, which its context names in the order `i * 7 mod k`. `k`
    // has no factor 7, so that order is a permutation that a sort would have to fix.
    let shuffled = |k: usize| {
        let list = |name: &str| (0..k).map(|i| format!("{name}{i}")).collect::<Vec<_>>();
        let fields: Vec<String> = (0..k).map(|i| format!("    f{i}: A{i}\n")).collect();
        let order: Vec<String> = (0..k).map(|i| format!("T{}", i * 7 % k)).collect();
        let src = format!(
            "struct Tup<{}> {{\n{}}}\n\
             struct Wrap<A> {{\n    a: A\n}}\n\
             fn mkw<X>() -> Wrap<X> {{ panic(\"e\") }}\n\
             fn mkt() -> Tup<{}> {{ panic(\"e\") }}\n\
             fn gs<{}>(_c: Wrap<Tup<{}>>, _d: Tup<{}>) -> i64 {{ 0 }}\n\
             fn main() {{\n    print(gs(mkw(), mkt()))\n}}",
            list("A").join(", "),
            fields.concat(),
            vec!["i64"; k].join(", "),
            list("T").join(", "),
            order.join(", "),
            list("T").join(", "),
        );
        call_work(&src)
    };
    assert_near_linear(shuffled(100), shuffled(200), shuffled(300));
}

/// The rows of `a_waiting_call_after_a_failed_argument_should_not_report_e0050`.
const FAILED_ARGUMENT_ROWS: &[PartialRow<'static>] = {
    use Code::{BindingNotFound, Mismatch};
    const DECLS: &str = "fn none<T>() -> T? { None }\n\
        fn h<T>(_a: T, _b: T?) -> i64 { 1 }\n\
        fn ha<T>(_a: T, _b: [T?]) -> i64 { 1 }\n\
        fn hr<T>(_b: T?, _a: T) -> i64 { 1 }\n\
        fn h3<T>(_a: T, _b: T, _c: T) -> i64 { 1 }\n";
    &[
        (
            DECLS,
            "print(h(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            DECLS,
            "print(ha(nope, [none()]))",
            &[(BindingNotFound, "nope")],
        ),
        // The waiting call comes first, so the sweep meets it before the failed argument.
        (
            DECLS,
            "print(hr(none(), nope))",
            &[(BindingNotFound, "nope")],
        ),
        (
            DECLS,
            "print(h(nope, id(none())))",
            &[(BindingNotFound, "nope")],
        ),
        (DECLS, "print(h(1 + true, none()))", &[(Mismatch, "true")]),
        // `1` binds `T` before the sweep, so the failed argument rejects nothing: `"s"` is
        // still checked against `i64`, and `1` is blamed, as it was.
        (
            DECLS,
            "print(h3(nope, 1, \"s\"))",
            &[(Mismatch, "h3("), (BindingNotFound, "nope")],
        ),
        (
            DECLS,
            "print(h(nope, Some(none())))",
            &[(BindingNotFound, "nope")],
        ),
        // The declared type of the failed argument names the parameter inside an array, an
        // optional, a class and an associated type.
        (
            "fn none<T>() -> T? { None }\n\
             fn ho<T>(_a: [T], _b: T?) -> i64 { 1 }\n",
            "print(ho(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            "fn none<T>() -> T? { None }\n\
             fn hp<T>(_a: T?, _b: T?) -> i64 { 1 }\n",
            "print(hp(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            "fn none<T>() -> T? { None }\n\
             fn hc<T>(_a: Box<T, i64>, _b: T?) -> i64 { 1 }\n",
            "print(hc(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            "fn none<T>() -> T? { None }\n\
             fn he<T>(_a: Two<T, i64>, _b: T?) -> i64 { 1 }\n",
            "print(he(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            "interface K<X> {\n}\n\
             fn none<T>() -> T? { None }\n\
             fn hy<T>(_a: any K<T>, _b: T?) -> i64 { 1 }\n",
            "print(hy(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        (
            "fn none<T>() -> T? { None }\n\
             fn hs<T: I>(_a: Box<T.Item, T>, _b: T?) -> i64 { 1 }\n",
            "print(hs(nope, none()))",
            &[(BindingNotFound, "nope")],
        ),
        // A safe call gets the same context as a plain one.
        (
            "struct O {\n    fn m<X>(self, x: X?) -> X? { x }\n}\n\
             fn mko() -> O? { None }\n\
             fn none<T>() -> T? { None }\n\
             fn h<T>(_a: T, _b: T?) -> i64 { 1 }\n",
            "let o = mko()\nprint(h(nope, o?.m(none())))",
            &[(BindingNotFound, "nope")],
        ),
    ]
};

/// A failed argument binds nothing, so a parameter that only it could bind stays unbound. The
/// call that waits for that parameter is not the fault: the argument reported the fault.
#[test]
fn a_waiting_call_after_a_failed_argument_should_not_report_e0050() {
    check_partial_rows(FAILED_ARGUMENT_ROWS);
}

/// The rows of `a_call_that_cannot_meet_its_known_context_should_report_the_mismatch`.
const KNOWN_CONTEXT_ROWS: &[PartialRow<'static>] = {
    use Code::{CannotCompare, CannotInfer, Mismatch};
    const DECLS: &str = "fn mkp<X>() -> Box<X, bool>? { None }\n\
        fn mk2<X>() -> Box<X, bool> { panic(\"no\") }\n\
        fn mkr<E>() -> Result<i64, E> { Ok(1) }\n\
        fn fi(_x: i64?) -> i64 { 0 }\n\
        fn g<T>(_c: T?, _d: Result<T, string>) -> i64 { 0 }\n\
        fn g2<T>(_c: T?, _d: T) -> i64 { 0 }\n\
        struct O {\n    fn m<X>(self) -> Box<X, bool> { panic(\"no\") }\n}\n\
        fn mko() -> O? { None }\n";
    &[
        (DECLS, "print(g(mkp(), mkr()))", &[(Mismatch, "g(")]),
        (DECLS, "let x: i64? = mkp()", &[(Mismatch, "mkp()")]),
        (DECLS, "let x: i64 = mkp()", &[(Mismatch, "mkp()")]),
        (DECLS, "print(fi(mkp()))", &[(Mismatch, "mkp()")]),
        (DECLS, "print(g2(mkp(), 1))", &[(Mismatch, "g2(")]),
        (DECLS, "let x: i64 = mk2()", &[(Mismatch, "mk2()")]),
        (DECLS, "print(g2(1, mk2()))", &[(Mismatch, "g2(")]),
        (DECLS, "let x: [i64] = mk2()", &[(Mismatch, "mk2()")]),
        // No context: the call has nothing to meet, and E0050 is the fault.
        (DECLS, "let x = mkp()", &[(CannotInfer, "mkp()")]),
        (DECLS, "let x: Box<i64, bool>? = mkp()", &[]),
        // A safe call is checked against the same context.
        (
            DECLS,
            "let o = mko()\nlet y: i64? = o?.m()",
            &[(Mismatch, "o?.m()")],
        ),
        (
            DECLS,
            "let o = mko()\nprint(fi(o?.m()))",
            &[(Mismatch, "o?.m()")],
        ),
        (
            DECLS,
            "let o = mko()\nlet y: i64 = o?.m()",
            &[(Mismatch, "o?.m()")],
        ),
        // A plain method call is checked against it too.
        (
            DECLS,
            "let o = O()\nlet y: i64? = o.m()",
            &[(Mismatch, "o.m()")],
        ),
        // The context of a comparison is a convenience: a result that cannot meet it is a
        // comparison that cannot be made, as for a callee that is not generic.
        (DECLS, "print(1 == mk2())", &[(CannotCompare, "1 ==")]),
        (DECLS, "print(mk2() != 1)", &[(CannotCompare, "mk2()")]),
        (
            DECLS,
            "print(Some(1) == mk2())",
            &[(CannotCompare, "Some(1)")],
        ),
        (
            DECLS,
            "print(mk2() == Some(1))",
            &[(CannotCompare, "mk2()")],
        ),
        (
            DECLS,
            "let b: bool = 1 == mk2()",
            &[(CannotCompare, "1 ==")],
        ),
        (
            DECLS,
            "let o = mko()\nprint(1 == o?.m())",
            &[(CannotCompare, "1 ==")],
        ),
    ]
};

/// A call whose context is known, and which cannot meet it with its return type, reports the
/// mismatch. It left a parameter unbound only because it could not meet the context.
#[test]
fn a_call_that_cannot_meet_its_known_context_should_report_the_mismatch() {
    check_partial_rows(KNOWN_CONTEXT_ROWS);
}

/// Rejecting the parameters that failed arguments name visits each distinct type once. A
/// declaration with shared children costs its size, not the number of paths through it.
#[test]
fn rejecting_the_parameters_of_failed_arguments_should_visit_each_type_once() {
    let visits = |n: usize| {
        let levels: Vec<_> = (1..=n)
            .map(|k| format!("type A{k}<T> = Two<A{}<T>, A{}<T>>\n", k - 1, k - 1))
            .collect();
        let levels = levels.join("");
        let src = format!(
            "struct Two<A, B> {{\n    a: A\n    b: B\n}}\ntype A0<T> = T\n{levels}\
             fn h<T>(_a: A{n}<T>, _b: T?) -> i64 {{ 1 }}\nfn none<X>() -> X? {{ None }}\n\
             fn main() {{\n    print(h(nope, none()))\n}}"
        );
        generic::TYPE_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(
            ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
            [Code::BindingNotFound]
        );
        generic::TYPE_STEPS.get()
    };
    // The first line catches a walk of each path before a deep chain can take long: the paths
    // double at each level. The walk keeps answers only after `MEMO_AFTER` visits, so for depths
    // up to about 60 the count is flat, and a walk that adds n² visits would pass that line. The
    // second line is in the linear region of the memo (about 2n + 9 visits); a deeper chain
    // reaches `NestingTooDeep`, at a depth below 300. `assert_near_linear` allows the second step
    // to add a tenth more than the first; the steps here are equal, and a quadratic walk makes
    // the second step add about 1.4 times the first.
    assert_near_linear(visits(4), visits(8), visits(12));
    assert_near_linear(visits(100), visits(150), visits(200));
}

/// The call is hinted. The lead arguments bind each of its n parameters, and each trailing
/// argument misfits one of them. Before Task 5e each trailing argument read the origins of its
/// parameter, and reading every origin for each would cost n². Now each trailing argument is a
/// member of the call's join (ADR 0052). So the join's walk of value positions (`VALUE_STEPS`)
/// counts the work, and it grows linearly with n.
#[test]
fn misfitting_arguments_should_be_joined_a_linear_number_of_times() {
    let reads = |n: usize| {
        let params: Vec<_> = (0..n)
            .map(|k| format!("T{k}"))
            .chain(["R".to_owned()])
            .collect();
        let lead: Vec<_> = (0..n).map(|k| format!("_a{k}: T{k}")).collect();
        let trail: Vec<_> = (0..n).map(|k| format!("_b{k}: T{k}")).collect();
        let args: Vec<_> = (0..n)
            .map(|_| "one()")
            .chain((0..n).map(|_| "mk()"))
            .collect();
        // The call returns the type parameter `R`, so it waits for its context, and the other
        // side of `==` hints it.
        let src = format!(
            "struct Two<A, B> {{\n    a: A\n    b: B\n}}\nfn one() -> i64 {{ 1 }}\n\
             fn mk<X>() -> Two<X, bool> {{ panic(\"no\") }}\n\
             fn h<{}>({}, {}) -> R {{ panic(\"no\") }}\nfn main() {{\n    print(1 == h({}))\n}}",
            params.join(", "),
            lead.join(", "),
            trail.join(", "),
            args.join(", ")
        );
        VALUE_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), n, "{ds:?}");
        assert!(ds.iter().all(|d| d.code() == Code::Mismatch), "{ds:?}");
        VALUE_STEPS.get()
    };
    assert_near_linear(reads(20), reads(40), reads(60));
}

/// GIVEN a call of `n` type parameters that type arguments bind
/// AND an argument at each parameter, and `n` more arguments at an alias `n` arrays deep
/// WHEN it is checked, at n = 20, 40 and 60
/// THEN the reads of the call's origins and the layers peeled for them grow in step with n: each
///   argument reads the origin of its own parameter only, and a concrete pattern is not peeled
#[test]
fn origins_should_be_read_a_linear_number_of_times() {
    let reads = |n: usize| {
        let params: Vec<_> = (0..n).map(|k| format!("T{k}")).collect();
        let typed: Vec<_> = (0..n)
            .map(|k| format!("_a{k}: T{k}"))
            .chain((0..n).map(|k| format!("_p{k}: A")))
            .collect();
        let args: Vec<_> = (0..n).map(|_| "1").chain((0..n).map(|_| "v")).collect();
        let src = format!(
            "type A = {}i64{}\nfn f<{}>({}) {{}}\nfn g(v: A) {{\n    f<{}>({})\n}}\n\
             fn main() {{}}",
            "[".repeat(n),
            "]".repeat(n),
            params.join(", "),
            typed.join(", "),
            vec!["i64"; n].join(", "),
            args.join(", ")
        );
        generic::ORIGIN_READS.set(0);
        generic::PEELED.set(0);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "{ds:?}");
        generic::ORIGIN_READS.get() + generic::PEELED.get()
    };
    assert_near_linear(reads(20), reads(40), reads(60));
}

/// A clean call of `n` arguments, whose last argument binds `T`, finds that argument once for
/// each other argument. A walk of the arguments before it for each would cost n². `call_work`
/// counts the work of the join of the call, so a search that walks the arguments adds to it.
#[test]
fn the_argument_that_bound_a_parameter_should_be_found_without_a_walk() {
    let reads = |n: usize| {
        let params: Vec<_> = (0..n).map(|k| format!("_p{k}: T")).collect();
        let args: Vec<_> = (1..n).map(|_| "1").chain(["v"]).collect();
        let src = format!(
            "fn f<T>({}) {{}}\nfn g(v: i64) {{\n    f({})\n}}\nfn main() {{}}",
            params.join(", "),
            args.join(", ")
        );
        call_work(&src)
    };
    assert_near_linear(reads(20), reads(40), reads(60));
}

/// A pattern that names no type parameter gives no origin of one. So the search for the
/// argument that bound it reads none of its layers. Else `n` arguments of an `n`-deep alias cost
/// n².
#[test]
fn a_concrete_pattern_should_not_be_peeled_for_an_origin() {
    let n = 16;
    let params: Vec<_> = (0..n).map(|k| format!("_p{k}: A")).collect();
    let src = format!(
        "type A = {}i64{}\nfn f<T>(_t: T, {}) {{}}\nfn g(v: A) {{\n    f(1, {})\n}}\nfn main() {{}}",
        "[".repeat(n),
        "]".repeat(n),
        params.join(", "),
        vec!["v"; n].join(", ")
    );
    generic::PEELED.set(0);
    let (_, ds) = checked(&src);
    assert!(ds.is_empty(), "{ds:?}");
    assert_eq!(generic::PEELED.get(), 0);
}

/// The declarations of the parity tables. Each generic callee has a concrete twin of the same
/// name length (see `CONCRETE_TWINS`), which returns `Two<i64, bool>` where it returns
/// `Two<X, bool>`.
const PARITY_DECLS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
    struct P {\n    a: i64\n}\n\
    fn mk2<X>() -> Two<X, bool> { panic(\"no\") }\n\
    fn mkc() -> Two<i64, bool> { panic(\"no\") }\n\
    fn mkq<X>(_b: bool) -> Two<X, bool> { panic(\"no\") }\n\
    fn mkd(_b: bool) -> Two<i64, bool> { panic(\"no\") }\n\
    fn id<T>(x: T) -> T { x }\n\
    struct O {\n    \
        fn m<X>(self) -> Two<X, bool> { panic(\"no\") }\n    \
        fn n(self) -> Two<i64, bool> { panic(\"no\") }\n    \
        fn w<X>(self, _x: i64?) -> Two<X, bool> { panic(\"no\") }\n    \
        fn v(self, _x: i64?) -> Two<i64, bool> { panic(\"no\") }\n    \
        fn k<X>(self) -> Two<X, bool> { panic(\"no\") }\n    \
        fn j(self) -> Two<i64, bool> { panic(\"no\") }\n\
    }\n\
    fn mko() -> O? { None }\n\
    fn fi(_x: i64?) -> i64 { 0 }\n";

/// Each generic callee of `PARITY_DECLS` at a call, and its concrete twin there.
const CONCRETE_TWINS: [(&str, &str); 5] = [
    ("mk2(", "mkc("),
    ("mkq(", "mkd("),
    (".m(", ".n("),
    (".w(", ".v("),
    (".k(", ".j("),
];

/// A row of a parity table: declarations after `PARITY_DECLS`, and the lines of `main`. The row
/// calls generic callees of `PARITY_DECLS`; its twin calls their concrete twins.
type ParityRow<'a> = (&'a str, &'a str);

/// The program of `row`, with the generic callees, or with their concrete twins.
fn parity_program((decls, body): ParityRow<'_>, concrete: bool) -> String {
    let mut main = format!(
        "{decls}fn main() {{\n    {}\n}}",
        body.replace('\n', "\n    ")
    );
    if concrete {
        for (generic, twin) in CONCRETE_TWINS {
            main = main.replace(generic, twin);
        }
    }
    format!("{PARITY_DECLS}{main}")
}

/// The rows of `a_generic_call_that_cannot_meet_its_context_should_report_as_a_concrete_call_does`.
const PARITY_ROWS: &[ParityRow<'static>] = &[
    // Comparisons.
    // The operands of an ordering join (Task 5d-2): the conflict is at the operator.
    ("", "print(mk2() < fi(1))"),
    ("", "print(mk2() < 'a')"),
    ("", "print(1 < mk2())"),
    ("", "print(0 <= mk2() < 3)"),
    ("", "print(1 == mk2())"),
    ("", "print(mk2() != 1)"),
    ("", "print(Some(1) == mk2())"),
    ("", "print(1 == { mk2() })"),
    ("", "print(1 == { let _z = 1; mk2() })"),
    ("", "print({ mk2() } == 1)"),
    ("", "let x: i64? = None\nprint(x == { mk2() })"),
    ("", "print(1 == if true { mk2() } else { mk2() })"),
    ("", "print(1 == if true { 1 } else { mk2() })"),
    // A misfit joins by the type that it found, as its twin joins by its own type, in each order.
    ("", "print(1 == if true { mk2() } else { 1 })"),
    // The elements of an array are a join (Task 5c): it reports at its head, as its twin does.
    ("", "print([mk2(), 1])"),
    // Under a written type, each member that does not convert is reported (Q33).
    ("", "let y: i64 = if true { mk2() } else { None }\nprint(y)"),
    (
        "",
        "let y: i64 = if true { mk2() } else if false { mk2() } else { 3 }\nprint(y)",
    ),
    // The `never` branch gives the join no type, so the join acts as the other branch.
    ("", "print(1 == if true { mk2() } else { panic(\"x\") })"),
    ("", "print(1 == match 1 { _ => mk2() })"),
    ("", "print(1 == (mk2()))"),
    ("", "let o = mko()\nprint(1 == o?.m())"),
    ("", "let b: i64 = 1 == mk2()"),
    ("", "print(1 == mkq(2 == 3))"),
    // Rules.
    ("", "let y: i64 = mk2()"),
    ("", "let y: i64? = mk2()"),
    ("", "let y: i64? = { mk2() }"),
    ("", "let y: i64? = if true { mk2() } else { None }"),
    ("", "let o = mko()\nlet y: i64? = o?.m()"),
    ("", "let o = mko()\nlet y: i64 = o?.m()"),
    ("", "print(fi(mk2()))"),
    ("", "print(1 == fi(mk2()))"),
    ("fn f() -> i64 { mk2() }\n", "print(f())"),
    ("fn f() -> i64 {\n    return mk2()\n}\n", "print(f())"),
    ("", "let mut y = 0\ny = mk2()\nprint(y)"),
    ("", "print(P(a: mk2()).a)"),
    ("", "let a: [i64] = [mk2()]"),
    ("", "let s: i64? = Some(mk2())"),
    ("", "let x: i64? = None\nlet v: i64 = x ?? mk2()"),
    // Neighbours: other places that give a value a context.
    (Q_DECL, "let q = Q()\nprint(q.take(mk2()))"),
    ("", "print(P(a: { mk2() }).a)"),
    (
        "",
        "let x: i64? = None\nlet y: i64 = if let v = x { v } else { mk2() }\nprint(y)",
    ),
    ("", "while mk2() {\n    print(1)\n}"),
    ("", "if mk2() {\n    print(1)\n}"),
    ("", "let xs = [1, 2]\nprint(xs[mk2()])"),
    ("", "print(!mk2())"),
    ("", "print(1 + mk2())"),
    ("", "let a: [i64] = [1, mk2()]\nprint(a)"),
    ("", "let y: i64 = loop {\n    break mk2()\n}\nprint(y)"),
    // The `break` values join: a misfit joins by the type that it found, as its twin does.
    (
        "",
        "let b = true\nprint(loop { if b { break mk2() }; break 1 })",
    ),
    (
        "",
        "let c = true\nlet y = loop {\n    if c {\n        break 1\n    }\n    break mk2()\n}\nprint(y)",
    ),
    ("", "let mut y = 0\ny += mk2()\nprint(y)"),
    (
        "",
        "let x: i64 = 1\nprint(x == if true { 1 } else { mk2() })",
    ),
    (
        "",
        "let y: i64 = 1 + if true { mk2() } else { 2 }\nprint(y)",
    ),
    ("", "print(fi(0) == if true { 1 } else { mk2() })"),
    // An operator with no concrete operand: the first operand gets the operator's list, as a
    // concrete leader does, not the `i64` that the operator takes by default.
    ("", "print(mk2() + 1)"),
    ("", "print(mk2() + mk2())"),
    ("", "let x = mk2() * mk2()\nprint(x)"),
    ("", "print(mk2() - 1)"),
    ("", "let y: string = mk2() + mk2()"),
    ("", "let y: i64 = mk2() + 1"),
    ("", "let mut z = 0\nz = mk2() + mk2()\nprint(z)"),
    ("", "let mut w = 0\nw += mk2() + 1\nprint(w)"),
    ("", "print(mk2() % 2 == 0)"),
    ("", "print(mk2() + fi(1))"),
    ("", "print(fi(1) + mk2())"),
    ("", "print(mk2() - fi(1))"),
    ("", "let s: string = mk2() + \"a\""),
    ("", "print(mk2() + 1.5)"),
    ("", "print(mk2() + fi(1) + mk2())"),
    ("", "let o = mko()\nprint(o?.m() + fi(1))"),
    ("", "let u: u8 = 1\nprint(mk2() + u)"),
    ("", "let y: i64 = mk2() + fi(1)"),
    ("", "let y: u8 = mk2() + fi(1)"),
];

/// A class with a method that takes an optional, for a row of `PARITY_ROWS`.
const Q_DECL: &str = "struct Q {\n    fn take(self, _x: i64?) -> i64 { 0 }\n}\n";

/// A generic call whose result cannot meet its context hands the type it found to the code that
/// uses the value. That code reports what it reports for a concrete callee. So the two programs
/// give the same codes at the same places. Only the found type differs: `Two<_, bool>` for
/// `Two<i64, bool>`. No row has a call whose own argument fails: a concrete callee keeps its
/// result type then, and a generic one whose arguments bind its result does not.
#[test]
fn a_generic_call_that_cannot_meet_its_context_should_report_as_a_concrete_call_does() {
    with_prelude();
    let mut differ = Vec::new();
    for &row in PARITY_ROWS {
        let (concrete_failed, concrete) = parity_found(&parity_program(row, true));
        let (generic_failed, generic) = parity_found(&parity_program(row, false));
        assert!(concrete_failed, "row `{}`: the twin should fail", row.1);
        if (generic_failed, &generic) != (concrete_failed, &concrete) {
            differ.push(format!(
                "row `{}`:\n  generic  {generic:?}\n  concrete {concrete:?}",
                row.1
            ));
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// An outer generic call binds its parameter to what an argument gives. It does not pass on a
/// type that the argument found and could not meet its context with. A sibling, such as the other
/// side of `==`, is a member of the same join: the comparison gives one E0047, as `1 == t` does
/// for a closed `t` (Task 5d-2). When the user wrote the context (a `let` type), the argument
/// gets one E0032 at the inner call.
#[test]
fn a_misfit_under_an_outer_generic_call_should_give_a_true_diagnostic() {
    with_prelude();
    // (the statement, the code that the one diagnostic has, the text at its place)
    let rows: &[(&str, Code, &str)] = &[
        ("print(1 == id(mk2()))", Code::CannotCompare, "1 == id("),
        ("print(id(mk2()) == 1)", Code::CannotCompare, "id(mk2()) =="),
        (
            "print(1 == id(id(mk2())))",
            Code::CannotCompare,
            "1 == id(id(",
        ),
        ("let y: i64? = id(mk2())", Code::Mismatch, "mk2()"),
        ("let y: i64 = id(mk2())", Code::Mismatch, "mk2()"),
    ];
    for &(body, want, text) in rows {
        let src = parity_program(("", body), false);
        let (failed, generic) = parity_found(&src);
        let call = src.rfind(text).expect("the row should hold the text");
        let line = src[..call].lines().count();
        let col = call - src[..call].rfind('\n').expect("`main` should come first");
        let places: Vec<_> = generic.iter().map(|(code, at, _)| (*code, *at)).collect();
        assert!(failed, "row `{body}`");
        assert_eq!(places, [(want, (line, col))], "row `{body}`: {generic:?}");
    }
}

/// An argument that is checked before its parameter is bound clashes with a shape that still
/// names the callee's unbound parameter, as `[U]` does: the E0032 is at the argument, and the
/// bound that fails is reported beside it. Where the shape holds no unbound parameter, or is an
/// optional or a bare parameter, the clash is reported as before. The rows guard these
/// neighbours: they pass on the base too. The words of the report are pinned by the fixture
/// `E0032-generic-shape`.
#[test]
fn a_clash_with_an_unbound_shape_should_report_the_argument() {
    // (the parameter list of `h`, the type of `b`, the statement, the diagnostics: code and the
    // text of the argument it points at)
    type Row = (
        &'static str,
        &'static str,
        &'static str,
        &'static [(Code, &'static str)],
    );
    let decls = "fn id<X>(x: X) -> X {\n    x\n}\nstruct Box<A> {\n    v: A\n}\n\
        interface Shape {\n    fn area(self) -> i64\n}\n";
    let rows: &[Row] = &[
        (
            "U",
            "[U]",
            "h(5, id(true))",
            &[(Code::Mismatch, "id(true)")],
        ),
        (
            "U",
            "[[U]]",
            "h(5, id(true))",
            &[(Code::Mismatch, "id(true)")],
        ),
        (
            "U",
            "Box<U>",
            "h(5, id(true))",
            &[(Code::Mismatch, "id(true)")],
        ),
        (
            "U: Shape",
            "[U]",
            "h(5, id(true))",
            &[(Code::NotConform, "5"), (Code::Mismatch, "id(true)")],
        ),
        (
            "U",
            "[U]",
            "h(id(5), id(true))",
            &[(Code::Mismatch, "id(true)")],
        ),
        (
            "U",
            "[U]",
            "let n: i64 = 5\n    h(n, id(true))",
            &[(Code::Mismatch, "true")],
        ),
        // The literal `5` and `bool` make two groups of one join, and the report of a join has no
        // direction (ADR 0052): the E0032 is at the call, as for a local `[bool]` in place of
        // `id([true])`. The interim note named `5`, the label of the `i64` group.
        (
            "U",
            "[U]",
            "h(5, id([true]))",
            &[(Code::Mismatch, "h(5, id([true]))")],
        ),
        (
            "U",
            "U?",
            "h(5, id(true))",
            &[(Code::Mismatch, "h(5, id(true))")],
        ),
        (
            "U",
            "[U]?",
            "h(5, id(true))",
            &[(Code::Mismatch, "id(true)")],
        ),
    ];
    for &(bound, param, call, expected) in rows {
        let src = format!(
            "{decls}fn h<{bound}>(a: U, b: {param}) -> i64 {{\n    1\n}}\nfn main() {{\n    {call}\n}}"
        );
        let found: Vec<_> = diags(&src)
            .iter()
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        let want: Vec<_> = expected
            .iter()
            .map(|&(code, needle)| {
                (
                    code,
                    line_col(
                        &src,
                        src.rfind(needle)
                            .expect("the call should hold the argument"),
                    ),
                )
            })
            .collect();
        assert_eq!(found, want, "row `{param}` with `{call}`: {src}");
    }
}

/// A misfit in a loop that is the default of `??` is a member of the join of `??`. So is the same
/// call without the loop. The join reports the two sides, not the inner call's E0050.
#[test]
fn a_misfit_in_a_loop_default_should_be_a_member_of_the_join() {
    with_prelude();
    let body = "let o: i64? = None\nprint(o ?? loop { break id(mk2()) })";
    let src = parity_program(("", body), false);
    let (_, found) = parity_found(&src);
    let codes: Vec<_> = found.iter().map(|(code, ..)| *code).collect();
    assert_eq!(codes, [Code::Mismatch], "{found:?}");
}

/// A parameter whose type is an alias that names no type parameter is shown as written, as in
/// a function with no type parameter (#663): the message of the generic call and that of its
/// concrete twin are equal, at the same place.
#[test]
fn a_generic_call_should_show_an_alias_parameter_as_its_concrete_twin_does() {
    with_prelude();
    let program = |generics: &str, first: &str| {
        format!(
            "type M = i64\nfn f{generics}(a: {first}, n: M) {{\n    print(n)\n}}\nfn main() {{\n    f(1, \"x\")\n}}\n"
        )
    };
    let (generic_failed, generic) = parity_found(&program("<U>", "U"));
    let (concrete_failed, concrete) = parity_found(&program("", "i64"));
    assert!(generic_failed && concrete_failed);
    let codes: Vec<_> = generic.iter().map(|(code, ..)| *code).collect();
    assert_eq!(codes, [Code::Mismatch], "{generic:?}");
    assert_eq!(generic, concrete);
}

/// A `return` or a `panic` before a misfit tail makes the block `never`, so no code uses the
/// tail's value and none reports its misfit. The call gives its E0050, and the rest is what the
/// concrete twin gives: no crash, and no "found `never`".
#[test]
fn a_never_statement_before_a_misfit_tail_should_give_e0050_at_the_call() {
    with_prelude();
    let rows: &[ParityRow<'static>] = &[
        (
            "fn f() -> i64 {\n    panic(\"x\")\n    mk2()\n}\n",
            "print(f())",
        ),
        (
            "fn f() -> i64 {\n    return 1\n    mk2()\n}\n",
            "print(f())",
        ),
        (
            "fn f(o: O?) -> i64 {\n    return 1\n    o?.m()\n}\n",
            "print(f(None))",
        ),
        (
            "struct S {\n    fn g(self) -> i64 {\n        return 1\n        mk2()\n    }\n}\n",
            "print(S().g())",
        ),
        (
            "fn f() -> i64 {\n    return 1\n    if true { mk2() } else { mk2() }\n}\n",
            "print(f())",
        ),
        (
            "fn f() -> i64 {\n    match 1 {\n        _ => {\n            return 1\n            mk2()\n        }\n    }\n}\n",
            "print(f())",
        ),
    ];
    for &row in rows {
        let (failed, mut generic) = parity_found(&parity_program(row, false));
        let (_, concrete) = parity_found(&parity_program(row, true));
        let before = generic.len();
        generic.retain(|(code, ..)| *code != Code::CannotInfer);
        assert!(failed, "row `{}`", row.1);
        assert_eq!(before - generic.len(), 1, "row `{}`: one E0050", row.1);
        assert_eq!(generic, concrete, "row `{}`", row.1);
    }
}

/// The rows of the test above where a `never` block is the value of a `let`. The twin does not
/// fail, so its block is a `never` that is used as a value: E0043. The generic block also reports
/// E0050. It is still a `never` value, so it keeps the diagnostics of the twin.
#[test]
fn a_failed_never_block_as_a_value_should_give_e0050_and_e0043() {
    with_prelude();
    let rows: &[ParityRow<'static>] = &[
        ("", "let y: i64 = {\n    return\n    mk2()\n}\nprint(y)"),
        (
            "",
            "let y: i64 = match 1 {\n    _ => {\n        return\n        mk2()\n    }\n}\nprint(y)",
        ),
        (
            "",
            "let y: i64 = if true {\n    return\n    mk2()\n} else {\n    return\n}\nprint(y)",
        ),
    ];
    for &row in rows {
        let (failed, mut generic) = parity_found(&parity_program(row, false));
        let (_, concrete) = parity_found(&parity_program(row, true));
        let before = generic.len();
        generic.retain(|(code, ..)| *code != Code::CannotInfer);
        assert!(failed, "row `{}`", row.1);
        assert_eq!(before - generic.len(), 1, "row `{}`: one E0050", row.1);
        assert_eq!(generic, concrete, "row `{}`", row.1);
    }
}

/// Rows where a generic call that misfits still gives E0050, or gives one diagnostic less or more
/// than its concrete twin, or one at another place. Each text is true, and none of the programs
/// is accepted. Each row pins the code and the place of each diagnostic. The line counts from
/// the first line of the row's own text, `fn main() {` included, and the column is its column.
type Placed = (Code, (usize, usize));

const KEPT_E0050_ROWS: &[(ParityRow<'static>, &[Placed])] = &[
    // A comparison holds its operands to the first one's type. A generic call gives none, so
    // nothing names the type that has no `<`: the call cannot infer `X`.
    (
        ("", "print(mk2() < mk2())"),
        &[(Code::CannotInfer, (2, 11))],
    ),
    // No context at all: nothing to misfit.
    (
        ("", "print(mk2() == mk2())"),
        &[(Code::CannotInfer, (2, 11))],
    ),
    (("", "print(-mk2())"), &[(Code::CannotInfer, (2, 12))]),
    // An `Error` branch may be the mistake, so the join reports nothing more.
    (
        ("", "print(1 == if true { mk2() } else { nope })"),
        &[(Code::BindingNotFound, (2, 41))],
    ),
    (
        (
            "",
            "print(1 == match 1 {\n    1 => mk2()\n    _ => nope\n})",
        ),
        &[(Code::BindingNotFound, (4, 14))],
    ),
    // The sides join, and a type parameter beside another type cannot be compared, whatever its
    // bounds (Task 5d-2): E0047 comes before the `Eq` of the type parameter.
    (
        (
            "fn h<X>(v: X) -> bool {\n    v == mk2()\n}\n",
            "print(h(1))",
        ),
        &[(Code::CannotCompare, (2, 5))],
    ),
    // The misfit joins by the type that it found, `Two<_, bool>`, whose unbound `X` has no
    // `Display`. The branches are members of the join of `==`, which reports at its head (ADR
    // 0052).
    (
        (
            "",
            "let a: any Display = 1\nprint(1 == if true { a } else { mk2() })",
        ),
        &[(Code::Mismatch, (3, 13))],
    ),
];

/// A misfit that no code can report against a type the user wrote keeps a true diagnostic: the
/// pinned codes and places of `KEPT_E0050_ROWS`.
#[test]
fn a_misfit_with_no_type_to_report_against_should_keep_a_true_diagnostic() {
    with_prelude();
    let decls = PARITY_DECLS.lines().count();
    for &(row, want) in KEPT_E0050_ROWS {
        let (failed, found) = parity_found(&parity_program(row, false));
        let got: Vec<_> = (found.iter())
            .map(|&(code, (line, column), _)| (code, (line - decls, column)))
            .collect();
        assert!(failed, "row `{}`", row.1);
        assert_eq!(got, want, "row `{}`", row.1);
    }
}

/// An argument that checks with no error rejects no parameter, though it binds none: a `panic`
/// is `never`. So the waiting call after it still binds the parameter to `never`, and the call
/// reports that `never` cannot be a type argument.
#[test]
fn a_never_argument_before_a_waiting_call_should_keep_its_type_argument_error() {
    with_prelude();
    let src = "fn h<U>(_a: U, _b: U) -> i64 { 0 }\nfn mk<T>() -> T { panic(\"x\") }\n\
        fn main() {\n    print(h(panic(\"x\"), mk()))\n}";
    let (program, ds) = checked(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert!(program.is_none());
    assert_eq!(found, [(Code::TypeArgument, (4, 13))]);
}

/// A program whose type alias `A<n>` is a chain of depth `n`: each alias names the one before it
/// twice, so the interned type shares each subtree and has 2^n paths. `shape` says which
/// walks of the checker meet the chain; each shape is a call, or a pair of calls, that one of
/// the walks of `TYPE_STEPS` visits.
fn shared_chain(shape: &str, n: usize) -> String {
    let mut src = String::from("struct Two<A, B> {\n    a: A\n    b: B\n}\n");
    if shape.starts_with("assoc") {
        src +=
            "interface I {\n    type Item\n}\nstruct K {}\nextend K: I {\n    type Item = i64\n}\n";
    }
    src += "type A1<T> = Two<T, T>\n";
    for k in 2..=n {
        let below = format!("A{}<T>", k - 1);
        src += &[
            "type A",
            &k.to_string(),
            "<T> = Two<",
            &below,
            ", ",
            &below,
            ">\n",
        ]
        .concat();
    }
    let repeated;
    let tail = match shape {
        // `bind` and `resolve`: the chain is the declared result, and the context is concrete.
        "chain" => {
            "fn poly<T>() -> $A<T> { panic(\"no\") }\nfn main() {\n    let _v: $A<i64> = poly()\n}"
        }
        // A misfit: `bind` fails at the last argument, after the chain.
        "misfit" => {
            "fn pm<X>() -> Two<$A<X>, bool> { panic(\"no\") }\nfn main() {\n    let _v: Two<$A<i64>, i64> = pm()\n}"
        }
        // `resolve` for the context of a call that waits for `T`.
        "h" => {
            "fn none<T>() -> T? { None }\nfn h<T>(_a: $A<T>, _b: T?) -> i64 { 0 }\nfn mk() -> $A<i64> { panic(\"no\") }\nfn main() {\n    print(h(mk(), none()))\n}"
        }
        "nmk" => {
            "fn mkx<X>() -> Two<Two<$A<i64>, bool>, X> { panic(\"no\") }\nfn wrap<V, W>(_w: W, _v: Two<Two<$A<W>, i64>, V>) -> V { panic(\"no\") }\nfn main() {\n    let y: string = wrap(1, mkx())\n}"
        }
        // `holds_param`: a parameter type that is a chain, for a callee that returns `T`.
        "holds" => {
            "fn mk() -> $A<i64> { panic(\"no\") }\nfn f<T>(_a: $A<i64>, _b: T) -> T { panic(\"no\") }\nfn main() {\n    let _v: i64 = f(mk(), 1)\n}"
        }
        "holdsu" => {
            "fn mk() -> $A<i64> { panic(\"no\") }\nfn f<T, U>(_a: $A<U>, _b: T) -> T { panic(\"no\") }\nfn main() {\n    let _v: i64 = f(mk(), 1)\n}"
        }
        // `names_marked` through `carried_places`: the call is an argument of another call.
        "carriedarg" => {
            "fn mk() -> $A<i64> { panic(\"no\") }\nfn f<T, U>(_a: $A<U>, _b: T) -> T { panic(\"no\") }\nfn id<V>(v: V) -> V { v }\nfn main() {\n    let _v: i64 = id(f(mk(), 1))\n}"
        }
        // `mark_params` and `mark_by_assoc`: the inner call has the chain as its context.
        "idctx" => {
            "fn poly<T>() -> $A<T> { panic(\"no\") }\nfn id<V>(v: V) -> V { v }\nfn main() {\n    let _v: $A<i64> = id(poly())\n}"
        }
        // The chain is over an associated type.
        "assoc" => {
            "fn none<T>() -> T? { None }\nfn mk() -> $A<i64> { panic(\"no\") }\nfn f<T: I>(_a: $A<T.Item>, _b: T?) -> i64 { 0 }\nfn main() {\n    print(f(mk(), none<K>()))\n}"
        }
        // The argument waits for `T.Item`.
        "assocw" => {
            "fn none<T>() -> T? { None }\nfn poly<X>() -> $A<X> { panic(\"no\") }\nfn f<T: I>(_a: $A<T.Item>, _b: T?) -> i64 { 0 }\nfn main() {\n    print(f(poly(), none<K>()))\n}"
        }
        // `hint`: a context with a hole in the chain, for a waiting call.
        "hint" => {
            "fn poly<X, Y>(_y: Y) -> Two<$A<X>, Y> { panic(\"no\") }\nfn g<T, U>(_a: Two<$A<T>, U>, _b: T?) -> i64 { 0 }\nfn none<T>() -> T? { None }\nfn main() {\n    print(g(poly(1), none()))\n}"
        }
        "hole" => {
            "fn poly<X>() -> $A<X> { panic(\"no\") }\nfn g<T>(_a: $A<T>) -> i64 { 0 }\nfn main() {\n    print(g(poly()))\n}"
        }
        // The callee's result is a bare parameter, and the argument's parameter type is the chain.
        "bareparam" => {
            "fn mkp<X>() -> X { panic(\"no\") }\nfn none<T>() -> T? { None }\nfn g<T>(_a: $A<T>, _b: T?) -> i64 { 0 }\nfn main() {\n    print(g(mkp(), none()))\n}"
        }
        // The callee's result holds the chain over a parameter that the context binds, so the
        // chain names no unbound parameter, and the argument's parameter type names `T` there.
        "boundbuilt" => {
            "fn poly<X, Y>() -> Two<Two<$A<X>, X>, Y> { panic(\"no\") }\nfn none<T>() -> T? { None }\nfn g<T, U>(_a: Two<Two<T, i64>, U>, _b: T?, _c: U?) -> i64 { 0 }\nfn main() {\n    print(g(poly(), none(), none()))\n}"
        }
        // A misfit whose pattern names a parameter that the context bound.
        "ctxmis" => {
            "fn mk() -> $A<bool> { panic(\"no\") }\nfn take<T, U>(_a: $A<U>, _b: T) -> T { panic(\"no\") }\nfn main() {\n    let _v: i64 = take(mk(), \"s\")\n}"
        }
        // `meets`: a misfit that `blame_arguments` explains. It asks if the result of the call
        // meets the parameter type, which holds a hole.
        "meets" => {
            "fn f<U>(_x: U) -> Two<$A<i64>, U> { panic(\"no\") }\nfn none<T>() -> T? { None }\nfn g<T>(_a: Two<$A<T>, i64>, _b: T?) -> i64 { 0 }\nfn main() {\n    print(g(f(true), none()))\n}"
        }
        // `misfit_holds_optional`, which reads `Type::holds_optional`: the argument that misfits
        // the payload of the context is a chain.
        "misfitopt" => {
            "fn mk() -> $A<i64> { panic(\"no\") }\nfn id2<T>(x: T) -> T { x }\nfn main() {\n    let _v: i64? = id2(mk())\n}"
        }
        // The same misfit in `n` calls, over a chain of depth `n`: a walk of the chain for each
        // call, even with a memo for each call, has `n * n` steps.
        "misfitrep" => {
            repeated = format!(
                "fn mk() -> $A<i64> {{ panic(\"no\") }}\nfn id2<T>(x: T) -> T {{ x }}\nfn main() {{\n{}}}",
                "    let _v: i64? = id2(mk())\n".repeat(n)
            );
            repeated.as_str()
        }
        _ => unreachable!("no shape `{shape}`"),
    };
    src + &tail.replace("$A", &format!("A{n}"))
}

/// A walk over a type that shares children visits each distinct type once, not each path to it.
/// Each shape puts an alias chain, which has 2^n paths, in a place that one of the walks of
/// `TYPE_STEPS` meets. At depths 4, 8 and 12 the paths grow 16 times from one step to the next.
/// A walk of each path fails the check. A walk of each distinct type passes.
#[test]
fn type_walks_should_visit_each_distinct_type_once() {
    for shape in [
        "chain",
        "misfit",
        "h",
        "nmk",
        "holds",
        "holdsu",
        "carriedarg",
        "idctx",
        "assoc",
        "assocw",
        "hint",
        "hole",
        "ctxmis",
        "bareparam",
        "boundbuilt",
        "meets",
        "misfitopt",
    ] {
        let steps = |n: usize| {
            generic::TYPE_STEPS.set(0);
            diags(&shared_chain(shape, n));
            generic::TYPE_STEPS.get()
        };
        assert_near_linear_for(&format!("{shape}: "), steps(4), steps(8), steps(12));
    }
}

/// `n` calls that do not fit, over a type of depth `n`, read the optional flag of the type of each
/// call. A walk of the type for each call has a memo that starts only after `MEMO_AFTER` visits.
/// Below that count it follows every path of the alias chain. So the pair (3, 6) catches a walk
/// whose memo starts only after `MEMO_AFTER` visits: it reads 5.5 times as many steps, and the
/// flag reads 2 times as many. The triple (4, 8, 12) catches a walk whose memo starts at once.
#[test]
fn repeated_misfit_should_read_the_optional_flag_of_each_type() {
    let steps = |n: usize| {
        generic::TYPE_STEPS.set(0);
        diags(&shared_chain("misfitrep", n));
        generic::TYPE_STEPS.get()
    };
    assert_near_linear(steps(4), steps(8), steps(12));
    crate::mir::tests::assert_subquadratic(steps(3), steps(6));
}

// The tables below check how a generic call ranks its arguments under a written context. They
// also check what its reports name (#509, #557, #428, #499, #538). Each program is a probe of the
// issue, byte for byte, so that the positions are those of the issue.

/// The program of a row: `head`, then `stmt` indented by four spaces, then `tail`.
fn program_in(head: &str, stmt: &str, tail: &str) -> String {
    format!("{head}    {stmt}\n{tail}")
}

const FILL_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "enum Bx<T> { B(v: T) }\n",
    "fn main() {\n",
    "    let v: u8 = 1\n",
    "    let c = 1\n",
    "    let k: i64 = 2\n",
);

const FILL_E_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "enum Bx<T> { B(v: T) }\n",
    "enum E { P(v: u8) }\n",
    "fn main() {\n",
    "    let v: u8 = 1\n",
    "    let c = 1\n",
    "    let k: i64 = 2\n",
);

const FILL_MK_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn mk<T>() -> T { panic(\"x\") }\n",
    "fn main() {\n",
    "    let v: u8 = 1\n",
    "    let c = 1\n",
    "    let k: i64 = 2\n",
);

const FILL_LIFT_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn lift<T>(x: T?) -> T? { x }\n",
    "fn main() {\n",
    "    let v: u8 = 1\n",
    "    let c = 1\n",
    "    let k: i64 = 2\n",
);

const PICK_HEAD: &str = concat!(
    "fn pick<T>(a: T, b: T) -> T { a }\n",
    "fn main() {\n",
    "    let v: u8 = 1\n",
);

const BLAME_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn main() {\n",
    "    let v: u8 = 7\n",
    "    let o: u8? = None\n",
    "    let c = true\n",
    "    let ys: [i64] = [1]\n",
);

const BLAME_B_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn main() {\n",
    "    let v: u8 = 7\n",
    "    let o: u8? = None\n",
    "    let c = true\n",
    "    let k = 1\n",
    "    let q: i64 = 5\n",
    "    let ys: [i64] = [1]\n",
);

const REPORT_HEAD: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn main() {\n",
    "    let c = 1\n",
    "    let q: i64 = 5\n",
    "    let v: u8 = 7\n",
    "    let o: i64? = None\n",
);

const WAIT_HEAD: &str = concat!(
    "interface Show {\n",
    "    fn show(self) -> string\n",
    "}\n",
    "enum G: Show {\n",
    "    N(i64)\n",
    "    fn show(self) -> string { \"g\" }\n",
    "}\n",
    "fn first<S: Show>(xs: [S]) -> S { xs[0] }\n",
    "fn make<S: Show>() -> S { panic(\"x\") }\n",
    "fn id<T>(x: T) -> T { x }\n",
    "fn pick<S: Show>(a: S, b: S) -> S { a }\n",
    "fn opt<S: Show>(xs: [S]) -> S? { None }\n",
    "fn main() {\n",
    "    let g = G.N(1)\n",
    "    let k = 5\n",
);

/// The program of `428.sisu` up to the first line of `main`.
const WAIT_REPRO_HEAD: &str = concat!(
    "interface Show {\n",
    "    fn show(self) -> string\n",
    "}\n",
    "enum G: Show {\n",
    "    N(i64)\n",
    "    fn show(self) -> string { \"g\" }\n",
    "}\n",
    "fn first<S: Show>(xs: [S]) -> S { xs[0] }\n",
    "fn make<S: Show>() -> S { panic(\"x\") }\n",
    "fn main() {\n",
);

const REPRO_509: &str = concat!(
    "fn main() {\n",
    "    let a: Result<[u8], bool> = Ok([5; 2])\n",
    "    print(a)\n",
    "}\n",
);

const REPRO_509_ID: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn main() {\n",
    "    let a: [u8] = id([5; 2])\n",
    "    print(a)\n",
    "}\n",
);

const REPRO_557: &str = concat!(
    "fn main() {\n",
    "    let r: Result<u8, i64> = Ok(1 + loop { break 2 })\n",
    "    print(r)\n",
    "}\n",
);

const REPRO_499: &str = concat!(
    "fn first<T>(xs: [T]) -> T {\n",
    "    xs[0]\n",
    "}\n",
    "fn main() {\n",
    "    let b: u8 = 1\n",
    "    let ys: [i64] = [1]\n",
    "    print(b == first(ys))\n",
    "}\n",
);

const REPRO_499_IF: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn main() {\n",
    "    let b: u8 = 1\n",
    "    let c = true\n",
    "    let ys: [i64] = [1]\n",
    "    print(if c { b } else { first(ys) })\n",
    "}\n",
);

const REPRO_499_Q: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn main() {\n",
    "    let o: u8? = None\n",
    "    let ys: [i64] = [1]\n",
    "    print(o ?? first(ys))\n",
    "}\n",
);

const REPRO_499_MUT: &str = concat!(
    "fn first<T>(mut xs: [T]) -> T { xs[0] }\n",
    "fn main() {\n",
    "    let b: u8 = 1\n",
    "    let mut ys: [i64] = [1]\n",
    "    print(b == first(mut ys))\n",
    "}\n",
);

const REPRO_538_A: &str = concat!(
    "fn id<T>(x: T) -> T { x }\n",
    "fn main() {\n",
    "    let v: u8 = 7\n",
    "    let x = v == id(loop { break 1 })\n",
    "    print(x)\n",
    "}\n",
);

const REPRO_538_B: &str = concat!(
    "fn main() {\n",
    "    let c = 1\n",
    "    let q: i64 = 5\n",
    "    let v: u8 = 7\n",
    "    let x = if c == 1 { q } else { loop { break v } }\n",
    "    print(x)\n",
    "}\n",
);

fn fill_program(stmt: &str) -> String {
    program_in(FILL_HEAD, stmt, "    print(r)\n}\n")
}

fn fill_e_program(stmt: &str) -> String {
    program_in(FILL_E_HEAD, stmt, "    print(r)\n}\n")
}

fn fill_mk_program(stmt: &str) -> String {
    program_in(FILL_MK_HEAD, stmt, "    print(r)\n}\n")
}

fn fill_lift_program(stmt: &str) -> String {
    program_in(FILL_LIFT_HEAD, stmt, "    print(r)\n}\n")
}

fn pick_program(stmt: &str) -> String {
    program_in(PICK_HEAD, stmt, "    print(r)\n}\n")
}

fn blame_program(stmt: &str) -> String {
    program_in(BLAME_HEAD, stmt, "    print(x)\n}\n")
}

fn blame_b_program(stmt: &str) -> String {
    program_in(BLAME_B_HEAD, stmt, "    print(x)\n}\n")
}

fn report_program(stmt: &str) -> String {
    program_in(REPORT_HEAD, stmt, "    print(x)\n}\n")
}

fn wait_program(stmt: &str) -> String {
    program_in(WAIT_HEAD, stmt, "    print(x ?? g)\n}\n")
}

fn wait_c_program(stmt: &str) -> String {
    program_in(
        WAIT_HEAD,
        &format!("let o: G? = None\n    {stmt}"),
        "    print(x ?? g)\n}\n",
    )
}

/// GIVEN a generic call with an argument that holds an array fill, an arithmetic operator, a `-`
///   or a later element
/// AND a written context that the argument fits
/// WHEN the program is checked
/// THEN the argument takes the written context and no error is reported
#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn fill_or_sum_argument_should_take_the_written_context() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n509_1",
            fill_program("let r: Result<[u8], bool> = Ok([5; 2])"),
            vec![],
        ),
        (
            "n509_2",
            fill_program("let r: Result<[u8], bool> = Ok([5; 0])"),
            vec![],
        ),
        (
            "n509_3",
            fill_program("let r: Result<bool, [u8]> = Err([5; 2])"),
            vec![],
        ),
        ("n509_4", fill_program("let r: [u8] = id([5; 2])"), vec![]),
        (
            "n509_5",
            fill_program("let r: Bx<[u8]> = Bx.B(v: [5; 2])"),
            vec![],
        ),
        (
            "n509_7",
            fill_program("let r: Result<[[u8]], bool> = Ok([[5; 2]])"),
            vec![],
        ),
        (
            "n509_8",
            fill_program("let r: Result<[[u8]], bool> = Ok([[5; 2]; 3])"),
            vec![],
        ),
        (
            "n509_9",
            fill_program("let r: Result<[[u8]], bool> = Ok([[5, 6]; 3])"),
            vec![],
        ),
        (
            "n509_10",
            fill_program("let r: Result<[u8], bool> = Ok([1 + 2; 2])"),
            vec![],
        ),
        (
            "n509_11",
            fill_program("let r: Result<[u8], bool> = Ok([id(5); 2])"),
            vec![],
        ),
        (
            "n509_14",
            fill_program("let r: Result<[u8?], bool> = Ok([None; 2])"),
            vec![],
        ),
        (
            "n509_15",
            fill_program("let r: Result<[u8?], bool> = Ok([5; 2])"),
            vec![],
        ),
        (
            "n509_19",
            fill_program("let r: [u8] = if c == 1 { id([5; 2]) } else { [v] }"),
            vec![],
        ),
        (
            "n557_2",
            fill_program("let r: Result<u8, i64> = Ok(1 + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_3",
            fill_program("let r: Result<u8, i64> = Ok(loop { break 2 } + 1)"),
            vec![],
        ),
        (
            "n557_5",
            fill_program("let r: Result<u8, i64> = Ok(loop { break 2 } + v)"),
            vec![],
        ),
        (
            "n557_7",
            fill_program("let r: Result<u8, i64> = Ok(1 + id(2))"),
            vec![],
        ),
        (
            "n557_8",
            fill_program("let r: Result<u8, i64> = Ok(id(2) + 1)"),
            vec![],
        ),
        (
            "n557_11",
            fill_program("let r: Result<u8, i64> = Ok({ 1 + loop { break 2 } })"),
            vec![],
        ),
        (
            "n557_12",
            fill_program(
                "let r: Result<u8, i64> = Ok(match c { 1 => 1 + loop { break 2 }; _ => 3 })",
            ),
            vec![],
        ),
        (
            "n557_13",
            fill_program("let r: Result<u8, i64> = Ok(id(1 + loop { break 2 }))"),
            vec![],
        ),
        (
            "n557_14",
            fill_program("let r: Result<u8, i64> = Ok(1 + 2 * loop { break 2 })"),
            vec![],
        ),
        (
            "n557_15",
            fill_program("let r: Result<u8, i64> = Ok(loop { break 2 } * 2 + 1)"),
            vec![],
        ),
        (
            "n557_17",
            fill_program("let r: Result<[u8], i64> = Ok([v, loop { break 2 }])"),
            vec![],
        ),
        (
            "n557_23",
            fill_program("let r: Result<[u8], i64> = Ok([loop { break 2 }; 3])"),
            vec![],
        ),
        (
            "n557_24",
            fill_program("let r: Result<[u8], i64> = Ok([1 + loop { break 2 }])"),
            vec![],
        ),
        (
            "n557_25",
            fill_program("let r: Result<[[u8]], i64> = Ok([[v], [loop { break 2 }]])"),
            vec![],
        ),
        (
            "n557_27",
            fill_program(
                "let r: Result<u8, i64> = Ok(if c == 9 { 1 + loop { break 2 } } else { 3 })",
            ),
            vec![],
        ),
        (
            "n557_28",
            fill_program("let r: Bx<u8> = Bx.B(v: 1 + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_29",
            fill_program("let r: u8 = id(1 + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_32",
            fill_program("let r: Result<u8, i64> = Ok(1 + (loop { break 2 }))"),
            vec![],
        ),
        (
            "a1",
            fill_e_program("let r: Result<u8, i64> = Ok(5 - loop { break 2 })"),
            vec![],
        ),
        (
            "a2",
            fill_e_program("let r: Result<u8, i64> = Ok(5 * loop { break 2 })"),
            vec![],
        ),
        (
            "a3",
            fill_e_program("let r: Result<u8, i64> = Ok(5 / loop { break 2 })"),
            vec![],
        ),
        (
            "a4",
            fill_e_program("let r: Result<u8, i64> = Ok(5 % loop { break 2 })"),
            vec![],
        ),
        (
            "a5",
            fill_e_program("let r: Result<u8, i64> = Ok(5 - id(2))"),
            vec![],
        ),
        (
            "a11",
            fill_e_program("let r: E = E.P(v: id(1 + loop { break 2 }))"),
            vec![],
        ),
        (
            "a13",
            fill_e_program("let r: Bx<[u8]> = Bx.B(v: [loop { break 2 }; 2])"),
            vec![],
        ),
        (
            "a16",
            fill_e_program("let r: Result<u8, i64> = Ok(id(id(1 + loop { break 2 })))"),
            vec![],
        ),
        (
            "a17",
            fill_e_program("let r: Result<[u8], i64> = Ok(id(id([5; 2])))"),
            vec![],
        ),
        (
            "a18",
            fill_e_program("let r: Result<Result<u8, i64>, i64> = Ok(Ok(1 + loop { break 2 }))"),
            vec![],
        ),
        (
            "a19",
            fill_e_program("let r: Result<Result<[u8], i64>, i64> = Ok(Ok([5; 2]))"),
            vec![],
        ),
        (
            "a28",
            fill_e_program("let r: Result<[u8], i64> = Ok([v, 1 + loop { break 2 }])"),
            vec![],
        ),
        (
            "a31",
            fill_e_program("let r: Result<[[u8]], i64> = Ok([[5; 2], [loop { break 2 }]])"),
            vec![],
        ),
        (
            "a33",
            fill_e_program("let r: Result<u8?, i64> = Ok(1 + loop { break 2 })"),
            vec![],
        ),
        (
            "a34",
            fill_e_program("let r: Result<[u8]?, i64> = Ok([5; 2])"),
            vec![],
        ),
        (
            "a35",
            fill_e_program("let r: Result<u8, i64> = Ok(id(2) + id(3))"),
            vec![],
        ),
        ("b24", blame_b_program("let x = v == first([1; 2])"), vec![]),
        ("d12", fill_mk_program("let r: u8 = id(1 + mk())"), vec![]),
        ("d13", fill_mk_program("let r: u8 = id(mk() + 1)"), vec![]),
        (
            "d14",
            fill_mk_program("let r: Result<u8, i64> = Ok(mk() + mk())"),
            vec![],
        ),
        (
            "d15",
            fill_mk_program("let r: Result<u8, i64> = Ok(mk() - mk() * 1)"),
            vec![],
        ),
        (
            "d16",
            fill_mk_program("let r: Result<[u8], i64> = Ok([mk(); 2])"),
            vec![],
        ),
        (
            "d20",
            fill_mk_program("let r: Result<u8, i64> = Ok(1 + loop { break 2 } + loop { break 3 })"),
            vec![],
        ),
        (
            "waiting sum, written u8",
            fill_mk_program("let r: u8 = id(mk() + mk())"),
            vec![],
        ),
        (
            "waiting sum, written u8?",
            fill_mk_program("let r: u8? = id(mk() + mk())"),
            vec![],
        ),
        (
            "waiting sum, hint of ==",
            fill_mk_program("let r = v == id(mk() + mk())"),
            vec![],
        ),
        (
            "waiting sum, later branch",
            fill_mk_program("let r = if c == 1 { v } else { id(mk() + mk()) }"),
            vec![],
        ),
        (
            "waiting sum, beside u8",
            fill_mk_program("let r = v + id(mk() + mk())"),
            vec![],
        ),
        ("509", REPRO_509.to_string(), vec![]),
        ("509id", REPRO_509_ID.to_string(), vec![]),
        ("557", REPRO_557.to_string(), vec![]),
        // The fill holds an optional of its own. That is no optional of the call: the context
        // `[u8?]??` has one `?` more than the call makes. One wrap per conversion point (S25):
        // the closed result `[_?]` needs two wraps, and so does the fill in the open form, as `1`
        // in `let s: u8?? = id(1)`. Nothing gives the `None` its type, and the call reports it.
        (
            "fill of None, three layers",
            fill_program("let r: [u8?]?? = id([None; 2])"),
            vec![(Code::CannotInfer, (7, 22))],
        ),
        (
            "fill of a nested optional, lifted place",
            fill_lift_program("let r: [u8??]?? = lift([Some(None); 2])"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call with a `-` argument, or an argument with a later element that does not fit
/// AND a written context that the value cannot take
/// WHEN the program is checked
/// THEN it gives the error that the same statement gives without the generic call
#[test]
fn negated_or_later_argument_should_give_the_error_of_its_twin() {
    use Code::{IntegerDoesNotFit, Mismatch, NegatedU8};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n557_6",
            fill_program("let r: Result<u8, i64> = Ok(-loop { break 2 })"),
            vec![(NegatedU8, (7, 33))],
        ),
        // The loop takes the type of `k`, and each element is reported, as with an `if` there
        // (ADR 0052).
        (
            "n557_20",
            fill_program("let r: Result<[u8], i64> = Ok([k, loop { break 2 }])"),
            vec![(Mismatch, (7, 36)), (Mismatch, (7, 39))],
        ),
        (
            "a6",
            fill_e_program("let r: Result<u8, i64> = Ok(-id(2))"),
            vec![(NegatedU8, (8, 33))],
        ),
        (
            "a7",
            fill_e_program("let r: Result<i64, u8> = Err(-loop { break 2 })"),
            vec![(NegatedU8, (8, 34))],
        ),
        (
            "a10",
            fill_e_program("let r: Result<u8, i64> = Ok(1 + -loop { break 2 })"),
            vec![(NegatedU8, (8, 37))],
        ),
        (
            "a20",
            fill_e_program("let r: Result<u8, i64> = Ok(1 + loop { break 300 })"),
            vec![(IntegerDoesNotFit, (8, 50))],
        ),
        (
            "a21",
            fill_e_program("let r: Result<[u8], bool> = Ok([300; 2])"),
            vec![(IntegerDoesNotFit, (8, 37))],
        ),
        (
            "a23",
            fill_e_program("let r: Result<u8, i64> = Ok(1 + loop { break k })"),
            vec![(Mismatch, (8, 33))],
        ),
        (
            "d17",
            fill_mk_program("let r: u8 = id(-mk())"),
            vec![(NegatedU8, (7, 20))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a sum, a `-` or an array fill of calls that wait for their types
/// AND the value is an argument of a generic call, or sits in one
/// WHEN the program is checked
/// THEN a sum or a `-` takes its default type, as the same value outside the call does, so no type
///   is missing. A fill has no default: the call that waits is the one that misses its type.
#[test]
fn sum_of_waiting_calls_should_take_its_default_type() {
    use Code::CannotInfer;
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "ctl-1",
            program_in(FILL_MK_HEAD, "print(id(mk() + mk()))", "    print(c)\n}\n"),
            vec![],
        ),
        (
            "ctl-2",
            fill_mk_program("let r = Some(mk() + mk())"),
            vec![],
        ),
        (
            "ctl-3",
            fill_mk_program("let r = id(mk() - mk() * mk())"),
            vec![],
        ),
        (
            "ctl-4",
            fill_mk_program("let r = id(id(mk()) + mk())"),
            vec![],
        ),
        (
            "ctl-5",
            fill_mk_program("let r = id([mk() + mk(); 2])"),
            vec![],
        ),
        (
            "ctl-11",
            fill_mk_program("let r = id(-(mk() + mk()))"),
            vec![],
        ),
        // The fill is a member of the call's join (Task 5c): nothing gives `T` a type, and the
        // call reports it, as for `id(if c == 1 { mk() } else { mk() })`.
        (
            "ctl-6",
            fill_mk_program("let r = id([mk(); 2])"),
            vec![(CannotInfer, (7, 13))],
        ),
        (
            "ctl-7",
            fill_mk_program("let r = id(-mk())"),
            // A `-` is a member (Task 5d-2): it takes its default type, as a sum does.
            vec![],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a join whose context failed, with a sum, a `-` or an array fill as a later branch
/// WHEN the program is checked
/// THEN the branch takes the type of the first branch, the anchor, as a branch of literals does.
///   It holds before and after the fix.
#[test]
fn poisoned_join_should_take_the_anchor_type_for_a_sum_or_a_fill() {
    use Code::{NegatedU8, UnknownType};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "ctl-12",
            fill_mk_program("let r: Nope = if c == 1 { v } else { 1 + id(2) }"),
            vec![(UnknownType, (7, 12))],
        ),
        (
            "ctl-13",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -id(2) }"),
            vec![(UnknownType, (7, 12)), (NegatedU8, (7, 42))],
        ),
        (
            "ctl-14",
            fill_mk_program("let r: Nope = if c == 1 { [v] } else { [5; 2] }"),
            vec![(UnknownType, (7, 12))],
        ),
        (
            "r1",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -mk() + 1 }"),
            vec![(UnknownType, (7, 12)), (NegatedU8, (7, 42))],
        ),
        (
            "r2",
            fill_mk_program("let r: Nope = if c == 1 { k } else { -mk() + 1 }"),
            vec![(UnknownType, (7, 12))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a join whose context failed, with a fill or a `-` of a waiting call as a later branch
/// AND a waiting branch of a nested join (`else if`) beside a literal
/// WHEN the program is checked
/// THEN the join reports what it reports with no context, and nothing more. A `-` is a member
///   (Task 5d-2): it takes the type that the join gives, so a `-` of `u8` is E0042. A fill of a
///   waiting call is a member: it is an array, which no other branch is, and the `if` reports
///   that at its head. So does a `-` beside a `string`.
#[test]
fn poisoned_join_should_report_as_the_join_with_no_context() {
    use Code::UnknownType;
    let rows: Vec<ErrorRow<'_>> = vec![
        // The fill is a member (Task 5c): `[_]` differs from `u8` for each type of its element,
        // so the `if` reports at its head, as `if c == 1 { v } else { "s" }` does here.
        (
            "p05",
            fill_mk_program("let r: Nope = if c == 1 { v } else { [mk(); 2] }"),
            vec![(UnknownType, (7, 12)), (Code::Mismatch, (7, 19))],
        ),
        (
            "p43",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -mk() }"),
            vec![(UnknownType, (7, 12)), (Code::NegatedU8, (7, 42))],
        ),
        (
            "p66",
            fill_mk_program("let r: Nope = if c == 1 { \"s\" } else { -mk() }"),
            vec![(UnknownType, (7, 12)), (Code::Mismatch, (7, 19))],
        ),
        (
            "nested `-`",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -(-mk()) }"),
            vec![(UnknownType, (7, 12)), (Code::NegatedU8, (7, 43))],
        ),
        (
            "fill of `-`",
            fill_mk_program("let r: Nope = if c == 1 { v } else { [-mk(); 2] }"),
            vec![(UnknownType, (7, 12)), (Code::Mismatch, (7, 19))],
        ),
        (
            "t3",
            fill_mk_program("let r: Nope = if c == 1 { v } else if c == 2 { -mk() } else { 3 }"),
            vec![(UnknownType, (7, 12)), (Code::NegatedU8, (7, 52))],
        ),
        (
            "l6",
            fill_mk_program(
                "let r: Nope = if c == 1 { v } else if c == 2 { 3 } else { [mk(); 2] }",
            ),
            // As `p05`.
            vec![(UnknownType, (7, 12)), (Code::Mismatch, (7, 19))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN the rows of the two tables above that report the same before and after the fix
/// AND the rows of values that are `i64` or hold no loop
/// WHEN the program is checked
/// THEN the report is the one that the base gave. A `-` beside a `u8` is the exception: it is a
///   member, which takes the `u8` (Task 5d-2)
#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn fill_or_sum_argument_should_keep_its_report_before_and_after() {
    use Code::{CoalesceNotOptional, Mismatch};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n509_6",
            fill_program("let r: [u8]? = Some([5; 2])"),
            vec![],
        ),
        (
            "n509_12",
            fill_program("let r: Result<[u8], bool> = Ok([v; 2])"),
            vec![],
        ),
        // The fill is checked under its element `u8` (Task 5c): the E0032 is at `k`, as for
        // `let r: [u8] = [k; 2]`.
        (
            "n509_13",
            fill_program("let r: Result<[u8], bool> = Ok([k; 2])"),
            vec![(Mismatch, (7, 37))],
        ),
        ("n509_16", fill_program("let r = id([5; 2])"), vec![]),
        // Each fill is a member of the join (Task 5c): the literal `5` takes `u8` from `v`, as in
        // `if c == 1 { 5 } else { v }` (the unify rule).
        (
            "n509_17",
            fill_program("let r = if c == 1 { [5; 2] } else { [v; 2] }"),
            vec![],
        ),
        // The sides of `==` join (Task 5d-2): the literal `5` takes `u8` from `v`, as in n509_17.
        ("n509_22", fill_program("let r = [5; 2] == [v]"), vec![]),
        (
            "n557_1",
            fill_program("let r: u8 = 1 + loop { break 2 }"),
            vec![],
        ),
        (
            "n557_4",
            fill_program("let r: Result<u8, i64> = Ok(v + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_9",
            fill_program("let r: Result<u8, i64> = Ok(k + 1)"),
            vec![(Mismatch, (7, 33))],
        ),
        (
            "n557_10",
            fill_program("let r: Result<u8, i64> = Ok({ loop { break 2 } })"),
            vec![],
        ),
        (
            "n557_16",
            fill_program("let r: Result<u8, i64> = Ok(Bx.B(v: 1) == Bx.B(v: 1) ?? 3)"),
            vec![(Mismatch, (7, 33)), (CoalesceNotOptional, (7, 47))],
        ),
        (
            "n557_18",
            fill_program("let r: Result<[u8], i64> = Ok([loop { break 2 }, v])"),
            vec![],
        ),
        (
            "n557_19",
            fill_program("let r: Result<[u8], i64> = Ok([2, loop { break 2 }])"),
            vec![],
        ),
        // The loop takes the type `u8` of the element before it, as in
        // `if c == 1 { v } else { loop { break 2 } }` (Task 5c).
        (
            "n557_21",
            fill_program("let r = [v, loop { break 2 }]"),
            vec![],
        ),
        (
            "n557_26",
            fill_program(
                "let r: Result<u8, i64> = Ok(if c == 9 { v } else { 1 + loop { break 2 } })",
            ),
            vec![],
        ),
        (
            "n557_30",
            fill_program("let r: u8? = Some(1 + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_31",
            fill_program("let r: Result<u8, i64> = Ok((loop { break 2 }))"),
            vec![],
        ),
        ("ctl-10", fill_mk_program("let r = id(mk() + 1)"), vec![]),
        (
            "a12",
            fill_e_program("let r: E = E.P(v: 1 + loop { break 2 })"),
            vec![],
        ),
        (
            "a22",
            fill_e_program("let r: Result<u8, i64> = Ok(k * loop { break 2 })"),
            vec![(Mismatch, (8, 33))],
        ),
        // A `-` is a member (Task 5d-2): the negation takes the type `u8` of its sibling, as `-2`
        // does in `[-2, v]`: E0042 at it. So does an element (Task 5c).
        (
            "`-` of a call leads a sum",
            fill_mk_program("let r = -id(2) + v"),
            vec![(Code::NegatedU8, (7, 13))],
        ),
        (
            "`-` of a call leads a join",
            fill_program("let r = if c == 1 { -id(2) } else { v }"),
            vec![(Code::NegatedU8, (7, 25))],
        ),
        (
            "`-` of a call leads an array",
            fill_program("let r = [-id(2), v]"),
            vec![(Code::NegatedU8, (7, 14))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call whose arguments are an integer and a `==`, a `!=` or a `&&` of literals
/// WHEN the program is checked
/// THEN the operator is a `bool` member, as `true` is, so the arguments for the parameter join
///   at the call, as they do with `true`. Only an arithmetic operator takes its type from its
///   operands.
#[test]
fn comparison_argument_should_join_as_a_bool_does() {
    use Code::Mismatch;
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "integer, then `==`",
            pick_program("let r = pick(5, 1 == 2)"),
            vec![(Mismatch, (4, 13))],
        ),
        (
            "integer, then `!=`",
            pick_program("let r = pick(5, 1 != 2)"),
            vec![(Mismatch, (4, 13))],
        ),
        (
            "`==`, then a `u8`",
            pick_program("let r = pick(1 == 2, v)"),
            vec![(Mismatch, (4, 13))],
        ),
        (
            "integer, then `true`",
            pick_program("let r = pick(5, true)"),
            vec![(Mismatch, (4, 13))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a join whose context failed, with a sum of two `-` of waiting calls as a later branch
/// WHEN the program is checked
/// THEN the sum is a member (Task 5d-2), as it is with no context: it takes the type `u8` of the
///   first branch, so each `-` reports E0042.
#[test]
fn poisoned_join_should_negate_the_type_of_a_sum_member() {
    use Code::{NegatedU8, UnknownType};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "sum of `-`",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -mk() + -mk() }"),
            vec![
                (UnknownType, (7, 12)),
                (NegatedU8, (7, 42)),
                (NegatedU8, (7, 50)),
            ],
        ),
        (
            "difference of `-`",
            fill_mk_program("let r: Nope = if c == 1 { v } else { -mk() - -mk() }"),
            vec![
                (UnknownType, (7, 12)),
                (NegatedU8, (7, 42)),
                (NegatedU8, (7, 50)),
            ],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN one value for each cause of the ranking fix: an array fill, an arithmetic operator, a
///   `-`, and a loop in a later element
/// WHEN the argument is under a written context
/// THEN each takes the context. Undo one cause to see its row red.
#[test]
fn each_ranking_cause_should_take_the_written_context() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n509_1",
            fill_program("let r: Result<[u8], bool> = Ok([5; 2])"),
            vec![],
        ),
        (
            "n557_2",
            fill_program("let r: Result<u8, i64> = Ok(1 + loop { break 2 })"),
            vec![],
        ),
        (
            "n557_6",
            fill_program("let r: Result<u8, i64> = Ok(-loop { break 2 })"),
            vec![(Code::NegatedU8, (7, 33))],
        ),
        (
            "n557_17",
            fill_program("let r: Result<[u8], i64> = Ok([v, loop { break 2 }])"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call with an argument that waits for its type, under a written optional
/// WHEN the argument holds no optional
/// THEN the call binds the payload of the optional, and no bound fails
#[test]
fn waiting_argument_should_bind_the_payload_of_a_written_optional() {
    let rows: Vec<ErrorRow<'_>> = vec![
        ("n428_1", wait_program("let x: G? = first([])"), vec![]),
        ("n428_10", wait_program("let x: G?? = opt([])"), vec![]),
        (
            "n428_14",
            wait_program("let x: (any Show)? = first([])"),
            vec![],
        ),
        (
            "c6",
            wait_c_program("let x: G? = pick(make(), make())"),
            vec![],
        ),
        ("c9", wait_c_program("let x: G? = id(first([]))"), vec![]),
        ("c10", wait_c_program("let x: G? = first(id([]))"), vec![]),
        ("c11", wait_c_program("let x: G? = first([make()])"), vec![]),
        (
            "c15",
            wait_c_program("let x: G? = if k == 1 { first([]) } else { g }"),
            vec![],
        ),
        (
            "428 line 11",
            program_in(
                WAIT_REPRO_HEAD,
                "let a: G? = first([])",
                "    print(a)\n}\n",
            ),
            vec![],
        ),
    ];
    error_rows(&rows);
}

const DECLARED_HEAD: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn two<T>(a: T, b: T) -> T { b }\n",
    "fn nones<X>(n: i64) -> [X?] { [None; n] }\n",
    "fn mkl<X>() -> [X?] { [None] }\n",
    "enum Bx<T> { B(v: T) }\n",
    "fn mkb<X>() -> Bx<X?> { mkb() }\n",
    "fn unb<T>(b: Bx<T>) -> T { match b { Bx.B(v) => v } }\n",
    "fn mkr<X>() -> Result<X?, bool> { Ok(None) }\n",
    "fn unr<T>(r: Result<T, bool>) -> T { unr(r) }\n",
    "fn main() {\n",
    "    let c = 1\n",
    "    let o: u8? = None\n",
    "    let w: u8? = Some(3)\n",
);

fn declared_program(stmt: &str) -> String {
    program_in(DECLARED_HEAD, stmt, "}\n")
}

/// GIVEN a generic call whose argument is a call that waits for its type
/// AND whose declared type holds an optional (`[X?]`, `Bx<X?>` or `Result<X?, bool>`)
/// WHEN the call has an optional context: a written type, a hint of `??`, `==` or `if`, or a
///   context through `Ok`, a block or a sibling
/// THEN the call binds the whole optional, and the program has no error
#[test]
fn waiting_argument_should_bind_the_whole_optional_when_its_declared_type_holds_one() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "r1",
            declared_program("let x: i64? = first(nones(3))"),
            vec![],
        ),
        ("r2", declared_program("let x: i64? = first(mkl())"), vec![]),
        ("r3", declared_program("let x: u8? = first(mkl())"), vec![]),
        (
            "r4",
            declared_program("let y: u8? = o ?? first(mkl())"),
            vec![],
        ),
        (
            "r5",
            declared_program("let b: bool = w == first(mkl())"),
            vec![],
        ),
        (
            "r6",
            declared_program("let y: u8? = if c == 1 { o } else { first(mkl()) }"),
            vec![],
        ),
        (
            "r7",
            declared_program("let r: Result<i64?, bool> = Ok(first(mkl()))"),
            vec![],
        ),
        (
            "r8",
            declared_program("let x: i64? = { first(mkl()) }"),
            vec![],
        ),
        (
            "r9",
            declared_program("let x: i64? = two(None, first(mkl()))"),
            vec![],
        ),
        ("r10", declared_program("let x: i64? = unb(mkb())"), vec![]),
        ("r11", declared_program("let x: i64? = unr(mkr())"), vec![]),
        (
            "r12",
            declared_program("let x: i64? = first(if c == 1 { [] } else { mkl() })"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

const DECLARED_METHOD_HEAD: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "enum Bx<T> { B(v: T) }\n",
    "fn unb<T>(b: Bx<T>) -> T { match b { Bx.B(v) => v } }\n",
    "extend<T> Bx<T> {\n",
    "    fn mkl<X>(self) -> [X?] { [None] }\n",
    "    fn mkb<X>(self) -> Bx<X?> { Bx.B(v: None) }\n",
    "}\n",
    "interface Mk {\n",
    "    fn mkl<X>(self) -> [X?]\n",
    "}\n",
    "fn f<M: Mk>(m: M, o: u8?) {\n",
    "    let b = Bx.B(v: 1)\n",
);

fn declared_method_program(stmt: &str) -> String {
    program_in(DECLARED_METHOD_HEAD, stmt, "}\nfn main() {}\n")
}

/// GIVEN a generic call whose argument is a method call that waits for its type
/// AND whose declared type holds an optional (`[X?]` or `Bx<X?>`), on an enum or through a bound
/// WHEN the call has an optional context: a written type or a hint of `??`
/// THEN the call binds the whole optional, and the program has no error
#[test]
fn waiting_method_should_bind_the_whole_optional_when_its_declared_type_holds_one() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "m1",
            declared_method_program("let x: i64? = first(b.mkl())"),
            vec![],
        ),
        (
            "m2",
            declared_method_program("let x: i64? = first(m.mkl())"),
            vec![],
        ),
        (
            "m3",
            declared_method_program("let y: u8? = o ?? first(m.mkl())"),
            vec![],
        ),
        (
            "m4",
            declared_method_program("let x: i64? = unb(b.mkb())"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

const RECEIVER_OPTIONAL_HEAD: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "enum Bx<T> { B(v: T); E }\n",
    "enum Pr<A, B> { P(a: A, b: B) }\n",
    "extend<T> Bx<T> {\n",
    "    fn mkp<X>(self) -> Pr<T, X> { panic(\"no\") }\n",
    "    fn mkl<X>(self) -> [Pr<T, X>] { panic(\"no\") }\n",
    "}\n",
    "extend<T> Bx<[T]> {\n",
    "    fn mka<X>(self) -> Pr<T, X> { panic(\"no\") }\n",
    "}\n",
    "extend<A, B> Pr<A, B> {\n",
    "    fn mkb<X>(self) -> Pr<A, X> { panic(\"no\") }\n",
    "}\n",
    "interface Mk<A> {\n",
    "    fn mk<X>(self) -> Pr<A, X>\n",
    "}\n",
    "fn fst<A>(p: Pr<A, u8>) -> A { match p { Pr.P(a, b) => a } }\n",
    "fn f<T, M: Mk<i64?>>(m: M, b: Bx<i64?>, a: Bx<[i64?]>, c: Bx<T?>, p: Pr<i64, u8?>, o: i64?) {\n",
);

/// The line of the statement of `receiver_optional_program`: the line after the head.
const RECEIVER_OPTIONAL_LINE: usize = 19;

fn receiver_optional_program(stmt: &str) -> String {
    program_in(RECEIVER_OPTIONAL_HEAD, stmt, "}\nfn main() {}\n")
}

/// GIVEN a generic call whose argument is a method call that waits for its type
/// AND whose declared type holds no optional
/// AND whose receiver gives an optional to a parameter of the method's owner
/// (`b: Bx<i64?>` for `Pr<T, X>`, or a bound `M: Mk<i64?>` for `Pr<A, X>`)
/// WHEN the call has an optional context: a written type or a hint of `??`
/// THEN the call binds the whole optional, and the program has no error
/// AND a context of another payload type keeps its error
/// AND a context with one optional more takes the call's value, which converts to it
/// AND a call whose type does not hold the receiver's optional binds the payload
#[test]
fn waiting_method_should_bind_the_whole_optional_when_its_receiver_gives_one() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "w1",
            receiver_optional_program("let x: i64? = fst(b.mkp())"),
            vec![],
        ),
        (
            "w2",
            receiver_optional_program("let x: i64? = o ?? fst(b.mkp())"),
            vec![],
        ),
        (
            "w3",
            receiver_optional_program("let x: i64? = if o == None { o } else { fst(b.mkp()) }"),
            vec![],
        ),
        (
            "w4",
            receiver_optional_program("let x: i64? = fst(first(b.mkl()))"),
            vec![],
        ),
        (
            "w5",
            receiver_optional_program("let x: i64? = fst(a.mka())"),
            vec![],
        ),
        (
            "w6",
            receiver_optional_program("let x: i64? = fst(m.mk())"),
            vec![],
        ),
        (
            "w7",
            receiver_optional_program("let y: T? = fst(c.mkp())"),
            vec![],
        ),
        // The call's type `Pr<i64?, X>` has an optional, and so binds `i64?`, not `u8?`.
        (
            "g1",
            receiver_optional_program("let x: u8? = fst(b.mkp())"),
            vec![(Code::Mismatch, (RECEIVER_OPTIONAL_LINE, 22))],
        ),
        // The receiver holds an optional, but the call's type `Pr<i64, X>` does not: the call
        // binds the payload. This row fails a fix that asks only about the receiver.
        (
            "g2",
            receiver_optional_program("let x: i64? = fst(p.mkb())"),
            vec![],
        ),
        // One more optional in the context than in the call's type: the call's value `i64?`
        // converts to `i64??`, as the value of `fst(mkp(b))` does with a function `mkp`.
        (
            "g3",
            receiver_optional_program("let x: i64?? = fst(b.mkp())"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

const ALIAS_VARIANT_HEAD: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "enum Bx<T> { B(v: T); E }\n",
    "type BE<X> = Bx<X?>\n",
    "enum Pr<A, B> { P(a: A, b: B) }\n",
    "type PO<X> = Pr<X?, X?>\n",
    "type BP<Y> = Pr<i64?, Y>\n",
    "type BL<X> = Bx<[X?]>\n",
    "fn unb<T>(b: Bx<T>) -> T { match b { Bx.B(v) => v; Bx.E => unb(b) } }\n",
    "fn snd<A, B>(p: Pr<A, B>) -> B { match p { Pr.P(a, b) => b } }\n",
    "fn main() {\n",
    "    let o: u8? = None\n",
);

fn alias_variant_program(stmt: &str) -> String {
    program_in(ALIAS_VARIANT_HEAD, stmt, "}\n")
}

/// GIVEN a generic call whose argument is a variant of an enum that waits for its type
/// AND whose alias gives the enum an optional (`type BE<X> = Bx<X?>`, `type PO<X> = Pr<X?, X?>`)
/// WHEN the call has an optional context: a written type or a hint of `??`
/// THEN the call binds the whole optional, and the program has no error
#[test]
fn waiting_variant_should_bind_the_whole_optional_when_its_alias_holds_one() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "v1",
            alias_variant_program("let x: i64? = unb(BE.B(v: None))"),
            vec![],
        ),
        (
            "v2",
            alias_variant_program("let x: u8? = unb(BE.B(v: None))"),
            vec![],
        ),
        (
            "v3",
            alias_variant_program("let x: i64? = unb(BE.E)"),
            vec![],
        ),
        (
            "v4",
            alias_variant_program("let y: u8? = o ?? unb(BE.B(v: None))"),
            vec![],
        ),
        (
            "v5",
            alias_variant_program("let x: i64? = first([unb(BE.B(v: None))])"),
            vec![],
        ),
        (
            "v6",
            alias_variant_program("let x: i64? = unb(first([BE.B(v: None)]))"),
            vec![],
        ),
        (
            "v7",
            alias_variant_program("let x: i64? = snd(PO.P(a: None, b: None))"),
            vec![],
        ),
        (
            "v8",
            alias_variant_program("let x: i64? = unb(first([BE.E]))"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call with a variant through an alias that holds an optional
/// WHEN the optional is not at the place that the call binds, or the alias holds an array of it
/// THEN the report is the one that the join of the call gives: one wrap at most through the call
///   (S25), so the literal `5` does not take the two wraps of `i64??`
#[test]
fn waiting_variant_should_keep_its_report_when_its_alias_holds_an_unrelated_optional() {
    let rows: Vec<ErrorRow<'_>> = vec![(
        "g1",
        alias_variant_program("let x: i64?? = snd(BP.P(a: None, b: 5))"),
        vec![(Code::Mismatch, (12, 20))],
    )];
    error_rows(&rows);
}

/// GIVEN `unb(BL.B(v: []))` under `[i64?]?`, with `type BL<X> = Bx<[X?]>`, which `main` rejects
///   with a false E0032
/// WHEN the program is checked
/// THEN `T` is `[i64?]`, and the closed result takes one wrap at the top (Q24): no error
#[test]
fn an_alias_variant_call_under_an_optional_should_wrap_its_closed_result_once() {
    // `unb` holds no call of itself here: `call_types` reads the first call of `unb`.
    let src = "enum Bx<T> {\n    B(v: T)\n}\ntype BL<X> = Bx<[X?]>\n\
               fn unb<T>(b: Bx<T>) -> T { match b { Bx.B(v) => v } }\n\
               fn main() {\n    let x: [i64?]? = unb(BL.B(v: []))\n    print(x == None)\n}";
    assert_eq!(call_types(src, "unb"), ["[i64?]", "[i64?]"]);
}

const LITERAL_HEAD: &str = concat!(
    "fn first<T>(xs: [T]) -> T { xs[0] }\n",
    "fn two<T>(a: T, b: T) -> T { b }\n",
    "enum Pr<A, B> { P(a: A, b: B) }\n",
    "fn kp<Y>(y: Y) -> Pr<i64?, Y> { Pr.P(a: None, b: y) }\n",
    "fn snd<A, B>(p: Pr<A, B>) -> B { match p { Pr.P(a, b) => b } }\n",
    "fn kl<Y>(y: Y) -> [Pr<i64?, Y>] { [kp(y)] }\n",
    "fn kv<X>(x: X) -> Pr<X?, X> { Pr.P(a: None, b: x) }\n",
    "fn main() {\n",
);

fn literal_program(stmt: &str) -> String {
    program_in(LITERAL_HEAD, stmt, "}\n")
}

/// GIVEN a generic call of literals, whose declared type holds an optional at a place that its
///   argument does not bind (`-> Pr<i64?, Y>`, `-> [Pr<i64?, Y>]`, `-> Pr<X?, X>`)
/// WHEN an outer call takes it under a context with more optionals
/// THEN the outer call binds the payload of the context, and the program has no error
///
/// The row holds before and after the fix: a call of literals is not a waiting call.
#[test]
fn call_of_literals_should_bind_the_payload_when_its_declared_type_holds_an_unrelated_optional() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "u2",
            literal_program("let p: Pr<i64?, u8>? = first(kl(5))"),
            vec![],
        ),
        (
            "u4",
            literal_program("let x: i64?? = two(snd(kp(5)), None)"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call of literals whose result is `i64`, under `i64??`
/// WHEN the program is checked
/// THEN it reports one E0032, as the value needs two wraps
///
/// Q24: a closed call's result wraps at most once at its top, and each member of an open call
/// wraps at most once. The closed form gives `i64`, which needs two wraps; the open form needs two
/// wraps of `5`. Both rows are valid on `main`, as `let s: u8?? = id(1)` is (S25).
#[test]
fn call_of_literals_under_two_more_optionals_should_report_the_second_wrap() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "u1",
            literal_program("let x: i64?? = snd(kp(5))"),
            vec![(Code::Mismatch, (9, 20))],
        ),
        (
            "u3",
            literal_program("let x: i64?? = snd(kv(5))"),
            vec![(Code::Mismatch, (9, 20))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call that makes an error before and after the fix, with a waiting argument
/// WHEN the argument holds an optional, or the written type has two layers, or no layer binds
/// THEN the report is the one that the base gave
#[test]
fn waiting_argument_should_keep_its_report_before_and_after() {
    use Code::{Mismatch, NotConform};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n428_4",
            wait_program("let x: G?? = first([])"),
            vec![(NotConform, (16, 18))],
        ),
        (
            "n428_2",
            wait_program("let x: G?? = make()"),
            vec![(NotConform, (16, 18))],
        ),
        // The array is a member of the call's join (Task 5c): the E0154 of `S = G?` is at the
        // call's head, as for an `if` argument (ADR 0052), and as on main.
        (
            "n428_5",
            wait_program("let x: G? = first([None])"),
            vec![(NotConform, (16, 17))],
        ),
        (
            "n428_11",
            wait_program("let x: i64?? = k"),
            // The sides of `??` are closed, so they join at its head (ADR 0052).
            vec![(Mismatch, (16, 20)), (Mismatch, (17, 13))],
        ),
        (
            "n428_12",
            wait_program("let x: G?? = g"),
            vec![(Mismatch, (16, 18))],
        ),
        (
            "n428_13",
            wait_program("let x: G?? = id(g)"),
            vec![(Mismatch, (16, 21))],
        ),
        (
            "c1",
            wait_c_program("let x: G? = first([o])"),
            // As `n428_5`.
            vec![(NotConform, (17, 17))],
        ),
        (
            "c2",
            wait_c_program("let x: G? = first([Some(g)])"),
            // As `n428_5`.
            vec![(NotConform, (17, 17))],
        ),
        (
            "c7",
            wait_c_program("let x: G? = pick(make(), o)"),
            vec![(NotConform, (17, 30))],
        ),
        (
            "c12",
            wait_c_program("let x: G?? = pick(make(), o)"),
            vec![(NotConform, (17, 31))],
        ),
        (
            "428 line 12",
            program_in(
                WAIT_REPRO_HEAD,
                "let a = 1\n    let b: G?? = make()",
                "    print(b)\n}\n",
            ),
            vec![(NotConform, (12, 18))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN the hint of `==`, `if` or `??`, or a `mut` argument, that makes a generic call fail
/// WHEN the program is checked
/// THEN the code and the position are those of the base, and only the text changes.
///   An `if` or a `match` whose values do not join reports at its head (ADR 0052). So does an
///   operator whose operands do not join (Task 5d-2).
#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn hint_blame_should_keep_its_code_and_position_before_and_after() {
    use Code::{CoalesceNotOptional, Mismatch};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n499_1",
            blame_program("let x = v == loop { break 1 }"),
            vec![],
        ),
        // valid: the spec gives `pick(a, loop { break 1 })` no error (Generic calls in a join)
        (
            "n499_2",
            blame_program("let x = v == id(loop { break 1 })"),
            vec![],
        ),
        ("n499_3", blame_program("let x = v == id(1)"), vec![]),
        // valid: the spec gives `pick(a, loop { break 1 })` no error (Generic calls in a join)
        (
            "n499_4",
            blame_program("let x: u8? = id(loop { break 1 })"),
            vec![],
        ),
        (
            "n499_5",
            blame_program("let x: u8 = id(loop { break 1 })"),
            vec![],
        ),
        (
            "n499_6",
            blame_program("let x: u8? = first(ys)"),
            vec![(Mismatch, (8, 24))],
        ),
        (
            "n499_7",
            blame_program("let x: u8 = first(ys)"),
            vec![(Mismatch, (8, 23))],
        ),
        // The sides of `==` join, as the branches of n499_10 do: the report is at `==` (ADR 0052).
        (
            "n499_8",
            blame_program("let x = v == first(ys)"),
            vec![(Mismatch, (8, 15))],
        ),
        (
            "n499_9",
            blame_program("let x = first(ys) == v"),
            vec![(Mismatch, (8, 23))],
        ),
        (
            "n499_10",
            blame_program("let x = if c { v } else { first(ys) }"),
            vec![(Mismatch, (8, 13))],
        ),
        // valid: the spec gives `pick(a, loop { break 1 })` no error (Generic calls in a join)
        (
            "n499_11",
            blame_program("let x = if c { v } else { id(loop { break 1 }) }"),
            vec![],
        ),
        // The payload and the default join: the report is at `??`, the operator (ADR 0052).
        (
            "n499_12",
            blame_program("let x = o ?? first(ys)"),
            vec![(Mismatch, (8, 15))],
        ),
        // valid: the spec gives `pick(a, loop { break 1 })` no error (Generic calls in a join)
        (
            "n499_13",
            blame_program("let x = o ?? id(loop { break 1 })"),
            vec![],
        ),
        // The elements join (Task 5c): `u8` and `i64?` conflict, and the report of a join is at
        // its head, `[` (ADR 0052).
        (
            "n499_14",
            blame_program("let x = [v, first(ys)]"),
            vec![(Mismatch, (8, 13))],
        ),
        (
            "n499_15",
            blame_program("let x = v + first(ys)"),
            vec![(Mismatch, (8, 15))],
        ),
        (
            "n499_16",
            blame_program("let x = if c { v } else { first([None]) }"),
            vec![],
        ),
        (
            "n499_17",
            blame_program("let x = if c { o } else { first(ys) }"),
            vec![(Mismatch, (8, 13))],
        ),
        (
            "b2",
            blame_b_program("let x = v < first(ys)"),
            vec![(Mismatch, (10, 15))],
        ),
        (
            "b3",
            blame_b_program("let x = v >= first(ys)"),
            vec![(Mismatch, (10, 15))],
        ),
        (
            "b7",
            blame_b_program("let x = v < id(loop { break 1 })"),
            vec![],
        ),
        (
            "b17",
            blame_b_program("let x: i64? = if c { q } else { v }"),
            vec![(Mismatch, (10, 37))],
        ),
        (
            "b18",
            blame_b_program("let x = if c { q } else if c { v } else { q }"),
            vec![(Mismatch, (10, 13))],
        ),
        ("b23", blame_b_program("let x = v == first([1, 2])"), vec![]),
        (
            "b26",
            blame_b_program("let x = q == id(v) ?? q"),
            vec![(CoalesceNotOptional, (10, 18))],
        ),
        ("499", REPRO_499.to_string(), vec![(Mismatch, (7, 13))]),
        ("499if", REPRO_499_IF.to_string(), vec![(Mismatch, (6, 11))]),
        ("499q", REPRO_499_Q.to_string(), vec![(Mismatch, (5, 13))]),
        // The sides join before the call binds `T`, so the join reports at `==`. It does not
        // report the `mut` argument against a `T` that the other side gave.
        (
            "499mut",
            REPRO_499_MUT.to_string(),
            vec![(Mismatch, (5, 13))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN the hint of `==`, `if`, `match` or `??` on a value that does not fit it
/// WHEN the program is checked
/// THEN the code and the position are those of the base, and only the text changes.
///   An `if`, a `match` or a `loop` whose values do not join reports at its head (ADR 0052). A
///   nested join reports at the head of the outer one. So does an operator whose operands do not
///   join (Task 5d-2).
#[test]
fn hint_report_should_keep_its_code_and_position_before_and_after() {
    use Code::{BlockAsStatement, Mismatch};
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "n538_1",
            report_program("let x = if c == 1 { q } else { loop { break v } }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_2",
            report_program("let x = if c == 1 { q } else { v }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_3",
            report_program("let x = if c == 1 { q } else { { v } }"),
            vec![(BlockAsStatement, (7, 36))],
        ),
        (
            "n538_4",
            report_program("let x = if c == 1 { q } else { if c == 2 { v } else { q } }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_5",
            report_program("let x = match c { 1 => q; _ => loop { break v } }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_6",
            report_program(
                "let x = if c == 1 { q } else { loop { if c == 2 { break q }; break v } }",
            ),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_7",
            report_program("let x = q == loop { break v }"),
            vec![(Mismatch, (7, 15))],
        ),
        (
            "n538_8",
            report_program("let x = o ?? loop { break v }"),
            vec![(Mismatch, (7, 15))],
        ),
        // The `break` value is a member of the array's join: the E0032 is at the array's head.
        (
            "n538_9",
            report_program("let x = [q, loop { break v }]"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_10",
            report_program("let x = loop { if c == 1 { break q }; break loop { break v } }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_11",
            report_program("let x = if c == 1 { o } else { loop { break v } }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "n538_12",
            report_program("let x = if c == 1 { q } else { id(v) }"),
            vec![(Mismatch, (7, 13))],
        ),
        (
            "b10",
            blame_b_program("let x = q < loop { break v }"),
            vec![(Mismatch, (10, 15))],
        ),
        (
            "b12",
            blame_b_program("let x = q < id(v)"),
            vec![(Mismatch, (10, 15))],
        ),
        (
            "b13",
            blame_b_program("let x: i64? = v"),
            vec![(Mismatch, (10, 19))],
        ),
        (
            "b14",
            blame_b_program("let x: i64? = loop { break v }"),
            vec![(Mismatch, (10, 19))],
        ),
        (
            "b16",
            blame_b_program("let x: i64?? = id(v)"),
            vec![(Mismatch, (10, 23))],
        ),
        // valid: the spec gives `pick(a, loop { break 1 })` no error (Generic calls in a join)
        ("538a", REPRO_538_A.to_string(), vec![]),
        ("538b", REPRO_538_B.to_string(), vec![(Mismatch, (5, 13))]),
    ];
    error_rows(&rows);
}

/// GIVEN a callee type parameter that stays unbound where a diagnostic prints a type
/// AND a type parameter of the caller in the same place
/// WHEN the program is checked
/// THEN each error has the code and the place that it had before the printed type changed. The
///   text is pinned by the fixture `E0032-callee-parameter-hole`. This test holds before and
///   after the fix.
#[test]
fn a_callee_parameter_printed_as_a_hole_should_report_the_code_and_place_it_did_before() {
    use Code::Mismatch;
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "405a1e",
            "enum Two<A, B> { P(a: A, b: B) }\nfn mkp<X>() -> Two<X, bool>? { None }\nfn f<X>() -> X? { mkp() }\nfn main() {}"
                .to_string(),
            vec![(Mismatch, (3, 19))],
        ),
        (
            "405a2",
            "fn none<X>() -> X? { None }\nfn f<T>() -> [T] { none() }\nfn main() {}".to_string(),
            vec![(Mismatch, (2, 20))],
        ),
        (
            "405a3",
            "fn take<T>(xs: [T]) -> i64 { 0 }\nfn main() { print(take(Err(\"x\"))) }".to_string(),
            vec![(Mismatch, (2, 24))],
        ),
        (
            "405a4",
            "fn id<T>(x: T) -> T { x }\nfn h<U>(a: U, b: [[U]]) {}\nfn main() { h(5, id([true])) }"
                .to_string(),
            vec![(Mismatch, (3, 18))],
        ),
        (
            "405a5",
            "fn id<T>(x: T) -> T { x }\nfn g<U>(a: U, b: [U]?) {}\nfn main() { g(5, id(true)) }"
                .to_string(),
            vec![(Mismatch, (3, 18))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN an ordering (`<`, `<=`, `>` or `>=`) of a type parameter and a value of another type
/// WHEN the program is checked
/// THEN the error is E0047 (`CannotCompare`), in every order of the operands. It is at the start of
///   the first of the two operands that cannot be compared. A chain gives one error
#[test]
fn an_ordering_with_a_type_parameter_should_report_that_the_operands_cannot_be_compared() {
    // (the row, the function, the place of its one error)
    let rows: &[(&str, &str, (usize, usize))] = &[
        ("512 f", "fn f<T: Ord>(a: T) -> bool { 5 < a }", (1, 30)),
        ("512 g", "fn g<T: Ord>(a: T) -> bool { a < 5 }", (1, 30)),
        ("n512_21", "fn f<T>(a: T) -> bool { 5 < a }", (1, 25)),
        (
            "n512_22",
            "fn f<T: Ord>(a: T) -> bool { 0 <= a < 5 }",
            (1, 30),
        ),
        (
            "n512_23",
            "fn f<T: Ord, U: Ord>(a: T, b: U) -> bool { a < b }",
            (1, 44),
        ),
        (
            "n512_25",
            "fn f<T: Ord>(a: T, b: i64) -> bool { a < b }",
            (1, 38),
        ),
        (
            "n512_26",
            "fn f<T: Ord>(a: T) -> bool { a < \"s\" }",
            (1, 30),
        ),
        (
            "n512_27",
            "fn f<T: Ord>(a: T, b: u8) -> bool { b < a }",
            (1, 37),
        ),
        ("n512_5", "fn f<T: Ord>(a: T) -> bool { true < a }", (1, 30)),
        (
            "n512_6",
            "fn f<T: Ord>(a: T, b: i64) -> bool { b < a }",
            (1, 38),
        ),
        ("greater", "fn f<T: Ord>(a: T) -> bool { a > 5 }", (1, 30)),
        (
            "at least, literal first",
            "fn f<T: Ord>(a: T) -> bool { 5 >= a }",
            (1, 30),
        ),
        ("a float", "fn f<T: Ord>(a: T) -> bool { a < 1.5 }", (1, 30)),
        ("a char", "fn f<T: Ord>(a: T) -> bool { a < 'c' }", (1, 30)),
        ("a bool", "fn f<T: Ord>(a: T) -> bool { a < true }", (1, 30)),
        (
            "an array of parameters",
            "fn f<T: Ord>(a: [T]) -> bool { 5 < a }",
            (1, 32),
        ),
        (
            "an optional parameter",
            "fn f<T: Ord>(a: T?) -> bool { a < 5 }",
            (1, 31),
        ),
        (
            "an array of a literal",
            "fn f<T: Ord>(a: T) -> bool { [5] < a }",
            (1, 30),
        ),
        (
            "a chain that ends with a literal",
            "fn f<T: Ord>(a: T, b: T) -> bool { a < b < 5 }",
            (1, 36),
        ),
        (
            "a chain of literals before a parameter",
            "fn f<T: Ord>(a: T) -> bool { 5 < 6 < a }",
            (1, 30),
        ),
    ];
    let mut rows: Vec<ErrorRow<'_>> = rows
        .iter()
        .map(|&(name, function, place)| {
            let src = format!("{function}\nfn main() {{}}");
            (name, src, vec![(Code::CannotCompare, place)])
        })
        .collect();
    // A generic call of a literal is checked alone: the base gave E0032 at 2:37.
    rows.push((
        "a generic call of a literal",
        "fn id<X>(x: X) -> X { x }\nfn f<T: Ord>(a: T) -> bool { a < id(5) }\nfn main() {}"
            .to_string(),
        vec![(Code::CannotCompare, (2, 30))],
    ));
    // The two functions together, as the issue gave them.
    let both = "fn f<T: Ord>(a: T) -> bool { 5 < a }\nfn g<T: Ord>(a: T) -> bool { a < 5 }\nfn main() {\n    print(f(1))\n    print(g(1))\n}";
    rows.push((
        "512",
        both.to_string(),
        vec![
            (Code::CannotCompare, (1, 30)),
            (Code::CannotCompare, (2, 30)),
        ],
    ));
    error_rows(&rows);
}

/// GIVEN comparisons that the ordering rule for type parameters leaves as they were: an equality
///   of a parameter, an ordering with no parameter, and an operand whose type waits
/// WHEN the program is checked
/// THEN each report has the code that it had before the rule. The operands are members of one
///   join (Task 5d-2), so a conflict of two types reports at the operator. An array beside a
///   type parameter is E0047, as `5 < a` is.
#[test]
fn comparisons_that_the_ordering_rule_leaves_should_keep_their_code() {
    use Code::{CannotCompare, Mismatch, NoOperator, ParamLacks};
    let mk = "fn mk<X>() -> [X] { [] }\n";
    let row = |name, program: &str, wanted: Vec<Wanted>| -> ErrorRow<'_> {
        (name, format!("{program}\nfn main() {{}}"), wanted)
    };
    let rows = vec![
        row(
            "n512_4",
            "fn f<T: Ord>(a: T) -> bool { 5 == a }",
            vec![(CannotCompare, (1, 30))],
        ),
        row(
            "n512_24",
            "fn f<T: Ord>(a: T) -> bool { a < Some(a) }",
            vec![(NoOperator, (1, 34))],
        ),
        row(
            "n512_7",
            "fn f<T: Ord>(a: T) -> bool { 5 + a < 3 }",
            vec![(ParamLacks, (1, 34))],
        ),
        row(
            "n512_1",
            "fn f(s: string) -> bool { 5 < s }",
            vec![(Mismatch, (1, 29))],
        ),
        row(
            "n512_2",
            "fn f(s: string) -> bool { s < 5 }",
            vec![(Mismatch, (1, 29))],
        ),
        row(
            "n512_3",
            "fn f(s: string) -> bool { 5 == s }",
            vec![(CannotCompare, (1, 27))],
        ),
        row(
            "n512_8",
            "fn f(s: string) -> bool { 'a' < s }",
            vec![(Mismatch, (1, 31))],
        ),
        row(
            "n512_9",
            &format!("{mk}fn f() -> bool {{ mk() == 5 }}"),
            vec![(CannotCompare, (2, 18))],
        ),
        row(
            "n512_10",
            &format!("{mk}fn f() -> bool {{ 5 < mk() }}"),
            vec![(Mismatch, (2, 20))],
        ),
        row(
            "n512_11",
            "fn mk<X>() -> X { panic(\"x\") }\nfn f() -> bool { mk() < 5 }",
            vec![],
        ),
        row(
            "a waiting generic operand does not lead",
            &format!("{mk}fn f<T: Ord>(a: T) -> bool {{ a < mk() }}"),
            vec![(CannotCompare, (2, 30))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call whose result cannot meet a known type, with no argument to decide `X`
/// WHEN the call is checked under a written type, as an argument and in a comparison
/// THEN the code that uses the value reports the mismatch, as for a callee that is not generic,
/// and the call reports no E0050.
#[test]
fn an_open_call_against_a_known_type_should_report_the_mismatch_not_its_parameter() {
    let src = "struct Box<A, B> {\n    a: A\n    b: B\n}\n\
               fn mk2<X>() -> Box<X, bool> { panic(\"no\") }\n\
               fn fi(_x: i64) -> i64 { 0 }\n\
               fn main() {\n    let x: i64 = mk2()\n    print(fi(mk2()))\n    \
               print(1 == mk2())\n    print(x)\n}";
    codes(
        src,
        &[
            (Code::Mismatch, (8, 18)),
            (Code::Mismatch, (9, 14)),
            (Code::CannotCompare, (10, 11)),
        ],
    );
}

/// GIVEN a safe call whose optional value meets a context
/// WHEN the context is optional, its payload enters the early join; when plain, nothing meets it
/// THEN E0032 reports the call head (`col 5`) for the early join, and the safe call for the plain
/// context.
#[test]
fn a_safe_call_against_a_known_context_should_report_the_mismatch() {
    let src = "enum Two<A, B> {\n    P(A, B)\n}\n\
               struct D {\n    fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") }\n    \
               fn make<E>(self) -> Two<E, string> { panic(\"e\") }\n}\n\
               fn h<U, V>(a: U, b: Two<U, V>?) {}\n\
               fn f<T>(r: Two<T, string>) {}\n\
               fn main() {\n    let d: D? = D()\n    h(true, d?.m2(\"s\"))\n    f(d?.make())\n}";
    codes(src, &[(Code::Mismatch, (12, 5)), (Code::Mismatch, (13, 7))]);
}

/// GIVEN a generic call whose parameter or result type is not found, or whose other type
/// parameter is a built-in name
/// WHEN nothing decides a type parameter of the call
/// THEN the unknown type alone is reported, and the parameter that is not reported is still E0050.
#[test]
fn a_true_error_of_a_signature_should_decide_the_cannot_infer_of_a_call() {
    codes(
        "fn f<T>(x: Nope<T>) -> T { panic(\"x\") }\nfn main() {\n    let y = f(1)\n}",
        &[(Code::UnknownType, (1, 12))],
    );
    codes(
        "fn f<i64, T>() -> [T] { [] }\nfn main() {\n    print(f().len())\n}",
        &[(Code::BuiltInName, (1, 6)), (Code::CannotInfer, (3, 11))],
    );
}

/// GIVEN a generic call that returns `unit`
/// WHEN it is the argument of a generic parameter that is not a bare type parameter
/// THEN it is no value (E0043), as for a callee that is not generic.
#[test]
fn a_unit_argument_of_a_generic_place_should_report_no_value() {
    with_prelude();
    let src = "fn mk<E>(x: E?) {}\nfn f<T>(r: [T]) {}\nfn main() {\n    f(mk(Some(1)))\n}";
    codes(src, &[(Code::NoValue, (4, 7))]);
}

/// The declarations of the tests below: a safe method call whose `F` only a context decides.
const WAITING_SAFE_DECLS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
    struct D {\n    n: i64\n}\n\
    extend D {\n    fn m2<E, F>(self, x: E) -> Two<E, F> { panic(\"e\") }\n}\n\
    fn id<T>(x: T) -> T { x }\n\
    fn h<U, V>(_a: U, _b: Two<U, V>?) {}\n\
    fn ha<U, V>(_a: U, _b: [Two<U, V>?]) {}\n\
    fn hs<U, V>(_a: U, _b: Two<U, V>??) {}\n";

/// GIVEN a safe generic call inside `id(..)`, an array or `Some(..)`, which is an argument of an
///   outer call
/// AND an earlier argument of the outer call that decides the `U` of the context
/// WHEN the program is checked
/// THEN the outer early join reports E0032 at the outer call head (`col 5`)
#[test]
fn a_waiting_call_inside_a_member_should_take_the_decided_part_of_the_context() {
    with_prelude();
    for (call, at) in [
        ("h(true, id(d?.m2(\"s\")))", 5),
        ("ha(true, [d?.m2(\"s\")])", 5),
        ("hs(true, Some(d?.m2(\"s\")))", 5),
    ] {
        let src =
            format!("{WAITING_SAFE_DECLS}fn main() {{\n    let d: D? = D(n: 1)\n    {call}\n}}");
        let line = WAITING_SAFE_DECLS.lines().count() + 3;
        codes_row(call, &src, &[(Code::Mismatch, (line, at))]);
    }
}

/// GIVEN `Option.Some(None)` as the argument of a generic call with no context
/// WHEN the program is checked
/// THEN it is the same as `Some(None)`: the call cannot infer its parameter
#[test]
fn option_some_of_none_should_leave_the_parameter_uninferred_as_some_does() {
    with_prelude();
    let src = "fn f<T>(x: T?) -> T { panic(\"e\") }\n\
               fn main() {\n    let y = f(Option.Some(None))\n    print(y)\n}";
    codes(src, &[(Code::CannotInfer, (3, 13))]);
}

/// GIVEN a generic call that returns `unit` and gets `None` for its parameter
/// WHEN it is the argument of another generic call
/// THEN its parameter, which no context can reach, cannot be inferred, and the `unit` is no value
#[test]
fn a_member_call_whose_result_does_not_name_its_parameter_should_report_cannot_infer() {
    with_prelude();
    let src = "fn mk<E>(x: E?) {}\nfn f<T>(r: [T]) {}\nfn main() {\n    f(mk(None))\n}";
    codes(src, &[(Code::CannotInfer, (4, 7)), (Code::NoValue, (4, 7))]);
}

/// The control of `a_waiting_call_inside_a_member_should_take_the_decided_part_of_the_context`:
/// the type of a `let` reached the inner call before that fix too, and the fix keeps it.
///
/// GIVEN a generic call inside `id(..)` under a `let` with a written type
/// WHEN the program is checked
/// THEN the written type reaches the inner call and no error is reported
#[test]
fn a_waiting_call_inside_id_should_still_take_the_type_of_the_let() {
    with_prelude();
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
               fn id<T>(x: T) -> T { x }\n\
               fn k2<X>() -> Two<X, bool> { panic(\"e\") }\n\
               fn main() {\n    let x: Two<i64, bool> = id(k2())\n    print(x.a)\n}";
    clean(src);
}

/// The declarations of the bound tests below: an interface, a struct that conforms to it, a generic
/// enum and generic calls that wait for their context.
const BOUND_DECLS: &str = "interface I {\n}\ninterface J {\n}\nstruct W: I {\n}\n\
                           enum Two<A, B> {\n    P(A, B)\n}\n\
                           fn none<T>() -> T? { None }\n\
                           fn arr<X>() -> [X] { panic(\"e\") }\n";

/// GIVEN a generic call whose bound `I` holds for no number type
/// WHEN an integer literal and a call that waits for its context are the arguments for `T`
/// THEN the bound reports at the literal, as `main` does, and no join conflict comes in its place
#[test]
fn a_literal_beside_a_waiting_member_should_break_the_bound() {
    with_prelude();
    let src =
        format!("{BOUND_DECLS}fn h<T: I>(_p: T, _a: T) {{}}\nfn main() {{\n    h(5, arr())\n}}");
    codes(&src, &[(Code::NotConform, (14, 7))]);
}

/// GIVEN a generic call whose parameter `T` has the bounds `I` and `J`
/// WHEN the part of an argument at `T` is `i64`
/// THEN each bound that `i64` breaks reports at that argument, as `main` does
#[test]
fn a_member_that_breaks_two_bounds_should_report_each_bound() {
    with_prelude();
    let src = format!(
        "{BOUND_DECLS}fn h<T: I & J>(_p: Two<T, i64>, _a: T) {{}}\n\
         fn main() {{\n    let n: i64 = 5\n    h(Two.P(n, 7), W())\n}}"
    );
    codes(
        &src,
        &[(Code::NotConform, (15, 7)), (Code::NotConform, (15, 7))],
    );
}

/// GIVEN a generic call whose member breaks the bound of `T`
/// WHEN a call that waits for its context gives the other parameter `U`
/// THEN the bound reports, and `U`, which nothing gives a type, is E0050, as on `main`
#[test]
fn a_waiting_call_after_a_broken_bound_should_report_cannot_infer() {
    with_prelude();
    let src = format!(
        "{BOUND_DECLS}fn h<T: I, U>(_p: Two<T, i64>, _a: U?) {{}}\n\
         fn main() {{\n    let n: i64 = 5\n    h(Two.P(n, 7), none())\n}}"
    );
    codes(
        &src,
        &[(Code::CannotInfer, (15, 5)), (Code::NotConform, (15, 7))],
    );
}

/// GIVEN a generic call whose member breaks the bound of `T`
/// WHEN a plain `None` gives the other parameter `U`
/// THEN only the bound reports: a `None` waits for no context, as on `main`
#[test]
fn a_plain_none_after_a_broken_bound_should_add_no_report() {
    with_prelude();
    let src = format!(
        "{BOUND_DECLS}fn h<T: I, U>(_p: Two<T, i64>, _a: U?) {{}}\n\
         fn main() {{\n    let n: i64 = 5\n    h(Two.P(n, 7), None)\n}}"
    );
    codes(&src, &[(Code::NotConform, (15, 7))]);
}

/// GIVEN a parameter that is an array of an optional of `T`, or an array of arrays of it
/// WHEN an array literal of plain values, or of arrays of `None` and values, is the argument
/// THEN each element wraps into its part and the program checks, as on `main`
/// AND a `[]` beside a `None` still leaves `T` with no type
#[test]
fn an_array_argument_should_wrap_each_element_into_its_optional_part() {
    use Code::CannotInfer;
    check_partial_rows(&[
        ("fn g1<T>(xs: [T?]) {}\n", "g1([1, 2])", &[]),
        ("fn g4<T>(xs: [[T?]]) {}\n", "g4([[None], [1]])", &[]),
        (
            "fn g1<T>(xs: [T?]) {}\n",
            "g1([None, []])",
            &[(CannotInfer, "g1(")],
        ),
    ]);
}

/// Two conformances of `S` that each give a method `name`.
const TWO_NAMES: &str = "interface Label {\n    fn name(self) -> string\n}\n\
                         interface Code {\n    fn name(self) -> i64\n}\n\
                         struct S {\n}\n\
                         extend S: Label {\n    fn name(self) -> string { \"a\" }\n}\n\
                         extend S: Code {\n    fn name(self) -> i64 { 7 }\n}\n";

/// GIVEN a method call that only its context can pick, from two conformances
/// WHEN it is the argument of a bare type parameter that nothing else gives a type
/// THEN the call reports E0050 for that parameter, as on `main`, and not the ambiguous method
/// AND a written type on the `let` picks the method, and the program checks
#[test]
fn a_method_that_waits_at_a_bare_parameter_should_report_cannot_infer() {
    use Code::CannotInfer;
    check_rows_after(
        TWO_NAMES,
        &[
            (
                "",
                "let s = S()\nlet x = id(s.name())",
                &[(CannotInfer, "id(")],
            ),
            ("", "let s = S()\nlet x: string = id(s.name())", &[]),
        ],
    );
}

/// Declarations of the bounds that name another type parameter.
const NAMED_BOUND_DECLS: &str = "interface K<X> {\n}\n\
                                 struct V: K<i64> {\n}\n\
                                 struct Plain {\n}\n";

/// GIVEN `fn h<T: K<U>, U>`, whose bound on `T` names `U`
/// WHEN the arguments give `U` the type `string` and `T` the type `V`, which conforms to `K<i64>`
/// THEN the bound reports E0154 at the argument that holds the member of `T`, as on `main`,
/// and no join conflict
#[test]
fn a_bound_that_names_a_later_parameter_should_be_checked_with_its_type() {
    check_rows_after(
        NAMED_BOUND_DECLS,
        &[(
            "fn h<T: K<U>, U>(_a: T, _b: U, _c: Two<T, U>) {}\n",
            "h(5, \"s\", Two.P(V(), \"t\"))",
            &[(Code::NotConform, "Two.P(")],
        )],
    );
}

/// GIVEN a bound that names a type parameter whose own bound breaks, or a second bound beside it
/// WHEN the member of that parameter breaks its own bound
/// THEN only that bound reports, as on `main`
#[test]
fn a_broken_bound_should_hide_the_bounds_that_name_its_parameter() {
    use Code::NotConform;
    check_rows_after(
        NAMED_BOUND_DECLS,
        &[
            (
                "fn hi<T: I, U: K<T.Item>>(_p: Two<T, U>) {}\n",
                "hi(Two.P(Plain(), V()))",
                &[(NotConform, "Two.P(")],
            ),
            (
                "fn h2<T: I & K<U>, U>(_a: T, _b: U) {}\n",
                "let a = 5\nlet b = \"s\"\nh2(a, b)",
                &[(NotConform, "a, b")],
            ),
        ],
    );
}

/// The declarations of `each_waiting_call_of_a_generic_call_should_report_its_own_mistake`: `g`
/// names `T` in a struct and in a `Result`, and `mk` and `mk2` leave their own parameters to their
/// context. The call is on line 9.
const WAITING_DECLS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
    fn mk<E>() -> Result<i64, E> { Ok(1) }\n\
    fn mk2<X>() -> Two<X, bool> { panic(\"e\") }\n\
    fn g<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn main() {\n    ";

/// GIVEN a generic call whose arguments are generic calls at parameters that are not a bare `T`
/// WHEN an argument does not fit its parameter, or a waiting call keeps its own parameter open
/// THEN each misfit is E0032, and each waiting call reports its own open parameter (E0050), as
///     on `main`
#[test]
fn each_waiting_call_of_a_generic_call_should_report_its_own_mistake() {
    use Code::{CannotInfer, Mismatch};
    with_prelude();
    let rows: [(&str, &[Wanted]); 3] = [
        (
            "print(g(mk2(), mk2()))",
            &[(CannotInfer, (9, 13)), (Mismatch, (9, 20))],
        ),
        (
            "print(g(mk2(), Err(\"e\")))",
            &[(CannotInfer, (9, 13)), (CannotInfer, (9, 20))],
        ),
        (
            "print(g(mk(), mk2()))",
            &[(Mismatch, (9, 13)), (Mismatch, (9, 19))],
        ),
    ];
    for (call, expected) in rows {
        codes_row(call, &format!("{WAITING_DECLS}{call}\n}}"), expected);
    }
}

/// The declarations of `a_bound_with_an_open_number_should_check_the_associated_type_part`: the
/// bound of `S` names `U`, and `P` conforms to `Holds<i64>` with `Item = string`. The call is on
/// line 13.
const OPEN_NUMBER_BOUND_DECLS: &str = "interface Holds<Y> {\n    type Item\n}\n\
    enum Two<A, B> {\n    P(A, B)\n}\n\
    struct P: Holds<i64> {\n    type Item = string\n}\n\
    fn h<S: Holds<U>, U>(_s: S, _p: Two<S.Item, U>) {}\n\
    fn k<S: Holds<U>, U>(_p: Two<S.Item, U>, _s: S) {}\n\
    fn main() {\n    ";

/// GIVEN `fn h<S: Holds<U>, U>(_s: S, _p: Two<S.Item, U>)`, with `U` from an integer literal
/// WHEN the part of the argument at `S.Item` is not the `Item` of `S`
/// THEN the argument is E0032, in either order of the parameters, as on `main`
#[test]
fn a_bound_with_an_open_number_should_check_the_associated_type_part() {
    let rows: [(&str, &[Wanted]); 4] = [
        ("h(P(), Two.P(5, 4))", &[(Code::Mismatch, (13, 12))]),
        ("h(P(), Two.P(true, 4))", &[(Code::Mismatch, (13, 12))]),
        ("k(Two.P(5, 4), P())", &[(Code::Mismatch, (13, 7))]),
        ("h(P(), Two.P(\"s\", 4))", &[]),
    ];
    for (call, expected) in rows {
        codes_row(
            call,
            &format!("{OPEN_NUMBER_BOUND_DECLS}{call}\n}}"),
            expected,
        );
    }
}

/// The declarations of the tests of a bound of an open call. `part` and `whole` are bounded calls,
/// at a part and at the whole place. `eo()` gives an open variable. The bound of the closed `T` of
/// `f` and `g` names an open parameter.
const OPEN_BOUND_DECLS: &str = "interface Seen {\n    fn seen(self) -> i64\n}\n\
    struct Eye: Seen {\n    v: i64\n    fn seen(self) -> i64 { self.v }\n}\n\
    interface K<U> {\n    fn k(self, u: U) -> i64\n}\n\
    struct X: K<i64> {\n    fn k(self, u: i64) -> i64 { u }\n}\n\
    struct Box<U> {\n    v: U\n}\n\
    struct P2<A, B> {\n    a: A\n    b: B\n}\n\
    fn pick<T>(_a: T, b: T) -> T { b }\n\
    fn eo<T>() -> [T?] { [] }\n\
    fn eb<U>() -> Box<U?> { Box(v: None) }\n\
    fn ep<A, B>() -> P2<[A?], [B?]> { P2(a: [], b: []) }\n\
    fn part<T: Seen>(x: T) -> [T] { print(x.seen()); [x] }\n\
    fn whole<T: Seen>(x: T) -> T { print(x.seen()); x }\n\
    fn f<T: K<U>, U>(x: T, u: U) -> Box<U> { print(x.k(u)); Box(v: u) }\n\
    fn g<U, T: K<U>>(u: U, x: T) -> Box<U> { print(x.k(u)); Box(v: u) }\n\
    fn f3<T: K<U>, U>(x: T, u: U) -> P2<[T], [U]> { print(x.k(u)); P2(a: [x], b: [u]) }\n\
    fn main() {\n    ";

/// GIVEN a generic call whose open form can give a bounded parameter a type that breaks its bound
/// WHEN the join around the call gives that type through an open variable
/// AND the variable is from `eo()` or a literal, in each order, or under a required type
/// THEN the broken bound fails the candidate: the join reports (E0032) in each order, and under
/// a required type the member that does not convert reports, as on `main`
/// AND a bound that no member closes reports at its call (E0154)
/// AND the open form does not settle the call with the broken bound
#[test]
fn an_open_call_should_check_each_bound_that_its_open_form_changes() {
    with_prelude();
    let bound = |needle: &'static str| Some((Code::NotConform, needle));
    let join = Some((Code::Mismatch, "pick"));
    let rows: [(&str, Option<(Code, &str)>); 14] = [
        // The bound of an open parameter at a part, with the open variable of `eo()`: the
        // candidate `[Eye?]` breaks `T: Seen`, so it fails, in each order.
        ("print(pick(eo(), part(Eye(v: 1))).len())", join),
        ("print(pick(part(Eye(v: 1)), eo()).len())", join),
        (
            "let x: [Eye?] = pick(eo(), part(Eye(v: 1)))\n    print(x.len())",
            Some((Code::Mismatch, "part(")),
        ),
        // A bound whose subject and interface argument both reopen, and that no member closes.
        ("print(pick(ep(), f3(X(), 3)).a.len())", bound("X()")),
        ("print(pick(f3(X(), 3), ep()).a.len())", bound("X()")),
        // The bound of a closed parameter that names an open one: the open form breaks it, and
        // the closed form reports the join.
        ("print(pick(f(X(), 3), Box<i64?>(v: None)).v ?? 0)", join),
        ("print(pick(Box<i64?>(v: None), f(X(), 3)).v ?? 0)", join),
        ("print(pick(g(3, X()), Box<i64?>(v: None)).v ?? 0)", join),
        ("print(pick(f(X(), 3), Box(v: None)).v ?? 0)", join),
        ("print(pick(f(X(), 3), eb()).v ?? 0)", join),
        ("print(pick(eb(), f(X(), 3)).v ?? 0)", join),
        // The controls: a closed `[Eye?]` and a `Box<i64>`, which the closed form takes.
        (
            "let ys: [Eye?] = []\n    print(pick(ys, part(Eye(v: 1))).len())",
            join,
        ),
        ("print(pick(f(X(), 3), Box<i64>(v: 4)).v)", None),
        ("print(pick(whole(Eye(v: 1)), Eye(v: 2)).v)", None),
    ];
    for (row, expected) in rows {
        let src = format!("{OPEN_BOUND_DECLS}{row}\n}}");
        let found = expected.map(|(code, needle)| (code, in_row(&src, row, needle)));
        codes_row(row, &src, found.as_slice());
    }
}

/// GIVEN a generic call whose bound `T: K<U>` has a closed subject `T`
/// AND an argument of `U` that is still open: an integer literal, a `None` or an empty array
/// WHEN a join around the call gives `U` its type after the call
/// THEN the bound is checked with that type: E0154 when it breaks, as on `main`
/// AND no error when it holds, also when `U` is not `i64`
/// AND when the open form of the call settles, only the open form's types are checked: a broken
/// bound of the open form fails the candidate (E0032 at the join)
#[test]
fn a_bound_should_wait_for_an_interface_argument_that_closes_after_its_subject() {
    with_prelude();
    let bound = Some((Code::NotConform, "X()"));
    let rows: [(&str, Option<(Code, &str)>); 11] = [
        // The literal `3` is `u8` only after the join: `X` is no `K<u8>`.
        ("print(pick(f(X(), 3), Box<u8>(v: 1)).v)", bound),
        ("print(pick(Box<u8>(v: 1), f(X(), 3)).v)", bound),
        ("print(pick(g(3, X()), Box<u8>(v: 1)).v)", bound),
        // A `None` and an empty array get their type from the join too.
        (
            "print(pick(f(X(), None), Box<string?>(v: None)).v ?? \"\")",
            bound,
        ),
        (
            "print(pick(Box<string?>(v: None), f(X(), None)).v ?? \"\")",
            bound,
        ),
        (
            "print(pick(f(X(), []), Box<[string]>(v: [])).v.len())",
            bound,
        ),
        // The controls: the bound holds with the type that the join gives.
        ("print(pick(f(Y(), 3), Box<u8>(v: 1)).v)", None),
        ("print(pick(f(X(), 3), Box<i64>(v: 1)).v)", None),
        // The open form `f<Z, u8?>` settles: the closed form's `Z: K<u8>` is not checked.
        ("print(pick(f(Z(), 3), Box<u8?>(v: None)).v ?? 0)", None),
        ("print(pick(Box<u8?>(v: None), f(Z(), 3)).v ?? 0)", None),
        // The open form `f3<X?, u8?>` breaks its bound: the candidate fails, and the join
        // reports once.
        (
            "print(pick3(ep(), f3(X(), 3), P2<[X?], [u8?]>(a: [], b: [])).a.len())",
            Some((Code::Mismatch, "pick3")),
        ),
    ];
    let more = "struct Y: K<u8> {\n    fn k(self, u: u8) -> i64 { 7 }\n}\n\
        struct Z: K<u8?> {\n    fn k(self, u: u8?) -> i64 { 5 }\n}\n\
        fn pick3<T>(_a: T, _b: T, c: T) -> T { c }\n";
    for (row, expected) in rows {
        let src = format!("{more}{OPEN_BOUND_DECLS}{row}\n}}");
        let found = expected.map(|(code, needle)| (code, in_row(&src, row, needle)));
        codes_row(row, &src, found.as_slice());
    }
}

/// GIVEN a generic call at a bare `T` whose argument is checked late
/// AND the call is a branch beside a sibling, or the right side of a `??`
/// WHEN the call meets the hint of its siblings
/// THEN `T` takes the siblings' type, not that type with the `?` that the hint adds
/// AND the value is not optional, as on `main`
#[test]
fn a_late_argument_under_a_hint_should_meet_the_siblings_without_the_added_optional() {
    let decls = "fn id<T>(x: T) -> T { x }\nfn last<T>(xs: [T]) -> T { xs[0] }\nfn main() {\n    \
        let c = [1].len() == 2\n    let k = [1].len()\n    let s = \"b\"\n    \
        let mi: i64? = Some(3)\n    let o: [i64?]? = None\n    let oi: i64? = None\n    ";
    let never = |line| vec![(Code::NeverNone, (line, 11))];
    let rows: [(&str, &str, Vec<Wanted>); 9] = [
        // A late argument of a type of its own that can be optional takes the hint's `?`.
        (
            "coalesce-if-none",
            "let x = oi ?? id(if c { k } else { None })\n    print(x ?? 0)",
            vec![],
        ),
        (
            "if-int",
            "let x = if c { 1 } else { id(2 * 3) }\n    print(x + 1)",
            vec![],
        ),
        (
            "if-str",
            "let x = if c { s } else { id(\"a\" + s) }\n    print(x.len())",
            vec![],
        ),
        (
            "if-arr",
            "let x = if c { [mi] } else { id([1]) }\n    print(x == None)",
            never(11),
        ),
        (
            "match-int",
            "let x = match k { 1 => 1; _ => id(2 * 3) }\n    print(x + 1)",
            vec![],
        ),
        (
            "match-arr",
            "let x = match k { 1 => [mi]; _ => id([1]) }\n    print(x == None)",
            never(11),
        ),
        (
            "coalesce",
            "let x = o ?? id([1])\n    print(x.len())",
            vec![],
        ),
        (
            "coalesce-last",
            "let x = oi ?? last([1, 2])\n    print(x + 1)",
            vec![],
        ),
        (
            "if-last",
            "let x = if c { [mi] } else { last([[1], [2]]) }\n    print(x == None)",
            never(11),
        ),
    ];
    let rows: Vec<ErrorRow<'_>> = (rows.into_iter())
        .map(|(name, row, wanted)| (name, format!("{decls}{row}\n}}"), wanted))
        .collect();
    error_rows(&rows);
}

/// GIVEN a generic call with a method call or a block at a place of `T`
/// WHEN the call joins its arguments
/// THEN the method call and the block's value are members of the join, as a local is
/// AND a mismatch names the argument that gives `T` its type, with the conversion fix
#[test]
fn a_method_call_and_a_block_should_be_members_of_the_join_of_a_call() {
    let decls = "struct B {\n    k: i64\n    fn get<T>(self, x: T) -> T { x }\n    \
        fn some<T>(self, x: T) -> T? { print(self.k); Some(x) }\n}\n\
        fn pick<T>(a: T, _b: T) -> T { a }\nfn max<T>(a: T, _b: T) -> T { a }\nfn main() {\n    \
        let b: B? = Some(B(k: 1))\n    let p = B(k: 2)\n    let xs: [u8] = [1]\n    \
        let n: u8 = 3\n    let s = \"abc\"\n    ";
    let clean_rows = ["let x: i64? = pick(1, { Some(2) })\n    print(x ?? 0)"];
    let rows: Vec<ErrorRow<'_>> = (clean_rows.iter())
        .map(|&row| (row, format!("{decls}{row}\n}}"), vec![]))
        .collect();
    error_rows(&rows);
    // The join report of two members, as for `max(k, n)` with two locals: the label names the
    // argument that gives `T` its type, and the fix converts the other one.
    let src = format!("{decls}print(max(xs.len(), n))\n}}");
    let ds = found(&src);
    assert_eq!(
        ds,
        [(Code::Mismatch, (14, 11), vec![(14, 15), (14, 25)])],
        "{ds:?}"
    );
    let (_, diagnostics) = checked(&src);
    assert!(
        diagnostics[0].fixes().is_empty(),
        "the report should have no autofix under ADR 0054"
    );
    let src = format!("{decls}print(max(n, s.len()))\n}}");
    let ds = found(&src);
    assert_eq!(
        ds,
        [(Code::Mismatch, (14, 11), vec![(14, 15), (14, 18)])],
        "{ds:?}"
    );
}

/// GIVEN an inner call at a place of an outer call that names two of its type parameters
/// WHEN the inner call is the argument itself, or the operand of one or two `dbg` calls
/// THEN the inner call stays closed in each form (Q28), and each form gives the same reports
#[test]
fn an_inner_call_through_dbg_should_stay_closed_at_a_place_of_two_parameters() {
    let decls = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        fn pair<A, B>(a: A, b: B) -> Two<A, B> { Two(a: a, b: b) }\n\
        fn outer<T, U>(p: Two<T, U>, _a: T, _b: U) -> Two<T, U> { p }\n\
        fn main() {\n    let a: i64? = None\n    let b: bool? = None\n    ";
    let join = vec![(Code::Mismatch, (10, 13)), (Code::Mismatch, (10, 13))];
    let rows: Vec<ErrorRow<'_>> = [
        "let t = outer(pair(1, true), a, b)",
        "let t = outer(dbg(pair(1, true)), a, b)",
        "let t = outer(dbg(dbg(pair(1, true))), a, b)",
    ]
    .into_iter()
    .map(|row| {
        (
            row,
            format!("{decls}{row}\n    print(t.a ?? 0)\n}}"),
            join.clone(),
        )
    })
    .collect();
    error_rows(&rows);
}

/// `g(mut b?.cells)`, where nothing but the place binds the `T` of `g`.
const CHAIN_UNBOUND: &str = "struct Board {\n    cells: [i64]\n}\nfn g<T>(mut x: T) {\n    \
    let y = x\n    x = y\n}\nfn main() {\n    let mut b: Board? = Board(cells: [1])\n    \
    g(mut b?.cells)\n    print(b == None)\n}";

/// GIVEN a generic call with a `mut` argument whose type cannot be the parameter's type
/// WHEN the call is under a typed `let`, or nothing else binds the parameter
/// THEN the `mut` check reports first (E0170), at the argument, as on `main`
/// AND no report of the result or of an unbound parameter follows
#[test]
fn a_mut_argument_should_be_checked_before_the_result_of_its_call() {
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "typed let",
            "fn first<T>(mut xs: [T]) -> T { xs = xs; xs[0] }\nfn main() {\n    \
                let mut names = [\"a\"]\n    let x: i64 = first(mut names)\n    print(x)\n}"
                .to_owned(),
            vec![(Code::MutArgumentType, (4, 28))],
        ),
        (
            "unbound chain",
            CHAIN_UNBOUND.to_owned(),
            vec![(Code::MutArgumentType, (10, 11))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN a generic call under a required type, with one argument that the type does not take
/// and one open argument (`None`) that it takes
/// WHEN the call checks its members against the required type
/// THEN the report names the argument that fails, as on `main`, not the whole call
#[test]
fn a_required_type_should_name_the_argument_that_fails_beside_an_open_one() {
    let decls = "fn pair<T>(a: T, b: T) -> [T] { [a, b] }\nfn main() {\n    let s = \"x\"\n    ";
    let rows: Vec<ErrorRow<'_>> = [
        ("let a: [i64?] = pair(s, None)", (4, 26)),
        ("let a: [i64?] = pair(None, s)", (4, 32)),
    ]
    .into_iter()
    .map(|(row, at)| {
        let src = format!("{decls}{row}\n    print(a.len())\n}}");
        (row, src, vec![(Code::Mismatch, at)])
    })
    .collect();
    error_rows(&rows);
}

/// The rows of a join test: each statement goes into `main` after `decls`, with the errors
/// that it gives as `(code, needle)`, each found in the statement.
fn join_rows(decls: &str, rows: &[(&str, &[(Code, &str)])]) {
    let rows: Vec<ErrorRow<'_>> = (rows.iter())
        .map(|&(row, wanted)| {
            let src = format!("{decls}{row}\n}}");
            let wanted = (wanted.iter())
                .map(|&(code, needle)| (code, in_row(&src, row, needle)))
                .collect();
            (row, src, wanted)
        })
        .collect();
    error_rows(&rows);
}

/// GIVEN a generic call with a `mut` argument at a place of `T`, under a required type
/// WHEN the `mut` argument does not have the type that the required type gives `T`
/// THEN the `mut` argument is no member of the join: `T` takes the required type, and the
///   `mut` argument is E0170 only, as on `main`
/// AND another argument that does not fit `T` keeps its own E0032, as on `main`
#[test]
fn a_mut_argument_should_not_decide_its_parameter_under_a_required_type() {
    let decls = "fn put<T>(mut xs: [T], x: T) -> T {\n    xs = [x]\n    xs[0]\n}\n\
        fn pick<T>(a: T, _b: T) -> T { a }\n\
        fn main() {\n    let mut names = [\"a\"]\n    ";
    let e170 = Code::MutArgumentType;
    join_rows(
        decls,
        &[
            (
                "let x: i64 = put(mut names, 1)\n    print(x)",
                &[(e170, "names")],
            ),
            (
                "let x: i64 = put(mut names, \"s\")\n    print(x)",
                &[(e170, "names"), (Code::Mismatch, "\"s\"")],
            ),
            (
                "let x: i64? = put(mut names, 1)\n    print(x ?? 0)",
                &[(e170, "names")],
            ),
            // The controls: the `mut` argument fits, and a call with no required type.
            ("let x: string = put(mut names, \"s\")\n    print(x)", &[]),
            (
                "let x = pick(1, put(mut names, 2))\n    print(x)",
                &[(Code::Mismatch, "2")],
            ),
        ],
    );
}

/// GIVEN a generic method call with arguments, plain or after `?.`, as a member of the join of
/// a generic call
/// WHEN the join takes a candidate
/// THEN the method's type parameter takes its part of the candidate, as a plain generic call
///   does: the programs that `main` accepts are valid
/// AND a member that does not fit keeps its E0032
/// AND with a second method of the same name that takes `mut self`, the literal keeps its
///   default type, as on `main`
#[test]
fn a_generic_method_call_with_arguments_should_take_part_in_the_join() {
    let decls = "struct B {\n    k: i64\n    fn get<T>(self, x: T) -> T { x }\n}\n\
        fn pick<T>(a: T, _b: T) -> T { a }\n\
        fn main() {\n    let b: B? = Some(B(k: 1))\n    let bx = B(k: 2)\n    ";
    join_rows(
        decls,
        &[
            ("let x: i64? = pick(1, b?.get(1))\n    print(x ?? 0)", &[]),
            ("let x: i64? = pick(b?.get(1), 1)\n    print(x ?? 0)", &[]),
            ("let x = pick(1, b?.get(1))\n    print(x ?? 0)", &[]),
            (
                "let x: i64? = pick(1, bx.get(Some(2)))\n    print(x ?? 0)",
                &[],
            ),
            (
                "let x: u8? = pick(bx.get(1), 2)\n    print(x ?? 0)\n    print(b?.k ?? 0)",
                &[],
            ),
            (
                "let x: u8 = pick(bx.get(1), \"s\")\n    print(x)\n    print(b?.k ?? 0)",
                &[(Code::Mismatch, "\"s\"")],
            ),
        ],
    );
    let decls = "struct Bx {\n    v: i64\n    fn m<U>(self, u: U) -> U { u }\n}\n\
        struct A {\n    n: i64\n    fn m(mut self) { self.n = 1 }\n}\n\
        fn id<T>(t: T) -> T { t }\n\
        fn main() {\n    let b = Bx(v: 1)\n    ";
    join_rows(
        decls,
        &[(
            "let u: u8 = id(b.m(1))\n    print(u)",
            &[(Code::Mismatch, "b.m(1)")],
        )],
    );
}

/// GIVEN a block with statements before its value, as a member of the join of a generic call
/// WHEN the join takes a candidate
/// THEN the block's value takes the candidate, as a block with no statements does: the
///   programs that `main` accepts are valid
/// AND a block whose value is `never` gives E0138, as on `main`
#[test]
fn a_block_with_statements_should_take_part_in_the_join() {
    let decls = "fn pick<T>(a: T, _b: T) -> T { a }\nfn id<T>(x: T) -> T { x }\n\
        fn main() {\n    let c = [1].len() == 1\n    ";
    join_rows(
        decls,
        &[
            (
                "let x: i64? = pick(1, { let y = 2; Some(y) })\n    print(x ?? 0)\n    print(c)",
                &[],
            ),
            (
                "let x: i64? = pick({ let y = 2; Some(y) }, 1)\n    print(x ?? 0)\n    print(c)",
                &[],
            ),
            (
                "let x = pick(1, { let y = 2; Some(y) })\n    print(x ?? 0)\n    print(c)",
                &[],
            ),
            (
                "let x = id({ if c { break }; return 1 })",
                &[
                    (Code::TypeArgument, "{ if"),
                    (Code::JumpOutsideLoop, "break"),
                    (Code::UnexpectedReturnValue, "1 })"),
                ],
            ),
        ],
    );
}

/// GIVEN a generic call `f3` whose open form gives its bounded `T` a type that breaks the bound
/// AND a member of the outer join that closes that type after `f3`, or before it
/// WHEN the outer join tests the candidate
/// THEN the broken bound fails the candidate, and the outer call reports its join once (E0032),
///   in each order of the members
/// AND no E0154 is given for the open form
#[test]
fn a_broken_bound_of_an_open_form_should_fail_the_candidate_in_each_order() {
    let decls = "interface K<U> { fn k(self, u: U) -> i64 }\n\
        struct X: K<i64> { fn k(self, u: i64) -> i64 { u } }\n\
        struct P2<A, B> {\n    a: A\n    b: B\n}\n\
        fn f3<T: K<U>, U>(x: T, u: U) -> P2<[T], [U]> {\n    print(x.k(u))\n    P2(a: [x], b: [u])\n}\n\
        fn ep<A, B>() -> P2<[A?], [B?]> { P2(a: [], b: []) }\n\
        fn pick3<T>(a: T, _b: T, _c: T) -> T { a }\n\
        fn main() {\n    ";
    let join: &[(Code, &str)] = &[(Code::Mismatch, "pick3")];
    join_rows(
        decls,
        &[
            (
                "print(pick3(ep(), f3(X(), 3), P2<[X?], [u8?]>(a: [], b: [])).a.len())",
                join,
            ),
            (
                "print(pick3(f3(X(), 3), ep(), P2<[X?], [u8?]>(a: [], b: [])).a.len())",
                join,
            ),
            (
                "print(pick3(P2<[X?], [u8?]>(a: [], b: []), ep(), f3(X(), 3)).a.len())",
                join,
            ),
            (
                "print(pick3(ep(), f3(X(), None), P2<[X?], [string?]>(a: [], b: [])).a.len())",
                join,
            ),
        ],
    );
}

/// GIVEN a generic call whose parameter type holds two open variables (`Result<T, U>`)
///   and an argument with a written type that fails inside (`missing`)
/// WHEN the argument types unify with the parameter type
/// THEN the call reports only the error inside the argument, as on `main`: no E0032 for the types
///
/// The guard rows hold before and after: one open variable gives no report, and a real conflict
/// between the written type and the parameter type is still E0032.
#[test]
fn failed_argument_with_a_written_type_should_not_mismatch_a_generic_parameter() {
    let decls = "enum G0<T, U> {\n    V4(U)\n    V5(T)\n}\n\
        struct Box2<T, U> {\n    a: T\n    b: U\n    fn swap<V>(self, v: Result<V, U>) {}\n}\n\
        fn h<T, U>(v: Result<T, U>) {}\n\
        fn g<T, U>(v: G0<T, U>) {}\n\
        fn hw<T, U>(v: Result<T, U>, w: T) {}\n\
        fn h13<T, U>(v14: G0<T, U>, v15: T) -> T { v15 }\n\
        fn k<T>(v: Result<T, bool>) {}\n\
        fn h2<T>(v: Result<T, string>) {}\n\
        fn main() {\n    ";
    let (e32, e33, e52) = (
        Code::Mismatch,
        Code::BindingNotFound,
        Code::FunctionNotFound,
    );
    join_rows(
        decls,
        &[
            ("h(Result<i64, bool>.Ok(missing))", &[(e33, "missing")]),
            ("h(Result<i64, bool>.Err(missing))", &[(e33, "missing")]),
            ("g(G0<i64, bool>.V4(missing))", &[(e33, "missing")]),
            ("g(G0<i64, bool>.V5(missing))", &[(e33, "missing")]),
            ("hw(Result<i64, bool>.Ok(missing), 1)", &[(e33, "missing")]),
            (
                "print(h13(G0<i64, bool>.V4(missing(1)), 7))",
                &[(e52, "missing")],
            ),
            (
                "print(h13(G0<i64, bool>.V4({ let _ = missing; false }), 7))",
                &[(e33, "missing")],
            ),
            // Guards.
            ("k(Result<i64, bool>.Ok(missing))", &[(e33, "missing")]),
            (
                "h2(Result<i64, bool>.Ok(missing))",
                &[(e32, "h2"), (e33, "missing")],
            ),
            (
                "hw(Result<i64, bool>.Ok(missing), \"s\")",
                &[(e32, "hw"), (e33, "missing")],
            ),
            (
                "Box2(a: 1, b: true).swap(Result<i64, bool>.Ok(missing))",
                &[(e33, "missing")],
            ),
        ],
    );
}

/// The type `P<..>` that holds `leaf` at the end of `depth` levels, each of which holds two of the
/// level below. It has few distinct types and many paths to them.
fn tree(depth: usize, leaf: &str) -> String {
    if depth == 0 {
        return leaf.to_string();
    }
    let below = tree(depth - 1, leaf);
    format!("P<{below}, {below}>")
}

/// A type of ten levels has 1024 paths to 11 types. `MEMO_AFTER` is 64, so a walk over it makes 16
/// times more visits than the smallest walk that keeps its answers.
#[test]
fn generic_calls_over_deep_types_should_check_clean() {
    with_prelude();
    let places = r#"
struct P<A, B> {
    a: A
    b: B
}

fn mk() -> CLOSED {
    panic("no")
}

fn f<T>(mut x: OPEN, mut y: OPEN) -> T? {
    x = x
    y = y
    None
}

fn main() {
    let mut u = mk()
    let mut v = mk()
    let r = f(mut u, mut v)
    print(r == None)
}
"#
    .replace("CLOSED", &tree(10, "[i64]"))
    .replace("OPEN", &tree(10, "[T]"));
    let bound = r#"
struct P<A, B> {
    a: A
    b: B
}

interface K<V> {
    fn put(self, v: V) -> i64
}

struct Cell<T>: K<T> {
    v: T

    fn put(self, v: T) -> i64 {
        1
    }
}

fn mk() -> Cell<CLOSED> {
    panic("no")
}

fn bb<U, T: K<OPEN>>(mut u: U, mut t: T) -> U {
    u = u
    t = t
    u
}

fn main() {
    let mut n = 1
    let mut c = mk()
    print(bb(mut n, mut c))
}
"#
    .replace("CLOSED", &tree(10, "[i64]"))
    .replace("OPEN", &tree(10, "[U]"));
    clean_row("a mut place of a deep type", &places);
    clean_row("a bound with a deep type", &bound);
}

/// `big` has 640 places, and a mask holds 64, so 10 times more. `many` has 400 optional places.
/// `t` has a type of ten levels with 1024 paths, 16 times `MEMO_AFTER`. Each call is in a block.
/// Only `f()` has no type for its parameter.
#[test]
fn calls_with_many_arguments_in_blocks_should_leave_only_the_untyped_call_as_an_error() {
    with_prelude();
    let params: Vec<String> = (0..640).map(|i| format!("a{i}: T")).collect();
    let optionals: Vec<String> = (0..400).map(|i| format!("b{i}: [T?]")).collect();
    let src = r#"
struct P<A, B> {
    a: A
    b: B
}

fn id<V>(v: V) -> V {
    v
}

fn f<U>() -> i64 {
    1
}

fn big<T>(PARAMS_BIG) -> T {
    a0
}

fn many<T>(x: T, PARAMS_MANY) -> T {
    x
}

fn mk() -> CLOSED {
    panic("no")
}

fn t<T, U>(x: T, y: OPEN) -> T {
    x
}

fn main() {
    let a = id({ f() })
    let b = id({ big(ARGS_BIG) })
    let c = id({ many(1, ARGS_MANY) })
    let d = id({ t(1, mk()) })
    print(a)
}
"#
    .replace("CLOSED", &tree(10, "[i64]"))
    .replace("OPEN", &tree(10, "[U]"))
    .replace("PARAMS_BIG", &params.join(", "))
    .replace("PARAMS_MANY", &optionals.join(", "))
    .replace("ARGS_BIG", &["1"; 640].join(", "))
    .replace("ARGS_MANY", &["[None]"; 400].join(", "));
    let at = line_col(&src, src.find("f() }").expect("the program holds the call"));
    codes(&src, &[(Code::CannotInfer, at)]);
}

/// The closed type argument decides the place, and the open one waits for the result.
#[test]
fn late_arguments_under_a_closed_place_should_check_clean() {
    with_prelude();
    for (row, src) in [
        (
            "a late call under a struct, an optional and an array",
            r"
interface Source {
    type Item
    fn next(self) -> Item?
}

struct Count: Source {
    n: i64
    type Item = i64
    fn next(self) -> i64? { self.n }
}

struct Tri<A, B, C> {
    a: A
    b: B
    c: C
}

struct Two<A, B> {
    a: A
    b: B
}

struct M {
    v: i64
    fn tri(self, n: i64) -> Tri<Count, i64, i64> { Tri(a: Count(n: n), b: n, c: n) }
    fn two(self, n: i64) -> Two<i64, bool> { Two(a: n, b: true) }
}

fn f<S: Source, U>(t: Tri<S, U, S.Item>, u: U) -> i64 { 0 }
fn fopt<S: Source, U>(t: Tri<S, U, S.Item>?, u: U) -> i64 { 0 }
fn fa<S: Source, U>(t: [Tri<S, U, S.Item>], u: U) -> i64 { 0 }
fn g<A, B>(xs: [Two<A, B>]) -> i64 { 0 }

fn main() {
    let c = [1].len() == 1
    let m = M(v: 1)
    print(f(if c { m.tri(1) } else { m.tri(2) }, 1))
    print(fopt(if c { m.tri(1) } else { m.tri(2) }, 1))
    print(fopt(if c { Some(m.tri(1)) } else { None }, 1))
    print(f(m.tri(3), 1))
    print(fa([if c { m.tri(1) } else { m.tri(2) }], 1))
    print(g([if c { m.two(1) } else { m.two(2) }]))
    print(g([m.two(1)]))
}
",
        ),
        (
            "an array of late calls with an unnamed parameter",
            r#"
struct Two<A, B> {
    a: A
    b: B
}

struct M {
    v: i64
    fn two(self, n: i64) -> Two<i64, bool> { Two(a: n, b: true) }
}

fn g<A, B, C>(xs: [Two<A, B>], z: C) -> C { z }

fn main() {
    let c = [1].len() == 1
    let m = M(v: 1)
    print(g([if c { m.two(1) } else { m.two(2) }], "z"))
}
"#,
        ),
        (
            "a late array under a struct",
            r"
struct Two<A, B> {
    a: A
    b: B
}
fn id<T>(x: T) -> T { x }
fn f2<A, B>(t: Two<A, B>) -> A { t.a }
fn main() {
    let c = [1].len() == 1
    let x = f2(Two(a: id([if c { 1 } else { 2 }]), b: 1))
    print(x.len())
}
",
        ),
    ] {
        clean_row(row, src);
    }
}

/// The other member of the array gives the type parameter its type.
#[test]
fn bounds_with_open_type_arguments_should_check_clean_in_a_join() {
    with_prelude();
    for (row, src) in [
        (
            "a bound with an associated type of an open parameter",
            r"
interface Holds<X> {
    fn get(self) -> X
}

interface Source {
    type Item
    fn next(self) -> Item?
}

struct H: Holds<H> {
    v: i64
    fn get(self) -> H { self }
}

struct Count: Source {
    n: i64
    type Item = H
    fn next(self) -> H? { None }
}

fn kk2<T: Source, U: Holds<T.Item>>(a: T, b: U) -> T { a }

fn main() {
    let h = H(v: 1)
    let n = Count(n: 2)
    let x = [kk2(n, h), n]
    print(x.len())
}
",
        ),
        (
            "an optional argument in an array",
            r"
fn k6<T: Ord, U>(a: T, b: U) -> U { b }
fn main() {
    let u: u8 = 3
    let x = [k6(1, None), Some(u)]
    print(x.len())
}
",
        ),
    ] {
        clean_row(row, src);
    }
}

/// The two bounds give `get` two result types, and the declared type decides which one is meant.
#[test]
fn array_members_of_a_method_with_two_answers_should_check_clean_under_an_optional() {
    with_prelude();
    clean(
        r"
interface Ia {
    fn get(self, n: i64) -> i64
}
interface Ib {
    fn get(self, n: i64) -> string
}
fn id<T>(x: T) -> T { x }
fn ida<T>(x: [T]) -> [T] { x }
fn one<T: Ia & Ib>(t: T) -> i64 {
    let x: [i64]? = id([t.get(1)])
    let y: [i64]? = ida([t.get(2)])
    (x ?? [0])[0] + (y ?? [0])[0]
}
fn main() {
}
",
    );
}

/// A method call with arguments can stand in a closed place of an outer call (ADR 0052 Q28).
/// The outer early join checks both single calls and `if` branches, and reports E0032 at `hn(`.
/// The rows share the struct and the enum of `TYPES`.
#[test]
fn a_method_call_in_a_closed_inner_call_should_report_the_outer_call() {
    const TYPES: &str = "enum Two<A, B> {\n    P(A, B)\n}\n\n\
        struct C {\n    fn m<A, B>(self, a: A, b: B) -> Two<A, B> {\n        Two.P(a, b)\n    }\n}\n\n\
        fn hn<U, V>(a: U, b: Two<Two<U, V>, i64>) {}\n\n";
    with_prelude();
    for (row, call, at) in [
        (
            "a method call",
            "hn(true, Two.P(C().m(\"s\", 1), 2))",
            "hn(",
        ),
        (
            "an if of method calls",
            "hn(true, Two.P(if true { C().m(\"s\", 1) } else { C().m(\"t\", 2) }, 2))",
            "hn(",
        ),
    ] {
        let src = format!("{TYPES}fn main() {{\n    {call}\n}}");
        let line = TYPES.lines().count() + 2;
        let col = 5 + call.find(at).expect("a row should hold its place");
        codes_row(row, &src, &[(Code::Mismatch, (line, col))]);
    }
}

type AssocNeedleRow = (&'static str, &'static str, &'static [(Code, &'static str)]);

#[expect(
    clippy::too_many_lines,
    reason = "table of open associated-type and open-bound inference cases"
)]
#[test]
fn open_assoc_and_open_bound_inference_should_resolve_when_locals_settle() {
    with_prelude();
    let rows: [AssocNeedleRow; 26] = [
        (
            "pair return with open optional interface argument",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 1 }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(A(), n)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "reversed type parameter and argument order",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 1 }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<U, T: Has<U>>(_b: U, a: T) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(n, A())\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "pair return with open integer local",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64> {\n    type Item = string\n    fn item(self) -> string { \"ok\" }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = 1\n    let _p = make_pair(A(), n)\n}",
            &[],
        ),
        (
            "pair return with optional float interface argument",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<f64?> {\n    type Item = i64\n    fn item(self) -> i64 { 7 }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(A(), n)\n    let _k: f64? = n\n}",
            &[],
        ),
        (
            "direct associated type return",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 5 }\n}\nfn get_item<T: Has<U>, U>(a: T, _b: U) -> T.Item {\n    a.item()\n}\nfn main() {\n    let n = None\n    let _x = get_item(A(), n)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "method returning associated type",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 9 }\n}\nstruct W {\n    fn get<T: Has<U>, U>(self, a: T, _b: U) -> T.Item {\n        a.item()\n    }\n}\nfn main() {\n    let n = None\n    let _x = W().get(A(), n)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "nested associated type return",
            "interface Inner {\n    type Out\n    fn out(self) -> Self.Out\n}\nstruct M: Inner {\n    type Out = string\n    fn out(self) -> string { \"deep\" }\n}\ninterface Outer<U> {\n    type Mid: Inner\n    fn mid(self) -> Self.Mid\n}\nstruct A: Outer<i64?> {\n    type Mid = M\n    fn mid(self) -> M { M() }\n}\nfn get_out<T: Outer<U>, U>(a: T, _b: U) -> T.Mid.Out {\n    a.mid().out()\n}\nfn main() {\n    let n = None\n    let _x = get_out(A(), n)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "open integer local settled to u8 picks competing conformance",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<u8> {\n    type Item = i64\n    fn item(self) -> i64 { 42 }\n}\nextend A: Has<i64> {\n    type Item = string\n    fn item(self) -> string { \"wrong\" }\n}\nfn get_item<T: Has<U>, U>(a: T, _b: U) -> T.Item {\n    a.item()\n}\nfn main() {\n    let n = 1\n    let x = get_item(A(), n)\n    let _u: u8 = n\n    print(x + 1)\n}",
            &[],
        ),
        (
            "field read on struct with concrete base and open interface arg",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item\n}\nfn main() {\n    let n = None\n    let x = Boxed(_a: A(), _b: n, c: 42)\n    let _c = x.c\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "field read on struct with open receiver parameter",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64?>: Has {\n    type Item = i64\n}\nstruct Boxed<T: Has> {\n    _a: T\n    c: T.Item\n}\nfn main() {\n    let n = None\n    let x = Boxed(_a: Wrap(_v: n), c: 42)\n    let _c = x.c\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "field read on optional associated type field",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item?\n}\nfn main() {\n    let n = None\n    let x = Boxed(_a: A(), _b: n, c: 33)\n    let _c = x.c\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "variant pattern binding on enum with concrete base and open arg",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nenum Boxed<T: Has<U>, U> {\n    One(T, U, T.Item)\n}\nfn main() {\n    let n = None\n    let x = Boxed.One(A(), n, 42)\n    let _v = match x {\n        Boxed.One(_, _, c) => c\n    }\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "variant pattern binding on enum with open base parameter",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64?>: Has {\n    type Item = i64\n}\nenum Boxed<T: Has> {\n    One(T, T.Item)\n}\nfn main() {\n    let n = None\n    let x = Boxed.One(Wrap(_v: n), 42)\n    let _v = match x {\n        Boxed.One(_, c) => c\n    }\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "variant pattern first field binding on open associated payload",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nenum Boxed<T: Has<U>, U> {\n    One(T.Item, T, U)\n}\nfn main() {\n    let n = None\n    let x = Boxed.One(42, A(), n)\n    let _v = match x {\n        Boxed.One(c, _, _) => c\n    }\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "variant pattern literal on unresolved associated payload reports E0127",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64?>: Has {\n    type Item = bool\n}\nenum Boxed<T: Has> {\n    One(T, T.Item)\n}\nfn main() {\n    let n = None\n    let x = Boxed.One(Wrap(_v: n), true)\n    let _v = match x {\n        Boxed.One(_, true) => 1\n        _ => 0\n    }\n    let _k: i64? = n\n}",
            &[(Code::OnlyNamePosition, "true) => 1")],
        ),
        (
            "annotated let with open associated return reports E0032",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 1 }\n}\nfn get_item<T: Has<U>, U>(a: T, _b: U) -> T.Item {\n    a.item()\n}\nfn main() {\n    let n = None\n    let _x: i64 = get_item(A(), n)\n    let _k: i64? = n\n}",
            &[(Code::Mismatch, "get_item(A(), n)")],
        ),
        (
            "open call bound defers for open local interface argument",
            "interface Has<U> {}\nstruct A: Has<i64?> {}\nstruct Box<V> {\n    _v: V\n}\nfn mk<T: Has<U>, U>(_a: T, v: U) -> Box<U> {\n    Box(_v: v)\n}\nfn main() {\n    let n = None\n    let _xs = [mk(A(), 1), Box(_v: n)]\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "open call bound defers when open local member comes first",
            "interface Has<U> {}\nstruct A: Has<i64?> {}\nstruct Box<V> {\n    _v: V\n}\nfn mk<T: Has<U>, U>(_a: T, v: U) -> Box<U> {\n    Box(_v: v)\n}\nfn main() {\n    let n = None\n    let _xs = [Box(_v: n), mk(A(), 1)]\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "open call bound defers for open local settled to u8 optional",
            "interface Has<U> {}\nstruct A: Has<u8?> {}\nstruct Box<V> {\n    _v: V\n}\nfn mk<T: Has<U>, U>(_a: T, v: U) -> Box<U> {\n    Box(_v: v)\n}\nfn main() {\n    let n = None\n    let _xs = [mk(A(), 1), Box(_v: n)]\n    let _k: u8? = n\n}",
            &[],
        ),
        (
            "open call deferred bound reports single E0154 after join settles",
            "interface Has<U> {}\nstruct A: Has<i64?> {}\nstruct Box<V> {\n    _v: V\n}\nfn mk<T: Has<U>, U>(_a: T, v: U) -> Box<U> {\n    Box(_v: v)\n}\nfn main() {\n    let n = None\n    let _xs = [mk(A(), 1), Box(_v: n)]\n    let _k: u8? = n\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "alias constructor bound defers for open local interface argument",
            "interface Has<U> {}\nstruct A: Has<i64?> {}\nstruct Guard<T: Has<U>, U> {\n    _a: T\n    _v: U\n}\ntype GA<U> = Guard<A, U>\nfn main() {\n    let n = None\n    let _xs = [GA(_a: A(), _v: 1), Guard(_a: A(), _v: n)]\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "alias constructor deferred bound reports E0154 when local disagrees",
            "interface Has<U> {}\nstruct A: Has<i64?> {}\nstruct Guard<T: Has<U>, U> {\n    _a: T\n    _v: U\n}\ntype GA<U> = Guard<A, U>\nfn main() {\n    let n = None\n    let _xs = [GA(_a: A(), _v: 1), Guard(_a: A(), _v: n)]\n    let _k: u8? = n\n}",
            &[
                (Code::NotConform, "GA(_a: A(), _v: 1)"),
                (Code::NotConform, "A(), _v: n"),
            ],
        ),
        (
            "open call with two open interface arguments defers and passes",
            "interface Has2<U, V> {}\nstruct A: Has2<i64?, string?> {}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn mk<T: Has2<U, V>, U, V>(_t: T, a: U, b: V) -> Pair<U, V> {\n    Pair(_a: a, _b: b)\n}\nfn main() {\n    let n1 = None\n    let n2 = None\n    let _xs = [mk(A(), 1, \"hi\"), Pair(_a: n1, _b: n2)]\n    let _k1: i64? = n1\n    let _k2: string? = n2\n}",
            &[],
        ),
        (
            "open call with two open interface arguments reports E0154 on second",
            "interface Has2<U, V> {}\nstruct A: Has2<i64?, string?> {}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn mk<T: Has2<U, V>, U, V>(_t: T, a: U, b: V) -> Pair<U, V> {\n    Pair(_a: a, _b: b)\n}\nfn main() {\n    let n1 = None\n    let n2 = None\n    let _xs = [mk(A(), 1, None), Pair(_a: n1, _b: n2)]\n    let _k1: i64? = n1\n    let _k2: bool? = n2\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "three level nested held arguments settle cleanly",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, c: T.Item) -> T.Item {\n    c\n}\nfn main() {\n    let n = None\n    let _x = take(A(), n, take(A(), n, take(A(), n, 99)))\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "two independent locals nested held arguments settled inner first",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct B: Has<string?> {\n    type Item = i64\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, c: T.Item) -> T.Item {\n    c\n}\nfn main() {\n    let n1 = None\n    let n2 = None\n    let _x = take(A(), n1, take(B(), n2, 88))\n    let _k2: string? = n2\n    let _k1: i64? = n1\n}",
            &[],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn held_assoc_arguments_should_reject_mismatched_types() {
    with_prelude();
    let rows: [(&str, &str, &str); 8] = [
        (
            "local integer argument with mismatched associated parameter",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64>: Has {\n    type Item = string\n}\nfn take_wrap<T: Has>(_x: T, _y: T.Item) {}\nfn main() {\n    let n = 1\n    take_wrap(Wrap(_v: n), 999)\n}",
            "999",
        ),
        (
            "literal integer argument with mismatched associated parameter",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64>: Has {\n    type Item = string\n}\nfn take_wrap<T: Has>(_x: T, _y: T.Item) {}\nfn main() {\n    take_wrap(Wrap(_v: 1), 999)\n}",
            "999",
        ),
        (
            "reversed literal integer argument with mismatched associated parameter",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64>: Has {\n    type Item = string\n}\nfn take_wrap<T: Has>(_y: T.Item, _x: T) {}\nfn main() {\n    take_wrap(999, Wrap(_v: 1))\n}",
            "999",
        ),
        (
            "competing u8 and i64 conformances reject integer when settled to u8",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<u8>: Has {\n    type Item = string\n}\nextend Wrap<i64>: Has {\n    type Item = i64\n}\nfn take_wrap<T: Has>(_x: T, _y: T.Item) {}\nfn main() {\n    let n = 1\n    take_wrap(Wrap(_v: n), 999)\n    let _u: u8 = n\n}",
            "999",
        ),
        (
            "open let call rejects mismatched associated argument",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64>: Has {\n    type Item = i64\n}\nfn make<T: Has>(x: T?, _y: T.Item) -> T? {\n    x\n}\nfn main() {\n    let _w = Wrap(_v: 0)\n    let x = make(None, \"wrong\")\n    let _k: Wrap<i64>? = x\n}",
            "\"wrong\"",
        ),
        (
            "reversed open let call rejects mismatched associated argument",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64>: Has {\n    type Item = i64\n}\nfn make<T: Has>(_y: T.Item, x: T?) -> T? {\n    x\n}\nfn main() {\n    let _w = Wrap(_v: 0)\n    let x = make(\"wrong\", None)\n    let _k: Wrap<i64>? = x\n}",
            "\"wrong\"",
        ),
        (
            "owner bound method rejects wrong arg on concrete base with open arg",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take_c(self, _c: T.Item) {}\n}\nfn main() {\n    let n = None\n    let x = Boxed(_a: A(), _b: n)\n    x.take_c(\"wrong\")\n    let _k: i64? = n\n}",
            "\"wrong\"",
        ),
        (
            "owner bound method rejects wrong arg on open base receiver",
            "interface Has {\n    type Item\n}\nstruct Wrap<U> {\n    _v: U\n}\nextend Wrap<i64?>: Has {\n    type Item = i64\n}\nstruct Boxed<T: Has> {\n    _a: T\n    fn take_c(self, _c: T.Item) {}\n}\nfn main() {\n    let n = None\n    let x = Boxed(_a: Wrap(_v: n))\n    x.take_c(\"wrong\")\n    let _k: i64? = n\n}",
            "\"wrong\"",
        ),
    ];
    for (row, src, needle) in rows {
        let off = src
            .rfind(needle)
            .expect("every test row should hold its span needle");
        codes_row(row, src, &[(Code::Mismatch, line_col(src, off))]);
    }
}

#[test]
fn open_assoc_controls_should_keep_existing_behavior() {
    with_prelude();
    let rows: [AssocNeedleRow; 9] = [
        (
            "non-conforming settled string optional argument, unchanged",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 1 }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(A(), n)\n    let _k: string? = n\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "non-conforming concrete struct argument, unchanged",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct Bad {}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(Bad(), n)\n    let _k: i64? = n\n}",
            &[(Code::NotConform, "Bad()")],
        ),
        (
            "unsettled optional local reports E0050, unchanged",
            "interface Has<U> {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n    fn item(self) -> i64 { 1 }\n}\nstruct Pair<X, Y> {\n    _a: X\n    _b: Y\n}\nfn make_pair<T: Has<U>, U>(a: T, _b: U) -> Pair<T, T.Item> {\n    Pair(_a: a, _b: a.item())\n}\nfn main() {\n    let n = None\n    let _p = make_pair(A(), n)\n}",
            &[(Code::CannotInfer, "None")],
        ),
        (
            "cyclic self associated type reports E0030, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = Self.Item\n}\nfn main() {\n    let _a = A()\n}",
            &[(Code::UnknownType, "Self.Item")],
        ),
        (
            "poisoned first argument suppresses extra E0050 on second, unchanged",
            "interface Has {\n    type Item\n}\nfn take<T: Has>(_x: T, _y: T.Item) {}\nfn bad_generic<Z>() -> Z {\n    panic(\"x\")\n}\nfn main() {\n    take(unknown_name, bad_generic())\n}",
            &[(Code::BindingNotFound, "unknown_name")],
        ),
        (
            "inline float literal join checks cleanly, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<f64> {\n    type Item = i64\n}\nfn take<T: Has<U>, U>(_a: T, _b: U) -> T.Item {\n    panic(\"x\")\n}\nfn main() {\n    let xs = [1, 2.5]\n    let _y = take(A(), xs[0])\n}",
            &[],
        ),
        (
            "late method argument with u8 local settles cleanly, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<u8> {\n    type Item = string\n}\nstruct Triple<X, Y, Z> {\n    _x: X\n    _y: Y\n    _z: Z\n}\nstruct M {\n    fn mk<X, Y, Z>(self, x: X, y: Y, z: Z) -> Triple<X, Y, Z> {\n        Triple(_x: x, _y: y, _z: z)\n    }\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, _c: Triple<T, U, T.Item>) {}\nfn main() {\n    let n = 1\n    let m = M()\n    take(A(), n, m.mk(A(), n, \"ok\"))\n    let _u: u8 = n\n}",
            &[],
        ),
        (
            "late method argument with default i64 local settles cleanly, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64> {\n    type Item = string\n}\nstruct Triple<X, Y, Z> {\n    _x: X\n    _y: Y\n    _z: Z\n}\nstruct M {\n    fn mk<X, Y, Z>(self, x: X, y: Y, z: Z) -> Triple<X, Y, Z> {\n        Triple(_x: x, _y: y, _z: z)\n    }\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, _c: Triple<T, U, T.Item>) {}\nfn main() {\n    let n = 1\n    let m = M()\n    take(A(), n, m.mk(A(), n, \"ok\"))\n}",
            &[],
        ),
        (
            "late method argument with non-conforming base reports E0154, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct Bad {}\nstruct Triple<X, Y, Z> {\n    _x: X\n    _y: Y\n    _z: Z\n}\nstruct M {\n    fn mk<X, Y, Z>(self, x: X, y: Y, z: Z) -> Triple<X, Y, Z> {\n        Triple(_x: x, _y: y, _z: z)\n    }\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, _c: Triple<T, U, T.Item>) {}\nfn main() {\n    let n = 1\n    let m = M()\n    take(Bad(), n, m.mk(Bad(), n, \"ok\"))\n}",
            &[(Code::NotConform, "Bad(), n, m.mk")],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn put_back_steps_should_scale_linearly_with_repeated_held_arguments() {
    use std::fmt::Write;
    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> {\n    type Item\n}\n\
             struct A: Has<i64?> {\n    type Item = string\n}\n\
             fn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\n\
             fn main() {\n    let n = None\n",
        );
        for _ in 0..n {
            let _ = writeln!(src, "    take(A(), n, \"ok\")");
        }
        src.push_str("    let _k: i64? = n\n}\n");
        PUT_BACK_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "n={n}: {ds:?}");
        PUT_BACK_STEPS.get()
    };
    // Sizes 20, 40, and 60 are about 10x the smallest case and check linear growth.
    assert_near_linear(measure(20), measure(40), measure(60));
}

#[test]
fn drop_held_steps_should_scale_linearly_on_repeated_failed_calls() {
    use std::fmt::Write;
    // Sizes 20, 40, and 60 are about 10x the smallest failing pair and separate linear from O(n^2).
    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> {\n    type Item\n}\n\
             struct A: Has<i64?> {\n    type Item = i64\n}\n\
             fn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\n\
             fn fail_e0050<T: Has<U>, U, W>(_a: T, _b: U, _c: T.Item, _w: W) {}\n\
             fn main() {\n    let n = None\n",
        );
        for _ in 0..n {
            let _ = writeln!(src, "    take(A(), n, 42)");
        }
        for _ in 0..n {
            let _ = writeln!(src, "    fail_e0050(A(), n, 42, None)");
        }
        src.push_str("    let _k: i64? = n\n}\n");
        DROP_HELD_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), n, "n={n}: {ds:?}");
        assert!(
            ds.iter().all(|d| d.code() == Code::CannotInfer),
            "n={n}: {ds:?}"
        );
        DROP_HELD_STEPS.get()
    };
    assert_near_linear(measure(20), measure(40), measure(60));
}

#[test]
fn drop_held_steps_should_scale_linearly_on_wide_failed_call() {
    use std::fmt::Write;
    // Sizes 16, 32, and 48 cross a power-of-two boundary for binary search.
    let measure = |k: usize| {
        let mut src = String::from(
            "interface Has<U> {\n    type Item\n}\n\
             struct A: Has<i64?> {\n    type Item = i64\n}\n\
             fn fail_wide<T: Has<U>, U, W>(_a: T, _b: U",
        );
        for i in 0..k {
            let _ = write!(src, ", _c{i}: T.Item");
        }
        src.push_str(", _w: W) {}\nfn main() {\n    let n = None\n    fail_wide(A(), n");
        for _ in 0..k {
            src.push_str(", 42");
        }
        src.push_str(", None)\n    let _k: i64? = n\n}\n");
        DROP_HELD_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "k={k}: {ds:?}");
        assert_eq!(ds[0].code(), Code::CannotInfer, "k={k}: {ds:?}");
        DROP_HELD_STEPS.get()
    };
    assert_near_linear(measure(16), measure(32), measure(48));
}

#[test]
fn failed_call_held_cleanup_should_keep_sibling_held_arguments_and_drop_owned_ones() {
    let rows: [AssocNeedleRow; 9] = [
        (
            "early close_call mismatch keeps earlier call held argument, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\nfn mk<T: Has<U>, U, R>(_a: T, _b: U, _c: T.Item) -> [R] { [] }\nfn main() {\n    let n = None\n    take(A(), n, \"bad_first\")\n    let _bad: string = mk(A(), n, \"wrong\")\n    let _k: i64? = n\n}",
            &[
                (Code::Mismatch, "\"bad_first\""),
                (Code::Mismatch, "mk(A(), n, \"wrong\")"),
            ],
        ),
        (
            "late tail call inside failing call keeps its held argument, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Pair<X, Y> {\n    _x: X\n    _y: Y\n}\nfn take_u<T: Has<U>, U>(_a: T, b: U, _c: T.Item) -> U { b }\nfn outer<T: Has<U>, U, R, W>(_a: T, _b: U, _c: T.Item, _d: Pair<U, R>, _e: W) {}\nfn main() {\n    let n = None\n    outer(A(), n, \"outer_held\", if true {\n        Pair(_x: take_u(A(), n, \"bad_inner\"), _y: 1)\n    } else {\n        Pair(_x: n, _y: 2)\n    }, None)\n    let _k: i64? = n\n}",
            &[
                (Code::CannotInfer, "outer(A(), n"),
                (Code::Mismatch, "\"bad_inner\""),
            ],
        ),
        (
            "late tail call before dropped held span keeps its held argument, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Pair<X, Y> {\n    _x: X\n    _y: Y\n}\nfn take_u<T: Has<U>, U>(_a: T, b: U, _c: T.Item) -> U { b }\nfn outer<T: Has<U>, U, R, W>(_a: T, _b: U, _d: Pair<U, R>, _c: T.Item, _e: W) {}\nfn main() {\n    let n = None\n    outer(A(), n, if true {\n        Pair(_x: take_u(A(), n, \"bad_inner\"), _y: 1)\n    } else {\n        Pair(_x: n, _y: 2)\n    }, \"outer_held\", None)\n    let _k: i64? = n\n}",
            &[
                (Code::CannotInfer, "outer(A(), n"),
                (Code::Mismatch, "\"bad_inner\""),
            ],
        ),
        (
            "failed call with errored held argument reports both without panic, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn mk<T: Has<U>, U, R>(_a: T, _b: U, _c: T.Item) -> [R] { [] }\nfn main() {\n    let n = None\n    let _bad: string = mk(A(), n, unknown_name)\n    let _k: i64? = n\n}",
            &[
                (Code::Mismatch, "mk(A(), n, unknown_name)"),
                (Code::BindingNotFound, "unknown_name"),
            ],
        ),
        (
            "interleaved nested join between two dropped held arguments on late failure, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Pair<X, Y> {\n    _x: X\n    _y: Y\n}\nfn take_u<T: Has<U>, U>(_a: T, b: U, _c: T.Item) -> U { b }\nfn outer<T: Has<U>, U, R, W>(_a: T, _b: U, _c1: T.Item, _d: Pair<U, R>, _c2: T.Item, _w: W) {}\nfn main() {\n    let n = None\n    outer(A(), n, \"held1\", if true {\n        Pair(_x: take_u(A(), n, \"bad_inner\"), _y: 1)\n    } else {\n        Pair(_x: n, _y: 2)\n    }, \"held2\", None)\n    let _k: i64? = n\n}",
            &[
                (Code::CannotInfer, "outer(A(), n"),
                (Code::Mismatch, "\"bad_inner\""),
            ],
        ),
        (
            "interleaved nested join between two dropped held arguments on early mismatch, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Pair<X, Y> {\n    _x: X\n    _y: Y\n}\nfn take_u<T: Has<U>, U>(_a: T, b: U, _c: T.Item) -> U { b }\nfn outer_ret<T: Has<U>, U, R, W>(_a: T, _b: U, _c1: T.Item, _d: Pair<U, R>, _c2: T.Item) -> [W] { [] }\nfn main() {\n    let n = None\n    let _bad: string = outer_ret(A(), n, \"held1\", if true {\n        Pair(_x: take_u(A(), n, \"bad_inner\"), _y: 1)\n    } else {\n        Pair(_x: n, _y: 2)\n    }, \"held2\")\n    let _k: i64? = n\n}",
            &[
                (Code::Mismatch, "outer_ret(A(), n"),
                (Code::Mismatch, "\"bad_inner\""),
            ],
        ),
        (
            "nested succeeding hold inside dropped held argument drops both, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn take_val<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) -> i64 { 1 }\nfn fail_outer<T: Has<U>, U, W>(_a: T, _b: U, _c: T.Item, _w: W) {}\nfn main() {\n    let n = None\n    fail_outer(A(), n, take_val(A(), n, \"nested_in_held\"), None)\n    let _k: i64? = n\n}",
            &[(Code::CannotInfer, "fail_outer(A(), n")],
        ),
        (
            "nested failing call inside dropped held argument drops both, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn fail_inner<T: Has<U>, U, W>(_a: T, _b: U, _c: T.Item, _w: W) -> i64 { 1 }\nfn fail_outer<T: Has<U>, U, W>(_a: T, _b: U, _c1: T.Item, _c2: T.Item, _w: W) {}\nfn main() {\n    let n = None\n    fail_outer(A(), n, fail_inner(A(), n, \"inner_held\", None), \"outer_held2\", None)\n    let _k: i64? = n\n}",
            &[
                (Code::CannotInfer, "fail_outer(A(), n"),
                (Code::CannotInfer, "fail_inner(A(), n"),
            ],
        ),
        (
            "speculative join rollback between two dropped held arguments keeps inner hold, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nfn take_u<T: Has<U>, U>(_a: T, b: U, _c: T.Item) -> U { b }\nfn wrap_open<X>(x: X) -> X? { Some(x) }\nfn outer<T: Has<U>, U, W>(_a: T, _b: U, _c1: T.Item, _d: U, _c2: T.Item, _w: W) {}\nfn main() {\n    let n = None\n    outer(A(), n, \"held1\", if true { wrap_open(1) } else { let _x = take_u(A(), n, \"bad_inner\"); Some(2) }, \"held2\", None)\n    let _k: i64? = n\n}",
            &[
                (Code::CannotInfer, "outer(A(), n"),
                (Code::Mismatch, "\"bad_inner\""),
            ],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn type_alias_with_concrete_base_and_param_interface_arg_should_check_assoc_fields() {
    let rows: [AssocNeedleRow; 3] = [
        (
            "struct alias with open interface arg rejects mismatched associated field",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item\n}\ntype BoxA<U> = Boxed<A, U>\nfn main() {\n    let n = None\n    let _b = BoxA(_a: A(), _b: n, c: \"wrong\")\n    let _k: i64? = n\n}",
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "struct alias with concrete interface arg rejects mismatched associated field",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item\n}\ntype BoxA<U> = Boxed<A, U>\nfn main() {\n    let _b = BoxA(_a: A(), _b: Some(1), c: \"wrong\")\n}",
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "enum alias with open interface arg rejects mismatched associated payload",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nenum EBox<T: Has<U>, U> {\n    One(T, U, T.Item)\n}\ntype EnumA<U> = EBox<A, U>\nfn main() {\n    let n = None\n    let _e = EnumA.One(A(), n, \"wrong\")\n    let _k: i64? = n\n}",
            &[(Code::Mismatch, "\"wrong\"")],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn type_alias_with_concrete_base_and_param_interface_arg_controls_should_keep_existing_behavior() {
    let rows: [AssocNeedleRow; 3] = [
        (
            "valid struct alias with concrete base and param interface arg, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item\n}\ntype BoxA<U> = Boxed<A, U>\nfn main() {\n    let n = None\n    let _b = BoxA(_a: A(), _b: n, c: 42)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "valid enum alias with concrete base and param interface arg, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nenum EBox<T: Has<U>, U> {\n    One(T, U, T.Item)\n}\ntype EnumA<U> = EBox<A, U>\nfn main() {\n    let n = None\n    let _e = EnumA.One(A(), n, 42)\n    let _k: i64? = n\n}",
            &[],
        ),
        (
            "non-conforming struct alias reports E0154, unchanged",
            "interface Has<U> {\n    type Item\n}\nstruct Bad {}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    c: T.Item\n}\ntype BadAlias<U> = Boxed<Bad, U>\nfn main() {\n    let n = None\n    let _b = BadAlias(_a: Bad(), _b: n, c: 42)\n    let _k: i64? = n\n}",
            &[(Code::NotConform, "BadAlias(_a: Bad()")],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

type OwnedAssocNeedleRow = (&'static str, String, &'static [(Code, &'static str)]);

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table covers every positive and mismatch form of expected-type associated-type inference"
)]
fn expected_type_should_infer_generic_param_for_assoc_return() {
    const PRELUDE: &str = "\
interface Has { type Item }
struct Wrap<T> { v: T }
extend<T> Wrap<T>: Has { type Item = T }
struct Two<A: Has, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
fn two<T: Has>(a: T?, b: T.Item?) -> Two<T, T.Item> {
    Two(a: a, b: b)
}
";

    let rows: Vec<OwnedAssocNeedleRow> = vec![
        (
            "issue 871 repro forms infer T from expected type",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p1: Two<Wrap<i64>, i64> = TwoItem(a: None, b: Some(5))\n\
                 \x20   let _p2: [Two<Wrap<i64>, i64>] = [TwoItem(a: None, b: Some(5))]\n\
                 \x20   let mut o = TwoItem(a: Some(Wrap(v: 1)), b: None)\n\
                 \x20   o = TwoItem(a: None, b: Some(5))\n\
                 \x20   let mut xs = [TwoItem(a: Some(Wrap(v: 1)), b: None)]\n\
                 \x20   xs.push(TwoItem(a: None, b: Some(5)))\n\
                 \x20   let _p3: Two<Wrap<i64>, i64> = two(None, Some(5))\n\
                 }}"
            ),
            &[],
        ),
        (
            "reversed assoc return Rev<T.Item, T> infers T",
            format!(
                "{PRELUDE}struct Rev<B, A: Has> {{ b: B?; a: A? }}\n\
                 type RevItem<T> = Rev<T.Item, T>\n\
                 fn rev<T: Has>(b: T.Item?, a: T?) -> Rev<T.Item, T> {{ Rev(b: b, a: a) }}\n\
                 fn main() {{\n\
                 \x20   let _r1: Rev<i64, Wrap<i64>> = rev(Some(5), None)\n\
                 \x20   let _r2: Rev<i64, Wrap<i64>> = RevItem(b: Some(5), a: None)\n\
                 }}"
            ),
            &[],
        ),
        (
            "optional wrap around assoc return infers T",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _o1: Two<Wrap<i64>, i64>? = TwoItem(a: None, b: Some(5))\n\
                 \x20   let _o2: Two<Wrap<i64>, i64>? = two(None, Some(5))\n\
                 }}"
            ),
            &[],
        ),
        (
            "if branches under expected assoc return infer T",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _x: Two<Wrap<i64>, i64> = if true {{\n\
                 \x20       TwoItem(a: None, b: Some(5))\n\
                 \x20   }} else {{\n\
                 \x20       two(None, Some(5))\n\
                 \x20   }}\n\
                 }}"
            ),
            &[],
        ),
        (
            "return tail under expected assoc return infers T",
            format!(
                "{PRELUDE}fn make_alias() -> Two<Wrap<i64>, i64> {{\n\
                 \x20   TwoItem(a: None, b: Some(5))\n\
                 }}\n\
                 fn make_fn() -> Two<Wrap<i64>, i64> {{\n\
                 \x20   two(None, Some(5))\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let _a = make_alias()\n\
                 \x20   let _b = make_fn()\n\
                 }}"
            ),
            &[],
        ),
        (
            "function argument under expected assoc return infers T",
            format!(
                "{PRELUDE}fn consume(_x: Two<Wrap<i64>, i64>) {{}}\n\
                 fn main() {{\n\
                 \x20   consume(TwoItem(a: None, b: Some(5)))\n\
                 \x20   consume(two(None, Some(5)))\n\
                 }}"
            ),
            &[],
        ),
        (
            "generic enum variant alias with assoc return infers T",
            format!(
                "{PRELUDE}enum Box2<A: Has, B> {{ Pair(A?, B?) }}\n\
                 type Box2Item<T> = Box2<T, T.Item>\n\
                 fn main() {{\n\
                 \x20   let _e: Box2<Wrap<i64>, i64> = Box2Item.Pair(None, Some(5))\n\
                 }}"
            ),
            &[],
        ),
        (
            "non-default u8 literal settles through expected assoc return",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _u1: Two<Wrap<u8>, u8> = TwoItem(a: None, b: Some(5))\n\
                 \x20   let _u2: Two<Wrap<u8>, u8> = two(None, Some(5))\n\
                 }}"
            ),
            &[],
        ),
        (
            "generic relay returns Two<T, T.Item> from open alias call",
            format!(
                "{PRELUDE}fn relay<T: Has>() -> Two<T, T.Item> {{\n\
                 \x20   TwoItem(a: None, b: None)\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let _a: Two<Wrap<i64>, i64> = relay()\n\
                 }}"
            ),
            &[],
        ),
        (
            "parameterized bound Has<U> infers T and U in all slot orders",
            String::from(
                "interface Has<U> { type Item }\n\
                 struct A {}\n\
                 extend A: Has<i64?> { type Item = i64 }\n\
                 struct P3<X, Y, Z> { x: X?; y: Y?; z: Z? }\n\
                 fn mk_t_u_item<T: Has<U>, U>(x: T?, y: U?, z: T.Item?) -> P3<T, U, T.Item> { P3(x: x, y: y, z: z) }\n\
                 fn mk_t_item_u<T: Has<U>, U>(x: T?, y: T.Item?, z: U?) -> P3<T, T.Item, U> { P3(x: x, y: y, z: z) }\n\
                 fn mk_item_u_t<T: Has<U>, U>(x: T.Item?, y: U?, z: T?) -> P3<T.Item, U, T> { P3(x: x, y: y, z: z) }\n\
                 fn main() {\n\
                 \x20   let _p1: P3<A, i64?, i64> = mk_t_u_item(None, None, Some(5))\n\
                 \x20   let _p2: P3<A, i64, i64?> = mk_t_item_u(None, Some(5), None)\n\
                 \x20   let _p3: P3<i64, i64?, A> = mk_item_u_t(Some(5), None, None)\n\
                 }",
            ),
            &[],
        ),
        (
            "nested associated type T.Mid.Out infers T in forward, reversed, and optional wrap",
            String::from(
                "interface OutI { type Out }\n\
                 interface MidI { type Mid: OutI }\n\
                 struct Box1<T> { v: T }\n\
                 extend<T> Box1<T>: OutI { type Out = T }\n\
                 struct Outer<T> { v: T }\n\
                 extend<T> Outer<T>: MidI { type Mid = Box1<T> }\n\
                 struct Pair<A, B> { a: A?; b: B? }\n\
                 fn mk<T: MidI>(a: T?, b: T.Mid.Out?) -> Pair<T, T.Mid.Out> { Pair(a: a, b: b) }\n\
                 fn mk_rev<T: MidI>(b: T.Mid.Out?, a: T?) -> Pair<T.Mid.Out, T> { Pair(a: b, b: a) }\n\
                 fn main() {\n\
                 \x20   let _p1: Pair<Outer<i64>, i64> = mk(None, Some(5))\n\
                 \x20   let _p2: Pair<i64, Outer<i64>> = mk_rev(Some(5), None)\n\
                 \x20   let _p3: Pair<Outer<i64>, i64>? = mk(None, Some(5))\n\
                 }",
            ),
            &[],
        ),
        (
            "safe call with assoc return infers T under optional expected type",
            format!(
                "{PRELUDE}struct Holder {{}}\n\
                 extend Holder {{\n\
                 \x20   fn make<T: Has>(self, a: T?, b: T.Item?) -> Two<T, T.Item> {{ Two(a: a, b: b) }}\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let h: Holder? = Some(Holder())\n\
                 \x20   let _ok: Two<Wrap<i64>, i64>? = h?.make(None, Some(5))\n\
                 }}"
            ),
            &[],
        ),
        (
            "double optional accepts explicit Some around assoc return",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _ok: Two<Wrap<i64>, i64>?? = Some(TwoItem(a: None, b: Some(5)))\n\
                 }}"
            ),
            &[],
        ),
        (
            "mismatched expected assoc type reports E0032 at call",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p: Two<Wrap<i64>, string> = TwoItem(a: None, b: Some(5))\n\
                 }}"
            ),
            &[(Code::Mismatch, "TwoItem(a: None, b: Some(5))")],
        ),
        (
            "mismatched argument against inferred T.Item reports E0032 at argument",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p: Two<Wrap<i64>, i64> = TwoItem(a: None, b: Some(\"wrong\"))\n\
                 }}"
            ),
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "optional-wrap expected assoc mismatch reports E0032 at call",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p: Two<Wrap<i64>, string>? = TwoItem(a: None, b: Some(5))\n\
                 }}"
            ),
            &[(Code::Mismatch, "TwoItem(a: None, b: Some(5))")],
        ),
        (
            "optional-wrap argument mismatch reports E0032 at argument",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p: Two<Wrap<i64>, i64>? = TwoItem(a: None, b: Some(\"wrong\"))\n\
                 }}"
            ),
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "double optional rejects unwrapped assoc return with E0032",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _bad: Two<Wrap<i64>, i64>?? = TwoItem(a: None, b: Some(5))\n\
                 }}"
            ),
            &[(Code::Mismatch, "TwoItem(a: None, b: Some(5))")],
        ),
        (
            "safe call with mismatched expected assoc reports E0032 at call",
            format!(
                "{PRELUDE}struct Holder {{}}\n\
                 extend Holder {{\n\
                 \x20   fn make<T: Has>(self, a: T?, b: T.Item?) -> Two<T, T.Item> {{ Two(a: a, b: b) }}\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let h: Holder? = Some(Holder())\n\
                 \x20   let _bad: Two<Wrap<i64>, string>? = h?.make(None, Some(5))\n\
                 }}"
            ),
            &[(Code::Mismatch, "h?.make(None, Some(5))")],
        ),
        (
            "safe call with mismatched argument reports E0032 at argument",
            format!(
                "{PRELUDE}struct Holder {{}}\n\
                 extend Holder {{\n\
                 \x20   fn make<T: Has>(self, a: T?, b: T.Item?) -> Two<T, T.Item> {{ Two(a: a, b: b) }}\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let h: Holder? = Some(Holder())\n\
                 \x20   let _bad: Two<Wrap<i64>, i64>? = h?.make(None, Some(\"wrong\"))\n\
                 }}"
            ),
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "nested T.Mid.Out return mismatch reports E0032 at call",
            String::from(
                "interface OutI { type Out }\n\
                 interface MidI { type Mid: OutI }\n\
                 struct Box1<T> { v: T }\n\
                 extend<T> Box1<T>: OutI { type Out = T }\n\
                 struct Outer<T> { v: T }\n\
                 extend<T> Outer<T>: MidI { type Mid = Box1<T> }\n\
                 struct Pair<A, B> { a: A?; b: B? }\n\
                 fn mk<T: MidI>(a: T?, b: T.Mid.Out?) -> Pair<T, T.Mid.Out> { Pair(a: a, b: b) }\n\
                 fn main() {\n\
                 \x20   let _bad: Pair<Outer<i64>, string> = mk(None, Some(5))\n\
                 }",
            ),
            &[(Code::Mismatch, "mk(None, Some(5))")],
        ),
        (
            "nested T.Mid.Out argument mismatch reports E0032 at argument",
            String::from(
                "interface OutI { type Out }\n\
                 interface MidI { type Mid: OutI }\n\
                 struct Box1<T> { v: T }\n\
                 extend<T> Box1<T>: OutI { type Out = T }\n\
                 struct Outer<T> { v: T }\n\
                 extend<T> Outer<T>: MidI { type Mid = Box1<T> }\n\
                 struct Pair<A, B> { a: A?; b: B? }\n\
                 fn mk<T: MidI>(a: T?, b: T.Mid.Out?) -> Pair<T, T.Mid.Out> { Pair(a: a, b: b) }\n\
                 fn main() {\n\
                 \x20   let _bad: Pair<Outer<i64>, i64> = mk(None, Some(\"wrong\"))\n\
                 }",
            ),
            &[(Code::Mismatch, "\"wrong\"")],
        ),
        (
            "parameterized P3 assoc mismatch reports E0032 at call",
            String::from(
                "interface Has<U> { type Item }\n\
                 struct A {}\n\
                 extend A: Has<i64?> { type Item = i64 }\n\
                 struct P3<X, Y, Z> { x: X?; y: Y?; z: Z? }\n\
                 fn mk_t_u_item<T: Has<U>, U>(x: T?, y: U?, z: T.Item?) -> P3<T, U, T.Item> { P3(x: x, y: y, z: z) }\n\
                 fn main() {\n\
                 \x20   let _bad: P3<A, i64?, string> = mk_t_u_item(None, None, Some(5))\n\
                 }",
            ),
            &[(Code::Mismatch, "mk_t_u_item(None, None, Some(5))")],
        ),
        (
            "generic relay with distinct assoc param reports E0032",
            format!(
                "{PRELUDE}fn relay_bad<T: Has, U: Has>() -> Two<T, U.Item> {{\n\
                 \x20   two(None, None)\n\
                 }}\n\
                 fn main() {{}}"
            ),
            &[(Code::Mismatch, "two(None, None)")],
        ),
        (
            "u8 literal overflow under expected assoc return reports E0040",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _u: Two<Wrap<u8>, u8> = TwoItem(a: None, b: Some(300))\n\
                 }}"
            ),
            &[(Code::IntegerDoesNotFit, "300")],
        ),
        (
            "unbounded RawTwo<Bad, i64> rejects non-conforming assoc return with E0032",
            String::from(
                "interface Has { type Item }\n\
                 struct RawTwo<A, B> { a: A?; b: B? }\n\
                 fn raw_two<T: Has>(a: T?, b: T.Item?) -> RawTwo<T, T.Item> { RawTwo(a: a, b: b) }\n\
                 struct Bad { v: i64 }\n\
                 fn main() {\n\
                 \x20   let _b: RawTwo<Bad, i64> = raw_two(None, Some(5))\n\
                 }",
            ),
            &[(Code::Mismatch, "raw_two(None, Some(5))")],
        ),
        (
            "unbounded RawTwo<Bad, i64>? rejects non-conforming assoc return with E0032",
            String::from(
                "interface Has { type Item }\n\
                 struct RawTwo<A, B> { a: A?; b: B? }\n\
                 fn raw_two<T: Has>(a: T?, b: T.Item?) -> RawTwo<T, T.Item> { RawTwo(a: a, b: b) }\n\
                 struct Bad { v: i64 }\n\
                 fn main() {\n\
                 \x20   let _c: RawTwo<Bad, i64>? = raw_two(None, Some(5))\n\
                 }",
            ),
            &[(Code::Mismatch, "raw_two(None, Some(5))")],
        ),
        (
            "unbound sibling U.Item in expected Triple reports E0032",
            format!(
                "{PRELUDE}struct Triple<A, B, C> {{ a: A?; b: B?; c: C? }}\n\
                 fn mk3<T: Has, U: Has>(a: T?, b: T.Item?, c: U.Item?) -> Triple<T, T.Item, U.Item> {{\n\
                 \x20   Triple(a: a, b: b, c: c)\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let _x: Triple<Wrap<i64>, i64, bool> = mk3(None, None, None)\n\
                 }}"
            ),
            &[(Code::Mismatch, "mk3(None, None, None)")],
        ),
    ];

    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(&src, off))
            })
            .collect();
        codes_row(row, &src, &want);
    }
}

#[test]
fn expected_type_assoc_return_controls_should_keep_existing_errors() {
    const PRELUDE: &str = "\
interface Has { type Item }
struct Wrap<T> { v: T }
extend<T> Wrap<T>: Has { type Item = T }
struct Two<A: Has, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
";

    let rows: Vec<OwnedAssocNeedleRow> = vec![
        (
            "unannotated assoc alias reports E0050, unchanged",
            format!(
                "{PRELUDE}fn main() {{\n\
                 \x20   let _p = TwoItem(a: None, b: Some(5))\n\
                 }}"
            ),
            &[(Code::CannotInfer, "TwoItem(a: None, b: Some(5))")],
        ),
        (
            "un-invertible direct T.Item return reports E0050, unchanged",
            format!(
                "{PRELUDE}fn lone_item<T: Has>(_x: T?) -> T.Item {{\n\
                 \x20   panic(\"unused\")\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let _x: i64 = lone_item(None)\n\
                 }}"
            ),
            &[(Code::CannotInfer, "lone_item(None)")],
        ),
        (
            "non-conforming Two<Bad, i64>? annotation reports E0154, unchanged",
            format!(
                "{PRELUDE}struct Bad {{ v: i64 }}\n\
                 fn main() {{\n\
                 \x20   let _a: Two<Bad, i64>? = TwoItem(a: None, b: Some(5))\n\
                 }}"
            ),
            &[(Code::NotConform, "Bad, i64")],
        ),
        (
            "non-optional safe call reports E0032, unchanged",
            format!(
                "{PRELUDE}struct Holder {{}}\n\
                 extend Holder {{\n\
                 \x20   fn make<T: Has>(self, a: T?, b: T.Item?) -> Two<T, T.Item> {{ Two(a: a, b: b) }}\n\
                 }}\n\
                 fn main() {{\n\
                 \x20   let h: Holder? = Some(Holder())\n\
                 \x20   let _p: Two<Wrap<i64>, i64> = h?.make(None, Some(5))\n\
                 }}"
            ),
            &[(Code::Mismatch, "h?.make(None, Some(5))")],
        ),
    ];

    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(&src, off))
            })
            .collect();
        codes_row(row, &src, &want);
    }
}

#[test]
fn expected_type_should_reject_symbolic_assoc_without_non_assoc_binding() {
    const PRELUDE: &str = "\
interface Has { type Item }
fn lone<T: Has>(_t: T?) -> T.Item? { None }
struct Box<X> { v: X? }
fn box_lone<T: Has>(_t: T?) -> Box<T.Item> { Box(v: None) }
struct Two<X, Y> { a: X?; b: Y? }
fn two_u<A, B: Has>(a: A?, _b: B?) -> Two<A, B.Item> { Two(a: a, b: None) }
";

    let rows: Vec<OwnedAssocNeedleRow> = vec![
        (
            "relay return U.Item? rejects bare Assoc inference with E0050",
            format!("{PRELUDE}fn relay<U: Has>() -> U.Item? {{ lone(None) }}\nfn main() {{}}"),
            &[(Code::CannotInfer, "lone(None)")],
        ),
        (
            "relay_let binding U.Item? rejects bare Assoc inference with E0050",
            format!(
                "{PRELUDE}fn relay_let<U: Has>() {{ let _x: U.Item? = lone(None) }}\nfn main() {{}}"
            ),
            &[(Code::CannotInfer, "lone(None)")],
        ),
        (
            "relay_box return Box<U.Item> rejects bare Assoc inference with E0050",
            format!(
                "{PRELUDE}fn relay_box<U: Has>() -> Box<U.Item> {{ box_lone(None) }}\nfn main() {{}}"
            ),
            &[(Code::CannotInfer, "box_lone(None)")],
        ),
        (
            "partial return Two<i64, U.Item> reports E0032 when A comes from return context",
            format!(
                "{PRELUDE}fn partial<U: Has>() -> Two<i64, U.Item> {{ two_u(None, None) }}\nfn main() {{}}"
            ),
            &[(Code::Mismatch, "two_u(None, None)")],
        ),
        (
            "partial_let Two<i64, U.Item> reports E0032 when A comes from expected type",
            format!(
                "{PRELUDE}fn partial_let<U: Has>() {{ let _x: Two<i64, U.Item> = two_u(None, None) }}\nfn main() {{}}"
            ),
            &[(Code::Mismatch, "two_u(None, None)")],
        ),
        (
            "partial_direct Two<i64, U.Item> reports E0050 for B when A binds from argument",
            format!(
                "{PRELUDE}fn partial_direct<U: Has>() -> Two<i64, U.Item> {{ two_u(1, None) }}\nfn main() {{}}"
            ),
            &[(Code::CannotInfer, "two_u(1, None)")],
        ),
        (
            "relay_call_arg rejects bare Assoc inference with E0050",
            format!(
                "{PRELUDE}fn take<U: Has>(_v: U.Item?) {{}}\n\
                 fn relay_call_arg<U: Has>() {{ take<U>(lone(None)) }}\nfn main() {{}}"
            ),
            &[(Code::CannotInfer, "lone(None)")],
        ),
        (
            "relay_array_elem rejects bare Assoc inference with E0050",
            format!(
                "{PRELUDE}fn relay_array_elem<U: Has>() -> [U.Item?] {{ [lone(None)] }}\nfn main() {{}}"
            ),
            &[(Code::CannotInfer, "lone(None)")],
        ),
    ];

    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(&src, off))
            })
            .collect();
        codes_row(row, &src, &want);
    }
}

#[test]
fn expected_type_should_accept_forwarding_assoc_conformance() {
    const PRELUDE: &str = "\
interface Has { type Item }
struct Wrap<T> { v: T }
extend<U: Has> Wrap<U>: Has { type Item = U.Item }
struct Two<A: Has, B> { a: A?; b: B? }
fn two<T: Has>(a: T?, b: T.Item?) -> Two<T, T.Item> { Two(a: a, b: b) }
struct Rev<B, A: Has> { b: B?; a: A? }
fn rev<T: Has>(b: T.Item?, a: T?) -> Rev<T.Item, T> { Rev(b: b, a: a) }
";

    let rows: Vec<OwnedAssocNeedleRow> = vec![
        (
            "forward Two<Wrap<U>, U.Item> infers T = Wrap<U>",
            format!(
                "{PRELUDE}fn forward<U: Has>() -> Two<Wrap<U>, U.Item> {{\n\
                 \x20   two(None, None)\n\
                 }}\n\
                 fn main() {{}}"
            ),
            &[],
        ),
        (
            "forward_wrap_nested Two<Wrap<Wrap<U>>, U.Item> and Rev infer nested Wrap",
            format!(
                "{PRELUDE}fn forward_nested<U: Has>() -> Two<Wrap<Wrap<U>>, U.Item> {{\n\
                 \x20   two(None, None)\n\
                 }}\n\
                 fn forward_nested_rev<U: Has>() -> Rev<U.Item, Wrap<Wrap<U>>> {{\n\
                 \x20   rev(None, None)\n\
                 }}\n\
                 fn main() {{}}"
            ),
            &[],
        ),
        (
            "forward and forward_rev instantiate with concrete conforming type A",
            format!(
                "{PRELUDE}struct A {{}}\n\
                 extend A: Has {{ type Item = i64 }}\n\
                 fn forward<U: Has>() -> Two<Wrap<U>, U.Item> {{ two(None, None) }}\n\
                 fn forward_rev<U: Has>() -> Rev<U.Item, Wrap<U>> {{ rev(None, None) }}\n\
                 fn main() {{\n\
                 \x20   let _x = forward<A>()\n\
                 \x20   let _y = forward_rev<A>()\n\
                 }}"
            ),
            &[],
        ),
    ];

    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(&src, off))
            })
            .collect();
        codes_row(row, &src, &want);
    }
}

#[test]
fn expected_type_assoc_controls_should_keep_open_and_reversed_behavior() {
    let rows: Vec<OwnedAssocNeedleRow> = vec![
        (
            "forward_rev Rev<U.Item, Wrap<U>> infers T = Wrap<U>, unchanged",
            String::from(
                "interface Has { type Item }\n\
                 struct Wrap<T> { v: T }\n\
                 extend<U: Has> Wrap<U>: Has { type Item = U.Item }\n\
                 struct Rev<B, A: Has> { b: B?; a: A? }\n\
                 fn rev<T: Has>(b: T.Item?, a: T?) -> Rev<T.Item, T> { Rev(b: b, a: a) }\n\
                 fn forward_rev<U: Has>() -> Rev<U.Item, Wrap<U>> { rev(None, None) }\n\
                 fn main() {}",
            ),
            &[],
        ),
        (
            "rev_eq_open unifies two open Rev locals before target settles them, unchanged",
            String::from(
                "interface Has { type Item }\n\
                 struct Rev<B, A: Has> { b: B?; a: A? }\n\
                 fn rev<T: Has>(b: T.Item?, a: T?) -> Rev<T.Item, T> { Rev(b: b, a: a) }\n\
                 fn same<X>(_x: X, _y: X) {}\n\
                 fn pair_rev_eq<U: Has>(target: Rev<U.Item, U>) {\n\
                 \x20   let a = rev(None, None)\n\
                 \x20   let b = rev(None, None)\n\
                 \x20   same(a, b)\n\
                 \x20   same(a, target)\n\
                 }\n\
                 fn main() {}",
            ),
            &[],
        ),
        (
            "partial_concrete Two<i64, i64> reports E0032 at call, unchanged",
            String::from(
                "interface Has { type Item }\n\
                 struct Two<X, Y> { a: X?; b: Y? }\n\
                 fn two_u<A, B: Has>(a: A?, _b: B?) -> Two<A, B.Item> { Two(a: a, b: None) }\n\
                 fn partial_concrete() -> Two<i64, i64> { two_u(None, None) }\n\
                 fn main() {}",
            ),
            &[(Code::Mismatch, "two_u(None, None)")],
        ),
    ];

    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(&src, off))
            })
            .collect();
        codes_row(row, &src, &want);
    }
}

#[test]
fn a_call_should_not_hold_an_associated_type_arg_after_its_local_var_was_reported() {
    // GIVEN an open local variable whose type was already reported as unknown
    // WHEN a generic call passes a bad argument at that variable's associated type before the local
    // settles
    // THEN the call poisons the argument instead of holding it, so no second mismatch reports
    let src = "\
interface Source {
    type Item
}
struct Good: Source {
    type Item = i64
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn f() {
    let mut x = None
    let _ = match x {
        Some(v) => v.missing
        None => 0
    }
    x = put(\"wrong\")
    x = Some(Good())
}
fn main() {}
";
    let (_, ds) = checked(src);
    let got: Vec<Code> = errors(src, &ds).into_iter().map(|(c, _)| c).collect();
    assert_eq!(got, vec![Code::CannotInfer], "diagnostics: {ds:?}");
}

#[test]
fn owner_method_arg_settling_open_receiver_should_check_assoc_arg() {
    let rows: [AssocNeedleRow; 9] = [
        (
            "plain associated type argument after receiver settlement",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, _b: U, c: T.Item) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r: i64 = b.take(k, 42)\n}",
            &[],
        ),
        (
            "optional associated type argument with bare literal after receiver settlement",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take_opt(self, _b: U, c: T.Item?) -> T.Item? {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r: i64? = b.take_opt(k, 42)\n}",
            &[],
        ),
        (
            "optional associated type argument with Some after receiver settlement",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take_opt(self, _b: U, c: T.Item?) -> T.Item? {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r: i64? = b.take_opt(k, Some(42))\n}",
            &[],
        ),
        (
            "mismatched associated type argument after receiver settlement",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, _b: U, c: T.Item) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r = b.take(k, \"bad\")\n}",
            &[(Code::Mismatch, "\"bad\"")],
        ),
        (
            "reversed argument order with matching associated type argument",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, c: T.Item, _b: U) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r: i64 = b.take(42, k)\n}",
            &[],
        ),
        (
            "reversed argument order with mismatched associated type argument",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, c: T.Item, _b: U) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _r = b.take(\"bad\", k)\n}",
            &[(Code::Mismatch, "\"bad\"")],
        ),
        (
            "open receiver type parameter settled by method argument",
            "interface Has {\n    type Item\n}\nstruct A: Has {\n    type Item = i64\n}\nstruct Boxed<T: Has> {\n    _a: T?\n    fn take(self, _a: T, c: T.Item) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let b = Boxed(_a: None)\n    let _r: i64 = b.take(A(), 42)\n}",
            &[],
        ),
        (
            "open integer receiver argument settled to u8 by method argument",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<u8> {\n    type Item = string\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, _b: U, c: T.Item) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = 1\n    let b = Boxed(_a: A(), _b: n)\n    let k: u8 = 2\n    let _r: string = b.take(k, \"ok\")\n}",
            &[],
        ),
        (
            "failed generic method reports return mismatch using resolved associated type",
            "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take<V>(self, _b: U, c: T.Item, _v: V) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: i64? = Some(2)\n    let _x: string = b.take(k, 42, None)\n}",
            &[
                (Code::Mismatch, "b.take(k, 42, None)"),
                (Code::CannotInfer, "take(k, 42, None)"),
            ],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn owner_method_arg_settling_open_receiver_controls_should_keep_existing_behavior() {
    let rows: [AssocNeedleRow; 1] = [(
        "non-conforming receiver settlement reports E0154 without panic, unchanged",
        "interface Has<U> {\n    type Item\n}\nstruct A: Has<i64?> {\n    type Item = i64\n}\nstruct Boxed<T: Has<U>, U> {\n    _a: T\n    _b: U\n    fn take(self, _b: U, c: T.Item) -> T.Item {\n        c\n    }\n}\nfn main() {\n    let n = None\n    let b = Boxed(_a: A(), _b: n)\n    let k: string? = Some(\"x\")\n    let _r = b.take(k, 42)\n}",
        &[(Code::NotConform, "A()")],
    )];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn open_wait_steps_should_scale_linearly_on_wide_closed_bounds() {
    use std::fmt::Write;
    let measure = |k: usize, with_arg: bool| {
        let mut src = String::from(if with_arg {
            "interface Has<X> {}\nstruct A: Has<i64> {}\nstruct Guard<"
        } else {
            "interface Has {}\nstruct A: Has {}\nstruct Guard<"
        });
        for i in 0..k {
            if with_arg {
                let _ = write!(src, "T{i}: Has<i64>, ");
            } else {
                let _ = write!(src, "T{i}: Has, ");
            }
        }
        src.push_str("U> {\n");
        for i in 0..k {
            let _ = writeln!(src, "    _a{i}: T{i}");
        }
        src.push_str("    _u: U\n}\ntype G<U> = Guard<");
        for _ in 0..k {
            src.push_str("A, ");
        }
        src.push_str("U>\nfn main() {\n    let _g = if true {\n        G(");
        for i in 0..k {
            let _ = write!(src, "_a{i}: A(), ");
        }
        src.push_str("_u: 1)\n    } else {\n        G(");
        for i in 0..k {
            let _ = write!(src, "_a{i}: A(), ");
        }
        src.push_str("_u: Some(2))\n    }\n}\n");
        OPEN_WAIT_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "k={k}, with_arg={with_arg}: {ds:?}");
        let steps = OPEN_WAIT_STEPS.get();
        assert!(
            steps > 0,
            "k={k}, with_arg={with_arg}: expected open wait steps"
        );
        steps
    };
    // Sizes 16, 32, and 48 are equally spaced and separate linear from O(k^2) bound scans.
    assert_near_linear(measure(16, false), measure(32, false), measure(48, false));
    assert_near_linear(measure(16, true), measure(32, true), measure(48, true));
}

#[test]
fn open_wait_bound_controls_should_keep_existing_behavior() {
    let rows: [AssocNeedleRow; 6] = [
        (
            "open receiver on plain bound reports E0154 when non-conforming, unchanged",
            "interface Has {}\nstruct A: Has {}\nstruct Guard<T: Has, U> {\n    _a: T\n    _u: U\n}\ntype G<T, U> = Guard<T, U>\nfn main() {\n    let t = None\n    let _g = if true {\n        G(_a: t, _u: 1)\n    } else {\n        G(_a: t, _u: Some(2))\n    }\n    let _k: A? = t\n}",
            &[
                (Code::NotConform, "G(_a: t, _u: 1)"),
                (Code::NotConform, "G(_a: t, _u: Some(2))"),
            ],
        ),
        (
            "open receiver on plain bound settles cleanly when conforming, unchanged",
            "interface Has {}\nstruct A: Has {}\nstruct Guard<T: Has, U> {\n    _a: T?\n    _u: U\n}\ntype G<T, U> = Guard<T, U>\nfn main() {\n    let t = None\n    let _g = if true {\n        G(_a: t, _u: 1)\n    } else {\n        G(_a: t, _u: Some(2))\n    }\n    let _k: A? = t\n}",
            &[],
        ),
        (
            "closed receiver on parameterized bound with open local arg settles cleanly, unchanged",
            "interface Has<V> {}\nstruct A: Has<i64?> {}\nstruct Guard<T: Has<V>, V, U> {\n    _a: T\n    _v: V\n    _u: U\n}\ntype G<V, U> = Guard<A, V, U>\nfn main() {\n    let v = None\n    let _g = if true {\n        G(_a: A(), _v: v, _u: 1)\n    } else {\n        G(_a: A(), _v: v, _u: Some(2))\n    }\n    let _k: i64? = v\n}",
            &[],
        ),
        (
            "closed receiver on parameterized bound with open local arg reports E0154, unchanged",
            "interface Has<V> {}\nstruct A: Has<i64?> {}\nstruct Guard<T: Has<V>, V, U> {\n    _a: T\n    _v: V\n    _u: U\n}\ntype G<V, U> = Guard<A, V, U>\nfn main() {\n    let v = None\n    let _g = if true {\n        G(_a: A(), _v: v, _u: 1)\n    } else {\n        G(_a: A(), _v: v, _u: Some(2))\n    }\n    let _k: string? = v\n}",
            &[
                (Code::NotConform, "G(_a: A(), _v: v, _u: 1)"),
                (Code::NotConform, "G(_a: A(), _v: v, _u: Some(2))"),
            ],
        ),
        (
            "open join with associated type interface argument checks cleanly, unchanged",
            "interface Has {\n    type Item\n}\ninterface Needs<X> {}\nstruct A: Has {\n    type Item = i64\n}\nstruct B: Needs<i64> {}\nstruct Guard<T0: Has, T1: Needs<T0.Item>, U> {\n    _a: T0\n    _b: T1\n    _u: U\n}\ntype G<U> = Guard<A, B, U>\nfn main() {\n    let _g = if true {\n        G(_a: A(), _b: B(), _u: 1)\n    } else {\n        G(_a: A(), _b: B(), _u: Some(2))\n    }\n}",
            &[],
        ),
        (
            "open receiver on closed parameterized bound reports E0154 when non-conforming, unchanged",
            "interface Has<X> {}\nstruct Bad {}\nstruct Guard<T: Has<i64>, U> {\n    _a: T\n    _u: U\n}\ntype G<T, U> = Guard<T, U>\nfn main() {\n    let t = None\n    let _g = if true {\n        G(_a: t, _u: 1)\n    } else {\n        G(_a: t, _u: Some(2))\n    }\n    let _k: Bad? = t\n}",
            &[
                (Code::NotConform, "G(_a: t, _u: 1)"),
                (Code::NotConform, "G(_a: t, _u: Some(2))"),
            ],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

fn phase_two_multi_root_assoc_src(m: usize, direct: bool, bad_last: bool) -> String {
    use std::fmt::Write;
    let u_params = (0..m)
        .map(|j| format!("U{j}"))
        .collect::<Vec<_>>()
        .join(", ");
    let i64_args = vec!["i64"; m].join(", ");
    let mut src = String::from(
        "interface ChainI {\n    type Next\n}\n\
         struct Step<T, U> {\n    _t: T?\n    _u: U?\n}\n",
    );
    for j in 0..=m {
        let _ = writeln!(src, "struct Tag{j} {{}}");
    }
    for j in 0..m {
        let _ = writeln!(
            src,
            "struct Gate{j}<A, X> {{\n    _a: A?\n    _x: X?\n}}\n\
             extend<X> Gate{j}<Tag{j}, X>: ChainI {{\n    type Next = Step<Tag{}, i64>\n}}",
            j + 1
        );
    }
    src.push_str("interface BigI {\n");
    for j in 0..m {
        let _ = writeln!(src, "    type A{j}");
    }
    let _ = writeln!(src, "}}\nstruct Big<{u_params}> {{");
    for j in 0..m {
        let _ = writeln!(src, "    _u{j}: U{j}?");
    }
    let _ = writeln!(src, "}}\nextend Big<{i64_args}>: BigI {{");
    for j in 0..m {
        let _ = writeln!(src, "    type A{j} = bool");
    }
    src.push_str("}\nstruct Tuple<B");
    for j in 0..m {
        let _ = write!(src, ", P{j}, G{j}, N{j}");
    }
    src.push_str(", S0> {\n");
    if !direct {
        src.push_str("    _b: B?\n");
    }
    for j in 0..m {
        let _ = writeln!(src, "    _p{j}: P{j}?\n    _g{j}: G{j}?\n    _n{j}: N{j}?");
    }
    src.push_str("    _s0: S0?\n");
    if direct {
        src.push_str("    _b: B?\n");
    }
    let tuple_init = |out: &mut String| {
        out.push_str(" {\n    Tuple(");
        if !direct {
            out.push_str("_b: None, ");
        }
        for j in 0..m {
            let _ = write!(out, "_p{j}: None, _g{j}: None, _n{j}: None, ");
        }
        out.push_str("_s0: None");
        if direct {
            out.push_str(", _b: None");
        }
        out.push_str(")\n}\n");
    };
    src.push_str("}\nfn mk_a<B: BigI");
    for j in 0..m {
        let _ = write!(src, ", G{j}: ChainI");
    }
    src.push_str(">() -> Tuple<B");
    for j in 0..m {
        let _ = write!(src, ", B.A{j}, G{j}, G{j}.Next");
    }
    src.push_str(", Tag0>");
    tuple_init(&mut src);
    src.push_str("fn mk_b<X");
    for j in 0..m {
        let _ = write!(src, ", U{j}, T{j}");
    }
    let _ = write!(src, ", T{m}>(_x: X) -> Tuple<Big<{u_params}>");
    for j in 0..m {
        let want_p = if bad_last && j == 0 { "string" } else { "bool" };
        let _ = write!(src, ", {want_p}, Gate{j}<T{j}, X>, Step<T{}, U{j}>", j + 1);
    }
    src.push_str(", T0>");
    tuple_init(&mut src);
    src.push_str(
        "fn same<Z>(_a: Z, _b: Z) {}\n\
         fn main() {\n    let x = None\n    same(mk_a(), mk_b(x))\n    let _k: i64? = x\n}\n",
    );
    src
}

#[test]
fn unify_wake_steps_should_scale_linearly_on_phase_two_waves_with_concrete_multi_root_assoc() {
    use crate::check::infer::UNIFY_WAKE_STEPS;

    // GIVEN `m` partial-conformance gates driving `m` Phase-2 waves that bind `?u_0..u_{m-1}` of
    // concrete-conformance `Big<i64, ...>: BigI { type A0..A_{m-1} }`
    // WHEN unified in both direct (`Big` bound before `Assoc`s defer) and indirect (`?b` bound to
    // `Big` after `Assoc`s defer) slot orders
    // THEN `UNIFY_WAKE_STEPS` scales linearly in `m`
    let measure = |m: usize, direct: bool| {
        let src = phase_two_multi_root_assoc_src(m, direct, false);
        UNIFY_WAKE_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "m={m}, direct={direct}: {ds:?}");
        UNIFY_WAKE_STEPS.get()
    };

    // Negative control: mismatched `Big.A0` must still report E0032 once all waves settle.
    let (_, bad_ds) = checked(&phase_two_multi_root_assoc_src(4, true, true));
    assert!(
        bad_ds.iter().any(|d| d.code() == Code::Mismatch),
        "expected E0032 on mismatched Big.A0: {bad_ds:?}"
    );

    assert_near_linear(measure(16, true), measure(32, true), measure(48, true));
    assert_near_linear(measure(16, false), measure(32, false), measure(48, false));
}

#[test]
fn settle_final_held_should_scale_linearly_on_reverse_mut_chain_and_mixed_held_workload() {
    use std::fmt::Write;

    use crate::check::join::{FINAL_POP_CANDIDATES, HELD_FINAL_STEPS};
    use crate::check::mut_args::DEFERRED_CHECK_STEPS;

    // 1. Reverse N-call `mut` chain (`Int`-to-`Int` producer before consumer).
    let measure_reverse_chain = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct Step: Has<i64> { type Item = i64 }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn main() {\n",
        );
        for i in 0..=n {
            let _ = writeln!(src, "    let mut v{i} = 1");
        }
        for i in (0..n).rev() {
            let _ = writeln!(src, "    bump(Step(), v{i}, mut v{})", i + 1);
        }
        let _ = writeln!(src, "    let _u = v{n}\n}}");
        DEFERRED_CHECK_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "reverse chain n={n}: {ds:?}"
        );
        DEFERRED_CHECK_STEPS.get()
    };
    assert_near_linear_for_at(
        "reverse mut chain DEFERRED_CHECK_STEPS: ",
        16,
        measure_reverse_chain,
    );

    // 2. Mixed N defaultable `bump` calls + N waiting held `take` calls.
    let measure_mixed = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = u8 }\n\
             struct B: Has<u8> { type Item = i64 }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\n\
             fn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "    let n{i} = 1");
            let _ = writeln!(src, "    let mut m{i} = 2");
            let _ = writeln!(src, "    take(B(), m{i}, 3)");
            let _ = writeln!(src, "    bump(A(), n{i}, mut m{i})");
        }
        src.push_str("}\n");
        DEFERRED_CHECK_STEPS.set(0);
        HELD_FINAL_STEPS.set(0);
        PUT_BACK_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "mixed n={n}: {ds:?}"
        );
        (
            DEFERRED_CHECK_STEPS.get(),
            HELD_FINAL_STEPS.get(),
            PUT_BACK_STEPS.get(),
        )
    };
    let (m16, m32, m48) = (measure_mixed(16), measure_mixed(32), measure_mixed(48));
    assert_near_linear_for("mixed DEFERRED_CHECK_STEPS: ", m16.0, m32.0, m48.0);
    assert_near_linear_for("mixed HELD_FINAL_STEPS: ", m16.1, m32.1, m48.1);
    assert_near_linear_for("mixed PUT_BACK_STEPS: ", m16.2, m32.2, m48.2);

    // 3. Disjoint mutual 2-cycles (`m / 2` pairs) broken by the `BinaryHeap`.
    let measure_cycles = |m: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = string }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn main() {\n",
        );
        for i in 0..(m / 2) {
            let _ = writeln!(src, "    let mut a{i} = 1");
            let _ = writeln!(src, "    let mut b{i} = 2");
            let _ = writeln!(src, "    bump(A(), a{i}, mut b{i})");
            let _ = writeln!(src, "    bump(A(), b{i}, mut a{i})");
        }
        src.push_str("}\n");
        DEFERRED_CHECK_STEPS.set(0);
        FINAL_POP_CANDIDATES.set(0);
        let (_, ds) = checked(&src);
        let errs = ds
            .iter()
            .filter(|d| d.code() == Code::MutArgumentType)
            .count();
        assert_eq!(errs, m, "cycles m={m}: {ds:?}");
        (DEFERRED_CHECK_STEPS.get(), FINAL_POP_CANDIDATES.get())
    };
    let (c16, c32, c48) = (measure_cycles(16), measure_cycles(32), measure_cycles(48));
    assert_near_linear_for("cycles DEFERRED_CHECK_STEPS: ", c16.0, c32.0, c48.0);
    assert_near_linear_for("cycles FINAL_POP_CANDIDATES: ", c16.1, c32.1, c48.1);
}

#[test]
fn open_open_assocs_should_scale_linearly_on_shared_dag() {
    use std::fmt::Write;

    use crate::check::infer::OPEN_ASSOC_REWRITE_STEPS;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             struct Pair<X, Y> { x: X; y: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn dup<T>(v: T) -> Pair<T, T> { Pair(x: v, y: v) }\n\
             fn take<W>(mut v: Pair<W, i64?>) { v = v }\n\
             fn main() {\n\
                 let a = None\n\
                 let v0 = get_item(a)\n",
        );
        for i in 1..=n {
            let _ = writeln!(src, "    let v{i} = dup(v{})", i - 1);
        }
        let _ = writeln!(
            src,
            "    let mut p = Pair(x: v{n}, y: v0)\n\
                 take(mut p)\n\
                 let _k: A? = a\n\
                 let _u = p\n\
             }}"
        );
        OPEN_ASSOC_REWRITE_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "shared DAG n={n}: {ds:?}"
        );
        OPEN_ASSOC_REWRITE_STEPS.get()
    };

    assert_near_linear_for_at("open_open_assocs shared DAG steps: ", 8, measure);
    let steps_30 = measure(30);
    assert!(
        steps_30 < 500,
        "shared DAG at n=30 should stay linear: {steps_30}"
    );
}

#[test]
fn settle_final_held_should_scale_linearly_on_concrete_held_and_wide_roots() {
    use std::fmt::Write;

    use crate::check::infer::KAHN_ROOT_STEPS;
    use crate::check::join::HELD_FINAL_STEPS;

    // 1. Concrete-ready held arguments should seed without quadratic `contains` scans.
    let measure_concrete_held = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = i64 }\n\
             fn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\n\
             fn main() {\n\
                 let n = None\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "    take(A(), n, {i})");
        }
        src.push_str("    let _k: i64? = n\n}\n");
        HELD_FINAL_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "concrete held n={n}: {ds:?}"
        );
        HELD_FINAL_STEPS.get()
    };
    assert_near_linear_for_at(
        "concrete-ready held HELD_FINAL_STEPS: ",
        16,
        measure_concrete_held,
    );

    // 2. Wide argument with `k` distinct open output roots should deduplicate in O(k).
    let measure_wide_roots = |k: usize| {
        let mut src = String::from("interface Has<U> { type Item }\nstruct Wide<");
        for i in 0..k {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "T{i}");
        }
        src.push_str("> { ");
        for i in 0..k {
            if i > 0 {
                src.push_str("; ");
            }
            let _ = write!(src, "_v{i}: T{i}");
        }
        src.push_str(" }\nstruct A: Has<i64> { type Item = Wide<");
        for i in 0..k {
            if i > 0 {
                src.push_str(", ");
            }
            src.push_str("i64");
        }
        src.push_str(
            "> }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn main() {\n\
                 let n = 1\n\
                 let mut w = Wide(",
        );
        for i in 0..k {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "_v{i}: {i}");
        }
        src.push_str(")\n    bump(A(), n, mut w)\n    let _u = w\n}\n");
        KAHN_ROOT_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide roots k={k}: {ds:?}"
        );
        KAHN_ROOT_STEPS.get()
    };
    assert_near_linear_for_at(
        "wide output roots KAHN_ROOT_STEPS: ",
        16,
        measure_wide_roots,
    );
}

#[test]
fn settle_final_held_should_scale_linearly_on_shared_root_reblock_fanout() {
    use std::fmt::Write;

    use crate::check::join::FINAL_POP_CANDIDATES;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             interface Has2<U, V> { type Item }\n\
             struct Tri<X, Y, Z> { _x: X; _y: Y; _z: Z }\n\
             struct Wrap<X> { _x: X }\n\
             extend<X> Wrap<X>: Has<i64> { type Item = X? }\n\
             extend<X> Wrap<X>: Has2<i64, i64> { type Item = X? }\n\
             struct TriWrap<X> { _x: X }\n\
             extend<X> TriWrap<X>: Has<i64> { type Item = Tri<i64, X?, i64> }\n\
             extend<X> TriWrap<X>: Has2<i64, i64> { type Item = Tri<i64, X?, i64> }\n\
             struct D: Has<i64> { type Item = bool }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn bump2<T: Has2<U, V>, U, V>(_a: T, _b: U, _c: V, mut d: T.Item) { d = d }\n\
             fn main() {\n\
                 let r = 1\n",
        );
        for i in 1..=n {
            let _ = writeln!(
                src,
                "    let a{i} = 1\n\
                     let q{i} = 1\n\
                     let r{i} = 1\n\
                     let mut k{i} = 1\n\
                     let mut v{i} = None\n\
                     let mut b{i} = 1\n\
                     let mut tq{i} = Tri(_x: k{i}, _y: v{i}, _z: b{i})"
            );
        }
        src.push_str("    bump(Wrap(_x: r), a1, mut v1)\n");
        for i in 1..=n {
            let _ = writeln!(
                src,
                "    let mut w{i} = true\n    bump(D(), r, mut w{i})\n    let _uw{i} = w{i}"
            );
        }
        src.push_str("    bump(TriWrap(_x: r1), q1, mut tq1)\n");
        for i in 2..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    bump2(Wrap(_x: r), a{i}, k{prev}, mut v{i})");
            let _ = writeln!(
                src,
                "    bump2(TriWrap(_x: r{i}), q{i}, b{prev}, mut tq{i})"
            );
        }
        for i in 1..=n {
            let _ = writeln!(src, "    let _utq{i} = tq{i}\n    let _uv{i} = v{i}");
        }
        src.push_str("}\n");
        FINAL_POP_CANDIDATES.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "reblock fanout n={n}: {ds:?}"
        );
        FINAL_POP_CANDIDATES.get()
    };

    assert_near_linear_for_at(
        "shared-root reblock fanout FINAL_POP_CANDIDATES: ",
        16,
        measure,
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred tied associated-type cases"
)]
fn tied_assoc_arg_should_defer_and_report_mismatch_once_settled() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "tied_mixed_join_mismatch",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, t: Two<V, T.Item>) { print(t.b) }\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, Two(a: true, b: false))\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 14))],
        ),
        (
            "tied_optional_mismatch",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>?) {}\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, Two(a: true, b: false))\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 14))],
        ),
        (
            "tied_array_optional_mismatch",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: [Two<V, T.Item>?]) {}\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, [Two(a: true, b: false)])\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 14))],
        ),
        (
            "tied_int_settles_u8",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = string }\n\
             extend A: Has<u8> { type Item = bool }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, t: Two<V, T.Item>) { print(t.b) }\n\
             fn main() {\n\
                 let m = 1\n\
                 take(A(), m, Two(a: true, b: false))\n\
                 let _k: u8 = m\n\
             }\n",
            vec![],
        ),
        (
            "tied_open_arg_known_want_valid",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(A(), Two(a: true, b: get_item(a)))\n\
                 let _k: B? = a\n\
             }\n",
            vec![],
        ),
        (
            "tied_unrelated_open_any_v",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let m = 1\n\
                 let x = None\n\
                 take(A(), m, Two(a: x, b: x))\n\
             }\n",
            vec![],
        ),
        (
            "openable_w_settled_keeps_tied_arg",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<W> { v: W }\n\
             fn make3<T: Has<U>, U, V, W>(_a: T, _u: U, _t: Two<V, T.Item>, w: W) -> Box<W> { Box(v: w) }\n\
             fn main() {\n\
                 let n = None\n\
                 let _xs = [make3(A(), n, Two(a: true, b: false), 1), Box(v: Some(2))]\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (8, 26))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of late optional associated-type cases"
)]
fn late_assoc_arg_should_defer_and_preserve_single_wrap() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "late_if_mixed_join_mismatch",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, if true { Two(a: true, b: false) } else { Two(a: false, b: true) })\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 14))],
        ),
        (
            "late_int_only_assoc_mismatch",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct C {\n\
                 fn make(self, n: i64) -> i64 { n }\n\
             }\n\
             fn take<T: Has<U>, U, V, W>(_a: T, _u: U, _v: V, _w: W, _t: Two<V, Two<W, T.Item>>?) {}\n\
             fn main() {\n\
                 let m = 1\n\
                 let c: C? = None\n\
                 take(A(), m, true, 1, c?.make(1))\n\
             }\n",
            vec![(Code::Mismatch, (11, 23))],
        ),
        (
            "late_opt_whole_mismatch",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct C {\n\
                 fn make(self, n: i64) -> Two<bool, Two<i64, string>> {\n\
                     Two(a: true, b: Two(a: n, b: \"ok\"))\n\
                 }\n\
             }\n\
             fn take<T: Has, V, W>(_a: T?, _t: Two<V, Two<W, T.Item>>?) {}\n\
             fn main() {\n\
                 let a = None\n\
                 let c: C? = None\n\
                 take(a, c?.make(1))\n\
                 let _k: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (13, 9))],
        ),
        (
            "late_opt_payload_mismatch",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V, W>(_a: T?, _t: Two<V, Two<W, T.Item>>?) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(a, if true { Two(a: true, b: Two(a: 1, b: 9)) } else { Two(a: false, b: Two(a: 2, b: 8)) })\n\
                 let _k: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (7, 9))],
        ),
        (
            "late_opt_arg_open_assoc_valid",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(A(), if true { Two(a: true, b: get_item(a)) } else { Two(a: false, b: get_item(a)) })\n\
                 let _k: B? = a\n\
             }\n",
            vec![],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }

    let whole_src = "interface Has { type Item }\n\
         struct A: Has { type Item = string }\n\
         struct Two<X, Y> { a: X; b: Y }\n\
         struct C {\n\
             fn make(self, n: i64) -> Two<bool, Two<i64, string>> {\n\
                 Two(a: true, b: Two(a: n, b: \"ok\"))\n\
             }\n\
         }\n\
         fn take<T: Has, V, W>(_a: T?, _t: Two<V, Two<W, T.Item>>?) {}\n\
         fn main() {\n\
             let a = None\n\
             let c: C? = None\n\
             take(a, c?.make(1))\n\
             let _k: A? = a\n\
         }\n";
    let (program, ds) = checked(whole_src);
    if !ds.is_empty() {
        red.push(format!("row `late_opt_whole_valid`: unexpected {ds:?}"));
    } else if let Some(program) = program {
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function should exist");
        let call_arg = main.body.stmts.iter().find_map(|stmt| match stmt {
            tir::Stmt::Expr(expr) => match &expr.kind {
                tir::ExprKind::Call { args, .. } => args.get(1),
                _ => None,
            },
            _ => None,
        });
        match call_arg {
            Some(arg)
                if !matches!(arg.kind, tir::ExprKind::Wrap(_))
                    && matches!(arg.kind, tir::ExprKind::IfSome { .. }) => {}
            other => red.push(format!(
                "row `late_opt_whole_valid`: wanted direct IfSome arg, found {:?}",
                other.map(|e| &e.kind)
            )),
        }
    }

    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of openable dependent-argument cases in both orders"
)]
fn openable_call_should_validate_or_exclude_dependent_arguments() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "openable_concrete_diff_item_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, 999), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "openable_concrete_diff_item_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, 999)]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "openable_held_diff_item_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), 1, 999), b]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_held_diff_item_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), 1, 999)]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_held_only_opt_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), 1, \"ok\"), b]\n\
             }\n",
            vec![(Code::Mismatch, (7, 11)), (Code::NotConform, (7, 17))],
        ),
        (
            "openable_held_only_opt_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), 1, \"ok\")]\n\
             }\n",
            vec![(Code::Mismatch, (7, 11)), (Code::NotConform, (7, 20))],
        ),
        (
            "openable_late_assoc_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, Two<i64, string>> { Two(a: true, b: Two(a: n, b: \"ok\")) } }\n\
             fn make<T: Has<U>, U, V, W>(_a: T, _u: U, w: W, _v: V, _t: Two<V, Two<W, T.Item>>?) -> Box<W> { Box(v: w) }\n\
             fn main() {\n\
                 let n = None\n\
                 let c: C? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), n, 1, true, c?.make(1)), b]\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (11, 11))],
        ),
        (
            "openable_late_assoc_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, Two<i64, string>> { Two(a: true, b: Two(a: n, b: \"ok\")) } }\n\
             fn make<T: Has<U>, U, V, W>(_a: T, _u: U, w: W, _v: V, _t: Two<V, Two<W, T.Item>>?) -> Box<W> { Box(v: w) }\n\
             fn main() {\n\
                 let n = None\n\
                 let c: C? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), n, 1, true, c?.make(1))]\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (11, 11))],
        ),
        (
            "openable_late_non_assoc_forward",
            "struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, i64> { Two(a: true, b: n) } }\n\
             fn make<W, V>(w: W, _v: V, _t: Two<V, W>?) -> Box<W> { Box(v: w) }\n\
             fn main() {\n\
                 let c: C? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(1, true, c?.make(1)), b]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_late_non_assoc_reverse",
            "struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, i64> { Two(a: true, b: n) } }\n\
             fn make<W, V>(w: W, _v: V, _t: Two<V, W>?) -> Box<W> { Box(v: w) }\n\
             fn main() {\n\
                 let c: C? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(1, true, c?.make(1))]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_u_with_tied_dep",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = bool }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _t: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), 1, Two(a: true, b: false)), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }

    for (row, array_expr) in [
        (
            "openable_concrete_wraps_once_forward",
            "[make(A(), x, 999), b]",
        ),
        (
            "openable_concrete_wraps_once_reverse",
            "[b, make(A(), x, 999)]",
        ),
    ] {
        let src = format!(
            "interface Has<U> {{ type Item }}\n\
             struct A: Has<i64> {{ type Item = i64 }}\n\
             extend A: Has<i64?> {{ type Item = i64? }}\n\
             struct Box<U> {{ v: U }}\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> {{ Box(v: u) }}\n\
             fn main() {{\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = {array_expr}\n\
             }}\n"
        );
        let printed = lowered(&src);
        let wanted = "(call make<A, i64?> (struct A) (wrap x#0) (wrap 999))";
        if !printed.contains(wanted) {
            red.push(format!(
                "row `{row}`: missing `{wanted}` in TIR `{printed}`"
            ));
        }
    }

    for (row, array_expr) in [
        (
            "openable_explicit_some_two_item_forward",
            "[TwoItem(a: Some(Wrap(v: 1)), b: Some(1)), Two<Wrap<i64?>, i64?>(a: None, b: None)]",
        ),
        (
            "openable_explicit_some_two_item_reverse",
            "[Two<Wrap<i64?>, i64?>(a: None, b: None), TwoItem(a: Some(Wrap(v: 1)), b: Some(1))]",
        ),
    ] {
        let src = format!(
            "interface Has {{ type Item }}\n\
             struct Wrap<T>: Has {{ v: T; type Item = T }}\n\
             struct Two<A, B> {{ a: A?; b: B? }}\n\
             type TwoItem<T> = Two<T, T.Item>\n\
             fn main() {{\n\
                 let _xs = {array_expr}\n\
             }}\n"
        );
        let printed = lowered(&src);
        let wanted = "(struct Two (wrap (struct Wrap (wrap 1))) (wrap (wrap 1)))";
        if !printed.contains(wanted) {
            red.push(format!(
                "row `{row}`: missing `{wanted}` in TIR `{printed}`"
            ));
        }
    }

    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_assoc_arg_controls_should_stay_unchanged() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "tied_mixed_join_valid, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, t: Two<V, T.Item>) { print(t.b) }\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, Two(a: true, b: \"ok\"))\n\
                 let _k: i64? = n\n\
             }\n",
            vec![],
        ),
        (
            "tied_unsettled_any_local, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, Two(a: true, b: false))\n\
             }\n",
            vec![(Code::CannotInfer, (6, 9))],
        ),
        (
            "tied_rejected_mut_param_no_never_cascade, unchanged",
            "interface Has { type Item }\n\
             interface Marker {}\n\
             struct A: Has { type Item = string }\n\
             struct Bad {}\n\
             struct Three<X, Y, Z> { a: X; b: Y; c: Z }\n\
             fn take<T: Has, U, V: Marker>(_a: T, mut _v: V, _t: Three<U, V, T.Item>) { _v = _v }\n\
             fn main() {\n\
                 let mut b = Bad()\n\
                 take(A(), mut b, Three(a: true, b: b, c: \"ok\"))\n\
                 let _ub = b\n\
             }\n",
            vec![(Code::NotConform, (9, 15))],
        ),
        (
            "concrete_t_item_guides_if_join, unchanged",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 take(A(), if true { Two(a: true, b: 1) } else { Two(a: false, b: 2) })\n\
             }\n",
            vec![],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn late_assoc_arg_controls_should_stay_unchanged() {
    let early_if_src = "interface Has { type Item }\n\
         struct A: Has { type Item = string }\n\
         struct Two<X, Y> { a: X; b: Y }\n\
         fn take<T: Has, V, W>(_a: T?, _t: Two<V, Two<W, T.Item>>?) {}\n\
         fn main() {\n\
             let a = None\n\
             take(a, if true { Two(a: true, b: Two(a: 1, b: \"ok\")) } else { Two(a: false, b: Two(a: 2, b: \"no\")) })\n\
             let _k: A? = a\n\
         }\n";
    let (program, ds) = checked(early_if_src);
    assert!(
        ds.is_empty(),
        "row `early_if_opt_payload_valid`: unexpected {ds:?}"
    );
    let program = program.expect("clean check should produce TIR");
    let main = program
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main function should exist");
    let call_arg = main.body.stmts.iter().find_map(|stmt| match stmt {
        tir::Stmt::Expr(expr) => match &expr.kind {
            tir::ExprKind::Call { args, .. } => args.get(1),
            _ => None,
        },
        _ => None,
    });
    assert!(
        matches!(
            call_arg,
            Some(arg)
                if matches!(
                    &arg.kind,
                    tir::ExprKind::If {
                        then_block,
                        else_block: Some(else_block),
                        ..
                    } if matches!(
                        then_block.value.as_deref().map(|e| &e.kind),
                        Some(tir::ExprKind::Wrap(_))
                    ) && matches!(
                        else_block.value.as_deref().map(|e| &e.kind),
                        Some(tir::ExprKind::Wrap(_))
                    )
                )
        ),
        "row `early_if_opt_payload_valid`: wanted If {{ Wrap, Wrap }}, found {:?}",
        call_arg.map(|e| &e.kind)
    );

    let late_pick_src = "interface Has { type Item }\n\
         struct A: Has { type Item = string }\n\
         struct Two<X, Y> { a: X; b: Y }\n\
         interface PickI { fn pick(self) -> i64 }\n\
         interface PickS { fn pick(self) -> string }\n\
         struct Picker {}\n\
         extend Picker: PickI { fn pick(self) -> i64 { 1 } }\n\
         extend Picker: PickS { fn pick(self) -> string { \"no\" } }\n\
         fn make_two(n: i64) -> Two<bool, Two<i64, string>> { Two(a: true, b: Two(a: n, b: \"ok\")) }\n\
         fn take<T: Has, V, W>(_a: T?, _t: Two<V, Two<W, T.Item>>?) {}\n\
         fn main() {\n\
             let a = None\n\
             let p = Picker()\n\
             take(a, make_two(p.pick()))\n\
             let _k: A? = a\n\
         }\n";
    let (program, ds) = checked(late_pick_src);
    assert!(
        ds.is_empty(),
        "row `late_pick_opt_payload_valid`: unexpected {ds:?}"
    );
    let program = program.expect("clean check should produce TIR");
    let main = program
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main function should exist");
    let call_arg = main.body.stmts.iter().find_map(|stmt| match stmt {
        tir::Stmt::Expr(expr) => match &expr.kind {
            tir::ExprKind::Call { args, .. } => args.get(1),
            _ => None,
        },
        _ => None,
    });
    assert!(
        matches!(
            call_arg,
            Some(arg) if matches!(&arg.kind, tir::ExprKind::Wrap(_))
        ),
        "row `late_pick_opt_payload_valid`: wanted Wrap(...), found {:?}",
        call_arg.map(|e| &e.kind)
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged control cases for openable dependent arguments"
)]
fn openable_call_controls_should_stay_unchanged() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "openable_concrete_same_item_forward, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64 }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, 999), b]\n\
             }\n",
            vec![],
        ),
        (
            "openable_concrete_same_item_reverse, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64 }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, 999)]\n\
             }\n",
            vec![],
        ),
        (
            "openable_held_required_type, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs: [Box<i64?>] = [make(A(), 1, \"ok\"), b]\n\
             }\n",
            vec![],
        ),
        (
            "openable_mut_dependent, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = string }\n\
             struct Box<U> { v: U }\n\
             fn make_mut<T: Has<U>, U>(_a: T, u: U, mut v: T.Item) -> Box<U> { v = v; Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let mut v = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make_mut(A(), x, mut v), b]\n\
                 let _uv = v\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "openable_w_settled_keeps_mut_arg, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = i64 }\n\
             struct Box<W> { v: W }\n\
             fn make3_mut<T: Has<U>, U, W>(_a: T, _u: U, mut v: T.Item, w: W) -> Box<W> { v = v; Box(v: w) }\n\
             fn main() {\n\
                 let n = None\n\
                 let mut v = \"wrong\"\n\
                 let _xs = [make3_mut(A(), n, mut v, 1), Box(v: Some(2))]\n\
                 let _k: i64? = n\n\
                 let _uv = v\n\
             }\n",
            vec![(Code::Mismatch, (8, 11)), (Code::MutArgumentType, (8, 34))],
        ),
        (
            "openable_tied_arg_in_of, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = bool }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<V> { v: V }\n\
             fn make_v<T: Has<U>, U, V>(_a: T, _u: U, t: Two<V, T.Item>) -> Box<V> { Box(v: t.a) }\n\
             fn main() {\n\
                 let n = None\n\
                 let _xs = [make_v(A(), n, Two(a: 1, b: false)), Box(v: Some(2))]\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "changed_optional_dep_rejected, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let z: i64? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, z), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "changed_array_optional_dep_rejected, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = [i64?] }\n\
             extend A: Has<i64?> { type Item = [i64??] }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, [Some(1)]), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "unchanged_explicit_some_none_preserved, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Some(None)), b]\n\
             }\n",
            vec![],
        ),
        (
            "explicit_option_some_non_optional_inner, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Option.Some(1)), b]\n\
             }\n",
            vec![],
        ),
        (
            "explicit_option_typed_some_non_optional_inner, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Option<i64>.Some(1)), b]\n\
             }\n",
            vec![],
        ),
        (
            "explicit_alias_opt_some_non_optional_inner, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             type Opt<X> = X?\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Opt.Some(1)), b]\n\
             }\n",
            vec![],
        ),
        (
            "method_call_non_some_dependent_rejected, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             struct S { fn val(self) -> i64 { 1 } }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let s = S()\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, s.val()), b]\n\
             }\n",
            vec![(Code::Mismatch, (11, 11))],
        ),
        (
            "implicit_wrap_literal_changed_item_rejected, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, 1), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "two_item_implicit_wrap_literal_rejected, unchanged",
            "interface Has { type Item }\n\
             struct Wrap<T>: Has { v: T; type Item = T }\n\
             struct Two<A, B> { a: A?; b: B? }\n\
             type TwoItem<T> = Two<T, T.Item>\n\
             fn main() {\n\
                 let _xs = [TwoItem(a: Some(Wrap(v: 1)), b: 1), Two<Wrap<i64?>, i64?>(a: None, b: None)]\n\
             }\n",
            vec![(Code::Mismatch, (6, 11))],
        ),
        (
            "unchanged_nested_two_int_preserved, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Two(a: true, b: 1)), b]\n\
             }\n",
            vec![],
        ),
        (
            "unchanged_nested_two_some_none_preserved, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item?>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Two(a: true, b: Some(None))), b]\n\
             }\n",
            vec![],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_arg_final_kahn_should_order_producers_before_consumers() {
    let decls = "interface Has<U> { type Item }\n\
         struct A: Has<i64> { type Item = u8 }\n\
         struct B: Has<i64> { type Item = string }\n\
         extend B: Has<u8> { type Item = bool }\n\
         struct Two<X, Y> { a: X; b: Y }\n\
         fn bump<T: Has<U>, U>(_a: T, _u: U, mut c: T.Item) { c = c }\n\
         fn take_h<T: Has<U>, U>(_a: T, _u: U, _c: T.Item) {}\n\
         fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n";
    let mut red = Vec::new();
    for (row, src) in [
        (
            "mut_arg_to_tied_arg_producer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let mut m = 2\n\
                     bump(A(), n, mut m)\n\
                     take(B(), m, Two(a: true, b: false))\n\
                     let _um = m\n\
                 }}\n"
            ),
        ),
        (
            "mut_arg_to_tied_arg_consumer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let mut m = 2\n\
                     take(B(), m, Two(a: true, b: false))\n\
                     bump(A(), n, mut m)\n\
                     let _um = m\n\
                 }}\n"
            ),
        ),
        (
            "tied_arg_to_mut_arg_producer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let m = 2\n\
                     let mut w = true\n\
                     take(A(), n, Two(a: true, b: m))\n\
                     bump(B(), m, mut w)\n\
                     let _uw = w\n\
                 }}\n"
            ),
        ),
        (
            "tied_arg_to_mut_arg_consumer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let m = 2\n\
                     let mut w = true\n\
                     bump(B(), m, mut w)\n\
                     take(A(), n, Two(a: true, b: m))\n\
                     let _uw = w\n\
                 }}\n"
            ),
        ),
        (
            "tied_arg_to_held_producer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let m = 2\n\
                     take(A(), n, Two(a: true, b: m))\n\
                     take_h(B(), m, true)\n\
                 }}\n"
            ),
        ),
        (
            "tied_arg_to_held_consumer_first",
            format!(
                "{decls}fn main() {{\n\
                     let n = 1\n\
                     let m = 2\n\
                     take_h(B(), m, true)\n\
                     take(A(), n, Two(a: true, b: m))\n\
                 }}\n"
            ),
        ),
    ] {
        let (program, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted []"));
        }
        if program.is_none() {
            red.push(format!("row `{row}`: clean check should produce TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_arg_left_waiting_should_poison_non_local_open_vars() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "tied_arg_left_waiting_poisons_non_local",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let n = None\n\
                 take(A(), n, Two(a: true, b: None))\n\
             }\n",
            vec![(Code::CannotInfer, (6, 9))],
        ),
        (
            "tied_arg_left_waiting_open_arg",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(A(), Two(a: true, b: get_item(a)))\n\
             }\n",
            vec![(Code::CannotInfer, (8, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_loop_should_scale_linearly_on_wide_generic_call() {
    use std::fmt::Write;

    use crate::check::generic::TIED_BIND_COPIES;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn wide<T: Has<U>, U",
        );
        for i in 0..n {
            let _ = write!(src, ", V{i}");
        }
        src.push_str(">(_a: T, _u: U");
        for i in 0..n {
            let _ = write!(src, ", _t{i}: Two<V{i}, T.Item>");
        }
        src.push_str(") {}\nfn main() {\n    let n = None\n    wide(A(), n");
        for i in 0..n {
            if i + 1 == n {
                src.push_str(", Two(a: true, b: false)");
            } else {
                src.push_str(", Two(a: true, b: \"ok\")");
            }
        }
        src.push_str(")\n    let _k: i64? = n\n}\n");
        TIED_BIND_COPIES.set(0);
        let (_, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(
            found,
            vec![Code::Mismatch],
            "wide tied call n={n} should report last-argument mismatch"
        );
        TIED_BIND_COPIES.get()
    };

    assert_near_linear_for_at("wide tied call TIED_BIND_COPIES: ", 16, measure);
}

#[test]
fn deferred_tied_chain_should_scale_linearly_in_final_settlement() {
    use std::fmt::Write;

    use crate::check::mut_args::DEFERRED_CHECK_STEPS;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct Seed: Has<i64> { type Item = u8 }\n\
             struct Step: Has<u8> { type Item = u8 }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let v0 = 1\n",
        );
        for i in 1..=n {
            let _ = writeln!(src, "    let v{i} = 1");
        }
        for i in (2..=n).rev() {
            let prev = i - 1;
            let _ = writeln!(src, "    take(Step(), v{prev}, Two(a: true, b: v{i}))");
        }
        src.push_str("    take(Seed(), v0, Two(a: true, b: v1))\n}\n");
        DEFERRED_CHECK_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "reverse tied chain n={n}: {ds:?}"
        );
        DEFERRED_CHECK_STEPS.get()
    };

    assert_near_linear_for_at("deferred tied chain DEFERRED_CHECK_STEPS: ", 16, measure);
}

#[test]
fn concrete_tied_assoc_should_guide_non_nested_join_arguments() {
    let mut red = Vec::new();
    for (row, src) in [
        (
            "concrete_t_item_guides_two_ctor",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 take(A(), Two(a: true, b: 1))\n\
             }\n",
        ),
        (
            "concrete_t_item_guides_block_wrapped_ctor",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 take(A(), { Two(a: true, b: 1) })\n\
             }\n",
        ),
        (
            "concrete_t_item_guides_block_with_stmt_ctor",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 take(A(), { let _x = 0; Two(a: true, b: 1) })\n\
             }\n",
        ),
        (
            "concrete_t_item_guides_optional_param_ctor",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>?) {}\n\
             fn main() {\n\
                 take(A(), Some(Two(a: true, b: 1)))\n\
             }\n",
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted []"));
            continue;
        }
        let printed = program.expect("clean check should produce TIR").to_string();
        if !printed.contains("(struct Two true (wrap 1))") {
            red.push(format!(
                "row `{row}`: missing `(struct Two true (wrap 1))` in TIR `{printed}`"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn openable_call_should_keep_unchanged_optional_dependents() {
    let mut red = Vec::new();
    for (row, src, wanted_tir) in [
        (
            "unchanged_optional_dep_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let z: i64? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, z), b]\n\
             }\n",
            "(call make<A, i64?> (struct A) (wrap x#0) z#1)",
        ),
        (
            "unchanged_optional_dep_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let z: i64? = None\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, z)]\n\
             }\n",
            "(call make<A, i64?> (struct A) (wrap x#0) z#1)",
        ),
        (
            "unchanged_array_optional_dep",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = [i64?] }\n\
             extend A: Has<i64?> { type Item = [i64?] }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, [Some(1)]), b]\n\
             }\n",
            "(call make<A, i64?> (struct A) (wrap x#0) (array (wrap 1)))",
        ),
        (
            "unchanged_implicit_wrap_optional_dep",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, 1), b]\n\
             }\n",
            "(call make<A, i64?> (struct A) (wrap x#0) (wrap 1))",
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted []"));
            continue;
        }
        let printed = program.expect("clean check should produce TIR").to_string();
        if !printed.contains(wanted_tir) {
            red.push(format!(
                "row `{row}`: missing `{wanted_tir}` in TIR `{printed}`"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn openable_call_should_reject_explicit_some_with_optional_payload() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "explicit_some_none_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Some(None)), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "explicit_some_none_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, Some(None))]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "explicit_some_int_triple_wrap",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Some(1)), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "explicit_option_some_int_triple_wrap",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Option.Some(1)), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "explicit_some_if_triple_wrap",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Item?) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Some(if true { 1 } else { 2 })), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "two_item_nested_some_triple_wrap",
            "interface Has { type Item }\n\
             struct Wrap<T>: Has { v: T; type Item = T }\n\
             struct Two<A, B> { a: A?; b: B? }\n\
             type TwoItem<T> = Two<T, T.Item>\n\
             fn main() {\n\
                 let _xs = [TwoItem(a: Some(Wrap(v: Some(1))), b: Some(1)), Two<Wrap<i64??>, i64??>(a: None, b: None)]\n\
             }\n",
            vec![(Code::Mismatch, (6, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_owner_open_assoc_should_defer_until_owner_settles() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "owner_open_assoc_valid",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct BoxU<U> {\n\
                 u: U\n\
                 fn take<V>(self, _t: [Two<V, U>]) {}\n\
             }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn main() {\n\
                 let a = None\n\
                 let b = BoxU(u: get_item(a))\n\
                 b.take([Two(a: true, b: Some(1))])\n\
                 let _k: A? = a\n\
             }\n",
            vec![],
        ),
        (
            "owner_open_assoc_mismatch",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct BoxU<U> {\n\
                 u: U\n\
                 fn take<V>(self, _t: [Two<V, U>]) {}\n\
             }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn main() {\n\
                 let a = None\n\
                 let b = BoxU(u: get_item(a))\n\
                 b.take([Two(a: true, b: Some(1))])\n\
                 let _k: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (12, 8))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn deferred_tied_arg_should_reregister_across_two_open_stages() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "report_tied_arg_two_stage_reregister_valid, unchanged",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T?, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 let b = None\n\
                 take(a, Two(a: true, b: get_item(b)))\n\
                 let _ka: A? = a\n\
                 let _kb: B? = b\n\
             }\n",
            vec![],
        ),
        (
            "report_tied_arg_two_stage_reregister_mismatch, unchanged",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct B: Has { type Item = i64 }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T?, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 let b = None\n\
                 take(a, Two(a: true, b: get_item(b)))\n\
                 let _ka: A? = a\n\
                 let _kb: B? = b\n\
             }\n",
            vec![(Code::Mismatch, (10, 9))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn deferred_tied_arg_should_skip_when_open_var_already_reported() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "report_tied_arg_stage_two_reported_open_skips, unchanged",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string? }\n\
             struct B: Has { type Item = i64 }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T?, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 let b = None\n\
                 take(a, Two(a: true, b: get_item(b)))\n\
                 let _bad: bool = b\n\
                 let _ka: A? = a\n\
                 let _kb: B? = b\n\
             }\n",
            vec![(Code::Mismatch, (11, 18))],
        ),
        (
            "tied_reported_open_skips_deferral, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let n = None\n\
                 let _bad: bool = n\n\
                 take(A(), n, Two(a: true, b: false))\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 18))],
        ),
        (
            "meets_whole_reported_open_skips_deferral, unchanged",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64?> { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let n = None\n\
                 let _bad: bool = n\n\
                 take(A(), n, if true { Two(a: true, b: false) } else { Two(a: false, b: true) })\n\
                 let _k: i64? = n\n\
             }\n",
            vec![(Code::Mismatch, (7, 18))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn deferred_tied_arg_mismatch_should_poison_open_local_in_want() {
    let src = "interface Has<U> { type Item }\n\
         struct Two<X, Y> { a: X; b: Y }\n\
         struct WrapA<X>: Has<i64?> { x: X; type Item = Two<X, string> }\n\
         fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
         fn main() {\n\
             let n = None\n\
             let x = None\n\
             take(WrapA(x: x), n, Two(a: true, b: Two(a: 1, b: false)))\n\
             let _k: i64? = n\n\
         }\n";
    codes(src, &[(Code::Mismatch, (8, 22))]);
}

#[test]
fn openable_retain_should_scale_linearly_on_wide_join_call() {
    use std::fmt::Write;

    use crate::check::generic::OPENABLE_MEMBER_CHECKS;

    let measure = |n: usize| {
        let mut src = String::from("struct Box<T> { v: T }\nfn many<T>(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "_a{i}: T");
        }
        src.push_str(
            ") -> Box<T> { Box(v: _a0) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [many(",
        );
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            src.push('x');
        }
        src.push_str("), b]\n}\n");
        OPENABLE_MEMBER_CHECKS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide openable call n={n}: {ds:?}"
        );
        OPENABLE_MEMBER_CHECKS.get()
    };

    assert_near_linear_for_at("wide openable call OPENABLE_MEMBER_CHECKS: ", 16, measure);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of nested call and compound dependent-argument widening rejections"
)]
fn openable_call_should_reject_widening_nested_calls_and_joins() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "nested_two_some_none_forward",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item?>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Two(a: true, b: Some(None))), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_two_some_none_reverse",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item?>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, Two(a: true, b: Some(None)))]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_two_int_double_wrap",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Two(a: true, b: 1)), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_two_some_int_triple_wrap",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item?>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, Two(a: true, b: Some(1))), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_array_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: [Two<V, T.Item>]) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, [Two(a: true, b: 1)]), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_if_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, if true { Two(a: true, b: 1) } else { Two(a: false, b: 2) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_block_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, { Two(a: true, b: 1) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_dbg_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, dbg(Two(a: true, b: 1))), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_match_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, match true { true => Two(a: true, b: 1); false => Two(a: false, b: 2) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "nested_if_let_of_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let o: i64? = Some(1)\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, if let Some(n) = o { Two(a: true, b: n) } else { Two(a: false, b: 2) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (11, 11))],
        ),
        (
            "nested_late_method_two",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C {\n\
                 fn mk<Y>(self, y: Y) -> Two<bool, Y> { Two(a: true, b: y) }\n\
             }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _item: Two<V, T.Item>) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let c = C()\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, c.mk(1)), b]\n\
             }\n",
            vec![(Code::Mismatch, (14, 11))],
        ),
        (
            "multi_param_exact_dep_drops_conflicting_openable",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box2<U, V> { u: U; v: V }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, v: V, _item: Two<V, T.Item?>?) -> Box2<U, V> { Box2(u: u, v: v) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box2<i64?, i64> = Box2(u: None, v: 2)\n\
                 let _xs = [make(A(), x, x, Some(Two(a: x, b: Some(None)))), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of paired place normalization across all composite TypeKind forms"
)]
fn paired_place_normalization_should_guide_concrete_assoc_beside_open_assoc() {
    let mut red = Vec::new();
    for (row, src) in [
        (
            "struct_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Two(a: get_item(b), b: 1))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "optional_some_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>?) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Some(Two(a: get_item(b), b: 1)))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "array_helper_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn mk_arr<X>(x: X) -> [X] { [x] }\n\
             fn take<T: Has, V>(_a: T, _t: [Two<V, T.Item>]) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), mk_arr(Two(a: get_item(b), b: 1)))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "class_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct Pair<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Pair<V, T.Item>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Pair(a: get_item(b), b: 1))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "enum_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             enum Pair<X, Y> { Both(X, Y) }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Pair<V, T.Item>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Pair.Both(get_item(b), 1))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "any_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             interface PairI<X, Y> { fn ok(self) -> bool }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct P<X, Y>: PairI<X, Y> {\n\
                 a: X\n\
                 b: Y\n\
                 fn ok(self) -> bool { true }\n\
             }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn mk_any<X, Y>(x: X, y: Y) -> any PairI<X, Y> { P(a: x, b: y) }\n\
             fn take<T: Has, V>(_a: T, _t: any PairI<V, T.Item>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), mk_any(get_item(b), 1))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "any_interface_arg_concrete_beside_open_assoc",
            "interface Has { type Item }\n\
             interface Show<X> { fn ok(self) -> bool }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct S: Show<i64?> { fn ok(self) -> bool { true } }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, any Show<T.Item>>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Two(a: get_item(b), b: S()))\n\
                 let _k: B? = b\n\
             }\n",
        ),
        (
            "nested_two_concrete_and_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct C: Has { type Item = string? }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, U: Has, V>(_a: T, _c: U?, _t: Two<V, Two<T.Item, U.Item>>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 let c = None\n\
                 take(A(), c, Two(a: true, b: Two(a: 1, b: get_item(b))))\n\
                 let _kb: B? = b\n\
                 let _kc: C? = c\n\
             }\n",
        ),
        (
            "three_concrete_and_open_assoc",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct C: Has { type Item = bool }\n\
             struct Three<X, Y, Z> { a: X; b: Y; c: Z }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, U: Has, V>(_a: T, _c: U?, _t: Three<V, T.Item, U.Item>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 let c = None\n\
                 take(A(), c, Three(a: get_item(b), b: 1, c: true))\n\
                 let _kb: B? = b\n\
                 let _kc: C? = c\n\
             }\n",
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted []"));
        }
        if program.is_none() {
            red.push(format!("row `{row}`: clean check should produce TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn paired_place_normalization_controls_should_stay_unchanged() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "paired_place_optional_else_ty_branch, unchanged",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item_nonopt<T: Has>(_a: T?) -> T.Item { panic(\"unused\") }\n\
             fn take<T: Has, V>(_a: T, _t: Two<V, T.Item?>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Two(a: true, b: get_item_nonopt(b)))\n\
                 let _k: B? = b\n\
             }\n",
            vec![],
        ),
        (
            "paired_place_constructor_mismatch_clean",
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<T: Has, V>(_a: T, _t: [Two<V, T.Item>]) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(A(), Two(a: get_item(b), b: 1))\n\
                 let _k: B? = b\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn tied_duplicate_arguments_should_report_once_per_argument() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "two_shared_params_across_two_tied_args",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct Three<X, Y, Z> { a: X; b: Y; c: Z }\n\
             fn take<T: Has, V, W>(_a: T?, _x: Three<V, W, T.Item>, _y: Three<V, W, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(a, Three(a: 1, b: true, c: 2), Three(a: 3, b: false, c: 4))\n\
                 let _k: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (7, 9)), (Code::Mismatch, (7, 37))],
        ),
        (
            "three_shared_params_across_two_tied_args",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct Four<W, X, Y, Z> { a: W; b: X; c: Y; d: Z }\n\
             fn take<T: Has, V, W, Z>(_a: T?, _x: Four<V, W, Z, T.Item>, _y: Four<V, W, Z, T.Item>) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(a, Four(a: 1, b: true, c: 2, d: 3), Four(a: 4, b: false, c: 5, d: 6))\n\
                 let _k: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (7, 9)), (Code::Mismatch, (7, 42))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN deferred consumers on earlier lines than the integer producers that settle them
/// WHEN final settlement orders held arguments and `Int`-woken checks
/// THEN producers run before consumers and both programs check without errors
#[test]
fn deferred_final_settlement_should_order_int_woken_producer_before_consumer() {
    let mut red = Vec::new();
    for (row, src) in [
        (
            "reverse_held_producer_before_tied_consumer",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = u8 }\n\
             struct B: Has<u8> { type Item = bool }\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             fn take_h<T: Has<U>, U>(_a: T, _u: U, _c: T.Item) {}\n\
             fn take_t<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
             fn main() {\n\
                 let m = 1\n\
                 let n = 2\n\
                 take_t(B(), m, Two(_a: true, _b: false))\n\
                 take_h(A(), n, m)\n\
             }\n",
        ),
        (
            "int_woken_producer_runs_before_earlier_held_consumer",
            "interface Has<U> { type Item }\n\
             struct Two<X, Y> { _x: X; _y: Y }\n\
             struct A: Has<i64> { type Item = bool? }\n\
             extend A: Has<u8> { type Item = string? }\n\
             struct B: Has<Two<bool?, i64>> { type Item = u8 }\n\
             extend B: Has<Two<bool?, u8>> { type Item = i64 }\n\
             extend B: Has<Two<string?, i64>> { type Item = bool }\n\
             struct C: Has<u8> { type Item = string }\n\
             extend C: Has<i64> { type Item = bool }\n\
             fn take_h<T: Has<U>, U>(_a: T, _u: U, _c: T.Item) {}\n\
             fn bump<T: Has<U>, U>(_a: T, _u: U, mut c: T.Item) { c = c }\n\
             fn main() {\n\
                 let a = None\n\
                 let m = 1\n\
                 let mut k = 2\n\
                 let n = 3\n\
                 take_h(C(), k, \"ok\")\n\
                 bump(B(), Two(_x: a, _y: m), mut k)\n\
                 take_h(A(), n, a)\n\
                 let _uk = k\n\
             }\n",
        ),
    ] {
        let (program, ds) = checked(src);
        if !ds.is_empty() || program.is_none() {
            let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
            red.push(format!("row `{row}`: found {found:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN generic calls that already failed in a join or an early bound beside a mismatched tied arg
/// WHEN `infer_call` finishes joining the call
/// THEN it skips the tied-argument pass and reports only the primary failure
#[test]
fn tied_loop_should_skip_when_call_already_failed() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "join_failed_skips_tied_mismatch",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             fn take<T: Has, W, V>(_a: T?, _t: Two<W, T.Item>, _v1: V, _v2: V) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(a, Two(_a: true, _b: 99), 1, \"bad\")\n\
                 let _ka: A? = a\n\
             }\n",
            vec![(Code::Mismatch, (7, 1))],
        ),
        (
            "early_bound_failed_skips_tied_mismatch",
            "interface Has { type Item }\n\
             struct A: Has { type Item = string }\n\
             struct NoHas {}\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             fn take<T: Has, W, U: Has>(_a: T?, _t: Two<W, T.Item>, _u: U) {}\n\
             fn main() {\n\
                 let a = None\n\
                 take(a, Two(_a: true, _b: 99), NoHas())\n\
                 let _ka: A? = a\n\
             }\n",
            vec![(Code::NotConform, (8, 32))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a tied argument whose parameter names an unbound type parameter inside an associated type
/// WHEN `infer_call` resolves the tied argument before finishing bindings
/// THEN it skips deferring a check with `never` and reports only E0050 for the unbound parameter
#[test]
fn tied_loop_should_skip_param_with_unknown_type_param() {
    use crate::check::mut_args::DEFERRED_CHECK_STEPS;

    let src = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = string }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        fn take<T: Has<U>, U, W>(_a: T?, _t: Two<W, T.Item>) {}\n\
        fn main() {\n\
            let a = None\n\
            take(a, Two(_a: true, _b: \"ok\"))\n\
            let _ka: A? = a\n\
        }\n";
    DEFERRED_CHECK_STEPS.set(0);
    let (program, ds) = checked(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, vec![(Code::CannotInfer, (7, 1))]);
    assert!(program.is_none());
    assert_eq!(DEFERRED_CHECK_STEPS.get(), 0);
}

/// GIVEN a `match` expression whose arms hold wrapped values at an optional `T.Item` parameter
/// WHEN the surrounding array tries to widen the call from `Box<i64>` to `Box<i64?>`
/// THEN `holds_open_or_wrap` refuses double wrapping and reports E0032
#[test]
fn tied_match_should_reject_optional_widening() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "match_some_double_wrap_rejected",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64? }\n\
             extend A: Has<i64?> { type Item = i64?? }\n\
             struct Box<U> { _v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), x, match true { true => Some(1); false => Some(2) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "match_two_with_inner_wrap_rejected",
            "interface Has<U> { type Item }\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             struct A: Has<i64> { type Item = Two<bool, i64?> }\n\
             extend A: Has<i64?> { type Item = Two<bool, i64??> }\n\
             struct Box<U> { _v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), x, match true { true => Two(_a: true, _b: 1); false => Two(_a: false, _b: 2) }), b]\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a method named `Some` on a user struct at an optional `T.Item` parameter
/// WHEN the surrounding array tries to widen the call from `Box<i64>` to `Box<i64?>`
/// THEN `is_explicit_some` rejects the non-`Option` receiver and reports E0032
#[test]
fn non_option_some_method_should_reject_optional_widening() {
    let src = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = i64? }\n\
        extend A: Has<i64?> { type Item = i64?? }\n\
        struct Box<U> { _v: U }\n\
        struct S {\n\
            fn Some(self) -> i64 { 1 }\n\
        }\n\
        fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n\
        fn main() {\n\
            let s = S()\n\
            let x: i64 = 1\n\
            let b: Box<i64?> = Box(_v: None)\n\
            let _xs = [make(A(), x, s.Some()), b]\n\
        }\n";
    let (program, ds) = checked(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, vec![(Code::Mismatch, (13, 11))]);
    assert!(program.is_none());
}

/// GIVEN a generic call with a `mut`, held, or late-wrapped argument depending on `U`
/// WHEN a surrounding array tries to widen `U` from `i64` to `i64?` while `T.Item` stays `i64`
/// THEN `openable` rejects opening `U` and reports E0032 for each disqualifier
#[test]
fn openable_should_skip_mut_held_and_late_wrapped_dependents() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "is_mut_dependent_blocks_widening",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64 }\n\
             struct Box<U> { _v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, mut c: T.Item) -> Box<U> { c = c; Box(_v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let mut v: i64 = 2\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), x, mut v), b]\n\
                 let _uv = v\n\
             }\n",
            vec![(Code::Mismatch, (10, 11))],
        ),
        (
            "held_arg_dependent_blocks_widening",
            "interface Has2<U, V> { type Item }\n\
             struct A: Has2<i64, i64> { type Item = i64 }\n\
             extend A: Has2<i64, u8> { type Item = i64 }\n\
             extend A: Has2<i64?, i64> { type Item = i64 }\n\
             extend A: Has2<i64?, u8> { type Item = i64 }\n\
             struct Box<U> { _v: U }\n\
             fn make<T: Has2<U, V>, U, V>(_a: T, u: U, _v: V, _w: T.Item) -> Box<U> { Box(_v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let n = 2\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), x, n, 3), b]\n\
             }\n",
            vec![(Code::Mismatch, (12, 11))],
        ),
        (
            "late_wrapped_dependent_blocks_widening",
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<i64?> { type Item = i64 }\n\
             struct Box<U> { _v: U }\n\
             struct Two<X, Y> { _x: X; _y: Y }\n\
             interface PickI { fn mk(self) -> i64 }\n\
             interface PickS { fn mk(self) -> string }\n\
             struct S {}\n\
             extend S: PickI { fn mk(self) -> i64 { 1 } }\n\
             extend S: PickS { fn mk(self) -> string { \"no\" } }\n\
             fn make_two(n: i64) -> Two<bool, Two<i64, i64>> { Two(_x: true, _y: Two(_x: n, _y: 2)) }\n\
             fn make<T: Has<U>, U, V, W>(_a: T, u: U, _w: Two<V, Two<W, T.Item>>?) -> Box<U> { Box(_v: u) }\n\
             fn main() {\n\
                 let s = S()\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), x, make_two(s.mk())), b]\n\
             }\n",
            vec![(Code::Mismatch, (17, 11))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a late argument holding an open associated type against a plain expected parameter type
/// WHEN `meets_whole` checks the late argument and the base later settles
/// THEN a matching associated type compiles clean and a conflicting associated type reports E0032
#[test]
fn late_argument_with_open_assoc_should_check_against_plain_expected_type() {
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "late_open_assoc_matches_plain_expected",
            "interface Has { type Item }\n\
             struct B: Has { type Item = string }\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<V, W>(_t: Two<V, Two<W, string?>>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(if true { Two(_a: true, _b: Two(_a: 1, _b: get_item(b))) } else { Two(_a: false, _b: Two(_a: 2, _b: None)) })\n\
                 let _k: B? = b\n\
                 let _b = B()\n\
             }\n",
            vec![],
        ),
        (
            "late_open_assoc_mismatches_plain_expected",
            "interface Has { type Item }\n\
             struct B: Has { type Item = i64 }\n\
             struct Two<X, Y> { _a: X; _b: Y }\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<V, W>(_t: Two<V, Two<W, string?>>) {}\n\
             fn main() {\n\
                 let b = None\n\
                 take(if true { Two(_a: true, _b: Two(_a: 1, _b: get_item(b))) } else { Two(_a: false, _b: Two(_a: 2, _b: None)) })\n\
                 let _k: B? = b\n\
             }\n",
            vec![(Code::Mismatch, (8, 6))],
        ),
    ] {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        let failed = !expected.is_empty();
        if program.is_none() != failed {
            red.push(format!("row `{row}`: program.is_none() != {failed}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN plain compound expressions at `T.Item` with no open call or inner wrap
/// WHEN a surrounding array widens `U` from `i64` to `i64?`
/// THEN `holds_open_or_wrap` allows the single wrap in every case
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of single-wrap compound dependent promotions"
)]
fn openable_call_should_allow_single_wrap_for_plain_compound_dependents() {
    let scalar_head = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = i64 }\n\
        extend A: Has<i64?> { type Item = i64? }\n\
        struct Box<U> { _v: U }\n\
        fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n";
    let array_head = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = [i64] }\n\
        extend A: Has<i64?> { type Item = [i64?] }\n\
        struct Box<U> { _v: U }\n\
        fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n";
    let opt_head = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = i64? }\n\
        extend A: Has<i64?> { type Item = i64?? }\n\
        struct Box<U> { _v: U }\n\
        fn make<T: Has<U>, U>(_a: T, u: U, _x: T.Item) -> Box<U> { Box(_v: u) }\n";
    let mut red = Vec::new();
    for (row, src) in [
        (
            "block_forward",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, {{ y }}), b]\n\
                 }}\n"
            ),
        ),
        (
            "block_reverse",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [b, make(A(), x, {{ y }})]\n\
                 }}\n"
            ),
        ),
        (
            "match_int_literals",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, match true {{ true => 1; false => 2 }}), b]\n\
                 }}\n"
            ),
        ),
        (
            "if_else_int_literals",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, if true {{ 1 }} else {{ 2 }}), b]\n\
                 }}\n"
            ),
        ),
        (
            "dbg_plain_local",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, dbg(y)), b]\n\
                 }}\n"
            ),
        ),
        (
            "loop_break_plain_local",
            format!(
                "{scalar_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, loop {{ break y }}), b]\n\
                 }}\n"
            ),
        ),
        (
            "array_forward",
            format!(
                "{array_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, [y]), b]\n\
                 }}\n"
            ),
        ),
        (
            "array_reverse",
            format!(
                "{array_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [b, make(A(), x, [y])]\n\
                 }}\n"
            ),
        ),
        (
            "explicit_some_of_plain_block",
            format!(
                "{opt_head}fn main() {{\n\
                 \x20   let x: i64 = 1\n\
                 \x20   let y: i64 = 2\n\
                 \x20   let b: Box<i64?> = Box(_v: None)\n\
                 \x20   let _xs = [make(A(), x, Some({{ y }})), b]\n\
                 }}\n"
            ),
        ),
        (
            "loop_with_uncrossed_inner_open_call_breaks_plain_outer",
            "interface Has<U> { type Item }\n\
             struct Box<U> { _v: U }\n\
             struct A: Has<i64> { type Item = Box<i64> }\n\
             extend A: Has<i64?> { type Item = Box<i64>? }\n\
             fn make<T: Has<U>, U>(_a: T, _x: T.Item, u: U) -> Box<U> { Box(_v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let z: i64 = 2\n\
                 let y: Box<i64> = Box(_v: 3)\n\
                 let b: Box<i64?> = Box(_v: None)\n\
                 let _xs = [make(A(), loop { let _u = loop { break Box(_v: z) }; break y }, x), b]\n\
             }\n"
            .to_string(),
        ),
    ] {
        let (program, ds) = checked(&src);
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: errors {errs:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN nested-join tied arguments that pair concrete `T.Item` with literals beside open `Assoc`
/// WHEN `normalize_place_for_expr` inspects every value-position leaf
/// THEN concrete slots normalize cleanly and open `Assoc` slots stay deferred
#[test]
fn nested_join_tied_assoc_should_normalize_concrete_slots_beside_open_assoc() {
    let head = "interface Has { type Item }\n\
        struct AStr: Has { type Item = string }\n\
        struct AIntOpt: Has { type Item = i64? }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        fn get_item_opt<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take_two<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
        fn take_arr<T: Has, V>(_a: T, _ts: [Two<V, T.Item>]) {}\n";
    let mut red = Vec::new();
    for (row, src) in [
        (
            "if_else_concrete_item_beside_open_assoc",
            format!(
                "{head}fn main() {{\n\
                 \x20   let b = None\n\
                 \x20   take_two(AIntOpt(), if true {{ Two(_a: get_item_opt(b), _b: 1) }} else {{ Two(_a: None, _b: 2) }})\n\
                 \x20   let _k: AStr? = b\n\
                 }}\n"
            ),
        ),
        (
            "array_lit_concrete_item_beside_open_assoc",
            format!(
                "{head}fn main() {{\n\
                 \x20   let b = None\n\
                 \x20   take_arr(AIntOpt(), [Two(_a: get_item_opt(b), _b: 1)])\n\
                 \x20   let _k: AStr? = b\n\
                 }}\n"
            ),
        ),
        (
            "if_of_array_concrete_item_beside_open_assoc",
            format!(
                "{head}fn main() {{\n\
                 \x20   let b = None\n\
                 \x20   take_arr(AIntOpt(), if true {{ [Two(_a: get_item_opt(b), _b: 1)] }} else {{ [Two(_a: None, _b: 2)] }})\n\
                 \x20   let _k: AStr? = b\n\
                 }}\n"
            ),
        ),
        (
            "loop_concrete_item_beside_open_assoc",
            format!(
                "{head}fn main() {{\n\
                 \x20   let b = None\n\
                 \x20   take_two(AIntOpt(), loop {{ break Two(_a: get_item_opt(b), _b: 1) }})\n\
                 \x20   let _k: AStr? = b\n\
                 }}\n"
            ),
        ),
        (
            "match_concrete_item_beside_open_assoc",
            format!(
                "{head}fn main() {{\n\
                 \x20   let b = None\n\
                 \x20   take_two(AIntOpt(), match true {{ true => Two(_a: get_item_opt(b), _b: 1); false => Two(_a: None, _b: 2) }})\n\
                 \x20   let _k: AStr? = b\n\
                 }}\n"
            ),
        ),
        (
            "mixed_open_assoc_and_none_stays_deferred, unchanged",
            format!(
                "{head}fn take_two_opt<T: Has, V>(_a: T, _t: Two<V, T.Item?>) {{}}\n\
                 fn main() {{\n\
                 \x20   let a = None\n\
                 \x20   take_two_opt(AStr(), if true {{ Two(_a: true, _b: get_item_opt(a)) }} else {{ Two(_a: false, _b: None) }})\n\
                 \x20   let _k: AStr? = a\n\
                 }}\n"
            ),
        ),
    ] {
        let (program, ds) = checked(&src);
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: errors {errs:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a `match` argument whose arm pairs an open `Assoc` against a concrete `T.Item`
/// WHEN `normalize_place_for_expr` inspects the `match` arms before the base settles
/// THEN the `T.Item` slot stays deferred and compiles cleanly once the base settles
#[test]
fn nested_match_open_assoc_should_stay_deferred() {
    let src = "interface Has { type Item }\n\
        struct A: Has { type Item = string? }\n\
        struct B: Has { type Item = string }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
        fn main() {\n\
            let a = None\n\
            take(A(), match true { true => Two(_a: true, _b: get_item(a)); false => Two(_a: false, _b: None) })\n\
            let _k: B? = a\n\
        }\n";
    let (program, ds) = checked(src);
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(errs, Vec::new());
    assert!(program.is_some());
}

/// GIVEN `if`, `match`, or `loop` expressions holding an open call in a value position
/// WHEN a surrounding array tries to widen `U` so `Two<V, T.Item>` becomes `Two<bool, i64?>`
/// THEN `holds_open_or_wrap` blocks widening and reports E0032 in every case
#[test]
fn holds_open_or_wrap_should_reject_open_call_in_if_match_and_loop() {
    let head = "interface Has<U> { type Item }\n\
        struct Box<U> { _v: U }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        struct A: Has<i64> { type Item = i64 }\n\
        extend A: Has<i64?> { type Item = i64? }\n\
        fn make<T: Has<U>, U, V>(_a: T, u: U, _x: Two<V, T.Item>) -> Box<U> { Box(_v: u) }\n";
    let mut red = Vec::new();
    for (row, arg) in [
        (
            "if_open_in_then",
            "if true { Two(_a: true, _b: 1) } else { panic(\"x\") }",
        ),
        (
            "if_open_in_else",
            "if true { panic(\"x\") } else { Two(_a: true, _b: 1) }",
        ),
        (
            "match_open_in_arm",
            "match true { true => Two(_a: true, _b: 1); false => panic(\"x\") }",
        ),
        (
            "loop_direct_open_break",
            "loop { break Two(_a: true, _b: 1) }",
        ),
        (
            "loop_crossed_inner_open_break",
            "{ outer: loop { let _u = loop { if true { break outer Two(_a: true, _b: 1) }; break 0 }; break panic(\"x\") } }",
        ),
    ] {
        let src = format!(
            "{head}fn main() {{\n\
             \x20   let x: i64 = 1\n\
             \x20   let b: Box<i64?> = Box(_v: None)\n\
             \x20   let _xs = [make(A(), x, {arg}), b]\n\
             }}\n"
        );
        let (program, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        let expected = vec![(Code::Mismatch, (10, 15))];
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a shared DAG of `D0..Dn` aliases repeating `T.Item` on both sides
/// WHEN `assoc_open` opens associated types during a generic `mut` call
/// THEN `ASSOC_OPEN_STEPS` scales linearly and stays below 500 at depth 24
#[test]
fn assoc_open_should_scale_linearly_on_shared_dag() {
    use std::fmt::Write;

    use crate::check::infer::ASSOC_OPEN_STEPS;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             struct Pair<X, Y> { _x: X; _y: Y }\n\
             type D0<X> = Pair<X, X>\n",
        );
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "type D{i}<X> = Pair<D{prev}<X>, D{prev}<X>>");
        }
        let _ = writeln!(
            src,
            "fn take<T: Has>(_a: T, mut v: D{n}<T.Item>?) {{ v = v }}\n\
             fn main() {{\n\
             \x20   let mut v = None\n\
             \x20   take(A(), mut v)\n\
             \x20   let _u = v\n\
             }}"
        );
        ASSOC_OPEN_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "assoc_open shared DAG n={n}: {ds:?}"
        );
        ASSOC_OPEN_STEPS.get()
    };

    assert_near_linear_for_at("assoc_open shared DAG steps: ", 4, measure);
    let steps_24 = measure(24);
    assert!(
        steps_24 < 500,
        "assoc_open shared DAG at n=24 should stay linear: {steps_24}"
    );
}

/// GIVEN a wide struct whose `n` fields hold independently settling open associated types
/// WHEN `report_mut_arg` wakes once per settling field
/// THEN `DEFERRED_ASSOC_SCAN_NODES` scales linearly with `n`
#[test]
fn deferred_mut_arg_should_scale_linearly_on_wide_struct() {
    use std::fmt::Write;

    use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
             struct Wide<",
        );
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "W{i}");
        }
        src.push_str("> { ");
        for i in 0..n {
            if i > 0 {
                src.push_str("; ");
            }
            let _ = write!(src, "_f{i}: W{i}");
        }
        src.push_str(" }\nfn take(mut w: Wide<");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            src.push_str("i64?");
        }
        src.push_str(">) { w = w }\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(src, "    let a{i} = None");
        }
        src.push_str("    let mut w = Wide(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "_f{i}: get(a{i})");
        }
        src.push_str(")\n    take(mut w)\n");
        for i in 0..n {
            let _ = writeln!(src, "    let _k{i}: A? = a{i}");
        }
        src.push_str("    let _uw = w\n}\n");
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide deferred mut n={n}: {ds:?}"
        );
        DEFERRED_ASSOC_SCAN_NODES.get()
    };

    assert_near_linear_for_at("wide deferred mut DEFERRED_ASSOC_SCAN_NODES: ", 16, measure);
}

/// GIVEN a wide tied struct argument whose `n` fields hold independently settling open `Assoc`s
/// WHEN `report_tied_arg` wakes once per settling field
/// THEN `DEFERRED_ASSOC_SCAN_NODES` scales linearly with `n`
#[test]
fn deferred_tied_arg_should_scale_linearly_on_wide_struct() {
    use std::fmt::Write;

    use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
             struct Wide<V, X",
        );
        for i in 0..n {
            let _ = write!(src, ", W{i}");
        }
        src.push_str("> { _v: V; _x: X");
        for i in 0..n {
            let _ = write!(src, "; _f{i}: W{i}");
        }
        src.push_str(" }\nfn take<T: Has, V>(_a: T?, _w: Wide<V, T.Item, ");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            src.push_str("i64?");
        }
        src.push_str(">) {}\nfn main() {\n    let base = None\n");
        for i in 0..n {
            let _ = writeln!(src, "    let a{i} = None");
        }
        src.push_str("    take(base, Wide(_v: true, _x: 1");
        for i in 0..n {
            let _ = write!(src, ", _f{i}: get(a{i})");
        }
        src.push_str("))\n    let _kb: A? = base\n");
        for i in 0..n {
            let _ = writeln!(src, "    let _k{i}: A? = a{i}");
        }
        src.push_str("}\n");
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide deferred tied n={n}: {ds:?}"
        );
        DEFERRED_ASSOC_SCAN_NODES.get()
    };

    assert_near_linear_for_at(
        "wide deferred tied DEFERRED_ASSOC_SCAN_NODES: ",
        16,
        measure,
    );
}

/// GIVEN a wide generic call with `n` type params and `n` concrete `mut` open-`Assoc` retries
/// WHEN `infer_mut_arg` and `bind_param` process every `mut` argument
/// THEN `BIND_PARAM_SLOTS_VISITED` scales linearly with `n`
#[test]
fn generic_mut_retry_should_scale_linearly_on_wide_concrete_call() {
    use std::fmt::Write;

    use crate::check::generic::BIND_PARAM_SLOTS_VISITED;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64 }\n\
             fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<",
        );
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "W{i}");
        }
        src.push_str(">(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "_x{i}: W{i}");
        }
        for i in 0..n {
            let _ = write!(src, ", mut v{i}: i64?");
        }
        src.push_str(") { ");
        for i in 0..n {
            if i > 0 {
                src.push_str("; ");
            }
            let _ = write!(src, "v{i} = v{i}");
        }
        src.push_str(" }\nfn main() {\n    let a = None\n");
        for i in 0..n {
            let _ = writeln!(src, "    let mut v{i} = get(a)");
        }
        src.push_str("    take(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "{i}");
        }
        for i in 0..n {
            let _ = write!(src, ", mut v{i}");
        }
        src.push_str(")\n    let _k: A? = a\n");
        for i in 0..n {
            let _ = writeln!(src, "    let _u{i} = v{i}");
        }
        src.push_str("}\n");
        BIND_PARAM_SLOTS_VISITED.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide concrete mut retry n={n}: {ds:?}"
        );
        BIND_PARAM_SLOTS_VISITED.get()
    };

    assert_near_linear_for_at(
        "wide concrete mut retry BIND_PARAM_SLOTS_VISITED: ",
        16,
        measure,
    );
}

/// GIVEN a wide generic call with `n` generic `mut v_i: Box<W_i>?` open-`Assoc` retries
/// WHEN `infer_mut_arg` and `bind_param` retry each `mut` argument
/// THEN `BIND_PARAM_SLOTS_VISITED` scales linearly with `n`
#[test]
fn generic_mut_retry_should_scale_linearly_on_wide_generic_call() {
    use std::fmt::Write;

    use crate::check::generic::BIND_PARAM_SLOTS_VISITED;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct Box<T> { _v: T }\n\
             struct A: Has { type Item = Box<i64> }\n\
             fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
             fn take<",
        );
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "W{i}");
        }
        src.push_str(">(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "mut v{i}: Box<W{i}>?");
        }
        src.push_str(") { ");
        for i in 0..n {
            if i > 0 {
                src.push_str("; ");
            }
            let _ = write!(src, "v{i} = v{i}");
        }
        src.push_str(" }\nfn main() {\n    let a = None\n");
        for i in 0..n {
            let _ = writeln!(src, "    let mut v{i} = get(a)");
        }
        src.push_str("    take(");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "mut v{i}");
        }
        src.push_str(")\n    let _k: A? = a\n");
        for i in 0..n {
            let _ = writeln!(src, "    let _u{i} = v{i}");
        }
        src.push_str("}\n");
        BIND_PARAM_SLOTS_VISITED.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "wide generic mut retry n={n}: {ds:?}"
        );
        BIND_PARAM_SLOTS_VISITED.get()
    };

    assert_near_linear_for_at(
        "wide generic mut retry BIND_PARAM_SLOTS_VISITED: ",
        16,
        measure,
    );
}

/// GIVEN an acyclic mixed final-settlement workload and a cyclic workload
/// WHEN `FinalKahn` runs final settlement
/// THEN the acyclic workload makes zero fallback heap ops and the cyclic workload breaks cycles
#[test]
fn settle_final_held_should_avoid_heap_ops_on_acyclic_mixed_workload() {
    use std::fmt::Write;

    use crate::check::join::FINAL_HEAP_OPS;

    for n in [16usize, 32, 48, 64] {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = u8 }\n\
             struct B: Has<u8> { type Item = i64 }\n\
             fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
             fn take<T: Has<U>, U>(_a: T, _b: U, _c: T.Item) {}\n\
             fn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "    let n{i} = 1");
            let _ = writeln!(src, "    let mut m{i} = 2");
            let _ = writeln!(src, "    take(B(), m{i}, 3)");
            let _ = writeln!(src, "    bump(A(), n{i}, mut m{i})");
        }
        src.push_str("}\n");
        FINAL_HEAP_OPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "acyclic mixed n={n}: {ds:?}"
        );
        assert_eq!(
            FINAL_HEAP_OPS.get(),
            0,
            "acyclic mixed n={n} should make zero fallback heap ops"
        );
    }

    let mut cyc = String::from(
        "interface Has<U> { type Item }\n\
         struct A: Has<i64> { type Item = string }\n\
         fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) { c = c }\n\
         fn main() {\n",
    );
    for i in 0..8 {
        let _ = writeln!(cyc, "    let mut a{i} = 1");
        let _ = writeln!(cyc, "    let mut b{i} = 2");
        let _ = writeln!(cyc, "    bump(A(), a{i}, mut b{i})");
        let _ = writeln!(cyc, "    bump(A(), b{i}, mut a{i})");
    }
    cyc.push_str("}\n");
    FINAL_HEAP_OPS.set(0);
    let (_, ds) = checked(&cyc);
    let errs = ds
        .iter()
        .filter(|d| d.code() == Code::MutArgumentType)
        .count();
    assert_eq!(errs, 16, "cycles should report 16 E0170 errors: {ds:?}");
    assert!(
        FINAL_HEAP_OPS.get() > 0,
        "cyclic workload should use fallback heap"
    );
}

/// GIVEN a deferred `TiedArg` check whose open `Int` base receives a late-bound `Assoc`
/// WHEN `FinalKahn` defaults the late-bound base and calls `report_deferred_check`
/// THEN `report_tied_arg` runs and reports E0032 at the mismatched argument
#[test]
fn final_kahn_tied_arg_should_dispatch_report_deferred_check() {
    let src = "interface Has<U> { type Item }\n\
        struct A: Has<i64> { type Item = string }\n\
        extend A: Has<u8> { type Item = bool }\n\
        struct B: Has<i64> { type Item = i64 }\n\
        extend B: Has<u8> { type Item = bool }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        fn get_item<T: Has<U>, U>(_a: T, _u: U) -> T.Item? { None }\n\
        fn take<T: Has<U>, U, V>(_a: T, _u: U, _t: Two<V, T.Item>) {}\n\
        fn main() {\n\
            let m = 1\n\
            let k = 2\n\
            let mut w = None\n\
            take(B(), m, Two(_a: w, _b: \"bad\"))\n\
            w = get_item(A(), k)\n\
            let _uw = w\n\
        }\n";
    let (program, ds) = checked(src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, vec![(Code::Mismatch, (13, 14))]);
    assert!(program.is_none());
}

/// GIVEN a loop whose `break` value holds an inner `break` with an open `Two` call
/// WHEN an enclosing array tries to widen `U` from `i64` to `i64?`
/// THEN `holds_open_or_wrap` visits the nested `break` and reports E0032
#[test]
fn openable_loop_break_in_break_should_reject_widening() {
    let head = "interface Has<U> { type Item }\n\
        struct Box<U> { _v: U }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        struct A: Has<i64> { type Item = i64? }\n\
        extend A: Has<i64?> { type Item = i64?? }\n\
        fn make<T: Has<U>, U, V>(_a: T, u: U, _x: Two<V, T.Item>) -> Box<U> { Box(_v: u) }\n";
    let mut red = Vec::new();
    for (row, loop_expr) in [
        (
            "same_loop_break_in_break",
            "loop { break (break Two(_a: true, _b: None)) }",
        ),
        (
            "crossed_nested_loop_break_in_break",
            "{ outer: loop { let _u = inner: loop { if false { break inner 0 }; break inner { break outer Two(_a: true, _b: None) } }; break outer panic(\"x\") } }",
        ),
    ] {
        let src = format!(
            "{head}fn main() {{\n\
             \x20   let x: i64 = 1\n\
             \x20   let b: Box<i64?> = Box(_v: None)\n\
             \x20   let _xs = [make(A(), x, {loop_expr}), b]\n\
             }}\n"
        );
        let (program, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        let expected = vec![(Code::Mismatch, (10, 15))];
        if found != expected {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
        if program.is_some() {
            red.push(format!("row `{row}`: expected error to withhold TIR"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a crossed loop where an outer `break` sits inside an inner `break` value
/// WHEN `collect_nested_leaf_types` inspects the loop beside an open `Assoc`
/// THEN the `T.Item` slot stays deferred and compiles cleanly once the base settles
#[test]
fn tied_loop_break_in_inner_break_should_defer_assoc() {
    let src = "interface Has { type Item }\n\
        struct A: Has { type Item = string? }\n\
        struct B: Has { type Item = string }\n\
        struct Two<X, Y> { _a: X; _b: Y }\n\
        fn get_item<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take<T: Has, V>(_a: T, _t: Two<V, T.Item>) {}\n\
        fn main() {\n\
            let a = None\n\
            take(A(), {\n\
                outer: loop {\n\
                    if false { break outer Two(_a: false, _b: None) }\n\
                    let _u = inner: loop {\n\
                        if false { break inner 0 }\n\
                        break inner { break outer Two(_a: true, _b: get_item(a)) }\n\
                    }\n\
                    break outer panic(\"x\")\n\
                }\n\
            })\n\
            let _k: B? = a\n\
        }\n";
    let (program, ds) = checked(src);
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(errs, Vec::new());
    assert!(program.is_some());
}

/// GIVEN a tied parameter repeating `T.Item?` beside a joined type parameter `V`
/// WHEN one slot holds an open `Assoc` and the other holds a concrete `i64?`
/// THEN the repeated `T.Item?` slots stay independent and the call compiles cleanly
#[test]
fn tied_join_should_keep_repeated_assoc_slots_independent_with_concrete_slot() {
    let src = "interface Has { type Item }\n\
        struct A: Has { type Item = i64 }\n\
        struct B: Has { type Item = i64 }\n\
        struct Triple<X, Y, Z> { _x: X; _y: Y; _z: Z }\n\
        fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take<T: Has, V>(_a: T?, _v: V, _t: Triple<V, T.Item?, T.Item?>) {}\n\
        fn main() {\n\
            let a = None\n\
            let b = None\n\
            let x: i64 = 1\n\
            let y: i64? = Some(2)\n\
            take(a, x, Triple(_x: y, _y: get(b), _z: Some(3)))\n\
            let _ka: A? = a\n\
            let _kb: B? = b\n\
        }\n";
    let (program, ds) = checked(src);
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(errs, Vec::new());
    assert!(program.is_some());
}

/// GIVEN a tied parameter repeating `T.Item?` beside an open `None` member for `V`
/// WHEN the two `T.Item?` slots hold distinct open `Assoc` values
/// THEN the join infers `V` from the sibling member and compiles cleanly
#[test]
fn tied_join_should_keep_repeated_assoc_slots_independent_with_open_assocs() {
    let src = "interface Has { type Item }\n\
        struct A: Has { type Item = i64 }\n\
        struct B: Has { type Item = i64 }\n\
        struct Triple<X, Y, Z> { _x: X; _y: Y; _z: Z }\n\
        fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take<T: Has, V>(_a: T?, _v: V, _t: Triple<V, T.Item?, T.Item?>) {}\n\
        fn main() {\n\
            let a = None\n\
            let b = None\n\
            let c = None\n\
            let x: i64? = Some(1)\n\
            take(a, None, Triple(_x: x, _y: get(b), _z: get(c)))\n\
            let _ka: A? = a\n\
            let _kb: A? = b\n\
            let _kc: B? = c\n\
        }\n";
    let (program, ds) = checked(src);
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(errs, Vec::new());
    assert!(program.is_some());
}

/// GIVEN block and `if` arguments with repeated `T.Item?` slots under wildcard matching
/// WHEN branches agree or disagree on slot types
/// THEN matching branches compile cleanly and mismatched branches report E0032
#[test]
fn tied_join_block_with_repeated_assoc_slots_should_not_leak_wildcard() {
    let head = "interface Has { type Item }\n\
        struct A: Has { type Item = i64 }\n\
        struct B: Has { type Item = i64 }\n\
        struct Bad: Has { type Item = string }\n\
        struct Triple<X, Y, Z> { _x: X; _y: Y; _z: Z }\n\
        fn get<T: Has>(_a: T?) -> T.Item? { None }\n\
        fn take<T: Has, V>(_a: T?, _v: V, _t: Triple<V, T.Item?, T.Item?>) {}\n";
    let mut red = Vec::new();
    for (row, arg, c_ty, want_err) in [
        (
            "block_wrapped_two_open_assocs",
            "{ Triple(_x: x, _y: get(b), _z: get(c)) }",
            "B?",
            false,
        ),
        (
            "if_wrapped_consistent_open_assocs",
            "if true { Triple(_x: x, _y: get(b), _z: get(c)) } else { Triple(_x: x, _y: get(b), _z: get(c)) }",
            "B?",
            false,
        ),
        (
            "block_wrapped_bad_second_assoc",
            "{ Triple(_x: x, _y: get(b), _z: get(c)) }",
            "Bad?",
            true,
        ),
        (
            "if_mismatched_concrete_second_branch",
            "if true { Triple(_x: x, _y: Some(1), _z: Some(1)) } else { Triple(_x: x, _y: Some(\"bad\"), _z: Some(\"bad\")) }",
            "B?",
            true,
        ),
        (
            "if_mismatched_open_assoc_second_branch",
            "if true { Triple(_x: x, _y: get(b), _z: get(b)) } else { Triple(_x: x, _y: get(c), _z: get(c)) }",
            "Bad?",
            true,
        ),
    ] {
        let src = format!(
            "{head}fn main() {{\n\
             \x20   let a = None\n\
             \x20   let b = None\n\
             \x20   let c = None\n\
             \x20   let x: i64? = Some(1)\n\
             \x20   take(a, None, {arg})\n\
             \x20   let _ka: A? = a\n\
             \x20   let _kb: A? = b\n\
             \x20   let _kc: {c_ty} = c\n\
             }}\n"
        );
        let (program, ds) = checked(&src);
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        if want_err {
            let has_mismatch = errs.iter().any(|&(code, _)| code == Code::Mismatch);
            if !has_mismatch || program.is_some() {
                red.push(format!(
                    "row `{row}`: expected E0032 and no TIR, got {errs:?}"
                ));
            }
        } else if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: expected clean build, got {errs:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN a shared alias DAG `D0..Dn` paired with a two-branch `if` holding an open `Assoc`
/// WHEN `normalize_place_against_all` normalizes the concrete `T.Item` slots
/// THEN `NORMALIZE_PLACE_ALL_STEPS` scales linearly and stays below 500 at depth 20
#[test]
fn normalize_place_against_all_should_scale_linearly_on_shared_dag() {
    use std::fmt::Write;

    use crate::check::infer::NORMALIZE_PLACE_ALL_STEPS;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct A: Has { type Item = i64? }\n\
             struct AStr: Has { type Item = string }\n\
             struct Pair<X, Y> { _x: X; _y: Y }\n\
             type D0<X, Y> = Pair<Pair<X, Y>, Pair<X, Y>>\n",
        );
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "type D{i}<X, Y> = Pair<D{prev}<X, Y>, D{prev}<X, Y>>");
        }
        let _ = writeln!(
            src,
            "fn get<T: Has>(_a: T?) -> T.Item? {{ None }}\n\
             fn mk_d<X, Y>(_x: X, _y: Y) -> D{n}<X, Y> {{ panic(\"x\") }}\n\
             fn take<T: Has, V>(_a: T, _d: D{n}<V, T.Item>) {{}}\n\
             fn main() {{\n\
                 let a = None\n\
                 take(A(), if true {{ mk_d(get(a), 1) }} else {{ mk_d(None, 2) }})\n\
                 let _ka: AStr? = a\n\
             }}"
        );
        NORMALIZE_PLACE_ALL_STEPS.set(0);
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "n={n}: expected clean program: {ds:?}");
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "n={n}: unexpected errors: {ds:?}"
        );
        NORMALIZE_PLACE_ALL_STEPS.get()
    };
    assert_near_linear_for_at("normalize_place_against_all shared DAG steps: ", 4, measure);
    let steps_20 = measure(20);
    assert!(
        steps_20 < 500,
        "shared DAG at depth 20 should stay under 500 steps, got {steps_20}"
    );
}

/// GIVEN a wide struct whose `n` fields hold `Int`-only open `Assoc` values
/// WHEN `FinalKahn` defaults each integer root and settles the deferred `mut` check
/// THEN `DEFERRED_ASSOC_SCAN_NODES` scales linearly with `n`
#[test]
fn final_kahn_wide_int_mut_arg_should_scale_linearly() {
    use std::fmt::Write;

    use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has<U> { type Item }\n\
             struct A: Has<i64> { type Item = i64 }\n\
             extend A: Has<u8> { type Item = string }\n\
             fn get<T: Has<U>, U>(_a: T, _u: U) -> T.Item? { None }\n",
        );
        let params = (0..n)
            .map(|i| format!("W{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let fields = (0..n)
            .map(|i| format!("_f{i}: W{i}"))
            .collect::<Vec<_>>()
            .join("; ");
        let want_args = vec!["i64?"; n].join(", ");
        let _ = writeln!(src, "struct Wide<{params}> {{ {fields} }}");
        let _ = writeln!(src, "fn take(mut w: Wide<{want_args}>) {{ w = w }}");
        src.push_str("fn main() {\n");
        for i in 0..n {
            let _ = writeln!(src, "    let n{i} = 1");
        }
        let init_fields = (0..n)
            .map(|i| format!("_f{i}: get(A(), n{i})"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(src, "    let mut w = Wide({init_fields})");
        src.push_str("    take(mut w)\n    let _uw = w\n}\n");
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "n={n}: expected clean program: {ds:?}");
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "n={n}: unexpected errors: {ds:?}"
        );
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert_near_linear_for_at(
        "wide Int-only FinalKahn DEFERRED_ASSOC_SCAN_NODES: ",
        16,
        measure,
    );
}

/// GIVEN a wide generic call with `n` optional `mut` parameters receiving open `Assoc` locals
/// WHEN `infer_mut_arg` peels the optional layer and reports fresh bindings
/// THEN `VISITS` scales linearly with `n`
#[test]
fn infer_mut_arg_wide_optional_assoc_should_scale_linearly() {
    use std::fmt::Write;

    use crate::check::generic::VISITS;

    let measure = |n: usize| {
        let mut src = String::from(
            "interface Has { type Item }\n\
             struct OptA: Has { type Item = i64? }\n\
             fn get_raw<T: Has>(_a: T?) -> T.Item { panic(\"unused\") }\n",
        );
        let tparams = (0..n)
            .map(|i| format!("W{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let params = (0..n)
            .map(|i| format!("mut v{i}: W{i}?"))
            .collect::<Vec<_>>()
            .join(", ");
        let assigns = (0..n)
            .map(|i| format!("v{i} = v{i}"))
            .collect::<Vec<_>>()
            .join("; ");
        let _ = writeln!(src, "fn take<{tparams}>({params}) {{ {assigns} }}");
        src.push_str("fn main() {\n    let a = None\n");
        for i in 0..n {
            let _ = writeln!(src, "    let mut v{i} = get_raw(a)");
        }
        let call_args = (0..n)
            .map(|i| format!("mut v{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(src, "    take({call_args})");
        src.push_str("    let _k: OptA? = a\n");
        for i in 0..n {
            let _ = writeln!(src, "    let _u{i} = v{i}");
        }
        src.push_str("}\n");
        VISITS.set(0);
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "n={n}: expected clean program: {ds:?}");
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "n={n}: unexpected errors: {ds:?}"
        );
        VISITS.get()
    };
    assert_near_linear_for_at("wide mut opt-assoc VISITS: ", 16, measure);
}

fn join_indexed(k: usize, f: impl Fn(usize) -> String) -> String {
    (0..k).map(f).collect::<Vec<_>>().join(", ")
}

fn lines_indexed(k: usize, f: impl Fn(usize) -> String) -> String {
    let mut out = String::new();
    for i in 0..k {
        out.push_str(&f(i));
        out.push('\n');
    }
    out
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per deferred bound scaling shape"
)]
fn deferred_open_bounds_src(shape: &str, k: usize) -> String {
    match shape {
        "make_settled" => {
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<i64>"));
            let tnames = join_indexed(k, |i| format!("T{i}"));
            let fields = lines_indexed(k, |i| format!("    _a{i}: T{i}?"));
            let params = join_indexed(k, |i| format!("_a{i}: T{i}?"));
            let inits = join_indexed(k, |i| format!("_a{i}: _a{i}"));
            let lets = lines_indexed(k, |i| format!("    let a{i} = None"));
            let args = join_indexed(k, |i| format!("a{i}"));
            let settles = lines_indexed(k, |i| format!("    let _k{i}: A? = a{i}"));
            format!(
                "interface Has<X> {{}}\nstruct A: Has<i64> {{}}\n\
                 struct Guard<{tbounds}> {{\n{fields}}}\n\
                 fn make<{tbounds}>({params}) -> Guard<{tnames}> {{\n    Guard({inits})\n}}\n\
                 fn main() {{\n{lets}    let _g = make({args})\n{settles}}}\n"
            )
        }
        "open_wait_join" => {
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<i64>"));
            let tnames = join_indexed(k, |i| format!("T{i}"));
            let fields = lines_indexed(k, |i| format!("    _a{i}: T{i}?"));
            let lets = lines_indexed(k, |i| format!("    let t{i} = None"));
            let inits = join_indexed(k, |i| format!("_a{i}: t{i}"));
            let settles = lines_indexed(k, |i| format!("    let _k{i}: A? = t{i}"));
            format!(
                "interface Has<X> {{}}\nstruct A: Has<i64> {{}}\n\
                 struct Guard<{tbounds}, U> {{\n{fields}    _u: U\n}}\n\
                 type G<{tnames}, U> = Guard<{tnames}, U>\n\
                 fn main() {{\n{lets}    let _g = if true {{\n        G({inits}, _u: 1)\n    \
                 }} else {{\n        G({inits}, _u: Some(2))\n    }}\n{settles}}}\n"
            )
        }
        "left_waiting_int" => {
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<i64>"));
            let tnames = join_indexed(k, |i| format!("T{i}"));
            let fields = lines_indexed(k, |i| format!("    _a{i}: T{i}"));
            let params = join_indexed(k, |i| format!("_a{i}: T{i}"));
            let inits = join_indexed(k, |i| format!("_a{i}: _a{i}"));
            let lets = lines_indexed(k, |i| format!("    let n{i} = 1"));
            let args = join_indexed(k, |i| format!("Num(_n: n{i})"));
            format!(
                "interface Has<X> {{}}\nstruct Num<N> {{\n    _n: N\n}}\n\
                 extend Num<i64>: Has<i64> {{}}\n\
                 struct Guard<{tbounds}> {{\n{fields}}}\n\
                 fn make<{tbounds}>({params}) -> Guard<{tnames}> {{\n    Guard({inits})\n}}\n\
                 fn main() {{\n{lets}    let _g = make({args})\n}}\n"
            )
        }
        "extend_touch" => {
            let tnames = join_indexed(k, |i| format!("T{i}"));
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<i64>"));
            let fields = lines_indexed(k, |i| format!("    _a{i}: T{i}?"));
            let lets = lines_indexed(k, |i| format!("    let a{i} = None"));
            let inits = join_indexed(k, |i| format!("_a{i}: a{i}"));
            let settles = lines_indexed(k, |i| format!("    let _k{i}: A? = a{i}"));
            format!(
                "interface Has<X> {{}}\nstruct A: Has<i64> {{}}\n\
                 struct Guard<{tnames}> {{\n{fields}}}\n\
                 extend<{tbounds}> Guard<{tnames}> {{\n    fn touch(self) {{}}\n}}\n\
                 fn main() {{\n{lets}    let g = Guard({inits})\n    g.touch()\n{settles}}}\n"
            )
        }
        "cross_param" => {
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<U{i}>, U{i}"));
            let tnames = join_indexed(k, |i| format!("T{i}, U{i}"));
            let fields = lines_indexed(k, |i| format!("    _a{i}: T{i}?\n    _u{i}: U{i}?"));
            let params = join_indexed(k, |i| format!("_a{i}: T{i}?, _u{i}: U{i}?"));
            let inits = join_indexed(k, |i| format!("_a{i}: _a{i}, _u{i}: _u{i}"));
            let lets = lines_indexed(k, |i| format!("    let a{i} = None\n    let u{i} = None"));
            let args = join_indexed(k, |i| format!("a{i}, u{i}"));
            let settles = lines_indexed(k, |i| {
                format!("    let _k{i}: A? = a{i}\n    let _v{i}: i64? = u{i}")
            });
            format!(
                "interface Has<X> {{}}\nstruct A: Has<i64> {{}}\n\
                 struct Guard<{tbounds}> {{\n{fields}}}\n\
                 fn make<{tbounds}>({params}) -> Guard<{tnames}> {{\n    Guard({inits})\n}}\n\
                 fn main() {{\n{lets}    let _g = make({args})\n{settles}}}\n"
            )
        }
        "wide_single_bound" => {
            let xnames = join_indexed(k, |i| format!("X{i}"));
            let opt_ints = join_indexed(k, |_| String::from("i64?"));
            let unames = join_indexed(k, |i| format!("U{i}"));
            let params = join_indexed(k, |i| format!("_x{i}: U{i}"));
            let lets = lines_indexed(k, |i| format!("    let x{i} = None"));
            let args = join_indexed(k, |i| format!("x{i}"));
            let settles = lines_indexed(k, |i| {
                format!("    let _r{i} = if true {{ x{i} }} else {{ Some(one) }}")
            });
            format!(
                "interface Has<{xnames}> {{}}\nstruct A: Has<{opt_ints}> {{}}\n\
                 fn require<T: Has<{unames}>, {unames}>(_t: T, {params}) {{}}\n\
                 fn main() {{\n    let one: i64 = 1\n{lets}    require(A(), {args})\n{settles}}}\n"
            )
        }
        "check_early_mut_places" => {
            let tbounds = join_indexed(k, |i| format!("T{i}: Has<i64>"));
            let params = join_indexed(k, |i| format!("mut x{i}: T{i}?"));
            let resets = lines_indexed(k, |i| format!("    x{i} = None"));
            let lets = lines_indexed(k, |i| format!("    let mut a{i} = None"));
            let args = join_indexed(k, |i| format!("mut a{i}"));
            let settles = lines_indexed(k, |i| format!("    let _k{i}: A? = a{i}"));
            format!(
                "interface Has<X> {{}}\nstruct A: Has<i64> {{}}\n\
                 fn need<{tbounds}>({params}) {{\n{resets}}}\n\
                 fn main() {{\n{lets}    need({args})\n{settles}}}\n"
            )
        }
        other => panic!("unknown deferred open bounds shape: {other}"),
    }
}

#[test]
fn deferred_open_bounds_should_scale_linearly() {
    use crate::check::generic::EXAMINED;
    use crate::check::infer::VISITS;
    use crate::check::interface::BOUND_OBLIGATION_STEPS;

    for shape in [
        "make_settled",
        "open_wait_join",
        "left_waiting_int",
        "extend_touch",
        "cross_param",
        "wide_single_bound",
        "check_early_mut_places",
    ] {
        let mut visits = Vec::new();
        let mut open_waits = Vec::new();
        assert_near_linear_for_at(&format!("{shape} BOUND_OBLIGATION_STEPS: "), 16, |k| {
            let src = deferred_open_bounds_src(shape, k);
            BOUND_OBLIGATION_STEPS.set(0);
            VISITS.set(0);
            OPEN_WAIT_STEPS.set(0);
            EXAMINED.set(0);
            let (_, ds) = checked(&src);
            assert!(ds.is_empty(), "{shape} k={k}: {ds:?}");
            let steps = BOUND_OBLIGATION_STEPS.get();
            assert!(steps > 0, "{shape} k={k}: expected positive steps");
            if shape == "check_early_mut_places" {
                assert!(
                    EXAMINED.get() >= k,
                    "{shape} k={k}: expected check_early to examine at least {k} bounds, got {}",
                    EXAMINED.get()
                );
            }
            if matches!(k, 16 | 32 | 48) {
                visits.push(VISITS.get());
                open_waits.push(OPEN_WAIT_STEPS.get());
            }
            steps
        });
        assert_near_linear_for(
            &format!("{shape} VISITS: "),
            visits[0],
            visits[1],
            visits[2],
        );
        if shape == "open_wait_join" {
            assert_near_linear_for(
                &format!("{shape} OPEN_WAIT_STEPS: "),
                open_waits[0],
                open_waits[1],
                open_waits[2],
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one row per deferred bound semantic case"
)]
fn applied_bound_should_preserve_semantics_across_deferred_paths() {
    let rows: [AssocNeedleRow; 28] = [
        (
            "outer type parameter passed into deferred bound conforms",
            "interface Has<X> {}\nfn require<T: Has<X>, X>(_t: T?, _x: X) {}\nstruct Wrap<U>: Has<U> {}\nfn make<U>(x: U) {\n    let t = None\n    require(t, x)\n    let _k: Wrap<U>? = t\n}\nfn main() {\n    make(1)\n}",
            &[],
        ),
        (
            "outer type parameter passed into deferred bound reports E0154 when non-conforming",
            "interface Has<X> {}\nfn require<T: Has<X>, X>(_t: T?, _x: X) {}\nstruct Bad {}\nfn make<U>(x: U) {\n    let t = None\n    require(t, x)\n    let _k: Bad? = t\n}\nfn main() {\n    make(1)\n}",
            &[(Code::NotConform, "require(t, x)")],
        ),
        (
            "deferred associated-type bound conforms after base settles",
            "interface Elem { type Item }\ninterface Has<X> {}\nstruct S: Elem { type Item = i64 }\nstruct A: Has<i64> {}\nfn require<T: Elem, U: Has<T.Item>>(_t: T?, _u: U) {}\nfn main() {\n    let t = None\n    require(t, A())\n    let _k: S? = t\n}",
            &[],
        ),
        (
            "deferred associated-type bound reports E0154 when settled item does not conform",
            "interface Elem { type Item }\ninterface Has<X> {}\nstruct S: Elem { type Item = string }\nstruct A: Has<i64> {}\nfn require<T: Elem, U: Has<T.Item>>(_t: T?, _u: U) {}\nfn main() {\n    let t = None\n    require(t, A())\n    let _k: S? = t\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "mixed concrete and open associated-type bound conforms after open sibling settles",
            "interface Elem { type Item }\ninterface PairHas<X, Y> {}\nstruct S1: Elem { type Item = string }\nstruct S2: Elem { type Item = i64 }\nstruct A: PairHas<string, i64> {}\nfn require<T: Elem, V: Elem, U: PairHas<T.Item, V.Item>>(_t: T, _v: V?, _u: U) {}\nfn main() {\n    let v = None\n    require(S1(), v, A())\n    let _k: S2? = v\n}",
            &[],
        ),
        (
            "mixed concrete and open associated-type bound reports E0154 when non-conforming",
            "interface Elem { type Item }\ninterface PairHas<X, Y> {}\nstruct S1: Elem { type Item = string }\nstruct S2: Elem { type Item = bool }\nstruct A: PairHas<string, i64> {}\nfn require<T: Elem, V: Elem, U: PairHas<T.Item, V.Item>>(_t: T, _v: V?, _u: U) {}\nfn main() {\n    let v = None\n    require(S1(), v, A())\n    let _k: S2? = v\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "left-waiting open Int inside associated-type bound defaults to i64 and conforms",
            "interface Elem { type Item }\ninterface Has<X> {}\nstruct Clash<N> { _n: N }\nextend Clash<i64>: Elem { type Item = string }\nextend Clash<u8>: Elem { type Item = bool }\nstruct A: Has<string> {}\nfn require<S: Elem, U: Has<S.Item>>(_s: S, _u: U) {}\nfn main() {\n    let n = 1\n    require(Clash(_n: n), A())\n}",
            &[],
        ),
        (
            "left-waiting open Int inside associated-type bound defaults to i64 and reports E0154",
            "interface Elem { type Item }\ninterface Has<X> {}\nstruct Clash<N> { _n: N }\nextend Clash<i64>: Elem { type Item = string }\nextend Clash<u8>: Elem { type Item = bool }\nstruct A: Has<bool> {}\nfn require<S: Elem, U: Has<S.Item>>(_s: S, _u: U) {}\nfn main() {\n    let n = 1\n    require(Clash(_n: n), A())\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "left-waiting open Int bound argument without assoc defaults to i64 and conforms",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nfn require<T: Has<N>, N>(_t: T, _n: N) {}\nfn main() {\n    let n = 1\n    require(A(), n)\n}",
            &[],
        ),
        (
            "left-waiting open Int bound argument without assoc defaults to i64 and reports E0154",
            "interface Has<X> {}\nstruct A: Has<u8> {}\nfn require<T: Has<N>, N>(_t: T, _n: N) {}\nfn main() {\n    let n = 1\n    require(A(), n)\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "left-waiting open Any bound argument reports E0050 instead of E0154",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nfn require<T: Has<U>, U>(_t: T, _u: U?) {}\nfn main() {\n    let u = None\n    require(A(), u)\n}",
            &[(Code::CannotInfer, "None")],
        ),
        (
            "deferred interface argument check on applied any type conforms",
            "interface Tag {}\nstruct Good: Tag {}\ninterface Iface<T: Tag> { fn ping(self) -> i64 }\nstruct Holder<A, B> { _a: A?; _b: B? }\ntype AnyHolder<T> = Holder<T, any Iface<T>>\nfn main() {\n    let t = None\n    let _h = AnyHolder(_a: t, _b: None)\n    let _k: Good? = t\n}",
            &[],
        ),
        (
            "deferred interface argument check on applied any type reports E0154",
            "interface Tag {}\nstruct Bad {}\ninterface Iface<T: Tag> { fn ping(self) -> i64 }\nstruct Holder<A, B> { _a: A?; _b: B? }\ntype AnyHolder<T> = Holder<T, any Iface<T>>\nfn main() {\n    let t = None\n    let _h = AnyHolder(_a: t, _b: None)\n    let _k: Bad? = t\n}",
            &[(Code::NotConform, "AnyHolder(_a: t, _b: None)")],
        ),
        (
            "deferred implied alias bound conforms after open base settles",
            "interface Elem { type Item }\nstruct Good: Elem { type Item = i64 }\nstruct Two<A, B> { a: A?; b: B? }\ntype TwoItem<T> = Two<T, T.Item>\nfn main() {\n    let t = None\n    let _x = TwoItem(a: t, b: None)\n    let _k: Good? = t\n}",
            &[],
        ),
        (
            "deferred implied alias bound reports E0154 after open base settles",
            "interface Elem { type Item }\nstruct Bad {}\nstruct Two<A, B> { a: A?; b: B? }\ntype TwoItem<T> = Two<T, T.Item>\nfn main() {\n    let t = None\n    let _x = TwoItem(a: t, b: None)\n    let _k: Bad? = t\n}",
            &[(Code::NotConform, "TwoItem(a: t, b: None)")],
        ),
        (
            "rejected early binding on mut places skips dependent bound without panicking",
            "interface Has<X> {}\ninterface Dep<X> {}\nstruct Bad {}\nstruct A {}\nfn need<T: Has<i64>, U: Dep<T>>(mut t: T?, mut u: U?) {\n    t = None\n    u = None\n}\nfn main() {\n    let mut t = Some(Bad())\n    let mut u = Some(A())\n    need(mut t, mut u)\n}",
            &[(Code::NotConform, "t, mut u")],
        ),
        (
            "failed generic call defaults open Int to i64 and reports E0154 against Has<u8>",
            "interface Has<X> {}\nstruct A: Has<u8> {}\nfn f<T: Has<N>, N, P>(_t: T, _n: N, _p: P, _q: P) {}\nfn main() {\n    let n = 1\n    f(A(), n, true, \"z\")\n    let _later: u8 = n\n}",
            &[
                (Code::Mismatch, "f(A(), n, true, \"z\")"),
                (Code::NotConform, "A()"),
            ],
        ),
        (
            "failed generic call defaults open Int to i64 and satisfies Has<i64> control",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nfn f<T: Has<N>, N, P>(_t: T, _n: N, _p: P, _q: P) {}\nfn main() {\n    let n = 1\n    f(A(), n, true, \"z\")\n    let _later: u8 = n\n}",
            &[(Code::Mismatch, "f(A(), n, true, \"z\")")],
        ),
        (
            "obsolete closed-form bound obligation is skipped after open form settles",
            "interface Has<X> {}\nstruct A: Has<i64?> {}\nstruct Box<U> { _v: U }\nfn make<T: Has<U>, U>(_t: T, u: U) -> Box<U> { Box(_v: u) }\nfn main() {\n    let _w = if true {\n        make(A(), 1)\n    } else {\n        Box<i64?>(_v: Some(2))\n    }\n}",
            &[],
        ),
        (
            "open_at_ty rejects candidate with broken parameterized candidate bound",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nstruct P2<X, Y> { a: X; b: Y }\nfn f3<T: Has<U>, U>(t: T, u: U) -> P2<[T], [U]> { P2(a: [t], b: [u]) }\nfn ep<X, Y>() -> P2<[X?], [Y?]> { P2(a: [], b: []) }\nfn main() {\n    let _w = [ep(), f3(A(), 3), P2<[A?], [u8?]>(a: [], b: [])]\n}",
            &[(Code::Mismatch, "[ep()")],
        ),
        (
            "open_wrap_if_needed rejects candidate with broken open-wait candidate bound",
            "interface Tag {}\nstruct Good: Tag {}\ninterface Iface<T: Tag> { fn ping(self) -> i64 }\nstruct P2<X, Y> { a: X; b: Y }\ntype OptAny<T> = P2<[T], [any Iface<T>]>?\nfn ep<X, Y>() -> P2<[X?], [Y]>? { None }\nfn main() {\n    let _w = [ep(), OptAny.Some(P2(a: [Good()], b: [])), Some(P2(a: [Some(Good())], b: []))]\n}",
            &[(Code::Mismatch, "[ep()")],
        ),
        (
            "wide bound with closed subject settles args in forward order and conforms",
            "interface Has<X, Y, Z> {}\nstruct A: Has<i64?, string?, bool?> {}\nfn require<T: Has<U0, U1, U2>, U0, U1, U2>(_t: T, _x0: U0, _x1: U1, _x2: U2) {}\nfn main() {\n    let x0 = None\n    let x1 = None\n    let x2 = None\n    require(A(), x0, x1, x2)\n    let _k0: i64? = x0\n    let _k1: string? = x1\n    let _k2: bool? = x2\n}",
            &[],
        ),
        (
            "wide bound with closed subject settles args in reverse order and conforms",
            "interface Has<X, Y, Z> {}\nstruct A: Has<i64?, string?, bool?> {}\nfn require<T: Has<U0, U1, U2>, U0, U1, U2>(_t: T, _x0: U0, _x1: U1, _x2: U2) {}\nfn main() {\n    let x0 = None\n    let x1 = None\n    let x2 = None\n    require(A(), x0, x1, x2)\n    let _k2: bool? = x2\n    let _k1: string? = x1\n    let _k0: i64? = x0\n}",
            &[],
        ),
        (
            "wide bound with closed subject settles args in reverse order and reports E0154",
            "interface Has<X, Y, Z> {}\nstruct A: Has<i64?, string?, bool?> {}\nfn require<T: Has<U0, U1, U2>, U0, U1, U2>(_t: T, _x0: U0, _x1: U1, _x2: U2) {}\nfn main() {\n    let x0 = None\n    let x1 = None\n    let x2 = None\n    require(A(), x0, x1, x2)\n    let _k2: bool? = x2\n    let _k1: i64? = x1\n    let _k0: i64? = x0\n}",
            &[(Code::NotConform, "A()")],
        ),
        (
            "wide bound with open subject skips pre-settled first arg and conforms",
            "interface Has<X, Y> {}\nstruct A: Has<i64?, bool?> {}\nfn require<T: Has<U0, U1>, U0, U1>(_t: T?, _x0: U0, _x1: U1) {}\nfn main() {\n    let t = None\n    let x0 = None\n    let x1 = None\n    require(t, x0, x1)\n    let _k0: i64? = x0\n    let _kt: A? = t\n    let _k1: bool? = x1\n}",
            &[],
        ),
        (
            "wide bound with open subject skips pre-settled first arg and reports E0154",
            "interface Has<X, Y> {}\nstruct A: Has<i64?, bool?> {}\nfn require<T: Has<U0, U1>, U0, U1>(_t: T?, _x0: U0, _x1: U1) {}\nfn main() {\n    let t = None\n    let x0 = None\n    let x1 = None\n    require(t, x0, x1)\n    let _k0: i64? = x0\n    let _kt: A? = t\n    let _k1: string? = x1\n}",
            &[(Code::NotConform, "require(t, x0, x1)")],
        ),
        (
            "extension block with closed and open receiver params defers only open bound",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nstruct Bad {}\nstruct Pair<T, U> { _a: T; _b: U? }\nextend<T: Has<i64>, U: Has<i64>> Pair<T, U> {\n    fn touch(self) {}\n}\nfn main() {\n    let u = None\n    let p = Pair(_a: A(), _b: u)\n    p.touch()\n    let _k: Bad? = u\n}",
            &[(Code::NotConform, "p.touch()")],
        ),
        (
            "deferred early bound on open mut argument reports E0154 after non-conforming settlement",
            "interface Has<X> {}\nstruct Bad {}\nfn need<T: Has<i64>>(mut x: T?) { x = None }\nfn main() {\n    let mut a = None\n    need(mut a)\n    let _k: Bad? = a\n}",
            &[(Code::NotConform, "a)\n")],
        ),
    ];
    for (row, src, expected) in rows {
        let want: Vec<Wanted> = expected
            .iter()
            .map(|&(code, needle)| {
                let off = src
                    .rfind(needle)
                    .expect("every test row should hold its span needle");
                (code, line_col(src, off))
            })
            .collect();
        codes_row(row, src, &want);
    }
}

#[test]
fn speculative_wrap_should_wrap_when_parameterized_deferred_bound_rejects() {
    let rows = [
        (
            "open subject rejects optional unification and wraps local",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nfn make<T: Has<X>, X>(_x: X) -> T { panic(\"unused\") }\nfn main() {\n    let u: i64 = 1\n    let x = make(u)\n    let _r = if true { x } else { Some(A()) }\n}",
        ),
        (
            "open bound argument rejects optional unification and wraps local",
            "interface Has<X> {}\nstruct A: Has<i64> {}\nfn make<T: Has<U>, U>(_t: T) -> U { panic(\"unused\") }\nfn main() {\n    let x = make(A())\n    let n: i64 = 1\n    let _r = if true { x } else { Some(n) }\n}",
        ),
    ];
    for (row, src) in rows {
        let (program, ds) = checked(src);
        assert!(ds.is_empty(), "{row}: unexpected diagnostics: {ds:?}");
        let program = program.expect("clean program should lower to TIR");
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("program should contain main");
        let then_wraps_local = main.body.stmts.iter().any(|stmt| {
            let tir::Stmt::Let { init, .. } = stmt else {
                return false;
            };
            let tir::ExprKind::If { then_block, .. } = &init.kind else {
                return false;
            };
            let Some(then_val) = then_block.value.as_deref() else {
                return false;
            };
            matches!(
                &then_val.kind,
                tir::ExprKind::Wrap(inner) if matches!(inner.kind, tir::ExprKind::Local(_))
            )
        });
        assert!(
            then_wraps_local,
            "{row}: expected then branch to emit ExprKind::Wrap(Local(_))"
        );
    }
}

#[test]
fn apply_bound_should_match_subst_args_on_mixed_associated_type_projections() {
    let decls = "\
interface Has {
    type Item
}
struct Wrap<T> {
    v: T
}
extend<T> Wrap<T>: Has {
    type Item = T
}
struct Bad {}
";
    joins::with_params(decls, "_w: Wrap<i64>, _b: Bad", |c, params| {
        let Some(Declared::Known(has)) = c.names.interface(Symbol::intern("Has")) else {
            panic!("`Has` should be declared as a known interface");
        };
        let a = Type::intern(TypeKind::Param(Symbol::intern("A"), 0));
        let b = Type::intern(TypeKind::Param(Symbol::intern("B"), 1));
        let list = TypeArgs::intern(&[
            Type::intern(TypeKind::Assoc(a, has, TypeArgs::NONE, 0)),
            Type::intern(TypeKind::Assoc(b, has, TypeArgs::NONE, 0)),
        ]);
        let bound = interface::Bound {
            interface: has,
            args: list,
            at: Span::new(0, 0),
        };
        let applied = c.apply_bound(bound, params);
        let expected = c.subst_args(list, params);
        assert_eq!(c.resolve_applied_args(applied), expected);
        let defaulted = c
            .default_applied_bound(applied)
            .expect("closed mixed projections should default to Some");
        assert_eq!(c.resolve_applied_args(defaulted), expected);
        assert_eq!(c.bound_watch_or_closed(Type::I64, applied), (Type::I64, 2));
    });
}

#[test]
fn resolve_applied_args_should_preserve_unchanged_list_and_copy_on_change() {
    let decls = "interface Has<X, Y, Z> {}\n";
    joins::with_params(decls, "", |c, _| {
        let Some(Declared::Known(has)) = c.names.interface(Symbol::intern("Has")) else {
            panic!("`Has` should be declared as a known interface");
        };
        let v0 = c.table.fresh(infer::Kind::Any, Span::new(0, 0));
        let v1 = c.table.fresh(infer::Kind::Any, Span::new(0, 0));
        let v2 = c.table.fresh(infer::Kind::Any, Span::new(0, 0));
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("X"), 0));
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("Y"), 1));
        let p2 = Type::intern(TypeKind::Param(Symbol::intern("Z"), 2));
        let bound = interface::Bound {
            interface: has,
            args: TypeArgs::intern(&[p0, p1, p2]),
            at: Span::new(0, 0),
        };
        let applied = c.apply_bound(bound, &[v0, v1, v2]);
        assert_eq!(
            c.resolve_applied_args(applied),
            TypeArgs::intern(&[v0, v1, v2])
        );
        assert!(c.unify(v1, Type::I64));
        assert_eq!(
            c.resolve_applied_args(applied),
            TypeArgs::intern(&[v0, Type::I64, v2])
        );
        assert!(c.unify(v0, Type::BOOL));
        assert_eq!(
            c.resolve_applied_args(applied),
            TypeArgs::intern(&[Type::BOOL, Type::I64, v2])
        );
    });
}

#[test]
fn closed_bound_check_should_allow_conforming_optional_context() {
    let src = "\
fn mk<T: Eq>() -> T {
    panic(\"unused\")
}
fn main() {
    let _x: i64? = mk()
}
";
    let (program, ds) = checked(src);
    assert!(
        ds.is_empty(),
        "conforming `i64?` should unify instead of wrapping: {ds:?}"
    );
    let program = program.expect("clean program should lower to TIR");
    let main = program
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("program should contain main");
    let has_wrap = main.body.stmts.iter().any(|stmt| {
        matches!(
            stmt,
            tir::Stmt::Let {
                init: tir::Expr {
                    kind: tir::ExprKind::Wrap(_),
                    ..
                },
                ..
            }
        )
    });
    assert!(
        !has_wrap,
        "conforming `i64?` should instantiate `mk<i64?>` without wrapping: {:?}",
        main.body.stmts
    );
}

/// One table row for `diagnostic_row`: name, source, primary `(line, col, text)`, and secondaries.
type DiagRow<'a> = (
    &'a str,
    &'a str,
    (usize, usize, &'a str),
    &'a [(usize, usize)],
);

#[test]
fn generic_nested_optional_calls_should_report_e0032_instead_of_e0050_for_nested_misfits() {
    let rows: &[DiagRow<'_>] = &[
        (
            "array_arg_missing_two_optionals",
            "fn g<T>(_x: [T]??) -> i64 { 1 }\nfn main() { print(g([1])) }",
            (2, 21, "[1]"),
            &[],
        ),
        (
            "some_array_missing_two_optionals",
            "fn g3<T>(_x: [T]???) -> i64 { 1 }\nfn main() { print(g3(Some([1]))) }",
            (2, 27, "[1]"),
            &[],
        ),
        (
            "branch_mixing_double_optional_and_int",
            "fn f<T>(_x: T??) -> i64 { 1 }\nfn main() { let o2: i64?? = Some(Some(1)); print(f(if true { o2 } else { 1 })) }",
            (2, 50, "f"),
            &[(2, 62)],
        ),
        (
            "array_mixing_double_optional_and_int",
            "fn f_arr<T>(_x: [T??]) -> i64 { 1 }\nfn main() { let o2: i64?? = Some(Some(1)); print(f_arr([o2, 1])) }",
            (2, 50, "f_arr"),
            &[(2, 57), (2, 61)],
        ),
        (
            "array_mixing_double_optional_and_string",
            "fn f_arr<T>(_x: [T??]) -> i64 { 1 }\nfn main() { let o2: i64?? = Some(Some(1)); print(f_arr([o2, \"bad\"])) }",
            (2, 50, "f_arr"),
            &[(2, 57), (2, 61)],
        ),
        (
            "some_branch_mixing_double_optional_and_int",
            "fn f3<T>(_x: T???) -> i64 { 1 }\nfn main() { let o2: i64?? = Some(Some(1)); print(f3(Some(if true { o2 } else { 1 }))) }",
            (2, 50, "f3"),
            &[(2, 68), (2, 80)],
        ),
        (
            "array_mixing_some_none_and_int",
            "fn f_arr<T>(_x: [T??]) -> i64 { 1 }\nfn main() { print(f_arr([Some(None), 1])) }",
            (2, 19, "f_arr"),
            &[(2, 31), (2, 38)],
        ),
        (
            "branch_mixing_single_optional_and_int",
            "fn f<T>(_x: T??) -> i64 { 1 }\nfn main() { let o: i64? = Some(1); print(f(if true { o } else { 1 })) }",
            (2, 42, "f"),
            &[(2, 54)],
        ),
        (
            "array_mixing_single_optional_and_int_literal",
            "fn f_arr<T>(_x: [T??]) -> i64 { 1 }\nfn main() { let o: i64? = Some(1); print(f_arr([o, 1])) }",
            (2, 42, "f_arr"),
            &[(2, 49), (2, 52)],
        ),
        (
            "array_mixing_single_optional_and_typed_int",
            "fn f_arr<T>(_x: [T??]) -> i64 { 1 }\nfn main() { let o: i64? = Some(1); let x: i64 = 1; print(f_arr([o, x])) }",
            (2, 58, "f_arr"),
            &[(2, 65), (2, 68)],
        ),
        (
            "second_arg_missing_two_optionals",
            "fn f_two<T>(_x: T??, _y: T??) -> i64 { 1 }\nfn main() { let o: i64? = Some(1); print(f_two(o, 2)) }",
            (2, 51, "2"),
            &[(2, 48)],
        ),
        (
            "single_optional_target_from_double_optional_return",
            "fn f_id2<T>(x: T??) -> T?? { x }\nfn main() { let o: i64? = Some(1); let _v: i64? = f_id2(o) }",
            (2, 51, "f_id2(o)"),
            &[(2, 44)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred-bound and symbolic-assoc cases"
)]
fn generic_deferred_bounds_and_symbolic_assoc_should_check_cleanly() {
    let controls: [(&str, &str); 2] = [
        (
            "p18_param_u8_settles_later, unchanged",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<u8>>(t: T, v: T.Item) {
    let x = 1
    let _a = [put(x, v), Some(t)]
    let _y: u8 = x
}
fn main() {}
",
        ),
        (
            "pair_int_and_any_open_conformance_wakes_on_mut_arg, unchanged",
            "\
interface Source {
    type Item: Display
}
struct Pair<A, B> {
    a: A
    b: B
}
extend<T> Pair<u8, T>: Source {
    type Item = i64?
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<S: Source>(v: S.Item) -> S? {
    print(v)
    None
}
fn take_mut<S: Source>(mut x: S.Item) -> S? {
    x = x
    None
}
fn main() {
    let mut n1 = 5
    let n2 = 1
    let opt = None
    let _a = [put(opt), Some(Pair(a: n1, b: opt))]
    let _b = [take_mut(mut n1), Some(HopB(v: n2))]
}
",
        ),
    ];
    for (row, src) in controls {
        let (program, ds) = checked(src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        assert!(program.is_some(), "row `{row}`");
    }

    let failing: [(&str, &str); 14] = [
        (
            "p1_repro_922",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = 1
    let _a = [put(x, v), Some(t)]
}
fn main() {}
",
        ),
        (
            "reversed_join_on_param",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = 1
    let _a = [Some(t), put(x, v)]
}
fn main() {}
",
        ),
        (
            "p3_param_inside_container",
            "\
interface Source<X> {}
interface Tag<X> {}
struct Box<X, A> { x: X; a: A }
extend<X, A: Source<X>> Box<X, A>: Tag<X> {}
fn put<X, S: Tag<X>>(_x: X) -> S? { None }
fn go<T: Source<i64>>(t: T) {
    let x = 1
    let _a = [put(x), Some(Box(x: 0, a: t))]
}
fn main() {}
",
        ),
        (
            "p4_assoc_on_param",
            "\
interface Source<X> { type Item }
interface Wrap { type Inner: Source<i64> }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<W: Wrap>(inner: W.Inner, v: W.Inner.Item) {
    let x = 1
    let _a = [put(x, v), Some(inner)]
}
fn main() {}
",
        ),
        (
            "reversed_join_on_nested_assoc",
            "\
interface Source<X> { type Item }
interface Wrap { type Inner: Source<i64> }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<W: Wrap>(inner: W.Inner, v: W.Inner.Item) {
    let x = 1
    let _a = [Some(inner), put(x, v)]
}
fn main() {}
",
        ),
        (
            "wrapped_array_optional_dag_on_nested_assoc",
            "\
interface Source<X> { type Item }
interface Wrap { type Inner: Source<i64> }
struct Pair<A, B> { a: A; b: B }
fn put_arr<X, S: Source<X>>(_x: X, _v: [S.Item]) -> S? { None }
fn put_opt<X, S: Source<X>>(_x: X, _v: S.Item?) -> S? { None }
fn put_dag<X, S: Source<X>>(_x: X, _v: Pair<S.Item, S.Item>) -> S? { None }
fn go<W: Wrap>(inner: W.Inner, v: W.Inner.Item) {
    let x = 1
    let y = 1
    let z = 1
    let _a = [put_arr(x, [v]), Some(inner)]
    let _b = [put_opt(y, Some(v)), Some(inner)]
    let _c = [put_dag(z, Pair(a: v, b: v)), Some(inner)]
}
fn main() {}
",
        ),
        (
            "nominal_struct_enum_any_wrappers_on_param_assoc",
            "\
interface Source<X> { type Item }
struct BoxC<A> { a: A }
enum MaybeE<A> { Val(A); Empty }
interface BoxI<A> {}
struct WrapS<A> { a: A }
extend<A> WrapS<A>: BoxI<A> {}
fn put_c<X, S: Source<X>>(_x: X, _v: BoxC<S.Item>) -> S? { None }
fn put_e<X, S: Source<X>>(_x: X, _v: MaybeE<S.Item>) -> S? { None }
fn put_any<X, S: Source<X>>(_x: X, _v: any BoxI<S.Item>) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = 1
    let y = 1
    let z = 1
    let _a = [put_c(x, BoxC(a: v)), Some(t)]
    let _b = [put_e(y, MaybeE.Val(v)), Some(t)]
    let _c = [put_any(z, WrapS(a: v)), Some(t)]
}
fn main() {}
",
        ),
        (
            "p5_method_on_generic_struct",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
struct Holder<T> { t: T }
extend<T: Source<i64>> Holder<T> {
    fn go(self, v: T.Item) {
        let x = 1
        let _a = [put(x, v), Some(self.t)]
    }
}
fn main() {}
",
        ),
        (
            "p6_method_own_and_owner_params",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
struct Holder<A> { a: A }
extend<A> Holder<A> {
    fn go<U: Source<i64>>(self, u: U, v: U.Item) {
        let x = 1
        let _a = [put(x, v), Some(u)]
    }
}
fn main() {}
",
        ),
        (
            "deferred_bound_in_conformance_method",
            "\
interface Source<X> { type Item }
interface Runner {
    fn run(self)
}
fn need<X, S: Source<X>>(_x: X, _s: S) {}
struct Holder<T> { t: T }
extend<T: Source<i64>> Holder<T>: Runner {
    fn run(self) {
        let x = 1
        need(x, self.t)
    }
}
fn main() {}
",
        ),
        (
            "p14_deferred_bound_direct_call",
            "\
interface Source<X> {}
fn need<X, S: Source<X>>(_x: X, _s: S) {}
fn go<T: Source<i64>>(t: T) {
    let x = 1
    need(x, t)
}
fn main() {}
",
        ),
        (
            "symbolic_assoc_inside_assoc_arg",
            "\
interface Tag<A> { type Out }
interface Source<X> { type Item }
fn put<X, T: Source<X>, U: Tag<T.Item>>(_x: X, _t: T, _v: U.Out) -> U? { None }
fn go<T: Source<i64>, U: Tag<T.Item>>(t: T, u: U, v: U.Out) {
    let x = 1
    let _a = [put(x, t, v), Some(u)]
}
fn main() {}
",
        ),
        (
            "multi_arg_interface_assoc",
            "\
interface Source<X, Y> { type Item }
fn put<X, Y, S: Source<X, Y>>(_x: X, _y: Y, _v: S.Item) -> S? { None }
fn go<T: Source<i64, i64>>(t: T, v: T.Item) {
    let x = 1
    let y = 2
    let _a = [put(x, y, v), Some(t)]
}
fn main() {}
",
        ),
        (
            "negative_and_wide_open_int_literals",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = -1
    let y = 300
    let _a = [put(x, v), Some(t)]
    let _b = [put(y, v), Some(t)]
}
fn main() {}
",
        ),
    ];
    for (row, src) in failing {
        let (program, ds) = checked(src);
        assert!(ds.is_empty(), "row `{row}`: {ds:?}");
        assert!(program.is_some(), "row `{row}`");
    }
}

#[test]
fn generic_bounded_one_wrap_args_should_report_bound_failure_before_join_conflict() {
    let rows: &[DiagRow<'_>] = &[
        (
            "one_optional_param_first",
            "struct NoEq { d: any Display }\nfn f_eq1<T: Eq>(_x: T?, _y: T) -> i64 { 1 }\nfn main() { let a = NoEq(d: 1); print(f_eq1(a, 1)) }",
            (3, 45, "a"),
            &[(2, 13)],
        ),
        (
            "one_optional_param_second",
            "struct NoEq { d: any Display }\nfn f_eq1_rev<T: Eq>(_y: T, _x: T?) -> i64 { 1 }\nfn main() { let a = NoEq(d: 1); print(f_eq1_rev(1, a)) }",
            (3, 52, "a"),
            &[(2, 17)],
        ),
        (
            "two_optional_param_first",
            "struct NoEq { d: any Display }\nfn f_eq2<T: Eq>(_x: T??, _y: T) -> i64 { 1 }\nfn main() { let oa: NoEq? = Some(NoEq(d: 1)); print(f_eq2(oa, 1)) }",
            (3, 59, "oa"),
            &[(2, 13)],
        ),
        (
            "two_optional_param_second",
            "struct NoEq { d: any Display }\nfn f_eq2_rev<T: Eq>(_y: T, _x: T??) -> i64 { 1 }\nfn main() { let oa: NoEq? = Some(NoEq(d: 1)); print(f_eq2_rev(1, oa)) }",
            (3, 66, "oa"),
            &[(2, 17)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred-bound diagnostic rows"
)]
fn generic_deferred_bounds_should_report_exact_diagnostics_with_live_body() {
    type Expected<'a> = &'a [(Code, (usize, usize), bool)];
    let rows: [(&str, &str, Expected<'_>); 13] = [
        (
            "p2_missing_bound",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X) -> S? { None }
fn go<T>(t: T) {
    let x = 1
    let _a = [put(x), Some(t)]
}
fn main() {}
",
            &[(Code::NotConform, (5, 15), false)],
        ),
        (
            "p7d_marker_via_join",
            "\
interface Source<X> {}
interface Marker {}
struct Box<X, A> { x: X; a: A }
extend<A: Marker> Box<i64, A>: Marker {}
fn put<X, S: Marker>(_x: X) -> S? { None }
fn go<T: Source<i64>>(t: T) {
    let x = 1
    let _a = [put(x), Some(Box(x: x, a: t))]
}
fn main() {}
",
            &[(Code::NotConform, (8, 15), true)],
        ),
        (
            "method_own_param_failing_unparam_bound",
            "\
interface Source<X> {}
interface Marker {}
struct Box<X, A> { x: X; a: A }
extend<A: Marker> Box<i64, A>: Marker {}
fn put<X, S: Marker>(_x: X) -> S? { None }
struct Holder<A> { a: A }
extend<A> Holder<A> {
    fn go<U: Source<i64>>(self, u: U) {
        let x = 1
        let _a = [put(x), Some(Box(x: x, a: u))]
    }
}
fn main() {}
",
            &[(Code::NotConform, (10, 19), true)],
        ),
        (
            "p8_unknown_param_broken_bound",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X) -> S? { None }
fn go<T: Missing>(t: T) {
    let x = 1
    let _a = [put(x), Some(t)]
}
fn main() {}
",
            &[(Code::UnknownType, (3, 10), true)],
        ),
        (
            "p9_two_functions_cache_isolation",
            "\
interface Source<X> {}
struct Box<X, A> { x: X; a: A }
extend<X, A: Source<X>> Box<X, A>: Source<X> {}
fn put<X, S: Source<X>>(_x: X) -> S? { None }
fn f1<T: Source<i64>>(t: T) {
    let x = 1
    let _a = [put(x), Some(Box(x: 0, a: t))]
}
fn f2<U>(u: U) {
    let x = 1
    let _a = [put(x), Some(Box(x: 0, a: u))]
}
fn main() {}
",
            &[(Code::NotConform, (11, 15), false)],
        ),
        (
            "p12_failed_return_type_with_held",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) -> MissingType {
    let x = 1
    let _a = [put(x, v), Some(t)]
}
fn main() {}
",
            &[(Code::UnknownType, (3, 43), true)],
        ),
        (
            "failed_return_type_with_wrong_held_arg",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T) -> MissingType {
    let x = 1
    let _a = [put(x, \"wrong\"), Some(t)]
}
fn main() {}
",
            &[
                (Code::UnknownType, (3, 32), true),
                (Code::Mismatch, (5, 22), false),
            ],
        ),
        (
            "p13_failed_body_with_held",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T, v: T.Item) -> i64 {
    let x = 1
    let _a = [put(x, v), Some(t)]
    \"bad\"
}
fn main() {}
",
            &[(Code::Mismatch, (6, 5), false)],
        ),
        (
            "p17_param_wrong_v_open",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<i64>>(t: T) {
    let x = 1
    let _a = [put(x, \"wrong\"), Some(t)]
}
fn main() {}
",
            &[(Code::Mismatch, (5, 22), false)],
        ),
        (
            "nested_assoc_wrong_v",
            "\
interface Source<X> { type Item }
interface Wrap { type Inner: Source<i64> }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<W: Wrap>(inner: W.Inner) {
    let x = 1
    let _a = [put(x, \"wrong\"), Some(inner)]
}
fn main() {}
",
            &[(Code::Mismatch, (6, 22), false)],
        ),
        (
            "p19_param_v_settles_x_to_u8",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<u8>>(t: T, v: T.Item) {
    let x = 1
    let _a = [put(x, v), Some(t)]
}
fn main() {}
",
            &[
                (Code::NotConform, (5, 15), false),
                (Code::Mismatch, (5, 22), false),
            ],
        ),
        (
            "nested_assoc_missing_bound_u8",
            "\
interface Source<X> { type Item }
interface Wrap { type Inner: Source<u8> }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<W: Wrap>(inner: W.Inner, v: W.Inner.Item) {
    let x = 1
    let _a = [put(x, v), Some(inner)]
}
fn main() {}
",
            &[
                (Code::NotConform, (6, 15), false),
                (Code::Mismatch, (6, 22), false),
            ],
        ),
        (
            "non_default_source_f64",
            "\
interface Source<X> { type Item }
fn put<X, S: Source<X>>(_x: X, _v: S.Item) -> S? { None }
fn go<T: Source<f64>>(t: T, v: T.Item) {
    let x = 1
    let _a = [put(x, v), Some(t)]
}
fn main() {}
",
            &[
                (Code::NotConform, (5, 15), false),
                (Code::Mismatch, (5, 22), false),
            ],
        ),
    ];
    for (row, src, expected) in rows {
        let (program, ds) = checked(src);
        let found: Vec<_> = ds
            .iter()
            .map(|d| (d.code(), at(src, d.span()), d.help().is_some()))
            .collect();
        assert_eq!(found, expected, "row `{row}`");
        assert!(program.is_none(), "row `{row}`");
    }
}

#[test]
fn generic_all_unit_duplicate_param_conflicts_should_report_e0032_without_panicking() {
    let rows: &[DiagRow<'_>] = &[
        (
            "single_unit_pair_element",
            "struct Two<A, B> { a: A; b: B }\nfn f<T>(_x: [Two<T, T>?]) -> i64 { 1 }\nfn main() { let o: Two<unit, string>? = None; print(f([o])) }",
            (3, 53, "f"),
            &[(3, 56)],
        ),
        (
            "two_unit_pair_elements",
            "struct Two<A, B> { a: A; b: B }\nfn f<T>(_x: [Two<T, T>?]) -> i64 { 1 }\nfn main() { let o1: Two<unit, string>? = None; let o2: Two<unit, bool>? = None; print(f([o1, o2])) }",
            (3, 87, "f"),
            &[(3, 90), (3, 94)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_valid_return_and_bound_calls_unchanged() {
    let rows = [
        (
            "optional_any_return_from_concrete_arg, unchanged",
            "interface Seen { fn read(self) -> i64 }\nstruct Eye: Seen { v: i64; fn read(self) -> i64 { self.v } }\nfn opt<T>(x: T) -> T? { x }\nfn main() { let _v: (any Seen)? = opt(Eye(v: 1)) }",
        ),
        (
            "open_int_box_one_wrap_return_target, unchanged",
            "struct Box<T> { v: T }\nfn f_tag1<T>(x: T?) -> T? { x }\nfn main() { let _v: Box<u8>? = f_tag1(Box(v: 1)) }",
        ),
        (
            "open_int_box_two_wrap_return_target, unchanged",
            "struct Box<T> { v: T }\nfn f_tag2<T>(x: T??) -> T?? { x }\nfn main() { let _v: Box<u8>?? = f_tag2(Some(Box(v: 1))) }",
        ),
        (
            "bounded_open_int_box_meets_closed_u8_box, unchanged",
            "struct Box<T> { v: T }\ninterface Tag {}\nextend Box<u8>: Tag {}\nfn f_eq1<T: Tag>(_x: T?, _y: T) -> i64 { 1 }\nfn main() { let b_u8: Box<u8> = Box(v: 1); print(f_eq1(Box(v: 1), b_u8)) }",
        ),
    ];
    for (row, src) in rows {
        clean_row(row, src);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_two_wrap_rejections_unchanged() {
    let rows = [
        (
            "plain_int_at_double_optional, unchanged",
            "fn f<T>(_x: T??) -> i64 { 1 }\nfn main() { print(f(1)) }",
            (2, 21, "1"),
        ),
        (
            "single_optional_at_triple_optional, unchanged",
            "fn f3<T>(_x: T???) -> i64 { 1 }\nfn main() { let o: i64? = None; print(f3(o)) }",
            (2, 42, "o"),
        ),
        (
            "some_int_at_triple_optional, unchanged",
            "fn f3<T>(_x: T???) -> i64 { 1 }\nfn main() { print(f3(Some(1))) }",
            (2, 22, "Some(1)"),
        ),
        (
            "plain_struct_at_double_optional_struct, unchanged",
            "struct Two<A, B> { a: A; b: B }\nfn depth<A, B>(_t: Two<A, B>??, _u: B) -> i64 { 1 }\nfn main() { print(depth(Two(a: 1, b: true), true)) }",
            (3, 25, "Two(a: 1, b: true)"),
        ),
    ];
    for (row, src, pos) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, &[]);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_return_optional_mismatches_unchanged() {
    let rows: &[DiagRow<'_>] = &[
        (
            "double_optional_return_into_single_optional_target, unchanged",
            "fn f_ret2<T>(_x: T) -> T?? { None }\nfn main() { let _v: i64? = f_ret2(1) }",
            (2, 28, "f_ret2(1)"),
            &[(2, 21)],
        ),
        (
            "string_at_optional_i64_return_target, unchanged",
            "fn opt<T>(x: T) -> T? { x }\nfn main() { let _v: i64? = opt(\"bad\") }",
            (2, 32, "\"bad\""),
            &[],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_mut_argument_invariance_unchanged() {
    diagnostic_row(
        "mut_single_optional_at_double_optional_param, unchanged",
        "fn f_mut<T>(mut x: T??) -> i64 { x = None; 1 }\nfn main() { let mut mo: i64? = None; print(f_mut(mut mo)) }",
        Code::MutArgumentType,
        (2, 54, "mo"),
        &[(1, 17)],
    );
}

#[test]
fn generic_nested_optional_controls_should_keep_conflicting_generic_args_unchanged() {
    let rows: &[DiagRow<'_>] = &[
        (
            "single_and_double_optional_conflict_on_mixed_params, unchanged",
            "fn f_mix<T>(_x: T??, _y: T?) -> i64 { 1 }\nfn main() { let o: i64? = Some(1); let o2: i64?? = Some(Some(1)); print(f_mix(o, o2)) }",
            (2, 73, "f_mix"),
            &[(2, 79), (2, 82)],
        ),
        (
            "same_single_optional_at_double_and_plain_params, unchanged",
            "fn g<T>(_x: T??, _y: T) -> i64 { 1 }\nfn main() { let o: i64? = None; print(g(o, o)) }",
            (2, 39, "g"),
            &[(2, 41), (2, 44)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_open_numeric_pair_bound_selection_unchanged() {
    let rows = [
        (
            "open_int_pair_meets_closed_i64_u8_pair_for_bound, unchanged",
            "struct NoEq { d: any Display }\nstruct Pair<A, B> { a: A; b: B; n: NoEq }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let x: i64 = 1; let n = NoEq(d: 1); let p: Pair<i64, u8> = Pair(a: 1, b: 1, n: n); print(f_eq(Pair(a: x, b: 1, n: n), p)) }",
            (4, 131, "p"),
        ),
        (
            "open_int_pair_meets_closed_f64_i64_pair_for_bound, unchanged",
            "struct NoEq { d: any Display }\nstruct Pair<A, B> { a: A; b: B; n: NoEq }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let y = 1; let n = NoEq(d: 1); let p: Pair<f64, i64> = Pair(a: 1.0, b: 1, n: n); print(f_eq(Pair(a: 1, b: y, n: n), p)) }",
            (4, 129, "p"),
        ),
    ];
    for (row, src, pos) in rows {
        diagnostic_row(row, src, Code::NotConform, pos, &[(3, 12)]);
    }
}

#[test]
fn generic_nested_optional_controls_should_keep_double_optional_unit_conflicts_unchanged() {
    let rows: &[DiagRow<'_>] = &[
        (
            "single_unit_pair_at_double_optional_element, unchanged",
            "struct Two<A, B> { a: A; b: B }\nfn f<T>(_x: [Two<T, T>??]) -> i64 { 1 }\nfn main() { let o: Two<unit, string>? = None; print(f([o])) }",
            (3, 53, "f"),
            &[(3, 56)],
        ),
        (
            "two_unit_pairs_at_double_optional_element, unchanged",
            "struct Two<A, B> { a: A; b: B }\nfn f<T>(_x: [Two<T, T>??]) -> i64 { 1 }\nfn main() { let o1: Two<unit, string>? = None; let o2: Two<unit, bool>? = None; print(f([o1, o2])) }",
            (3, 87, "f"),
            &[(3, 90), (3, 94)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn part_at_should_scale_linearly_on_one_wrap_optional_alias_dag() {
    let steps = |n: usize| {
        let aliases: Vec<String> = (1..=n)
            .map(|i| format!("type Q{i}<U> = P<Q{}<U>, Q{}<U>>", i - 1, i - 1))
            .collect();
        let src = format!(
            "struct P<A, B> {{ a: A; b: B }}\n\
             type Q0<U> = P<U, U>\n\
             {}\n\
             struct Host<U> {{\n\
                 fn take<T>(self, _x: P<Q{n}<U>, T>??) -> i64 {{ 1 }}\n\
             }}\n\
             fn run<U>(h: Host<U>, o: P<Q{n}<U>, i64>?) -> i64 {{\n\
                 h.take(o)\n\
             }}\n\
             fn main() {{\n\
                 let h = Host<i64>()\n\
                 let o: P<Q{n}<i64>, i64>? = None\n\
                 print(run(h, o))\n\
             }}\n",
            aliases.join("\n"),
        );
        join::PART_STEPS.set(0);
        clean(&src);
        join::PART_STEPS.get()
    };
    assert!(steps(2) > 0, "PART_STEPS should count part_in work");
    // Base 8 checks n = 8, 16, 24, 64, 128, well above exponential detection margins and below
    // the 255-level nesting limit.
    assert_near_linear_at(8, steps);
}

#[test]
fn part_at_should_scale_linearly_on_repeated_deep_optional_calls() {
    let measure = |param_q: usize, arg_q: usize, calls_count: usize| {
        let q_param = "?".repeat(param_q);
        let q_arg = "?".repeat(arg_q);
        let calls: Vec<String> = (0..calls_count)
            .map(|_| "    print(f(o))".to_string())
            .collect();
        let src = format!(
            "fn f<T>(_x: T{q_param}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let o: i64{q_arg} = None\n\
             {}\n\
             }}\n",
            calls.join("\n"),
        );
        join::PART_STEPS.set(0);
        clean(&src);
        join::PART_STEPS.get()
    };
    // Base 8 checks n = 8, 16, 24, 64, 128, catching quadratic prefix walks while staying below
    // the 255-level optional nesting limit.
    let one_wrap = |n: usize| measure(n, n - 1, n);
    assert!(
        one_wrap(2) > 0,
        "PART_STEPS should count one-wrap deep optional calls"
    );
    assert_near_linear_for_at("one_wrap: ", 8, one_wrap);

    let peel_branch = |n: usize| measure(1, n, n);
    assert!(
        peel_branch(2) > 0,
        "PART_STEPS should count peel-branch deep optional calls"
    );
    assert_near_linear_for_at("peel_branch: ", 8, peel_branch);

    let wrap_branch = |n: usize| measure(n - 1, n, n);
    assert!(
        wrap_branch(2) > 0,
        "PART_STEPS should count wrap-branch deep optional calls"
    );
    assert_near_linear_for_at("wrap_branch: ", 8, wrap_branch);
}

#[test]
fn hole_places_should_scale_linearly_on_failing_optional_alias_dag() {
    let dup_steps = |n: usize| {
        let d_aliases: Vec<String> = (1..=n)
            .map(|i| format!("type D{i}<T> = P<D{}<T>, D{}<T>>", i - 1, i - 1))
            .collect();
        let v_aliases: Vec<String> = (1..=n)
            .map(|i| format!("type V{i} = P<V{}, V{}>", i - 1, i - 1))
            .collect();
        let src = format!(
            "struct P<A, B> {{ a: A; b: B }}\n\
             type D0<T> = P<T, T>\n\
             {}\n\
             type V0 = P<i64, string>\n\
             {}\n\
             fn f<T>(_x: [D{n}<T>??]) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let o: V{n}? = None\n\
                 print(f([o]))\n\
             }}\n",
            d_aliases.join("\n"),
            v_aliases.join("\n"),
        );
        infer::HOLE_PLACES_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            !ds.is_empty(),
            "failing optional alias DAG should report an error"
        );
        infer::HOLE_PLACES_STEPS.get()
    };
    assert!(
        dup_steps(2) > 0,
        "HOLE_PLACES_STEPS should count duplicate-hole walks"
    );
    // Base 8 checks n = 8, 16, 24, 64, 128, well above exponential detection margins and below
    // the 255-level nesting limit.
    assert_near_linear_at(8, dup_steps);

    let miss_steps = |n: usize| {
        let aliases: Vec<String> = (1..=n)
            .map(|i| format!("type D{i}<U> = P<D{}<U>, D{}<U>>", i - 1, i - 1))
            .collect();
        let src = format!(
            "struct P<A, B> {{ a: A; b: B }}\n\
             type D0<U> = P<U, U>\n\
             {}\n\
             struct Host<U> {{\n\
                 fn f<T>(self, _x: [P<D{n}<U>, T>??]) -> i64 {{ 1 }}\n\
             }}\n\
             fn run<U>(h: Host<U>, o: P<D{n}<U>, i64>?) -> i64 {{\n\
                 h.f([o, 1])\n\
             }}\n\
             fn main() {{\n\
                 let h = Host<i64>()\n\
                 let o: P<D{n}<i64>, i64>? = None\n\
                 print(run(h, o))\n\
             }}\n",
            aliases.join("\n"),
        );
        infer::HOLE_PLACES_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            !ds.is_empty(),
            "failing mixed optional alias DAG should report an error"
        );
        infer::HOLE_PLACES_STEPS.get()
    };
    assert!(
        miss_steps(2) > 0,
        "HOLE_PLACES_STEPS should count memoized miss-branch walks"
    );
    // Base 8 checks n = 8, 16, 24, 64, 128, exposing exponential unmemoized DAG walks cleanly.
    assert_near_linear_at(8, miss_steps);
}

fn assert_broken_member_linear(row: &str, build: impl Fn(usize) -> String) {
    let mut cache: FxHashMap<usize, (usize, usize)> = FxHashMap::default();
    let mut measure = |n: usize| {
        *cache.entry(n).or_insert_with(|| {
            let src = build(n);
            infer::SNAPSHOTS.set(0);
            infer::BROKEN_MEMBER_STEPS.set(0);
            let (_, ds) = checked(&src);
            assert!(
                !ds.is_empty() && ds.iter().all(|d| d.code() == Code::Mismatch),
                "row `{row}` at n={n} should report E0032 only: {ds:?}"
            );
            (infer::SNAPSHOTS.get(), infer::BROKEN_MEMBER_STEPS.get())
        })
    };
    let (snaps2, steps2) = measure(2);
    assert!(snaps2 > 0, "row `{row}` should take inference snapshots");
    assert!(steps2 > 0, "row `{row}` should count BROKEN_MEMBER_STEPS");
    // Base 8 checks n = 8, 16, 24, 64, 128, well above quadratic detection margins and below the
    // 255-level nesting limit.
    assert_near_linear_for_at(&format!("{row} snapshots: "), 8, |n| measure(n).0);
    assert_near_linear_for_at(&format!("{row} steps: "), 8, |n| measure(n).1);
}

fn unconditional_collision_src(n: usize) -> String {
    let params: Vec<String> = (0..2 * n).map(|i| format!("_p{i}: T??")).collect();
    let closed_lets: Vec<String> = (0..n)
        .map(|j| {
            let mut tys: Vec<&str> = (0..7)
                .map(|b| if (j >> b) & 1 == 1 { "i64" } else { "u8" })
                .collect();
            tys.push("u8");
            let mut vals: Vec<String> = (0..7).map(|b| format!("f{b}: 1")).collect();
            vals.push("f7: 1".to_string());
            format!(
                "    let c{j}: Box<{}>?? = Some(Some(Box({})))",
                tys.join(", "),
                vals.join(", ")
            )
        })
        .collect();
    let mut args: Vec<String> = (0..n).map(|j| format!("c{j}")).collect();
    args.extend((0..n).map(|j| {
        let mut vals: Vec<String> = (0..7)
            .map(|b| {
                let v = if (j >> b) & 1 == 1 { "1.0" } else { "1" };
                format!("f{b}: {v}")
            })
            .collect();
        vals.push("f7: 1".to_string());
        format!("Some(Some(Box({})))", vals.join(", "))
    }));
    format!(
        "interface Tag {{}}\n\
         struct Box<A0, A1, A2, A3, A4, A5, A6, A7> {{\n\
             f0: A0; f1: A1; f2: A2; f3: A3; f4: A4; f5: A5; f6: A6; f7: A7\n\
         }}\n\
         extend<A0, A1, A2, A3, A4, A5, A6, A7> Box<A0, A1, A2, A3, A4, A5, A6, A7>: Tag {{}}\n\
         fn f<T: Tag>({}) -> i64 {{ 1 }}\n\
         fn main() {{\n\
         {}\n\
             print(f({}))\n\
         }}\n",
        params.join(", "),
        closed_lets.join("\n"),
        args.join(", "),
    )
}

fn bounded_collision_src(n: usize) -> String {
    let params: Vec<String> = (0..2 * n).map(|i| format!("_p{i}: T??")).collect();
    let closed_lets: Vec<String> = (0..n)
        .map(|j| {
            let mut tys: Vec<&str> = (0..7)
                .map(|b| {
                    if (j >> b) & 1 == 1 {
                        "Wrap<f64>"
                    } else {
                        "Wrap<u8>"
                    }
                })
                .collect();
            tys.push("Wrap<u8>");
            let mut vals: Vec<String> = (0..7)
                .map(|b| {
                    let v = if (j >> b) & 1 == 1 { "1.0" } else { "1" };
                    format!("f{b}: Wrap(v: {v})")
                })
                .collect();
            vals.push("f7: Wrap(v: 1)".to_string());
            format!(
                "    let c{j}: Box<{}>?? = Some(Some(Box({})))",
                tys.join(", "),
                vals.join(", ")
            )
        })
        .collect();
    let mut args: Vec<String> = (0..n).map(|j| format!("c{j}")).collect();
    args.extend((0..n).map(|j| {
        let mut vals: Vec<String> = (0..7)
            .map(|b| {
                let v = if (j >> b) & 1 == 1 { "1.0" } else { "1" };
                format!("f{b}: Wrap(v: {v})")
            })
            .collect();
        vals.push("f7: Wrap(v: 1)".to_string());
        format!("Some(Some(Box({})))", vals.join(", "))
    }));
    format!(
        "interface Good {{}}\n\
         interface Tag {{}}\n\
         struct Wrap<X> {{ v: X }}\n\
         extend Wrap<u8>: Good {{}}\n\
         extend Wrap<f64>: Good {{}}\n\
         struct Box<A0, A1, A2, A3, A4, A5, A6, A7> {{\n\
             f0: A0; f1: A1; f2: A2; f3: A3; f4: A4; f5: A5; f6: A6; f7: A7\n\
         }}\n\
         extend<A0: Good, A1: Good, A2: Good, A3: Good, A4: Good, A5: Good, A6: Good, A7: Good> \
         Box<A0, A1, A2, A3, A4, A5, A6, A7>: Tag {{}}\n\
         fn f<T: Tag>({}) -> i64 {{ 1 }}\n\
         fn main() {{\n\
         {}\n\
             print(f({}))\n\
         }}\n",
        params.join(", "),
        closed_lets.join("\n"),
        args.join(", "),
    )
}

fn bounds_times_distinct_closed_src(n: usize) -> String {
    let ifaces: Vec<String> = (0..n).map(|i| format!("interface I{i} {{}}")).collect();
    let structs: Vec<String> = (0..n).map(|i| format!("struct S{i} {{}}")).collect();
    let extends: Vec<String> = (0..n)
        .map(|i| format!("extend<A> Box<A>: I{i} {{}}"))
        .collect();
    let bounds: Vec<String> = (0..n).map(|i| format!("I{i}")).collect();
    let params: Vec<String> = (0..n).map(|i| format!("_p{i}: T??")).collect();
    let lets: Vec<String> = (0..n)
        .map(|i| format!("    let b{i}: Box<S{i}>? = None"))
        .collect();
    let args: Vec<String> = (0..n).map(|i| format!("b{i}")).collect();
    format!(
        "{}\n{}\nstruct Box<A> {{ v: A }}\n{}\n\
         fn f<T: {}>({}) -> i64 {{ 1 }}\n\
         fn main() {{\n{}\n    print(f({}))\n}}\n",
        ifaces.join("\n"),
        structs.join("\n"),
        extends.join("\n"),
        bounds.join(" & "),
        params.join(", "),
        lets.join("\n"),
        args.join(", "),
    )
}

fn bounds_times_distinct_open_src(n: usize) -> String {
    let ifaces: Vec<String> = (0..n).map(|i| format!("interface I{i} {{}}")).collect();
    let structs: Vec<String> = (0..n).map(|i| format!("struct S{i} {{}}")).collect();
    let extends: Vec<String> = (0..n)
        .map(|i| format!("extend<A, B> Box<A, B>: I{i} {{}}"))
        .collect();
    let bounds: Vec<String> = (0..n).map(|i| format!("I{i}")).collect();
    let params: Vec<String> = (0..n).map(|i| format!("_p{i}: T")).collect();
    let args: Vec<String> = (0..n).map(|i| format!("Box(a: S{i}(), b: 1)")).collect();
    format!(
        "{}\n{}\nstruct Box<A, B> {{ a: A; b: B }}\n{}\n\
         fn f<T: {}>({}) -> i64 {{ 1 }}\n\
         fn main() {{\n    print(f({}))\n}}\n",
        ifaces.join("\n"),
        structs.join("\n"),
        extends.join("\n"),
        bounds.join(" & "),
        params.join(", "),
        args.join(", "),
    )
}

#[test]
fn broken_member_should_scale_linearly_on_open_composite_and_distinct_closed_parts() {
    assert_broken_member_linear("array_steps", |n| {
        let structs: Vec<String> = (0..n)
            .map(|i| format!("struct S{i} {{ v: i64 }}"))
            .collect();
        let params: Vec<String> = (0..2 * n).map(|i| format!("_p{i}: T??")).collect();
        let open_lets: Vec<String> = (0..n).map(|i| format!("    let a{i} = [1]")).collect();
        let closed_lets: Vec<String> = (0..n)
            .map(|i| format!("    let s{i}: S{i}?? = Some(Some(S{i}(v: 0)))"))
            .collect();
        let mut args: Vec<String> = (0..n).map(|i| format!("Some(Some(a{i}))")).collect();
        args.extend((0..n).map(|i| format!("s{i}")));
        format!(
            "{}\n\
             fn f<T: Eq>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
             {}\n\
             {}\n\
                 print(f({}))\n\
             }}\n",
            structs.join("\n"),
            params.join(", "),
            open_lets.join("\n"),
            closed_lets.join("\n"),
            args.join(", "),
        )
    });

    assert_broken_member_linear("one_wrap_steps", |n| {
        let structs: Vec<String> = (0..n)
            .map(|i| format!("struct S{i} {{ v: i64 }}\nextend S{i}: Tag {{}}"))
            .collect();
        let params: Vec<String> = (0..2 * n).map(|i| format!("_p{i}: T??")).collect();
        let closed_lets: Vec<String> = (0..n)
            .map(|i| format!("    let s{i}: S{i}? = Some(S{i}(v: 0))"))
            .collect();
        let mut args: Vec<String> = (0..n)
            .map(|i| format!("Some(Some(Box(a: S{i}(v: 0), b: 1)))"))
            .collect();
        args.extend((0..n).map(|i| format!("s{i}")));
        format!(
            "interface Tag {{}}\n\
             struct Box<A, B> {{ a: A; b: B }}\n\
             extend<A, B> Box<A, B>: Tag {{}}\n\
             {}\n\
             fn f<T: Tag>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
             {}\n\
                 print(f({}))\n\
             }}\n",
            structs.join("\n"),
            params.join(", "),
            closed_lets.join("\n"),
            args.join(", "),
        )
    });

    assert_broken_member_linear("unconditional_collision_steps", unconditional_collision_src);
    assert_broken_member_linear("bounded_collision_steps", bounded_collision_src);
    assert_broken_member_linear(
        "bounds_times_distinct_closed",
        bounds_times_distinct_closed_src,
    );
    assert_broken_member_linear("bounds_times_distinct_open", bounds_times_distinct_open_src);
    assert_broken_member_linear("optional_open_vs_two_optional_closed_steps", |n| {
        let params: Vec<String> = (0..n + 2).map(|i| format!("_p{i}: T")).collect();
        let open_lets: Vec<String> = (0..n).map(|i| format!("    let a{i} = 1")).collect();
        let mut args: Vec<String> = vec!["c0".to_string(), "c1".to_string()];
        args.extend((0..n).map(|i| format!("Some(Box(v: a{i}))")));
        format!(
            "struct C0 {{ v: i64 }}\n\
             struct Box<A> {{ v: A }}\n\
             fn f<T: Eq>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let c0: C0? = Some(C0(v: 0))\n\
                 let c1: Box<u8>?? = Some(Some(Box(v: 1)))\n\
             {}\n\
                 print(f({}))\n\
             }}\n",
            params.join(", "),
            open_lets.join("\n"),
            args.join(", "),
        )
    });
}

fn measure_not_conform_on_p(row: &str, src: &str, want_count: usize) -> (usize, usize) {
    infer::BIND_CIRCLE_STEPS.set(0);
    infer::UNIFY_WORK_STEPS.set(0);
    let (_, ds) = checked(src);
    assert_eq!(
        ds.len(),
        want_count,
        "row `{row}` should report {want_count} E0154 diagnostic(s): {ds:?}"
    );
    assert!(
        ds.iter()
            .all(|d| d.code() == Code::NotConform && &src[d.span().range()] == "p"),
        "row `{row}` should report E0154 on `p`: {ds:?}"
    );
    (
        infer::BIND_CIRCLE_STEPS.get(),
        infer::UNIFY_WORK_STEPS.get(),
    )
}

#[test]
fn broken_member_should_scale_linearly_on_shared_root_and_wide_open_composites() {
    let mut circle_cache: FxHashMap<usize, (usize, usize)> = FxHashMap::default();
    let mut circle = |n: usize| {
        *circle_cache.entry(n).or_insert_with(|| {
            let params: Vec<String> = (0..n).map(|i| format!("_p{i}: T")).collect();
            let elems = vec!["1"; n];
            let mut args = vec!["C(a: w, b: 1)"; n];
            args.push("p");
            let src = format!(
                "interface Tag {{}}\n\
                 struct C<A, B> {{ a: A; b: B }}\n\
                 fn f<T: Tag>({}, _p: T) {{}}\n\
                 fn main() {{\n\
                     let w = [{}]\n\
                     let p: C<[u8], u8>? = None\n\
                     f({})\n\
                 }}\n",
                params.join(", "),
                elems.join(", "),
                args.join(", "),
            );
            measure_not_conform_on_p("shared_array_circle", &src, 1)
        })
    };
    // Base 16 checks n = 16..256 so shared-root circle growth fails cleanly above linear.
    assert_near_linear_for_at("shared_array_circle bind_circle: ", 16, |n| circle(n).0);
    assert_near_linear_for_at("shared_array_circle unify_work: ", 16, |n| circle(n).1);

    let wide = |n: usize| {
        let tparams: Vec<String> = (0..n).map(|i| format!("T{i}")).collect();
        let fields: Vec<String> = (0..n).map(|i| format!("x{i}: T{i}")).collect();
        let inits: Vec<String> = (0..n).map(|i| format!("x{i}: 1")).collect();
        let u8s = vec!["u8"; n];
        let params: Vec<String> = (0..n).map(|i| format!("_p{i}: T")).collect();
        let mut args = vec!["C(a: s, b: 1)"; n];
        args.push("p");
        let src = format!(
            "interface Tag {{}}\n\
             struct Wide<{}> {{ {} }}\n\
             struct C<A, B> {{ a: A; b: B }}\n\
             fn f<T: Tag>({}, _p: T) {{}}\n\
             fn main() {{\n\
                 let s = Wide({})\n\
                 let p: C<Wide<{}>, u8>? = None\n\
                 f({})\n\
             }}\n",
            tparams.join(", "),
            fields.join("; "),
            params.join(", "),
            inits.join(", "),
            u8s.join(", "),
            args.join(", "),
        );
        measure_not_conform_on_p("shared_wide_open_struct", &src, 1).1
    };
    // Base 32 puts 32 * 70 = 2240 above the 33 * 64 = 2112 budget knee.
    // All measured sizes then cap linearly at 64 * (n + 1).
    assert_near_linear_for_at("shared_wide_open_struct unify_work: ", 32, wide);

    let many_calls = |n: usize| {
        let elems = vec!["1"; n];
        let calls = vec!["    f(C(a: w, b: 1), p)"; n];
        let src = format!(
            "interface Tag {{}}\n\
             struct C<A, B> {{ a: A; b: B }}\n\
             fn f<T: Tag>(_a: T, _b: T) {{}}\n\
             fn main() {{\n\
                 let w = [{}]\n\
                 let p: C<[u8], u8>? = None\n\
             {}\n\
             }}\n",
            elems.join(", "),
            calls.join("\n"),
        );
        measure_not_conform_on_p("many_calls_shared_circle", &src, n).0
    };
    // Base 16 checks n = 16..256 across separate calls sharing one array root.
    assert_near_linear_for_at("many_calls_shared_circle bind_circle: ", 16, many_calls);
}

#[derive(Clone, Copy)]
enum WideOpenAssocShape {
    SameVarDeferSucceeds,
    ValidEqOneCall,
    ColdManyCalls,
    LastArgManyCalls,
}

fn wide_open_assoc_program(shape: WideOpenAssocShape, n: usize) -> String {
    let tparams: Vec<String> = (0..n).map(|i| format!("T{i}")).collect();
    let fields: Vec<String> = (0..n).map(|i| format!("f{i}: T{i}")).collect();
    let i64s = vec!["i64"; n].join(", ");
    let u8_ext = match shape {
        WideOpenAssocShape::SameVarDeferSucceeds | WideOpenAssocShape::ColdManyCalls => {
            format!("extend Wide<{}>: Source", vec!["u8"; n].join(", "))
        }
        WideOpenAssocShape::ValidEqOneCall => {
            let rest = (1..n)
                .map(|i| format!("T{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("extend<{rest}> Wide<u8, {rest}>: Source")
        }
        WideOpenAssocShape::LastArgManyCalls => {
            let init = (0..n - 1)
                .map(|i| format!("T{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("extend<{init}> Wide<{init}, u8>: Source")
        }
    };
    let inits = (0..n)
        .map(|i| {
            let is_x0 = match shape {
                WideOpenAssocShape::SameVarDeferSucceeds | WideOpenAssocShape::ColdManyCalls => {
                    true
                }
                WideOpenAssocShape::ValidEqOneCall => i == 0,
                WideOpenAssocShape::LastArgManyCalls => i + 1 == n,
            };
            format!("f{i}: {}", if is_x0 { "x0" } else { "x1" })
        })
        .collect::<Vec<_>>()
        .join(", ");
    let x1_let = match shape {
        WideOpenAssocShape::ValidEqOneCall | WideOpenAssocShape::LastArgManyCalls => {
            "    let x1 = 1\n"
        }
        WideOpenAssocShape::SameVarDeferSucceeds | WideOpenAssocShape::ColdManyCalls => "",
    };
    let common = format!(
        "struct NoEq {{ d: any Display }}\n\
         interface Source {{ type Item; fn get(self) -> Self.Item }}\n\
         struct Wide<{}> {{ {} }}\n\
         struct Pair<X, Y> {{ x: X; y: Y }}\n\
         extend Wide<{i64s}>: Source {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(d: 1) }} }}\n\
         {u8_ext} {{ type Item = string; fn get(self) -> string {{ \"ok\" }} }}\n\
         fn get_item<S: Source>(s: S) -> S.Item {{ s.get() }}\n",
        tparams.join(", "),
        fields.join("; "),
    );
    match shape {
        WideOpenAssocShape::SameVarDeferSucceeds | WideOpenAssocShape::ValidEqOneCall => {
            let params = (0..n)
                .map(|i| format!("_p{i}: T"))
                .collect::<Vec<_>>()
                .join(", ");
            let mut args = vec!["Pair(x: t, y: 1)"; n];
            args.push("p");
            format!(
                "{common}\
                 fn f<T: Eq>({params}, _p: T) {{}}\n\
                 fn main() {{\n    let x0 = 1\n{x1_let}    let s = Wide({inits})\n\
                     let t = Pair(x: x0, y: get_item(s))\n\
                     let p: Pair<Pair<u8, string>, u8>? = None\n    f({})\n}}\n",
                args.join(", "),
            )
        }
        WideOpenAssocShape::ColdManyCalls | WideOpenAssocShape::LastArgManyCalls => {
            let calls = vec!["    f(C(a: t, b: 1), p)"; n].join("\n");
            format!(
                "{common}\
                 interface Tag {{}}\n\
                 struct C<A, B> {{ a: A; b: B }}\n\
                 fn f<T: Tag>(_a: T, _b: T) {{}}\n\
                 fn main() {{\n    let x0 = 1\n{x1_let}    let s = Wide({inits})\n\
                     let t = Pair(x: x0, y: get_item(s))\n\
                     let p: C<Pair<u8, string>, u8>? = None\n{calls}\n}}\n",
            )
        }
    }
}

fn measure_wide_open_assoc(
    row: &str,
    shape: WideOpenAssocShape,
    n: usize,
    want_errors: usize,
) -> (usize, usize, usize) {
    let src = wide_open_assoc_program(shape, n);
    infer::REBUILD_ARG_STEPS.set(0);
    infer::OPEN_CHILD_STEPS.set(0);
    infer::SPECULATIVE_MATCH_STEPS.set(0);
    conformance::MATCH_STEPS.set(0);
    let (_, ds) = checked(&src);
    assert_eq!(
        ds.len(),
        want_errors,
        "row `{row}` at n = {n} should report {want_errors} diagnostic(s): {ds:?}"
    );
    assert!(
        ds.iter()
            .all(|d| d.code() == Code::NotConform && &src[d.span().range()] == "p"),
        "row `{row}` at n = {n} should report E0154 on `p`: {ds:?}"
    );
    (
        infer::REBUILD_ARG_STEPS.get(),
        infer::OPEN_CHILD_STEPS.get(),
        infer::SPECULATIVE_MATCH_STEPS.get(),
    )
}

#[test]
fn broken_member_should_scale_linearly_on_wide_open_assoc_composites() {
    let mut same_var_cache: FxHashMap<usize, (usize, usize, usize)> = FxHashMap::default();
    let mut same_var = |n: usize| {
        *same_var_cache.entry(n).or_insert_with(|| {
            measure_wide_open_assoc(
                "same_var_defer_succeeds",
                WideOpenAssocShape::SameVarDeferSucceeds,
                n,
                0,
            )
        })
    };
    // Base 32 puts total speculative steps above the 64 * (n + 1) budget knee.
    assert_near_linear_for_at("same_var_defer_succeeds rebuild_args: ", 32, |n| {
        same_var(n).0
    });
    assert_near_linear_for_at("same_var_defer_succeeds open_children: ", 32, |n| {
        same_var(n).1
    });

    let mut valid_eq_cache: FxHashMap<usize, (usize, usize, usize)> = FxHashMap::default();
    let mut valid_eq = |n: usize| {
        *valid_eq_cache.entry(n).or_insert_with(|| {
            measure_wide_open_assoc(
                "valid_eq_one_call",
                WideOpenAssocShape::ValidEqOneCall,
                n,
                0,
            )
        })
    };
    // Base 32 puts generic conformance matching above the 64 * (n + 1) budget knee.
    assert_near_linear_for_at("valid_eq_one_call rebuild_args: ", 32, |n| valid_eq(n).0);
    assert_near_linear_for_at("valid_eq_one_call speculative_match: ", 32, |n| {
        valid_eq(n).2
    });

    let cold = |n: usize| {
        measure_wide_open_assoc("cold_many_calls", WideOpenAssocShape::ColdManyCalls, n, n).0
    };
    // At n = 32, each 2-arg call's 128 budget still fits rebuild_args.
    // Base 64 starts cleanly past the budget knee.
    assert_near_linear_for_at("cold_many_calls rebuild_args: ", 64, cold);

    let mut last_arg_cache: FxHashMap<usize, (usize, usize, usize)> = FxHashMap::default();
    let mut last_arg = |n: usize| {
        *last_arg_cache.entry(n).or_insert_with(|| {
            measure_wide_open_assoc(
                "last_arg_many_calls",
                WideOpenAssocShape::LastArgManyCalls,
                n,
                n,
            )
        })
    };
    // Base 32 checks rebuild_args across n = 32..512 when last-arg normalization stops early.
    assert_near_linear_for_at("last_arg_many_calls rebuild_args: ", 32, |n| last_arg(n).0);
    // n = 64 pins matches_all_budgeted (at most 1 match per call); n = 128 pins bind_budgeted.
    let (m64, m128) = (last_arg(64).2, last_arg(128).2);
    assert!(
        m64 <= 64 && m128 <= 128,
        "last_arg_many_calls speculative_match: n=64 had {m64}, n=128 had {m128}"
    );
}

#[derive(Clone, Copy)]
enum WideSubstAssocShape {
    ChosenErrManyCalls,
    CArgsValidOneCall,
}

fn wide_subst_assoc_program(shape: WideSubstAssocShape, n: usize) -> String {
    let width = match shape {
        WideSubstAssocShape::ChosenErrManyCalls => n,
        WideSubstAssocShape::CArgsValidOneCall => 8 * n,
    };
    let tparams = (0..width)
        .map(|i| format!("T{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let fields = (0..width)
        .map(|i| format!("x{i}: T{i}"))
        .collect::<Vec<_>>()
        .join("; ");
    match shape {
        WideSubstAssocShape::ChosenErrManyCalls => {
            let bs = vec!["B"; width].join(", ");
            let calls = vec!["    f(C(a: t, b: 1), p)"; n].join("\n");
            format!(
                "struct NoEq {{ d: any Display }}\n\
                 interface Tag {{}}\n\
                 interface Source {{ type Item; fn get(self) -> Self.Item }}\n\
                 struct _Wide<{tparams}> {{ {fields} }}\n\
                 struct Box<A, B> {{ a: A; b: B }}\n\
                 struct C<A, B> {{ a: A; b: B }}\n\
                 struct Pair<A, B> {{ x: A; y: B }}\n\
                 extend<B> Box<i64, B>: Source {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(d: 1) }} }}\n\
                 extend<B> Box<u8, B>: Source {{ type Item = _Wide<{bs}>; fn get(self) -> _Wide<{bs}> {{ panic(\"no\") }} }}\n\
                 fn get_item<S: Source>(s: S) -> S.Item {{ s.get() }}\n\
                 fn f<T: Tag>(_a: T, _b: T) {{}}\n\
                 fn main() {{\n\
                     let x0 = 1\n\
                     let b = Box(a: x0, b: \"k\")\n\
                     let t = Pair(x: x0, y: get_item(b))\n\
                     let p: C<Pair<u8, string>, u8>? = None\n\
                 {calls}\n\
                 }}\n",
            )
        }
        WideSubstAssocShape::CArgsValidOneCall => {
            let as_list = vec!["A"; width].join(", ");
            let params = (0..n)
                .map(|i| format!("_p{i}: T"))
                .collect::<Vec<_>>()
                .join(", ");
            let mut args = vec!["Pair(x: t, y: 1)"; n];
            args.push("p");
            format!(
                "struct NoEq {{ d: any Display }}\n\
                 interface Source<U> {{ type Item; fn get(self) -> Self.Item }}\n\
                 struct _Wide<{tparams}> {{ {fields} }}\n\
                 struct Box<A> {{ a: A }}\n\
                 struct Pair<A, B> {{ x: A; y: B }}\n\
                 extend<A> Box<A>: Source<_Wide<{as_list}>> {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(d: 1) }} }}\n\
                 extend Box<i64>: Source<string> {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(d: 1) }} }}\n\
                 extend Box<u8>: Source<string> {{ type Item = string; fn get(self) -> string {{ \"ok\" }} }}\n\
                 fn get_item<S: Source<string>>(s: S) -> S.Item {{ s.get() }}\n\
                 fn f<T: Eq>({params}, _p: T) {{}}\n\
                 fn main() {{\n\
                     let x0 = 1\n\
                     let b = Box(a: x0)\n\
                     let t = Pair(x: x0, y: get_item(b))\n\
                     let p: Pair<Pair<u8, string>, u8>? = None\n\
                     f({})\n\
                 }}\n",
                args.join(", "),
            )
        }
    }
}

fn measure_wide_subst_assoc(
    row: &str,
    shape: WideSubstAssocShape,
    n: usize,
    want_errors: usize,
) -> usize {
    let src = wide_subst_assoc_program(shape, n);
    infer::SPECULATIVE_SUBST_STEPS.set(0);
    let (_, ds) = checked(&src);
    assert_eq!(
        ds.len(),
        want_errors,
        "row `{row}` at n = {n} should report {want_errors} diagnostic(s): {ds:?}"
    );
    assert!(
        ds.iter().all(|d| d.code() == Code::NotConform),
        "row `{row}` at n = {n} should report only E0154: {ds:?}"
    );
    infer::SPECULATIVE_SUBST_STEPS.get()
}

#[test]
fn broken_member_should_scale_linearly_on_wide_chosen_assoc_substitution() {
    let chosen = |n: usize| {
        measure_wide_subst_assoc(
            "chosen_err_many_calls",
            WideSubstAssocShape::ChosenErrManyCalls,
            n,
            n,
        )
    };
    // Each 2-arg call has a 128 budget, so n >= 128 stops before walking wide args.
    let (s128, s256) = (chosen(128), chosen(256));
    assert!(
        s128 > 0 && s128 <= 128 && s256 <= 256,
        "chosen_err_many_calls speculative_subst: n=128 had {s128}, n=256 had {s256}"
    );
}

#[test]
fn broken_member_should_scale_linearly_on_wide_interface_arg_substitution() {
    let c_args = |n: usize| {
        measure_wide_subst_assoc(
            "c_args_valid_one_call",
            WideSubstAssocShape::CArgsValidOneCall,
            n,
            0,
        )
    };
    // Width 8 * n starts at 128 slots at base 16, past the fixed per-call overhead knee.
    assert_near_linear_for_at("c_args_valid_one_call speculative_subst: ", 16, c_args);
}

#[test]
fn broken_member_should_cache_defaulted_bounds_and_repeated_open_unifications() {
    // 4 vs 32 gives an 8x spread when a cache is disabled while keeping test time under 50 ms.
    let open_steps = |n: usize| {
        let params: Vec<String> = (0..=n).map(|i| format!("_p{i}: T")).collect();
        let mut args: Vec<&str> = vec!["x"; n];
        args.push("b_u8");
        let src = format!(
            "interface Tag {{}}\n\
             struct Box<A> {{ v: A }}\n\
             extend Box<u8>: Tag {{}}\n\
             fn f<T: Tag>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let x = Box(v: 1)\n\
                 let b_u8: Box<u8> = Box(v: 2)\n\
                 print(f({}))\n\
             }}\n",
            params.join(", "),
            args.join(", "),
        );
        infer::BROKEN_MEMBER_STEPS.set(0);
        clean(&src);
        infer::BROKEN_MEMBER_STEPS.get()
    };
    let open_4 = open_steps(4);
    let open_32 = open_steps(32);
    assert!(
        open_4 > 0,
        "BROKEN_MEMBER_STEPS should count open unifications"
    );
    assert_eq!(
        open_4, open_32,
        "repeated open parts should hit seen_open cache in constant steps"
    );

    let closed_steps = |n: usize| {
        let params: Vec<String> = (0..n).map(|i| format!("_p{i}: T")).collect();
        let args: Vec<&str> = vec!["b"; n];
        let src = format!(
            "interface Tag {{}}\n\
             struct Box<A> {{ v: A }}\n\
             extend Box<u8>: Tag {{}}\n\
             fn f<T: Tag>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let b: Box<u8> = Box(v: 1)\n\
                 print(f({}))\n\
             }}\n",
            params.join(", "),
            args.join(", "),
        );
        infer::BROKEN_MEMBER_STEPS.set(0);
        clean(&src);
        infer::BROKEN_MEMBER_STEPS.get()
    };
    let closed_4 = closed_steps(4);
    let closed_32 = closed_steps(32);
    assert!(
        closed_4 > 0,
        "BROKEN_MEMBER_STEPS should count bound checks"
    );
    assert_eq!(
        closed_4, closed_32,
        "repeated defaulted types should hit checked cache in constant steps"
    );
}

#[test]
fn broken_member_controls_should_keep_non_optional_fallback_unchanged() {
    let rows: &[DiagRow<'_>] = &[
        (
            "non_optional_struct_param_skips_one_wrap_fallback, unchanged",
            "struct P<A, B> { a: A; b: B }\nstruct NoEq { d: any Display }\nfn f<T: Eq>(_x: P<T?, T>, _y: T) -> i64 { 1 }\nfn main() { let y = NoEq(d: 1); print(f(P(a: 1, b: 1), y)) }",
            (4, 56, "y"),
            &[(3, 9)],
        ),
        (
            "non_optional_array_param_open_call_skips_one_wrap_fallback, unchanged",
            "struct NoEq { d: any Display }\nfn id<U>(x: U) -> U { x }\nfn f_arr_opt<T: Eq>(_x: [T?], _y: T) -> i64 { 1 }\nfn main() { let a = NoEq(d: 1); print(f_arr_opt(id([1]), a)) }",
            (4, 58, "a"),
            &[(3, 17)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }
}

#[test]
fn broken_member_controls_should_keep_open_numeric_unification_unchanged() {
    let rows: &[DiagRow<'_>] = &[
        (
            "pure_integer_open_part_rejects_f64_closed_part, unchanged",
            "struct NoEq { d: any Display }\nstruct Box<T> { v: T; n: NoEq }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let y = 1; let n = NoEq(d: 1); let p: Box<f64> = Box(v: 1.0, n: n); print(f_eq(Box(v: y, n: n), p)) }",
            (4, 92, "Box(v: y, n: n)"),
            &[(3, 12)],
        ),
        (
            "pure_integer_open_part_meets_u8_closed_part, unchanged",
            "struct NoEq { d: any Display }\nstruct Box<T> { v: T; n: NoEq }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let y = 1; let n = NoEq(d: 1); let p: Box<u8> = Box(v: 1, n: n); print(f_eq(Box(v: y, n: n), p)) }",
            (4, 106, "p"),
            &[(3, 12)],
        ),
        (
            "mixed_integer_and_int_open_part_meets_u8_f64_closed_part, unchanged",
            "struct NoEq { d: any Display }\nstruct Pair<A, B> { a: A; b: B; n: NoEq }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let y = 1; let n = NoEq(d: 1); let p: Pair<u8, f64> = Pair(a: 1, b: 1.0, n: n); print(f_eq(Pair(a: y, b: 1, n: n), p)) }",
            (4, 128, "p"),
            &[(3, 12)],
        ),
        (
            "repeated_root_open_parts_meet_closed_pair_for_bound_check, unchanged",
            "struct NoEq { d: any Display }\nstruct Pair<A, B> { a: A; b: B; n: NoEq }\nfn f_eq3<T: Eq>(_a: T, _b: T, _c: T) -> i64 { 1 }\nfn main() { let y1 = 1; let y2 = 1; let n = NoEq(d: 1); let p: Pair<u8, u8> = Pair(a: 1, b: 1, n: n); print(f_eq3(Pair(a: y1, b: y1, n: n), Pair(a: y2, b: y2, n: n), p)) }",
            (4, 167, "p"),
            &[(3, 13)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }
}

#[test]
fn broken_member_controls_should_report_self_bound_before_cross_parameter_bound_unchanged() {
    diagnostic_row(
        "self_bound_reported_before_cross_parameter_bound, unchanged",
        "interface Tag {}\ninterface Rel<U> {}\nstruct A {}\nfn f<T: Rel<U> & Tag, U>(_x: T, _u: U) -> i64 { 1 }\nfn main() { print(f(A(), \"s\")) }",
        Code::NotConform,
        (5, 21, "A()"),
        &[(4, 18)],
    );
}

const BROKEN_MEMBER_ASSOC_DECLS: &str = "\
struct NoEq { d: any Display }
interface Source { type Item; fn get(self) -> Self.Item }
struct Box<A> { v: A }
struct Pair<X, Y> { x: X; y: Y }
extend Box<i64>: Source { type Item = NoEq; fn get(self) -> NoEq { NoEq(d: 1) } }
extend Box<u8>: Source { type Item = string; fn get(self) -> string { \"ok\" } }
fn get_item<S: Source>(s: S) -> S.Item { s.get() }
";

#[test]
fn broken_member_should_keep_assoc_one_wrap_and_no_closed_controls_unchanged() {
    for (row, body) in [
        (
            "open_assoc_composite_one_wrap_first, unchanged",
            "fn f_eq_opt<T: Eq>(_x: T??, _y: T??) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq_opt(Some(Pair(x: get_item(b), y: b)), Some(p)))\n\
             }\n",
        ),
        (
            "open_assoc_composite_one_wrap_second, unchanged",
            "fn f_eq_opt<T: Eq>(_x: T??, _y: T??) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq_opt(Some(p), Some(Pair(x: get_item(b), y: b))))\n\
             }\n",
        ),
    ] {
        clean_row(row, &format!("{BROKEN_MEMBER_ASSOC_DECLS}{body}"));
    }
    let no_closed = format!(
        "{BROKEN_MEMBER_ASSOC_DECLS}\
         fn f_eq<T: Eq>(_x: T, _y: T) -> i64 {{ 1 }}\n\
         fn main() {{\n\
             let b = Box(v: 1)\n\
             print(f_eq(Pair(x: get_item(b), y: b), Pair(x: get_item(b), y: b)))\n\
         }}\n"
    );
    diagnostic_row(
        "open_assoc_composite_without_closed_sibling, unchanged",
        &no_closed,
        Code::NotConform,
        (11, 12, "Pair(x: get_item(b), y: b)"),
        &[(8, 12)],
    );
}

#[test]
fn broken_member_should_keep_any_join_and_closed_cap_controls_unchanged() {
    clean_row(
        "any_join_three_closed_and_conforming_open_box, unchanged",
        "interface Tag {}\nstruct Box<A> { v: A }\nextend Box<i64>: Tag {}\nextend Box<u8>: Tag {}\nextend Box<f64>: Tag {}\nextend Box<bool>: Tag {}\nfn f<T: Tag>(a: T, _b: T, _c: T, _d: T) -> T { a }\nfn main() {\n    let b1: Box<u8> = Box(v: 2)\n    let b2: Box<f64> = Box(v: 2.0)\n    let b3: Box<bool> = Box(v: true)\n    let _r: any Tag = f(b1, b2, b3, Box(v: 1))\n}\n",
    );
    let reject_rows: &[DiagRow<'_>] = &[
        (
            "any_join_three_closed_and_non_conforming_open_box, unchanged",
            "interface Tag {}\nstruct Box<A> { v: A }\nextend Box<u8>: Tag {}\nextend Box<f64>: Tag {}\nextend Box<bool>: Tag {}\nfn f<T: Tag>(a: T, _b: T, _c: T, _d: T) -> T { a }\nfn main() {\nlet b1: Box<u8> = Box(v: 2)\nlet b2: Box<f64> = Box(v: 2.0)\nlet b3: Box<bool> = Box(v: true)\nlet _r: any Tag = f(b1, b2, b3, Box(v: 1))\n}\n",
            (11, 33, "Box(v: 1)"),
            &[(11, 21)],
        ),
        (
            "two_closed_non_meeting_open_composite, unchanged",
            "interface Tag {}\nstruct S1 {}\nstruct S2 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nextend S2: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T) -> i64 { 1 }\nfn main() { print(f_tag(S1(), S2(), Box(v: 1))) }\n",
            (8, 37, "Box(v: 1)"),
            &[(7, 13)],
        ),
        (
            "three_identical_closed_parts_with_non_conforming_open_composite, unchanged",
            "interface Tag {}\nstruct S1 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T, _d: T) -> i64 { 1 }\nfn main() { print(f_tag(S1(), S1(), S1(), Box(v: 1))) }\n",
            (6, 43, "Box(v: 1)"),
            &[(5, 13)],
        ),
        (
            "two_distinct_closed_repeated_first_with_non_conforming_open_composite, unchanged",
            "interface Tag {}\nstruct S1 {}\nstruct S2 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nextend S2: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T, _d: T) -> i64 { 1 }\nfn main() { print(f_tag(S1(), S2(), S1(), Box(v: 1))) }\n",
            (8, 43, "Box(v: 1)"),
            &[(7, 13)],
        ),
        (
            "two_distinct_closed_repeated_second_with_non_conforming_open_composite, unchanged",
            "interface Tag {}\nstruct S1 {}\nstruct S2 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nextend S2: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T, _d: T) -> i64 { 1 }\nfn main() { print(f_tag(S1(), S2(), S2(), Box(v: 1))) }\n",
            (8, 43, "Box(v: 1)"),
            &[(7, 13)],
        ),
    ];
    for &(row, src, pos, secondary) in reject_rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }
    let mismatch_rows: &[DiagRow<'_>] = &[
        (
            "three_distinct_closed_parts_with_non_conforming_open_composite",
            "interface Tag {}\nstruct S1 {}\nstruct S2 {}\nstruct S3 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nextend S2: Tag {}\nextend S3: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T, _d: T) -> i64 { 1 }\nfn main() { print(f_tag(S1(), S2(), S3(), Box(v: 1))) }\n",
            (10, 19, "f_tag"),
            &[(10, 25), (10, 31), (10, 37), (10, 43)],
        ),
        (
            "open_first_before_three_distinct_closed_parts",
            "interface Tag {}\nstruct S1 {}\nstruct S2 {}\nstruct S3 {}\nstruct Box<A> { v: A }\nextend S1: Tag {}\nextend S2: Tag {}\nextend S3: Tag {}\nfn f_tag<T: Tag>(_a: T, _b: T, _c: T, _d: T) -> i64 { 1 }\nfn main() { print(f_tag(Box(v: 1), S1(), S2(), S3())) }\n",
            (10, 19, "f_tag"),
            &[(10, 25), (10, 36), (10, 42), (10, 48)],
        ),
    ];
    for &(row, src, pos, secondary) in mismatch_rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn broken_member_should_allow_open_composite_with_assoc_type_meeting_closed_sibling() {
    let rows = [
        (
            "open_assoc_composite_first",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq(Pair(x: get_item(b), y: b), p))\n\
             }\n",
        ),
        (
            "open_assoc_composite_second",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq(p, Pair(x: get_item(b), y: b)))\n\
             }\n",
        ),
        (
            "open_assoc_composite_with_plain_then_optional_closed_siblings",
            "fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq3(Pair(x: get_item(b), y: b), p, Some(p)))\n\
             }\n",
        ),
        (
            "open_assoc_composite_with_optional_then_plain_closed_siblings",
            "fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq3(Pair(x: get_item(b), y: b), Some(p), p))\n\
             }\n",
        ),
        (
            "open_assoc_composite_exact_double_optional_call",
            "fn f_eq_opt<T: Eq>(_x: T??, _y: T??) -> i64 { 1 }\n\
             fn main() {\n\
                 let b = Box(v: 1)\n\
                 let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
                 print(f_eq_opt(Some(Some(Pair(x: get_item(b), y: b))), Some(Some(p))))\n\
             }\n",
        ),
    ];
    for (row, body) in rows {
        let src = format!("{BROKEN_MEMBER_ASSOC_DECLS}{body}");
        clean_row(row, &src);
    }
}

#[test]
fn broken_member_should_allow_open_composite_meeting_optional_closed_sibling() {
    let rows = [
        (
            "open_composite_first_vs_optional_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(Pair(x: get_item(b), y: b), p_opt)) }\n",
        ),
        (
            "optional_closed_first_vs_open_composite",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(p_opt, Pair(x: get_item(b), y: b))) }\n",
        ),
        (
            "optional_open_composite_first_vs_plain_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq(Some(Pair(x: get_item(b), y: b)), p_plain)) }\n",
        ),
        (
            "plain_closed_first_vs_optional_open_composite",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq(p_plain, Some(Pair(x: get_item(b), y: b)))) }\n",
        ),
        (
            "optional_param_open_one_wrap_vs_closed_two_wrap",
            "fn f_eq_opt<T: Eq>(_x: T?, _y: T?) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq_opt(Some(Pair(x: get_item(b), y: b)), Some(Some(p_plain)))) }\n",
        ),
        (
            "optional_param_open_two_wrap_vs_closed_one_wrap",
            "fn f_eq_opt<T: Eq>(_x: T?, _y: T?) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq_opt(Some(Some(Pair(x: get_item(b), y: b))), Some(p_plain))) }\n",
        ),
        (
            "mixed_param_plain_open_vs_closed_two_wrap",
            "fn f_mix<T: Eq>(_x: T, _y: T?) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_mix(Pair(x: get_item(b), y: b), Some(Some(p_plain)))) }\n",
        ),
        (
            "mixed_param_one_wrap_open_vs_closed_one_wrap",
            "fn f_mix<T: Eq>(_x: T, _y: T?) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_mix(Some(Pair(x: get_item(b), y: b)), Some(p_plain))) }\n",
        ),
        (
            "one_wrap_open_vs_two_wrap_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p2: Pair<string, Box<u8>>?? = Some(Some(Pair(x: \"hi\", y: Box(v: 2)))); print(f_eq(Some(Pair(x: get_item(b), y: b)), p2)) }\n",
        ),
        (
            "two_wrap_open_vs_one_wrap_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(Some(Some(Pair(x: get_item(b), y: b))), p_opt)) }\n",
        ),
        (
            "fresh_box_ctor_open_vs_optional_closed_box",
            "fn f_eq_box<T: Eq>(_x: Box<T>, _y: Box<T>) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let q: Box<Pair<string, Box<u8>>?> = Box(v: Some(Pair(x: \"hi\", y: Box(v: 2)))); print(f_eq_box(Box(v: Pair(x: get_item(b), y: b)), q)) }\n",
        ),
        (
            "named_local_open_vs_optional_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); let e = Pair(x: get_item(b), y: b); print(f_eq(e, p_opt)) }\n",
        ),
        (
            "named_local_optional_open_vs_plain_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); let e = Some(Pair(x: get_item(b), y: b)); print(f_eq(e, p_plain)) }\n",
        ),
        (
            "generic_call_open_arg_vs_optional_closed",
            "fn id<U>(x: U) -> U { x }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(id(Pair(x: get_item(b), y: b)), p_opt)) }\n",
        ),
        (
            "coalesce_open_arg_vs_optional_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(None ?? Pair(x: get_item(b), y: b), p_opt)) }\n",
        ),
        (
            "struct_constructor_open_vs_optional_closed",
            "struct Two<T: Eq> { _a: T; _b: T }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); let _t = Two(_a: Pair(x: get_item(b), y: b), _b: p_opt) }\n",
        ),
        (
            "generic_method_open_vs_optional_closed",
            "struct Runner { fn f_eq<T: Eq>(self, _x: T, _y: T) -> i64 { 1 } }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(Runner().f_eq(Pair(x: get_item(b), y: b), p_opt)) }\n",
        ),
        (
            "flipped_pair_fields_open_vs_optional_closed",
            "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<Box<u8>, string>? = Some(Pair(x: Box(v: 2), y: \"hi\")); print(f_eq(Pair(x: b, y: get_item(b)), p_opt)) }\n",
        ),
        (
            "type_aliases_optional_and_plain_pairs",
            "type PlainPair = Pair<string, Box<u8>>\ntype OptPair = Pair<string, Box<u8>>?\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b1 = Box(v: 1); let p_opt: OptPair = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq(Pair(x: get_item(b1), y: b1), p_opt)); let b2 = Box(v: 1); let p_plain: PlainPair = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq(Some(Pair(x: get_item(b2), y: b2)), p_plain)) }\n",
        ),
        (
            "enum_payload_open_composite_vs_optional_closed",
            "enum Wrap<X> { One(X) }\nfn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let w_opt: Wrap<Pair<string, Box<u8>>>? = Some(Wrap.One(Pair(x: \"hi\", y: Box(v: 2)))); print(f_eq(Wrap.One(Pair(x: get_item(b), y: b)), w_opt)) }\n",
        ),
        (
            "three_way_plain_open_optional_closed_and_none",
            "fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2))); print(f_eq3(Pair(x: get_item(b), y: b), p_opt, None)) }\n",
        ),
        (
            "three_way_two_open_args_and_optional_closed",
            "fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 { 1 }\nfn main() { let b1 = Box(v: 1); let b2 = Box(v: 2); let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 3))); print(f_eq3(Pair(x: get_item(b1), y: b1), Pair(x: get_item(b2), y: b2), p_opt)) }\n",
        ),
        (
            "three_way_optional_open_plain_closed_and_none",
            "fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 { 1 }\nfn main() { let b = Box(v: 1); let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2)); print(f_eq3(Some(Pair(x: get_item(b), y: b)), p_plain, None)) }\n",
        ),
    ];
    for (row, body) in rows {
        let src = format!("{BROKEN_MEMBER_ASSOC_DECLS}{body}");
        clean_row(row, &src);
    }
}

#[test]
fn broken_member_should_report_closed_optional_or_mismatch_on_one_wrap_conflict() {
    let ord_src = format!(
        "{BROKEN_MEMBER_ASSOC_DECLS}\
         fn f_ord<T: Ord>(_x: T, _y: T) -> i64 {{ 1 }}\n\
         fn main() {{\n\
             let b = Box(v: 1)\n\
             let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2)))\n\
             print(f_ord(Pair(x: get_item(b), y: b), p_opt))\n\
         }}\n"
    );
    let not_conform_rows: &[DiagRow<'_>] = &[
        (
            "ord_bound_with_optional_closed_sibling_reports_closed_arg",
            &ord_src,
            (12, 41, "p_opt"),
            &[(8, 13)],
        ),
        (
            "non_conforming_closed_optional_sibling_reports_closed_arg",
            "interface Tag {}\nstruct Box<A> { v: A }\nextend Box<u8>: Tag {}\nfn f_tag<T: Tag>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\n    let p: Box<u8>? = Some(Box(v: 2))\n    let b = Box(v: 1)\n    print(f_tag(b, p))\n    let v: i64 = b.v\n    print(v)\n}\n",
            (8, 20, "p"),
            &[(4, 13)],
        ),
        (
            "open_int_literal_meeting_optional_f64_box_reports_closed_arg",
            "interface Tag {}\nstruct Box<T> { v: T }\nfn f_tag<T: Tag>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\n    let p: Box<f64>? = Some(Box(v: 1.0))\n    print(f_tag(Box(v: 1), p))\n}\n",
            (6, 28, "p"),
            &[(3, 13)],
        ),
        (
            "reverse_wrap_open_int_literal_meeting_plain_f64_box_reports_closed_arg",
            "interface Tag {}\nstruct Box<T> { v: T }\nfn f_tag<T: Tag>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\n    let p: Box<f64> = Box(v: 1.0)\n    print(f_tag(Some(Box(v: 1)), p))\n}\n",
            (6, 34, "p"),
            &[(3, 13)],
        ),
    ];
    for &(row, src, pos, secondary) in not_conform_rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }

    let inv_src = format!(
        "{BROKEN_MEMBER_ASSOC_DECLS}\
         fn f_eq_box<T: Eq>(_x: Box<T>, _y: Box<T>) -> i64 {{ 1 }}\n\
         fn main() {{\n\
             let b = Box(v: 1)\n\
             let q: Box<Pair<string, Box<u8>>?> = Box(v: Some(Pair(x: \"hi\", y: Box(v: 2))))\n\
             let w = Box(v: Pair(x: get_item(b), y: b))\n\
             print(f_eq_box(w, q))\n\
         }}\n"
    );
    let mix_src = format!(
        "{BROKEN_MEMBER_ASSOC_DECLS}\
         fn f_mix<T: Eq>(_x: T, _y: T?) -> i64 {{ 1 }}\n\
         fn main() {{\n\
             let b = Box(v: 1)\n\
             let p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\n\
             print(f_mix(Some(Pair(x: get_item(b), y: b)), p_plain))\n\
         }}\n"
    );
    let three_src = format!(
        "{BROKEN_MEMBER_ASSOC_DECLS}\
         fn f_eq3<T: Eq>(_x: T, _y: T, _z: T) -> i64 {{ 1 }}\n\
         fn main() {{\n\
             let b = Box(v: 1)\n\
             let p_opt: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2)))\n\
             print(f_eq3(Pair(x: get_item(b), y: b), p_opt, 1))\n\
         }}\n"
    );
    let mismatch_rows: &[DiagRow<'_>] = &[
        (
            "invariant_container_local_reports_mismatch",
            &inv_src,
            (13, 7, "f_eq_box"),
            &[(13, 16), (13, 19)],
        ),
        (
            "mixed_optional_param_two_wrap_conflict_reports_mismatch",
            &mix_src,
            (12, 7, "f_mix"),
            &[(12, 18), (12, 47)],
        ),
        (
            "three_arg_open_optional_and_int_reports_mismatch",
            &three_src,
            (12, 7, "f_eq3"),
            &[(12, 13), (12, 41), (12, 48)],
        ),
    ];
    for &(row, src, pos, secondary) in mismatch_rows {
        diagnostic_row(row, src, Code::Mismatch, pos, secondary);
    }
}

#[test]
fn broken_member_controls_should_keep_two_wrap_gap_and_none_siblings_unchanged() {
    let with_decls = |body: &str| format!("{BROKEN_MEMBER_ASSOC_DECLS}{body}");
    let two_wrap_plain_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nlet p2: Pair<string, Box<u8>>?? = Some(Some(Pair(x: \"hi\", y: Box(v: 2))))\nprint(f_eq(Pair(x: get_item(b), y: b), p2))\n}\n",
    );
    let two_wrap_opt2_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nlet p_plain: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))\nprint(f_eq(Some(Some(Pair(x: get_item(b), y: b))), p_plain))\n}\n",
    );
    let non_unifying_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nlet p_noeq_opt: Pair<NoEq, Box<u8>>? = Some(Pair(x: NoEq(d: 1), y: Box(v: 2)))\nprint(f_eq(Pair(x: get_item(b), y: b), p_noeq_opt))\n}\n",
    );
    let none_plain_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nprint(f_eq(Pair(x: get_item(b), y: b), None))\n}\n",
    );
    let none_opt_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nprint(f_eq(Some(Pair(x: get_item(b), y: b)), None))\n}\n",
    );
    let rollback_src = with_decls(
        "fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\nlet b = Box(v: 1)\nlet p_bad: Pair<Box<u8>, bool>? = Some(Pair(x: Box(v: 2), y: true))\nprint(f_eq(Pair(x: b, y: get_item(b)), p_bad))\n}\n",
    );
    let rows: &[DiagRow<'_>] = &[
        (
            "two_wrap_gap_plain_open_vs_double_optional_closed, unchanged",
            &two_wrap_plain_src,
            (12, 12, "Pair(x: get_item(b), y: b)"),
            &[(8, 12)],
        ),
        (
            "two_wrap_gap_double_optional_open_vs_plain_closed, unchanged",
            &two_wrap_opt2_src,
            (12, 12, "Some(Some(Pair(x: get_item(b), y: b)))"),
            &[(8, 12)],
        ),
        (
            "non_unifying_closed_optional_sibling, unchanged",
            &non_unifying_src,
            (12, 12, "Pair(x: get_item(b), y: b)"),
            &[(8, 12)],
        ),
        (
            "plain_open_with_none_sibling_only, unchanged",
            &none_plain_src,
            (11, 12, "Pair(x: get_item(b), y: b)"),
            &[(8, 12)],
        ),
        (
            "optional_open_with_none_sibling_only, unchanged",
            &none_opt_src,
            (11, 12, "Some(Pair(x: get_item(b), y: b))"),
            &[(8, 12)],
        ),
        (
            "reversed_non_conforming_closed_optional_sibling, unchanged",
            "interface Tag {}\nstruct Box<A> { v: A }\nextend Box<u8>: Tag {}\nfn f_tag<T: Tag>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\n    let p: Box<u8>? = Some(Box(v: 2))\n    print(f_tag(p, Box(v: 1)))\n}\n",
            (7, 17, "p"),
            &[(4, 13)],
        ),
        (
            "integer_local_rejects_optional_f64_box, unchanged",
            "interface Tag {}\nstruct Box<T> { v: T }\nfn f_tag<T: Tag>(_x: T, _y: T) -> i64 { 1 }\nfn main() {\n    let y = 1\n    let p: Box<f64>? = Some(Box(v: 1.0))\n    print(f_tag(Box(v: y), p))\n}\n",
            (7, 17, "Box(v: y)"),
            &[(3, 13)],
        ),
        (
            "partial_unification_failure_rolls_back_open_var, unchanged",
            &rollback_src,
            (12, 12, "Pair(x: b, y: get_item(b))"),
            &[(8, 12)],
        ),
    ];
    for &(row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::NotConform, pos, secondary);
    }
    clean_row(
        "rigid_caller_assoc_type_with_optional_sibling, unchanged",
        "interface EqSource { type Item: Eq; fn get(self) -> Self.Item }\n\
         struct Box<A> { v: A }\n\
         struct Pair<X, Y> { x: X; y: Y }\n\
         extend Box<u8>: EqSource { type Item = string; fn get(self) -> string { \"ok\" } }\n\
         fn f_eq<T: Eq>(_x: T, _y: T) -> i64 { 1 }\n\
         fn go<S: EqSource & Eq>(s: S, p: Pair<S.Item, S>?) {\n\
             print(f_eq(Pair(x: s.get(), y: s), p))\n\
         }\n\
         fn main() {\n\
             let b: Box<u8> = Box(v: 1)\n\
             let p: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2)))\n\
             go(b, p)\n\
         }\n",
    );
}

#[test]
fn broken_member_should_cache_repeated_one_wrap_optional_open_unifications() {
    // 4 vs 32 gives an 8x spread when seen_open is disabled while keeping test time under 50 ms.
    let measure = |row: &str, open_let: &str, closed_let: &str, n: usize| {
        let params: Vec<String> = (0..=n).map(|i| format!("_p{i}: T")).collect();
        let mut args: Vec<&str> = vec!["x"; n];
        args.push("p");
        let src = format!(
            "{BROKEN_MEMBER_ASSOC_DECLS}\
             fn f<T: Eq>({}) -> i64 {{ 1 }}\n\
             fn main() {{\n\
                 let b = Box(v: 1)\n\
                 {open_let}\n\
                 {closed_let}\n\
                 print(f({}))\n\
             }}\n",
            params.join(", "),
            args.join(", "),
        );
        infer::BROKEN_MEMBER_STEPS.set(0);
        clean_row(row, &src);
        infer::BROKEN_MEMBER_STEPS.get()
    };

    for (row, open_let, closed_let) in [
        (
            "plain_open_vs_optional_closed",
            "let x = Pair(x: get_item(b), y: b)",
            "let p: Pair<string, Box<u8>>? = Some(Pair(x: \"hi\", y: Box(v: 2)))",
        ),
        (
            "optional_open_vs_plain_closed",
            "let x = Some(Pair(x: get_item(b), y: b))",
            "let p: Pair<string, Box<u8>> = Pair(x: \"hi\", y: Box(v: 2))",
        ),
    ] {
        let open_4 = measure(row, open_let, closed_let, 4);
        let open_32 = measure(row, open_let, closed_let, 32);
        assert!(
            open_4 > 0,
            "row `{row}`: BROKEN_MEMBER_STEPS should count one-wrap open unifications"
        );
        assert_eq!(
            open_4, open_32,
            "row `{row}`: repeated one-wrap open parts should hit seen_open cache in constant steps"
        );
    }
}

#[test]
fn symbolic_assoc_with_outside_open_int_should_settle_cleanly() {
    let rows = [
        (
            "outside_open_int_settles_to_u8",
            "\
interface Source<X> { type Item }
struct Pair<A, B> { a: A; b: B }
struct Box<Y> { y: Y }
extend<Y> Box<Y> {
    fn put<X, S: Source<X>>(self, _x: X, _p: Pair<S.Item, Y>) -> S? { None }
}
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = 1
    let y = 1
    let b = Box(y: y)
    let u: u8 = 1
    let _a = [b.put(x, Pair(a: v, b: u)), Some(t)]
}
fn main() {}
",
            "u8",
        ),
        (
            "outside_open_int_defaults_to_i64",
            "\
interface Source<X> { type Item }
struct Pair<A, B> { a: A; b: B }
struct Box<Y> { y: Y }
extend<Y> Box<Y> {
    fn put<X, S: Source<X>>(self, _x: X, _p: Pair<S.Item, Y>) -> S? { None }
}
fn go<T: Source<i64>>(t: T, v: T.Item) {
    let x = 1
    let y = 1
    let b = Box(y: y)
    let _a = [b.put(x, Pair(a: v, b: y)), Some(t)]
}
fn main() {}
",
            "i64",
        ),
    ];
    for (row, src, want_y) in rows {
        assert_eq!(optionals::type_at(src, "y"), want_y, "row `{row}`");
    }
}

#[test]
fn array_of_branch_or_method_at_two_param_place_should_join_beside_none() {
    const DECLS: &str = "\
struct Two<A, B> { a: A; b: B }
struct C {
    fn pair<A, B>(self, a: A, b: B) -> Two<A, B> { Two(a: a, b: b) }
}
fn mk<A, B>(a: A, b: B) -> Two<A, B> { Two(a: a, b: b) }
fn fk<T, U>(x: [Two<T, U>], y: T, _z: U) -> T { print(x.len()); y }
fn fk_nested<T, U>(x: [[Two<T, U>]], y: T, _z: U) -> T { print(x.len()); y }
fn fk_rev<T, U>(y: T, x: [Two<T, U>], _z: U) -> T { print(x.len()); y }
";
    let rows = [
        (
            "if_of_int_structs",
            "let c = [1].len() == 1\nlet x = fk([if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "if_of_string_structs",
            "let c = [1].len() == 1\nlet x = fk([if c { Two(a: \"a\", b: \"b\") } else { Two(a: \"c\", b: \"d\") }], None, \"e\")\nlet _out: string? = x",
        ),
        (
            "if_of_generic_calls",
            "let c = [1].len() == 1\nlet x = fk([if c { mk(1, 1) } else { mk(2, 2) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "match_of_structs",
            "let c = [1].len() == 1\nlet x = fk([match c { true => Two(a: 1, b: 1); false => Two(a: 2, b: 2) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "if_let_of_structs",
            "let m: i64? = Some(1)\nlet x = fk([if let Some(v) = m { Two(a: v, b: 1) } else { Two(a: 2, b: 2) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "loop_of_struct",
            "let x = fk([loop { break Two(a: 1, b: 1) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "array_fill_of_if",
            "let c = [1].len() == 1\nlet x = fk([if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }; 2], None, 1)\nlet _out: i64? = x",
        ),
        (
            "nested_array_of_if",
            "let c = [1].len() == 1\nlet x = fk_nested([[if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }]], None, 1)\nlet _out: i64? = x",
        ),
        (
            "labeled_outer_loop_break",
            "let x = fk([outer: loop { loop { break outer Two(a: 1, b: 1) } }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "reversed_argument_order",
            "let c = [1].len() == 1\nlet x = fk_rev(None, [if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }], 1)\nlet _out: i64? = x",
        ),
        (
            "mixed_none_then_int",
            "let c = [1].len() == 1\nlet x = fk([if c { Two(a: None, b: 2) } else { Two(a: 1, b: 1) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "mixed_int_then_none",
            "let c = [1].len() == 1\nlet x = fk([if c { Two(a: 1, b: 1) } else { Two(a: None, b: 2) }], None, 1)\nlet _out: i64? = x",
        ),
        (
            "sibling_u8_after_if",
            "let c = [1].len() == 1\nlet u: u8 = 2\nlet j = fk([if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }, Two(a: u, b: 3)], None, 1)\nlet _out: u8? = j",
        ),
        (
            "sibling_u8_before_if",
            "let c = [1].len() == 1\nlet u: u8 = 2\nlet j = fk([Two(a: u, b: 3), if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }], None, 1)\nlet _out: u8? = j",
        ),
        (
            "open_let_from_if_array",
            "let c = [1].len() == 1\nlet j = fk([if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }], None, 1)\nlet _out: u8? = j",
        ),
        (
            "generic_method_in_array",
            "let x = fk([C().pair(1, 1)], None, 1)\nlet _out: i64? = x",
        ),
    ];
    for (row, body) in rows {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }
}

#[test]
fn method_or_branch_at_two_param_place_should_not_take_outer_optional_or_close_literals() {
    const DECLS: &str = "\
struct P<A, B> { a: A; b: B }
struct C {
    fn k(self, a: i64) -> P<i64, i64> { P(a: a, b: a) }
    fn ku(self, a: u8) -> P<u8, i64> { P(a: a, b: 1) }
    fn kf(self, a: f64) -> P<f64, i64> { P(a: a, b: 1) }
    fn k_gen<T, U>(self, a: T, b: U) -> P<T, U> { P(a: a, b: b) }
    fn g<T>(self, x: T, y: i64) -> P<T, i64> { P(a: x, b: y) }
    fn k8(self) -> P<u8, i64> { P(a: 1, b: 2) }
    fn k8_arg(self, _n: i64) -> P<u8, i64> { P(a: 1, b: 2) }
}
fn hs<A, B>(_c: bool, p: [P<A, B>]) -> A { p[0].a }
fn hp<A, B>(_c: bool, p: P<A, B>) -> A { p.a }
fn pair<A, B>(p: P<A, B>, _q: P<A, B>) -> A { p.a }
";
    let rows = [
        (
            "method_returning_i64_under_optional",
            "let _y: i64? = hs(true, [C().k(1)])",
        ),
        (
            "method_returning_u8_under_optional",
            "let u: u8 = 1\nlet _y: u8? = hs(true, [C().ku(u)])",
        ),
        (
            "method_returning_f64_under_optional",
            "let _y: f64? = hs(true, [C().kf(1.0)])",
        ),
        (
            "open_method_then_u8_method_no_context",
            "let y = hs(true, [C().g(1, 2), C().k8()])\nlet _out: u8 = y",
        ),
        (
            "u8_method_then_open_method_no_context",
            "let y = hs(true, [C().k8(), C().g(1, 2)])\nlet _out: u8 = y",
        ),
        (
            "open_method_then_u8_arg_method_plain",
            "let y = hs(true, [C().g(1, 2), C().k8_arg(3)])\nlet _out: u8 = y",
        ),
        (
            "u8_arg_method_then_open_method_plain",
            "let y = hs(true, [C().k8_arg(3), C().g(1, 2)])\nlet _out: u8 = y",
        ),
        (
            "open_method_then_u8_arg_method_optional",
            "let _y: u8? = hs(true, [C().g(1, 2), C().k8_arg(3)])",
        ),
        (
            "u8_arg_method_then_open_method_optional",
            "let _y: u8? = hs(true, [C().k8_arg(3), C().g(1, 2)])",
        ),
        (
            "pair_open_method_then_u8_arg_method",
            "let y = pair(C().g(1, 2), C().k8_arg(3))\nlet _out: u8 = y",
        ),
        (
            "direct_generic_method_under_optional_u8",
            "let _y: u8? = hp(true, C().k_gen(1, true))",
        ),
        (
            "if_of_local_under_optional",
            "let c = [1].len() == 1\nlet x = C().k(1)\nlet _y: i64? = hs(true, [if c { x } else { x }])",
        ),
        (
            "if_of_method_under_optional",
            "let c = [1].len() == 1\nlet _y: i64? = hs(true, [if c { C().k(1) } else { C().k(2) }])",
        ),
        (
            "match_of_method_under_optional",
            "let c = [1].len() == 1\nlet _y: i64? = hs(true, [match c { true => C().k(1); false => C().k(2) }])",
        ),
        (
            "if_let_of_method_under_optional",
            "let m: i64? = Some(1)\nlet _y: i64? = hs(true, [if let Some(v) = m { C().k(v) } else { C().k(2) }])",
        ),
        (
            "loop_of_method_under_optional",
            "let _y: i64? = hs(true, [loop { break C().k(1) }])",
        ),
    ];
    for (row, body) in rows {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged control cases for multi-parameter early joins"
)]
fn two_param_place_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface Has { type Item }
interface PickI { fn pick(self) -> i64 }
interface PickS { fn pick(self) -> string }
struct Picker {}
extend Picker: PickI { fn pick(self) -> i64 { 1 } }
extend Picker: PickS { fn pick(self) -> string { \"ok\" } }
struct Two<A, B> { a: A; b: B }
struct P<A, B> { a: A; b: B }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct C {
    fn ko(self, a: i64) -> P<i64?, i64> { P(a: Some(a), b: a) }
    fn k_gen<T, U>(self, a: T, b: U) -> P<T, U> { P(a: a, b: b) }
    fn g<T>(self, x: T, y: i64) -> P<T, i64> { P(a: x, b: y) }
    fn k8_arg(self, _n: i64) -> P<u8, i64> { P(a: 1, b: 2) }
}
fn dup<X>(x: X) -> Two<X, X> { Two(a: x, b: x) }
fn fk<T, U>(x: [Two<T, U>], y: T, _z: U) -> T { print(x.len()); y }
fn fd<T, U>(x: Two<T, U>, y: T, _z: U) -> T { y }
fn fd_opt<T, U>(x: Two<T, U>?, y: T, _z: U) -> T { y }
fn hs<A, B>(_c: bool, p: [P<A, B>]) -> A { p[0].a }
fn hs1<A>(_c: bool, p: [P<A, i64>]) -> A { p[0].a }
fn pair<A, B>(p: P<A, B>, _q: P<A, B>) -> A { p.a }
fn outer<A, B>(x: Two<A, B>, _y: A) -> B { x.b }
fn outer_arr<A, B>(x: [Two<A, B>], _y: A) -> B { x[0].b }
fn id<T>(x: T) -> T { x }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take<V, W>(_t: Two<V, Two<W, string?>>) {}
fn take_arr_field<V>(_t: Two<V, [string?]>) {}
fn ha<A>(_c: bool, xs: [A]) -> A { xs[0] }
fn ho<A>(_c: bool, x: A?) -> A? { x }
fn hp<A>(_c: bool, x: A) -> A { x }
";
    let clean_rows = [
        (
            "plain_struct_array_beside_none, unchanged",
            "let _x: i64? = fk([Two(a: 1, b: 1)], None, 1)",
        ),
        (
            "one_param_array_of_if, unchanged",
            "let c = [1].len() == 1\nlet _y: i64? = hs1(true, [if c { P(a: 1, b: 1) } else { P(a: 2, b: 2) }])",
        ),
        (
            "method_returning_optional_in_array, unchanged",
            "let _y: i64? = hs(true, [C().ko(1)])",
        ),
        (
            "generic_method_in_array_under_optional_u8, unchanged",
            "let _y: u8? = hs(true, [C().k_gen(1, true)])",
        ),
        (
            "pair_u8_arg_method_then_open_method, unchanged",
            "let y = pair(C().k8_arg(3), C().g(1, 2))\nlet _out: u8 = y",
        ),
        (
            "array_lit_of_dup_opens, unchanged",
            "let m: i64? = None\nlet _x = fk([dup(1)], m, 2)",
        ),
        (
            "array_fill_of_dup_opens, unchanged",
            "let m: i64? = None\nlet _x = fk([dup(1); 2], m, 2)",
        ),
        (
            "picks_by_context_with_string_sibling, unchanged",
            "let p = Picker()\nlet _r1 = outer(Two(a: p.pick(), b: 1), \"hi\")",
        ),
        (
            "picks_by_context_with_i64_sibling, unchanged",
            "let p = Picker()\nlet n: i64 = 2\nlet _r2 = outer(Two(a: p.pick(), b: 1), n)",
        ),
        (
            "picks_by_context_in_array_with_sibling, unchanged",
            "let p = Picker()\nlet _r3 = outer_arr([Two(a: p.pick(), b: 1)], \"hi\")",
        ),
        (
            "picks_by_context_nested_in_id, unchanged",
            "let p = Picker()\nlet _r4 = id(outer(Two(a: p.pick(), b: 1), \"hi\"))",
        ),
        (
            "bare_param_with_open_assoc_arg, unchanged",
            "let b = None\nlet _x = id(get_raw_item(b))\nlet _k: BStr? = b",
        ),
        (
            "two_param_if_with_open_assoc_first_valid, unchanged",
            "let b = None\ntake(if true { Two(a: true, b: Two(a: 1, b: get_item(b))) } else { Two(a: false, b: Two(a: 2, b: None)) })\nlet _k: BStr? = b",
        ),
        (
            "two_param_if_with_open_assoc_second_valid, unchanged",
            "let b = None\ntake(if true { Two(a: false, b: Two(a: 2, b: None)) } else { Two(a: true, b: Two(a: 1, b: get_item(b))) })\nlet _k: BStr? = b",
        ),
    ];
    for (row, body) in clean_rows {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }

    let base_line = DECLS.lines().count() + 1;
    let err_rows: &[(&str, &str, Vec<Wanted>)] = &[
        (
            "direct_dup_stays_closed, unchanged",
            "    let m: i64? = None\n    let _x = fd(dup(1), m, 2)",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "direct_block_dup_stays_closed, unchanged",
            "    let m: i64? = None\n    let _x = fd({ dup(1) }, m, 2)",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "direct_dbg_dup_stays_closed, unchanged",
            "    let m: i64? = None\n    let _x = fd(dbg(dup(1)), m, 2)",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "direct_two_beside_none_stays_closed, unchanged",
            "    let _x = fd(Two(a: 1, b: 1), None, 1)",
            vec![(Code::Mismatch, (base_line + 1, 14))],
        ),
        (
            "direct_some_dup_stays_closed, unchanged",
            "    let m: i64? = None\n    let _x = fd_opt(Some(dup(1)), m, 2)",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "open_assoc_real_shape_misfit, unchanged",
            "    let b = None\n    take(Two(a: true, b: get_item(b)))\n    let _k: BStr? = b",
            vec![(Code::Mismatch, (base_line + 2, 10))],
        ),
        (
            "open_assoc_wrong_settled_type, unchanged",
            "    let b = None\n    take(Two(a: true, b: Two(a: 1, b: get_item(b))))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 10))],
        ),
        (
            "open_assoc_array_field_wrong_settled_type, unchanged",
            "    let b = None\n    take_arr_field(Two(a: true, b: [get_item(b)]))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 20))],
        ),
        (
            "two_param_if_with_open_assoc_wrong_settled_type, unchanged",
            "    let b = None\n    take(if true { Two(a: true, b: Two(a: 1, b: get_item(b))) } else { Two(a: false, b: Two(a: 2, b: None)) })\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 10))],
        ),
        (
            "single_param_array_panic_reports_one_e0138, unchanged",
            "    let _z: i64? = ha(true, panic(\"a\"))",
            vec![(Code::TypeArgument, (base_line + 1, 29))],
        ),
        (
            "single_param_optional_panic_reports_one_e0138, unchanged",
            "    let _z: i64? = ho(true, panic(\"a\"))",
            vec![(Code::TypeArgument, (base_line + 1, 29))],
        ),
        (
            "single_param_bare_panic_reports_one_e0138, unchanged",
            "    let _z: i64? = hp(true, panic(\"a\"))",
            vec![(Code::TypeArgument, (base_line + 1, 29))],
        ),
    ];
    for (row, body, expected) in err_rows {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        codes_row(row, &src, expected);
    }

    let rigid = format!(
        "{DECLS}fn rigid<T: Has>(x: T?) {{ take(Two(a: true, b: Two(a: 1, b: get_item(x)))) }}\nfn main() {{}}\n"
    );
    codes_row(
        "rigid_assoc_at_plain_place, unchanged",
        &rigid,
        &[(Code::Mismatch, (base_line, 32))],
    );
}

#[test]
fn q28_direct_method_and_branch_at_two_param_place_should_stay_closed() {
    const DECLS: &str = "\
struct Two<A, B> { a: A; b: B }
struct C {
    fn pair<A, B>(self, a: A, b: B) -> Two<A, B> { Two(a: a, b: b) }
}
fn dup<X>(x: X) -> Two<X, X> { Two(a: x, b: x) }
fn fd<T, U>(x: Two<T, U>, y: T, _z: U) -> T { y }
";
    let base_line = DECLS.lines().count() + 1;
    let rows: Vec<ErrorRow<'_>> = [
        (
            "direct_generic_method",
            "    let m: i64? = None\n    let _x = fd(C().pair(1, 1), m, 2)",
            base_line + 2,
        ),
        (
            "direct_if_of_generic_method",
            "    let c = [1].len() == 1\n    let m: i64? = None\n    let _x = fd(if c { C().pair(1, 1) } else { C().pair(2, 2) }, m, 2)",
            base_line + 3,
        ),
        (
            "direct_if_of_dup",
            "    let c = [1].len() == 1\n    let m: i64? = None\n    let _x = fd(if c { dup(1) } else { dup(2) }, m, 2)",
            base_line + 3,
        ),
        (
            "direct_match_of_dup",
            "    let c = [1].len() == 1\n    let m: i64? = None\n    let _x = fd(match c { true => dup(1); false => dup(2) }, m, 2)",
            base_line + 3,
        ),
        (
            "direct_if_let_of_dup",
            "    let m: i64? = None\n    let _x = fd(if let Some(_) = m { dup(1) } else { dup(2) }, m, 2)",
            base_line + 2,
        ),
        (
            "direct_loop_of_dup",
            "    let m: i64? = None\n    let _x = fd(loop { break dup(1) }, m, 2)",
            base_line + 2,
        ),
        (
            "direct_nested_loop_of_dup",
            "    let m: i64? = None\n    let _x = fd(loop { break loop { break dup(1) } }, m, 2)",
            base_line + 2,
        ),
        (
            "direct_if_of_two_beside_none",
            "    let c = [1].len() == 1\n    let _x = fd(if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }, None, 1)",
            base_line + 2,
        ),
    ]
    .into_iter()
    .map(|(name, body, line)| {
        (
            name,
            format!("{DECLS}fn main() {{\n{body}\n}}\n"),
            vec![(Code::Mismatch, (line, 14))],
        )
    })
    .collect();
    error_rows(&rows);
}

#[test]
fn early_join_open_assoc_arg_and_assoc_misfit_should_check_clean_or_report_once() {
    const DECLS: &str = "\
interface Has { type Item }
interface HasU<U> { type Item }
struct Two<X, Y> { _a: X; _b: Y }
struct AInt: HasU<i64> { type Item = string }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct BOpt: Has { type Item = string? }
struct NoEq { d: any Display }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take_late_u<T: HasU<U>, U, V, W>(_a: T, _u: U, _v: V, _w: W, _t: Two<V, Two<W, T.Item>>?) {}
fn take<V, W>(_t: Two<V, Two<W, string?>>) {}
fn take_opt<V, W>(_t: Two<V, Two<W, string?>>?) {}
fn take_one<V>(_t: Two<V, string?>) {}
fn take_arr<V>(_t: [Two<V, string?>]) {}
fn take_pair_opt<V>(_t: Two<V, string?>?) {}
fn take_eq<V: Eq, W>(_t: Two<V, Two<W, string?>>) {}
fn take_arr_field<V>(_t: Two<V, [string?]>) {}
";
    let clean_rows = [
        (
            "nested_two_with_open_assoc_valid",
            "let b = None\ntake(Two(_a: true, _b: Two(_a: 1, _b: get_item(b))))\nlet _k: BStr? = b",
        ),
        (
            "if_one_param_open_assoc_first_valid",
            "let b = None\ntake_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: None) })\nlet _k: BStr? = b",
        ),
        (
            "if_one_param_open_assoc_second_valid",
            "let b = None\ntake_one(if true { Two(_a: false, _b: None) } else { Two(_a: true, _b: get_item(b)) })\nlet _k: BStr? = b",
        ),
        (
            "doubly_nested_if_array_open_assoc_valid",
            "let b = None\ntake_arr(if true { [Two(_a: true, _b: get_item(b))] } else { [Two(_a: false, _b: None)] })\nlet _k: BStr? = b",
        ),
        (
            "non_optional_open_assoc_at_optional_slot",
            "let b = None\ntake_one(Two(_a: true, _b: get_raw_item(b)))\nlet _k: BOpt? = b",
        ),
        (
            "non_optional_open_assoc_at_outer_and_inner_optional",
            "let b = None\ntake_pair_opt(Two(_a: true, _b: get_raw_item(b)))\nlet _k: BOpt? = b",
        ),
        (
            "bounded_eq_with_open_assoc_valid",
            "let b = None\ntake_eq(Two(_a: true, _b: Two(_a: 1, _b: get_item(b))))\nlet _k: BStr? = b",
        ),
        (
            "array_field_slot_with_open_assoc_valid",
            "let b = None\ntake_arr_field(Two(_a: true, _b: [get_item(b)]))\nlet _k: BStr? = b",
        ),
        (
            "outer_optional_two_with_open_assoc_valid",
            "let b = None\ntake_opt(Two(_a: true, _b: Two(_a: 1, _b: get_item(b))))\nlet _k: BStr? = b",
        ),
    ];
    for (row, body) in clean_rows {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }

    let base_line = DECLS.lines().count() + 1;
    let err_rows: Vec<ErrorRow<'_>> = [
        (
            "assoc_param_misfit_reports_once_at_some",
            "    let m3 = 1\n    take_late_u(AInt(), m3, true, 1, Some(1))",
            vec![(Code::Mismatch, (base_line + 2, 38))],
        ),
        (
            "if_one_param_open_assoc_first_invalid",
            "    let b = None\n    take_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: None) })\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "if_one_param_open_assoc_second_invalid",
            "    let b = None\n    take_one(if true { Two(_a: false, _b: None) } else { Two(_a: true, _b: get_item(b)) })\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "doubly_nested_if_array_open_assoc_invalid",
            "    let b = None\n    take_arr(if true { [Two(_a: true, _b: get_item(b))] } else { [Two(_a: false, _b: None)] })\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 14))],
        ),
        (
            "bounded_eq_with_open_assoc_reports_not_conform",
            "    let b = None\n    take_eq(Two(_a: NoEq(d: 1), _b: Two(_a: 1, _b: get_item(b))))\n    let _k: BStr? = b",
            vec![(Code::NotConform, (base_line + 2, 13))],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&err_rows);
}

#[test]
fn multi_param_never_argument_should_report_one_e0138_and_keep_second_e0043() {
    const DECLS: &str = "\
struct P<A, B> { a: A; b: B }
struct Three<A, B, C> { a: A; b: B; c: C }
fn h<A, B>(_c: bool, p: P<A, B>) -> A { p.a }
fn h3<A, B, C>(_c: bool, t: Three<A, B, C>) -> A { t.a }
fn h_rev<A, B>(p: P<A, B>, _q: P<B, A>) -> A { p.a }
fn h2<A, B>(p: P<A, B>, _q: P<A, B>) -> A { p.a }
";
    let base_line = DECLS.lines().count() + 1;
    let rows: Vec<ErrorRow<'_>> = [
        (
            "two_param_panic",
            "    let c = true\n    let _z: i64? = h(c, panic(\"b\"))",
            vec![(Code::TypeArgument, (base_line + 2, 25))],
        ),
        (
            "two_param_loop_panic",
            "    let c = true\n    let _z: i64? = h(c, loop { panic(\"a\") })",
            vec![(Code::TypeArgument, (base_line + 2, 25))],
        ),
        (
            "two_param_match_never",
            "    let c = true\n    let _z: i64? = h(c, match c { true => todo(\"a\"); false => panic(\"b\") })",
            vec![(Code::TypeArgument, (base_line + 2, 25))],
        ),
        (
            "two_param_block_panic",
            "    let c = true\n    let _z: i64? = h(c, { panic(\"a\") })",
            vec![(Code::TypeArgument, (base_line + 2, 25))],
        ),
        (
            "three_param_panic",
            "    let _z: i64? = h3(true, panic(\"a\"))",
            vec![(Code::TypeArgument, (base_line + 1, 29))],
        ),
        (
            "reversed_pair_both_panic",
            "    let _z: i64? = h_rev(panic(\"a\"), panic(\"b\"))",
            vec![
                (Code::TypeArgument, (base_line + 1, 26)),
                (Code::NoValue, (base_line + 1, 38)),
            ],
        ),
        (
            "same_pair_both_panic",
            "    let _z: i64? = h2(panic(\"a\"), panic(\"b\"))",
            vec![
                (Code::TypeArgument, (base_line + 1, 23)),
                (Code::NoValue, (base_line + 1, 35)),
            ],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&rows);
}

#[test]
fn mask_place_for_open_assoc_should_scale_linearly_on_shared_dag() {
    let steps = |n: usize| {
        let aliases: Vec<String> = (1..=n)
            .map(|i| format!("type D{i}<T> = P<D{}<T>, D{}<T>>", i - 1, i - 1))
            .collect();
        let lets: Vec<String> = (1..=n)
            .map(|i| format!("    let v{i} = P(_a: v{}, _b: v{})", i - 1, i - 1))
            .collect();
        let src = format!(
            "interface Has {{ type Item }}\n\
             struct BStr: Has {{ type Item = string }}\n\
             struct P<A, B> {{ _a: A; _b: B }}\n\
             type D0<T> = P<T, string?>\n\
             {}\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? {{ None }}\n\
             fn take<T>(_x: D{n}<T>) {{}}\n\
             fn main() {{\n\
                 let b = None\n\
                 let v0 = P(_a: true, _b: get_item(b))\n\
             {}\n\
                 take(v{n})\n\
                 let _k: BStr? = b\n\
             }}\n",
            aliases.join("\n"),
            lets.join("\n"),
        );
        MASK_PLACE_ASSOC_STEPS.set(0);
        clean(&src);
        MASK_PLACE_ASSOC_STEPS.get()
    };
    assert!(
        steps(2) > 0,
        "MASK_PLACE_ASSOC_STEPS should count shared DAG masking walks"
    );
    // Base 8 checks n = 8, 16, 24, 64, 128, exposing exponential unmemoized DAG walks cleanly.
    assert_near_linear_at(8, steps);
}

#[test]
fn mask_place_for_open_assoc_should_scale_linearly_on_wide_nested_join() {
    let steps = |n: usize| {
        let tparams: Vec<String> = (0..n).map(|i| format!("T{i}")).collect();
        let params: Vec<String> = (0..n)
            .map(|i| format!("_a{i}: [Two<T{i}, string?>]"))
            .collect();
        let args: Vec<String> = (0..n)
            .map(|_| "[Two(_a: true, _b: get_item(b)), Two(_a: false, _b: None)]".to_string())
            .collect();
        let src = format!(
            "interface Has {{ type Item }}\n\
             struct BStr: Has {{ type Item = string }}\n\
             struct Two<X, Y> {{ _a: X; _b: Y }}\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? {{ None }}\n\
             fn take<{}>({}) {{}}\n\
             fn main() {{\n\
                 let b = None\n\
                 take({})\n\
                 let _k: BStr? = b\n\
             }}\n",
            tparams.join(", "),
            params.join(", "),
            args.join(", "),
        );
        MASK_PLACE_ASSOC_STEPS.set(0);
        clean(&src);
        MASK_PLACE_ASSOC_STEPS.get()
    };
    assert!(
        steps(4) > 0,
        "MASK_PLACE_ASSOC_STEPS should count wide nested-join masking walks"
    );
    assert_near_linear_at(8, steps);
}

#[test]
fn forget_open_at_closed_place_should_scale_linearly_on_nested_loops() {
    let steps = |n: usize| {
        let mut expr = "dup(1)".to_string();
        for _ in 0..n {
            expr = format!("loop {{ break {expr} }}");
        }
        let src = format!(
            "struct Two<A, B> {{ a: A; b: B }}\n\
             fn dup<X>(x: X) -> Two<X, X> {{ Two(a: x, b: x) }}\n\
             fn fd<T, U>(_x: Two<T, U>, y: T, _z: U) -> T {{ y }}\n\
             fn main() {{\n\
                 let m: i64? = None\n\
                 let _x = fd({expr}, m, 2)\n\
             }}\n"
        );
        FORGET_OPEN_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(
            errors(&src, &ds),
            vec![(Code::Mismatch, (6, 10))],
            "nested loop depth {n} should stay closed at fd"
        );
        FORGET_OPEN_STEPS.get()
    };
    assert!(
        steps(4) > 0,
        "FORGET_OPEN_STEPS should count nested loop spine walks"
    );
    // Base 4 checks n = 4, 8, 12, 32, 64, well below the parser nesting limit.
    assert_near_linear_at(4, steps);
}

#[test]
fn late_method_picks_by_context_with_decided_sibling_should_check_clean() {
    const DECLS: &str = "\
interface I1 { fn pick(self) -> string }
interface I2 { fn pick(self) -> bool }
struct P {}
extend P: I1 { fn pick(self) -> string { \"ok\" } }
extend P: I2 { fn pick(self) -> bool { true } }
struct Two<A, B> { a: A; _b: B }
enum ETwo<A, B> { P(A, B) }
struct C { fn pair<A, B>(self, a: A, b: B) -> Two<A, B> { Two(a: a, _b: b) } }
fn outer<T, U>(x: Two<T, U>, _y: T) -> Two<T, U> { x }
fn outer_e<T, U>(x: ETwo<T, U>, _y: T) -> ETwo<T, U> { x }
fn outer_opt<T, U>(x: Two<T, U>?, _y: T) -> Two<T, U>? { x }
fn outer_u<T, U>(x: Two<T, U>, _y: U) -> Two<T, U> { x }
";
    let rows: Vec<ErrorRow<'_>> = [
        (
            "enum_variant_in_array_literal",
            "let p = P()\nlet _r = [outer_e(ETwo.P(p.pick(), 1), \"hi\")]",
        ),
        (
            "enum_variant_in_open_let",
            "let p = P()\nlet _r = outer_e(ETwo.P(p.pick(), 1), \"hi\")",
        ),
        (
            "method_call_in_array_literal",
            "let p = P()\nlet _r = [outer(C().pair(p.pick(), 1), \"hi\")]",
        ),
        (
            "method_call_in_open_let",
            "let p = P()\nlet _r = outer(C().pair(p.pick(), 1), \"hi\")",
        ),
        (
            "safe_method_call_in_array_literal",
            "let p = P()\nlet c: C? = Some(C())\nlet _r = [outer_opt(c?.pair(p.pick(), 1), \"hi\")]",
        ),
        (
            "safe_method_call_in_open_let",
            "let p = P()\nlet c: C? = Some(C())\nlet _r = outer_opt(c?.pair(p.pick(), 1), \"hi\")",
        ),
        (
            "second_param_method_call_in_array_literal",
            "let p = P()\nlet _r = [outer_u(C().pair(1, p.pick()), \"hi\")]",
        ),
        (
            "second_param_method_call_in_open_let",
            "let p = P()\nlet _r = outer_u(C().pair(1, p.pick()), \"hi\")",
        ),
    ]
    .into_iter()
    .map(|(row, body)| (row, format!("{DECLS}fn main() {{\n{body}\n}}\n"), vec![]))
    .collect();
    error_rows(&rows);
}

#[test]
fn late_method_picks_by_context_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface I1 { fn pick(self) -> string }
interface I2 { fn pick(self) -> bool }
struct P {}
extend P: I1 { fn pick(self) -> string { \"ok\" } }
extend P: I2 { fn pick(self) -> bool { true } }
struct Two<A, B> { a: A; _b: B }
enum ETwo<A, B> { P(A, B) }
struct C { fn pair<A, B>(self, a: A, b: B) -> Two<A, B> { Two(a: a, _b: b) } }
fn outer<T, U>(x: Two<T, U>, _y: T) -> Two<T, U> { x }
fn outer_e<T, U>(x: ETwo<T, U>, _y: T) -> ETwo<T, U> { x }
fn outer_arr<T, U>(x: [Two<T, U>], _y: T) -> [Two<T, U>] { x }
fn outer_arr_e<T, U>(x: [ETwo<T, U>], _y: T) -> [ETwo<T, U>] { x }
";
    for (row, body) in [
        (
            "enum_variant_inside_array_arg, unchanged",
            "let p = P()\nlet _r = outer_arr_e([ETwo.P(p.pick(), 1)], \"hi\")",
        ),
        (
            "method_call_inside_array_arg, unchanged",
            "let p = P()\nlet _r = outer_arr([C().pair(p.pick(), 1)], \"hi\")",
        ),
    ] {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }

    let base_line = DECLS.lines().count() + 1;
    let err_rows: Vec<ErrorRow<'_>> = [
        (
            "block_wrapped_enum_variant_stays_e0050, unchanged",
            "    let p = P()\n    let _r = [outer_e({ ETwo.P(p.pick(), 1) }, \"hi\")]",
            vec![(Code::CannotInfer, (base_line + 2, 25))],
        ),
        (
            "block_wrapped_method_call_stays_e0050, unchanged",
            "    let p = P()\n    let _r = [outer({ C().pair(p.pick(), 1) }, \"hi\")]",
            vec![(Code::CannotInfer, (base_line + 2, 27))],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&err_rows);
}

#[test]
fn mask_place_for_open_assoc_should_scale_linearly_on_k_parameter_nested_place() {
    let steps = |k: usize| {
        let tparams: Vec<String> = (0..k).map(|i| format!("T{i}")).collect();
        let mut place = String::from("string?");
        let mut expr = String::from("get_item(b)");
        for i in (0..k).rev() {
            place = format!("P<T{i}, {place}>");
            expr = format!("P(_a: {i}, _b: {expr})");
        }
        let src = format!(
            "interface Has {{ type Item }}\n\
             struct BStr: Has {{ type Item = string }}\n\
             struct P<A, B> {{ _a: A; _b: B }}\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? {{ None }}\n\
             fn take<{}>(_x: {place}) {{}}\n\
             fn main() {{\n\
                 let b = None\n\
                 take({expr})\n\
                 let _k: BStr? = b\n\
             }}\n",
            tparams.join(", "),
        );
        MASK_PLACE_ASSOC_STEPS.set(0);
        clean(&src);
        MASK_PLACE_ASSOC_STEPS.get()
    };
    assert!(
        steps(4) > 0,
        "MASK_PLACE_ASSOC_STEPS should count nested parameter masking walks"
    );
    // Base 4 checks k = 4, 8, 12, 32, 64, exposing quadratic per-parameter re-masking cleanly.
    assert_near_linear_at(4, steps);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged owner-param and split/unsplit masking controls"
)]
fn pre_mask_open_assoc_owner_and_split_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
struct P<A, B> { _a: A; _b: B }
struct Box<U> {
    fn f<V>(self, _x: Two<U, V>) {}
    fn g<A, B>(self, _x: P<A, P<B, U>>, _a: A, _b: B) {}
    fn h<V>(self, _x: P<U, P<V, string?>>) {}
}
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn g_split<A, B>(_x: P<A, P<B, string?>>, _a: A, _b: B) {}
fn g_misfit<A, B>(_x: P<A, P<B, string?>>, _a: [A], _b: B) {}
fn caller_oob<C, D, E>(e: E) {
    let b = None
    Box<E>().h(P(_a: e, _b: P(_a: 1, _b: get_item(b))))
    let _k: BStr? = b
}
fn caller_capture<C, D>(d: D) {
    let b = None
    Box<D>().h(P(_a: d, _b: P(_a: 1, _b: get_item(b))))
    let _k: BStr? = b
}
fn caller_compound_valid<C, D>(c: C) {
    let b = None
    Box<Two<C, string?>>().f(Two(_a: Two(_a: c, _b: get_item(b)), _b: 1))
    let _k: BStr? = b
}
";
    for (row, body) in [
        (
            "owner_method_valid, unchanged",
            "let b = None\nBox<string?>().f(Two(_a: get_item(b), _b: 1))\nlet _k: BStr? = b",
        ),
        (
            "caller_oob_param_valid, unchanged",
            "caller_oob<i64, bool, string>(\"ok\")",
        ),
        (
            "caller_capture_param_valid, unchanged",
            "caller_capture<i64, string>(\"ok\")",
        ),
        (
            "caller_compound_param_valid, unchanged",
            "caller_compound_valid<i64, bool>(1)",
        ),
        (
            "split_optional_sibling_valid, unchanged",
            "let x: i64? = Some(1)\nlet b = None\ng_split(P(_a: x, _b: P(_a: true, _b: get_item(b))), 1, true)\nlet _k: BStr? = b",
        ),
        (
            "split_u8_sibling_valid, unchanged",
            "let u: u8 = 1\nlet b = None\ng_split(P(_a: 1, _b: P(_a: true, _b: get_item(b))), u, true)\nlet _k: BStr? = b",
        ),
        (
            "split_open_none_member_valid, unchanged",
            "let b = None\ng_split(P(_a: None, _b: P(_a: true, _b: get_item(b))), 1, true)\nlet _k: BStr? = b",
        ),
        (
            "owner_split_optional_sibling_valid, unchanged",
            "let x: i64? = Some(1)\nlet b = None\nBox<string?>().g(P(_a: x, _b: P(_a: true, _b: get_item(b))), 1, true)\nlet _k: BStr? = b",
        ),
    ] {
        let src = format!("{DECLS}fn main() {{\n{body}\n}}\n");
        clean_row(row, &src);
    }

    let base_line = DECLS.lines().count() + 1;
    let err_rows: Vec<ErrorRow<'_>> = [
        (
            "owner_method_invalid_bint, unchanged",
            "    let b = None\n    Box<string?>().f(Two(_a: get_item(b), _b: 1))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 22))],
        ),
        (
            "split_optional_sibling_invalid_bint, unchanged",
            "    let x: i64? = Some(1)\n    let b = None\n    g_split(P(_a: x, _b: P(_a: true, _b: get_item(b))), 1, true)\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 13))],
        ),
        (
            "split_u8_sibling_invalid_bint, unchanged",
            "    let u: u8 = 1\n    let b = None\n    g_split(P(_a: 1, _b: P(_a: true, _b: get_item(b))), u, true)\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 13))],
        ),
        (
            "split_open_none_member_invalid_bint, unchanged",
            "    let b = None\n    g_split(P(_a: None, _b: P(_a: true, _b: get_item(b))), 1, true)\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 13))],
        ),
        (
            "owner_split_optional_sibling_invalid_bint, unchanged",
            "    let x: i64? = Some(1)\n    let b = None\n    Box<string?>().g(P(_a: x, _b: P(_a: true, _b: get_item(b))), 1, true)\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 22))],
        ),
        (
            "unsplit_on_sibling_conflict, unchanged",
            "    let b = None\n    g_split(P(_a: 1, _b: P(_a: true, _b: get_item(b))), \"bad\", true)\n    let _k: BStr? = b",
            vec![(Code::Mismatch, (base_line + 2, 5))],
        ),
        (
            "unsplit_on_sibling_misfit, unchanged",
            "    let b = None\n    g_misfit(P(_a: 1, _b: P(_a: true, _b: get_item(b))), 2, true)\n    let _k: BStr? = b",
            vec![(Code::Mismatch, (base_line + 2, 58))],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&err_rows);

    let compound_invalid = format!(
        "{DECLS}\
fn caller_compound_invalid<C, D>(c: C) {{\n\
    let b = None\n\
    Box<Two<C, string?>>().f(Two(_a: Two(_a: c, _b: get_item(b)), _b: 1))\n\
    let _k: BInt? = b\n\
}}\n\
fn main() {{ caller_compound_invalid<i64, bool>(1) }}\n"
    );
    codes_row(
        "caller_compound_param_invalid_bint, unchanged",
        &compound_invalid,
        &[(Code::Mismatch, (base_line + 2, 26))],
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of nested joins with open associated-type leaves beside concrete or distinct open-assoc siblings"
)]
fn nested_join_open_assoc_beside_concrete_or_assoc_sibling_should_check_or_report_once() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BStr2: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct BOpt: Has { type Item = string? }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take_one<V>(_t: Two<V, string?>) {}
fn take_opt<V>(_t: Two<V, string?>?) {}
fn take_arr<V>(_t: [Two<V, string?>]) {}
fn take_opt_arr<V>(_t: [Two<V, string?>]?) {}
fn take_two<V>(_v: V, _t: Two<V, string?>) {}
fn take_arr_two<V>(_v: V, _t: [Two<V, string?>]) {}
fn take_vw_arr<V, W>(_v: V, _w: W, _t: [Two<V, Two<W, string?>>]) {}
fn take_assoc<T: Has, V>(_a: T?, _v: V, _t: Two<V, T.Item?>) {}
fn take_and_settle<V, T: Has>(_v: V, _t: Two<V, string?>, _b1: T?, _b2: T?) {}
";
    let clean_rows = [
        (
            "if_open_assoc_beside_plain_string",
            "let b = None\ntake_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "if_open_assoc_beside_some_string",
            "let b = None\ntake_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: Some(\"s\")) })\nlet _k: BStr? = b",
        ),
        (
            "array_open_assoc_beside_plain_string",
            "let b = None\ntake_arr([Two(_a: true, _b: get_item(b)), Two(_a: false, _b: \"s\")])\nlet _k: BStr? = b",
        ),
        (
            "if_raw_open_assoc_beside_none",
            "let b = None\ntake_one(if true { Two(_a: true, _b: get_raw_item(b)) } else { Two(_a: false, _b: None) })\nlet _k: BOpt? = b",
        ),
        (
            "if_plain_string_beside_open_assoc",
            "let b = None\ntake_one(if true { Two(_a: false, _b: \"s\") } else { Two(_a: true, _b: get_item(b)) })\nlet _k: BStr? = b",
        ),
        (
            "array_plain_string_beside_open_assoc",
            "let b = None\ntake_arr([Two(_a: false, _b: \"s\"), Two(_a: true, _b: get_item(b))])\nlet _k: BStr? = b",
        ),
        (
            "if_two_distinct_open_assocs",
            "let b1 = None\nlet b2 = None\ntake_one(if true { Two(_a: true, _b: get_item(b1)) } else { Two(_a: false, _b: get_item(b2)) })\nlet _k1: BStr? = b1\nlet _k2: BStr2? = b2",
        ),
        (
            "if_raw_open_assoc_beside_plain_string",
            "let b = None\ntake_one(if true { Two(_a: true, _b: get_raw_item(b)) } else { Two(_a: false, _b: \"s\") })\nlet _k: BOpt? = b",
        ),
        (
            "multi_member_none_sibling_if",
            "let b = None\ntake_two(None, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "multi_member_u8_sibling_if",
            "let b = None\nlet u: u8 = 1\ntake_two(u, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "if_let_open_assoc_beside_plain_string",
            "let o: i64? = Some(1)\nlet b = None\ntake_one(if let Some(_) = o { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "match_open_assoc_beside_plain_string",
            "let n = 0\nlet b = None\ntake_one(match n { 0 => Two(_a: true, _b: get_item(b)); _ => Two(_a: false, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "loop_open_assoc_beside_plain_string",
            "let c = true\nlet b = None\ntake_one(loop { if c { break Two(_a: true, _b: get_item(b)) }; break Two(_a: false, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "block_wrapped_if_open_assoc",
            "let c = true\nlet b = None\ntake_one({ if c { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") } })\nlet _k: BStr? = b",
        ),
        (
            "dbg_wrapped_if_open_assoc",
            "let c = true\nlet b = None\ntake_one(dbg(if c { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }))\nlet _k: BStr? = b",
        ),
        (
            "some_wrapped_if_open_assoc",
            "let c = true\nlet b = None\ntake_opt(Some(if c { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }))\nlet _k: BStr? = b",
        ),
        (
            "array_of_if_open_assoc",
            "let c = true\nlet b = None\ntake_arr([if c { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }, Two(_a: false, _b: \"t\")])\nlet _k: BStr? = b",
        ),
        (
            "array_fill_of_if_open_assoc",
            "let c = true\nlet b = None\ntake_arr([if c { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }; 2])\nlet _k: BStr? = b",
        ),
        (
            "wrapped_array_open_assoc",
            "let b = None\ntake_opt_arr([Two(_a: true, _b: get_item(b)), Two(_a: false, _b: \"s\")])\nlet _k: BStr? = b",
        ),
        (
            "match_with_never_branch_beside_open_assoc",
            "let n = 0\nlet b = None\ntake_one(match n { 0 => Two(_a: true, _b: get_item(b)); 1 => Two(_a: false, _b: \"s\"); _ => panic(\"x\") })\nlet _k: BStr? = b",
        ),
        (
            "open_call_in_array_one_param",
            "let b = None\ntake_arr_two(None, [Two(_a: 1, _b: get_item(b)), Two(_a: 2, _b: \"s\")])\nlet _k: BStr? = b",
        ),
        (
            "open_call_in_array_two_params",
            "let c = true\nlet u: u8 = 2\nlet b = None\ntake_vw_arr(None, u, [if c { Two(_a: 1, _b: Two(_a: 2, _b: get_item(b))) } else { Two(_a: 3, _b: Two(_a: 4, _b: \"s\")) }])\nlet _k: BStr? = b",
        ),
        (
            "concrete_assoc_param_with_open_assoc_leaf",
            "let c = true\nlet a: BStr? = None\nlet b = None\ntake_assoc(a, None, if c { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") })\nlet _k: BStr? = b",
        ),
        (
            "settled_by_later_argument_in_same_call",
            "let b = None\ntake_and_settle(None, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") }, b, Some(BStr()))",
        ),
    ];
    let base_line = DECLS.lines().count() + 1;
    let mut rows: Vec<ErrorRow<'_>> = clean_rows
        .into_iter()
        .map(|(row, body)| (row, format!("{DECLS}fn main() {{\n{body}\n}}\n"), vec![]))
        .collect();
    rows.extend(
        [
            (
                "bad_concrete_sibling_reports_only_concrete_branch",
                "    let b = None\n    take_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: 3) })\n    let _k: BStr? = b",
                vec![(Code::Mismatch, (base_line + 2, 64))],
            ),
            (
                "three_branch_bad_concrete_reports_only_concrete_element",
                "    let b = None\n    take_arr([Two(_a: true, _b: \"s\"), Two(_a: false, _b: 3), Two(_a: true, _b: get_item(b))])\n    let _k: BStr? = b",
                vec![(Code::Mismatch, (base_line + 2, 39))],
            ),
            (
                "two_distinct_open_assocs_second_invalid_reports_branch_two",
                "    let b1 = None\n    let b2 = None\n    take_one(if true { Two(_a: true, _b: get_item(b1)) } else { Two(_a: false, _b: get_item(b2)) })\n    let _k1: BStr? = b1\n    let _k2: BInt? = b2",
                vec![(Code::Mismatch, (base_line + 3, 65))],
            ),
            (
                "unconstrained_b_beside_concrete_reports_only_e0050",
                "    let b = None\n    take_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") })",
                vec![(Code::CannotInfer, (base_line + 2, 24))],
            ),
            (
                "multi_member_none_sibling_invalid_bint",
                "    let b = None\n    take_two(None, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") })\n    let _k: BInt? = b",
                vec![(Code::Mismatch, (base_line + 2, 30))],
            ),
            (
                "open_call_in_array_invalid_bint",
                "    let b = None\n    take_arr_two(None, [Two(_a: 1, _b: get_item(b)), Two(_a: 2, _b: \"s\")])\n    let _k: BInt? = b",
                vec![(Code::Mismatch, (base_line + 2, 25))],
            ),
            (
                "concrete_assoc_param_invalid_bint",
                "    let a: BStr? = None\n    let b = None\n    take_assoc(a, None, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") })\n    let _k: BInt? = b",
                vec![(Code::Mismatch, (base_line + 3, 35))],
            ),
            (
                "settled_by_later_argument_invalid_bint",
                "    let b = None\n    take_and_settle(None, if true { Two(_a: 1, _b: get_item(b)) } else { Two(_a: 2, _b: \"s\") }, b, Some(BInt()))",
                vec![(Code::Mismatch, (base_line + 2, 37))],
            ),
        ]
        .into_iter()
        .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted)),
    );
    error_rows(&rows);
}

#[test]
fn nested_join_open_assoc_invalid_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take_one<V>(_t: Two<V, string?>) {}
fn take_opt<V>(_t: Two<V, string?>?) {}
fn take_arr<V>(_t: [Two<V, string?>]) {}
";
    let base_line = DECLS.lines().count() + 1;
    let err_rows: Vec<ErrorRow<'_>> = [
        (
            "if_open_assoc_bint_invalid, unchanged",
            "    let b = None\n    take_one(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") })\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 24))],
        ),
        (
            "array_open_assoc_bint_invalid, unchanged",
            "    let b = None\n    take_arr([Two(_a: true, _b: get_item(b)), Two(_a: false, _b: \"s\")])\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 15))],
        ),
        (
            "raw_open_assoc_bstr_invalid, unchanged",
            "    let b = None\n    take_one(if true { Two(_a: true, _b: get_raw_item(b)) } else { Two(_a: false, _b: None) })\n    let _k: BStr? = b",
            vec![(Code::Mismatch, (base_line + 2, 24))],
        ),
        (
            "some_of_if_open_assoc_bint_invalid, unchanged",
            "    let b = None\n    take_opt(Some(if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 29))],
        ),
        (
            "array_fill_open_assoc_bint_invalid, unchanged",
            "    let b = None\n    take_arr([if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: \"s\") }; 2])\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 2, 25))],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&err_rows);
}

#[test]
fn open_owner_or_mut_param_should_mask_open_assoc_after_sibling_join() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct Two<X, Y> { _a: X; _b: Y }
struct Box<U> {
    fn f<W, V>(self, _w: Two<W, U>, _x: Two<V, U>) {}
}
struct Wrap<U> {
    _u: U
    fn f<W, V>(self, _w: Two<W, U>, _x: Two<V, U>) {}
}
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn mk_box<U>() -> Box<U> { Box<U>() }
fn take_mut<U, W, V>(mut m: U, _w: Two<W, U>, _x: Two<V, U>) { m = m }
";
    let rows: Vec<ErrorRow<'_>> = [
        (
            "bare_open_owner_valid_bstr",
            "    let bx = mk_box()\n    let b = None\n    bx.f(Two(_a: 1, _b: Some(\"ok\")), Two(_a: true, _b: get_item(b)))\n    let _k: BStr? = b",
        ),
        (
            "compound_open_owner_valid_bstr",
            "    let bx = Wrap(_u: Two(_a: None, _b: \"hi\"))\n    let b = None\n    bx.f(Two(_a: 1, _b: Two(_a: Some(\"ok\"), _b: \"hi\")), Two(_a: true, _b: Two(_a: get_item(b), _b: \"hi\")))\n    let _k: BStr? = b",
        ),
        (
            "open_mut_param_valid_bstr",
            "    let mut m = None\n    let b = None\n    take_mut(mut m, Two(_a: 1, _b: Some(\"ok\")), Two(_a: true, _b: get_item(b)))\n    let _um = m\n    let _k: BStr? = b",
        ),
    ]
    .into_iter()
    .map(|(row, body)| (row, format!("{DECLS}fn main() {{\n{body}\n}}\n"), vec![]))
    .collect();
    error_rows(&rows);
}

#[test]
fn mask_place_for_open_assoc_should_scale_linearly_on_compound_caller_param_owner() {
    let steps = |k: usize| {
        let tparams: Vec<String> = (0..k).map(|i| format!("T{i}")).collect();
        let mut place = String::from("U");
        let mut expr = String::from("Two(_a: c, _b: get_item(b))");
        for i in (0..k).rev() {
            place = format!("P<T{i}, {place}>");
            expr = format!("P(_a: {i}, _b: {expr})");
        }
        let src = format!(
            "interface Has {{ type Item }}\n\
             struct BStr: Has {{ type Item = string }}\n\
             struct Two<X, Y> {{ _a: X; _b: Y }}\n\
             struct P<A, B> {{ _a: A; _b: B }}\n\
             struct Box<U> {{\n\
                 fn take<{}>(self, _x: {place}) {{}}\n\
             }}\n\
             fn get_item<T: Has>(_a: T?) -> T.Item? {{ None }}\n\
             fn caller<C>(c: C) {{\n\
                 let b = None\n\
                 Box<Two<C, string?>>().take({expr})\n\
                 let _k: BStr? = b\n\
             }}\n\
             fn main() {{ caller(1) }}\n",
            tparams.join(", "),
        );
        MASK_PLACE_ASSOC_STEPS.set(0);
        clean(&src);
        MASK_PLACE_ASSOC_STEPS.get()
    };
    assert!(
        steps(4) > 0,
        "MASK_PLACE_ASSOC_STEPS should count compound owner masking walks"
    );
    // Base 4 checks k = 4, 8, 12, 32, 64, exposing quadratic per-parameter re-masking cleanly.
    assert_near_linear_at(4, steps);
}

#[test]
fn open_owner_and_compound_split_invalid_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
struct P<A, B> { _a: A; _b: B }
struct Box<U> {
    fn f<W, V>(self, _w: Two<W, U>, _x: Two<V, U>) {}
    fn g<A, B>(self, _x: P<A, P<B, U>>, _a: A, _b: B) {}
}
struct Wrap<U> {
    _u: U
    fn f<W, V>(self, _w: Two<W, U>, _x: Two<V, U>) {}
}
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn mk_box<U>() -> Box<U> { Box<U>() }
fn take_mut<U, W, V>(mut m: U, _w: Two<W, U>, _x: Two<V, U>) { m = m }
";
    let base_line = DECLS.lines().count() + 1;
    let err_rows: Vec<ErrorRow<'_>> = [
        (
            "bare_open_owner_invalid_bint, unchanged",
            "    let bx = mk_box()\n    let b = None\n    bx.f(Two(_a: 1, _b: Some(\"ok\")), Two(_a: true, _b: get_item(b)))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 38))],
        ),
        (
            "compound_open_owner_invalid_bint, unchanged",
            "    let bx = Wrap(_u: Two(_a: None, _b: \"hi\"))\n    let b = None\n    bx.f(Two(_a: 1, _b: Two(_a: Some(\"ok\"), _b: \"hi\")), Two(_a: true, _b: Two(_a: get_item(b), _b: \"hi\")))\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 57))],
        ),
        (
            "open_mut_param_invalid_bint, unchanged",
            "    let mut m = None\n    let b = None\n    take_mut(mut m, Two(_a: 1, _b: Some(\"ok\")), Two(_a: true, _b: get_item(b)))\n    let _um = m\n    let _k: BInt? = b",
            vec![(Code::Mismatch, (base_line + 3, 49))],
        ),
    ]
    .into_iter()
    .map(|(name, body, wanted)| (name, format!("{DECLS}fn main() {{\n{body}\n}}\n"), wanted))
    .collect();
    error_rows(&err_rows);

    let unsplit_conflict = format!(
        "{DECLS}\
fn caller_unsplit<C>(c: C) {{\n\
    let b = None\n\
    Box<Two<C, string?>>().g(P(_a: 1, _b: P(_a: true, _b: Two(_a: c, _b: get_item(b)))), \"bad\", true)\n\
    let _k: BStr? = b\n\
}}\n\
fn main() {{ caller_unsplit(1) }}\n"
    );
    codes_row(
        "compound_caller_param_unsplit_conflict, unchanged",
        &unsplit_conflict,
        &[(Code::Mismatch, (base_line + 2, 24))],
    );
}

#[test]
fn nested_join_open_assoc_rigid_caller_assoc_should_check_clean() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take_rigid<T: Has, V>(_x: T, _t: Two<V, T.Item?>) {}
fn take_rigid_raw<T: Has, V>(_x: T, _t: Two<V, T.Item>) {}
";
    let rows: Vec<ErrorRow<'_>> = [
        (
            "rigid_caller_optional_assoc_valid_t",
            "fn caller<T: Has>(x: T, item: T.Item?) {\n\
                 let b = None\n\
                 take_rigid(x, if true { Two(_a: true, _b: get_item(b)) } else { Two(_a: false, _b: item) })\n\
                 let _k: T? = b\n\
             }\n\
             fn main() { caller(BStr(), Some(\"ok\")) }\n",
        ),
        (
            "rigid_caller_raw_assoc_valid_t",
            "fn caller<T: Has>(x: T, item: T.Item) {\n\
                 let b = None\n\
                 take_rigid_raw(x, if true { Two(_a: true, _b: get_raw_item(b)) } else { Two(_a: false, _b: item) })\n\
                 let _k: T? = b\n\
             }\n\
             fn main() { caller(BStr(), \"ok\") }\n",
        ),
    ]
    .into_iter()
    .map(|(row, body)| (row, format!("{DECLS}{body}"), vec![]))
    .collect();
    error_rows(&rows);
}

#[test]
fn nested_join_open_assoc_acquired_in_join_order_should_check_clean() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn f<T: Has, W, V>(_a: T?, _w1: W, _w2: W, _t: Two<V, T.Item?>) {}
fn f_arr<T: Has, W, V>(_a: T?, _w1: W, _w2: W, _t: [Two<V, T.Item?>]) {}
";
    let rows: Vec<ErrorRow<'_>> = [
        (
            "join_order_open_assoc_if_valid_bstr",
            "    let a: BStr? = None\n    let x = None\n    let b = None\n    f(a, get_item(b), x, if true { Two(_a: true, _b: x) } else { Two(_a: false, _b: \"s\") })\n    let _k: BStr? = b",
        ),
        (
            "join_order_open_assoc_array_valid_bstr",
            "    let a: BStr? = None\n    let x = None\n    let b = None\n    f_arr(a, get_item(b), x, [Two(_a: true, _b: x), Two(_a: false, _b: \"s\")])\n    let _k: BStr? = b",
        ),
    ]
    .into_iter()
    .map(|(row, body)| (row, format!("{DECLS}fn main() {{\n{body}\n}}\n"), vec![]))
    .collect();
    error_rows(&rows);
}

#[test]
fn nested_join_rigid_and_join_order_invalid_controls_should_stay_unchanged() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn get_raw_item<T: Has>(_a: T?) -> T.Item { panic(\"x\") }
fn take_rigid<T: Has, V>(_x: T, _t: Two<V, T.Item?>) {}
fn take_rigid_raw<T: Has, V>(_x: T, _t: Two<V, T.Item>) {}
fn f<T: Has, W, V>(_a: T?, _w1: W, _w2: W, _t: Two<V, T.Item?>) {}
fn f_arr<T: Has, W, V>(_a: T?, _w1: W, _w2: W, _t: [Two<V, T.Item?>]) {}
";
    let base_line = DECLS.lines().count() + 1;
    let err_rows: [ErrorRow<'_>; 4] = [
        (
            "rigid_caller_optional_assoc_invalid_bint, unchanged",
            format!(
                "{DECLS}\
fn caller<T: Has>(x: T, item: T.Item?) {{\n\
    let b = None\n\
    take_rigid(x, if true {{ Two(_a: true, _b: get_item(b)) }} else {{ Two(_a: false, _b: item) }})\n\
    let _k: BInt? = b\n\
}}\n\
fn main() {{ caller(BStr(), Some(\"ok\")) }}\n"
            ),
            vec![(Code::Mismatch, (base_line + 2, 25))],
        ),
        (
            "rigid_caller_raw_assoc_invalid_bint, unchanged",
            format!(
                "{DECLS}\
fn caller<T: Has>(x: T, item: T.Item) {{\n\
    let b = None\n\
    take_rigid_raw(x, if true {{ Two(_a: true, _b: get_raw_item(b)) }} else {{ Two(_a: false, _b: item) }})\n\
    let _k: BInt? = b\n\
}}\n\
fn main() {{ caller(BStr(), \"ok\") }}\n"
            ),
            vec![(Code::Mismatch, (base_line + 2, 29))],
        ),
        (
            "join_order_open_assoc_if_invalid_bint, unchanged",
            format!(
                "{DECLS}\
fn main() {{\n\
    let a: BStr? = None\n\
    let x = None\n\
    let b = None\n\
    f(a, get_item(b), x, if true {{ Two(_a: true, _b: x) }} else {{ Two(_a: false, _b: \"s\") }})\n\
    let _k: BInt? = b\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base_line + 4, 32))],
        ),
        (
            "join_order_open_assoc_array_invalid_bint, unchanged",
            format!(
                "{DECLS}\
fn main() {{\n\
    let a: BStr? = None\n\
    let x = None\n\
    let b = None\n\
    f_arr(a, get_item(b), x, [Two(_a: true, _b: x), Two(_a: false, _b: \"s\")])\n\
    let _k: BInt? = b\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base_line + 4, 27))],
        ),
    ];
    error_rows(&err_rows);
}

/// GIVEN an unsplit nested place with an open associated type in a plain call or owner method
/// WHEN the call has `k` decided parameters across plain, concrete-owner, and caller-param shapes
/// THEN `MASK_PLACE_ASSOC_STEPS` scales linearly in `k` for each shape
#[test]
fn mask_place_for_open_assoc_should_scale_linearly_on_unsplit_nested_places() {
    const HEAD: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct P<A, B> { _a: A; _b: B }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
";
    let build_nested = |k: usize, leaf_ty: &str| {
        let tparams: Vec<String> = (0..k).map(|i| format!("T{i}")).collect();
        let mut place = String::from(leaf_ty);
        let mut expr = String::from("get_item(b)");
        for i in (0..k).rev() {
            place = format!("P<T{i}, {place}>");
            expr = format!("P(_a: true, _b: {expr})");
        }
        (tparams.join(", "), place, expr)
    };
    let measure = |src: &str| {
        MASK_PLACE_ASSOC_STEPS.set(0);
        clean(src);
        MASK_PLACE_ASSOC_STEPS.get()
    };

    // An optional outer parameter wraps in one step, so `split[i]` stays `false` across joins.
    let plain = |k: usize| {
        let (tparams, place, expr) = build_nested(k, "string?");
        let src = format!(
            "{HEAD}\
             fn take<{tparams}>(_x: {place}?) -> i64 {{ 0 }}\n\
             fn main() {{ let b = None; let _arr = [take({expr})]; let _k: BStr? = b }}\n",
        );
        measure(&src)
    };
    let concrete_owner = |k: usize| {
        let (tparams, place, expr) = build_nested(k, "U");
        let src = format!(
            "{HEAD}\
             struct Box<U> {{ fn take<{tparams}>(self, _x: {place}?) -> i64 {{ 0 }} }}\n\
             fn main() {{ let b = None; let _arr = [Box<string?>().take({expr})]; let _k: BStr? = b }}\n",
        );
        measure(&src)
    };
    let caller_param_owner = |k: usize| {
        let (tparams, place, expr) = build_nested(k, "string?");
        let src = format!(
            "{HEAD}\
             struct Box<U> {{ fn take<{tparams}>(self, _x: P<U, {place}>?) -> i64 {{ 0 }} }}\n\
             fn caller<C>(c: C) {{ let b = None; let _arr = [Box<C>().take(P(_a: c, _b: {expr}))]; let _k: BStr? = b }}\n\
             fn main() {{ caller(1) }}\n",
        );
        measure(&src)
    };
    // Leaves `masked_params[i]` as `None` with `pre_masked[i] == true` so the `valued` guard runs.
    let unmasked_param_leaf = |k: usize| {
        let (tparams, place, expr) = build_nested(k, "V");
        let src = format!(
            "{HEAD}\
             fn take<{tparams}, V>(_x: {place}?) -> i64 {{ 0 }}\n\
             fn main() {{ let b = None; let _arr = [take({expr})]; let _k: BStr? = b }}\n",
        );
        measure(&src)
    };

    assert!(plain(4) > 0, "plain unsplit masking should tick");
    assert!(
        concrete_owner(4) > 0,
        "concrete owner unsplit masking should tick"
    );
    assert!(
        caller_param_owner(4) > 0,
        "caller param owner unsplit masking should tick"
    );
    assert!(
        unmasked_param_leaf(4) > 0,
        "unmasked param leaf masking should tick"
    );
    assert_near_linear_for_at("plain unsplit: ", 4, plain);
    assert_near_linear_for_at("concrete owner unsplit: ", 4, concrete_owner);
    assert_near_linear_for_at("caller param owner unsplit: ", 4, caller_param_owner);
    assert_near_linear_for_at("unmasked param leaf: ", 4, unmasked_param_leaf);
}

/// GIVEN a generic method on `Box<U>` called on `Box<C>()` inside `fn caller<C>()`
/// WHEN the argument puts an integer where the owner parameter `U = C` sits
/// THEN the misfit check keeps `C` and reports E0032 on the integer field
#[test]
fn owner_param_misfit_check_should_preserve_caller_type_parameter() {
    let src = "\
struct Two<X, Y> { _a: X; _b: Y }
struct Box<U> {
    fn f<V>(self, _x: Two<U, V>) {}
}
fn caller<C>() {
    Box<C>().f(Two(_a: 1, _b: true))
}
fn main() { caller<string>() }
";
    codes(src, &[(Code::Mismatch, (6, 24))]);
}

/// GIVEN a compound caller-parameter owner `Box<Two<C, string?>>` with an un-pre-masked split call
/// WHEN the deferred open associated type binds to `BInt?` instead of `BStr?`
/// THEN the split member stays tied and reports one E0032
#[test]
fn non_pre_masked_split_should_keep_open_assoc_tied_for_compound_owner() {
    let src = "\
interface Has { type Item }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
struct P<A, B> { _a: A; _b: B }
struct Box<U> {
    fn take<A, B>(self, _x: P<A, P<B, U>>) {}
}
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn caller<C>(c: C) {
    let b = None
    Box<Two<C, string?>>().take(P(_a: 0, _b: P(_a: 1, _b: Two(_a: c, _b: get_item(b)))))
    let _k: BInt? = b
}
fn main() { caller(1) }
";
    codes(src, &[(Code::Mismatch, (11, 33))]);
}

/// GIVEN an open owner `Box<U>` with a multi-member join and a nested `if` holding an open assoc
/// WHEN the open associated type resolves to `BStr?` or `BInt?`
/// THEN `BStr?` checks clean and `BInt?` reports one E0032 on the `if`
#[test]
fn non_pre_masked_multi_member_join_should_mask_open_assoc_place() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct BInt: Has { type Item = i64 }
struct Two<X, Y> { _a: X; _b: Y }
struct Box<U> {
    fn f<W, V>(self, _w: Two<W, U>, _v: V, _x: Two<V, U>) {}
}
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn mk_box<U>() -> Box<U> { Box<U>() }
";
    let base_line = DECLS.lines().count() + 1;
    let rows: [ErrorRow<'_>; 2] = [
        (
            "valid_bstr",
            format!(
                "{DECLS}\
fn main() {{\n\
    let bx = mk_box()\n\
    let b = None\n\
    bx.f(Two(_a: 1, _b: Some(\"ok\")), None, if true {{ Two(_a: 2, _b: get_item(b)) }} else {{ Two(_a: 3, _b: None) }})\n\
    let _k: BStr? = b\n\
}}\n"
            ),
            vec![],
        ),
        (
            "invalid_bint",
            format!(
                "{DECLS}\
fn main() {{\n\
    let bx = mk_box()\n\
    let b = None\n\
    bx.f(Two(_a: 1, _b: Some(\"ok\")), None, if true {{ Two(_a: 2, _b: get_item(b)) }} else {{ Two(_a: 3, _b: None) }})\n\
    let _k: BInt? = b\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base_line + 3, 40))],
        ),
    ];
    error_rows(&rows);
}

/// GIVEN expressions that wrap a context-picked method inside array fill, negation, `+`, and `??`
/// WHEN each expression is passed to a generic call
/// THEN `member_walk` defers each expression as a late argument instead of joining it early
#[test]
fn member_walk_should_defer_operator_arguments_with_context_picked_methods() {
    const DECLS: &str = "\
interface I1 { fn pick(self) -> i64 }
interface I2 { fn pick(self) -> string }
struct P {}
extend P: I1 { fn pick(self) -> i64 { 1 } }
extend P: I2 { fn pick(self) -> string { \"s\" } }
fn id<T>(x: T) -> T { x }
fn f(x: i64) -> i64 { x }
fn pair<T>(_a: T, _b: T) {}
";
    let base_line = DECLS.lines().count() + 1;
    let clean_fill = format!(
        "{DECLS}\
fn main() {{\n\
    let p = P()\n\
    let _a: [i64] = id([p.pick(); 2])\n\
}}\n"
    );
    clean_row("array_fill_picks_by_context", &clean_fill);

    // Late checking against `u8` reports E0032 on the second argument, not a join conflict.
    let rows: Vec<ErrorRow<'_>> = [
        ("unary_neg", "pair(u, -f(p.pick()))"),
        ("binary_lhs", "pair(u, f(p.pick()) + 1)"),
        ("binary_rhs", "pair(u, 1 + f(p.pick()))"),
        ("coalesce_rhs", "pair(u, o ?? f(p.pick()))"),
    ]
    .into_iter()
    .map(|(name, stmt)| {
        let src = format!(
            "{DECLS}\
fn main() {{\n\
    let p = P()\n\
    let u: u8 = 1\n\
    let o: i64? = None\n\
    {stmt}\n\
}}\n"
        );
        (name, src, vec![(Code::Mismatch, (base_line + 4, 9))])
    })
    .collect();
    error_rows(&rows);
}

/// GIVEN a concrete struct subterm `Two<bool, string?>` aligned with `Two<i64, T.Item?>`
/// WHEN `mask_place_for_open_assoc` masks only the direct open associated type leaf
/// THEN the concrete `bool` field stays unmasked and reports E0032 immediately
#[test]
fn mask_place_for_open_assoc_should_keep_concrete_siblings_around_nested_assoc() {
    const DECLS: &str = "\
interface Has { type Item }
struct BStr: Has { type Item = string }
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(_a: T?) -> T.Item? { None }
fn take_nested<V>(_t: Two<V, Two<bool, string?>>) {}
";
    let base_line = DECLS.lines().count() + 1;
    let rows: [ErrorRow<'_>; 2] = [
        (
            "constrained_bstr",
            format!(
                "{DECLS}\
fn main() {{\n\
    let b = None\n\
    take_nested(Two(_a: 1, _b: Two(_a: 123, _b: get_item(b))))\n\
    let _k: BStr? = b\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base_line + 2, 13))],
        ),
        (
            "unconstrained_b_still_reports_mismatch",
            format!(
                "{DECLS}\
fn main() {{\n\
    let b = None\n\
    take_nested(Two(_a: 1, _b: Two(_a: 123, _b: get_item(b))))\n\
}}\n"
            ),
            vec![
                (Code::Mismatch, (base_line + 2, 13)),
                (Code::CannotInfer, (base_line + 2, 13)),
            ],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn one_part_unsettled_nested_join_should_report_mismatch_not_cannot_infer() {
    const DECLS: &str = "\
struct Two<X, Y> { _a: X; _b: Y }
fn take<V, W>(_t: Two<V, Two<W, string?>>) {}
fn take1<V>(_t: Two<V, string?>) {}
";
    let line = DECLS.lines().count() + 3;
    let rows: Vec<ErrorRow<'_>> = [
        (
            "mixed_some_then_plain",
            "take(if c { Two(_a: true, _b: Two(_a: 1, _b: Some(\"t\"))) } else { Two(_a: false, _b: Two(_a: 2, _b: \"s\")) })",
            vec![(Code::Mismatch, (line, 71))],
        ),
        (
            "mixed_plain_then_some",
            "take(if c { Two(_a: false, _b: Two(_a: 2, _b: \"s\")) } else { Two(_a: true, _b: Two(_a: 1, _b: Some(\"t\"))) })",
            vec![(Code::Mismatch, (line, 17))],
        ),
        (
            "both_plain_strings",
            "take(if c { Two(_a: true, _b: Two(_a: 1, _b: \"s\")) } else { Two(_a: false, _b: Two(_a: 2, _b: \"t\")) })",
            vec![(Code::Mismatch, (line, 10))],
        ),
        (
            "concrete_wrong_ints",
            "take(if c { Two(_a: true, _b: Two(_a: 1, _b: 10)) } else { Two(_a: false, _b: Two(_a: 2, _b: 20)) })",
            vec![(Code::Mismatch, (line, 10))],
        ),
        (
            "distinct_wrong_leaves",
            "take(if c { Two(_a: true, _b: Two(_a: 1, _b: \"s\")) } else { Two(_a: false, _b: Two(_a: 2, _b: 20)) })",
            vec![(Code::Mismatch, (line, 17)), (Code::Mismatch, (line, 65))],
        ),
        (
            "match_mixed_some_and_plain",
            "take(match c { true => Two(_a: true, _b: Two(_a: 1, _b: Some(\"t\"))); false => Two(_a: false, _b: Two(_a: 2, _b: \"s\")) })",
            vec![(Code::Mismatch, (line, 83))],
        ),
        (
            "loop_mixed_some_and_plain",
            "take(loop { if c { break Two(_a: true, _b: Two(_a: 1, _b: Some(\"t\"))) }; break Two(_a: false, _b: Two(_a: 2, _b: \"s\")) })",
            vec![(Code::Mismatch, (line, 84))],
        ),
        (
            "one_param_concrete_wrong",
            "take1(if c { Two(_a: true, _b: 10) } else { Two(_a: false, _b: 20) })",
            vec![(Code::Mismatch, (line, 11))],
        ),
    ]
    .into_iter()
    .map(|(name, stmt, expected)| {
        (
            name,
            format!("{DECLS}fn main() {{\n    let c = [1].len() == 1\n    {stmt}\n}}\n"),
            expected,
        )
    })
    .collect();
    error_rows(&rows);
}

#[test]
fn one_part_unsettled_sibling_nested_join_should_settle() {
    let cases = [
        (
            "sibling_nested_join_at_optional",
            "\
struct Two<X, Y> { _a: X; _b: Y }
fn take_opt<U, V>(_x: U?, _y: [Two<U, V>]) {}
fn main() {
    let c = [1].len() == 1
    take_opt(if c { 1 } else { 2 }, [Two(_a: 3, _b: 1), Two(_a: 3, _b: None)])
}
",
        ),
        (
            "sibling_optional_value",
            "\
struct Two<X, Y> { _a: X; _b: Y }
fn take_opt<U, V>(_x: U?, _y: [Two<U, V>]) {}
fn main() {
    let a: i64 = 1
    take_opt(a, [Two(_a: 2, _b: 1), Two(_a: 2, _b: None)])
}
",
        ),
    ];
    for (row, src) in cases {
        let (program, ds) = checked(src);
        assert!(errors(src, &ds).is_empty(), "row `{row}`: {ds:?}");
        let program = program.expect("clean program should produce TIR");
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function should exist");
        let mut exprs = Vec::new();
        main.body.exprs(&mut exprs);
        let first_arg = exprs.into_iter().find_map(|expr| match &expr.kind {
            tir::ExprKind::Call { func, args, .. }
                if program.functions[func.0].name == "take_opt" =>
            {
                args.first()
            }
            _ => None,
        });
        assert_eq!(
            first_arg.map(|e| e.ty),
            Some(Type::optional(Type::I64)),
            "row `{row}`: first argument should wrap to i64?"
        );
    }
}

#[test]
fn one_part_array_form_should_stay_clean() {
    let src = "\
struct Two<X, Y> { _a: X; _b: Y }
fn take_arr<V, W>(_t: [Two<V, Two<W, string?>>]) {}
fn main() {
    let c = [1].len() == 1
    take_arr([if c { Two(_a: true, _b: Two(_a: 1, _b: Some(\"t\"))) } else { Two(_a: false, _b: Two(_a: 2, _b: \"s\")) }])
}
";
    clean_row("array_form_mixed_optional, unchanged", src);
}

#[test]
fn one_part_unsettled_split_arg_should_link_across_later_joins() {
    const BASE: &str = "struct Two<A, B> { a: A; _b: B }\n\
fn f<U, V>(x: Two<U, V>, _y: [Two<U, V>], _z: U) -> Two<U, V> { x }\n";
    const WITH_C: &str = "struct Two<A, B> { a: A; _b: B }\n\
struct C {}\nextend C { fn mk<A, B>(self, a: A, b: B) -> Two<A, B> { Two(a: a, _b: b) } }\n\
fn f<U, V>(x: Two<U, V>, _y: [Two<U, V>], _z: U) -> Two<U, V> { x }\n";
    let mut red = Vec::new();
    let invalid_rows = [
        (
            "if_branch_conflicting_push",
            BASE,
            "let c = [1].len() == 1\n    ",
            "[if c { Two(a: [3], _b: 4) } else { Two(a: [3], _b: None) }]",
            9,
        ),
        (
            "method_call_conflicting_push",
            WITH_C,
            "",
            "[C().mk([3], 4), C().mk([3], None)]",
            10,
        ),
        (
            "plain_array_conflicting_push",
            BASE,
            "",
            "[Two(a: [3], _b: 4), Two(a: [3], _b: None)]",
            8,
        ),
    ];
    for (name, decls, cond, arr, line) in invalid_rows {
        let src = format!(
            "{decls}fn main() {{\n    {cond}let mut a = []\n    let x = Two(a: a, _b: Some(2))\n    let u: [u8] = [7]\n    let r = f(x, {arr}, u)\n    a.push(\"hello world\")\n    let _k: [string] = a\n    print(r.a)\n}}\n"
        );
        let (_, ds) = checked(&src);
        let found = errors(&src, &ds);
        let wanted = vec![(Code::Mismatch, (line, 12))];
        if found != wanted {
            red.push(format!("row `{name}`: found {found:?}, wanted {wanted:?}"));
        }
    }
    let valid_cases = [
        (
            "valid_open_empty_array",
            "Some(2)",
            "4",
            [Type::array(Type::U8), Type::optional(Type::I64)],
        ),
        (
            "shared_open_local_across_params",
            "Some(a)",
            "[1]",
            [Type::array(Type::U8), Type::optional(Type::array(Type::U8))],
        ),
    ];
    for (row, b_init, b_elem, expected_types) in valid_cases {
        let src = format!(
            "{BASE}fn main() {{\n    let c = [1].len() == 1\n    let a = []\n    let x = Two(a: a, _b: {b_init})\n    let u: [u8] = [7]\n    let r = f(x, [if c {{ Two(a: [3], _b: {b_elem}) }} else {{ Two(a: [3], _b: None) }}], u)\n    print(r.a)\n}}\n"
        );
        let (program, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted clean"));
            continue;
        }
        let Some(program) = program else {
            red.push(format!("row `{row}`: missing TIR"));
            continue;
        };
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function should exist");
        let mut exprs = Vec::new();
        main.body.exprs(&mut exprs);
        let call = exprs.into_iter().find_map(|expr| match &expr.kind {
            tir::ExprKind::Call {
                func, types, args, ..
            } if program.functions[func.0].name == "f" => Some((expr.ty, types, args)),
            _ => None,
        });
        let Some((call_ty, types, args)) = call else {
            red.push(format!("row `{row}`: missing call to f"));
            continue;
        };
        if types.get() != expected_types || args.first().map(|e| e.ty) != Some(call_ty) {
            red.push(format!(
                "row `{row}`: got types {:?}, arg0 {:?}, call_ty {call_ty:?}",
                types.get(),
                args.first().map(|e| e.ty),
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn one_part_unsettled_open_assoc_optional_arg_should_wrap_before_deferring() {
    const COMMON: &str = "\
interface Has {
    type Item
    fn item(self) -> Self.Item
}
struct BInt: Has {
    type Item = i64
    fn item(self) -> i64 { 42 }
}
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(a: T?) -> T.Item {
    if let Some(v) = a { v.item() } else { panic(\"none\") }
}
fn take_opt<U, V>(x: U?, _y: [Two<U, V>]) -> U? { x }
";
    const C_DECL: &str = "\
struct C {}
extend C {
    fn mk<A, B>(self, a: A, b: B) -> Two<A, B> { Two(_a: a, _b: b) }
}
";
    let cases = [
        (
            "if_branch_direct_open_assoc",
            "",
            "get_item(b)",
            "[if c { Two(_a: get_item(b), _b: 1) } else { Two(_a: get_item(b), _b: None) }]",
        ),
        (
            "method_call_direct_open_assoc",
            C_DECL,
            "get_item(b)",
            "[C().mk(get_item(b), 1), C().mk(get_item(b), None)]",
        ),
        (
            "plain_array_direct_open_assoc",
            "",
            "get_item(b)",
            "[Two(_a: get_item(b), _b: 1), Two(_a: get_item(b), _b: None)]",
        ),
        (
            "if_branch_nested_if_open_assoc",
            "",
            "if c { get_item(b) } else { get_item(b) }",
            "[if c { Two(_a: get_item(b), _b: 1) } else { Two(_a: get_item(b), _b: None) }]",
        ),
    ];
    let mut red = Vec::new();
    for (row, extra, arg0, arg1) in cases {
        let src = format!(
            "{COMMON}{extra}fn main() {{\n    let mut b = None\n    let c = [1].len() == 0\n    if c {{\n        let r = take_opt({arg0}, {arg1})\n        if let Some(v) = r {{ print(v) }}\n    }}\n    b = Some(BInt())\n    let _k: BInt? = b\n}}\n"
        );
        let (program, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted clean"));
            continue;
        }
        let Some(program) = program else {
            red.push(format!("row `{row}`: missing TIR"));
            continue;
        };
        let main = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function should exist");
        let mut exprs = Vec::new();
        main.body.exprs(&mut exprs);
        let first_arg = exprs.into_iter().find_map(|expr| match &expr.kind {
            tir::ExprKind::Call { func, args, .. }
                if program.functions[func.0].name == "take_opt" =>
            {
                args.first()
            }
            _ => None,
        });
        if first_arg.map(|e| e.ty) != Some(Type::optional(Type::I64)) {
            red.push(format!(
                "row `{row}`: first arg {:?}, wanted i64?",
                first_arg.map(|e| e.ty)
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn one_part_unsettled_distinct_open_assoc_should_defer_unchanged() {
    const COMMON: &str = "\
interface Has {
    type Item
    fn item(self) -> Self.Item
}
struct BInt: Has {
    type Item = i64
    fn item(self) -> i64 { 42 }
}
struct BInt2: Has {
    type Item = i64
    fn item(self) -> i64 { 7 }
}
struct BStr: Has {
    type Item = string
    fn item(self) -> string { \"hi\" }
}
struct Two<X, Y> { _a: X; _b: Y }
fn get_item<T: Has>(a: T?) -> T.Item {
    if let Some(v) = a { v.item() } else { panic(\"none\") }
}
fn take_opt<U, V>(x: U?, _y: [Two<U, V>]) -> U? { x }
fn take_assoc<T: Has, U, V>(_t: T?, _x: Two<T.Item, U>, _y: [Two<U, V>]) {}
";
    let base_line = COMMON.lines().count() + 1;
    let error_cases: [ErrorRow<'_>; 2] = [
        (
            "distinct_open_assoc_direct_mismatch, unchanged",
            format!(
                "{COMMON}\
fn main() {{
    let mut b1 = None
    let mut b2 = None
    let c = [1].len() == 0
    if c {{
        let r = take_opt(get_item(b2), [if c {{ Two(_a: get_item(b1), _b: 1) }} else {{ Two(_a: get_item(b1), _b: None) }}])
        if let Some(v) = r {{ print(v) }}
    }}
    b1 = Some(BInt())
    b2 = Some(BStr())
    let _k1: BInt? = b1
    let _k2: BStr? = b2
}}
"
            ),
            vec![(Code::Mismatch, (base_line + 5, 17))],
        ),
        (
            "distinct_open_assoc_deferred_mismatch, unchanged",
            format!(
                "{COMMON}\
fn main() {{
    let mut b1 = None
    let mut b2 = None
    let c = [1].len() == 0
    if c {{
        take_assoc(b1, Two(_a: get_item(b2), _b: 1), [if c {{ Two(_a: 1, _b: 1) }} else {{ Two(_a: 1, _b: None) }}])
    }}
    b1 = Some(BInt())
    b2 = Some(BStr())
    let _k1: BInt? = b1
    let _k2: BStr? = b2
}}
"
            ),
            vec![(Code::Mismatch, (base_line + 5, 24))],
        ),
    ];
    error_rows(&error_cases);

    let clean_deferred = format!(
        "{COMMON}\
fn main() {{
    let mut b1 = None
    let mut b2 = None
    let c = [1].len() == 0
    if c {{
        take_assoc(b1, Two(_a: get_item(b2), _b: 1), [if c {{ Two(_a: 1, _b: 1) }} else {{ Two(_a: 1, _b: None) }}])
    }}
    b1 = Some(BInt())
    b2 = Some(BInt2())
    let _k1: BInt? = b1
    let _k2: BInt2? = b2
}}
"
    );
    clean_row(
        "distinct_open_assoc_deferred_matching_item, unchanged",
        &clean_deferred,
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred arithmetic cases for open local associated types"
)]
fn open_assoc_arithmetic_should_defer_until_locals_settle() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
extend Clash<i64?>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct U8Clash<T> { v: T }
extend U8Clash<i64>: Source { type Item = string; fn get(self) -> string { \"no\" } }
extend U8Clash<u8>: Source { type Item = u8; fn get(self) -> u8 { 10 } }
struct F64Clash<T> { v: T }
extend F64Clash<i64>: Source { type Item = string; fn get(self) -> string { \"no\" } }
extend F64Clash<u8>: Source { type Item = f64; fn get(self) -> f64 { 1.5 } }
struct F64Def<T> { v: T }
extend F64Def<i64>: Source { type Item = f64; fn get(self) -> f64 { 1.5 } }
extend F64Def<u8>: Source { type Item = string; fn get(self) -> string { \"no\" } }
struct CharClash<T> { v: T }
extend CharClash<i64>: Source { type Item = i64; fn get(self) -> i64 { 1 } }
extend CharClash<u8>: Source { type Item = char; fn get(self) -> char { 'a' } }
struct Box<T> { f: T }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn side(s: string) -> string { print(s); s }
fn mk<T>() -> T { panic(\"mk\") }
fn id<T>(x: T) -> T { x }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "primary_repro_sub",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "reversed_operands_sub",
            main_src(
                "    let n = 5\n    let r = 1 - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "add_with_literal_settled",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) + 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "mul_with_literal_settled",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) * 2\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "div_with_literal_settled",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) / 2\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "rem_with_literal_settled",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) % 5\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "u8_item_sub_literal",
            main_src(
                "    let n = 5\n    let r = get(U8Clash(v: n)) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "u8_item_reversed_sub",
            main_src(
                "    let n = 5\n    let r = 20 - get(U8Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "u8_item_literal_overflow",
            main_src(
                "    let n = 5\n    let r = get(U8Clash(v: n)) - 256\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::IntegerDoesNotFit, (base + 2, 34))],
        ),
        (
            "u8_item_open_local_overflow",
            main_src(
                "    let n = 5\n    let a = 256\n    let r = get(U8Clash(v: n)) - a\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::IntegerDoesNotFit, (base + 2, 13))],
        ),
        (
            "u8_item_compound_overflow",
            main_src(
                "    let n = 5\n    let mut r = get(U8Clash(v: n))\n    r += 256\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::IntegerDoesNotFit, (base + 3, 10))],
        ),
        (
            "f64_item_settled_sub_int",
            main_src(
                "    let n = 5\n    let r = get(F64Clash(v: n)) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "f64_item_settled_int_sub",
            main_src(
                "    let n = 5\n    let r = 1 - get(F64Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "f64_item_settled_float_sub",
            main_src(
                "    let n = 5\n    let r = 1.5 - get(F64Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "f64_item_defaulted_via_final_kahn",
            main_src(
                "    let n = 5\n    let r1 = get(F64Def(v: n)) - 1\n    let r2 = 1 - get(F64Def(v: n))\n    print(r1)\n    print(r2)",
            ),
            vec![],
        ),
        (
            "f64_item_inexact_literal",
            main_src(
                "    let n = 5\n    let r = get(F64Clash(v: n)) - 9007199254740993\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::NotExactlyF64, (base + 2, 35))],
        ),
        (
            "i64_item_with_float_literal",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - 1.5\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 30))],
        ),
        (
            "string_default_add_rhs",
            main_src("    let n = 5\n    let r = get(Clash(v: n)) + \"!\"\n    print(r)"),
            vec![],
        ),
        (
            "string_default_add_lhs",
            main_src("    let n = 5\n    let r = \"!\" + get(Clash(v: n))\n    print(r)"),
            vec![],
        ),
        (
            "string_default_chained_add",
            main_src("    let n = 5\n    let r = (get(Clash(v: n)) + \"a\") + \"b\"\n    print(r)"),
            vec![],
        ),
        (
            "string_default_side_effect_add",
            main_src("    let n = 5\n    let r = get(Clash(v: n)) + side(\"!\")\n    print(r)"),
            vec![],
        ),
        (
            "same_assoc_both_sides_settled",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "same_assoc_both_sides_defaulted_single_error",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - get(Clash(v: n))\n    print(r)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "two_distinct_locals_numeric",
            main_src(
                "    let n = 5\n    let m = 6\n    let r = get(Clash(v: n)) - get(Clash(v: m))\n    let x: u8 = n\n    let y: u8 = m\n    print(r)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "two_distinct_locals_string_add",
            main_src(
                "    let n = 5\n    let m = 6\n    let r = get(Clash(v: n)) + get(Clash(v: m))\n    print(r)",
            ),
            vec![],
        ),
        (
            "two_distinct_locals_second_defaults_string",
            main_src(
                "    let n = 5\n    let m = 6\n    let r = get(Clash(v: n)) - get(Clash(v: m))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 32))],
        ),
        (
            "defaulted_string_add_int",
            main_src("    let n = 5\n    let r = get(Clash(v: n)) + 1\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 32))],
        ),
        (
            "defaulted_int_add_string",
            main_src("    let n = 5\n    let r = 1 + get(Clash(v: n))\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "settled_u8_i64_mismatch",
            main_src(
                "    let n = 5\n    let a: u8 = 1\n    let r = get(Clash(v: n)) - a\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 30))],
        ),
        (
            "settled_compound_mismatch",
            main_src(
                "    let n = 5\n    let mut r = get(Clash(v: n))\n    let a: u8 = 1\n    r -= a\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 4, 7))],
        ),
        (
            "settled_char_arithmetic",
            main_src(
                "    let n = 5\n    let r = get(CharClash(v: n)) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::ArithmeticOnChar, (base + 2, 34))],
        ),
        (
            "generic_fn_positive_default_i64",
            format!(
                "{COMMON}\
struct GenClash<T, P> {{ v: T; p: P }}\n\
extend<P> GenClash<i64, P>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<P> GenClash<u8, P>: Source {{ type Item = P; fn get(self) -> P {{ self.p }} }}\n\
fn f<P>(p: P) {{\n\
    let n = 5\n\
    let r = get(GenClash(v: n, p: p)) - 1\n\
    print(r)\n\
}}\n\
fn main() {{ f(1) }}\n"
            ),
            vec![],
        ),
        (
            "compound_lhs_local_sub",
            main_src(
                "    let n = 5\n    let mut r = get(Clash(v: n))\n    r -= 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_lhs_local_str_add",
            main_src(
                "    let n = 5\n    let mut r = get(Clash(v: n))\n    r += \"!\"\n    print(r)",
            ),
            vec![],
        ),
        (
            "compound_lhs_field_sub",
            main_src(
                "    let n = 5\n    let mut b = Box(f: get(Clash(v: n)))\n    b.f -= 1\n    let x: u8 = n\n    print(b.f)\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_lhs_field_str_add",
            main_src(
                "    let n = 5\n    let mut b = Box(f: get(Clash(v: n)))\n    b.f += \"!\"\n    print(b.f)",
            ),
            vec![],
        ),
        (
            "compound_lhs_index_sub",
            main_src(
                "    let n = 5\n    let mut arr = [get(Clash(v: n))]\n    arr[0] -= 1\n    let x: u8 = n\n    print(arr[0])\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_lhs_index_str_add",
            main_src(
                "    let n = 5\n    let mut arr = [get(Clash(v: n))]\n    arr[0] += \"!\"\n    print(arr[0])",
            ),
            vec![],
        ),
        (
            "compound_rhs_open_int_add",
            main_src(
                "    let n = 5\n    let mut r = 1\n    r += get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_rhs_closed_i64_sub",
            main_src(
                "    let n = 5\n    let mut r: i64 = 100\n    r -= get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_rhs_closed_str_add",
            main_src(
                "    let n = 5\n    let mut r: string = \"a\"\n    r += get(Clash(v: n))\n    print(r)",
            ),
            vec![],
        ),
        (
            "compound_rhs_field_sub",
            main_src(
                "    let n = 5\n    let mut b = Box(f: 100)\n    b.f -= get(Clash(v: n))\n    let x: u8 = n\n    print(b.f)\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_rhs_index_add",
            main_src(
                "    let n = 5\n    let mut arr: [i64] = [100]\n    arr[0] += get(Clash(v: n))\n    let x: u8 = n\n    print(arr[0])\n    print(x)",
            ),
            vec![],
        ),
        (
            "compound_i64_add_string_error",
            main_src(
                "    let n = 5\n    let mut r = get(Clash(v: n))\n    r += \"!\"\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 10))],
        ),
        (
            "any_local_none_settled",
            main_src(
                "    let n = None\n    let r = get(Clash(v: n)) - 1\n    let x: i64? = n\n    print(r)\n    print(x ?? 0)",
            ),
            vec![],
        ),
        (
            "any_local_none_unsettled",
            main_src("    let n = None\n    let r = get(Clash(v: n)) - 1\n    print(r)"),
            vec![(Code::CannotInfer, (base + 2, 17))],
        ),
        (
            "open_local_partner_n_before_a",
            main_src(
                "    let n = 5\n    let a = 1\n    let r = get(U8Clash(v: n)) - a\n    let x: u8 = n\n    let y: u8 = a\n    print(r)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "open_local_partner_a_before_n",
            main_src(
                "    let n = 5\n    let a = 1\n    let r = get(U8Clash(v: n)) - a\n    let y: u8 = a\n    let x: u8 = n\n    print(r)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "open_local_partner_conflict",
            main_src(
                "    let n = 5\n    let a = 1\n    let r = get(U8Clash(v: n)) - a\n    let x: u8 = n\n    let y: i64 = a\n    print(r)\n    print(x)\n    print(y)",
            ),
            vec![(Code::Mismatch, (base + 5, 18))],
        ),
        (
            "for_any_local_numeric_n_before_a",
            main_src(
                "    let n = 5\n    let a = []\n    for x in a {\n        let r = x - get(Clash(v: n))\n        print(r)\n    }\n    let u: u8 = n\n    let _k: [i64] = a\n    print(u)",
            ),
            vec![],
        ),
        (
            "for_any_local_numeric_a_before_n",
            main_src(
                "    let n = 5\n    let a = []\n    for x in a {\n        let r = x - get(Clash(v: n))\n        print(r)\n    }\n    let _k: [i64] = a\n    let u: u8 = n\n    print(u)",
            ),
            vec![],
        ),
        (
            "for_any_local_string_add",
            main_src(
                "    let n = 5\n    let a = []\n    for x in a {\n        let r = x + get(Clash(v: n))\n        print(r)\n    }\n    let _k: [string] = a",
            ),
            vec![],
        ),
        (
            "open_generic_call_partner",
            main_src(
                "    let n = 5\n    let r = mk() - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "chained_deferred_arithmetic",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - 1\n    let r2 = r + 2\n    let x: u8 = n\n    print(r2)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_partner_valid",
            main_src(
                "    let n = 5\n    let r = (if true { 1 } else { 2 }) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_match_partner_valid",
            main_src(
                "    let n = 5\n    let r = (match 0 { 0 => 1; _ => 2 }) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_partner_f64",
            main_src(
                "    let n = 5\n    let r = (if true { 1 } else { 2 }) - get(F64Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_partner_u8_overflow",
            main_src(
                "    let n = 5\n    let r = (if true { 1 } else { 256 }) - get(U8Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::IntegerDoesNotFit, (base + 2, 35))],
        ),
        (
            "nested_if_return_branch_partner",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - (if true { return } else { 1 })\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_partner_conflicting",
            main_src(
                "    let n = 5\n    let r = (if true { 1 } else { \"no\" }) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
        (
            "nested_match_partner_conflicting",
            main_src(
                "    let n = 5\n    let r = (match 0 { 0 => 1; _ => \"no\" }) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
        (
            "concrete_base_open_interface_arg",
            "\
interface Has<U> { type Item; fn item(self, _u: U) -> Self.Item }
struct A {}
extend A: Has<i64> { type Item = string; fn item(self, _u: i64) -> string { \"hi\" } }
extend A: Has<u8> { type Item = i64; fn item(self, _u: u8) -> i64 { 42 } }
fn get_item<T: Has<U>, U>(t: T, u: U) -> T.Item { t.item(u) }
fn main() {
    let n = 5
    let r = get_item(A(), n) - 1
    let x: u8 = n
    print(r)
    print(x)
}
"
            .to_string(),
            vec![],
        ),
        (
            "nested_assoc_projection",
            "\
interface Inner { type Out; fn out(self) -> Self.Out }
interface Outer { type Mid: Inner; fn mid(self) -> Self.Mid }
struct SStr {}
struct SInt {}
extend SStr: Inner { type Out = string; fn out(self) -> string { \"hi\" } }
extend SInt: Inner { type Out = i64; fn out(self) -> i64 { 42 } }
struct OuterBox<T> { v: T }
extend OuterBox<i64>: Outer { type Mid = SStr; fn mid(self) -> SStr { SStr() } }
extend OuterBox<u8>: Outer { type Mid = SInt; fn mid(self) -> SInt { SInt() } }
fn get_out<T: Outer>(t: T) -> T.Mid.Out { t.mid().out() }
fn main() {
    let n = 5
    let r = get_out(OuterBox(v: n)) - 1
    let x: u8 = n
    print(r)
    print(x)
}
"
            .to_string(),
            vec![],
        ),
        (
            "ambiguous_method_in_scope",
            format!(
                "{COMMON}\
interface A1 {{ fn dup(self) -> i64 }}\n\
interface B1 {{ fn dup(self) -> string }}\n\
struct Dup {{}}\n\
extend Dup: A1 {{ fn dup(self) -> i64 {{ 1 }} }}\n\
extend Dup: B1 {{ fn dup(self) -> string {{ \"a\" }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let m = 6\n\
    let r1 = get(Clash(v: n)) - 1\n\
    let r2 = 1 - get(Clash(v: n))\n\
    let r3 = get(Clash(v: m)) + \"!\"\n\
    let x: u8 = n\n\
    print(r1)\n\
    print(r2)\n\
    print(r3)\n\
    print(x)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "compound_array_shape_single_error",
            main_src(
                "    let n = 5\n    let r = [get(Clash(v: n))] + [get(Clash(v: n))]\n    print(r)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "unary_neg_some_no_warning",
            main_src("    let n = 5\n    let r = -Some(get(Clash(v: n)))\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
        (
            "two_stage_nested_assoc_rewatches_second_local",
            "interface Inner<V> { type Out; fn out(self, _v: V) -> Self.Out }\n\
struct Fixed {}\n\
extend Fixed: Inner<i64> { type Out = string; fn out(self, _v: i64) -> string { \"no\" } }\n\
extend Fixed: Inner<u8> { type Out = string; fn out(self, _v: u8) -> string { \"no\" } }\n\
struct M {}\n\
extend M: Inner<i64> { type Out = string; fn out(self, _v: i64) -> string { \"no\" } }\n\
extend M: Inner<u8> { type Out = i64; fn out(self, _v: u8) -> i64 { 42 } }\n\
interface Outer { type Mid; fn mid(self) -> Self.Mid }\n\
struct Two<U> { u: U }\n\
extend Two<i64>: Outer { type Mid = Fixed; fn mid(self) -> Fixed { Fixed() } }\n\
extend Two<u8>: Outer { type Mid = M; fn mid(self) -> M { M() } }\n\
fn step1<T: Outer>(t: T) -> T.Mid { t.mid() }\n\
fn step2<X: Inner<V>, V>(x: X, v: V) -> X.Out { x.out(v) }\n\
fn main() {\n\
    let n = 5\n\
    let m = 6\n\
    let r = step2(step1(Two(u: n)), m) - 1\n\
    let x: u8 = n\n\
    let y: u8 = m\n\
    print(r)\n\
    print(x)\n\
    print(y)\n\
}\n"
            .to_string(),
            vec![],
        ),
        (
            "partner_conflict_keeps_deferred_binary_op_quiet",
            main_src(
                "    let n = 5\n    let mut a = []\n    for x in a {\n        let _ = get(Clash(v: n)) - x\n    }\n    a.push(1)\n    a.push(\"hi\")\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 7, 12))],
        ),
        (
            "compound_add_int_on_defaulted_string_place",
            main_src("    let n = 5\n    let mut r = get(Clash(v: n))\n    r += 1\n    print(r)"),
            vec![(Code::Mismatch, (base + 3, 10))],
        ),
        (
            "open_generic_call_partner_on_rhs",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - mk()\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "id_open_assoc_sub_literal",
            main_src(
                "    let n = 5\n    let r = id(get(Clash(v: n))) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "id_literal_sub_open_assoc_i64",
            main_src(
                "    let n = 5\n    let r = id(1) - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "id_literal_sub_open_assoc_u8",
            main_src(
                "    let n = 5\n    let r = id(20) - get(U8Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "id_literal_sub_open_assoc_f64",
            main_src(
                "    let n = 5\n    let r = id(1) - get(F64Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "id_open_assoc_defaulted_str_add",
            main_src("    let n = 5\n    let r = id(get(Clash(v: n))) + \"!\"\n    print(r)"),
            vec![],
        ),
        (
            "same_assoc_type_param_reports_e0139",
            format!(
                "{COMMON}\
struct GenClash<T, P> {{ v: T; p: P }}\n\
extend<P> GenClash<i64, P>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<P> GenClash<u8, P>: Source {{ type Item = P; fn get(self) -> P {{ self.p }} }}\n\
fn f<P>(p: P) {{\n\
    let n = 5\n\
    let r = get(GenClash(v: n, p: p)) - get(GenClash(v: n, p: p))\n\
    let x: u8 = n\n\
    print(x)\n\
    let _ = r\n\
}}\n\
fn main() {{ f(1) }}\n"
            ),
            vec![(Code::ParamLacks, (base + 5, 9))],
        ),
        (
            "same_if_assoc",
            main_src(
                "    let n = 5\n    let r = (if true { get(Clash(v: n)) } else { get(Clash(v: n)) }) - (if true { get(Clash(v: n)) } else { get(Clash(v: n)) })\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged control cases for open local associated types in operators"
)]
fn open_assoc_arithmetic_controls_should_keep_existing_behavior() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn pair<T>(a: T, _b: T) -> T { a }
interface A1 { fn dup(self) -> i64 }
interface B1 { fn dup(self) -> string }
struct S {}
extend S: A1 { fn dup(self) -> i64 { 1 } }
extend S: B1 { fn dup(self) -> string { \"a\" } }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "neg_settled, unchanged",
            main_src(
                "    let n = 5\n    let r = -get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![],
        ),
        (
            "neg_defaulted, unchanged",
            main_src("    let n = 5\n    let r = -get(Clash(v: n))\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
        (
            "non_local_literal, unchanged",
            main_src("    let r = get(Clash(v: 5)) - 1\n    print(r)"),
            vec![(Code::Mismatch, (base + 1, 13))],
        ),
        (
            "sub_bool, unchanged",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - true\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 32))],
        ),
        (
            "sub_string, unchanged",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - \"!\"\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 32))],
        ),
        (
            "sub_none_rhs, unchanged",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - None\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 32))],
        ),
        (
            "sub_none_lhs, unchanged",
            main_src(
                "    let n = 5\n    let r = None - get(Clash(v: n))\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "sub_return, unchanged",
            main_src(
                "    let n = 5\n    let r = get(Clash(v: n)) - return\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 2, 32))],
        ),
        (
            "add_ambiguous_method, unchanged",
            main_src(
                "    let n = 5\n    let _r = get(Clash(v: n)) + S().dup()\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Ambiguous, (base + 2, 37))],
        ),
        (
            "annotated_let_i64, unchanged",
            main_src(
                "    let n = 5\n    let r: i64 = get(Clash(v: n)) - 1\n    let x: u8 = n\n    print(r)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 18))],
        ),
        (
            "annotated_let_i64_opt, unchanged",
            main_src(
                "    let n = 5\n    let _r: i64? = get(Clash(v: n)) - 1\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 20))],
        ),
        (
            "annotated_let_string_opt, unchanged",
            main_src("    let n = 5\n    let _r: string? = get(Clash(v: n)) + \"!\""),
            vec![(Code::Mismatch, (base + 2, 23))],
        ),
        (
            "annotated_let_i64_double_opt, unchanged",
            main_src(
                "    let n = 5\n    let _r: i64?? = get(Clash(v: n)) - 1\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 21))],
        ),
        (
            "annotated_let_open_interface_arg, unchanged",
            "\
interface Has<U> { type Item; fn item(self, _u: U) -> Self.Item }
struct A {}
extend A: Has<i64> { type Item = string; fn item(self, _u: i64) -> string { \"hi\" } }
extend A: Has<u8> { type Item = i64; fn item(self, _u: u8) -> i64 { 42 } }
fn get_item<T: Has<U>, U>(t: T, u: U) -> T.Item { t.item(u) }
fn main() {
    let n = 5
    let _x: i64 = get_item(A(), n)
    let u: u8 = n
    print(u)
}
"
            .to_string(),
            vec![(Code::Mismatch, (8, 19))],
        ),
        (
            "two_stage_nested_assoc_quiet_after_reported_open_second_local, unchanged",
            "interface Inner<V> { type Out; fn out(self, _v: V) -> Self.Out }\n\
struct M {}\n\
extend M: Inner<i64?> { type Out = i64; fn out(self, _v: i64?) -> i64 { 42 } }\n\
interface Outer { type Mid; fn mid(self) -> Self.Mid }\n\
struct Two<U> { u: U }\n\
extend Two<i64>: Outer { type Mid = M; fn mid(self) -> M { M() } }\n\
extend Two<u8>: Outer { type Mid = M; fn mid(self) -> M { M() } }\n\
fn step1<T: Outer>(t: T) -> T.Mid { t.mid() }\n\
fn step2<X: Inner<V>, V>(x: X, v: V) -> X.Out { x.out(v) }\n\
fn main() {\n\
    let n = 5\n\
    let m = None\n\
    let _ = m?.foo()\n\
    let r = step2(step1(Two(u: n)), m) - 1\n\
    let x: u8 = n\n\
    print(r)\n\
    print(x)\n\
}\n"
            .to_string(),
            vec![(Code::CannotInfer, (13, 9))],
        ),
        (
            "non_deferrable_open_optional_partner_on_rhs, unchanged",
            main_src(
                "    let n = 5\n    let o = Some(n)\n    let _a = get(Clash(v: n)) - o\n    let x: u8 = n\n    print(x)",
            ),
            vec![
                (Code::Mismatch, (base + 3, 14)),
                (Code::Mismatch, (base + 3, 33)),
            ],
        ),
        (
            "non_deferrable_open_optional_partner_on_lhs, unchanged",
            main_src(
                "    let n = 5\n    let o = Some(n)\n    let _b = o - get(Clash(v: n))\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 14))],
        ),
        (
            "pair_conflict_lhs_open_assoc_rhs, unchanged",
            main_src("    let n = 5\n    let r = pair(1, \"a\") - get(Clash(v: n))\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "open_assoc_lhs_pair_conflict_rhs, unchanged",
            main_src("    let n = 5\n    let r = get(Clash(v: n)) - pair(1, \"a\")\n    print(r)"),
            vec![(Code::Mismatch, (base + 2, 32))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
fn open_assoc_arithmetic_should_scale_linearly_in_deferred_check_steps() {
    use std::fmt::Write;

    use crate::check::mut_args::DEFERRED_CHECK_STEPS;

    const DECLS: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";

    // Base 16 checks n = 16, 32, and 48, 8x above the 2-op base case for linear wakeups.
    let measure_chain = |n: usize| {
        let mut src = format!("{DECLS}fn main() {{\n    let k = 5\n");
        let _ = writeln!(src, "    let v0 = get(Clash(v: k)) - 1");
        for i in 1..n {
            let prev = i - 1;
            let _ = writeln!(src, "    let v{i} = v{prev} + 1");
        }
        let last = n - 1;
        let _ = writeln!(
            src,
            "    let x: u8 = k\n    print(v{last})\n    print(x)\n}}"
        );
        DEFERRED_CHECK_STEPS.set(0);
        clean(&src);
        DEFERRED_CHECK_STEPS.get()
    };
    assert!(
        measure_chain(16) > 0,
        "deferred chain should tick DEFERRED_CHECK_STEPS"
    );
    assert_near_linear_for_at(
        "deferred binary chain DEFERRED_CHECK_STEPS: ",
        16,
        measure_chain,
    );

    // Base 16 checks n = 16, 32, and 48, 8x above the 2-local base case for FinalKahn fallback.
    let measure_independent = |n: usize| {
        let mut src = format!("{DECLS}fn main() {{\n");
        for i in 0..n {
            let _ = writeln!(src, "    let k{i} = 5");
            let _ = writeln!(src, "    let s{i} = get(Clash(v: k{i})) + \"!\"");
            let _ = writeln!(src, "    print(s{i})");
        }
        src.push_str("}\n");
        DEFERRED_CHECK_STEPS.set(0);
        clean(&src);
        DEFERRED_CHECK_STEPS.get()
    };
    assert!(
        measure_independent(16) > 0,
        "independent deferred ops should tick DEFERRED_CHECK_STEPS"
    );
    assert_near_linear_for_at(
        "independent deferred binary DEFERRED_CHECK_STEPS: ",
        16,
        measure_independent,
    );
}

/// GIVEN a queued `DeferredCheck::BinaryOp` with incompatible settled operands
/// WHEN `report_deferred_check` dispatches it directly
/// THEN `report_binary_op` runs and emits one E0032 diagnostic
#[test]
fn report_deferred_check_should_dispatch_binary_op_and_report_mismatch() {
    use super::super::generic::DeferredCheck;
    use super::super::infer::{ObligationId, PendingWatches};
    use super::super::operator::{DeferredBinaryOp, Operator};
    use crate::source::Span;

    let src = "fn main() {}\n";
    let program = crate::parser::parse(
        crate::lexer::lex(src).expect("empty main should lex"),
        false,
    )
    .program;
    let mut checker = Checker::new(&program, src, "");
    let id = ObligationId(checker.table_state.obligations.len());
    checker
        .table_state
        .obligations
        .push(DeferredCheck::BinaryOp(DeferredBinaryOp {
            op_span: Span::new(0, 1),
            operator: Operator::Arithmetic { compound: false },
            op_text: "-",
            lhs_span: Span::new(0, 1),
            rhs_span: Span::new(1, 2),
            tys: [Type::STRING, Type::I64],
            pending: PendingWatches::default(),
        }));
    checker.report_deferred_check(id);
    assert_eq!(checker.diagnostics.errors(), 1);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of settled valid comparison and equality shapes for open local associated types"
)]
fn open_assoc_compare_equal_should_accept_settled_shapes() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String)> = vec![
        (
            "lt_assoc_before_lit",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) < 1\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "lt_lit_before_assoc",
            main_src(
                "    let n = 5\n    let a = 1 < get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "eq_assoc_before_lit",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) == 1\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "eq_lit_before_assoc",
            main_src(
                "    let n = 5\n    let a = 1 == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "ne_assoc_lit",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) != 1\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "lt_same_assoc",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) < get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "eq_same_assoc",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "lt_same_assoc_default_string",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) < get(Clash(v: n))\n    print(a)",
            ),
        ),
        (
            "lt_three_operand_chain",
            main_src(
                "    let n = 5\n    let a = 0 < get(Clash(v: n)) < 100\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "lt_three_operand_string_chain",
            main_src(
                "    let n = 5\n    let a = \"a\" < get(Clash(v: n)) < \"z\"\n    let b = get(Clash(v: n)) <= get(Clash(v: n)) <= get(Clash(v: n))\n    print(a)\n    print(b)",
            ),
        ),
        (
            "lt_custom_ord_and_eq",
            format!(
                "{COMMON}\
struct Custom {{ v: i64 }}\n\
extend Custom: Eq {{ fn eq(self, other: Custom) -> bool {{ self.v == other.v }} }}\n\
extend Custom: Ord {{ fn less(self, other: Custom) -> bool {{ self.v < other.v }} }}\n\
struct CustomClash<T> {{ v: T }}\n\
extend CustomClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend CustomClash<u8>: Source {{ type Item = Custom; fn get(self) -> Custom {{ Custom(v: 7) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(CustomClash(v: n)) < get(CustomClash(v: n))\n\
    let b = get(CustomClash(v: n)) == get(CustomClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "lt_move_only_ord_and_eq",
            format!(
                "{COMMON}\
struct MoveBox<T>: NoCopy {{ v: T }}\n\
extend<T: Eq> MoveBox<T>: Eq {{ fn eq(self, other: MoveBox<T>) -> bool {{ self.v == other.v }} }}\n\
extend<T: Ord> MoveBox<T>: Ord {{ fn less(self, other: MoveBox<T>) -> bool {{ self.v < other.v }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = MoveBox(v: get(Clash(v: n))) < MoveBox(v: 100)\n\
    let b = MoveBox(v: get(Clash(v: n))) == MoveBox(v: 42)\n\
    assert(MoveBox(v: get(Clash(v: n))) < MoveBox(v: 100))\n\
    assert(MoveBox(v: get(Clash(v: n))) == MoveBox(v: 42))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
}}\n"
            ),
        ),
        (
            "assert_cmp_and_eq",
            format!(
                "{COMMON}\
struct OptClash<T> {{ v: T }}\n\
extend OptClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend OptClash<u8>: Source {{ type Item = i64?; fn get(self) -> i64? {{ None }} }}\n\
fn main() {{\n\
    let n = 5\n\
    assert(get(Clash(v: n)) < 100)\n\
    assert(get(Clash(v: n)) == 42)\n\
    assert(get(OptClash(v: n)) == None)\n\
    let x: u8 = n\n\
    print(x)\n\
}}\n"
            ),
        ),
        (
            "eq_optional_none",
            format!(
                "{COMMON}\
struct OptClash<T> {{ v: T }}\n\
extend OptClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend OptClash<u8>: Source {{ type Item = i64?; fn get(self) -> i64? {{ Some(1) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(OptClash(v: n)) == None\n\
    let b = None == get(OptClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "eq_optional_none_no_eq_payload",
            format!(
                "{COMMON}\
struct NoEq {{ _d: any Display }}\n\
struct OptNoEq<T> {{ v: T }}\n\
extend OptNoEq<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend OptNoEq<u8>: Source {{ type Item = NoEq?; fn get(self) -> NoEq? {{ Some(NoEq(_d: 1)) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(OptNoEq(v: n)) == None\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "eq_optional_one_layer_wrap",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) == Some(42)\n    let b = Some(42) == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
        ),
        (
            "eq_nested_optional_and_array",
            main_src(
                "    let n = 5\n    let a = Some(get(Clash(v: n))) == Some(42)\n    let b = [get(Clash(v: n))] == [42]\n    let c = Some(get(Clash(v: n))) == Some(get(Clash(v: n)))\n    let d = [get(Clash(v: n))] == [get(Clash(v: n))]\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(c)\n    print(d)\n    print(x)",
            ),
        ),
        (
            "lt_nested_box_ord",
            format!(
                "{COMMON}\
struct Box<T> {{ v: T }}\n\
extend<T: Ord> Box<T>: Ord {{ fn less(self, other: Box<T>) -> bool {{ self.v < other.v }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = Box(v: get(Clash(v: n))) < Box(v: 100)\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
        ),
        (
            "lt_unit_and_char",
            format!(
                "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
struct CharClash<T> {{ v: T }}\n\
extend CharClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend CharClash<u8>: Source {{ type Item = char; fn get(self) -> char {{ 'z' }} }}\n\
fn make_unit() {{}}\n\
fn main() {{\n\
    let n = 5\n\
    let m = 6\n\
    let a = make_unit() < get(UnitClash(v: n))\n\
    let b = 'a' < get(CharClash(v: m))\n\
    let x: u8 = n\n\
    let y: u8 = m\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
    print(y)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "lt_f64_int_literal",
            format!(
                "{COMMON}\
struct F64Clash<T> {{ v: T }}\n\
extend F64Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64Clash<u8>: Source {{ type Item = f64; fn get(self) -> f64 {{ 1.5 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(F64Clash(v: n)) < 1\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "eq_open_any_local_partner",
            format!(
                "{COMMON}\
fn mk<T>() -> T {{ panic(\"mk\") }}\n\
fn main() {{\n\
    let n = 5\n\
    let y = mk()\n\
    let a = get(Clash(v: n)) == y\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
        ),
        (
            "lt_and_eq_chained_with_deferred_add",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = get(Clash(v: n)) + 1 < 50\n    let b = get(Clash(v: m)) + \"!\" == \"hi!\"\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
        ),
        (
            "eq_early_exit_spill",
            format!(
                "{COMMON}\
struct DynStr<T> {{ v: T }}\n\
extend DynStr<i64>: Source {{ type Item = string; fn get(self) -> string {{ let a = \"h\"; a + \"i\" }} }}\n\
extend DynStr<u8>: Source {{ type Item = i64; fn get(self) -> i64 {{ 42 }} }}\n\
fn check_early(flag: bool) {{\n\
    let n = 5\n\
    let a = get(DynStr(v: n)) == (if flag {{ return }} else {{ \"hi\" }})\n\
    print(a)\n\
}}\n\
fn main() {{\n\
    check_early(true)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "lt_default_param_i64_clean",
            format!(
                "{COMMON}\
struct GenClash<T, U> {{ v: T; _p: U }}\n\
extend<U> GenClash<i64, U>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<U> GenClash<u8, U>: Source {{ type Item = U; fn get(self) -> U {{ self._p }} }}\n\
fn f<U>(u: U) {{\n\
    let n = 5\n\
    let a = get(GenClash(v: n, _p: u)) < 1\n\
    print(a)\n\
}}\n\
fn main() {{\n\
    f(1)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
    ];
    for (row, src) in rows {
        clean_row(row, &src);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of settled comparison and equality diagnostics for open local associated types"
)]
fn open_assoc_compare_equal_should_report_settled_errors() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "lt_u8_literal_overflow",
            format!(
                "{COMMON}\
struct U8Clash<T> {{ v: T }}\n\
extend U8Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend U8Clash<u8>: Source {{ type Item = u8; fn get(self) -> u8 {{ 10 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(U8Clash(v: n)) < 256\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::IntegerDoesNotFit, (base + 5, 30))],
        ),
        (
            "eq_f64_nan_warning",
            format!(
                "{COMMON}\
struct F64Clash<T> {{ v: T }}\n\
extend F64Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64Clash<u8>: Source {{ type Item = f64; fn get(self) -> f64 {{ 1.5 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(F64Clash(v: n)) == f64.nan\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NanComparison, (base + 5, 9))],
        ),
        (
            "lt_unsettled_any_local",
            format!(
                "{COMMON}\
fn mk<T>() -> T {{ panic(\"mk\") }}\n\
fn main() {{\n\
    let n = mk()\n\
    let a = get(Clash(v: n)) < 1\n\
    print(a)\n\
}}\n"
            ),
            vec![(Code::CannotInfer, (base + 2, 9))],
        ),
        (
            "eq_beyond_one_layer_settled",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) == Some(Some(42))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "eq_settled_no_eq",
            format!(
                "{COMMON}\
struct NoEq {{ _d: any Display }}\n\
struct NoEqClash<T> {{ v: T }}\n\
extend NoEqClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend NoEqClash<u8>: Source {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(_d: 1) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(NoEqClash(v: n)) == get(NoEqClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NoOperator, (base + 6, 9))],
        ),
        (
            "lt_settled_param_missing_ord",
            format!(
                "{COMMON}\
struct GenClash<T, U> {{ v: T; p: U }}\n\
extend<U> GenClash<i64, U>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<U> GenClash<u8, U>: Source {{ type Item = U; fn get(self) -> U {{ self.p }} }}\n\
fn cmp_param<U>(u: U) {{\n\
    let n = 5\n\
    let a = get(GenClash(v: n, p: u)) < u\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    cmp_param(1)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::ParamLacks, (base + 5, 9))],
        ),
        (
            "eq_settled_param_missing_eq",
            format!(
                "{COMMON}\
struct GenClash<T, U> {{ v: T; p: U }}\n\
extend<U> GenClash<i64, U>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<U> GenClash<u8, U>: Source {{ type Item = U; fn get(self) -> U {{ self.p }} }}\n\
fn eq_param<U>(u: U) {{\n\
    let n = 5\n\
    let a = get(GenClash(v: n, p: u)) == u\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    eq_param(1)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::ParamLacks, (base + 5, 9))],
        ),
        (
            "eq_settled_number_mismatch",
            main_src(
                "    let n = 5\n    let k: u8 = 1\n    let a = get(Clash(v: n)) == k\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 30))],
        ),
        (
            "lt_optional_settled_mismatch",
            main_src(
                "    let n = 5\n    let a = Some(get(Clash(v: n))) < Some(1)\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "lt_own_join_conflict",
            main_src(
                "    let n = 5\n    let a = (if true { 1 } else { \"a\" }) < get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
        (
            "eq_own_join_conflict",
            main_src(
                "    let n = 5\n    let a = (if true { 1 } else { \"a\" }) == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 14))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
fn open_assoc_compare_equal_controls_should_keep_existing_behavior() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    clean_row(
        "nonlocal_compare_and_eq_valid, unchanged",
        &main_src(
            "    let a = get(Clash(v: 5)) < get(Clash(v: 5))\n    let b = get(Clash(v: 5)) == get(Clash(v: 5))\n    print(a)\n    print(b)",
        ),
    );
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "nonlocal_compare_mismatch, unchanged",
            main_src("    let a = get(Clash(v: 5)) < 1\n    print(a)"),
            vec![(Code::Mismatch, (base + 1, 30))],
        ),
        (
            "eq_default_never_none, unchanged",
            format!(
                "{COMMON}\
struct OptClash<T> {{ v: T }}\n\
extend OptClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend OptClash<u8>: Source {{ type Item = i64?; fn get(self) -> i64? {{ Some(1) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(OptClash(v: n)) == None\n\
    print(a)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NeverNone, (base + 5, 9))],
        ),
        (
            "lt_unit_vs_number_settled, unchanged",
            format!(
                "{COMMON}\
fn make_unit() {{}}\n\
fn main() {{\n\
    let n = 5\n\
    let a = make_unit() < get(Clash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
            vec![(Code::NoValue, (base + 3, 9))],
        ),
        (
            "arith_compound_assoc_still_eager, unchanged",
            main_src(
                "    let n = 5\n    let a = [get(Clash(v: n))] + [get(Clash(v: n))]\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "lt_settled_param_vs_i64, unchanged",
            format!(
                "{COMMON}\
struct GenClash<T, U> {{ v: T; p: U }}\n\
extend<U> GenClash<i64, U>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend<U> GenClash<u8, U>: Source {{ type Item = U; fn get(self) -> U {{ self.p }} }}\n\
fn cmp_param<U>(u: U) {{\n\
    let n = 5\n\
    let a = get(GenClash(v: n, p: u)) < 1\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    cmp_param(1)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::CannotCompare, (base + 5, 9))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
fn open_assoc_compare_equal_should_scale_linearly() {
    use std::fmt::Write;

    use crate::check::mut_args::DEFERRED_CHECK_STEPS;

    const DECLS: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";

    // Base 16 checks n = 16, 32, and 48, 8x above the 2-local base case for FinalKahn fallback.
    let measure_independent = |n: usize| {
        let mut src = format!("{DECLS}fn main() {{\n");
        for i in 0..n {
            let _ = writeln!(src, "    let k{i} = 5");
            let _ = writeln!(src, "    let a{i} = get(Clash(v: k{i})) < \"z\"");
            let _ = writeln!(src, "    let b{i} = get(Clash(v: k{i})) == \"hi\"");
            let _ = writeln!(src, "    print(a{i})");
            let _ = writeln!(src, "    print(b{i})");
        }
        src.push_str("}\n");
        DEFERRED_CHECK_STEPS.set(0);
        clean(&src);
        DEFERRED_CHECK_STEPS.get()
    };
    assert!(
        measure_independent(16) > 0,
        "independent deferred comparisons should tick DEFERRED_CHECK_STEPS"
    );
    assert_near_linear_for_at(
        "independent deferred compare/equal DEFERRED_CHECK_STEPS: ",
        16,
        measure_independent,
    );

    // Base 16 checks n = 16, 32, and 48, 8x above the 2-operand chain base case.
    let measure_chain = |n: usize| {
        let mut src = format!("{DECLS}fn main() {{\n");
        for i in 0..n {
            let _ = writeln!(src, "    let k{i} = 5");
        }
        src.push_str("    let r = ");
        for i in 0..n {
            if i > 0 {
                src.push_str(" <= ");
            }
            let _ = write!(src, "get(Clash(v: k{i}))");
        }
        src.push('\n');
        for i in 0..n {
            let _ = writeln!(src, "    let u{i}: u8 = k{i}");
            let _ = writeln!(src, "    print(u{i})");
        }
        src.push_str("    print(r)\n}\n");
        DEFERRED_CHECK_STEPS.set(0);
        clean(&src);
        DEFERRED_CHECK_STEPS.get()
    };
    assert!(
        measure_chain(16) > 0,
        "deferred comparison chain should tick DEFERRED_CHECK_STEPS"
    );
    assert_near_linear_for_at(
        "deferred comparison chain DEFERRED_CHECK_STEPS: ",
        16,
        measure_chain,
    );

    // Base 16 checks n = 16, 32, and 48, 8x above the 2-layer DAG base case for shared nodes.
    let measure_dag = |n: usize| {
        use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;
        use crate::tir::{InterfaceId, StructId, TypeArgs};

        let mut table = infer::Table::default();
        let var = table.fresh(infer::Kind::Int, Span::new(0, 1));
        table.mark_local(var);
        let base = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[var])));
        let assoc = Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        let mut dag = assoc;
        for _ in 0..n {
            dag = Type::intern(TypeKind::Struct(StructId(1), TypeArgs::intern(&[dag, dag])));
        }
        let operands = [dag, dag, dag];
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let pending = table.open_assocs_to_watch_slice(&operands);
        assert!(pending.has_local(&table));
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(
        measure_dag(16) > 0,
        "shared DAG watch collection should tick DEFERRED_ASSOC_SCAN_NODES"
    );
    assert_near_linear_for_at(
        "shared DAG open_assocs_to_watch_slice DEFERRED_ASSOC_SCAN_NODES: ",
        16,
        measure_dag,
    );
}

#[test]
fn open_assoc_compare_equal_should_not_overflow_small_stack() {
    use super::super::operator::DeferredOp;
    use crate::ast::CompareOp;

    // 300 nested `Equal` frames overflow a 64 KiB thread stack without `ensure_stack` in
    // `rewrite_deferred_expr`.
    const DEPTH: usize = 300;
    let leaf_span = Span::new(10, 20);
    let mut root = tir::Expr::new(
        tir::ExprKind::Compare {
            operands: vec![
                tir::Expr::new(
                    tir::ExprKind::Str("a".into()),
                    Type::STRING,
                    Span::new(10, 13),
                ),
                tir::Expr::new(
                    tir::ExprKind::Str("b".into()),
                    Type::STRING,
                    Span::new(14, 17),
                ),
                tir::Expr::new(
                    tir::ExprKind::Str("c".into()),
                    Type::STRING,
                    Span::new(18, 20),
                ),
            ],
            ops: vec![CompareOp::Lt, CompareOp::Lt],
            cover: Vec::new(),
        },
        Type::BOOL,
        leaf_span,
    );
    for i in 0..DEPTH {
        let span = Span::new(100 + i * 2, 101 + i * 2);
        root = tir::Expr::new(
            tir::ExprKind::Equal {
                negated: false,
                lhs: Box::new(root),
                rhs: Box::new(tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span)),
            },
            Type::BOOL,
            span,
        );
    }
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let src = "fn main() {}\n";
            let program = parse_ok(src);
            let mut checker = Checker::new(&program, src, "");
            let table = infer::Table::default();
            checker.finish_deferred_ops(
                &table,
                vec![DeferredOp::Compare { span: leaf_span }],
                &mut root,
            );
            root
        })
        .expect("small-stack test thread should spawn");
    let mut lowered = handle
        .join()
        .expect("deeply nested deferred TIR lowering should not overflow a 64 KiB stack");
    let mut cur = &lowered;
    while let tir::ExprKind::Equal { lhs, .. } = &cur.kind {
        cur = lhs;
    }
    assert!(
        matches!(cur.kind, tir::ExprKind::Block(_)),
        "3-operand string compare at leaf should lower through `string_chain` to a block"
    );
    // Drop on the main thread iteratively so the small stack is not re-entered.
    while let tir::ExprKind::Equal { lhs, .. } =
        std::mem::replace(&mut lowered.kind, tir::ExprKind::Unit)
    {
        lowered = *lhs;
    }
}

#[test]
fn report_deferred_check_should_dispatch_compare_and_equal() {
    use super::super::generic::DeferredCheck;
    use super::super::infer::{ObligationId, PendingWatches};
    use super::super::operator::{DeferredCompare, DeferredEqual};
    use crate::source::Span;

    let src = "fn main() {}\n";
    let program = crate::parser::parse(
        crate::lexer::lex(src).expect("empty main should lex"),
        false,
    )
    .program;
    let mut checker = Checker::new(&program, src, "");
    let cmp_id = ObligationId(checker.table_state.obligations.len());
    checker
        .table_state
        .obligations
        .push(DeferredCheck::Compare(DeferredCompare {
            expr_span: Span::new(0, 2),
            head: Span::new(0, 1),
            first_op: "<",
            operand_spans: vec![Span::new(0, 1), Span::new(1, 2)],
            operand_tys: vec![Type::STRING, Type::I64],
            pending: PendingWatches::default(),
        }));
    checker.report_deferred_check(cmp_id);
    assert_eq!(checker.diagnostics.errors(), 1);

    let eq_id = ObligationId(checker.table_state.obligations.len());
    checker
        .table_state
        .obligations
        .push(DeferredCheck::Equal(DeferredEqual {
            expr_span: Span::new(0, 2),
            head: Span::new(0, 1),
            negated: false,
            none: None,
            non_none_path: None,
            lhs_span: Span::new(0, 1),
            rhs_span: Span::new(1, 2),
            tys: [Type::STRING, Type::I64],
            pending: PendingWatches::default(),
        }));
    checker.report_deferred_check(eq_id);
    assert_eq!(checker.diagnostics.errors(), 2);
}

#[test]
fn open_assocs_to_watch_slice_should_deduplicate_shared_dag_across_operands() {
    use crate::check::infer::{DEFERRED_ASSOC_SCAN_NODES, Kind, Table};
    use crate::source::Span;
    use crate::tir::{InterfaceId, StructId, TypeArgs};

    let mut table = Table::default();
    let var = table.fresh(Kind::Int, Span::new(0, 1));
    table.mark_local(var);
    let base = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[var])));
    let assoc = Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
    let mut dag = assoc;
    // 20 layers of binary DAG would visit 2^20 nodes per operand without memoization.
    for _ in 0..20 {
        dag = Type::intern(TypeKind::Struct(StructId(1), TypeArgs::intern(&[dag, dag])));
    }
    DEFERRED_ASSOC_SCAN_NODES.set(0);
    let mut pending = table.open_assocs_to_watch_slice(&[dag, dag, dag]);
    let steps = DEFERRED_ASSOC_SCAN_NODES.get();
    assert!(
        steps < 50,
        "shared DAG across 3 operands should scan each node once, scanned {steps}"
    );
    assert!(pending.has_local(&table));
    assert_eq!(pending.take_next(&table), Some(assoc));
    assert_eq!(pending.take_next(&table), None);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred compare and equal branch cases for asserts, unit, and re-watch"
)]
fn open_assoc_compare_equal_should_cover_assert_unit_and_rewatch_shapes() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String)> = vec![
        (
            "lt_if_own_join_operand",
            main_src(
                "    let n = 5\n    let a = (if true { 1 } else { 2 }) < get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
        ),
        (
            "assert_compare_le_gt_ge",
            main_src(
                "    let n = 5\n    assert(get(Clash(v: n)) <= 100)\n    assert(get(Clash(v: n)) > 1)\n    assert(get(Clash(v: n)) >= 42)\n    let x: u8 = n\n    print(x)",
            ),
        ),
        (
            "assert_custom_ord_and_eq_ne",
            format!(
                "{COMMON}\
struct Custom {{ v: i64 }}\n\
extend Custom: Eq {{ fn eq(self, other: Custom) -> bool {{ self.v == other.v }} }}\n\
extend Custom: Ord {{ fn less(self, other: Custom) -> bool {{ self.v < other.v }} }}\n\
struct CustomClash<T> {{ v: T }}\n\
extend CustomClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend CustomClash<u8>: Source {{ type Item = Custom; fn get(self) -> Custom {{ Custom(v: 7) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    assert(get(CustomClash(v: n)) < get(CustomClash(v: n)))\n\
    assert(get(CustomClash(v: n)) == get(CustomClash(v: n)))\n\
    assert(get(CustomClash(v: n)) != get(CustomClash(v: n)))\n\
    let x: u8 = n\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
        (
            "chained_two_local_assoc_compare_and_equal",
            "\
interface Inner {
    type Val
    fn val(self) -> Self.Val
}
struct BoxIn<U> { u: U }
extend BoxIn<i64>: Inner { type Val = string; fn val(self) -> string { \"hi\" } }
extend BoxIn<u8>: Inner { type Val = i64; fn val(self) -> i64 { 42 } }
interface Outer {
    type Mid
    fn mid(self) -> Self.Mid
}
struct BoxOut<T, U> { t: T; u: U }
extend<U> BoxOut<i64, U>: Outer { type Mid = string; fn mid(self) -> string { \"no\" } }
extend<U: Inner> BoxOut<u8, U>: Outer { type Mid = U.Val; fn mid(self) -> U.Val { self.u.val() } }
fn outer_get<O: Outer>(o: O) -> O.Mid { o.mid() }
fn main() {
    let n = 5
    let m = 6
    let a = outer_get(BoxOut(t: n, u: BoxIn(u: m))) < 100
    let b = outer_get(BoxOut(t: n, u: BoxIn(u: m))) == 42
    let x: u8 = n
    let y: u8 = m
    print(a)
    print(b)
    print(x)
    print(y)
}
"
            .to_string(),
        ),
        (
            "compare_unit_with_open_any_local",
            format!(
                "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn make_unit() {{}}\n\
fn mk<T>() -> T {{ panic(\"mk\") }}\n\
fn main() {{\n\
    let n = 5\n\
    let y = mk()\n\
    let a = make_unit() < get(UnitClash(v: n)) < y\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
        ),
    ];
    for (row, src) in rows {
        clean_row(row, &src);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred compare and equal error and warning branches"
)]
fn open_assoc_compare_equal_should_cover_nan_unit_char_any_and_ne_reports() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "nan_on_left_float",
            format!(
                "{COMMON}\
struct F64Clash<T> {{ v: T }}\n\
extend F64Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64Clash<u8>: Source {{ type Item = f64; fn get(self) -> f64 {{ 1.5 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = f64.nan == get(F64Clash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NanComparison, (base + 5, 9))],
        ),
        (
            "nan_on_left_optional_float",
            format!(
                "{COMMON}\
struct F64OptClash<T> {{ v: T }}\n\
extend F64OptClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64OptClash<u8>: Source {{ type Item = f64?; fn get(self) -> f64? {{ Some(1.5) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = f64.nan == get(F64OptClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NanComparison, (base + 5, 9))],
        ),
        (
            "compare_unit_vs_unit_opt",
            format!(
                "{COMMON}\
struct UnitOptClash<T> {{ v: T }}\n\
extend UnitOptClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend UnitOptClash<u8>: Source {{ type Item = unit?; fn get(self) -> unit? {{ Some(make_unit()) }} }}\n\
fn make_unit() {{}}\n\
fn main() {{\n\
    let n = 5\n\
    let a = make_unit() < get(UnitOptClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 6, 23))],
        ),
        (
            "equal_unit_beside_non_unit",
            format!(
                "{COMMON}\
fn make_unit() {{}}\n\
fn main() {{\n\
    let n = 5\n\
    let a = make_unit() == get(Clash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
            vec![(Code::NoValue, (base + 3, 9))],
        ),
        (
            "equal_char_beside_number",
            main_src(
                "    let n = 5\n    let a = 'a' == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 20))],
        ),
        (
            "equal_assoc_beside_any_display",
            main_src(
                "    let n = 5\n    let d: any Display = 1\n    let a = get(Clash(v: n)) == d\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::NoOperator, (base + 3, 13))],
        ),
        (
            "equal_any_display_beside_assoc",
            main_src(
                "    let n = 5\n    let d: any Display = 1\n    let a = d == get(Clash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::NoOperator, (base + 3, 13))],
        ),
        (
            "ne_settled_no_eq",
            format!(
                "{COMMON}\
struct NoEq {{ _d: any Display }}\n\
struct NoEqClash<T> {{ v: T }}\n\
extend NoEqClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend NoEqClash<u8>: Source {{ type Item = NoEq; fn get(self) -> NoEq {{ NoEq(_d: 1) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = get(NoEqClash(v: n)) != get(NoEqClash(v: n))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NoOperator, (base + 6, 9))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
fn open_assoc_compare_equal_should_preserve_sibling_unification() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct P<A, B> {
    a: A
    b: B
}
extend<A, B> P<A, B>: Eq { fn eq(self, other: P<A, B>) -> bool { true } }
extend<A, B> P<A, B>: Ord { fn less(self, other: P<A, B>) -> bool { false } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<(&str, String)> = vec![
        (
            "eq_sibling_array_elem",
            main_src(
                "    let n = 5\n    let ys = []\n    let a = P(a: get(Clash(v: n)), b: ys) == P(a: get(Clash(v: n)), b: [\"abc\"])\n    for y in ys { print(y.len()) }\n    print(a)",
            ),
        ),
        (
            "lt_sibling_array_elem",
            main_src(
                "    let n = 5\n    let ys = []\n    let a = P(a: get(Clash(v: n)), b: ys) < P(a: get(Clash(v: n)), b: [\"abc\"])\n    for y in ys { print(y.len()) }\n    print(a)",
            ),
        ),
        (
            "assert_eq_sibling_array_elem",
            main_src(
                "    let n = 5\n    let ys = []\n    assert(P(a: get(Clash(v: n)), b: ys) == P(a: get(Clash(v: n)), b: [\"abc\"]))\n    for y in ys { print(y.len()) }",
            ),
        ),
        (
            "eq_sibling_none_payload",
            main_src(
                "    let n = 5\n    let opt = None\n    let a = P(a: get(Clash(v: n)), b: opt) == P(a: get(Clash(v: n)), b: Some(\"abc\"))\n    if let Some(s) = opt { print(s.len()) }\n    print(a)",
            ),
        ),
        (
            "eq_sibling_optional_wrap",
            main_src(
                "    let n = 5\n    let ys = []\n    let a = P(a: get(Clash(v: n)), b: ys) == Some(P(a: get(Clash(v: n)), b: [\"abc\"]))\n    for y in ys { print(y.len()) }\n    print(a)",
            ),
        ),
    ];
    for (row, src) in rows {
        clean_row(row, &src);
    }

    clean_row(
        "eq_distinct_locals_not_unified, unchanged",
        "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct ClashSame<T> { v: T }
extend ClashSame<i64>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
extend ClashSame<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn main() {
    let n = 5
    let m = 6
    let a = get(ClashSame(v: n)) == get(ClashSame(v: m))
    let x: u8 = n
    let y: i64 = m
    print(a)
    print(x)
    print(y)
}
",
    );
}

#[test]
fn open_assoc_own_join_scan_should_scale_linearly_on_shared_dag() {
    use std::fmt::Write;

    use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;

    fn tree_type(idx: usize, n: usize, leaf: &str) -> String {
        if idx >= n {
            leaf.to_string()
        } else {
            let l = tree_type(2 * idx + 1, n, leaf);
            let r = tree_type(2 * idx + 2, n, leaf);
            format!("W{idx}<{l}, {r}>")
        }
    }

    // Builds one call returning an `n`-node balanced tree of wrapper structs around
    // `Pair<S.Item, U>`. Its type holds `O(n)` distinct DAG nodes with
    // `has_assoc() && holds_infer()` and no local open associated type.
    let build_dag_prefix = |n: usize| {
        let mut src = String::from(
            "\
interface Source {
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
",
        );
        for i in 0..n {
            let _ = writeln!(src, "struct W{i}<L, R> {{ l: L; r: R }}");
        }
        let ret = tree_type(0, n, "Pair<S.Item, U>");
        let _ = writeln!(
            src,
            "fn mk<S: Source, U>(_s: S, _u: U) -> {ret} {{ panic(\"mk\") }}"
        );
        src.push_str("fn f<S: Source>(s: S, c: bool) {\n");
        src.push_str("    let v = mk(s, 1)\n");
        src
    };

    // Base 16 checks n = 16..256 on the 2D `n`-element array by `n`-node DAG shape.
    let measure_array = |n: usize| {
        let mut src = build_dag_prefix(n);
        src.push_str("    let _ = [");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            src.push('v');
        }
        src.push_str("] == []\n    let _ = c\n}\nfn main() {}\n");
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        drop(checked(&src));
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(
        measure_array(16) > 0,
        "array own_join scan should tick DEFERRED_ASSOC_SCAN_NODES"
    );
    assert_near_linear_for_at(
        "2D array own_join shared DAG DEFERRED_ASSOC_SCAN_NODES: ",
        16,
        measure_array,
    );

    // Base 8 checks n = 8..128 (below the 256-level `else if` nesting limit) on the 2D
    // `n`-branch `if` chain by `n`-node DAG shape.
    let measure_if_chain = |n: usize| {
        let mut src = build_dag_prefix(n);
        src.push_str("    let _ = (if c { v");
        for _ in 1..n {
            src.push_str(" } else if c { v");
        }
        src.push_str(" } else { v }) == v\n}\nfn main() {}\n");
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        drop(checked(&src));
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(
        measure_if_chain(8) > 0,
        "if-chain own_join scan should tick DEFERRED_ASSOC_SCAN_NODES"
    );
    assert_near_linear_for_at(
        "2D if-chain own_join shared DAG DEFERRED_ASSOC_SCAN_NODES: ",
        8,
        measure_if_chain,
    );
}

const OPEN_ASSOC_ERROR_COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct P<A, B> {
    a: A
    b: B
}
extend<A, B> P<A, B>: Eq { fn eq(self, other: P<A, B>) -> bool { true } }
extend<A, B> P<A, B>: Ord { fn less(self, other: P<A, B>) -> bool { false } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn mk<T>() -> T { panic(\"mk\") }
";

#[test]
fn open_assoc_compare_equal_should_cover_own_join_and_quiet_error_branches() {
    let main_src = |body: &str| format!("{OPEN_ASSOC_ERROR_COMMON}fn main() {{\n{body}\n}}\n");

    // Own-join operands with nested open local associated types defer under `<` and `==`.
    clean_row(
        "if_own_join_lt_defers",
        &main_src(
            "    let n = 5\n    let a = (if true { get(Clash(v: n)) } else { get(Clash(v: n)) }) < 100\n    let x: u8 = n\n    print(a)\n    print(x)",
        ),
    );
    clean_row(
        "some_if_own_join_eq_defers",
        &main_src(
            "    let n = 5\n    let a = Some(if true { get(Clash(v: n)) } else { get(Clash(v: n)) }) == Some(42)\n    let x: u8 = n\n    print(a)\n    print(x)",
        ),
    );

    let err_rows: Vec<(&str, String, Vec<Code>)> = vec![
        (
            "array_own_join_lt_missing_ord",
            main_src(
                "    let n = 5\n    let _ = [get(Clash(v: n))] < [42]\n    let x: u8 = n\n    print(x)",
            ),
            vec![Code::NoOperator],
        ),
        (
            "eq_string_vs_int_reports_cannot_compare",
            main_src("    let n = 5\n    let _ = get(Clash(v: n)) == 1"),
            vec![Code::CannotCompare],
        ),
        (
            "compare_prior_reported_open_stays_quiet",
            main_src(
                "    let n = 5\n    let y = mk()\n    let _ = get(Clash(v: n)) < y < 1\n    let _ = y.len()",
            ),
            vec![Code::CannotInfer],
        ),
        (
            "equal_prior_reported_open_stays_quiet",
            main_src(
                "    let n = 5\n    let y = mk()\n    let _ = P(a: get(Clash(v: n)), b: y) == 1\n    let _ = y.len()",
            ),
            vec![Code::CannotInfer],
        ),
        (
            "equal_prior_rhs_conflict_stays_quiet",
            main_src(
                "    let n = 5\n    let x = mk()\n    let z = mk()\n    let _ = get(Clash(v: n)) == P(a: x, b: z)\n    let a: u8 = x\n    let b: i64 = x\n    let k: i64 = n\n    let c: i64 = z\n    print(a)\n    print(b)\n    print(k)\n    print(c)",
            ),
            vec![Code::Mismatch],
        ),
        (
            "compare_open_sibling_reports_open_use",
            main_src(
                "    let n = 5\n    let y = []\n    let z = []\n    let _ = P(a: get(Clash(v: n)), b: y) < P(a: get(Clash(v: n)), b: z)",
            ),
            vec![Code::CannotInfer],
        ),
        (
            "equal_open_sibling_reports_open_use",
            main_src(
                "    let n = 5\n    let y = []\n    let z = []\n    let _ = P(a: get(Clash(v: n)), b: y) == P(a: get(Clash(v: n)), b: z)",
            ),
            vec![Code::CannotInfer],
        ),
    ];
    for (row, src, expected) in err_rows {
        let (_, ds) = checked(&src);
        let got: Vec<Code> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(got, expected, "row `{row}`: {ds:?}");
    }
}

#[test]
fn open_assoc_compare_equal_should_group_chain_and_point_at_non_none() {
    let main_src = |body: &str| format!("{OPEN_ASSOC_ERROR_COMMON}fn main() {{\n{body}\n}}\n");

    // Multi-operand compare mismatch groups matching operand types (`0` and `1`) into one group.
    let chain_src = main_src("    let n = 5\n    let _ = 0 < get(Clash(v: n)) < 1");
    let (_, chain_ds) = checked(&chain_src);
    assert_eq!(chain_ds.len(), 1, "chain mismatch should emit one error");
    assert_eq!(chain_ds[0].code(), Code::Mismatch);
    assert_eq!(
        chain_ds[0].secondary().len(),
        3,
        "chain JoinMismatch should attach all three operand spans across two type groups"
    );

    // `None == Some(open)` must blame the non-`None` operand span, not `None`.
    let none_src = main_src(
        "    let n = 5\n    let y = []\n    let _ = None == Some(P(a: get(Clash(v: n)), b: y))",
    );
    let rhs_start = none_src
        .find("Some(P(")
        .expect("test source should contain non-None operand");
    let (_, none_ds) = checked(&none_src);
    assert_eq!(
        none_ds.len(),
        1,
        "open sibling equality should emit one error"
    );
    assert_eq!(none_ds[0].code(), Code::CannotInfer);
    assert_eq!(
        none_ds[0].span().start(),
        rhs_start,
        "open sibling equality should point at the non-None side"
    );
}

const OPEN_ASSOC_REWRITE_COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct Custom { v: i64 }
extend Custom: Ord { fn less(self, other: Custom) -> bool { self.v < other.v } }
struct CustomClash<T> { v: T }
extend CustomClash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend CustomClash<u8>: Source { type Item = Custom; fn get(self) -> Custom { Custom(v: 1) } }
struct NoEq { _d: any Display }
struct OptNoEq<T> { v: T }
extend OptNoEq<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend OptNoEq<u8>: Source { type Item = NoEq?; fn get(self) -> NoEq? { None } }
struct OptAny<T> { v: T }
extend OptAny<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend OptAny<u8>: Source { type Item = (any Display)?; fn get(self) -> (any Display)? { None } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";

fn check_open_assoc_rewrite_main(body: &str) -> tir::Program {
    let src = format!("{OPEN_ASSOC_REWRITE_COMMON}fn main() {{\n{body}\n}}\n");
    let (program, ds) = checked(&src);
    assert!(ds.is_empty(), "program should check cleanly: {ds:?}");
    program.expect("clean program should produce TIR")
}

#[test]
fn open_assoc_deferred_rewrites_should_lower_compare_and_spilled_none() {
    let find_let_init = |program: &tir::Program, fn_name: &str, local_name: &str| {
        let func = program
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .expect("target function should exist");
        func.body
            .stmts
            .iter()
            .find_map(|stmt| match stmt {
                tir::Stmt::Let { local, init }
                    if func.locals[local.0].name.as_deref() == Some(local_name) =>
                {
                    Some(init.clone())
                }
                _ => None,
            })
            .expect("target let statement should exist")
    };

    // Settled 3-operand string compare lowers through `string_chain`, not raw `Compare`.
    let string_prog = check_open_assoc_rewrite_main(
        "    let n = 5\n    let a = \"a\" < get(Clash(v: n)) < \"z\"\n    print(a)",
    );
    let string_init = find_let_init(&string_prog, "main", "a");
    assert!(
        matches!(
            string_init.kind,
            tir::ExprKind::Block { .. }
                | tir::ExprKind::Binary {
                    op: tir::BinaryOp::And,
                    ..
                }
        ),
        "3-operand settled string compare should lower through string_chain"
    );

    // Settled written `Ord` compare lowers to a method call through `ordered_chain`.
    let ord_prog = check_open_assoc_rewrite_main(
        "    let n = 5\n    let a = get(CustomClash(v: n)) < get(CustomClash(v: n))\n    let x: u8 = n\n    print(a)\n    print(x)",
    );
    let ord_init = find_let_init(&ord_prog, "main", "a");
    assert!(
        matches!(ord_init.kind, tir::ExprKind::Call { .. }),
        "settled written Ord compare should lower to a method call"
    );

    // `None == { if flag { return }; get(OptNoEq(v: n)) }` spills the counted `None` operand.
    let spill_src = format!(
        "{OPEN_ASSOC_REWRITE_COMMON}fn f(flag: bool) {{\n    let n = 5\n    let a = None == {{ if flag {{ return }}; get(OptNoEq(v: n)) }}\n    let x: u8 = n\n    print(a)\n    print(x)\n}}\nfn main() {{ f(false) }}\n"
    );
    let (spill_prog, spill_ds) = checked(&spill_src);
    assert!(
        spill_ds.is_empty(),
        "spilled none compare should check cleanly: {spill_ds:?}"
    );
    let spill_init = find_let_init(
        &spill_prog.expect("clean spilled program should produce TIR"),
        "f",
        "a",
    );
    assert!(
        matches!(spill_init.kind, tir::ExprKind::Block { .. }),
        "deferred None compare with exiting RHS should spill into a block"
    );

    // Failed deferred compare on a non-`Ord` type must not clobber operands before move checking.
    let no_ord_move_src = format!(
        "{OPEN_ASSOC_REWRITE_COMMON}\
struct Token: NoCopy {{ v: i64 }}
struct NoOrd {{ v: i64 }}
struct NoOrdClash<T> {{ v: T }}
extend NoOrdClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}
extend NoOrdClash<u8>: Source {{ type Item = NoOrd; fn get(self) -> NoOrd {{ NoOrd(v: 1) }} }}
fn take<S: Source>(s: S, move _t: Token) -> S.Item {{ s.get() }}
fn main() {{
    let n = 5
    let t = Token(v: 1)
    let _ = take(NoOrdClash(v: n), move t) < take(NoOrdClash(v: n), move t)
    let x: u8 = n
    print(x)
}}
"
    );
    let (_, no_ord_ds) = checked(&no_ord_move_src);
    let no_ord_codes: Vec<Code> = no_ord_ds.iter().map(Diagnostic::code).collect();
    assert!(
        no_ord_codes.contains(&Code::NoOperator) && no_ord_codes.contains(&Code::UseAfterMove),
        "failed deferred non-Ord compare should preserve operands for move checks: {no_ord_ds:?}"
    );
}

#[test]
fn open_assoc_deferred_rewrites_should_lower_assert_compare_and_none_dispatch() {
    let find_assert_kind = |program: &tir::Program| {
        let func = program
            .functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function should exist");
        let mut exprs = Vec::new();
        func.body.exprs(&mut exprs);
        exprs
            .into_iter()
            .find_map(|expr| match &expr.kind {
                tir::ExprKind::Assert { kind, .. } => Some(kind.clone()),
                _ => None,
            })
            .expect("assert expression should exist")
    };

    // `assert(string < string)` keeps generated compare dispatch.
    let assert_str_prog =
        check_open_assoc_rewrite_main("    let n = 5\n    assert(get(Clash(v: n)) < \"z\")");
    assert!(
        matches!(
            find_assert_kind(&assert_str_prog),
            tir::AssertKind::Compare {
                dispatch: tir::AssertCompareDispatch::Generated,
                ..
            }
        ),
        "deferred string assert compare should keep Generated dispatch"
    );

    // `assert(Custom < Custom)` rewrites compare dispatch to `Method`.
    let assert_ord_prog = check_open_assoc_rewrite_main(
        "    let n = 5\n    assert(get(CustomClash(v: n)) < get(CustomClash(v: n)))\n    let x: u8 = n\n    print(x)",
    );
    assert!(
        matches!(
            find_assert_kind(&assert_ord_prog),
            tir::AssertKind::Compare {
                dispatch: tir::AssertCompareDispatch::Method { .. },
                ..
            }
        ),
        "deferred written Ord assert compare should rewrite dispatch to Method"
    );

    // `assert(opt_any == None)` and `assert(None == opt_any)` set `NonePresence` side flags.
    let assert_none_r = check_open_assoc_rewrite_main(
        "    let n = 5\n    assert(get(OptAny(v: n)) == None)\n    let x: u8 = n\n    print(x)",
    );
    assert!(
        matches!(
            find_assert_kind(&assert_none_r),
            tir::AssertKind::Compare {
                dispatch: tir::AssertCompareDispatch::NonePresence {
                    negated: false,
                    none_on_left: false,
                },
                ..
            }
        ),
        "deferred OptAny == None assert should set none_on_left = false"
    );
    let assert_none_l = check_open_assoc_rewrite_main(
        "    let n = 5\n    assert(None == get(OptAny(v: n)))\n    let x: u8 = n\n    print(x)",
    );
    assert!(
        matches!(
            find_assert_kind(&assert_none_l),
            tir::AssertKind::Compare {
                dispatch: tir::AssertCompareDispatch::NonePresence {
                    negated: false,
                    none_on_left: true,
                },
                ..
            }
        ),
        "deferred None == OptAny assert should set none_on_left = true"
    );
}

#[test]
fn open_assoc_eager_unify_should_write_back_normalized_expr_types() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct D<A, B> {
    a: A
    b: B
}
struct Q<A, B> {
    a: A
    b: B
}
extend<A: Eq, B: Eq> Q<A, B>: Eq {
    fn eq(self, other: Q<A, B>) -> bool { self.a == other.a && self.b == other.b }
}
extend<A: Ord, B: Ord> Q<A, B>: Ord {
    fn less(self, other: Q<A, B>) -> bool { self.a < other.a }
}
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows = [
        (
            "derived_eq_settles_n",
            main_src(
                "    let n = 5\n    let x: u8 = 5\n    let a = D(a: get(Clash(v: n)), b: n) == D(a: get(Clash(v: n)), b: x)\n    print(a)",
            ),
        ),
        (
            "bounded_lt_settles_n",
            main_src(
                "    let n = 5\n    let x: u8 = 5\n    let a = Q(a: get(Clash(v: n)), b: n) < Q(a: get(Clash(v: n)), b: x)\n    print(a)",
            ),
        ),
        (
            "assert_eq_and_lt_settle_n",
            main_src(
                "    let n = 5\n    let m = 5\n    let x: u8 = 5\n    assert(Q(a: get(Clash(v: n)), b: n) == Q(a: get(Clash(v: n)), b: x))\n    assert(Q(a: get(Clash(v: m)), b: m) < Q(a: get(Clash(v: m)), b: x))",
            ),
        ),
        (
            "nested_some_array_and_chain_settle_n",
            main_src(
                "    let n1 = 5\n    let n2 = 5\n    let n3 = 5\n    let x: u8 = 5\n    let a = Some(Q(a: get(Clash(v: n1)), b: n1)) == Some(Q(a: get(Clash(v: n1)), b: x))\n    let b = [Q(a: get(Clash(v: n2)), b: n2)] == [Q(a: get(Clash(v: n2)), b: x)]\n    let c = Q(a: get(Clash(v: n3)), b: n3) < Q(a: get(Clash(v: n3)), b: x) < Q(a: get(Clash(v: n3)), b: x)\n    print(a)\n    print(b)\n    print(c)",
            ),
        ),
    ];
    for (row, src) in rows {
        clean_row(row, &src);
    }
}

#[test]
fn open_assoc_sibling_unification_should_cover_optional_none_and_open_var() {
    let main_src = |body: &str| format!("{OPEN_ASSOC_ERROR_COMMON}fn main() {{\n{body}\n}}\n");
    let rows = [
        (
            "opt_rhs_double_unwrap",
            main_src(
                "    let n = 5\n    let ys = []\n    let a = Some(P(a: get(Clash(v: n)), b: ys)) == Some(Some(P(a: get(Clash(v: n)), b: [\"abc\"])))\n    for y in ys { print(y.len()) }\n    print(a)",
            ),
        ),
        (
            "local_none_eq_struct",
            main_src(
                "    let n = 5\n    let opt = None\n    let a = opt == P(a: get(Clash(v: n)), b: [\"abc\"])\n    if let Some(p) = opt {\n        for s in p.b { print(s.len()) }\n    }\n    print(a)",
            ),
        ),
        (
            "struct_eq_local_none",
            main_src(
                "    let n = 5\n    let opt = None\n    let a = P(a: get(Clash(v: n)), b: [\"abc\"]) == opt\n    if let Some(p) = opt {\n        for s in p.b { print(s.len()) }\n    }\n    print(a)",
            ),
        ),
        (
            "open_var_eq_struct",
            main_src(
                "    let n = 5\n    let y = mk()\n    if false {\n        let a = y == P(a: get(Clash(v: n)), b: [\"abc\"])\n        for s in y.b { print(s.len()) }\n        print(a)\n    }",
            ),
        ),
        (
            "open_var_lt_struct",
            main_src(
                "    let n = 5\n    let y = mk()\n    if false {\n        let a = y < P(a: get(Clash(v: n)), b: [\"abc\"])\n        for s in y.b { print(s.len()) }\n        print(a)\n    }",
            ),
        ),
        (
            "open_var_middle_chain_lt",
            main_src(
                "    let n = 5\n    let ys = []\n    let y = mk()\n    if false {\n        let a = P(a: get(Clash(v: n)), b: ys) < y < P(a: get(Clash(v: n)), b: [\"abc\"])\n        for s in ys { print(s.len()) }\n        print(a)\n    }",
            ),
        ),
        (
            "opt_lhs_single_unwrap, unchanged",
            main_src(
                "    let n = 5\n    let ys = []\n    let a = Some(P(a: get(Clash(v: n)), b: ys)) == P(a: get(Clash(v: n)), b: [\"abc\"])\n    for y in ys { print(y.len()) }\n    print(a)",
            ),
        ),
    ];
    for (row, src) in rows {
        clean_row(row, &src);
    }
}

#[test]
fn generic_and_associated_function_types_should_check_without_panicking() {
    // GIVEN generic functions, interface methods, and conformances using function types
    let rows = [
        (
            "generic param in function type",
            "fn apply<T>(f: (T) -> T, x: T) -> T { x }\nfn g(f: (i64) -> i64) -> i64 { apply(f, 1) }\nfn main() {}\n".to_string(),
            vec![],
        ),
        (
            "assoc type in function type",
            "interface Source {\n    type Item\n    fn apply(self, f: (Item) -> unit)\n}\nstruct S: Source {\n    type Item = i64\n    fn apply(self, f: (i64) -> unit) {}\n}\nfn main() {}\n".to_string(),
            vec![],
        ),
        (
            "cycle assoc with function type",
            "interface Source { type Item }\nstruct Box<T> { x: T }\nextend<T> Box<T>: Source { type Item = (T) -> unit }\nfn main() {}\n".to_string(),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn function_type_unification_object_safety_and_cycles_should_be_sound() {
    // GIVEN inference through a function type, `Self` inside `any`, and an infinite recursion
    let rows = [
        (
            "unify function types",
            "struct Hold<T> { cb: (T) -> unit }\nfn make<T>() -> Hold<T> { panic(\"x\") }\nfn run_fn(f: (i64) -> unit) {\n    let h = make()\n    let a = [h.cb, f]\n    let _ = a\n}\nfn main() {}\n".to_string(),
            vec![],
        ),
        (
            "any interface rejects Self in function type",
            "interface Bad { fn run(self, f: () -> Self) }\nfn takes(x: any Bad) {}\nfn main() {}\n".to_string(),
            vec![(Code::CannotBeAny, (2, 17))],
        ),
        (
            "infinite instantiation through function type",
            "type FnT<T> = () -> T\nfn recur<T>(n: i64) { if n > 0 { recur<FnT<T>>(n - 1) } }\nfn main() { recur<i64>(1) }\n".to_string(),
            vec![(Code::InstantiationCycle, (2, 34))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn function_type_join_should_not_misblame_fitting_open_leaf() {
    // GIVEN a join where `make()` returns `(A) -> unit` matching `[(T?) -> unit]`
    let src = "fn make<A>() -> (A) -> unit { panic(\"x\") }\nfn sink<T>(a: [(T?) -> unit], b: [(T?) -> unit]) {}\nfn run(g: (i64?) -> unit, h: (string?) -> unit) {\n    sink([make(), g], [h])\n}\nfn main() {}\n";
    // WHEN checked
    // THEN `make()` is not blamed as a misfit; only `g` (`i64`) and `h` (`string`) are blamed
    diagnostic(src, Code::Mismatch, (4, 5, "sink"), &[(4, 19), (4, 24)]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering all open local associated-type join forms and diagnostic shifts"
)]
fn open_assoc_join_should_defer_and_settle() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "repro_if_and_array_assoc_beside_lit",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let b = [get(Clash(v: n)), 1]\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
            vec![],
        ),
        (
            "reversed_if_and_array_lit_beside_assoc",
            main_src(
                "    let n = 5\n    let a = if true { 1 } else { get(Clash(v: n)) }\n    let b = [1, get(Clash(v: n))]\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
            vec![],
        ),
        (
            "concrete_i64_sibling_if_and_array",
            main_src(
                "    let n = 5\n    let k: i64 = 1\n    let a = if true { get(Clash(v: n)) } else { k }\n    let b = [get(Clash(v: n)), k]\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
            vec![],
        ),
        (
            "concrete_string_sibling_defaulted_via_final_kahn",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { \"yo\" }\n    let b = [get(Clash(v: n)), \"yo\"]\n    print(a)\n    print(b)",
            ),
            vec![],
        ),
        (
            "u8_item_literal_and_float_literal_sibling",
            format!(
                "{COMMON}\
struct U8Clash<T> {{ v: T }}\n\
extend U8Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend U8Clash<u8>: Source {{ type Item = u8; fn get(self) -> u8 {{ 10 }} }}\n\
struct F64Clash<T> {{ v: T }}\n\
extend F64Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64Clash<u8>: Source {{ type Item = f64; fn get(self) -> f64 {{ 1.5 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(U8Clash(v: n)) }} else {{ 10 }}\n\
    let b = if true {{ get(F64Clash(v: n)) }} else {{ 1.5 }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![],
        ),
        (
            "optional_some_sibling_wraps_assoc",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { Some(1) }\n    let b = [get(Clash(v: n)), Some(1)]\n    let x: u8 = n\n    print(a ?? 0)\n    print(b[0] ?? 0)\n    print(x)",
            ),
            vec![],
        ),
        (
            "optional_assoc_item_wraps_literal",
            format!(
                "{COMMON}\
struct OptClash<T> {{ v: T }}\n\
extend OptClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend OptClash<u8>: Source {{ type Item = i64?; fn get(self) -> i64? {{ Some(42) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(OptClash(v: n)) }} else {{ 1 }}\n\
    let b = [get(OptClash(v: n)), 1]\n\
    let x: u8 = n\n\
    print(a ?? 0)\n\
    print(b[0] ?? 0)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![],
        ),
        (
            "optional_assoc_item_beside_some_no_double_wrap",
            format!(
                "{COMMON}\
struct OptClash<T> {{ v: T }}\n\
extend OptClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend OptClash<u8>: Source {{ type Item = i64?; fn get(self) -> i64? {{ Some(42) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(OptClash(v: n)) }} else {{ Some(1) }}\n\
    let b = [get(OptClash(v: n)), Some(1)]\n\
    let x: u8 = n\n\
    let check_a: i64? = a\n\
    let check_b: [i64?] = b\n\
    print(check_a ?? 0)\n\
    print(check_b[0] ?? 0)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![],
        ),
        (
            "three_element_array_assoc_lit_some",
            main_src(
                "    let n = 5\n    let b = [get(Clash(v: n)), 1, Some(2)]\n    let x: u8 = n\n    let check: [i64?] = b\n    print(check[0] ?? 0)\n    print(x)",
            ),
            vec![],
        ),
        (
            "match_arms_assoc_beside_lit",
            main_src(
                "    let n = 5\n    let a = match 1 { 1 => get(Clash(v: n))\n _ => 1 }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![],
        ),
        (
            "if_let_else_assoc_beside_lit",
            main_src(
                "    let n = 5\n    let opt: i64? = Some(1)\n    let a = if let Some(v) = opt { get(Clash(v: n)) + v } else { 1 }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![],
        ),
        (
            "loop_break_values_assoc_beside_lit",
            main_src(
                "    let n = 5\n    let a = loop {\n        if true { break get(Clash(v: n)) }\n        break 1\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![],
        ),
        (
            "coalesce_some_assoc_beside_lit",
            main_src(
                "    let n = 5\n    let a = Some(get(Clash(v: n))) ?? 1\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_and_nested_array_and_if_of_array",
            main_src(
                "    let n = 5\n    let a = if true { if false { get(Clash(v: n)) } else { 1 } } else { 2 }\n    let b = [[get(Clash(v: n)), 1], [2]]\n    let c = if true { [get(Clash(v: n))] } else { [1] }\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(c)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_optional_array_lift",
            main_src(
                "    let n = 5\n    let b = [[get(Clash(v: n))], [Some(1)]]\n    let x: u8 = n\n    let check: [[i64?]] = b\n    print(check[0][0] ?? 0)\n    print(x)",
            ),
            vec![],
        ),
        (
            "openable_struct_wrapper_in_join",
            format!(
                "{COMMON}\
struct Box<T> {{ v: T }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ Box(v: get(Clash(v: n))) }} else {{ Box(v: 1) }}\n\
    let b = if true {{ Box(v: get(Clash(v: n))) }} else {{ Box(v: Some(1)) }}\n\
    let x: u8 = n\n\
    let check_a: Box<i64> = a\n\
    let check_b: Box<i64?> = b\n\
    print(check_a.v)\n\
    print(check_b.v ?? 0)\n\
    print(x)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "any_interface_sibling_boxes_assoc",
            format!(
                "{COMMON}\
interface Show {{ fn show(self) -> string }}\n\
struct S1 {{}}\n\
struct S2 {{}}\n\
extend S1: Show {{ fn show(self) -> string {{ \"s1\" }} }}\n\
extend S2: Show {{ fn show(self) -> string {{ \"s2\" }} }}\n\
struct ShowClash<T> {{ v: T }}\n\
extend ShowClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend ShowClash<u8>: Source {{ type Item = S1; fn get(self) -> S1 {{ S1() }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let s: any Show = S2()\n\
    let a = if true {{ get(ShowClash(v: n)) }} else {{ s }}\n\
    let x: u8 = n\n\
    print(a.show())\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![],
        ),
        (
            "two_distinct_open_locals_in_join",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { get(Clash(v: m)) }\n    let b = [get(Clash(v: n)), get(Clash(v: m))]\n    let x: u8 = n\n    let y: u8 = m\n    print(a)\n    print(b)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "two_stage_nested_assoc_in_join",
            "\
interface Inner<V> { type Out; fn out(self, _v: V) -> Self.Out }
struct Fixed {}
extend Fixed: Inner<i64> { type Out = string; fn out(self, _v: i64) -> string { \"no\" } }
extend Fixed: Inner<u8> { type Out = string; fn out(self, _v: u8) -> string { \"no\" } }
struct M {}
extend M: Inner<i64> { type Out = string; fn out(self, _v: i64) -> string { \"no\" } }
extend M: Inner<u8> { type Out = i64; fn out(self, _v: u8) -> i64 { 42 } }
interface Outer { type Mid; fn mid(self) -> Self.Mid }
struct Two<U> { u: U }
extend Two<i64>: Outer { type Mid = Fixed; fn mid(self) -> Fixed { Fixed() } }
extend Two<u8>: Outer { type Mid = M; fn mid(self) -> M { M() } }
fn step1<T: Outer>(t: T) -> T.Mid { t.mid() }
fn step2<X: Inner<V>, V>(x: X, v: V) -> X.Out { x.out(v) }
fn main() {
    let n = 5
    let m = 6
    let a = if true { step2(step1(Two(u: n)), m) } else { 1 }
    let x: u8 = n
    let y: u8 = m
    print(a)
    print(x)
    print(y)
}
"
            .to_string(),
            vec![],
        ),
        (
            "generic_call_id_some_box_of_if",
            format!(
                "{COMMON}\
struct Box<T> {{ v: T }}\n\
fn id<T>(x: T) -> T {{ x }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = id(if true {{ get(Clash(v: n)) }} else {{ 1 }})\n\
    let b = Some(if true {{ get(Clash(v: n)) }} else {{ 1 }})\n\
    let c = Box(v: if true {{ get(Clash(v: n)) }} else {{ 1 }})\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b ?? 0)\n\
    print(c.v)\n\
    print(x)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "generic_call_take_two_and_take_arr_and_void_drop_two",
            format!(
                "{COMMON}\
fn take_two<T>(a: T, _b: T) -> T {{ a }}\n\
fn take_arr<T>(a: [T], _b: [T]) -> [T] {{ a }}\n\
fn drop_two<T>(_a: T, _b: T) {{}}\n\
fn main() {{\n\
    let n = 5\n\
    let a = take_two(get(Clash(v: n)), 1)\n\
    let b = take_arr([get(Clash(v: n))], [1])\n\
    drop_two(get(Clash(v: n)), 1)\n\
    let x: u8 = n\n\
    print(a)\n\
    print(b)\n\
    print(x)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "generic_call_multi_param",
            format!(
                "{COMMON}\
fn pick_first<A, B>(x: A, _y: A, _z: B) -> A {{ x }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = pick_first(get(Clash(v: n)), 1, \"ok\")\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "join_used_before_settle",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let sum = a + 2\n    let a2 = if true { get(Clash(v: n)) } else { 1 }\n    let c: i64 = a2\n    let a3 = if true { get(Clash(v: n)) } else { 1 }\n    let c_opt: i64? = a3\n    let mut b = [get(Clash(v: n)), 1]\n    let first = b[0]\n    b.push(2)\n    print(if true { get(Clash(v: n)) } else { 1 })\n    let _ = if true { get(Clash(v: n)) } else { 1 }\n    let x: u8 = n\n    print(sum)\n    print(c)\n    print(c_opt ?? 0)\n    print(first)\n    print(x)",
            ),
            vec![],
        ),
        (
            "chained_joins_and_outer_coalesce",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let b = if true { a } else { Some(2) }\n    let c = (if true { Some(get(Clash(v: n))) } else { Some(1) }) ?? 2\n    let x: u8 = n\n    print(b ?? 0)\n    print(c)\n    print(x)",
            ),
            vec![],
        ),
        (
            "nested_if_in_compare_and_equal",
            main_src(
                "    let n = 5\n    let eq = (if true { get(Clash(v: n)) } else { 1 }) == 42\n    let lt = (if true { get(Clash(v: n)) } else { 1 }) < 100\n    let x: u8 = n\n    print(eq)\n    print(lt)\n    print(x)",
            ),
            vec![],
        ),
        (
            "side_effecting_cond_and_ambiguous_interface_in_scope",
            format!(
                "{COMMON}\
interface Alpha {{ fn tag(self) -> i64 }}\n\
interface Beta {{ fn tag(self) -> string }}\n\
struct Dual {{ v: i64 }}\n\
extend Dual: Alpha {{ fn tag(self) -> i64 {{ self.v }} }}\n\
extend Dual: Beta {{ fn tag(self) -> string {{ \"b\" }} }}\n\
fn side_cond() -> bool {{ print(\"cond\"); true }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if side_cond() {{ get(Clash(v: n)) }} else {{ 1 }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let d = Dual(v: 1)\n\
    let _: i64 = d.tag()\n\
}}\n"
            ),
            vec![],
        ),
        (
            "three_branch_if_else_if_and_diverging_panic_branch",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else if false { 1 } else { 2 }\n    let b = if true { get(Clash(v: n)) } else if false { panic(\"boom\") } else { 1 }\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
            vec![],
        ),
        (
            "spilled_array_with_exiting_element",
            format!(
                "{COMMON}\
fn run_default(flag: bool) {{\n\
    let n = 5\n\
    let b = [get(Clash(v: n)), {{ if flag {{ return }}\n \"yo\" }}]\n\
    print(b)\n\
}}\n\
fn run_u8(flag: bool) {{\n\
    let n = 5\n\
    let b = [get(Clash(v: n)), {{ if flag {{ return }}\n 1 }}]\n\
    let x: u8 = n\n\
    print(b)\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    run_default(false)\n\
    run_u8(false)\n\
}}\n"
            ),
            vec![],
        ),
        (
            "borrowed_nocopy_place_beside_exiting_deferred_join_arg",
            format!(
                "{COMMON}\
struct NcBox<T>: NoCopy {{ v: T }}\n\
fn take_nc<T: NoCopy>(_a: T, _b: T) -> i64 {{ 1 }}\n\
fn helper(flag: bool) -> i64 {{\n\
    let n = 5\n\
    let nb = NcBox(v: 1)\n\
    let r = take_nc(nb, if flag {{ return 0 }} else {{ NcBox(v: get(Clash(v: n))) }})\n\
    let x: u8 = n\n\
    print(nb.v)\n\
    print(x)\n\
    r\n\
}}\n\
fn main() {{ print(helper(false)) }}\n"
            ),
            vec![],
        ),
        (
            "dropped_unit_clash_if_without_else",
            format!(
                "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn check(c: bool) {{\n\
    let n = 5\n\
    if true {{ get(UnitClash(v: n)) }} else {{ if c {{ print(1) }} }}\n\
    let x: u8 = n\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    check(true)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![],
        ),
        (
            "u8_literal_overflow_after_settle",
            format!(
                "{COMMON}\
struct U8Clash<T> {{ v: T }}\n\
extend U8Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend U8Clash<u8>: Source {{ type Item = u8; fn get(self) -> u8 {{ 7 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(U8Clash(v: n)) }} else {{ 256 }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::IntegerDoesNotFit, (base + 5, 47))],
        ),
        (
            "f64_inexact_literal_after_settle",
            format!(
                "{COMMON}\
struct F64Clash<T> {{ v: T }}\n\
extend F64Clash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"no\" }} }}\n\
extend F64Clash<u8>: Source {{ type Item = f64; fn get(self) -> f64 {{ 1.5 }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(F64Clash(v: n)) }} else {{ 9007199254740993 }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NotExactlyF64, (base + 5, 48))],
        ),
        (
            "unconstrained_any_local_reports_single_e0050",
            format!(
                "{COMMON}\
struct OptBox<T> {{ v: T? }}\n\
extend OptBox<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend OptBox<u8>: Source {{ type Item = i64; fn get(self) -> i64 {{ 42 }} }}\n\
fn main() {{\n\
    let n = OptBox(v: None)\n\
    let a = if true {{ get(n) }} else {{ 1 }}\n\
    print(a)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::CannotInfer, (base + 4, 9))],
        ),
    ];
    error_rows(&rows);

    let conflict_src = main_src(
        "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let c: u8 = a\n    let x: u8 = n\n    print(c)\n    print(x)",
    );
    drop(diagnostic_row(
        "post_join_conflicting_type_use",
        &conflict_src,
        Code::Mismatch,
        (base + 2, 13, "if true { get(Clash(v: n)) } else { 1 }"),
        &[(base + 3, 17)],
    ));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged deferred-join control shapes"
)]
fn open_assoc_join_controls_should_stay_unchanged() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    clean_row(
        "if_none_sibling, unchanged",
        &main_src(
            "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { None }\n    let x: u8 = n\n    print(a ?? 0)\n    print(x)",
        ),
    );
    clean_row(
        "if_same_assoc, unchanged",
        &main_src(
            "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { get(Clash(v: n)) }\n    let x: u8 = n\n    print(a)\n    print(x)",
        ),
    );
    clean_row(
        "return_in_loop_still_defers, unchanged",
        &format!(
            "{COMMON}\
fn f(flag: bool) -> i64 {{\n\
    let n = 5\n\
    let a = loop {{\n\
        let q = [get(Clash(v: n)), if flag {{ return 1 }} else {{ 2 }}]\n\
        print(q)\n\
        break 3\n\
    }}\n\
    let x: u8 = n\n\
    print(x)\n\
    a\n\
}}\n\
fn main() {{ print(f(false)) }}\n"
        ),
    );
    clean_row(
        "inner_loop_break_in_member_still_defers, unchanged",
        &main_src(
            "    let n = 5\n    let a = loop {\n        let q = [get(Clash(v: n)), loop { break 2 }]\n        print(q)\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
        ),
    );
    clean_row(
        "any_agreed_branches_still_box, unchanged",
        &format!(
            "{COMMON}\
interface Seen {{ fn show(self) -> string }}\n\
struct Eye {{}}\n\
extend Eye: Seen {{ fn show(self) -> string {{ \"eye\" }} }}\n\
struct EyeClash<T> {{ v: T }}\n\
extend EyeClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend EyeClash<u8>: Source {{ type Item = Eye; fn get(self) -> Eye {{ Eye() }} }}\n\
fn show(s: any Seen) {{ print(s.show()) }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if n == 5 {{ get(EyeClash(v: n)) }} else {{ Eye() }}\n\
    show(a)\n\
    let x: u8 = n\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
        ),
    );
    clean_row(
        "some_unit_array_matches_concrete_twin, unchanged",
        &format!(
            "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn main() {{\n\
    let n = 5\n\
    let c = true\n\
    let a = Some([get(UnitClash(v: n)), if c {{ print(1) }}])\n\
    let x: u8 = n\n\
    if let Some(_) = a {{ print(\"ok\") }}\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
        ),
    );
    clean_row(
        "arm1_block_stmt_not_tail_control, unchanged",
        &format!(
            "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn main() {{\n\
    let n = 5\n\
    let c = true\n\
    let mut a = None\n\
    a = Some({{ if true {{ get(UnitClash(v: n)) }} else {{ if c {{ print(1) }} }}; 1 }})\n\
    let x: u8 = n\n\
    if let Some(v) = a {{ print(v) }}\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
        ),
    );
    let rows: Vec<(&str, String, Vec<Wanted>)> = vec![
        (
            "annotated_let_if_and_array, unchanged",
            main_src(
                "    let n = 5\n    let a: i64 = if true { get(Clash(v: n)) } else { 1 }\n    let b: [i64] = [get(Clash(v: n)), 1]\n    let x: u8 = n\n    print(a)\n    print(b)\n    print(x)",
            ),
            vec![
                (Code::Mismatch, (base + 2, 28)),
                (Code::Mismatch, (base + 3, 21)),
            ],
        ),
        (
            "bare_assoc_coalesce_e0048, unchanged",
            main_src(
                "    let n = 5\n    let a = get(Clash(v: n)) ?? 1\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::CoalesceNotOptional, (base + 2, 13))],
        ),
        (
            "issue_972_pair_field_order, unchanged",
            format!(
                "{COMMON}\
struct Pair<A, B> {{ a: A; b: B }}\n\
fn main() {{\n\
    let n = 5\n\
    let q: Pair<i64, u8> = Pair(a: get(Clash(v: n)), b: n)\n\
    print(q.a)\n\
    print(q.b)\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 3, 32))],
        ),
        (
            "valueless_if_without_else_in_deferred_join, unchanged",
            format!(
                "{COMMON}\
fn check(c: bool) {{\n\
    let n = 5\n\
    let a = if true {{ get(Clash(v: n)) }} else {{ if c {{ 1 }} }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n\
fn main() {{ check(true) }}\n"
            ),
            vec![(Code::NoValue, (base + 2, 45))],
        ),
        (
            "loop_break_valueless_if_in_deferred_join, unchanged",
            format!(
                "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = i64; fn get(self) -> i64 {{ 1 }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn check(c: bool) {{\n\
    let n = 5\n\
    let a = loop {{\n\
        if c {{ break get(UnitClash(v: n)) }}\n\
        break if c {{ 1 }}\n\
    }}\n\
    let x: u8 = n\n\
    let _ = a\n\
    print(x)\n\
}}\n\
fn main() {{\n\
    check(true)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::NoValue, (base + 7, 7))],
        ),
        (
            "double_opt_let_still_rejects_e0032, unchanged",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let c: i64?? = a\n    let x: u8 = n\n    let _ = c\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, &src, &expected);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of deferred-join loop-break regression shapes"
)]
fn open_assoc_join_loop_break_should_not_panic_or_miscompile() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn yes() -> bool { true }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "array_with_valued_break_in_loop",
            main_src(
                "    let n = 5\n    let a = loop {\n        let q = [get(Clash(v: n)), if n == 9 { break 1 } else { 2 }]\n        print(q)\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 17))],
        ),
        (
            "if_with_valued_break_in_loop",
            main_src(
                "    let n = 5\n    let a = loop {\n        let q = if yes() { get(Clash(v: n)) } else { if n == 9 { break 1 } else { 2 } }\n        print(q)\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 17))],
        ),
        (
            "coalesce_with_valued_break_in_loop",
            main_src(
                "    let n = 5\n    let a = loop {\n        let q = Some(get(Clash(v: n))) ?? if n == 9 { break 1 } else { 2 }\n        print(q)\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 40))],
        ),
        (
            "labeled_break_inside_while_in_outer_loop",
            main_src(
                "    let n = 5\n    let a = outer: loop {\n        while yes() {\n            let q = [get(Clash(v: n)), if n == 9 { break outer 1 } else { 2 }]\n            print(q)\n            break\n        }\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 4, 21))],
        ),
        (
            "bare_break_in_deferred_array_unit_opt",
            main_src(
                "    let n = 5\n    let a = if yes() {\n        loop {\n            let q = [get(Clash(v: n)), if n == 5 { break } else { 2 }]\n            print(q)\n            break\n        }\n    } else {\n        None\n    }\n    if let Some(_) = a { print(\"some\") } else { print(\"none\") }\n    let xx: u8 = n\n    print(xx)",
            ),
            vec![(Code::Mismatch, (base + 4, 21))],
        ),
        (
            "self_loop_break_in_break_value",
            main_src(
                "    let n = 5\n    let a = loop {\n        if yes() { break get(Clash(v: n)) }\n        break if n == 9 { break 1 } else { 2 }\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "loop_in_loop_break_outer",
            main_src(
                "    let n = 5\n    let a = outer: loop {\n        let b = loop {\n            if yes() { break get(Clash(v: n)) }\n            break if n == 9 { break outer 1 } else { 2 }\n        }\n        print(b)\n        break 3\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 3, 17))],
        ),
        (
            "loop_in_loop_bare_break_taken",
            main_src(
                "    let n = 5\n    let a = if yes() {\n        outer: loop {\n            let b = loop {\n                if !yes() { break get(Clash(v: n)) }\n                break if n == 5 { break outer } else { 2 }\n            }\n            print(b)\n            break\n        }\n    } else {\n        None\n    }\n    if let Some(_) = a { print(\"some\") } else { print(\"none\") }\n    let xx: u8 = n\n    print(xx)",
            ),
            vec![(Code::Mismatch, (base + 4, 21))],
        ),
        (
            "safemutcall_break_in_array",
            format!(
                "{COMMON}\
struct Counter {{ v: i64 }}\n\
extend Counter {{ fn add(mut self, y: i64) -> i64 {{ self.v = self.v + y; self.v }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let mut c: Counter? = Some(Counter(v: 1))\n\
    let a = loop {{\n\
        let q = [Some(get(Clash(v: n))), c?.add(if n == 9 {{ break 1 }} else {{ 2 }})]\n\
        print(q)\n\
        break 3\n\
    }}\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
    let _ = yes()\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 6, 9))],
        ),
        (
            "while_outer_loop_inner_loop_break",
            main_src(
                "    let n = 5\n    while yes() {\n        let a = outer: loop {\n            let b = loop {\n                if yes() { break get(Clash(v: n)) }\n                break if n == 9 { break outer 1 } else { 2 }\n            }\n            print(b)\n            break 3\n        }\n        print(a)\n        break\n    }\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 4, 21))],
        ),
        (
            "loop_break_return_control",
            main_src(
                "    let n = 5\n    let a = loop {\n        if yes() { break get(Clash(v: n)) }\n        break {\n            if !yes() { return }\n            2\n        }\n    }\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of post-join use shapes that must not invent a type"
)]
fn open_assoc_join_post_use_should_not_invent_type() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "any_accept_disagreeing_branches",
            format!(
                "{COMMON}\
interface Seen {{ fn show(self) -> string }}\n\
struct Eye {{}}\n\
struct Lid {{}}\n\
extend Eye: Seen {{ fn show(self) -> string {{ \"eye\" }} }}\n\
extend Lid: Seen {{ fn show(self) -> string {{ \"lid\" }} }}\n\
struct EyeClash<T> {{ v: T }}\n\
extend EyeClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend EyeClash<u8>: Source {{ type Item = Eye; fn get(self) -> Eye {{ Eye() }} }}\n\
fn show(s: any Seen) {{ print(s.show()) }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if n == 5 {{ get(EyeClash(v: n)) }} else {{ Lid() }}\n\
    show(a)\n\
    let x: u8 = n\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 11, 9))],
        ),
        (
            "push_opt_on_deferred_array",
            main_src(
                "    let n = 5\n    let mut a = [get(Clash(v: n)), 1]\n    a.push(Some(4))\n    let x: u8 = n\n    print(a)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 17))],
        ),
        (
            "arr_opt_let_on_deferred_array",
            main_src(
                "    let n = 5\n    let a = [get(Clash(v: n)), 1]\n    let c: [i64?] = a\n    let x: u8 = n\n    print(c)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "call_returning_arr_push_opt",
            format!(
                "{COMMON}\
fn take_arr_ret<T>(a: [T], _b: [T]) -> [T] {{ a }}\n\
fn main() {{\n\
    let n = 5\n\
    let mut a = take_arr_ret([get(Clash(v: n))], [1])\n\
    a.push(Some(4))\n\
    let x: u8 = n\n\
    print(a)\n\
    print(x)\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 3, 13))],
        ),
        (
            "mut_if_assign_some",
            main_src(
                "    let n = 5\n    let mut a = if true { get(Clash(v: n)) } else { 1 }\n    a = Some(4)\n    let x: u8 = n\n    print(a ?? 0)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 17))],
        ),
        (
            "mut_if_assign_lid_after_show",
            format!(
                "{COMMON}\
interface Seen {{ fn show(self) -> string }}\n\
struct Eye {{}}\n\
struct Lid {{}}\n\
extend Eye: Seen {{ fn show(self) -> string {{ \"eye\" }} }}\n\
extend Lid: Seen {{ fn show(self) -> string {{ \"lid\" }} }}\n\
struct EyeClash<T> {{ v: T }}\n\
extend EyeClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend EyeClash<u8>: Source {{ type Item = Eye; fn get(self) -> Eye {{ Eye() }} }}\n\
fn show(s: any Seen) {{ print(s.show()) }}\n\
fn main() {{\n\
    let n = 5\n\
    let mut a = if n == 5 {{ get(EyeClash(v: n)) }} else {{ Eye() }}\n\
    show(a)\n\
    a = Lid()\n\
    let x: u8 = n\n\
    show(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 11, 13))],
        ),
        (
            "deferred_eye_to_opt_any",
            format!(
                "{COMMON}\
interface Seen {{ fn show(self) -> string }}\n\
struct Eye {{}}\n\
struct Lid {{}}\n\
extend Eye: Seen {{ fn show(self) -> string {{ \"eye\" }} }}\n\
extend Lid: Seen {{ fn show(self) -> string {{ \"lid\" }} }}\n\
struct EyeClash<T> {{ v: T }}\n\
extend EyeClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend EyeClash<u8>: Source {{ type Item = Eye; fn get(self) -> Eye {{ Eye() }} }}\n\
fn show_opt(s: (any Seen)?) {{ if let Some(v) = s {{ print(v.show()) }} }}\n\
fn main() {{\n\
    let n = 5\n\
    let mut a = if n == 5 {{ get(EyeClash(v: n)) }} else {{ Eye() }}\n\
    show_opt(a)\n\
    a = Some(Lid())\n\
    let x: u8 = n\n\
    show_opt(a)\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 11, 13))],
        ),
        (
            "if_let_some_on_concrete_join",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    if let Some(v) = a { let y: i64 = v; print(y) }\n    let x: u8 = n\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "arr_of_a_then_arr_opt",
            main_src(
                "    let n = 5\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let arr = [a]\n    let b: [i64?] = arr\n    let x: u8 = n\n    print(b)\n    print(x)",
            ),
            vec![(Code::Mismatch, (base + 2, 13))],
        ),
        (
            "box_of_a_then_box_opt",
            format!(
                "{COMMON}\
struct Box<T> {{ v: T }}\n\
fn main() {{\n\
    let n = 5\n\
    let a = if true {{ get(Clash(v: n)) }} else {{ 1 }}\n\
    let mut b = Box(v: a)\n\
    b = Box(v: Some(4))\n\
    let x: u8 = n\n\
    print(b.v ?? 0)\n\
    print(x)\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 3, 9))],
        ),
        (
            "if_unit_to_opt_let_reports_e0032_not_e0043",
            format!(
                "{COMMON}\
struct UnitClash<T> {{ v: T }}\n\
extend UnitClash<i64>: Source {{ type Item = string; fn get(self) -> string {{ \"hi\" }} }}\n\
extend UnitClash<u8>: Source {{ type Item = unit; fn get(self) {{}} }}\n\
fn main() {{\n\
    let n = 5\n\
    let c = true\n\
    let a = if true {{ get(UnitClash(v: n)) }} else {{ if c {{ print(1) }} }}\n\
    let b: unit? = a\n\
    let x: u8 = n\n\
    if let Some(_) = b {{ print(\"ok\") }}\n\
    print(x)\n\
    let _ = get(Clash(v: 5))\n\
}}\n"
            ),
            vec![(Code::Mismatch, (base + 6, 9))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn open_assoc_join_result_ty_should_normalize_and_rewatch() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct OptClash<T> { v: T }
extend OptClash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend OptClash<u8>: Source { type Item = i64?; fn get(self) -> i64? { Some(42) } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn take_two<T>(a: T, _b: T) -> T { a }
";
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "both_default",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { \"x\" }\n    let arr = [a, get(Clash(v: m))]\n    print(arr)",
            ),
            vec![],
        ),
        (
            "n_before_m",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let arr = [a, get(Clash(v: m))]\n    let x: u8 = n\n    let y: u8 = m\n    print(arr)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "n_before_m_if",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let b = if true { a } else { get(Clash(v: m)) }\n    let x: u8 = n\n    let y: u8 = m\n    print(b)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "n_before_m_take_two",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let b = take_two(a, get(Clash(v: m)))\n    let x: u8 = n\n    let y: u8 = m\n    print(b)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "n_before_m_some_if",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let b = if true { a } else { Some(get(Clash(v: m))) }\n    let x: u8 = n\n    let y: u8 = m\n    print(b ?? 0)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
        (
            "opt_m_before_n",
            main_src(
                "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let arr = [a, get(OptClash(v: m))]\n    let y: u8 = m\n    let x: u8 = n\n    print(arr)\n    print(x)\n    print(y)",
            ),
            vec![],
        ),
    ];
    error_rows(&rows);

    let mismatch_src = main_src(
        "    let n = 5\n    let m = 6\n    let a = if true { get(Clash(v: n)) } else { 1 }\n    let arr = [a, get(Clash(v: m))]\n    let x: u8 = n\n    let y: i64 = m\n    print(arr)\n    print(x)\n    print(y)",
    );
    let base = COMMON.lines().count() + 1;
    drop(diagnostic_row(
        "n_before_m_mismatch",
        &mismatch_src,
        Code::Mismatch,
        (base + 3, 13, "if true { get(Clash(v: n)) } else { 1 }"),
        &[(base + 4, 19)],
    ));
}

#[test]
fn open_assoc_join_in_some_should_reject_valueless_unit_if() {
    const COMMON: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct UnitClash<T> { v: T }
extend UnitClash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend UnitClash<u8>: Source { type Item = unit; fn get(self) {} }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let base = COMMON.lines().count() + 1;
    let main_src = |body: &str| format!("{COMMON}fn main() {{\n{body}\n}}\n");
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "some_unit_if",
            main_src(
                "    let n = 5\n    let c = true\n    let a = Some(if true { get(UnitClash(v: n)) } else { if c { print(1) } })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 3, 58))],
        ),
        (
            "some_unit_match",
            main_src(
                "    let n = 5\n    let c = true\n    let a = Some(match true { true => get(UnitClash(v: n))\n false => if c { print(1) } })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 4, 11))],
        ),
        (
            "some_unit_loop",
            main_src(
                "    let n = 5\n    let c = true\n    let a = Some(loop {\n        if c { break get(UnitClash(v: n)) }\n        break if c { print(1) }\n    })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 5, 15))],
        ),
        (
            "some_unit_coalesce",
            main_src(
                "    let n = 5\n    let c = true\n    let a = Some(Some(get(UnitClash(v: n))) ?? if c { print(1) })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 3, 48))],
        ),
        (
            "arm1_none_assign_block",
            main_src(
                "    let n = 5\n    let c = true\n    let mut a = None\n    a = Some({ let z = 1; print(z); if true { get(UnitClash(v: n)) } else { if c { print(1) } } })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 4, 77))],
        ),
        (
            "arm1_none_assign_dbg",
            main_src(
                "    let n = 5\n    let c = true\n    let mut a = None\n    a = Some(dbg(if true { get(UnitClash(v: n)) } else { if c { print(1) } }))\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 4, 58))],
        ),
        (
            "arm1_none_assign_nested_block_dbg",
            main_src(
                "    let n = 5\n    let c = true\n    let mut a = None\n    a = Some({ dbg({ if true { get(UnitClash(v: n)) } else { if c { print(1) } } }) })\n    let x: u8 = n\n    if let Some(_) = a { print(\"ok\") }\n    print(x)",
            ),
            vec![(Code::NoValue, (base + 4, 62))],
        ),
    ];
    error_rows(&rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "checks wide array, if chain, and chained join scaling counters together"
)]
fn open_assoc_join_should_scale_linearly() {
    use std::fmt::Write;

    use crate::check::infer::DEFERRED_ASSOC_SCAN_NODES;
    use crate::check::join::PUT_BACK_STEPS;
    use crate::check::mut_args::DEFERRED_CHECK_STEPS;
    use crate::conformance::NORMALIZED;

    const DECLS: &str = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";

    // Base 8 measures n = 8..128 for the `else if` chain (under the 256 parser nesting limit).
    // The wide array uses 2*n = 16..256 elements, 8x above the 2-element base case.
    let build_wide = |n: usize| {
        let mut src = format!("{DECLS}fn main() {{\n    let k = 5\n    let arr = [1");
        for _ in 0..(2 * n) {
            src.push_str(", get(Clash(v: k))");
        }
        src.push_str("]\n    let chain = if false { 0 }");
        for _ in 0..n {
            src.push_str(" else if false { get(Clash(v: k)) }");
        }
        src.push_str(" else { 1 }\n    let u: u8 = k\n    print(arr[0])\n    print(chain)\n    print(u)\n}\n");
        src
    };
    let measure_wide_scan = |n: usize| {
        let src = build_wide(n);
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        clean(&src);
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(
        measure_wide_scan(8) > 0,
        "wide deferred array and if chain should tick DEFERRED_ASSOC_SCAN_NODES"
    );
    assert_near_linear_for_at(
        "wide deferred join DEFERRED_ASSOC_SCAN_NODES: ",
        8,
        measure_wide_scan,
    );
    let measure_wide_put_back = |n: usize| {
        let src = build_wide(n);
        PUT_BACK_STEPS.set(0);
        clean(&src);
        PUT_BACK_STEPS.get()
    };
    assert!(
        measure_wide_put_back(8) > 0,
        "wide deferred array and if chain should tick PUT_BACK_STEPS"
    );
    assert_near_linear_for_at(
        "wide deferred join PUT_BACK_STEPS: ",
        8,
        measure_wide_put_back,
    );

    // Base 16 measures k = 16, 32, 48, 128, and 256, 8x above the 2-join chain base case.
    let build_chain = |k: usize| {
        let mut src = format!("{DECLS}fn main() {{\n    let n = 5\n");
        let _ = writeln!(
            src,
            "    let j0 = if true {{ get(Clash(v: n)) }} else {{ 1 }}"
        );
        for i in 1..k {
            let prev = i - 1;
            let _ = writeln!(
                src,
                "    let j{i} = if true {{ get(Clash(v: n)) }} else {{ j{prev} }}"
            );
        }
        let last = k - 1;
        let _ = writeln!(
            src,
            "    let u: u8 = n\n    print(j{last})\n    print(u)\n}}"
        );
        src
    };
    let measure_chain_checks = |k: usize| {
        let src = build_chain(k);
        DEFERRED_CHECK_STEPS.set(0);
        clean(&src);
        DEFERRED_CHECK_STEPS.get()
    };
    assert!(
        measure_chain_checks(16) > 0,
        "chained deferred joins should tick DEFERRED_CHECK_STEPS"
    );
    assert_near_linear_for_at(
        "chained deferred joins DEFERRED_CHECK_STEPS: ",
        16,
        measure_chain_checks,
    );
    let measure_chain_put_back = |k: usize| {
        let src = build_chain(k);
        PUT_BACK_STEPS.set(0);
        clean(&src);
        PUT_BACK_STEPS.get()
    };
    assert!(
        measure_chain_put_back(16) > 0,
        "chained deferred joins should tick PUT_BACK_STEPS"
    );
    assert_near_linear_for_at(
        "chained deferred joins PUT_BACK_STEPS: ",
        16,
        measure_chain_put_back,
    );

    // Shared type DAG of depth `d` repeated across `m` deferred array members.
    // Base 8 measures `m = 8..128` for `DEFERRED_ASSOC_SCAN_NODES`.
    // Comparing `m = d` against `m = 1` at `d = 32, 64, 128` isolates deferred-join
    // `NORMALIZED` work (O(d * m) without memoization vs O(1) extra with memoization).
    let build_shared_dag = |d: usize, m: usize| {
        let mut src = format!(
            "{DECLS}struct Pair<A, B> {{ _a: A; _b: B }}\nfn main() {{\n    let n = 5\n    let p0 = Pair(_a: get(Clash(v: n)), _b: get(Clash(v: n)))\n"
        );
        for i in 1..d {
            let prev = i - 1;
            let _ = writeln!(src, "    let p{i} = Pair(_a: p{prev}, _b: p{prev})");
        }
        src.push_str("    let q0 = Pair(_a: 1, _b: 1)\n");
        for i in 1..d {
            let prev = i - 1;
            let _ = writeln!(src, "    let q{i} = Pair(_a: q{prev}, _b: q{prev})");
        }
        let last = d - 1;
        src.push_str("    let arr = [");
        for i in 0..m {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "p{last}");
        }
        let _ = writeln!(
            src,
            ", q{last}]\n    let u: u8 = n\n    print(arr.len())\n    print(u)\n}}"
        );
        src
    };
    let measure_dag_norm_extra = |d: usize| {
        let wide = build_shared_dag(d, d);
        NORMALIZED.set(0);
        clean(&wide);
        let wide_steps = NORMALIZED.get();
        let single = build_shared_dag(d, 1);
        NORMALIZED.set(0);
        clean(&single);
        let single_steps = NORMALIZED.get();
        wide_steps.saturating_sub(single_steps)
    };
    let n32 = measure_dag_norm_extra(32);
    let n64 = measure_dag_norm_extra(64);
    let n128 = measure_dag_norm_extra(128);
    assert!(
        n32 <= 32 * 4 && n64 <= 64 * 4 && n128 <= 128 * 4,
        "shared-DAG deferred join extra NORMALIZED should stay linear in d, not O(d * m): n32={n32}, n64={n64}, n128={n128}"
    );
    // Distinct subtypes of one shared DAG inside one deferred block member test `Normalizer`
    // memo sharing across `p0..p_{d-1}` (O(d^2) without `Normalizer` memo vs O(d) with it).
    let build_shared_subtypes = |d: usize, inside_deferred: bool| {
        let mut src = format!(
            "{DECLS}struct Pair<A, B> {{ _a: A; _b: B }}\nfn main() {{\n    let n = 5\n    let p0 = Pair(_a: get(Clash(v: n)), _b: get(Clash(v: n)))\n"
        );
        for i in 1..d {
            let prev = i - 1;
            let _ = writeln!(src, "    let p{i} = Pair(_a: p{prev}, _b: p{prev})");
        }
        src.push_str("    let q0 = Pair(_a: 1, _b: 1)\n");
        for i in 1..d {
            let prev = i - 1;
            let _ = writeln!(src, "    let q{i} = Pair(_a: q{prev}, _b: q{prev})");
        }
        let last = d - 1;
        if inside_deferred {
            src.push_str("    let arr = [{\n");
            for i in 0..d {
                let _ = writeln!(src, "        let _ = p{i}");
            }
            let _ = writeln!(src, "        p{last}\n    }}, q{last}]");
        } else {
            for i in 0..d {
                let _ = writeln!(src, "    let _ = p{i}");
            }
            let _ = writeln!(src, "    let arr = [p{last}, q{last}]");
        }
        src.push_str("    let u: u8 = n\n    print(u)\n    print(arr.len())\n}\n");
        src
    };
    let measure_subtypes_extra = |d: usize| {
        let inside = build_shared_subtypes(d, true);
        NORMALIZED.set(0);
        clean(&inside);
        let inside_steps = NORMALIZED.get();
        let outside = build_shared_subtypes(d, false);
        NORMALIZED.set(0);
        clean(&outside);
        let outside_steps = NORMALIZED.get();
        inside_steps.saturating_sub(outside_steps)
    };
    let sub32 = measure_subtypes_extra(32);
    let sub64 = measure_subtypes_extra(64);
    let sub128 = measure_subtypes_extra(128);
    assert!(
        sub32 <= 32 * 4 && sub64 <= 64 * 4 && sub128 <= 128 * 4,
        "shared-DAG distinct subtypes NORMALIZED delta should stay O(d), not O(d^2): sub32={sub32}, sub64={sub64}, sub128={sub128}"
    );
    let measure_dag_scan = |m: usize| {
        let src = build_shared_dag(32, m);
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        clean(&src);
        DEFERRED_ASSOC_SCAN_NODES.get()
    };
    assert!(
        measure_dag_scan(8) > 0,
        "shared-DAG deferred array should tick DEFERRED_ASSOC_SCAN_NODES"
    );
    assert_near_linear_for_at(
        "shared-DAG deferred join DEFERRED_ASSOC_SCAN_NODES: ",
        8,
        measure_dag_scan,
    );
}

#[test]
fn open_assoc_join_multi_stage_should_not_rescan_members() {
    use std::fmt::Write;

    use crate::check::join::VALUE_STEPS;

    // Multi-stage wakeup scaling: `s = 8, 16, 32` sequential locals in one `m = 64`-member join
    // must not walk all `m` members at each intermediate stage (`VALUE_STEPS` stays O(m), not
    // O(s * m)).
    const STEP_DECLS: &str = "\
interface Step<V> {
    type Next
    fn step(self, _v: V) -> Self.Next
}
struct Tok {}
extend Tok: Step<i64> { type Next = string; fn step(self, _v: i64) -> string { \"no\" } }
extend Tok: Step<u8> { type Next = Tok; fn step(self, _v: u8) -> Tok { Tok() } }
fn step<S: Step<V>, V>(s: S, v: V) -> S.Next { s.step(v) }
";
    let build_multi_stage = |s: usize, m: usize| {
        let mut src = format!("{STEP_DECLS}fn main() {{\n");
        for i in 0..s {
            let _ = writeln!(src, "    let n{i} = 5");
        }
        src.push_str("    let t0 = step(Tok(), n0)\n");
        for i in 1..s {
            let prev = i - 1;
            let _ = writeln!(src, "    let t{i} = step(t{prev}, n{i})");
        }
        let last = s - 1;
        let _ = write!(src, "    let arr = [t{last}");
        for _ in 1..m {
            src.push_str(", Tok()");
        }
        src.push_str("]\n");
        for i in 0..s {
            let _ = writeln!(src, "    let u{i}: u8 = n{i}\n    print(u{i})");
        }
        src.push_str("    print(arr.len())\n}\n");
        src
    };
    let measure_stage_values = |s: usize| {
        let src = build_multi_stage(s, 64);
        VALUE_STEPS.set(0);
        clean(&src);
        VALUE_STEPS.get()
    };
    let s8 = measure_stage_values(8);
    let s16 = measure_stage_values(16);
    let s32 = measure_stage_values(32);
    assert!(
        s8 > 0 && s32.saturating_sub(s8) <= 8 * (32 - 8),
        "multi-stage deferred join VALUE_STEPS should stay O(m), not O(s * m): s8={s8}, s16={s16}, s32={s32}"
    );
}

#[test]
fn open_assoc_join_should_handle_deep_nesting_on_small_stack() {
    use std::collections::VecDeque;

    use super::super::join::put_back_many;
    use crate::source::Span;

    // 300 nested `If` and `ArrayLit` frames overflow a 64 KiB thread stack without `ensure_stack`
    // in `scan_deferred_join_member` and `put_back_many`.
    const DEPTH: usize = 300;
    let leaf_span = Span::new(10, 20);
    let mut root = tir::Expr::placeholder(Type::I64, leaf_span, false, false);
    for i in 0..DEPTH {
        let span = Span::new(100 + i * 2, 101 + i * 2);
        if i % 2 == 0 {
            let cond = tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span);
            let ty = root.ty;
            let then_block = tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(root)),
                ty,
            };
            let else_block = tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(tir::Expr::new(tir::ExprKind::Unit, ty, span))),
                ty,
            };
            root = tir::Expr::new(
                tir::ExprKind::If {
                    cond: Box::new(cond),
                    then_block,
                    else_block: Some(Box::new(else_block)),
                    cover: None,
                },
                ty,
                span,
            );
        } else {
            let arr_ty = Type::array(root.ty);
            root = tir::Expr::new(tir::ExprKind::ArrayLit(vec![root]), arr_ty, span);
        }
    }
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let src = "fn main() {}\n";
            let program = parse_ok(src);
            let checker = Checker::new(&program, src, "");
            let mut leaf_tys = Vec::new();
            let mut any_optional = false;
            assert!(checker.scan_deferred_join_member(
                &mut root,
                &mut leaf_tys,
                true,
                &mut any_optional
            ));
            let mut pending: FxHashMap<Span, VecDeque<tir::Expr>> = FxHashMap::default();
            pending.insert(
                leaf_span,
                VecDeque::from([tir::Expr::new(tir::ExprKind::Int(42), Type::I64, leaf_span)]),
            );
            put_back_many(&mut root, &mut pending);
            assert!(pending.is_empty());
            root
        })
        .expect("small-stack test thread should spawn");
    let mut tree = handle
        .join()
        .expect("deeply nested deferred join scan and put_back_many should not overflow 64 KiB");
    // Drop iteratively on the main thread so dropping does not re-enter deep recursion.
    loop {
        match std::mem::replace(&mut tree.kind, tir::ExprKind::Unit) {
            tir::ExprKind::If { mut then_block, .. } => {
                tree = *then_block
                    .value
                    .take()
                    .expect("nested `If` should keep its value");
            }
            tir::ExprKind::ArrayLit(mut elems) => {
                tree = elems.pop().expect("nested array should keep its element");
            }
            tir::ExprKind::Int(42) => break,
            other => panic!("leaf should be replaced with `Int(42)`, found {other:?}"),
        }
    }
}

#[test]
fn open_assoc_join_with_error_member_should_not_defer_or_panic() {
    // GIVEN an unannotated `if` with an open local associated type beside a typed poisoned call
    let src = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn make_i64(_x: i64) -> i64 { 1 }
fn main() {
    let n = 5
    let _a = if true { get(Clash(v: n)) } else { make_i64(unknown_var) }
    let _x: u8 = n
}
";
    // WHEN checked
    // THEN `try_defer_join` refuses to defer and reports E0032 + E0033 with no panic
    codes_row(
        "error_member_does_not_defer",
        src,
        &[
            (Code::Mismatch, (12, 14)),
            (Code::BindingNotFound, (12, 59)),
        ],
    );
}

#[test]
fn open_assoc_join_call_part_optional_should_preserve_optionality() {
    // GIVEN a generic call with `[T]` parameters where one sibling element is `Some(1)`
    // AND an `if` join with a local `i64?` sibling inside `??`
    let src = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn take_arr<T>(a: [T], _b: [T]) -> T { a[0] }
fn main() {
    let n = 5
    let ys: [i64?] = [Some(1)]
    let t = take_arr([get(Clash(v: n))], ys)
    let a = t ?? 2
    let o: i64? = Some(1)
    let b = (if true { get(Clash(v: n)) } else { o }) ?? 2
    let x: u8 = n
    print(a)
    print(b)
    print(x)
}
";
    // WHEN checked
    // THEN both deferred joins preserve optionality so `??` checks clean without E0048
    clean(src);
}

#[test]
fn open_assoc_join_dropped_loop_valueless_break_should_check_clean() {
    // GIVEN a dropped `loop` whose `break` values mix `UnitClash` with a valueless `if`
    let src = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct UnitClash<T> { v: T }
extend UnitClash<i64>: Source { type Item = i64; fn get(self) -> i64 { 1 } }
extend UnitClash<u8>: Source { type Item = unit; fn get(self) {} }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn check(c: bool, d: bool) {
    let n = 5
    loop {
        if c { break get(UnitClash(v: n)) }
        break if c { if d { 1 } } else { print(1) }
    }
    let x: u8 = n
    print(x)
}
fn main() { check(true, false) }
";
    // WHEN checked
    // THEN the dropped loop settles cleanly without a false E0043
    clean(src);
}

#[test]
fn open_assoc_join_entry_tys_should_poison_siblings_and_order_final_kahn() {
    // GIVEN an earlier consumer deferred join watching `m`
    // AND a later producer deferred join watching `n` that settles `m` to `u8`
    let kahn_src = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Clash<T> { v: T }
extend Clash<i64>: Source { type Item = string; fn get(self) -> string { \"hi\" } }
extend Clash<u8>: Source { type Item = i64; fn get(self) -> i64 { 42 } }
struct ToU8<T> { v: T }
extend ToU8<i64>: Source { type Item = u8; fn get(self) -> u8 { 7 } }
extend ToU8<u8>: Source { type Item = string; fn get(self) -> string { \"no\" } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn main() {
    let n = 5
    let m = 6
    let c = if true { get(Clash(v: m)) } else { 1 }
    let p = if true { get(ToU8(v: n)) } else { m }
    print(c)
    print(p)
}
";
    // WHEN `FinalKahn` orders the deferred joins using `entry.tys`
    // THEN the later producer settles `n -> i64` and `m -> u8` before the earlier consumer runs
    clean(kahn_src);
}
