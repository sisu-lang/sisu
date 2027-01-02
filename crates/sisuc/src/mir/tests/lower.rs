use std::fmt::Write as _;

use rustc_hash::FxHashMap;

use super::*;
use crate::mir::lower::{ARM_STEPS, LOCAL_OF_READS, MENTION_PROBES, Mentions, PATH_COPIES, WALKED};
use crate::mir::print::EXAMINED;
use crate::tir::TypeArgs;

/// Calls run in source order, and an `i64` is returned by a read, not moved.
#[test]
fn straight_line_call_order() {
    let printed = lowered("fn g(x: i64) -> i64 { x }\nfn f() -> i64 { g(1) + g(2) }");
    has(
        &printed,
        "f",
        &["_ = call g(1)", "_ = call g(2)", "_ = _ + _", "return _"],
    );
}

/// An `i64` operand is pinned as a string one is: `g` gets the `n` from before the `if`.
#[test]
fn uncounted_operand_read_before_a_later_sibling_assigns() {
    let printed = lowered(
        "fn g(a: i64, b: i64) -> i64 { a }\nfn f(c: bool) -> i64 {\n    let mut n = 1\n    g(n, if c {\n        n = 2\n        1\n    } else { 2 })\n}",
    );
    has(
        &printed,
        "f",
        &["n#1 = 1", "_ = n#1", "branch c#0", "_ = call g(_, _)"],
    );
}

/// `x` is read into a temporary before the `if` that assigns it, so `g` gets the old `x`.
#[test]
fn operand_read_before_a_later_sibling_assigns() {
    let printed = lowered(
        "fn g(s: string, n: i64) -> i64 {\n    n\n}\nfn f(p: string, c: bool) -> i64 {\n    let mut x = p\n    g(x, if c {\n        x = \"new\"\n        1\n    } else { 2 })\n}",
    );
    has(
        &printed,
        "f",
        &["_ = use x#2", "branch c#1", "_ = call g(move _, _)"],
    );
}

#[test]
fn string_literal_is_a_copy() {
    let printed = lowered("fn f() { print(\"hi\") }");
    has(
        &printed,
        "f",
        &["_ = copy \"hi\"", "call print(_)", "release _"],
    );
}

/// `print` reads a compound local in place, as it reads a `string` local: `e` is used again, so
/// the first print borrows it and takes no copy.
#[test]
fn printing_a_compound_local_should_read_it_in_place() {
    let printed = built(
        "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\nfn main() {\n    let e = Expr.Add(Expr.Num(1), Expr.Num(2))\n    print(e)\n    print(e)\n}",
    );
    let f = function(&printed, "main");
    assert!(f.lines().any(|l| l.trim() == "_ = borrow e#0"), "{f}");
    assert!(!f.contains("= copy e#"), "{f}");
    assert!(!f.contains("[calls]"), "{f}");
}

/// `dbg(e)` runs `e` once into a temporary, which the `dbg` statement reads in place and the
/// addition reads again: the same temporary all three times.
#[test]
fn dbg_should_read_the_temporary_that_holds_the_value() {
    let printed = lowered(
        "fn g(x: i64) -> i64 { x }\nfn f(x: i64) -> i64 {\n    let y = dbg(g(x)) + 1\n    y\n}",
    );
    let body = &printed[printed.find("fn f(").expect("`f` should be printed")..];
    let temp = body
        .lines()
        .find_map(|line| line.trim().strip_suffix(" = call g(x#0)"))
        .expect("the call of `g` should be assigned to a temporary");
    for part in [
        format!("call dbg({temp}, \"g(x)\")"),
        format!("y#1 = {temp} + 1"),
    ] {
        assert!(body.contains(&part), "`{part}` in\n{body}");
    }
    has(
        &printed,
        "f",
        &["= call g(x#0)", "call dbg(", "y#1 = _ + 1"],
    );
    assert_eq!(body.matches("call g(").count(), 1, "{body}");
}

/// The value first, then the level-0 check and `make_unique`, then the path `make_unique`, then
/// the store.
#[test]
fn element_write_should_follow_value_check_unique_store_order() {
    let printed = lowered(
        "fn v() -> string { \"v\" }\nfn f() {\n    let mut a = [[\"x\"]]\n    let i = 0\n    let j = 0\n    a[i][j] = v()\n}",
    );
    has(
        &printed,
        "f",
        &[
            "_ = call v()",
            "check a#0[i#1]",
            "make_unique a#0",
            "make_unique a#0[i#1][j#2] after root",
            "_ = take a#0[i#1][j#2]",
            "a#0[i#1][j#2] = move _",
            "release _",
        ],
    );
    let printed = lowered(
        "fn v() -> i64 { 1 }\nfn f() {\n    let mut a = [[1]]\n    let i = 0\n    let j = 0\n    a[i][j] = v()\n}",
    );
    has(
        &printed,
        "f",
        &[
            "check a#0[i#1]",
            "make_unique a#0",
            "make_unique a#0[i#1][j#2] after root",
            "a#0[i#1][j#2] = _",
        ],
    );
    assert!(!function(&printed, "f").contains("take"), "{printed}");
}

#[test]
fn nested_read_copies_the_middle_level() {
    let printed = lowered("fn f(a: [[string]], i: i64, j: i64) {\n    let x = a[i][j]\n}");
    has(
        &printed,
        "f",
        &["_ = copy a#0[i#1]", "x#3 = copy _[j#2]", "release _"],
    );
}

#[test]
fn whole_local_reassignment_should_release_old_value_after_new_value() {
    // GIVEN a mutable move-only local reassigned from another local and from itself.
    let src = "struct Owned: NoCopy {\n    text: string\n}\n\
         fn f() {\n    let mut s = Owned(text: \"a\")\n    let t = Owned(text: \"b\")\n    \
         s = Owned(text: t.text + \"x\")\n    s = Owned(text: s.text + \"x\")\n}";
    // WHEN lowering runs on `f`.
    let printed = lowered(src);
    // THEN each reassignment evaluates the new value before releasing the old one.
    has(
        &printed,
        "f",
        &[
            "_ = concat(",
            "release? s#0",
            "s#0 = move _",
            "_ = concat(",
            "release? s#0",
            "s#0 = move _",
        ],
    );
}

/// The spec's `Append` row, in its order.
#[test]
fn append_to_an_element() {
    let printed = lowered("fn f() {\n    let mut a = [\"x\"]\n    let i = 0\n    a[i] += \"!\"\n}");
    has(
        &printed,
        "f",
        &[
            "_ = copy a#0[i#1]",
            "_ = copy \"!\"",
            "check a#0[i#1]",
            "make_unique a#0",
            "_ = take a#0[i#1]",
            "release _",
            "_ = concat(move _, move _)",
            "a#0[i#1] = move _",
        ],
    );
}

/// A push takes an element write's order: the value, then per level the check and
/// `make_unique`, then the push itself. The argument that reads the array runs before the push.
#[test]
fn push_should_follow_the_order_of_an_element_write() {
    let printed = lowered(
        "fn g() -> i64 { 7 }\nfn f(i: i64) {\n    let mut xss = [[1]]\n    xss[i].push(g())\n}",
    );
    has(
        &printed,
        "f",
        &[
            "_ = call g()",
            "check xss#1[i#0]",
            "make_unique xss#1",
            "push xss#1[i#0], _",
        ],
    );
    let printed = lowered("fn f() {\n    let mut xs = [1]\n    xs.push(xs[0])\n}");
    has(&printed, "f", &["_ = xs#0[0]", "push xs#0, _"]);
    assert!(
        !function(&printed, "f").contains("make_unique"),
        "a push of a local checks its own count: {printed}"
    );
}

/// `xs?.push(f())` tests `xs`, runs the call, tests `xs` again, then pushes. The absent branches
/// run no call, and the second one releases the argument.
#[test]
fn push_through_a_safe_access_should_test_the_optional_again_after_its_argument() {
    let printed = lowered(
        "fn name() -> string { \"a\" }\nfn f() {\n    let mut xs: [string]? = [\"a\"]\n    xs?.push(name())\n}",
    );
    has(
        &printed,
        "f",
        &[
            "test_present xs#0 bb2 bb3",
            "bb2:",
            "_ = call name()",
            "test_present xs#0 bb4 bb5",
            "bb4:",
            "push (xs#0 as some), move _",
            "bb5:",
            "release _",
        ],
    );
    let f = function(&printed, "f");
    // The first absent branch is a block of its own, which runs nothing.
    let absent = f.split("bb3:").nth(1).and_then(|rest| rest.lines().nth(1));
    assert_eq!(absent, Some("    goto bb1"), "{f}");
    assert_eq!(f.matches("call name()").count(), 1, "{f}");
}

/// A `push` through a chain of optional structs copies paths in linear steps (`PATH_COPIES`).
#[test]
fn push_through_a_chain_of_structs_should_lower_in_linear_steps() {
    let steps = |links: usize| {
        let program = checked(&chain(links));
        PATH_COPIES.set(0);
        drop(lowered_of(&program));
        PATH_COPIES.get()
    };
    assert!(steps(32) > steps(16), "PATH_COPIES should grow with chain");
    // Base 8 probes 8, 16, 24, 64, 128, staying below the 256 chain-nesting limit.
    assert_near_linear_at(8, steps);
}

/// A read through a chain of optional structs lowers arms (`ARM_STEPS`) and walks expressions
/// (`WALKED`) in linear steps.
#[test]
fn read_through_a_chain_of_structs_should_lower_in_linear_steps() {
    let read_chain = |links: usize| {
        format!(
            "struct C {{\n    next: C?\n    v: i64\n}}\nfn f(c: C?) -> i64? {{ c{}?.v }}",
            "?.next".repeat(links)
        )
    };
    let arm_steps = |links: usize| {
        let program = checked(&read_chain(links));
        ARM_STEPS.set(0);
        drop(lowered_of(&program));
        ARM_STEPS.get()
    };
    let walked_steps = |links: usize| {
        let program = checked(&read_chain(links));
        WALKED.set(0);
        drop(lowered_of(&program));
        WALKED.get()
    };
    assert!(
        arm_steps(32) > arm_steps(16),
        "ARM_STEPS should grow with chain"
    );
    assert!(
        walked_steps(32) > walked_steps(16),
        "WALKED should grow with chain"
    );
    // Base 8 probes 8, 16, 24, 64, 128, staying below the 256 chain-nesting limit.
    assert_near_linear_at(8, arm_steps);
    assert_near_linear_at(8, walked_steps);
}

/// `c?.next?. ... ?.items?.push(1)` with `links` links.
fn chain(links: usize) -> String {
    format!(
        "struct C {{\n    next: C?\n    items: [i64]?\n}}\nfn f(mut c: C?) {{ c{}?.items?.push(1) }}",
        "?.next".repeat(links)
    )
}

/// A part that a later part changes is read into a temporary before that part. A part that
/// nothing later changes is read in place. Row 5: `bump` changes `x`, so the first `{x}` reads a
/// copy. The last `{x}` is the only bare one, at the last use of `x`: it moves into a temporary,
/// which is the last operand. Row 6: `eat` consumes `y`, so both `{y}` read a copy. Row 14 is
/// green before and after the fix, and guards it: an uncounted part is pinned against the later
/// parts of the same interpolation. Pinning each part against no later part prints `11011` for
/// row `n` in place of `1011`. The first operand is then `n#..` and not a temporary.
#[test]
fn a_part_that_a_later_part_changes_should_be_pinned() {
    let printed = built(
        "fn bump(mut s: string) -> i64 {\n    s = s + \"!\"\n    1\n}\n\
         fn eat(s: string) -> i64 {\n    let owned = s\n    owned.len()\n}\n\
         fn inc(mut n: i64) -> i64 {\n    n += 10\n    0\n}\n\
         fn row5() {\n    let mut x = \"a\" + \"b\"\n    let t = \"{x}{bump(mut x)}{x}\"\n    print(t)\n}\n\
         fn row6() {\n    let y = \"c\" + \"d\"\n    let u = \"{y}{y}{eat(y)}\"\n    print(u)\n}\n\
         fn row14n() {\n    let mut n = 1\n    let s = \"{n}{inc(mut n)}{n}\"\n    print(s)\n}\n\
         fn row14m() {\n    let mut m = 1\n    let t = \"{m}{ { m = 7; 0 } }{m}\"\n    print(t)\n}\n\
         fn row14f() {\n    let mut f = 1.5\n    let u = \"{f}{ { f = 2.5; 0 } }\"\n    print(u)\n}\n\
         fn main() {}",
    );
    let raw = |name: &str| {
        let start = printed
            .find(&format!("fn {name}("))
            .unwrap_or_else(|| panic!("no function {name} in {printed}"));
        let rest = &printed[start..];
        rest[..rest.find("\n}").expect("a function ends with a brace")].to_owned()
    };
    // Row 5: a copy before the call, and a move of `x` into the last operand.
    let f = raw("row5");
    has(
        &printed,
        "row5",
        &["= copy x#0", "call bump(", "= move x#0", "interp("],
    );
    let moved = f
        .lines()
        .rfind(|line| line.contains("= move x#0"))
        .and_then(|line| line.trim().split(' ').next())
        .unwrap_or_else(|| panic!("row 5: no move of `x` in\n{f}"));
    let interp = f
        .lines()
        .find(|line| line.contains("interp("))
        .unwrap_or_else(|| panic!("row 5: no interp in\n{f}"));
    assert!(
        interp.ends_with(&format!(", {moved})")),
        "row 5: {interp} in\n{f}"
    );
    // Row 6: both parts read a copy.
    let f = raw("row6");
    assert_eq!(f.matches("= copy y#").count(), 2, "row 6: {f}");
    // Row 14: the first operand is a temporary.
    for (row, name) in [("n", "row14n"), ("m", "row14m"), ("f", "row14f")] {
        let f = raw(name);
        let interp = f
            .lines()
            .find(|line| line.contains("interp("))
            .unwrap_or_else(|| panic!("row 14 {row}: no interp in\n{f}"));
        let first = interp
            .split("interp(")
            .nth(1)
            .expect("an interp has operands");
        assert!(first.starts_with('_'), "row 14 {row}: {interp} in\n{f}");
    }
}

/// Lowering an interpolation takes steps in proportion to its parts. `LOCAL_OF_READS` counts the
/// looks at the local of an expression: the rule for a bare part must not scan the other parts
/// for each part. `MENTION_PROBES` counts the reads of `Mentions::at` in the count of the
/// mentions of a local in the later parts: two binary searches for each bare part, so it grows
/// as `n log n` and `assert_subquadratic` checks it. Row `distinct` is the worst input for the
/// scan, `k + 1` locals each read once. Row `pinned` is the worst input for the count: every bare
/// part of `x` has a later part that mentions `x`.
#[test]
fn interpolation_parts_should_lower_in_linear_steps() {
    let distinct = |k: usize| {
        let mut lets = String::new();
        let mut parts = String::new();
        for i in 0..=k {
            writeln!(lets, "    let a{i} = \"v\" + \"w\"").expect("a string takes a write");
            write!(parts, "{{a{i}}}").expect("a string takes a write");
        }
        format!("fn main() {{\n{lets}    let t = \"{parts}\"\n    print(t)\n}}")
    };
    let pinned = |k: usize| {
        let parts = "{x}{x.len()}".repeat(k + 1);
        format!(
            "fn main() {{\n    let x = \"a\" + \"b\"\n    let t = \"{parts}\"\n    print(t)\n}}"
        )
    };
    let steps = |src: String| {
        let program = checked(&src);
        LOCAL_OF_READS.set(0);
        MENTION_PROBES.set(0);
        drop(lowered_of(&program));
        (LOCAL_OF_READS.get(), MENTION_PROBES.get())
    };
    let shapes: [(&str, &dyn Fn(usize) -> String); 2] =
        [("distinct", &distinct), ("pinned", &pinned)];
    for (shape, source) in shapes {
        // 50, 100 and 150 parts, the sizes `n`, `2n` and `3n` that the assertions take.
        let [(reads, probes), (reads2, probes2), (reads3, _)] =
            [50, 100, 150].map(|k| steps(source(k)));
        assert_near_linear_for(&format!("{shape}, local_of reads: "), reads, reads2, reads3);
        assert_subquadratic_for(&format!("{shape}, mention probes: "), probes, probes2);
    }
}

/// GIVEN a chain of `k + 1` structs, each holding the one before, and arrays in the first
/// WHEN `main` writes an element of an array through all the fields, for `k` of 16, 32 and 64
/// AND `main` writes an element of an array of arrays, and a field of the last struct
/// THEN a write copies the place once up to the last element level, and a copy costs its
/// projections
/// AND the copies of one element level are `k + 2` projections, of two levels `k + 3`, and of
/// a field none
#[test]
fn write_path_should_copy_its_place_at_each_element_level_only() {
    let chain = |k: usize, tail: &str| {
        let mut structs = String::from(
            "struct L0 {
    xs: [i64]
    ys: [[i64]]
    n: i64
}
",
        );
        let mut value = String::from("L0(xs: [1], ys: [[1]], n: 2)");
        for i in 1..=k {
            writeln!(structs, "struct L{i} {{\n    p: L{}\n}}", i - 1)
                .expect("a string takes a write");
            value = format!("L{i}(p: {value})");
        }
        let path = ".p".repeat(k);
        format!(
            "{structs}fn main() {{\n    let mut s = {value}\n    s{path}{tail}\n    print(s)\n}}"
        )
    };
    // The counter is the thread's, and a program this deep needs the stack of the compiler.
    let copies = |src: String| {
        crate::on_compiler_stack(|| {
            let program = checked(&src);
            PATH_COPIES.set(0);
            drop(lowered_of(&program));
            PATH_COPIES.get()
        })
    };
    for k in [16, 32, 64] {
        // One `MakeUnique` covers the path up to the last index (`k + 2` for `.xs[0]`, `k + 3` for
        // `.ys[0][0]`).
        assert_eq!(copies(chain(k, ".xs[0] = 3")), k + 2, "element, k = {k}");
        assert_eq!(
            copies(chain(k, ".ys[0][0] = 3")),
            k + 3,
            "two levels, k = {k}"
        );
        assert_eq!(copies(chain(k, ".n = 3")), 0, "field, k = {k}");
    }
}

