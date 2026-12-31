//! Tests for associated type bindings in bounds and `extend` targets, projection reduction,
//! `Iterator`/`Iterable` protection, and `ProjectionInBinding`.

use super::{Code, diags, judge_unused};
use crate::parser::parse_ok;
use crate::source::line_col;

fn check_codes(src: &str) -> Vec<Code> {
    diags(src).into_iter().map(|d| d.code()).collect()
}

fn codes_at(src: &str) -> Vec<(Code, (usize, usize))> {
    diags(src)
        .into_iter()
        .map(|d| (d.code(), line_col(src, d.span().start())))
        .collect()
}

#[test]
fn projection_in_binding_should_report_both_forms() {
    let type_param_cases = [
        (
            "wrapped projection in type parameter bound",
            "fn f<S: Iterator, T: Iterator<Item = [S.Item]>>(s: S, t: T) {}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (1, 39))],
        ),
        (
            "bare projection in type parameter bound",
            "fn f<S: Iterator, T: Iterator<Item = S.Item>>(s: S, t: T) {}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (1, 38))],
        ),
        (
            "projection inside function type in type parameter bound",
            "fn f<S: Iterator, T: Iterator<Item = (S.Item) -> unit>>(s: S, t: T) {}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (1, 39))],
        ),
    ];
    for (name, src, want) in type_param_cases {
        assert_eq!(codes_at(src), want, "row: {name}");
    }

    let assoc_cases = [
        (
            "associated type of associated type",
            "interface Bad {\n    type Item\n    type Iter: Iterator<Item = Iter.Item>\n}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (3, 32))],
        ),
        (
            "nested projection through Self",
            "interface Bad {\n    type Item\n    type Iter: Iterator<Item = Self.Iter.Item>\n}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (3, 32))],
        ),
        (
            "wrapped associated type projection",
            "interface Bad {\n    type Item\n    type Iter: Iterator<Item = [Iter.Item]>\n}\nfn main() {}",
            vec![(Code::ProjectionInBinding, (3, 33))],
        ),
    ];
    for (name, src, want) in assoc_cases {
        assert_eq!(codes_at(src), want, "row: {name}");
    }
}

#[test]
fn assoc_binding_mismatch_should_report_not_conform() {
    let fib = "\
struct Fib: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
struct Words: Iterator {
    type Item = string
    fn next(mut self) -> string? { None }
}
";
    let cases = [
        (
            "generic call binding mismatch",
            format!(
                "{fib}\
fn sum_all<I: Iterator<Item = i64>>(it: I) -> i64 {{ 0 }}
fn main() {{
    let w = Words()
    let _ = sum_all(w)
}}"
            ),
            vec![Code::NotConform],
        ),
        (
            "generic struct binding mismatch",
            format!(
                "{fib}\
struct Boxed<I: Iterator<Item = i64>> {{ it: I }}
fn main() {{
    let _ = Boxed(it: Words())
}}"
            ),
            vec![Code::NotConform],
        ),
        (
            "iterable conformance Iter.Item differs from Item",
            format!(
                "{fib}\
struct BadBag: Iterable {{
    type Item = string
    type Iter = Fib
    fn iter(self) -> Fib {{ Fib() }}
}}
fn main() {{}}"
            ),
            vec![Code::NotConform],
        ),
        (
            "passing generic iterator with wrong item type",
            "\
fn sum_all<I: Iterator<Item = i64>>(it: I) -> i64 { 0 }
fn pass<S: Iterable<Item = string>>(s: S) -> i64 {
    sum_all(s.iter())
}
fn main() {}"
                .to_string(),
            vec![Code::NotConform],
        ),
        (
            "passing unbounded iterable iterator to concrete binding",
            "\
fn sum_all<I: Iterator<Item = i64>>(it: I) -> i64 { 0 }
fn pass<S: Iterable>(s: S) -> i64 {
    sum_all(s.iter())
}
fn main() {}"
                .to_string(),
            vec![Code::NotConform],
        ),
    ];
    for (name, src, want) in cases {
        let got: Vec<Code> = check_codes(&src);
        assert_eq!(got, want, "row: {name}\nsrc:\n{src}");
    }
}

