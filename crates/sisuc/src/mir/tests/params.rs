//! Borrowed-parameter inference: a parameter the function does not consume is borrowed, and a
//! call passes it in place. Each test reads the signature line, `x#0: borrow T` or `x#0: T`.

use std::fmt::Write as _;

use super::super::lower::{self, COUNTERS, DEDUPED, SEEDED};
use super::super::params::{FOLLOWED, LOOKED, TAIL_ARGUMENTS, VISITED, quiet};
use super::*;
use crate::tir::{FuncId, TypeArgs};

const KEEP: &str = "fn keep(p: [i64]) -> [i64] {\n    let q = p\n    q\n}";

const SIZE: &str = "fn size(xs: [i64]) -> i64 {\n    xs.len()\n}";

const SLEN: &str = "fn slen(s: string) -> i64 {\n    s.len()\n}";

const EXPR: &str = "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n    Mul(Expr, Expr)\n}";

/// The `f`/`g` pair of the tail rule: `f` hands `g` a fresh string in tail position.
const HAND_OVER: &str = "fn f(n: i64) -> i64 {\n    if n == 0 {\n        0\n    } else {\n        g(\"x{n}\", n - 1)\n    }\n}\n\
    fn g(s: string, n: i64) -> i64 {\n    if n == 0 {\n        s.len()\n    } else {\n        f(n - 1)\n    }\n}";

/// Asserts that function `name` of `printed` has the signature that starts with `head`.
fn signature(printed: &str, name: &str, head: &str) {
    let f = function(printed, name);
    assert!(f.starts_with(head), "`{head}` in\n{f}");
}

/// A function that only interpolates its parameter does not consume it: the parameter is
/// borrowed (ADR 0029, the amendment of 2026-11-09).
#[test]
fn an_interpolated_parameter_should_be_borrowed() {
    let printed = built("fn greet(name: string) -> string { \"hello {name}!\" }");
    signature(&printed, "greet", "fn greet(name#0: borrow string)");
}

#[test]
fn read_only_parameter_is_borrowed() {
    let printed = built(
        "fn name() -> string { \"n\" }\n\
         fn len(s: string) -> i64 {\n    print(s)\n    s.len()\n}\n\
         fn main() {\n    print(len(name()))\n}",
    );
    signature(&printed, "len", "fn len(s#0: borrow string)");
    let len = function(&printed, "len");
    assert!(!len.contains("release s#0"), "{len}");
    assert!(!len.contains("release? s#0"), "{len}");
    has(&printed, "main", &["= call len(_)\n    release _"]);
}

/// `dbg(s)` of a parameter reads it in place, and `len` reads the result in place: `s` stays
/// borrowed, and the function takes no copy.
#[test]
fn dbg_should_keep_a_parameter_borrowed() {
    let printed = built("fn show(s: string) {\n    print(dbg(s).len())\n}");
    signature(&printed, "show", "fn show(s#0: borrow string)");
    let show = function(&printed, "show");
    assert!(!show.contains("copy"), "{show}");
    assert!(!show.contains("release"), "{show}");
}

#[test]
fn parameter_kept_in_a_local_is_owned() {
    signature(&built(KEEP), "keep", "fn keep(p#0: [i64])");
}

/// A push writes the copy `a`, not the parameter: `xs` is owned through the `let mut`, as for any
/// other use of that binding.
#[test]
fn parameter_pushed_through_a_local_should_be_owned() {
    signature(
        &built("fn f(xs: [i64]) -> [i64] {\n    let mut a = xs\n    a.push(1)\n    a\n}"),
        "f",
        "fn f(xs#0: [i64])",
    );
}

/// The binding is only read, so only the named-assignment rule makes `p` owned.
#[test]
fn parameter_bound_to_a_local_is_owned() {
    let printed = built("fn bound(p: [i64]) -> i64 {\n    let q = p\n    q.len()\n}");
    signature(&printed, "bound", "fn bound(p#0: [i64])");
}

#[test]
fn stored_in_a_variant_parameter_is_owned() {
    let printed = built(&format!(
        "{EXPR}\nfn wrap_e(e: Expr) -> Expr {{ Expr.Add(e, Expr.Num(1)) }}"
    ));
    signature(&printed, "wrap_e", "fn wrap_e(e#0: Expr)");
}

#[test]
fn stored_parameter_should_be_owned() {
    let printed = built("struct B {\n    s: string\n}\nfn wrap(s: string) -> B { B(s: s) }");
    signature(&printed, "wrap", "fn wrap(s#0: string)");
}

#[test]
fn returned_parameter_is_owned() {
    signature(
        &built("fn id(s: string) -> string { s }"),
        "id",
        "fn id(s#0: string)",
    );
}

/// `pass` hands `xs` to `keep`, which owns it; `look` hands it to `size`, which borrows it, in
/// place.
#[test]
fn parameter_passed_to_an_owned_parameter_is_owned() {
    let printed = built(&format!(
        "{KEEP}\n{SIZE}\n\
         fn pass(xs: [i64]) -> [i64] {{ keep(xs) }}\n\
         fn look(xs: [i64]) -> i64 {{ size(xs) }}"
    ));
    signature(&printed, "pass", "fn pass(xs#0: [i64])");
    signature(&printed, "look", "fn look(xs#0: borrow [i64])");
    let look = function(&printed, "look");
    assert!(look.contains("call size(xs#0)"), "{look}");
    assert!(!look.contains("copy"), "{look}");
}

/// Review Focus 4: `a` stores `p`, and `b` only passes it to `a`, so both own it. The named
/// assignment after `a`'s call keeps it out of tail position: only the call edge carries
/// ownership from `b` to `a`. In the control group, nobody consumes `p`.
#[test]
fn ownership_should_flow_through_a_recursive_group() {
    let printed = built(
        "struct B {\n    s: string\n}\n\
         fn a(p: string, n: i64) -> B {\n    if n == 0 {\n        B(s: p)\n    } else {\n        let r = b(p, n - 1)\n        r\n    }\n}\n\
         fn b(p: string, n: i64) -> B {\n    a(p, n)\n}\n\
         fn c(p: string, n: i64) -> i64 {\n    if n == 0 {\n        p.len()\n    } else {\n        let r = d(p, n - 1)\n        r\n    }\n}\n\
         fn d(p: string, n: i64) -> i64 {\n    c(p, n)\n}",
    );
    signature(&printed, "a", "fn a(p#0: string");
    signature(&printed, "b", "fn b(p#0: string");
    signature(&printed, "c", "fn c(p#0: borrow string");
    signature(&printed, "d", "fn d(p#0: borrow string");
}

/// The tail rule: `walk` hands its own parameter a fresh string, so it owns it. `walk2` adds to
/// the result, so its call is not in tail position.
#[test]
fn tail_call_with_a_fresh_argument_makes_the_parameter_owned() {
    let printed = built(
        "fn walk(s: string, n: i64) -> i64 {\n    if n == 0 {\n        s.len()\n    } else {\n        walk(\"x{n}\", n - 1)\n    }\n}\n\
         fn walk2(s: string, n: i64) -> i64 {\n    if n == 0 {\n        s.len()\n    } else {\n        walk2(\"x{n}\", n - 1) + 1\n    }\n}",
    );
    signature(&printed, "walk", "fn walk(s#0: string");
    signature(&printed, "walk2", "fn walk2(s#0: borrow string");
}