#[test]
fn early_exit_should_release_spilled_locals() {
    // GIVEN expressions whose later operand returns early after an earlier operand evaluates.
    let src = "fn f(c: bool) -> string { \"a\" + (if c { return \"r\" } else { \"b\" }) }\n\
         fn g(c: bool) -> [string] { [\"a\", if c { return [\"r\"] } else { \"b\" }] }\n\
         fn h(c: bool) -> string { \"a{if c { return \"r\" } else { \"b\" }}\" }";
    // WHEN `mir::build` runs on them.
    let printed = built(src);
    // THEN each early-return path releases the spilled operand before returning.
    has(
        &printed,
        "f",
        &["release _\n    _ = copy \"r\"\n    return move _"],
    );
    has(
        &printed,
        "g",
        &["release _\n    _ = copy \"r\"\n    _ = array[move _]\n    return move _"],
    );
    has(
        &printed,
        "h",
        &["release _\n    _ = copy \"r\"\n    return move _"],
    );
}

/// A part that cannot fall through ends the interpolation. The edge of its `return` releases the
/// temporaries of the parts before it, and no `interp` follows. In `f` the checker gives the part
/// the type `never`, so only the uncounted path of the part loop returns early. In `g` the
/// unreachable `break "z"` gives the `loop` the type `string`, so the part is counted and the
/// exit is in the counted path too.
#[test]
fn an_interpolation_part_that_returns_should_release_the_parts_before_it() {
    let printed = built(
        "fn f(c: bool) -> string {\n    let s = \"a\" + \"b\"\n    \"{s}{if c { return \"r\" } else { \"y\" }}{ { return \"q\"; \"z\" } }\"\n}\n\
         fn g() -> string { \"{loop { return \"q\"; break \"z\" }}\" }\nfn main() {}",
    );
    let f = function(&printed, "f");
    assert!(!f.contains("interp("), "{f}");
    // `s` drops right after its move before the branch; the `if` part drops before the second
    // return.
    assert!(
        f.contains("_ = move s#1\n    release _\n    branch c#0"),
        "{f}"
    );
    assert!(f.contains("_ = copy \"y\"\n    release _\n    goto"), "{f}");
    assert_eq!(f.matches("release _").count(), 2, "{f}");
    let g = function(&printed, "g");
    assert!(!g.contains("interp("), "g: {g}");
    assert!(g.contains("_ = copy \"q\"\n    return move _"), "g: {g}");
}

/// Lowering creates a block only when an edge reaches it.
#[test]
fn every_block_is_reachable() {
    let program = lowered_program(UNREACHABLE_CODE);
    for f in &program.functions {
        assert_eq!(unreachable_blocks(f), [], "fn {}", f.name);
    }
}

/// The reachability check above sees a cycle that no edge from `bb0` enters.
#[test]
fn unreachable_blocks_should_find_a_disconnected_cycle() {
    let block = |term| Block {
        stmts: Vec::new(),
        term,
    };
    let f = Function {
        name: "f".to_owned(),
        params: 0,
        borrowed: Vec::new(),
        muts: Vec::new(),
        move_params: Vec::new(),
        ret: Type::UNIT,
        is_test: false,
        prelude: false,
        inlining: tir::Inlining::Default,
        quiet: false,
        fixed: false,
        raw_receiver: false,
        env: Vec::new(),
        locals: Vec::new(),
        blocks: vec![
            block(Terminator::Return(None)),
            block(Terminator::Goto(BlockId(2))),
            block(Terminator::Goto(BlockId(1))),
        ],
        loops: Vec::new(),
        owners: FxHashMap::default(),
    };
    assert_eq!(unreachable_blocks(&f), [BlockId(1), BlockId(2)]);
}

/// Store order: the value runs before the write reads its root array, so a value that copies
/// `a` into `b` leaves `b`'s element as it was, and one that replaces `d` writes into the new
/// array. `tests/run/store_order.sisu` runs the same programs.
#[test]
fn store_order_value_before_the_root_array() {
    let printed = lowered(
        "fn f() {\n    let mut a = [1, 2]\n    let mut b = [0]\n    a[0] = if true {\n        b = a\n        10\n    } else {\n        20\n    }\n}\n\
         fn g() {\n    let mut d = [1, 2]\n    d[0] = if true {\n        d = [5, 6]\n        9\n    } else {\n        0\n    }\n}",
    );
    has(
        &printed,
        "f",
        &[
            "_ = use a#0",
            "b#1 = move _",
            "check a#0[0]",
            "make_unique a#0",
            "a#0[0] = _",
        ],
    );
    has(
        &printed,
        "g",
        &[
            "d#0 = move _",
            "check d#0[0]",
            "make_unique d#0",
            "d#0[0] = _",
        ],
    );
}

/// Store order: the index runs before the value, and the bounds check after it, so the value's
/// output comes before an out-of-bounds panic (`tests/run-fail/store_order_bounds.sisu`).
#[test]
fn store_order_index_then_value_then_check() {
    let printed = lowered(
        "fn noisy(n: i64) -> i64 {\n    print(n)\n    n\n}\n\
         fn f() {\n    let mut c = [0]\n    c[noisy(0)] = noisy(7)\n    c[5] = noisy(3)\n}",
    );
    has(
        &printed,
        "f",
        &[
            "_ = call noisy(0)",
            "_ = call noisy(7)",
            "check c#0[_]",
            "c#0[_] = _",
            "_ = call noisy(3)",
            "check c#0[5]",
            "c#0[5] = _",
        ],
    );
}

/// `mentions` finds a local wherever an expression or a statement holds it: each named
/// local of `f` stands in one kind of node.
#[test]
fn mentions_should_find_a_local_in_every_kind_of_node() {
    let src = "enum E {\n    V(i64)\n    W\n}\n\
               fn g(x: i64) -> i64 { x }\n\
               fn f(call: i64, math: f64, len: [i64], chars: string, bytes: string, \
               words: string, from: [char], sum: [i64], wrap: i64, convert: i64, \
               unary: i64, binary: i64, concat: string, equal: i64, \
               fill: i64, index: [i64], contains: [i64], compare: i64, part: string, lit: i64, \
               variant: i64, cond: bool, some: i64?, scrutinee: E, guard: i64, looped: bool, \
               assigned: i64, at: i64, root: i64, returned: i64, panicked: string, \
               checked: i64?, elsed: i64) -> i64 {\n\
               print(g(call))\n\
               print(math.abs())\n\
               print(len.len())\n\
               print(chars.chars().len())\n\
               print(bytes.bytes().len())\n\
               print(words.words().len())\n\
               print(string(from))\n\
               print(sum.sum())\n\
               let wrapped: i64? = wrap\n\
               let converted = u8(convert)\n\
               print(-unary)\n\
               print(binary + 1)\n\
               print(concat + \"a\")\n\
               print(equal == 1)\n\
               print([fill; 2].len())\n\
               print(index[0])\n\
               print(contains.contains(1))\n\
               print(1 < compare < 3)\n\
               print(\"{part}\")\n\
               print([lit].len())\n\
               let v = E.V(variant)\n\
               if cond { print(1) } else { print(2) }\n\
               if let n = some { print(n) }\n\
               match scrutinee {\n        V(j) if j > guard => print(j)\n        _ => print(0)\n    }\n\
               while looped { break }\n\
               let mut local = 0\n\
               local = assigned\n\
               let mut xs = [1]\n\
               xs[at] = root\n\
               if cond { return returned }\n\
               let kept = checked else { print(elsed)\n return 0 }\n\
               print(kept)\n\
               panic(panicked)\n\
               }\nfn main() {}";
    let program = checked(src);
    let f = program
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("the source should define `f`");
    let mentions = Mentions::of(&f.body, &f.locals, &program);
    for (id, local) in f.locals.iter().enumerate() {
        if let Some(name) = &local.name {
            assert!(mentions.mentions(id), "`{name}` not found");
        }
    }
}

/// Each kind of expression lowers to its statement: borrowed operands go to temporaries
/// released after, consumed ones are `use`d or moved, and a chain or `&&` branches.
#[test]
fn every_kind_of_node_should_lower() {
    let printed = lowered(EVERY_KIND);
    has(
        &printed,
        "f",
        &[
            "fn f(n#0: i64, xs#1: [i64], s#2: string, cs#3: [char], c#4: bool, x#5: f64, k#6: char) -> unit {",
            "v#7 = variant E.V(2)",
            "_ = call g(3)",
            "w#8 = wrap _",
            "none#9 = None",
            "b#10 = convert n#0",
            "_ = math abs(x#5)",
            "call print(_)",
            "_ = -n#0",
            "_ = 1.5 * x#5",
            "_ = k#6 == 'a'",
            "_ = use s#2",
            "_ = copy \"t\"",
            "_ = _ != _\n    release _\n    release _",
            "_ = xs#1[0]",
            "_ = 1 < _",
            "branch _ bb1 bb2",
            "_ = _ < 3",
            "_ = c#4",
            "branch _ bb3 bb4",
            "_ = len xs#1",
            "_ = _ > 0",
            "_ = c#4",
            "branch _ bb6 bb5",
            "_ = false",
            "_ = call [i64].contains(use xs#1, 2)",
            "_ = array[4; 2]",
            "_ = call [i64].Iterable.sum(move _)",
            "_ = len_words s#2",
            "ws#11 = words s#2",
            "bs#12 = bytes s#2",
            "chs#13 = chars s#2",
            "_ = string cs#3\n    call print(_)\n    release _",
            "_ = interp(fmt(x#5, \">8\"))",
            "line#14 = call read_line()",
            "call eprint(1)",
            "_ = call name()\n    release _",
            "branch c#4 bb10 bb11",
            "bb10:\n    goto bb7",
            "return",
        ],
    );
}

/// A comparison chain branches past its later steps, `&&` and `||` skip their right side, two
/// strings compare as borrowed operands, and `return` and `panic` end their block.
#[test]
fn lowers_chains_and_exits() {
    let printed = lowered(
        "const NAN = 0.0 / 0.0\n\
         fn q(s: string, x: i64) -> bool {\n\
             print(s)\n\
             print(NAN)\n\
             let small: u8 = 5\n\
             let lt = 1 < x\n\
             let either = lt || x > 2\n\
             print(1 < 2 < x <= 9)\n\
             print(lt && s < \"u\")\n\
             panic(s)\n\
         }\n\
         fn r(c: bool) {\n\
             if c { return }\n\
             print(1)\n\
         }",
    );
    has(
        &printed,
        "q",
        &[
            "_ = use s#0\n    call print(_)\n    release _",
            "call print(nan)",
            "small#2 = 5u8",
            "lt#3 = 1 < x#1",
            "_ = lt#3",
            "branch _ bb2 bb1",
            "_ = x#1 > 2",
            "bb2:\n    either#4 = _",
            "_ = 1 < 2",
            "branch _ bb3 bb4",
            "_ = 2 < x#1",
            "branch _ bb5 bb4",
            "_ = lt#3",
            "bb5:\n    _ = x#1 <= 9\n    goto bb4",
            "_ = use s#0",
            "_ = copy \"u\"",
            "_ = _ < _\n    release _\n    release _",
            "panic use s#0",
        ],
    );
    has(
        &printed,
        "r",
        &[
            "branch c#0 bb1 bb2",
            "bb1:\n    return\n",
            "bb2:\n    call print(1)\n    return\n}",
        ],
    );
}

/// An element read reads its base in place when the index leaves every local as it was
/// (B1); otherwise the base is read into a temporary first, and released after.
#[test]
fn base_should_stay_borrowed_when_sibling_leaves_locals() {
    let printed = lowered(
        "fn g(x: i64) -> i64 { x }\n\
         fn borrowed(xs: [i64], i: i64, u: u8) {\n\
             print(xs[-i])\n\
             print(xs[i64(u)])\n\
             print(xs[xs.len() - 1])\n\
         }\n\
         fn copied(xs: [i64], i: i64) {\n\
             print(xs[g(i)])\n\
             print(xs[i + g(1)])\n\
         }",
    );
    has(
        &printed,
        "borrowed",
        &[
            "_ = -i#1\n    _ = xs#0[_]",
            "_ = convert u#2\n    _ = xs#0[_]",
            "_ = len xs#0\n    _ = _ - 1\n    _ = xs#0[_]",
        ],
    );
    assert!(!function(&printed, "borrowed").contains("use"));
    has(
        &printed,
        "copied",
        &[
            "_ = use xs#0\n    _ = call g(i#1)\n    _ = _[_]\n    release _",
            "_ = use xs#0\n    _ = call g(1)\n    _ = i#1 + _\n    _ = _[_]\n    release _",
        ],
    );
}

/// An index whose read of another local is that local's last use still leaves `xs` as it was:
/// the sibling condition sees a read, not a move, so `xs` is borrowed, not copied.
#[test]
fn base_borrowed_when_the_sibling_moves_another_local() {
    let src =
        "fn moved(xs: [i64]) -> [i64] {\n    let ys = [true]\n    print(xs[ys.len()])\n    xs\n}";
    has(&lowered(src), "moved", &["_ = len ys#1\n    _ = xs#0[_]"]);
    // The ownership pass then moves `ys`, its last use, and still reads `xs` in place.
    has(
        &built(src),
        "moved",
        &["_ = move ys#1\n    _ = len _\n    release _\n    _ = xs#0[_]"],
    );
}

/// Lowering stops at an exit: the statements after it, which the checker keeps and warns
/// about, are not lowered.
#[test]
fn code_after_an_exit_is_not_lowered() {
    let printed = lowered(
        "fn f(c: bool) -> i64 {\n    if c { return 1 } else { return 2 }\n    print(3)\n    4\n}\n\
         fn h() -> i64 {\n    return 1\n    print(3)\n    4\n}\n\
         fn k(c: bool) -> i64 {\n    while c {\n        break\n        print(3)\n    }\n    panic(\"p\")\n    4\n}",
    );
    for name in ["f", "h", "k"] {
        let f = function(&printed, name);
        assert!(!f.contains("print") && !f.contains("= 4"), "{f}");
    }
    has(&printed, "h", &["_ = 1\n    return _\n}"]);
    has(&printed, "k", &["bb2:\n    goto bb4", "panic move _\n}"]);
}

/// The place a statement reads in place is marked a borrow site; a place on a temporary that
/// owns the base is not.
#[test]
fn borrow_sites_are_marked() {
    let program = lowered_program(
        "fn g(x: i64) -> i64 { x }\n\
         fn borrowed(xs: [i64], i: i64) -> i64 { xs[i] }\n\
         fn copied(xs: [i64], i: i64) -> i64 { xs[g(i)] }",
    );
    let read_place = |name: &str| {
        let f = program
            .functions
            .iter()
            .find(|f| f.name == name)
            .expect("the source should define the function");
        f.blocks[0]
            .stmts
            .iter()
            .find_map(|stmt| {
                if let Statement::Assign {
                    value: Rvalue::Use(Operand::Read(place)),
                    ..
                } = stmt
                    && !place.projections.is_empty()
                {
                    Some(place.clone())
                } else {
                    None
                }
            })
            .expect("the function should read an element")
    };
    assert!(read_place("borrowed").borrow);
    assert!(!read_place("copied").borrow);
}

/// Each loop records the block that enters it, its header, and its blocks, the exit not
/// among them; an outer loop comes before the loop inside it.
#[test]
fn loops_record_their_blocks() {
    let program = lowered_program(
        "fn f(c: bool, d: bool) {\n    while c {\n        while d { break }\n        print(1)\n    }\n}",
    );
    let f = program
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("the source should define `f`");
    let loops: Vec<_> = f
        .loops
        .iter()
        .map(|l| {
            (
                l.pre_header.0,
                l.header.0,
                l.blocks.iter().map(|b| b.0).collect::<Vec<_>>(),
            )
        })
        .collect();
    // bb3, the `while`'s else, breaks to bb9; bb5 and bb6 break to bb7.
    assert_eq!(
        loops,
        [(0, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]), (2, 4, vec![4, 5, 6])]
    );
}

/// The pin rule asks one index of the body's mentions, so lowering walks each expression once:
/// a wide operand list and a right-deep sum cost a visit per node, not a walk of the later
/// operands per operand. Each `x` but the last is still pinned, as `x` comes again later.
#[test]
fn lowering_should_walk_the_body_once_for_pins() {
    crate::on_compiler_stack(|| {
        let wide = 200;
        let deep = 60;
        let src = format!(
            "fn f(x: i64, y: i64) {{\n    print([{}0].len())\n    print({}x{})\n    print([x, y, x, y, 0].len())\n}}",
            "x, ".repeat(wide),
            "x + (".repeat(deep),
            ")".repeat(deep),
        );
        let program = checked(&src);
        WALKED.set(0);
        let printed = print(&lowered_of(&program), &program);
        // Print, Len, ArrayLit and its elements; Print, the sums and their operands; the last line.
        let nodes = (3 + wide + 1) + (1 + 2 * deep + 1) + (3 + 5);
        assert_eq!(WALKED.get(), nodes);
        let f = function(&printed, "f");
        assert_eq!(f.matches("_ = x#0\n").count(), (wide - 1) + deep + 1);
        has(
            &printed,
            "f",
            &["_ = x#0\n    _ = y#1\n    _ = array[_, _, x#0, y#1, 0]"],
        );
    });
}