#[test]
fn assoc_binding_unknown_name_should_report_unknown_type() {
    let cases = [
        (
            "unknown associated type in type parameter bound",
            "fn f<I: Iterator<Nope = i64>>(it: I) {}\nfn main() {}",
            vec![(Code::UnknownType, (1, 18))],
        ),
        (
            "unknown associated type in associated type bound",
            "interface Bad {\n    type Item\n    type Iter: Iterator<Nope = Item>\n}\nfn main() {}",
            vec![(Code::UnknownType, (3, 25))],
        ),
    ];
    for (name, src, want) in cases {
        assert_eq!(codes_at(src), want, "row: {name}");
    }
}

#[test]
fn assoc_binding_rules_should_reduce_projections() {
    let cases = [
        (
            "direct binding reduces I.Item to i64",
            "fn sum_all<I: Iterator<Item = i64>>(mut it: I) -> i64 {\n\
                let mut total = 0\n\
                while let n = it.next() {\n\
                    total += n\n\
                }\n\
                total\n\
            }\nfn main() {}",
        ),
        (
            "type parameter binding reduces I.Item to T",
            "fn first<T, I: Iterator<Item = T>>(mut it: I) -> T? {\n\
                it.next()\n\
            }\nfn main() {}",
        ),
        (
            "iterable Iter.Item reduces to S.Item",
            "fn first<S: Iterable>(s: S) -> S.Item? {\n\
                let mut it = s.iter()\n\
                it.next()\n\
            }\nfn main() {}",
        ),
        (
            "transitive reduction from S.Iter.Item to i64",
            "fn first_num<S: Iterable<Item = i64>>(s: S) -> i64 {\n\
                let mut it = s.iter()\n\
                (it.next() ?? 0) + 1\n\
            }\nfn main() {}",
        ),
        (
            "passing S.Iter to Iterator<Item = i64> under S: Iterable<Item = i64>",
            "fn sum_all<I: Iterator<Item = i64>>(it: I) -> i64 { 0 }\n\
             fn total<S: Iterable<Item = i64>>(s: S) -> i64 {\n\
                 sum_all(s.iter())\n\
             }\nfn main() {}",
        ),
        (
            "binding on inherited associated type",
            "interface Base { type Out }\n\
             interface Sub: Base { fn get(self) -> Self.Out }\n\
             fn f<T: Sub<Out = i64>>(x: T) -> i64 { x.get() + 1 }\nfn main() {}",
        ),
        (
            "binding on generic interface with type argument",
            "interface Conv<To> { type Out\n fn convert(self) -> Out }\n\
             fn f<T: Conv<i64, Out = string>>(x: T) -> string { x.convert() }\nfn main() {}",
        ),
    ];
    for (name, src) in cases {
        let got = diags(src);
        assert!(got.is_empty(), "row: {name}\ndiags: {got:?}");
    }
}

#[test]
fn recursive_bounds_should_expand_lazily() {
    let cases = [
        (
            "recursive Tree bound and chained child access",
            "interface Tree {\n\
                 type Child: Tree\n\
                 fn child(self) -> Child\n\
             }\n\
             fn drain_all<T: Tree>(t: T) -> T.Child.Child {\n\
                 t.child().child()\n\
             }\nfn main() {}",
        ),
        (
            "recursive Tree carrying Item binding",
            "interface Tree {\n\
                 type Item\n\
                 type Child: Tree<Item = Item>\n\
                 fn item(self) -> Item\n\
                 fn child(self) -> Child\n\
             }\n\
             fn nested<T: Tree<Item = i64>>(t: T) -> i64 {\n\
                 t.child().child().item() + 1\n\
             }\nfn main() {}",
        ),
        (
            "self-referential associated type binding terminates",
            "interface Loop {\n\
                 type Next: Loop<Next = Next>\n\
                 fn next(self) -> Next\n\
             }\n\
             fn step<T: Loop>(x: T) -> T.Next {\n\
                 x.next()\n\
             }\nfn main() {}",
        ),
    ];
    for (name, src) in cases {
        let got = diags(src);
        assert!(got.is_empty(), "row: {name}\ndiags: {got:?}");
    }
}