/// A `loop {}` beside a tail call lowers to one self-looping block with no exit; the
/// tail rule must still see through it.
#[test]
fn tail_call_beside_a_closed_loop_keeps_the_tail_rule() {
    let printed = built(
        "fn walk(s: string, n: i64) -> i64 {\n    if n < 0 {\n        loop {}\n    }\n    if n == 0 {\n        s.len()\n    } else {\n        walk(\"x{n}\", n - 1)\n    }\n}",
    );
    signature(&printed, "walk", "fn walk(s#0: string");
}

/// The tail rule for a borrowed binding: `leftmost` passes `a`, which borrows from `e`, to its
/// own borrowed parameter in tail position, so `e` stays borrowed.
#[test]
fn tail_call_with_a_borrowed_binding_keeps_the_parameter_borrowed() {
    let printed = built(&format!(
        "{EXPR}\nfn leftmost(e: Expr) -> i64 {{\n    match e {{\n        Add(a, b) => leftmost(a)\n        Mul(a, b) => leftmost(a)\n        Num(n) => n\n    }}\n}}"
    ));
    signature(&printed, "leftmost", "fn leftmost(e#0: borrow Expr");
}

/// The tail rule's other side: `f` owns `e` (it hands `e` to `own`) and passes `a`, which
/// borrows from `e`, to `g` in tail position, so `g`'s `x` is owned: `f` hands `a`'s reference
/// over instead of releasing `e` after the call.
#[test]
fn tail_call_from_an_owned_root_hands_a_borrowed_binding_over() {
    let printed = built(&format!(
        "{EXPR}\nfn own(e: Expr) -> Expr {{\n    e\n}}\n\
         fn f(e: Expr, k: i64) -> i64 {{\n    if k == 0 {{\n        let o = own(e)\n        return 0\n    }}\n    match e {{\n        Add(a, _) => g(a, k - 1)\n        Mul(a, _) => g(a, k - 1)\n        Num(n) => n\n    }}\n}}\n\
         fn g(x: Expr, k: i64) -> i64 {{\n    f(Expr.Num(k), k)\n}}"
    ));
    signature(&printed, "f", "fn f(e#0: Expr");
    signature(&printed, "g", "fn g(x#0: Expr");
}

/// With `g`'s `s` owned, `f` hands its fresh string over and has nothing left to release. With
/// `+ 0`, the call is not in tail position: `s` is borrowed, and `f` releases the string.
#[test]
fn tail_rule_lets_the_caller_hand_over_its_argument() {
    let printed = built(HAND_OVER);
    signature(&printed, "g", "fn g(s#0: string");
    let f = function(&printed, "f");
    let call = f.find("call g(").expect("`f` should call `g`");
    let to_return = &f[call..call + f[call..].find("return").expect("a return after the call")];
    assert!(!to_return.contains("release"), "{f}");

    let control = built(&HAND_OVER.replace("g(\"x{n}\", n - 1)", "g(\"x{n}\", n - 1) + 0"));
    signature(&control, "g", "fn g(s#0: borrow string");
    has(&control, "f", &["= call g(", "\n    release _"]);
}

/// `concat` consumes its operand; no tail call is involved.
#[test]
fn concat_operand_is_owned() {
    let printed = built("fn grow(s: string) -> i64 {\n    let t = s + \"x\"\n    t.len()\n}");
    signature(&printed, "grow", "fn grow(s#0: string)");
}

/// Lowering pins `s` into a temporary, since the second argument reads it; the tail rule sees
/// the parameter through it.
#[test]
fn pinned_parameter_in_a_tail_call_stays_borrowed() {
    let printed = built(
        "fn walk(s: string, n: i64) -> i64 {\n    if n == 0 {\n        s.len()\n    } else {\n        walk(s, s.len() + n - 1)\n    }\n}",
    );
    signature(&printed, "walk", "fn walk(s#0: borrow string");
}

/// `f`'s committed binding is owned, not borrowed: it is a copy, so `g` must own it.
#[test]
fn tail_rule_skips_a_committed_binding() {
    let g = &HAND_OVER[HAND_OVER
        .find("fn g")
        .expect("`HAND_OVER` should define `g`")..];
    let printed = built(&format!(
        "enum E {{\n    V(string)\n}}\n\
         fn f(n: i64) -> i64 {{\n    match E.V(\"x{{n}}\") {{\n        V(s) => g(s, n)\n    }}\n}}\n{g}"
    ));
    signature(&printed, "g", "fn g(s#0: string");
}

/// Only the tail rule makes `s` owned: `walk` otherwise only prints it.
#[test]
fn unit_tail_call_makes_the_parameter_owned() {
    let printed = built(
        "fn walk(s: string, n: i64) {\n    if n > 0 {\n        walk(\"x{n}\", n - 1)\n    } else {\n        print(s)\n    }\n}",
    );
    signature(&printed, "walk", "fn walk(s#0: string");
}

/// Work after the call, in its block (`walk`) or in a block it reaches (`stroll`), means the call
/// is not in tail position, so passing a fresh string leaves `s` borrowed.
#[test]
fn call_followed_by_work_is_not_a_tail_call() {
    let printed = built(
        "fn walk(s: string, n: i64) {\n    if n > 0 {\n        walk(\"x{n}\", n - 1)\n        print(n)\n    } else {\n        print(s)\n    }\n}\n\
         fn stroll(s: string, n: i64) {\n    if n > 0 {\n        stroll(\"x{n}\", n - 1)\n    } else {\n        print(s)\n    }\n    print(n)\n}",
    );
    signature(&printed, "walk", "fn walk(s#0: borrow string");
    signature(&printed, "stroll", "fn stroll(s#0: borrow string");
}

/// A spill reads `es` into a temporary that the blocks around a `break` use. Pairs cannot drop a
/// copy whose release is in another block, so the read consumes `es`; `len_of`'s temporary lives
/// in one block and stays an alias.
#[test]
fn temporary_used_in_another_block_consumes_its_local() {
    let printed = built(
        "fn h(a: [i64], b: i64) -> i64 { a.len() + b }\n\
         fn count(es: [i64], c: bool) -> i64 {\n    let mut n = 0\n    for i in 0..3 {\n        n += h(es, if c { break } else { 1 })\n    }\n    n\n}\n\
         fn len_of(es: [i64]) -> i64 { es.len() }",
    );
    signature(&printed, "count", "fn count(es#0: [i64], c#1: bool)");
    signature(&printed, "len_of", "fn len_of(es#0: borrow [i64])");
}

/// The loop reads `xs` in place, so `total` does not consume it and its caller retains nothing.
#[test]
fn for_over_a_parameter_should_borrow_it() {
    let printed = built(
        "fn total(xs: [i64]) -> i64 {\n    let mut s = 0\n    for x in xs { s += x }\n    s\n}\n\
         fn main() {\n    let xs = [1, 2, 3]\n    print(total(xs) + total(xs))\n}",
    );
    signature(&printed, "total", "fn total(xs#0: borrow [i64])");
    let total = function(&printed, "total");
    assert!(!total.contains("release"), "{total}");
    let main = function(&printed, "main");
    assert!(!main.contains("copy"), "{main}");
}

/// The body writes `ys`, so the loop must visit a copy of it.
#[test]
fn for_over_a_place_that_can_change_should_read_a_copy() {
    let printed = built(
        "fn doubled(xs: [i64]) -> i64 {\n    let mut ys = xs\n    let mut s = 0\n    for y in ys {\n        ys[0] = y + 1\n        s += y\n    }\n    s\n}",
    );
    signature(&printed, "doubled", "fn doubled(xs#0: [i64])");
    has(&printed, "doubled", &["_ = copy ys#"]);
}

