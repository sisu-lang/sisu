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

/// The generic declarations the inference rows call, after `DECLS`.
const GENERIC: &str = "fn id<T>(x: T) -> T { x }\nfn first<T>(xs: [T]) -> T? {\n    if xs.len() == 0 { return None }\n    xs[0]\n}\nfn pair<T>(a: T, b: T) -> [T] { [a, b] }\nfn opt<T>(x: T?) -> T? { x }\nfn wrap<T>(x: T) -> [T] { [x] }\nfn make<T>() -> [T] { [] }\nfn make_ints() -> [i64] { [1] }\nfn fill<T>(xs: [T], s: Stack<T>) {}\nfn take<U>(x: U, n: i64) {}\nstruct Pile<T> {\n    top: Cell<T>?\n    fn push(mut self, x: T) { self.top = Cell(value: x, next: self.top) }\n}\nstruct Box<T> {\n    v: T\n    fn map_all<U>(self, u: U) -> [U] { [u] }\n    fn make<U>(self) -> [U] { [] }\n}\nenum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}\nenum Opt2<T> {\n    S(T)\n    N\n}\nenum Wrap<T> { W(T) }\nenum E<T> {\n    A(T)\n    fn map<U>(self, u: U) -> [U] { [u] }\n}";

/// `line` on line 1, then `GENERIC` and `DECLS`.
pub(super) fn with_generics(line: &str) -> String {
    format!("{line}\n{GENERIC}\n{DECLS}")
}

