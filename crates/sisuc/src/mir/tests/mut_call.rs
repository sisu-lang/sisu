//! Copy-in and copy-out of a `mut` argument that is a local, in the mir.

use std::fmt::Write as _;

use super::*;
use crate::mir::lower::{OUT_STEPS, SET_OUT_STEPS};

/// S34's `f`: an early `return` and the end of the body.
const EARLY_RETURN: &str = "fn f(mut xs: [i64], stop: bool) {\n    xs[0] = 1\n    if stop {\n        return\n    }\n    xs[0] = 2\n}";

/// S1: `set` changes the caller's local.
const SET: &str = "fn set(mut xs: [i64]) {\n    xs[0] = 9\n}\n\
    fn main() {\n    let mut xs = [1, 2]\n    set(mut xs)\n    print(xs)\n}";

/// GIVEN `fn f(mut xs: [i64], stop: bool)` that returns early, as in S34
/// WHEN its mir is built
/// THEN each `return` has a `set_out 0` before it in its block
#[test]
fn mut_parameter_should_set_its_out_at_every_return() {
    let printed = built(EARLY_RETURN);
    let f = function(&printed, "f");
    let returning: Vec<&str> = f
        .split("\n  bb")
        .filter(|block| block.contains("\n    return"))
        .collect();
    assert_eq!(returning.len(), 2, "{f}");
    for block in returning {
        let at = block.find("\n    return").expect("the block returns");
        assert!(block[..at].contains("set_out 0"), "{f}");
    }
}

/// GIVEN a `let mut` local `xs` passed to `set(mut xs)`
/// WHEN the mir of `main` is built
/// THEN the call moves `xs` in directly and `out 0` writes back into `xs` with no temporary copy
#[test]
fn mut_local_should_move_into_the_call() {
    let printed = built(SET);
    has(&printed, "main", &["call set(move xs#0)", "xs#0 = out 0"]);
    let main = function(&printed, "main");
    assert!(!main.contains("copy "), "{main}");
}

/// GIVEN a `NoCopy` first argument that keeps later arguments inline beside `mut x` and `x`
/// WHEN the mir of `main` is built
/// THEN `mut x` falls back to a temporary instead of passing `x` directly, and `x` stays distinct
#[test]
fn mut_local_mentioned_in_call_should_use_temporary_slot() {
    let printed = built(
        "struct Handle: NoCopy { fd: i64 }\n\
         fn mix(h: Handle, mut x: i64, y: i64) -> i64 {\n\
             x += 10\n\
             h.fd + x + y\n\
         }\n\
         fn main() {\n\
             let h = Handle(fd: 1)\n\
             let mut x = 5\n\
             print(mix(h, mut x, x))\n\
             print(x)\n\
         }",
    );
    has(
        &printed,
        "main",
        &["call mix(h#0, _, _)", "_ = out 1", "x#1 = _"],
    );
}

/// GIVEN one plain-local `mut` argument and one non-taken array element `mut` argument
/// WHEN the mir of `main` is built
/// THEN the local passes directly and the element uses its temporary copy and store-back
#[test]
fn mut_local_beside_non_taken_element_should_pass_local_directly() {
    let printed = built(
        "fn pair(mut a: i64, mut b: i64) {\n\
             a += 1\n\
             b += 2\n\
         }\n\
         fn main() {\n\
             let mut n = 1\n\
             let mut xs = [10, 20]\n\
             pair(mut n, mut xs[0])\n\
             print(n)\n\
             print(xs[0])\n\
         }",
    );
    has(
        &printed,
        "main",
        &["call pair(n#0, _)", "n#0 = out 0", "_ = out 1"],
    );
}

/// GIVEN `fn set(mut x: unit)` and a `unit` local
/// WHEN the mir of `set(mut u)` is built
/// THEN the certifier accepts it, and no `out` follows the call: a `unit` has no value to copy
/// back
#[test]
fn mut_unit_argument_should_need_no_out() {
    let printed = built(
        "fn set(mut x: unit) {\n    x = {}\n}\n\
         fn main() {\n    let mut u = {}\n    set(mut u)\n    print(u)\n}",
    );
    has(&printed, "main", &["call set("]);
    let main = function(&printed, "main");
    assert!(!main.contains("out 0"), "{main}");
}

/// GIVEN `show`, whose `mut` parameter the body only reads
/// WHEN its mir is built
/// THEN the signature line prints no `borrow` for the parameter
#[test]
fn mut_parameter_should_never_be_borrowed() {
    let printed = built(
        "fn show(mut xs: [i64], ys: [i64]) {\n    print(xs.len())\n    print(ys.len())\n}\n\
         fn main() {\n    let mut xs = [1]\n    show(mut xs, [2])\n    print(xs)\n}",
    );
    signature(&printed, "show", "fn show(xs#0: [i64], ys#1: borrow [i64])");
}

/// GIVEN `look`, whose body only reads its `mut` parameter and its plain one
/// WHEN `params::assumed` guesses the borrowed parameters
/// THEN the plain parameter is borrowed and the `mut` one is not
#[test]
fn assumed_should_not_borrow_a_mut_parameter() {
    let program = checked(
        "fn look(mut xs: [i64], ys: [i64]) {\n    print(xs.len())\n    print(ys.len())\n}\n\
         fn main() {\n    let mut xs = [1]\n    look(mut xs, [2])\n    print(xs)\n}",
    );
    let look = program
        .functions
        .iter()
        .position(|f| f.name == "look")
        .expect("the program has `look`");
    let main = program.entry.or_else(|| {
        program
            .functions
            .iter()
            .position(|f| f.name == "main")
            .map(FuncId)
    });
    assert_eq!(
        super::super::params::assumed(&program, main)[look],
        [false, true]
    );
}

/// Asserts that the signature of `name` in `printed` starts with `head`.
fn signature(printed: &str, name: &str, head: &str) {
    let f = function(printed, name);
    assert!(f.starts_with(head), "`{head}` in\n{f}");
}

/// `n` lines, each written by `line` into the string with its number.
fn lines(n: usize, line: impl Fn(&mut String, usize)) -> String {
    (0..n).fold(String::new(), |mut out, i| {
        line(&mut out, i);
        out
    })
}

/// GIVEN one call with `n` `mut` arguments, for `n` = 100, 200 and 300
/// WHEN the call is lowered
/// THEN the arguments that lowering compares with a temporary grow in proportion to `n`, as a
/// search of all the arguments for each `mut` argument does not
#[test]
fn mut_call_should_find_its_temporaries_in_linear_steps() {
    let steps = |n: usize| {
        let params: Vec<String> = (0..n).map(|i| format!("mut a{i}: i64")).collect();
        let bumps = lines(n, |out, i| writeln!(out, "    a{i} += 1").unwrap());
        let locals = lines(n, |out, i| writeln!(out, "    let mut v{i} = 0").unwrap());
        let given: Vec<String> = (0..n).map(|i| format!("mut v{i}")).collect();
        let shown = lines(n, |out, i| writeln!(out, "    print(v{i})").unwrap());
        let src = format!(
            "fn many({}) {{\n{bumps}}}\nfn main() {{\n{locals}    many({})\n{shown}}}",
            params.join(", "),
            given.join(", ")
        );
        let program = checked(&src);
        OUT_STEPS.set(0);
        drop(lowered_of(&program));
        OUT_STEPS.get()
    };
    let [one, two, three] = [100, 200, 300].map(steps);
    assert_near_linear(one, two, three);
}

/// GIVEN a function with `n` plain parameters, one `mut` parameter and `n` early returns, for `n`
/// = 100, 200 and 300
/// WHEN it is lowered
/// THEN the parameters that `set_outs` reads grow in proportion to `n`, as a scan of every
/// parameter at each return does not
#[test]
fn set_outs_should_read_only_the_mut_parameters() {
    let steps = |n: usize| {
        let plain = lines(n, |out, i| write!(out, "p{i}: i64, ").unwrap());
        let returns = lines(n, |out, i| {
            write!(out, "    if p{i} == 1 {{\n        return\n    }}\n").unwrap();
        });
        let zeros = "0, ".repeat(n);
        let src = format!(
            "fn wide({plain}mut xs: [i64]) {{\n{returns}    xs[0] = 1\n}}\n\
             fn main() {{\n    let mut xs = [0]\n    wide({zeros}mut xs)\n    print(xs)\n}}"
        );
        let program = checked(&src);
        SET_OUT_STEPS.set(0);
        drop(lowered_of(&program));
        SET_OUT_STEPS.get()
    };
    let [one, two, three] = [100, 200, 300].map(steps);
    assert_near_linear(one, two, three);
}

/// GIVEN `mut` arguments on `s.a.xs`, `ss[0].xs`, `grid[1]`, `s.b.xs` (with `b` a box), and the
/// `mut self` receiver `s.b`
/// WHEN the mir is built
/// THEN each form has a `take` of the place, the call, `out 0`, `trim` for arrays, and a store.
/// There is no `copy` of the place and no `release` after the store.
#[test]
fn mut_argument_on_a_place_should_be_taken() {
    let rows = [
        (
            "s.a.xs",
            "struct A { xs: [i64] }\nstruct S { a: A }\n\
             fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
             fn target() {\n    let mut s = S(a: A(xs: [1]))\n    add(mut s.a.xs, 2)\n    print(s.a.xs)\n}",
            "s#0.a.xs",
            true,
        ),
        (
            "ss[0].xs",
            "struct S { xs: [i64] }\n\
             fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
             fn target() {\n    let mut ss = [S(xs: [1])]\n    add(mut ss[0].xs, 2)\n    print(ss[0].xs)\n}",
            "ss#0[0].xs",
            true,
        ),
        (
            "grid[1]",
            "fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
             fn target() {\n    let mut grid = [[0], [1]]\n    add(mut grid[1], 2)\n    print(grid[1])\n}",
            "grid#0[1]",
            true,
        ),
        (
            "s.b.xs (boxed)",
            "struct A { b: B }\nstruct B { a: A?; xs: [i64] }\n\
             fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
             fn target() {\n    let mut s = A(b: B(a: None, xs: [1]))\n    add(mut s.b.xs, 2)\n    print(s.b.xs)\n}",
            "(s#0.b as box).xs",
            true,
        ),
        (
            "s.b (receiver)",
            "struct B { xs: [i64]\n    fn add(mut self, n: i64) { self.xs.push(n) }\n}\n\
             struct S { b: B }\n\
             fn target() {\n    let mut s = S(b: B(xs: [1]))\n    s.b.add(2)\n    print(s.b.xs)\n}",
            "s#0.b",
            false,
        ),
    ];
    for (row, src, place, trim) in rows {
        let printed = built(src);
        let f = function(&printed, "target");
        let take_line = format!("= take {place}");
        let copy_line = format!("= copy {place}");
        let store_line = format!("{place} = move _");
        let call_kw = if row.contains("receiver") {
            "call B.add("
        } else {
            "call add("
        };
        assert!(!f.contains(&copy_line), "row `{row}`:\n{f}");
        if trim {
            has(
                &printed,
                "target",
                &[&take_line, call_kw, "= out 0", "= trim ", &store_line],
            );
        } else {
            has(
                &printed,
                "target",
                &[&take_line, call_kw, "= out 0", &store_line],
            );
        }
        let after_store = &f[f.find(&store_line).expect("store line") + store_line.len()..];
        assert!(
            !after_store
                .lines()
                .nth(1)
                .is_some_and(|l| l.trim_start().starts_with("release ")),
            "row `{row}` should not release after the store:\n{f}"
        );
    }
}

/// GIVEN `struct A { b: B }`, `struct B { a: A?; xs: [i64] }`, and `add(mut y.b.xs, 9)`
/// WHEN the mir is built
/// THEN `make_unique` of the box comes before the `take` of `y.b.xs`
#[test]
fn mut_argument_through_a_box_should_be_taken() {
    let printed = built(
        "struct A { b: B }\nstruct B { a: A?; xs: [i64] }\n\
         fn add(mut a: [i64], b: i64) { a.push(b) }\n\
         fn target() {\n    let mut y = A(b: B(a: None, xs: [1]))\n    add(mut y.b.xs, 9)\n    print(y.b.xs)\n}",
    );
    has(
        &printed,
        "target",
        &[
            "make_unique (y#0.b as box)",
            "= take (y#0.b as box).xs",
            "call add(",
        ],
    );
}