/// An immutable struct field is read in place by `for`. A mutable struct field copies into a
/// temp and releases that temp at loop exit before later writes in the same block.
#[test]
fn for_over_a_struct_field_should_release_copy_at_loop_exit() {
    let printed = built(
        "struct In { xs: [i64] }\n\
         struct T { i: In }\n\
         fn fixed() -> i64 {\n    let t = T(i: In(xs: [1, 2]))\n    let mut s = 0\n    for x in t.i.xs { s += x }\n    s\n}\n\
         fn changed() -> i64 {\n    let mut t = T(i: In(xs: [1, 2]))\n    let mut s = 0\n    for x in t.i.xs { s += x }\n    t.i.xs.push(3)\n    s\n}",
    );
    let fixed = function(&printed, "fixed");
    assert!(fixed.contains("borrow t#0.i.xs"), "{fixed}");
    let changed = function(&printed, "changed");
    assert!(changed.contains("copy t#0.i.xs"), "{changed}");
    let exit_part = changed
        .split("bb3:")
        .nth(1)
        .expect("changed should have exit block bb3");
    let exit_release = exit_part
        .find("end ")
        .or_else(|| exit_part.find("release "))
        .expect("bb3 should release array temp");
    let exit_push = exit_part
        .find("push ")
        .expect("bb3 should run later push after loop exit");
    assert!(
        exit_release < exit_push,
        "array temp should be released before later write:\n{changed}"
    );
}

/// The inner `match` tests the binding `x` of the outer arm in place, so `e` is not taken apart.
#[test]
fn match_on_a_binding_of_a_match_on_a_parameter_should_borrow_it() {
    let printed = built(
        "enum C {\n    C1(string)\n    C2\n}\nenum E {\n    B(C)\n    A\n}\n\
         fn d(e: E) -> i64 {\n    match e {\n        B(x) => match x {\n            C1(_) => 1\n            _ => 2\n        }\n        _ => 0\n    }\n}",
    );
    signature(&printed, "d", "fn d(e#0: borrow E)");
    let d = function(&printed, "d");
    assert!(!d.contains("take_apart") && !d.contains("release"), "{d}");
}

/// A parameter that the function consumes is owned, so the binding is not borrowed and the
/// inner `match` takes its scrutinee apart as before.
#[test]
fn match_on_a_binding_of_a_match_on_an_owned_parameter_should_take_it_apart() {
    let printed = built(
        "enum C {\n    C1(string)\n    C2\n}\nenum E {\n    B(C)\n    A\n}\n\
         fn d(e: E) -> E {\n    match e {\n        B(x) => match x {\n            C1(_) => E.A\n            _ => e\n        }\n        _ => e\n    }\n}",
    );
    signature(&printed, "d", "fn d(e#0: E)");
    has(&printed, "d", &["take_apart"]);
}

/// An `if` expression's result is assigned on each path, so each assignment consumes.
#[test]
fn join_result_makes_the_parameter_owned() {
    let printed = built(
        "fn pick_s(p: string, q: string, c: bool) {\n    print(if c { p } else { q })\n}\n\
         fn len_of(p: string) -> i64 { p.len() }",
    );
    signature(&printed, "pick_s", "fn pick_s(p#0: string, q#1: string");
    signature(&printed, "len_of", "fn len_of(p#0: borrow string)");
}

/// Review Focus 1: the C entry point passes `main` an owned array and releases nothing after.
#[test]
fn main_keeps_its_parameter_owned() {
    let printed = built("fn main(args: [string]) {\n    print(args.len())\n}");
    signature(&printed, "main", "fn main(args#0: [string])");
}

/// `xs`'s last use is the call: it moves into a temporary that the caller releases after.
#[test]
fn last_use_passed_to_a_borrowed_parameter_is_released_after_the_call() {
    let printed = built(&format!(
        "{SIZE}\nfn f() -> i64 {{\n    let xs = [1]\n    size(xs)\n}}"
    ));
    has(
        &printed,
        "f",
        &["_ = move xs#0", "\n    _ = call size(_)\n    release _"],
    );
}

/// Review Focus 3: a call may replace an element, so it is copied before the call.
#[test]
fn element_passed_to_a_borrowed_parameter_is_copied() {
    let printed = built(&format!(
        "{SLEN}\nfn f(ws: [string]) -> i64 {{ slen(ws[0]) }}"
    ));
    has(
        &printed,
        "f",
        &["copy ws#0[0]", "call slen(_)", "\n    release _"],
    );
}

/// The caller's releases after each call to a borrowed parameter still elaborate: none is left
/// conditional.
#[test]
fn calls_to_borrowed_parameters_keep_elaborated_releases() {
    let printed = built(&format!(
        "{SIZE}\nfn twice(c: bool) -> i64 {{\n    let xs = [1]\n    if c {{\n        return size(xs)\n    }}\n    size(xs) + size(xs)\n}}"
    ));
    signature(&printed, "size", "fn size(xs#0: borrow [i64])");
    let twice = function(&printed, "twice");
    assert!(!twice.contains("release?"), "{twice}");
}

/// One search covers the whole program: around a cycle of `n` functions, each passing its
/// parameter to the next, the last's named local makes every parameter owned, and the edges
/// the search follows grow with `n`, not with `n` times the cycle's length.
#[test]
fn infer_visits_each_edge_once() {
    let followed = |n: usize| {
        let mut chain = String::new();
        for i in 0..n - 1 {
            write!(
                chain,
                "fn h{i}(p: string, k: i64) -> i64 {{\n    if k == 0 {{\n        0\n    }} else {{\n        h{}(p, k - 1) + 1\n    }}\n}}\n",
                i + 1
            )
            .expect("writing to a `String` should not fail");
        }
        let src = format!(
            "{chain}fn h{}(p: string, k: i64) -> i64 {{\n    let q = p\n    h0(q, k) + 1\n}}",
            n - 1
        );
        let program = checked(&src);
        FOLLOWED.set(0);
        let printed = print(&build(&program), &program);
        let count = FOLLOWED.get();
        for i in 0..n {
            signature(&printed, &format!("h{i}"), &format!("fn h{i}(p#0: string"));
        }
        count
    };
    let (fifty, two_hundred) = (followed(50), followed(200));
    assert!(
        two_hundred <= 5 * fifty,
        "{fifty} edges for 50, {two_hundred} for 200"
    );
}

const TREE_REWRITE: &str = include_str!("../../../../../bench/features/tree_rewrite/main.sisu");

/// Part 4 alone infers `simplify`'s `e` borrowed: `e` reaches only a tail call to itself and
/// calls whose results go into new boxes. Its `Add(l, r)` arm takes two boxes apart and builds
/// an `Add`, so the seed keeps `e` owned, and the `Add` is built into the arm's two tokens.
#[test]
fn parameter_whose_box_is_reused_stays_owned() {
    let printed = built(TREE_REWRITE);
    signature(&printed, "simplify", "fn simplify(e#0: Expr)");
    has(
        &printed,
        "simplify",
        &["= variant Expr.Add(move _, move _) into [_, _]"],
    );
    let printed = built(include_str!("../../../tests/run/enum_alloc_rewrite.sisu"));
    signature(&printed, "swap", "fn swap(e#0: Expr)");
    // `Cons` has one boxed field, after an inline one, and `xs` is the second parameter.
    let printed = built(
        "enum L {\n    Nil\n    Cons(i64, L)\n}\n\
         fn bump(k: i64, xs: L) -> L {\n    match xs {\n        Cons(h, t) => L.Cons(h + k, L.Nil)\n        Nil => L.Nil\n    }\n}",
    );
    signature(&printed, "bump", "fn bump(k#0: i64, xs#1: L)");
    has(
        &printed,
        "bump",
        &["= variant L.Cons(_, move _) into [-, _]"],
    );
}

