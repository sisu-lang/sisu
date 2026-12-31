//! Type aliases: an alias is the type that it names, its cycles and limits, and where a name in a
//! value position stands for it.

use std::fmt::Write as _;

use super::*;
use crate::check::alias;
use crate::types;

/// A class of two fields over two type parameters, before the aliases a row tests.
const PAIR: &str = "struct Pair<A, B> {\n    first: A\n    second: B\n}\n";

/// The chain `type D1<T> = Pair<T, T>` to `type Dn<U> = Pair<D(n-1)<U>, D(n-1)<U>>`: each alias
/// names a parameter of its own, and its tree has 2^n leaves, though it has n distinct types.
fn doubling(n: usize) -> String {
    let mut src = "type D1<T> = Pair<T, T>\n".to_string();
    for k in 2..=n {
        writeln!(
            src,
            "type D{k}<P{k}> = Pair<D{}<P{k}>, D{}<P{k}>>",
            k - 1,
            k - 1
        )
        .expect("writing to a string should not fail");
    }
    src
}

/// The chain `type B1<T> = Pair<[T], T?>` to `type Bn<T> = Pair<B(n-1)<[T]>, B(n-1)<T?>>`: its
/// depth is 2n, but `Bn` has 2^n distinct types (`[T?]` is not `[T]?`).
fn branching(n: usize) -> String {
    let mut src = "type B1<T> = Pair<[T], T?>\n".to_string();
    for k in 2..=n {
        writeln!(src, "type B{k}<T> = Pair<B{}<[T]>, B{}<T?>>", k - 1, k - 1)
            .expect("writing to a string should not fail");
    }
    src
}

#[test]
fn aliases_should_check_clean_where_they_name_a_type() {
    for (row, src) in [
        (
            "an alias passed where its type is wanted, and back",
            "type Grid = [[char?]]\nstruct Board {\n    cells: Grid\n}\nfn width(g: Grid) -> i64 { g.len() }\nfn same(g: [[char?]]) -> Grid { g }\nfn pass(g: [[char?]]) -> i64 { width(g) }\nfn elements(gs: [Grid]) -> [[char?]] { gs[0] }\nfn make(rows: [[char?]]) -> Board { Board(cells: rows) }\nfn main() {}",
        ),
        (
            "an alias inside a type argument",
            "type Grid = [[char?]]\nstruct Stack<T> {\n    items: [T]\n}\nfn take(s: Stack<[[char?]]>) -> i64 { s.items.len() }\nfn give(s: Stack<Grid>) -> i64 { take(s) }\nfn back(s: Stack<[[char?]]>) -> Stack<Grid> { s }\nfn main() {}",
        ),
        (
            "an alias with a parameter",
            "type Pairs<T> = [[T]]\nfn f(p: Pairs<i64>) -> [[i64]] { p }\nfn g(p: [[i64]]) -> Pairs<i64> { p }\nfn h<U>(p: Pairs<U>) -> [[U]] { p }\nfn main() {}",
        ),
        (
            "an alias used before its declaration",
            "fn f(g: Grid) -> [i64] { g }\ntype Grid = Rows\ntype Rows = [i64]\nfn main() {}",
        ),
        (
            "an alias of a class, whose methods the alias extends",
            "struct Point {\n    x: f64\n    y: f64\n}\ntype P = Point\nextend P {\n    fn norm(self) -> f64 { self.x + self.y }\n}\nfn main() {\n    let p = Point(x: 1.0, y: 2.0)\n    print(p.norm())\n}",
        ),
        (
            "a class that holds the alias that names it in an array",
            "type Grid = [Node]\nstruct Node {\n    next: Grid?\n}\nfn main() {}",
        ),
        (
            "a parameter that the body does not use",
            "type P<T> = i64\nfn f(x: P<string>) -> i64 { x }\nfn main() {}",
        ),
        (
            "an alias that names an alias with the parameters it takes",
            "type Inner<T> = [T]\ntype Outer<T> = Inner<Inner<T>>\nfn f(x: Outer<i64>) -> [[i64]] { x }\nfn main() {}",
        ),
        (
            "a parameter that has the name of an alias",
            "type A = B<i64>\ntype B<A> = [A]\nfn f(x: A) -> [i64] { x }\nfn main() {}",
        ),
        (
            "a reversed chain, which resolves with no recursion",
            &reversed_chain(2_000),
        ),
        (
            "the patterns of an alias of an enum and of an optional type",
            "type O = i64?\nenum E {\n    Num(i64)\n    Nil\n}\ntype EE = E\nfn f(o: O, e: EE) -> i64 {\n    let a = match o {\n        O.Some(n) => n\n        O.None => 0\n    }\n    let b = match e {\n        EE.Num(n) => n\n        EE.Nil => 1\n    }\n    a + b\n}\nfn main() {\n    print(f(O.Some(1), EE.Nil))\n    print(f(O.None, EE.Num(1)))\n}",
        ),
        (
            "an optional alias with no type argument written, whose use fixes it",
            "type M<T> = T?\nfn main() {\n    let c: i64? = M.None\n    let d: i64? = M.Some(1)\n    print(c == None)\n    print(d == None)\n}",
        ),
        (
            "a generic call whose argument is Some of an alias, with a payload that waits for its type",
            "type M<T> = T?\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let a: i64?? = id(M.Some(None))\n    print(a == None)\n}",
        ),
        (
            "a generic call whose argument constructs through an alias that leaves a parameter open",
            "struct Box<T> {\n    v: i64\n}\ntype BB<T> = Box<T>\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let a: Box<string> = id(BB(v: 1))\n    print(a.v)\n}",
        ),
        (
            "Some of an alias that is an optional over its parameter, where an optional of an optional is expected",
            "type M<T> = T?\nfn main() {\n    let k = true\n    let a: i64?? = M.Some(M.Some(1))\n    let b = if k { M.Some(M.Some(1)) } else { M.Some(M.Some(2)) }\n    print(a == b)\n}",
        ),
        (
            "the paths of Option, through an alias of an optional type",
            "type O = i64?\ntype M<T> = T?\nfn show(x: i64?) { print(x == None) }\nfn main() {\n    let a: O = O.Some(1)\n    let b: O = O.None\n    let c = M<i64>.Some(1)\n    let d: string? = M<string>.None\n    show(a)\n    show(b)\n    show(c)\n    print(d == None)\n}",
        ),
    ] {
        clean_row(row, src);
    }
}

/// `type A1 = A2` to `type A<n> = i64`, used once: the first alias is resolved first, and the
/// chain below it is resolved from it.
fn reversed_chain(n: usize) -> String {
    let mut src = String::new();
    for k in 1..n {
        writeln!(src, "type A{k} = A{}", k + 1).expect("writing to a string should not fail");
    }
    format!("{src}type A{n} = i64\nfn f(x: A1) -> i64 {{ x }}\nfn main() {{}}")
}

/// The walk over the aliases keeps its path in a list, also for a cycle that holds many of them:
/// the cycle is one report, and the aliases on it are resolved with no recursion.
#[test]
fn a_cycle_of_many_aliases_should_report_once_without_recursion() {
    // 10x the smallest cycle whose recursion overflows the stack of a test thread.
    let n = 10_000;
    let mut src = String::new();
    for k in 1..n {
        writeln!(src, "type A{k} = A{}", k + 1).expect("writing to a string should not fail");
    }
    writeln!(src, "type A{n} = [A1]\nfn f(x: A1) {{}}\nfn main() {{}}")
        .expect("writing to a string should not fail");
    let (program, ds) = checked(&src);
    assert!(program.is_none());
    let [d] = &ds[..] else {
        panic!("{} diagnostics", ds.len());
    };
    assert_eq!((d.code(), at(&src, d.span())), (Code::AliasCycle, (1, 6)));
    // A long cycle shows its first five steps only.
    assert_eq!(d.secondary().len(), 5);
}

/// A cycle of seven aliases names six, which is the most that the message shows in full. Then the
/// report keeps all seven labels: only a cut list cuts its labels.
#[test]
fn a_cycle_of_seven_aliases_should_show_every_label() {
    let mut src = String::new();
    for k in 1..7 {
        writeln!(src, "type A{k} = A{}", k + 1).expect("writing to a string should not fail");
    }
    src.push_str("type A7 = [A1]\nfn f(x: A1) {}\nfn main() {}");
    let (_, ds) = checked(&src);
    let [d] = &ds[..] else {
        panic!("{} diagnostics", ds.len());
    };
    assert_eq!(d.code(), Code::AliasCycle);
    assert_eq!(d.secondary().len(), 7);
}

/// `type A0 = Pair<A1, A1>`, `type Ak = Pair<A(k+1), A0>` and `type An = A0`: every alias writes
/// `A0`, so the component holds n cycles through `A0` that share their aliases, and the shortest
/// is `A0` and `A1`. With `own`, `A0` also writes itself, as `Pair<A1, A0>`.
fn overlapping(n: usize, own: bool) -> String {
    let mut src = format!(
        "struct Pair<X, Y> {{}}\ntype A0 = Pair<A1, {}>\n",
        if own { "A0" } else { "A1" }
    );
    for k in 1..n {
        writeln!(src, "type A{k} = Pair<A{}, A0>", k + 1)
            .expect("writing to a string should not fail");
    }
    format!("{src}type A{n} = A0\nfn main() {{}}")
}

/// `type A0 = Pair<A1, A2>`, `type A1 = A0` and a long ring `A2` to `An` back to `A0`: the first
/// cycle that a walk finds by going deep is the long one, and the shortest is `A0` and `A1`.
fn long_first(n: usize) -> String {
    let mut src = "struct Pair<X, Y> {}\ntype A0 = Pair<A1, A2>\ntype A1 = A0\n".to_string();
    for k in 2..n {
        writeln!(src, "type A{k} = Pair<A{}, A{}>", k + 1, k + 1)
            .expect("writing to a string should not fail");
    }
    format!("{src}type A{n} = A0\nfn main() {{}}")
}

/// A component of overlapping cycles is one report, at the first alias, with a shortest cycle
/// through it: the report does not name the whole component.
#[test]
fn overlapping_alias_cycles_should_report_once_at_a_shortest_cycle() {
    for (row, src, labels) in [
        (
            "a cycle of two aliases is the shortest",
            overlapping(50, false),
            2,
        ),
        (
            "an alias that writes itself is the shortest",
            overlapping(50, true),
            1,
        ),
        (
            "a short cycle beside a long one that a deep walk finds first",
            long_first(50),
            2,
        ),
    ] {
        let (_, ds) = checked(&src);
        let [d] = &ds[..] else {
            panic!("{row}: {} diagnostics", ds.len());
        };
        assert_eq!(
            (d.code(), at(&src, d.span())),
            (Code::AliasCycle, (2, 6)),
            "{row}"
        );
        assert_eq!(d.secondary().len(), labels, "{row}");
    }
}

/// Finding the cycle of a component reads each edge once, however many cycles overlap: the steps
/// grow with the aliases, not with their square. 100 aliases is 10x the smallest size at which a
/// walk that follows each back edge shows a quadratic count.
#[test]
fn the_search_for_an_alias_cycle_should_read_each_edge_once() {
    let steps = |n| {
        crate::graph::CYCLE_STEPS.set(0);
        let (_, ds) = checked(&overlapping(n, false));
        assert_eq!(ds.len(), 1);
        crate::graph::CYCLE_STEPS.get()
    };
    assert_near_linear(steps(100), steps(200), steps(300));
}

/// The chain `B1` to `B15` of the E0162 page, then `uses` functions whose parameter types are
/// `B15` of a type of its own: each use builds fewer entries than the limit of one written type,
/// so only the limit of the whole check can stop them.
fn many_uses(uses: usize) -> String {
    let mut src = branching(15);
    for k in 0..uses {
        writeln!(
            src,
            "fn g{k}(x: B15<{}i64{}>) {{}}",
            "[".repeat(k),
            "]".repeat(k)
        )
        .expect("writing to a string should not fail");
    }
    format!("{PAIR}{src}fn main() {{}}")
}

/// `prefix`, then eight signatures that use `B15` (they fill the memo of the aliases), then `tail`.
fn full_memo(prefix: &str, tail: &str) -> String {
    let mut src = prefix.to_string();
    for g in 0..8 {
        let (open, close) = ("[".repeat(g), "]".repeat(g));
        writeln!(src, "fn g{g}(x: B15<{open}i64{close}>) {{}}")
            .expect("writing to a string should not fail");
    }
    src.push_str(tail);
    src
}

/// The memo of the aliases stays within the limit of the whole check, however many uses a program
/// makes, and the use that passes it is the one report: each later use is `Error` with no report.
/// 160 uses is 20x the smallest count that passes the limit (about 8).
#[test]
fn many_uses_of_an_alias_should_stay_within_the_limit_of_the_check() {
    alias::MEMO_PEAK.set(0);
    let src = many_uses(160);
    let (_, ds) = checked(&src);
    let [d] = &ds[..] else {
        panic!("{} diagnostics", ds.len());
    };
    assert_eq!(d.code(), Code::AliasTooLarge);
    assert!(
        alias::MEMO_PEAK.get() <= alias::MAX_CHECK_ENTRIES + 1,
        "{} entries",
        alias::MEMO_PEAK.get()
    );
}

/// GIVEN the aliases `B1` to `B15`, eight signatures that use `B15`, and `type H<T> =
///   Pair<B15<T>, i64>`
/// WHEN a value position calls `H(first: x, second: 1)`, whose alias body passes the limit of
///   the whole check
/// THEN that use reports the limit: the alias is `Error`, and the report is not lost
#[test]
fn an_alias_use_in_a_value_position_should_report_the_limit_that_it_passes() {
    let src = full_memo(
        &format!("{PAIR}{}type H<T> = Pair<B15<T>, i64>\n", branching(15)),
        "fn h(x: B15<i64>) {\n    let _v = H(first: x, second: 1)\n}\nfn main() {}",
    );
    assert_eq!(
        errors(&src, &diags(&src)),
        [(Code::AliasTooLarge, (30, 14))]
    );
}

/// GIVEN the aliases `B1` to `B15`, eight signatures that use `B15`, and `type EA<T> =
///   Two<B15<T>, i64>` of an enum `Two`
/// WHEN a pattern qualifies a variant with `EA`, whose alias body passes the limit of the whole
///   check
/// THEN the pattern reports that limit alone: the alias is `Error`, not a type that needs its
///   argument
#[test]
fn an_alias_qualifier_in_a_pattern_should_report_only_the_limit_that_it_passes() {
    let two = "enum Two<A, B> {\n    V(A)\n    W(B)\n}\ntype EA<T> = Two<B15<T>, i64>\n";
    let src = full_memo(
        &format!("{PAIR}{}{two}", branching(15)),
        "fn h(e: Two<B15<i64>, i64>) {\n    match e {\n        EA.W(n) => print(n)\n        \
         _ => {}\n    }\n}\nfn main() {}",
    );
    assert_eq!(errors(&src, &diags(&src)), [(Code::AliasTooLarge, (35, 9))]);
}

/// GIVEN the aliases `B1` to `B15`, eight signatures that use `B15`, and `type OA<T> = B15<T>?`
/// WHEN a pattern at a position of `B15<i64>?` qualifies `Some` with `OA`, whose alias body
///   passes the limit of the whole check
/// THEN the pattern reports that limit alone, not the class position that takes only names
#[test]
fn an_alias_qualifier_at_a_class_position_should_report_only_the_limit_that_it_passes() {
    let src = full_memo(
        &format!("{PAIR}{}type OA<T> = B15<T>?\n", branching(15)),
        "fn h(o: B15<i64>?) {\n    match o {\n        OA.Some(n) => {}\n        _ => {}\n    \
         }\n}\nfn main() {}",
    );
    assert_eq!(errors(&src, &diags(&src)), [(Code::AliasTooLarge, (31, 9))]);
}

/// A depth-first resolution that follows each alias by a call would use a frame for each alias of
/// the chain: 100,000 aliases overflow the stack. The alias that waits for its body takes a place
/// in a list, so the resolution of a chain has no recursion.
#[test]
fn a_chain_of_aliases_should_resolve_without_recursion() {
    clean(&reversed_chain(100_000));
}

/// A cycle gives `Error` to each alias on it and to each alias that uses one, so a use reports
/// nothing more, however many there are.
#[test]
fn a_cyclic_alias_should_report_nothing_for_its_uses() {
    for (row, src) in [
        (
            "uses in three signatures",
            "type A = [A]\nfn f(x: A) {}\nfn g(x: A) -> A { x }\nstruct C {\n    a: A\n}\nfn main() {}",
        ),
        (
            "an alias that uses the cycle",
            "type A = [A]\ntype B = [A]\nfn f(x: B) {}\nfn main() {}",
        ),
        (
            "an alias of the alias that is used first",
            "fn f(x: B) {}\ntype B = A\ntype A = [B]\nfn main() {}",
        ),
    ] {
        let found = found(src);
        assert_eq!(found.len(), 1, "{row}: {found:?}");
        assert_eq!(found[0].0, Code::AliasCycle, "{row}");
    }
}