#[test]
fn loop_exits_should_release_the_body_locals() {
    // GIVEN a loop with move-only outer and body locals exiting via break and continue.
    let src = "struct Owned: NoCopy {\n    text: string\n}\n\
         fn f(c: bool) {\n    let s = Owned(text: \"a\")\n    while c {\n        let t = Owned(text: \"b\")\n        if c { break } else { continue }\n    }\n}";
    // WHEN lowering runs on `f`.
    let printed = lowered(src);
    // THEN `break` and `continue` scope-release `t`, and the function exit scope-releases `s`.
    has(
        &printed,
        "f",
        &["  bb4:\n    release? t#2\n    goto bb6\n  \
           bb5:\n    release? t#2\n    goto bb1\n  \
           bb6:\n    release? s#1\n    return"],
    );
}

/// A value `loop`'s `break`s each write the one local that its exit block returns.
#[test]
fn value_loop_writes_one_destination() {
    let printed = lowered(
        "fn f(c: bool, s: string) -> string {\n    loop {\n        if c { break s }\n        break \"x\"\n    }\n}",
    );
    let start = printed.find("fn f(").expect("the source should define `f`");
    let f = &printed[start..];
    let f = &f[..f.find("\n}").map_or(f.len(), |end| end + 2)];
    let returns: Vec<_> = f.match_indices("return move ").map(|(at, _)| at).collect();
    assert_eq!(returns.len(), 1, "{f}");
    let returned = f[returns[0]..]
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("return move "))
        .expect("the return should move a local");
    let writes: Vec<_> = f
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(&format!("{returned} = ")))
        .collect();
    assert_eq!(writes, ["use s#1", "copy \"x\""], "{f}");
    // Both `break`s go to the block that returns.
    let exit = f[..returns[0]]
        .rfind("  bb")
        .map(|at| &f[at + 2..])
        .and_then(|rest| rest.split(':').next())
        .expect("the return should sit in a block");
    assert_eq!(f.matches(&format!("goto {exit}\n")).count(), 2, "{f}");
}

#[test]
fn labeled_jumps_should_release_each_scope_once() {
    // GIVEN nested loops with move-only locals `s` and `t`, and labeled `break outer` and
    // `continue outer`.
    let program = lowered_program(
        "struct Owned: NoCopy {\n    text: string\n}\n\
         fn f(c: bool) {\n    outer: while c {\n        let s = Owned(text: \"a\")\n        while c {\n            let t = Owned(text: \"b\")\n            if c { break outer } else { continue outer }\n        }\n    }\n}",
    );
    // WHEN lowering runs on `f`.
    let f = program
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("the source should define `f`");
    let named = |name: &str| {
        f.locals
            .iter()
            .position(|local| local.name.as_deref() == Some(name))
            .map_or_else(|| panic!("no local {name}"), LocalId)
    };
    let (s, t) = (named("s"), named("t"));
    // THEN both labeled jump edges scope-release `t` then `s` once before jumping.
    let edges: Vec<BlockId> = f
        .blocks
        .iter()
        .filter(|block| {
            matches!(block.stmts.as_slice(),
                [Statement::ScopeRelease(first), Statement::ScopeRelease(second)]
                    if *first == t && *second == s)
        })
        .map(|block| match block.term {
            Terminator::Goto(to) => to,
            ref term => panic!("a jump should end in a goto, not {term:?}"),
        })
        .collect();
    let outer = &f.loops[0];
    let [exit, header] = edges[..] else {
        panic!("two edges should release both scopes: {edges:?}");
    };
    assert!(
        !outer.blocks.contains(&exit),
        "{exit:?} in {:?}",
        outer.blocks
    );
    assert_eq!(header, outer.header);
    // No other block releases either local but the end of its own body.
    let releases = |local| {
        f.blocks
            .iter()
            .flat_map(|block| &block.stmts)
            .filter(|stmt| matches!(stmt, Statement::ScopeRelease(l) if *l == local))
            .count()
    };
    assert_eq!((releases(s), releases(t)), (3, 2));
}

/// The outer `break`'s operand is an inner `loop` whose `break rows 1` leaves for the outer
/// exit, and whose `break 2` completes the operand: both write the outer loop's destination,
/// and both paths reach the outer exit, the first directly and the second through the inner one.
#[test]
fn value_operand_jumps_to_another_loop() {
    let printed = lowered(
        "fn f(c: bool) -> i64 {\n    rows: loop {\n        break loop {\n            if c { break rows 1 }\n            break 2\n        }\n    }\n}",
    );
    let start = printed.find("fn f(").expect("the source should define `f`");
    let f = &printed[start..];
    let f = &f[..f.find("\n}").map_or(f.len(), |end| end + 2)];
    let returns: Vec<_> = f.match_indices("return ").map(|(at, _)| at).collect();
    assert_eq!(returns.len(), 1, "{f}");
    let returned = f[returns[0]..]
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("return "))
        .expect("the return should give a local");
    let writes: Vec<_> = f
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(&format!("{returned} = ")))
        .collect();
    assert_eq!(writes, ["1", "2"], "{f}");
    let exit = f[..returns[0]]
        .rfind("  bb")
        .map(|at| &f[at + 2..])
        .and_then(|rest| rest.split(':').next())
        .expect("the return should sit in a block");
    assert_eq!(f.matches(&format!("goto {exit}\n")).count(), 2, "{f}");
}

/// A `break` whose value never completes makes no exit: these loops leave only by a panic, an
/// endless inner loop or a `return`, so the function returns at most where `return` stands, and
/// every block is reachable.
#[test]
fn break_without_a_value_edge_makes_no_exit() {
    for (name, body, returns) in [
        ("break_panic", "loop { break panic(\"x\") }", 0),
        ("break_endless_loop", "loop { break loop {} }", 0),
        ("break_after_return", "loop { return 1; break 2 }", 1),
    ] {
        let program = lowered_program(&format!("fn f() -> i64 {{\n    {body}\n}}"));
        let f = program
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("the source should define `f`");
        let found = f
            .blocks
            .iter()
            .filter(|b| matches!(b.term, Terminator::Return(_)))
            .count();
        assert_eq!(found, returns, "{name}");
        assert_eq!(unreachable_blocks(f), [], "{name}");
    }
}

/// An interpolation reads its parts and consumes none of them. A local of the function that is
/// used again is not copied, whether it is a `string` (`"{s}"`) or a compound value (`"{e}"`).
/// Each row is a local, not a parameter: a borrowed parameter has no copy for any rule.
#[test]
fn interpolating_a_compound_local_should_not_copy_it() {
    let decls = "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}\n";
    for (ty, name, init) in [
        ("string", "s", "\"a\" + \"b\""),
        ("Expr", "e", "Expr.Add(Expr.Num(1), Expr.Num(2))"),
    ] {
        let src = format!(
            "{decls}fn f() -> string {{\n    let {name} = {init}\n    let t = \"{{{name}}}\"\n    print({name})\n    t\n}}\nfn main() {{}}"
        );
        let f = function(&built(&src), "f");
        assert_eq!(
            f.matches(&format!("= copy {name}#0")).count(),
            0,
            "{ty}: {f}"
        );
        assert!(f.contains(&format!("interp({name}#0)")), "{ty}: {f}");
        assert!(!f.contains("[calls]"), "{ty}: {f}");
    }
}

/// Each part of an interpolation prints with its own format, in part order.
#[test]
fn interpolation_prints_each_format_with_its_part() {
    let printed =
        lowered("fn f(a: i64, b: i64, c: i64, d: i64) {\n    print(\"{a:>3}{b}{c:<2}{d:>4}\")\n}");
    has(
        &printed,
        "f",
        &["interp(fmt(a#0, \">3\"), b#1, fmt(c#2, \"<2\"), fmt(d#3, \">4\"))"],
    );
}

/// The printer meets the formats in one pass: a wide interpolation examines one format entry
/// per part, not a search of the formats from the start for each part.
#[test]
fn interpolation_examines_each_format_once() {
    let parts = 200;
    let src = format!(
        "fn f(a: i64) {{\n    print(\"{}\")\n}}",
        "{a:>3}".repeat(parts)
    );
    let program = checked(&src);
    let mir = lowered_of(&program);
    EXAMINED.set(0);
    let printed = print(&mir, &program);
    assert_eq!(EXAMINED.get(), parts);
    assert_eq!(printed.matches(", \">3\")").count(), parts);
}

#[test]
fn some_projection_should_print_as_a_pattern() {
    let program = checked("");
    let mut b = Builder::new("f");
    let p = b.param("p", Type::optional(Type::STRING));
    let x = b.local("x", Type::STRING);
    b.block(
        vec![
            assign(
                x,
                Rvalue::Borrow(Place {
                    projections: vec![Projection::Some],
                    ..whole(p)
                }),
            ),
            Statement::End(x),
        ],
        Terminator::Return(None),
    );
    let mir = Program {
        functions: vec![b.finish()],
        main: None,
        display_adapters: FxHashMap::default(),
        eq_adapters: FxHashMap::default(),
    };
    has(&print(&mir, &program), "f", &["x#1 = borrow (p#0 as some)"]);
}

/// A variant pattern on a `Shape?` tests that a value is present, then switches on the tag of
/// the value inside, and binds through `Some` in the middle of the path.
#[test]
fn a_variant_pattern_on_an_optional_should_test_presence_then_the_tag() {
    let printed = lowered(
        "enum Shape {\n    Circle(f64)\n    Square(f64)\n}\nfn f(s: Shape?) -> f64 {\n    match s {\n        Circle(r) => r\n        Square(w) => w\n        None => 0.0\n    }\n}",
    );
    has(
        &printed,
        "f",
        &[
            "test_present _ bb",
            "switch tag (_ as some) [0: bb",
            "((_ as some) as 0).0",
        ],
    );
}

/// `V(Circle(r))` on an owned `Shape?` payload takes the scrutinee apart through `Some`, an
/// inline step: `r` moves out, with no token, no copy and no release of the scrutinee.
#[test]
fn a_take_apart_should_step_through_an_inline_some() {
    let printed = built(
        "enum Shape {\n    Circle(string)\n    Square(i64)\n}\nenum H {\n    V(Shape?)\n    W(string)\n}\nfn f(h: H) -> string {\n    match h {\n        V(Circle(r)) => r\n        _ => \"\"\n    }\n}",
    );
    has(
        &printed,
        "f",
        &[
            "test_present (_ as 0).0 bb",
            "take_apart _: r#",
            "= (((_ as 0).0 as some) as 0).0",
        ],
    );
    let f = function(&printed, "f");
    assert!(!f.contains("token"), "a token in\n{f}");
}

/// A pattern under a boxed `E?` field tests the field's presence, then the tag of the enum in
/// its box.
#[test]
fn a_pattern_under_a_boxed_optional_field_should_test_presence_then_the_tag() {
    let printed = lowered(
        "enum E {\n    End\n    Next(E?)\n}\nfn f(e: E) -> i64 {\n    match e {\n        Next(Some(Next(_))) => 2\n        _ => 0\n    }\n}",
    );
    has(
        &printed,
        "f",
        &[
            "switch tag e#0",
            "test_present (e#0 as 1).0 bb",
            "switch tag ((e#0 as 1).0 as some)",
        ],
    );
}

/// GIVEN an arm with a counted `|` pattern under a boxed `T?` field
/// WHEN `mir::build` runs on it
/// THEN it falls back to the copying commit with 0 tokens, no `take_apart`, and 1 copy of `s`
#[test]
fn a_binding_under_a_boxed_optional_field_should_be_copied_once() {
    let printed = built(
        "enum T {\n    End\n    Next(T?, string, i64)\n}\nfn f(t: T) -> string {\n    match t {\n        Next(Some(Next(None, s, n) | Next(Some(_), s, n)), _, _) => s + \"{n}\"\n        _ => \"\"\n    }\n}",
    );
    let f = function(&printed, "f");
    assert_eq!(f.matches(" = copy s#").count(), 1, "{f}");
    assert!(!f.contains(" = copy n#"), "a copy of `n` in\n{f}");
    assert!(!f.contains("token"), "a token in\n{f}");
    assert!(!f.contains("take_apart"), "a `take_apart` in\n{f}");
}

/// An interpolation reads a binding that the `match` borrows in place: it takes no copy of it.
#[test]
fn interpolating_a_borrowed_binding_should_not_copy_it() {
    let printed = built(
        "enum T {\n    End\n    Next(T?, string, i64)\n}\nfn f(t: T) -> string {\n    match t {\n        Next(Some(Next(None, s, n) | Next(Some(_), s, n)), _, _) => \"{s}{n}\"\n        _ => \"\"\n    }\n}",
    );
    let f = function(&printed, "f");
    assert!(f.contains("interp(s#1, n#2)"), "{f}");
    assert!(!f.contains(" = copy s#"), "a copy of `s` in\n{f}");
}

/// A conversion to `any` consumes its operand, and the call `s.area()` reads a temporary that owns
/// its receiver in place and runs through the table; the temporary is released after the call.
#[test]
fn an_any_conversion_and_its_call_should_lower_to_to_any_and_dyn_call() {
    let printed = lowered(&format!(
        "{ANY_SHAPE}fn f(c: Circle) -> f64 {{\n    let s: any Shape = c\n    s.area()\n}}"
    ));
    has(
        &printed,
        "f",
        &[
            "s#1 = to_any use c#0",
            "_ = use s#1",
            "_ = dyn_call Shape.area(_)",
            "release _",
        ],
    );
}

/// `mono` removes a conversion whose operand has the type already: `keep` at `T = any Tag`
/// converts nothing, and at `T = Label` it converts.
#[test]
fn an_identity_conversion_should_leave_no_to_any() {
    let printed = built(&format!(
        "{ANY_SHAPE}fn keep<T: Tag>(x: T) -> any Tag {{ x }}\nfn main() {{\n    let t: any Tag = Label(n: \"a\")\n    let k = keep(t)\n    let l = keep(Label(n: \"b\"))\n    print(k.mark(\"x\"))\n    print(l.mark(\"y\"))\n}}"
    ));
    assert!(
        !function(&printed, "keep<any Tag>").contains("to_any"),
        "{printed}"
    );
    assert!(
        function(&printed, "keep<Label>").contains("to_any"),
        "{printed}"
    );
}

/// `wrap` at a struct or an enum converts, and at an `any` type, which the conversion
/// already made, it converts nothing.
#[test]
fn a_bounded_conversion_should_lower_to_to_any_only_where_it_makes_a_value() {
    let printed = built(&format!(
        "{ANY_SHAPE}enum Slab: Shape {{\n    Plain\n    fn area(self) -> f64 {{ 1.0 }}\n}}\nfn wrap<T: Shape>(x: T) -> any Shape {{ x }}\nfn main() {{\n    let s: any Shape = Circle(r: 1.0, n: \"\")\n    print(wrap(s).area())\n    print(wrap(Circle(r: 2.0, n: \"\")).area())\n    print(wrap(Slab.Plain).area())\n}}"
    ));
    assert!(
        !function(&printed, "wrap<any Shape>").contains("to_any"),
        "{printed}"
    );
    for at in ["wrap<Circle>", "wrap<Slab>"] {
        assert!(
            function(&printed, at).contains("to_any"),
            "{at} in\n{printed}"
        );
    }
}

/// GIVEN `let a = make()` and `let t = a[..1]`, where `a` is not used again
/// WHEN the function is built
/// THEN the slice is taken from `move a`, and nothing retains the block: the slice has the count
/// that `a` had, which a non-tail `push` onto it relies on to be in place
#[test]
fn slice_at_last_use_should_move_its_base() {
    let printed = built(
        "fn make() -> [i64] { [1, 2, 3] }\nfn main() {\n    let a = make()\n    let t = a[..1]\n    print(t)\n}",
    );
    has(&printed, "main", &["t#1 = slice move a#0[..1]"]);
    let f = function(&printed, "main");
    assert!(!f.contains("copy"), "{f}");
}

/// GIVEN `t = xs[1..]`, `xs` printed after it, and `t` returned
/// WHEN the function is built
/// THEN the slice is taken from a copy of `xs`, which adds the reference that the slice holds
#[test]
fn slice_of_a_live_local_should_take_a_copy() {
    let printed = built(
        "fn f(xs: [i64]) -> [i64] {\n    let t = xs[1..]\n    print(xs)\n    t\n}\nfn main() {\n    print(f([1, 2, 3]))\n}",
    );
    has(&printed, "f", &["= copy xs#0", "slice move _[1..]"]);
}