/// `weigh` and `eval` test `e`'s boxes, but no arm builds a box, so `e` stays borrowed. In
/// `split`, the arms that test boxes build none, and the arm that builds one tests none. In
/// `other`, the arm that tests boxes of `Expr` builds a box of `G`.
#[test]
fn parameter_only_read_stays_borrowed() {
    signature(&built(TREE_REWRITE), "weigh", "fn weigh(e#0: borrow Expr)");
    let printed = built(include_str!(
        "../../../../../bench/features/enum_match/main.sisu"
    ));
    signature(&printed, "eval", "fn eval(e#0: borrow Expr)");
    let printed = built(&format!(
        "{EXPR}\nenum G {{\n    Leaf\n    Node(G)\n}}\n\
         fn split(e: Expr) -> Expr {{\n    match e {{\n        Add(l, r) => Expr.Num(1)\n        Num(n) => Expr.Add(Expr.Num(n), Expr.Num(0))\n        Mul(l, r) => Expr.Num(2)\n    }}\n}}\n\
         fn other(e: Expr) -> G {{\n    match e {{\n        Add(l, r) => G.Node(G.Leaf)\n        _ => G.Leaf\n    }}\n}}"
    ));
    signature(&printed, "split", "fn split(e#0: borrow Expr)");
    signature(&printed, "other", "fn other(e#0: borrow Expr)");
}

const INTERP: &str = include_str!("../../../../../bench/features/interp/main.sisu");

/// `simplify` and `simplify_stmt` take an owned tree apart and rebuild the nodes that do not
/// fold, so the rebuilt `Add` and `Seq` go into the boxes their arms took apart.
#[test]
fn interp_simplify_should_reuse_the_boxes_it_takes_apart() {
    let printed = built(INTERP);
    signature(&printed, "simplify", "fn simplify(e#0: Expr)");
    has(
        &printed,
        "simplify",
        &["= variant Expr.Add(move _, move _) into [_, _]"],
    );
    signature(&printed, "simplify_stmt", "fn simplify_stmt(s#0: Stmt)");
    has(
        &printed,
        "simplify_stmt",
        &["= variant Stmt.Seq(move _, move _) into [_, _]"],
    );
}

#[test]
fn interp_evaluator_and_count_should_borrow_the_tree() {
    let printed = built(INTERP);
    signature(&printed, "eval", "fn eval(e#0: borrow Expr");
    signature(&printed, "run", "fn run(s#0: borrow Stmt");
    signature(&printed, "count", "fn count(s#0: borrow Stmt)");
}

/// The arm of `REBUILT` takes two boxes apart and builds a box of their enum.
const REBUILT: &str = "match e {\n        Add(l, r) => Expr.Add(Expr.Num(1), Expr.Num(2))\n        _ => Expr.Num(0)\n    }";

/// `rebuilt` matches its parameter, so the seed keeps it owned. `Holder.rebuilt` matches a field
/// of `self`, not `self` itself, so `self` stays borrowed.
#[test]
fn match_on_a_field_should_not_be_seeded() {
    let printed = built(&format!(
        "{EXPR}\nfn rebuilt(e: Expr) -> Expr {{\n    {REBUILT}\n}}\n\
         struct Holder {{\n    e: Expr\n    tag: string\n\n    fn rebuilt(self) -> Expr {{\n        {}\n    }}\n}}",
        REBUILT.replace("match e", "match self.e")
    ));
    signature(&printed, "rebuilt", "fn rebuilt(e#0: Expr)");
    signature(
        &printed,
        "Holder.rebuilt",
        "fn Holder.rebuilt(self#0: borrow Holder)",
    );
}

/// The `match` rebuilds a box, but `rebuilt` reads `e` after it, so the `match` is not its last
/// use: nothing is reused and `e` stays borrowed, and `main` lends `t` in place.
#[test]
fn parameter_read_after_the_match_should_stay_borrowed() {
    let printed = built(&format!(
        "{EXPR}\nfn size(e: Expr) -> i64 {{\n    match e {{\n        Num(_) => 1\n        \
         Add(l, r) => size(l) + size(r) + 1\n        Mul(l, r) => size(l) + size(r) + 1\n    }}\n}}\n\
         fn rebuilt(e: Expr) -> i64 {{\n    let x = {REBUILT}\n    size(x) + size(e)\n}}\n\
         fn main() {{\n    let t = Expr.Add(Expr.Num(1), Expr.Num(2))\n    \
         print(rebuilt(t) + size(t))\n}}"
    ));
    signature(&printed, "rebuilt", "fn rebuilt(e#0: borrow Expr)");
    has(&printed, "main", &["call rebuilt(t#0)"]);
}

/// A guard and another arm read `e` after the scrutinee, so each keeps `e` borrowed.
#[test]
fn parameter_read_in_a_guard_or_another_arm_should_stay_borrowed() {
    let size = "fn size(e: Expr) -> i64 {\n    match e {\n        Num(_) => 1\n        \
                Add(l, r) => size(l) + size(r) + 1\n        Mul(l, r) => size(l) + size(r) + 1\n    }\n}";
    let guard = REBUILT.replace("Add(l, r) =>", "Add(l, r) if size(e) > 1 =>");
    let other = REBUILT.replace("_ => Expr.Num(0)", "_ => Expr.Num(size(e))");
    for arms in [guard, other] {
        let printed = built(&format!(
            "{EXPR}\n{size}\nfn rebuilt(e: Expr) -> Expr {{\n    {arms}\n}}"
        ));
        signature(&printed, "rebuilt", "fn rebuilt(e#0: borrow Expr)");
    }
}

/// The loop runs the `match` on `e` again, so the `match` is not the last use of `e`.
#[test]
fn parameter_matched_in_a_loop_should_stay_borrowed() {
    let printed = built(&format!(
        "{EXPR}\nfn rebuilt(e: Expr) -> Expr {{\n    let mut acc = Expr.Num(0)\n    \
         for _ in 0..3 {{\n        acc = {REBUILT}\n    }}\n    acc\n}}"
    ));
    signature(&printed, "rebuilt", "fn rebuilt(e#0: borrow Expr)");
}

/// Lowers `f` of `src` with every parameter borrowed: `SEEDED`, `DEDUPED`, `COUNTERS` and the
/// parameters marked in `reuses`. The front end recurses once per nested `match`, so it runs on
/// a stack of the compiler's own size; the counters are that thread's.
fn seed_counts(src: &str) -> (usize, usize, usize, Vec<bool>) {
    crate::on_compiler_stack(|| {
        let program = checked(src);
        let id = (program.functions.iter())
            .position(|f| f.name == "f")
            .expect("the program should define `f`");
        let borrowed = vec![true; program.functions[id].params.len()];
        SEEDED.set(0);
        DEDUPED.set(0);
        let (_, _, reuses) = lower::function(
            &program,
            FuncId(id),
            &borrowed,
            &mut Written::default(),
            false,
            Takes::On,
        );
        (SEEDED.get(), DEDUPED.get(), COUNTERS.get(), reuses)
    })
}