/// GIVEN `two(mut s.a.xs, mut t.b.xs)` where `b` is a box and `s.a.xs` is a struct field
/// WHEN the mir is built
/// THEN both walks run before either `take`
#[test]
fn mut_arguments_should_walk_every_path_before_any_take() {
    let printed = built(
        "struct A { xs: [i64] }\nstruct S { a: A }\n\
         struct BoxA { b: B }\nstruct B { a: BoxA?; xs: [i64] }\n\
         fn two(mut x: [i64], mut y: [i64]) { x.push(1); y.push(2) }\n\
         fn target() {\n    let mut s = S(a: A(xs: [0]))\n    let mut t = BoxA(b: B(a: None, xs: [0]))\n    two(mut s.a.xs, mut t.b.xs)\n    print(s.a.xs)\n    print(t.b.xs)\n}",
    );
    has(
        &printed,
        "target",
        &[
            "make_unique (t#1.b as box)",
            "= take s#0.a.xs",
            "= take (t#1.b as box).xs",
            "call two(",
        ],
    );
}

/// GIVEN `two(mut s.xs, mut grid[1])`
/// WHEN the mir is built
/// THEN the bounds `check` of `grid[1]` comes before the `take` of `s.xs`
#[test]
fn mut_arguments_should_check_every_index_before_any_take() {
    let printed = built(
        "struct S { xs: [i64] }\n\
         fn two(mut x: [i64], mut y: [i64]) { x.push(1); y.push(2) }\n\
         fn target() {\n    let mut s = S(xs: [0])\n    let mut grid = [[0], [1]]\n    two(mut s.xs, mut grid[1])\n    print(s.xs)\n    print(grid)\n}",
    );
    has(
        &printed,
        "target",
        &[
            "check grid#1[1]",
            "make_unique grid#1",
            "= take s#0.xs",
            "= take grid#1[1]",
        ],
    );
}

/// GIVEN `add(mut s.xs, 1)` on a struct field
/// WHEN it is built with `Takes::Off`
/// THEN the mir copies `s.xs` before the call and takes only at the store-back
#[test]
fn no_take_switch_should_lower_the_copy() {
    let program = checked(
        "struct S { xs: [i64] }\n\
         fn add(mut xs: [i64], n: i64) { xs.push(n) }\n\
         fn target() {\n    let mut s = S(xs: [0; 100])\n    add(mut s.xs, 1)\n    print(s.xs[0])\n}",
    );
    let printed = print(&build_with(&program, Takes::Off), &program);
    has(
        &printed,
        "target",
        &[
            "= copy s#0.xs",
            "call add(",
            "= out 0",
            "= trim ",
            "= take s#0.xs",
            "s#0.xs = move _",
            "release _",
        ],
    );
}

/// GIVEN an empty array whose element type is open at a dead `touch(mut xs[0])` call and then
/// unifies to `unit`
/// WHEN the mir is built
/// THEN lowering does not panic and emits no `take` of `xs[0]`
#[test]
fn open_unit_element_mut_argument_should_not_panic() {
    let printed = built(
        "fn noop() {}\n\
         fn touch<T>(mut u: T) { u = u }\n\
         fn target() {\n    let mut xs = []\n    if false { touch(mut xs[0]) }\n    xs.push(noop())\n    print(xs)\n}",
    );
    let f = function(&printed, "target");
    assert!(!f.contains("= take xs#0[0]"), "{f}");
}

/// GIVEN a generic struct `struct Box<T> { v: T }` and `fn set<T>(mut x: T, y: T) { x = y }`
/// WHEN `set(mut b.v, y)` is instantiated with `T = [i64]` and with `T = i64`
/// THEN the `[i64]` instance takes `b.v` before the call and the `i64` instance does not
/// AND a `mut` field holding `Box<i64>` is not taken
#[test]
fn generic_mut_field_should_take_when_counted_and_copy_when_uncounted() {
    let printed = built(
        "struct Box<T> { v: T }\n\
         struct Outer<T> { b: Box<T> }\n\
         fn set<T>(mut x: T, y: T) { x = y }\n\
         fn update<T>(mut b: Box<T>, y: T) { set(mut b.v, y) }\n\
         fn target() {\n\
             let mut a = Box<[i64]>(v: [1])\n\
             update(mut a, [2])\n\
             print(a.v)\n\
             let mut n = Box<i64>(v: 1)\n\
             update(mut n, 2)\n\
             print(n.v)\n\
             let mut o = Outer<i64>(b: Box<i64>(v: 1))\n\
             set(mut o.b, Box<i64>(v: 3))\n\
             print(o.b.v)\n\
         }",
    );
    let counted = function(&printed, "update<[i64]>");
    has(
        &printed,
        "update<[i64]>",
        &[
            "= take b#0.v",
            "call set<[i64]>(",
            "= out 0",
            "b#0.v = move _",
        ],
    );
    assert!(!counted.contains("= copy b#0.v"), "{counted}");
    let uncounted = function(&printed, "update<i64>");
    assert!(!uncounted.contains("= take b#0.v"), "{uncounted}");
    let target = function(&printed, "target");
    assert!(!target.contains("= take o#"), "{target}");
}

/// GIVEN a bounded generic function `fn run<T: I>(mut w: Wrap<T>) { w.v.flip() }`
/// WHEN it is instantiated with a counted struct `S` implementing `I`
/// THEN `run<S>` takes `w.v` before calling `S.flip`
#[test]
fn bounded_generic_mut_self_should_take_when_counted() {
    let printed = built(
        "interface I { fn flip(mut self) }\n\
         struct Wrap<T> { v: T }\n\
         struct S: I {\n\
             xs: [i64]\n\
             fn flip(mut self) { self.xs.push(1) }\n\
         }\n\
         fn run<T: I>(mut w: Wrap<T>) { w.v.flip() }\n\
         fn target() {\n\
             let mut w = Wrap<S>(v: S(xs: [0]))\n\
             run(mut w)\n\
             print(w.v.xs)\n\
         }",
    );
    let f = function(&printed, "run<S>");
    has(&printed, "run<S>", &["= take w#0.v", "call S.flip("]);
    assert!(!f.contains("= copy w#0.v"), "{f}");
}

/// GIVEN `both<A, B>(mut a: Box<A>, mut b: Box<B>, x: A, y: B)` calling
/// `two(mut a.v, mut b.v, x, y)`
/// WHEN it is instantiated with `<i64, [i64]>`
/// THEN `b.v` is taken and stored back, and the uncounted `a.v` still runs its store-back
#[test]
fn generic_mixed_counted_and_uncounted_mut_call_should_store_both() {
    let printed = built(
        "struct Box<T> { v: T }\n\
         fn two<A, B>(mut a: A, mut b: B, x: A, y: B) { a = x; b = y }\n\
         fn both<A, B>(mut a: Box<A>, mut b: Box<B>, x: A, y: B) { two(mut a.v, mut b.v, x, y) }\n\
         fn target() {\n\
             let mut a = Box<i64>(v: 1)\n\
             let mut b = Box<[i64]>(v: [1])\n\
             both(mut a, mut b, 2, [3])\n\
             print(a.v)\n\
             print(b.v)\n\
         }",
    );
    has(
        &printed,
        "both<i64, [i64]>",
        &[
            "= take b#1.v",
            "call two<i64, [i64]>(",
            "= out 1",
            "b#1.v = move _",
            "a#0.v = _",
        ],
    );
}

/// GIVEN `two(mut xs[i], mut xs[j])` with runtime index locals `i` and `j`
/// WHEN the mir is built
/// THEN the predecessor compares `i` and `j` and branches to the take path and the copy path
#[test]
fn mut_elements_with_run_time_indexes_should_branch_on_their_test() {
    let printed = built(
        "fn two(mut a: [i64], mut b: [i64]) { a.push(1); b.push(2) }\n\
         fn target(i: i64, j: i64) {\n    let mut xs = [[0], [0]]\n    two(mut xs[i], mut xs[j])\n    print(xs)\n}",
    );
    let f = function(&printed, "target");
    assert!(f.contains("!= "), "expected index inequality test:\n{f}");
    assert!(f.contains("branch "), "expected branch on index test:\n{f}");
    assert!(
        f.contains("= take xs#2[i#0]"),
        "expected take path on true edge:\n{f}"
    );
    assert!(
        f.contains("= copy xs#2[i#0]"),
        "expected copy path on false edge:\n{f}"
    );
}

/// GIVEN `two(mut p.a, mut p.b)` on generic `Pair<A, B>`, `two(mut rs[i].n, mut rs[j].xs)`, and
/// `two(mut rs[i].n, mut rs[0])` on generic `R<T>`, plus `three(mut rs[i].n, mut rs[0], mut s.xs)`
/// WHEN monomorphized with `<i64, [i64]>` and `<[i64], [i64]>`
/// THEN an uncounted part demotes the whole root and drops its `apart` test.
/// Differing fields take without a branch, and overlapping counted paths branch.
#[test]
fn generic_multi_part_root_should_demote_when_any_part_is_uncounted() {
    let printed = built(
        "struct Pair<A, B> { a: A; b: B }\n\
         struct R<T> { n: T; xs: [i64] }\n\
         struct S { xs: [i64] }\n\
         fn two<A, B>(mut a: A, mut b: B) { a = a; b = b }\n\
         fn three<A, B>(mut a: A, mut b: B, mut c: [i64]) { a = a; b = b; c.push(1) }\n\
         fn pair_call<A, B>(mut p: Pair<A, B>) { two(mut p.a, mut p.b) }\n\
         fn elem_fields<T>(mut rs: [R<T>], i: i64, j: i64) { two(mut rs[i].n, mut rs[j].xs) }\n\
         fn elem_overlap<T>(mut rs: [R<T>], i: i64) { two(mut rs[i].n, mut rs[0]) }\n\
         fn elem_with_other<T>(mut rs: [R<T>], mut s: S, i: i64) { three(mut rs[i].n, mut rs[0], mut s.xs) }\n\
         fn target(i: i64, j: i64) {\n\
             let mut mixed = Pair<i64, [i64]>(a: 1, b: [2])\n\
             pair_call(mut mixed)\n\
             let mut both = Pair<[i64], [i64]>(a: [1], b: [2])\n\
             pair_call(mut both)\n\
             let mut r_mixed = [R<i64>(n: 1, xs: [2]), R<i64>(n: 3, xs: [4])]\n\
             let mut s = S(xs: [0])\n\
             elem_fields(mut r_mixed, i, j)\n\
             elem_overlap(mut r_mixed, i)\n\
             elem_with_other(mut r_mixed, mut s, i)\n\
             let mut r_both = [R<[i64]>(n: [1], xs: [2]), R<[i64]>(n: [3], xs: [4])]\n\
             elem_fields(mut r_both, i, j)\n\
             elem_overlap(mut r_both, i)\n\
             print(mixed.a)\n\
             print(both.a)\n\
             print(r_mixed[0].n)\n\
             print(r_both[0].n)\n\
             print(s.xs)\n\
         }",
    );
    let pair_mixed = function(&printed, "pair_call<i64, [i64]>");
    let before_mixed = &pair_mixed[..pair_mixed
        .find("call two<i64, [i64]>(")
        .expect("mixed Pair calls two")];
    assert!(
        before_mixed.contains("= copy p#0.b") && !before_mixed.contains("= take p#0.b"),
        "mixed Pair should demote whole root to copy:\n{pair_mixed}"
    );
    let pair_both = function(&printed, "pair_call<[i64], [i64]>");
    let before_both = &pair_both[..pair_both
        .find("call two<[i64], [i64]>(")
        .expect("counted Pair calls two")];
    assert!(
        before_both.contains("= take p#0.a")
            && before_both.contains("= take p#0.b")
            && !before_both.contains("= copy p#0."),
        "counted Pair should take both:\n{pair_both}"
    );
    let fields_mixed = function(&printed, "elem_fields<i64>");
    let before_fields_mixed = &fields_mixed[..fields_mixed
        .find("call two<i64, [i64]>(")
        .expect("mixed elem fields calls two")];
    assert!(
        before_fields_mixed.contains("= copy rs#0[")
            && !before_fields_mixed.contains("= take rs#0["),
        "mixed elem fields should demote whole root to copy:\n{fields_mixed}"
    );
    let fields_both = function(&printed, "elem_fields<[i64]>");
    let before_fields_both = &fields_both[..fields_both
        .find("call two<[i64], [i64]>(")
        .expect("counted elem fields calls two")];
    assert!(
        before_fields_both.contains("= take rs#0[i#1].n")
            && before_fields_both.contains("= take rs#0[j#2].xs")
            && !fields_both.contains("branch "),
        "counted differing fields should take both without a branch:\n{fields_both}"
    );
    let overlap_mixed = function(&printed, "elem_overlap<i64>");
    let before_overlap_mixed = &overlap_mixed[..overlap_mixed
        .find("call two<i64, R<i64>>(")
        .expect("mixed elem overlap calls two")];
    assert!(
        before_overlap_mixed.contains("= copy rs#0[0]")
            && !before_overlap_mixed.contains("= take rs#0[")
            && !overlap_mixed.contains("!= "),
        "mixed elem overlap should demote whole root to copy without a test:\n{overlap_mixed}"
    );
    let overlap_both = function(&printed, "elem_overlap<[i64]>");
    assert!(
        overlap_both.contains("!= ")
            && overlap_both.contains("branch ")
            && overlap_both.contains("= take rs#0[i#1].n")
            && overlap_both.contains("= copy rs#0[i#1].n"),
        "counted elem overlap should branch between take and copy:\n{overlap_both}"
    );
    let with_other = function(&printed, "elem_with_other<i64>");
    let before_with_other = &with_other[..with_other
        .find("call three<i64, R<i64>>(")
        .expect("mixed elem with other calls three")];
    assert!(
        before_with_other.contains("= take s#1.xs")
            && before_with_other.contains("= copy rs#0[0]")
            && !with_other.contains("!= "),
        "demoted root beside a taken root should drop its apart test:\n{with_other}"
    );
}