/// GIVEN a start and an end that assign the locals that the slice reads
/// WHEN the function is lowered
/// THEN the base is read first, then the start, then the end, and each is pinned before the
/// later ones can change it: the base `xs` is read before the end's block assigns
/// it, and the start `s` before the end's block assigns it
#[test]
fn slice_should_lower_its_base_then_its_bounds() {
    let printed = lowered(
        "fn main() {\n    let mut xs = [1, 2, 3]\n    print(xs[{ xs = [8, 9, 10]; 0 }..2])\n    print(xs)\n}",
    );
    has(
        &printed,
        "main",
        &["_ = use xs#0", "xs#0 = ", "_ = 0", "slice move _[_..2]"],
    );
    let printed = lowered(
        "fn main() {\n    let xs = [1, 2, 3, 4]\n    let mut s = 0\n    print(xs[s..{ s = 2; 3 }])\n    print(s)\n}",
    );
    has(
        &printed,
        "main",
        &["_ = s#1", "s#1 = 2", "_ = 3", "slice use xs#0[_.._]"],
    );
}

/// GIVEN a range index in each form, with a bound or without
/// WHEN the function is lowered and printed
/// THEN each prints as `slice base[start..end]`, with `..=` for an inclusive range and nothing
/// where a bound is missing
#[test]
fn a_slice_should_print_each_form_of_range() {
    let printed = lowered(
        "fn f(xs: [i64]) -> i64 {\n    print(xs[1..3])\n    print(xs[1..=3])\n    print(xs[2..])\n    print(xs[..2])\n    print(xs[..=1])\n    0\n}",
    );
    has(
        &printed,
        "f",
        &[
            "slice use xs#0[1..3]",
            "slice use xs#0[1..=3]",
            "slice use xs#0[2..]",
            "slice use xs#0[..2]",
            "slice use xs#0[..=1]",
        ],
    );
}

/// One source for each trim point of ADR 0042: a function `f` that places the slice `xs[..1]`
/// (or a string's) inside another value, and the mir it must hold: the slice, then the `trim`
/// that consumes it, then the place that takes the trimmed value.
const TRIM_POINTS: &[(&str, &str, &[&str])] = &[
    (
        "an enum payload",
        "enum Tok {\n    Word(string)\n    End\n}\nfn f(s: string) -> Tok { Tok.Word(s[..1]) }",
        &[
            "slice use s#0[..1]",
            "trim move _",
            "variant Tok.Word(move _)",
        ],
    ),
    (
        "an array literal element",
        "fn f(xs: [i64]) -> [[i64]] { [xs[..1]] }",
        &["slice use xs#0[..1]", "trim move _", "array[move _]"],
    ),
    (
        "the value of `[v; n]`",
        "fn f(xs: [i64]) -> [[i64]] { [xs[..1]; 3] }",
        &["slice use xs#0[..1]", "trim move _", "array[move _; 3]"],
    ),
    (
        "a `push`",
        "fn f(xs: [i64], ys: [[i64]]) -> [[i64]] {\n    let mut zs = ys\n    zs.push(xs[..1])\n    zs\n}",
        &["slice use xs#0[..1]", "trim move _", "push zs#2, move _"],
    ),
    (
        "an element write",
        "fn f(xs: [i64], ys: [[i64]]) -> [[i64]] {\n    let mut zs = ys\n    zs[0] = xs[..1]\n    zs\n}",
        &["slice use xs#0[..1]", "trim move _", "zs#2[0] = move _"],
    ),
    (
        "a conversion to `any`",
        "fn f(xs: [i64]) -> i64 {\n    let d: any Display = xs[..1]\n    d.to_string().len()\n}",
        &["slice use xs#0[..1]", "trim move _", "to_any move _"],
    ),
];

/// GIVEN a slice placed at each trim point of ADR 0042, one source for each
/// WHEN the function is lowered
/// THEN the mir holds `trim` of the slice in front of the place that takes it, a value inside
/// `?` is trimmed as the optional it is, and the place takes the result of the trim, never the
/// value that the trim consumed
#[test]
fn trim_should_precede_each_trim_point() {
    for &(point, source, parts) in TRIM_POINTS {
        let printed = lowered(source);
        let f = function(&printed, "f");
        let mut from = 0;
        for part in parts {
            let at = f[from..]
                .find(part)
                .unwrap_or_else(|| panic!("{point}: `{part}` after byte {from} of\n{f}"));
            from += at + part.len();
        }
        // The temporaries of `function` are all `_`, so the flow of the value is checked on the
        // printed text, where each one has its number.
        let raw = &printed[printed.find("fn f(").expect("the source defines `f`")..];
        let (trim, rest) = raw
            .split_once(" = trim move ")
            .unwrap_or_else(|| panic!("{point}: no trim in\n{raw}"));
        let result = trim.rsplit_once(['\n', ' ']).map_or(trim, |(_, temp)| temp);
        let (operand, rest) = rest.split_once('\n').expect("a trim ends its line");
        assert!(
            names_temp(rest, result),
            "{point}: nothing takes `{result}`, the result of the trim, in\n{raw}"
        );
        assert!(
            !names_temp(rest, operand),
            "{point}: `{operand}`, which the trim consumed, is used again in\n{raw}"
        );
    }
}

/// Whether `text` names the temporary `temp`, such as `_4`: not `_41`, and not inside a name.
fn names_temp(text: &str, temp: &str) -> bool {
    text.match_indices(temp).any(|(at, _)| {
        let after = text[at + temp.len()..].chars().next();
        let before = text[..at].chars().next_back();
        !after.is_some_and(|c| c.is_ascii_digit()) && !before.is_some_and(char::is_alphanumeric)
    })
}

/// GIVEN a slice that is a local, an argument, a return value, the range index itself, a
/// `Some` that is returned, or an element of a type that is no array or string
/// WHEN the functions are lowered
/// THEN no `trim` appears: none of these is a trim point
#[test]
fn trim_should_not_precede_a_local_an_argument_a_return_or_some() {
    let printed = lowered(
        "fn g(xs: [i64]) -> i64 { xs.len() }\n\
         fn head(xs: [i64]) -> [i64] { xs[..1] }\n\
         fn some(xs: [i64]) -> [i64]? { Some(xs[1..]) }\n\
         fn f(xs: [i64]) -> i64 {\n    let t = xs[..1]\n    let u = t\n    g(u) + g(xs[1..])\n}\n\
         fn pushes(ys: [i64]) -> [i64] {\n    let mut zs = ys\n    zs.push(ys[0])\n    zs\n}",
    );
    assert!(!printed.contains("trim"), "{printed}");
}

/// One source for each place that takes a string literal, and the mir it must hold: the copy of
/// the literal, then the place, with no `trim` between them.
const LITERAL_PLACES: &[(&str, &str, &[&str])] = &[
    (
        "an enum payload",
        "enum Tok {\n    Word(string)\n    End\n}\nfn f() -> Tok { Tok.Word(\"ab\") }",
        &["copy \"ab\"", "variant Tok.Word(move _)"],
    ),
    (
        "an enum payload of an optional, with no written `Some`",
        "enum Tok {\n    Word(string?)\n    End\n}\nfn f() -> Tok { Tok.Word(\"ab\") }",
        &["copy \"ab\"", "wrap move _", "variant Tok.Word(move _)"],
    ),
    (
        "an array literal element",
        "fn f() -> [string] { [\"ab\"] }",
        &["copy \"ab\"", "array[move _]"],
    ),
    (
        "the value of `[v; n]`",
        "fn f() -> [string] { [\"ab\"; 3] }",
        &["copy \"ab\"", "array[move _; 3]"],
    ),
    (
        "a `push`",
        "fn f(ys: [string]) -> [string] {\n    let mut zs = ys\n    zs.push(\"ab\")\n    zs\n}",
        &["copy \"ab\"", "push zs#1, move _"],
    ),
    (
        "an element write",
        "fn f(ys: [string]) -> [string] {\n    let mut zs = ys\n    zs[0] = \"ab\"\n    zs\n}",
        &["copy \"ab\"", "zs#1[0] = move _"],
    ),
    (
        "an element write into an array of optionals",
        "fn f(ys: [string?]) -> [string?] {\n    let mut zs = ys\n    zs[0] = \"cd\"\n    zs\n}",
        &["copy \"cd\"", "wrap move _", "zs#1[0] = move _"],
    ),
    (
        "a conversion to `any`",
        "fn f() -> i64 {\n    let d: any Display = \"ab\"\n    d.to_string().len()\n}",
        &["copy \"ab\"", "to_any move _"],
    ),
];

/// GIVEN a string literal at each trim point of ADR 0042, one source for each
/// AND the literal alone, inside `Some`, inside two `Some`, or with the `Some` that the checker
/// adds
/// WHEN the function is lowered
/// THEN the mir holds no `trim`, and the place still takes the value of the literal
#[test]
fn a_string_literal_should_reach_each_trim_point_untrimmed() {
    for &(point, source, parts) in LITERAL_PLACES {
        let printed = lowered(source);
        let f = function(&printed, "f");
        assert!(!f.contains("trim"), "{point}: a trim in\n{f}");
        let mut from = 0;
        for part in parts {
            let at = f[from..]
                .find(part)
                .unwrap_or_else(|| panic!("{point}: `{part}` after byte {from} of\n{f}"));
            from += at + part.len();
        }
    }
}

/// One source for each value at a trim point that is no string literal. Each row also gives the
/// number of `trim` that the value keeps, and the mir it must hold.
const KEPT_TRIMS: &[(&str, &str, usize, &[&str])] = &[(
    "a `Some` of a literal and a `None` in an array",
    "fn f() -> [string?] { [Some(\"q\"), None] }",
    1,
    &["trim None", "array[move _, move _]"],
)];

/// GIVEN a value at a trim point that is no string literal: an interpolation, a `Some` of one,
/// a `None`, and an array literal
/// WHEN the function is lowered
/// THEN the mir keeps the `trim` of each, and a literal inside the value does not add one
#[test]
fn a_string_that_is_not_a_literal_should_keep_its_trim() {
    for &(point, source, trims, parts) in KEPT_TRIMS {
        let printed = lowered(source);
        let f = function(&printed, "f");
        assert_eq!(f.matches("trim").count(), trims, "{point}: trims in\n{f}");
        let mut from = 0;
        for part in parts {
            let at = f[from..]
                .find(part)
                .unwrap_or_else(|| panic!("{point}: `{part}` after byte {from} of\n{f}"));
            from += at + part.len();
        }
    }
}

/// GIVEN a `unit` local that a statement reads and drops
/// WHEN the mir of `main` is built
/// THEN the read lowers to no statement: a `unit` has no value to compute
#[test]
fn dropped_unit_read_should_lower_to_no_statement() {
    let printed = built("fn main() {\n    let u = {}\n    u\n    print(u)\n}");
    let main = function(&printed, "main");
    assert!(!main.lines().any(|line| line.trim() == "()"), "{main}");
}

/// Builds a boxed struct cycle of depth `k` with `body` inside `main` after `let mut s = ...`.
fn boxed_cycle_program(k: usize, helpers: &str, body: &str) -> String {
    let mut structs = String::new();
    for i in 0..k {
        writeln!(structs, "struct S{i} {{\n    p: S{}\n}}", i + 1)
            .expect("writing to a string should not fail");
    }
    writeln!(
        structs,
        "struct S{k} {{\n    _p: S0?\n    xs: [i64]\n    opt: [i64]?\n    txt: string\n    n: i64\n    fn bump(mut self) {{\n        self.n += 1\n    }}\n}}"
    )
    .expect("writing to a string should not fail");
    let mut value = format!("S{k}(_p: None, xs: [0], opt: Some([0]), txt: \"a\", n: 1)");
    for i in (0..k).rev() {
        value = format!("S{i}(p: {value})");
    }
    format!("{structs}{helpers}fn main() {{\n    let mut s = {value}\n{body}\n}}")
}

/// GIVEN a boxed struct chain of depth `k`, plus each write form at depth 3
/// WHEN lowering runs `Lowering::walk`
/// THEN a write copies `2 * k` projections and emits one `make_unique`
#[test]
fn boxed_struct_write_path_should_copy_linear_projections() {
    for k in [16, 32, 64] {
        let path = ".p".repeat(k);
        let src = boxed_cycle_program(k, "", &format!("    s{path}.n = 2\n    print(s{path}.n)"));
        let (copies, uniques) = crate::on_compiler_stack(|| {
            let program = checked(&src);
            PATH_COPIES.set(0);
            let mir = lowered_of(&program);
            let copies = PATH_COPIES.get();
            let printed = print(&mir, &program);
            let uniques = function(&printed, "main").matches("make_unique ").count();
            (copies, uniques)
        });
        assert_eq!(copies, 2 * k, "depth {k}");
        assert_eq!(uniques, 1, "depth {k}");
    }
    let helpers = "fn add(mut x: i64) {\n    x += 1\n}\n";
    let cases = [
        ("push", "    s.p.p.p.xs.push(1)"),
        ("safe push", "    s.p.p.p.opt?.push(1)"),
        ("append", "    s.p.p.p.txt += \"b\""),
        (
            "replace box",
            "    s.p.p.p = S3(_p: None, xs: [9], opt: None, txt: \"x\", n: 9)",
        ),
        (
            "replace box opt",
            "    let copy_s = s\n    s.p.p.p._p = Some(copy_s)",
        ),
        ("mut arg", "    add(mut s.p.p.p.n)"),
        ("mut self", "    s.p.p.p.bump()"),
    ];
    for (name, stmt) in cases {
        let src = boxed_cycle_program(3, helpers, stmt);
        let printed = lowered(&src);
        let main = function(&printed, "main");
        assert_eq!(
            main.matches("make_unique ").count(),
            1,
            "{name}: expected 1 make_unique in\n{main}"
        );
    }
}

/// GIVEN a nested array of depth `k`
/// WHEN lowering writes `a[0]...[0] = 2`
/// THEN it copies `k + 1` projections and emits one `check` and two `make_unique`
#[test]
fn nested_array_write_path_should_copy_linear_projections() {
    for k in [8, 16, 32] {
        let init = format!("{}1{}", "[".repeat(k), "]".repeat(k));
        let index = "[0]".repeat(k);
        let src = format!("fn main() {{\n    let mut a = {init}\n    a{index} = 2\n}}");
        let (copies, main) = crate::on_compiler_stack(|| {
            let program = checked(&src);
            PATH_COPIES.set(0);
            let mir = lowered_of(&program);
            let copies = PATH_COPIES.get();
            let printed = print(&mir, &program);
            (copies, function(&printed, "main"))
        });
        assert_eq!(copies, k + 1, "depth {k}");
        assert_eq!(main.matches("check ").count(), 1, "depth {k}:\n{main}");
        assert_eq!(
            main.matches("make_unique ").count(),
            2,
            "depth {k}:\n{main}"
        );
        assert!(main.contains(" after root"), "depth {k}:\n{main}");
    }
}

/// GIVEN an alternating chain of `k` boxed struct fields and array indexes
/// WHEN lowering writes `s.p.a[0]...n = 2`
/// THEN it copies `4 * k` projections and emits zero `check` and one `make_unique`
#[test]
fn mixed_boxed_and_array_write_path_should_copy_linear_projections() {
    for k in [8, 16, 32] {
        let mut init = String::from("S0(p: S1(a: [], _p: None), n: 1)");
        for _ in 0..k {
            init = format!("S0(p: S1(a: [{init}], _p: None), n: 1)");
        }
        let path = ".p.a[0]".repeat(k);
        let src = format!(
            "struct S0 {{\n    p: S1\n    n: i64\n}}\nstruct S1 {{\n    a: [S0]\n    _p: S0?\n}}\n\
             fn main() {{\n    let mut s = {init}\n    s{path}.n = 2\n}}"
        );
        let (copies, main) = crate::on_compiler_stack(|| {
            let program = checked(&src);
            PATH_COPIES.set(0);
            let mir = lowered_of(&program);
            let copies = PATH_COPIES.get();
            let printed = print(&mir, &program);
            (copies, function(&printed, "main"))
        });
        assert_eq!(copies, 4 * k, "depth {k}");
        assert_eq!(main.matches("check ").count(), 0, "depth {k}:\n{main}");
        assert_eq!(
            main.matches("make_unique ").count(),
            1,
            "depth {k}:\n{main}"
        );
    }
}

/// GIVEN places with mixed and nested `Box`, `Some` and `Payload` wrapping projections
/// WHEN the mir printer formats each place
/// THEN each output has the wrapping parentheses around the whole prefix
#[test]
fn place_printer_should_format_wrapping_projections() {
    let program = checked(
        "struct S0 {\n    p: S1\n}\n\
         struct S1 {\n    _p: S0?\n    e: E?\n}\n\
         enum E {\n    Wrap(E)\n    Leaf([i64])\n}",
    );
    let s_ty = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::NONE));
    let e_ty = Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::NONE));
    let print_place = |name: &str, ty: Type, projections: Vec<Projection>| {
        let mut b = Builder::new("f");
        let p = b.local(name, ty);
        b.block(
            vec![Statement::Store {
                place: Place {
                    local: p,
                    projections,
                    borrow: false,
                    guard: false,
                },
                value: Operand::Const(Const::Int(1, Type::I64)),
                reuse: None,
            }],
            Terminator::Return(None),
        );
        print(
            &Program {
                functions: vec![b.finish()],
                main: None,
                display_adapters: FxHashMap::default(),
                eq_adapters: FxHashMap::default(),
            },
            &program,
        )
    };

    let mixed = print_place(
        "x",
        s_ty,
        vec![
            Projection::StructField { index: 0 },
            Projection::Box,
            Projection::StructField { index: 1 },
            Projection::Some,
            Projection::Payload {
                variant: 1,
                field: 0,
            },
            Projection::Index {
                index: Operand::Const(Const::Int(0, Type::I64)),
                span: Span::new(0, 0),
            },
        ],
    );
    assert!(
        mixed.contains("(((x#0.p as box).e as some) as 1).0[0] = 1"),
        "{mixed}"
    );

    let boxes = print_place("p", Type::I64, vec![Projection::Box; 4]);
    assert!(
        boxes.contains("((((p#0 as box) as box) as box) as box) = 1"),
        "{boxes}"
    );

    let opt4 = (0..4).fold(Type::I64, |ty, _| Type::optional(ty));
    let optionals = print_place("p", opt4, vec![Projection::Some; 4]);
    assert!(
        optionals.contains("((((p#0 as some) as some) as some) as some) = 1"),
        "{optionals}"
    );

    let payload = Projection::Payload {
        variant: 0,
        field: 0,
    };
    let payloads = print_place("p", e_ty, vec![payload; 3]);
    assert!(
        payloads.contains("(((p#0 as 0).0 as 0).0 as 0).0 = 1"),
        "{payloads}"
    );
}

