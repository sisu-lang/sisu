//! The prelude's language interfaces (`Display`, `Eq`, `Ord`) and the conformances
//! that the compiler writes for the types: the rules in `Checker::conforms`.

use std::fmt::Write as _;

use super::*;
use crate::check::cycle;
use crate::check::interface::{CONFORMS_DEPTH_LIMIT, LangPath};

const _: () = assert!(
    CONFORMS_DEPTH_LIMIT == 1 << 18,
    "a conformance query should stop when more than 2^18 class or enum keys are open"
);

/// The functions that ask for each language interface, with bodies that call nothing.
const NEEDS: &str = "fn need_eq<T: Eq>(x: T) {}\nfn need_ord<T: Ord>(x: T) {}\nfn need_display<T: Display>(x: T) {}\n";

/// A program that asks `need_<interface>` of a parameter of type `ty`, after `decls`.
fn asking(decls: &str, interface: &str, ty: &str) -> String {
    format!("{NEEDS}{decls}\nfn f(x: {ty}) {{\n    need_{interface}(x)\n}}\nfn main() {{}}")
}

/// Where the argument of the call `call` (`need_eq(x)`) is in `src`.
fn argument(src: &str, call: &str) -> (usize, usize) {
    let start = src.find(call).expect("the call should be in the program");
    line_col(
        src,
        start + call.find('(').expect("a call has an argument list") + 1,
    )
}

/// `src` with `calls` as the body of `fn f`, after `decls`, where each call names a parameter.
fn calling(decls: &str, params: &str, calls: &[&str]) -> String {
    let body: Vec<String> = calls.iter().map(|call| format!("    {call}\n")).collect();
    format!(
        "{NEEDS}{decls}\nfn f({params}) {{\n{}}}\nfn main() {{}}",
        body.concat()
    )
}

/// The `NotConform` that each call in `failing` gets, in the order of the calls in `src`.
fn failures(src: &str, failing: &[&str]) -> Vec<(Code, (usize, usize))> {
    failing
        .iter()
        .map(|call| (Code::NotConform, argument(src, call)))
        .collect()
}

/// `enum A { P(B)\n Q(Node) }`, `enum B { P(C)\n Q(A) }` and `enum C { P(B) }`: none has `Eq`,
/// and an answer that rests on a key that fails is never kept as `true`.
#[test]
fn generated_eq_of_three_enums_that_rest_on_a_failing_key_should_fail_in_both_orders() {
    let decls = "struct Node { d: any Display }\nenum A {\n    P(B)\n    Q(Node)\n}\nenum B {\n    P(C)\n    Q(A)\n}\nenum C {\n    P(B)\n}";
    for (row, calls) in [
        ("A first", ["need_eq(a)", "need_eq(b)", "need_eq(c)"]),
        ("C first", ["need_eq(c)", "need_eq(a)", "need_eq(b)"]),
    ] {
        let src = calling(decls, "a: A, b: B, c: C", &calls);
        codes_row(row, &src, &failures(&src, &calls));
        // Each of `A`, `B`, `C` and `Node` is decided once: the root keeps the answers that its
        // failure leaves as `false`, so the calls after the first add no step.
        assert_eq!(steps(&src).0, 4, "{row}");
    }
}

/// A program of `n` enums.
type Program = fn(usize) -> String;

/// `CONFORMS_STEPS` counts one step for each class or enum key that a query expands.
fn steps(src: &str) -> (usize, Vec<Code>) {
    CONFORMS_STEPS.set(0);
    CONFORMS_BUDGET.set(1_000);
    drop(checked("fn main() {}"));
    let base = CONFORMS_STEPS.get();
    CONFORMS_STEPS.set(0);
    CONFORMS_BUDGET.set(1_000);
    let (_, ds) = checked(src);
    (
        CONFORMS_STEPS.get() - base,
        ds.iter().map(Diagnostic::code).collect(),
    )
}

/// `enum C0 { A(C1, C1) }` … `enum C(n-1) { A(Cn, Cn) }` and `enum Cn { End(i64) }`: with the
/// second payload of each a memo hit, `need_eq` on a `C0` takes one step for each enum.
fn chain(n: usize) -> String {
    let mut enums: Vec<String> = (0..n - 1)
        .map(|k| format!("enum C{k} {{\n    A(C{}, C{})\n}}\n", k + 1, k + 1))
        .collect();
    enums.push(format!("enum C{} {{\n    End(i64)\n}}\n", n - 1));
    asking(&enums.concat(), "eq", "C0")
}

/// The enums of the cyclic chain: `Ck` has `End` and `A(C(k+1), C(k+1))`, and the last has
/// `A(C0)`.
fn cycle_enums(n: usize) -> String {
    let mut enums: Vec<String> = (0..n - 1)
        .map(|k| format!("enum C{k} {{\n    End\n    A(C{}, C{})\n}}\n", k + 1, k + 1))
        .collect();
    enums.push(format!("enum C{} {{\n    End\n    A(C0)\n}}\n", n - 1));
    enums.concat()
}

fn cycle(n: usize) -> String {
    asking(&cycle_enums(n), "eq", "C0")
}

/// The cyclic chain of `n` enums under `n` roots `enum Rk { X(C0)\n Y(Node) }`, each asked.
fn roots(n: usize) -> String {
    let decls: Vec<String> = (1..=n)
        .map(|k| format!("enum R{k} {{\n    X(C0)\n    Y(Node)\n}}\n"))
        .collect();
    let decls = format!(
        "struct Node {{ d: any Display }}\n{}{}",
        cycle_enums(n),
        decls.concat()
    );
    let params: Vec<String> = (1..=n).map(|k| format!("r{k}: R{k}")).collect();
    let calls: Vec<String> = (1..=n).map(|k| format!("need_eq(r{k})")).collect();
    let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
    calling(&decls, &params.join(", "), &calls)
}

/// `enum C0 { A(C1) }` … `enum C(n-1) { End(Node) }` and a class `Node` with no `Eq`, and `n`
/// functions that each compare two values of `C(k)`, where `k` is `at(i, n)` for the function `i`.
/// In a ring, the last enum also has `A(C0)`.
fn comparisons(n: usize, at: fn(usize, usize) -> usize, ring: bool) -> String {
    let mut enums: Vec<String> = (0..n - 1)
        .map(|k| format!("enum C{k} {{\n    A(C{})\n}}\n", k + 1))
        .collect();
    let back = if ring { "    A(C0)\n" } else { "" };
    enums.push(format!("enum C{} {{\n{back}    End(Node)\n}}\n", n - 1));
    let fns: Vec<String> = (0..n)
        .map(|i| {
            let ty = format!("C{}", at(i, n));
            format!("fn f{i}(a: {ty}, b: {ty}) -> bool {{ a == b }}\n")
        })
        .collect();
    format!(
        "struct Node {{ d: any Display }}\n{}{}fn main() {{}}",
        enums.concat(),
        fns.concat()
    )
}

/// Each comparison that fails reports the leaf, and a type that was read for one report is not
/// read again for the next.
#[test]
fn failing_leaf_should_read_each_type_once() {
    /// A row: its name, the enum that the function `i` compares, and whether the chain is a ring.
    type Row = (&'static str, fn(usize, usize) -> usize, bool);
    let rows: [Row; 5] = [
        (
            "the root of a chain, compared again and again",
            |_, _| 0,
            false,
        ),
        ("each enum of a chain, from the first", |i, _| i, false),
        (
            "each enum of a chain, from the last",
            |i, n| n - 1 - i,
            false,
        ),
        (
            "the root of a ring, compared again and again",
            |_, _| 0,
            true,
        ),
        ("each member of a ring", |i, _| i, true),
    ];
    for (row, at, ring) in rows {
        let count = |n: usize| {
            LEAF_STEPS.set(0);
            let (_, ds) = checked(&comparisons(n, at, ring));
            assert_eq!(
                ds.iter().filter(|d| d.code() == Code::NoOperator).count(),
                n,
                "row `{row}`"
            );
            LEAF_STEPS.get()
        };
        let (one, two, three) = (count(20), count(40), count(60));
        assert_eq!(
            one, 21,
            "row `{row}`: one read for each enum and for the class"
        );
        assert_near_linear(one, two, three);
    }
}

/// `enum E<T>` with `n` variants that each hold a `T`, and a generic function that compares two
/// values of it `comparisons` times. `T` has no `Eq`, so each comparison fails.
fn repeated_comparisons(n: usize, comparisons: usize) -> String {
    let variants: Vec<String> = (0..n).map(|k| format!("    V{k}(T)\n")).collect();
    let lines = "    let _ = a == b\n".repeat(comparisons);
    format!(
        "enum E<T> {{\n{}}}\nfn f<T>(a: E<T>, b: E<T>) {{\n{lines}}}\nfn main() {{}}",
        variants.concat()
    )
}

/// The first of `E0` … `E(n)` has two ways to the next, `[T]` and `T?`, and the last holds `T`:
/// the 2^(n+1) - 1 types that the chain forms are all distinct. A generic function compares two
/// values of `E0<T>` twice, with the bound `bound` on `T`: the second comparison reads nothing
/// more.
fn branching(n: usize, bound: &str) -> String {
    let mut decls: Vec<String> = (0..n)
        .map(|k| {
            format!(
                "enum E{k}<T> {{\n    A(E{m}<[T]>)\n    B(E{m}<T?>)\n}}\n",
                m = k + 1
            )
        })
        .collect();
    decls.push(format!("enum E{n}<T> {{\n    A(T)\n}}\n"));
    format!(
        "{}fn f<T{bound}>(a: E0<T>, b: E0<T>) {{\n    let _ = a == b\n    let _ = a == b\n}}\nfn main() {{}}",
        decls.concat()
    )
}

/// A type that names a type parameter is read for the part that fails once in each body, as
/// `conforms` decides it once: later comparisons of it read nothing more.
#[test]
fn failing_leaf_should_read_a_type_that_names_a_parameter_once_in_a_body() {
    let count = |comparisons: usize| {
        LEAF_STEPS.set(0);
        let (_, ds) = checked(&repeated_comparisons(8, comparisons));
        assert_eq!(
            ds.iter().filter(|d| d.code() == Code::ParamLacks).count(),
            comparisons,
            "each comparison should give its own report"
        );
        LEAF_STEPS.get()
    };
    assert_eq!(count(1), 1, "one read for the enum");
    assert_eq!(count(40), 1, "no more for the later comparisons");
}

/// Each body has its own answers: the type that a second function names is read again, since its
/// bounds may differ.
#[test]
fn failing_leaf_should_read_a_type_that_names_a_parameter_again_in_the_next_body() {
    let src = "enum E<T> {\n    A(T)\n}\n\
        fn f<T>(a: E<T>, b: E<T>) -> bool { a == b }\n\
        fn g<T>(a: E<T>, b: E<T>) -> bool { a == b }\n\
        fn h<T: Eq>(a: E<T>, b: E<T>) -> bool { a == b }\nfn main() {}";
    LEAF_STEPS.set(0);
    let (_, ds) = checked(src);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::ParamLacks; 2]
    );
    assert_eq!(LEAF_STEPS.get(), 2, "one read for each body that fails");
}

/// The chain `E0<T>` … `En<T>`, where `Ek` has the variant `A(E(k+1)<T>)` and `En` holds `T`, and
/// one generic function that compares each of its `n + 1` enums with itself. `T` has no `Eq`, so
/// each comparison fails.
fn linear_chain(n: usize) -> String {
    let mut decls: Vec<String> = (0..n)
        .map(|k| format!("enum E{k}<T> {{\n    A(E{m}<T>)\n}}\n", m = k + 1))
        .collect();
    decls.push(format!("enum E{n}<T> {{\n    A(T)\n}}\n"));
    let params: Vec<String> = (0..=n).map(|k| format!("a{k}: E{k}<T>")).collect();
    let lines: Vec<String> = (0..=n)
        .map(|k| format!("    let _ = a{k} == a{k}\n"))
        .collect();
    format!(
        "{}fn f<T>({}) {{\n{}}}\nfn main() {{}}",
        decls.concat(),
        params.join(", "),
        lines.concat()
    )
}

/// A type that names a type parameter and is read inside the walk of another type is kept for the
/// body: on a linear chain, where one body compares every level, each level is read once, not
/// once for each level above it.
#[test]
fn failing_leaf_should_read_each_level_of_a_linear_chain_once_in_a_body() {
    let count = |n: usize| {
        LEAF_STEPS.set(0);
        let (_, ds) = checked(&linear_chain(n));
        assert_eq!(
            ds.iter().filter(|d| d.code() == Code::ParamLacks).count(),
            n + 1,
            "each comparison should give its own report"
        );
        LEAF_STEPS.get()
    };
    let (one, two, three) = (count(20), count(40), count(60));
    assert_eq!(one, 21, "one read for each enum of the chain");
    assert_near_linear(one, two, three);
}