/// GIVEN `two(mut xs[i], mut xs[j])` with runtime index locals `i` and `j`
/// WHEN it is built with `Takes::Off`
/// THEN no index inequality test is built and the copy path runs
#[test]
fn no_take_switch_should_build_no_test_for_two_elements() {
    let program = checked(
        "fn two(mut a: [i64], mut b: [i64]) { a.push(1); b.push(2) }\n\
         fn target(i: i64, j: i64) {\n    let mut xs = [[0], [0]]\n    two(mut xs[i], mut xs[j])\n    print(xs)\n}",
    );
    let printed = print(&build_with(&program, Takes::Off), &program);
    let f = function(&printed, "target");
    assert!(!f.contains("!= "), "unexpected index test:\n{f}");
    has(
        &printed,
        "target",
        &["= copy xs#2[i#0]", "= copy xs#2[j#1]", "call two("],
    );
}

/// GIVEN an interface with `mut self` requirements `f` and `f3`, and a struct conforming with
/// plain `self`
/// WHEN generic functions call `xs[i].f(mut xs[j])` and `xs[i].f3(mut xs[j], mut xs[k])`
/// THEN `mono::plain_receiver` drops `apart` entries touching part `0` without shifting the rest
#[test]
fn plain_receiver_should_drop_and_shift_apart_entries() {
    let printed = built(
        "interface I {\n\
             fn f(mut self, mut other: Self)\n\
             fn f3(mut self, mut a: Self, mut b: Self)\n\
         }\n\
         struct S: I {\n\
             xs: [i64]\n\
             fn f(self, mut other: S) { other.xs.push(1); print(self.xs) }\n\
             fn f3(self, mut a: S, mut b: S) { a.xs.push(1); b.xs.push(2); print(self.xs) }\n\
         }\n\
         fn call_two<T: I>(mut xs: [T], i: i64, j: i64) { xs[i].f(mut xs[j]) }\n\
         fn call_three<T: I>(mut xs: [T], i: i64, j: i64, k: i64) { xs[i].f3(mut xs[j], mut xs[k]) }\n\
         fn target(i: i64, j: i64, k: i64) {\n\
             let mut xs = [S(xs: [0]), S(xs: [1]), S(xs: [2])]\n\
             call_two(mut xs, i, j)\n\
             call_three(mut xs, i, j, k)\n\
             print(xs[0].xs)\n\
         }",
    );
    let two = function(&printed, "call_two<S>");
    assert!(
        two.contains("= take xs#0[j#2]") && !two.contains("!= "),
        "expected single take with no apart test:\n{two}"
    );
    let three = function(&printed, "call_three<S>");
    assert!(
        three.contains("j#2 != k#3")
            && !three.contains("i#1 != ")
            && !three.contains("!= i#1")
            && three.contains("= take xs#0[j#2]")
            && three.contains("= take xs#0[k#3]"),
        "expected only j#2 != k#3 and both takes:\n{three}"
    );
}

/// GIVEN `interface K { fn add(mut self) }` and a struct `S: K`
/// WHEN a `mut self` call runs on an element `xs[0]` of `[any K]`
/// THEN `dyn_call` moves the receiver temporary and `out 0` restores it before the store
#[test]
fn mut_self_through_any_should_move_receiver_and_read_out_zero() {
    let printed = built(
        "interface K { fn add(mut self); fn n(self) -> i64 }\n\
         struct S: K {\n\
             count: i64\n\
             fn add(mut self) { self.count += 1 }\n\
             fn n(self) -> i64 { self.count }\n\
         }\n\
         fn target() {\n\
             let mut xs: [any K] = [S(count: 0)]\n\
             xs[0].add()\n\
             print(xs[0].n())\n\
         }",
    );
    has(
        &printed,
        "target",
        &[
            "= take xs#0[0]",
            "dyn_call K.add(move _)",
            "= out 0",
            "xs#0[0] = move _",
        ],
    );
}

/// GIVEN place writes whose exiting index or value also moves a `NoCopy` token
/// WHEN they lower to MIR and pass the certifier
/// THEN every counted place base and index spills cleanly with no panic or leak
#[test]
fn place_writes_with_exiting_move_rhs_should_lower_and_certify() {
    let base = "struct Tok: NoCopy {\n\
                    n: i64\n\
                    fn close(move self) -> i64 { self.n }\n\
                }\n\
                struct Item { n: i64 }\n\
                struct BoxI {\n\
                    x: i64\n\
                    s: string\n\
                    xs: [i64]\n\
                    xss: [[i64]]\n\
                    items: [Item?]\n\
                }\n\
                struct ArrBox { arrs: [[i64]] }\n\
                struct OptArr { xs: [[i64]?] }\n\
                struct Holder { b: BoxI }\n\
                fn mk_h() -> Holder {\n\
                    Holder(b: BoxI(x: 1, s: \"a\", xs: [1, 2], xss: [[1, 2]], items: [Item(n: 1)]))\n\
                }\n\
                fn mk_b() -> BoxI {\n\
                    BoxI(x: 1, s: \"a\", xs: [1, 2], xss: [[1, 2]], items: [Item(n: 1)])\n\
                }\n";
    let cases = [
        (
            "push",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.xs.push(if flag { let _ = t.close(); 2 } else { return 0 }); h.b.xs.len() }\nfn target() { print(f(true)) }",
        ),
        (
            "index assign",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.xs[0] = if flag { let _ = t.close(); 9 } else { return 0 }; h.b.xs[0] }\nfn target() { print(f(true)) }",
        ),
        (
            "field assign",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.x = if flag { let _ = t.close(); 2 } else { return 0 }; h.b.x }\nfn target() { print(f(true)) }",
        ),
        (
            "array field assign",
            "fn f(flag: bool) -> i64 { let mut bs = [mk_b()]; let t = Tok(n: 1); bs[0].x = if flag { let _ = t.close(); 2 } else { return 0 }; bs[0].x }\nfn target() { print(f(true)) }",
        ),
        (
            "field compound",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.x += if flag { let _ = t.close(); 2 } else { return 0 }; h.b.x }\nfn target() { print(f(true)) }",
        ),
        (
            "field append",
            "fn f(flag: bool) -> string { let mut h = mk_h(); let t = Tok(n: 1); h.b.s += if flag { let _ = t.close(); \"b\" } else { return \"\" }; h.b.s }\nfn target() { print(f(true)) }",
        ),
        (
            "nested pop",
            "fn f(flag: bool) -> i64 { let mut b = ArrBox(arrs: [[10, 20]]); let t = Tok(n: 1); b.arrs[if flag { let _ = t.close(); 0 } else { return 0 }].pop() ?? 0 }\nfn target() { print(f(true)) }",
        ),
        (
            "nested index assign",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.xss[if flag { let _ = t.close(); 0 } else { return 0 }][0] = 2; h.b.xss[0][0] }\nfn target() { print(f(true)) }",
        ),
        (
            "safe field assign",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.items[if flag { let _ = t.close(); 0 } else { return 0 }]?.n = 2; h.b.items[0]?.n ?? 0 }\nfn target() { print(f(true)) }",
        ),
        (
            "safe field compound",
            "fn f(flag: bool) -> i64 { let mut h = mk_h(); let t = Tok(n: 1); h.b.items[if flag { let _ = t.close(); 0 } else { return 0 }]?.n += 2; h.b.items[0]?.n ?? 0 }\nfn target() { print(f(true)) }",
        ),
        (
            "safe push",
            "fn f(flag: bool) -> i64 { let mut b = OptArr(xs: [[1]]); let t = Tok(n: 1); b.xs[if flag { let _ = t.close(); 0 } else { return 0 }]?.push(2); b.xs[0]?.len() ?? 0 }\nfn target() { print(f(true)) }",
        ),
    ];
    for (name, body) in cases {
        let printed = built(&format!("{base}{body}"));
        assert!(
            printed.contains("fn f("),
            "{name}: missing lowered fn f:\n{printed}"
        );
    }
}

/// Returns the non-normalized MIR text of `name` so tests can track exact local ids.
fn raw_function<'a>(printed: &'a str, name: &str) -> &'a str {
    let head = format!("fn {name}(");
    let start = printed
        .match_indices(&head)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || printed[..at].ends_with('\n'))
        .unwrap_or_else(|| panic!("no function {name} in {printed}"));
    let rest = &printed[start..];
    let end = rest.find("\n}").map_or(rest.len(), |at| at + 2);
    &rest[..end]
}

/// Returns true when `haystack` mentions `token` as a whole identifier.
fn mentions_local(haystack: &str, token: &str) -> bool {
    haystack.match_indices(token).any(|(at, _)| {
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + token.len()..].chars().next();
        let is_id = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '#';
        !before.is_some_and(is_id) && !after.is_some_and(is_id)
    })
}