#[test]
fn language_iterator_names_should_be_protected() {
    let cases = [
        (
            "user interface Iterator",
            "interface Iterator {}\nfn main() {}",
            Code::BuiltInName,
        ),
        (
            "user interface Iterable",
            "interface Iterable {}\nfn main() {}",
            Code::BuiltInName,
        ),
        (
            "user struct Iterator",
            "struct Iterator {}\nfn main() {}",
            Code::BuiltInName,
        ),
        (
            "user struct Iterable",
            "struct Iterable {}\nfn main() {}",
            Code::BuiltInName,
        ),
    ];
    for (name, src, want) in cases {
        let got = check_codes(src);
        assert_eq!(got, vec![want], "row: {name}");
    }
}

#[test]
fn extend_target_binding_should_parse_without_syntax_error() {
    let program = parse_ok("extend Iterable<Item = i64> {}\nextend<T> Iterable<Item = T?> {}");
    assert_eq!(program.items.len(), 2);
}

#[test]
fn assoc_binding_outside_bounds_should_report_syntax_error() {
    let cases = [
        ("in parameter type", "fn f(x: Iterator<Item = i64>) {}"),
        ("in any type", "fn f(x: any Iterator<Item = i64>) {}"),
        ("in struct conformance", "struct S: Iterator<Item = i64> {}"),
        (
            "in interface inheritance",
            "interface Sub: Iterator<Item = i64> {}",
        ),
        (
            "in extend conformance",
            "struct S {}\nextend S: Iterator<Item = i64> {}",
        ),
        ("in type alias", "type A = Box<Item = i64>"),
        (
            "in binding value",
            "fn f<I: Iterator<Item = Box<Item = i64>>>(it: I) {}",
        ),
    ];
    for (name, src) in cases {
        let parsed =
            crate::parser::parse(crate::lexer::lex(src).expect("source should lex"), false);
        let codes: Vec<Code> = parsed
            .diagnostics
            .iter()
            .map(crate::diagnostic::Diagnostic::code)
            .collect();
        assert!(
            codes.contains(&Code::Expected),
            "row: {name}, got {codes:?}"
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering every bound-enforcement seam"
)]
fn assoc_binding_enforcement_should_reject_every_bound_seam() {
    let head = "\
struct Fib: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
struct Words: Iterator {
    type Item = string
    fn next(mut self) -> string? { None }
}
struct IntLists: Iterator {
    type Item = [i64]
    fn next(mut self) -> [i64]? { Some([42]) }
}
";
    let cases = [
        (
            "mut parameter binding mismatch",
            format!(
                "{head}\
fn sum_all<I: Iterator<Item = i64>>(mut it: I) -> i64 {{ (it.next() ?? 0) + 1 }}
fn main() {{
    let mut w = Words()
    let _ = sum_all(mut w)
}}"
            ),
            Code::NotConform,
        ),
        (
            "explicit type argument on function call",
            format!(
                "{head}\
fn sum_all<I: Iterator<Item = i64>>(it: I) -> i64 {{ 0 }}
fn main() {{
    let w = Words()
    let _ = sum_all<Words>(w)
}}"
            ),
            Code::NotConform,
        ),
        (
            "explicit type argument on method call",
            format!(
                "{head}\
struct S {{
    fn take<I: Iterator<Item = i64>>(self, it: I) -> i64 {{ 0 }}
}}
fn main() {{
    let s = S()
    let _ = s.take<Words>(Words())
}}"
            ),
            Code::NotConform,
        ),
        (
            "generic function value binding mismatch",
            format!(
                "{head}\
fn sum_all<I: Iterator<Item = i64>>(mut it: I) -> i64 {{ (it.next() ?? 0) + 1 }}
fn main() {{
    let f: (mut Words) -> i64 = sum_all
    let mut w = Words()
    let _ = f(mut w)
}}"
            ),
            Code::NotConform,
        ),
        (
            "open infer array binding mismatch",
            format!(
                "{head}\
fn f<T, I: Iterator<Item = [T]>>(mut it: I, xs: [T]) -> [T] {{ it.next() ?? xs }}
fn main() {{
    let mut xs = []
    let mut it = IntLists()
    let _ys = f(mut it, xs)
    xs.push(\"hello\")
}}"
            ),
            Code::NotConform,
        ),
        (
            "open struct construction binding mismatch",
            format!(
                "{head}\
struct Boxed<I: Iterator<Item = i64>> {{ it: I? }}
fn main() {{
    let w = None
    let _b = Boxed(it: w)
    let _k: Words? = w
}}"
            ),
            Code::NotConform,
        ),
        (
            "open enum construction binding mismatch",
            format!(
                "{head}\
enum OptIt<I: Iterator<Item = i64>> {{ Wrap(I?) }}
fn main() {{
    let w = None
    let _e = OptIt.Wrap(w)
    let _k: Words? = w
}}"
            ),
            Code::NotConform,
        ),
        (
            "extend block binding mismatch on method call",
            format!(
                "{head}\
struct Box<T> {{ v: T }}
extend<I: Iterator<Item = i64>> Box<I> {{
    fn take(self) -> i64 {{ 0 }}
}}
fn main() {{
    let _ = Box(v: Words()).take()
}}"
            ),
            Code::NotConform,
        ),
        (
            "conditional conformance binding mismatch",
            format!(
                "{head}\
interface Summable {{ fn total(self) -> i64 }}
struct Box<T> {{ v: T }}
extend<I: Iterator<Item = i64>> Box<I>: Summable {{
    fn total(self) -> i64 {{ 0 }}
}}
fn run<S: Summable>(s: S) -> i64 {{ s.total() }}
fn main() {{
    let _ = run(Box(v: Words()))
}}"
            ),
            Code::NotConform,
        ),
    ];
    for (name, src, want) in cases {
        let got = check_codes(&src);
        assert!(
            got.contains(&want),
            "row: {name}, wanted {want:?}, got {got:?}\nsrc:\n{src}"
        );
    }
}