/// The cycle `E0<T>` … `En<T>`, where `Ek` has the variants `A(E(k+1)<T>)` and `V(T)`, and `En`
/// goes back to `E0`; and one generic function that compares each of its `n + 1` enums with
/// itself, from the first, or from the last when `reversed`. `T` has no `Eq`, so each comparison
/// fails, and the part that fails is `T`, never a part behind a cut.
fn cycle_of_params(n: usize, reversed: bool) -> String {
    let decls: Vec<String> = (0..=n)
        .map(|k| {
            format!(
                "enum E{k}<T> {{\n    A(E{m}<T>)\n    V(T)\n}}\n",
                m = (k + 1) % (n + 1)
            )
        })
        .collect();
    let params: Vec<String> = (0..=n).map(|k| format!("a{k}: E{k}<T>")).collect();
    let mut order: Vec<usize> = (0..=n).collect();
    if reversed {
        order.reverse();
    }
    let lines: Vec<String> = order
        .iter()
        .map(|k| format!("    let _ = a{k} == a{k}\n"))
        .collect();
    format!(
        "{}fn f<T>({}) {{\n{}}}\nfn main() {{}}",
        decls.concat(),
        params.join(", "),
        lines.concat()
    )
}

/// The enums of a cycle of type parameters are one component. The walk keeps `T` for each of
/// them when it closes the component, from whichever enum the comparisons begin.
#[test]
fn failing_leaf_should_read_each_enum_of_a_cycle_of_type_parameters_once() {
    for reversed in [false, true] {
        let count = |n: usize| {
            LEAF_STEPS.set(0);
            let (_, ds) = checked(&cycle_of_params(n, reversed));
            assert_eq!(
                ds.iter().filter(|d| d.code() == Code::ParamLacks).count(),
                n + 1,
                "each comparison should give its own report, reversed: {reversed}"
            );
            LEAF_STEPS.get()
        };
        let (one, two, three) = (count(20), count(40), count(60));
        assert_eq!(one, 21, "one read for each enum, reversed: {reversed}");
        assert_near_linear(one, two, three);
    }
}

/// A cycle `C0` … `Cn`, where `Ck` has the variants `A(C(k+1))` and `V(i64)` and `Cn` goes back
/// to `C0`. Then `n` enums `Ri`, each with the variants `A(C0)` and `N(Node)`. Then one function
/// that compares each `Ri` with itself. With `generic`, each enum has a parameter `T` and `V(T)`,
/// and the function is generic over `T`. The cycle cannot reach `Node`, and each `Ri` can.
fn cycle_before_roots(n: usize, generic: bool) -> String {
    let (decl, arg, hold, bound) = if generic {
        ("<T>", "<T>", "T", "<T>")
    } else {
        ("", "", "i64", "")
    };
    let mut src = String::from("struct Node { d: any Display }\n");
    for k in 0..=n {
        let next = (k + 1) % (n + 1);
        writeln!(
            src,
            "enum C{k}{decl} {{\n    A(C{next}{arg})\n    V({hold})\n}}"
        )
        .expect("writing to a `String` should succeed");
    }
    for i in 0..n {
        writeln!(src, "enum R{i}{decl} {{\n    A(C0{arg})\n    N(Node)\n}}")
            .expect("writing to a `String` should succeed");
    }
    let params: Vec<String> = (0..n).map(|i| format!("r{i}: R{i}{arg}")).collect();
    let lines: Vec<String> = (0..n)
        .map(|i| format!("    let _ = r{i} == r{i}\n"))
        .collect();
    writeln!(
        src,
        "fn f{bound}({}) {{\n{}}}\nfn main() {{}}",
        params.join(", "),
        lines.concat()
    )
    .expect("writing to a `String` should succeed");
    src
}

/// A cycle that cannot reach the part that fails is settled when its walk ends. A later root that
/// reaches the cycle reads it no more. So each enum is read once, however many roots reach the
/// cycle, as for a cycle of type parameters.
#[test]
fn failing_leaf_should_read_a_cycle_once_for_the_roots_that_end_in_a_part() {
    for generic in [true, false] {
        let count = |n: usize| {
            LEAF_STEPS.set(0);
            let (_, ds) = checked(&cycle_before_roots(n, generic));
            assert_eq!(
                ds.iter().filter(|d| d.code() == Code::NoOperator).count(),
                n,
                "each comparison should give its own report, generic: {generic}"
            );
            LEAF_STEPS.get()
        };
        let (one, two, three) = (count(20), count(40), count(60));
        assert_eq!(
            one, 42,
            "one read for each enum, and for `Node`, generic: {generic}"
        );
        assert_near_linear(one, two, three);
    }
}

/// The search for the failing part decides each type once, so on the error path it costs steps
/// in proportion to the types that the chain forms, which is what the query costs when the bound
/// holds.
#[test]
fn failing_leaf_should_cost_steps_in_proportion_to_the_types_of_a_branching_chain() {
    LEAF_STEPS.set(0);
    let (_, ds) = checked(&branching(8, ""));
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::ParamLacks; 2]
    );
    let leaf = LEAF_STEPS.get();
    CONFORMS_STEPS.set(0);
    CONFORMS_BUDGET.set(100_000);
    drop(checked("fn main() {}"));
    let base = CONFORMS_STEPS.get();
    CONFORMS_STEPS.set(0);
    CONFORMS_BUDGET.set(100_000);
    let (_, ds) = checked(&branching(8, ": Eq"));
    assert!(ds.is_empty(), "the bound holds");
    let query = CONFORMS_STEPS.get() - base;
    assert_eq!(leaf, (1 << 9) - 1, "one read for each type of the chain");
    assert_eq!(query, leaf, "the query forms the same types");
}

#[test]
fn generated_should_decide_each_type_once() {
    // Only the steps: each enum of the chain holds two of the next, so the payload limit adds an
    // E0160 that this test is not about.
    assert_eq!(steps(&chain(40)).0, 40);
    // The coinductive hit costs no step of its own.
    let expr = "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}";
    assert_eq!(steps(&asking(expr, "eq", "Expr")), (1, vec![]));
    // A declaration that grows ends its query in one step, and has its own error alone.
    let nest = "enum Nest<T> {\n    End\n    Next(Nest<[T]>)\n}";
    assert_eq!(
        steps(&asking(nest, "eq", "Nest<i64>")),
        (1, vec![Code::InstantiationCycle])
    );
}

#[test]
fn generated_should_decide_each_type_of_a_branching_chain_once() {
    // `Ek<T>` has `A(E(k+1)<[T]>)`, `B(E(k+1)<T?>)` and a repeat of `A`'s payload, so the types
    // formed at level k are 2^k, and the 127 of the 7 levels are all distinct.
    let mut decls: Vec<String> = (0..6)
        .map(|k| {
            format!(
                "enum E{k}<T> {{\n    A(E{n}<[T]>)\n    B(E{n}<T?>)\n    C(E{n}<[T]>)\n}}\n",
                n = k + 1
            )
        })
        .collect();
    decls.push("enum E6<T> {\n    A(T)\n}\n".to_string());
    let decls = decls.concat();
    let src = calling(&decls, "x: E0<i64>", &["need_eq(x)"]);
    assert_eq!(steps(&src), (127, vec![]));
}

#[test]
fn pending_answers_should_expand_each_key_once() {
    assert_eq!(steps(&cycle(40)), (40, vec![]));
}

#[test]
fn failing_roots_should_keep_the_answers_of_a_cycle_below_them() {
    let src = roots(40);
    let (count, codes) = steps(&src);
    assert_eq!(count, 81);
    assert_eq!(codes, vec![Code::NotConform; 40]);
}

#[test]
fn queries_should_cost_steps_in_proportion_to_the_types_they_form() {
    let programs: [(&str, Program); 3] = [
        ("chain of enums", chain),
        ("cycle of enums", cycle),
        ("roots that fail", roots),
    ];
    for (row, program) in programs {
        let count = |n: usize| {
            CONFORMS_STEPS.set(0);
            CONFORMS_BUDGET.set(100_000);
            checked(&program(n));
            CONFORMS_STEPS.get()
        };
        let (one, two, three) = (count(20), count(40), count(60));
        assert!(one > 0, "{row}");
        assert_near_linear(one, two, three);
    }
}

/// A valid chain or ring of enums, longer than the old limit of 1024 open queries, is clean: the
/// query for `==` on its first enum opens one key for each enum, and none of them is an endless
/// instantiation (#247).
#[test]
fn a_chain_or_ring_of_enums_past_the_old_limit_should_check_clean() {
    CONFORMS_BUDGET.set(100_000);
    let main = "fn main() {\n    let e: C0 = C0.End\n    print(e == e)\n}\n";
    let chain: String = (0..2000)
        .map(|k| match k {
            1999 => format!("enum C{k} {{\n    End\n}}\n"),
            _ => format!("enum C{k} {{\n    End\n    A(C{})\n}}\n", k + 1),
        })
        .collect();
    clean_row("a chain of 2000", &format!("{chain}{main}"));
    // The ring closes with `A(C0)`, so a query for `C0` meets itself after 2000 keys.
    let ring = chain.replace(
        "enum C1999 {\n    End\n}",
        "enum C1999 {\n    End\n    A(C0)\n}",
    );
    clean_row("a ring of 2000", &format!("{ring}{main}"));
}

/// `class W<T>` with a written `Eq` whose bound asks `T`, and a probe type that gives `W` its id.
const WRAPPER: &str = "struct W<T> {\n    value: T\n}\nextend<T: Eq> W<T>: Eq {\n    fn eq(self, other: Self) -> bool {\n        self.value == other.value\n    }\n}\n";

/// The id of the class named `name`.
fn class_named(checker: &Checker<'_>, name: &str) -> tir::StructId {
    let id = (checker.structs.iter())
        .position(|s| s.name.name.as_str() == name)
        .expect("the program should declare the struct");
    tir::StructId(id)
}

/// The class or enum type named `holder` with `inner` as its one argument, `levels` times over:
/// `W<W<...<inner>...>>`. With `levels` zero, `inner`.
fn nested(checker: &Checker<'_>, holder: &str, levels: usize, inner: Type) -> Type {
    let struct_id = (checker.structs.iter()).position(|s| s.name.name.as_str() == holder);
    let enum_id = (checker.enums.iter()).position(|e| e.name.name.as_str() == holder);
    let kind = |args| match (struct_id, enum_id) {
        (Some(id), _) => TypeKind::Struct(tir::StructId(id), args),
        (None, Some(id)) => TypeKind::Enum(tir::EnumId(id), args),
        (None, None) => panic!("the program should declare `{holder}`"),
    };
    (0..levels).fold(inner, |ty, _| Type::intern(kind(TypeArgs::intern(&[ty]))))
}

/// What `checker.conforms` says for `W` nested `levels` times over `inner`. Each query uses its own
/// innermost type, so that no answer kept for one is read for the next.
fn query_nest(checker: &mut Checker<'_>, eq: tir::InterfaceId, levels: usize, inner: Type) -> bool {
    let ty = nested(checker, "W", levels, inner);
    checker.conforms(ty, eq, TypeArgs::NONE)
}

/// A query for a conformance holds `CONFORMS_DEPTH_LIMIT` class or enum keys open at most, one
/// inside the other. A type that nests as many `W` as the limit is decided with no report: a
/// class counts, as an enum does, because the walk of a written `Eq` goes through the bound of
/// each level. The test lowers the limit, as a walk of the whole limit takes about a second.
#[test]
fn a_query_should_be_clean_at_the_depth_limit() {
    let limit = 600;
    CONFORMS_DEPTH.set(limit);
    CONFORMS_BUDGET.set(2 * limit);
    with_probe(WRAPPER, ("T", "W<i64>"), "Eq", |checker, _, eq| {
        assert!(query_nest(checker, eq, limit, Type::BOOL));
        assert!(checker.diagnostics.is_empty());
    });
}

/// One `W` more than the limit makes the query stop and report E0140 at the name of the class
/// that it reached. The stopped query holds: the report is its only diagnostic. The test lowers
/// the limit; the constant above pins the real one.
#[test]
fn a_query_should_report_the_class_it_reached_past_the_depth_limit() {
    let limit = 600;
    CONFORMS_DEPTH.set(limit);
    CONFORMS_BUDGET.set(2 * limit);
    let (name, found) = with_probe(WRAPPER, ("T", "W<i64>"), "Eq", |checker, _, eq| {
        assert!(query_nest(checker, eq, limit + 1, Type::I64));
        let found: Vec<_> = (checker.diagnostics.iter())
            .map(|d| (d.code(), d.span()))
            .collect();
        (
            checker.structs[class_named(checker, "W").0].name.span,
            found,
        )
    });
    assert_eq!(found, [(Code::InstantiationCycle, name)]);
}