/// Each flattened `else if` chain shares one join block and has zero empty `goto` blocks.
#[test]
fn else_if_chain_should_share_one_join_block_with_no_empty_goto_blocks() {
    // 30 `else if` clauses (32 branches) sit well past a single pair while staying fast.
    let mut valued_branches = String::from("if c { a }");
    for _ in 0..30 {
        valued_branches.push_str(" else if c { a }");
    }
    valued_branches.push_str(" else { a }");
    let valued_src = format!("fn pick(c: bool, a: u8) -> u8 {{\n    {valued_branches}\n}}");

    let cases: [(&str, &str, &str); 10] = [
        ("30 else-if clauses, u8", &valued_src, "pick"),
        (
            "statement without else",
            "fn f(c1: bool, c2: bool, c3: bool) {\n    if c1 { print(1) } else if c2 { print(2) } else if c3 { print(3) }\n}",
            "f",
        ),
        (
            "statement without else, returning then falling",
            "fn f(c1: bool, c2: bool) {\n    if c1 { return } else if c2 { print(2) }\n    print(3)\n}",
            "f",
        ),
        (
            "statement without else, all branches return",
            "fn f(c1: bool, c2: bool) {\n    if c1 { return } else if c2 { return }\n    print(3)\n}",
            "f",
        ),
        (
            "all branches return (must pass before and after: no join)",
            "fn f(c1: bool, c2: bool) -> i64 {\n    if c1 { return 1 } else if c2 { return 2 } else { return 3 }\n}",
            "f",
        ),
        (
            "exiting condition after falling branch",
            "fn f(c1: bool, c2: bool, c3: bool) -> i64 {\n    if c1 { 1 } else if (if c2 { return 2 } else { c3 }) { 3 } else { 4 }\n}",
            "f",
        ),
        (
            "exiting condition after returning branch",
            "fn f(c1: bool, c2: bool, c3: bool) -> i64 {\n    if c1 { return 1 } else if (if c2 { return 2 } else { c3 }) { 3 } else { 4 }\n}",
            "f",
        ),
        (
            "counted string valued and discarded chains",
            "fn f(c1: bool, c2: bool, s: string) -> string {\n    if c1 { s + \"1\" } else if c2 { s + \"2\" } else { s + \"3\" }\n    if c1 { \"a\" + \"1\" } else if c2 { \"a\" + \"2\" } else { \"a\" + \"3\" }\n    if c1 { s + \"x\" } else if c2 { return s + \"y\" } else { s + \"z\" }\n}",
            "f",
        ),
        (
            "counted string statement without else",
            "fn f(c1: bool, c2: bool) {\n    if c1 { let _a = \"x\" + \"1\" } else if c2 { let _b = \"x\" + \"2\" }\n}",
            "f",
        ),
        (
            "borrowed if let before else if chain",
            "fn f(o: string?, c1: bool, c2: bool) -> i64 {\n    if let s = o { s.len() } else if c1 { 1 } else if c2 { 2 } else { 3 }\n}",
            "f",
        ),
    ];

    for (name, src, fn_name) in cases {
        let program = checked(src);
        let mir = build(&program);
        let f = mir
            .functions
            .iter()
            .find(|f| f.name == fn_name)
            .unwrap_or_else(|| panic!("{name}: missing function {fn_name}"));
        let empty_gotos = f
            .blocks
            .iter()
            .filter(|b| b.stmts.is_empty() && matches!(b.term, Terminator::Goto(_)))
            .count();
        assert_eq!(
            empty_gotos, 0,
            "{name}: expected 0 empty goto blocks, got {empty_gotos}"
        );
    }
}

/// A non-empty `else` block stays unflattened so its local stays live across the inner `if` and
/// releases after it. An `else if let` flattens iteratively into one shared join block while
/// keeping its `End` guard.
#[test]
fn non_empty_else_should_stay_unflattened_and_else_if_let_should_share_join() {
    let printed = built(
        "fn f(c1: bool, c2: bool) -> i64 {\n    if c1 { 1 } else {\n        let s = \"a\" + \"b\"\n        if c2 { s.len() } else { 3 }\n    }\n}\n\
         fn g(c: bool, o: string?) -> i64 {\n    if c { 1 } else if let s = o { s.len() } else { 0 }\n}\n\
         fn main() {\n    print(f(false, true))\n    print(g(false, Some(\"hi\")))\n}",
    );
    has(&printed, "f", &["branch c1#0", "branch c2#1", "release s#"]);
    has(&printed, "g", &["branch c#0", "if_present ", "end _"]);
    let g_fn = function(&printed, "g");
    assert_eq!(
        g_fn.matches("return ").count(),
        1,
        "expected one shared return/join block in g:\n{g_fn}"
    );
}

#[test]
fn optional_wrap_chain_should_read_type_entries_linearly_in_mir() {
    let reads = |n: usize| {
        let mut src =
            String::from("fn wrap<T>(t: T) -> T? {\n    t\n}\n\nfn main() {\n    let a0 = 'a'\n");
        for i in 1..=n {
            let _ = writeln!(src, "    let a{i} = wrap(a{})", i - 1);
        }
        let _ = writeln!(src, "    print(a{n} == None)\n}}");
        let program = checked(&src);
        crate::types::READS.set(0);
        build(&program);
        crate::types::READS.get()
    };
    assert_near_linear(reads(40), reads(80), reads(120));
}

#[test]
fn optional_boxed_chain_write_should_copy_linear_projections() {
    let mut block_counts = Vec::new();
    for k in [16, 32, 64] {
        let path = ".next?".repeat(k);
        let src = format!(
            "struct N {{\n    v: i64\n    next: N?\n}}\n\
             fn main() {{\n    let mut n = N(v: 0, next: None)\n    n{path}.v = 1\n    print(n.v)\n}}"
        );
        let (copies, uniques, chains, singles, blocks) = crate::on_compiler_stack(|| {
            let program = checked(&src);
            PATH_COPIES.set(0);
            let mir = lowered_of(&program);
            let copies = PATH_COPIES.get();
            let printed = print(&mir, &program);
            let main = function(&printed, "main");
            let uniques = main.matches("make_unique ").count();
            let chains = main.matches("test_present_chain ").count();
            let singles = main.matches("test_present ").count();
            let blocks = mir
                .functions
                .iter()
                .find(|f| f.name == "main")
                .expect("main should exist")
                .blocks
                .len();
            (copies, uniques, chains, singles, blocks)
        });
        assert_eq!(copies, 2 * k, "depth {k}");
        assert_eq!(uniques, 1, "depth {k}");
        assert_eq!(chains, 2, "depth {k}");
        assert_eq!(singles, 0, "depth {k}");
        block_counts.push(blocks);
    }
    assert_eq!(
        block_counts[0], block_counts[1],
        "block count should stay constant"
    );
    assert_eq!(
        block_counts[1], block_counts[2],
        "block count should stay constant"
    );
}

/// GIVEN programs that overwrite a whole boxed struct field in each valid form
/// WHEN `mir::build` runs on each program
/// THEN `make_unique` covers only outer containers, store consumes a token, and certify passes
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table covers all nine whole-field boxed struct overwrite forms"
)]
fn whole_field_boxed_struct_overwrite_should_use_token_take_and_skip_target_make_unique() {
    let ab = "struct A {\n    p: B\n}\nstruct B {\n    _a: A?\n    n: i64\n}\n";
    let ao = "struct A {\n    _p: B?\n}\nstruct B {\n    _a: A?\n    n: i64\n}\n";
    let safe_field =
        "struct A {\n    p: B\n    opt: A?\n}\nstruct B {\n    _a: A?\n    n: i64\n}\n";
    let safe_optional =
        "struct A {\n    _p: B?\n    opt: A?\n}\nstruct B {\n    _a: A?\n    n: i64\n}\n";
    let app = "struct A {\n    _pp: B??\n}\nstruct B {\n    _a: A?\n    n: i64\n}\n";
    let chain = "struct S0 {\n    p: S1\n}\nstruct S1 {\n    p: S2\n}\n\
                 struct S2 {\n    p: S3\n}\nstruct S3 {\n    _root: S0?\n    n: i64\n}\n";
    let mix = "struct A {\n    _p: B?\n    n: i64\n}\nstruct B {\n    _a: A?\n    n: i64\n\
               fn mix(mut self, mut other: A) {\n    self.n += other.n\n    other.n += 1\n}\n}\n";
    let cases = [
        (
            "depth-1",
            format!("{ab}fn f(mut s: A, b: B) -> A {{\n    s.p = b\n    s\n}}\nfn main() {{}}"),
            0,
            false,
            None,
        ),
        (
            "nested",
            format!(
                "{chain}fn f(mut s: S0, b: S3) -> S0 {{\n    s.p.p.p = b\n    s\n}}\nfn main() {{}}"
            ),
            1,
            false,
            Some("make_unique ((s#0.p as box).p as box)"),
        ),
        (
            "array",
            format!(
                "{ab}fn f(mut xs: [A], i: i64, b: B) -> [A] {{\n    xs[i].p = b\n    xs\n}}\nfn main() {{}}"
            ),
            1,
            false,
            Some("make_unique xs#0"),
        ),
        (
            "safe-p",
            format!(
                "{safe_field}fn f(mut s: A, b: B) -> A {{\n    s.opt?.p = b\n    s\n}}\nfn main() {{}}"
            ),
            1,
            true,
            Some("make_unique (s#0.opt as some)"),
        ),
        (
            "opt-some",
            format!(
                "{ao}fn f(mut s: A, b: B) -> A {{\n    s._p = Some(b)\n    s\n}}\nfn main() {{}}"
            ),
            0,
            false,
            None,
        ),
        (
            "opt-none",
            format!("{ao}fn f(mut s: A) -> A {{\n    s._p = None\n    s\n}}\nfn main() {{}}"),
            0,
            false,
            None,
        ),
        (
            "safe-opt",
            format!(
                "{safe_optional}fn f(mut s: A, b: B) -> A {{\n    s.opt?._p = Some(b)\n    s\n}}\nfn main() {{}}"
            ),
            1,
            true,
            Some("make_unique (s#0.opt as some)"),
        ),
        (
            "opt-nested",
            format!(
                "{app}fn f(mut s: A, b: B) -> A {{\n    s._pp = Some(Some(b))\n    s\n}}\nfn main() {{}}"
            ),
            0,
            false,
            None,
        ),
        (
            "safe-mix",
            format!(
                "{mix}fn f(mut xs: [A], i: i64) -> [A] {{\n    xs[i]._p?.mix(mut xs[i + 1])\n    xs\n}}\nfn main() {{}}"
            ),
            2,
            true,
            Some("make_unique xs#0"),
        ),
    ];

    for (label, src, expected_uniques, expect_test_present, expected_unique_line) in cases {
        let printed = built(&src);
        let body = function(&printed, "f");
        assert_eq!(
            body.matches("make_unique ").count(),
            expected_uniques,
            "{label}:\n{body}"
        );
        assert!(
            body.contains(" into "),
            "{label}: store should consume reuse token:\n{body}"
        );
        assert!(
            body.contains(" = take "),
            "{label}: overwrite should emit token take:\n{body}"
        );
        if expect_test_present {
            assert!(
                body.contains("test_present "),
                "{label}: safe chain should keep presence test:\n{body}"
            );
        }
        if let Some(line) = expected_unique_line {
            assert!(
                body.lines().any(|l| l.trim() == line),
                "{label}: expected `{line}`:\n{body}"
            );
        }
    }
}

#[test]
fn function_value_mut_move_and_exiting_calls_should_lower_cleanly() {
    // GIVEN a function value accepting `mut`, plain move-only, and plain counted arguments,
    // and a function taking `mut unit`
    let src = "\
struct Res: NoCopy {
    v: i64
}

fn step(mut n: i64, r: Res, s: string, t: string) -> i64 {
    n += r.v + s.len() + t.len()
    n
}

fn poke(mut u: unit) {}

fn noop() {}