/// GIVEN nested `match` arms, wide boxed enum, struct, and optional fields
/// WHEN lowering counts reuse seeds
/// THEN seeding and deduplication scale linearly in the number of fields and arms
#[test]
fn reuse_seeding_should_scale_linearly() {
    let n = 40;
    let params: Vec<String> = (0..n).map(|i| format!("e{i}: Expr")).collect();
    let mut lets = String::new();
    for i in 0..n {
        writeln!(lets, "let b{i} = Expr.Add(Expr.Num({i}), Expr.Num(0))")
            .expect("writing to a `String` should not fail");
    }
    let mut body = format!("{{\n{lets}Expr.Num(0)\n}}");
    for i in (0..n).rev() {
        body = format!("match e{i} {{\n    Add(l{i}, r{i}) => {body}\n    _ => Expr.Num({i})\n}}");
    }
    let nested = format!("fn f({}) -> Expr {{\n{body}\n}}", params.join(", "));
    let (seeded, _, counters, reuses) = seed_counts(&format!("{EXPR}\n{nested}"));
    assert_eq!(seeded, n + 2 * n);
    assert_eq!(counters, 1);
    assert_eq!(reuses, vec![true; n]);

    let (mut unrelated, mut enums) = (String::new(), String::new());
    for i in 0..n {
        writeln!(unrelated, "enum U{i} {{\n    A\n}}")
            .expect("writing to a `String` should not fail");
        writeln!(enums, "enum F{i} {{\n    Nil\n    Back(Root)\n}}")
            .expect("writing to a `String` should not fail");
    }
    let (seeded, _, counters, _) = seed_counts(&format!("{unrelated}{EXPR}\n{nested}"));
    assert_eq!((seeded, counters), (n + 2 * n, 1));

    let fs: Vec<String> = (0..n).map(|i| format!("F{i}")).collect();
    let bindings: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
    let nils: Vec<String> = (0..n).map(|i| format!("F{i}.Nil")).collect();
    let wide = format!(
        "enum Root {{\n    Nil\n    All({})\n}}\n{enums}\
         fn f(r: Root) -> Root {{\n    match r {{\n        All({}) => Root.All({})\n        Nil => Root.Nil\n    }}\n}}",
        fs.join(", "),
        bindings.join(", "),
        nils.join(", ")
    );
    let (_, deduped, counters, reuses) = seed_counts(&wide);
    assert_eq!((deduped, counters), (2 * n, n));
    assert_eq!(reuses, vec![true]);

    let (mut structs, mut struct_fields, mut struct_args) = (String::new(), Vec::new(), Vec::new());
    for i in 0..n {
        writeln!(structs, "struct S{i} {{\n    back: Root\n}}")
            .expect("writing to a `String` should not fail");
        struct_fields.push(format!("s{i}: S{i}"));
        struct_args.push(format!("s{i}: a{i}"));
    }
    let struct_wide = format!(
        "enum Root {{\n    Nil\n    All({})\n    Wrap(Holder)\n}}\n{structs}\
         struct Holder {{\n    {}\n}}\n\
         fn f(r: Root) -> Holder {{\n    match r {{\n        All({}) => Holder({})\n        _ => panic(\"x\")\n    }}\n}}",
        (0..n)
            .map(|i| format!("S{i}"))
            .collect::<Vec<_>>()
            .join(", "),
        struct_fields.join("\n    "),
        bindings.join(", "),
        struct_args.join(", "),
    );
    let (_, deduped, counters, reuses) = seed_counts(&struct_wide);
    assert_eq!((deduped, counters), (2 * n, n));
    assert_eq!(reuses, vec![true]);

    let opt_fields: Vec<String> = (0..n).map(|i| format!("F{i}?")).collect();
    let opt_args: Vec<String> = (0..n).map(|i| format!("Some(F{i}.Nil)")).collect();
    let opt_wide = format!(
        "enum Root {{\n    Nil\n    All({})\n}}\n{enums}\
         fn f(r: Root) -> Root {{\n    match r {{\n        All({}) => Root.All({})\n        Nil => Root.Nil\n    }}\n}}",
        opt_fields.join(", "),
        bindings.join(", "),
        opt_args.join(", "),
    );
    let (_, deduped, counters, reuses) = seed_counts(&opt_wide);
    assert_eq!((deduped, counters), (2 * n, n));
    assert_eq!(reuses, vec![true]);
}

/// Each instantiation is a mir function of its own, so inference gives each its own flags: a
/// `string` that `peek` only reads is borrowed, and one that `keep` stores is owned.
#[test]
fn instantiations_should_infer_their_own_modes() {
    let printed = built(
        "fn peek<T>(x: T) -> i64 { 0 }\nfn keep<T>(x: T) -> [T] { [x] }\n\
         fn main() {\n    print(peek(\"s\"))\n    print(peek(1))\n    print(keep(\"s\").len())\n    print(keep(1).len())\n}",
    );
    signature(
        &printed,
        "peek<string>",
        "fn peek<string>(x#0: borrow string)",
    );
    signature(&printed, "peek<i64>", "fn peek<i64>(x#0: i64)");
    signature(&printed, "keep<string>", "fn keep<string>(x#0: string)");
}

/// Each conformance method infers its own mode once `mono` resolves the interface call.
/// `Circle.area` borrows `self`; `Square.area` binds `self` to a local first, so it owns `self`.
#[test]
fn conformance_methods_should_infer_their_own_modes() {
    let printed = built(
        "interface Shape {\n    fn area(self) -> f64\n}\n\
         struct Circle: Shape {\n    r: f64\n    name: string\n    fn area(self) -> f64 { self.r }\n}\n\
         struct Square {\n    side: f64\n    name: string\n}\n\
         extend Square: Shape {\n    fn area(self) -> f64 {\n        let s = self\n        s.side\n    }\n}\n\
         fn total<T: Shape>(x: T) -> f64 {\n    x.area()\n}\n\
         fn main() {\n    print(total(Circle(r: 1.0, name: \"c\")))\n    print(total(Square(side: 2.0, name: \"s\")))\n}",
    );
    has(&printed, "total<Circle>", &["call Circle.area("]);
    has(&printed, "total<Square>", &["call Square.Shape.area("]);
    signature(
        &printed,
        "Circle.area",
        "fn Circle.area(self#0: borrow Circle)",
    );
    signature(
        &printed,
        "Square.Shape.area",
        "fn Square.Shape.area(self#0: Square)",
    );
}

/// `c1 > c2` on a written `Ord` calls `Circle.less(c2, c1)`.
/// `less` keeps neither operand (ADR 0029), so both stay borrowed and neither is copied.
#[test]
fn written_less_should_borrow_both_operands() {
    let printed = built(
        "struct Circle: Eq, Ord {\n    r: i64\n    name: string\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n    fn less(self, other: Self) -> bool { self.r < other.r }\n}\n\
         fn main() {\n    let c1 = Circle(r: 1, name: \"a\")\n    let c2 = Circle(r: 2, name: \"b\")\n    let more = c1 > c2\n    print(more)\n    print(c1.r + c2.r)\n}",
    );
    signature(
        &printed,
        "Circle.less",
        "fn Circle.less(self#0: borrow Circle, other#1: borrow Circle)",
    );
    let f = function(&printed, "main");
    assert_eq!(f.matches("= call Circle.less(").count(), 1, "{f}");
    assert!(f.contains("call Circle.less(c2#1, c1#0)"), "{f}");
    assert!(!f.contains("= copy c"), "{f}");
}