/// The walk enters each alias once, also an alias that names itself, and never follows it again:
/// without the path, `type A = [A]` would not end.
#[test]
fn an_alias_that_names_itself_should_be_entered_once() {
    alias::VISITS.set(0);
    alias::VISIT_BUDGET.set(1_000);
    diagnostic(
        "type A = [A]\nfn main() {}",
        Code::AliasCycle,
        (1, 6, "A"),
        &[(1, 11)],
    );
    assert_eq!(alias::VISITS.get(), 1);
    // Two aliases on one cycle, and a third that no cycle holds.
    alias::VISITS.set(0);
    let ds = diags("type A = [B]\ntype B = [A]\ntype C = i64\nfn main() {}");
    assert_eq!(ds.len(), 1);
    assert_eq!(alias::VISITS.get(), 3);
}

/// The work of one written type is bounded by the types it adds to the memo, whatever the types
/// that the process interned before: the same program, checked twice, gives the same report.
#[test]
fn an_alias_that_builds_too_many_types_should_report_the_written_type() {
    let src = format!("{PAIR}{}fn main() {{}}", branching(30));
    for _ in 0..2 {
        types::start_substituting(1_000_000);
        let d = diagnostic(
            &src,
            Code::AliasTooLarge,
            (20, 15, "Pair<B15<[T]>, B15<T?>>"),
            &[],
        );
        assert_eq!(d.code().as_str(), "E0162");
    }
}

/// The doubling chain `D1` to `D40`, used 20 times as `D40<i64>` and once at each level, takes
/// 41 substitutions, not 860: every alias shares one memo, and a parameter is named by place.
#[test]
fn a_chain_of_aliases_should_share_the_work_of_its_substitutions() {
    let mut uses = String::new();
    for i in 0..20 {
        writeln!(uses, "fn f{i}(x: D40<i64>) {{}}").expect("writing to a string should not fail");
    }
    for k in 1..=40 {
        writeln!(uses, "fn g{k}(x: D{k}<i64>) {{}}").expect("writing to a string should not fail");
    }
    let src = format!("{PAIR}{}{uses}fn main() {{}}", doubling(40));
    types::start_substituting(400);
    clean(&src);
    assert!(
        types::substituted() <= 400,
        "{} substitutions",
        types::substituted()
    );
}

/// GIVEN an unknown name in the body of an alias, where the nearest alias would make a cycle
/// WHEN the checker reports E0030
/// THEN it suggests no alias that reaches the alias
#[test]
fn an_alias_body_should_not_suggest_an_alias_that_makes_a_cycle() {
    for (src, pos) in [
        ("type Box = Bax", (1, 12, "Bax")),
        ("type Box = [Bax]", (1, 13, "Bax")),
        ("type Box<T> = Bax<T>", (1, 15, "Bax")),
        ("type Box = Option<Bax>", (1, 19, "Bax")),
        ("type Box = any Bax", (1, 16, "Bax")),
        ("type Aa = Bb\ntype Bb = Ab", (2, 11, "Ab")),
        ("type Bb = Ab\ntype Aa = Bb", (1, 11, "Ab")),
        ("type Aa = [Bb]\ntype Bb = Ab", (2, 11, "Ab")),
        ("type Aa = Bb\ntype Bb = Cc\ntype Cc = Ab", (3, 11, "Ab")),
        // Two aliases name `Base`, and `Top` names both: the walk meets `Top` twice.
        (
            "struct Pair<A, B> {}\ntype Top = Pair<Mid1, Mid2>\ntype Mid1 = Base\ntype Mid2 = Base\ntype Base = Basx",
            (5, 13, "Basx"),
        ),
    ] {
        suggests_nothing(&format!("{src}\nfn main() {{}}"), Code::UnknownType, pos);
    }
    // A second alias of a name is the alias itself: E0034 stays, and the name is no candidate.
    let src = "type Box = i64\ntype Box = Bax\nfn main() {}";
    let ds = diags(src);
    let d = ds
        .iter()
        .find(|d| d.code() == Code::UnknownType)
        .expect("the unknown name should be reported");
    assert_eq!(at(src, d.span()), (2, 12), "{ds:?}");
    assert!(d.fixes().is_empty(), "{d:?}");
}

/// GIVEN an unknown name in the body of an alias that is in a cycle
/// WHEN the checker walks the aliases that reach the body
/// THEN the walk ends, and the checker reports the cycle and the unknown name
#[test]
fn the_walk_of_an_alias_cycle_should_end() {
    let src = "struct Foo<A, B> {}\ntype Aa = Foo<Bb, Ac>\ntype Bb = Aa\nfn main() {}";
    let codes: Vec<Code> = diags(src).iter().map(Diagnostic::code).collect();
    assert_eq!(codes, [Code::AliasCycle, Code::UnknownType]);
}

/// GIVEN an unknown name where an alias makes no cycle, in an alias body or elsewhere
/// WHEN the checker reports E0030
/// THEN it suggests the alias, as it did
#[test]
fn an_unknown_type_should_keep_each_suggestion_that_makes_no_cycle() {
    for (src, pos, candidate) in [
        ("type Bax2 = i64\ntype Box = Bax", (2, 12, "Bax"), "Bax2"),
        ("type Box = Bax\ntype Bax2 = i64", (1, 12, "Bax"), "Bax2"),
        ("type Box = i64\ntype Aa = Bax", (2, 11, "Bax"), "Box"),
        (
            "struct Foo<A, B> {}\ntype Box = i64\ntype Aa = Foo<Box, Bax>",
            (3, 20, "Bax"),
            "Box",
        ),
        ("type Box = i64\nfn f(x: Bax) {}", (2, 9, "Bax"), "Box"),
        (
            "type Box = i64\nstruct C {\n    x: Bax\n}",
            (3, 8, "Bax"),
            "Box",
        ),
        ("struct Box {\n    x: Bax\n}", (2, 8, "Bax"), "Box"),
        (
            "interface Bax2 {}\ntype Box = any Bax",
            (2, 16, "Bax"),
            "Bax2",
        ),
    ] {
        suggests(
            &format!("{src}\nfn main() {{}}"),
            Code::UnknownType,
            pos,
            candidate,
        );
    }
    // The alias that fails resolves, and the function after it still gets its suggestion.
    let src = "type Box = Bax\nfn f(x: Bax) {}\nfn main() {}";
    let ds = diags(src);
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert!(fixes(src, &ds[0]).is_empty(), "{ds:?}");
    assert_eq!(
        fixes(src, &ds[1]),
        [(false, vec![(2, 9, "Bax", "Box".to_owned())])]
    );
}