#[test]
fn assoc_binding_on_non_interface_or_no_copy_should_be_rejected() {
    let cases = [
        (
            "bogus binding on generic struct extend target",
            "struct Box<T> { v: T }\nextend Box<i64, Bogus = DoesNotExist> { fn dummy(self) -> i64 { 0 } }\nfn main() {}",
            Code::UnknownType,
        ),
        (
            "binding on plain struct extend target",
            "struct Foo { x: i64 }\nextend Foo<Item = i64> { fn get(self) -> i64 { self.x } }\nfn main() { let f = Foo(x: 1); print(f.get()) }",
            Code::UnknownType,
        ),
        (
            "binding on NoCopy parameter bound",
            "fn f<T: NoCopy<Item = i64>>(t: T) {}\nfn main() {}",
            Code::UnknownType,
        ),
        (
            "binding on NoCopy associated type bound",
            "interface I { type A: NoCopy<Item = i64> }\nfn main() {}",
            Code::UnknownType,
        ),
    ];
    for (name, src, want) in cases {
        let got = check_codes(src);
        assert!(
            got.contains(&want),
            "row: {name}, wanted {want:?}, got {got:?}"
        );
    }
}

#[test]
fn projection_in_binding_should_reject_type_alias_projections() {
    let cases = [
        (
            "type alias projection in type parameter bound",
            "interface Has { type Part }\ntype Alias<X> = X.Part\nfn f<S: Has, T: Iterator<Item = Alias<S>>>(_s: S, mut t: T) -> S.Part? { t.next() }\nfn main() {}",
            Code::ProjectionInBinding,
        ),
        (
            "type alias projection in associated type bound",
            "interface Has { type Part }\ntype Alias<X> = X.Part\ninterface Bad {\n    type Item\n    type Iter: Iterator<Item = Alias<Iter>> & Has\n}\nfn main() {}",
            Code::ProjectionInBinding,
        ),
    ];
    for (name, src, want) in cases {
        let got = check_codes(src);
        assert!(
            got.contains(&want),
            "row: {name}, wanted {want:?}, got {got:?}"
        );
    }
}