/// `sum` of the prelude calls `self.iter()`, which stores `self` in `$ArrayIter`.
/// The conservative borrowing pass keeps `self` owned; `-O2` elides the retain and release.
/// Prelude array borrowing stays covered by
/// `the_prelude_contains_should_borrow_its_array_and_decide_its_value_for_each_instance`.
#[test]
fn the_prelude_iterable_sum_should_take_self_owned() {
    let printed = built(
        "fn main() {\n    let xs = [1, 2]\n    print(xs.sum() + xs.sum())\n    print([1.5].sum())\n}",
    );
    signature(
        &printed,
        "[i64].Iterable.sum",
        "fn [i64].Iterable.sum(self#0: [i64])",
    );
    signature(
        &printed,
        "[f64].Iterable.sum",
        "fn [f64].Iterable.sum(self#0: [f64])",
    );
}

/// A function of `name` that does `n = 1`, calls each of `callees` and then runs `extra`: a
/// prelude function when `prelude`.
fn quiet_candidate(
    name: &str,
    prelude: bool,
    callees: &[usize],
    extra: Vec<Statement>,
) -> Function {
    let mut b = Builder::new(name);
    if prelude {
        b.prelude();
    }
    let n = b.local("n", Type::I64);
    b.local("s", Type::STRING);
    let mut stmts = vec![assign(
        n,
        Rvalue::Use(Operand::Const(Const::Int(1, Type::I64))),
    )];
    stmts.extend(callees.iter().map(|&func| Statement::Assign {
        dest: None,
        value: Rvalue::Call {
            func: FuncId(func),
            args: Vec::new(),
            borrowed: Vec::new(),
            span: Span::new(0, 0),
            quiet: false,
        },
    }));
    stmts.extend(extra);
    b.block(stmts, ret());
    b.finish()
}

/// The field of a local, as a place that a `take` or a store reads.
fn slot() -> Place {
    Place {
        projections: vec![Projection::StructField { index: 0 }],
        ..whole(LocalId(1))
    }
}

/// `dest = take slot`.
fn take(dest: LocalId) -> Statement {
    Statement::Take {
        dest,
        place: slot(),
    }
}

/// `slot = value`.
fn store(value: Operand) -> Statement {
    Statement::Store {
        place: slot(),
        value,
        reuse: None,
    }
}

/// The call flags of `f`, in order.
fn call_flags(f: &Function) -> Vec<bool> {
    (f.blocks.iter().flat_map(|block| &block.stmts))
        .filter_map(|stmt| match stmt {
            Statement::Assign {
                value: Rvalue::Call { quiet, .. },
                ..
            } => Some(*quiet),
            _ => None,
        })
        .collect()
}

/// A chain of prelude functions, each calling the next, is `n` components, and a ring of them is
/// one: both mark every function quiet and visit each statement once. A function's component is
/// read once to find the members, and twice for each call. The sizes grow by two, so a visit or a
/// search for the members that repeats for a component would grow faster than the functions.
#[test]
fn quiet_should_visit_each_statement_once() {
    for n in [20, 40, 80] {
        let chain = (0..n).map(|i| {
            let next = if i + 1 < n { vec![i + 1] } else { vec![] };
            quiet_candidate(&format!("f{i}"), true, &next, Vec::new())
        });
        let ring =
            (0..n).map(|i| quiet_candidate(&format!("f{i}"), true, &[(i + 1) % n], Vec::new()));
        for (shape, mut functions) in [
            ("chain", chain.collect::<Vec<_>>()),
            ("ring", ring.collect::<Vec<_>>()),
        ] {
            let statements: usize = functions.iter().map(|f| f.blocks[0].stmts.len()).sum();
            VISITED.set(0);
            LOOKED.set(0);
            quiet(&mut functions);
            assert!(functions.iter().all(|f| f.quiet), "{shape} of {n}");
            assert!(
                functions.iter().all(|f| call_flags(f).iter().all(|&q| q)),
                "{shape} of {n}: each call takes its callee's flag"
            );
            assert_eq!(VISITED.get(), statements, "{shape} of {n}");
            assert!(
                LOOKED.get() <= 3 * n,
                "{shape} of {n}: {} reads",
                LOOKED.get()
            );
        }
    }
}

/// A function is quiet when it is the prelude's and holds no clobber but calls of quiet
/// functions. A user function never is, and a function that calls one that is not, or that is
/// in a component with one, is not either.
#[test]
fn quiet_should_mark_only_prelude_functions_without_a_clobber() {
    let clobber = || {
        vec![Statement::MakeUnique {
            place: whole(LocalId(0)),
            start: UniqueStart::Root,
        }]
    };
    // (rows, expected quiet flags of the functions, in order)
    let rows: Vec<(&str, Vec<Function>, Vec<bool>)> = vec![
        (
            "a clobber",
            vec![quiet_candidate("a", true, &[], clobber())],
            vec![false],
        ),
        (
            "a caller of a clobber",
            vec![
                quiet_candidate("a", true, &[1], Vec::new()),
                quiet_candidate("b", true, &[], clobber()),
            ],
            vec![false, false],
        ),
        (
            "a ring with one clobber",
            vec![
                quiet_candidate("a", true, &[1], Vec::new()),
                quiet_candidate("b", true, &[2], clobber()),
                quiet_candidate("c", true, &[0], Vec::new()),
            ],
            vec![false, false, false],
        ),
        (
            "a user function",
            vec![
                quiet_candidate("a", false, &[1], Vec::new()),
                quiet_candidate("b", true, &[], Vec::new()),
            ],
            vec![false, true],
        ),
        (
            "a caller of a user function",
            vec![
                quiet_candidate("a", true, &[1], Vec::new()),
                quiet_candidate("b", false, &[], Vec::new()),
            ],
            vec![false, false],
        ),
        (
            "a quiet callee beside a loud one",
            vec![
                quiet_candidate("a", true, &[1, 2], Vec::new()),
                quiet_candidate("b", true, &[], Vec::new()),
                quiet_candidate("c", true, &[], clobber()),
            ],
            vec![false, true, false],
        ),
    ];
    assert_quiet_rows(rows);
}