/// GIVEN generic `mut self` calls lowered to plain `self` with receiver index setups
/// WHEN indexed, multi-index, sibling `mut`, and exiting setup calls build MIR
/// THEN each receiver setup call runs into its index local before the array index read
#[test]
fn plain_receiver_should_keep_receiver_setup_before_read() {
    let rows = [
        (
            "indexed receiver with move",
            "struct Handle: NoCopy { v: i64 }\n\
             interface I { fn step(mut self, move h: Handle) -> i64 }\n\
             struct S { n: i64 }\n\
             extend S: I { fn step(self, move h: Handle) -> i64 { self.n + h.v } }\n\
             fn side_effect() -> i64 { 0 }\n\
             fn run<T: I>(mut arr: [T], move h: Handle) -> i64 { arr[side_effect()].step(move h) }\n\
             fn main() { let mut arr = [S(n: 10)]; print(run(mut arr, Handle(v: 32))) }",
            "run<S>",
            &["= call side_effect()"][..],
            "arr#0[",
        ),
        (
            "multi-index receiver with move",
            "struct Handle: NoCopy { v: i64 }\n\
             interface I { fn step(mut self, move h: Handle) -> i64 }\n\
             struct S { n: i64 }\n\
             extend S: I { fn step(self, move h: Handle) -> i64 { self.n + h.v } }\n\
             fn side1() -> i64 { 0 }\n\
             fn side2() -> i64 { 0 }\n\
             fn run<T: I>(mut arr: [[T]], move h: Handle) -> i64 { arr[side1()][side2()].step(move h) }\n\
             fn main() { let mut arr = [[S(n: 10)]]; print(run(mut arr, Handle(v: 32))) }",
            "run<S>",
            &["= call side1()", "= call side2()"][..],
            "arr#0[",
        ),
        (
            "sibling mut with receiver setup and move",
            "struct Handle: NoCopy { v: i64 }\n\
             interface I { fn step(mut self, mut other: Self, move h: Handle) -> i64 }\n\
             struct S { n: i64 }\n\
             extend S: I { fn step(self, mut other: S, move h: Handle) -> i64 { other.n += h.v; self.n + other.n } }\n\
             fn side(tag: string) -> i64 { print(tag); 0 }\n\
             fn run<T: I>(mut a: [T], mut b: [T], move h: Handle) -> i64 { a[side(\"A\")].step(mut b[side(\"B\")], move h) }\n\
             fn main() { let mut a = [S(n: 10)]; let mut b = [S(n: 20)]; print(run(mut a, mut b, Handle(v: 5))) }",
            "run<S>",
            &["= call side("][..],
            "a#0[",
        ),
        (
            "exiting setup with sibling mut",
            "struct Handle: NoCopy { v: i64 }\n\
             interface I { fn step(mut self, mut other: Self, move h: Handle) -> i64 }\n\
             struct S { n: i64 }\n\
             extend S: I { fn step(self, mut other: S, move h: Handle) -> i64 { other.n += h.v; self.n + other.n } }\n\
             fn side(tag: string) -> i64 { print(tag); 0 }\n\
             fn run<T: I>(mut a: [T], mut b: [T], early: bool, move h: Handle) -> i64 {\n\
                 a[if early { return 99 } else { side(\"A\") }].step(mut b[side(\"B\")], move h)\n\
             }\n\
             fn main() { let mut a = [S(n: 10)]; let mut b = [S(n: 20)]; print(run(mut a, mut b, false, Handle(v: 5))) }",
            "run<S>",
            &["= call side("][..],
            "a#0[",
        ),
    ];
    for (row, src, fn_name, calls, index_prefix) in rows {
        let printed = built(src);
        let f = raw_function(&printed, fn_name);
        let read_pos = f
            .find(index_prefix)
            .unwrap_or_else(|| panic!("row `{row}` missing `{index_prefix}`:\n{f}"));
        let idx_rest = &f[read_pos + index_prefix.len()..];
        let idx_end = idx_rest
            .find(']')
            .unwrap_or_else(|| panic!("row `{row}` missing closing `]`:\n{f}"));
        let idx_local = &idx_rest[..idx_end];
        let before_read = &f[..read_pos];
        for call_pat in calls {
            assert!(
                before_read.contains(call_pat),
                "row `{row}` should emit `{call_pat}` before `{index_prefix}`:\n{f}"
            );
        }
        assert!(
            before_read.contains(&format!("{idx_local} = ")),
            "row `{row}` should assign index local `{idx_local}` before `{index_prefix}`:\n{f}"
        );
    }
}