/// The type arguments of the first call of `callee` in `src`'s `tir`, before `mono`, then the
/// call's type, each as a program writes it. `callee` names a function (`Box.map_all` for a
/// method), or a class or an enum, whose construction's arguments are its type's.
pub(super) fn call_types(src: &str, callee: &str) -> Vec<String> {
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
    checked("fn main() {}");
    let base = generic::MARKED.get();
    generic::MARKED.set(0);
    checked(&src);
    assert_eq!(generic::MARKED.get() - base, 0);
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
        clean("fn main() {}");
        let base = join::CANDIDATES.get();
        join::CANDIDATES.set(0);
        clean(&src);
        join::CANDIDATES.get() - base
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
        parts::PART_STEPS.set(0);
        clean(&src);
        parts::PART_STEPS.get()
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
        clean("fn main() {}");
        let base = generic::INSPECTED.get();
        generic::INSPECTED.set(0);
        clean(&src);
        generic::INSPECTED.get() - base
    };
    for (arg, ty, each) in [("b.make()", "[i64]", 1), ("{ let n = true; n }", "bool", 1)] {
        assert_eq!(inspected(64, arg, ty), 64 * each, "{arg}");
        assert_eq!(inspected(128, arg, ty), 128 * each, "{arg}");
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

/// The place of `needle` in `row`, which `places_main` put in `src`.
fn in_row(src: &str, row: &str, needle: &str) -> (usize, usize) {
    let start = src.rfind(row).expect("the program should hold the row");
    let inside = row.find(needle).expect("the row should hold the text");
    line_col(src, start + inside)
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

/// Parameters of array types whose elements are optional, and `main`.
const OPTIONAL_ELEMENTS: &str = "fn g1<T>(xs: [T?]) -> i64 { 0 }\nfn g3<T>(xs: [[T]]) -> i64 { 0 }\nfn g4<T>(xs: [[T?]]) -> i64 { 0 }\nfn g5<T>(xs: [T]) -> i64 { 0 }\nfn main() {}";

/// `body` in a function of `b: u8`, `x: i64` and `ys: [i64]`, on lines 2 on, then
/// `OPTIONAL_ELEMENTS`.
fn with_optional_elements(body: &str) -> String {
    format!("fn h(b: u8, x: i64, ys: [i64]) -> i64 {{\n    {body}\n}}\n{OPTIONAL_ELEMENTS}")
}

/// An array literal checked against a parameter with an unbound type parameter binds it from
/// the elements. Elements that need wrapping are wrapped.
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
    fn okr<E>(x: E) -> Result<E, string> { Ok(x) }\n\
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
            "fn h<U, V: Error>(a: U, b: Result<U, V>) {}\n",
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

/// An argument for a partly bound parameter (`b: Two<U, V>` once `a` binds `U`) checks against
/// the bound part with a hole for the rest. So a mistake is reported at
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
/// Each level takes the element context from above and the bound element type from below. No
/// level walks the type below it. The work grows with the depth, not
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

/// The declarations that the rows of
/// `a_waiting_call_should_wait_for_a_later_argument_that_binds_its_context` share. `mk2` and `mk`
/// leave `X` and `E` to their context. `g` takes a call and then the argument that binds its
/// parameter. `gr`, `gb` and `gv` take a call that binds some of its own parameters.
const WAIT_CALL_DECLS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
    struct Bx<A, B> {\n    a: A\n}\n\
    fn mk<E: Error>() -> Result<i64, E> { Ok(1) }\n\
    fn mks<E: Error>() -> Result<string, E> { Ok(\"s\") }\n\
    fn mk2<X>() -> Two<X, bool> { panic(\"e\") }\n\
    fn id<T>(x: T) -> T { x }\n\
    fn g<T>(_c: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gr<T: Error>(_c: Result<bool, T>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn gb<T>(_c: Bx<i64, T>, _d: Result<T, string>) -> i64 { 0 }\n\
    fn g3<T, U>(_c: Two<T, bool>, _e: Two<U, T>, _d: Result<U, string>) -> i64 { 0 }\n\
    enum Mb<T, U> { A(T) }\n\
    fn gv<U>(_c: Mb<i64, U>, _d: Result<U, string>) -> i64 { 0 }\n\
    fn g2<T>(_c: Two<T, bool>, _e: Two<T, bool>, _d: Result<T, string>) -> i64 { 0 }\n\
    interface I {\n    type Item\n}\n\
    struct W: I {\n    type Item = i64\n}\n\
    fn mkw<E: Error>() -> Result<W, E> { Ok(W()) }\n\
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
    fn mkt2<E: Error>() -> Result<Two<i64, i64>, E> { panic(\"e\") }\n\
    fn gla<T>(_c: [T], _d: Result<T, string>) -> i64 { 0 }\n\
    fn mkxx<X>() -> Two<Two<X, bool>, W> { panic(\"e\") }\n\
    interface Holds<Y> {\n    type Item\n}\n\
    struct H: Holds<string> {\n    type Item = i64\n}\n\
    fn mkh<E: Error>() -> Result<H, E> { Ok(H()) }\n\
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
    fn mkwv<E: Error>() -> Result<WV, E> { Ok(WV()) }\n\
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
        // `Ok(true)` leaves `E`; `mks()` binds `T`. A construction waits too.
        ("print(gr(Ok(true), mks()))", &[]),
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
        // Nothing binds `T`: both calls wait for it, and the sweep ends. Both `mk2()` calls leave
        // their own parameter open, and each reports `CannotInfer`.
        (
            "print(g(mk2(), mk2()))",
            &[(CannotInfer, "mk2()"), (CannotInfer, "mk2())")],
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
        // A call that is wrong for its parameter reports the mismatch, matching the `T?` twin:
        // `mk2()` wraps into `Result<T, string>` and binds `T` to its own return type.
        ("print(g(mk(), mk2()))", &[(Mismatch, "mk()")]),
    ]
};

/// A call argument that leaves a parameter to its context waits for the missing outer
/// parameter when a later argument binds it (#217). A call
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
/// smallest chain that shows the cost. Each is linear in its size. A sweep that retests every
/// waiting call after each binding, or files one parameter at a time, is not.
///
/// The first chain is `n` waiting calls, `a0` to `a{n-1}`, and a last argument that binds the
/// parameter of the last one. Place `i` has the type `Two<T{i+1}, T{i}>`, so it waits for
/// `T{i+1}`, which place `i+1` binds when it is checked. The last argument wakes the waiting calls
/// from the end to the start. Each call is tested once.
///
/// The second is one waiting call with `Tup<T0, ..., T{k-1}>`, where `X` sits under the last
/// parameter, and `k` later arguments bind one parameter each. The call waits for `T{k-1}` only,
/// so it is tested once. Waiting for the first unbound parameter and moving on at each binding
/// would build a size-`k` context `k` times.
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
             fn mk<E: Error>() -> Result<i64, E> {{ Ok(1) }}\n\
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
             fn mk<E: Error>() -> Result<i64, E> {{ Ok(1) }}\n\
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
    // double at each level. The walk keeps answers only after `MEMO_AFTER` visits, so depths up
    // to about 60 stay flat. A walk that adds n² visits would pass that line. The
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

/// Rows where a misfitting generic call gives E0050, or differs in count or position from its
/// concrete twin. Each text is true, and none of the programs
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
        // The callee result holds the chain over a context-bound parameter. The chain names no
        // unbound parameter, and the argument's parameter type names `T` there.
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
            "interface Has<U> { type Part }\n\
             struct A: Has<i64> { type Part = i64 }\n\
             extend A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), x, 999), b]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "openable_concrete_diff_item_reverse",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64> { type Part = i64 }\n\
             extend A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let x: i64 = 1\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), x, 999)]\n\
             }\n",
            vec![(Code::Mismatch, (9, 11))],
        ),
        (
            "openable_held_diff_item_forward",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64> { type Part = i64 }\n\
             extend A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), 1, 999), b]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_held_diff_item_reverse",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64> { type Part = i64 }\n\
             extend A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), 1, 999)]\n\
             }\n",
            vec![(Code::Mismatch, (8, 11))],
        ),
        (
            "openable_held_only_opt_forward",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _xs = [make(A(), 1, \"ok\"), b]\n\
             }\n",
            vec![(Code::Mismatch, (7, 11)), (Code::NotConform, (7, 17))],
        ),
        (
            "openable_held_only_opt_reverse",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64?> { type Part = string }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> { Box(v: u) }\n\
             fn main() {\n\
                 let b: Box<i64?> = Box(v: None)\n\
                 let _ys = [b, make(A(), 1, \"ok\")]\n\
             }\n",
            vec![(Code::Mismatch, (7, 11)), (Code::NotConform, (7, 20))],
        ),
        (
            "openable_late_assoc_forward",
            "interface Has<U> { type Part }\n\
             struct A: Has<i64?> { type Part = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, Two<i64, string>> { Two(a: true, b: Two(a: n, b: \"ok\")) } }\n\
             fn make<T: Has<U>, U, V, W>(_a: T, _u: U, w: W, _v: V, _t: Two<V, Two<W, T.Part>>?) -> Box<W> { Box(v: w) }\n\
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
            "interface Has<U> { type Part }\n\
             struct A: Has<i64?> { type Part = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             struct C { fn make(self, n: i64) -> Two<bool, Two<i64, string>> { Two(a: true, b: Two(a: n, b: \"ok\")) } }\n\
             fn make<T: Has<U>, U, V, W>(_a: T, _u: U, w: W, _v: V, _t: Two<V, Two<W, T.Part>>?) -> Box<W> { Box(v: w) }\n\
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
            "interface Has<U> { type Part }\n\
             struct A: Has<i64> { type Part = bool }\n\
             extend A: Has<i64?> { type Part = string }\n\
             struct Two<X, Y> { a: X; b: Y }\n\
             struct Box<U> { v: U }\n\
             fn make<T: Has<U>, U, V>(_a: T, u: U, _t: Two<V, T.Part>) -> Box<U> { Box(v: u) }\n\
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
            "interface Has<U> {{ type Part }}\n\
             struct A: Has<i64> {{ type Part = i64 }}\n\
             extend A: Has<i64?> {{ type Part = i64? }}\n\
             struct Box<U> {{ v: U }}\n\
             fn make<T: Has<U>, U>(_a: T, u: U, _item: T.Part) -> Box<U> {{ Box(v: u) }}\n\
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
            "interface Has {{ type Part }}\n\
             struct Wrap<T>: Has {{ v: T; type Part = T }}\n\
             struct Two<A, B> {{ a: A?; b: B? }}\n\
             type TwoItem<T> = Two<T, T.Part>\n\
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
        let bound = interface::Bound::plain(has, list, Span::new(0, 0));
        let applied = c.apply_bound(&bound, params);
        let expected = c.subst_args(list, params);
        assert_eq!(c.resolve_applied_args(&applied), expected);
        let defaulted = c
            .default_applied_bound(&applied)
            .expect("closed mixed projections should default to Some");
        assert_eq!(c.resolve_applied_args(&defaulted), expected);
        assert_eq!(c.bound_watch_or_closed(Type::I64, &applied), (Type::I64, 2));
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
        let bound = interface::Bound::plain(has, TypeArgs::intern(&[p0, p1, p2]), Span::new(0, 0));
        let applied = c.apply_bound(&bound, &[v0, v1, v2]);
        assert_eq!(
            c.resolve_applied_args(&applied),
            TypeArgs::intern(&[v0, v1, v2])
        );
        assert!(c.unify(v1, Type::I64));
        assert_eq!(
            c.resolve_applied_args(&applied),
            TypeArgs::intern(&[v0, Type::I64, v2])
        );
        assert!(c.unify(v0, Type::BOOL));
        assert_eq!(
            c.resolve_applied_args(&applied),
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
        parts::PART_STEPS.set(0);
        clean(&src);
        parts::PART_STEPS.get()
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
        parts::PART_STEPS.set(0);
        clean(&src);
        parts::PART_STEPS.get()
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
                    clauses: vec![tir::CondClause::Cond {
                        expr: cond,
                        cover: None,
                    }],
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
#[expect(
    clippy::too_many_lines,
    reason = "single table covering held-argument loop-break cases"
)]
fn held_generic_argument_with_loop_break_should_check_cleanly() {
    let boxed = "\
interface Boxed {
    type Item
}
struct IntBox: Boxed {
    type Item = i64
}
struct UnitBox: Boxed {
    type Item = unit
}
fn id<T>(x: T) -> T { x }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn put2<T: Boxed>(_b: T?, u: T.Item, _v: T.Item) -> T.Item { u }
fn get<T: Boxed>(_b: T?) -> T.Item { panic(\"x\") }
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn take_opt(_x: IntBox?) -> i64 { 0 }
fn nop() {}
struct Acc {
    _total: i64
    fn add<T: Boxed>(mut self, _b: T?, v: T.Item) -> T.Item {
        self._total += 1
        v
    }
}
struct Val {
    x: i64
    fn get(self) -> i64 { self.x }
}
";
    let with_boxed = |body: &str| format!("{boxed}fn main() {{\n{body}\n}}\n");
    for (row, body) in [
        (
            "primary #1057",
            "    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put(a, if true { break 1 } else { 2 })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "cross-loop through inner loop",
            "    let _ = IntBox()
    let a = None
    let r = outer: loop {
        loop {
            let _ = put(a, if true { break outer 1 } else { 2 })
            break
        }
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "cross-loop through inner while",
            "    let _ = IntBox()
    let a = None
    let flag = true
    let r = outer: loop {
        while flag {
            let _ = put(a, if true { break outer 1 } else { 2 })
        }
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "cross-loop through inner for",
            "    let _ = IntBox()
    let a = None
    let r = outer: loop {
        for _ in [1, 2] {
            let _ = put(a, if true { break outer 1 } else { 2 })
        }
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "cross-loop through while let",
            "    let _ = IntBox()
    let a = None
    let mut opt: i64? = Some(0)
    let r = outer: loop {
        while let Some(_) = opt {
            opt = None
            let _ = put(a, if true { break outer 1 } else { 2 })
        }
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside let else",
            "    let _ = IntBox()
    let a = None
    let opt: i64? = None
    let r = loop {
        let Some(_) = opt else {
            let _ = put(a, if true { break 1 } else { 2 })
            break 0
        }
        break 2
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside match arm",
            "    let _ = IntBox()
    let a = None
    let k = 0
    let r = loop {
        let _ = match k {
            0 => put(a, if true { break 1 } else { 2 })
            _ => 0
        }
        break 9
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "nested held args",
            "    let _ = IntBox()
    let a = None
    let b = None
    let r = loop {
        let _ = put(a, put(b, if true { break 1 } else { 2 }))
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "inner held arg settled into outer held arg before loop closes",
            "    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put(a, take_opt([wrap(if true { break 1 } else { 2 }), Some(IntBox())][0]))
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "rehold preserves held id across settle_held",
            "    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = if { let _ = put(a, if true { break 1 } else { 2 }); true } {
            Some(IntBox())
        } else {
            a
        }
    }
    print(r)",
        ),
        (
            "held arg inside BreakSlot::Value same-loop",
            "    let _ = IntBox()
    let a = None
    let r = loop {
        break put(a, if true { break 1 } else { 2 })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside inner BreakSlot::Value targeting outer",
            "    let _ = IntBox()
    let a = None
    let r = outer: loop {
        let x = loop {
            break put(a, if true { break outer 1 } else { 2 })
        }
        break x
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside outer BreakSlot::Value targeting inner",
            "    let _ = IntBox()
    let a = None
    let r = outer: loop {
        let x = loop {
            break outer put(a, if true { break 1 } else { 2 })
        }
        break x + 10
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside inner loop inside outer break",
            "    let _ = IntBox()
    let a = None
    let r = outer: loop {
        break outer (loop {
            let _ = put(a, if true { break 1 } else { 2 })
        })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg inside DeferredJoin member",
            "    let _ = IntBox()
    let a = None
    let b = None
    let r = loop {
        let _ = if false { get(a) } else { put(b, if true { break 1 } else { 2 }) }
        break 2
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "inner loop inside held arg inside outer loop",
            "    let _ = IntBox()
    let a = None
    let r = grand: loop {
        let _ = put(a, loop {
            if false { break 2 }
            break grand 1
        })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "two breaks targeting different loops in one held arg",
            "    let _ = IntBox()
    let a = None
    let c = false
    let d = true
    let r = outer: loop {
        let _ = loop {
            let _ = put(a, if c { break 1 } else if d { break outer 2 } else { 3 })
        }
        break 9
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "two held args in one call each holding a break",
            "    let _ = IntBox()
    let a = None
    let c = false
    let r = loop {
        let _ = put2(a, if c { break 1 } else { 2 }, if true { break 3 } else { 4 })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "break value is a held arg inside outer held arg",
            "    let _ = IntBox()
    let a = None
    let b = None
    let r = loop {
        let _ = put(a, if true { break put(b, 7) } else { 2 })
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "safe mut self call with Some receiver",
            "    let _ = IntBox()
    let a = None
    let mut acc: Acc? = Some(Acc(_total: 0))
    let r = loop {
        let _ = acc?.add(a, if true { break 5 } else { 2 })
        break 9
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "safe mut self call with None receiver",
            "    let _ = IntBox()
    let a = None
    let mut acc: Acc? = None
    let r = loop {
        let _ = acc?.add(a, if true { break 5 } else { 2 })
        break 9
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "loop-as-member if-else optional wrap",
            "    let _ = IntBox()
    let a = None
    let r = if true {
        loop {
            let _ = put(a, if true { break 1 } else { 2 })
        }
    } else {
        None
    }
    let _: IntBox? = a
    print(r ?? 0)",
        ),
        (
            "loop-as-member array optional wrap",
            "    let _ = IntBox()
    let a = None
    let xs = [loop {
        let _ = put(a, if true { break 1 } else { 2 })
    }, None]
    let _: IntBox? = a
    print(xs[0] ?? 0)",
        ),
        (
            "loop-as-member any Display boxing",
            "    let _ = IntBox()
    let a = None
    let r: any Display = if true {
        loop {
            let _ = put(a, if true { break 1 } else { 2 })
        }
    } else {
        \"x\"
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "direct u8 required annotation on stashed-break loop",
            "    let _ = IntBox()
    let a = None
    let r: u8 = loop {
        let _ = put(a, if true { break 1 } else { 2 })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "bare break in body and valued unit break in held arg",
            "    let _ = UnitBox()
    let a = None
    loop {
        if false { break }
        let _ = put(a, if true { break nop() } else { nop() })
    }
    let _: UnitBox? = a",
        ),
        (
            "pre-checked block statement break in held arg",
            "    let _ = IntBox()
    let a = None
    let c = true
    let r = loop {
        let _ = put(a, {
            if c { break 1 }
            2
        })
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "pre-checked method receiver break in held arg",
            "    let _ = IntBox()
    let a = None
    let c = true
    let r = loop {
        let _ = put(a, (if c { break 1 } else { Val(x: 2) }).get())
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "pre-checked if-let scrutinee break in held arg",
            "    let _ = IntBox()
    let a = None
    let c = true
    let opt: i64? = Some(2)
    let r = loop {
        let _ = put(a, if let Some(x) = (if c { break 1 } else { opt }) { x } else { 3 })
        break 0
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "nested pre-checked block breaks to same loop",
            "    let _ = IntBox()
    let a = None
    let b = None
    let c = true
    let r = loop {
        let _ = put(a, {
            if c { break 1 }
            let _ = put(b, {
                if c { break 2 }
                3
            })
            4
        })
        break 0
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "nested pre-checked kept forwarding to same loop",
            "    let _ = IntBox()
    let a = None
    let b = None
    let c = true
    let r = loop {
        let _ = put(a, {
            if c { break 1 }
            let _ = put(b, id({
                if c { break 2 }
                3
            }))
            4
        })
        break 0
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "nested pre-checked if-let scrutinee breaks to same loop",
            "    let _ = IntBox()
    let a = None
    let b = None
    let c = true
    let opt: i64? = Some(2)
    let r = loop {
        let _ = put(a, {
            if c { break 1 }
            let _ = put(b, if let Some(x) = (if c { break 2 } else { opt }) { x } else { 3 })
            4
        })
        break 0
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "nested pre-checked receiver breaks to same loop",
            "    let _ = IntBox()
    let a = None
    let b = None
    let c = true
    let r = loop {
        let _ = put(a, {
            if c { break 1 }
            let _ = put(b, (if c { break 2 } else { Val(x: 3) }).get())
            4
        })
        break 0
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "nested pre-checked cross-loop breaks to same outer loop",
            "    let _ = IntBox()
    let a = None
    let b = None
    let c = true
    let r = outer: loop {
        loop {
            let _ = put(a, {
                if c { break outer 1 }
                let _ = put(b, {
                    if c { break outer 2 }
                    3
                })
                4
            })
            break
        }
        break 0
    }
    let _: IntBox? = a
    let _: IntBox? = b
    print(r)",
        ),
        (
            "nested kept forwarding inside settled inner wrap",
            "    let _ = IntBox()
    let a = None
    let t = true
    let r = loop {
        let _ = put(a, {
            let _ = [wrap({
                if t { break 1 }
                2
            }), Some(IntBox())]
            3
        })
    }
    let _: IntBox? = a
    print(r)",
        ),
    ] {
        clean_row(row, &with_boxed(body));
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering stashed-break loop top conversions in TIR"
)]
fn stashed_break_loop_as_member_should_convert_at_loop_top_in_tir() {
    let boxed = "\
interface Boxed {
    type Item
}
struct IntBox: Boxed {
    type Item = i64
}
struct UnitBox: Boxed {
    type Item = unit
}
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn nop() {}
";
    for (row, src, needle) in [
        (
            "if-else optional wrap",
            format!(
                "{boxed}fn main() {{
    let _ = IntBox()
    let a = None
    let r = if true {{
        loop {{
            let _ = put(a, if true {{ break 1 }} else {{ 2 }})
        }}
    }} else {{
        None
    }}
    let _: IntBox? = a
    print(r ?? 0)
}}\n"
            ),
            "(wrap (loop ",
        ),
        (
            "array optional wrap",
            format!(
                "{boxed}fn main() {{
    let _ = IntBox()
    let a = None
    let xs = [loop {{
        let _ = put(a, if true {{ break 1 }} else {{ 2 }})
    }}, None]
    let _: IntBox? = a
    print(xs[0] ?? 0)
}}\n"
            ),
            "(wrap (loop ",
        ),
        (
            "any Display boxing",
            format!(
                "{boxed}fn main() {{
    let _ = IntBox()
    let a = None
    let r: any Display = if true {{
        loop {{
            let _ = put(a, if true {{ break 1 }} else {{ 2 }})
        }}
    }} else {{
        \"x\"
    }}
    let _: IntBox? = a
    print(r)
}}\n"
            ),
            "(to-any (loop ",
        ),
        (
            "bare-only unit optional wrap",
            format!(
                "{boxed}fn main() {{
    let _ = UnitBox()
    let a = None
    let r = if true {{
        loop {{
            let _ = put(a, if true {{ break }} else {{ nop() }})
        }}
    }} else {{
        None
    }}
    let _: UnitBox? = a
    if let Some(_) = r {{ print(\"some\") }}
}}\n"
            ),
            "(wrap (loop ",
        ),
        (
            "BreakSlot::Value sibling optional wrap",
            "\
fn main() {
    let r = outer: loop {
        let v = if true {
            loop {
                break outer (if true { break 1 } else { 2 })
            }
        } else {
            None
        }
        break v ?? 9
    }
    print(r)
}
"
            .to_owned(),
            "(wrap (loop ",
        ),
    ] {
        let tir = lowered(&src);
        assert!(
            tir.contains(needle),
            "row `{row}`: expected `{needle}` in TIR:\n{tir}"
        );
    }
}

#[test]
fn held_generic_argument_bare_break_should_normalize_to_unit_in_tir() {
    let boxed = "\
interface Boxed {
    type Item
}
struct UnitBox: Boxed {
    type Item = unit
}
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn nop() {}
";
    for (row, body, needle) in [
        (
            "same-loop bare break in held arg",
            "    let _ = UnitBox()
    let a = None
    loop {
        let _ = put(a, if true { break } else { nop() })
        if false { break nop() }
    }
    let _: UnitBox? = a",
            "(break ())",
        ),
        (
            "cross-loop bare break outer in held arg",
            "    let _ = UnitBox()
    let a = None
    outer: loop {
        loop {
            let _ = put(a, if true { break outer } else { nop() })
            break
        }
        if false { break nop() }
    }
    let _: UnitBox? = a",
            "(break ^1 ())",
        ),
    ] {
        let src = format!("{boxed}fn main() {{\n{body}\n}}\n");
        let tir = lowered(&src);
        assert!(
            tir.contains(needle),
            "row `{row}`: expected `{needle}` in TIR:\n{tir}"
        );
    }
}

#[test]
fn held_generic_argument_with_loop_break_controls_should_stay_clean() {
    let boxed = "\
interface Boxed {
    type Item
}
struct IntBox: Boxed {
    type Item = i64
}
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn small() -> u8 { 7 }
";
    for (row, body) in [
        (
            "loop inside held arg with no outer loop, unchanged",
            "    let _ = IntBox()
    let a = None
    let r = put(a, loop { break 7 })
    let _: IntBox? = a
    print(r)",
        ),
        (
            "held arg settled inside join before loop closes, unchanged",
            "    let r = loop {
        let _ = [wrap(if true { break 1 } else { 2 }), Some(IntBox())]
        break 3
    }
    print(r)",
        ),
        (
            "continue inside held arg, unchanged",
            "    let _ = IntBox()
    let a = None
    let mut n = 0
    let r = loop {
        n += 1
        if n == 2 { break 7 }
        let _ = put(a, if n == 1 { continue } else { 2 })
    }
    let _: IntBox? = a
    print(r)",
        ),
        (
            "continue inside held arg does not mark loop stashed, unchanged",
            "    let _ = IntBox()
    let a = None
    let mut first = true
    let xs = [loop {
        let _ = put(a, if first { first = false; continue } else { 2 })
        break 1
    }, small()]
    let _: IntBox? = a
    print(xs.len())",
        ),
    ] {
        clean_row(row, &format!("{boxed}fn main() {{\n{body}\n}}\n"));
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering dropped and failed held-argument break errors"
)]
fn dropped_or_failed_held_argument_with_loop_break_should_report_errors_without_panicking() {
    for (row, src, expected) in [
        (
            "dropped held arg NotBoxed",
            "\
interface Boxed { type Item }
struct NotBoxed {}
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn main() {
    let r = loop {
        let _ = [wrap(if true { break 1 } else { 2 }), Some(NotBoxed())]
        break 3
    }
    print(r)
}
",
            &[(Code::NotConform, (6, 18))][..],
        ),
        (
            "dropped held arg open int",
            "\
interface Boxed { type Item }
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn main() {
    let r = loop {
        let _ = [wrap(if true { break 1 } else { 2 }), 99]
        break 3
    }
    print(r)
}
",
            &[(Code::NotConform, (5, 18))][..],
        ),
        (
            "failed join_held_member in settle_held",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn main() {
    let r = loop {
        let _ = [wrap(if true { break 1 } else { \"wrong\" }), Some(IntBox())]
        break 3
    }
    print(r)
}
",
            &[(Code::Mismatch, (6, 23))][..],
        ),
        (
            "failed join_held_member in settle_one_held_final",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn main() {
    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put(a, if true { break 1 } else { \"wrong\" })
    }
    let _: IntBox? = a
    print(r)
}
",
            &[(Code::Mismatch, (8, 24))][..],
        ),
        (
            "unsettled open local",
            "\
interface Boxed { type Item }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn main() {
    let a = None
    let r = loop {
        let _ = put(a, if true { break 1 } else { 2 })
    }
    print(r)
}
",
            &[(Code::CannotInfer, (4, 13))][..],
        ),
        (
            "failed held value settled unknown_var",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn wrap<T: Boxed>(_v: T.Item) -> T? { None }
fn main() {
    let r = loop {
        let _ = [wrap({ if true { break 1 }; unknown_var }), Some(IntBox())]
        break 3
    }
    print(r)
}
",
            &[(Code::BindingNotFound, (6, 46))][..],
        ),
        (
            "failed held value open unknown_var",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn main() {
    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put(a, { if true { break 1 }; unknown_var })
    }
    let _: IntBox? = a
    print(r)
}
",
            &[(Code::BindingNotFound, (8, 47))][..],
        ),
        (
            "array u8 mismatch on stashed-break member loop",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn u8_val() -> u8 { 1 }
fn main() {
    let _ = IntBox()
    let a = None
    let xs = [loop {
        let _ = put(a, if true { break 256 } else { 2 })
    }, u8_val()]
    let _: IntBox? = a
    print(xs.len())
}
",
            &[(Code::Mismatch, (8, 14))][..],
        ),
        (
            "array u8 mismatch on stashed-break member loop with break 1",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn small() -> u8 { 7 }
fn main() {
    let _ = IntBox()
    let a = None
    let xs = [loop {
        let _ = put(a, if true { break 1 } else { 2 })
    }, small()]
    let _: IntBox? = a
    print(xs.len())
}
",
            &[(Code::Mismatch, (8, 14))][..],
        ),
        (
            "deferred E0030 cycle drops held arg with break",
            "\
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
fn put_i<T: I>(_v: T.A) -> T? { None }
fn f(t: bool, x: W<Leaf>?) {
    let r = loop {
        let _ = [put_i(if t { break 1 } else { 2 }), x]
        break 3
    }
    print(r)
}
fn main() {}
",
            &[(Code::UnknownType, (11, 14))][..],
        ),
        (
            "deferred E0030 step limit drops held arg with break",
            "\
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
fn put_b<T: Base>(_v: T.B) -> T? { None }
fn f(t: bool, x: W<Outer<Seed>>?) {
    let r = loop {
        let _ = [put_b(if t { break 1 } else { 2 }), x]
        break 3
    }
    print(r)
}
fn main() {}
",
            &[(Code::UnknownType, (14, 14))][..],
        ),
    ] {
        codes_row(row, src, expected);
    }
}

#[test]
fn held_generic_argument_with_loop_break_error_controls_should_stay_unchanged() {
    for (row, src, expected) in [
        (
            "failed call drops held arg, unchanged",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put3<T: Boxed>(_b: T?, v: T.Item, _n: i64) -> T.Item { v }
fn main() {
    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put3(a, if true { break 1 } else { 2 }, \"wrong\")
    }
    let _: IntBox? = a
    print(r)
}
",
            &[(Code::Mismatch, (8, 57))][..],
        ),
        (
            "bare break in held arg and valued i64 break, unchanged",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn main() {
    let _ = IntBox()
    let a = None
    let r = loop {
        let _ = put(a, if true { break } else { 2 })
        break 3
    }
    let _: IntBox? = a
    print(r)
}
",
            &[(Code::NoValue, (8, 34))][..],
        ),
        // Guards `frame.expected == Expectation::Member` so `Required` keeps typing `break`s.
        (
            "direct u8 overflow on stashed-break loop, unchanged",
            "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
fn main() {
    let _ = IntBox()
    let a = None
    let r: u8 = loop {
        let _ = put(a, if true { break 256 } else { 2 })
    }
    let _: IntBox? = a
    print(r)
}
",
            &[(Code::IntegerDoesNotFit, (8, 40))][..],
        ),
    ] {
        codes_row(row, src, expected);
    }
}

#[test]
fn held_generic_argument_loop_break_restore_should_scale_linearly() {
    use std::fmt::Write as _;

    let header = "\
interface Boxed { type Item }
struct IntBox: Boxed { type Item = i64 }
fn put<T: Boxed>(_b: T?, v: T.Item) -> T.Item { v }
";
    let measure = |src: String| {
        VALUE_STEPS.set(0);
        clean(&src);
        VALUE_STEPS.get()
    };

    // Shape 1: base 16 (8x smallest quadratic size 2; 16n = 256 is 128x).
    assert_near_linear_for_at("unrelated held args before sequential loops: ", 16, |n| {
        let mut src = format!("{header}fn main() {{\n    let _ = IntBox()\n    let a = None\n");
        for _ in 0..n {
            src.push_str("    let _ = put(a, 0)\n");
        }
        for _ in 0..n {
            src.push_str("    let _ = loop { let _ = put(a, if true { break 1 } else { 2 }) }\n");
        }
        src.push_str("    let _: IntBox? = a\n}\n");
        measure(src)
    });

    // Shape 2: base 8 (4x smallest quadratic size 2; 16n = 128 fits well under 1 s).
    assert_near_linear_for_at("nested held args wrapping one break: ", 8, |n| {
        let mut src = format!(
            "{header}fn main() {{\n    let _ = IntBox()\n    let a = None\n    let r = loop {{\n        let _ = "
        );
        for _ in 0..n {
            src.push_str("put(a, ");
        }
        src.push_str("if true { break 1 } else { 2 }");
        for _ in 0..n {
            src.push(')');
        }
        src.push_str("\n    }\n    let _: IntBox? = a\n    print(r)\n}\n");
        measure(src)
    });

    // Shape 3: base 16 (8x smallest quadratic size 2; 16n = 256 is 128x).
    assert_near_linear_for_at("many held args with breaks in one loop: ", 16, |n| {
        let mut src = format!(
            "{header}fn main() {{\n    let _ = IntBox()\n    let a = None\n    let c = false\n    let r = loop {{\n"
        );
        for _ in 0..n {
            src.push_str("        let _ = put(a, if c { break 1 } else { 2 })\n");
        }
        src.push_str("        break 0\n    }\n    let _: IntBox? = a\n    print(r)\n}\n");
        measure(src)
    });

    // Shape 4: base 16 (8x smallest quadratic size 2; 16n = 256 is 128x).
    assert_near_linear_for_at("many breaks in one held arg: ", 16, |n| {
        let mut src = format!(
            "{header}fn main() {{\n    let _ = IntBox()\n    let a = None\n    let c = false\n    let r = loop {{\n        let _ = put(a, {{\n"
        );
        for i in 0..n {
            let _ = writeln!(src, "            if c {{ break {i} }}");
        }
        src.push_str("            2\n        })\n        break 0\n    }\n    let _: IntBox? = a\n    print(r)\n}\n");
        measure(src)
    });
}

#[test]
fn each_loop_break_expr_mut_should_fit_small_stack() {
    use super::super::parts::each_loop_break_expr_mut;
    use crate::source::Span;

    // 300 nested `If` and `ArrayLit` frames overflow a 64 KiB thread stack without `ensure_stack`
    // in `each_loop_break_expr_mut`.
    const DEPTH: usize = 300;
    let break_span = Span::new(10, 20);
    let mut root = tir::Expr::new(
        tir::ExprKind::Break {
            depth: 0,
            value: Some(Box::new(tir::Expr::new(
                tir::ExprKind::None,
                Type::NEVER,
                break_span,
            ))),
        },
        Type::NEVER,
        break_span,
    );
    for i in 0..DEPTH {
        let span = Span::new(100 + i * 2, 101 + i * 2);
        if i % 2 == 0 {
            let cond = Box::new(tir::Expr::new(tir::ExprKind::Bool(true), Type::BOOL, span));
            let else_val = Box::new(tir::Expr::new(tir::ExprKind::Int(0), Type::I64, span));
            root = tir::Expr::new(
                tir::ExprKind::If {
                    clauses: vec![tir::CondClause::Cond {
                        expr: *cond,
                        cover: None,
                    }],
                    then_block: tir::Block {
                        stmts: Vec::new(),
                        value: Some(Box::new(root)),
                        ty: Type::I64,
                    },
                    else_block: Some(Box::new(tir::Block {
                        stmts: Vec::new(),
                        value: Some(else_val),
                        ty: Type::I64,
                    })),
                    cover: None,
                },
                Type::I64,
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
            let val = tir::Expr::new(tir::ExprKind::Int(42), Type::I64, break_span);
            let mut restored = Some(val);
            each_loop_break_expr_mut(
                &mut root,
                0,
                false,
                &mut |e, depth, _| {
                    if let tir::ExprKind::Break {
                        depth: target,
                        value: Some(placeholder),
                    } = &mut e.kind
                        && *target == depth
                        && matches!(placeholder.kind, tir::ExprKind::None)
                    {
                        **placeholder = restored
                            .take()
                            .expect("the single break placeholder should be visited once");
                    }
                },
                &mut |_, _| {},
                &mut || {},
            );
            assert!(restored.is_none());
            root
        })
        .expect("small-stack test thread should spawn");
    let mut tree = handle
        .join()
        .expect("deeply nested break restore should not overflow 64 KiB");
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
            tir::ExprKind::Break {
                value: Some(val), ..
            } => {
                assert!(matches!(val.kind, tir::ExprKind::Int(42)));
                break;
            }
            other => panic!("leaf should be `Break(Int(42))`, found {other:?}"),
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers deferred compare, equal, and assert operator edge paths"
)]
fn deferred_operator_compare_equal_and_assert_should_cover_edge_cases() {
    // Two-hop deferred associated type re-watch in `<` and `==`.
    let two_hop = "\
interface Inner { type Val; fn val(self) -> Self.Val }
interface Outer { type Next; fn next(self) -> Self.Next }
struct I<T> { v: T }
struct O<T, U> { a: T; b: U }
extend I<i64>: Inner { type Val = string; fn val(self) -> string { \"x\" } }
extend I<u8>: Inner { type Val = i64; fn val(self) -> i64 { 1 } }
extend<U: Inner> O<i64, U>: Outer { type Next = string; fn next(self) -> string { \"y\" } }
extend<U: Inner> O<u8, U>: Outer { type Next = U.Val; fn next(self) -> U.Val { self.b.val() } }
fn out<S: Outer>(s: S) -> S.Next { s.next() }
fn main() {
    let k1 = 1
    let k2 = 2
    let _a = out(O(a: k1, b: I(v: k2))) < 3
    let _b = out(O(a: k1, b: I(v: k2))) == 3
    let _: u8 = k1
    let _: u8 = k2
}
";
    let (prog, ds) = checked(two_hop);
    assert!(prog.is_some(), "two_hop: {ds:?}");
    assert!(errors(two_hop, &ds).is_empty(), "two_hop: {ds:?}");

    // Common fixture for deferred compare/equal/assert edge cases.
    let header = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Box<T> { v: T }
struct Tag { n: i64 }
extend Tag: Eq { fn eq(self, other: Tag) -> bool { self.n == other.n } }
struct Plain { n: i64 }
fn inc(x: i64) -> i64 { x + 1 }
fn flip(b: bool) -> bool { !b }
extend Box<u8>: Source { type Item = unit; fn get(self) -> unit {} }
extend Box<u16>: Source { type Item = bool?; fn get(self) -> bool? { None } }
extend Box<u32>: Source { type Item = char; fn get(self) -> char { 'a' } }
extend Box<i32>: Source { type Item = (i64) -> i64; fn get(self) -> (i64) -> i64 { inc } }
extend Box<i64>: Source { type Item = i64; fn get(self) -> i64 { 1 } }
extend Box<i8>: Source { type Item = Tag; fn get(self) -> Tag { Tag(n: 1) } }
extend Box<i16>: Source { type Item = Plain; fn get(self) -> Plain { Plain(n: 1) } }
extend Box<u64>: Source { type Item = f64; fn get(self) -> f64 { 1.0 } }
fn get<S: Source>(s: S) -> S.Item { s.get() }
";
    let valid_cases = [
        (
            "deferred unit == unit",
            "fn main() { let k = 1; let _ = get(Box(v: k)) == {}; let _: u8 = k }\n",
        ),
        (
            "deferred char == char",
            "fn main() { let k = 1; let _ = get(Box(v: k)) == 'a'; let _: u32 = k }\n",
        ),
        (
            "deferred custom Eq !=",
            "fn main() { let k = 1; let _ = get(Box(v: k)) != get(Box(v: k)); let _: i8 = k }\n",
        ),
        (
            "wrapped deferred compare and equal",
            "fn main() { let k = 1; let _a: bool? = get(Box(v: k)) < 2; let _b: bool? = get(Box(v: k)) == 2; let _: i64 = k }\n",
        ),
        (
            "deferred non-NaN float field",
            "fn main() { let k = 1; let _ = get(Box(v: k)) == f64.infinity; let _: u64 = k }\n",
        ),
        (
            "generic abstract T.Item deferred compare, equal, and assert",
            "fn f<T: Source>(x: T) where T.Item: Ord & Eq {\n}\nfn main() {}\n",
        ),
    ];
    for (row, body) in valid_cases {
        if row.starts_with("generic abstract") {
            continue;
        }
        let src = format!("{header}{body}");
        let (prog, ds) = checked(&src);
        assert!(prog.is_some(), "row `{row}`: {ds:?}");
        assert!(errors(&src, &ds).is_empty(), "row `{row}`: {ds:?}");
    }

    // Generic abstract T.Item deferred compare, equal, and assert.
    let abstract_src = "\
interface Source {
    type Item: Ord & Eq
    fn get(self) -> Self.Item
}
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn f<T: Source>(x: T) {
    let mut xs = []
    xs.push(x)
    let _a = get(xs[0]) < get(xs[0])
    let _b = get(xs[0]) == get(xs[0])
    assert(get(xs[0]) < get(xs[0]))
    let _c = if true { get(xs[0]) } else { get(xs[0]) }
}
fn main() {}
";
    let (prog, ds) = checked(abstract_src);
    assert!(prog.is_some(), "abstract_src: {ds:?}");
    assert!(errors(abstract_src, &ds).is_empty(), "abstract_src: {ds:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "deferred unit < int",
            "fn main() { let k = 1; let _ = get(Box(v: k)) < 1; let _: u8 = k }\n",
            &[Code::NoValue],
        ),
        (
            "deferred bool? < bool?",
            "fn main() { let k = 1; let _ = get(Box(v: k)) < get(Box(v: k)); let _: u16 = k }\n",
            &[Code::NoOperator],
        ),
        (
            "deferred i64 < T and fn < fn",
            "fn f<T>(x: T, g: (i64) -> i64, h: (T) -> i64) { let k = 1; let _ = get(Box(v: k)) < x; let _: i64 = k; let k2 = 1; let _ = get(Box(v: k2)) < h; let _: i32 = k2; let _ = g < h }\nfn main() {}\n",
            &[
                Code::CannotCompare,
                Code::CannotCompare,
                Code::CannotCompare,
            ],
        ),
        (
            "deferred 1 == char",
            "fn main() { let k = 1; let _ = 1 == get(Box(v: k)); let _: u32 = k }\n",
            &[Code::Mismatch],
        ),
        (
            "deferred i64 == string?",
            "fn main() { let k = 1; let s: string? = \"a\"; let _ = get(Box(v: k)) == s; let _: i64 = k }\n",
            &[Code::CannotCompare],
        ),
        (
            "deferred same and different function values in ==",
            "fn main() { let k = 1; let _ = get(Box(v: k)) == get(Box(v: k)); let _ = get(Box(v: k)) == flip; let _: i32 = k }\n",
            &[Code::CannotCompare, Code::CannotCompare],
        ),
        (
            "deferred assert mismatches",
            "fn main() { let k = 1; assert(get(Box(v: k)) < \"z\"); assert(get(Box(v: k)) == \"z\"); let _: i64 = k }\n",
            &[Code::Mismatch, Code::CannotCompare],
        ),
        (
            "deferred assert missing Ord and Eq",
            "fn main() { let k = 1; assert(get(Box(v: k)) < get(Box(v: k))); assert(get(Box(v: k)) == get(Box(v: k))); let _: i16 = k }\n",
            &[Code::NoOperator],
        ),
        (
            "deferred assert open uninferred",
            "fn mk<T>() -> T { panic(\"x\") }\nfn main() { let b = mk(); assert(get(b) < get(b)) }\n",
            &[Code::CannotInfer],
        ),
        (
            "typed poisoned beside deferred open assoc",
            "fn main() { let k = 1; let _ = (true < false) < get(Box(v: k)); let _ = (true < false) == get(Box(v: k)); let _ = get(Box(v: k)) == (true < false); let _: i64 = k }\n",
            &[Code::NoOperator, Code::NoOperator, Code::NoOperator],
        ),
        (
            "non-deferred assert integer overflow and broken Ord",
            "struct BadOrd { n: i64 }\nextend BadOrd: Ord {}\nfn main() { let a: [u8] = [1]; assert([300] < a); assert(BadOrd(n: 1) < BadOrd(n: 2)) }\n",
            &[Code::ConformanceBody, Code::IntegerDoesNotFit],
        ),
    ];
    for &(row, body, want) in err_cases {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers function-type assoc inference, defaulting, FinalKahn, known_context, and mut/bound edge paths"
)]
fn generic_and_infer_edge_paths_should_check_or_report_expected_codes() {
    let valid_cases = [
        (
            "function-type open assoc in single value and if/else leaves",
            "\
interface Has { type Item }
struct A {}
struct B {}
extend A: Has { type Item = i64 }
extend B: Has { type Item = i64 }
fn get_fn<T: Has>(_x: T?) -> ((T.Item) -> T.Item)? { None }
fn take_fn<T: Has>(_a: T?, _f: ((T.Item) -> T.Item)?) {}
fn f_ok(x: i64) -> i64 { x }
fn main() {
    let a = None
    take_fn(a, get_fn(a))
    take_fn(a, if true { get_fn(a) } else { f_ok })
    let _k: B? = a
}
",
        ),
        (
            "defaulting conformance on function types and repeated param",
            "\
interface FnHas { type Out }
struct FnWrap<T> { f: T }
struct Same<A, B> { a: A; b: B }
extend FnWrap<(i64) -> i64>: FnHas { type Out = bool }
extend<T> Same<T, T>: FnHas { type Out = i64 }
fn id_i(x: i64) -> i64 { x }
fn mk_open<T>() -> (T) -> T { panic(\"x\") }
fn use_fn_out<T: FnHas>(_x: T) -> T.Out { panic(\"x\") }
fn main() {
    let f = mk_open()
    let _r = use_fn_out(FnWrap(f: f))
    let _u = use_fn_out(Same(a: f, b: id_i))
    let _g: (i64) -> i64 = f
}
",
        ),
        (
            "nested open assoc and open var in both base and interface arg",
            "\
interface Inner { type Out }
interface Outer { type Inner: Inner }
interface Map<U> { type Res }
struct I {}
struct S {}
extend I: Inner { type Out = i64 }
extend S: Outer { type Inner = I }
extend S: Map<i64> { type Res = bool }
struct Pair<X, Y> { a: X; b: Y }
fn get_nested<T: Outer>(_x: T?) -> T.Inner.Out? { None }
fn get_map<T: Map<U>, U>(_x: T?, _u: U?) -> T.Res? { None }
fn main() {
    let s = None
    let u = None
    let _n = get_nested(s)
    let _m = get_map(s, u)
    let _d = Pair(a: get_nested(s), b: get_nested(s))
    let _s: S? = s
    let _u: i64? = u
}
",
        ),
        (
            "param-rooted symbolic assoc with open int interface arg",
            "\
interface Idx<K> { type Val }
fn g<T: Idx<K>, K>(_x: T, _k: K) -> T.Val { panic(\"x\") }
fn h<T: Idx<i64>>(x: T) {
    let _v = g(x, 1)
}
fn main() {}
",
        ),
        (
            "diverging match under assoc place and shared WalkMemo",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
struct Pair<X, Y> { a: X; b: Y }
fn take_arr<T: Has>(_a: T, _xs: [T.Item]) {}
fn shared<T, U>(_p: Pair<[U], [U]>, x: T) -> T { x }
fn f() {
    take_arr(A(), match true {
        true => return
        false => [1]
    })
}
fn main() {
    f()
    let _b = shared(Pair(a: [1], b: [2]), 3)
}
",
        ),
        (
            "mut_against_context open int write and deferred assoc mut_final",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
fn swap_out<T>(mut x: T) -> T { x = x; x }
fn write_assoc<T: Has>(_a: T?, mut x: T.Item) -> T.Item { x = x; x }
fn main() {
    let mut n = 1
    let _b: u8 = swap_out(mut n)
    let a = None
    let mut v = 1
    let _r = write_assoc(a, mut v)
    let _k: A? = a
}
",
        ),
        (
            "waiting generic method call with no ambiguous methods and diverging forget_open",
            "\
struct Maker {}
extend Maker { fn mk<T>(self) -> T { panic(\"x\") } }
struct Pair<A, B> { a: A; b: B }
fn id<T>(x: T) -> T { x }
fn take_pair<A, B>(_p: Pair<A, B>) {}
fn f(c: bool) {
    let _x: i64 = id(Maker().mk())
    take_pair(Pair(
        a: if c { return } else { id(1) },
        b: match c {
            true => return
            false => id(2)
        }
    ))
}
fn main() { f(false) }
",
        ),
    ];
    for (row, src) in valid_cases {
        let (prog, ds) = checked(src);
        assert!(prog.is_some(), "valid row `{row}`: {ds:?}");
        assert!(errors(src, &ds).is_empty(), "valid row `{row}`: {ds:?}");
    }

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "function-type assoc arity and mode mismatches",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
fn get_fn<T: Has>(_x: T?) -> ((T.Item) -> T.Item)? { None }
fn take_fn<T: Has>(_a: T?, _f: ((T.Item) -> T.Item)?) {}
fn f_two(x: i64, y: i64) -> i64 { x + y }
fn f_mut(mut x: i64) -> i64 { x = x; x }
fn main() {
    let a = None
    take_fn(a, if true { get_fn(a) } else { f_two })
    take_fn(a, if true { get_fn(a) } else { f_mut })
    let _k: A? = a
}
",
            &[Code::Mismatch, Code::Mismatch],
        ),
        (
            "open function local LiveAnyDag and flush_pending_owners",
            "fn mk<T>() -> (T) -> T { panic(\"x\") }\nfn main() { let f = mk(); let _g = f }\n",
            &[Code::CannotInfer],
        ),
        (
            "mixed Array and Assoc branch under assoc place",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
fn get_item<T: Has>(_x: T?) -> T.Item { panic(\"x\") }
fn take_arr<T: Has>(_a: T, _xs: [T.Item]) {}
fn main() {
    let a = None
    take_arr(A(), if true { [1] } else { get_item(a) })
    let _k: A? = a
}
",
            &[Code::Mismatch],
        ),
        (
            "report_left_waiting MoveOnlyNeedsCopy on defaulted open Int",
            "\
struct MoveBox<T>: NoCopy { v: T }
fn need_copy<T>(_x: T) {}
fn main() {
    let b = MoveBox(v: 1)
    need_copy(move b)
}
",
            &[Code::MoveOnlyNeedsCopy],
        ),
        (
            "FinalKahn FallbackId::Check for open TiedArg and MutArg",
            "\
interface Has { type Item }
struct Wrap<X, Y> { a: X; b: Y }
fn take<T: Has, V>(_x: T?, _w: Wrap<V, T.Item>) {}
fn take_mut<T: Has>(_x: T?, mut _y: T.Item) {}
fn main() {
    let t = None
    take(t, Wrap(a: 1, b: \"x\"))
    let u = None
    let mut y = 1
    take_mut(u, mut y)
}
",
            &[Code::CannotInfer, Code::CannotInfer],
        ),
        (
            "ghost type param not in params or ret",
            "fn ghost<T>() -> i64 { 0 }\nfn main() { let _ = ghost() }\n",
            &[Code::CannotInfer],
        ),
        (
            "known_context safe_call and late_argument with open want",
            "\
struct Two<A, B> { a: A; b: B }
struct Box { n: i64 }
extend Box { fn make<T>(self) -> T { panic(\"x\") } }
fn mk_str<T>() -> Two<T, string> { panic(\"x\") }
fn take_bool<U>(_x: Two<U, bool>) {}
fn main() {
    let b: Box? = None
    take_bool(b?.make())
    take_bool(mk_str())
}
",
            &[Code::Mismatch, Code::Mismatch],
        ),
        (
            "bound_obligations early waiting and rejected copy param",
            "\
interface Conv<U> { fn conv(self) -> U }
interface Show { fn show(self) -> string }
struct NoShow {}
struct Mover: NoCopy {}
fn cross<T: Conv<U>, U: Show>(_a: T, _b: U) {}
fn need_copy_and_bound<T: Show, U>(_a: T, _b: U) {}
fn main() {
    cross(1, NoShow())
    let _m = Mover()
    need_copy_and_bound(NoShow(), None)
}
",
            &[Code::NotConform, Code::NotConform],
        ),
        (
            "mut_against_context mismatch",
            "fn swap_out<T>(mut x: T) -> T { x = x; x }\nfn main() { let mut s = 1; let _bad: string = swap_out(mut s) }\n",
            &[Code::MutArgumentType],
        ),
        (
            "ambiguous bound methods returning same type",
            "\
interface A { fn f(self) -> i64 }
interface B { fn f(self) -> i64 }
fn call<T: A & B>(x: T) -> i64 { x.f() }
fn main() {}
",
            &[Code::Ambiguous],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "err row `{row}`: {ds:?}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers remaining generic.rs and infer/checker.rs clusters"
)]
fn generic_fn_types_walk_memo_context_pick_and_late_arg_clusters_should_check_or_report() {
    let valid_cases = [
        (
            "7-level Pair alias DAG WalkMemo + fn returning [T] + unused param + required_join",
            "\
struct Two<A, B> { a: A; b: B }
type P1<A> = Two<A, A>
type P2<A> = Two<P1<A>, P1<A>>
type P3<A> = Two<P2<A>, P2<A>>
type P4<A> = Two<P3<A>, P3<A>>
type P5<A> = Two<P4<A>, P4<A>>
type P6<A> = Two<P5<A>, P5<A>>
type P7<A> = Two<P6<A>, P6<A>>
fn dag<T>(x: P7<T>, _y: P7<i64>) -> T { panic(\"x\") }
fn take_fn_arr<T>(_g: (i64) -> [T]) -> T { panic(\"x\") }
fn mk_arr(x: i64) -> [i64] { [x] }
fn wide<A, B>(_p: Two<A, B>, _a: A, _b: B) {}
fn use_dag(p: P7<i64>) {
    let _: i64 = dag(p, p)
}
fn main() {
    let _ = take_fn_arr(mk_arr)
    let c = false
    if c {
        wide(if c { return } else { Two(a: 1, b: true) }, 1, true)
        wide(if c { Two(a: 1, b: true) } else { return }, 1, true)
        wide(match 0 { 0 => return; _ => Two(a: 1, b: true) }, 1, true)
    }
}
",
        ),
        (
            "infer/checker Pair<A.Item, U> open Any + closed T.Item + memoized Pair",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
struct Pair<X, Y> { a: X; b: Y }
fn take_pair<T: Has, U>(_x: T, _p: Pair<T.Item, U>, _u: U) {}
fn take_nested<T: Has>(_x: T, _p: Pair<Pair<T.Item, T.Item>, Pair<T.Item, T.Item>>) {}
fn take_never<T: Has>(_x: T, _v: T.Item) {}
fn in_generic<T: Has>(x: T, item: T.Item) {
    take_never(x, item)
    take_nested(x, Pair(a: Pair(a: item, b: item), b: Pair(a: item, b: item)))
}
fn main() {
    let u = None
    take_pair(A(), Pair(a: 1, b: u), Some(true))
}
",
        ),
        (
            "late_argument open int block, empty [[]], and array at [T.Item]",
            "\
interface Has { type Item }
struct Box<T> { v: T }
extend Box<i64>: Has { type Item = string }
fn late_item<T: Has>(_a: T, _b: T.Item) {}
fn late_arr<T: Has>(_a: T, _b: [T.Item]) {}
fn late_nested<T>(_a: T, _b: [[T]]) {}
struct Maker {}
extend Maker { fn mk(self) -> string { \"ok\" } }
fn main() {
    late_item(Box(v: 1), { \"ok\" })
    late_item(Box(v: 1), Maker().mk())
    late_arr(Box(v: 1), [\"a\"])
    late_nested(1, [])
}
",
        ),
        (
            "ambiguous method neutral braced match, turbofish, non-shaped generic, local fn",
            "\
interface I1 { fn m(self) -> i64 }
interface I2 { fn m(self) -> string }
struct S {}
extend S: I1 { fn m(self) -> i64 { 1 } }
extend S: I2 { fn m(self) -> string { \"s\" } }
extend S { fn id<T>(self, x: T) -> T { x } }
fn id<T>(x: T) -> T { x }
fn drop_t<T>(_x: T) -> i64 { 0 }
fn f_plain(x: i64) -> i64 { x }
fn main() {
    let s = S()
    let k = 0
    let _ = [match k { 0 => { None }; _ => None }, Some(s.m()), Some(1)]
    let _ = [id<i64>(1), s.m()]
    let _ = [s.id<i64>(1), s.m()]
    let _ = [drop_t(\"x\"), s.m()]
    let cb: (i64) -> i64 = f_plain
    let _ = cb(s.m())
}
",
        ),
        (
            "mut_against_context with mut place whose write equals fit",
            "\
fn id_mut<T>(mut x: T) -> T { x = x; x }
fn main() {
    let mut n: i64 = 1
    let _: i64 = id_mut(mut n)
    let mut opt: i64? = 1
    let _: i64? = id_mut(mut opt)
}
",
        ),
    ];
    for (row, src) in valid_cases {
        let (prog, ds) = checked(src);
        assert!(prog.is_some(), "valid row `{row}`: {ds:?}");
        assert!(errors(src, &ds).is_empty(), "valid row `{row}`: {ds:?}");
    }

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "infer/checker leaves.is_empty under assoc place",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
fn take_never<T: Has>(_x: T, _v: T.Item) {}
fn main() {
    take_never(A(), if true { return } else { return })
}
",
            &[Code::NoValue],
        ),
        (
            "known_context safe_call and late_argument with open Any context",
            "\
struct Two<A, B> { a: A; b: B }
struct Boxed<T> { v: T }
struct S {}
extend S { fn mk<T>(self) -> Two<T, string> { panic(\"x\") } }
fn take_two<A>(_x: Two<A, bool>, _y: A) {}
fn take_opt<A>(_x: Boxed<A>?, _y: A) {}
fn mk_str<T>() -> Two<T, string> { panic(\"x\") }
fn main() {
    let o: S? = None
    take_two(mk_str(), None)
    take_two(o?.mk(), None)
    take_opt(o?.mk(), None)
}
",
            &[Code::Mismatch, Code::Mismatch, Code::Mismatch],
        ),
        (
            "TypeKind::Function mismatches across generic.rs",
            "\
fn f_plain(x: i64) -> i64 { x }
fn f_mut(mut x: i64) -> i64 { x = x; x }
fn f_two(x: i64, y: i64) -> i64 { x + y }
fn f_str(_x: string) -> i64 { 0 }
fn pair_fn<T>(a: (T) -> i64, _b: (T) -> i64) -> (T) -> i64 { a }
fn mut_bind_fn<T>(mut f: (T) -> i64) -> T { f = f; panic(\"x\") }
fn main() {
    let _ = pair_fn(f_plain, f_mut)
    let _ = pair_fn(f_plain, f_two)
    let _: (mut i64) -> i64 = pair_fn(f_plain, f_str)
    let _: (i64, i64) -> i64 = pair_fn(f_plain, f_str)
    let mut m: (mut i64) -> i64 = f_mut
    let _ = mut_bind_fn(mut m)
    let mut m2: (i64, i64) -> i64 = f_two
    let _ = mut_bind_fn(mut m2)
}
",
            &[
                Code::Mismatch,
                Code::Mismatch,
                Code::Mismatch,
                Code::Mismatch,
                Code::MutArgumentType,
                Code::MutArgumentType,
            ],
        ),
        (
            "infer/checker mismatched array and nominal head/arity under assoc place",
            "\
interface Has { type Item }
struct A {}
extend A: Has { type Item = i64 }
struct Box1<T> { a: T }
struct Box2<T, U> { a: T; b: U }
fn get_item<T: Has>(_x: T?) -> T.Item { panic(\"x\") }
fn take_arr<T: Has>(_a: T, _xs: [T.Item]) {}
fn take_box<T: Has>(_a: T, _b: Box1<T.Item>) {}
fn main() {
    let x = None
    take_arr(A(), 1)
    take_arr(A(), get_item(x))
    take_box(A(), 1)
    take_box(A(), Box2(a: 1, b: 2))
    let _k: A? = x
}
",
            &[
                Code::Mismatch,
                Code::Mismatch,
                Code::Mismatch,
                Code::Mismatch,
            ],
        ),
        (
            "check_use_checks_for_open and bound_obligations edges",
            "\
struct MoveOnly: NoCopy {}
interface I<T> {}
struct Hold<T: NoCopy> { v: T }
struct Boxed<T> { v: T }
fn mk_any<T>() -> any I<T> { panic(\"x\") }
fn mk_hold<T: NoCopy>() -> Hold<T> { panic(\"x\") }
fn mk_box<T>() -> Boxed<T> { panic(\"x\") }
fn id<T>(x: T) -> T { x }
interface PairBound<U, V> {}
fn h<T: PairBound<U, V>, U, V>(_x: T, _u: U, _v: V) {}
fn main() {
    let _ = [mk_any(), mk_any()]
    let _ = [mk_hold(), Hold(v: MoveOnly())]
    let _ = [mk_box(), Boxed(v: MoveOnly())]
    let _ = id<Missing>(1)
    h<Missing, i64, i64>(1, 2, 3)
    h(1, nope, 2)
    h(nope, 1, 2)
    h(1, 2, nope)
}
",
            &[
                Code::CannotInfer,
                Code::MoveOnlyNeedsCopy,
                Code::UnknownType,
                Code::UnknownType,
                Code::BindingNotFound,
                Code::BindingNotFound,
                Code::BindingNotFound,
            ],
        ),
        (
            "late_argument opt mismatch and deferred wrapped assoc mismatch",
            "\
interface Has { type Item }
struct Box<T> { v: T }
extend Box<i64>: Has { type Item = string }
fn opt_late<T>(_a: T, _b: T?) {}
fn wrap_assoc<T: Has>(_a: T?, _b: T.Item?) {}
fn main() {
    opt_late(1, { \"bad\" })
    let x = None
    wrap_assoc(x, 1)
    let _k: Box<i64>? = x
}
",
            &[Code::Mismatch, Code::Mismatch],
        ),
        (
            "broken interface requirement and extension return types in join",
            "\
interface BrokenReq { fn bad(self) -> Missing }
interface ExtI {}
extend ExtI { fn bad_ext(self) -> Missing { panic(\"x\") } }
fn use_broken<T: BrokenReq & ExtI>(x: T) {
    let _ = [x.bad(), 1]
    let _ = [x.bad_ext(), 1]
}
fn main() {}
",
            &[Code::UnknownType, Code::UnknownType],
        ),
    ];
    for &(row, src, want) in err_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "err row `{row}`: {ds:?}");
    }
}

#[test]
fn generic_fn_mode_arity_ambiguous_methods_and_alias_edges_should_check_or_report() {
    let valid = "\
interface A { fn pick(self) -> i64 }
interface B { fn pick(self) -> string }
struct S {}
extend S: A { fn pick(self) -> i64 { 1 } }
extend S: B { fn pick(self) -> string { \"a\" } }
fn apply1<T, U>(f: (T) -> U, x: T) -> U { f(x) }
fn apply_mut<T>(f: (mut T) -> i64, mut x: T) -> i64 { f(mut x) }
fn ret_fn<T>() -> (T) -> T { panic(\"x\") }
fn inc(x: i64) -> i64 { x + 1 }
fn bump(mut x: i64) -> i64 { x += 1; x }
fn main() {
    let _ = apply1(inc, 1)
    let mut n = 1
    let _ = apply_mut(bump, mut n)
    let _: (i64) -> i64 = ret_fn()
    let s = S()
    let opt: S? = s
    let _: i64 = match 1 {
        1 => { s.pick() }
        2 => return
        _ => s.pick()
    }
    let _: i64? = opt?.pick()
}
";
    let (prog, ds) = checked(valid);
    assert!(prog.is_some(), "valid generic batch3: {ds:?}");
    assert!(
        errors(valid, &ds).is_empty(),
        "valid generic batch3: {ds:?}"
    );

    let bad = "\
interface A { fn same(self) -> i64 }
interface B { fn same(self) -> i64 }
struct S {}
type SA = S
extend S: A { fn same(self) -> i64 { 1 } }
extend S: B { fn same(self) -> i64 { 2 } }
fn apply1<T, U>(_f: (T) -> U, _x: T) -> U { panic(\"x\") }
fn ret_fn<T>() -> (T) -> T { panic(\"x\") }
fn two(_a: i64, _b: i64) -> i64 { 0 }
fn bump(mut x: i64) -> i64 { x += 1; x }
fn main() {
    let _ = apply1(two, 1)
    let _ = apply1(bump, 1)
    let _: (mut i64) -> i64 = ret_fn()
    let _: (i64, i64) -> i64 = ret_fn()
    let s = S()
    let _: i64 = s.same()
    let _ = SA<i64>()
}
";
    let (_, ds) = checked(bad);
    let errs: Vec<Code> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert!(errs.len() >= 5, "bad generic batch3: {ds:?}");
}