/// These statements are clobbers: a call that is not quiet, a call through a table, a take into a
/// counted local, a store of a counted value, a `make_unique` and a `push`. The other statements
/// leave a prelude function quiet.
#[test]
fn quiet_should_judge_each_kind_of_statement() {
    let rows: Vec<(&str, Vec<Function>, Vec<bool>)> = vec![
        (
            "a take into a counted local",
            vec![quiet_candidate("a", true, &[], vec![take(LocalId(1))])],
            vec![false],
        ),
        (
            "a take into an uncounted local",
            vec![quiet_candidate("a", true, &[], vec![take(LocalId(0))])],
            vec![true],
        ),
        (
            "a store of a counted value",
            vec![quiet_candidate(
                "a",
                true,
                &[],
                vec![store(Operand::Move(LocalId(1)))],
            )],
            vec![false],
        ),
        (
            "a store of an uncounted value",
            vec![quiet_candidate(
                "a",
                true,
                &[],
                vec![store(Operand::Const(Const::Int(2, Type::I64)))],
            )],
            vec![true],
        ),
        (
            "a call through a table, which may run any written method",
            vec![quiet_candidate(
                "a",
                true,
                &[],
                vec![Statement::Assign {
                    dest: None,
                    value: Rvalue::DynCall {
                        interface: tir::InterfaceId(0),
                        iargs: TypeArgs::NONE,
                        method: 0,
                        args: vec![Operand::Read(whole(LocalId(1)))],
                        modes: vec![tir::DynArgMode::Owned],
                    },
                }],
            )],
            vec![false],
        ),
        (
            "a push onto a local",
            vec![quiet_candidate(
                "a",
                true,
                &[],
                vec![Statement::Push {
                    place: whole(LocalId(1)),
                    value: Operand::Const(Const::Int(2, Type::I64)),
                    at: Span::new(0, 0),
                }],
            )],
            vec![false],
        ),
        (
            "statements that free or end nothing the caller reads",
            vec![quiet_candidate(
                "a",
                true,
                &[],
                vec![
                    Statement::Release(LocalId(1)),
                    Statement::ScopeRelease(LocalId(1)),
                    Statement::Check(whole(LocalId(1))),
                    Statement::End(LocalId(1)),
                    Statement::Free(LocalId(1)),
                    Statement::TakeApart {
                        scrutinee: LocalId(1),
                        tokens: Vec::new(),
                        bindings: Vec::new(),
                        rest: Vec::new(),
                    },
                ],
            )],
            vec![true],
        ),
    ];
    assert_quiet_rows(rows);
}

/// Runs `quiet` over each row's functions: the flags are `expected`, and each call takes the
/// flag of its callee.
fn assert_quiet_rows(rows: Vec<(&str, Vec<Function>, Vec<bool>)>) {
    for (row, mut functions, expected) in rows {
        quiet(&mut functions);
        let found: Vec<bool> = functions.iter().map(|f| f.quiet).collect();
        assert_eq!(found, expected, "row `{row}`");
        let callee = |at: usize| functions[at].quiet;
        for (at, f) in functions.iter().enumerate() {
            let calls = call_flags(f);
            let callees: Vec<usize> = (f.blocks.iter().flat_map(|block| &block.stmts))
                .filter_map(|stmt| match stmt {
                    Statement::Assign {
                        value: Rvalue::Call { func, .. },
                        ..
                    } => Some(func.0),
                    _ => None,
                })
                .collect();
            let wanted: Vec<bool> = callees.into_iter().map(callee).collect();
            assert_eq!(
                calls, wanted,
                "row `{row}`, fn {at}: each call takes its callee's flag"
            );
        }
    }
}

/// The debug check of `build` rejects a call whose flag is not the flag of its callee.
#[test]
#[should_panic(expected = "should carry its callee's quiet flag")]
fn quiet_check_should_reject_a_call_that_disagrees_with_its_callee() {
    let mut functions = [
        quiet_candidate("a", true, &[1], Vec::new()),
        quiet_candidate("b", true, &[], Vec::new()),
    ];
    // `b` is quiet, and the call in `a` still says that it is not.
    functions[1].quiet = true;
    quiet_checked(&functions);
}

/// The debug check of `build` rejects a quiet function that holds a clobber.
#[test]
#[should_panic(expected = "should hold no clobber but a call of a quiet function")]
fn quiet_check_should_reject_a_quiet_function_with_a_clobber() {
    let clobber = vec![Statement::MakeUnique {
        place: whole(LocalId(0)),
        start: UniqueStart::Root,
    }];
    let mut functions = [quiet_candidate("a", true, &[], clobber)];
    functions[0].quiet = true;
    quiet_checked(&functions);
}

/// Counted structs with written `eq`: `Holder` reads `other`, and `Keeper` consumes `other`.
const EQ_STRUCTS: &str = "struct Holder: Eq {\n    items: [string]\n    fn eq(self, other: Self) -> bool {\n        self.items.len() == other.items.len()\n    }\n}\n\
    struct Keeper: Eq {\n    items: [string]\n    fn eq(self, other: Self) -> bool {\n        let kept = other\n        self.items.len() == kept.items.len()\n    }\n}\n";

/// `contains` borrows `self` because `for` reads it in place.
/// It borrows `x` for generated `Eq` on `string`, and owns `x` for `Keeper`.
#[test]
fn the_prelude_contains_should_borrow_its_array_and_decide_its_value_for_each_instance() {
    let printed = built(&format!(
        "{EQ_STRUCTS}fn main() {{\n    let ks = [Keeper(items: [\"k{{1}}\"])]\n    \
         print(ks.contains(ks[0]))\n    print([\"a\"].contains(\"b\"))\n    print([1].contains(1))\n}}"
    ));
    signature(
        &printed,
        "[string].contains",
        "fn [string].contains(self#0: borrow [string], x#1: borrow string)",
    );
    signature(
        &printed,
        "[i64].contains",
        "fn [i64].contains(self#0: borrow [i64], x#1: i64)",
    );
    signature(
        &printed,
        "[Keeper].contains",
        "fn [Keeper].contains(self#0: borrow [Keeper], x#1: Keeper)",
    );
}

/// A function of the user's that passes its `string` parameters to `contains<string>` keeps both
/// borrowed: the call reads them in place.
#[test]
fn a_function_that_calls_contains_should_keep_its_parameters_borrowed() {
    let printed = built(
        "fn has(xs: [string], s: string) -> bool { xs.contains(s) }\nfn main() {\n    print(has([\"a\"], \"b\"))\n}",
    );
    signature(
        &printed,
        "has",
        "fn has(xs#0: borrow [string], s#1: borrow string)",
    );
}

/// `==` in `contains<T>` prints ` [calls]` for `[Holder]` and omits it for `string`.
/// For `Holder` itself, `==` lowers to `call Holder.eq(` with no marker.
#[test]
fn the_equal_in_contains_should_carry_the_calls_flag_of_its_instance() {
    let printed = built(&format!(
        "{EQ_STRUCTS}fn main() {{\n    let h = Holder(items: [\"{{1}}\"])\n    print([[h]].contains([h]))\n    \
         print([h].contains(h))\n    print([\"a\"].contains(\"b\"))\n}}"
    ));
    let nested = function(&printed, "[[Holder]].contains");
    assert!(
        nested.contains(" == ") && nested.contains(" [calls]"),
        "{nested}"
    );
    let strings = function(&printed, "[string].contains");
    assert!(
        strings.contains(" == ") && !strings.contains("[calls]"),
        "{strings}"
    );
    let holder = function(&printed, "[Holder].contains");
    assert!(holder.contains("= call Holder.eq("), "{holder}");
    assert!(
        !holder.contains(" == ") && !holder.contains("[calls]"),
        "{holder}"
    );
}

/// A parameter that an `any` conversion takes is owned, as one stored in a variant is.
#[test]
fn a_parameter_converted_to_any_should_be_owned() {
    let printed = built(&format!(
        "{ANY_SHAPE}fn f(c: Circle) -> any Shape {{ c }}\nfn main() {{\n    let s = f(Circle(r: 1.0, n: \"\"))\n    print(s.area())\n}}"
    ));
    signature(&printed, "f", "fn f(c#0: Circle)");
}

/// A parameter that is only the receiver of a call through a table stays borrowed.
#[test]
fn a_dyn_call_receiver_should_stay_borrowed() {
    let printed = built(&format!(
        "{ANY_SHAPE}fn area_of(s: any Shape) -> f64 {{ s.area() }}\nfn main() {{\n    print(area_of(Circle(r: 1.0, n: \"\")))\n}}"
    ));
    signature(&printed, "area_of", "fn area_of(s#0: borrow any Shape)");
}