#[test]
fn assoc_binding_reduction_should_accept_valid_seams() {
    let deep_children = ".Child".repeat(70);
    let deep_ty = format!("U{deep_children}.Item");
    let cases = [
        (
            "requirement signature reduces under requirement bounds",
            "interface B {\n    fn first<I: Iterator<Item = i64>>(self, mut it: I) -> I.Item?\n}\nstruct Impl: B {\n    fn first<I: Iterator<Item = i64>>(self, mut it: I) -> i64? { it.next() }\n}\nfn main() {}".to_string(),
        ),
        (
            "dependent sibling binding in forward order",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\nfn uv<S: Iterator<Item = i64>, T: Conv<S.Item, Out = string>>(t: T) -> string { t.get() }\nfn main() {}".to_string(),
        ),
        (
            "dependent sibling binding in reverse order",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\nfn vu<T: Conv<S.Item, Out = string>, S: Iterator<Item = i64>>(t: T) -> string { t.get() }\nfn main() {}".to_string(),
        ),
        (
            "deep non-cyclic recursive chain past 64 steps",
            format!(
                "interface Tree {{\n    type Item\n    type Child: Tree<Item = Item>\n}}\nfn unwrap<U: Tree>(x: {deep_ty}) -> {deep_ty} {{ x }}\nfn main() {{}}"
            ),
        ),
        (
            "exhaustive match on generic enum payload reduced by binding",
            "enum Wrap<I: Iterator> { Val(I.Item) }\nfn f<I: Iterator<Item = bool>>(x: Wrap<I>) -> i64 {\n    match x {\n        Val(true) => 1\n        Val(false) => 0\n    }\n}\nfn main() {}".to_string(),
        ),
        (
            "3-parameter dependent sibling chain in forward order",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\nfn stu<S: Iterator<Item = i64>, T: Conv<S.Item, Out = bool>, U: Conv<T.Out, Out = string>>(u: U) -> string { u.get() }\nfn main() {}".to_string(),
        ),
        (
            "3-parameter dependent sibling chain in reverse order",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\nfn uts<U: Conv<T.Out, Out = string>, T: Conv<S.Item, Out = bool>, S: Iterator<Item = i64>>(u: U) -> string { u.get() }\nfn main() {}".to_string(),
        ),
        (
            "interface type-parameter binding used in associated-type bound",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface I<S: Iterator<Item = i64>> { type T: Conv<S.Item, Out = string>\n fn make(self) -> T }\nfn use_i<S: Iterator<Item = i64>, X: I<S>>(x: X) -> string { x.make().get() }\nfn main() {}".to_string(),
        ),
        (
            "sibling associated-type binding chain",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface I { type A: Iterator<Item = i64>\n type B: Conv<A.Item, Out = string>\n fn make(self) -> B }\nfn use_i<X: I>(x: X) -> string { x.make().get() }\nfn main() {}".to_string(),
        ),
        (
            "caller-supplied binding on generic interface",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface I<S: Iterator> { type T: Conv<S.Item, Out = string>\n fn make(self) -> T }\nfn use_i<S: Iterator<Item = i64>, X: I<S>>(x: X) -> string { x.make().get() }\nfn main() {}".to_string(),
        ),
        (
            "exhaustive match on wrapped generic enum payload reduced after normalization",
            "struct Box<T> { v: T }\nextend<I: Iterator> Box<I>: Iterator {\n    type Item = I.Item\n    fn next(mut self) -> I.Item? { None }\n}\nenum Wrap<T: Iterator> { Val(T.Item) }\nfn f<I: Iterator<Item = bool>>(x: Wrap<Box<I>>) -> i64 {\n    match x {\n        Val(true) => 1\n        Val(false) => 0\n    }\n}\nfn main() {}".to_string(),
        ),
        (
            "exhaustive match on wrapped generic enum payload via Outer.Inner after normalization",
            "struct Box<T> { v: T }\ninterface Outer { type Inner: Iterator }\nextend<I: Iterator> Box<I>: Outer { type Inner = I }\nenum Wrap<O: Outer> { Val(O.Inner.Item) }\nfn f<I: Iterator<Item = bool>>(x: Wrap<Box<I>>) -> i64 {\n    match x {\n        Val(true) => 1\n        Val(false) => 0\n    }\n}\nfn main() {}".to_string(),
        ),
        (
            "caller-supplied binding passed to callee requiring reduced bound",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface B<S: Iterator> { type Y: Conv<S.Item, Out = string>\n fn make(self) -> Y }\nfn need<C: Conv<i64, Out = string>>(c: C) {}\nfn use_b<S: Iterator<Item = i64>, U: B<S>>(u: U) { need(u.make()) }\nfn main() {}".to_string(),
        ),
        (
            "interface B declared before A passed to callee requiring reduced bound",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface B<T: A> { type Y: Conv<T.X.Item, Out = string>\n fn make(self) -> Y }\ninterface A { type X: Iterator<Item = i64> }\nfn need<C: Conv<i64, Out = string>>(c: C) {}\nfn use_b<T: A, U: B<T>>(u: U) { need(u.make()) }\nfn main() {}".to_string(),
        ),
        (
            "interface B without own binding passed to callee requiring reduced bound",
            "interface Conv<To> { type Out\n fn get(self) -> Out }\ninterface A { type X: Iterator<Item = i64> }\ninterface B<T: A> { type Y: Conv<T.X.Item>\n fn make(self) -> Y }\nfn need<C: Conv<i64>>(c: C) {}\nfn use_b<T: A, U: B<T>>(u: U) { need(u.make()) }\nfn main() {}".to_string(),
        ),
        (
            "extend conformance implementing S.Item return as i64",
            "interface B<S: Iterator> { fn first(self) -> S.Item? }\nstruct Box<T> { it: T }\nextend<I: Iterator<Item = i64>> Box<I>: B<I> { fn first(self) -> i64? { None } }\nfn main() {}".to_string(),
        ),
        (
            "extend conformance implementing S.Item return as I.Item",
            "interface B<S: Iterator> { fn first(self) -> S.Item? }\nstruct Box<T> { it: T }\nextend<I: Iterator<Item = i64>> Box<I>: B<I> { fn first(self) -> I.Item? { None } }\nfn main() {}".to_string(),
        ),
        (
            "struct conformance implementing S.Item return as i64",
            "interface B<S: Iterator> { fn first(self) -> S.Item? }\nstruct Box<I: Iterator<Item = i64>>: B<I> { it: I\n fn first(self) -> i64? { None } }\nfn main() {}".to_string(),
        ),
        (
            "struct conformance implementing S.Item return as I.Item",
            "interface B<S: Iterator> { fn first(self) -> S.Item? }\nstruct Box<I: Iterator<Item = i64>>: B<I> { it: I\n fn first(self) -> I.Item? { None } }\nfn main() {}".to_string(),
        ),
        (
            "extend conformance implementing S.Item parameter as i64",
            "interface B<S: Iterator> { fn take(self, x: S.Item) }\nstruct Box<T> { it: T }\nextend<I: Iterator<Item = i64>> Box<I>: B<I> { fn take(self, x: i64) {} }\nfn main() {}".to_string(),
        ),
        (
            "extend conformance implementing S.Item method bound as i64",
            "interface Conv<To> { fn id(self) -> i64 }\ninterface B<S: Iterator> { fn f<U: Conv<S.Item>>(self, u: U) -> i64 }\nstruct Box<T> { it: T }\nextend<I: Iterator<Item = i64>> Box<I>: B<I> { fn f<U: Conv<i64>>(self, u: U) -> i64 { u.id() } }\nfn main() {}".to_string(),
        ),
    ];
    for (name, src) in cases {
        let got = diags(&src);
        assert!(got.is_empty(), "row: {name}\ndiags: {got:?}");
    }
}

