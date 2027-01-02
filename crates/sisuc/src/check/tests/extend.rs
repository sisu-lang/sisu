//! `extend` of a built-in type: only the prelude may write one, and the methods it gives an array
//! or an `i64` answer a call.

use super::*;
use crate::front_end::checked_with;

/// A prelude with an `extend` of each kind of built-in target. `total` is on two array types.
const BUILT_INS: &str = "extend<T> [T] {\n    fn last_or(self, d: T) -> T { d }\n}\nextend [i64] {\n    fn total(self) -> i64 { 0 }\n}\nextend [f64] {\n    fn total(self) -> f64 { 0.0 }\n}\nextend i64 {\n    fn twice(self) -> i64 { self + self }\n}\n";

/// The code and `(line, col)` of each diagnostic of `src` over the prelude `prelude`. A
/// diagnostic into the prelude is an internal error, so it stops the test.
fn codes_over(prelude: &str, src: &str) -> Vec<(Code, (usize, usize))> {
    let (_, ds) = checked_with(prelude, src);
    ds.iter().map(|d| (d.code(), at(src, d.span()))).collect()
}

/// An `extend` block whose method fails to parse is not an empty block, which the compiler would
/// fill: the only error is the method's, and its fix leaves the block's other reports.
#[test]
fn a_broken_method_should_keep_its_block_from_being_generated() {
    let flag = |list: &str, method: &str| {
        format!(
            "enum Node {{\n    N\n}}\n\nenum Flag{list} {{\n    On(Node)\n}}\n\nextend Flag: Eq {{\n    {method}\n {{\n        true\n    }}\n}}\n\nfn main() {{}}\n"
        )
    };
    let eq = "fn eq(self, other: Self) -> bool";
    assert_eq!(
        codes_over(PRELUDE_SOURCE, &flag("", eq)),
        [(Code::BraceOnNewLine, (11, 2))]
    );
    assert_eq!(
        codes_over(PRELUDE_SOURCE, &flag(": Eq", eq)),
        [
            (Code::ConformsTwice, (9, 14)),
            (Code::BraceOnNewLine, (11, 2))
        ]
    );
    // A broken method of another name leaves `eq` missing, as its fixed form does.
    assert_eq!(
        codes_over(PRELUDE_SOURCE, &flag("", "fn other(self) -> bool")),
        [
            (Code::ConformanceBody, (9, 14)),
            (Code::BraceOnNewLine, (11, 2))
        ]
    );
}

/// A user's `extend` of a built-in type stays E0155 when the prelude has such blocks: only the
/// prelude's target is taken.
#[test]
fn a_user_extend_of_a_built_in_type_should_be_reported_with_the_real_prelude() {
    for (row, at) in [
        ("extend i64 {\n}", (1, 8)),
        ("extend [i64] {\n}", (1, 8)),
        ("extend [f64] {\n}", (1, 8)),
        ("extend<T> [T] {\n}", (1, 11)),
    ] {
        let src = format!("{row}\nfn main() {{}}");
        assert_eq!(
            codes_over(PRELUDE_SOURCE, &src),
            [(Code::CannotExtend, at)],
            "{row}"
        );
    }
}

/// The prelude's blocks of `[T]`, `[i64]`, `[f64]` and `i64` check clean, and a call finds the
/// method of the block whose target covers the receiver.
#[test]
fn a_prelude_extend_of_a_built_in_type_should_answer_a_call_on_a_covered_receiver() {
    let src = "fn main() {\n    let a: i64 = [1, 2].total()\n    let b: f64 = [1.5].total()\n    let c: string = [\"x\"].last_or(\"y\")\n    let d: i64 = [3].last_or(4)\n    let e: i64 = 5.twice()\n    print(\"{a} {b} {c} {d} {e}\")\n}";
    assert_eq!(codes_over(BUILT_INS, src), []);
}

/// A receiver that no block's target covers finds only the methods of the blocks that do: a
/// `[string]` has `last_or` of `[T]` and not `total` of `[i64]`.
#[test]
fn a_call_on_an_array_should_find_only_the_methods_of_blocks_that_cover_it() {
    for (expr, expected) in [
        ("[\"x\"].last_or(\"y\")", vec![]),
        ("[\"x\"].total()", vec![(Code::NoMember, (2, 19))]),
        ("[true].total()", vec![(Code::NoMember, (2, 20))]),
        ("[[1]].total()", vec![(Code::NoMember, (2, 19))]),
        ("5.last_or(1)", vec![(Code::NoMember, (2, 15))]),
        ("1.5.twice()", vec![(Code::NoMember, (2, 17))]),
    ] {
        let src = format!("fn main() {{\n    let _ = {expr}\n}}");
        assert_eq!(codes_over(BUILT_INS, &src), expected, "{expr}");
    }
}

/// The same method name on `[T]` and `[i64]` is E0034, since the targets overlap: a call on an
/// `[i64]` would have two methods.
#[test]
fn two_prelude_blocks_whose_array_targets_overlap_should_not_give_one_name_twice() {
    let prelude = "extend<T> [T] {\n    fn total(self) -> i64 { 0 }\n}\nextend [i64] {\n    fn total(self) -> i64 { 1 }\n}\n";
    let src = "fn main() {}";
    let parsed = parse_ok(src);
    let (_, ds) = check(&parsed, &prelude_program(prelude), src, &[]);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert_eq!(errors, [Code::DefinedTwice]);
}

/// A wrong name on an array suggests a method of the prelude's block that covers it.
#[test]
fn an_unknown_method_of_an_array_should_suggest_a_method_of_a_covering_prelude_block() {
    let src = "fn main() {\n    let _ = [1].totl()\n}";
    let (_, ds) = checked_with(BUILT_INS, src);
    let [d] = &ds[..] else {
        panic!("one diagnostic expected: {ds:?}");
    };
    assert_eq!(d.code(), Code::NoMember);
    assert_eq!(applied(src, d), "fn main() {\n    let _ = [1].total()\n}");
    // `total` is the method of `[i64]` and `[f64]` only: no block of it covers a `[string]`, so
    // the report suggests nothing.
    let src = "fn main() {\n    let _ = [\"x\"].totl()\n}";
    let (_, ds) = checked_with(BUILT_INS, src);
    let [d] = &ds[..] else {
        panic!("one diagnostic expected: {ds:?}");
    };
    assert_eq!(d.code(), Code::NoMember);
    assert!(d.fixes().is_empty(), "{d:?}");
}