fn run(flag: bool) -> i64 {
    let f: (mut i64, Res, string, string) -> i64 = step
    let mut xs = [1, 2]
    let r = Res(v: 3)
    let a = \"a\"
    let b = \"b\"
    let _ = f(mut xs[0], r, a + b, \"c\")
    let poke_fn: (mut unit) -> unit = poke
    let mut u = noop()
    poke_fn(mut u)
    let g: (string, i64) -> i64 = take_two
    g(\"hi\", if flag { return 0 } else { 1 })
}

fn take_two(s: string, n: i64) -> i64 {
    s.len() + n
}

fn main() {
    let _ = run(true)
}
";
    // WHEN built through full MIR pipeline (including adapt and certify)
    let printed = built(src);
    // THEN indirect call and value thunks are present
    assert!(printed.contains("call_value"), "{printed}");
    assert!(printed.contains("poke.value"), "{printed}");
}

#[test]
fn borrow_adapters_should_be_built_for_owned_display_and_mixed_eq() {
    // GIVEN a struct whose `Display.to_string` owns `self` and whose `Eq.eq` borrows `self` and
    // owns `other`
    let src = "\
struct Boxed: Display, Eq {
    name: string

    fn to_string(self) -> string {
        let mut xs: [Boxed] = []
        xs.push(self)
        xs[0].name
    }

    fn eq(self, other: Boxed) -> bool {
        let mut xs: [Boxed] = []
        xs.push(other)
        self.name == xs[0].name
    }
}

struct Wrap {
    b: Boxed
}

fn main() {
    let a = Wrap(b: Boxed(name: \"a\"))
    let b = Wrap(b: Boxed(name: \"b\"))
    print(\"{a}\")
    print(a == b)
}
";
    // WHEN built through `mir::build`
    let program = checked(src);
    let mir = build(&program);
    let printed = print(&mir, &program);
    // THEN `.borrow` adapters exist for both written methods
    assert_eq!(mir.display_adapters.len(), 1, "{printed}");
    assert_eq!(mir.eq_adapters.len(), 1, "{printed}");
    assert!(printed.contains("Boxed.to_string.borrow"), "{printed}");
    assert!(printed.contains("Boxed.eq.borrow"), "{printed}");
}

#[test]
fn pinned_should_keep_whole_counted_nocopy_read_in_place() {
    let early_exit = "\
struct Token: NoCopy { name: string }
fn take(t: Token, n: i64) -> i64 { print(t.name); n }
fn helper(tok: Token) -> i64 {
    let f: (Token, i64) -> i64 = take
    f(tok, if tok.name.len() > 0 { return 0 } else { 1 })
}
fn main() {
    let tok = Token(name: \"hello\" + \" world\")
    let _ = helper(tok)
    print(tok.name)
}";
    let lowered_early = lowered(early_exit);
    let helper_mir = function(&lowered_early, "helper");
    assert!(
        !helper_mir.lines().any(|l| l.trim() == "_ = tok#0"),
        "{helper_mir}"
    );
    assert!(
        helper_mir.contains("call_value _(tok#0, _)"),
        "{helper_mir}"
    );
    let built_early = built(early_exit);
    assert!(
        function(&built_early, "helper").contains("call_value"),
        "{built_early}"
    );

    let call_and_dyn = "\
struct Token: NoCopy { name: string }
fn take_two(a: Token, b: Token) -> i64 { a.name.len() + b.name.len() }
interface Worker {
    fn work(self, t: Token, n: i64) -> i64
    fn two(self, a: Token, b: Token) -> i64
}
struct W: Worker {
    fn work(self, t: Token, n: i64) -> i64 { t.name.len() + n }
    fn two(self, a: Token, b: Token) -> i64 { a.name.len() + b.name.len() }
}
fn run_all(t: Token, w: any Worker) -> i64 {
    let f: (Token, Token) -> i64 = take_two
    f(t, t) + w.work(t, t.name.len()) + w.two(t, t)
}
fn main() {
    let t = Token(name: \"hi\")
    let w: any Worker = W()
    let _ = run_all(t, w)
}";
    let built_dyn = built(call_and_dyn);
    let run_all = function(&built_dyn, "run_all");
    assert!(run_all.contains("call_value"), "{run_all}");
    assert!(run_all.contains("dyn_call"), "{run_all}");

    let indexed = "\
struct Token: NoCopy { v: i64 }
fn id(n: i64) -> i64 { n }
fn read_index() -> i64 {
    let xs = [Token(v: 1), Token(v: 2)]
    let _ = xs[id(xs.len() - 1)]
    xs[id(xs.len() - 1)].v
}
fn main() { let _ = read_index() }";
    let built_idx = built(indexed);
    assert!(
        function(&built_idx, "read_index").contains("call id"),
        "{built_idx}"
    );
}

/// Controls that stay unchanged: place indexes, projected uncounted reads, and copyable locals.
#[test]
fn pinned_should_pin_place_indexes_and_uncounted_locals() {
    let nested = "\
struct Token: NoCopy { v: i64 }
fn id(n: i64) -> i64 { n }
fn f() -> i64 {
    let grid = [[Token(v: 1), Token(v: 2)], [Token(v: 3), Token(v: 4)]]
    let mut i = 0
    grid[i][{ i = 1; id(grid.len() - 1) }].v
}";
    has(
        &lowered(nested),
        "f",
        &["i#1 = 0", "_ = i#1", "i#1 = 1", "_ = call id(_)"],
    );

    let call_projected = "\
struct Token: NoCopy { name: string }
fn take(t: Token, n: i64) -> i64 { t.name.len() + n }
fn f() -> i64 {
    let xs = [Token(name: \"a\"), Token(name: \"b\")]
    let mut i = 0
    let g: (Token, i64) -> i64 = take
    g(xs[i], { i = 1; xs.len() })
}";
    let call_projected_mir = lowered(call_projected);
    has(
        &call_projected_mir,
        "f",
        &["i#1 = 0", "_ = i#1", "i#1 = 1", "call_value _(xs#0[_], _)"],
    );
    assert!(
        function(&built(call_projected), "f").contains("call_value"),
        "{call_projected_mir}"
    );

    let uncounted_projected = "\
struct Inner: NoCopy { v: i64 }
struct Outer: NoCopy { a: Inner }
fn take(x: Inner, n: i64) -> i64 { x.v + n }
fn f() -> i64 {
    let o = Outer(a: Inner(v: 10))
    let g: (Inner, i64) -> i64 = take
    g(o.a, o.a.v)
}";
    let uncounted_proj_mir = lowered(uncounted_projected);
    let uncounted_proj_fn = function(&uncounted_proj_mir, "f");
    assert!(
        !uncounted_proj_fn.lines().any(|l| l.trim() == "_ = o#0.a"),
        "{uncounted_proj_fn}"
    );
    assert!(
        uncounted_proj_fn.contains("call_value _(o#0.a, _)"),
        "{uncounted_proj_fn}"
    );
    assert!(
        function(&built(uncounted_projected), "f").contains("call_value"),
        "{uncounted_proj_fn}"
    );

    let uncounted_local = "\
fn take(a: i64, b: i64) -> i64 { a + b }
fn f() -> i64 {
    let mut n = 1
    let g: (i64, i64) -> i64 = take
    g(n, { n = 2; 3 })
}";
    has(
        &lowered(uncounted_local),
        "f",
        &[
            "n#0 = 1",
            "_ = n#0",
            "n#0 = 2",
            "_ = 3",
            "call_value _(_, _)",
        ],
    );

    let copyable_index = "\
fn f() -> i64 {
    let mut arr = [10, 20]
    arr[{ arr = [9, 8]; 0 }]
}";
    has(
        &lowered(copyable_index),
        "f",
        &["_ = use arr#0", "arr#0 = move _", "_ = 0", "_ = _[_]"],
    );
}

#[test]
fn chained_optional_write_should_keep_test_present_chain_when_not_verifying() {
    let src = "\
struct B { c: i64 }
struct A { b: B? }
fn f(mut a: A?) {
    a?.b?.c = 1
}
";
    let f = function(&built(src), "f");
    assert_eq!(
        f.matches("test_present_chain ").count(),
        2,
        "non-verify chained write should keep test_present_chain in both passes:\n{f}"
    );
    assert!(
        !f.contains("test_present "),
        "non-verify chained write should emit no single test_present:\n{f}"
    );
    assert!(
        !f.contains("cover"),
        "non-verify chained write should emit no cover marker:\n{f}"
    );
}

#[test]
fn chained_optional_write_should_emit_per_step_cover_and_box_projection_in_verify_mode() {
    let src = "\
struct S0 {
    p: S1
}
struct S1 {
    _p: S0?
    opt: [i64]?
}
struct Counter {
    n: i64
    s: string
    xs: [i64]
    fn bump(mut self) { self.n += 1 }
}
struct Holder {
    c: Counter?
}
fn set_boxed(mut s: S0) {
    s.p.opt?.push(7)
}
fn touch_all(mut h: Holder?) {
    h?.c?.n += 1
    h?.c?.s += \"x\"
    h?.c?.xs?.push(7)
    h?.c?.bump()
}
@test
fn check() {
    let mut s = S0(p: S1(_p: None, opt: Some([1])))
    set_boxed(mut s)
    assert(s.p.opt?.len() == 2)
    let mut h: Holder? = Holder(c: Counter(n: 1, s: \"a\", xs: [1]))
    touch_all(mut h)
    assert(h?.c?.n == 3 && h?.c?.s == \"ax\" && h?.c?.xs?.len() == 2)
}
";
    let (_, text, _, map) = verify_built(src);

    let set_boxed = function(&text, "set_boxed");
    assert_eq!(
        set_boxed.matches("test_present (s#0.p as box).opt").count(),
        2,
        "both step-1 verify test and step-3 rewalk should project through Box:\n{set_boxed}"
    );
    let set_covers = stmt_cover_ids(&set_boxed);
    assert_eq!(set_covers.len(), 3, "3 cover points:\n{set_boxed}");
    assert_eq!(
        set_covers
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3,
        "all 3 cover IDs should be distinct:\n{set_boxed}"
    );

    let touch_all = function(&text, "touch_all");
    let chain_lines: Vec<&str> = touch_all
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("test_present_chain "))
        .collect();
    assert_eq!(chain_lines.len(), 8, "8 chain terminators:\n{touch_all}");
    assert!(
        !touch_all.contains("test_present "),
        "multi-step verify chains should emit no single test_present:\n{touch_all}"
    );
    let mut touch_ids = std::collections::HashSet::new();
    let (mut covered_chains, mut plain_chains) = (0, 0);
    for line in &chain_lines {
        if let Some(pairs) = chain_cover_pairs(line) {
            covered_chains += 1;
            assert_eq!(pairs.len(), 2, "2-step chain should carry 2 pairs:\n{line}");
            for (absent_id, present_id) in pairs {
                touch_ids.insert(absent_id);
                touch_ids.insert(present_id);
            }
        } else {
            plain_chains += 1;
        }
    }
    assert_eq!(covered_chains, 4, "step-1 chains with cover:\n{touch_all}");
    assert_eq!(
        plain_chains, 4,
        "step-3 rewalks without cover:\n{touch_all}"
    );
    let fn_covers = stmt_cover_ids(&touch_all);
    assert_eq!(fn_covers.len(), 1, "only fn entry cover:\n{touch_all}");
    touch_ids.extend(fn_covers);
    assert_eq!(touch_ids.len(), 17, "17 distinct cover IDs:\n{touch_all}");
    assert_eq!(map.points.len(), 21, "coverage map should number 21 points");
}

fn stmt_cover_ids(fn_text: &str) -> Vec<u32> {
    fn_text
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("cover "))
        .map(|id| id.parse::<u32>().expect("cover ID should be u32"))
        .collect()
}

fn chain_cover_pairs(line: &str) -> Option<Vec<(u32, u32)>> {
    let (_, rest) = line.split_once(" cover [")?;
    let body = rest
        .strip_suffix(']')
        .expect("cover list should end with `]`");
    Some(
        body.split(", ")
            .map(|pair| {
                let (absent_id, present_id) = pair
                    .split_once('/')
                    .expect("cover pair should use `absent/present` format");
                (
                    absent_id.parse::<u32>().expect("absent ID should be u32"),
                    present_id.parse::<u32>().expect("present ID should be u32"),
                )
            })
            .collect(),
    )
}

fn verify_built(src: &str) -> (Program, String, usize, crate::coverage::CoverageMap) {
    let prelude = crate::front_end::prelude_program(crate::front_end::PRELUDE_SOURCE);
    let parsed = crate::parser::parse_ok(src);
    let (checked, diags) =
        crate::check::check_with_mode(&parsed, &prelude, src, &[], tir::CompileMode::Verify, false);
    assert!(diags.is_empty(), "verify check diagnostics: {diags:?}");
    let mut checked = checked.expect("source should check");
    let map = crate::coverage::number_program(&mut checked);
    let mono = crate::mono::instantiate_with_mode(checked, tir::CompileMode::Verify)
        .expect("source should monomorphize");
    PATH_COPIES.set(0);
    let mir = build_for_mode(&mono, tir::CompileMode::Verify);
    let copies = PATH_COPIES.get();
    let printed = print(&mir, &mono);
    (mir, printed, copies, map)
}

#[test]
fn optional_boxed_chain_write_should_stay_linear_in_verify_mode() {
    let mut block_counts = Vec::new();
    for k in [16, 32, 64] {
        let path = ".next?".repeat(k);
        let src = format!(
            "struct N {{\n    v: i64\n    next: N?\n}}\n\
             fn touch(mut n: N) {{\n    n{path}.v = 1\n}}\n\
             @test\nfn check() {{\n    let mut n = N(v: 0, next: None)\n    touch(mut n)\n    assert(n.v == 0)\n}}"
        );
        let (copies, uniques, chains, singles, blocks, touch) = crate::on_compiler_stack(|| {
            let (mir, printed, copies, _) = verify_built(&src);
            let touch = function(&printed, "touch");
            let uniques = touch.matches("make_unique ").count();
            let chains = touch.matches("test_present_chain ").count();
            let singles = touch.matches("test_present ").count();
            let blocks = mir
                .functions
                .iter()
                .find(|f| f.name == "touch")
                .expect("touch should exist")
                .blocks
                .len();
            (copies, uniques, chains, singles, blocks, touch)
        });
        assert_eq!(copies, 2 * k, "depth {k}");
        assert_eq!(uniques, 1, "depth {k}");
        assert_eq!(chains, 2, "depth {k}:\n{touch}");
        assert_eq!(singles, 0, "depth {k}:\n{touch}");
        let chain_lines: Vec<&str> = touch
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("test_present_chain "))
            .collect();
        let cover_list = chain_lines[0]
            .split_once(" cover [")
            .and_then(|(_, rest)| rest.strip_suffix(']'))
            .unwrap_or_else(|| {
                panic!("depth {k}: first test_present_chain should print cover pairs:\n{touch}")
            });
        assert_eq!(
            cover_list.split(", ").count(),
            k,
            "depth {k}: expected {k} cover pairs:\n{}",
            chain_lines[0]
        );
        assert!(
            !chain_lines[1].contains("cover ["),
            "depth {k}: step-3 rewalk should print no cover pairs:\n{}",
            chain_lines[1]
        );
        block_counts.push(blocks);
    }
    assert_eq!(
        block_counts[0], block_counts[1],
        "block count should stay constant"
    );
    assert_eq!(
        block_counts[1], block_counts[2],
        "block count should stay constant"
    );

    let unnumbered_src = "\
struct B { c: i64 }
struct A { b: B? }
@test
fn unnumbered() {
    let mut a: A? = A(b: B(c: 0))
    a?.b?.c = 1
    assert(a?.b?.c == 1)
}
";
    let (_, printed, _, _) = verify_built(unnumbered_src);
    let unnumbered = function(&printed, "unnumbered");
    assert_eq!(
        unnumbered.matches("test_present_chain ").count(),
        2,
        "unnumbered @test should keep test_present_chain:\n{unnumbered}"
    );
    assert_eq!(
        unnumbered.matches("test_present ").count(),
        0,
        "unnumbered @test should emit no single test_present:\n{unnumbered}"
    );
    assert!(
        !unnumbered.contains("cover ["),
        "unnumbered @test should print no cover pairs:\n{unnumbered}"
    );
}

/// GIVEN a closure capturing a slice and a loop capturing a mutated array
/// WHEN MIR is built
/// THEN the slice capture emits `trim`, `make_unique` stays in the loop, and `references()`
/// records both closures
#[test]
fn closure_captures_should_trim_block_hoist_and_record_reference() {
    let src = "\
fn main() {
    let big = [0; 400]
    let s = big[0..2]
    let read_s = () => s[0]
    print(read_s())

    let mut xs = [1, 2, 3]
    let mut fs: [() -> i64] = []
    for i in 0..3 {
        let f = () => xs[i]
        xs[i] = xs[i] + 1
        fs.push(f)
    }
    let f0 = fs[0]
    print(f0())
}
";
    let (program, ds) = crate::front_end::front_end(src);
    assert!(ds.is_empty(), "check diagnostics: {ds:?}");
    let program = program.expect("program should check");
    let mir = build(&program);
    let printed = print(&mir, &program);
    let main_mir = function(&printed, "main");
    assert!(
        main_mir.contains("trim move "),
        "slice capture should emit trim:\n{main_mir}"
    );
    let loop_body = main_mir
        .split_once("  bb2:\n")
        .and_then(|(_, rest)| rest.split_once("  bb3:\n"))
        .map_or("", |(body, _)| body);
    assert!(
        loop_body.contains("make_unique xs"),
        "loop capture should bar hoisting make_unique:\n{main_mir}"
    );
    let main_id = mir.main.expect("main should exist");
    let closure_ids: Vec<usize> = mir
        .functions
        .iter()
        .enumerate()
        .filter_map(|(id, f)| f.raw_receiver.then_some(id))
        .collect();
    assert_eq!(closure_ids.len(), 2);
    let refs = mir.functions[main_id].references();
    for id in closure_ids {
        assert!(
            refs.contains(&id),
            "main.references() should include closure {id}: {refs:?}"
        );
    }

    let mode_src = "\
struct File: NoCopy { fd: i64; tag: string }
fn main() {
    let f = File(fd: 1, tag: \"a\")
    let c: (File) -> i64 = file => file.fd + file.tag.len()
    print(c(f))
}
";
    let (mode_prog, mode_ds) = crate::front_end::front_end(mode_src);
    assert!(mode_ds.is_empty(), "check diagnostics: {mode_ds:?}");
    let mode_prog = mode_prog.expect("program should check");
    let mode_mir = build(&mode_prog);
    let mode_printed = print(&mode_mir, &mode_prog);
    let closure_mir = function(&mode_printed, "main.closure.0");
    assert!(
        closure_mir.contains("borrow File"),
        "plain move-only closure param should be borrowed:\n{closure_mir}"
    );
    assert!(
        !closure_mir.contains("release "),
        "plain move-only closure param should not be released:\n{closure_mir}"
    );
}

/// GIVEN a closure with a plain copyable counted `string` parameter
/// WHEN MIR is built
/// THEN the parameter is owned (not `borrow`) and released inside the closure
#[test]
fn plain_counted_closure_param_should_be_owned_and_released() {
    let src = "\
fn main() {
    let s = (read_line() ?? \"ok\") + \"!\"
    let c: (string) -> i64 = x => x.len()
    print(c(s))
    print(s.len())
}
";
    let (program, ds) = crate::front_end::front_end(src);
    assert!(ds.is_empty(), "check diagnostics: {ds:?}");
    let program = program.expect("program should check");
    let mir = build(&program);
    let printed = print(&mir, &program);
    let closure_mir = function(&printed, "main.closure.0");
    assert!(
        !closure_mir.contains("borrow string"),
        "plain copyable counted closure param should be owned:\n{closure_mir}"
    );
    assert!(
        closure_mir.contains("release "),
        "plain copyable counted closure param should be released:\n{closure_mir}"
    );
}

#[test]
fn diverging_operands_and_mut_call_preludes_should_lower_and_certify_cleanly() {
    let src = "\
interface I {
    fn m(self, move a: Boxed, b: i64) -> i64
    fn mut_m(mut self, mut x: i64, y: i64) -> i64
}
struct Boxed: NoCopy {
    s: string
    fn close(move self) -> i64 { self.s.len() }
    fn close_with_mut(move self, mut x: i64) -> i64 { x += 1; self.s.len() }
}
extend Boxed: Display {
    fn to_string(self) -> string { self.s }
}
extend Boxed: I {
    fn m(self, move a: Boxed, b: i64) -> i64 { a.close() + b }
    fn mut_m(mut self, mut x: i64, y: i64) -> i64 { x += y; self.s.len() }
}
struct CopyBox {
    s: string
}
extend CopyBox: I {
    fn m(self, move a: Boxed, b: i64) -> i64 { a.close() + b }
    fn mut_m(mut self, mut x: i64, y: i64) -> i64 { x += y; self.s += \"!\"; self.s.len() }
}
struct Node: NoCopy {
    child: Node?
    s: string
    fn drop_self(move self) -> i64 { self.s.len() }
}
struct ArrHolder: NoCopy {
    arr: [[i64]]
}
struct Pair { x: i64 }
fn mk() -> Boxed { Boxed(s: \"hi\") }
fn mk_copy() -> CopyBox { CopyBox(s: \"hi\") }
fn take_mo(move a: Boxed, b: i64) -> i64 { a.close() + b }
fn take_mut_and_mo(mut x: i64, a: Boxed) -> i64 { x += a.s.len(); x }
fn boom() -> i64 { panic(\"boom\") }
fn idx() -> i64 { 0 }
fn copy_consume(move s: string, n: i64) -> i64 { s.len() + n }

fn diverging_paths(flag: bool, mut opt: CopyBox?, mut xs: [i64]) -> i64 {
    if flag { let _ = take_mo(mk(), if flag { return 1 } else { 0 }) }
    if flag { let _ = [mk(), if flag { return 2 } else { mk() }] }
    if flag { let _ = \"{mk()}{if flag { return 3 } else { 0 }}\" }
    let fp: (move Boxed, i64) -> i64 = take_mo
    if flag { let _ = fp(mk(), if flag { return 4 } else { 0 }) }
    if flag { let _ = fp(if flag { return 5 } else { mk() }, 1) }
    let d: any I = mk_copy()
    if flag { let _ = d.m(mk(), if flag { return 6 } else { 0 }) }
    if flag { let _ = flag && { if flag { return 7 } else { true } } }
    if flag { assert(xs[0] == { if flag { return 8 } else { 0 } }) }
    if flag { assert(false, { if flag { return 9 } else { \"msg\" } }) }
    while { if flag { return 10 }; false } {}
    if flag { let _ = opt?.mut_m(mut xs[0], if flag { return 11 } else { 0 }) }
    if flag { let _ = opt?.mut_m(mut xs[idx()], boom()) }
    0
}

fn prelude_and_loop_paths(move n: Node, arr: [Boxed], xs: [i64], k: i64, s: string) -> i64 {
    let mut x = 1
    let f: (mut i64, Boxed) -> i64 = take_mut_and_mo
    let r1 = f(mut x, arr[idx()])
    let mut d: any I = mk_copy()
    let r2 = d.mut_m(mut x, idx())
    let r3 = mk().close_with_mut(mut x)
    let r4 = copy_consume(s, s.len())
    let h = ArrHolder(arr: [[1, 2]])
    let mut sum = 0
    for v in h.arr[0] { sum += v }
    for v in h.arr[k] { sum += v }
    let p = xs[Pair(x: 0).x] + xs[if 1 < 2 { 0 } else { 1 }]
    let r5 = n.drop_self()
    r1 + r2 + r3 + r4 + r5 + sum + p
}

fn main() {
    let mut opt: CopyBox? = None
    let mut xs = [1]
    let _ = diverging_paths(false, mut opt, mut xs)
    let _ = prelude_and_loop_paths(Node(child: None, s: \"a\"), [mk()], [1, 2], 0, \"abc\")
}
";
    let printed = built(src);
    assert!(printed.contains("fn diverging_paths"), "{printed}");
    assert!(printed.contains("fn prelude_and_loop_paths"), "{printed}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one end-to-end fixture program drives all MIR lowering edge paths"
)]
fn mir_lower_and_tir_edge_paths_should_lower_and_certify() {
    let src = "\
struct File: NoCopy {
    s: string
    fn close(move self) -> i64 { self.s.len() }
    fn close_mut(move self, mut x: i64) -> i64 { x += 1; self.s.len() + x }
    fn read_len(self) -> i64 { self.s.len() }
}
struct RecBox {
    child: RecBox?
    items: [CopyBox?]
}
struct CopyBox {
    s: string
    fn touch(mut self, mut u: unit) { u = {}; self.s += \"!\" }
    fn die(mut self) { self.s += \"!\"; panic(\"die\") }
    fn consume(move self, other: string) -> i64 { self.s.len() + other.len() }
    fn consume_mut(move self, mut x: i64) -> i64 { x += 1; self.s.len() + x }
}
interface DynI {
    fn mut_str(mut self, s: string) -> i64
    fn read_mut(self, s: string, mut x: i64) -> i64
    fn read_mo_mut(self, a: File, mut x: i64) -> i64
    fn take_copy(self, s: string, n: i64) -> i64
}
extend CopyBox: DynI {
    fn mut_str(mut self, s: string) -> i64 { self.s += s; self.s.len() }
    fn read_mut(self, s: string, mut x: i64) -> i64 { x += s.len(); x }
    fn read_mo_mut(self, a: File, mut x: i64) -> i64 { x += a.read_len(); x }
    fn take_copy(self, s: string, n: i64) -> i64 { s.len() + n }
}
struct Holder: NoCopy { m: File }
fn open() -> File { File(s: \"hi\") }
fn mk_str() -> string { \"abc\" }
fn idx() -> i64 { 0 }
fn take_copy(s: string, n: i64) -> i64 { s.len() + n }
fn read_mo_and_mut(a: File, mut x: i64) -> i64 { x += a.read_len(); x }
fn read_mo_two(a: File, n: i64) -> i64 { a.read_len() + n }
fn die_mut(mut x: i64) { x += 1; panic(\"{x}\") }
fn die_two(mut a: string, mut b: string) { a += \"!\"; b += \"!\"; panic(\"{a}{b}\") }
fn swap_arr_opt(mut a: [i64]?, mut b: [i64]?) {
    let t = a
    a = b
    b = t
}
fn get_fn(move f: File) -> (i64) -> i64 {
    let _ = f.close()
    id_i
}
fn id_i(x: i64) -> i64 { x }
fn make_arr_mo(move f: File) -> [i64] { [f.close(), 2] }
fn take_opt_mo(move f: File) -> i64? { f.close() }
fn consume_mo_idx(move f: File) -> i64 { f.close() - 2 }

fn safe_and_diverge(
    flag: bool,
    mut opt: CopyBox?,
    mut opt_arr: [i64]?,
    mut arr_opts: [[i64]?],
    mut strs: [string],
    files: [File],
    mut grid: [[i64]],
    i: i64,
    j: i64
) -> i64 {
    let mut u: unit = {}
    let mut x = 1
    opt?.touch(mut u)
    opt_arr?.push(3)
    swap_arr_opt(mut arr_opts[i], mut arr_opts[j])
    if flag { opt?.die() }
    if flag { die_mut(mut x) }
    if flag { die_two(mut strs[i], mut strs[j]) }
    if flag {
        let c = CopyBox(s: \"x\")
        let _ = opt?.mut_str(if flag { return 1 } else { \"a\" })
        let _ = c.consume_mut(mut x)
    }
    if flag {
        let _ = opt?.read_mut(mk_str(), mut x)
        let _ = read_mo_two(files[if flag { return 2 } else { 0 }], 1)
        let _ = read_mo_two(open(), if flag { return 3 } else { 0 })
        let _ = print(if flag { return 4 } else { 1 })
    }
    let f_copy: (string, i64) -> i64 = take_copy
    if flag { let _ = f_copy(mk_str(), if flag { return 5 } else { 0 }) }
    let d: any DynI = CopyBox(s: \"a\")
    if flag { let _ = d.take_copy(mk_str(), if flag { return 6 } else { 0 }) }
    if flag {
        let _ = if false { 1 } else if { if flag { return 7 } else { true } } { 2 } else { 3 }
    }
    // `tir.rs` has_move / exits edges: CallValue, Slice, MutCall, LetElse, ForArray, Place::Index.
    if flag {
        let fv = get_fn(if flag { return 8 } else { open() })
        let _ = fv(1)
    }
    let f1 = open()
    let fv2 = get_fn(move f1)
    let _ = fv2(1)
    let f2 = open()
    let _ = make_arr_mo(move f2)[0..1]
    let f3 = open()
    let Some(v) = take_opt_mo(move f3) else { return 9 }
    let f4 = open()
    for _k in make_arr_mo(move f4) {}
    let f5 = open()
    grid[consume_mo_idx(move f5)][0] = v
    if flag { grid[if flag { return 10 } else { 0 }][0] = 1 }
    x
}

fn move_self_and_loops(copy_boxes: [CopyBox], matrix: [[File]], mut h: Holder, r: RecBox) -> i64 {
    let mut x = 1
    let mut d: any DynI = CopyBox(s: \"d\")
    let r1 = d.mut_str(mk_str())
    let r2 = d.read_mut(mk_str(), mut x)
    let r3 = d.read_mo_mut(open(), mut x)
    let fp: (File, mut i64) -> i64 = read_mo_and_mut
    let r4 = fp(open(), mut x)
    let r5 = read_mo_and_mut(h.m, mut x)
    let r6 = copy_boxes[idx()].consume_mut(mut x)
    let c1 = CopyBox(s: \"one\")
    let r7 = c1.consume(c1.s)
    let c2 = CopyBox(s: \"two\")
    let r8 = c2.consume(\"other\")
    let c3 = CopyBox(s: \"three\")
    let r9 = c3.consume_mut(mut x)
    let mut unit_arr: [unit] = [{}, {}]
    for _ in unit_arr {}
    let immut_i = 0
    for item in matrix[immut_i] { let _ = item.read_len() }
    if let Some(inner) = r.child {
        let mut m = inner
        m.items[idx()]?.touch(mut unit_arr[0])
    }
    let _ = h.m.close()
    h.m = open()
    r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8 + r9
}

fn main() {
    let mut opt: CopyBox? = CopyBox(s: \"o\")
    let mut opt_arr: [i64]? = [1]
    let mut arr_opts: [[i64]?] = [[1], [2]]
    let mut strs = [\"a\", \"b\"]
    let files = [open(), open()]
    let mut grid = [[1, 2]]
    let _ = safe_and_diverge(false, mut opt, mut opt_arr, mut arr_opts, mut strs, files, mut grid, 0, 1)
    let r = RecBox(child: RecBox(child: None, items: [CopyBox(s: \"k\")]), items: [])
    let mut h = Holder(m: open())
    let _ = move_self_and_loops([CopyBox(s: \"c\")], [[open()]], mut h, r)
}
";
    let printed = built(src);
    assert!(printed.contains("fn safe_and_diverge"), "{printed}");
    assert!(printed.contains("fn move_self_and_loops"), "{printed}");
}

#[test]
fn mir_lower_diverging_operands_calls_assertions_and_safe_prelude_should_certify() {
    let src = "\
struct Boxed { n: i64; s: string }
extend Boxed {
    fn bump(mut self, k: i64) -> i64 { self.n += k; self.n }
}
interface I { fn take(self, a: string, b: i64) -> i64 }
extend Boxed: I {
    fn take(self, a: string, b: i64) -> i64 { a.len() + b }
}
fn two(a: string, b: i64) -> i64 { a.len() + b }
fn diverge_paths(
    flag: bool,
    mut opt: Boxed?,
    mut xs: [i64],
    mut s: string,
    d: any I,
    f: (string, i64) -> i64
) -> i64 {
    assert(flag, \"custom assert message\")
    if flag {
        let _ = opt?.bump(if flag { return 1 } else { 0 })
    }
    if flag {
        xs.push(if flag { return 2 } else { 0 })
    }
    if flag {
        xs[if flag { return 3 } else { 0 }] = 1
    }
    if flag {
        s = s + (if flag { return 4 } else { \"\" })
    }
    if flag {
        let _ = two(\"a\" + \"b\", if flag { return 5 } else { 0 })
    }
    if flag {
        let _ = d.take(\"a\" + \"b\", if flag { return 6 } else { 0 })
    }
    if flag {
        let _ = f(\"a\" + \"b\", if flag { return 7 } else { 0 })
    }
    if flag {
        let _ = flag && (if flag { return 8 } else { false })
    }
    if flag {
        let _ = (opt?.n) ?? return 9
    }
    if flag {
        if (if flag { return 10 } else { false }) { return 11 } else { return 12 }
    }
    0
}
fn main() {
    let mut o: Boxed? = Boxed(n: 1, s: \"x\")
    let mut xs = [1]
    let mut s = \"hi\"
    let d: any I = Boxed(n: 1, s: \"y\")
    let _ = diverge_paths(false, mut o, mut xs, mut s, d, two)
}
";
    let printed = built(src);
    assert!(printed.contains("fn diverge_paths"), "{printed}");
}

#[test]
fn mir_certify_shared_and_or_clauses_and_projection_conditions_should_certify() {
    let src = "\
fn swap(mut a: string, mut b: string) {
    let t = a
    a = b
    b = t
}
fn shared_clauses(mut xs: [string], flags: [bool], i: i64, j: i64, k: i64) {
    let a = i != j
    let b = i != j || j != k
    if a && a {
        swap(mut xs[i], mut xs[j])
    }
    if b && (b || k != i) {
        let _ = xs[i]
    }
    if flags[0] && i != j {
        swap(mut xs[i], mut xs[j])
    }
    let c = (i != j || j != k) || (i != j || j != k)
    if c {
        let _ = xs[k]
    }
}
fn main() {
    let mut xs = [\"a\", \"b\", \"c\"]
    shared_clauses(mut xs, [true], 0, 1, 2)
}
";
    let printed = built(src);
    assert!(printed.contains("fn shared_clauses"), "{printed}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of discarded NoCopy place shapes checked by one rule"
)]
fn discarded_counted_nocopy_place_reads_should_lower_without_move_out_and_certify() {
    let cases: &[(&str, &str, bool, bool)] = &[
        (
            "index of counted NoCopy array",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let xs = [Token(name: \"a\" + \"b\"), Token(name: \"c\")]
    let _ = xs[0]
    print(xs[0].name)
}",
            true,
            false,
        ),
        (
            "field of counted NoCopy struct",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn main() {
    let b = Holder(t: Token(name: \"a\" + \"b\"))
    let _ = b.t
    print(b.t.name)
}",
            false,
            false,
        ),
        (
            "bare expression statements xs[0] and b.t",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn main() {
    let xs = [Token(name: \"a\" + \"b\")]
    let b = Holder(t: Token(name: \"c\" + \"d\"))
    xs[0]
    b.t
    print(xs[0].name + b.t.name)
}",
            true,
            false,
        ),
        (
            "block discard of NoCopy field",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn main() {
    let b = Holder(t: Token(name: \"a\" + \"b\"))
    let _ = { b.t }
    let _ = {
        let x = 1
        print(x)
        b.t
    }
    print(b.t.name)
}",
            false,
            false,
        ),
        (
            "if-else discarding NoCopy array elements",
            "\
struct Token: NoCopy { name: string }
fn f(c: bool) {
    let xs = [Token(name: \"a\" + \"b\"), Token(name: \"c\" + \"d\")]
    let _ = if c { xs[0] } else { xs[1] }
    print(xs[0].name)
}
fn main() { f(true); f(false) }",
            true,
            false,
        ),
        (
            "no-else if discarding NoCopy array element",
            "\
struct Token: NoCopy { name: string }
fn f(c: bool) {
    let xs = [Token(name: \"a\" + \"b\")]
    if c { xs[0] }
    print(xs[0].name)
}
fn main() { f(true); f(false) }",
            true,
            false,
        ),
        (
            "if-else mixing live NoCopy field and temp",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn f(c: bool) {
    let b = Holder(t: Token(name: \"a\" + \"b\"))
    let _ = if c { b.t } else { Token(name: \"x\" + \"y\") }
    print(b.t.name)
}
fn main() { f(true); f(false) }",
            false,
            false,
        ),
        (
            "else-if chain discarding field, index, local, and temp",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn f(n: i64) {
    let xs = [Token(name: \"a\" + \"b\")]
    let b = Holder(t: Token(name: \"c\" + \"d\"))
    let tok = Token(name: \"e\" + \"f\")
    let _ = if n == 0 {
        b.t
    } else if n == 1 {
        xs[0]
    } else if n == 2 {
        tok
    } else {
        Token(name: \"g\" + \"h\")
    }
    print(xs[0].name + b.t.name + tok.name)
}
fn main() { f(0); f(1); f(2); f(3) }",
            true,
            false,
        ),
        (
            "match discarding NoCopy struct fields",
            "\
struct Token: NoCopy { name: string }
struct Pair: NoCopy { a: Token; b: Token }
fn f(n: i64) {
    let p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\" + \"d\"))
    let _ = match n {
        0 => p.a
        _ => p.b
    }
    print(p.a.name)
}
fn main() { f(0); f(1) }",
            false,
            false,
        ),
        (
            "match with Or pattern and guard discarding NoCopy index and binding",
            "\
struct Token: NoCopy { name: string }
enum E { A(Token); B(Token); C }
fn f(e: E, c: bool) {
    let xs = [Token(name: \"a\" + \"b\")]
    let _ = match e {
        E.A(t) | E.B(t) if { let _ = xs[0]; c } => t
        E.A(_) | E.B(_) => xs[0]
        E.C => Token(name: \"x\" + \"y\")
    }
    print(xs[0].name)
}
fn main() {
    f(E.A(Token(name: \"p\" + \"q\")), true)
    f(E.B(Token(name: \"r\" + \"s\")), false)
    f(E.C, false)
}",
            true,
            false,
        ),
        (
            "for, while, and loop tails discarding NoCopy array element",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let xs = [Token(name: \"a\" + \"b\")]
    for _ in [1] { xs[0] }
    let mut i = 0
    while i < 1 {
        i += 1
        xs[0]
    }
    let mut j = 0
    loop {
        if j >= 2 { break }
        j += 1
        xs[0]
    }
    print(xs[0].name)
}",
            true,
            false,
        ),
        (
            "no-else if-let discarding NoCopy binding and index",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let xs = [Token(name: \"a\" + \"b\")]
    let opt: Token? = Some(Token(name: \"c\" + \"d\"))
    if let Some(t) = opt { t }
    if let Some(_) = opt { xs[0] }
    print(xs[0].name)
}",
            true,
            false,
        ),
        (
            "plain and mut params discarding NoCopy array element",
            "\
struct Token: NoCopy { name: string }
fn read_only(xs: [Token]) {
    let _ = xs[0]
    print(xs[0].name)
}
fn push_after(mut xs: [Token]) {
    let _ = xs[0]
    xs.push(Token(name: \"c\" + \"d\"))
    print(xs[0].name)
}
fn main() {
    let mut xs = [Token(name: \"a\" + \"b\")]
    read_only(xs)
    push_after(mut xs)
}",
            true,
            false,
        ),
        (
            "closure param discarding NoCopy index and branch",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let f = (xs: [Token], c: bool) => {
        let tok = Token(name: \"c\" + \"d\")
        let _ = xs[0]
        let _ = if c { tok } else { Token(name: \"x\" + \"y\") }
        print(xs[0].name + tok.name)
    }
    let xs = [Token(name: \"a\" + \"b\")]
    f(xs, true)
    f(xs, false)
}",
            true,
            false,
        ),
        (
            "guarded bindings from for, if-let, let-else, and match",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
enum BoxArr { Has([Token]); Empty }
fn with_let_else(opt: [Token]?) {
    let Some(xs) = opt else { return }
    let _ = xs[0]
    print(xs[0].name)
}
fn main() {
    let hs = [Holder(t: Token(name: \"a\" + \"b\"))]
    for b in hs {
        let _ = b.t
        print(b.t.name)
    }
    let opt: [Token]? = Some([Token(name: \"c\" + \"d\")])
    if let Some(xs) = opt {
        let _ = xs[0]
        print(xs[0].name)
    }
    with_let_else(opt)
    let e = BoxArr.Has([Token(name: \"e\" + \"f\")])
    match e {
        BoxArr.Has(xs) => {
            let _ = xs[0]
            print(xs[0].name)
        }
        BoxArr.Empty => {}
    }
}",
            true,
            false,
        ),
        (
            "nested field of indexed NoCopy struct",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
fn main() {
    let xs = [Holder(t: Token(name: \"a\" + \"b\"))]
    let _ = xs[0].t
    print(xs[0].t.name)
}",
            true,
            false,
        ),
        (
            "2D counted NoCopy array index",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let grid = [[Token(name: \"a\" + \"b\")]]
    let _ = grid[0][0]
    print(grid[0][0].name)
}",
            true,
            false,
        ),
        (
            "boxed recursive optional field",
            "\
struct Token: NoCopy { name: string }
struct Node: NoCopy { next: Node?; t: Token }
fn main() {
    let n = Node(next: Some(Node(next: None, t: Token(name: \"a\" + \"b\"))), t: Token(name: \"c\" + \"d\"))
    let _ = n.next
    print(n.t.name)
}",
            false,
            false,
        ),
        (
            "non-optional boxed field and indexed array",
            "\
struct Token: NoCopy { name: string }
struct A: NoCopy { b: B; t: Token }
struct B: NoCopy { a: A?; t: Token; xs: [Token] }
fn main() {
    let a = A(
        b: B(a: None, t: Token(name: \"b\" + \"t\"), xs: [Token(name: \"x\" + \"0\")]),
        t: Token(name: \"a\" + \"t\")
    )
    let _ = a.b.t
    let _ = a.b.xs[0]
    print(a.b.t.name + a.b.xs[0].name)
}",
            true,
            true,
        ),
        (
            "2D NoCopy discard with inner index mutating outer index",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let grid = [[Token(name: \"a\" + \"b\")]]
    let mut i = 0
    let _ = grid[i][{ i = 99; 0 }]
    print(grid[0][0].name)
    print(i)
}",
            true,
            false,
        ),
        (
            "parenthesized if, diverging branch, and mut local mutated after discard",
            "\
struct Token: NoCopy { name: string }
fn f(c: bool) {
    let mut xs = [Token(name: \"a\" + \"b\"), Token(name: \"c\" + \"d\")]
    let _ = (if c { xs[0] } else { xs[1] })
    let _ = if c { return } else { xs[0] }
    xs.push(Token(name: \"e\" + \"f\"))
    print(xs[0].name + xs[2].name)
}
fn main() { f(true); f(false) }",
            true,
            false,
        ),
        (
            "last-use discard of counted NoCopy array element",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let xs = [Token(name: \"a\" + \"b\")]
    let _ = xs[0]
}",
            true,
            false,
        ),
        (
            "generic NoCopy function instantiated with Token, Tag, string, and i64",
            "\
struct Token: NoCopy { name: string }
struct Tag: NoCopy { id: i64 }
fn touch<T: NoCopy>(xs: [T]) { let _ = xs[0] }
fn main() {
    touch([Token(name: \"a\" + \"b\")])
    touch([Tag(id: 1)])
    touch([\"a\" + \"b\"])
    touch([1])
}",
            true,
            false,
        ),
        (
            "out-of-bounds discarded NoCopy index shapes",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token }
struct A: NoCopy { b: B; t: Token }
struct B: NoCopy { a: A?; t: Token; xs: [Token] }
fn oob(xs: [Token], grid: [[Holder]], boxed: [A]) {
    let _ = xs[99]
    let _ = grid[99][0]
    let _ = grid[0][99]
    let _ = grid[99][0].t
    let _ = boxed[99].b.xs[0]
}
fn main() {}",
            true,
            true,
        ),
    ];

    for &(row, src, needs_check, needs_box_check) in cases {
        let program = checked(src);
        let mir = build(&program);
        let mut saw_check = false;
        let mut saw_box_check = false;
        for f in &mir.functions {
            if f.prelude {
                continue;
            }
            assert_eq!(
                crate::mir::certify::certify(f),
                Ok(()),
                "row `{row}` failed certification in `{}`",
                f.name
            );
            for block in &f.blocks {
                for stmt in &block.stmts {
                    if let Statement::MoveOut { place, .. } = stmt {
                        assert!(
                            f.locals[place.local.0].name.is_none(),
                            "row `{row}` emitted MoveOut on live local `{:?}` in `{}`",
                            f.locals[place.local.0].name,
                            f.name
                        );
                    }
                    if let Statement::Check(place) = stmt {
                        saw_check = true;
                        let has_box = place
                            .projections
                            .iter()
                            .any(|p| matches!(p, Projection::Box));
                        let has_index = place
                            .projections
                            .iter()
                            .any(|p| matches!(p, Projection::Index { .. }));
                        if has_box && has_index {
                            saw_box_check = true;
                        }
                    }
                }
            }
        }
        if needs_check {
            assert!(saw_check, "row `{row}` should emit Statement::Check");
        }
        if needs_box_check {
            assert!(
                saw_box_check,
                "row `{row}` should emit Statement::Check with Projection::Box"
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of discarded branch and copyable read shapes checked by one rule"
)]
fn discarded_nocopy_branches_and_copyable_reads_should_not_emit_copy_rvalue() {
    let cases: &[(&str, &str, &str, bool)] = &[
        (
            "if-else discarding live NoCopy local vs temp",
            "f",
            "\
struct Token: NoCopy { name: string }
fn f(c: bool) {
    let tok = Token(name: \"a\" + \"b\")
    let _ = if c { tok } else { Token(name: \"x\" + \"y\") }
    print(tok.name)
}
fn main() { f(true); f(false) }",
            false,
        ),
        (
            "if-let discarding borrowed NoCopy payload vs temp",
            "f",
            "\
struct Token: NoCopy { name: string }
fn f(opt: Token?) {
    let _ = if let Some(x) = opt { x } else { Token(name: \"x\" + \"y\") }
    if let Some(x) = opt { print(x.name) }
}
fn main() {
    f(Some(Token(name: \"a\" + \"b\")))
    f(None)
}",
            false,
        ),
        (
            "match with Or pattern and guard discarding NoCopy binding",
            "f",
            "\
struct Token: NoCopy { name: string }
enum E { A(Token); B(Token); C }
fn f(e: E, c: bool) {
    let tok = Token(name: \"a\" + \"b\")
    let _ = match e {
        E.A(t) | E.B(t) if c => t
        E.A(_) | E.B(_) => tok
        E.C => Token(name: \"x\" + \"y\")
    }
    print(tok.name)
}
fn main() {
    f(E.A(Token(name: \"p\" + \"q\")), true)
    f(E.B(Token(name: \"r\" + \"s\")), false)
    f(E.C, false)
}",
            false,
        ),
        (
            "copyable string array index and if-else discard",
            "f",
            "\
fn f(c: bool, xs: [string]) {
    let _ = xs[0]
    let _ = if c { xs[0] } else { xs[1] }
}
fn main() { f(true, [\"a\" + \"b\", \"c\" + \"d\"]) }",
            true,
        ),
    ];

    for &(row, target, src, check_only) in cases {
        let program = checked(src);
        let mir = build(&program);
        for f in &mir.functions {
            if !f.prelude {
                assert_eq!(
                    crate::mir::certify::certify(f),
                    Ok(()),
                    "row `{row}` failed certification in `{}`",
                    f.name
                );
            }
        }
        let f = mir
            .functions
            .iter()
            .find(|f| f.name == target)
            .unwrap_or_else(|| panic!("row `{row}` missing function `{target}`"));
        let mut copies = 0usize;
        let mut checks = 0usize;
        let mut releases = 0usize;
        for block in &f.blocks {
            for stmt in &block.stmts {
                if let Statement::Assign {
                    dest: Some(d),
                    value: Rvalue::Copy(_),
                } = stmt
                    && (check_only || f.locals[d.0].move_only)
                {
                    copies += 1;
                }
                if matches!(stmt, Statement::Check(_)) {
                    checks += 1;
                }
                if matches!(stmt, Statement::Release(_)) {
                    releases += 1;
                }
            }
        }
        assert_eq!(
            copies,
            0,
            "row `{row}` should emit zero Rvalue::Copy:\n{}",
            print(&mir, &program)
        );
        if check_only {
            assert_eq!(
                checks,
                3,
                "row `{row}` should emit three Statement::Check statements:\n{}",
                print(&mir, &program)
            );
            assert_eq!(
                releases,
                0,
                "row `{row}` should emit zero Statement::Release:\n{}",
                print(&mir, &program)
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table of unchanged control discard shapes checked by one rule"
)]
fn discarded_control_places_should_certify_unchanged() {
    let cases: &[(&str, &str)] = &[
        (
            "explicit move of local, unchanged",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let tok = Token(name: \"a\" + \"b\")
    let _ = move tok
}",
        ),
        (
            "explicit move of struct field, unchanged",
            "\
struct Token: NoCopy { name: string }
struct Pair: NoCopy { a: Token; b: Token }
fn main() {
    let p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\" + \"d\"))
    let _ = move p.a
    print(p.b.name)
}",
        ),
        (
            "explicit move inside discarded if branch, unchanged",
            "\
struct Token: NoCopy { name: string }
fn f(c: bool) {
    let tok = Token(name: \"a\" + \"b\")
    let _ = if c { move tok } else { Token(name: \"x\" + \"y\") }
}
fn main() { f(true); f(false) }",
        ),
        (
            "temporary base field and index discards, unchanged",
            "\
struct Token: NoCopy { name: string }
struct Holder: NoCopy { t: Token; xs: [Token] }
fn make() -> Holder {
    Holder(t: Token(name: \"a\" + \"b\"), xs: [Token(name: \"c\" + \"d\")])
}
fn f(c: bool) {
    let _ = make().t
    let _ = [Token(name: \"e\" + \"f\")][0]
    let _ = make().xs[0]
    let _ = [Token(name: \"g\" + \"h\")][if c { return } else { 0 }]
}
fn main() { f(true); f(false) }",
        ),
        (
            "owned scrutinee in discarded if-let and match, unchanged",
            "\
struct Token: NoCopy { name: string }
enum E { A(Token); B }
fn make_opt(some: bool) -> Token? {
    if some { Some(Token(name: \"a\" + \"b\")) } else { None }
}
fn make_e(a: bool) -> E {
    if a { E.A(Token(name: \"c\" + \"d\")) } else { E.B }
}
fn main() {
    let tok = Token(name: \"t\" + \"t\")
    let _ = if let Some(x) = make_opt(true) { x } else { tok }
    let _ = if let Some(x) = make_opt(false) { x } else { tok }
    let _ = match make_e(true) { E.A(x) => x; E.B => tok }
    let _ = match make_e(false) { E.A(x) => x; E.B => tok }
    print(tok.name)
}",
        ),
        (
            "block-local NoCopy and string tail, unchanged",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let _ = { let x = Token(name: \"b\" + \"b\"); x }
    let _ = { let s = \"s\" + \"s\"; s }
}",
        ),
        (
            "discarded loop break move, unchanged",
            "\
struct Token: NoCopy { name: string }
fn main() {
    let tok = Token(name: \"a\" + \"b\")
    let _ = loop { break move tok }
}",
        ),
        (
            "unit-element array out-of-bounds let binding, unchanged",
            "\
fn make_u() {}
fn main() {
    let grid = [[make_u()]]
    let u = grid[99][0]
    let _ = u
}",
        ),
        (
            "copyable nested struct array outer out-of-bounds discard, unchanged",
            "\
struct Inner { xs: [i64] }
struct Outer { ys: [Inner] }
fn main() {
    let o = Outer(ys: [Inner(xs: [1])])
    let _ = o.ys[99].xs[0]
    print(o.ys[0].xs[0])
}",
        ),
    ];

    for &(row, src) in cases {
        let program = checked(src);
        let mir = build(&program);
        for f in &mir.functions {
            if !f.prelude {
                assert_eq!(
                    crate::mir::certify::certify(f),
                    Ok(()),
                    "control row `{row}` failed certification in `{}`",
                    f.name
                );
            }
        }
    }
}

#[test]
fn discarded_deep_index_chain_should_lower_with_single_check() {
    // Base 8 probes 8, 16, 24, 64, 128, 240, staying below the 256 chain-nesting limit.
    for d in [8usize, 16, 24, 64, 128, 240] {
        let ty = format!("{}Token{}", "[".repeat(d), "]".repeat(d));
        let expr = format!("x{}", "[0]".repeat(d));
        let src = format!(
            "struct Token: NoCopy {{ name: string }}\nfn f(x: {ty}) {{ let _ = {expr} }}\nfn main() {{}}"
        );
        let program = checked(&src);
        let lowered = lowered_of(&program);
        let f = lowered
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("`f` should exist");
        let checks: Vec<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter_map(|s| match s {
                Statement::Check(place) => Some(place),
                _ => None,
            })
            .collect();
        assert_eq!(
            checks.len(),
            1,
            "pure index chain depth {d} should emit one Statement::Check"
        );
        assert_eq!(
            checks[0].projections.len(),
            d,
            "pure index chain depth {d} should keep all {d} index projections"
        );
        let built = build(&program);
        let bf = built
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("`f` should exist");
        assert_eq!(
            crate::mir::certify::certify(bf),
            Ok(()),
            "pure index chain depth {d} should certify"
        );
    }

    // Base 4 probes 4, 8, 12, 32, 64 (max 128 postfix steps), below the 256 chain-nesting limit.
    for d in [4usize, 8, 12, 32, 64] {
        let expr = format!("n{}", ".next[0]".repeat(d));
        let src = format!(
            "struct Node: NoCopy {{ next: [Node] }}\nfn f(n: Node) {{ let _ = {expr} }}\nfn main() {{}}"
        );
        let program = checked(&src);
        let lowered = lowered_of(&program);
        let f = lowered
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("`f` should exist");
        let checks: Vec<_> = f
            .blocks
            .iter()
            .flat_map(|b| &b.stmts)
            .filter_map(|s| match s {
                Statement::Check(place) => Some(place),
                _ => None,
            })
            .collect();
        assert_eq!(
            checks.len(),
            1,
            "next[0] chain depth {d} should emit one Statement::Check"
        );
        assert_eq!(
            checks[0].projections.len(),
            2 * d,
            "next[0] chain depth {d} should keep all {} projections",
            2 * d
        );
        let built = build(&program);
        let bf = built
            .functions
            .iter()
            .find(|f| f.name == "f")
            .expect("`f` should exist");
        assert_eq!(
            crate::mir::certify::certify(bf),
            Ok(()),
            "next[0] chain depth {d} should certify"
        );
    }
}

/// GIVEN a function holding a string, an array, a copyable struct, and a `NoCopy` struct live
/// across `g()?`
/// WHEN lowered to MIR, ownership-placed, and checked by the certifier
/// THEN certification succeeds and the failure return path releases every live counted local
#[test]
fn question_failure_should_release_each_local_once() {
    let src = "\
struct Boxed {
    tag: string
}
struct Handle: NoCopy {
    label: string
}
fn g(ok: bool) -> i64 | string {
    if ok { Ok(1) } else { Err(\"no\") }
}
fn f(n: i64, ok: bool) -> i64 | string {
    let text = \"text-{n}\"
    let items = [n, n + 1]
    let info = Boxed(tag: \"tag-{n}\")
    let handle = Handle(label: \"handle-{n}\")
    let v = g(ok)?
    print(\"{text} {items.len()} {info.tag} {handle.label}\")
    v
}";
    let program = checked(src);
    let built = build(&program);
    let bf = built
        .functions
        .iter()
        .find(|f| f.name == "f")
        .expect("`f` should exist");
    assert_eq!(crate::mir::certify::certify(bf), Ok(()));
    let printed = function(&print(&built, &program), "f");
    let err_ret_blocks = bf
        .blocks
        .iter()
        .filter(|b| matches!(b.term, Terminator::Return(Some(_))))
        .count();
    assert!(
        err_ret_blocks >= 2,
        "expected both success and failure return blocks in:\n{printed}"
    );
    let total_releases: usize = bf
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .filter(|s| matches!(s, Statement::Release(_)))
        .count();
    assert!(
        total_releases >= 8,
        "expected each of the 4 live counted locals released on both paths in:\n{printed}"
    );
}