#[test]
fn unused_names_should_keep_interfaces_named_in_assoc_bindings() {
    let cases = [
        (
            "associated type bound binding",
            "\
interface Foo { fn id(self) -> i64 }
interface B { type Iter: Iterator<Item = any Foo> }
fn _use_b<T: B>(_x: T) {}
fn main() {}",
        ),
        (
            "function type-parameter bound binding",
            "\
interface Foo { fn id(self) -> i64 }
fn _f<I: Iterator<Item = any Foo>>(_it: I) {}
fn main() {}",
        ),
    ];
    for (name, src) in cases {
        judge_unused();
        let codes = check_codes(src);
        assert!(
            !codes.contains(&Code::UnusedItem),
            "row: {name}, expected no W0012, got {codes:?}"
        );
    }
}

#[test]
fn assoc_binding_dag_should_reduce_in_linear_steps() {
    use std::fmt::Write as _;
    // GIVEN a shared binary type DAG of depth `n` inside an associated type binding
    // WHEN the checker reduces the projected associated type
    // THEN `REDUCE_STEPS` grows linearly with `n` instead of exponentially
    crate::mir::tests::assert_near_linear_at(8, |depth| {
        let mut src = String::from("struct P<A, B> { a: A\n b: B }\ntype D0<X> = X\n");
        for i in 1..=depth {
            let prev = i - 1;
            let _ = writeln!(src, "type D{i}<X> = P<D{prev}<X>, D{prev}<X>>");
        }
        let _ = writeln!(
            src,
            "interface Boom {{\n    type Item\n    type Big: Boom<Item = D{depth}<Item>>\n    fn big(self) -> Big\n    fn item(self) -> Item\n}}\nfn f<S: Boom>(s: S) {{ let _ = s.big().item() }}\nfn main() {{}}"
        );
        crate::check::assoc::REDUCE_STEPS.set(0);
        let got = diags(&src);
        assert!(got.is_empty(), "depth {depth} failed: {got:?}");
        crate::check::assoc::REDUCE_STEPS.get()
    });
}