/// GIVEN generic `T: I & NoCopy` calls whose concrete methods take plain `self`
/// WHEN indexed, field, wrapper, phantom, and enum receivers build MIR
/// THEN each call passes the receiver place directly with no `copy ` and no `move_out `
#[test]
fn plain_receiver_should_borrow_counted_nocopy_receiver_in_place() {
    let rows = [
        (
            "indexed counted NoCopy",
            "struct S: NoCopy { name: string }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend S: I { fn step(self) -> i64 { self.name.len() } }\n\
             fn run<T: I & NoCopy>(mut arr: [T]) -> i64 { arr[0].step() }\n\
             fn main() { let mut arr = [S(name: \"hello\" + \" world\")]; print(run(mut arr)); print(arr[0].name) }",
            "run<S>",
            "call S.I.step(arr#0[0])",
        ),
        (
            "indexed counted NoCopy with setup and move",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S: NoCopy { name: string }\n\
             interface I { fn step(mut self, move h: Handle) -> i64 }\n\
             extend S: I { fn step(self, move h: Handle) -> i64 { self.name.len() + h.v } }\n\
             fn side() -> i64 { 0 }\n\
             fn run<T: I & NoCopy>(mut arr: [T], move h: Handle) -> i64 { arr[side()].step(move h) }\n\
             fn main() { let mut arr = [S(name: \"hello\" + \" world\")]; print(run(mut arr, Handle(v: 1))); print(arr[0].name) }",
            "run<S>",
            "call S.I.step(arr#0[_],",
        ),
        (
            "generic Holder field",
            "struct S: NoCopy { name: string }\n\
             struct Holder<T: NoCopy> { item: T }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend S: I { fn step(self) -> i64 { self.name.len() } }\n\
             fn run<T: I & NoCopy>(mut h: Holder<T>) -> i64 { h.item.step() }\n\
             fn main() { let mut h = Holder<S>(item: S(name: \"hello\" + \" world\")); print(run(mut h)); print(h.item.name) }",
            "run<S>",
            "call S.I.step(h#0.item)",
        ),
        (
            "disjoint Pair fields with sibling mut",
            "struct S: NoCopy { name: string }\n\
             struct Pair<T: NoCopy> { a: T; b: T }\n\
             interface I { fn step(mut self, mut other: Self) -> i64 }\n\
             extend S: I { fn step(self, mut other: S) -> i64 { other.name += \"!\"; self.name.len() + other.name.len() } }\n\
             fn run<T: I & NoCopy>(mut p: Pair<T>) -> i64 { p.a.step(mut p.b) }\n\
             fn main() { let mut p = Pair<S>(a: S(name: \"hi\" + \"!\"), b: S(name: \"hi\" + \"yo\")); print(run(mut p)); print(p.a.name); print(p.b.name) }",
            "run<S>",
            "call S.I.step(p#0.a, move _)",
        ),
        (
            "generic wrapper Wrap<S>",
            "struct S: NoCopy { name: string }\n\
             struct Wrap<T: NoCopy> { item: T }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend Wrap<S>: I { fn step(self) -> i64 { self.item.name.len() } }\n\
             fn run<T: I & NoCopy>(mut arr: [T]) -> i64 { arr[0].step() }\n\
             fn main() { let mut arr = [Wrap<S>(item: S(name: \"hello\" + \" world\"))]; print(run(mut arr)); print(arr[0].item.name) }",
            "run<Wrap<S>>",
            "call Wrap<S>.I.step(arr#0[0])",
        ),
        (
            "phantom NoCopy wrapper Phantom<S>",
            "struct S: NoCopy { name: string }\n\
             struct Phantom<T: NoCopy> { label: string }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend Phantom<S>: I { fn step(self) -> i64 { self.label.len() } }\n\
             fn run<T: I & NoCopy>(mut arr: [T]) -> i64 { arr[0].step() }\n\
             fn main() {\n\
                 let _s = S(name: \"a\")\n\
                 let mut arr = [Phantom<S>(label: \"hello\" + \" world\")]\n\
                 print(run(mut arr))\n\
                 print(arr[0].label)\n\
             }",
            "run<Phantom<S>>",
            "call Phantom<S>.I.step(arr#0[0])",
        ),
        (
            "enum holding NoCopy",
            "struct S: NoCopy { name: string }\n\
             enum E { One(S); Empty }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend E: I { fn step(self) -> i64 { match self { E.One(s) => s.name.len(); E.Empty => 0 } } }\n\
             fn run<T: I & NoCopy>(mut arr: [T]) -> i64 { arr[0].step() }\n\
             fn main() { let mut arr = [E.One(S(name: \"hello\" + \" world\")), E.Empty]; print(run(mut arr)) }",
            "run<E>",
            "call E.I.step(arr#0[0])",
        ),
    ];
    for (row, src, fn_name, call_pat) in rows {
        let printed = built(src);
        let f = function(&printed, fn_name);
        assert!(
            f.contains(call_pat),
            "row `{row}` should pass place directly via `{call_pat}`:\n{f}"
        );
        assert!(!f.contains("copy "), "row `{row}` should not copy:\n{f}");
        assert!(
            !f.contains("move_out "),
            "row `{row}` should not move_out:\n{f}"
        );
    }
}

/// Checks that a `safe.plain` function does not mention its receiver local before the second
/// `test_present`.
fn assert_safe_plain_skips_prelude(row: &str, src: &str, fn_name: &str, marker: &str) {
    let printed = built(src);
    let f = raw_function(&printed, fn_name);
    let tests: Vec<usize> = f.match_indices("test_present ").map(|(i, _)| i).collect();
    assert!(
        tests.len() >= 2,
        "row `{row}` should emit two test_present checks:\n{f}"
    );
    let second_test = tests[1];
    let after_second = &f[second_test..];
    let plain_line = after_second
        .lines()
        .find(|line| line.contains(marker) && line.contains(" = "))
        .unwrap_or_else(|| panic!("row `{row}` missing receiver assign after second test:\n{f}"));
    let plain_local = plain_line
        .split(" = ")
        .next()
        .expect("receiver assign should have lhs")
        .trim();
    let before_second = &f[..second_test];
    assert!(
        !mentions_local(before_second, plain_local),
        "row `{row}` should not read `{plain_local}` before second test_present:\n{f}"
    );
}

/// Checks that a counted `NoCopy` `safe.plain` function borrows and ends the receiver in place.
fn assert_safe_plain_borrows_nocopy(
    row: &str,
    src: &str,
    fn_name: &str,
    store_after_end: Option<&str>,
) {
    let printed = built(src);
    let f = raw_function(&printed, fn_name);
    let borrow_line = f
        .lines()
        .find(|line| line.contains("= borrow ("))
        .unwrap_or_else(|| panic!("row `{row}` should emit `= borrow (`:\n{f}"));
    let plain_local = borrow_line
        .split(" = borrow (")
        .next()
        .expect("borrow line should have lhs")
        .trim();
    let end_pat = format!("end {plain_local}");
    let end_pos = f
        .find(&end_pat)
        .unwrap_or_else(|| panic!("row `{row}` should emit `{end_pat}`:\n{f}"));
    assert!(!f.contains("copy "), "row `{row}` should not copy:\n{f}");
    assert!(
        !f.contains("move_out "),
        "row `{row}` should not move_out:\n{f}"
    );
    assert!(
        !f.contains(&format!("release {plain_local}")),
        "row `{row}` should not release `{plain_local}`:\n{f}"
    );
    if let Some(store_pat) = store_after_end {
        let store_pos = f
            .find(store_pat)
            .unwrap_or_else(|| panic!("row `{row}` missing `{store_pat}`:\n{f}"));
        assert!(
            end_pos < store_pos,
            "row `{row}` should emit `{end_pat}` before `{store_pat}`:\n{f}"
        );
    }
}

/// GIVEN `?.` `mut self` calls lowered to `safe.plain`
/// WHEN prelude-sensitive calls and counted `NoCopy` `?.` calls build MIR
/// THEN prelude skips the receiver local and counted `NoCopy` receivers borrow and end in place
#[test]
fn safe_plain_receiver_should_skip_prelude_read_and_borrow_nocopy() {
    let prelude_rows = [
        (
            "opt?.step(a, move b)",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { n: i64 }\n\
             interface I { fn step(mut self, a: Handle, move b: Handle) -> i64 }\n\
             extend S: I { fn step(self, a: Handle, move b: Handle) -> i64 { self.n + a.v + b.v } }\n\
             fn run<T: I>(mut opt: T?, a: Handle, move b: Handle) -> i64? { opt?.step(a, move b) }\n\
             fn main() { let mut opt: S? = S(n: 10); let a = Handle(v: 20); print(run(mut opt, a, Handle(v: 5)) ?? -1) }",
            "run<S>",
            "as some)",
        ),
        (
            "uncounted safe receiver with sibling mut and move",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { n: i64 }\n\
             interface I { fn step(mut self, mut other: Self, move h: Handle) -> i64 }\n\
             extend S: I { fn step(self, mut other: S, move h: Handle) -> i64 { other.n += h.v; self.n + other.n } }\n\
             fn side(tag: string) -> i64 { print(tag); 0 }\n\
             fn run<T: I>(mut a: [T?], mut b: [T], move h: Handle) -> i64? { a[side(\"A\")]?.step(mut b[side(\"B\")], move h) }\n\
             fn main() { let mut a: [S?] = [S(n: 10)]; let mut b = [S(n: 20)]; print(run(mut a, mut b, Handle(v: 5)) ?? -1) }",
            "run<S>",
            "as some)",
        ),
        (
            "counted safe receiver with sibling mut and move",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { name: string }\n\
             interface I { fn step(mut self, mut other: Self, move h: Handle) -> i64 }\n\
             extend S: I { fn step(self, mut other: S, move h: Handle) -> i64 { other.name += \"!\"; self.name.len() + other.name.len() + h.v } }\n\
             fn side(tag: string) -> i64 { print(tag); 0 }\n\
             fn run<T: I>(mut a: [T?], mut b: [T], move h: Handle) -> i64? { a[side(\"A\")]?.step(mut b[side(\"B\")], move h) }\n\
             fn main() { let mut a: [S?] = [S(name: \"hi\")]; let mut b = [S(name: \"abc\")]; print(run(mut a, mut b, Handle(v: 5)) ?? -1) }",
            "run<S>",
            "as some)",
        ),
    ];
    for (row, src, fn_name, marker) in prelude_rows {
        assert_safe_plain_skips_prelude(row, src, fn_name, marker);
    }

    let borrow_rows = [
        (
            "x?.step() on counted NoCopy",
            "struct S: NoCopy { name: string }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend S: I { fn step(self) -> i64 { self.name.len() } }\n\
             fn run<T: I & NoCopy>(mut x: T?) -> i64? { x?.step() }\n\
             fn main() { let mut x: S? = S(name: \"hello\" + \" world\"); print(run(mut x) ?? -1); print(x?.name ?? \"\") }",
            "run<S>",
            None,
        ),
        (
            "x?.step(move h) on counted NoCopy",
            "struct Handle: NoCopy { label: string }\n\
             struct S: NoCopy { name: string }\n\
             interface I { fn step(mut self, move h: Handle) -> i64 }\n\
             extend S: I { fn step(self, move h: Handle) -> i64 { self.name.len() + h.label.len() } }\n\
             fn run<T: I & NoCopy>(mut x: T?, move h: Handle) -> i64? { x?.step(move h) }\n\
             fn main() { let mut x: S? = S(name: \"hello\" + \" world\"); print(run(mut x, Handle(label: \"ab\")) ?? -1); print(x?.name ?? \"\") }",
            "run<S>",
            None,
        ),
        (
            "b?.item?.step() on counted NoCopy",
            "struct S: NoCopy { name: string }\n\
             struct BoxOpt<T: NoCopy> { item: T? }\n\
             interface I { fn step(mut self) -> i64 }\n\
             extend S: I { fn step(self) -> i64 { self.name.len() } }\n\
             fn run<T: I & NoCopy>(mut b: BoxOpt<T>?) -> i64? { b?.item?.step() }\n\
             fn main() { let mut b: BoxOpt<S>? = BoxOpt<S>(item: S(name: \"hello\" + \"!\")); print(run(mut b) ?? -1) }",
            "run<S>",
            None,
        ),
        (
            "same-root p.a?.step(mut p.b) on counted NoCopy",
            "struct S: NoCopy { name: string }\n\
             struct OptPair<T: NoCopy> { a: T?; b: T }\n\
             interface I { fn step(mut self, mut other: Self) -> i64 }\n\
             extend S: I { fn step(self, mut other: S) -> i64 { other.name += \"!\"; self.name.len() + other.name.len() } }\n\
             fn run<T: I & NoCopy>(mut p: OptPair<T>) -> i64? { p.a?.step(mut p.b) }\n\
             fn main() { let mut p = OptPair<S>(a: S(name: \"hi\" + \"!\"), b: S(name: \"hi\" + \"yo\")); print(run(mut p) ?? -1); print(p.b.name) }",
            "run<S>",
            Some("p#0.b = move"),
        ),
    ];
    for (row, src, fn_name, store_after_end) in borrow_rows {
        assert_safe_plain_borrows_nocopy(row, src, fn_name, store_after_end);
    }
}

/// GIVEN a `MutCall` with a `NoCopy` indexed `args[0]` call and a sibling `mut b[0]`
/// WHEN its MIR is built
/// THEN the `args[0]` index call runs before `take b#1[0]`
#[test]
fn eval_mut_call_prelude_should_evaluate_complex_arg_zero_before_sibling_mut() {
    let printed = built(
        "struct Token: NoCopy { name: string }\n\
         fn side() -> i64 { 0 }\n\
         fn take_two(a: Token, mut b: Token) -> i64 { b.name += \"!\"; a.name.len() + b.name.len() }\n\
         fn target() -> i64 {\n\
             let xs = [Token(name: \"hi\")]\n\
             let mut b = [Token(name: \"yo\")]\n\
             let n = take_two(xs[side()], mut b[0])\n\
             print(xs[0].name)\n\
             print(b[0].name)\n\
             n\
         }\n\
         fn main() { print(target()) }",
    );
    let f = raw_function(&printed, "target");
    let side_line = f
        .lines()
        .find(|line| line.contains("= call side()"))
        .unwrap_or_else(|| panic!("expected `= call side()` in target:\n{f}"));
    let idx_local = side_line
        .split(" = ")
        .next()
        .expect("call side() should assign an index local")
        .trim();
    let side_pos = f.find("= call side()").expect("side call position");
    let take_pos = f
        .find("= take b#1[0]")
        .unwrap_or_else(|| panic!("expected `= take b#1[0]` in target:\n{f}"));
    assert!(
        side_pos < take_pos,
        "expected `= call side()` before `= take b#1[0]`:\n{f}"
    );
    let call_pat = format!("call take_two(xs#0[{idx_local}], move ");
    assert!(
        f.contains(&call_pat),
        "expected `{call_pat}` reusing `{idx_local}`:\n{f}"
    );
}

/// GIVEN a `safe.plain` `?.` call with a complex `NoCopy` `args[1]` index and a sibling `mut b[0]`
/// WHEN its MIR is built (including an index reading `b[0]` or clearing `opt`)
/// THEN prelude lowering evaluates the `args[1]` index before taking `b[0]` and certifies cleanly
#[test]
fn eval_mut_call_prelude_should_evaluate_complex_arg_after_safe_plain_before_sibling_mut() {
    let cases = [
        (
            "index reading sibling mut b[0]",
            "struct C: NoCopy { name: string }\n\
             interface I { fn step(mut self, a: C, mut b: C) -> i64 }\n\
             extend C: I {\n\
                 fn step(self, a: C, mut b: C) -> i64 {\n\
                     b.name += \"!\"\n\
                     self.name.len() + a.name.len() + b.name.len()\n\
                 }\n\
             }\n\
             fn run<T: I & NoCopy>(mut opt: T?, xs: [C], mut b: [C]) -> i64? {\n\
                 opt?.step(xs[b[0].name.len() - 2], mut b[0])\n\
             }\n\
             fn main() {\n\
                 let mut opt: C? = C(name: \"hello\")\n\
                 let xs = [C(name: \"xy\")]\n\
                 let mut b = [C(name: \"ab\")]\n\
                 print(run(mut opt, xs, mut b) ?? -1)\n\
             }",
        ),
        (
            "index clearing optional receiver",
            "struct C: NoCopy { name: string }\n\
             interface I { fn step(mut self, a: C, mut b: C) -> i64 }\n\
             extend C: I {\n\
                 fn step(self, a: C, mut b: C) -> i64 {\n\
                     b.name += \"!\"\n\
                     self.name.len() + a.name.len() + b.name.len()\n\
                 }\n\
             }\n\
             fn run<T: I & NoCopy>(mut opt: T?, xs: [C], mut b: [C]) -> i64? {\n\
                 opt?.step(xs[{ opt = None; 0 }], mut b[0])\n\
             }\n\
             fn main() {\n\
                 let mut opt: C? = C(name: \"hello\")\n\
                 let xs = [C(name: \"xy\")]\n\
                 let mut b = [C(name: \"ab\")]\n\
                 print(run(mut opt, xs, mut b) ?? -1)\n\
             }",
        ),
    ];
    for (row, src) in cases {
        let printed = built(src);
        let f = raw_function(&printed, "run<C>");
        let take_pos = f
            .find("= take b#2[0]")
            .unwrap_or_else(|| panic!("row '{row}': expected `= take b#2[0]`:\n{f}"));
        let second_test_pos = f.match_indices("test_present opt#0").nth(1).map_or_else(
            || panic!("row '{row}': expected two `test_present opt#0`:\n{f}"),
            |(idx, _)| idx,
        );
        assert!(
            second_test_pos < take_pos,
            "row '{row}': expected second `test_present` before `= take b#2[0]`:\n{f}"
        );
    }
}

struct PlainReadCase<'a> {
    row: &'a str,
    src: &'a str,
    fn_name: &'a str,
    write_pat: &'a str,
    read_pat: &'a str,
    take_pat: Option<&'a str>,
    extras: &'a [&'a str],
}

/// Checks that `fn_name` emits `write_pat` before `read_pat`, never emits `= out 0`, places any
/// sibling `take_pat` after `read_pat`, and emits `extras` in order after `read_pat`.
fn assert_plain_copyable_read(case: &PlainReadCase<'_>) {
    let PlainReadCase {
        row,
        src,
        fn_name,
        write_pat,
        read_pat,
        take_pat,
        extras,
    } = *case;
    let printed = built(src);
    let f = function(&printed, fn_name);
    let write_pos = f
        .find(write_pat)
        .unwrap_or_else(|| panic!("row `{row}` missing `{write_pat}`:\n{f}"));
    let read_pos = f
        .find(read_pat)
        .unwrap_or_else(|| panic!("row `{row}` missing `{read_pat}`:\n{f}"));
    assert!(
        write_pos < read_pos,
        "row `{row}` should emit `{write_pat}` before `{read_pat}`:\n{f}"
    );
    assert!(
        !f.contains("= out 0"),
        "row `{row}` should not emit `= out 0`:\n{f}"
    );
    if let Some(take_pat) = take_pat {
        let take_pos = f
            .find(take_pat)
            .unwrap_or_else(|| panic!("row `{row}` missing `{take_pat}`:\n{f}"));
        assert!(
            read_pos < take_pos,
            "row `{row}` should emit `{read_pat}` before `{take_pat}`:\n{f}"
        );
    }
    let mut cursor = read_pos;
    for pat in extras {
        let offset = f[cursor..]
            .find(pat)
            .unwrap_or_else(|| panic!("row `{row}` missing `{pat}` after `{read_pat}`:\n{f}"));
        cursor += offset + pat.len();
    }
}

/// GIVEN generic `mut self` calls whose concrete conformances take plain `self` on copyable types
/// WHEN later arguments mutate the receiver place, with or without sibling `mut` arguments
/// THEN the later-argument write precedes the receiver read, copy precedes sibling `take`, and no
/// `= out 0` is emitted
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single-rule table covering all copyable plain-receiver shapes"
)]
fn plain_receiver_should_read_copyable_place_after_later_args_and_before_sibling_take() {
    let cases = [
        PlainReadCase {
            row: "indexed copyable repro",
            src: "struct S { n: i64 }\n\
                  interface I { fn val(mut self, x: i64) -> i64 }\n\
                  extend S: I { fn val(self, x: i64) -> i64 { self.n + x } }\n\
                  fn run<T: I>(mut a: [T], move n: T) -> i64 { a[0].val({ a[0] = move n; 5 }) }\n\
                  fn main() { let mut a = [S(n: 200)]; print(run(mut a, S(n: 2000))) }",
            fn_name: "run<S>",
            write_pat: "a#0[0] = ",
            read_pat: "= a#0[0]",
            take_pat: None,
            extras: &[],
        },
        PlainReadCase {
            row: "sibling mut alias a[i].step(mut a[j], ...)",
            src: "struct Named { name: string }\n\
                  interface I { fn step(mut self, mut other: Self, x: i64) -> i64 }\n\
                  extend Named: I {\n\
                      fn step(self, mut other: Named, x: i64) -> i64 {\n\
                          other.name += \"!\"\n\
                          self.name.len() + other.name.len() + x\n\
                      }\n\
                  }\n\
                  fn run<T: I>(mut a: [T], i: i64, j: i64, move n: T) -> i64 {\n\
                      a[i].step(mut a[j], { a[0] = move n; 10 })\n\
                  }\n\
                  fn main() {\n\
                      let mut a = [Named(name: \"ab\"), Named(name: \"cd\")]\n\
                      print(run(mut a, 0, 0, Named(name: \"abcd\")))\n\
                  }",
            fn_name: "run<Named>",
            write_pat: "a#0[0] = ",
            read_pat: "= copy a#0[_]",
            take_pat: Some("= take a#0[_]"),
            extras: &[],
        },
        PlainReadCase {
            row: "bare local copyable uncounted with NoCopy arg",
            src: "struct Handle: NoCopy { v: i64 }\n\
                  struct S { n: i64 }\n\
                  interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
                  extend S: I { fn val(self, h: Handle, x: i64) -> i64 { self.n + h.v + x } }\n\
                  fn run<T: I>(mut x: T, h: Handle, move n: T) -> i64 { x.val(h, { x = move n; 5 }) }\n\
                  fn main() { let mut x = S(n: 200); print(run(mut x, Handle(v: 10), S(n: 2000))) }",
            fn_name: "run<S>",
            write_pat: "x#0 = ",
            read_pat: "= x#0",
            take_pat: None,
            extras: &[],
        },
        PlainReadCase {
            row: "bare local copyable counted with NoCopy arg",
            src: "struct Handle: NoCopy { v: i64 }\n\
                  struct Named { name: string }\n\
                  interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
                  extend Named: I { fn val(self, h: Handle, x: i64) -> i64 { self.name.len() + h.v + x } }\n\
                  fn run<T: I>(mut x: T, h: Handle, move n: T) -> i64 { x.val(h, { x = move n; 5 }) }\n\
                  fn main() {\n\
                      let mut x = Named(name: \"ab\")\n\
                      print(run(mut x, Handle(v: 10), Named(name: \"abcdefghij\")))\n\
                  }",
            fn_name: "run<Named>",
            write_pat: "x#0 = ",
            read_pat: "= borrow x#0",
            take_pat: None,
            extras: &[],
        },
        PlainReadCase {
            row: "mixed-root uncounted Plain with counted sibling mut",
            src: "struct S { n: i64 }\n\
                  struct Mixed<T> { v: T; xs: [i64] }\n\
                  interface I { fn step(mut self, mut xs: [i64], x: i64) -> i64 }\n\
                  extend S: I { fn step(self, mut xs: [i64], x: i64) -> i64 { xs.push(self.n); xs.len() + x } }\n\
                  fn run<T: I>(mut a: [Mixed<T>], i: i64, j: i64, move n: T) -> i64 {\n\
                      a[i].v.step(mut a[j].xs, { a[0].v = move n; 10 })\n\
                  }\n\
                  fn main() { let mut a = [Mixed(v: S(n: 1), xs: [5])]; print(run(mut a, 0, 0, S(n: 99))) }",
            fn_name: "run<S>",
            write_pat: "a#0[0].v = ",
            read_pat: "= a#0[_].v",
            take_pat: Some("= take a#0[_].xs"),
            extras: &[],
        },
        PlainReadCase {
            row: "direct plain-local sibling mut and non-taken field",
            src: "struct S { n: i64 }\n\
                  struct Ctr { c: i64 }\n\
                  interface I { fn step(mut self, mut y: i64, mut c: i64, x: i64) -> i64 }\n\
                  extend S: I { fn step(self, mut y: i64, mut c: i64, x: i64) -> i64 { y += 1; c += 2; self.n + y + c + x } }\n\
                  fn run<T: I>(mut a: [T], mut y: i64, mut ctr: Ctr, move n: T) -> i64 {\n\
                      a[0].step(mut y, mut ctr.c, { a[0] = move n; 5 })\n\
                  }\n\
                  fn main() {\n\
                      let mut a = [S(n: 200)]; let mut y = 10; let mut ctr = Ctr(c: 20)\n\
                      print(run(mut a, mut y, mut ctr, S(n: 2000))); print(y); print(ctr.c)\n\
                  }",
            fn_name: "run<S>",
            write_pat: "a#0[0] = ",
            read_pat: "= a#0[0]",
            take_pat: None,
            extras: &["y#1 = out 1", "= out 2", "ctr#2.c = "],
        },
    ];
    for case in &cases {
        assert_plain_copyable_read(case);
    }
}

/// GIVEN generic `mut self` calls on bare-local `NoCopy` receivers whose conformances take plain
/// `self`
/// WHEN a later argument reassigns the receiver local
/// THEN the assignment precedes the call, the call borrows `x#0` in place, and no copy or pin
/// precedes the assignment
#[test]
fn plain_receiver_should_borrow_nocopy_bare_local_after_later_args() {
    let rows = [
        (
            "uncounted NoCopy bare local",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S: NoCopy { n: i64 }\n\
             interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
             extend S: I { fn val(self, h: Handle, x: i64) -> i64 { self.n + h.v + x } }\n\
             fn run<T: I & NoCopy>(mut x: T, h: Handle, move n: T) -> i64 { x.val(h, { x = move n; 5 }) }\n\
             fn main() { let mut x = S(n: 200); print(run(mut x, Handle(v: 10), S(n: 2000))) }",
            "run<S>",
            "x#0 = ",
            "call S.I.val(x#0, ",
        ),
        (
            "counted NoCopy bare local",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S: NoCopy { name: string }\n\
             interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
             extend S: I { fn val(self, h: Handle, x: i64) -> i64 { self.name.len() + h.v + x } }\n\
             fn run<T: I & NoCopy>(mut x: T, h: Handle, move n: T) -> i64 { x.val(h, { x = move n; 5 }) }\n\
             fn main() { let mut x = S(name: \"ab\"); print(run(mut x, Handle(v: 10), S(name: \"abcdefghij\"))) }",
            "run<S>",
            "x#0 = ",
            "call S.I.val(x#0, ",
        ),
    ];
    for (row, src, fn_name, write_pat, call_pat) in rows {
        let printed = built(src);
        let f = raw_function(&printed, fn_name);
        let write_pos = f
            .find(write_pat)
            .unwrap_or_else(|| panic!("row `{row}` missing `{write_pat}`:\n{f}"));
        let call_pos = f
            .find(call_pat)
            .unwrap_or_else(|| panic!("row `{row}` missing `{call_pat}`:\n{f}"));
        assert!(
            write_pos < call_pos,
            "row `{row}` should emit `{write_pat}` before `{call_pat}`:\n{f}"
        );
        assert!(!f.contains("copy "), "row `{row}` should not copy:\n{f}");
        let before_write = &f[..write_pos];
        assert!(
            !before_write.contains("move x#0") && !before_write.contains("= x#0"),
            "row `{row}` should not move or pin `x#0` before `{write_pat}`:\n{f}"
        );
    }
}

/// GIVEN generic `mut self` calls on `a[99]` whose concrete conformances take plain `self`
/// WHEN a later argument returns early
/// THEN the early `return` block precedes any `a#0[99]` bounds check or read
#[test]
fn plain_receiver_should_skip_oob_read_when_later_arg_exits() {
    let rows = [
        (
            "copyable S early return with move",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { n: i64 }\n\
             interface I { fn val(mut self, x: i64) -> i64 }\n\
             extend S: I { fn val(self, x: i64) -> i64 { self.n + x } }\n\
             fn run<T: I>(mut a: [T], early: bool, move h: Handle) -> i64 {\n\
                 a[99].val(if early { let _ = move h; return 42 } else { h.v })\n\
             }\n\
             fn main() { let mut a = [S(n: 1)]; print(run(mut a, true, Handle(v: 1))) }",
            "run<S>",
        ),
        (
            "zero-sized Empty early return with move",
            "struct Handle: NoCopy { v: i64 }\n\
             struct Empty {}\n\
             interface I { fn val(mut self, x: i64) -> i64 }\n\
             extend Empty: I { fn val(self, x: i64) -> i64 { x } }\n\
             fn run<T: I>(mut a: [T], early: bool, move h: Handle) -> i64 {\n\
                 a[99].val(if early { let _ = move h; return 42 } else { h.v })\n\
             }\n\
             fn main() { let mut a = [Empty()]; print(run(mut a, true, Handle(v: 1))) }",
            "run<Empty>",
        ),
        (
            "copyable S early return with sibling mut",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { n: i64 }\n\
             interface I { fn step(mut self, mut other: Self, x: i64) -> i64 }\n\
             extend S: I { fn step(self, mut other: S, x: i64) -> i64 { other.n += 1; self.n + other.n + x } }\n\
             fn run<T: I>(mut a: [T], early: bool, move h: Handle) -> i64 {\n\
                 a[99].step(mut a[98], if early { let _ = move h; return 42 } else { h.v })\n\
             }\n\
             fn main() { let mut a = [S(n: 1)]; print(run(mut a, true, Handle(v: 1))) }",
            "run<S>",
        ),
        (
            "copyable S early return kept inline by NoCopy arg",
            "struct Handle: NoCopy { v: i64 }\n\
             struct S { n: i64 }\n\
             interface I { fn val(mut self, h: Handle, x: i64) -> i64 }\n\
             extend S: I { fn val(self, h: Handle, x: i64) -> i64 { self.n + h.v + x } }\n\
             fn run<T: I>(mut a: [T], h: Handle, early: bool) -> i64 {\n\
                 a[99].val(h, if early { return 42 } else { 1 })\n\
             }\n\
             fn main() { let mut a = [S(n: 1)]; print(run(mut a, Handle(v: 1), true)) }",
            "run<S>",
        ),
    ];
    for (row, src, fn_name) in rows {
        let printed = built(src);
        let f = raw_function(&printed, fn_name);
        let ret_pos = f
            .find("\n    return ")
            .unwrap_or_else(|| panic!("row `{row}` missing early `return`:\n{f}"));
        let read_pos = f
            .find("a#0[99]")
            .unwrap_or_else(|| panic!("row `{row}` missing `a#0[99]`:\n{f}"));
        assert!(
            ret_pos < read_pos,
            "row `{row}` should emit early `return` before `a#0[99]`:\n{f}"
        );
    }
}

/// GIVEN a counted `NoCopy` plain-`self` receiver with a direct plain-local sibling `mut` argument
/// WHEN MIR is built for `p.a.step(mut y)`
/// THEN `y#1` moves directly into the call and receives `out 1` with no temporary copy
#[test]
fn plain_receiver_nocopy_with_direct_sibling_mut_should_keep_direct_local() {
    let rows = [(
        "counted NoCopy plain receiver with direct sibling mut, unchanged",
        "struct S: NoCopy { name: string }\n\
         struct Pair<T: NoCopy> { a: T; b: T }\n\
         interface I { fn step(mut self, mut y: string) -> i64 }\n\
         extend S: I { fn step(self, mut y: string) -> i64 { y += \"!\"; self.name.len() + y.len() } }\n\
         fn run<T: I & NoCopy>(mut p: Pair<T>, mut y: string) -> i64 { p.a.step(mut y) }\n\
         fn main() {\n\
             let mut p = Pair<S>(a: S(name: \"hi\" + \"!\"), b: S(name: \"ok\"))\n\
             let mut y = \"hi\" + \"xy\"\n\
             print(run(mut p, mut y))\n\
             print(y)\n\
         }",
        "run<S>",
    )];
    for (row, src, fn_name) in rows {
        let printed = built(src);
        let f = raw_function(&printed, fn_name);
        assert!(
            f.contains("call S.I.step(p#0.a, move y#1)"),
            "row `{row}` should pass `y#1` directly:\n{f}"
        );
        assert!(
            f.contains("y#1 = out 1"),
            "row `{row}` should write `out 1` into `y#1`:\n{f}"
        );
        assert!(!f.contains("copy "), "row `{row}` should not copy:\n{f}");
    }
}

/// GIVEN generic `mut self` calls whose conformances take plain `self` with a `move b: Buf` arg
/// WHEN MIR is built for `NoCopy`, copyable, 3-way `apart`, and safe `?.` receivers
/// THEN `lower_mut_call_arg` moves the prelude temporary directly into each call without copying it
#[test]
fn plain_receiver_should_move_prelude_temp_without_copy() {
    let absorb_iface = "struct Buf: NoCopy { xs: [i64] }\n\
                        interface I { fn absorb(mut self, move b: Buf) -> Buf }\n";
    let absorb_impl = "extend S: I {\n\
                           fn absorb(self, move b: Buf) -> Buf {\n\
                               let mut c = move b\n\
                               c.xs.push(self.n)\n\
                               c\n\
                           }\n\
                       }\n";
    let rows = [
        (
            "NoCopy receiver with move b",
            format!(
                "{absorb_iface}struct S: NoCopy {{ n: i64 }}\n{absorb_impl}\
                 fn run<T: I & NoCopy>(mut a: [T], move b: Buf) -> Buf {{ a[0].absorb(move b) }}\n\
                 fn main() {{ let mut a = [S(n: 1)]; let mut b = Buf(xs: []); b = run(mut a, move b); print(b.xs.len()) }}"
            ),
            1usize,
        ),
        (
            "copyable receiver with move b",
            format!(
                "{absorb_iface}struct S {{ n: i64 }}\n{absorb_impl}\
                 fn run<T: I>(mut a: [T], move b: Buf) -> Buf {{ a[0].absorb(move b) }}\n\
                 fn main() {{ let mut a = [S(n: 1)]; let mut b = Buf(xs: []); b = run(mut a, move b); print(b.xs.len()) }}"
            ),
            1,
        ),
        (
            "apart 3-way branch with move b",
            "struct Buf: NoCopy { xs: [i64] }\n\
             struct S { xs: [i64] }\n\
             interface I { fn absorb3(mut self, mut x: Self, mut y: Self, move b: Buf) -> Buf }\n\
             extend S: I {\n\
                 fn absorb3(self, mut x: S, mut y: S, move b: Buf) -> Buf {\n\
                     x.xs.push(1); y.xs.push(2)\n\
                     let mut c = move b; c.xs.push(self.xs.len()); c\n\
                 }\n\
             }\n\
             fn run<T: I>(mut a: [T], i: i64, j: i64, k: i64, move b: Buf) -> Buf {\n\
                 a[i].absorb3(mut a[j], mut a[k], move b)\n\
             }\n\
             fn main() {\n\
                 let mut a = [S(xs: [0]), S(xs: [1]), S(xs: [2])]\n\
                 let mut b = Buf(xs: []); b = run(mut a, 0, 1, 2, move b); print(b.xs.len())\n\
             }"
            .to_owned(),
            2,
        ),
        (
            "safe plain receiver with sibling mut and move b",
            "struct Buf: NoCopy { xs: [i64] }\n\
             struct S: NoCopy { n: i64 }\n\
             interface I { fn absorb(mut self, mut other: [i64], move b: Buf) -> Buf }\n\
             extend S: I {\n\
                 fn absorb(self, mut other: [i64], move b: Buf) -> Buf {\n\
                     other.push(self.n)\n\
                     let mut c = move b; c.xs.push(other.len()); c\n\
                 }\n\
             }\n\
             fn run<T: I & NoCopy>(mut opt: T?, mut a: [[i64]], move b: Buf, clear: bool) -> Buf? {\n\
                 opt?.absorb(mut a[0], { if clear { opt = None }; move b })\n\
             }\n\
             fn main() {\n\
                 let mut opt: S? = S(n: 1); let mut a = [[10]]; let b = Buf(xs: [])\n\
                 print(run(mut opt, mut a, move b, false)?.xs?.len() ?? -1)\n\
             }"
            .to_owned(),
            1,
        ),
    ];
    for (row, src, expected_moves) in rows {
        let printed = built(&src);
        let f = raw_function(&printed, "run<S>");
        let move_line = f
            .lines()
            .find(|line| line.contains(" = move b#"))
            .unwrap_or_else(|| panic!("row `{row}` should move `b` into a prelude temp:\n{f}"));
        let prelude_temp = move_line
            .split(" = move b#")
            .next()
            .expect("split should yield lhs")
            .trim();
        let copy_pat = format!("= copy {prelude_temp}");
        assert!(
            !f.contains(&copy_pat),
            "row `{row}` should not copy prelude temp `{prelude_temp}`:\n{f}"
        );
        let call_arg = format!("move {prelude_temp})");
        assert_eq!(
            f.matches(&call_arg).count(),
            expected_moves,
            "row `{row}` should pass `move {prelude_temp}` directly into {expected_moves} call(s):\n{f}"
        );
    }
}

/// GIVEN a safe `?.` plain-`self` call `opt?.f3(mut a[i], mut u, mut a[j])` with uncounted `u`
/// WHEN MIR is built for `run<S>`
/// THEN `run<S>` emits the `i != j` `apart` test between the two taken array elements
#[test]
fn safe_plain_receiver_should_keep_apart_test_when_uncounted_sibling_sits_between() {
    let src = "struct S { xs: [i64] }\n\
               interface I { fn f3(mut self, mut a: Self, mut u: i64, mut b: Self) }\n\
               extend S: I {\n\
                   fn f3(self, mut a: S, mut u: i64, mut b: S) {\n\
                       a.xs.push(u)\n\
                       u += 1\n\
                       b.xs.push(self.xs.len())\n\
                   }\n\
               }\n\
               fn run<T: I>(mut opt: T?, mut a: [T], mut u: i64, i: i64, j: i64) {\n\
                   let _ = opt?.f3(mut a[i], mut u, mut a[j])\n\
               }\n\
               fn main() {\n\
                   let mut opt: S? = S(xs: [0])\n\
                   let mut a = [S(xs: [1]), S(xs: [2])]\n\
                   let mut u = 5\n\
                   run(mut opt, mut a, mut u, 0, 1)\n\
                   print(a[0].xs.len())\n\
               }";
    let printed = built(src);
    let f = raw_function(&printed, "run<S>");
    assert!(
        f.contains("i#3 != j#4"),
        "expected `i#3 != j#4` apart test in `run<S>`:\n{f}"
    );
}

/// GIVEN `mut` calls with a counted `NoCopy` prelude temporary for a borrowed parameter
/// WHEN `mir` is built across plain, `apart`, concrete `mut self`, safe `?.`, and `move self`
/// THEN `mir::certify` accepts every row and `move buf` arguments do not copy their prelude temp
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of six borrowed prelude-temp shapes"
)]
fn mut_call_should_certify_borrowed_counted_nocopy_prelude_temps() {
    let rows: [(&str, &str, &str, Option<usize>); 6] = [
        (
            "plain non-generic mut call",
            "struct H: NoCopy { tag: string }\n\
             fn f(a: H, mut x: [i64], b: H) -> i64 {\n\
                 x.push(a.tag.len() + b.tag.len())\n\
                 x.len()\n\
             }\n\
             fn target(seed: string) -> i64 {\n\
                 let h1 = H(tag: \"{seed}1\")\n\
                 let mut xs = [0]\n\
                 f(h1, mut xs, H(tag: \"{seed}2\"))\n\
             }\n\
             fn main() { print(target(\"ok\")) }",
            "target",
            None,
        ),
        (
            "non-safe plain-self with borrowed H and move buf",
            "struct H: NoCopy { tag: string }\n\
             struct Buf: NoCopy { xs: [i64] }\n\
             struct S { n: i64 }\n\
             interface I { fn f(mut self, h: H, move buf: Buf) -> Buf }\n\
             extend S: I {\n\
                 fn f(self, h: H, move buf: Buf) -> Buf {\n\
                     let mut c = move buf\n\
                     c.xs.push(self.n + h.tag.len())\n\
                     c\n\
                 }\n\
             }\n\
             fn run<T: I>(mut a: [T], seed: string, move buf: Buf) -> Buf {\n\
                 a[0].f({ H(tag: \"{seed}1\") }, move buf)\n\
             }\n\
             fn main() {\n\
                 let mut a = [S(n: 1)]\n\
                 let mut b = Buf(xs: [])\n\
                 b = run(mut a, \"ok\", move b)\n\
                 print(b.xs.len())\n\
             }",
            "run<S>",
            Some(1),
        ),
        (
            "non-safe 3-way apart with borrowed H and move buf",
            "struct H: NoCopy { tag: string }\n\
             struct Buf: NoCopy { xs: [i64] }\n\
             struct S { xs: [i64] }\n\
             interface I { fn f(mut self, mut x: Self, mut y: Self, h: H, move buf: Buf) -> Buf }\n\
             extend S: I {\n\
                 fn f(self, mut x: S, mut y: S, h: H, move buf: Buf) -> Buf {\n\
                     x.xs.push(1)\n\
                     y.xs.push(2)\n\
                     let mut c = move buf\n\
                     c.xs.push(self.xs.len() + h.tag.len())\n\
                     c\n\
                 }\n\
             }\n\
             fn run<T: I>(mut a: [T], i: i64, j: i64, k: i64, seed: string, move buf: Buf) -> Buf {\n\
                 a[i].f(mut a[j], mut a[k], { H(tag: \"{seed}1\") }, move buf)\n\
             }\n\
             fn main() {\n\
                 let mut a = [S(xs: [0]), S(xs: [1]), S(xs: [2])]\n\
                 let mut b = Buf(xs: [])\n\
                 b = run(mut a, 0, 1, 2, \"ok\", move b)\n\
                 print(b.xs.len())\n\
             }",
            "run<S>",
            Some(2),
        ),
        (
            "concrete mut self with borrowed H and move buf",
            "struct H: NoCopy { tag: string }\n\
             struct Buf: NoCopy { xs: [i64] }\n\
             struct S {\n\
                 n: i64\n\
                 fn f(mut self, h: H, move buf: Buf) -> Buf {\n\
                     self.n += h.tag.len()\n\
                     let mut c = move buf\n\
                     c.xs.push(self.n)\n\
                     c\n\
                 }\n\
             }\n\
             fn target(mut a: [S], seed: string, move buf: Buf) -> Buf {\n\
                 a[0].f({ H(tag: \"{seed}1\") }, move buf)\n\
             }\n\
             fn main() {\n\
                 let mut a = [S(n: 1)]\n\
                 let mut b = Buf(xs: [])\n\
                 b = target(mut a, \"ok\", move b)\n\
                 print(a[0].n + b.xs.len())\n\
             }",
            "target",
            Some(1),
        ),
        (
            "safe apart with borrowed H and move buf",
            "struct H: NoCopy { tag: string }\n\
             struct Buf: NoCopy { xs: [i64] }\n\
             struct S { xs: [i64] }\n\
             interface I { fn f(mut self, mut x: Self, mut y: Self, h: H, move buf: Buf) -> Buf }\n\
             extend S: I {\n\
                 fn f(self, mut x: S, mut y: S, h: H, move buf: Buf) -> Buf {\n\
                     x.xs.push(1)\n\
                     y.xs.push(2)\n\
                     let mut c = move buf\n\
                     c.xs.push(self.xs.len() + h.tag.len())\n\
                     c\n\
                 }\n\
             }\n\
             fn run<T: I>(mut opt: T?, mut a: [T], i: i64, j: i64, seed: string, move buf: Buf) -> Buf? {\n\
                 opt?.f(mut a[i], mut a[j], { H(tag: \"{seed}1\") }, move buf)\n\
             }\n\
             fn main() {\n\
                 let mut opt: S? = S(xs: [0])\n\
                 let mut a = [S(xs: [1]), S(xs: [2])]\n\
                 let b = Buf(xs: [])\n\
                 print(run(mut opt, mut a, 0, 1, \"ok\", move b)?.xs?.len() ?? -1)\n\
             }",
            "run<S>",
            Some(2),
        ),
        (
            "NoCopy move self with borrowed H",
            "struct H: NoCopy { tag: string }\n\
             struct Snc: NoCopy {\n\
                 tag: string\n\
                 fn take_with_h(move self, mut other: Snc, h: H) -> i64 {\n\
                     other.tag += \"!\"\n\
                     self.tag.len() + other.tag.len() + h.tag.len()\n\
                 }\n\
             }\n\
             fn target(seed: string, zero: i64) -> i64 {\n\
                 let snc = Snc(tag: \"{seed}a\")\n\
                 let mut s2 = [Snc(tag: \"{seed}b\")]\n\
                 snc.take_with_h(mut s2[zero], H(tag: \"{seed}c\"))\n\
             }\n\
             fn main() { print(target(\"ok\", 0)) }",
            "target",
            None,
        ),
    ];
    for (row, src, fn_name, expected_buf_moves) in rows {
        let printed = built(src);
        let f = raw_function(&printed, fn_name);
        assert!(
            f.contains("call "),
            "row `{row}` should contain a lowered call:\n{f}"
        );
        if let Some(expected_moves) = expected_buf_moves {
            let move_line = f
                .lines()
                .find(|line| line.contains(" = move buf#"))
                .unwrap_or_else(|| {
                    panic!("row `{row}` should move `buf` into a prelude temp:\n{f}")
                });
            let prelude_temp = move_line
                .split(" = move buf#")
                .next()
                .expect("split should yield lhs")
                .trim();
            let copy_pat = format!("= copy {prelude_temp}");
            assert!(
                !f.contains(&copy_pat),
                "row `{row}` should not copy prelude temp `{prelude_temp}`:\n{f}"
            );
            let call_arg = format!("move {prelude_temp})");
            assert_eq!(
                f.matches(&call_arg).count(),
                expected_moves,
                "row `{row}` should pass `move {prelude_temp}` directly into {expected_moves} call(s):\n{f}"
            );
        }
    }
}

/// Checks every `SetOut` in `f` hands back its own `mut` parameter local directly.
/// Also checks no `Copy` copies a `mut` parameter whole and every `End` precedes `SetOut`
/// in returning blocks.
fn assert_clean_mut_param_set_outs(row: &str, f: &Function) {
    let mut set_outs = 0;
    for (b, block) in f.blocks.iter().enumerate() {
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign {
                    dest,
                    value: Rvalue::SetOut { index, value },
                } => {
                    set_outs += 1;
                    assert!(
                        dest.is_none(),
                        "row `{row}` bb{b} should have no destination on `SetOut`: {f:?}"
                    );
                    assert_eq!(
                        f.muts.get(*index),
                        Some(&true),
                        "row `{row}` bb{b} should target a `mut` parameter: {f:?}"
                    );
                    let hands_back_own = matches!(value, Operand::Move(local) if local.0 == *index)
                        || matches!(
                            value,
                            Operand::Read(place)
                                if place.local.0 == *index && place.projections.is_empty()
                        );
                    assert!(
                        hands_back_own,
                        "row `{row}` bb{b} `SetOut` {index} should hand back its own local, got {value:?}:\n{f:?}"
                    );
                }
                Statement::Assign {
                    value: Rvalue::Copy(place),
                    ..
                } => {
                    assert!(
                        !(f.muts.get(place.local.0) == Some(&true) && place.projections.is_empty()),
                        "row `{row}` bb{b} should not copy `mut` parameter {:?} whole:\n{f:?}",
                        place.local,
                    );
                }
                _ => {}
            }
        }
        if matches!(block.term, Terminator::Return(_)) {
            let last_end = block
                .stmts
                .iter()
                .rposition(|stmt| matches!(stmt, Statement::End(_)));
            let first_set_out = block.stmts.iter().position(|stmt| {
                matches!(
                    stmt,
                    Statement::Assign {
                        value: Rvalue::SetOut { .. },
                        ..
                    }
                )
            });
            if let (Some(last_end), Some(first_set_out)) = (last_end, first_set_out) {
                assert!(
                    last_end < first_set_out,
                    "row `{row}` bb{b} should emit every `End` before `SetOut` (last_end={last_end}, first_set_out={first_set_out}):\n{f:?}"
                );
            }
        }
    }
    assert!(
        set_outs > 0,
        "row `{row}` should contain at least one `SetOut`:\n{f:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of twelve early-return borrow shapes"
)]
fn early_return_under_borrowed_mut_param_should_end_borrows_before_set_out() {
    let rows = [
        (
            "let_else_enum",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut p: Pair, early: bool) -> string {\n\
                 let Opt.Full(h, t) = p.opt else {\n\
                     p.n = 2\n\
                     return \"empty\"\n\
                 }\n\
                 print(h.s)\n\
                 if early { return t }\n\
                 t\n\
             }\n\
             fn main() {\n\
                 let mut empty = Pair(opt: Opt.Empty, n: 0)\n\
                 print(run(mut empty, false))\n\
                 print(empty.n)\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), n: 1)\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "match_arm",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut p: Pair, early: bool) -> string {\n\
                 match p.opt {\n\
                     Opt.Full(h, t) => {\n\
                         print(h.s)\n\
                         if early { return t }\n\
                         t\n\
                     }\n\
                     Opt.Empty => {\n\
                         p.n = 2\n\
                         \"empty\"\n\
                     }\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), n: 1)\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "if_let",
            "struct Handle: NoCopy { s: string }\n\
             struct BoxOpt { h: Handle?; n: i64 }\n\
             fn run(mut p: BoxOpt, early: bool) -> string {\n\
                 if let h = p.h {\n\
                     if early { return h.s }\n\
                     h.s\n\
                 } else {\n\
                     p.n = 2\n\
                     \"empty\"\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = BoxOpt(h: Some(Handle(s: \"a\")), n: 1)\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "if_let_chain_some",
            "struct Handle: NoCopy { s: string }\n\
             struct TwoOpt { a: Handle?; b: Handle? }\n\
             fn run(mut p: TwoOpt, early: bool) -> string {\n\
                 if let x = p.a && let y = p.b {\n\
                     if early { return \"{x.s}:{y.s}\" }\n\
                     \"{x.s}:{y.s}\"\n\
                 } else {\n\
                     \"empty\"\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = TwoOpt(a: Some(Handle(s: \"a\")), b: Some(Handle(s: \"b\")))\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "if_let_chain_pattern",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct MixOpt { a: Opt; b: Handle? }\n\
             fn run(mut p: MixOpt, early: bool) -> string {\n\
                 if let Opt.Full(h, t) = p.a && let y = p.b {\n\
                     if early { return \"{h.s}:{t}:{y.s}\" }\n\
                     \"{h.s}:{t}:{y.s}\"\n\
                 } else {\n\
                     \"empty\"\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = MixOpt(a: Opt.Full(Handle(s: \"a\"), \"t\"), b: Some(Handle(s: \"b\")))\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "for_loop",
            "struct Handle: NoCopy { s: string }\n\
             struct Bag { items: [Handle]; n: i64 }\n\
             fn run(mut p: Bag) -> string {\n\
                 for h in p.items {\n\
                     return h.s\n\
                 }\n\
                 p.n = 2\n\
                 \"empty\"\n\
             }\n\
             fn main() {\n\
                 let mut p = Bag(items: [Handle(s: \"a\")], n: 0)\n\
                 print(run(mut p))\n\
             }",
        ),
        (
            "let_else_some_else_return",
            "struct Handle: NoCopy { s: string }\n\
             struct BoxOpt { opt: Handle?; n: i64 }\n\
             fn run(mut p: BoxOpt) -> string {\n\
                 let h = p.opt else {\n\
                     p.n = 2\n\
                     return \"empty\"\n\
                 }\n\
                 h.s\n\
             }\n\
             fn main() {\n\
                 let mut p = BoxOpt(opt: None, n: 0)\n\
                 print(run(mut p))\n\
                 print(p.n)\n\
             }",
        ),
        (
            "let_else_some_else_write_opt",
            "struct Handle: NoCopy { s: string }\n\
             struct BoxOpt { opt: Handle? }\n\
             fn run(mut p: BoxOpt) -> string {\n\
                 let h = p.opt else {\n\
                     p.opt = Some(Handle(s: \"x\"))\n\
                     return \"empty\"\n\
                 }\n\
                 h.s\n\
             }\n\
             fn main() {\n\
                 let mut p = BoxOpt(opt: None)\n\
                 print(run(mut p))\n\
                 if let h = p.opt { print(h.s) }\n\
             }",
        ),
        (
            "call_arg_under_if_let",
            "struct Handle: NoCopy { s: string }\n\
             struct BoxOpt { opt: Handle?; n: i64 }\n\
             fn id(s: string) -> string { s }\n\
             fn run(mut p: BoxOpt, early: bool) -> string {\n\
                 if let h = p.opt {\n\
                     id(if early { return h.s } else { h.s })\n\
                 } else {\n\
                     p.n = 2\n\
                     \"empty\"\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = BoxOpt(opt: Some(Handle(s: \"a\")), n: 0)\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "with_non_mut_nocopy_param",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut p: Pair, extra: Handle, early: bool) -> string {\n\
                 let Opt.Full(h, t) = p.opt else {\n\
                     p.n = 2\n\
                     return extra.s\n\
                 }\n\
                 if early { return \"{h.s}:{extra.s}\" }\n\
                 \"{t}:{extra.s}\"\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), n: 0)\n\
                 print(run(mut p, Handle(s: \"b\"), true))\n\
             }",
        ),
        (
            "two_mut_params_nested",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut a: Pair, mut b: Pair, early: bool) -> string {\n\
                 let Opt.Full(ha, ta) = a.opt else {\n\
                     a.n = 10\n\
                     return \"a-empty\"\n\
                 }\n\
                 let Opt.Full(hb, tb) = b.opt else {\n\
                     b.n = 20\n\
                     return \"{ha.s}:b-empty\"\n\
                 }\n\
                 if early { return \"{ha.s}:{hb.s}\" }\n\
                 \"{ta}:{tb}\"\n\
             }\n\
             fn main() {\n\
                 let mut a = Pair(opt: Opt.Full(Handle(s: \"A\"), \"ta\"), n: 10)\n\
                 let mut b = Pair(opt: Opt.Full(Handle(s: \"B\"), \"tb\"), n: 20)\n\
                 print(run(mut a, mut b, true))\n\
             }",
        ),
        (
            "guard_inside_outer_let_else",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; other: Opt; n: i64 }\n\
             fn run(mut p: Pair, early: bool) -> string {\n\
                 let Opt.Full(h, t) = p.opt else {\n\
                     p.n = 2\n\
                     return \"empty\"\n\
                 }\n\
                 match p.other {\n\
                     Opt.Full(g, u) if { if early { return \"{h.s}:{g.s}\" }; u.len() > 0 } => \"{t}:{u}\"\n\
                     _ => t\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), other: Opt.Full(Handle(s: \"g\"), \"u\"), n: 1)\n\
                 print(run(mut p, true))\n\
             }",
        ),
    ];
    for (row, src) in rows {
        let f = built_function(src, "run");
        assert_clean_mut_param_set_outs(row, &f);
    }
}

#[test]
fn early_return_under_borrowed_mut_param_controls_should_keep_set_out() {
    let rows = [
        (
            "normal fallthrough under let else, unchanged",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut p: Pair) -> string {\n\
                 let Opt.Full(h, t) = p.opt else {\n\
                     p.n = 2\n\
                     return \"empty\"\n\
                 }\n\
                 print(h.s)\n\
                 t\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), n: 1)\n\
                 print(run(mut p))\n\
             }",
        ),
        (
            "standalone match guard early return, unchanged",
            "struct Handle: NoCopy { s: string }\n\
             enum Opt { Full(Handle, string); Empty }\n\
             struct Pair { opt: Opt; n: i64 }\n\
             fn run(mut p: Pair, early: bool) -> string {\n\
                 match p.opt {\n\
                     Opt.Full(h, t) if { if early { return t }; h.s.len() > 0 } => h.s\n\
                     _ => {\n\
                         p.n = 2\n\
                         \"empty\"\n\
                     }\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(Handle(s: \"a\"), \"t\"), n: 1)\n\
                 print(run(mut p, true))\n\
             }",
        ),
        (
            "copyable mut param early return under match and for, unchanged",
            "enum Opt { Full(string, string); Empty }\n\
             struct Pair { opt: Opt; items: [string]; n: i64 }\n\
             fn run(mut p: Pair, early: bool) -> string {\n\
                 match p.opt {\n\
                     Opt.Full(a, t) => {\n\
                         print(a)\n\
                         if early { return t }\n\
                         for x in p.items { return x }\n\
                         t\n\
                     }\n\
                     Opt.Empty => {\n\
                         p.n = 2\n\
                         \"empty\"\n\
                     }\n\
                 }\n\
             }\n\
             fn main() {\n\
                 let mut p = Pair(opt: Opt.Full(\"a\", \"t\"), items: [\"x\"], n: 2)\n\
                 print(run(mut p, true))\n\
             }",
        ),
    ];
    for (row, src) in rows {
        let f = built_function(src, "run");
        assert_clean_mut_param_set_outs(row, &f);
    }
}