/// A parameter that a call through a table takes as an argument is owned: the table's entry
/// passes it on to a method that owns it.
#[test]
fn a_dyn_call_argument_should_be_owned() {
    let printed = built(&format!(
        "{ANY_SHAPE}fn marked(t: any Tag, s: string) -> string {{ t.mark(s) }}\nfn main() {{\n    print(marked(Label(n: \"a\"), \"{{1}}\"))\n}}"
    ));
    signature(
        &printed,
        "marked",
        "fn marked(t#0: borrow any Tag, s#1: string)",
    );
}

/// GIVEN `t = xs[1..]` in a named local, and `xs[..2]` returned
/// WHEN the parameters are inferred
/// THEN `xs` is owned: the slice shares the parameter's block, so keeping it or returning it
/// consumes the parameter, as `let q = p` does
#[test]
fn slice_of_a_parameter_kept_in_a_local_should_own_it() {
    let printed = built(
        "fn keep(xs: [i64]) -> i64 {\n    let t = xs[1..]\n    t.len()\n}\nfn head(xs: [i64]) -> [i64] { xs[..2] }",
    );
    signature(&printed, "keep", "fn keep(xs#0: [i64])");
    signature(&printed, "head", "fn head(xs#0: [i64])");
}

/// GIVEN `xs[1..]` passed to a call that only reads it
/// WHEN the parameters are inferred
/// THEN `xs` stays borrowed, and the function takes no copy: the slice reads `xs` in place and
/// holds no count
#[test]
fn slice_of_a_parameter_passed_on_should_stay_borrowed() {
    let printed = built(
        "fn pass(xs: [i64], n: i64) -> i64 {\n    if n == 0 { return xs.len() }\n    pass(xs[1..], n - 1) + xs[0]\n}",
    );
    signature(&printed, "pass", "fn pass(xs#0: borrow [i64]");
    has(
        &printed,
        "pass",
        &["= borrow xs#0", "slice _[1..]", "call pass"],
    );
    let f = function(&printed, "pass");
    assert!(!f.contains("= copy xs#0"), "{f}");
}

/// A call of `g`, `FuncId(1)`, with the arguments `args`, into `dest`. `g` is the second function.
fn call_g(dest: Option<LocalId>, args: Vec<Operand>) -> Statement {
    Statement::Assign {
        dest,
        value: Rvalue::Call {
            func: FuncId(1),
            borrowed: vec![false; args.len()],
            args,
            span: Span::new(0, 0),
            quiet: false,
        },
    }
}

/// The modes that `infer` gives `functions` after a `main` that calls nothing.
fn modes_after_main(g: Function) -> Vec<bool> {
    let mut main = Builder::new("main");
    main.block(vec![], ret());
    let functions = [main.finish(), g];
    let modes = super::super::params::infer(&functions, Some(FuncId(0)), &[vec![], vec![]]);
    modes[1].clone()
}

/// GIVEN a function `g` that takes `cond` and `s`, and makes a local `root`
/// AND a block of `g` that returns `root`, so `g` consumes it
/// AND another block that passes `binding`, a borrow of `root`, to `g` in tail position
/// WHEN the modes are inferred
/// THEN `s` stays borrowed: `g` consumes `root`, but `root` is a local, not a parameter
/// AND `s` is the only counted parameter
#[test]
fn infer_should_keep_a_parameter_borrowed_when_a_tail_call_borrows_a_consumed_local() {
    let mut builder = Builder::new("g");
    let cond = builder.param("cond", Type::BOOL);
    builder.param("s", Type::STRING);
    let root = builder.local("root", Type::STRING);
    let binding = builder.local("binding", Type::STRING);
    let result = builder.local("result", Type::STRING);
    builder.owner(binding, root);
    builder.block(vec![fresh(root)], branch(cond, 1, 2));
    builder.block(vec![], Terminator::Return(Some(Operand::Move(root))));
    builder.block(
        vec![
            assign(binding, Rvalue::Borrow(whole(root))),
            call_g(Some(result), vec![read(cond), Operand::Use(binding)]),
            Statement::End(binding),
            Statement::ScopeRelease(root),
        ],
        Terminator::Return(Some(Operand::Move(result))),
    );
    let mut g = builder.finish();
    g.ret = Type::STRING;
    TAIL_ARGUMENTS.set(0);
    assert_eq!(modes_after_main(g), [false, true]);
    assert_eq!(TAIL_ARGUMENTS.get(), 1, "the call should be a tail call");
}

#[test]
fn infer_and_rewrite_should_handle_fixed_functions_plain_move_only_tail_calls_and_projected_returns()
 {
    use crate::mir::params::{infer, rewrite};

    // 1. `function.fixed = true` with one borrowed and one owned parameter.
    let mut fixed_b = Builder::new("fixed_fn");
    let _p_bor = fixed_b.param("p_bor", Type::STRING);
    let _p_own = fixed_b.param("p_own", Type::STRING);
    fixed_b.block(vec![], Terminator::Return(None));
    let mut fixed_fn = fixed_b.finish();
    fixed_fn.fixed = true;
    fixed_fn.borrowed = vec![true, false];

    // 2. Tail-recursive function taking:
    //    - plain move-only param (skip `tail_argument`)
    //    - `mut` move-only param
    //    - `move` move-only param
    //    - ordinary counted `string` param
    //    and a second block returning `Operand::Read(projected_place)` (`Exit::Other`).
    let mut rec_b = Builder::new("rec_fn");
    let cond = rec_b.param("cond", Type::BOOL);
    let plain_mo = rec_b.param("plain_mo", Type::STRING);
    let mut_mo = rec_b.param("mut_mo", Type::STRING);
    let move_mo = rec_b.param("move_mo", Type::STRING);
    let res = rec_b.local("res", Type::I64);
    let mut arr = rec_b.local("arr", Type::array(Type::I64));
    let _ = &mut arr;
    rec_b.block(vec![], branch(cond, 1, 2));
    rec_b.block(
        vec![Statement::Assign {
            dest: Some(res),
            value: Rvalue::Call {
                func: FuncId(1),
                args: vec![
                    read(cond),
                    Operand::Use(plain_mo),
                    Operand::Use(mut_mo),
                    Operand::Use(move_mo),
                ],
                borrowed: vec![false; 4],
                quiet: false,
                span: Span::new(0, 0),
            },
        }],
        Terminator::Return(Some(Operand::Move(res))),
    );
    rec_b.block(
        vec![],
        Terminator::Return(Some(Operand::Read(Place {
            projections: vec![Projection::Index {
                index: Operand::Const(Const::Int(0, Type::I64)),
                span: Span::new(0, 0),
            }],
            ..whole(arr)
        }))),
    );
    let mut rec_fn = rec_b.finish();
    rec_fn.ret = Type::I64;
    rec_fn.locals[plain_mo.0].move_only = true;
    rec_fn.locals[mut_mo.0].move_only = true;
    rec_fn.locals[move_mo.0].move_only = true;
    rec_fn.muts = vec![false, false, true, false];
    rec_fn.move_params = vec![false, false, false, true];

    let mut functions = vec![fixed_fn, rec_fn];
    let modes = infer(&functions, None, &[vec![], vec![]]);
    assert_eq!(modes[0], [true, false]);
    rewrite(&mut functions, &modes);
    assert_eq!(functions[0].borrowed, [true, false]);
}