#[test]
fn assoc_binding_rev_chain_should_reduce_in_linear_steps() {
    use std::fmt::Write as _;
    // GIVEN a reverse-ordered chain of associated-type bounds or sibling parameter bounds
    // WHEN the checker reduces the bounds to canonical form
    // THEN `REDUCE_STEPS` grows linearly with the chain length
    crate::mir::tests::assert_near_linear_for_at("reverse interface assoc chain: ", 8, |n| {
        let mut src = String::from("interface Conv<To> { type Out }\ninterface Chain {\n");
        for i in (1..n).rev() {
            let prev = i - 1;
            let _ = writeln!(src, "    type T{i}: Conv<T{prev}.Out, Out = i64>");
        }
        let _ = writeln!(src, "    type T0: Conv<i64, Out = i64>\n}}\nfn main() {{}}");
        crate::check::assoc::REDUCE_STEPS.set(0);
        let got = diags(&src);
        assert!(got.is_empty(), "n={n} failed: {got:?}");
        crate::check::assoc::REDUCE_STEPS.get()
    });
    crate::mir::tests::assert_near_linear_for_at("reverse sibling param chain: ", 8, |n| {
        let mut params = Vec::with_capacity(n);
        for i in (1..n).rev() {
            let prev = i - 1;
            params.push(format!("T{i}: Conv<T{prev}.Out, Out = i64>"));
        }
        params.push("T0: Conv<i64, Out = i64>".to_string());
        let src = format!(
            "interface Conv<To> {{ type Out }}\nfn chain<{}>() {{}}\nfn main() {{}}",
            params.join(", ")
        );
        crate::check::assoc::REDUCE_STEPS.set(0);
        let got = diags(&src);
        assert!(got.is_empty(), "n={n} failed: {got:?}");
        crate::check::assoc::REDUCE_STEPS.get()
    });
}

#[test]
fn assoc_binding_positional_arg_after_binding_should_fail_parse() {
    let src = "fn f<T: Iterator<Item = i64, bool>>(t: T) {}\nfn main() {}\n";
    let (_, ds) = crate::front_end::checked_with(super::PRELUDE_SOURCE, src);
    assert!(ds.iter().any(|d| d.code() == Code::Expected), "{ds:?}");
}

#[test]
fn assoc_rule3_diamond_lazy_args_and_cyclic_bindings_should_check_or_report() {
    let valid = "\
interface SubIter: Iterator {}
interface DiamondIter: SubIter, Iterator {}
fn first<U: Iterable>(_u: U) -> U.Item { loop {} }
fn from_sub<T: DiamondIter<Item = i64>>(t: T) -> i64 { first(t) }

interface Keyed { type K }
interface Map<K, Tag> { type V }
fn lookup<T: Keyed<K = i64> & Map<T.K, string, V = bool>>(_t: T) -> bool {
    let x: T.V = true
    x
}

interface Both {
    type X: Iterator & Iterable
}
interface SelfBind {
    type A: SelfBind<A = Self.A>
}
interface CycleBind {
    type A: CycleBind<B = Self.A>
    type B: CycleBind<A = Self.B>
}
fn main() {}
";
    let got = diags(valid);
    assert!(got.is_empty(), "valid assoc cases failed: {got:?}");

    let nocopy_iter = "\
struct NoCopyIter: NoCopy {}
extend NoCopyIter: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
interface BadAssoc {
    type Bad: NoCopy & Iterator
}
fn first<U: Iterable>(_u: U) -> U.Item { loop {} }
fn main() {
    let _ = first(NoCopyIter())
}
";
    let (_, ds) = crate::front_end::checked_with(super::PRELUDE_SOURCE, nocopy_iter);
    let codes: Vec<Code> = ds
        .iter()
        .filter(|d| d.severity() == crate::diagnostic::Severity::Error)
        .map(crate::diagnostic::Diagnostic::code)
        .collect();
    assert_eq!(codes, [Code::NoCopyNotAllowed, Code::NotConform], "{ds:?}");
}
