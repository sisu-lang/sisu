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

/// The chain `type D1<T> = [T]` to `type Dn<T> = D(n-1)<D(n-1)<T>>`: each alias doubles the depth.
fn deepening(n: usize) -> String {
    let mut src = "type D1<T> = [T]\n".to_string();
    for k in 2..=n {
        writeln!(src, "type D{k}<T> = D{}<D{}<T>>", k - 1, k - 1)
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

/// GIVEN `type EA<T> = Missing<T>`, an alias that is `Error`, and an enum `Two`
/// WHEN a pattern qualifies a variant with `EA`
/// THEN only the declaration of `EA` reports: the alias is `Error`, not a type that needs its
///   argument
#[test]
fn an_alias_qualifier_that_is_error_should_add_no_error_in_a_pattern() {
    codes(
        "enum Two<A, B> {\n    V(A)\n    W(B)\n}\ntype EA<T> = Missing<T>\n\
         fn h(e: Two<i64, i64>) {\n    match e {\n        EA.W(n) => print(n)\n        \
         _ => {}\n    }\n}\nfn main() {}",
        &[(Code::UnknownType, (5, 14))],
    );
}

/// GIVEN `type OA<T> = Missing<T>`, an alias that is `Error`, and a class `C`
/// WHEN a pattern at a position of `C?` qualifies `Some` with `OA`
/// THEN only the declaration of `OA` reports, not the class position that takes only names
#[test]
fn an_alias_qualifier_that_is_error_should_add_no_error_at_a_class_position() {
    codes(
        "struct C {\n    x: i64\n}\ntype OA<T> = Missing<T>\nfn h(o: C?) {\n    match o {\n        \
         OA.Some(n) => {}\n        _ => {}\n    }\n}\nfn main() {}",
        &[(Code::UnknownType, (4, 14))],
    );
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

/// An alias that refers to itself, directly or through others, is one `AliasCycle` at the first
/// alias of the cycle in source order, with a secondary label at each reference that closes a
/// step.
#[test]
fn an_alias_cycle_should_be_reported_once_at_the_first_alias() {
    for (row, src, at, secondary) in [
        (
            "directly",
            "type A = [A]\nfn main() {}",
            (1, 6),
            vec![(1, 11)],
        ),
        (
            "through an optional",
            "type A = A?\nfn main() {}",
            (1, 6),
            vec![(1, 10)],
        ),
        (
            "through another alias",
            "type A = B\ntype B = [A]\nfn main() {}",
            (1, 6),
            vec![(1, 10), (2, 11)],
        ),
        (
            "through the argument of an alias",
            "type P<T> = [T]\ntype Q = P<Q>\nfn main() {}",
            (2, 6),
            vec![(2, 12)],
        ),
        (
            "from a later alias that the first uses",
            "type B = A\ntype A = [B]\nfn main() {}",
            (1, 6),
            vec![(1, 10), (2, 11)],
        ),
        (
            "twice in one body, which closes the same cycle again",
            "struct Pair<A, B> {\n    a: A\n    b: B\n}\ntype A = Pair<A, A>\nfn main() {}",
            (5, 6),
            vec![(5, 15)],
        ),
        (
            "through three aliases",
            "type A = B\ntype B = C\ntype C = [A]\nfn main() {}",
            (1, 6),
            vec![(1, 10), (2, 10), (3, 11)],
        ),
    ] {
        // The alias is named by one letter, which follows `type ` on its line.
        let name = &src.lines().nth(at.0 - 1).unwrap_or_default()[5..6];
        diagnostic_row(row, src, Code::AliasCycle, (at.0, at.1, name), &secondary);
    }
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

/// A class or an enum that holds an alias that names it breaks no cycle: it is a name, not an
/// expansion.
#[test]
fn an_alias_should_report_what_a_signature_names_wrongly() {
    for (row, src, expected) in [
        (
            "a class and an alias of one name, alias first",
            "type Grid = [i64]\nstruct Grid {}\nfn main() {}",
            vec![(Code::DefinedTwice, (2, 8))],
        ),
        (
            "a class and an alias of one name, class first",
            "struct Grid {}\ntype Grid = [i64]\nfn main() {}",
            vec![(Code::DefinedTwice, (2, 6))],
        ),
        (
            "an alias that takes the name of a built-in type",
            "type i64 = bool\nfn main() {}",
            vec![(Code::BuiltInName, (1, 6))],
        ),
        (
            "an alias used without its arguments",
            "type Pairs<T> = [[T]]\nfn f(p: Pairs) {}\nfn main() {}",
            vec![(Code::TypeArguments, (2, 9))],
        ),
        (
            "an alias that takes no arguments, used with one",
            "type Grid = [i64]\nfn f(g: Grid<i64>) {}\nfn main() {}",
            vec![(Code::TypeArguments, (2, 13))],
        ),
        (
            "an alias of an interface",
            "interface Shape {\n    fn area(self) -> f64\n}\ntype S = Shape\nfn main() {}",
            vec![(Code::InterfaceAsType, (4, 10))],
        ),
        (
            "an extend block of an alias of a built-in type",
            "type Grid = [[char?]]\nextend Grid {}\nfn main() {}",
            vec![(Code::CannotExtend, (2, 8))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

/// The alias that makes a type pass 256 levels is reported at the first written type, in source
/// order, whose type passes it: an alias does not lower the depth.
#[test]
fn an_alias_that_nests_too_deep_should_report_the_written_type() {
    for (row, src, at, written) in [
        (
            "an alias that doubles the depth, used where it is made",
            format!("{}fn f(x: D40<i64>) {{}}\nfn main() {{}}", deepening(40)),
            (10, 15),
            "D9<D9<T>>",
        ),
        (
            "an array around the deepest alias",
            format!(
                "type A1 = [i64]\n{}fn main() {{}}",
                (2..=257).fold(String::new(), |mut src, k| {
                    writeln!(src, "type A{k} = [A{}]", k - 1).expect("writing should not fail");
                    src
                })
            ),
            (257, 13),
            "[A256]",
        ),
        (
            "an alias that names the deepest one with its parameter",
            format!(
                "{}type Inner<T> = D9<T>\ntype D10<T> = D9<Inner<T>>\nfn main() {{}}",
                deepening(9)
            ),
            (11, 15),
            "D9<Inner<T>>",
        ),
    ] {
        types::start_substituting(10_000);
        diagnostic_row(row, &src, Code::NestingTooDeep, (at.0, at.1, written), &[]);
    }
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

/// A bound that names a parameter of an alias is checked at each use, on the type the use names.
#[test]
fn a_bound_in_an_alias_body_should_be_checked_at_each_use() {
    const HEAP: &str = "struct Heap<T: Ord> {\n    items: [T]\n}\n";
    let pair = format!("{PAIR}{HEAP}");
    for (row, src, expected) in [
        (
            "an alias of a bounded class, used with a type that meets it",
            format!("{HEAP}type H<T> = Heap<T>\nfn f(h: H<i64>) {{}}\nfn main() {{}}"),
            vec![],
        ),
        (
            "an alias of a bounded class, used with a type that fails it",
            format!("{HEAP}type H<T> = Heap<T>\nfn f(h: H<bool>) {{}}\nfn main() {{}}"),
            vec![(Code::NotConform, (5, 9))],
        ),
        (
            "an alias that names an alias",
            format!(
                "{HEAP}type H<T> = Heap<T>\ntype H2<T> = H<T>\nfn f(a: H2<i64>, b: H2<bool>) {{}}\nfn main() {{}}"
            ),
            vec![(Code::NotConform, (6, 21))],
        ),
        (
            "a bounded class twice in an alias body",
            format!(
                "{pair}type HH<T> = Pair<Heap<T>, Heap<T>>\nfn f(h: HH<bool>) {{}}\nfn main() {{}}"
            ),
            vec![(Code::NotConform, (9, 9))],
        ),
        (
            "a bounded class with no parameter, in the body",
            format!("{HEAP}type H0 = Heap<bool>\nfn f(a: H0, b: H0) {{}}\nfn main() {{}}"),
            vec![(Code::NotConform, (4, 16))],
        ),
        (
            "an alias of a bounded enum, used with a type that fails it",
            "enum Heap2<T: Ord> {\n    One(T)\n    Zero\n}\ntype H<T> = Heap2<T>\nfn f(h: H<bool>) {}\nfn main() {}".to_string(),
            vec![(Code::NotConform, (6, 9))],
        ),
        (
            "a constructor of an alias that fails its bound, whose value is Error",
            "struct Box<T: Ord> {\n    v: T\n}\ntype BX<T> = Box<T>\nfn main() {\n    let c: i64 = BX(v: true)\n}".to_string(),
            vec![(Code::NotConform, (6, 18))],
        ),
        (
            "a constructor of an alias whose body takes an associated type of an argument that does not conform",
            "interface Has {\n    type Item\n}\nstruct Bad {}\nstruct Box<A, B> {\n    a: A\n}\ntype Alias<T> = Box<T, T.Item>\nfn main() {\n    let _v = Alias(a: Bad())\n}".to_string(),
            vec![(Code::NotConform, (10, 14))],
        ),
        (
            "a variant of an alias whose body takes an associated type of an argument that does not conform",
            "interface Has {\n    type Item\n}\nstruct Bad {}\nenum Two<A, B> {\n    V(A)\n    W(B)\n}\ntype Alias<T> = Two<T, T.Item>\nfn main() {\n    let _v = Alias.V(Bad())\n}".to_string(),
            vec![(Code::NotConform, (11, 14))],
        ),
        (
            "a class of two parameters, whose second one is bounded",
            "struct Two<A, B: Ord> {\n    a: A\n    b: B\n}\ntype T2<X> = Two<i64, X>\nfn f(x: T2<bool>) {}\nfn main() {}".to_string(),
            vec![(Code::NotConform, (6, 9))],
        ),
        (
            "a bounded class with a parameter inside an array",
            format!("{HEAP}type HA<T> = [Heap<[T]>]\nfn f(a: HA<i64>) {{}}\nfn main() {{}}"),
            vec![(Code::NotConform, (5, 9))],
        ),
    ] {
        codes_row(row, &src, &expected);
    }
}

/// `T.Item` in an alias body names the one interface that declares `Item`, and each use checks
/// that its argument conforms to it, then gives the type that the conformance chose.
#[test]
fn an_associated_type_of_an_alias_parameter_should_name_the_one_interface_that_declares_it() {
    const ITER: &str = "interface Iter {\n    type Item\n    fn first(self) -> Item\n}\nstruct Ints: Iter {\n    type Item = i64\n    n: i64\n    fn first(self) -> Item { self.n }\n}\n";
    const OTHER: &str = "interface Keyed {\n    type Item\n}\n";
    for (row, src, expected) in [
        (
            "a use whose argument conforms, in a signature",
            format!("{ITER}type X<T> = T.Item\nfn f(x: X<Ints>) -> i64 {{ x }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "a use whose argument conforms, in a body",
            format!(
                "{ITER}type X<T> = T.Item\nfn main() {{\n    let x: X<Ints> = 1\n    print(x)\n}}"
            ),
            vec![],
        ),
        (
            "a use through a type parameter that has the bound",
            format!(
                "{ITER}type X<T> = T.Item\nfn f<S: Iter>(x: X<S>) -> S.Item {{ x }}\nfn main() {{}}"
            ),
            vec![],
        ),
        (
            "a use whose argument does not conform",
            format!("{ITER}type X<T> = T.Item\nfn f(x: X<string>) {{}}\nfn main() {{}}"),
            vec![(Code::NotConform, (11, 9))],
        ),
        (
            "a use in a body whose argument does not conform",
            format!(
                "{ITER}type X<T> = T.Item\nfn main() {{\n    let x: X<string> = 1\n    print(x)\n}}"
            ),
            vec![(Code::NotConform, (12, 12))],
        ),
        (
            "an associated type that no interface declares",
            format!("{ITER}type Y<T> = T.Itme\nfn main() {{}}"), // spellchecker:disable-line
            vec![(Code::UnknownType, (10, 15))],
        ),
        (
            "an associated type that two interfaces declare",
            format!("{ITER}{OTHER}type Z<T> = T.Item\nfn main() {{}}"),
            vec![(Code::Ambiguous, (13, 15))],
        ),
        (
            "an associated type of an associated type",
            format!("{ITER}type Y<T> = T.Item.Item\nfn main() {{}}"),
            vec![(Code::UnknownType, (10, 13))],
        ),
        (
            "an associated type that a generic interface declares",
            "interface Gen<K> {\n    type Item\n}\ntype G<T> = T.Item\nfn main() {}".to_string(),
            vec![(Code::UnknownType, (4, 15))],
        ),
    ] {
        codes_row(row, &src, &expected);
    }
}

/// A name in a value position stands for the type that the alias names: a constructor builds the
/// class, a path names its variants, a number type converts and has its members, and each reports
/// as the type it names does.
#[test]
fn an_alias_should_stand_for_its_type_in_every_value_position() {
    const POINT: &str = "struct Point {\n    x: f64\n    y: f64\n}\n";
    const EXPR: &str = "enum Expr {\n    Num(i64)\n    Neg(Expr)\n    Nil\n}\n";
    const BOX: &str = "struct Box<T> {\n    value: T\n}\n";
    const HEAP: &str = "struct Heap<T: Ord> {\n    item: T\n}\n";
    with_prelude();
    for (row, src) in [
        (
            "a constructor of an alias of a class",
            format!("{POINT}type P = Point\nfn main() {{\n    let p: Point = P(x: 1.0, y: 2.0)\n    print(p.x)\n}}"),
        ),
        (
            "a constructor of an alias of an alias of a class",
            format!("{POINT}type P = Point\ntype P2 = P\nfn main() {{\n    let p: Point = P2(x: 1.0, y: 2.0)\n    print(p.x)\n}}"),
        ),
        (
            "a variant of an alias of an enum",
            format!("{EXPR}type E = Expr\nfn main() {{\n    let e: Expr = E.Num(1)\n    let n: Expr = E.Neg(e)\n    let z: Expr = E.Nil\n    print(\"{{n == z}}\")\n}}"),
        ),
        (
            "a pattern of an alias of an enum",
            format!("{EXPR}type E = Expr\nfn f(e: Expr) -> i64 {{\n    match e {{\n        E.Num(n) => n\n        E.Neg(_) => 0\n        E.Nil => 1\n    }}\n}}\nfn g(e: Expr) -> i64 {{\n    if let E.Num(n) = e {{\n        return n\n    }}\n    0\n}}\nfn h(e: Expr) -> i64 {{\n    let mut n = 0\n    let mut cur = e\n    while let E.Neg(inner) = cur {{\n        n += 1\n        cur = inner\n    }}\n    n\n}}\nfn main() {{}}"),
        ),
        (
            "an alias of a generic class, its parameters inferred",
            format!("{BOX}type B2<T> = Box<T>\nfn main() {{\n    let b: Box<i64> = B2(value: 1)\n    let c: Box<i64> = B2<i64>(value: 1)\n    print(b.value + c.value)\n}}"),
        ),
        (
            "an alias of a generic enum, whose variant waits for the context of a call",
            "type R2<T, E> = Result<T, E>\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let r: Result<i64, string> = id(R2.Ok(1))\n    print(\"{r == r}\")\n}".to_string(),
        ),
        (
            "an alias of a generic class, whose constructor waits for the context of a call",
            "struct Holder<T> {\n    items: [T]\n}\ntype HA<T> = Holder<T>\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let h: Holder<i64> = id(HA(items: []))\n    print(h.items.len())\n}".to_string(),
        ),
        (
            "an alias of a generic class with a fixed argument",
            format!("{BOX}type B = Box<i64>\nfn main() {{\n    let b: Box<i64> = B(value: 1)\n    print(b.value)\n}}"),
        ),
        (
            "an alias that changes the order of the arguments",
            "struct Pair<A, B> {\n    a: A\n    b: B\n}\ntype Swap<A, B> = Pair<B, A>\nfn main() {\n    let p: Pair<string, i64> = Swap<i64, string>(a: \"x\", b: 1)\n    let q: Pair<string, i64> = Swap(a: \"y\", b: 2)\n    print(p.a + q.a)\n}".to_string(),
        ),
        (
            "variants of an alias of a generic enum",
            "type R<T> = Result<T, string>\ntype RI = Result<i64, string>\nfn main() {\n    let a: Result<i64, string> = R.Ok(1)\n    let b: Result<i64, string> = RI.Err(\"e\")\n    let c: Result<i64, string> = R<i64>.Ok(2)\n    print(\"{a == b}\")\n}".to_string(),
        ),
        (
            "the variants of an alias of an optional",
            "type O = i64?\nfn main() {\n    let a: i64? = O.None\n    let b: i64? = O.Some(1)\n    print(\"{a == b}\")\n}".to_string(),
        ),
        (
            "an alias of a bounded class that meets its bound",
            format!("{HEAP}type H<T> = Heap<T>\ntype H2<T> = H<T>\nfn f(a: H<i64>, b: H2<i64>) -> i64 {{ a.item + b.item }}\nfn main() {{\n    let h: Heap<i64> = H(item: 1)\n    print(f(h, h))\n}}"),
        ),
        (
            "an alias of a number type, its conversion and its constants",
            "type F = f64\nconst X: F = F(1)\nconst Y: F = F.pi\nfn main() {\n    let a: F = F(3)\n    let b: f64 = F.pi\n    print(a + b + X + Y)\n}".to_string(),
        ),
        (
            "an alias of a type through a parameter that no part names",
            format!("{BOX}type C<T> = Box<i64>\nfn main() {{\n    let c: Box<i64> = C<string>(value: 1)\n    print(c.value)\n}}"),
        ),
    ] {
        clean_row(row, &src);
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

/// The wrong constructor of an alias reports what the class or the enum reports, with the
/// arguments that the alias fixes.
#[test]
fn an_alias_should_report_what_a_value_position_names_wrongly() {
    const BOX: &str = "struct Box<T> {\n    value: T\n}\n";
    with_prelude();
    for (row, src, expected) in [
        (
            "an alias of a type with no constructor",
            "type G = [i64]\nfn main() {\n    let g = G(1)\n}".to_string(),
            vec![(Code::TypeAsValue, (3, 13))],
        ),
        (
            "an alias of an enum, which has no constructor",
            "enum Expr {\n    Nil\n}\ntype E = Expr\nfn main() {\n    let g = E(1)\n}".to_string(),
            vec![(Code::TypeAsValue, (6, 13))],
        ),
        (
            "an alias that fixes an argument, built with another",
            format!("{BOX}type B = Box<i64>\nfn main() {{\n    let b = B(value: \"x\")\n}}"),
            vec![(Code::Mismatch, (6, 22))],
        ),
        (
            "a variant of an alias that fixes an argument",
            "type R<T> = Result<T, string>\ntype RI = Result<i64, string>\nfn main() {\n    let a: R<i64> = R.Err(5)\n    let b: RI = RI.Err(5)\n}".to_string(),
            vec![(Code::Mismatch, (4, 27)), (Code::Mismatch, (5, 24))],
        ),
        (
            "a conversion to an alias of a number type that can fail",
            "type U = u8\nfn main() {\n    let n = 300\n    let x: U = U(n)\n    print(x)\n}".to_string(),
            vec![(Code::Mismatch, (4, 16))],
        ),
        (
            "a field that the alias names by the class's parameter",
            "struct Box<T> {\n    value: [T]\n}\ntype B2<T> = Box<T>\nfn main() {\n    let b = B2(value: \"x\")\n}".to_string(),
            vec![(Code::Mismatch, (6, 23))],
        ),
        (
            "a bound that the type an alias builds fails",
            "struct Heap<T: Ord> {\n    item: T\n}\ntype H<T> = Heap<T>\nfn main() {\n    let h = H(item: true)\n}".to_string(),
            vec![(Code::NotConform, (6, 13))],
        ),
    ] {
        codes_row(row, &src, &expected);
    }
}

/// The source of the diagnostic fixture `name`, which also pins the wording of its reports.
macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../../tests/diagnostics/", $name, ".sisu"))
    };
}

/// A use of an alias in a value position makes what the alias's own type makes of it: the type
/// arguments it writes are resolved, counted and checked, those it leaves out are bound by the
/// value, and the bounds that the alias's body puts on its parameters hold for what they are bound
/// to.
#[test]
fn a_value_position_should_check_the_type_that_its_alias_names() {
    for (row, src, expected) in [
        (
            "bounds nested in the body, in a constructor, a variant and an optional",
            fixture!("E0154-alias-nested"),
            vec![
                (Code::NotConform, (24, 13)),
                (Code::NotConform, (25, 13)),
                (Code::NotConform, (26, 32)),
                (Code::NotConform, (27, 13)),
                (Code::NotConform, (28, 13)),
                (Code::NotConform, (29, 34)),
                (Code::NotConform, (30, 13)),
            ],
        ),
        (
            "an annotation that failed its bound is not reported again at the variant",
            fixture!("E0154-alias-enum"),
            vec![(Code::NotConform, (9, 12)), (Code::NotConform, (10, 13))],
        ),
        (
            "an optional alias binds its parameters from the shape of its body",
            fixture!("E0032-alias-optional-shape"),
            vec![(Code::Mismatch, (4, 26)), (Code::Mismatch, (5, 20))],
        ),
        (
            "an unknown type argument, in a conversion, a qualifier and a constructor",
            fixture!("E0030-alias-argument"),
            vec![
                (Code::UnknownType, (5, 13)),
                (Code::UnknownType, (6, 13)),
                (Code::UnknownType, (7, 17)),
            ],
        ),
        (
            "too many type arguments",
            fixture!("E0137-alias-arity"),
            vec![
                (Code::TypeArguments, (4, 12)),
                (Code::TypeArguments, (5, 12)),
            ],
        ),
        (
            "type arguments for an alias that takes none, which an alias of an alias is",
            fixture!("E0137-alias-conversion"),
            vec![
                (Code::TypeArguments, (5, 12)),
                (Code::TypeArguments, (6, 12)),
            ],
        ),
        (
            "a pattern qualifier holds the arguments that the alias fixes",
            fixture!("E0032-alias-pattern"),
            vec![
                (Code::Mismatch, (19, 9)),
                (Code::Mismatch, (20, 9)),
                (Code::Mismatch, (26, 9)),
                (Code::Mismatch, (27, 9)),
                (Code::Mismatch, (33, 9)),
                (Code::Mismatch, (34, 9)),
                (Code::Mismatch, (40, 9)),
                (Code::Mismatch, (41, 9)),
                (Code::Mismatch, (47, 9)),
                (Code::Mismatch, (51, 9)),
            ],
        ),
        (
            "an alias whose parameter nothing binds",
            fixture!("E0050-alias-unused"),
            vec![(Code::CannotInfer, (4, 13)), (Code::CannotInfer, (5, 13))],
        ),
        (
            "a constant that reads a member of a value is not known",
            "const X: f64 = (1.0).pi\nfn main() {}",
            vec![(Code::ConstantNotKnown, (1, 16))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

/// What a value position leaves unbound, hides or reports twice: the limit of the whole check, a
/// local named like an alias, a parameter that nothing binds, and a bound that the annotation
/// reported already.
#[test]
fn a_value_position_should_report_each_mistake_of_its_alias_once() {
    for (row, src, expected) in [
        (
            "the type that passes the limit of the whole check, and no report after it",
            fixture!("E0162-check"),
            vec![(Code::AliasTooLarge, (38, 10))],
        ),
        (
            "a local cannot take the name of an alias of an optional type, nor an alias hide it",
            fixture!("E0116-alias-optional"),
            vec![
                (Code::EnumNamedLocal, (4, 10)),
                (Code::EnumNamedLocal, (9, 9)),
            ],
        ),
        (
            "a parameter of an alias that nothing binds, in every value position",
            fixture!("E0050-alias-value"),
            vec![
                (Code::CannotInfer, (18, 16)),
                (Code::CannotInfer, (19, 16)),
                (Code::CannotInfer, (22, 11)),
                (Code::CannotInfer, (23, 11)),
                (Code::CannotInfer, (24, 11)),
                (Code::CannotInfer, (25, 11)),
                (Code::CannotInfer, (26, 11)),
                (Code::CannotInfer, (27, 11)),
                (Code::CannotInfer, (28, 11)),
                (Code::CannotInfer, (29, 11)),
                (Code::CannotInfer, (29, 22)),
                (Code::CannotInfer, (30, 11)),
            ],
        ),
        (
            "a mistake of the member or of the arguments comes before the unbound parameter",
            fixture!("E0063-alias-member"),
            vec![
                (Code::NoMember, (11, 13)),
                (Code::NoMember, (12, 18)),
                (Code::CannotInfer, (13, 11)),
                (Code::NoMember, (14, 13)),
                (Code::UnknownVariant, (15, 14)),
                (Code::VariantForm, (16, 15)),
                (Code::ArgumentCount, (17, 11)),
                (Code::ArgumentCount, (18, 11)),
                (Code::Mismatch, (19, 13)),
            ],
        ),
        (
            "an annotation that failed its bound is not reported again at the constructor",
            fixture!("E0154-alias-annotation-once"),
            vec![
                (Code::NotConform, (8, 16)),
                (Code::NotConform, (9, 12)),
                (Code::NotConform, (10, 13)),
            ],
        ),
        (
            "a local cannot take the name of an alias of an enum",
            fixture!("E0116-alias"),
            vec![(Code::EnumNamedLocal, (9, 9))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

/// An alias of an optional type has an empty optional that every comparison with `None` takes as
/// `None` itself, and an alias of a built-in type is a built-in type in a qualifier and in a
/// constant.
#[test]
fn an_alias_should_stand_for_its_type_where_a_comparison_or_a_constant_reads_it() {
    const BOX: &str = "struct Box<U> {\n    value: U?\n}\n";
    with_prelude();
    for (row, src) in [
        (
            "an empty optional through an alias, on either side of ==, and in an array",
            format!("{BOX}type OP = Box<i64>?\ntype M<T> = Box<T>?\nfn main() {{\n    let p: Box<i64>? = None\n    print(p == OP.None)\n    print(OP.None != p)\n    print(p == M<i64>.None)\n    print(p == M.None)\n    let xs = [M.None, p]\n    print(xs.len())\n}}"),
        ),
        (
            "an optional alias and a generic one as the argument of a generic call",
            "struct Pair<A, B> {\n    first: A\n    second: B\n}\nenum Tree<T> {\n    Leaf\n    Node(T)\n}\ntype M<T> = [T]?\ntype TG<T> = Tree<T>\ntype PG<T> = Pair<T, T>\nfn id<T>(x: T) -> T {\n    x\n}\nfn main() {\n    let a = id(M.Some([1]))\n    let b = id(TG.Node(1))\n    let c = id(PG(first: 1, second: 2))\n    let d: Tree<i64> = id(TG.Leaf)\n    let e: [i64]? = id(M.None)\n    print(a == None)\n    print(c.first)\n    print(e == None)\n    print(b == d)\n}".to_string(),
        ),
        (
            "constants and qualifiers through an alias with a parameter",
            "type F<T> = f64\ntype G = F<i64>\nconst X: f64 = F<i64>(3)\nconst Y: f64 = F<i64>.pi\nconst Z: f64 = G(3)\nfn main() {\n    print(F<string>.pi + F<i64>.pi + G.pi + X + Y + Z)\n}".to_string(),
        ),
    ] {
        clean_row(row, &src);
    }
}

/// An alias whose bound fails where it is declared is `Error`: a use in a body reports nothing
/// more.
#[test]
fn an_alias_that_fails_its_bound_should_be_error_where_a_body_uses_it() {
    codes_row(
        "an annotation of the failed alias that holds another type",
        "struct Heap<T: Ord> {\n    items: [T]\n}\ntype H0 = Heap<bool>\nfn main() {\n    let x: H0 = 1\n}",
        &[(Code::NotConform, (4, 16))],
    );
}

/// The empty optional of an alias is `None` only for the alias of an optional type, and waits for
/// its context only where the alias takes parameters and writes none.
#[test]
fn the_empty_optional_through_an_alias_should_wait_only_where_nothing_fixes_its_type() {
    with_prelude();
    for (row, src) in [
        (
            "an alias with no parameter fixes the type of an array",
            "type O = i64?\nfn main() {\n    let xs = [O.None]\n    print(xs.len())\n}",
        ),
        (
            "an alias with its arguments written fixes the type of an array",
            "type M<T> = T?\nfn main() {\n    let xs = [M<i64>.None]\n    print(xs.len())\n}",
        ),
    ] {
        clean_row(row, src);
    }
    for (row, src, expected) in [
        (
            "a name that is not None, on an alias of an optional type",
            "type O = i64?\nfn main() {\n    let a: O = O.Some\n}",
            vec![(Code::VariantForm, (3, 18))],
        ),
        (
            "None on an alias that is not optional",
            "type A = i64\nfn main() {\n    let a = A.None == 1\n}",
            vec![(Code::NoMember, (3, 15))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

/// A local that takes the name of an alias is read as a local, unless the alias names an enum or
/// an optional type, which no local can hide.
#[test]
fn a_local_should_hide_an_alias_that_it_shares_a_name_with() {
    codes_row(
        "a member of a local that has the name of an alias that is Error",
        "type Bad = Missing\nfn f(Bad: i64) -> i64 { Bad.x }\nfn main() {}",
        &[(Code::UnknownType, (1, 12)), (Code::NoMember, (2, 29))],
    );
}

/// Type arguments written after a built-in type, not after an alias of one, are reported, in a
/// function and in a constant.
#[test]
fn type_arguments_after_a_built_in_type_should_be_reported_though_no_alias_takes_them() {
    for (row, src, expected) in [
        (
            "in a function",
            "fn main() {\n    let x = f64<i64>.pi\n}",
            vec![(Code::TypeAsValue, (2, 13)), (Code::TypeArguments, (2, 16))],
        ),
        (
            "in a constant",
            "const X: f64 = f64<i64>.pi\nfn main() {}",
            vec![(Code::ConstantNotKnown, (1, 16))],
        ),
        (
            "after an alias of an array, in a constant",
            "type G<T> = [T]\nconst X: f64 = G<i64>.pi\nfn main() {}",
            vec![(Code::ConstantNotKnown, (2, 16))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

/// An alias that is used without the arguments that it takes is reported at its name.
#[test]
fn an_alias_used_without_its_arguments_should_be_reported_at_its_name() {
    diagnostic(
        "type Pairs<T> = [[T]]\nfn f(p: Pairs) {}\nfn main() {}",
        Code::TypeArguments,
        (2, 9, "Pairs"),
        &[],
    );
}

/// The path of an alias of an optional type that takes no parameter is the path of `Option`: it
/// has the type that the alias names, whatever the context wants. The wording is pinned in
/// `E0032-alias-optional-path`.
#[test]
fn a_path_of_an_optional_alias_should_have_its_type_and_name_option() {
    for (row, body, expected) in [
        (
            "the empty optional where another type is wanted",
            "let a: bool? = O.None",
            (Code::Mismatch, (3, 20)),
        ),
        (
            "a variant that needs its payload",
            "let a = O.Some",
            (Code::VariantForm, (3, 15)),
        ),
        (
            "a variant that Option has not",
            "let a = O.Other",
            (Code::UnknownVariant, (3, 15)),
        ),
        (
            "a payload of the wrong count",
            "let a: O = O.Some(1, 2)",
            (Code::ArgumentCount, (3, 16)),
        ),
        (
            "a payload that None holds not",
            "let a: O = O.None(1)",
            (Code::VariantForm, (3, 22)),
        ),
    ] {
        let src = format!("type O = i64?\nfn main() {{\n    {body}\n}}");
        codes_row(row, &src, &[expected]);
    }
}

/// A call of a generic function whose argument constructs through an alias that leaves a
/// parameter open is reported at the outer call, which cannot bind that parameter either.
#[test]
fn a_construction_through_an_alias_should_report_the_outer_call_that_cannot_infer() {
    diagnostic(
        "struct Box<T> {\n    v: i64\n}\ntype BB<T> = Box<T>\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let a = id(BB(v: 1))\n}",
        Code::CannotInfer,
        (7, 13, "id"),
        &[],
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

/// GIVEN the aliases `B1` to `B15`, and eight signatures that use `B15`
/// AND `type EA<T> = Two<B15<T>, i64>`
/// AND a `+` with a `string` under an expected `u8` or `f64`
/// AND the checker checks that `+` again, after it cuts the reports of the first check
/// AND a use of `EA` inside that `+` that passes the limit of the whole check
/// WHEN the program is checked
/// THEN the report of the first check, which the rollback cuts, is kept: the limit (E0162) comes
///   once, after the mismatch of the `+`, as the same statement with no expected type gives it
#[test]
fn a_plus_that_is_checked_again_should_report_the_limit_that_it_passes() {
    let rows = limit_rows(&[
        (
            "the use on the left, under u8",
            "let y: u8 = s(EA.W(1)) + \"b\"",
            "",
            vec![(Code::Mismatch, (37, 13)), (Code::AliasTooLarge, (37, 15))],
        ),
        (
            "a match on the right",
            "let y: f64 = \"b\" + (match e { EA.W(n) => \"x\"; _ => \"y\" })",
            "",
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 31))],
        ),
        (
            "an if let on the right",
            "let y: f64 = \"b\" + (if let EA.W(n) = e { \"x\" } else { \"y\" })",
            "",
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 28))],
        ),
        (
            "an interpolation on the right",
            "let y: f64 = \"b\" + \"{s(EA.W(1))}\"",
            "",
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 24))],
        ),
        (
            "an argument of a call",
            "fu(\"b\" + s(EA.W(1)))",
            "fn fu(x: u8) {}\n",
            vec![(Code::Mismatch, (37, 4)), (Code::AliasTooLarge, (37, 12))],
        ),
        (
            "two additions",
            "let y: f64 = (\"b\" + s(EA.W(1))) + \"c\"",
            "",
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 23))],
        ),
    ]);
    error_rows(&rows);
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

/// The type that passes the limit of one written type (100,000 entries) in a `+`, in the rows
/// of `a_limit_of_a_written_type_in_a_plus_that_is_checked_again_should_be_reported_once`.
const BIG: &str = "Pair<Pair<B15<[i64]>, B15<i64?>>, Pair<B15<[[i64]]>, B15<[i64]?>>>";

/// GIVEN `B1` to `B15`, and a written type `BIG?` that needs more than 100,000 new entries of the
///   memo
/// AND a `+` with a `string` under an expected `u8` or `f64`, or in a compound assignment
/// AND the checker checks that `+` again, and the memo does not roll back
/// WHEN the program is checked
/// THEN the limit of the written type (E0162) comes once for its span, however many `+` are
///   nested
#[test]
fn a_limit_of_a_written_type_in_a_plus_that_is_checked_again_should_be_reported_once() {
    let head = format!(
        "{PAIR}\n{}fn id<T>(v: T) -> T {{ v }}\nfn main() {{\n",
        branching(15)
    );
    let wider = "Pair<Pair<Pair<B15<[i64]>, B15<i64?>>, Pair<B15<[[i64]]>, B15<[i64]?>>>, Pair<Pair<B15<[[[i64]]]>, B15<[[i64]]?>>, Pair<B15<i64??>, B15<[i64?]>>>>";
    let rows = [
        (
            "a block on the right",
            format!("let y: f64 = \"b\" + {{ let q: {BIG}? = None; \"c\" }}"),
            vec![(Code::Mismatch, (23, 14)), (Code::AliasTooLarge, (23, 29))],
        ),
        (
            "two written types, only the second one again",
            format!(
                "let y: f64 = \"b\" + {{ let p: Pair<B15<[i64]>, B15<i64?>>? = None; let q: {BIG}? = None; \"c\" }}"
            ),
            vec![
                (Code::Mismatch, (23, 14)),
                (Code::AliasTooLarge, (23, 29)),
                (Code::AliasTooLarge, (23, 73)),
            ],
        ),
        (
            "a block in a nested plus, under u8",
            format!("let y: u8 = \"a\" + (\"b\" + {{ let q: {wider}? = None; \"c\" }})"),
            vec![(Code::Mismatch, (23, 13)), (Code::AliasTooLarge, (23, 35))],
        ),
        (
            "a type argument on the right",
            format!("let y: f64 = \"b\" + id<{BIG}?>(None).to_string()"),
            vec![(Code::Mismatch, (23, 14)), (Code::AliasTooLarge, (23, 23))],
        ),
        (
            "a compound assignment",
            format!("let mut z = 1.0\nz += \"b\" + {{ let q: {BIG}? = None; \"c\" }}"),
            vec![(Code::Mismatch, (24, 6)), (Code::AliasTooLarge, (24, 21))],
        ),
    ]
    .map(|(name, stmt, wanted)| (name, format!("{head}{stmt}\n}}\n"), wanted));
    error_rows(&rows);
}

/// The repro of #656: the statement is at line 38 with an indent.
#[test]
fn a_plus_that_is_checked_again_should_report_the_limit_of_the_page_example() {
    let src = full_memo(
        &format!(
            "{PAIR}{}enum Two<A, B> {{\n    V(A)\n    W(B)\n    X\n}}\ntype EA<T> = Two<B15<T>, i64>\n",
            branching(15)
        ),
        "fn s(e: i64) -> string {\n    return \"a\"\n}\nfn h() {\n    let y: f64 = \"b\" + s(EA.W(1))\n}\nfn main() {}\n",
    );
    error_rows(&[(
        "the page example",
        src,
        vec![(Code::Mismatch, (38, 18)), (Code::AliasTooLarge, (38, 26))],
    )]);
}

/// GIVEN the same program, and a statement that is not a `+` checked again: the use alone, with
///   no expected type, or under a `-`
/// WHEN the program is checked
/// THEN the reports are as they were before the fix of #656
#[test]
fn a_statement_that_is_not_checked_again_should_report_the_limit_holds_before_and_after() {
    let rows = limit_rows(&[
        (
            "the use alone, under f64",
            "let y: f64 = s(EA.W(1))",
            "",
            vec![(Code::Mismatch, (37, 14)), (Code::AliasTooLarge, (37, 16))],
        ),
        (
            "a plus with no expected type",
            "let y = \"b\" + s(EA.W(1))",
            "",
            vec![(Code::AliasTooLarge, (37, 17))],
        ),
        (
            "a negation",
            "let y = -s(EA.W(1))",
            "",
            vec![(Code::Mismatch, (37, 10)), (Code::AliasTooLarge, (37, 12))],
        ),
    ]);
    error_rows(&rows);
}

/// GIVEN the same program, and a limit report that no rollback cuts: a `let` before a `+` that is
///   checked again, or a held report under a compound assignment
/// AND the `+` has a written type in an operand
/// WHEN the program is checked
/// THEN the limit comes once, at its own place, and the mismatches stay, as they did before the
///   fix of #656
#[test]
fn a_limit_report_that_the_rollback_does_not_cut_should_stay_once_holds_before_and_after() {
    let rows = limit_rows(&[
        (
            "a report before the plus that is checked again",
            "let y = s(EA.W(1))\nlet z: f64 = \"b\" + { let n: i64 = 1; \"c\" }",
            AFTER,
            vec![(Code::AliasTooLarge, (37, 11)), (Code::Mismatch, (38, 14))],
        ),
        (
            "a held report under a compound assignment",
            "let mut ys = [1.0]\nys[t(EA.W(1))] += \"b\" + { let q: string = \"c\"; q }\nprint(ys)",
            AFTER,
            vec![(Code::Mismatch, (38, 4)), (Code::AliasTooLarge, (38, 6))],
        ),
    ]);
    error_rows(&rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table test keeps failing-at-base and must-pass rows together"
)]
fn an_associated_type_alias_in_a_struct_field_should_normalize_after_conformances() {
    const SEQ_INTS: &str = "interface Seq {\n    type Item\n    fn head(self) -> Self.Item\n}\nstruct Ints: Seq {\n    type Item = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\ntype Elem<T> = T.Item\n";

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
            "interface Seq {\n    type Item\n}\nstruct Loop: Seq {\n    type Item = Elem<Loop>\n}\ntype Elem<T> = T.Item\nstruct Holder {\n    x: Elem<Loop>\n}\nfn main() {}"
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
            "interface Seq {\n    type Item\n}\nstruct Leaf {\n    n: i64\n}\nstruct Boxed: Seq {\n    type Item = Leaf\n}\ntype Elem<T> = T.Item\nstruct Holder {\n    x: Elem<Boxed>\n    fn get(self) -> Leaf { self.x }\n}\nfn main() {\n    let h = Holder(x: Leaf(n: 7))\n    print(h.get().n)\n}"
                .to_string(),
            vec![],
        ),
        (
            "generated Eq with non-Eq Item",
            "interface Seq {\n    type Item\n}\nstruct Plain { d: any Display }\nstruct Ints: Seq {\n    type Item = Plain\n}\ntype Elem<T> = T.Item\nstruct Holder: Eq {\n    x: Elem<Ints>\n}\nfn main() {\n    let a = Holder(x: Plain(d: 1))\n    let b = Holder(x: Plain(d: 1))\n    print(a == b)\n}"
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
    let unused_src = "interface Seq {\n    type Item\n    fn head(self) -> Self.Item\n}\nstruct _Ints: Seq {\n    type Item = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\ntype Elem<T> = T.Item\nstruct _Holder {\n    x: Elem<_Ints>\n}\nfn main() {\n    print(1)\n}";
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
    type Item
}
struct Wrap<T>: Has {
    v: T
    type Item = T
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
type RevTwoItem<T> = Two<T.Item, T>
struct TwoEq<A: Has, B: Eq> {
    a: A?
    b: B?
}
type TwoEqItem<T> = TwoEq<T, T.Item>
struct TwoStrict<A, B> {
    a: A
    b: B?
}
type TwoStrictItem<T> = TwoStrict<T, T.Item>
struct HasInt: Has {
    v: i64
    type Item = i64
}
struct OptHas {
    v: i64
}
extend OptHas: Has {
    type Item = i64?
}
fn item_of<T: Has>(_x: T?) -> T.Item {
    panic(\"unreachable\")
}
struct TwoMark<A: Has, B: Mark> {
    a: A?
    b: B?
}
type TwoMarkItem<T> = TwoMark<T, T.Item>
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
    // GIVEN associated-type aliases joined with concrete or generic `U.Item` peers
    // WHEN checked in either order
    // THEN concrete `Assoc` types normalize and generic `U.Item` joins preserve bounds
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
            "TwoItem before generic U.Item",
            "let x = [TwoItem(a: None, b: None), v]",
        ),
        (
            "generic U.Item before TwoItem",
            "let x = [v, TwoItem(a: None, b: None)]",
        ),
    ] {
        let src = format!(
            "{BOUNDED_ALIAS_JOIN_DECLS}fn f<U: Has>(v: Two<U, U.Item>) -> [Two<U, U.Item>] {{\n    {body}\n    x\n}}\nfn main() {{}}\n"
        );
        let (_, ds) = checked(&src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted no error"));
            continue;
        }
        let ty = alias_join_local_type(&src, "x");
        if ty != "[Two<U, U.Item>]" {
            red.push(format!(
                "row `{row}`: type `{ty}`, wanted `[Two<U, U.Item>]`"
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
    //      its secondary implied-bound span on `T.Item`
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

    // `let _ = [TwoItem(a: Some(1), b: None)]` reports E0154 with secondary span at `T.Item`.
    let implied_src = format!(
        "{BOUNDED_ALIAS_JOIN_DECLS}fn main() {{\n    let _ = [TwoItem(a: Some(1), b: None)]\n}}\n"
    );
    let (_, ds) = checked(&implied_src);
    let found = errors(&implied_src, &ds);
    let alias_line = "type TwoItem<T> = Two<T, ";
    let item_start = implied_src
        .find("type TwoItem<T> = Two<T, T.Item>")
        .expect("`TwoItem` alias should exist")
        + alias_line.len();
    let want_span = Span::new(item_start, item_start + "T.Item".len());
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
            "associated-type alias with failing defaulted Int bound on Item",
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
            "deferred format precision on settled Wrap<f64>.Item",
            "let x = Some(Wrap(v: 1.5))\n    let y = None\n    let ps = [TwoItem(a: y, b: None)]\n    if let Some(f) = ps[0].b {\n        print(\"{f:.2}\")\n    }\n    let _s = if true { x } else { y }",
        ),
        (
            "deferred array fill on settled Wrap<i64>.Item",
            "let x = Some(Wrap(v: 42))\n    let y = None\n    let ps = [TwoItem(a: y, b: None)]\n    if let Some(item) = ps[0].b {\n        let _arr = [item; 3]\n    }\n    let _s = if true { x } else { y }",
        ),
        (
            "coalesce on settled Wrap<i64>.Item",
            "let x = None\n    let ps = [TwoItem(a: x, b: None)]\n    let _s: Wrap<i64>? = x\n    print(ps[0].b ?? 7)",
        ),
        (
            "arithmetic and negation on settled Wrap<i64>.Item",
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
    //       only inside `Wrap<Shown>.Item`
    // WHEN unused-name analysis checks `Shown.field`
    // THEN `dbg` attaches its secondary label and `print` marks `Shown.field` read
    judge_unused();
    let decls = "\
interface Has {
    type Item
}
struct Wrap<T>: Has {
    _v: i64
    type Item = T
}
struct Two<A, B> {
    _a: A?
    _b: B?
}
type TwoItem<T> = Two<T, T.Item>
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
    // THEN `Wrap<?int>.Item` stays open until `1` defaults to `i64` and settles
    //      `[Two<Wrap<i64>, i64>]`
    let src = "\
interface Has {
    type Item
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Has {
    type Item = i64
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
fn main() {
    let x = [TwoItem(a: Some(Wrap(v: 1)), b: None), TwoItem(a: None, b: None)]
}
";
    clean_row("specialized Wrap<i64>: Has with TwoItem", src);
    assert_eq!(alias_join_local_type(src, "x"), "[Two<Wrap<i64>, i64>]");

    let ret_src = "\
interface Has {
    type Item
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Has {
    type Item = i64
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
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
    // GIVEN a generic function taking a type parameter's associated type `x: T.Item`
    // WHEN used in unary negation or binary addition
    // THEN each invalid use reports its expected error instead of staying deferred
    let neg_src = "\
interface Has {
    type Item
}
fn bad_neg<T: Has>(x: T.Item) {
    let _ = -x
}
fn main() {}
";
    let (_, neg_ds) = checked(neg_src);
    assert!(
        !neg_ds.is_empty(),
        "negation of T.Item should report an error"
    );

    let add_src = "\
interface Has {
    type Item
}
fn bad_add<T: Has>(x: T.Item) {
    let _ = x + x
}
fn main() {}
";
    let (_, add_ds) = checked(add_src);
    assert_eq!(
        add_ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::ParamLacks],
        "addition of T.Item should report E0152, got {add_ds:?}"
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
    type Item
}
struct Wrap<T> {
    v: T
}
extend<T> Wrap<T>: Has {
    type Item = T
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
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
    type Item
}
struct Two<A, B> {
    a: A?
    b: B?
}
type TwoItem<T> = Two<T, T.Item>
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
fn bound_with_assoc_type_argument_and_multi_param_any_should_check() {
    // GIVEN a bounded struct whose bound takes `A.Item` behind an alias and a 2-parameter `any`
    //       interface with a bound
    // WHEN joined in open form against a concrete `Wrap<i64>`
    // THEN `subst_args` normalizes `A.Item` in bound args and `for_each_applied_bound`
    //      handles `args.len() >= 2`
    let bound_assoc_src = "\
interface Has {
    type Item
}
interface Takes<U> {
    fn take(self, u: U) -> i64
}
struct Wrap<T> {
    v: T
}
extend<T> Wrap<T>: Has {
    type Item = T
}
extend<T> Wrap<T>: Takes<T> {
    fn take(self, u: T) -> i64 { 1 }
}
struct Pair<A: Has & Takes<A.Item>, B> {
    a: A?
    b: B?
}
type BoundAssoc<T> = Pair<T, T.Item>
fn main() {
    let w: Wrap<i64> = Wrap(v: 1)
    let x = [BoundAssoc(a: Some(w), b: None), BoundAssoc(a: None, b: None)]
}
";
    clean_row(
        "bounded alias with associated type in bound arg",
        bound_assoc_src,
    );

    let multi_any_src = "\
interface Mark {
    fn mark(self) -> i64
}
interface TwoI<A: Mark, B> {
    fn read(self) -> i64
}
struct Tag: Mark {
    fn mark(self) -> i64 { 1 }
}
struct Impl: TwoI<Tag, i64> {
    fn read(self) -> i64 { 1 }
}
struct Box<T> {
    v: T?
}
type AnyTwo<A, B> = Box<any TwoI<A, B>>
fn main() {
    let b: any TwoI<Tag, i64> = Impl()
    let _x = [AnyTwo(v: Some(b)), AnyTwo(v: None)]
}
";
    clean_row("2-parameter any interface alias join", multi_any_src);
}

#[test]
fn bounded_local_optional_should_wrap_beside_nested_optional() {
    // GIVEN an open local holding the `T?` result of a bounded generic call `ns()`
    // WHEN joined with `Eye??` in an `if`
    // THEN `unify_within_bounds_at` rejects binding `T = Eye?` and wraps the local to `Eye??`
    let src = "\
interface Seen {
    fn v(self) -> i64
}
struct Eye: Seen {
    n: i64
    fn v(self) -> i64 { self.n }
}
fn ns<T: Seen>() -> T? { None }
fn main() {
    let c = [1].len() == 2
    let e2: Eye?? = Some(Some(Eye(n: 1)))
    let x = ns()
    let bj = if c { e2 } else { x }
    let _ = bj == None
}
";
    clean_row("bounded local optional wraps beside Eye??", src);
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
fn settled_assoc_local_should_normalize_in_member_index_for_and_match_lookups() {
    // GIVEN a local whose `Wrap<...>.Item` type settled from a later push or annotation
    // WHEN used in method, field, index, `for`, `match`, numeric method, and plain generic lookups
    // THEN every lookup sees the normalized concrete type with zero errors
    let extra_decls = "\
struct Pt {
    px: i64
}
enum Kind {
    One
    Two
}
fn mk_two<T: Has>() -> Two<T, T.Item> {
    Two(a: None, b: None)
}
fn item_opt<T: Has>(_x: T?) -> T.Item? {
    None
}
";
    for (row, body) in [
        (
            "push settles TwoItem then safe method len",
            "let mut x = [TwoItem(a: None, b: None)]\n    x.push(TwoItem(a: Some(Wrap(v: \"q\")), b: Some(\"abc\")))\n    print(x[1].b?.len() ?? 0)",
        ),
        (
            "coalesced Wrap<string>.Item method len",
            "let x = None\n    let p = TwoItem(a: x, b: Some(\"abc\"))\n    let _s: Wrap<string>? = x\n    print((p.b ?? \"\").len())",
        ),
        (
            "settled Wrap<Pt>.Item field read",
            "let x = None\n    let p = TwoItem(a: x, b: Some(Pt(px: 7)))\n    let _s: Wrap<Pt>? = x\n    if let Some(b) = p.b {\n        print(b.px)\n    }",
        ),
        (
            "settled Wrap<[i64]>.Item index read",
            "let x = None\n    let p = TwoItem(a: x, b: Some([10, 20]))\n    let _s: Wrap<[i64]>? = x\n    if let Some(b) = p.b {\n        print(b[1])\n    }",
        ),
        (
            "settled Wrap<[i64]>.Item for loop",
            "let x = None\n    let p = TwoItem(a: x, b: Some([10, 20]))\n    let _s: Wrap<[i64]>? = x\n    if let Some(b) = p.b {\n        for e in b {\n            print(e)\n        }\n    }",
        ),
        (
            "settled Wrap<Kind>.Item match expression",
            "let x = None\n    let p = TwoItem(a: x, b: Some(Kind.One))\n    let _s: Wrap<Kind>? = x\n    if let Some(b) = p.b {\n        let _n = match b {\n            Kind.One => 1\n            Kind.Two => 2\n        }\n    }",
        ),
        (
            "settled Wrap<f64>.Item numeric method floor",
            "let x = None\n    let p = TwoItem(a: x, b: Some(1.5))\n    let _s: Wrap<f64>? = x\n    if let Some(b) = p.b {\n        print(b.floor())\n    }",
        ),
        (
            "plain generic mk_two settled then safe method len",
            "let p = mk_two()\n    let _q: Two<Wrap<string>, string> = p\n    print(p.b?.len() ?? 0)",
        ),
        (
            "plain generic item_of settled then method len",
            "let x = None\n    let i = item_of(x)\n    let _s: Wrap<string>? = x\n    print(i.len())",
        ),
        (
            "plain generic item_opt settled then safe method len",
            "let x = None\n    let i = item_opt(x)\n    let _s: Wrap<string>? = x\n    print(i?.len() ?? 0)",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}{extra_decls}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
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
fn held_assoc_argument_should_accept_u8_f64_and_local_wrap_int_joins() {
    // GIVEN held `T.Item` arguments of type `u8` or `f64` beside `Wrap(v: 1)`, and joins with a
    //       local or `??` operand holding `Wrap<?integer>`
    // WHEN checked in array, `if`, `??`, non-optional `TwoItem2`, and plain generic `two` forms
    // THEN every valid form checks clean without prematurely defaulting `?int` to `i64`
    let extra = "\
struct Two2<A, B> {
    a: A?
    b: B
}
type TwoItem2<T> = Two2<T, T.Item>
fn two<T: Has>(a: T?, b: T.Item?) -> Two<T, T.Item> {
    Two(a: a, b: b)
}
";
    for (row, body) in [
        (
            "u8 held item in array",
            "let x: u8 = 7\n    let p = [TwoItem(a: None, b: Some(x)), TwoItem(a: Some(Wrap(v: 1)), b: None)]\n    print(p[0].b ?? 0)",
        ),
        (
            "u8 held item in if",
            "let c = [1].len() == 2\n    let x: u8 = 7\n    let p = if c { TwoItem(a: Some(Wrap(v: 1)), b: None) } else { TwoItem(a: None, b: Some(x)) }\n    print(p.b ?? 0)",
        ),
        (
            "u8 held item in plain generic two",
            "let x: u8 = 7\n    let p = [two(None, Some(x)), two(Some(Wrap(v: 1)), None)]\n    print(p[0].b ?? 0)",
        ),
        (
            "u8 held item in non-optional TwoItem2",
            "let c = [1].len() == 2\n    let x: u8 = 7\n    let p = if c { TwoItem2(a: Some(Wrap(v: 1)), b: 3) } else { TwoItem2(a: None, b: x) }\n    print(p.b)",
        ),
        (
            "f64 held item in if",
            "let c = [1].len() == 2\n    let q = if c { TwoItem(a: Some(Wrap(v: 1)), b: None) } else { TwoItem(a: None, b: Some(2.5)) }\n    print(q.b ?? 0.0)",
        ),
        (
            "local Wrap<?integer> in array beside held TwoItem",
            "let o = TwoItem(a: Some(Wrap(v: 1)), b: None)\n    let p = [o, TwoItem(a: None, b: Some(5))]\n    print(p[1].b ?? 0)",
        ),
        (
            "local Wrap<?integer> in if beside held TwoItem",
            "let c = [1].len() == 2\n    let o = TwoItem(a: Some(Wrap(v: 1)), b: Some(2))\n    let p = if c { o } else { TwoItem(a: None, b: Some(5)) }\n    print(p.b ?? 0)",
        ),
        (
            "optional local Wrap<?integer> coalesce beside held TwoItem",
            "let c = [1].len() == 2\n    let o = if c { Some(TwoItem(a: Some(Wrap(v: 1)), b: None)) } else { None }\n    let p = o ?? TwoItem(a: None, b: Some(5))\n    print(p.b ?? 0)",
        ),
        (
            "local plain generic two beside held two",
            "let o = two(Some(Wrap(v: 1)), None)\n    let p = [o, two(None, Some(5))]\n    print(p[1].b ?? 0)",
        ),
    ] {
        let src = format!("{BOUNDED_ALIAS_JOIN_DECLS}{extra}fn main() {{\n    {body}\n}}\n");
        clean_row(row, &src);
    }
}

#[test]
fn subst_args_should_normalize_concrete_sibling_beside_unresolved_assoc() {
    // GIVEN an interface `Has` with `type Item`, `Wrap<T>: Has { type Item = T }`, and `Bad`
    //       with no `Has` conformance
    // WHEN `subst_args` substitutes `[Wrap<i64>, Bad]` into `[A.Item, B.Item]`
    // THEN `Wrap<i64>.Item` normalizes to `i64` while `Bad.Item` stays unchanged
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
        let got = c.subst_args(list, params);
        let bad_item = Type::intern(TypeKind::Assoc(params[1], has, TypeArgs::NONE, 0));
        assert_eq!(got.get(), &[Type::I64, bad_item]);
    });
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row for each case of the table")]
fn generic_struct_alias_should_infer_open_type_parameters_like_a_class_alias() {
    let decls = "\
struct O {}
extend O {
    fn get(self, x: i64) -> i64 { x }
}
struct SPair<A, B> {
    b: B
}
type SAlias<A, B> = SPair<A, B>
type SSwap<B, A> = SPair<A, B>
type SFix<A> = SPair<A, i64>
type SA2<A, B> = SAlias<A, B>
type SAOpt<A> = SPair<A?, i64>
fn sfst<A, B>(_p: SPair<A, B>, _q: B) -> A? { None }
fn sfst_rev<A, B>(_q: B, _p: SPair<A, B>) -> A? { None }
fn sfst_plain<A, B>(_p: SPair<A, B>, _q: B) -> A { panic(\"none\") }
fn sfst_opt<A, B>(_p: SPair<A, B>?, _q: B) -> A? { None }

struct SPair2<A, B> {
    a: A
    b: B
}
type SFix2<A> = SPair2<A, i64>
fn sfst2<A, B>(_p: SPair2<A, B>) -> A? { None }
fn none_of<T>() -> T? { None }
fn id<T>(x: T) -> T { x }

enum Flag {
    On
    Off
}

struct SBPair<A: Eq, B> {
    b: B
}
type SBA<A, B> = SBPair<A, B>
fn sbfst<A: Eq, B>(_p: SBPair<A, B>, _q: B) -> A? { None }

interface Has {
    type Item
}
struct HasInt: Has {
    v: i64
    type Item = i64
}
struct Wrap<T>: Has {
    v: T
    type Item = T
}
struct SAssoc3<A, B, C> {
    b: B
    c: C
}
type SAssoc<A, B> = SAssoc3<A, B, B.Item>
fn sfst_assoc<A, B, C>(_p: SAssoc3<A, B, C>, _q: B) -> A? { None }
struct Two<A, B> {
    a: A
    b: B
    c: i64
}
type TwoItem<T> = Two<T, T.Item>
fn sfst_two<A, B>(_p: Two<A, B>) -> A? { None }

enum EPair<A, B> {
    P(b: B)
}
type EAlias<A, B> = EPair<A, B>
fn efst<A, B>(_p: EPair<A, B>, _q: B) -> A? { None }

struct SBox {
    b: i64
}
type SConc = SBox
";
    let program = |body: &str| format!("{decls}fn main() {{\n    let o = O()\n    {body}\n}}\n");

    let extra_arg = program("let _s: i64? = sfst(SAlias(b: o.get(1), extra: 2), 1)");
    let extra_at = line_col(
        &extra_arg,
        extra_arg
            .find("extra: 2")
            .expect("the program should hold the extra argument"),
    );
    let unchanged: Vec<ErrorRow<'_>> = vec![
        (
            "direct generic struct constructor with open parameter, unchanged",
            program("let _s: i64? = sfst(SPair(b: o.get(1)), 1)"),
            Vec::new(),
        ),
        (
            "generic enum alias variant with open parameter, unchanged",
            program("let _e: i64? = efst(EAlias.P(b: o.get(1)), 1)"),
            Vec::new(),
        ),
        (
            "non-generic struct alias constructor, unchanged",
            program("let _s: SBox = id(SConc(b: o.get(1)))"),
            Vec::new(),
        ),
        (
            "generic struct alias with extra field argument, unchanged",
            extra_arg,
            vec![(Code::TooManyArguments, extra_at)],
        ),
    ];
    error_rows(&unchanged);

    let failing_at_base: Vec<ErrorRow<'_>> = [
        (
            "generic struct alias with open parameter in generic call",
            "let _s: i64? = sfst(SAlias(b: o.get(1)), 1)",
        ),
        (
            "generic struct alias with reversed argument order",
            "let _s: i64? = sfst_rev(1, SAlias(b: o.get(1)))",
        ),
        (
            "generic struct alias with swapped type parameters",
            "let _s: i64? = sfst(SSwap(b: o.get(1)), 1)",
        ),
        (
            "generic struct alias with one fixed type parameter",
            "let _s: i64? = sfst(SFix(b: o.get(1)), 1)",
        ),
        (
            "chained generic struct alias with open parameter",
            "let _s: i64? = sfst(SA2(b: o.get(1)), 1)",
        ),
        (
            "generic struct alias carrying u8 integer literal",
            "let _x: u8? = sfst2(SFix2(a: 1, b: o.get(2)))",
        ),
        (
            "generic struct alias carrying f64 integer literal",
            "let _x: f64? = sfst2(SFix2(a: 1, b: o.get(2)))",
        ),
        (
            "generic struct alias carrying waiting call argument",
            "let _x: string?? = sfst2(SFix2(a: none_of(), b: o.get(2)))",
        ),
        (
            "generic struct alias with optional type parameter result",
            "let _s: string? = sfst_plain(SAOpt(b: o.get(1)), 1)",
        ),
        (
            "generic struct alias in then branch beside None",
            "let c = true\n    let _s: i64? = sfst_opt(if c { SAlias(b: o.get(1)) } else { None }, 1)",
        ),
        (
            "generic struct alias in else branch beside None",
            "let c = true\n    let _s: i64? = sfst_opt(if c { None } else { SAlias(b: o.get(1)) }, 1)",
        ),
        (
            "generic struct alias inside nested generic id call",
            "let _s: i64? = sfst(id(SAlias(b: o.get(1))), 1)",
        ),
        (
            "generic struct alias inside enum match arm beside None",
            "let f = Flag.On\n    let _s: i64? = sfst_opt(match f {\n        Flag.On => SAlias(b: o.get(1))\n        Flag.Off => None\n    }, 1)",
        ),
        (
            "generic struct alias inside dbg call",
            "let _s: i64? = sfst(dbg(SAlias(b: o.get(1))), 1)",
        ),
        (
            "generic struct alias with bounded type parameter",
            "let _s: i64? = sbfst(SBA(b: o.get(1)), 1)",
        ),
        (
            "generic struct alias with associated type field",
            "let h = HasInt(v: 1)\n    let _s: i64? = sfst_assoc(SAssoc(b: h, c: o.get(2)), h)",
        ),
        (
            "generic struct alias TwoItem carrying Wrap u8 literal",
            "let _s: Wrap<u8>? = sfst_two(TwoItem(a: Wrap(v: 1), b: 1, c: o.get(2)))",
        ),
    ]
    .into_iter()
    .map(|(name, body)| (name, program(body), Vec::new()))
    .collect();
    error_rows(&failing_at_base);
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn held_assoc_argument_with_unnormalizable_target_should_report_source_error_without_panicking() {
    let base = "\
interface Source {
    type Item
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn pick<T>(a: T, _b: T) -> T {
    a
}
fn id<T>(v: T) -> T {
    v
}
";
    let named = "\
struct Named: Source, Eq {
    type Item = ctring
}
"; // spellchecker:disable-line
    let choice_loops = "\
interface I {
    type A: I
}
struct Leaf: I {
    type A = W<Leaf>
}
struct W<T> {
    v: T
}
extend<T: I> W<T>: I {
    type A = T.A.A
}
fn put_i<T: I>(_v: T.A) -> T? {
    None
}
";
    let choice_too_deep = "\
interface Base {
    type B: Base
}
struct Outer<T> {
    v: T
}
struct W<T> {
    v: T
}
extend<T: Base> Outer<T>: Base {
    type B = W<Outer<Outer<T>>>
}
extend<T: Base> W<T>: Base {
    type B = T.B.B
}
struct Seed: Base {
    type B = Seed
}
fn put_b<T: Base>(_v: T.B) -> T? {
    None
}
";
    let rows: [(&str, String, Vec<Code>); 33] = [
        (
            "unknown assoc choice in array put-first",
            format!("{base}{named}fn f(os: Named?) {{ let _a = [put(1), os] }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in array target-first",
            format!("{base}{named}fn f(os: Named?) {{ let _a = [os, put(1)] }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in if",
            format!(
                "{base}{named}fn f(c: bool, os: Named?) {{ let _a = if c {{ put(1) }} else {{ os }} }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in match",
            format!(
                "{base}{named}fn f(k: i64, os: Named?) {{ let _a = match k {{ 0 => put(1); _ => os }} }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in loop break",
            format!(
                "{base}{named}fn f(c: bool, os: Named?) {{ let _a = loop {{ if c {{ break put(1) }}; break os }} }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in equal",
            format!("{base}{named}fn f(os: Named?) {{ let _a = put(1) == os }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in coalesce",
            format!("{base}{named}fn f(os: Named?) {{ let _a = os ?? put(1) }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in generic pick",
            format!(
                "{base}{named}fn f(os: Named?) {{ let _a = pick(put(1), os) }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in put-first open local",
            format!(
                "{base}{named}fn f(os: Named?) {{ let mut x = None; x = put(1); x = os }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice in put-first open array",
            format!(
                "{base}{named}fn f(os: Named?) {{ let mut a = []; a.push(put(1)); a.push(os) }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice on method",
            format!(
                "{base}{named}struct Caller {{}}\nextend Caller {{\n    fn put<S: Source>(self, _v: S.Item) -> S? {{ None }}\n}}\nfn f(os: Named?) {{ let _a = [Caller().put(1), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice on struct constructor",
            format!(
                "{base}{named}struct Box<S: Source> {{\n    v: S.Item?\n}}\nfn f(b: Box<Named>) {{ let _a = [Box(v: Some(1)), b] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice on enum variant constructor",
            format!(
                "{base}{named}enum E<S: Source> {{\n    A(S.Item)\n    B\n}}\nfn f(e: E<Named>) {{ let _a = [E.A(1), e] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice on struct constructor",
            format!(
                "{base}{named}struct CBox<S: Source> {{\n    v: S.Item?\n}}\nfn f(b: CBox<Named>) {{ let _a = [CBox(v: Some(1)), b] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "compound array broken assoc",
            format!(
                "{base}struct Named: Source {{\n    type Item = [ctring]\n}}\nfn f(os: Named?) {{ let _a = [put(1), os] }}\nfn main() {{}}\n" // spellchecker:disable-line
            ),
            vec![Code::UnknownType],
        ),
        (
            "compound optional broken assoc",
            format!(
                "{base}struct Named: Source {{\n    type Item = ctring?\n}}\nfn f(os: Named?) {{ let _a = [put(1), os] }}\nfn main() {{}}\n" // spellchecker:disable-line
            ),
            vec![Code::UnknownType],
        ),
        (
            "two-assoc call with one valid and one broken",
            "\
interface Pair2 {
    type A
    type B
}
struct Broken2: Pair2 {
    type A = i64
    type B = ctring
}
fn put2<S: Pair2>(_a: S.A, _b: S.B) -> S? {
    None
}
fn f(x: Broken2?) {
    let _a = [put2(1, 2), x]
}
fn main() {}
"
            .to_string(), // spellchecker:disable-line
            vec![Code::UnknownType],
        ),
        (
            "missing assoc choice",
            format!(
                "{base}struct Bad: Source {{}}\nfn f(x: Bad?) {{ let _a = [put(1), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::ConformanceBody],
        ),
        (
            "missing assoc choice with open local",
            format!(
                "{base}struct Bad: Source {{}}\nfn f(x: Bad?) {{ let y = None; let _a = [put(y), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::ConformanceBody],
        ),
        (
            "nested broken assoc",
            "\
interface HasVal {
    type Val
}
interface Outer {
    type Item: HasVal
}
struct BadInner: HasVal {
    type Val = missing
}
struct WrapBad: Outer {
    type Item = BadInner
}
fn put_val<S: Outer>(_v: S.Item.Val) -> S? {
    None
}
fn f(x: WrapBad?) {
    let _a = [put_val(1), x]
}
fn main() {}
"
            .to_string(),
            vec![Code::UnknownType],
        ),
        (
            "real ChoiceLoops",
            format!(
                "{choice_loops}fn f(x: W<Leaf>?) {{ let _a = [put_i(1), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "real ChoiceLoops with open local",
            format!(
                "{choice_loops}fn f(x: W<Leaf>?) {{ let y = None; let _a = [put_i(y), x] }}\nfn g(x: W<Leaf>?) {{ let y = None; let _a = [put_i(y), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "real ChoiceTooDeep",
            format!(
                "{choice_too_deep}fn f(x: W<Outer<Seed>>?) {{ let _a = [put_b(1), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "real ChoiceTooDeep with open local",
            format!(
                "{choice_too_deep}fn f(x: W<Outer<Seed>>?) {{ let y = None; let _a = [put_b(y), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "defaulted int conformance with broken assoc",
            format!(
                "{base}struct Wrap<T> {{\n    v: T\n}}\nextend Wrap<i64>: Source {{\n    type Item = ctring\n}}\nfn f() {{ let _a = [put(1), Some(Wrap(v: 1))] }}\nfn main() {{}}\n" // spellchecker:disable-line
            ),
            vec![Code::UnknownType],
        ),
        (
            "u8 conformance with broken assoc",
            format!(
                "{base}struct Wrap<T> {{\n    v: T\n}}\nextend Wrap<u8>: Source {{\n    type Item = ctring\n}}\nfn f(u: u8) {{ let _a = [put(1), Some(Wrap(v: u))] }}\nfn main() {{}}\n" // spellchecker:disable-line
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with None held arg",
            format!(
                "{base}{named}fn f(os: Named?) {{ let _a = [put(None), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with empty array held arg",
            format!("{base}{named}fn f(os: Named?) {{ let _a = [put([]), os] }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with id(None) held arg",
            format!(
                "{base}{named}fn f(os: Named?) {{ let _a = [put(id(None)), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with open local held arg",
            format!(
                "{base}{named}fn f(os: Named?) {{ let y = None; let _a = [put(y), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with put(put(1)) held arg",
            format!(
                "{base}{named}fn f(os: Named?) {{ let _a = [put(put(1)), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "unknown assoc choice with put(put(None)) held arg",
            format!(
                "{base}{named}fn f(os: Named?) {{ let _a = [put(put(None)), os] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "non-conforming Plain with open local",
            format!(
                "{base}struct Plain {{}}\nfn f(x: Plain?) {{ let y = None; let _a = [put(y), x] }}\nfn main() {{}}\n"
            ),
            vec![Code::NotConform],
        ),
    ];
    for (row, src, expected) in rows {
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, expected, "row `{row}`");
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn nested_held_assoc_arguments_should_settle_outer_before_inner() {
    let base = "\
interface Source {
    type Item
}
struct Good: Source {
    type Item = i64
}
struct Pair: Source {
    type Item = bool
}
struct Str: Source {
    type Item = string
}
struct Wrap<T> {
    v: T
}
fn put<S: Source>(_v: S.Item) -> S? {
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
                "{base}extend Wrap<i64>: Source {{\n    type Item = i64\n}}\nfn f(p: Pair?) {{ let mut y = None; let _a = [put({{ y = put(true); 1 }}), Some(Wrap(v: 1))]; y = p }}\nfn main() {{}}\n"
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
    type Item
}
struct Good: Source {
    type Item = i64
}
struct Pair: Source {
    type Item = Good?
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct Pair: Source {
    type Item = u8
}
struct Wrap<T> {
    v: T
}
extend Wrap<u8>: Source {
    type Item = i64
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct Good: Source {
    type Item = i64
}
struct Mid: Source {
    type Item = Good?
}
struct Outer: Source {
    type Item = Mid?
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct BytePair: Source {
    type Item = u8
}
struct ByteWrap<T> {
    v: T
}
extend ByteWrap<u8>: Source {
    type Item = i64
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Item = i64
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct FloatPair: Source {
    type Item = f64
}
struct FloatWrap<T> {
    v: T
}
extend FloatWrap<f64>: Source {
    type Item = i64
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct Good: Source {
    type Item = i64
}
struct Pair: Source {
    type Item = Good?
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct BytePair: Source {
    type Item = u8
}
struct Wrap<T> {
    v: T
}
extend Wrap<i64>: Source {
    type Item = i64
}
extend Wrap<u8>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Item = i64
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<u8, i64>: Source {
    type Item = i64
}
extend Pair<u8, u8>: Source {
    type Item = u8
}
struct HopA<T> {
    v: T
}
extend HopA<u8>: Source {
    type Item = u8
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct FloatPair: Source {
    type Item = f64
}
struct FloatWrap<T> {
    v: T
}
extend FloatWrap<f64>: Source {
    type Item = i64
}
fn put<S: Source>(_v: S.Item) -> S? {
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
fn nested_held_argument_inside_a_dropped_outer_should_report_only_the_source_error() {
    let base = "\
interface Source {
    type Item
}
struct Pair: Source {
    type Item = bool
}
struct Wrap<T> {
    v: T
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
";
    let named = "\
struct Named: Source {
    type Item = ctring
}
"; // spellchecker:disable-line
    let choice_loops = "\
interface I {
    type A: I
}
struct Leaf: I {
    type A = W<Leaf>
}
struct W<T> {
    v: T
}
extend<T: I> W<T>: I {
    type A = T.A.A
}
fn put_i<T: I>(_v: T.A) -> T? {
    None
}
";
    let choice_too_deep = "\
interface Base {
    type B: Base
}
struct Outer<T> {
    v: T
}
struct W<T> {
    v: T
}
extend<T: Base> Outer<T>: Base {
    type B = W<Outer<Outer<T>>>
}
extend<T: Base> W<T>: Base {
    type B = T.B.B
}
struct Seed: Base {
    type B = Seed
}
fn put_b<T: Base>(_v: T.B) -> T? {
    None
}
";
    let rows: [(&str, String, Vec<Code>); 7] = [
        (
            "nested held arg inside dropped outer in same join",
            format!(
                "{base}{named}fn f(p: Pair?, os: Named?) {{ let mut y = None; let _a = [put({{ y = put(true); 1 }}), {{ y = p; os }}] }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "nested held arg inside dropped outer at final",
            format!(
                "{base}{named}fn f(p: Pair?, os: Named?) {{ let mut y = None; let _a = [put({{ y = put(true); 1 }}), os]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "nested held arg inside ChoiceLoops outer",
            format!(
                "{base}{choice_loops}fn f(p: Pair?, x: W<Leaf>?) {{ let mut y = None; let _a = [put_i({{ y = put(true); 1 }}), x]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "nested held arg inside ChoiceTooDeep outer",
            format!(
                "{base}{choice_too_deep}fn f(p: Pair?, x: W<Outer<Seed>>?) {{ let mut y = None; let _a = [put_b({{ y = put(true); 1 }}), x]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "nested held arg inside non-conforming Wrap<i64>",
            format!(
                "{base}fn f(p: Pair?) {{ let mut y = None; let _a = [put({{ y = put(true); 1 }}), Some(Wrap(v: 1))]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::NotConform],
        ),
        (
            "nested held arg with open local inside non-conforming Wrap<i64>",
            format!(
                "{base}fn f(p: Pair?) {{ let z = None; let mut y = None; let _a = [put({{ y = put(true); z }}), Some(Wrap(v: 1))]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::NotConform],
        ),
        (
            "nested held arg inside unsettled open local",
            format!(
                "{base}fn f(p: Pair?) {{ let mut x = None; let mut y = None; x = put({{ y = put(true); 1 }}); y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::CannotInfer],
        ),
    ];
    for (row, src, expected) in rows {
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, expected, "row `{row}`");
    }
}

#[test]
fn held_assoc_argument_should_keep_its_report_when_the_target_normalizes() {
    let base = "\
interface Source {
    type Item
}
struct Pair: Source {
    type Item = bool
}
struct IntPair: Source {
    type Item = i64
}
struct Plain {}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
";
    let named = "\
struct Named: Source {
    type Item = ctring
}
"; // spellchecker:disable-line
    let rows: [(&str, String, Vec<Code>); 7] = [
        (
            "nested held arg with mismatch inside broken outer, unchanged",
            format!(
                "{base}{named}fn f(p: Pair?, os: Named?) {{ let mut y = None; let _a = [put({{ y = put(\"wrong\"); 1 }}), os]; y = p }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType, Code::Mismatch],
        ),
        (
            "reversed open local, unchanged",
            format!(
                "{base}{named}fn f(os: Named?) {{ let mut x = None; x = os; x = put(1) }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "reversed open array, unchanged",
            format!(
                "{base}{named}fn f(os: Named?) {{ let mut a = []; a.push(os); a.push(put(1)) }}\nfn main() {{}}\n"
            ),
            vec![Code::UnknownType],
        ),
        (
            "valid generic parameter, unchanged",
            format!(
                "{base}fn f<T: Source>(v: T.Item, x: T?) {{ let _a = [put(v), x] }}\nfn main() {{}}\n"
            ),
            vec![],
        ),
        (
            "valid Pair mismatch, unchanged",
            format!("{base}fn f(x: IntPair?) {{ let _a = [put(\"bad\"), x] }}\nfn main() {{}}\n"),
            vec![Code::Mismatch],
        ),
        (
            "direct call to Named, unchanged",
            format!("{base}{named}fn f() -> Named? {{ put(1) }}\nfn main() {{}}\n"),
            vec![Code::UnknownType],
        ),
        (
            "direct call to Plain with open local, unchanged",
            format!("{base}fn f() -> Plain? {{ let y = None; put(y) }}\nfn main() {{}}\n"),
            vec![Code::NotConform],
        ),
    ];
    for (row, src, expected) in rows {
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, expected, "row `{row}`");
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
    type Item
    fn show_item(self, v: Self.Item)
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Item = any Boxed<T>
    fn show_item(self, v: any Boxed<T>) {
        print(v.get())
    }
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
    fn show_item(self, v: u8) { print(v) }
}
struct Carrier<X: Source> {
    item: X.Item?
    host: X?
}
fn put<X: Source>(v: X.Item) -> Carrier<X> {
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
    type Item
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Item = (any Boxed<T>)?
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<X: Source>(_v: X.Item) -> X? {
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
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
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
    type Item: Display
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<i64, i64>: Source {
    type Item = i64
}
extend Pair<i64, u8>: Source {
    type Item = string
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
    type Item: Display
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
    type Item = T.Out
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
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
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
    type Item = u8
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
    type Item
    fn show_item(self, v: Self.Item)
}
struct S {}
extend S: Boxed<u8> {
    fn get(self) -> u8 { 77 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Item = any Boxed<T>
    fn show_item(self, v: any Boxed<T>) {
        print(v.get())
    }
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
    fn show_item(self, v: u8) { print(v) }
}
struct Carrier<X: Source> {
    item: X.Item?
    host: X?
}
fn put<X: Source>(v: X.Item) -> Carrier<X> {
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
    type Item = u8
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
    type Item = T.Out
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
    type Item = T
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
    type Item: Display
}
struct Tag {}
extend Tag: Source<u8> {
    type Item = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source<i64> {
    type Item = u8
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source<i64> {
    type Item = i64
}
extend Clash<u8>: Source<i64> {
    type Item = string
}
fn put<T, S: Source<T>>(_t: T, _v: S.Item) -> S? {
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
    type Item = T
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
    type Item: Display
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Item = T
}
struct ConstU8<T> {
    v: T
}
extend ConstU8<i64>: Source {
    type Item = u8
}
fn put<S: Source>(v: S.Item) -> S? {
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
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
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
fn text<T>(_x: T) -> string {
    \"ok\"
}
";
    let clean_rows: [(&str, String); 5] = [
        (
            "3a_astra2_order1",
            "\
interface Source {
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = string
}
extend Clash<u8>: Source {
    type Item = string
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
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = string
}
extend Clash<u8>: Source {
    type Item = string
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
    type Item = u8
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
    type Item
}
struct S {}
extend S: Boxed<i64> {
    fn get(self) -> i64 { 12345 }
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Source {
    type Item = any Boxed<T>
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
fn put<X: Source>(_v: X.Item) -> X? {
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
    type Item
}
struct Wrap<T> {
    v: T
}
extend<T: Display> Wrap<T>: Has<i64> {
    type Item = any Boxed<T>
}
struct GiveU8 {}
extend GiveU8: Has<i64> {
    type Item = u8
}
fn put<X: Has<i64>>(_v: X.Item) -> X? {
    None
}
fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) {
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
    type Item: Display
}
interface Has<U> {
    type Item
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
}
struct GiveU8 {}
extend GiveU8: Has<i64> {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn bump<T: Has<U>, U>(_a: T, _b: U, mut c: T.Item) {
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

    // Self-referential `Clash<?n1>.Item` binds `n1 = i64`, so passing `n1` to `Item = u8` fails.
    let self_ref_src = "\
interface Source {
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = u8
}
extend Clash<u8>: Source {
    type Item = string
}
fn put<S: Source>(_v: S.Item) -> S? {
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_preserve_existing_valid_and_waiting_cases() {
    let base = "\
interface Source {
    type Item: Display
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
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
";
    let rows: [(&str, String, Vec<Code>); 12] = [
        (
            "wait_only_u8_then_hop_b, unchanged",
            format!(
                "{base}\
struct OnlyU8<T> {{
    v: T
}}
extend OnlyU8<u8>: Source {{
    type Item = string
}}
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [put(\"hi\"), Some(OnlyU8(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            vec![],
        ),
        (
            "concrete_u8_after_clash, unchanged",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let _a = [put(\"hi\"), Some(Clash(v: n1))]
    let x: u8 = n1
    print(x)
}}
"
            ),
            vec![],
        ),
        (
            "partial_phase1b_two_field_pair, unchanged",
            "\
interface Source {
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
struct Gate<K, V> {
    k: K
    v: V
}
extend<V> Gate<u8, V>: Source {
    type Item = V
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
struct OnlyU8<T> {
    v: T
}
extend OnlyU8<u8>: Source {
    type Item = string
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let k = 1
    let x = 2
    let y = 3
    let z = 4
    let w = 5
    let b: u8 = 2
    let _a = [put(Pair(a: b, b: z)), Some(Gate(k: k, v: Pair(a: x, b: y)))]
    let _b = [put(k), Some(Hop(v: w))]
    let _c = [put(\"ok\"), Some(OnlyU8(v: x))]
    print(x)
}
"
            .to_string(),
            vec![],
        ),
        (
            "waiting_bound_on_defaulted_int, unchanged",
            format!(
                "{base}\
interface OnlyU8 {{}}
struct Tag<T> {{
    v: T
}}
extend Tag<u8>: OnlyU8 {{}}
fn need_u8<T: OnlyU8>(_x: T) {{}}
fn main() {{
    let n1 = 5
    need_u8(Tag(v: n1))
    let _a = [put(42), Some(Clash(v: n1))]
}}
"
            ),
            vec![Code::NotConform],
        ),
        (
            "errored_held_arg_on_assoc_skips_default_bind, unchanged",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [put(unknown_var), Some(Clash(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            vec![Code::BindingNotFound],
        ),
        (
            "errored_held_arg_on_non_assoc_skips_default_bind, unchanged",
            format!(
                "{base}\
struct Wrap<T> {{
    v: T
}}
extend<T: Display> Wrap<T>: Source {{
    type Item = T
}}
fn main() {{
    let n1 = 5
    let n2 = 1
    let _a = [put(unknown_var), Some(Wrap(v: n1))]
    let _b = [put(n1), Some(HopB(v: n2))]
}}
"
            ),
            vec![Code::BindingNotFound],
        ),
        (
            "concrete_unnormalizable_after_default_drops_cleanly, unchanged",
            format!(
                "{base}\
struct OnlyU8<T> {{
    v: T
}}
extend OnlyU8<u8>: Source {{
    type Item = string
}}
fn main() {{
    let n1 = 5
    let _a = [put(42), Some(Clash(v: n1))]
    let _b = [put(\"hi\"), Some(OnlyU8(v: n1))]
}}
"
            ),
            vec![Code::NotConform],
        ),
        (
            "conflicted_int_before_final_reports_once, unchanged",
            format!(
                "{base}\
fn main() {{
    let n1 = 5
    let _: u8 = n1
    let _: f64 = n1
    let _a = [put(42), Some(Clash(v: n1))]
}}
"
            ),
            vec![Code::Mismatch],
        ),
        (
            "concrete_conflict_during_final_drops_dependent_held_cleanly, unchanged",
            "\
interface Source {
    type Item
}
struct ConstU8 {}
extend ConstU8: Source {
    type Item = u8
}
struct ConstF64 {}
extend ConstF64: Source {
    type Item = f64
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64?
}
extend Clash<u8>: Source {
    type Item = string?
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let n1 = 5
    let opt1 = None
    let opt2 = None
    let opt3 = None
    let _a = [put(n1), opt1]
    let _b = [put(n1), opt2]
    let _c = [put(opt3), Some(Clash(v: n1))]
    let _d1 = [opt1, Some(ConstU8())]
    let _d2 = [opt2, Some(ConstF64())]
}
"
            .to_string(),
            vec![Code::Mismatch],
        ),
        (
            "non_assoc_u8_in_final_binds_clash_int, unchanged",
            format!(
                "{base}\
struct Wrap<T> {{
    v: T
}}
extend<T: Display> Wrap<T>: Source {{
    type Item = T
}}
fn main() {{
    let n1 = 5
    let v: u8 = 7
    let opt = None
    let _a = [put(v), opt]
    let _b = [put(\"hi\"), Some(Clash(v: n1))]
    let _c = [opt, Some(Wrap(v: n1))]
}}
"
            ),
            vec![],
        ),
        (
            "pair_any_and_int_unlocked_by_concrete_any, unchanged",
            "\
interface Source {
    type Item: Display
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<i64?, i64>: Source {
    type Item = string
}
struct ConstOpt {}
extend ConstOpt: Source {
    type Item = i64?
}
fn put<S: Source>(v: S.Item) -> S? {
    print(v)
    None
}
fn main() {
    let opt = None
    let opt2 = None
    let n1 = 5
    let _a = [put(\"ok\"), Some(Pair(a: opt, b: n1))]
    let _b = [put(opt), opt2]
    let _c = [opt2, Some(ConstOpt())]
}
"
            .to_string(),
            vec![],
        ),
        (
            "pair_int_and_any_open_conformance_wakes_on_u8, unchanged",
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
fn main() {
    let n1 = 5
    let n2 = 1
    let opt = None
    let _a = [put(opt), Some(Pair(a: n1, b: opt))]
    let _b = [put(n1), Some(HopB(v: n2))]
}
"
            .to_string(),
            vec![],
        ),
    ];
    for (row, src, expected) in rows {
        let (_, ds) = checked(&src);
        let got: Vec<Code> = errors(&src, &ds).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, expected, "row `{row}`");
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_wake_on_closed_children_and_union_bind_batches() {
    let rows: [(&str, &str); 5] = [
        (
            "1a_pair_opt_any_int",
            "\
interface Source {
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
extend<A, B> Pair<A, B>: Source {
    type Item = Pair<A, B>
}
struct ConstOpt {}
extend ConstOpt: Source {
    type Item = i64?
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let opt = None
    let opt2 = None
    let n1 = 5
    let _a = [put(Pair(a: Some(1), b: 3)), Some(Pair(a: opt, b: n1))]
    let _b = [put(opt), opt2]
    let _c = [opt2, Some(ConstOpt())]
}
",
        ),
        (
            "1b_pair_arr_any_int",
            "\
interface Source {
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
extend<A, B> Pair<A, B>: Source {
    type Item = Pair<A, B>
}
struct ConstArr {}
extend ConstArr: Source {
    type Item = [i64]
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let xs = []
    let opt2 = None
    let n1 = 5
    let _a = [put(Pair(a: [1], b: 3)), Some(Pair(a: xs, b: n1))]
    let _b = [put(xs), opt2]
    let _c = [opt2, Some(ConstArr())]
}
",
        ),
        (
            "1c_pair_nested_any_int",
            "\
interface Source {
    type Item
}
struct Pair<A, B> {
    a: A
    b: B
}
extend<A, B> Pair<A, B>: Source {
    type Item = Pair<A, B>
}
struct ConstNested {}
extend ConstNested: Source {
    type Item = [[i64]?]
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let xs = [None]
    let opt2 = None
    let n1 = 5
    let _a = [put(Pair(a: [Some([1])], b: 3)), Some(Pair(a: xs, b: n1))]
    let _b = [put(xs), opt2]
    let _c = [opt2, Some(ConstNested())]
}
",
        ),
        (
            "1d_pair_exact_no_i64_assoc_and_int",
            "\
interface Inner {
    type Out
}
interface Source {
    type Item
}
struct Box<T> {
    v: T
}
struct Outer<T> {
    v: T
}
extend Outer<Box<u8>>: Inner {
    type Out = string
}
struct Pair<A, B> {
    a: A
    b: B
}
extend<T: Inner, N> Pair<T, N>: Source {
    type Item = Pair<T.Out, N>
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let a = 1
    let n = 2
    let w = 3
    let _e1 = [put(Pair(a: \"ok\", b: 3)), Some(Pair(a: Outer(v: Box(v: a)), b: n))]
    let _e2 = [put(a), Some(Hop(v: w))]
}
",
        ),
        (
            "2_union_then_bind_batch",
            "\
interface Plain {
    type Item
}
struct Box<T> {
    v: T
}
struct Pair<X, Y> {
    x: X
    y: Y
}
struct Two<S, F> {
    s: S
    f: F
}
struct BoxWrap<T> {
    v: T
}
extend<T> BoxWrap<T>: Plain {
    type Item = Box<T>
}
struct GiveTwo<G, N, M> {
    g: G
    n: N
    m: M
}
extend<N, M> GiveTwo<u8, N, M>: Plain {
    type Item = Two<Pair<N, M>, N>
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Plain {
    type Item = u8
}
fn put<S: Plain>(_v: S.Item) -> S? {
    None
}
fn main() {
    let b = None
    let b1 = None
    let b2 = None
    let _u = [b, b1, b2]
    let a = None
    let n1 = 1
    let m = 1
    let g = 1
    let w = 1
    if let Some(bv) = b {
        if let Some(av) = a {
            let _q = [put(Box(v: Pair(x: 1, y: 1))), Some(BoxWrap(v: Pair(x: bv, y: m)))]
            let _p = [put(Box(v: Pair(x: 1, y: 1))), Some(BoxWrap(v: av))]
            let _k = [put(Two(s: av, f: bv)), Some(GiveTwo(g: g, n: n1, m: m))]
            let _gate = [put(g), Some(Hop(v: w))]
        }
    }
}
",
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in rows {
        let (program, ds) = checked(src);
        let errs = errors(src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
fn final_held_default_should_accept_shared_same_pair_dag_and_exact_box_retry() {
    use std::fmt::Write as _;

    // 5_same_pair_dag_26: 26-deep shared Pair DAG checks in milliseconds via `seen_eq`.
    let mut dag = String::from(
        "interface Source {\n    type Item\n}\n\
         struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
         extend<T> Pair<T, T>: Source {\n    type Item = i64\n}\n\
         fn put<S: Source>(_v: S.Item) -> S? {\n    None\n}\n\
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
    type Item: Display
}
struct Box<T> {
    v: T
}
struct Pair<A, B> {
    a: A
    b: B
}
extend Pair<Box<u8>, i64>: Source {
    type Item = u8
}
struct HopB<T> {
    v: T
}
extend HopB<i64>: Source {
    type Item = u8
}
struct Clash<T> {
    v: T
}
extend Clash<i64>: Source {
    type Item = i64
}
extend Clash<u8>: Source {
    type Item = string
}
fn put<S: Source>(_v: S.Item) -> S? {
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_normalize_nested_default_assoc_arguments() {
    let rows: [(&str, &str); 3] = [
        (
            "4a_nested_default_assoc_arg",
            "\
interface I0 {
    type Out
}
interface I1 {
    type Item: Display
}
interface Source {
    type Item: Display
}
struct Box2<A, B> {
    a: A
    b: B
}
extend Box2<u8, i64>: I0 {
    type Out = u8
}
struct Box1<A, B> {
    a: A
    b: B
}
extend Box1<u8, u8>: I1 {
    type Item = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
fn mk_box1<T: I0, Z>(_t: T, _z: Z) -> Box1<T.Out, Z>? {
    None
}
fn put1<S: I1>(_v: S.Item) -> S? {
    None
}
fn puts<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let c: u8 = 1
    let d = 1
    let z = 1
    let w2 = 1
    let _e1 = [put1(1), mk_box1(Box2(a: c, b: d), z)]
    let _e3 = [puts(z), Some(Hop(v: w2))]
}
",
        ),
        (
            "4b_nested_default_iface_arg",
            "\
interface I0 {
    type Out
}
interface I1<A, B> {
    type Item: Display
}
interface Source {
    type Item: Display
}
struct Box2<A, B> {
    a: A
    b: B
}
extend Box2<u8, i64>: I0 {
    type Out = u8
}
struct Tag {}
extend Tag: I1<u8, u8> {
    type Item = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
fn put1<T: I0, Z, S: I1<T.Out, Z>>(_t: T, _z: Z, _v: S.Item) -> S? {
    None
}
fn puts<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let c: u8 = 1
    let d = 1
    let z = 1
    let w2 = 1
    let _e1 = [put1(Box2(a: c, b: d), z, 1), Some(Tag())]
    let _e3 = [puts(z), Some(Hop(v: w2))]
}
",
        ),
        (
            "4c_nested_default_assoc_compound_sibling",
            "\
interface I0 {
    type Out
}
interface I1 {
    type Item: Display
}
interface Source {
    type Item: Display
}
struct Box<T> {
    v: T
}
struct Box2<A, B> {
    a: A
    b: B
}
extend Box2<u8, i64>: I0 {
    type Out = u8
}
struct Box1<A, B> {
    a: A
    b: B
}
extend Box1<u8, Box<u8>>: I1 {
    type Item = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
fn mk_box1<T: I0, Z>(_t: T, _z: Z) -> Box1<T.Out, Box<Z>>? {
    None
}
fn put1<S: I1>(_v: S.Item) -> S? {
    None
}
fn puts<S: Source>(_v: S.Item) -> S? {
    None
}
fn main() {
    let c: u8 = 1
    let d = 1
    let z = 1
    let w2 = 1
    let _e1 = [put1(1), mk_box1(Box2(a: c, b: d), z)]
    let _e3 = [puts(z), Some(Hop(v: w2))]
}
",
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in rows {
        let (program, ds) = checked(src);
        let errs = errors(src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
    reason = "end-to-end Sisu cases for generic witness args, assoc wakeups, and errored default-assoc targets"
)]
fn final_held_default_should_handle_generic_iface_args_assoc_witness_and_errored_default_assoc() {
    // Generic conformance with interface type arguments (`Box<T>: Into<T>`).
    let iface_args_src = "\
interface Into<U> {
    type Out
}
interface Source {
    type Item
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
    type Item = u8
}
fn put_into<U, S: Into<U>>(_u: U, _v: S.Out) -> S? {
    None
}
fn puts<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
interface Source {
    type Item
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
    type Item = u8
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8?
}
fn mk_outer<T: Inner, Z>(_t: T, _z: Z) -> OuterBox<T.Out, Z>? {
    None
}
fn put_outer<S: Outer>(_v: S.Item) -> S? {
    None
}
fn puts<S: Source>(_v: S.Item) -> S? {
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
    type Item
}
struct Hop<T> {
    v: T
}
extend Hop<i64>: Source {
    type Item = u8
}
fn put<S: Source>(_v: S.Item) -> S? {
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
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn final_held_default_should_preserve_generic_int_params_in_nested_default_assoc() {
    // Regression row that fails `E0032` on `origin/main` and succeeds after `#905`.
    let regression_rows: [(&str, &str); 1] = [(
        "nested_generic_param_preserved_for_u8_arg",
        "\
interface I0 { type Out }
interface I1 { type Item }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<T> { v: T }
extend<T: I0> Outer<T>: I1 { type Item = T.Out }
fn put<S: I1>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let u: u8 = 2
    let _a = [put(u), Some(Outer(v: Wrap(a: k, b: y)))]
}
",
    )];
    // Control rows that pass both before and after `#905`.
    let control_rows: [(&str, &str); 17] = [
        (
            "wrap_generic_outer",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "wrap_exact_outer",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "box_wrap_exact_outer",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Box<T> { v: T }
struct Outer<A, B> { a: A; b: B }
extend Outer<Box<u8>, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<Box<T.Out>, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "holder_default_generic_outer",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = i64 }
extend<B> Wrap<u8, B>: I0 { type Out = u8 }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(k), Some(Hop(v: w))]
}
",
        ),
        (
            "holder_default_exact_outer",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = i64 }
extend<B> Wrap<u8, B>: I0 { type Out = u8 }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(k), Some(Hop(v: w))]
}
",
        ),
        (
            "speculative_wait_generic",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<string, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(k), Some(Hop(v: w))]
}
",
        ),
        (
            "speculative_wait_exact",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend Outer<string, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(k), Some(Hop(v: w))]
}
",
        ),
        (
            "exact_no_i64_wrap",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0>(_t: T) -> Outer<T.Out, string>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y))]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "exact_iface_arg_i64",
            "\
interface I0 { type Out }
interface I1<Arg> { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Tag<T> { v: T }
extend Tag<u8>: I1<i64> { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_tag<T: I0>(_t: T) -> Tag<T.Out>? { None }
fn put1<A, S: I1<A>>(_v: S.Item, _a: A) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let a = 1
    let w = 1
    let _e1 = [put1(1, a), mk_tag(Wrap(a: k, b: y))]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "same3_i64_xy",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Same3<K, A, B> { k: K; a: A; b: B }
extend<T> Same3<i64, T, T>: I0 { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let x = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Same3(k: k, a: x, b: y), z)]
    let _e2 = [puts(x), Some(Hop(v: w1))]
    let _e3 = [puts(y), Some(Hop(v: w2))]
}
",
        ),
        (
            "same3_i64_yx",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Same3<K, A, B> { k: K; a: A; b: B }
extend<T> Same3<i64, T, T>: I0 { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let x = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Same3(k: k, a: x, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w1))]
    let _e3 = [puts(x), Some(Hop(v: w2))]
}
",
        ),
        (
            "param_target_and_iface_arg",
            "\
interface I0<Arg> { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Box2<K, T> { k: K; v: T }
extend<T> Box2<i64, T>: I0<T> { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, T: I0<A>, Z>(_t: T, _a: A, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let x = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Box2(k: k, v: x), y, z)]
    let _e2 = [puts(x), Some(Hop(v: w1))]
    let _e3 = [puts(y), Some(Hop(v: w2))]
}
",
        ),
        (
            "multi_speculative_root_reset",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend Wrap<i64, i64>: I0 { type Out = string }
extend<B> Wrap<u8, B>: I0 { type Out = u8 }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(k), Some(Hop(v: w))]
}
",
        ),
        (
            "multi_speculative_root_bind_y_then_k",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend Wrap<i64, i64>: I0 { type Out = string }
extend<B> Wrap<u8, B>: I0 { type Out = u8 }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k, b: y)), z)]
    let _e2 = [puts(y), Some(Hop(v: w1))]
    let _e3 = [puts(k), Some(Hop(v: w2))]
}
",
        ),
        (
            "exact_conformance_array",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend Outer<[u8], i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<[T.Out], Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "exact_conformance_optional",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend Outer<u8?, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out?, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
        (
            "exact_conformance_enum_any",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
interface Tag<T> {}
enum BoxE<T> { One(T) }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
struct Outer<A, B> { a: A; b: B }
extend Outer<BoxE<any Tag<u8>>, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<BoxE<any Tag<T.Out>>, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Wrap(a: k, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w))]
}
",
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in regression_rows.into_iter().chain(control_rows) {
        let (program, ds) = checked(src);
        let errs = errors(src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
fn final_held_default_should_accept_competing_exact_conformance_and_same_param_controls() {
    let rows: [(&str, &str); 8] = [
        (
            "same_u8_xy_order",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Same<A, B> { a: A; b: B }
extend<T> Same<T, T>: I0 { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Same(a: x, b: y), z)]
    let _e2 = [puts(x), Some(Hop(v: w1))]
    let _e3 = [puts(y), Some(Hop(v: w2))]
}
",
        ),
        (
            "same_u8_yx_order",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Same<A, B> { a: A; b: B }
extend<T> Same<T, T>: I0 { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let y = 1
    let z = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Same(a: x, b: y), z)]
    let _e2 = [puts(y), Some(Hop(v: w1))]
    let _e3 = [puts(x), Some(Hop(v: w2))]
}
",
        ),
        (
            "same_i64_z_u8",
            "\
interface I0 { type Out }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Same<A, B> { a: A; b: B }
extend<T> Same<T, T>: I0 { type Out = T }
struct Outer<A, B> { a: A; b: B }
extend Outer<i64, u8>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: I0, Z>(_t: T, _z: Z) -> Outer<T.Out, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let y = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), mk_outer(Same(a: x, b: y), z)]
    let _e2 = [puts(z), Some(Hop(v: w))]
}
",
        ),
        (
            "competing_exact_z_string",
            "\
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Outer<A, B> { a: A; b: B }
extend Outer<i64, string>: I1 { type Item = u8 }
extend Outer<u8, i64>: I1 { type Item = string }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = string }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let z = None
    let w = 1
    if let Some(zv) = z {
        let _e1 = [put1(1), Some(Outer(a: x, b: zv))]
        let _e2 = [puts(zv), Some(Hop(v: w))]
    }
}
",
        ),
        (
            "competing_exact_x_u8",
            "\
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Outer<A, B> { a: A; b: B }
extend Outer<i64, string>: I1 { type Item = string }
extend Outer<u8, i64>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), Some(Outer(a: x, b: z))]
    let _e2 = [puts(x), Some(Hop(v: w))]
}
",
        ),
        (
            "competing_exact_z_u8_both_int",
            "\
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Outer<A, B> { a: A; b: B }
extend Outer<i64, u8>: I1 { type Item = u8 }
extend Outer<u8, i64>: I1 { type Item = string }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), Some(Outer(a: x, b: z))]
    let _e2 = [puts(z), Some(Hop(v: w))]
}
",
        ),
        (
            "default_exact_vs_generic",
            "\
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Outer<A, B> { a: A; b: B }
extend Outer<i64, u8>: I1 { type Item = string }
extend<Z> Outer<u8, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let x = 1
    let z = 1
    let w = 1
    let _e1 = [put1(1), Some(Outer(a: x, b: z))]
    let _e2 = [puts(x), Some(Hop(v: w))]
}
",
        ),
        (
            "speculative_root_unioned_then_bound",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, B> { a: A; b: B }
extend<Z> Outer<string, Z>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<T: IMid, Z>(_t: T, _z: Z) -> Outer<T.Mid, Z>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let g = 1
    let k1 = 1
    let k2 = 1
    let y = 1
    let z = 1
    let w = 1
    let _u = [k1, k2]
    let _e1 = [put1(1), mk_outer(Holder(g: g, t: Wrap(a: k1, b: y)), z)]
    let _e2 = [puts(k2), Some(Hop(v: w))]
}
",
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in rows {
        let (program, ds) = checked(src);
        let errs = errors(src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
fn final_held_default_should_retry_multi_branch_open_argument_controls() {
    let rows: [(&str, &str); 7] = [
        (
            "fork_spec_mismatch",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, B> { a: A; c: C; b: B }
extend Outer<Pair<i64, i64>, bool, i64>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T: IMid>(_p: Pair<A, X>, _c: u8, _t: T) -> Outer<Pair<A, X>, u8, T.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g = 1
    let k = 1
    let y = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g, t: Wrap(a: k, b: y)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k), Some(Hop(v: w2))]
}
",
        ),
        (
            "fork_spec_wait",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = B }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, B> { a: A; c: C; b: B }
extend Outer<Pair<i64, i64>, bool, i64>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T: IMid>(_p: Pair<A, X>, _c: u8, _t: T) -> Outer<Pair<A, X>, u8, T.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g = 1
    let k = 1
    let y = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g, t: Wrap(a: k, b: y)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k), Some(Hop(v: w2))]
}
",
        ),
        (
            "fork_multi_spec_anyroot_k2_then_k1",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, D, E> { a: A; c: C; d: D; e: E }
extend Outer<Pair<i64, i64>, bool, bool, bool>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, string, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T1: IMid, T2: IMid>(_p: Pair<A, X>, _c: u8, _t1: T1, _t2: T2) -> Outer<Pair<A, X>, u8, T1.Mid, T2.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g1 = 1
    let k1 = 1
    let y1 = 1
    let g2 = 1
    let k2 = 1
    let y2 = 1
    let w1 = 1
    let w2 = 1
    let w3 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g1, t: Wrap(a: k1, b: y1)), Holder(g: g2, t: Wrap(a: k2, b: y2)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k2), Some(Hop(v: w2))]
    let _e4 = [puts(k1), Some(Hop(v: w3))]
}
",
        ),
        (
            "fork_multi_spec_anyroot_k1_then_k2",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, D, E> { a: A; c: C; d: D; e: E }
extend Outer<Pair<i64, i64>, bool, bool, bool>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, string, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T1: IMid, T2: IMid>(_p: Pair<A, X>, _c: u8, _t1: T1, _t2: T2) -> Outer<Pair<A, X>, u8, T1.Mid, T2.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g1 = 1
    let k1 = 1
    let y1 = 1
    let g2 = 1
    let k2 = 1
    let y2 = 1
    let w1 = 1
    let w2 = 1
    let w3 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g1, t: Wrap(a: k1, b: y1)), Holder(g: g2, t: Wrap(a: k2, b: y2)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k1), Some(Hop(v: w2))]
    let _e4 = [puts(k2), Some(Hop(v: w3))]
}
",
        ),
        (
            "fork_multi_spec_second_mismatch",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, D, E> { a: A; c: C; d: D; e: E }
extend Outer<Pair<i64, i64>, bool, bool, bool>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, bool, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T1: IMid, T2: IMid>(_p: Pair<A, X>, _c: u8, _t1: T1, _t2: T2) -> Outer<Pair<A, X>, u8, T1.Mid, T2.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g1 = 1
    let k1 = 1
    let y1 = 1
    let g2 = 1
    let k2 = 1
    let y2 = 1
    let w1 = 1
    let w2 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g1, t: Wrap(a: k1, b: y1)), Holder(g: g2, t: Wrap(a: k2, b: y2)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k2), Some(Hop(v: w2))]
}
",
        ),
        (
            "nested_fork_spec_local_reset",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, D, B, C2, E> { a: A; c: C; d: D; b: B; c2: C2; e: E }
extend Outer<Pair<i64, i64>, bool, bool, Pair<i64, i64>, bool, char>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, bool, Pair<i64, i64>, bool, char>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, bool, Pair<u8, i64>, u8, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T1: IMid, B, Y, T2: IMid>(_p: Pair<A, X>, _c: u8, _t1: T1, _q: Pair<B, Y>, _c2: u8, _t2: T2) -> Outer<Pair<A, X>, u8, T1.Mid, Pair<B, Y>, u8, T2.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g1 = 1
    let k1 = 1
    let y1 = 1
    let b = 1
    let x2 = 1
    let g2 = 1
    let k2 = 1
    let y2 = 1
    let w1 = 1
    let w2 = 1
    let w3 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g1, t: Wrap(a: k1, b: y1)), Pair(a: b, b: x2), 1, Holder(g: g2, t: Wrap(a: k2, b: y2)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(b), Some(Hop(v: w2))]
    let _e4 = [puts(k2), Some(Hop(v: w3))]
}
",
        ),
        (
            "nested_fork_inherited_invalidation",
            "\
interface I0 { type Out }
interface IMid { type Mid }
interface I1 { type Item: Display }
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<A, B> { a: A; b: B }
extend<B> Wrap<i64, B>: I0 { type Out = bool }
extend<B> Wrap<u8, B>: I0 { type Out = string }
struct Holder<G, T> { g: G; t: T }
extend<T: I0> Holder<i64, T>: IMid { type Mid = T.Out }
struct Outer<A, C, D, B, E> { a: A; c: C; d: D; b: B; e: E }
extend Outer<Pair<i64, i64>, bool, bool, Pair<i64, i64>, char>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, bool, Pair<i64, i64>, char>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, bool, Pair<u8, i64>, char>: I1 { type Item = string }
extend Outer<Pair<u8, i64>, u8, string, Pair<u8, i64>, string>: I1 { type Item = u8 }
struct Hop<T> { v: T }
extend Hop<i64>: Source { type Item = u8 }
fn mk_outer<A, X, T1: IMid, B, Y, T2: IMid>(_p: Pair<A, X>, _c: u8, _t1: T1, _q: Pair<B, Y>, _t2: T2) -> Outer<Pair<A, X>, u8, T1.Mid, Pair<B, Y>, T2.Mid>? { None }
fn put1<S: I1>(_v: S.Item) -> S? { None }
fn puts<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let x = 1
    let g1 = 1
    let k1 = 1
    let y1 = 1
    let b = 1
    let x2 = 1
    let g2 = 1
    let k2 = 1
    let y2 = 1
    let w1 = 1
    let w2 = 1
    let w3 = 1
    let w4 = 1
    let _e1 = [put1(1), mk_outer(Pair(a: a, b: x), 1, Holder(g: g1, t: Wrap(a: k1, b: y1)), Pair(a: b, b: x2), Holder(g: g2, t: Wrap(a: k2, b: y2)))]
    let _e2 = [puts(a), Some(Hop(v: w1))]
    let _e3 = [puts(k1), Some(Hop(v: w2))]
    let _e4 = [puts(b), Some(Hop(v: w3))]
    let _e5 = [puts(k2), Some(Hop(v: w4))]
}
",
        ),
    ];
    let mut red = Vec::new();
    for (row, src) in rows {
        let (program, ds) = checked(src);
        let errs = errors(src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
#[expect(clippy::too_many_lines, reason = "a table of depth-26 rows")]
fn final_held_default_should_accept_depth_26_shared_dag_exact_conformances() {
    use std::fmt::Write as _;

    let dag_defs = |prefix: &str, leaf: &str, depth: usize| {
        let mut s = format!("type {prefix}0 = {leaf}\n");
        for i in 1..=depth {
            writeln!(
                s,
                "type {prefix}{i} = Pair<{prefix}{}, {prefix}{}>",
                i - 1,
                i - 1
            )
            .expect("writing to a string should not fail");
        }
        s
    };

    let p26_i64 = dag_defs("P", "i64", 26);
    let p26_u8 = dag_defs("P", "u8", 26);
    let q26_u8 = dag_defs("Q", "u8", 26);

    let dag_exact_valid_26 = format!(
        "interface Source {{ type Item: Display }}\n\
         interface Feed {{ type Out }}\n\
         struct Pair<A, B> {{ a: A; b: B }}\n\
         struct Hop<T> {{ v: T }}\n\
         {p26_i64}\
         extend P26: Source {{ type Item = u8 }}\n\
         extend Hop<i64>: Feed {{ type Out = P25 }}\n\
         fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
         fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
         fn mk<T>(_x: T) -> Pair<P25, T>? {{ None }}\n\
         fn main() {{\n\
             let opt = None\n\
             let w = 1\n\
             if let Some(v) = opt {{\n\
                 let _a = [put(1), mk(v)]\n\
                 let _b = [feed(v), Some(Hop(v: w))]\n\
             }}\n\
         }}\n"
    );

    let dag_exact_u8_26 = format!(
        "interface Source {{ type Item: Display }}\n\
         interface Feed {{ type Out }}\n\
         struct Pair<A, B> {{ a: A; b: B }}\n\
         struct Hop<T> {{ v: T }}\n\
         {p26_u8}\
         extend P26: Source {{ type Item = u8 }}\n\
         extend Hop<i64>: Feed {{ type Out = P25 }}\n\
         fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
         fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
         fn mk<T>(_x: T) -> Pair<P25, T>? {{ None }}\n\
         fn main() {{\n\
             let opt = None\n\
             let w = 1\n\
             if let Some(v) = opt {{\n\
                 let _a = [put(1), mk(v)]\n\
                 let _b = [feed(v), Some(Hop(v: w))]\n\
             }}\n\
         }}\n"
    );

    let dag_exact_competing_26 = format!(
        "interface Source {{ type Item: Display }}\n\
         interface Feed {{ type Out }}\n\
         struct Pair<A, B> {{ a: A; b: B }}\n\
         struct Hop<T> {{ v: T }}\n\
         {p26_i64}{q26_u8}\
         extend P26: Source {{ type Item = string }}\n\
         extend Q26: Source {{ type Item = u8 }}\n\
         extend Hop<i64>: Feed {{ type Out = Q25 }}\n\
         fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
         fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
         fn mk<T>(_x: T) -> Pair<Q25, T>? {{ None }}\n\
         fn main() {{\n\
             let opt = None\n\
             let w = 1\n\
             if let Some(v) = opt {{\n\
                 let _a = [put(1), mk(v)]\n\
                 let _b = [feed(v), Some(Hop(v: w))]\n\
             }}\n\
         }}\n"
    );

    let mut dup_chain = String::from("    let g0 = 1\n");
    for i in 1..=26 {
        writeln!(dup_chain, "    let g{i} = dup(g{})", i - 1)
            .expect("writing to a string should not fail");
    }
    let dag_exact_open_got_26 = format!(
        "interface Source {{ type Item: Display }}\n\
         struct Pair<A, B> {{ a: A; b: B }}\n\
         {p26_i64}\
         extend P26: Source {{ type Item = u8 }}\n\
         fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
         fn dup<T>(x: T) -> Pair<T, T> {{ Pair(a: x, b: x) }}\n\
         fn main() {{\n\
         {dup_chain}\
             let _a = [put(1), Some(g26)]\n\
         }}\n"
    );

    let dag_exact_right_diff_26 = format!(
        "interface Source {{ type Item: Display }}\n\
         interface Feed {{ type Out }}\n\
         struct Pair<A, B> {{ a: A; b: B }}\n\
         struct Hop<T> {{ v: T }}\n\
         {p26_i64}{q26_u8}\
         extend Pair<P26, P26>: Source {{ type Item = string }}\n\
         extend Pair<P26, Q26>: Source {{ type Item = u8 }}\n\
         extend Hop<i64>: Feed {{ type Out = Q26 }}\n\
         fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
         fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
         fn mk<T>(_x: T) -> Pair<P26, T>? {{ None }}\n\
         fn main() {{\n\
             let opt = None\n\
             let w = 1\n\
             if let Some(v) = opt {{\n\
                 let _a = [put(1), mk(v)]\n\
                 let _b = [feed(v), Some(Hop(v: w))]\n\
             }}\n\
         }}\n"
    );

    let rows = [
        ("dag_exact_valid_26", dag_exact_valid_26),
        ("dag_exact_u8_26", dag_exact_u8_26),
        ("dag_exact_competing_26", dag_exact_competing_26),
        ("dag_exact_open_got_26", dag_exact_open_got_26),
        ("dag_exact_right_diff_26", dag_exact_right_diff_26),
    ];
    let mut red = Vec::new();
    for (row, src) in rows {
        let (program, ds) = checked(&src);
        let errs = errors(&src, &ds);
        if !errs.is_empty() || program.is_none() {
            red.push(format!("row `{row}`: found errors {errs:?}"));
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
fn generic_alias_pattern_with_fewer_optional_layers_should_report_mismatch() {
    for (row, src, expected) in [
        (
            "enum_alias_opt_on_plain",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    match x {\n",
                "        EOpt.A(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9))],
        ),
        (
            "opt2_alias_on_opt1",
            concat!(
                "type Opt2<T> = T??\n",
                "fn main() {\n",
                "    let y: i64? = Some(1)\n",
                "    match y {\n",
                "        Opt2.Some(v) => print(v)\n",
                "        Opt2.None => print(0)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (5, 9)), (Code::Mismatch, (6, 9))],
        ),
        (
            "opt3_alias_on_opt2",
            concat!(
                "type Opt3<T> = T???\n",
                "fn main() {\n",
                "    let y: i64?? = Some(Some(1))\n",
                "    match y {\n",
                "        Opt3.Some(v) => print(v == None)\n",
                "        Opt3.None => print(false)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (5, 9)), (Code::Mismatch, (6, 9))],
        ),
        (
            "array_opt_alias_on_plain",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EArrOpt<T> = E<[T?]>\n",
                "fn main() {\n",
                "    let x: E<[i64]> = E.A([1])\n",
                "    match x {\n",
                "        EArrOpt.A(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9))],
        ),
        (
            "struct_opt_alias_on_plain",
            concat!(
                "struct Box<T> { v: T }\n",
                "enum E<T> { A(T) }\n",
                "type EBoxOpt<T> = E<Box<T?>>\n",
                "fn main() {\n",
                "    let x: E<Box<i64>> = E.A(Box(v: 1))\n",
                "    match x {\n",
                "        EBoxOpt.A(v) => print(v.v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (7, 9))],
        ),
        (
            "struct_opt_alias_on_plain",
            concat!(
                "struct Box<T> { v: T }\n",
                "enum E<T> { A(T) }\n",
                "type EBoxOpt<T> = E<Box<T?>>\n",
                "fn main() {\n",
                "    let x: E<Box<i64>> = E.A(Box(v: 1))\n",
                "    match x {\n",
                "        EBoxOpt.A(v) => print(v.v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (7, 9))],
        ),
        (
            "any_opt_alias_on_plain",
            concat!(
                "interface I<T> { fn get(self) -> T }\n",
                "struct C: I<i64> { fn get(self) -> i64 { 1 } }\n",
                "enum E<T> { A(T) }\n",
                "type EAnyOpt<T> = E<any I<T?>>\n",
                "fn main() {\n",
                "    let x: E<any I<i64>> = E.A(C())\n",
                "    match x {\n",
                "        EAnyOpt.A(_) => print(1)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (8, 9))],
        ),
        (
            "repeated_param_opt_alias_on_plain",
            concat!(
                "enum P<A, B> { Pair(A, B) }\n",
                "type SameOpt<T> = P<T?, T>\n",
                "fn main() {\n",
                "    let x: P<i64, i64> = P.Pair(1, 2)\n",
                "    match x {\n",
                "        SameOpt.Pair(a, b) => print(a + b)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9))],
        ),
        (
            "two_param_alias_one_opt_on_plain",
            concat!(
                "enum P<A, B> { Pair(A, B) }\n",
                "type TwoOpt<A, B> = P<A?, B>\n",
                "fn main() {\n",
                "    let x: P<i64, string> = P.Pair(1, \"hi\")\n",
                "    match x {\n",
                "        TwoOpt.Pair(a, b) => {\n",
                "            print(a)\n",
                "            print(b)\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9))],
        ),
        (
            "chained_opt_aliases_on_opt1",
            concat!(
                "type A<T> = T?\n",
                "type B<T> = A<T>?\n",
                "fn main() {\n",
                "    let y: i64? = Some(1)\n",
                "    match y {\n",
                "        B.Some(v) => print(v)\n",
                "        B.None => print(0)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9)), (Code::Mismatch, (7, 9))],
        ),
        (
            "or_pattern_eopt_on_plain",
            concat!(
                "enum E<T> { A(T); B(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    match x {\n",
                "        EOpt.A(v) | EOpt.B(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9)), (Code::Mismatch, (6, 21))],
        ),
        (
            "if_let_opt2_on_opt1",
            concat!(
                "type Opt2<T> = T??\n",
                "fn main() {\n",
                "    let y: i64? = Some(1)\n",
                "    if let Opt2.Some(v) = y {\n",
                "        print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (4, 12))],
        ),
        (
            "let_else_eopt_on_plain",
            concat!(
                "enum E<T> { A(T); B }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    let EOpt.A(v) = x else { return }\n",
                "    print(v)\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (5, 9))],
        ),
        (
            "while_let_eopt_on_plain",
            concat!(
                "enum E<T> { A(T); B }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    while let EOpt.A(v) = x {\n",
                "        print(v)\n",
                "        break\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (5, 15))],
        ),
        (
            "nested_eopt_on_plain",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<E<i64>> = E.A(E.A(1))\n",
                "    match x {\n",
                "        E.A(EOpt.A(v)) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 13))],
        ),
        (
            "unit_variant_eopt_on_plain",
            concat!(
                "enum E<T> { A(T); B }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    match x {\n",
                "        EOpt.B => print(0)\n",
                "        E.A(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (6, 9))],
        ),
        (
            "open_int_eopt_on_plain",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let n = 5\n",
                "    let x = E.A(n)\n",
                "    match x {\n",
                "        EOpt.A(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (7, 9))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
fn generic_alias_pattern_on_open_local_should_require_optional_layers() {
    for (row, src, expected) in [
        (
            "open_local_eopt_rejects_plain_use",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let a = []\n",
                "    let x = E.A(a[0])\n",
                "    match x {\n",
                "        EOpt.A(v) => { let _: i64 = v }\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (7, 37))],
        ),
        (
            "open_local_opt2_rejects_plain_use",
            concat!(
                "type Opt2<T> = T??\n",
                "fn main() {\n",
                "    let x = None\n",
                "    match x {\n",
                "        Opt2.Some(v) => { let _: i64 = v }\n",
                "        Opt2.None => {}\n",
                "    }\n",
                "}\n",
            ),
            vec![(Code::Mismatch, (5, 40))],
        ),
    ] {
        codes_row(row, src, &expected);
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows")]
fn generic_alias_pattern_with_matching_layers_should_check_clean() {
    for (row, src) in [
        (
            "unused_param_alias_pattern, unchanged",
            concat!(
                "enum E<T> { A(T) }\n",
                "type Ignore<U> = E<i64>\n",
                "fn main() {\n",
                "    let x: E<i64> = E.A(1)\n",
                "    match x {\n",
                "        Ignore.A(v) => print(v)\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "matching_eopt_pattern, unchanged",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let x: E<i64?> = E.A(Some(1))\n",
                "    match x {\n",
                "        EOpt.A(v) => print(v ?? 0)\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "matching_opt2_pattern, unchanged",
            concat!(
                "type Opt2<T> = T??\n",
                "fn main() {\n",
                "    let y: i64?? = Some(Some(1))\n",
                "    match y {\n",
                "        Opt2.Some(v) => print(v ?? 0)\n",
                "        Opt2.None => print(0)\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "matching_same_opt_pattern, unchanged",
            concat!(
                "enum P<A, B> { Pair(A, B) }\n",
                "type SameOpt<T> = P<T?, T>\n",
                "fn main() {\n",
                "    let x: P<i64?, i64> = P.Pair(Some(1), 2)\n",
                "    match x {\n",
                "        SameOpt.Pair(a, b) => print((a ?? 0) + b)\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "matching_two_param_alias_one_opt, unchanged",
            concat!(
                "enum P<A, B> { Pair(A, B) }\n",
                "type TwoOpt<A, B> = P<A?, B>\n",
                "fn main() {\n",
                "    let x: P<i64?, string> = P.Pair(Some(1), \"hi\")\n",
                "    match x {\n",
                "        TwoOpt.Pair(a, b) => {\n",
                "            print(a ?? 0)\n",
                "            print(b)\n",
                "        }\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "matching_chained_opt_aliases, unchanged",
            concat!(
                "type A<T> = T?\n",
                "type B<T> = A<T>?\n",
                "fn main() {\n",
                "    let y: i64?? = Some(Some(1))\n",
                "    match y {\n",
                "        B.Some(v) => print(v ?? 0)\n",
                "        B.None => print(0)\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "open_local_eopt_matching_use, unchanged",
            concat!(
                "enum E<T> { A(T) }\n",
                "type EOpt<T> = E<T?>\n",
                "fn main() {\n",
                "    let a = []\n",
                "    let x = E.A(a[0])\n",
                "    match x {\n",
                "        EOpt.A(v) => { let _: i64? = v }\n",
                "    }\n",
                "}\n",
            ),
        ),
        (
            "open_local_opt2_matching_use, unchanged",
            concat!(
                "type Opt2<T> = T??\n",
                "fn main() {\n",
                "    let x = None\n",
                "    match x {\n",
                "        Opt2.Some(v) => { let _: i64? = v }\n",
                "        Opt2.None => {}\n",
                "    }\n",
                "}\n",
            ),
        ),
    ] {
        clean_row(row, src);
    }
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T>: Source {\n",
                "    type Item = T\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "enum E<T>: Source {\n",
                "    type Item = T\n",
                "    One(T)\n",
                "}\n",
                "enum W<T>: Source {\n",
                "    type Item = It<E<T>>\n",
                "    One(T)\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "generic extend choice applies alias to generic struct",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> Good<T>: Source {\n",
                "    type Item = T\n",
                "}\n",
                "struct W<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "multi-hop generic choice chain and swapped two-parameter choice",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct A<T>: Source {\n",
                "    type Item = T\n",
                "    n: T\n",
                "}\n",
                "struct B<T>: Source {\n",
                "    type Item = It<A<T>>\n",
                "    n: T\n",
                "}\n",
                "struct C<T>: Source {\n",
                "    type Item = It<B<T>>\n",
                "    n: T\n",
                "}\n",
                "struct Pair<X, Y>: Source {\n",
                "    type Item = Y\n",
                "    x: X\n",
                "    y: Y\n",
                "}\n",
                "struct Swap<X, Y>: Source {\n",
                "    type Item = It<Pair<Y, X>>\n",
                "    x: X\n",
                "    y: Y\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "nested associated-type alias choice without extra bound on Item",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Inner<T>: Source {\n",
                "    type Item = T\n",
                "    n: T\n",
                "}\n",
                "struct Outer<T>: Source {\n",
                "    type Item = Inner<T>\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<It<Outer<T>>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T: Tag> Good<T>: Source {\n",
                "    type Item = T\n",
                "}\n",
                "struct W<T: Tag>: Source {\n",
                "    type Item = It<Good<T>>\n",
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
                "    type Item\n",
                "}\n",
                "interface TB {\n",
                "    type Out: Tag\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Tagged: Tag {}\n",
                "struct GT: Source {\n",
                "    type Item = Tagged\n",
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
                "    type Item\n",
                "}\n",
                "interface TB {\n",
                "    type Out: Tag\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Tagged: Tag {}\n",
                "struct GT: Source {\n",
                "    type Item = Tagged\n",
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
                "    type Item: Source\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Box<T>: Source {\n",
                "    type Item = Box<T>\n",
                "    v: T\n",
                "}\n",
                "struct Good<T: Source>: Source {\n",
                "    type Item = T\n",
                "    v: T\n",
                "}\n",
                "struct W<T: Source>: Source {\n",
                "    type Item = Box<It<Good<T>>>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T.Item>]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![],
        ),
        (
            "array-wrapped alias choice stays clean",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T>: Source {\n",
                "    type Item = T\n",
                "    v: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = [It<Good<T>>]\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T>]\n",
                "    y: [T.Item]\n",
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
                "    type Item: Source\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Box<T>: Source {\n",
                "    type Item = Box<T>\n",
                "    v: T\n",
                "}\n",
                "struct Grow<T>: Helper {\n",
                "    type Elem = Box<Box<T>>\n",
                "    v: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Grow<T>>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<T.Item>]\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::InstantiationCycle, (21, 9))],
        ),
        (
            "unnormalizable alias choice beside growing sibling reports both errors",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Bad<T> {\n",
                "    v: T\n",
                "}\n",
                "struct Pair<A, B> {\n",
                "    a: A\n",
                "    b: B\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = Pair<It<Bad<T>>, [T]>\n",
                "    v: T\n",
                "}\n",
                "struct E<T: Source> {\n",
                "    x: [E<W<T.Item>>]\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct G<T>: Source {\n",
                "    type Item = T\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T: Tag> Good<T>: Source {\n",
                "    type Item = T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Bad<T> {\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Bad<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Spec<T> {\n",
                "    n: T\n",
                "}\n",
                "extend Spec<i64>: Source {\n",
                "    type Item = i64\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Spec<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct W<T>: Source {\n",
                "    type Item = It<[T]>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct W<T>: Source {\n",
                "    type Item = It<T?>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct W<T>: Source {\n",
                "    type Item = It<((T) -> T)>\n",
                "    n: T\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::NotConform, (6, 17))],
        ),
        (
            "generic alias choice referencing struct with missing Item",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T>: Source {\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good<T>: Source {\n",
                "    type Item = T\n",
                "    n: T\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Item = It<Good<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::ConformsTwice, (13, 17))],
        ),
        (
            "generic choice self-loop in struct",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct W<T>: Source {\n",
                "    type Item = It<W<T>>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct W<T> {\n",
                "    n: T\n",
                "}\n",
                "extend<T> W<T>: Source {\n",
                "    type Item = It<W<T>>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (9, 17))],
        ),
        (
            "generic choice mutual loop between two structs",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct A<T>: Source {\n",
                "    type Item = It<B<T>>\n",
                "    n: T\n",
                "}\n",
                "struct B<T>: Source {\n",
                "    type Item = It<A<T>>\n",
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
            "method returning bare Item defined with alias",
            concat!(
                "interface Source {\n",
                "    type Elem\n",
                "}\n",
                "interface Consumer {\n",
                "    type Item\n",
                "    fn get(self) -> Self.Item\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Good: Source {\n",
                "    type Elem = i64\n",
                "}\n",
                "struct W: Consumer {\n",
                "    type Item = It<Good>\n",
                "    fn get(self) -> Item { 1 }\n",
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
                "    type Item\n",
                "    fn get(self) -> Self.Item\n",
                "}\n",
                "type It<T> = T.Elem\n",
                "struct Good: Source {\n",
                "    type Elem = i64\n",
                "}\n",
                "struct W: Consumer {\n",
                "    type Item = i64\n",
                "    fn get(self) -> It<Good> { 1 }\n",
                "}\n",
                "fn main() {}\n",
            ),
        ),
        (
            "generic method bound using associated-type alias",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Runner {\n",
                "    fn run<U: Has<i64>>(self, u: U)\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface C {\n",
                "    fn put(self, x: i64)\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct NoEq {\n",
                "    t: any Tag\n",
                "}\n",
                "struct Good: Source {\n",
                "    type Item = NoEq\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Base {}\n",
                "interface Sub: Base {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "interface Base {}\n",
                "interface Sub: Base {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Has<X> {}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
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
                "    type Item\n",
                "}\n",
                "interface Tag {}\n",
                "type It<T> = T.Item\n",
                "struct Tagged: Tag {}\n",
                "struct Good: Source {\n",
                "    type Item = Tagged\n",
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
                "    type Item\n",
                "}\n",
                "interface Tag {}\n",
                "interface Uses<U: Tag> {}\n",
                "type It<T> = T.Item\n",
                "struct Tagged: Tag {}\n",
                "struct Good: Source {\n",
                "    type Item = Tagged\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct A: Source {\n",
                "    type Item = It<B>\n",
                "}\n",
                "struct B: Source {\n",
                "    type Item = It<A>\n",
                "}\n",
                "fn main() {}\n",
            ),
            vec![(Code::UnknownType, (6, 17)), (Code::UnknownType, (9, 17))],
        ),
        (
            "generic choice naming concrete alias, unchanged",
            concat!(
                "interface Source {\n",
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
                "struct Good: Source {\n",
                "    type Item = i64\n",
                "}\n",
                "struct W<T>: Source {\n",
                "    type Item = It<Good>\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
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
                "    type Item\n",
                "}\n",
                "type It<T> = T.Item\n",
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
            "interface Source {\n    type Item\n}\ntype It<T> = T.Item\nstruct Good: Source {\n    type Item = i64\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\n",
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
                    "struct W{i}<U>: Source {{\n    type Item = Pair<U, Pair<T{i}, {root}>>\n    u: U\n}}"
                );
            } else {
                let _ = writeln!(
                    src,
                    "struct W{i}: Source {{\n    type Item = Pair<T{i}, {root}>\n}}"
                );
            }
        }
        src.push_str("fn main() {}\n");
        src
    };

    // Base 16 checks 16..256 (~16x the smallest size `n = 1` that runs the loop).
    assert_near_linear_for_at("wide distinct", 16, |n| {
        let mut src = String::from("interface Source {\n    type Item\n}\ntype It<T> = T.Item\n");
        for i in 0..n {
            let _ = writeln!(
                src,
                "struct Good{i}<T>: Source {{\n    type Item = T\n    n: T\n}}"
            );
            let _ = writeln!(
                src,
                "struct W{i}<T>: Source {{\n    type Item = It<Good{i}<T>>\n    n: T\n}}"
            );
        }
        src.push_str("fn main() {}\n");
        measure(&src)
    });

    // Identical interned types hit the snapshot cache, so steps stay constant from 16 to 64.
    let repeated = |n: usize| {
        let mut src = String::from(
            "interface Source {\n    type Item\n}\ntype It<T> = T.Item\nstruct Good<T>: Source {\n    type Item = T\n    n: T\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(
                src,
                "struct W{i}<T>: Source {{\n    type Item = It<Good<T>>\n    n: T\n}}"
            );
        }
        src.push_str("fn main() {}\n");
        measure(&src)
    };
    assert_eq!(repeated(64), repeated(16));

    // Base 8 checks 8..128 (well under `MAX_DEPTH = 256`; exponential without `Normalizer.memo`).
    assert_near_linear_for_at("concrete dag", 8, |depth| {
        let mut src = String::from(
            "interface Source {\n    type Item\n}\ntype It<T> = T.Item\nstruct Good: Source {\n    type Item = i64\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\ntype D0 = It<Good>\n",
        );
        for k in 0..depth {
            let _ = writeln!(src, "type D{} = Pair<D{k}, D{k}>", k + 1);
        }
        let _ = writeln!(
            src,
            "struct W: Source {{\n    type Item = D{depth}\n}}\nfn main() {{}}"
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
            "interface Source {\n    type Item\n}\ntype It<T> = T.Item\nstruct Bad {}\nstruct Box<T> {\n    v: T\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\n",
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
                "struct W{i}: Source {{\n    type Item = Pair<T{i}, C{n}>\n}}"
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
    let mut src = String::from("interface Source {\n    type Item\n}\ntype It<T> = T.Item\n");
    let order: Box<dyn Iterator<Item = usize>> = if descending {
        Box::new((0..=len).rev())
    } else {
        Box::new(0..=len)
    };
    for i in order {
        if generic {
            if i == 0 {
                src.push_str("struct C0<T>: Source {\n    type Item = T\n    v: T\n}\n");
            } else {
                let _ = writeln!(
                    src,
                    "struct C{i}<T>: Source {{\n    type Item = It<C{}<T>>\n    v: T\n}}",
                    i - 1,
                );
            }
        } else if i == 0 {
            src.push_str("struct C0: Source {\n    type Item = i64\n}\n");
        } else {
            let _ = writeln!(
                src,
                "struct C{i}: Source {{\n    type Item = It<C{}>\n}}",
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