/// A report of an unknown method on an `i64` reads the methods of the prelude's blocks of `i64`.
/// It does not read each method of the program's `extend` blocks. Reading all of them costs
/// `n x n` steps for `n` blocks and `n` reports.
#[test]
fn unknown_methods_of_an_i64_should_read_only_the_methods_of_the_prelude() {
    let steps = |n: usize| {
        let lines = |line: &dyn Fn(usize) -> String| (0..n).map(line).collect::<Vec<_>>().concat();
        let blocks = lines(&|i| {
            format!("struct C{i} {{\n    x: i64\n}}\nextend C{i} {{\n    fn m{i}(self) {{}}\n}}\n")
        });
        let calls = lines(&|i| format!("    x.u{i}()\n"));
        let src = format!("{blocks}fn main() {{\n    let x: i64 = 1\n{calls}}}");
        PRELUDE_NAME_STEPS.set(0);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        assert_eq!(ds.len(), n, "one report for each call");
        PRELUDE_NAME_STEPS.get()
    };
    assert_near_linear(steps(20), steps(40), steps(60));
}

/// A prelude block of a built-in type that is not plain, or has a `mut self` method, is a
/// mistake in the prelude. The checker reports it as the internal error. It does not panic
/// elsewhere.
#[test]
fn a_prelude_block_of_a_built_in_type_should_be_plain_without_mut_self() {
    let interface = "interface Sh {\n    fn q(self) -> i64\n}\n";
    for (head, target) in [("extend", "i64"), ("extend", "[i64]"), ("extend<T>", "[T]")] {
        for prelude in [
            format!("{interface}{head} {target}: Sh {{\n    fn q(self) -> i64 {{ 0 }}\n}}\n"),
            format!("{head} {target} {{\n    fn r(mut self) {{}}\n}}\n"),
        ] {
            let panic = std::panic::catch_unwind(|| checked_with(&prelude, "fn main() {}"))
                .expect_err(&prelude);
            let message = panic.downcast_ref::<String>().map_or("", String::as_str);
            assert!(
                message.starts_with("internal compiler error: the prelude does not check clean"),
                "{prelude}: {message}"
            );
        }
    }
}