/// The report of a query that is too deep names the interface, the type that the query began
/// with, the limit and the class that it reached.
#[test]
fn a_query_that_is_too_deep_should_fill_each_field_of_its_report() {
    CONFORMS_DEPTH.set(3);
    CONFORMS_BUDGET.set(100);
    let (found, at) = with_probe(WRAPPER, ("T", "W<i64>"), "Eq", |checker, _, eq| {
        assert!(query_nest(checker, eq, 4, Type::I64));
        (
            checker.diagnostics.iter().cloned().collect::<Vec<_>>(),
            checker.structs[class_named(checker, "W").0].name.span,
        )
    });
    // `Diagnostic` derives `PartialEq` in tests. Both sides come from
    // `DiagnosticKind::ConformanceTooDeep`, and `diagnostic/render.rs` pins the wording.
    let expected: Diagnostic = DiagnosticKind::ConformanceTooDeep {
        interface: "Eq".to_string(),
        root: "W<W<W<W<i64>>>>".to_string(),
        limit: 3,
        holder: "W".to_string(),
        at,
    }
    .into();
    assert_eq!(found, [expected]);
}

/// A second root that goes past the limit through the same class reports nothing more.
#[test]
fn a_query_should_report_a_class_past_the_depth_limit_once() {
    let limit = 600;
    CONFORMS_DEPTH.set(limit);
    CONFORMS_BUDGET.set(4 * limit);
    let found = with_probe(WRAPPER, ("T", "W<i64>"), "Eq", |checker, _, eq| {
        assert!(query_nest(checker, eq, limit + 1, Type::I64));
        assert!(query_nest(checker, eq, limit + 1, Type::CHAR));
        checker.diagnostics.len()
    });
    assert_eq!(found, 1);
}

/// A class or an enum that grows has its own error (E0140), so a query that reaches it past the
/// limit gives no second report: a query that holds `W` nested as the limit allows, or one more,
/// over a growing `G` ends with the one error of `G`, at the same place (#242).
#[test]
fn a_query_that_reaches_a_growing_declaration_past_the_depth_limit_should_report_it_once() {
    let limit = 600;
    CONFORMS_DEPTH.set(limit);
    // Four programs, each about `limit` steps.
    CONFORMS_BUDGET.set(8 * limit);
    let class = "struct G<T> {\n    next: G<[T]>?\n}\nextend<T: Eq> G<T>: Eq {\n    fn eq(self, other: Self) -> bool {\n        true\n    }\n}\n";
    let rows = [
        ("enum", "enum G<T> {\n    End\n    A(G<[T]>)\n}\n", (11, 7)),
        ("class", class, (10, 11)),
    ];
    for (kind, decl, at) in rows {
        for levels in [limit, limit + 1] {
            let mut lets = String::new();
            for i in 1..=levels {
                writeln!(lets, "    let a{i} = W(value: a{})", i - 1)
                    .expect("writing to a `String` should succeed");
            }
            let src = format!(
                "{WRAPPER}{decl}fn main() {{\n    let a0: G<i64>? = None\n{lets}    print(a{levels} == a{levels})\n}}"
            );
            codes_row(
                &format!("{levels} levels of `W` over a growing {kind}"),
                &src,
                &[(Code::InstantiationCycle, at)],
            );
        }
    }
}

/// The walk that names the part of a failed query stops where the query did: below an enum whose
/// query was too deep, a part fails that the query never read, and the part that made the query
/// fail is the one to name. Here `O` nests as deep as the limit over `Node`, which has no `Eq`, and
/// `Shallow` is the payload of `R` that fails the query.
#[test]
fn failing_leaf_should_stop_at_an_enum_that_a_query_was_too_deep_for() {
    let limit = 600;
    CONFORMS_DEPTH.set(limit);
    CONFORMS_BUDGET.set(2 * limit);
    let decls = "struct Node { d: any Display }\nstruct Shallow { d: any Display }\nenum O<T> {\n    End\n    S(T)\n}\nenum R<T> {\n    A(T)\n    B(Shallow)\n}\n";
    let leaf = with_probe(decls, ("T", "R<i64>"), "Eq", |checker, _, eq| {
        let node = Type::intern(TypeKind::Struct(
            class_named(checker, "Node"),
            TypeArgs::NONE,
        ));
        let deep = nested(checker, "O", limit, node);
        let ty = nested(checker, "R", 1, deep);
        assert!(!checker.conforms(ty, eq, TypeArgs::NONE), "`Shallow` fails");
        let leaf = checker.failing_leaf(ty, eq, TypeArgs::NONE);
        checker.type_name(leaf)
    });
    assert_eq!(leaf, "any Display");
}

/// The part that makes a failed query fail is found on a stack of 64 KiB, for a chain of enums
/// that nests deeper than that stack allows recursing into (#242). `failing_leaf` follows the
/// chain one level at a time, so it grows the stack as the query does.
#[test]
fn failing_leaf_should_follow_a_deep_chain_on_a_small_stack() {
    const STACK: usize = 64 * 1024;
    // With no stack guard in `leaf`, 39 levels abort on this stack and 38 do not: 400 levels
    // are about ten times that.
    let levels = 400;
    let src = "struct Node { d: any Display }\nenum O<T> {\n    End\n    S(T)\n}\nfn probe<T>(x: O<i64>) {}\n".to_string();
    let lexed = crate::lexer::lex(&src).expect("the source should lex");
    let program = crate::parser::parse(lexed, false).program;
    let prelude = prelude_program("");
    let leaf = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let mut checker = Checker::new(&program, &src, &prelude.text);
            let items: Vec<&ast::Item> =
                program.items.iter().chain(&prelude.program.items).collect();
            checker.declare_items(&items, program.items.len(), &program.broken);
            let eq = checker.lang.eq;
            let node = Type::intern(TypeKind::Struct(
                class_named(&checker, "Node"),
                TypeArgs::NONE,
            ));
            let ty = nested(&checker, "O", levels, node);
            assert!(!checker.conforms(ty, eq, TypeArgs::NONE), "`Node` fails");
            let leaf = checker.failing_leaf(ty, eq, TypeArgs::NONE);
            checker.type_name(leaf)
        })
        .expect("the thread should start")
        .join()
        .expect("the walk should not panic");
    assert_eq!(leaf, "any Display");
}