/// Each failed bound of one alias rescanned all its users. So the sizes 1, 2 and 3 already show
/// the defect (1, 4 and 9 steps). The sizes 20, 40 and 60 are 20 times larger.
#[test]
fn an_alias_with_n_failed_bounds_and_n_users_should_cost_linear_work() {
    let steps = |n: usize| {
        let params = (0..n)
            .map(|i| format!("T{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let args = vec!["C<i64>"; n].join(", ");
        let mut users = String::new();
        for i in 0..n {
            writeln!(users, "type N{i} = M").expect("writing to a string should succeed");
        }
        let src = format!(
            "interface I {{}}\nstruct C<T: I> {{}}\nstruct Pack<{params}> {{}}\ntype M = Pack<{args}>\n{users}fn main() {{}}"
        );
        ALIAS_USER_STEPS.set(0);
        let ds = diags(&src);
        assert_eq!(ds.len(), n, "one E0154 for each failed bound");
        ALIAS_USER_STEPS.get()
    };
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// The program of a row of the #656 tables: the chain `B1` to `B15`, an enum `Two` and `type
/// EA<T> = Two<B15<T>, i64>`, eight signatures that fill the memo, `fn s` and `fn t`, and
/// `fn h(e: Two<B15<i64>, i64>)` with `stmt` as its first line (line 37). `after` follows `h`.
fn limit_program(stmt: &str, after: &str) -> String {
    let two = "enum Two<A, B> {\n    V(A)\n    W(B)\n    X\n}\ntype EA<T> = Two<B15<T>, i64>\n";
    full_memo(
        &format!("{PAIR}{}{two}", branching(15)),
        &format!(
            "fn s(e: i64) -> string {{ return \"a\" }}\nfn t(e: Two<B15<i64>, i64>) -> string {{ return \"a\" }}\nfn h(e: Two<B15<i64>, i64>) {{\n{stmt}\n}}\n{after}fn main() {{}}\n"
        ),
    )
}

/// `limit_program`, as the rows of `error_rows`.
fn limit_rows(rows: &[(&'static str, &str, &str, Vec<Wanted>)]) -> Vec<ErrorRow<'static>> {
    rows.iter()
        .map(|(name, stmt, after, wanted)| (*name, limit_program(stmt, after), wanted.clone()))
        .collect()
}

/// What follows `h` in the rows of the #656 tables that need an alias `Small` or a generic `id`.
const AFTER: &str = "type Small = i64\nfn id<T>(v: T) -> T { v }\n";

/// Checks each row once. Its errors are the wanted ones, and it gives one E0162. The span of that
/// E0162 covers the written `EA` of the use that passed the limit, not a written type before it.
/// The report shows the source text of its span as the type.
fn assert_limit_names_the_alias(rows: &[ErrorRow<'_>]) {
    let mut red = Vec::new();
    for (name, src, wanted) in rows {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let found = errors(src, &ds);
        let texts: Vec<_> = (ds.iter())
            .filter(|d| d.code() == Code::AliasTooLarge)
            .map(|d| &src[d.span().range()])
            .collect();
        if found != *wanted {
            red.push(format!("row `{name}`: found {found:?}, wanted {wanted:?}"));
        }
        if texts != ["EA"] {
            red.push(format!("row `{name}`: found {texts:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// GIVEN the same program, and a `+` with a `string` under an expected `u8` or `f64`
/// AND a written type, a type argument or a block with a written type before the use of `EA`
///   that passes the limit
/// WHEN the program is checked
/// THEN the limit (E0162) names `EA` and stands at that use, once, and the errors of the written
///   types stay
#[test]
fn a_plus_that_is_checked_again_should_report_the_limit_at_the_use_of_the_alias() {
    let rows = limit_rows(&[
        (
            "a block with a written type on the right",
            "let y: f64 = \"b\" + { let q: string = s(EA.W(1)); q }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 40))],
        ),
        (
            "a type argument on the right",
            "let y: f64 = \"b\" + id<string>(s(EA.W(1)))",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 33))],
        ),
        (
            "a written type before the use, as a string",
            "let y: f64 = \"b\" + { let q: string = \"c\"; s(EA.W(1)) }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 45))],
        ),
        (
            "a written type on the left",
            "let y: f64 = { let q: string = \"c\"; \"b\" } + s(EA.W(1))",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 47))],
        ),
        (
            "a written alias type before the use",
            "let y: f64 = \"b\" + { let x: Small = 1; s(EA.W(1)) }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 42))],
        ),
        (
            "a type argument in a chain of additions",
            "let y: f64 = \"b\" + id<i64>(1).to_string() + s(EA.W(1))",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 47))],
        ),
        (
            "an error of a written type inside the block",
            "let y: f64 = \"b\" + { let x: f64 = \"c\" + s(EA.W(1)); let n: i64 = 1; \"d\" }",
            AFTER,
            vec![
                (Code::Mismatch, (37, 14)),
                (Code::Mismatch, (37, 35)),
                (Code::AliasTooLarge, (37, 43)),
            ],
        ),
        (
            "a written type in the block that holds the use",
            "let y: f64 = \"b\" + { let x: string = \"c\" + s(EA.W(1)); \"d\" }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 46))],
        ),
        (
            "a block with a written type on the left and the use on the right",
            "let y: f64 = { let a: string = \"c\"; a } + { let q: string = s(EA.W(1)); q }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 63))],
        ),
        (
            "a compound assignment",
            "let mut z = 1.0\nz += { let q: string = \"c\"; q } + s(EA.W(1))\nprint(z)",
            AFTER,
            vec![(Code::Mismatch, (38, 6)), (Code::AliasTooLarge, (38, 37))],
        ),
        (
            "an alias with a type argument as the written type",
            "let y: f64 = \"b\" + { let q: EA<i64> = EA.X; \"d\" }",
            AFTER,
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 39))],
        ),
    ]);
    assert_limit_names_the_alias(&rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table test keeps failing-at-base and must-pass rows together"
)]
fn an_associated_type_alias_in_a_struct_field_should_normalize_after_conformances() {
    const SEQ_INTS: &str = "interface Seq {\n    type Part\n    fn head(self) -> Self.Part\n}\nstruct Ints: Seq {\n    type Part = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\ntype Elem<T> = T.Part\n";

    // Must-pass rows that hold before and after the fix.
    for (row, src, expected) in [
        (
            "real type mismatch on struct field alias, unchanged",
            format!(
                "{SEQ_INTS}struct Holder {{\n    x: Elem<Ints>\n}}\nfn main() {{\n    let _h = Holder(x: \"bad\")\n}}"
            ),
            vec![(Code::Mismatch, (15, 24))],
        ),
        (
            "cyclic associated type in struct field alias, unchanged",
            "interface Seq {\n    type Part\n}\nstruct Loop: Seq {\n    type Part = Elem<Loop>\n}\ntype Elem<T> = T.Part\nstruct Holder {\n    x: Elem<Loop>\n}\nfn main() {}"
                .to_string(),
            vec![(Code::UnknownType, (5, 17))],
        ),
        (
            "non-conforming argument in struct field alias, unchanged",
            format!("{SEQ_INTS}struct Holder {{\n    x: Elem<string>\n}}\nfn main() {{}}"),
            vec![(Code::NotConform, (12, 8))],
        ),
        (
            "generic struct with associated type alias fields, unchanged",
            format!(
                "{SEQ_INTS}struct Pair<T: Seq> {{\n    a: Elem<T>\n    b: Elem<Ints>\n}}\nfn main() {{}}"
            ),
            vec![],
        ),
    ] {
        codes_row(row, &src, &expected);
    }

    // Every row below fails before `normalize_declarations` walks `self.structs`.
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "constructed and read",
            format!(
                "{SEQ_INTS}struct Holder {{\n    x: Elem<Ints>\n}}\nfn main() {{\n    let h = Holder(x: 42)\n    print(h.x + 1)\n}}"
            ),
            vec![],
        ),
        (
            "field written",
            format!(
                "{SEQ_INTS}struct Holder {{\n    x: Elem<Ints>\n}}\nfn main() {{\n    let mut h = Holder(x: 1)\n    h.x = 42\n    print(h.x)\n}}"
            ),
            vec![],
        ),
        (
            "nested fields",
            format!(
                "{SEQ_INTS}struct Nested {{\n    xs: [Elem<Ints>]\n    opt: Elem<Ints>?\n}}\nfn main() {{\n    let n = Nested(xs: [1, 2], opt: 3)\n    print(n.xs[0] + (n.opt ?? 0))\n}}"
            ),
            vec![],
        ),
        (
            "generated Eq and Display",
            format!(
                "{SEQ_INTS}struct Holder: Eq {{\n    x: Elem<Ints>\n}}\nfn main() {{\n    let a = Holder(x: 42)\n    let b = Holder(x: 42)\n    print(a == b)\n    print(a)\n}}"
            ),
            vec![],
        ),
        (
            "extend reader, writer, Eq and Ord",
            format!(
                "{SEQ_INTS}struct Holder {{\n    x: Elem<Ints>\n}}\nextend Holder {{\n    fn read(self) -> i64 {{ self.x }}\n    fn set(mut self, n: i64) {{ self.x = n }}\n}}\nextend Holder: Eq {{\n    fn eq(self, other: Self) -> bool {{ self.x == other.x }}\n}}\nextend Holder: Ord {{\n    fn less(self, other: Self) -> bool {{ self.x < other.x }}\n}}\nfn main() {{\n    let mut h = Holder(x: 1)\n    h.set(2)\n    let other = Holder(x: 3)\n    print(h.read())\n    print(h == other)\n    print(h < other)\n}}"
            ),
            vec![],
        ),
        (
            "chained alias and nested struct",
            format!(
                "{SEQ_INTS}type Elem2<T> = Elem<T>\nstruct Inner {{\n    x: Elem2<Ints>\n}}\nstruct Outer {{\n    inner: Inner\n}}\nfn main() {{\n    let o = Outer(inner: Inner(x: 42))\n    print(o.inner.x + 1)\n}}"
            ),
            vec![],
        ),
        (
            "struct method returning Leaf through alias",
            "interface Seq {\n    type Part\n}\nstruct Leaf {\n    n: i64\n}\nstruct Boxed: Seq {\n    type Part = Leaf\n}\ntype Elem<T> = T.Part\nstruct Holder {\n    x: Elem<Boxed>\n    fn get(self) -> Leaf { self.x }\n}\nfn main() {\n    let h = Holder(x: Leaf(n: 7))\n    print(h.get().n)\n}"
                .to_string(),
            vec![],
        ),
        (
            "generated Eq with non-Eq Part",
            "interface Seq {\n    type Part\n}\nstruct Plain { d: any Display }\nstruct Ints: Seq {\n    type Part = Plain\n}\ntype Elem<T> = T.Part\nstruct Holder: Eq {\n    x: Elem<Ints>\n}\nfn main() {\n    let a = Holder(x: Plain(d: 1))\n    let b = Holder(x: Plain(d: 1))\n    print(a == b)\n}"
                .to_string(),
            vec![(Code::ConformanceBody, (9, 16)), (Code::NoOperator, (15, 11))],
        ),
    ] {
        let (program, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        let failed = expected
            .iter()
            .any(|(c, _)| c.severity() == Severity::Error);
        if found != expected || program.is_none() != failed {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
    }

    // Unused struct still normalizes its field type in TIR.
    let unused_src = "interface Seq {\n    type Part\n    fn head(self) -> Self.Part\n}\nstruct _Ints: Seq {\n    type Part = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\ntype Elem<T> = T.Part\nstruct _Holder {\n    x: Elem<_Ints>\n}\nfn main() {\n    print(1)\n}";
    let (program, ds) = checked(unused_src);
    if !ds.is_empty() {
        red.push(format!("row `unused struct`: unexpected {ds:?}"));
    } else if let Some(program) = program {
        let holder = program
            .structs
            .iter()
            .find(|s| s.name == "_Holder")
            .expect("TIR should keep `_Holder`");
        if holder.fields[0].ty != Type::I64 || holder.fields[0].ty.has_assoc() {
            red.push(format!(
                "row `unused struct`: field type {:?}",
                holder.fields[0].ty
            ));
        }
    } else {
        red.push("row `unused struct`: missing TIR".to_string());
    }

    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

const BOUNDED_ALIAS_JOIN_DECLS: &str = "\
interface Mark {
    fn mark(self) -> i64
}
struct M: Mark {
    v: i64
    fn mark(self) -> i64 { self.v }
}
interface Tag {
    fn tag(self) -> i64
}
interface PairBound<T> {
    fn check(self, v: T) -> bool
}
struct Pair<A, B: PairBound<A>> {
    a: A
    b: B
}
struct PVal: PairBound<i64?> {
    fn check(self, v: i64?) -> bool { true }
}
type PFixed<A> = Pair<A, PVal>
type OptP<A> = Pair<A, PVal>?

struct Box<T: Eq> {
    v: T
}
type B<T> = Box<T>
type OptB<T> = Box<T>?

struct MBox<T: Mark> {
    v: T
}
type MB<T> = MBox<T>
type OptM<T> = MBox<T>?

struct TgBox<T: Tag> {
    v: T?
}
type Tg<T> = TgBox<T>

struct EqBox<T: Eq> {
    v: T?
}
type EB<T> = EqBox<T>

struct PlainBox<T> {
    v: T
}
type WrapArr<T> = PlainBox<[T]>

enum Choice<T: Eq> {
    Keep(T)
    Empty
}
type Ch<T> = Choice<T>

interface Has {
    type Part
}
struct Wrap<T>: Has {
    v: T
    type Part = T
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Part>
type RevTwoItem<T> = Two<T.Part, T>
struct TwoEq<A: Has, B: Eq> {
    a: A?
    b: B?
}
type TwoEqItem<T> = TwoEq<T, T.Part>
struct TwoStrict<A, B> {
    a: A
    b: B?
}
type TwoStrictItem<T> = TwoStrict<T, T.Part>
struct HasInt: Has {
    v: i64
    type Part = i64
}
struct OptHas {
    v: i64
}
extend OptHas: Has {
    type Part = i64?
}
fn item_of<T: Has>(_x: T?) -> T.Part {
    panic(\"unreachable\")
}
struct TwoMark<A: Has, B: Mark> {
    a: A?
    b: B?
}
type TwoMarkItem<T> = TwoMark<T, T.Part>
enum MarkChoice<T: Mark> {
    Keep(T)
}
type MC<T> = MarkChoice<T>
interface MarkAny<T: Mark> {
    fn val(self) -> T
}
enum AnyChoice<A, B> {
    Val(A)
    Dyn(B)
}
type MAChoice<T> = AnyChoice<T, any MarkAny<T>>
type EAChoice<T> = AnyChoice<T, any EqAny<T>>

enum PE<A, B: PairBound<A>> {
    V(A, B)
    Nope
}
type PEF<A> = PE<A, PVal>

struct CheckedPair<A: Mark, B> {
    a: A
    b: B
}
type CP<A, B> = CheckedPair<A, B>

interface EqAny<T: Eq> {
    fn val(self) -> T
}
type OptEqAny<T> = (any EqAny<T>)?
interface EqAny2<T: Eq, U> {
    fn val(self) -> T
}
type EA2<T> = AnyChoice<T, any EqAny2<T, i64>>

interface Bi<A, B: Mark> {
    fn get(self) -> A
}
type BiOpen<A> = (any Bi<A, i64>)?

fn pick<T>(a: T, _b: T) -> T { a }
";

fn alias_join_local_type(src: &str, name: &str) -> String {
    let (program, ds) = checked(src);
    let found = errors(src, &ds);
    assert!(found.is_empty(), "expected clean check, got {found:?}");
    let program = program.expect("clean program should have TIR");
    for func in &program.functions {
        if let Some(local) = func.locals.iter().find(|l| l.name.as_deref() == Some(name)) {
            return program.type_name(local.ty);
        }
    }
    panic!("local `{name}` should exist in TIR");
}

#[test]
fn open_form_bounded_alias_joins_should_succeed() {
    // GIVEN bounded generic aliases with fixed or optional parameters
    // WHEN joined with concrete closed candidates in either order
    // THEN each join succeeds and infers the closed candidate type
    let mut red = Vec::new();
    for (row, body, wanted) in [
        (
            "PFixed before Pair<i64?, PVal>",
            "let x = [PFixed(a: 1, b: PVal()), Pair<i64?, PVal>(a: None, b: PVal())]",
            "[Pair<i64?, PVal>]",
        ),
        (
            "Pair<i64?, PVal> before PFixed",
            "let x = [Pair<i64?, PVal>(a: None, b: PVal()), PFixed(a: 1, b: PVal())]",
            "[Pair<i64?, PVal>]",
        ),
        (
            "OptP.Some before Some(Pair<i64?, PVal>)",
            "let x = [OptP.Some(Pair(a: 1, b: PVal())), Some(Pair<i64?, PVal>(a: None, b: PVal()))]",
            "[Pair<i64?, PVal>?]",
        ),
        (
            "Some(Pair<i64?, PVal>) before OptP.Some",
            "let x = [Some(Pair<i64?, PVal>(a: None, b: PVal())), OptP.Some(Pair(a: 1, b: PVal()))]",
            "[Pair<i64?, PVal>?]",
        ),
        (
            "open enum alias Ch.Keep widens integer literal to i64?",
            "let x = [Ch.Keep(1), Ch.Keep(None)]",
            "[Choice<i64?>]",
        ),
        (
            "PEF.V before PE<i64?, PVal>.V",
            "let x = [PEF.V(1, PVal()), PE<i64?, PVal>.V(None, PVal())]",
            "[PE<i64?, PVal>]",
        ),
        (
            "PE<i64?, PVal>.V before PEF.V",
            "let x = [PE<i64?, PVal>.V(None, PVal()), PEF.V(1, PVal())]",
            "[PE<i64?, PVal>]",
        ),
        (
            "open enum alias EA2 widens integer literal over 2-param any",
            "let x = [EA2.Val(1), EA2.Val(None)]",
            "[AnyChoice<i64?, any EqAny2<i64?, i64>>]",
        ),
        (
            "PEF.V, PEF.Nope, and PE<i64?, PVal>.V",
            "let x = [PEF.V(1, PVal()), PEF.Nope, PE<i64?, PVal>.V(None, PVal())]",
            "[PE<i64?, PVal>]",
        ),
        (
            "open any alias EAChoice widens integer literal to i64?",
            "let x = [EAChoice.Val(1), EAChoice.Val(None)]",
            "[AnyChoice<i64?, any EqAny<i64?>>]",
        ),
        (
            "open TwoItem before Two<Wrap<i64?>, i64?>",
            "let x = [TwoItem(a: Some(Wrap(v: 1)), b: Some(1)), Two<Wrap<i64?>, i64?>(a: None, b: None)]",
            "[Two<Wrap<i64?>, i64?>]",
        ),
        (
            "Two<Wrap<i64?>, i64?> before open TwoItem",
            "let x = [Two<Wrap<i64?>, i64?>(a: None, b: None), TwoItem(a: Some(Wrap(v: 1)), b: Some(1))]",
            "[Two<Wrap<i64?>, i64?>]",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted no error"));
            continue;
        }
        let ty = alias_join_local_type(&src, "x");
        if ty != wanted {
            red.push(format!("row `{row}`: type `{ty}`, wanted `{wanted}`"));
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
fn assoc_alias_joins_should_normalize_and_preserve_bounds() {
    // GIVEN associated-type aliases joined with concrete or generic `U.Part` peers
    // WHEN checked in either order
    // THEN concrete `Assoc` types normalize and generic `U.Part` joins preserve bounds
    let mut red = Vec::new();
    for (row, body, wanted) in [
        (
            "concrete TwoItem join",
            "let x = [TwoItem(a: None, b: None), TwoItem(a: Some(Wrap(v: 1)), b: None)]",
            "[Two<Wrap<i64>, i64>]",
        ),
        (
            "concrete TwoEqItem join with bounded assoc parameter",
            "let x = [TwoEqItem(a: None, b: None), TwoEqItem(a: Some(Wrap(v: \"hi\")), b: None)]",
            "[TwoEq<Wrap<string>, string>]",
        ),
        (
            "concrete TwoItem join shown with dbg",
            "let x = [TwoItem(a: None, b: None), TwoItem(a: Some(Wrap(v: 1)), b: None)]\n    let _ = dbg(x)",
            "[Two<Wrap<i64>, i64>]",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (program, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted no error"));
            continue;
        }
        let ty = alias_join_local_type(&src, "x");
        if ty != wanted {
            red.push(format!("row `{row}`: type `{ty}`, wanted `{wanted}`"));
        }
        if row == "concrete TwoItem join" {
            let mut program = program.expect("clean program should have TIR");
            let mut assoc_types = Vec::new();
            for func in &mut program.functions {
                if func.prelude {
                    continue;
                }
                func.each_type_mut(&mut |ty| {
                    if ty.has_assoc() {
                        assoc_types.push(*ty);
                    }
                });
            }
            for ty in assoc_types {
                red.push(format!(
                    "row `{row}`: unnormalized assoc type `{}`",
                    program.type_name(ty)
                ));
            }
        }
    }

    for (row, body) in [
        (
            "TwoItem before generic U.Part",
            "let x = [TwoItem(a: None, b: None), v]",
        ),
        (
            "generic U.Part before TwoItem",
            "let x = [v, TwoItem(a: None, b: None)]",
        ),
    ] {
        let src = format!(
            "{BOUNDED_ALIAS_JOIN_DECLS}fn f<U: Has>(v: Two<U, U.Part>) -> [Two<U, U.Part>] {{\n    {body}\n    x\n}}\nfn main() {{}}\n"
        );
        let (_, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted no error"));
            continue;
        }
        let ty = alias_join_local_type(&src, "x");
        if ty != "[Two<U, U.Part>]" {
            red.push(format!(
                "row `{row}`: type `{ty}`, wanted `[Two<U, U.Part>]`"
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
fn bounded_generic_alias_open_form_should_report_mismatch_and_implied_bound() {
    // GIVEN bounded generic aliases that reject invalid widening or fail an associated-type bound
    // WHEN checked in joins
    // THEN invalid widening reports E0032 (matching direct Box) and associated-type failure keeps
    //      its secondary implied-bound span on `T.Part`
    let mut red = Vec::new();
    for (row, body) in [
        (
            "MB(M) before MB(None)",
            "let _ = [MB(v: M(v: 1)), MB(v: None)]",
        ),
        (
            "MB(M) before MBox(None)",
            "let _ = [MB(v: M(v: 1)), MBox(v: None)]",
        ),
        (
            "MBox(M) before MB(None)",
            "let _ = [MBox(v: M(v: 1)), MB(v: None)]",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        let found = errors(&src, &ds);
        if found.len() != 1 || found[0].0 != Code::Mismatch {
            red.push(format!("row `{row}`: found {found:?}, wanted single E0032"));
        }
    }

    // `let _ = [TwoItem(a: Some(1), b: None)]` reports E0154 with secondary span at `T.Part`.
    let implied_src = format!(
        "{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    let _ = [TwoItem(a: Some(1), b: None)]\n}}\n"
    );
    let (_, ds) = checked(&implied_src);
    let found = errors(&implied_src, &ds);
    let alias_line = "type TwoItem<T> = Two<T, ";
    let item_start = implied_src
        .find("type TwoItem<T> = Two<T, T.Part>")
        .expect("`TwoItem` alias should exist")
        + alias_line.len();
    let want_span = Span::new(item_start, item_start + "T.Part".len());
    if found.len() != 1 || found[0].0 != Code::NotConform {
        red.push(format!(
            "row `TwoItem implied bound`: found {found:?}, wanted single E0154"
        ));
    } else if ds[0].secondary().len() != 1 || ds[0].secondary()[0].0 != want_span {
        let spans: Vec<Span> = ds[0].secondary().iter().map(|&(span, _)| span).collect();
        red.push(format!(
            "row `TwoItem implied bound`: expected secondary span {want_span:?}, got {spans:?}"
        ));
    }

    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn simple_bounded_alias_joins_should_keep_existing_behavior() {
    // GIVEN simple bounded struct, enum, optional, compound, and `any` alias joins and controls
    // WHEN each is checked
    // THEN all valid joins succeed and all error controls report their expected diagnostics
    for (row, body) in [
        (
            "struct alias in array, both orders, unchanged",
            "let _a = [B(v: Some(1)), B(v: None)]\nlet _b = [B(v: None), B(v: Some(1))]",
        ),
        (
            "struct alias in if, both orders, unchanged",
            "let c = [1].len() == 1\nlet _a = if c { B(v: Some(1)) } else { B(v: None) }\nlet _b = if c { B(v: None) } else { B(v: Some(1)) }",
        ),
        (
            "struct alias in pick, both orders, unchanged",
            "let _a = pick(B(v: Some(1)), B(v: None))\nlet _b = pick(B(v: None), B(v: Some(1)))",
        ),
        (
            "enum alias payload and unit variant, both orders, unchanged",
            "let _a = [Ch.Keep(Some(1)), Ch.Empty]\nlet _b = [Ch.Empty, Ch.Keep(Some(1))]",
        ),
        (
            "optional alias None and Some, both orders, unchanged",
            "let _a = [OptB.Some(Box(v: Some(1))), OptB.None]\nlet _b = [OptB.None, OptB.Some(Box(v: Some(1)))]",
        ),
        (
            "optional alias of bounded any EqAny, unchanged",
            "let _a: [OptEqAny<i64>] = [OptEqAny.None, None]",
        ),
        (
            "compound alias WrapArr, unchanged",
            "let _a = [WrapArr(v: [1]), WrapArr(v: [None])]",
        ),
        (
            "open Int literal in bounded alias, unchanged",
            "let _a = [B(v: Some(1))]\nlet _b = [B(v: None), B(v: Some(1))]",
        ),
        (
            "EqBox open Int and None, unchanged",
            "let _a = [EB(v: 1), EB(v: None)]",
        ),
        (
            "cross-param Pair with PVal, unchanged",
            "let _a = [Pair(a: Some(1), b: PVal()), Pair(a: None, b: PVal())]",
        ),
    ] {
        let body = body.replace('\n', "\n    ");
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
    }

    for (row, body, expected_codes) in [
        (
            "unsettled B(v: None), unchanged",
            "let _ = [B(v: None)]",
            vec![Code::CannotInfer],
        ),
        (
            "defaulted Int Tg(v: Some(1)), unchanged",
            "let _ = [Tg(v: Some(1))]",
            vec![Code::NotConform],
        ),
        (
            "OptM invalid widening, unchanged",
            "let _ = [OptM.Some(MBox(v: M(v: 1))), OptM.Some(MBox(v: None))]",
            vec![Code::Mismatch],
        ),
        (
            "partially-open BiOpen with failing closed i64, unchanged",
            "let _ = [BiOpen.None]",
            vec![Code::NotConform, Code::CannotInfer],
        ),
        (
            "failed argument inside B, unchanged",
            "let _ = [B(v: unknown_var), Box<i64?>(v: Some(1))]",
            vec![Code::BindingNotFound],
        ),
        (
            "failed argument inside OptB.Some, unchanged",
            "let _ = [OptB.Some(unknown_var), Some(Box<i64?>(v: Some(1)))]",
            vec![Code::BindingNotFound],
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds)
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        assert_eq!(got, expected_codes, "row `{row}`");
    }
}

#[test]
fn bounded_generic_alias_open_form_should_reject_enum_any_and_assoc_widening() {
    // GIVEN open-form enum, `any`, and associated-type aliases whose widening breaks a bound
    // WHEN each join or failed `OptP.Some` call is checked
    // THEN each reports the expected mismatch, bound failure, or lookup error
    for (row, body, expected_codes) in [
        (
            "labeled OptP.Some forgets open entry",
            "let _ = [OptP.Some(x: Pair(a: Some(1), b: PVal())), Some(Pair<i64?, PVal>(a: None, b: PVal()))]",
            vec![Code::LabeledArgument],
        ),
        (
            "enum alias open form rejects invalid widening",
            "let _ = [MC.Keep(M(v: 1)), MC.Keep(None)]",
            vec![Code::Mismatch],
        ),
        (
            "associated-type alias open form rejects non-conforming widening",
            "let _ = [TwoStrictItem(a: HasInt(v: 1), b: None), TwoStrict<HasInt?, i64>(a: None, b: None)]",
            vec![Code::Mismatch],
        ),
        (
            "associated-type alias with failing defaulted Int bound on Part",
            "let _ = [TwoMarkItem(a: Some(Wrap(v: 1)), b: None)]",
            vec![Code::NotConform],
        ),
        (
            "any alias open form rejects invalid widening",
            "let _ = [MAChoice.Val(M(v: 1)), MAChoice.Val(None)]",
            vec![Code::Mismatch],
        ),
        (
            "quiet alias call suppresses duplicate bound check after failed annotation",
            "let _x: CheckedPair<i64, i64> = CP(a: 1, b: if true { 1 } else { \"s\" })",
            vec![Code::NotConform, Code::Mismatch],
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds)
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        assert_eq!(got, expected_codes, "row `{row}`");
    }
}

#[test]
fn open_local_assoc_argument_should_check_against_settled_item_type() {
    // GIVEN a call to `TwoItem` with an open local `x` and a non-literal `b` argument
    // WHEN `x` later settles to `Wrap<i64>?`
    // THEN mismatched `b` reports `E0032` and `None` checks clean without panicking
    let bad_src = format!(
        "{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    let x = None\n    let p = TwoItem(a: x, b: Some(\"not an int!\"))\n    let _s: Wrap<i64>? = x\n    print(p)\n}}\n"
    );
    let (_, bad_ds) = checked(&bad_src);
    let bad_codes: Vec<Code> = errors(&bad_src, &bad_ds)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert_eq!(bad_codes, vec![Code::Mismatch]);

    let none_src = format!(
        "{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    let x = None\n    let _p = TwoItem(a: x, b: None)\n    let _s: Wrap<i64>? = x\n}}\n"
    );
    clean_row("open local with b: None", &none_src);
}

#[test]
fn optional_alias_some_should_convert_payload_in_closed_form() {
    // GIVEN `OptB.Some(Box(v: 1))` joined with `Some(Some(Box(v: 2)))` or `Some(d)` (`any Display`)
    // WHEN checked in both member orders
    // THEN each join keeps `OptB.Some` closed and converts its inner payload
    for (row, body, wanted) in [
        (
            "OptB.Some before nested Some",
            "let x = [OptB.Some(Box(v: 1)), Some(Some(Box(v: 2)))]",
            "[Box<i64>??]",
        ),
        (
            "nested Some before OptB.Some",
            "let x = [Some(Some(Box(v: 2))), OptB.Some(Box(v: 1))]",
            "[Box<i64>??]",
        ),
        (
            "OptB.Some before Some(any Display)",
            "let d: any Display = 42\n    let x = [OptB.Some(Box(v: 1)), Some(d)]",
            "[(any Display)?]",
        ),
        (
            "Some(any Display) before OptB.Some",
            "let d: any Display = 42\n    let x = [Some(d), OptB.Some(Box(v: 1))]",
            "[(any Display)?]",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
        assert_eq!(alias_join_local_type(&src, "x"), wanted, "row `{row}`");
    }
}

#[test]
fn assoc_alias_joins_and_deferred_uses_should_normalize() {
    // GIVEN `TwoItem` or `RevTwoItem` mixed with direct `Two`, later uses, or deferred operations
    // WHEN checked after the open base settles
    // THEN concrete `Assoc` types normalize across unifications, fills, formats, `??`, and prints
    for (row, body, wanted) in [
        (
            "TwoItem before direct Two in array",
            "let x = [TwoItem(a: None, b: None), Two(a: Some(HasInt(v: 1)), b: Some(9))]",
            "[Two<HasInt, i64>]",
        ),
        (
            "direct Two before TwoItem in array",
            "let x = [Two(a: Some(HasInt(v: 1)), b: Some(9)), TwoItem(a: None, b: None)]",
            "[Two<HasInt, i64>]",
        ),
        (
            "TwoItem before direct Two in if",
            "let c = [1].len() == 1\n    let x = if c { TwoItem(a: None, b: None) } else { Two(a: Some(HasInt(v: 1)), b: Some(9)) }",
            "Two<HasInt, i64>",
        ),
        (
            "direct Two before TwoItem in if",
            "let c = [1].len() == 1\n    let x = if c { Two(a: Some(HasInt(v: 1)), b: Some(9)) } else { TwoItem(a: None, b: None) }",
            "Two<HasInt, i64>",
        ),
        (
            "annotated let settles TwoItem array",
            "let a = [TwoItem(a: None, b: None)]\n    let x: [Two<HasInt, i64>] = a",
            "[Two<HasInt, i64>]",
        ),
        (
            "reassignment settles TwoItem array",
            "let mut x = [TwoItem(a: None, b: None)]\n    x = [TwoItem(a: Some(HasInt(v: 1)), b: Some(9))]",
            "[Two<HasInt, i64>]",
        ),
        (
            "push settles TwoItem array",
            "let mut x = [TwoItem(a: None, b: None)]\n    x.push(TwoItem(a: Some(HasInt(v: 1)), b: Some(3)))",
            "[Two<HasInt, i64>]",
        ),
        (
            "reversed RevTwoItem before direct Two",
            "let x = [RevTwoItem(a: None, b: None), Two(a: Some(9), b: Some(HasInt(v: 1)))]",
            "[Two<i64, HasInt>]",
        ),
        (
            "direct Two before reversed RevTwoItem",
            "let x = [Two(a: Some(9), b: Some(HasInt(v: 1))), RevTwoItem(a: None, b: None)]",
            "[Two<i64, HasInt>]",
        ),
        (
            "TwoItem before Two with open Wrap(1) in array",
            "let x = [TwoItem(a: None, b: None), Two(a: Some(Wrap(v: 1)), b: Some(9))]",
            "[Two<Wrap<i64>, i64>]",
        ),
        (
            "Two with open Wrap(1) before TwoItem in array",
            "let x = [Two(a: Some(Wrap(v: 1)), b: Some(9)), TwoItem(a: None, b: None)]",
            "[Two<Wrap<i64>, i64>]",
        ),
        (
            "TwoItem and Two with open Wrap(1) in match",
            "let c = [1].len() == 1\n    let x = match c {\n        true => TwoItem(a: None, b: None)\n        false => Two(a: Some(Wrap(v: 1)), b: Some(9))\n    }",
            "Two<Wrap<i64>, i64>",
        ),
        (
            "RevTwoItem and Two with open Wrap(1) in match",
            "let c = [1].len() == 1\n    let x = match c {\n        true => Two(a: Some(9), b: Some(Wrap(v: 1)))\n        false => RevTwoItem(a: None, b: None)\n    }",
            "Two<i64, Wrap<i64>>",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
        assert_eq!(alias_join_local_type(&src, "x"), wanted, "row `{row}`");
    }

    for (row, body) in [
        (
            "deferred format precision on settled Wrap<f64>.Part",
            "let x = Some(Wrap(v: 1.5))\n    let y = None\n    let ps = [TwoItem(a: y, b: None)]\n    if let Some(f) = ps[0].b {\n        print(\"{f:.2}\")\n    }\n    let _s = if true { x } else { y }",
        ),
        (
            "deferred array fill on settled Wrap<i64>.Part",
            "let x = Some(Wrap(v: 42))\n    let y = None\n    let ps = [TwoItem(a: y, b: None)]\n    if let Some(item) = ps[0].b {\n        let _arr = [item; 3]\n    }\n    let _s = if true { x } else { y }",
        ),
        (
            "coalesce on settled Wrap<i64>.Part",
            "let x = None\n    let ps = [TwoItem(a: x, b: None)]\n    let _s: Wrap<i64>? = x\n    print(ps[0].b ?? 7)",
        ),
        (
            "arithmetic and negation on settled Wrap<i64>.Part",
            "let x = None\n    let p = TwoItem(a: x, b: Some(7))\n    let _s: Wrap<i64>? = x\n    let n = -(p.b ?? 0)\n    print((p.b ?? 0) + n)",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
    }

    let warn_src = format!(
        "{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    let x = None\n    print(item_of(x))\n    let _s: OptHas? = x\n}}\n"
    );
    let (_, warn_ds) = checked(&warn_src);
    assert!(errors(&warn_src, &warn_ds).is_empty(), "expected no errors");
    let warn_codes: Vec<Code> = warn_ds.iter().map(Diagnostic::code).collect();
    assert_eq!(warn_codes, vec![Code::PrintsOptional]);
}

#[test]
fn dbg_and_print_of_assoc_alias_should_normalize_shown_types() {
    // GIVEN `dbg(x)` or `print(x)` on `TwoItem` before a settling annotation, where `Shown` lives
    //       only inside `Wrap<Shown>.Part`
    // WHEN unused-name analysis checks `Shown.field`
    // THEN `dbg` attaches its secondary label and `print` marks `Shown.field` read
    judge_unused();
    let decls = "\
interface Has {
    type Part
}
struct Wrap<T>: Has {
    _v: i64
    type Part = T
}
struct Two<A, B> {
    _a: A?
    _b: B?
}
type TwoItem<T> = Two<T, T.Part>
struct Shown {
    field: i64
}
";
    let dbg_src = format!(
        "{decls}fn main() {{\n    let _built_wrap = Wrap<i64>(_v: 1)\n    let _built_shown = Shown(field: 1)\n    let x = [TwoItem(_a: None, _b: None)]\n    let _ = dbg(x)\n    let _s: [Two<Wrap<Shown>, Shown>] = x\n}}\n"
    );
    let (_, dbg_ds) = checked(&dbg_src);
    assert_eq!(dbg_ds.len(), 1, "expected W0013 only, got {dbg_ds:?}");
    assert_eq!(dbg_ds[0].code(), Code::UnusedMember);
    assert_eq!(
        dbg_ds[0].secondary().len(),
        1,
        "expected `dbg` secondary label on W0013, got {dbg_ds:?}"
    );

    let print_src = format!(
        "{decls}fn main() {{\n    let _built_wrap = Wrap<i64>(_v: 1)\n    let _built_shown = Shown(field: 1)\n    let x = [TwoItem(_a: None, _b: None)]\n    print(x[0])\n    let _s: [Two<Wrap<Shown>, Shown>] = x\n}}\n"
    );
    let (_, print_ds) = checked(&print_src);
    assert!(
        print_ds.is_empty(),
        "expected `print` to mark `Shown.field` read, got {print_ds:?}"
    );
}

#[test]
fn specialized_conformance_assoc_alias_join_should_succeed() {
    // GIVEN a specialized conformance `extend Wrap<i64>: Has` and an open `TwoItem` call with `1`
    // WHEN joined with `TwoItem(a: None, b: None)`
    // THEN `Wrap<?int>.Part` stays open until `1` defaults to `i64` and settles
    //      `[Two<Wrap<i64>, i64>]`
    let src = "\
interface Has {
    type Part
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Has {
    type Part = i64
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Part>
fn main() {
    let x = [TwoItem(a: Some(Wrap(v: 1)), b: None), TwoItem(a: None, b: None)]
}
";
    clean_row("specialized Wrap<i64>: Has with TwoItem", src);
    assert_eq!(alias_join_local_type(src, "x"), "[Two<Wrap<i64>, i64>]");

    let ret_src = "\
interface Has {
    type Part
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Has {
    type Part = i64
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Part>
fn make_twos() -> [Two<Wrap<i64>, i64>] {
    let x = [TwoItem(a: Some(Wrap(v: 1)), b: None), TwoItem(a: None, b: None)]
    x
}
fn main() {
    let x = make_twos()
    print((x[0].a?.v ?? 0) + (x[0].b ?? 0))
}
";
    clean_row("specialized Wrap<i64>: Has returned from function", ret_src);
}

#[test]
fn assoc_type_parameter_operators_should_reject_invalid_uses() {
    // GIVEN a generic function taking a type parameter's associated type `x: T.Part`
    // WHEN used in unary negation or binary addition
    // THEN each invalid use reports its expected error instead of staying deferred
    let neg_src = "\
interface Has {
    type Part
}
fn bad_neg<T: Has>(x: T.Part) {
    let _ = -x
}
fn main() {}
";
    let (_, neg_ds) = checked(neg_src);
    assert!(
        !neg_ds.is_empty(),
        "negation of T.Part should report an error"
    );

    let add_src = "\
interface Has {
    type Part
}
fn bad_add<T: Has>(x: T.Part) {
    let _ = x + x
}
fn main() {}
";
    let (_, add_ds) = checked(add_src);
    assert_eq!(
        add_ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::ParamLacks],
        "addition of T.Part should report E0152, got {add_ds:?}"
    );
}

#[test]
fn open_compound_and_assoc_operators_should_report_once_and_keep_comparison_open() {
    // GIVEN an open compound local `Box<?a>` used in `+` and an open `TwoItem` element used in `<`
    // WHEN checked with and without later settlement
    // THEN `Box<?a> + Box<?a>` reports one E0032, settled `item < item` checks clean, and
    //      unsettled `item < item` reports one E0050 without defaulting to `i64`
    let add_box_src = "\
struct Box<T> {
    v: T?
}
fn main() {
    let a = Box(v: None)
    let _ = a + a
    let _ = [a, Box(v: Some(1))]
}
";
    let (_, add_ds) = checked(add_box_src);
    assert_eq!(
        add_ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::Mismatch],
        "Box<?a> + Box<?a> should report one E0032, got {add_ds:?}"
    );

    let cmp_settled_src = "\
interface Has {
    type Part
}
struct Wrap<T> {
    v: T
}
extend<T> Wrap<T>: Has {
    type Part = T
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Part>
fn main() {
    let x = None
    let ps = [TwoItem(a: x, b: None)]
    if let Some(item) = ps[0].b {
        let _cmp = item < item
    }
    let _s: Wrap<string>? = x
}
";
    clean_row("settled open assoc ordering comparison", cmp_settled_src);

    let cmp_unsettled_src = "\
interface Has {
    type Part
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Part>
fn main() {
    let x = None
    let ps = [TwoItem(a: x, b: None)]
    if let Some(item) = ps[0].b {
        let _cmp = item < item
    }
}
";
    let (_, cmp_ds) = checked(cmp_unsettled_src);
    assert_eq!(
        cmp_ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::CannotInfer],
        "unsettled open assoc ordering comparison should report only E0050, got {cmp_ds:?}"
    );
}

#[test]
fn held_assoc_argument_join_should_reject_mismatched_item_type() {
    // GIVEN join members where one `TwoItem` holds a mismatched `b: Some("hello")` while the other
    //       decides `T = Wrap<?int>`
    // WHEN checked in both array orders and in an `if`
    // THEN each form reports E0032 instead of accepting the program with a dropped placeholder
    for (row, body) in [
        (
            "held mismatched string first in array",
            "let _p = [TwoItem(a: None, b: Some(\"hello\")), TwoItem(a: Some(Wrap(v: 1)), b: None)]",
        ),
        (
            "held mismatched string second in array",
            "let _p = [TwoItem(a: Some(Wrap(v: 1)), b: None), TwoItem(a: None, b: Some(\"hello\"))]",
        ),
        (
            "held mismatched string in if",
            "let c = [1].len() == 2\n    let _p = if c { TwoItem(a: Some(Wrap(v: 1)), b: None) } else { TwoItem(a: None, b: Some(\"hello\")) }",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "row `{row}` should report E0032, got {ds:?}"
        );
    }
}

#[test]
fn open_local_assoc_argument_mismatch_should_report_e0032_without_panicking() {
    // GIVEN an open local `x` holding a `TwoItem` argument `y` that later settles to a conflicting
    //       type
    // WHEN the function finishes checking and settles held arguments
    // THEN `settle_held` reports E0032 cleanly without panicking on `self.body.state.locals`
    for (row, body) in [
        (
            "Some(y) mismatches settled i64?",
            "let x = None\n    let y = None\n    let _p = TwoItem(a: x, b: Some(y))\n    let _s: Wrap<i64>? = x\n    let _t: string = y",
        ),
        (
            "bare y mismatches settled i64?",
            "let x = None\n    let y = None\n    let _p = TwoItem(a: x, b: y)\n    let _s: Wrap<i64>? = x\n    let _t: string? = y",
        ),
        (
            "empty array y mismatches settled i64?",
            "let x = None\n    let y = []\n    let _p = TwoItem(a: x, b: Some(y))\n    let _s: Wrap<i64>? = x\n    let _t: [string] = y",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    {body}\n}}\n");
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "row `{row}` should report E0032, got {ds:?}"
        );
    }
}

#[test]
fn subst_args_should_normalize_concrete_sibling_beside_unresolved_assoc() {
    // GIVEN an interface `Has` with `type Part`, `Wrap<T>: Has { type Part = T }`, and `Bad`
    //       with no `Has` conformance
    // WHEN `subst_args` substitutes `[Wrap<i64>, Bad]` into `[A.Part, B.Part]`
    // THEN `Wrap<i64>.Part` normalizes to `i64` while `Bad.Part` stays unchanged
    let decls = "\
interface Has {
    type Part
}
struct Wrap<T> {
    v: T
}
extend<T> Wrap<T>: Has {
    type Part = T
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
        let got = c.subst_args(list, params);
        let bad_item = Type::intern(TypeKind::Assoc(params[1], has, TypeArgs::NONE, 0));
        assert_eq!(got.get(), &[Type::I64, bad_item]);
    });
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn nested_held_assoc_arguments_should_settle_outer_before_inner() {
    let base = "\
interface Source {
    type Part
}
struct Good: Source {
    type Part = i64
}
struct Pair: Source {
    type Part = bool
}
struct Str: Source {
    type Part = string
}
struct Wrap<T> {
    v: T
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
";
    let rows: [(&str, String); 6] = [
        (
            "valid nested open-local held args",
            format!(
                "{base}fn f(g: Good?, p: Pair?) {{ let mut x = None; let mut y = None; x = put({{ y = put(true); 1 }}); x = g; y = p }}\nfn main() {{}}\n"
            ),
        ),
        (
            "valid nested defaulted-int outer and open-local inner",
            format!(
                "{base}extend Wrap<i64>: Source {{\n    type Part = i64\n}}\nfn f(p: Pair?) {{ let mut y = None; let _a = [put({{ y = put(true); 1 }}), Some(Wrap(v: 1))]; y = p }}\nfn main() {{}}\n"
            ),
        ),
        (
            "valid 3-level nested held args",
            format!(
                "{base}fn f(g: Good?, p: Pair?, s: Str?) {{ let mut x = None; let mut y = None; let mut z = None; x = put({{ y = put({{ z = put(\"hi\"); true }}); 1 }}); x = g; y = p; z = s }}\nfn main() {{}}\n"
            ),
        ),
        (
            "valid nested inner-unlocks-outer open-local",
            "\
interface Source {
    type Part
}
struct Good: Source {
    type Part = i64
}
struct Pair: Source {
    type Part = Good?
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(p: Pair?) {
    let z = None
    let mut y = None
    let _a = [put({ y = put(z); 1 }), z]
    y = p
}
fn main() {}
"
            .to_string(),
        ),
        (
            "valid nested inner-unlocks-outer int wrap",
            "\
interface Source {
    type Part
}
struct Pair: Source {
    type Part = u8
}
struct Wrap<T> {
    v: T
}
extend Wrap<u8>: Source {
    type Part = i64
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(p: Pair?) {
    let n = 1
    let mut y = None
    let _a = [put({ y = put(n); 42 }), Some(Wrap(v: n))]
    y = p
}
fn main() {}
"
            .to_string(),
        ),
        (
            "valid 3-level inner-unlocks-middle-unlocks-outer",
            "\
interface Source {
    type Part
}
struct Good: Source {
    type Part = i64
}
struct Mid: Source {
    type Part = Good?
}
struct Outer: Source {
    type Part = Mid?
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(o: Outer?) {
    let a = None
    let b = None
    let mut y = None
    let mut z = None
    let _r = [put({ y = put({ z = put(b); a }); 1 }), a]
    let _m = [y, b]
    z = o
}
fn main() {}
"
            .to_string(),
        ),
    ];
    for (row, src) in rows {
        let printed = lowered(&src);
        assert!(
            !has_put_none_placeholder(&printed),
            "row `{row}` left placeholder None in TIR:\n{printed}"
        );
    }
}

fn has_put_none_placeholder(tir: &str) -> bool {
    tir.match_indices("(call put<").any(|(i, _)| {
        let bytes = tir.as_bytes();
        let mut j = i + "(call put".len();
        let mut depth = 0usize;
        while j < bytes.len() {
            match bytes[j] {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        return tir[j + 1..].starts_with(" None)");
                    }
                }
                _ => {}
            }
            j += 1;
        }
        false
    })
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_assoc_settlement_should_not_default_before_concrete_or_defaulted_unlockers() {
    let error_rows: [(&str, &str, Vec<Code>); 4] = [
        (
            "non-nested invalid argument beside ByteWrap unlocked by concrete sibling",
            "\
interface Source {
    type Part
}
struct BytePair: Source {
    type Part = u8
}
struct ByteWrap<T> {
    v: T
}
extend ByteWrap<u8>: Source {
    type Part = i64
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(p: BytePair?) {
    let n = 1
    let _a = [put(\"wrong\"), Some(ByteWrap(v: n))]
    let mut y = None
    y = put(n)
    y = p
}
fn main() {}
",
            vec![Code::Mismatch],
        ),
        (
            "2-hop int chain invalid argument beside HopA unlocked by HopB",
            "\
interface Source {
    type Part
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Part = i64
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f() {
    let n1 = 1
    let n2 = 2
    let _a = [put(\"wrong\"), Some(HopA(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
fn main() {}
",
            vec![Code::Mismatch],
        ),
        (
            "f64 unlocker via non-local Kind::Int invalid argument",
            "\
interface Source {
    type Part
}
struct FloatPair: Source {
    type Part = f64
}
struct FloatWrap<T> {
    v: T
}
extend FloatWrap<f64>: Source {
    type Part = i64
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn tie<T>(_w: [FloatWrap<T>?], v: T) -> T {
    v
}
fn f(fp: FloatPair?) {
    let mut y = None
    y = put(tie([put(\"wrong\"), Some(FloatWrap(v: 1))], 2))
    y = fp
}
fn main() {}
",
            vec![Code::Mismatch],
        ),
        (
            "reported_open unlocked by concrete sibling still checks argument",
            "\
interface Source {
    type Part
}
struct Good: Source {
    type Part = i64
}
struct Pair: Source {
    type Part = Good?
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(p: Pair?) {
    let mut x = None
    let mut y = None
    x = put(\"wrong\")
    let _ = match x {
        Some(v) => v.missing
        None => 0
    }
    y = put(x)
    y = p
}
fn main() {}
",
            vec![Code::Mismatch, Code::CannotInfer],
        ),
    ];
    for (row, src, expected) in error_rows {
        let (_, ds) = checked(src);
        let got: Vec<Code> = errors(src, &ds).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, expected, "row `{row}`");
    }

    let clean_rows: [(&str, &str, Option<&str>); 4] = [
        (
            "nested distinct Wrap<i64> vs Wrap<u8>",
            "\
interface Source {
    type Part
}
struct BytePair: Source {
    type Part = u8
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Source {
    type Part = i64
}
extend Wrap<u8>: Source {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f(p: BytePair?) {
    let n = 1
    let mut y = None
    let _a = [put({ y = put(n); n }), Some(Wrap(v: n))]
    y = p
}
fn main() {}
",
            None,
        ),
        (
            "2-hop int chain valid argument places 42 into HopA<u8>",
            "\
interface Source {
    type Part
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Part = i64
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f() {
    let n1 = 1
    let n2 = 2
    let _a = [put(42), Some(HopA(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
fn main() {}
",
            Some("(call put<HopA<u8>> 42)"),
        ),
        (
            "3-stage Pair + HopA + HopB resets to Concrete before defaulting Pair",
            "\
interface Source {
    type Part
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<u8, i64>: Source {
    type Part = i64
}
extend Pair<u8, u8>: Source {
    type Part = u8
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Part = u8
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn f() {
    let n1 = 1
    let n2 = 2
    let n3 = 3
    let _p = [put(n3), Some(Pair(a: n1, b: n3))]
    let _a = [put(n3), Some(HopA(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
fn main() {}
",
            None,
        ),
        (
            "f64 unlocker via non-local Kind::Int places 42 into FloatWrap<f64>",
            "\
interface Source {
    type Part
}
struct FloatPair: Source {
    type Part = f64
}
struct FloatWrap<T> {
    v: T
}
extend FloatWrap<f64>: Source {
    type Part = i64
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn tie<T>(_w: [FloatWrap<T>?], v: T) -> T {
    v
}
fn f(fp: FloatPair?) {
    let mut y = None
    y = put(tie([put(42), Some(FloatWrap(v: 1))], 2))
    y = fp
}
fn main() {}
",
            Some("(call put<FloatWrap<f64>> 42)"),
        ),
    ];
    for (row, src, expected_call) in clean_rows {
        let printed = lowered(src);
        assert!(
            !has_put_none_placeholder(&printed),
            "row `{row}` left placeholder None in TIR:\n{printed}"
        );
        if let Some(call) = expected_call {
            assert!(
                printed.contains(call),
                "row `{row}` missing `{call}` in TIR:\n{printed}"
            );
        }
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_reject_conflicting_later_u8_use() {
    // Regression rows that pass on `origin/main` and reject conflicting `u8` uses after `#905`.
    let rows: [(&str, &str, Code, &str); 2] = [
        (
            "non_assoc_any_boxed_int",
            "\
interface Boxed<T> {
    fn get(self) -> T
}
interface Source {
    type Part
    fn show_item(self, v: Self.Part)
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Part = any Boxed<T>
    fn show_item(self, v: any Boxed<T>) {
        print(v.get())
    }
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
    fn show_item(self, v: u8) { print(v) }
}
struct Carrier<X: Source> {
    item: X.Part?
    host: X?
}
fn put<X: Source>(v: X.Part) -> Carrier<X> {
    Carrier(item: Some(v), host: None)
}
fn main() {
    let n1 = 5
    let n2 = 1
    let a = [put(S()), Carrier(item: None, host: Some(Wrap(v: n1)))]
    let _b = [put(n1), Carrier(item: None, host: Some(HopB(v: n2)))]
    if let Some(h) = a[1].host {
        if let Some(it) = a[0].item {
            h.show_item(it)
        }
    }
}
",
            Code::NotConform,
            "S()",
        ),
        (
            "optional_any_boxed_int",
            "\
interface Boxed<T> {
    fn get(self) -> T
}
interface Source {
    type Part
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Part = (any Boxed<T>)?
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<X: Source>(_v: X.Part) -> X? {
    None
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _a = [put(S()), Some(Wrap(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
",
            Code::NotConform,
            "S()",
        ),
    ];
    let mut red = Vec::new();
    for (row, src, expected_code, expected_text) in rows {
        let (program, ds) = checked(src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        if errs.len() != 1
            || program.is_some()
            || errs[0].code() != expected_code
            || &src[errs[0].span().range()] != expected_text
            || !errs[0].secondary().is_empty()
        {
            let got: Vec<_> = errs
                .iter()
                .map(|d| (d.code(), &src[d.span().range()], d.secondary().len()))
                .collect();
            red.push(format!(
                "row `{row}`: found {got:?} (tir={}), wanted [({expected_code:?}, {expected_text:?}, 0)]",
                program.is_some()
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_preserve_pre_existing_conflicting_later_u8_rejections() {
    // Control rows that pass both before and after `#905`.
    let base = "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = i64
}
extend Clash<u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
";
    let rows: [(&str, String, Code, &str); 5] = [
        (
            "single_open_int_assoc",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [put(42), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            Code::Mismatch,
            "42",
        ),
        (
            "two_open_int_assoc",
            "\
interface Source {
    type Part: Display
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<i64, i64>: Source {
    type Part = i64
}
extend Pair<i64, u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn main() {
    let n1 = 5
    let n2 = 6
    let n3 = 1
    let _a = [put(42), Some(Pair(a: n1, b: n2))]
    let _b = [put(n2), Some(HopB(v: n3))]
}
"
            .to_string(),
            Code::Mismatch,
            "42",
        ),
        (
            "nested_open_int_assoc",
            "\
interface Inner {
    type Out: Display
}
interface Source {
    type Part: Display
}
struct Box1<T> {
    v: T
}
extend Box1<i64>: Inner {
    type Out = i64
}
extend Box1<u8>: Inner {
    type Out = string
}
struct Outer<T> {
    v: T
}
extend<T: Inner> Outer<T>: Source {
    type Part = T.Out
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _a = [put(42), Some(Outer(v: Box1(v: n1)))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
"
            .to_string(),
            Code::Mismatch,
            "42",
        ),
        (
            "closed_integer_assoc",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let _ = n1 % 2
    let n2 = 1
    let _a = [put(42), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            Code::Mismatch,
            "42",
        ),
        (
            "reversed_invalid_order",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(42), Some(Clash(v: n1))]
}}
"
            ),
            Code::Mismatch,
            "42",
        ),
    ];
    let mut red = Vec::new();
    for (row, src, expected_code, expected_text) in rows {
        let (program, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        if errs.len() != 1
            || program.is_some()
            || errs[0].code() != expected_code
            || &src[errs[0].span().range()] != expected_text
            || !errs[0].secondary().is_empty()
        {
            let got: Vec<_> = errs
                .iter()
                .map(|d| (d.code(), &src[d.span().range()], d.secondary().len()))
                .collect();
            red.push(format!(
                "row `{row}`: found {got:?} (tir={}), wanted [({expected_code:?}, {expected_text:?}, 0)]",
                program.is_some()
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_accept_chained_and_ordered_settlement() {
    let base = "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = i64
}
extend Clash<u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
";
    let clean_rows: [(&str, String); 10] = [
        (
            "reversed_valid_order",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
}}
"
            ),
        ),
        (
            "three_entry_cascade",
            format!(
                "{base}\
struct OnlyU8<T> {{
    v: T
}}
extend OnlyU8<u8>: Source {{
    type Part = u8
}}
fn main() {{
    let n1 = 5
    let n2 = 1
    let n3 = 7
    let _a = [put(n3), Some(OnlyU8(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
    let _c = [put(\"hi\"), Some(Clash(v: n3))]
}}
"
            ),
        ),
        (
            "reversed_any_boxed_u8",
            "\
interface Boxed<T> {
    fn get(self) -> T
}
interface Source {
    type Part
    fn show_item(self, v: Self.Part)
}
struct S {}
extend S: Boxed<u8> {
    fn get(self) -> u8 { 77 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Part = any Boxed<T>
    fn show_item(self, v: any Boxed<T>) {
        print(v.get())
    }
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
    fn show_item(self, v: u8) { print(v) }
}
struct Carrier<X: Source> {
    item: X.Part?
    host: X?
}
fn put<X: Source>(v: X.Part) -> Carrier<X> {
    Carrier(item: Some(v), host: None)
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _b = [put(n1), Carrier(item: None, host: Some(HopB(v: n2)))]
    let a = [put(S()), Carrier(item: None, host: Some(Wrap(v: n1)))]
    if let Some(h) = a[1].host {
        if let Some(it) = a[0].item {
            h.show_item(it)
        }
    }
}
"
            .to_string(),
        ),
        (
            "failed_default_retry_priority",
            format!(
                "{base}\
struct Pair<A, B> {{
    a: A
    b: B
}}
extend Pair<u8, i64>: Source {{
    type Part = u8
}}
fn main() {{
    let x = 1
    let y = 2
    let z = 3
    let w = 4
    let _a = [put(z), Some(Pair(a: x, b: y))]
    let _b = [put(x), Some(HopB(v: w))]
    let _c = [put(\"ok\"), Some(Clash(v: z))]
    print(z)
}}
"
            ),
        ),
        (
            "bound_mediated_retry_priority",
            format!(
                "{base}\
interface Inner {{
    type Out: Display
}}
struct Box1<A, B> {{
    a: A
    b: B
}}
extend Box1<u8, i64>: Inner {{
    type Out = u8
}}
struct Outer<T> {{
    v: T
}}
extend<T: Inner> Outer<T>: Source {{
    type Part = T.Out
}}
fn main() {{
    let x = 1
    let y = 2
    let z = 3
    let w = 4
    let _a = [put(z), Some(Outer(v: Box1(a: x, b: y)))]
    let _b = [put(x), Some(HopB(v: w))]
    let _c = [put(\"ok\"), Some(Clash(v: z))]
    print(z)
}}
"
            ),
        ),
        (
            "repeated_param_retry_priority",
            format!(
                "{base}\
struct Pair<A, B> {{
    a: A
    b: B
}}
extend<T: Display> Pair<T, T>: Source {{
    type Part = T
}}
fn main() {{
    let x: u8 = 1
    let y = 2
    let z = 3
    let w = 4
    let _a = [put(z), Some(Pair(a: x, b: y))]
    let _b = [put(y), Some(HopB(v: w))]
    let _c = [put(\"ok\"), Some(Clash(v: z))]
    print(z)
}}
"
            ),
        ),
        (
            "generic_interface_arg_retry_priority",
            "\
interface Source<T> {
    type Part: Display
}
struct Tag {}
extend Tag: Source<u8> {
    type Part = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source<i64> {
    type Part = u8
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source<i64> {
    type Part = i64
}
extend Clash<u8>: Source<i64> {
    type Part = string
}
fn put<T, S: Source<T>>(_t: T, _v: S.Part) -> S? {
    None
}
fn main() {
    let x = 1
    let z = 3
    let w = 4
    let _a = [put(x, z), Some(Tag())]
    let _b = [put(w, x), Some(Hop(v: w))]
    let _c = [put(w, \"ok\"), Some(Clash(v: z))]
    print(z)
}
"
            .to_string(),
        ),
        (
            "nested_held_inner_before_outer",
            format!(
                "{base}\
fn text<T>(_x: T) -> string {{
    \"ok\"
}}
fn main() {{
    let x = 1
    let y = 2
    let _a = [put(text([put(x), Some(HopB(v: y))])), Some(Clash(v: x))]
}}
"
            ),
        ),
        (
            "reversed_non_assoc_literal",
            format!(
                "{base}\
struct Wrap<T> {{
    v: T
}}
extend<T: Display> Wrap<T>: Source {{
    type Part = T
}}
fn main() {{
    let n1 = 5
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(42), Some(Wrap(v: n1))]
}}
"
            ),
        ),
        (
            "non_assoc_literal_beside_final_concrete_u8",
            "\
interface Source {
    type Part: Display
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Part = T
}
struct ConstU8<T> {
    v: T
}
extend ConstU8<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn main() {
    let n1 = 5
    let opt = None
    let _a = [put(42), Some(Wrap(v: n1))]
    let _b = [put(n1), opt]
    let z: i64 = 0
    let _c = [opt, Some(ConstU8(v: z))]
}
"
            .to_string(),
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in clean_rows {
        let (program, ds) = checked(&src);
        let errs = errors(&src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
        }
    }
    let waiting_rows: [(&str, String, Code, &str, &str); 2] = [
        (
            "waiting_literal_overflow_without_false_assoc_mismatch",
            format!(
                "{base}\
fn main() {{
    let n1 = 300
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
}}
"
            ),
            Code::IntegerDoesNotFit,
            "300",
            "n1",
        ),
        (
            "waiting_negation_without_false_assoc_mismatch",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let _ = -n1
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
}}
"
            ),
            Code::NegatedU8,
            "-n1",
            "n1",
        ),
    ];
    for (row, src, expected_code, primary_text, secondary_text) in waiting_rows {
        let (_, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        let secondary_texts: Vec<&str> = errs
            .first()
            .map_or_default(|d| d.secondary().iter().map(|(s, _)| &src[s.range()]).collect());
        if errs.len() != 1
            || errs[0].code() != expected_code
            || &src[errs[0].span().range()] != primary_text
            || secondary_texts != [secondary_text]
        {
            let got: Vec<_> = errs
                .iter()
                .map(|d| {
                    let sec: Vec<_> = d.secondary().iter().map(|(s, _)| &src[s.range()]).collect();
                    (d.code(), &src[d.span().range()], sec)
                })
                .collect();
            red.push(format!(
                "row `{row}`: found {got:?}, wanted [({expected_code:?}, {primary_text:?}, [{secondary_text:?}])]"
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_settle_unconstrained_roots_before_constrained() {
    let base = "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = i64
}
extend Clash<u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn text<T>(_x: T) -> string {
    \"ok\"
}
";
    let clean_rows: [(&str, String); 5] = [
        (
            "3a_astra2_order1",
            "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = string
}
extend Clash<u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn text<T>(_x: T) -> string {
    \"ok\"
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _a = [
        text([put(\"hi\"), Some(Clash(v: n1))]),
        text([put(n1), Some(HopB(v: n2))])
    ]
}
"
            .to_string(),
        ),
        (
            "3b_astra2_order2",
            "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = string
}
extend Clash<u8>: Source {
    type Part = string
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<S: Source>(v: S.Part) -> S? {
    print(v)
    None
}
fn text<T>(_x: T) -> string {
    \"ok\"
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _a = [
        text([put(n1), Some(HopB(v: n2))]),
        text([put(\"hi\"), Some(Clash(v: n1))])
    ]
}
"
            .to_string(),
        ),
        (
            "3c_swapped_clash_array_order1",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [
        text([put(\"hi\"), Some(Clash(v: n1))]),
        text([put(n1), Some(HopB(v: n2))])
    ]
}}
"
            ),
        ),
        (
            "3d_swapped_clash_array_order2",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [
        text([put(n1), Some(HopB(v: n2))]),
        text([put(\"hi\"), Some(Clash(v: n1))])
    ]
}}
"
            ),
        ),
        (
            "3j_retry_swapped",
            format!(
                "{base}\
struct Pair<A, B> {{
    a: A
    b: B
}}
extend Pair<u8, i64>: Source {{
    type Part = u8
}}
fn main() {{
    let x = 1
    let y = 2
    let z = 3
    let w = 4
    let _c = [put(\"ok\"), Some(Clash(v: z))]
    let _a = [put(z), Some(Pair(a: x, b: y))]
    let _b = [put(x), Some(HopB(v: w))]
    print(z)
}}
"
            ),
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in clean_rows {
        let (program, ds) = checked(&src);
        let errs = errors(&src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
        }
    }
    let waiting_rows: [(&str, String, Code, &str, &str); 2] = [
        (
            "3k_waiting_lit_300_swapped",
            format!(
                "{base}\
fn main() {{
    let n1 = 300
    let n2 = 1
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            Code::IntegerDoesNotFit,
            "300",
            "n1",
        ),
        (
            "3l_waiting_neg_swapped",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let _ = -n1
    let n2 = 1
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            Code::NegatedU8,
            "-n1",
            "n1",
        ),
    ];
    for (row, src, expected_code, primary_text, secondary_text) in waiting_rows {
        let (_, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        let secondary_texts: Vec<&str> = errs
            .first()
            .map_or_default(|d| d.secondary().iter().map(|(s, _)| &src[s.range()]).collect());
        if errs.len() != 1
            || errs[0].code() != expected_code
            || &src[errs[0].span().range()] != primary_text
            || secondary_texts != [secondary_text]
        {
            let got: Vec<_> = errs
                .iter()
                .map(|d| {
                    let sec: Vec<_> = d.secondary().iter().map(|(s, _)| &src[s.range()]).collect();
                    (d.code(), &src[d.span().range()], sec)
                })
                .collect();
            red.push(format!(
                "row `{row}`: found {got:?}, wanted [({expected_code:?}, {primary_text:?}, [{secondary_text:?}])]"
            ));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
    let reject_controls: [(&str, String, Code, &str); 2] = [
        (
            "3g_mutual_cycle",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [put(n2), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            Code::Mismatch,
            "n1",
        ),
        (
            "3i_any_boxed_order2",
            "\
interface Boxed<T> {
    fn get(self) -> T
}
interface Source {
    type Part
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Part = any Boxed<T>
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
fn put<X: Source>(_v: X.Part) -> X? {
    None
}
fn main() {
    let n1 = 5
    let n2 = 1
    let _b = [put(n1), Some(HopB(v: n2))]
    let _a = [put(S()), Some(Wrap(v: n1))]
}
"
            .to_string(),
            Code::NotConform,
            "S()",
        ),
    ];
    for (row, src, expected_code, expected_text) in reject_controls {
        let (program, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "row `{row}`: {errs:?}");
        assert!(program.is_none(), "row `{row}` should reject");
        assert_eq!(errs[0].code(), expected_code, "row `{row}`");
        assert_eq!(&src[errs[0].span().range()], expected_text, "row `{row}`");
        assert!(errs[0].secondary().is_empty(), "row `{row}`");
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_kahn_should_order_and_bind_with_deferred_mut_checks() {
    let any_boxed_base = "\
interface Boxed<T> {
    fn get(self) -> T
}
interface Has<U> {
    type Part
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Has<i64> {
    type Part = any Boxed<T>
}
struct GiveU8 {}
extend GiveU8: Has<i64> {
    type Part = u8
}
fn put<X: Has<i64>>(_v: X.Part) -> X? {
    None
}
fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Part) {
    c = c
}
";
    // `any Boxed<?n1>` waits for the deferred `mut` check to bind `n1` to `u8`.
    let valid_any_boxed = format!(
        "{any_boxed_base}\
struct S {{}}
extend S: Boxed<u8> {{
    fn get(self) -> u8 {{ 77 }}
}}
fn main() {{
    let mut n1 = 5
    let n2 = 1
    let _a = [put(S()), Some(Wrap(v: n1))]
    bump(GiveU8(), n2, mut n1)
}}
"
    );
    let (program, ds) = checked(&valid_any_boxed);
    assert!(
        errors(&valid_any_boxed, &ds).is_empty() && program.is_some(),
        "valid_any_boxed_with_deferred_mut should check clean: {ds:?}"
    );

    let reject_rows: [(&str, String, Code, &str); 2] = [
        (
            "unsound_any_boxed_i64_with_deferred_mut_u8",
            format!(
                "{any_boxed_base}\
struct S {{}}
extend S: Boxed<i64> {{
    fn get(self) -> i64 {{ 12345 }}
}}
fn main() {{
    let mut n1 = 5
    let n2 = 1
    let _a = [put(S()), Some(Wrap(v: n1))]
    bump(GiveU8(), n2, mut n1)
}}
"
            ),
            Code::NotConform,
            "S()",
        ),
        (
            "cycle_clash_default_i64_before_deferred_mut_u8",
            "\
interface Source {
    type Part: Display
}
interface Has<U> {
    type Part
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = i64
}
extend Clash<u8>: Source {
    type Part = string
}
struct GiveU8 {}
extend GiveU8: Has<i64> {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Part) {
    c = c
}
fn main() {
    let mut n1 = 5
    let n2 = 1
    let _a = [put(n2), Some(Clash(v: n1))]
    bump(GiveU8(), n2, mut n1)
}
"
            .to_string(),
            Code::MutArgumentType,
            "n1",
        ),
    ];
    let mut red = Vec::new();
    for (row, src, expected_code, expected_text) in reject_rows {
        let (program, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        if errs.len() != 1
            || program.is_some()
            || errs[0].code() != expected_code
            || &src[errs[0].span().range()] != expected_text
        {
            let got: Vec<_> = errs
                .iter()
                .map(|d| (d.code(), &src[d.span().range()]))
                .collect();
            red.push(format!(
                "row `{row}`: found {got:?} (tir={}), wanted [({expected_code:?}, {expected_text:?})]",
                program.is_some()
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
fn final_held_default_should_preserve_generic_param_and_bind_self_referential_int() {
    // Generic conformance `Wrap<i64, B>` defaults `k` to `i64` while keeping `y` open for `u8`.
    let generic_param_src = "\
interface I0 {
    type Out
}
struct Wrap<A, B> {
    a: A
    b: B
}
extend<B> Wrap<i64, B>: I0 {
    type Out = B
}
fn put<T: I0>(_v: T.Out) -> T? {
    None
}
fn main() {
    let k = 1
    let y = 1
    let u: u8 = 2
    let _e1 = [put(u), Some(Wrap(a: k, b: y))]
}
";
    let (program, ds) = checked(generic_param_src);
    assert!(
        errors(generic_param_src, &ds).is_empty() && program.is_some(),
        "generic_param_preserved_on_default should check clean: {ds:?}"
    );

    // Self-referential `Clash<?n1>.Part` binds `n1 = i64`, so passing `n1` to `Part = u8` fails.
    let self_ref_src = "\
interface Source {
    type Part: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = u8
}
extend Clash<u8>: Source {
    type Part = string
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn main() {
    let n1 = 5
    let _a = [put(n1), Some(Clash(v: n1))]
}
";
    let (program, ds) = checked(self_ref_src);
    let errs: Vec<&Diagnostic> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 1, "self_referential_clash: {errs:?}");
    assert!(program.is_none(), "self_referential_clash should reject");
    assert_eq!(errs[0].code(), Code::Mismatch);
    assert_eq!(&self_ref_src[errs[0].span().range()], "n1");
}

#[test]
fn final_held_default_should_accept_shared_same_pair_dag_and_exact_box_retry() {
    use std::fmt::Write as _;

    // 5_same_pair_dag_26: 26-deep shared Pair DAG checks in milliseconds via `seen_eq`.
    let mut dag = String::from(
        "interface Source {\n    type Part\n}\n\
         struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
         extend<T> Pair<T, T>: Source {\n    type Part = i64\n}\n\
         fn put<S: Source>(_v: S.Part) -> S? {\n    None\n}\n\
         fn dup<T>(x: T) -> Pair<T, T> {\n    Pair(a: x, b: x)\n}\n\
         fn main() {\n    let a0 = 1\n    let b0 = 2\n",
    );
    for i in 1..26 {
        writeln!(
            dag,
            "    let a{i} = dup(a{})\n    let b{i} = dup(b{})",
            i - 1,
            i - 1
        )
        .expect("writing to a string should not fail");
    }
    dag.push_str("    let _x = [put(42), Some(Pair(a: a25, b: b25))]\n}\n");
    let (program, ds) = checked(&dag);
    assert!(
        errors(&dag, &ds).is_empty() && program.is_some(),
        "5_same_pair_dag_26 should check clean: {ds:?}"
    );

    // Retries held target when `Box<?x>` binds to `Box<u8>` while `y` stays open.
    let retry_box = "\
interface Source {
    type Part: Display
}
struct Box<T> {
    v: T
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<Box<u8>, i64>: Source {
    type Part = u8
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Part = u8
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Part = i64
}
extend Clash<u8>: Source {
    type Part = string
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn main() {
    let x = 1
    let y = 2
    let z = 3
    let w = 4
    let _a = [put(z), Some(Pair(a: Box(v: x), b: y))]
    let _b = [put(x), Some(HopB(v: w))]
    let _c = [put(\"ok\"), Some(Clash(v: z))]
    print(z)
}
";
    let (program, ds) = checked(retry_box);
    assert!(
        errors(retry_box, &ds).is_empty() && program.is_some(),
        "6a_pair_box_u8_i64_retry should check clean: {ds:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end Sisu cases for generic witness args, assoc wakeups, and errored default-assoc targets"
)]
fn final_held_default_should_handle_generic_iface_args_assoc_witness_and_errored_default_assoc() {
    // Generic conformance with interface type arguments (`Box<T>: Into<T>`).
    let iface_args_src = "\
interface Into<U> {
    type Out
}
interface Source {
    type Part
}
struct Box<T> {
    v: T
}
extend<T> Box<T>: Into<T> {
    type Out = string
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Part = u8
}
fn put_into<U, S: Into<U>>(_u: U, _v: S.Out) -> S? {
    None
}
fn puts<S: Source>(_v: S.Part) -> S? {
    None
}
fn main() {
    let x = 1
    let y = 2
    let w = 3
    let _a = [put_into(y, \"ok\"), Some(Box(v: x))]
    let _b = [puts(x), Some(Hop(v: w))]
    let _c = [puts(y), Some(Hop(v: w))]
}
";
    let (program, ds) = checked(iface_args_src);
    assert!(
        errors(iface_args_src, &ds).is_empty() && program.is_some(),
        "generic interface-argument witness should check clean: {ds:?}"
    );

    // Outer generic conformance matches a non-param pattern against a nested unresolved assoc.
    let nested_witness_src = "\
interface Inner {
    type Out
}
interface Outer {
    type Part
}
interface Source {
    type Part
}
struct InnerBox<A, B> {
    a: A
    b: B
}
extend InnerBox<u8, u8?>: Inner {
    type Out = i64
}
struct OuterBox<A, B> {
    a: A
    b: B
}
extend<U> OuterBox<i64, U>: Outer {
    type Part = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Part = u8?
}
fn mk_outer<T: Inner, Z>(_t: T, _z: Z) -> OuterBox<T.Out, Z>? {
    None
}
fn put_outer<S: Outer>(_v: S.Part) -> S? {
    None
}
fn puts<S: Source>(_v: S.Part) -> S? {
    None
}
fn main() {
    let c: u8 = 1
    let d = None
    let z = 1
    let w = 1
    let _a = [put_outer(z), mk_outer(InnerBox(a: c, b: d), z)]
    let _b = [puts(d), Some(Hop(v: w))]
}
";
    let (program, ds) = checked(nested_witness_src);
    assert!(
        errors(nested_witness_src, &ds).is_empty() && program.is_some(),
        "nested assoc witness wakeup should check clean: {ds:?}"
    );

    // Poisoned held argument with a `DefaultAssoc` target reports only the argument error.
    let errored_default_assoc_src = "\
interface Source {
    type Part
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Part = u8
}
fn put<S: Source>(_v: S.Part) -> S? {
    None
}
fn main() {
    let n = 1
    let _a = [put(missing), Some(Hop(v: n))]
}
";
    let (program, ds) = checked(errored_default_assoc_src);
    assert!(program.is_none());
    let codes: Vec<Code> = errors(errored_default_assoc_src, &ds)
        .into_iter()
        .map(|(code, _)| code)
        .collect();
    assert_eq!(codes, vec![Code::BindingNotFound]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single-rule table covers every valid associated-type alias choice shape"
)]
fn an_associated_type_alias_in_a_generic_choice_should_normalize() {
    for (row, src) in [
        (
            "generic struct choice applies alias to generic struct",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T>: Source {\n",
                "    type Part = T\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {\n",
                "    print(1)\n",
                "}\n",
            ),
        ),
        (
            "generic enum choice applies alias to generic enum",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "enum E<T>: Source {\n",
                "    type Part = T\n",
                "    One(T)\n",
                "}\n",
                "enum W<T>: Source {\n",
                "    type Part = It<E<T>>\n",
                "    One(T)\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "generic extend choice applies alias to generic struct",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> Good<T>: Source {\n",
                "    type Part = T\n",
                "}\n",
                "struct W<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "multi-hop generic choice chain and swapped two-parameter choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct A<T>: Source {\n",
                "    type Part = T\n",
                "    n: T\n",
                "}\n",
                "struct B<T>: Source {\n",
                "    type Part = It<A<T>>\n",
                "    n: T\n",
                "}\n",
                "struct C<T>: Source {\n",
                "    type Part = It<B<T>>\n",
                "    n: T\n",
                "}\n",
                "struct Pair<X, Y>: Source {\n",
                "    type Part = Y\n",
                "    x: X\n",
                "    y: Y\n",
                "}\n",
                "struct Swap<X, Y>: Source {\n",
                "    type Part = It<Pair<Y, X>>\n",
                "    x: X\n",
                "    y: Y\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "nested associated-type alias choice without extra bound on Part",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Inner<T>: Source {\n",
                "    type Part = T\n",
                "    n: T\n",
                "}\n",
                "struct Outer<T>: Source {\n",
                "    type Part = Inner<T>\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<It<Outer<T>>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "conditional conformance alias choice with satisfied bound",
            concat!(
                "interface Tag {}\n",
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T: Tag> Good<T>: Source {\n",
                "    type Part = T\n",
                "}\n",
                "struct W<T: Tag>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "concrete choice bound holds through associated-type alias",
            concat!(
                "interface Tag {}\n",
                "interface SrcA {\n",
                "    type ItemA\n",
                "}\n",
                "interface SrcB {\n",
                "    type ItemB: Tag\n",
                "}\n",
                "type ItA<T> = T.ItemA\n",
                "struct Tagged: Tag {}\n",
                "struct Good: SrcA {\n",
                "    type ItemA = Tagged\n",
                "}\n",
                "struct W: SrcB {\n",
                "    type ItemB = ItA<Good>\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "generic choice bound holds through associated-type alias",
            concat!(
                "interface Tag {}\n",
                "interface SrcA {\n",
                "    type ItemA\n",
                "}\n",
                "interface SrcB {\n",
                "    type ItemB: Tag\n",
                "}\n",
                "type ItA<T> = T.ItemA\n",
                "struct Good<T>: SrcA {\n",
                "    type ItemA = T\n",
                "    n: T\n",
                "}\n",
                "struct W<T: Tag>: SrcB {\n",
                "    type ItemB = ItA<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "enum choice bound holds through associated-type alias",
            concat!(
                "interface Tag {}\n",
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface TB {\n",
                "    type Out: Tag\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Tagged: Tag {}\n",
                "struct GT: Source {\n",
                "    type Part = Tagged\n",
                "}\n",
                "enum W: TB {\n",
                "    type Out = It<GT>\n",
                "    A\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "extend choice bound holds through associated-type alias",
            concat!(
                "interface Tag {}\n",
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface TB {\n",
                "    type Out: Tag\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Tagged: Tag {}\n",
                "struct GT: Source {\n",
                "    type Part = Tagged\n",
                "}\n",
                "struct W {}\n",
                "extend W: TB {\n",
                "    type Out = It<GT>\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
    ] {
        codes_row(row, src, &[]);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single-rule table covers non-growing and growing alias choices"
)]
fn an_associated_type_alias_choice_should_preserve_growth_and_cycle_checks() {
    for (row, src, expected) in [
        (
            "non-growing wrapped alias choice stays clean",
            concat!(
                "interface Source {\n",
                "    type Part: Source\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Box<T>: Source {\n",
                "    type Part = Box<T>\n",
                "    v: T\n",
                "}\n",
                "struct Good<T: Source>: Source {\n",
                "    type Part = T\n",
                "    v: T\n",
                "}\n",
                "struct W<T: Source>: Source {\n",
                "    type Part = Box<It<Good<T>>>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T.Part>]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![],
        ),
        (
            "array-wrapped alias choice stays clean",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T>: Source {\n",
                "    type Part = T\n",
                "    v: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = [It<Good<T>>]\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T>]\n",
                "    y: [T.Part]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![],
        ),
        (
            "growing alias choice reports instantiation cycle",
            // `Grow` conforms to `Helper` instead of `Source`, so E0140 fires only after `W`'s
            // choice normalizes.
            concat!(
                "interface Helper {\n",
                "    type Elem\n",
                "}\n",
                "interface Source {\n",
                "    type Part: Source\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Box<T>: Source {\n",
                "    type Part = Box<T>\n",
                "    v: T\n",
                "}\n",
                "struct Grow<T>: Helper {\n",
                "    type Elem = Box<Box<T>>\n",
                "    v: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Grow<T>>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T.Part>]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::InstantiationCycle, (21, 9))],
        ),
        (
            "unnormalizable alias choice beside growing sibling reports both errors",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Bad<T> {\n",
                "    v: T\n",
                "}\n",
                "struct Pair<A, B> {\n",
                "    a: A\n",
                "    b: B\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = Pair<It<Bad<T>>, [T]>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<W<T.Part>>]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![
                (Code::NotConform, (13, 22)),
                (Code::InstantiationCycle, (17, 9)),
            ],
        ),
        (
            "enum payload alias normalizes before instantiation cycle check",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct G<T>: Source {\n",
                "    type Part = T\n",
                "    n: T\n",
                "}\n",
                "enum E<T> {\n",
                "    A([E<It<G<[T]>>>])\n",
                "    B\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::InstantiationCycle, (10, 7))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single-rule table covers invalid, missing, duplicate, and looping alias choices"
)]
fn an_invalid_or_looping_associated_type_alias_choice_should_report_without_panicking() {
    for (row, src, expected) in [
        (
            "conditional conformance alias choice missing bound",
            concat!(
                "interface Tag {}\n",
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T: Tag> Good<T>: Source {\n",
                "    type Part = T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (13, 17))],
        ),
        (
            "non-conforming generic struct in alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Bad<T> {\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Bad<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (9, 17))],
        ),
        (
            "specialized-only generic struct in alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Spec<T> {\n",
                "    n: T\n",
                "}\n",
                "extend Spec<i64>: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Spec<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (12, 17))],
        ),
        (
            "non-nominal array argument in alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T>: Source {\n",
                "    type Part = It<[T]>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (6, 17))],
        ),
        (
            "non-nominal optional argument in alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T>: Source {\n",
                "    type Part = It<T?>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (6, 17))],
        ),
        (
            "non-nominal function argument in alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T>: Source {\n",
                "    type Part = It<((T) -> T)>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (6, 17))],
        ),
        (
            "generic alias choice referencing struct with missing Part",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T>: Source {\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::ConformanceBody, (5, 17))],
        ),
        (
            "duplicate conformance carrying generic alias choice",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good<T>: Source {\n",
                "    type Part = T\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Part = It<Good<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::ConformsTwice, (13, 17))],
        ),
        (
            "generic choice self-loop in struct",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T>: Source {\n",
                "    type Part = It<W<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (6, 17))],
        ),
        (
            "generic choice self-loop in extend block",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Part = It<W<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (9, 17))],
        ),
        (
            "generic choice mutual loop between two structs",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct A<T>: Source {\n",
                "    type Part = It<B<T>>\n",
                "    n: T\n",
                "}\n",
                "struct B<T>: Source {\n",
                "    type Part = It<A<T>>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (6, 17)), (Code::UnknownType, (10, 17))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
fn an_associated_type_alias_in_a_method_signature_should_meet_requirements() {
    for (row, src) in [
        (
            "method returning bare Part defined with alias",
            concat!(
                "interface Source {\n",
                "    type Elem\n",
                "}\n",
                "interface Consumer {\n",
                "    type Part\n",
                "    fn get(self) -> Self.Part\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Good: Source {\n",
                "    type Elem = i64\n",
                "}\n",
                "struct W: Consumer {\n",
                "    type Part = It<Good>\n",
                "    fn get(self) -> Part { 1 }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "method returning associated-type alias directly",
            concat!(
                "interface Source {\n",
                "    type Elem\n",
                "}\n",
                "interface Consumer {\n",
                "    type Part\n",
                "    fn get(self) -> Self.Part\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Good: Source {\n",
                "    type Elem = i64\n",
                "}\n",
                "struct W: Consumer {\n",
                "    type Part = i64\n",
                "    fn get(self) -> It<Good> { 1 }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "generic method bound using associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Runner {\n",
                "    fn run<U: Has<i64>>(self, u: U)\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct W: Runner {\n",
                "    fn run<U: Has<It<Good>>>(self, _u: U) {}\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "method parameter using associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface C {\n",
                "    fn put(self, x: i64)\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct W: C {\n",
                "    fn put(self, x: It<Good>) {\n",
                "        print(x)\n",
                "    }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
    ] {
        codes_row(row, src, &[]);
    }
}

#[test]
fn an_associated_type_alias_in_an_enum_payload_should_normalize_before_derived_eq() {
    for (row, src, expected) in [
        (
            "derived Eq on enum payload alias holding i64 stays clean",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "enum E: Eq {\n",
                "    A(It<Good>)\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![],
        ),
        (
            "derived Eq on enum payload alias holding non-Eq type reports E0152",
            concat!(
                "interface Tag {}\n",
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct NoEq {\n",
                "    t: any Tag\n",
                "}\n",
                "struct Good: Source {\n",
                "    type Part = NoEq\n",
                "}\n",
                "enum E: Eq {\n",
                "    A(It<Good>)\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::ConformanceBody, (12, 9))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single-rule table covers declaration bounds, inheritance, and pending checks"
)]
fn an_associated_type_alias_in_bounds_and_pending_checks_should_normalize() {
    for (row, src) in [
        (
            "function generic bound with associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "fn needs_i64<T: Has<i64>>(_x: T) {}\n",
                "fn f<T: Has<It<Good>>>(x: T) {\n",
                "    needs_i64(x)\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "struct generic bound with associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "fn needs_i64<T: Has<i64>>(_x: T) {}\n",
                "struct S<T: Has<It<Good>>> {\n",
                "    v: T\n",
                "    fn go(self) {\n",
                "        needs_i64(self.v)\n",
                "    }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "enum generic bound with associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "fn needs_i64<T: Has<i64>>(_x: T) {}\n",
                "enum E<T: Has<It<Good>>> {\n",
                "    One(T)\n",
                "    fn go(self) {\n",
                "        match self {\n",
                "            One(v) => needs_i64(v)\n",
                "        }\n",
                "    }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "extend generic bound with associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "fn needs_i64<T: Has<i64>>(_x: T) {}\n",
                "struct Box<T> {\n",
                "    v: T\n",
                "}\n",
                "extend<T: Has<It<Good>>> Box<T> {\n",
                "    fn go(self) {\n",
                "        needs_i64(self.v)\n",
                "    }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "interface associated type bound with associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "interface Maker {\n",
                "    type Out: Has<It<Good>>\n",
                "    fn make(self) -> Self.Out\n",
                "}\n",
                "fn needs_i64<T: Has<i64>>(_x: T) {}\n",
                "fn f<M: Maker>(m: M) {\n",
                "    needs_i64(m.make())\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "inherited conformance check on extend bound with alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Base {}\n",
                "interface Sub: Base {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct Box<T> {\n",
                "    v: T\n",
                "}\n",
                "extend<T: Has<i64>> Box<T>: Base {}\n",
                "extend<T: Has<It<Good>>> Box<T>: Sub {}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "listed inheritance check on struct bound with alias",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Base {}\n",
                "interface Sub: Base {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct Box<T: Has<It<Good>>>: Sub {\n",
                "    v: T\n",
                "}\n",
                "extend<T: Has<i64>> Box<T>: Base {}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "pending bound check on function parameter using scope bound",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct Box<T: Has<i64>> {\n",
                "    v: T\n",
                "}\n",
                "fn f<T: Has<It<Good>>>(_x: Box<T>) {}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "pending bound check on struct field using scope bound",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct Box<T: Has<i64>> {\n",
                "    v: T\n",
                "}\n",
                "struct Wrap<T: Has<It<Good>>> {\n",
                "    b: Box<T>\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "pending applied check on alias argument to bounded struct",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Tag {}\n",
                "type It<T> = T.Part\n",
                "struct Tagged: Tag {}\n",
                "struct Good: Source {\n",
                "    type Part = Tagged\n",
                "}\n",
                "struct Box<T: Tag> {\n",
                "    v: T\n",
                "}\n",
                "fn f(_x: Box<It<Good>>) {}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "pending interface argument check on alias in bound",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "interface Tag {}\n",
                "interface Uses<U: Tag> {}\n",
                "type It<T> = T.Part\n",
                "struct Tagged: Tag {}\n",
                "struct Good: Source {\n",
                "    type Part = Tagged\n",
                "}\n",
                "fn f<T: Uses<It<Good>>>(_x: T) {}\n",
                "fn main() {}\n",
            ),
        ),
    ] {
        codes_row(row, src, &[]);
    }
}

#[test]
fn concrete_associated_type_alias_choices_should_stay_unchanged() {
    for (row, src, expected) in [
        (
            "concrete mutual choice loop, unchanged",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct A: Source {\n",
                "    type Part = It<B>\n",
                "}\n",
                "struct B: Source {\n",
                "    type Part = It<A>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (6, 17)), (Code::UnknownType, (9, 17))],
        ),
        (
            "generic choice naming concrete alias, unchanged",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Good: Source {\n",
                "    type Part = i64\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Part = It<Good>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
fn non_conforming_associated_type_alias_fields_should_stay_unchanged() {
    for (row, src, expected) in [
        (
            "non-conforming struct in field alias, unchanged",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct Bad<T> {\n",
                "    n: T\n",
                "}\n",
                "struct W<T> {\n",
                "    x: It<Bad<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (9, 8))],
        ),
        (
            "non-conforming array in field alias, unchanged",
            concat!(
                "interface Source {\n",
                "    type Part\n",
                "}\n",
                "type It<T> = T.Part\n",
                "struct W<T> {\n",
                "    x: It<[T]>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (6, 8))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single scaling test checks all normalization shapes on one step counter"
)]
fn normalize_declarations_should_scale_near_linearly_across_choices_and_dags() {
    use std::fmt::Write;

    let measure = |src: &str| {
        conformance::NORMALIZED.set(0);
        let (_, ds) = checked(src);
        assert!(ds.is_empty(), "unexpected diagnostics: {ds:?}");
        conformance::NORMALIZED.get()
    };

    let shared_tree_src = |n: usize, generic: bool| {
        let mut src = String::from(
            "interface Source {\n    type Part\n}\ntype It<T> = T.Part\nstruct Good: Source {\n    type Part = i64\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "struct T{i} {{}}");
        }
        let mut level = Vec::with_capacity(n);
        for i in 0..n {
            let _ = writeln!(src, "type L{i} = Pair<T{i}, It<Good>>");
            level.push(format!("L{i}"));
        }
        let mut next_id = 0usize;
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            for pair in level.chunks(2) {
                if let [left, right] = pair {
                    let name = format!("N{next_id}");
                    next_id += 1;
                    let _ = writeln!(src, "type {name} = Pair<{left}, {right}>");
                    next.push(name);
                } else {
                    next.push(pair[0].clone());
                }
            }
            level = next;
        }
        let root = &level[0];
        for i in 0..n {
            if generic {
                let _ = writeln!(
                    src,
                    "struct W{i}<U>: Source {{\n    type Part = Pair<U, Pair<T{i}, {root}>>\n    u: U\n}}"
                );
            } else {
                let _ = writeln!(
                    src,
                    "struct W{i}: Source {{\n    type Part = Pair<T{i}, {root}>\n}}"
                );
            }
        }
        src.push_str("fn main() {}\n");
        src
    };

    // Base 16 checks 16..256 (~16x the smallest size `n = 1` that runs the loop).
    assert_near_linear_for_at("wide distinct", 16, |n| {
        let mut src = String::from("interface Source {\n    type Part\n}\ntype It<T> = T.Part\n");
        for i in 0..n {
            let _ = writeln!(
                src,
                "struct Good{i}<T>: Source {{\n    type Part = T\n    n: T\n}}"
            );
            let _ = writeln!(
                src,
                "struct W{i}<T>: Source {{\n    type Part = It<Good{i}<T>>\n    n: T\n}}"
            );
        }
        src.push_str("fn main() {}\n");
        measure(&src)
    });

    // Identical interned types hit the snapshot cache, so steps stay constant from 16 to 64.
    let repeated = |n: usize| {
        let mut src = String::from(
            "interface Source {\n    type Part\n}\ntype It<T> = T.Part\nstruct Good<T>: Source {\n    type Part = T\n    n: T\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(
                src,
                "struct W{i}<T>: Source {{\n    type Part = It<Good<T>>\n    n: T\n}}"
            );
        }
        src.push_str("fn main() {}\n");
        measure(&src)
    };
    assert_eq!(repeated(64), repeated(16));

    // Base 8 checks 8..128 (well under `MAX_DEPTH = 256`; exponential without `Normalizer.memo`).
    assert_near_linear_for_at("concrete dag", 8, |depth| {
        let mut src = String::from(
            "interface Source {\n    type Part\n}\ntype It<T> = T.Part\nstruct Good: Source {\n    type Part = i64\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\ntype D0 = It<Good>\n",
        );
        for k in 0..depth {
            let _ = writeln!(src, "type D{} = Pair<D{k}, D{k}>", k + 1);
        }
        let _ = writeln!(
            src,
            "struct W: Source {{\n    type Part = D{depth}\n}}\nfn main() {{}}"
        );
        measure(&src)
    });

    // Base 8 checks 8..128 (~8x..128x the 1-leaf tree; quadratic without shared `Normalizer.memo`).
    assert_near_linear_for_at("multi-root concrete shared tree: ", 8, |n| {
        measure(&shared_tree_src(n, false))
    });

    // Base 8 checks 8..128 (~8x..128x the 1-leaf tree; quadratic without shared `Normalizer.memo`).
    assert_near_linear_for_at("multi-root generic shared tree: ", 8, |n| {
        measure(&shared_tree_src(n, true))
    });

    // Base 8 checks 8..128 (well under `MAX_DEPTH = 256`; quadratic without shared failure cache).
    assert_near_linear_for_at("multi-root failing shared chain: ", 8, |n| {
        let mut src = String::from(
            "interface Source {\n    type Part\n}\ntype It<T> = T.Part\nstruct Bad {}\nstruct Box<T> {\n    v: T\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "struct T{i} {{}}");
        }
        src.push_str("type C0 = It<Bad>\n");
        for k in 0..n {
            let _ = writeln!(src, "type C{} = Box<C{k}>", k + 1);
        }
        for i in 0..n {
            let _ = writeln!(
                src,
                "struct W{i}: Source {{\n    type Part = Pair<T{i}, C{n}>\n}}"
            );
        }
        src.push_str("fn main() {}\n");
        conformance::NORMALIZED.set(0);
        let (_, ds) = checked(&src);
        assert_eq!(ds.len(), 1, "expected one E0154 diagnostic, got: {ds:?}");
        assert_eq!(ds[0].code(), Code::NotConform);
        conformance::NORMALIZED.get()
    });
}

fn choice_chain_src(len: usize, descending: bool, generic: bool) -> String {
    let mut src = String::from("interface Source {\n    type Part\n}\ntype It<T> = T.Part\n");
    let order: Box<dyn Iterator<Item = usize>> = if descending {
        Box::new((0..=len).rev())
    } else {
        Box::new(0..=len)
    };
    for i in order {
        if generic {
            if i == 0 {
                src.push_str("struct C0<T>: Source {\n    type Part = T\n    v: T\n}\n");
            } else {
                let _ = writeln!(
                    src,
                    "struct C{i}<T>: Source {{\n    type Part = It<C{}<T>>\n    v: T\n}}",
                    i - 1,
                );
            }
        } else if i == 0 {
            src.push_str("struct C0: Source {\n    type Part = i64\n}\n");
        } else {
            let _ = writeln!(
                src,
                "struct C{i}: Source {{\n    type Part = It<C{}>\n}}",
                i - 1,
            );
        }
    }
    if generic {
        let _ = writeln!(
            src,
            "fn main() {{\n    let x: It<C{len}<i64>> = 42\n    print(x)\n}}"
        );
    } else {
        let _ = writeln!(
            src,
            "fn f(x: It<C{len}>) {{\n    print(x)\n}}\nfn main() {{\n    f(1)\n}}"
        );
    }
    src
}

#[test]
fn an_associated_type_alias_choice_chain_at_the_limit_should_stay_unchanged() {
    let limit = conformance::CHOICE_DEPTH_LIMIT;
    for (row, descending, generic) in [
        ("concrete ascending at limit, unchanged", false, false),
        ("concrete descending at limit, unchanged", true, false),
        ("generic ascending at limit, unchanged", false, true),
        ("generic descending at limit, unchanged", true, true),
    ] {
        codes_row(row, &choice_chain_src(limit, descending, generic), &[]);
    }
}

#[test]
fn an_associated_type_alias_choice_chain_should_obey_choice_depth_limit_in_either_order() {
    let limit = conformance::CHOICE_DEPTH_LIMIT;
    for (kind, generic) in [("concrete", false), ("generic", true)] {
        for len in [limit + 1, 150] {
            let expected = vec![Code::UnknownType; len - limit];
            for (order, descending) in [("ascending", false), ("descending", true)] {
                let row = format!("{kind} {order} len={len}");
                let src = choice_chain_src(len, descending, generic);
                let (_, ds) = checked(&src);
                let got: Vec<_> = ds.iter().map(Diagnostic::code).collect();
                assert_eq!(got, expected, "{row}");
            }
        }
    }
}

#[test]
fn an_associated_type_alias_choice_past_the_limit_should_not_cascade_bound_errors() {
    let limit = conformance::CHOICE_DEPTH_LIMIT;
    let mut src = String::from(
        "interface Tag {}\n\
         interface Source {\n    type Part\n}\n\
         interface Bounded {\n    type Out: Tag\n}\n\
         type It<T> = T.Part\n\
         struct Bad {}\n\
         struct C0: Source {\n    type Part = Bad\n}\n",
    );
    for i in 1..=limit {
        let _ = writeln!(
            src,
            "struct C{i}: Source {{\n    type Part = It<C{}>\n}}",
            i - 1,
        );
    }
    let _ = writeln!(
        src,
        "struct W: Bounded {{\n    type Out = It<C{limit}>\n}}\nfn main() {{}}"
    );
    let (_, ds) = checked(&src);
    let got: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(got, vec![Code::UnknownType]);
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn a_closed_enum_alias_in_a_generic_function_should_build_variants() {
    let rows = [
        (
            "positional closed enum alias in generic fn",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _ok: Wrap<U> = MW<U>.One(x)
}
fn main() {}
",
        ),
        (
            "unit closed enum alias in generic fn",
            "\
enum Wrap<T> {
    One(T)
    Empty
}
type MW<T> = Wrap<T>
fn f<U>() {
    let _ok: Wrap<U> = MW<U>.Empty
}
fn main() {}
",
        ),
        (
            "labeled closed enum alias in generic fn",
            "\
enum Wrap<T> {
    Named(v: T)
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _ok: Wrap<U> = MW<U>.Named(v: x)
}
fn main() {}
",
        ),
        (
            "multi-param closed enum alias",
            "\
enum Pair<A, B> {
    Both(A, B)
}
type MP<A, B> = Pair<A, B>
fn f<U, V>(x: U, y: V) {
    let _ok: Pair<U, V> = MP<U, V>.Both(x, y)
}
fn main() {}
",
        ),
        (
            "second type param closed enum alias",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<A, B>(_x: A, y: B) {
    let _ok: Wrap<B> = MW<B>.One(y)
}
fn main() {}
",
        ),
        (
            "nested closed enum alias",
            "\
enum Wrap<T> {
    One(T)
    Empty
}
type MW<T> = Wrap<T>
type MW2<T> = MW<T>
fn f<U>(x: U) {
    let _a: Wrap<U> = MW2<U>.One(x)
    let _b: Wrap<U> = MW2<U>.Empty
}
fn main() {}
",
        ),
        (
            "associated-type closed alias",
            "\
interface Has {
    type Part
}
enum Wrap<T> {
    One(T)
    Empty
}
type MA<T> = Wrap<T.Part>
fn f<U: Has>(x: U.Part) {
    let _a: Wrap<U.Part> = MA<U>.One(x)
    let _b: Wrap<U.Part> = MA<U>.Empty
}
fn main() {}
",
        ),
        (
            "enum with associated-type payload",
            "\
interface Has {
    type Item
}
enum Wrap<T: Has> {
    One(T.Item)
    Empty
}
type MW<T> = Wrap<T>
fn f<U: Has>(x: U.Item) {
    let _a: Wrap<U> = MW<U>.One(x)
    let _b: Wrap<U> = MW<U>.Empty
}
fn main() {}
",
        ),
        (
            "bounded generic enum closed alias",
            "\
interface Tag {}
enum Tagged<T: Tag> {
    Hold(T)
    None_
}
type MT<T> = Tagged<T>
fn f<U: Tag>(x: U) {
    let _a: Tagged<U> = MT<U>.Hold(x)
    let _b: Tagged<U> = MT<U>.None_
}
fn main() {}
",
        ),
        (
            "closed enum alias inside generic call and optional wrap",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn id<T>(v: T) -> T {
    v
}
fn f<U>(x: U) {
    let _a: Wrap<U> = id(MW<U>.One(x))
    let _b: Wrap<U>? = MW<U>.One(x)
}
fn main() {}
",
        ),
        (
            "closed enum alias inside generic struct method",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
struct Box<T> {
    v: T
}
extend<A> Box<A> {
    fn m<B>(self, y: B) -> Wrap<B> {
        MW<B>.One(y)
    }
}
fn main() {}
",
        ),
        (
            "partially fixed enum alias",
            "\
enum Pair<A, B> {
    Both(A, B)
}
type WithInt<T> = Pair<i64, T>
fn f<U>(x: U) {
    let _ok: Pair<i64, U> = WithInt<U>.Both(1, x)
}
fn main() {}
",
        ),
        (
            "closed enum alias with None and empty array payloads",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>() {
    let _a: Wrap<U?> = MW<U?>.One(None)
    let _b: Wrap<[U]> = MW<[U]>.One([])
}
fn main() {}
",
        ),
    ];
    for (row, src) in rows {
        codes_row(row, src, &[]);
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn a_closed_enum_alias_in_a_generic_function_should_report_bad_arguments() {
    let rows: [(&str, &str, &[Wanted]); 7] = [
        (
            "wrong payload type on positional closed alias",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>(_x: U) {
    let _a = MW<U>.One(1)
}
fn main() {}
",
            &[(Code::Mismatch, (6, 24))],
        ),
        (
            "wrong payload type on labeled closed alias",
            "\
enum Wrap<T> {
    Named(v: T)
}
type MW<T> = Wrap<T>
fn f<U>(_x: U) {
    let _a = MW<U>.Named(v: 1)
}
fn main() {}
",
            &[(Code::Mismatch, (6, 29))],
        ),
        (
            "unwanted label on positional closed alias",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _a = MW<U>.One(v: x)
}
fn main() {}
",
            &[(Code::LabeledArgument, (6, 24))],
        ),
        (
            "variant type arguments on closed alias",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _a = MW<U>.One<U>(x)
}
fn main() {}
",
            &[(Code::TypeArguments, (6, 23))],
        ),
        (
            "mut argument on closed enum alias",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn f<U>(mut x: U) {
    let _a = MW<U>.One(mut x)
}
fn main() {}
",
            &[(Code::MutMarkerNotMut, (6, 24))],
        ),
        (
            "poisoned field type in generic enum through closed alias",
            "\
enum Bad<T> {
    One(NoSuchType, T)
}
type MB<T> = Bad<T>
fn f<U>(x: U) {
    let _a = MB<U>.One(1, x)
}
fn main() {}
",
            &[(Code::UnknownType, (2, 9))],
        ),
        (
            "downstream mismatch after failed payload preserves typed poison",
            "\
enum Wrap<T> {
    One(T)
}
type MW<T> = Wrap<T>
fn take(_w: Wrap<i64>) {}
fn f<U>(_x: U) {
    take(MW<U>.One(1))
}
fn main() {}
",
            &[(Code::Mismatch, (7, 10)), (Code::Mismatch, (7, 20))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, src, expected);
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn closed_enum_alias_neighbours_should_stay_unchanged() {
    let rows: [(&str, &str, &[Wanted]); 9] = [
        (
            "open alias of non-generic enum, unchanged",
            "\
enum Color {
    Red
}
type C<T> = Color
fn main() {
    let _c = C.Red
}
",
            &[(Code::CannotInfer, (6, 14))],
        ),
        (
            "closed alias of non-generic enum, unchanged",
            "\
enum Color {
    Red
}
type C<T> = Color
fn f<U>() {
    let _c: Color = C<U>.Red
}
fn main() {}
",
            &[],
        ),
        (
            "open alias of generic enum, unchanged",
            "\
enum Wrap<T> {
    One(T)
    Empty
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _a: Wrap<U> = MW.One(x)
    let _b: Wrap<U> = MW.Empty
}
fn main() {}
",
            &[],
        ),
        (
            "direct applied generic enum, unchanged",
            "\
enum Wrap<T> {
    One(T)
    Empty
}
fn f<U>(x: U) {
    let _a: Wrap<U> = Wrap<U>.One(x)
    let _b: Wrap<U> = Wrap<U>.Empty
}
fn main() {}
",
            &[],
        ),
        (
            "closed struct alias in generic fn, unchanged",
            "\
struct Box<T> {
    v: T
}
type MB<T> = Box<T>
fn f<U>(x: U) {
    let _a: Box<U> = MB<U>(v: x)
}
fn main() {}
",
            &[],
        ),
        (
            "closed optional alias in generic fn, unchanged",
            "\
type MO<T> = T?
fn f<U>(x: U) {
    let _a: U? = MO<U>.Some(x)
    let _b: U? = MO<U>.None
}
fn main() {}
",
            &[],
        ),
        (
            "bounded closed enum alias without bound, unchanged",
            "\
interface Tag {}
enum Tagged<T: Tag> {
    Hold(T)
    Empty
}
type MT<T> = Tagged<T>
fn f<U>(x: U) {
    let _a = MT<U>.Hold(x)
}
fn main() {}
",
            &[(Code::NotConform, (8, 14))],
        ),
        (
            "closed enum alias count form and label shape errors, unchanged",
            "\
enum Wrap<T> {
    One(T)
    Empty
    Named(v: T)
}
type MW<T> = Wrap<T>
fn f<U>(x: U) {
    let _a = MW<U>.One(x, x)
    let _b = MW<U>.Empty(1)
    let _c = MW<U>.One
    let _d = MW<U>.Named(x)
    let _e = MW<U>.Named(bad: x)
}
fn main() {}
",
            &[
                (Code::ArgumentCount, (8, 14)),
                (Code::VariantForm, (9, 25)),
                (Code::VariantForm, (10, 20)),
                (Code::ArgumentNeedsLabel, (11, 26)),
                (Code::NoMember, (12, 26)),
            ],
        ),
        (
            "concrete associated-type closed enum alias, unchanged",
            "\
interface Has {
    type Part
}
struct S: Has {
    type Part = i64
}
enum Wrap<T> {
    One(T)
    Empty
}
type IntWrap = Wrap<i64>
type MA<T> = Wrap<T.Part>
fn main() {
    let _a = IntWrap.One(1)
    let _b = MA<S>.One(42)
    let _c = MA<S>.One(\"bad\")
}
",
            &[(Code::Mismatch, (16, 24))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, src, expected);
    }
}