#[test]
fn extension_method_should_reject_move_only_receiver() {
    let head = "\
interface Named {
    fn name(self) -> string
}
extend Named {
    fn name_len(self) -> i64 {
        self.name().len()
    }
}
struct File: NoCopy, Named {
    fn name(self) -> string { \"a\" }
}
struct Wrapper: Named {
    f: File
    fn name(self) -> string { self.f.name() }
}
";
    let cases = [
        (
            "direct NoCopy struct receiver",
            format!("{head}fn main() {{\n    let f = File()\n    let _ = f.name_len()\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (18, 13))],
        ),
        (
            "transitive move-only struct receiver",
            format!(
                "{head}fn main() {{\n    let w = Wrapper(f: File())\n    let _ = w.name_len()\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (18, 13))],
        ),
        (
            "bounded move-only type parameter receiver",
            format!(
                "{head}fn call<T: NoCopy & Named>(t: T) -> i64 {{\n    t.name_len()\n}}\nfn main() {{}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (17, 5))],
        ),
    ];
    for (row, src, want) in cases {
        let got = codes_over(PRELUDE_SOURCE, &src);
        assert_eq!(got, want, "row: {row}\nsrc:\n{src}");
    }
}

#[test]
fn extension_heads_should_allow_distinct_outer_types() {
    let head = "\
interface Source {
    type Item
}
struct BoxA<T> { v: T }
enum EnumA<T> { V(T) }
interface Tag {}
";
    let pairs = [
        ("i64 and f64", "Item = i64", "Item = f64", false),
        ("i64 and u8", "Item = i64", "Item = u8", false),
        ("bool and char", "Item = bool", "Item = char", false),
        ("string and unit", "Item = string", "Item = unit", false),
        (
            "struct and enum",
            "Item = BoxA<i64>",
            "Item = EnumA<i64>",
            false,
        ),
        ("array and optional", "Item = [T]", "Item = T?", true),
        (
            "function and any",
            "Item = (i64) -> i64",
            "Item = any Tag",
            false,
        ),
    ];
    for (row, first, second, generic) in pairs {
        let kw = if generic { "extend<T>" } else { "extend" };
        let src = format!(
            "{head}\n{kw} Source<{first}> {{\n    fn f(self) {{}}\n}}\n{kw} Source<{second}> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
        );
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert!(errors.is_empty(), "row: {row}, got {errors:?}");
    }
}

#[test]
fn extension_heads_should_reject_clashing_extensions() {
    let head = "\
interface Source {
    type Item
    type Extra
}
interface Gen<T> {
    type Item
}
struct BoxA<T> { v: T }
";
    let cases = [
        (
            "same struct head with different type arguments",
            format!(
                "{head}\nextend Source<Item = BoxA<i64>> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = BoxA<string>> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "same array head",
            format!(
                "{head}\nextend<T> Source<Item = [T]> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = [i64]> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "same optional head",
            format!(
                "{head}\nextend<T> Source<Item = T?> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = i64?> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "same function head",
            format!(
                "{head}\nextend Source<Item = (i64) -> i64> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = (string) -> bool> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "unheaded type parameter binding",
            format!(
                "{head}\nextend<T> Source<Item = T> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = i64> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "mismatched interface arguments",
            format!(
                "{head}\nextend<T> Gen<T, Item = i64> {{\n    fn f(self) {{}}\n}}\nextend Gen<i64, Item = f64> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "zero versus one associated binding",
            format!(
                "{head}\nextend Source {{\n    fn f(self) {{}}\n}}\nextend Source<Item = i64> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "two versus one associated binding",
            format!(
                "{head}\nextend Source<Item = i64, Extra = bool> {{\n    fn f(self) {{}}\n}}\nextend Source<Item = f64> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
        (
            "different associated types bound",
            format!(
                "{head}\nextend Source<Item = i64> {{\n    fn f(self) {{}}\n}}\nextend Source<Extra = f64> {{\n    fn f(self) {{}}\n}}\nfn main() {{}}"
            ),
        ),
    ];
    for (row, src) in cases {
        let got: Vec<Code> = codes_over(PRELUDE_SOURCE, &src)
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        assert_eq!(got, vec![Code::DefinedTwice], "row: {row}\nsrc:\n{src}");
    }
}

#[test]
fn interface_extension_should_reject_redefining_requirement() {
    let src = "\
interface R {
    fn f(self)
}
extend R {
    fn f(self) {}
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    let [d] = &ds[..] else {
        panic!("expected one diagnostic, got {ds:?}");
    };
    assert_eq!(d.code(), Code::DefinedTwice);
    assert_eq!(at(src, d.span()), (5, 8));
    let secondaries: Vec<_> = d.secondary().iter().map(|(s, _)| at(src, *s)).collect();
    assert_eq!(secondaries, vec![(2, 8)]);
}

#[test]
fn interface_extension_should_report_ambiguous_across_interfaces() {
    let cases = [
        (
            "concrete type conforming to two unrelated interfaces",
            "\
interface I {}
interface J {}
extend I { fn tag(self) -> i64 { 1 } }
extend J { fn tag(self) -> i64 { 2 } }
struct S: I, J {}
fn main() {
    let s = S()
    let _ = s.tag()
}",
            (8, 15),
        ),
        (
            "bounded type parameter inheriting two extensions",
            "\
interface A {}
interface B: A {}
extend A { fn tag(self) -> i64 { 1 } }
extend B { fn tag(self) -> i64 { 2 } }
fn f<T: B>(t: T) -> i64 {
    t.tag()
}
fn main() {}",
            (6, 7),
        ),
        (
            "any value inheriting two extensions",
            "\
interface A {}
interface B: A {}
extend A { fn tag(self) -> i64 { 1 } }
extend B { fn tag(self) -> i64 { 2 } }
fn f(a: any B) -> i64 {
    a.tag()
}
fn main() {}",
            (6, 7),
        ),
    ];
    for (row, src, pos) in cases {
        assert_eq!(
            codes_over(PRELUDE_SOURCE, src),
            vec![(Code::Ambiguous, pos)],
            "row: {row}"
        );
    }
}

#[test]
fn interface_extension_should_handle_open_receivers_without_cache_poisoning() {
    let src = "\
interface Source {
    type Item
    fn get(self) -> Item
}
extend Source<Item = i64> {
    fn tag(self) -> i64 {
        1
    }
}
extend Source<Item = f64> {
    fn tag(self) -> f64 {
        2.0
    }
}
struct Wrap<T>: Source {
    type Item = T
    value: T
    fn get(self) -> T {
        self.value
    }
}
fn first() -> i64 {
    let w = Wrap(value: 1)
    let r: i64 = w.tag()
    let _v: i64 = w.value
    r
}
fn second() -> f64 {
    let w = Wrap(value: 1.5)
    let r: f64 = w.tag()
    let _v: f64 = w.value
    r
}
fn main() {
    let _ = first()
    let _ = second()
}
";
    let program = parse_ok(src);
    let prelude = prelude_program(PRELUDE_SOURCE);
    let mut checker = Checker::new(&program, src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    let (declared, _) = checker.declare_items(&items, program.items.len(), &program.broken);
    (checker.lowered_enums, checker.lowered_structs) = checker.lower_types();
    for (i, &(f, owner)) in declared.iter().enumerate() {
        drop(checker.method_or_function(f, tir::FuncId(i), owner));
    }
    let diagnostics = checker.diagnostics.finish();
    assert!(
        diagnostics.is_empty(),
        "expected clean check, got {diagnostics:?}"
    );
    assert!(
        !checker.extension_index.has_open_key(),
        "extension_index should never cache keys with holds_infer()"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering reordered, nested, Self, and alpha-renamed extension bindings"
)]
fn extension_matching_should_bind_reordered_nested_and_self_args() {
    let cases = [
        (
            "extension parameter only in binding before interface arg param",
            "\
interface Base<A> {
    type Item
    fn get(self) -> Item
}
interface Sub<A>: Base<A> {}
extend<X, Y> Sub<Y, Item = X> {
    fn tag(self) -> i64 { 42 }
}
struct S: Sub<string> {
    type Item = i64
    fn get(self) -> i64 { 0 }
}
fn main() {
    let _ = S().tag()
}",
        ),
        (
            "head-disjoint generic extensions with trailing binding param",
            "\
interface Gen<T> {
    type Item
    fn get(self) -> Item
}
extend<T, U> Gen<T, Item = U?> {
    fn kind(self) -> i64 { 1 }
}
extend<T, U> Gen<T, Item = [U]> {
    fn kind(self) -> i64 { 2 }
}
struct S1: Gen<i64> {
    type Item = string?
    fn get(self) -> string? { None }
}
struct S2: Gen<i64> {
    type Item = [bool]
    fn get(self) -> [bool] { [] }
}
fn main() {
    let _ = S1().kind()
    let _ = S2().kind()
}",
        ),
        (
            "reordered interface parameters on inherited associated type",
            "\
interface Base<A> {
    type Item
    fn get(self) -> Item
}
interface Sub<A, B>: Base<A> {}
extend<T, U> Sub<U, T, Item = i64> {
    fn kind(self) -> i64 { 1 }
}
extend<T, U> Sub<U, T, Item = f64> {
    fn kind(self) -> i64 { 2 }
}
struct S: Sub<string, bool> {
    type Item = i64
    fn get(self) -> i64 { 0 }
}
fn main() {
    let _ = S().kind()
}",
        ),
        (
            "nested interface argument on inherited associated type",
            "\
struct Wrap<T> { v: T }
interface Base<A> {
    type Item
    fn get(self) -> Item
}
interface Sub<X>: Base<X> {}
extend<T> Sub<Wrap<T>, Item = i64> {
    fn kind(self) -> i64 { 1 }
}
extend<T> Sub<Wrap<T>, Item = f64> {
    fn kind(self) -> i64 { 2 }
}
struct S: Sub<Wrap<string>> {
    type Item = i64
    fn get(self) -> i64 { 0 }
}
fn main() {
    let _ = S().kind()
}",
        ),
        (
            "inherited Base<Self> with head-disjoint extensions",
            "\
interface Base<A> {
    type Item
    fn get(self) -> Item
}
interface Sub: Base<Self> {}
extend Sub<Item = i64> {
    fn kind(self) -> i64 { 1 }
}
extend Sub<Item = f64> {
    fn kind(self) -> i64 { 2 }
}
struct S: Sub {
    type Item = i64
    fn get(self) -> i64 { 0 }
}
fn main() {
    let _ = S().kind()
}",
        ),
        (
            "alpha-renamed extension parameters do not clash",
            "\
interface Gen<T> {
    type Item
    fn get(self) -> Item
}
extend<T, U> Gen<T, Item = U?> {
    fn kind(self) -> i64 { 1 }
}
extend<U, T> Gen<T, Item = [U]> {
    fn kind(self) -> i64 { 2 }
}
struct S1: Gen<i64> {
    type Item = string?
    fn get(self) -> string? { None }
}
struct S2: Gen<i64> {
    type Item = [bool]
    fn get(self) -> [bool] { [] }
}
fn main() {
    let _ = S1().kind()
    let _ = S2().kind()
}",
        ),
    ];
    for (row, src) in cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert!(errors.is_empty(), "row: {row}, got {errors:?}");
    }
}

#[test]
fn generic_extension_method_should_infer_in_generic_calls() {
    let head = "\
interface I {}
extend I {
    fn make<U>(self) -> U? {
        None
    }
}
struct S: I {}
fn pair<T>(a: T, b: T) -> [T] {
    [a, b]
}
";
    let cases = [
        (
            "concrete receiver",
            format!("{head}fn main() {{\n    let s = S()\n    let _ = pair(s.make(), Some(1))\n}}"),
        ),
        (
            "bounded type parameter receiver",
            format!(
                "{head}fn run<A: I>(a: A) -> i64 {{\n    pair(a.make(), Some(1)).len()\n}}\nfn main() {{\n    let _ = run(S())\n}}"
            ),
        ),
        (
            "any interface receiver",
            format!(
                "{head}fn run_any(a: any I) -> i64 {{\n    pair(a.make(), Some(1)).len()\n}}\nfn main() {{\n    let _ = run_any(S())\n}}"
            ),
        ),
    ];
    for (row, src) in cases {
        let got = codes_over(PRELUDE_SOURCE, &src);
        assert!(got.is_empty(), "row: {row}, got {got:?}");
    }
}

#[test]
fn conditional_conformance_on_open_receiver_should_still_report_any_and_eq_errors() {
    let any_src = "\
struct Box<T> {
    v: T
}
interface Show {
    fn show(self) -> string
}
interface Tag {
    fn tag(self) -> i64
}
extend<T: Show> Box<T>: Tag {
    fn tag(self) -> i64 {
        self.v.show().len()
    }
}
fn take_any(x: any Tag) -> i64 {
    x.tag()
}
fn main() {
    let b = Box(v: 1)
    print(take_any(b))
}
";
    let (_, any_ds) = checked_with(PRELUDE_SOURCE, any_src);
    let any_codes: Vec<Code> = any_ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert_eq!(any_codes, vec![Code::NotConform], "any Tag: {any_ds:?}");

    let eq_src = "\
interface Marker {}
struct Box<T> {
    v: T
}
extend<T: Marker> Box<T>: Eq {
    fn eq(self, other: Self) -> bool {
        true
    }
}
fn main() {
    let b1 = Box(v: 1)
    let b2 = Box(v: 2)
    print(b1 == b2)
}
";
    let (_, eq_ds) = checked_with(PRELUDE_SOURCE, eq_src);
    let [d] = eq_ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect::<Vec<_>>()[..]
    else {
        panic!("expected one error for conditional Eq, got {eq_ds:?}");
    };
    assert_eq!(d.code(), Code::NoOperator);
    assert!(
        !d.secondary().is_empty(),
        "expected secondary span naming the failing conformance bound, got {d:?}"
    );
}

#[test]
fn extension_probes_should_stay_linear_across_generic_struct_instantiations() {
    use std::fmt::Write as _;
    let measure = |hit: bool| {
        move |n: usize| {
            let mut src = String::new();
            let mut list = Vec::with_capacity(n);
            for i in 0..n {
                let _ = writeln!(src, "interface I{i} {{}}");
                let _ = writeln!(src, "struct S{i} {{}}");
                list.push(format!("I{i}"));
            }
            let target = if hit {
                "I0"
            } else {
                let _ = writeln!(src, "interface Other {{}}");
                "Other"
            };
            let _ = writeln!(src, "extend {target} {{ fn m(self) -> i64 {{ 0 }} }}");
            let _ = writeln!(src, "struct Big<T>: {} {{\n    v: T\n}}", list.join(", "));
            let _ = writeln!(src, "fn main() {{");
            for i in 0..n {
                let _ = writeln!(src, "    let _ = Big(v: S{i}()).m()");
            }
            let _ = writeln!(src, "}}");
            EXTENSION_PROBES.set(0);
            drop(checked_with(PRELUDE_SOURCE, &src));
            EXTENSION_PROBES.get()
        }
    };
    assert_near_linear_for_at("generic struct hits: ", 16, measure(true));
    assert_near_linear_for_at("generic struct misses: ", 16, measure(false));
}

#[test]
fn extension_probes_should_stay_linear_on_repeated_calls_across_many_interfaces() {
    use std::fmt::Write as _;
    crate::mir::tests::assert_near_linear_at(16, |n| {
        let mut src = String::new();
        let mut list = Vec::with_capacity(n);
        for i in 0..n {
            let _ = writeln!(src, "interface I{i} {{}}");
            let _ = writeln!(src, "extend I{i} {{ fn tag(self) -> i64 {{ {i} }} }}");
            list.push(format!("I{i}"));
        }
        let _ = writeln!(src, "struct Big: {} {{}}", list.join(", "));
        let _ = writeln!(src, "fn main() {{\n    let b = Big()");
        for _ in 0..n {
            let _ = writeln!(src, "    let _ = b.tag()");
        }
        let _ = writeln!(src, "}}");
        EXTENSION_PROBES.set(0);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let ambig = ds.iter().filter(|d| d.code() == Code::Ambiguous).count();
        assert_eq!(ambig, n, "each call should report ambiguity once");
        EXTENSION_PROBES.get()
    });
}

#[test]
fn extension_probes_should_stay_subquadratic_in_program_size() {
    use std::fmt::Write as _;
    let measure = |s_target: usize| {
        let k = s_target.isqrt();
        let mut src = String::new();
        let mut ifaces = Vec::with_capacity(k);
        for i in 0..k {
            let _ = writeln!(src, "interface I{i} {{}}");
            let _ = writeln!(src, "extend I{i} {{");
            for m in 0..k {
                let _ = writeln!(src, "    fn m{m}(self) -> i64 {{ {m} }}");
            }
            let _ = writeln!(src, "}}");
            ifaces.push(format!("I{i}"));
        }
        let conform = ifaces.join(", ");
        for t in 0..k {
            let _ = writeln!(src, "struct T{t}: {conform} {{}}");
        }
        let _ = writeln!(src, "fn main() {{");
        for t in 0..k {
            let _ = writeln!(src, "    let v{t} = T{t}()");
            for m in 0..k {
                let _ = writeln!(src, "    let _ = v{t}.m{m}()");
            }
        }
        let _ = writeln!(src, "}}");
        EXTENSION_PROBES.set(0);
        drop(checked_with(PRELUDE_SOURCE, &src));
        EXTENSION_PROBES.get()
    };
    let s1 = 16 * 16;
    let s2 = 2 * s1;
    crate::mir::tests::assert_subquadratic(measure(s1), measure(s2));
}

#[test]
fn extension_probes_should_stay_linear_across_distinct_methods_on_many_interfaces() {
    use std::fmt::Write as _;
    let measure = |hit: bool| {
        move |n: usize| {
            let mut src = String::new();
            let mut list = Vec::with_capacity(n);
            for i in 0..n {
                let _ = writeln!(src, "interface I{i} {{}}");
                list.push(format!("I{i}"));
            }
            let target = if hit {
                "I0"
            } else {
                let _ = writeln!(src, "interface Other {{}}");
                "Other"
            };
            let _ = writeln!(src, "extend {target} {{");
            for i in 0..n {
                let _ = writeln!(src, "    fn m{i}(self) -> i64 {{ {i} }}");
            }
            let _ = writeln!(src, "}}");
            let _ = writeln!(src, "struct Big: {} {{}}", list.join(", "));
            let _ = writeln!(src, "fn main() {{\n    let b = Big()");
            for i in 0..n {
                let _ = writeln!(src, "    let _ = b.m{i}()");
            }
            let _ = writeln!(src, "}}");
            EXTENSION_PROBES.set(0);
            drop(checked_with(PRELUDE_SOURCE, &src));
            EXTENSION_PROBES.get()
        }
    };
    assert_near_linear_for_at("distinct method hits: ", 16, measure(true));
    assert_near_linear_for_at("distinct method misses: ", 16, measure(false));
}

#[test]
fn extension_probes_should_stay_linear_across_single_interface_structs() {
    use std::fmt::Write as _;
    crate::mir::tests::assert_near_linear_at(16, |n| {
        let mut src = String::new();
        for i in 0..n {
            let _ = writeln!(src, "interface I{i} {{}}");
            let _ = writeln!(src, "extend I{i} {{ fn tag(self) -> i64 {{ {i} }} }}");
            let _ = writeln!(src, "struct S{i}: I0 {{}}");
        }
        let _ = writeln!(src, "fn main() {{");
        for i in 0..n {
            let _ = writeln!(src, "    let _ = S{i}().tag()");
        }
        let _ = writeln!(src, "}}");
        EXTENSION_PROBES.set(0);
        drop(checked_with(PRELUDE_SOURCE, &src));
        EXTENSION_PROBES.get()
    });
}

#[test]
fn interface_extension_should_reject_unsatisfied_bound_on_bound_and_concrete_receiver() {
    let src = "\
interface Marker {}
interface Base {
    type Item
    fn id(self) -> Item
}
extend<T: Marker> Base<Item = T> {
    fn tagged(self) -> T {
        self.id()
    }
}
struct Plain: Base {
    type Item = i64
    fn id(self) -> i64 {
        0
    }
}
fn call_bound<U: Base>(u: U) -> U.Item {
    u.tagged()
}
fn main() {
    let p = Plain()
    let _ = p.tagged()
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert!(
        errors.len() >= 2 && errors.iter().all(|&c| c == Code::NotConform),
        "expected NotConform on bound and concrete receivers, got {ds:?}"
    );
}

#[test]
fn interface_extension_should_reject_unused_param_and_self_annotation() {
    let unused = "interface I {}\nextend<T> I { fn m(self) -> i64 { 0 } }\nfn main() {}\n";
    assert!(
        codes_over(PRELUDE_SOURCE, unused)
            .into_iter()
            .any(|(c, _)| c == Code::CannotExtend)
    );

    let self_ann = "interface I {}\nextend I { fn m(mut self: I) -> i64 { 0 } }\nfn main() {}\n";
    assert!(
        codes_over(PRELUDE_SOURCE, self_ann)
            .into_iter()
            .any(|(c, _)| c == Code::Expected)
    );
}

#[test]
fn interface_extension_should_reject_spurious_type_arguments() {
    let src = "\
interface Shape {
    fn area(self) -> i64
}
extend Shape {
    fn label(self) -> string {
        \"ext:{self.area()}\"
    }
}
struct Box: Shape {
    n: i64
    fn area(self) -> i64 {
        self.n
    }
}
fn via_bound<T: Shape>(t: T) -> string {
    t.label<i64>()
}
fn main() {
    let b = Box(n: 5)
    print(b.label<NonExistentType>())
    print(via_bound(b))
    let a: any Shape = b
    print(a.label<i64>())
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, src);
    let found: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(
        found,
        [
            (Code::TypeArguments, (16, 12)),
            (Code::TypeArguments, (20, 18)),
            (Code::TypeArguments, (23, 18)),
        ]
    );
}

#[test]
fn assoc_bound_interface_extension_should_match_generic_receiver() {
    let single = "\
interface Source {
    type Item
    fn get(self) -> Item
}
extend Source<Item = i64> {
    fn doubled(self) -> i64 {
        self.get() * 2
    }
}
struct Box<T> {
    x: T
}
extend<T> Box<T>: Source {
    type Item = i64
    fn get(self) -> i64 {
        21
    }
}
fn call_it<T>(b: Box<T>) -> i64 {
    b.doubled()
}
fn main() {
    print(call_it(Box(x: \"hi\")))
}
";
    let by_head = "\
interface Source {
    type Item
    fn get(self) -> Item
}
extend Source<Item = i64> {
    fn tag(self) -> i64 {
        self.get()
    }
}
extend Source<Item = string> {
    fn tag(self) -> i64 {
        0
    }
}
struct Tagged<T>: Source {
    type Item = i64
    n: i64
    v: T
    fn get(self) -> i64 {
        self.n
    }
    fn twice(self) -> i64 {
        self.tag() * 2
    }
}
fn call_tagged<T>(t: Tagged<T>) -> i64 {
    t.twice()
}
fn main() {
    print(call_tagged(Tagged(n: 4, v: \"a\")))
}
";
    let parametric = "\
interface Source {
    type Item
    fn get(self) -> Item
}
extend<U> Source<Item = [U]> {
    fn count(self) -> i64 {
        self.get().len()
    }
}
struct Wrap<T>: Source {
    type Item = [T]
    items: [T]
    fn get(self) -> [T] {
        self.items
    }
}
fn call_wrap<T>(w: Wrap<T>) -> i64 {
    w.count()
}
fn main() {
    print(call_wrap(Wrap(items: [1, 2])))
}
";
    for (label, src) in [
        ("single", single),
        ("by_head", by_head),
        ("parametric", parametric),
    ] {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{label}: {errors:?}");
    }
}

#[test]
fn extension_probes_should_stay_linear_across_exact_conformance_specializations() {
    use std::fmt::Write as _;
    crate::mir::tests::assert_near_linear_at(16, |n| {
        let mut src = String::from(
            "interface I {}\nextend I { fn m(self) -> i64 { 0 } }\nstruct Box<T> {\n    v: T\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "struct S{i} {{}}");
            let _ = writeln!(src, "extend Box<S{i}>: I {{}}");
        }
        let _ = writeln!(src, "fn main() {{");
        for i in 0..n {
            let _ = writeln!(src, "    let _ = Box(v: S{i}()).m()");
        }
        let _ = writeln!(src, "}}");
        EXTENSION_PROBES.set(0);
        drop(checked_with(PRELUDE_SOURCE, &src));
        EXTENSION_PROBES.get()
    });
}

#[test]
fn extension_probes_should_stay_linear_across_exact_sub_interfaces() {
    use std::fmt::Write as _;
    crate::mir::tests::assert_near_linear_at(16, |n| {
        let mut src = String::from(
            "interface Base {}\nextend Base { fn m(self) -> i64 { 0 } }\nstruct Box<T> {\n    v: T\n}\n",
        );
        for i in 0..n {
            let _ = writeln!(src, "interface I{i}: Base {{}}");
            let _ = writeln!(src, "struct S{i} {{}}");
            let _ = writeln!(src, "extend Box<S{i}>: Base {{}}");
            let _ = writeln!(src, "extend Box<S{i}>: I{i} {{}}");
        }
        let _ = writeln!(src, "fn main() {{");
        for i in 0..n {
            let _ = writeln!(src, "    let _ = Box(v: S{i}()).m()");
        }
        let _ = writeln!(src, "}}");
        EXTENSION_PROBES.set(0);
        drop(checked_with(PRELUDE_SOURCE, &src));
        EXTENSION_PROBES.get()
    });
}

/// GIVEN user `extend` blocks against prelude types `Result<i64, string>` and `Option<i64>`
/// WHEN the checker runs with `PRELUDE_SOURCE`
/// THEN invalid blocks report the expected code with user spans, and valid blocks are clean
#[test]
fn prelude_struct_extensions_should_report_user_span_errors_without_panicking() {
    let error_cases = [
        (
            "result_variant_conflict",
            "extend Result<i64, string> {\n    fn Ok(self) -> i64 { 0 }\n}\nfn main() {}",
            Code::DefinedTwice,
        ),
        (
            "result_iterator_incomplete",
            "extend Result<i64, string>: Iterator {}\nfn main() {}",
            Code::ConformanceBody,
        ),
        (
            "option_plain_extend",
            "extend Option<i64> {\n    fn f(self) {}\n}\nfn main() {}",
            Code::CannotExtend,
        ),
        (
            "option_display_extend",
            "extend Option<i64>: Display {\n    fn to_string(self) -> string { \"o\" }\n}\nfn main() {}",
            Code::CannotExtend,
        ),
    ];
    for (label, src, expected) in error_cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        let codes: Vec<_> = errors.iter().map(|d| d.code()).collect();
        assert_eq!(codes, [expected], "{label}");
        for d in &ds {
            let secondary = d.secondary().iter().map(|(s, _)| *s);
            let edits = d
                .fixes()
                .iter()
                .flat_map(Fix::edits)
                .map(crate::diagnostic::Edit::span);
            for span in std::iter::once(d.span()).chain(secondary).chain(edits) {
                assert!(
                    span.start() <= src.len() && span.end() <= src.len(),
                    "{label}: span {span:?} exceeds {}",
                    src.len()
                );
            }
        }
    }

    let clean_cases = [
        (
            "result_display",
            "extend Result<i64, string>: Display {\n    fn to_string(self) -> string { \"r\" }\n}\nfn main() {}",
        ),
        (
            "result_eq",
            "extend Result<i64, string>: Eq {\n    fn eq(self, other: Self) -> bool { true }\n}\nfn main() {}",
        ),
    ];
    for (label, src) in clean_cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{label}: {errors:?}");
    }
}

#[test]
fn extend_diamond_inheritance_cache_and_nocopy_bound_should_check_or_report() {
    let valid = "\
interface Base {}
interface Left: Base {}
interface Right: Base {}
interface Sub: Left, Right {}
extend Base { fn ping(self) -> i64 { 1 } }
struct Box<T> { x: T }
extend<T: Eq> Box<[T]>: Base {}
extend<T: Eq> Box<[T]>: Left {}
extend<T: Eq> Box<[T]>: Right {}
extend<T: Eq> Box<[T]>: Sub {}

interface A { type X }
interface B { type X; type Y }
interface C: A, B {}
extend C {
    fn m1(self) -> i64 { 1 }
    fn m2(self) -> i64 { 2 }
}
extend B<Y = i64> {
    fn m3(self) -> i64 { 3 }
}
fn call_two<T: C>(t: T) -> i64 { t.m1() + t.m2() }
fn main() {
    let _ = Box(x: [1]).ping()
}
";
    let (prog, ds) = checked_with(PRELUDE_SOURCE, valid);
    assert!(prog.is_some(), "valid extend: {ds:?}");
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "valid extend: {errs:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "generic conformance bind and record_holds_with failures",
            "\
interface Base {}
interface Left: Base {}
interface Right: Base {}
interface Sub: Left, Right {}
extend Base { fn ping(self) -> i64 { 1 } }
struct Box<T> { x: T }
struct NoEq { f: (i64) -> i64 }
fn id_i(x: i64) -> i64 { x }
extend<T: Eq> Box<[T]>: Base {}
extend<T: Eq> Box<[T]>: Left {}
extend<T: Eq> Box<[T]>: Right {}
extend<T: Eq> Box<[T]>: Sub {}
fn main() {
    let _ = Box(x: [NoEq(f: id_i)]).ping()
    let _ = Box(x: 1).ping()
}
",
            &[Code::NoMember, Code::NoMember],
        ),
        (
            "MoveOnlyNeedsCopy on plain extend<T> method call",
            "\
struct M: NoCopy { x: i64 }
struct Box<T: NoCopy> { x: T }
extend<T> Box<T> { fn f(self) {} }
fn main() {
    let b = Box(x: M(x: 1))
    b.f()
}
",
            &[Code::MoveOnlyNeedsCopy],
        ),
        (
            "function types in conformance overlap and matches_budgeted",
            "\
interface Tag {}
struct Box<T> { f: T }
extend<T> Box<(T) -> i64>: Tag {}
extend<T> Box<(T, i64) -> i64>: Tag {}
extend<T> Box<(mut T) -> i64>: Tag {}
fn need<X: Tag>(_x: X) {}
fn f_ok(x: i64) -> i64 { x }
fn f_str(_x: i64) -> string { \"s\" }
fn f_two(x: i64, _y: string) -> i64 { x }
fn main() {
    need(Box(f: f_ok))
    need(Box(f: f_str))
    need(Box(f: f_two))
}
",
            &[Code::NotConform, Code::NotConform],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "member and extend edge programs share one contract fixture"
)]
fn member_safe_chains_iter_fallback_and_extend_index_edges_should_check_or_report() {
    let valid = "\
struct Inner: NoCopy {
    n: i64
    opt: i64?
}
extend Inner {
    fn val(self) -> i64 { self.n }
    fn maybe(self) -> i64? { Some(self.n) }
    fn add(self, k: i64) -> i64 { self.n + k }
}
struct OuterOpt: NoCopy { inner: Inner? }
struct OuterPlain: NoCopy { inner: Inner }
fn f1(o: OuterPlain?) -> i64? { o?.inner?.opt }
fn f2(o: OuterOpt?) -> i64? { o?.inner?.val() }
fn f3(o: OuterPlain?, k: i64) -> i64? { o?.inner?.maybe() ?? o?.inner?.add(k) }

interface Tag {}
extend Tag { fn tag(self) -> i64 { 1 } }
struct Box<T> { x: T }
extend<T> Box<T>: Tag {}

struct GenIter<T> { x: T }
extend<T> GenIter<T>: Iterator {
    type Item = T
    fn next(mut self) -> T? { None }
}

interface Wrap<T> {}
extend<T> Wrap<T> { fn id(self) {} }

interface Super1<T> { type X }
interface Super2 { type Y }
interface Sub: Super1<i64>, Super1<string>, Super2 {}
extend Sub<Y = bool> { fn sub_f(self) {} }

fn main() {
    let _ = Box(x: 1).tag()
    let _ = GenIter(x: 1).iter()
}
";
    let (prog, ds) = checked_with(PRELUDE_SOURCE, valid);
    assert!(prog.is_some(), "valid member/extend: {ds:?}");
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "valid member/extend: {errs:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "member Err(Poisoned) safe_access, field outside/inside write_chain, finds_mut_self, broken fn field, iter fallback",
            "\
struct H: NoCopy { x: i64 }
struct S { x: i64 }
fn mk_h(_n: i64) -> H? { None }
fn mk_s(_n: i64) -> S? { None }
fn mk_arr(_n: i64) -> [i64]? { None }
interface Bump {}
extend Bump { fn push(mut self) {} }
struct B {}
extend B: Bump {}
struct Holder { b: B }
struct BadFn { f: Missing }
struct BrokenExt {}
extend BrokenExt: MissingI {}
fn check_cases(o: Holder?, bf: BadFn) {
    let _ = mk_h(\"bad\")?.x
    let _ = mk_s(\"bad\").x
    mk_arr(\"bad\").x = 1
    o.b.push()
    bf.f()
    let _ = 1.iter()
    let _ = BrokenExt().iter()
}
fn main() {}
",
            &[
                Code::UnknownType,
                Code::UnknownType,
                Code::Mismatch,
                Code::MayBeNone,
                Code::Mismatch,
                Code::Mismatch,
                Code::NoMember,
                Code::MayBeNone,
                Code::FieldNotMethod,
                Code::NoMember,
            ],
        ),
        (
            "extend receiver 1-iface miss, invalid assoc binding, dup method, unused param, multi-ext clash, diamond, open any",
            "\
interface I1 {}
interface I2 {}
interface J {}
extend I1 { fn m(self) {} }
extend I2 { fn m(self) {} }
struct SJ {}
extend SJ: J {}

interface ExtDup {}
extend ExtDup<Missing = i64> { fn f(self) {} }
extend ExtDup { fn d(self) {}; fn d(self) {} }
interface Wrap<T> {}
extend<T, U> Wrap<T> { fn w(self) {} }

interface S1 { type A }
interface S2 { type B }
interface SubAB: S1, S2 {}
extend SubAB<A = i64> { fn clash_f(self) {} }
extend SubAB<B = string> { fn clash_f(self) {} }

interface M1 {}
interface M2 {}
interface SubM: M1, M2 {}
extend M1 { fn dm(self) {} }
extend M2 { fn dm(self) {} }
struct GBox<T> { x: T }
extend<T> GBox<T>: M1 {}
extend<T> GBox<T>: M2 {}
extend<T> GBox<T>: SubM {}
struct GBox1<T> { x: T }
extend<T> GBox1<T>: I1 {}
extend<T> Wrap<T> { fn open_m(self) {} }
fn mk_any<T>() -> any Wrap<T> { loop {} }
fn main() {
    SJ().m()
    GBox(x: 1).dm()
    GBox1(x: 1).clash_f()
    mk_any().open_m()
}
",
            &[
                Code::UnknownType,
                Code::DefinedTwice,
                Code::CannotExtend,
                Code::DefinedTwice,
                Code::NoMember,
                Code::Ambiguous,
                Code::NoMember,
                Code::CannotInfer,
            ],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "err row `{row}`: {ds:?}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering six aligned interface extension bound cases"
)]
fn interface_extension_bounds_should_align_with_type_params() {
    let cases = [
        (
            "bounded_iface_param",
            "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Has<U: Source> { fn item(self) -> U }
struct Good: Source { type Val = i64; n: i64; fn get(self) -> i64 { self.n } }
struct BoxGood: Has<Good> { g: Good; fn item(self) -> Good { self.g } }
extend<T: Source> Has<T> {
    fn extra(self) -> T.Val { self.item().get() }
}
fn main() {
    print(BoxGood(g: Good(n: 7)).extra())
}",
        ),
        (
            "sibling_param_bound_assoc",
            "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Sink<X> { fn put(self, x: X) -> i64 }
interface Has<A, B> { fn a(self) -> A; fn b(self) -> B }
extend<T: Source, U: Sink<T.Val>> Has<T, U> {
    fn extra(self) -> i64 { self.b().put(self.a().get()) }
}
fn main() {}",
        ),
        (
            "param_bound_binding_reduced",
            "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Sink<X> { fn put(self, x: X) -> i64 }
interface Has<A, B> { fn a(self) -> A; fn b(self) -> B }
struct Good: Source { type Val = i64; n: i64; fn get(self) -> i64 { self.n } }
struct AddOne: Sink<i64> { fn put(self, x: i64) -> i64 { x + 1 } }
struct Pair: Has<Good, AddOne> {
    g: Good
    s: AddOne
    fn a(self) -> Good { self.g }
    fn b(self) -> AddOne { self.s }
}
extend<T: Source<Val = i64>, U: Sink<T.Val>> Has<T, U> {
    fn extra(self) -> i64 { self.b().put(self.a().get()) }
}
fn main() {
    print(Pair(g: Good(n: 7), s: AddOne()).extra())
}",
        ),
        (
            "binding_bounded_struct",
            "\
interface Source { type Val; fn get(self) -> Self.Val }
struct Box<A: Source> { v: A }
interface Has { type Item; fn get(self) -> Self.Item }
struct Good: Source { type Val = i64; n: i64; fn get(self) -> i64 { self.n } }
struct Holder: Has {
    type Item = Box<Good>
    b: Box<Good>
    fn get(self) -> Box<Good> { self.b }
}
extend<T: Source> Has<Item = Box<T>> {
    fn extra(self) -> T.Val { self.get().v.get() }
}
fn main() {
    print(Holder(b: Box(v: Good(n: 1))).extra())
}",
        ),
        (
            "two_params_bounded_iface",
            "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Has<A: Source, B: Source> { fn a(self) -> A; fn b(self) -> B }
struct Good: Source { type Val = i64; n: i64; fn get(self) -> i64 { self.n } }
struct Pair: Has<Good, Good> {
    x: Good
    y: Good
    fn a(self) -> Good { self.x }
    fn b(self) -> Good { self.y }
}
extend<T: Source, U: Source> Has<T, U> {
    fn extra(self) -> T.Val {
        let _ = self.b().get()
        self.a().get()
    }
}
fn main() {
    print(Pair(x: Good(n: 7), y: Good(n: 2)).extra())
}",
        ),
        (
            "self_ref_param_bound",
            "\
interface Same<X> { fn same(self, other: X) -> bool }
interface Has<U: Same<U>> { fn first(self) -> U; fn second(self) -> U }
struct Num: Same<Num> {
    n: i64
    fn same(self, other: Num) -> bool { self.n == other.n }
}
struct Pair: Has<Num> {
    a: Num
    b: Num
    fn first(self) -> Num { self.a }
    fn second(self) -> Num { self.b }
}
extend<T: Same<T>> Has<T> {
    fn extra(self) -> bool { self.first().same(self.second()) }
}
fn main() {
    print(Pair(a: Num(n: 3), b: Num(n: 3)).extra())
}",
        ),
    ];
    for (row, src) in cases {
        clean_row(row, src);
    }
}

#[test]
fn interface_extension_bounds_should_reject_associated_type_targets() {
    let cases: &[(&str, &str, &[Wanted])] = &[
        (
            "concrete_assoc_alias_target",
            "\
interface Source { type Val }
interface Has<U> { fn tag(self) -> U }
type It<T> = T.Val
struct Good: Source { type Val = i64; n: i64 }
struct Box64: Has<i64> { fn tag(self) -> i64 { 7 } }
extend Has<It<Good>> {
    fn extra(self) -> i64 { self.tag() }
}
fn main() {
    print(Box64().extra())
}",
            &[(Code::CannotExtend, (6, 8))],
        ),
        (
            "nested_concrete_assoc_alias_target",
            "\
interface Source { type Val }
interface Has<U> { fn tag(self) -> U }
type It<T> = T.Val
struct Good: Source { type Val = i64; n: i64 }
extend Has<[It<Good>]> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
            &[(Code::CannotExtend, (5, 8))],
        ),
        (
            "param_assoc_target",
            "\
interface Source { type Val }
interface Has<U> { fn tag(self) -> U }
extend<T: Source> Has<T.Val> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
            &[(Code::CannotExtend, (3, 19))],
        ),
        (
            "param_assoc_alias_target",
            "\
interface Source { type Val }
interface Has<U> { fn tag(self) -> U }
type It<T> = T.Val
extend<T: Source> Has<It<T>> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
            &[(Code::CannotExtend, (4, 19))],
        ),
        (
            "nested_param_assoc_target",
            "\
interface Source { type Val }
interface Has<U> { fn tag(self) -> U }
struct Box<X> { v: X }
extend<T: Source> Has<Box<T.Val>> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
            &[(Code::CannotExtend, (4, 19))],
        ),
    ];
    for &(row, src, expected) in cases {
        codes_row(row, src, expected);
    }
}

#[test]
fn interface_extension_bounds_should_reject_unsatisfied_second_param_bound() {
    codes_row(
        "unsound_shifted_second_param",
        "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Has<A, B: Source> { fn a(self) -> A; fn b(self) -> B }
extend<T: Source, U> Has<T, U> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
        &[(Code::NotConform, (3, 29))],
    );
}

#[test]
fn interface_extension_bounds_should_reject_no_copy_for_copyable_interface_param() {
    codes_row(
        "no_copy_param_for_copyable_interface_param",
        "\
interface Has<U> { fn item(self) -> i64 }
extend<T: NoCopy> Has<T> {
    fn extra(self) -> i64 { self.item() }
}
fn main() {}",
        &[(Code::MoveOnlyNeedsCopy, (2, 23))],
    );
}

#[test]
fn interface_extension_bounds_should_not_cascade_unused_param_after_binding_error() {
    codes_row(
        "assoc_binding_projection",
        "\
interface Source { type Val }
interface Has { type Item }
extend<T: Source> Has<Item = T.Val> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
        &[(Code::ProjectionInBinding, (3, 30))],
    );
}

#[test]
fn interface_extension_bounds_controls_should_keep_existing_behavior() {
    clean_row(
        "param_bound_binding_single, unchanged",
        "\
interface Source { type Val; fn get(self) -> Self.Val }
interface Has<U> { fn item(self) -> U }
struct Good: Source { type Val = i64; n: i64; fn get(self) -> i64 { self.n } }
struct BoxGood: Has<Good> { g: Good; fn item(self) -> Good { self.g } }
extend<T: Source<Val = i64>> Has<T> {
    fn extra(self) -> i64 { self.item().get() + 1 }
}
fn main() {
    print(BoxGood(g: Good(n: 7)).extra())
}",
    );
    let err_cases: &[(&str, &str, &[Wanted])] = &[
        (
            "unused_param_without_binding_error, unchanged",
            "\
interface Has<U> {}
struct Box64: Has<i64> {}
extend<T> Has<i64> {
    fn extra(self) -> i64 { 1 }
}
fn main() {
    print(Box64().extra())
}",
            &[(Code::CannotExtend, (3, 8))],
        ),
        (
            "concrete_assoc_binding_e0197, unchanged",
            "\
interface Source { type Val }
interface Has { type Item }
type It<T> = T.Val
struct Good: Source { type Val = i64 }
extend Has<Item = It<Good>> {
    fn extra(self) -> i64 { 1 }
}
fn main() {}",
            &[(Code::ProjectionInBinding, (5, 19))],
        ),
        (
            "conformance_extend_assoc_e0155, unchanged",
            "\
interface Source { type Val }
interface Has<U> {}
type It<T> = T.Val
struct Good: Source { type Val = i64 }
struct Box<T> { v: T }
extend<T: Source> Box<T>: Has<It<Good>> {}
fn main() {}",
            &[(Code::CannotExtend, (6, 27))],
        ),
    ];
    for &(row, src, expected) in err_cases {
        codes_row(row, src, expected);
    }
}