/// A use of an associated type feeds one hub, and the hub feeds each choice of it, so the graph
/// holds the edges of the uses and of the choices added together, not multiplied.
#[test]
fn uses_and_choices_of_an_associated_type_should_cost_edges_in_proportion_to_their_sum() {
    /// What the program has `n` of.
    #[derive(Clone, Copy)]
    enum Shape {
        /// Choices of one interface, and uses of it.
        One,
        /// Choices and uses of an interface with one list of arguments that holds no parameter,
        /// and one that does.
        Arguments,
        /// Choices for `n` different lists of arguments that hold no parameter, and uses whose
        /// arguments hold a parameter: each use meets every list, so a use that fed each list
        /// itself would cost the product.
        Lists,
    }
    let edges = |n: usize, shape: Shape| {
        let arguments = matches!(shape, Shape::Arguments);
        let (interface, bound) = if arguments {
            ("S<A> {\n    type Item\n}\n", "S<i64>")
        } else {
            ("I {\n    type Item\n}\n", "I")
        };
        let mut src = if matches!(shape, Shape::Lists) {
            "interface S<A> {\n    type Item\n}\n".to_string()
        } else {
            format!("interface {interface}")
        };
        if matches!(shape, Shape::Lists) {
            for k in 0..n {
                writeln!(
                    src,
                    "struct C{k} {{}}\nstruct W{k}<T>: S<C{k}> {{\n    type Item = T\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
            for j in 0..n {
                writeln!(src, "struct G{j}<T: S<A>, A> {{\n    v: T.Item?\n}}")
                    .expect("writing to a `String` should succeed");
            }
        } else {
            for k in 0..n {
                writeln!(src, "struct W{k}<T>: {bound} {{\n    type Item = T\n}}")
                    .expect("writing to a `String` should succeed");
                if arguments {
                    // A conformance with a parameter in its interface arguments.
                    writeln!(src, "struct V{k}<T, U>: S<U> {{\n    type Item = T\n}}")
                        .expect("writing to a `String` should succeed");
                }
            }
            writeln!(src, "enum E<T: {bound}> {{\n    End\n    A(T.Item)\n}}")
                .expect("writing to a `String` should succeed");
            for j in 0..n {
                writeln!(src, "struct H{j}<T: {bound}> {{\n    v: T.Item?\n}}")
                    .expect("writing to a `String` should succeed");
                if arguments {
                    // A use with a parameter in its interface arguments.
                    writeln!(src, "struct G{j}<T: S<A>, A> {{\n    v: T.Item?\n}}")
                        .expect("writing to a `String` should succeed");
                }
            }
        }
        src += "fn main() {}";
        cycle::EDGES.set(0);
        clean(&src);
        cycle::EDGES.get()
    };
    for (row, shape) in [
        ("one interface", Shape::One),
        ("interface arguments", Shape::Arguments),
        ("many lists of interface arguments", Shape::Lists),
    ] {
        let (one, two, three) = (edges(50, shape), edges(100, shape), edges(150, shape));
        assert!(one > 0, "{row}");
        assert_near_linear(one, two, three);
    }
}

/// An interface with an associated type `Next` that one conformance grows without end (`U`),
/// beside the conformance `Z` that does not. A base `T.Next` is then of unbounded growth for the
/// graph, which stands for the choices of every conformance, whatever type it is for.
const UNBOUNDED: &str = "interface S {\n    type Next: S\n    type Item\n}\nstruct Z: S {\n    type Next = Z\n    type Item = i64\n}\nstruct U<T: S>: S {\n    type Next = U<U<T.Next>>\n    type Item = i64\n}\n";

/// An interface with a type parameter, and a class whose conformance to it for `i64` grows the
/// type that it chooses, with a conformance of the same class for `bool` that chooses `i64`.
const S: &str = "interface S<A> {\n    type Item\n}\n";
const OTHER_ARGUMENTS: &str = "struct W<T>: S<i64> {\n    type Item = E<W<W<T>>>\n}\nextend<T> W<T>: S<bool> {\n    type Item = i64\n}\n";

/// The older form of the same: an associated type that is bound by the interface itself, so that
/// the enum can hold the enum of it. The choices for each class follow, and then `PARTS_ENUM`.
const PARTS: &str = "interface S<A> {\n    type Item: S<bool>\n}\nstruct Z {}\nextend Z: S<bool> {\n    type Item = Z\n}\nextend Z: S<i64> {\n    type Item = Z\n}\nstruct W<T> {}\n";
const PARTS_ENUM: &str = "enum E<T: S<bool>> {\n    End\n    A(E<T.Item>)\n}\nfn main() {}";

/// A choice that passes the type on as it is, or shorter, or that names no parameter, or that a
/// conformance makes for other interface arguments than the use has, closes no cycle, and the
/// enum that holds it stays unmarked.
#[test]
fn choice_of_an_associated_type_that_does_not_grow_should_not_be_reported() {
    let item = "interface I {\n    type Item\n}\n";
    let chain = "interface I {\n    type Item\n}\ninterface Nx {\n    type Next: I\n}\n";
    let list = "enum F: Eq {\n    X(E<W<i64>>)\n}\nfn main() {}";
    let rows = [
        (
            "a choice that shrinks the type",
            format!(
                "{item}struct W<T>: I {{\n    type Item = T\n}}\nenum E<T: I> {{\n    End\n    A(T.Item)\n}}\n{list}"
            ),
        ),
        (
            "a choice that names the enum at the depth of its target",
            format!(
                "{item}struct W<T>: I {{\n    type Item = E<W<T>>\n}}\nenum E<T: I> {{\n    End\n    A(T.Item)\n}}\n{list}"
            ),
        ),
        (
            // The enum holds `T.Item`, so the choice is read: it names the enum with the
            // parameter of its target, one level shorter than `E<W<T>>` does.
            "a choice that names the enum one level shorter",
            format!(
                "{item}struct Z: I {{\n    type Item = i64\n}}\nstruct W<T: I>: I {{\n    type Item = E<T>\n}}\nenum E<T: I> {{\n    End\n    A(T.Item)\n}}\nenum F: Eq {{\n    X(E<W<Z>>)\n}}\nfn main() {{}}"
            ),
        ),
        (
            "a choice that names no parameter",
            format!(
                "{item}struct W<T>: I {{\n    type Item = i64\n}}\nenum E<T: I> {{\n    End\n    A(T.Item)\n}}\n{list}"
            ),
        ),
        (
            "an associated type of an associated type that shrinks",
            format!(
                "{chain}struct X<T>: Nx {{\n    type Next = W<T>\n}}\nstruct W<T>: I {{\n    type Item = E<X<T>>\n}}\nenum E<T: Nx> {{\n    End\n    A(T.Next.Item)\n}}\nenum F: Eq {{\n    Y(E<X<i64>>)\n}}\nfn main() {{}}"
            ),
        ),
        // A choice that a conformance to `S<i64>` makes is not one that `T.Item` with `T: S<bool>`
        // can mean, whatever it names.
        (
            "an enum, and a choice made for other interface arguments that grows",
            format!("{S}{OTHER_ARGUMENTS}enum E<T: S<bool>> {{\n    End\n    A(T.Item)\n}}\nfn main() {{}}"),
        ),
        (
            "a class, and a choice made for other interface arguments that grows",
            format!("{S}struct W<T>: S<i64> {{\n    type Item = H<W<W<T>>>\n}}\nextend<T> W<T>: S<bool> {{\n    type Item = i64\n}}\nstruct H<T: S<bool>> {{\n    v: T.Item?\n}}\nfn main() {{}}"),
        ),
        (
            "an enum that holds the enum of the associated type, and a choice that grows",
            format!("{PARTS}extend<T> W<T>: S<i64> {{\n    type Item = W<W<T>>\n}}\nextend<T> W<T>: S<bool> {{\n    type Item = Z\n}}\n{PARTS_ENUM}"),
        ),
        (
            "the same, and a choice for the other arguments that keeps the depth",
            format!("{PARTS}extend<T> W<T>: S<i64> {{\n    type Item = W<W<T>>\n}}\nextend<T> W<T>: S<bool> {{\n    type Item = W<T>\n}}\n{PARTS_ENUM}"),
        ),
        (
            "an interface with two type parameters",
            "interface S<A, B> {\n    type Item\n}\nstruct W<T>: S<i64, bool> {\n    type Item = E<W<W<T>>>\n}\nextend<T> W<T>: S<bool, i64> {\n    type Item = i64\n}\nenum E<T: S<bool, i64>> {\n    End\n    A(T.Item)\n}\nfn main() {}".to_string(),
        ),
        // The associated type is of unbounded growth for `U`, which no value of the program is.
        (
            "an associated type of unbounded growth, and no choice that names a parameter",
            format!("{UNBOUNDED}enum E<T: S> {{\n    End\n    A(T.Next.Item)\n}}\nfn main() {{\n    let e: E<Z> = E.End\n    print(e == e)\n}}"),
        ),
        (
            "an associated type of unbounded growth, and a choice that shrinks the enum",
            format!("{UNBOUNDED}struct W<T: S>: S {{\n    type Next = W<T>\n    type Item = E<T>\n}}\nenum E<T: S> {{\n    End\n    A(T.Next.Item)\n}}\nfn main() {{\n    let e: E<W<Z>> = E.End\n    print(e == e)\n}}"),
        ),
        (
            "the same, through a chain of three links",
            format!("{UNBOUNDED}struct W<T: S>: S {{\n    type Next = W<T>\n    type Item = E<T>\n}}\nenum E<T: S> {{\n    End\n    A(T.Next.Next.Item)\n}}\nfn main() {{\n    let e: E<W<Z>> = E.End\n    print(e == e)\n}}"),
        ),
        (
            // The growth of `Next` for `S<i64>` is unbounded, and for `S<bool>` it shrinks: the
            // use of `S<bool>` reads the slot of its own arguments.
            "an associated type of unbounded growth for other interface arguments",
            "interface S<A> {\n    type Next: S<A>\n    type Item\n}\nstruct Z: S<bool> {\n    type Next = Z\n    type Item = i64\n}\nstruct U<T: S<i64>>: S<i64> {\n    type Next = U<U<T.Next>>\n    type Item = i64\n}\nstruct W<T: S<bool>>: S<bool> {\n    type Next = T\n    type Item = E<W<W<T>>>\n}\nenum E<T: S<bool>> {\n    End\n    A(T.Next.Item)\n}\nfn main() {\n    let e: E<W<Z>> = E.End\n    print(e == e)\n}".to_string(),
        ),
        (
            "an interface argument list that no conformance has",
            format!("{S}struct W<T>: S<i64> {{\n    type Item = E<W<W<T>>>\n}}\nenum E<T: S<bool>> {{\n    End\n    A(T.Item)\n}}\nfn main() {{}}"),
        ),
    ];
    for (row, src) in rows {
        let found: Vec<Code> = diags(&src).iter().map(Diagnostic::code).collect();
        assert!(
            !found.contains(&Code::InstantiationCycle),
            "row `{row}`: {found:?}"
        );
    }
}

/// An interface with two links that lead to the item, a class `Z` that ends them, and a class `U`
/// that no program uses and that chooses `Other` as `U` again: the link `Other` is never `W`.
const TWO_LINKS: &str = "interface S {\n    type Next: S\n    type Other: S\n    type Item\n}\nstruct Z: S {\n    type Next = Z\n    type Other = Z\n    type Item = i64\n}\nstruct U<T: S>: S {\n    type Next = U<T>\n    type Other = U<T>\n    type Item = i64\n}\n";

/// A class `W` that ends `Other` with `Z` and grows the enum `E` that holds `T.Other.Item`.
const W_ENDS_OTHER: &str = "struct W<T: S>: S {\n    type Next = W<T>\n    type Other = Z\n    type Item = E<W<W<T>>>\n}\n";

const COMPARED: &str = "fn main() {\n    let e: E<W<Z>> = E.End\n    print(e == e)\n}";

/// A use `T.Other.Item` means a choice of `Item` that a class makes, and `T.Other` is a type that
/// a choice of `Other` names. When no choice of `Other` names the class of a growing choice of
/// `Item`, the use never means that choice, and the beginning of the link makes no cycle.
#[test]
fn choice_of_a_class_that_the_link_cannot_choose_should_not_be_reported() {
    let rows = [
        (
            "an enum holds the associated type of a link",
            format!(
                "{TWO_LINKS}{W_ENDS_OTHER}enum E<T: S> {{\n    End\n    A(T.Other.Item)\n}}\n{COMPARED}"
            ),
        ),
        (
            "a class holds the associated type of a link",
            format!(
                "{TWO_LINKS}{W_ENDS_OTHER}struct C<T: S> {{\n    f: T.Other.Item\n}}\nfn main() {{}}"
            )
            .replace("E<W<W<T>>>", "C<W<W<T>>>"),
        ),
        (
            "a chain of two links, one of which is unbounded for the class that is unused",
            format!(
                "{UNBOUNDED_AND_OTHER}{W_ENDS_OTHER}enum E<T: S> {{\n    End\n    A(T.Next.Other.Item)\n}}\n{COMPARED}"
            ),
        ),
        (
            // The class `W` is a choice of the link, but its choice for `S<bool>` is not one that
            // the use for `S<i64>` can mean.
            "a link that can choose the class, and a choice for other interface arguments",
            format!(
                "{LINKED}struct W<T>: S<bool> {{\n    type Link = W<T>\n    type Item = E<W<W<T>>>\n}}\nextend<T> W<T>: S<i64> {{\n    type Link = W<T>\n    type Item = T\n}}\nenum E<T: S<i64>> {{\n    End\n    A(T.Link.Item)\n}}\nfn main() {{}}"
            ),
        ),
    ];
    for (row, src) in rows {
        let found: Vec<Code> = diags(&src).iter().map(Diagnostic::code).collect();
        assert!(
            !found.contains(&Code::InstantiationCycle),
            "row `{row}`: {found:?}"
        );
    }
}

/// An interface with a type parameter, an associated type `Link` that leads to the item, and the
/// item.
const LINKED: &str = "interface S<A> {\n    type Link: S<A>\n    type Item\n}\n";

/// `TWO_LINKS` with a `Next` of the class `U` that grows without end, which the issue shows.
const UNBOUNDED_AND_OTHER: &str = "interface S {\n    type Next: S\n    type Other: S\n    type Item\n}\nstruct Z: S {\n    type Next = Z\n    type Other = Z\n    type Item = i64\n}\nstruct U<T: S>: S {\n    type Next = U<U<T.Next>>\n    type Other = U<T>\n    type Item = i64\n}\n";

/// A use reads at most `MATCHING_CHOICES` heads and choices to find the choices that it can mean.
/// Above that, it feeds all the choices of the associated type, so a class that the link cannot
/// choose gives the error: the check is cautious, and its graph stays in proportion to the
/// program.
#[test]
fn use_of_a_link_above_the_cap_should_feed_every_choice() {
    // `heads` classes `C0`, `C1` and so on are the types that the link `Link` can be, and none of
    // them is `W`, whose choice of `Item` grows: the filter shows that it is not meant.
    let heads = |n: usize| {
        let mut src = String::from(
            "interface S {\n    type Link: S\n    type Item\n}\nstruct W<T>: S {\n    type Link = C0<T>\n    type Item = E<W<W<T>>>\n}\nenum E<T: S> {\n    End\n    A(T.Link.Item)\n}\n",
        );
        for i in 0..n {
            let next = (i + 1) % n;
            writeln!(
                src,
                "struct C{i}<T>: S {{\n    type Link = C{next}<T>\n    type Item = i64\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src + "fn main() {}"
    };
    // The link is always `W`, which makes `n` choices of `Item`, one for each of `n` interface
    // arguments. The class `X` is no head, and its choice of `Item` for the arguments of the use
    // grows: only the hub of all the choices reaches it.
    let choices = |n: usize| {
        let mut src = String::from(
            "interface S<A> {\n    type Link: S<A>\n    type Item\n}\nstruct X<T>: S<K0> {\n    type Link = W<T>\n    type Item = E<X<X<T>>>\n}\nenum E<T: S<K0>> {\n    End\n    A(T.Link.Item)\n}\nstruct W<T>: S<K0> {\n    type Link = W<T>\n    type Item = T\n}\n",
        );
        for i in 0..n {
            writeln!(src, "struct K{i} {{}}").expect("writing to a `String` should succeed");
            if i > 0 {
                writeln!(
                    src,
                    "extend<T> W<T>: S<K{i}> {{\n    type Link = W<T>\n    type Item = T\n}}"
                )
                .expect("writing to a `String` should succeed");
            }
        }
        src + "fn main() {}"
    };
    // A head and a choice each cost one read, and the cap is 64: the rows on each side of it.
    let rows = [
        ("3 heads", heads(3), false),
        ("64 heads", heads(64), false),
        ("65 heads", heads(65), true),
        ("70 heads", heads(70), true),
        ("63 choices and a head", choices(63), false),
        ("64 choices and a head", choices(64), true),
        ("80 choices and a head", choices(80), true),
    ];
    for (row, src, reported) in rows {
        let found: Vec<Code> = diags(&src).iter().map(Diagnostic::code).collect();
        assert_eq!(
            found.contains(&Code::InstantiationCycle),
            reported,
            "row `{row}`: {found:?}"
        );
    }
}

/// The edges of a use that can mean `n` choices stay in proportion to the program, and so do the
/// reads that find them: above `MATCHING_CHOICES`, the use feeds the hub of all the choices.
#[test]
fn uses_of_a_link_with_many_choices_should_cost_edges_in_proportion_to_the_program() {
    // `n` classes that each choose `Link` as the next class and make a choice of `Item`, so that
    // a use `T.Link.Item` can mean `n` choices, and `n` enums that each hold one such use: with
    // a gate for each match the edges are `n` times `n`. The sizes are ten times the cap and
    // more, so that the fall back is what keeps them in line.
    let edges = |n: usize| {
        let mut src = String::from(
            "interface S {\n    type Link: S\n    type Item\n}\nstruct Box<T> {\n    v: T\n}\n",
        );
        for i in 0..n {
            let next = (i + 1) % n;
            writeln!(
                src,
                "struct C{i}<T>: S {{\n    type Link = C{next}<T>\n    type Item = Box<T>\n}}\nenum U{i}<T: S> {{\n    End\n    A(T.Link.Item)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src += "fn main() {}";
        cycle::EDGES.set(0);
        cycle::MATCHING_READS.set(0);
        let found: Vec<Code> = diags(&src).iter().map(Diagnostic::code).collect();
        assert!(!found.contains(&Code::InstantiationCycle), "{found:?}");
        (cycle::EDGES.get(), cycle::MATCHING_READS.get())
    };
    let (one, two, three) = (edges(640), edges(1280), edges(1920));
    assert_near_linear(one.0, two.0, three.0);
    // A use reads at most the cap, so the reads, too, stay in proportion to the program.
    assert_near_linear(one.1, two.1, three.1);
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row for each case of the table")]
fn to_string_should_not_answer_a_call_of_a_struct_field_of_that_name() {
    let decls = "\
struct S {
    to_string: i64
}
struct SG<T> {
    to_string: T
}
type SA = S
type SGA<T> = SG<T>
struct S2 {
    x: i64
}
";
    let read_fix = |at: Needle, from, to| {
        vec![
            Report::new(Code::FieldNotMethod, at)
                .fix(true, 1, (from, to))
                .after(After::Clean),
        ]
    };

    let to_string_type_arg = format!(
        "{decls}fn main() {{\n    let s = S(to_string: 1)\n    print(s.to_string<i64>())\n}}\n"
    );
    let x_type_arg =
        format!("{decls}fn main() {{\n    let s = S2(x: 1)\n    print(s.x<i64>())\n}}\n");
    let explicit_display = "\
struct S {
    to_string: i64
}
extend S: Display {
    fn to_string(self) -> string { \"s\" }
}
fn main() {
    let s = S(to_string: 1)
    print(s.to_string())
}
";
    let generic_display = "\
struct S {
    to_string: i64
}
fn show<T: Display>(x: T) -> string { x.to_string() }
fn main() {
    print(show(S(to_string: 1)))
}
";
    let unchanged: Vec<ErrorRow<'_>> = vec![
        (
            "print on struct with field named to_string, unchanged",
            format!("{decls}fn main() {{\n    print(S(to_string: 1))\n}}\n"),
            Vec::new(),
        ),
        (
            "string interpolation on struct with field named to_string, unchanged",
            format!("{decls}fn main() {{\n    let s = S(to_string: 1)\n    print(\"{{s}}\")\n}}\n"),
            Vec::new(),
        ),
        (
            "generic Display bound on struct with field named to_string, unchanged",
            generic_display.to_owned(),
            Vec::new(),
        ),
        (
            "dot to_string on optional struct with field named to_string, unchanged",
            format!(
                "{decls}fn main() {{\n    let os: S? = S(to_string: 1)\n    print(os.to_string())\n}}\n"
            ),
            Vec::new(),
        ),
        (
            "explicit Display conformance on struct with field named to_string, unchanged",
            explicit_display.to_owned(),
            Vec::new(),
        ),
        (
            "field read of to_string on struct, unchanged",
            format!(
                "{decls}fn main() {{\n    let s = S(to_string: 1)\n    let _x: i64 = s.to_string\n}}\n"
            ),
            Vec::new(),
        ),
        (
            "generated to_string on struct without to_string field, unchanged",
            format!("{decls}fn main() {{\n    let s2 = S2(x: 1)\n    print(s2.to_string())\n}}\n"),
            Vec::new(),
        ),
        (
            "type argument on to_string field of struct, unchanged",
            to_string_type_arg.clone(),
            vec![(
                Code::TypeArguments,
                where_is(&to_string_type_arg, "s.to_string"),
            )],
        ),
        (
            "type argument on plain field of struct, unchanged",
            x_type_arg.clone(),
            vec![(Code::TypeArguments, where_is(&x_type_arg, "s.x"))],
        ),
    ];
    error_rows(&unchanged);

    let failing_cond = "\
struct Node { d: any Display }
struct SG<T> {
    to_string: T
}
extend<T: Eq> SG<T>: Display {
    fn to_string(self) -> string { \"sg\" }
}
fn main() {
    print(SG(to_string: Node(d: 1)).to_string())
}
";
    let dup_inherent = "\
struct S {
    to_string: i64
    fn to_string(self) -> string { \"s\" }
}
fn main() {
    let s = S(to_string: 1)
    print(s.to_string())
}
";
    let failing_extra: Vec<ErrorRow<'_>> = vec![
        (
            "generic struct field named to_string with failing conditional Display conformance",
            failing_cond.to_owned(),
            vec![(
                Code::NotConform,
                where_is(failing_cond, "SG(to_string: Node(d: 1))"),
            )],
        ),
        (
            "struct with field named to_string and duplicate method matches class cascade",
            dup_inherent.to_owned(),
            vec![
                (Code::DefinedTwice, (3, 8)),
                (Code::FieldNotMethod, where_is(dup_inherent, "to_string()")),
            ],
        ),
    ];
    error_rows(&failing_extra);

    fix_rows(&[
        FixRow {
            id: "plain struct field named to_string called with no arguments",
            src: format!(
                "{decls}fn main() {{\n    let s = S(to_string: 1)\n    print(s.to_string())\n}}\n"
            ),
            reports: read_fix(("s.", "to_string"), "s.to_string()", "s.to_string"),
        },
        FixRow {
            id: "generic struct field named to_string called with no arguments",
            src: format!("{decls}fn main() {{\n    print(SG(to_string: 1).to_string())\n}}\n"),
            reports: read_fix(
                ("SG(to_string: 1).", "to_string"),
                "SG(to_string: 1).to_string()",
                "SG(to_string: 1).to_string",
            ),
        },
        FixRow {
            id: "optional struct field named to_string called with safe operator",
            src: format!(
                "{decls}fn main() {{\n    let os: S? = S(to_string: 1)\n    print(os?.to_string())\n}}\n"
            ),
            reports: read_fix(("os?.", "to_string"), "os?.to_string()", "os?.to_string"),
        },
        FixRow {
            id: "plain struct alias field named to_string called with no arguments",
            src: format!(
                "{decls}fn main() {{\n    let a: SA = SA(to_string: 1)\n    print(a.to_string())\n}}\n"
            ),
            reports: read_fix(("a.", "to_string"), "a.to_string()", "a.to_string"),
        },
        FixRow {
            id: "generic struct alias field named to_string called with no arguments",
            src: format!(
                "{decls}fn main() {{\n    let a = SGA(to_string: 1)\n    print(a.to_string())\n}}\n"
            ),
            reports: read_fix(("a.", "to_string"), "a.to_string()", "a.to_string"),
        },
        FixRow {
            id: "optional generic struct alias field named to_string called with safe operator",
            src: format!(
                "{decls}fn main() {{\n    let a: SGA<i64>? = SGA(to_string: 1)\n    print(a?.to_string())\n}}\n"
            ),
            reports: read_fix(("a?.", "to_string"), "a?.to_string()", "a?.to_string"),
        },
        FixRow {
            id: "plain struct field named to_string called with one argument",
            src: format!(
                "{decls}fn main() {{\n    let s = S(to_string: 1)\n    print(s.to_string(1))\n}}\n"
            ),
            reports: vec![Report::new(Code::FieldNotMethod, ("s.", "to_string"))],
        },
        FixRow {
            id: "generic struct field named to_string called with one argument",
            src: format!("{decls}fn main() {{\n    print(SG(to_string: 1).to_string(2))\n}}\n"),
            reports: vec![Report::new(
                Code::FieldNotMethod,
                ("SG(to_string: 1).", "to_string"),
            )],
        },
        FixRow {
            id: "optional struct field named to_string called with one argument",
            src: format!(
                "{decls}fn main() {{\n    let os: S? = S(to_string: 1)\n    print(os?.to_string(1))\n}}\n"
            ),
            reports: vec![Report::new(Code::FieldNotMethod, ("os?.", "to_string"))],
        },
    ]);
}

/// How `lang_path` finds the language interface `interface` for `ty`, once the checker has
/// recorded every conformance of `src`.
fn path_of(src: &str, ty: &str, interface: &str) -> LangPath {
    // The type is the parameter of a function that follows the program.
    with_probe(src, ("T", ty), interface, |checker, ty, interface| {
        checker.lang_path(ty, interface)
    })
}

/// Checks `src` up to its conformances, with the function `probe<params>(x: ty)` after it, and
/// gives `f` the checker, the type `ty` with the parameters in scope, and the language interface
/// `interface`. A program may be broken: the checker then holds the poison of its broken items.
fn with_probe<R>(
    src: &str,
    (params, ty): (&str, &str),
    interface: &str,
    f: impl FnOnce(&mut Checker<'_>, Type, tir::InterfaceId) -> R,
) -> R {
    let src = format!("{src}fn probe<{params}>(x: {ty}) {{}}\n");
    let lexed = crate::lexer::lex(&src).expect("the source should lex");
    let program = crate::parser::parse(lexed, false).program;
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, &src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    let probe = (checker.signatures.iter())
        .find(|signature| signature.name == "probe")
        .expect("the program should declare `probe`");
    let ty = probe.params[0].expect("the row should name a type of the program");
    let (scope, bounds) = (probe.type_params.clone(), probe.bounds.clone());
    let interface = match interface {
        "Display" => checker.lang.display,
        "Eq" => checker.lang.eq,
        "Ord" => checker.lang.ord,
        other => panic!("{other} is no language interface of the rows"),
    };
    let (out, _) = checker.with_body(Body::default(), |checker| {
        checker.body.types.set_type_scope(&scope, bounds);
        f(checker, ty, interface)
    });
    out
}

#[test]
fn lang_path_should_choose_the_path_of_each_language_interface() {
    let boxed = "struct Node { d: any Display }\nstruct Box<T> {\n    v: T\n}\n";
    let eq = "extend<T: Ord> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool { true }\n}\n";
    let display =
        "extend<T: Eq> Box<T>: Display {\n    fn to_string(self) -> string { \"b\" }\n}\n";
    let rows = [
        // A written conformance whose bounds hold.
        (
            "written Eq",
            format!("{boxed}{eq}"),
            "Box<i64>",
            "Eq",
            LangPath::Written(0),
        ),
        // Its bounds fail: no fallback to the generated rule, which has no `Eq` for a class.
        (
            "written Eq that fails",
            format!("{boxed}{eq}"),
            "Box<bool>",
            "Eq",
            LangPath::None,
        ),
        (
            "class with no Eq",
            boxed.to_string(),
            "Node",
            "Eq",
            LangPath::None,
        ),
        // `Display` falls back to the generated rule when each written record fails.
        (
            "written Display",
            format!("{boxed}{display}"),
            "Box<i64>",
            "Display",
            LangPath::Written(0),
        ),
        (
            "written Display that fails",
            format!("{boxed}{display}"),
            "Box<Node>",
            "Display",
            LangPath::Generated,
        ),
        (
            "class with no Display",
            boxed.to_string(),
            "Node",
            "Display",
            LangPath::Generated,
        ),
        ("number", String::new(), "i64", "Eq", LangPath::Generated),
        (
            "number Ord",
            String::new(),
            "i64",
            "Ord",
            LangPath::Generated,
        ),
        ("bool Ord", String::new(), "bool", "Ord", LangPath::None),
        (
            "enum",
            "enum Dir {\n    North\n}\n".to_string(),
            "Dir",
            "Eq",
            LangPath::Generated,
        ),
        // A broken block may have given the type the conformance.
        (
            "broken block",
            "struct C {}\nextend C: {}\n".to_string(),
            "C",
            "Eq",
            LangPath::PoisonOnly,
        ),
        // A conformance with too few methods has its own error, and no code is made from it.
        (
            "record with no methods",
            "struct C: Eq { d: any Display }\n".to_string(),
            "C",
            "Eq",
            LangPath::None,
        ),
    ];
    for (row, src, ty, interface, expected) in rows {
        assert_eq!(path_of(&src, ty, interface), expected, "{row}");
    }
}

#[test]
fn lang_path_should_find_the_to_string_of_a_plain_block_as_the_display() {
    let rows = [
        // A `to_string` in a plain block replaces the generated `Display`, listed or not.
        (
            "listed Display and a plain block with to_string",
            "struct C: Display {}\nextend C {\n    fn to_string(self) -> string { \"c\" }\n}\n"
                .to_string(),
            "C",
            "Display",
            LangPath::Written(7),
        ),
        (
            "plain block with to_string",
            "struct C {}\nextend C {\n    fn to_string(self) -> string { \"c\" }\n}\n".to_string(),
            "C",
            "Display",
            LangPath::Written(7),
        ),
        (
            "listed Display of an enum and a plain block with to_string",
            "enum E: Display {\n    A\n}\nextend E {\n    fn to_string(self) -> string { \"e\" }\n}\n"
                .to_string(),
            "E",
            "Display",
            LangPath::Written(7),
        ),
        (
            "listed Display with no method",
            "struct C: Display {}\n".to_string(),
            "C",
            "Display",
            LangPath::Generated,
        ),
    ];
    for (row, src, ty, interface, expected) in rows {
        assert_eq!(path_of(&src, ty, interface), expected, "{row}");
    }
}

/// The part that makes `ty` fail `interface`, as `failing_leaf` finds it, written as the program
/// does. A type that holds, or one with no part to find, is itself.
fn leaf_of(src: &str, (params, ty): (&str, &str), interface: &str) -> String {
    with_probe(src, (params, ty), interface, |checker, ty, interface| {
        let leaf = checker.failing_leaf(ty, interface, TypeArgs::NONE);
        checker.type_name(leaf)
    })
}

#[test]
fn failing_leaf_should_name_the_part_that_fails_on_its_own() {
    let node = "struct Node { d: any Display }\n";
    let hold = format!("{node}enum H {{\n    N(Node)\n}}\n");
    let pair = "enum Pair<T> {\n    X(T)\n}\nextend<T: Ord> Pair<T>: Eq {\n    fn eq(self, other: Pair<T>) -> bool { true }\n}\n";
    let rows = [
        ("a class", node.to_string(), "Node", "Eq", "any Display"),
        ("an enum holding a class", hold.clone(), "H", "Eq", "any Display"),
        ("an array of classes", hold, "[H?]", "Eq", "any Display"),
        (
            "an enum that meets itself before the class",
            format!("{node}enum A {{\n    X(B)\n    Y(Node)\n}}\nenum B {{\n    Z(A)\n}}\n"),
            "B",
            "Eq",
            "any Display",
        ),
        ("a type parameter", String::new(), "[T?]", "Eq", "T"),
        ("a type with no Ord", String::new(), "bool", "Ord", "bool"),
        ("a record whose bound fails", pair.to_string(), "[Pair<bool>]", "Eq", "Pair<bool>"),
        ("a record whose bound holds", pair.to_string(), "[Pair<i64>]", "Eq", "[Pair<i64>]"),
        ("a type that holds", String::new(), "i64", "Eq", "i64"),
        (
            "an enum that grows",
            "enum Nest<U> {\n    End\n    Next(Nest<[U]>)\n}\n".to_string(),
            "[Nest<i64>]",
            "Eq",
            "[Nest<i64>]",
        ),
        ("a poisoned class", "struct C {}\nextend C: {}\n".to_string(), "C", "Eq", "C"),
        (
            "a payload with no choice",
            "interface Plain {\n    type Item\n}\nstruct Bare: Plain {}\nenum W<S: Plain> {\n    A(S.Item)\n}\n"
                .to_string(),
            "W<Bare>",
            "Eq",
            "W<Bare>",
        ),
    ];
    for (row, src, ty, interface, leaf) in rows {
        assert_eq!(leaf_of(&src, ("T", ty), interface), leaf, "{row}");
    }
    // A parameter and an associated type fail on their own when their bounds lack the interface.
    let items = "interface Plain {\n    type Item\n}\ninterface Source {\n    type Item: Eq\n}\n";
    let bounded = [
        ("a parameter with the bound", "T: Eq", "[T]", "Eq", "[T]"),
        ("a parameter without the bound", "T: Eq", "T", "Ord", "T"),
        (
            "an item with the bound",
            "S: Source",
            "[S.Item]",
            "Eq",
            "[S.Item]",
        ),
        (
            "an item without the bound",
            "S: Plain",
            "[S.Item]",
            "Eq",
            "S.Item",
        ),
    ];
    for (row, params, ty, interface, leaf) in bounded {
        assert_eq!(leaf_of(items, (params, ty), interface), leaf, "{row}");
    }
}

#[test]
fn failing_leaf_should_not_keep_a_none_that_was_found_with_a_cycle_cut_short() {
    // Read from `Y`, the walk of `X` skips `Y`, which it is inside of, and `X` holds through its
    // other choice: that `None` is true only while `Y` is in progress. Read on its own, `X` goes
    // through `Y` and finds `A`, so the first answer must not be kept for `X`.
    let src = "struct A { d: any Display }\nenum Y {\n    P(X)\n    Q(A)\n}\nenum X {\n    R(Y)\n    S(i64)\n}\nfn other(x: X) {}\n";
    let leaves = with_probe(src, ("T", "Y"), "Eq", |checker, y, eq| {
        let other = (checker.signatures.iter())
            .find(|signature| signature.name == "other")
            .and_then(|signature| signature.params[0])
            .expect("the program should declare `other`");
        [y, other].map(|ty| {
            let leaf = checker.failing_leaf(ty, eq, TypeArgs::NONE);
            checker.type_name(leaf)
        })
    });
    assert_eq!(leaves, ["any Display", "any Display"]);
}

/// Each row asks `failing_leaf` for `R`, then for the parameter of `other`. Row 1 closes the
/// component `C0`, `C1` inside the walk of `R`. In row 2, the cut against `R` is two levels down,
/// under `X` and `Y`.
#[test]
fn failing_leaf_should_name_the_part_each_type_reaches_after_an_earlier_walk() {
    let rows = [
        (
            "a cycle that closes before its root ends in a part",
            "struct Node { d: any Display }\nenum C0 {\n    A(C1)\n    V(i64)\n}\nenum C1 {\n    A(C0)\n    V(i64)\n}\nenum R {\n    A(C0)\n    N(Node)\n}\nfn other(x: C0) {}\n",
            ["any Display", "C0"],
        ),
        (
            "a cut two levels down",
            "struct Node { d: any Display }\nenum R {\n    A(X)\n    N(Node)\n}\nenum X {\n    A(Y)\n    V(i64)\n}\nenum Y {\n    A(R)\n    V(i64)\n}\nfn other(x: X) {}\n",
            ["any Display", "any Display"],
        ),
    ];
    for (row, src, expected) in rows {
        let leaves = with_probe(src, ("T", "R"), "Eq", |checker, r, eq| {
            let other = (checker.signatures.iter())
                .find(|signature| signature.name == "other")
                .and_then(|signature| signature.params[0])
                .expect("the program should declare `other`");
            [r, other].map(|ty| {
                let leaf = checker.failing_leaf(ty, eq, TypeArgs::NONE);
                checker.type_name(leaf)
            })
        });
        assert_eq!(leaves, expected, "{row}");
    }
}

/// The step that passes the budget panics, so a query that blows up fails at once.
#[test]
#[should_panic(expected = "conforms should stay within its budget of 3 steps")]
fn conforms_should_panic_at_the_step_that_passes_its_budget() {
    CONFORMS_STEPS.set(0);
    CONFORMS_BUDGET.set(3);
    checked(&chain(5));
}

#[test]
fn a_later_head_should_leave_an_earlier_pending_answer_alone() {
    // `A` waits for `R`, which is open. Then `B` is a head of its own, and commits itself only:
    // `R` fails through `Node`, and `A`, which rested on it, fails with it.
    let decls = "struct Node { d: any Display }\nenum R {\n    P(A)\n    Q(B)\n    W(Node)\n}\nenum A {\n    X(R)\n}\nenum B {\n    Y(i64)\n}";
    let calls = ["need_eq(r)", "need_eq(a)"];
    let src = calling(decls, "r: R, a: A", &calls);
    codes(&src, &failures(&src, &calls));
    // `R`, `A`, `B` and `Node` are each decided once.
    assert_eq!(steps(&src).0, 4);
    // With no `Node` to fail, the same enums hold.
    let decls = "enum R {\n    P(A)\n    Q(B)\n}\nenum A {\n    X(R)\n}\nenum B {\n    Y(i64)\n}";
    assert_eq!(steps(&asking(decls, "eq", "R")), (3, vec![]));
}

#[test]
fn growing_marks_should_search_each_component_once_for_a_shrinking_ring() {
    // `n` enums that each hold the next, and the last the first, with the argument `S.Item`,
    // which is one level less than `S`: the ring has a negative weight and no positive cycle.
    // One search of the ring reads its edges a few times; a search for each of the `n`
    // enums would read them `n` times each.
    let ring = |n: usize| {
        let mut src = String::from(
            "interface Seq {\n    type Item: Seq\n}\nstruct Wrap<T> {\n    v: T\n}\nextend<T: Seq> Wrap<T>: Seq {\n    type Item = T\n}\nstruct Stop {}\nextend Stop: Seq {\n    type Item = Stop\n}\n",
        );
        for i in 0..n {
            let next = (i + 1) % n;
            writeln!(
                src,
                "enum E{i}<S: Seq> {{\n    End\n    Next(E{next}<S.Item>)\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src += "fn main() {}";
        cycle::BELLMAN_FORD_STEPS.set(0);
        clean(&src);
        cycle::BELLMAN_FORD_STEPS.get()
    };
    // 20, 40 and 60 enums: ten times the smallest size that a quadratic search shows.
    assert_near_linear(ring(20), ring(40), ring(60));
}

#[test]
fn growing_marks_should_read_only_the_declarations_that_can_grow() {
    // `n` generic enums that name a generic class and no other declaration, and `rest` besides.
    // The graph of the marks holds the edges of the declarations on a cycle that can grow: none
    // for the `n`, whatever their number.
    let edges = |n: usize, rest: &str| {
        let mut src = String::from("struct Wrap<T> {\n    v: T\n}\n");
        for i in 0..n {
            writeln!(src, "enum E{i}<T> {{\n    A(Wrap<T>)\n    B([Wrap<T>])\n}}")
                .expect("writing to a `String` should succeed");
        }
        src += rest;
        src += "fn main() {}";
        cycle::MARK_EDGES.set(0);
        // A cycle that grows is E0140, which the marks do not need to see.
        diags(&src);
        cycle::MARK_EDGES.get()
    };
    // Cycles that pass each parameter on as it is, or that have no parameter, cannot grow.
    let steady = [
        "enum List<T> {\n    Nil\n    Cons(T, List<T>)\n}\n",
        "enum P<A, B> {\n    X(Q<B, A>)\n}\nenum Q<A, B> {\n    Y([P<A, B>])\n}\n",
        "enum Tree {\n    Leaf\n    Fork(Tree, Tree)\n}\n",
        // The argument `[T]` is outside the cycle: `Wrap` does not name `List`.
        "enum List<T> {\n    Nil\n    Cons(Wrap<[T]>, List<T>)\n}\n",
        // The argument `[T]` comes from outside the cycle: `List` does not name `Outer`.
        "enum Outer<T> {\n    A(List<[T]>)\n}\nenum List<T> {\n    Nil\n    Cons(T, List<T>)\n}\n",
    ];
    for rest in steady {
        clean(&format!(
            "struct Wrap<T> {{\n    v: T\n}}\n{rest}fn main() {{}}"
        ));
        assert_eq!(edges(0, rest), 0, "{rest}");
        assert_eq!(edges(60, rest), 0, "60 more enums: {rest}");
    }
    // A cycle with an argument that is not a parameter alone can grow, and gives its edges.
    let growable = [
        "enum G<T> {\n    End\n    A(G<[T]>)\n}\n",
        "enum P<T> {\n    End\n    X(Q<T>)\n}\nenum Q<T> {\n    Y(P<Wrap<T>>)\n}\n",
    ];
    for rest in growable {
        let alone = edges(0, rest);
        assert!(alone > 0, "the cycle gives edges: {rest}");
        assert_eq!(edges(60, rest), alone, "60 more enums, same edges: {rest}");
    }
}

/// A class with a written `Eq` and `Ord`, which the operator rows compare.
const CIRCLE: &str = "struct Circle: Eq, Ord {\n    r: i64\n    fn eq(self, other: Self) -> bool { self.r == other.r }\n    fn less(self, other: Self) -> bool { self.r < other.r }\n}\n";

#[test]
fn operators_should_lower_to_the_spec_formulas() {
    let decls = format!(
        "{CIRCLE}enum Expr: Eq {{\n    Num(i64)\n    Add(Expr, Expr)\n}}\nfn f() -> Circle {{ Circle(r: 1) }}\nfn g() -> Circle {{ Circle(r: 2) }}\nfn main() {{\n"
    );
    // Each row: the statement in `main`, and what its `tir` holds.
    let rows: [(&str, &str, &[&str]); 10] = [
        (
            "> swaps the operands",
            "let c1 = Circle(r: 1)\n    let c2 = Circle(r: 2)\n    let r = c1 > c2",
            &["(call Circle.less c2#1 c1#0)"],
        ),
        (
            "<= swaps and negates",
            "let c1 = Circle(r: 1)\n    let c2 = Circle(r: 2)\n    let r = c1 <= c2",
            &["(! (call Circle.less c2#1 c1#0))"],
        ),
        (
            ">= negates",
            "let c1 = Circle(r: 1)\n    let c2 = Circle(r: 2)\n    let r = c1 >= c2",
            &["(! (call Circle.less c1#0 c2#1))"],
        ),
        (
            "!= negates",
            "let c1 = Circle(r: 1)\n    let c2 = Circle(r: 2)\n    let r = c1 != c2",
            &["(! (call Circle.eq c1#0 c2#1))"],
        ),
        (
            "a swapped pair of calls runs the left first",
            "let r = f() > g()",
            &["(let #", "(call f)", "(call g)", "(call Circle.less #"],
        ),
        (
            "a swapped pair with one local binds both",
            "let c1 = Circle(r: 1)\n    let r = c1 > g()",
            &["(let #", "(call g)", "(call Circle.less #"],
        ),
        (
            "a class beside its optional is the generated operator",
            "let c1 = Circle(r: 1)\n    let maybe: Circle? = c1\n    let r = c1 == maybe",
            &["(== (wrap c1#0) maybe#1)"],
        ),
        (
            "a generated eq is the operator",
            "let r = 5.eq(5)",
            &["(== 5 5)"],
        ),
        (
            "a listed Eq on an enum is the operator",
            "let e1 = Expr.Num(1)\n    let e2 = Expr.Num(2)\n    let r = e1 == e2",
            &["(== e1#0 e2#1)"],
        ),
        (
            "a chain runs each operand once and skips the rest",
            "let r = f() < g() < f()",
            &["(&& (call Circle.less #"],
        ),
    ];
    for (row, body, parts) in rows {
        let src = format!("{decls}    {body}\n    print(r)\n}}");
        let printed = lowered(&src);
        for part in parts {
            assert!(
                printed.contains(part),
                "row `{row}`: `{part}` in\n{printed}"
            );
        }
    }
}

/// The position of the first `needle` in `src`.
fn where_is(src: &str, needle: &str) -> (usize, usize) {
    line_col(
        src,
        src.find(needle).expect("the program should hold the text"),
    )
}

/// A bare parameter shows the class that it gets, and an enum with a written `Display` that always
/// applies shows its text. So the argument of the enum is read for the first, not for the second.
#[test]
fn dbg_should_read_no_argument_of_an_enum_with_a_written_display() {
    let reads = |slot: &str| {
        let src = format!(
            "struct Hold<T> {{\n    v: T\n}}\nenum Slot<U> {{\n    Full(U)\n}}\n{slot}enum Outer<U> {{\n    One(Slot<U>)\n}}\nfn look<T>(x: Outer<Hold<T>>) {{\n    dbg(x)\n}}\nfn main() {{\n    look(Outer.One(Slot.Full(Hold(v: 1))))\n}}"
        );
        cycle::DBG_VISITS.set(0);
        clean("fn main() {}");
        let base = cycle::DBG_VISITS.get();
        cycle::DBG_VISITS.set(0);
        clean(&src);
        cycle::DBG_VISITS.get() - base
    };
    let written = "extend<U> Slot<U>: Display {\n    fn to_string(self) -> string {\n        \"slot\"\n    }\n}\n";
    // The operand `Outer<Hold<T>>` and the payload `U` in the node of `Slot`, not `Hold<T>`,
    // plus the hidden `$` iterator structs in `hidden.sisu`.
    assert_eq!(reads(written), 13, "a written Display shows no argument");
    // The same, and `Hold<T>`, and the payload `Slot<U>` of `Outer` with its argument.
    assert_eq!(reads(""), 17, "a generated Display shows the argument");
}

/// The reads of a `dbg` follow its operands and the enums it reaches, not their product. A chain
/// of `n` generic enums is read once for the program, by the node of each enum. The operands of
/// many types over one chain, in many functions, each read the same number of types whatever `n`
/// is. A `dbg` of a type with no parameter reads none of its own.
#[test]
fn dbg_should_read_the_types_of_an_operand_once() {
    // `holders` generic functions, each with `operands` parameters `x{i}: E0<T{i}>?` and a marker
    // that names `T{i}`, and `calls` calls of `dbg` on each. The enums chain to `n`: `E0<T>` names
    // a parameter, and `E0<i64>` none.
    let read = |n: usize, holders: usize, operands: usize, calls: usize, argument: &str| {
        let mut src = String::new();
        for k in 0..n {
            let next = if k + 1 < n {
                format!("Next(E{}<T>)", k + 1)
            } else {
                "Last(T)".to_string()
            };
            writeln!(src, "enum E{k}<T> {{\n    {next}\n}}")
                .expect("writing to a `String` should succeed");
        }
        let params = |name: &str| {
            (0..operands)
                .map(|i| format!("{name}{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        for h in 0..holders {
            let list = (0..operands)
                .map(|i| {
                    format!(
                        "x{i}: {}?, m{i}: T{i}",
                        argument.replace('#', &format!("T{i}"))
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(src, "fn inspect{h}<{}>({list}) {{", params("T"))
                .expect("writing to a `String` should succeed");
            for i in 0..operands {
                writeln!(src, "    let _ = m{i}").expect("writing to a `String` should succeed");
                src += &format!("    dbg(x{i})\n").repeat(calls);
            }
            src += "}\n";
        }
        src += "fn main() {\n    let x: E0<i64>? = None\n";
        for h in 0..holders {
            let list = vec!["x, 1"; operands].join(", ");
            writeln!(src, "    inspect{h}({list})").expect("writing to a `String` should succeed");
        }
        src += "}";
        cycle::DBG_VISITS.set(0);
        clean(&src);
        cycle::DBG_VISITS.get()
    };
    let one = |n: usize| read(n, 1, 1, 1, "E0<#>");
    let (short, long) = (30, 60);
    let chain = one(long) - one(short);
    assert!(
        chain >= long - short,
        "the chain should be read: {chain} types for {} more enums",
        long - short
    );
    assert!(chain <= 3 * (long - short), "{chain} types for the chain");
    // Many operand types over one chain: the same added reads for a short and a long chain.
    let operands = |n: usize, calls: usize| read(n, 1, 20, calls, "E0<#>") - one(n);
    let many = operands(short, 1);
    assert!(many > 0, "each operand type should be read");
    assert_eq!(
        operands(long, 1),
        many,
        "20 operand types should not read the chain again"
    );
    assert_eq!(
        operands(short, 5),
        many,
        "5 calls of each operand read no more than one"
    );
    // A holder reads an operand type once, so each function reads it, but not the chain again.
    let functions = |n: usize| read(n, 20, 1, 1, "E0<#>") - one(n);
    assert!(functions(short) > 0, "each function should read the type");
    assert_eq!(
        functions(long),
        functions(short),
        "20 functions should not read the chain again"
    );
    // The chain is read for any `dbg`; an operand with no parameter adds nothing to it.
    let closed = read(short, 1, 1, 1, "E0<i64>");
    assert!(
        closed < one(short),
        "an operand with no parameter reads less"
    );
    assert_eq!(
        read(short, 5, 5, 5, "E0<i64>"),
        closed,
        "an operand with no parameter reads nothing"
    );
}

/// A `dbg` adds the edges of its operand's fields once for a function, whatever number of calls
/// name the type: the calls after the first add what a `print` of the operand adds. The enums
/// of a chain each hold a class whose field type is a class of its own.
#[test]
fn dbg_should_add_the_edges_of_the_fields_once_for_a_function() {
    let edges = |shown: &str, calls: usize| {
        let n = 30;
        let mut src = String::new();
        for k in 0..n {
            let next = if k + 1 < n {
                format!("    Next(E{}<T>, C{k}<T>)\n", k + 1)
            } else {
                String::new()
            };
            writeln!(
                src,
                "struct Tag{k}<T> {{\n    x: T\n}}\nstruct C{k}<T> {{\n    v: Tag{k}<T>\n}}\nenum E{k}<T> {{\n    End(T)\n{next}}}"
            )
            .expect("writing to a `String` should succeed");
        }
        src += "fn inspect<T>(x: E0<T>) {\n";
        src += &format!("    {shown}(x)\n").repeat(calls);
        src += "}\nfn main() {\n    let x = E0.End(1)\n    inspect(x)\n}";
        cycle::EDGES.set(0);
        clean(&src);
        cycle::EDGES.get()
    };
    let extra = |calls: usize| edges("dbg", calls) - edges("print", calls);
    assert!(extra(1) > 0, "a dbg adds the edges of the fields");
    assert_eq!(extra(40), extra(1), "40 calls add them once");
}

/// The edges of a `dbg` follow the operands and the enums, not their product: `n` enums in a chain
/// give their edges to the `dbg` node of each enum, and an operand of one of `k` types adds the
/// same edges whatever `n` is.
#[test]
fn dbg_should_add_edges_in_proportion_to_the_operands_and_the_enums() {
    let edges = |n: usize, k: usize| {
        let mut src = String::new();
        for i in 0..n {
            let next = if i + 1 < n {
                format!("Next(E{}<T>)", i + 1)
            } else {
                "Last(T)".to_string()
            };
            writeln!(src, "enum E{i}<T> {{\n    {next}\n}}")
                .expect("writing to a `String` should succeed");
        }
        let params: Vec<_> = (0..k).map(|i| format!("T{i}")).collect();
        let list: Vec<_> = (0..k)
            .map(|i| format!("x{i}: E0<T{i}>?, m{i}: T{i}"))
            .collect();
        writeln!(
            src,
            "fn inspect<{}>({}) {{",
            params.join(", "),
            list.join(", ")
        )
        .expect("writing to a `String` should succeed");
        for i in 0..k {
            writeln!(src, "    let _ = m{i}\n    dbg(x{i})")
                .expect("writing to a `String` should succeed");
        }
        src += "}\nfn main() {\n    let x: E0<i64>? = None\n";
        writeln!(src, "    inspect({})\n}}", vec!["x, 1"; k].join(", "))
            .expect("writing to a `String` should succeed");
        cycle::EDGES.set(0);
        clean(&src);
        cycle::EDGES.get()
    };
    let (short, long) = (30, 60);
    let chain = edges(long, 1) - edges(short, 1);
    assert!(
        chain > 0,
        "the enums add edges, the `dbg` node of each among them"
    );
    assert_eq!(
        edges(long, 20) - edges(short, 20),
        chain,
        "20 operand types should not add the edges of the chain again"
    );
}

/// A class has one generated `dbg` node, so the edges of its fields are added once for the
/// program: whatever number of functions and of operand types name the class, a field adds the
/// same edges. `fields` fields of the class `C<T>`, and `holders` generic functions with
/// `operands` parameters of type `C<T{i}>`, each shown by a `dbg`.
#[test]
fn dbg_should_add_the_edges_of_the_fields_of_a_class_once_for_the_program() {
    let edges = |holders: usize, operands: usize, fields: usize| {
        let mut src = String::from("struct C<T> {\n");
        for f in 0..fields {
            writeln!(src, "    f{f}: [T]").expect("writing to a `String` should succeed");
        }
        src += "}\n";
        let params: Vec<_> = (0..operands).map(|i| format!("T{i}")).collect();
        let list: Vec<_> = (0..operands).map(|i| format!("a{i}: C<T{i}>")).collect();
        for h in 0..holders {
            writeln!(
                src,
                "fn inspect{h}<{}>({}) {{",
                params.join(", "),
                list.join(", ")
            )
            .expect("writing to a `String` should succeed");
            for i in 0..operands {
                writeln!(src, "    dbg(a{i})").expect("writing to a `String` should succeed");
            }
            src += "}\n";
        }
        let empty: Vec<_> = (0..fields).map(|f| format!("f{f}: []")).collect();
        writeln!(
            src,
            "fn main() {{\n    let c: C<i64> = C({})",
            empty.join(", ")
        )
        .expect("writing to a `String` should succeed");
        for h in 0..holders {
            writeln!(src, "    inspect{h}({})", vec!["c"; operands].join(", "))
                .expect("writing to a `String` should succeed");
        }
        src += "}";
        cycle::EDGES.set(0);
        clean(&src);
        cycle::EDGES.get()
    };
    let (few, many) = (10, 20);
    let field_edges = |holders: usize, operands: usize| {
        edges(holders, operands, many) - edges(holders, operands, few)
    };
    let once = field_edges(1, 1);
    assert!(once > 0, "the fields should add edges");
    assert_eq!(field_edges(10, 1), once, "10 functions share the fields");
    assert_eq!(
        field_edges(1, 10),
        once,
        "10 operand types share the fields"
    );
    assert_eq!(field_edges(10, 10), once, "100 operands share the fields");
}

/// The arguments that `dbg` shows are found in one pass over the payloads of the enums: a chain of
/// `n` parameters that each pass to the next costs the same for each one.
#[test]
fn dbg_should_find_the_shown_arguments_in_proportion_to_the_type_parameters() {
    // `E<T0, .., Tn-1>` holds `T0` and `E<T1, .., Tn-1, T0>`: a parameter becomes shown at a time.
    let steps = |n: usize| {
        let params: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let same = vec!["T"; n].join(", ");
        let rotated: Vec<_> = (1..=n).map(|i| format!("T{}", i % n)).collect();
        let closed = vec!["i64"; n].join(", ");
        let src = format!(
            "enum E<{}> {{\n    Here(T0)\n    Next(E<{}>)\n}}\nfn look<T>(x: E<{same}>, m: T) {{\n    let _ = m\n    dbg(x)\n}}\nfn main() {{\n    let e: E<{closed}> = E.Here(1)\n    look(e, 1)\n}}",
            params.join(", "),
            rotated.join(", ")
        );
        cycle::SHOWN_STEPS.set(0);
        clean(&src);
        cycle::SHOWN_STEPS.get()
    };
    let (a, b, c) = (steps(20), steps(40), steps(60));
    assert!(a > 0, "the payloads should be read");
    assert_eq!(
        c - b,
        b - a,
        "each parameter should cost the same: {a} {b} {c}"
    );
}

/// The search of an operand for the type whose argument grows reads each type once. An operand
/// that holds one type twice at each level, `Pair<X, X>` with `X` the level below and `[T]` at the
/// bottom, is read in `n` steps, not in 2^n. No type in it has an argument that grows.
#[test]
fn growth_should_read_each_type_of_an_operand_once() {
    let steps = |n: usize| {
        let mut body = String::from("let a0 = [self.x]\n");
        for k in 1..=n {
            writeln!(body, "        let a{k} = Pair.Two(a{}, a{})", k - 1, k - 1)
                .expect("writing to a `String` should succeed");
        }
        let src = format!(
            "enum Pair<A, B> {{\n    Two(A, B)\n}}\nextend<A, B> Pair<A, B>: Display {{\n    fn to_string(self) -> string {{\n        \"pair\"\n    }}\n}}\nstruct W<T> {{\n    x: T\n    fn to_string(self) -> string {{\n        {body}        print(a{n})\n        return \"w\"\n    }}\n}}\nfn main() {{\n    print(W(x: 1))\n}}"
        );
        cycle::GROWTH_VISITS.set(0);
        codes(
            &src,
            &[(
                Code::InstantiationCycle,
                where_is(&src, &format!("print(a{n})")),
            )],
        );
        cycle::GROWTH_VISITS.get()
    };
    let (a, b, c) = (steps(6), steps(12), steps(18));
    assert!(a > 6, "the levels should be read: {a}");
    assert_eq!(c - b, b - a, "each level should cost the same: {a} {b} {c}");
}

/// A cycle with `n` lowered `==` calls of written `eq` methods before one call through `Eq`, where
/// no operand holds a type of the class that declares the method it reaches, costs equal steps
/// more for each step more: the cost grows by equal steps, so the report stays linear in the
/// length of the cycle.
#[test]
fn growth_should_read_the_operands_of_a_cycle_in_linear_steps() {
    let steps = |n: usize| {
        let mut src = String::from("enum Y<A> {\n    One(A)\n}\nstruct W<T> {\n    x: T\n}\n");
        for k in 0..n {
            let field = if k + 1 < n {
                format!("Q{}<U>", k + 1)
            } else {
                "U".to_owned()
            };
            writeln!(
                src,
                "struct Q{k}<U> {{\n    v: {field}\n}}\nextend<U: Eq> Q{k}<U>: Eq {{\n    fn eq(self, other: Self) -> bool {{\n        self.v == other.v\n    }}\n}}"
            )
            .expect("writing to a `String` should succeed");
        }
        let wrap = |name: &str| {
            let mut value = format!("Y.One([{name}.x])");
            for k in (0..n).rev() {
                value = format!("Q{k}(v: {value})");
            }
            value
        };
        let compare = format!("{} == {}", wrap("self"), wrap("other"));
        write!(
            src,
            "extend<T: Eq> W<T>: Eq {{\n    fn eq(self, other: Self) -> bool {{\n        {compare}\n    }}\n}}\nfn main() {{\n    print(W(x: 1) == W(x: 2))\n}}"
        )
        .expect("writing to a `String` should succeed");
        cycle::GROWTH_VISITS.set(0);
        codes(
            &src,
            &[(Code::InstantiationCycle, where_is(&src, &compare))],
        );
        cycle::GROWTH_VISITS.get()
    };
    let (a, b, c) = (steps(6), steps(12), steps(18));
    assert!(a >= 6, "the operands should be read: {a}");
    assert_eq!(c - b, b - a, "each step should cost the same: {a} {b} {c}");
}

#[test]
fn written_records_should_tell_a_conditional_conformance_from_an_unconditional_one() {
    let src = "enum Free<T> {\n    A(T)\n}\nextend<T> Free<T>: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\n\
               enum Bound<T> {\n    A(T)\n}\nextend<T: Ord> Bound<T>: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\n\
               enum Plain<T> {\n    A(T)\n}\n";
    let records = with_probe(src, ("T", "i64"), "Eq", |checker, _, interface| {
        let named = |name: &str| {
            let at = checker
                .enums
                .iter()
                .position(|e| e.name.name.as_str() == name);
            at.expect("the program should hold the enum")
        };
        let records = checker.written_records();
        let of = |name| records.get(&(interface, named(name))).copied();
        (of("Free"), of("Bound"), of("Plain"))
    });
    assert_eq!(records, (Some((true, true)), Some((true, false)), None));
}

/// The interfaces whose associated types the next test checks.
const ASSOC_OBJECTS: &str = "interface Plain {
    type Item
    fn first(self) -> Item
}
";

/// A report that an associated type lacks a bound gives the help to add it, as for a type
/// parameter. The fixture `E0139-assoc` pins the text.
#[test]
fn an_associated_type_with_no_bound_should_get_an_add_bound_help() {
    let line = ASSOC_OBJECTS.lines().count() + 3;
    for (row, bound, stmt, code, text) in [
        (
            "==",
            "Plain",
            "let _ = a.first() == b.first()",
            Code::ParamLacks,
            "a.first()",
        ),
        (
            "an argument",
            "Plain",
            "need_eq(a.first())",
            Code::NotConform,
            "a.first()",
        ),
    ] {
        let src = format!(
            "{ASSOC_OBJECTS}fn need_eq<U: Eq>(x: U) {{}}\nfn f<T: {bound}>(a: T, b: T) {{\n    {stmt}\n}}\nfn main() {{}}"
        );
        let col = 5 + stmt.find(text).expect("the row holds the text");
        // E0154 points at the bound of `need_eq` too.
        let bound: &[(usize, usize)] = if code == Code::NotConform {
            &[(line - 2, 15)]
        } else {
            &[]
        };
        let d = diagnostic_row(row, &src, code, (line, col, text), bound);
        assert!(d.help().is_some(), "row `{row}`");
    }
}

/// `Pair<A>` and `Box<B>` conform to `Eq` when their argument does, as a written block says.
const EQ_IF_ARGUMENT: &str = "struct Node { d: any Display }\nstruct Pair<A> {\n    a: A\n}\nextend<A: Eq> Pair<A>: Eq {\n    fn eq(self, other: Pair<A>) -> bool { true }\n}\nstruct Box<B> {\n    b: B\n}\nextend<B: Eq> Box<B>: Eq {\n    fn eq(self, other: Box<B>) -> bool { true }\n}\n";

/// The part that `blocked_part` gives for `ty` and `interface`, written as the program does: the
/// part and the interface with its arguments. `None` when it gives none.
fn blocked_of(src: &str, (params, ty): (&str, &str), interface: &str) -> Option<(String, String)> {
    with_probe(src, (params, ty), interface, |checker, ty, interface| {
        let leaf = checker.failing_leaf(ty, interface, TypeArgs::NONE);
        let (part, interface, args, _) = checker.blocked_part(leaf, interface, TypeArgs::NONE)?;
        Some((checker.type_name(part), checker.bound_text(interface, args)))
    })
}

/// Each row is a part inside a type that has a written conformance whose bound fails.
#[test]
fn blocked_part_should_reach_the_part_under_each_written_conformance() {
    let conv = "interface Conv<T> {\n    fn conv(self) -> T\n}\nstruct Node { d: any Display }\nstruct Pair<A> {\n    a: A\n}\nextend<A: Conv<i64>> Pair<A>: Eq {\n    fn eq(self, other: Pair<A>) -> bool { true }\n}\n";
    let ord = "struct Node { d: any Display }\nstruct Pair<A> {\n    a: A\n}\nextend<A: Ord> Pair<A>: Eq {\n    fn eq(self, other: Pair<A>) -> bool { true }\n}\n";
    let rows = [
        (
            "under two written conformances",
            EQ_IF_ARGUMENT,
            "T",
            "Box<Pair<Node>>",
            "Eq",
            ("any Display", "Eq"),
        ),
        (
            "under a conformance of another interface",
            ord,
            "T",
            "Pair<Node>",
            "Eq",
            ("Node", "Ord"),
        ),
        (
            "under a bound with an argument",
            conv,
            "T",
            "Pair<Node>",
            "Eq",
            ("Node", "Conv<i64>"),
        ),
        (
            "a type parameter",
            EQ_IF_ARGUMENT,
            "T",
            "Pair<T>",
            "Eq",
            ("T", "Eq"),
        ),
        (
            "past the layers that the compiler writes",
            EQ_IF_ARGUMENT,
            "T",
            "Pair<[Box<Pair<Node>>?]>",
            "Eq",
            ("any Display", "Eq"),
        ),
    ];
    for (row, src, params, ty, interface, (part, bound)) in rows {
        let expected = Some((part.to_string(), bound.to_string()));
        assert_eq!(
            blocked_of(src, (params, ty), interface),
            expected,
            "row `{row}`"
        );
    }
}

/// A type with no written conformance that fails has no part to change. The walk ends on a
/// type that it has read, as in a cycle through the payload of an enum.
#[test]
fn blocked_part_should_give_none_when_the_type_has_no_failing_conformance() {
    let cycle =
        format!("{EQ_IF_ARGUMENT}enum Chain {{\n    Cons(Pair<Chain>)\n    Leaf(Node)\n}}\n");
    let rows = [
        ("a class with no conformance", EQ_IF_ARGUMENT, "Node", "Eq"),
        ("a bool, which has no Ord", EQ_IF_ARGUMENT, "bool", "Ord"),
        (
            "a cycle through an enum payload",
            cycle.as_str(),
            "Chain",
            "Eq",
        ),
    ];
    for (row, src, ty, interface) in rows {
        assert_eq!(blocked_of(src, ("T", ty), interface), None, "row `{row}`");
    }
}

/// One change to the part behind a bound is the whole fix only when each bound that fails leads
/// to that same part. With two parts, or two interfaces, there is no one part to change.
#[test]
fn blocked_part_should_give_none_when_more_than_one_bound_fails() {
    let src = format!(
        "{EQ_IF_ARGUMENT}struct Two<A, B> {{\n    a: A\n    b: B\n}}\nextend<A: Eq, B: Ord> Two<A, B>: Eq {{\n    fn eq(self, other: Two<A, B>) -> bool {{ true }}\n}}\nstruct R<A> {{\n    a: A\n}}\nextend<A: Eq & Ord> R<A>: Eq {{\n    fn eq(self, other: R<A>) -> bool {{ true }}\n}}\nstruct Same2<A, B> {{\n    a: A\n    b: B\n}}\nextend<A: Eq, B: Eq> Same2<A, B>: Eq {{\n    fn eq(self, other: Same2<A, B>) -> bool {{ true }}\n}}\n"
    );
    let rows = [
        ("a part that no help fixes", "T", "Two<T, bool>", None),
        ("two parameters", "T, U", "Two<T, U>", None),
        ("two interfaces of one part", "T", "R<T>", None),
        (
            "one part for two bounds of different interfaces",
            "T",
            "Two<T, T>",
            None,
        ),
        (
            "two bounds behind a first step",
            "T",
            "Pair<Two<T, bool>>",
            None,
        ),
        ("one bound that fails", "T", "Two<T, i64>", Some("T")),
        (
            "one bound that fails behind a first step",
            "T",
            "Pair<Two<T, i64>>",
            Some("T"),
        ),
        (
            "two bounds that lead to one part",
            "T",
            "Same2<T, T>",
            Some("T"),
        ),
    ];
    for (row, params, ty, part) in rows {
        let expected = part.map(|part| (part.to_string(), "Eq".to_string()));
        assert_eq!(
            blocked_of(&src, (params, ty), "Eq"),
            expected,
            "row `{row}`"
        );
    }
}

/// `blocked_part` goes one level in for each written conformance: it does not start again from
/// the type at each level. The steps of `failing_leaf` cannot show that, as it keeps its answers.
#[test]
fn blocked_part_should_take_steps_linear_in_the_depth() {
    let count = |depth: usize| {
        with_probe(
            EQ_IF_ARGUMENT,
            ("T", "Pair<Node>"),
            "Eq",
            |checker, pair, eq| {
                let ty = nested(checker, "Box", depth, pair);
                let leaf = checker.failing_leaf(ty, eq, TypeArgs::NONE);
                BLOCKED_STEPS.set(0);
                let part = checker.blocked_part(leaf, eq, TypeArgs::NONE);
                assert_eq!(
                    part.map(|(part, ..)| checker.type_name(part)),
                    Some("any Display".to_string()),
                    "depth {depth}"
                );
                BLOCKED_STEPS.get()
            },
        )
    };
    // The depths are n, 2n and 3n.
    assert_near_linear(count(30), count(60), count(90));
}
