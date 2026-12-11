//! Enum declarations: variants and payloads, the reserved names, which enums can be built, the
//! boxes that break a cycle, and which enums are counted.

use std::fmt::Write as _;

use super::*;

/// `decls` with an empty `main`.
fn with_main(decls: &str) -> String {
    format!("{decls}\nfn main() {{}}")
}

/// The declarations, and the codes and positions they report.
type Row<'a> = (&'a str, &'a [(Code, (usize, usize))]);

#[test]
fn enum_declarations_lower() {
    let rows = [
        (
            "enum Shape {\n    Circle(radius: i64)\n    Rect(w: i64, h: i64)\n}",
            "(enum Shape (Circle i64) (Rect i64 i64))",
        ),
        (
            "class C { mut n: i64 }\nenum State {\n    Idle\n    Running(C)\n}",
            "(enum State Idle (Running C))",
        ),
        (
            "enum Expr {\n    Num(i64)\n    Add(Expr, Expr)\n}",
            "(enum Expr (Num i64) (Add (box Expr) (box Expr)))",
        ),
        // Each payload owns its labels.
        (
            "enum Shape {\n    Rect(w: i64, h: i64)\n    Square(w: i64)\n}",
            "(enum Shape (Rect i64 i64) (Square i64))",
        ),
    ];
    for (decls, part) in rows {
        contains(&with_main(decls), &[part]);
    }
}

#[test]
fn boxes_follow_components() {
    // Each row: the declarations, the printed enums, and each enum's cycle, by enum.
    let rows: [(&str, &[&str], &[bool]); 4] = [
        (
            "enum A { X(B) }\nenum B {\n    Y(A)\n    Z\n}",
            &["(enum A (X (box B)))", "(enum B (Y (box A)) Z)"],
            &[true, true],
        ),
        (
            "enum L {\n    Nil\n    Cons(i64, L?)\n}",
            &["(enum L Nil (Cons i64 (box L?)))"],
            &[true],
        ),
        (
            "enum T {\n    Leaf\n    Node([T])\n}",
            &["(enum T Leaf (Node [T]))"],
            &[false],
        ),
        (
            "enum P { Q(Inner) }\nenum Inner { R(i64) }",
            &["(enum P (Q Inner))", "(enum Inner (R i64))"],
            &[false, false],
        ),
    ];
    for (decls, parts, cycles) in rows {
        let src = with_main(decls);
        contains(&src, parts);
        let program = checked(&src).0.expect("the row should check clean");
        let found: Vec<bool> = program.enums.iter().map(|e| e.cycle.is_some()).collect();
        assert_eq!(found, cycles, "{decls}");
    }
    // `A` and `B` share one component, so one cycle.
    let program = checked(&with_main(rows[0].0))
        .0
        .expect("A and B should check clean");
    assert_eq!(program.enums[0].cycle, program.enums[1].cycle);
}

#[test]
fn enum_declaration_errors() {
    let rows: [(&str, _); 9] = [
        ("enum D {\n    north\n}", (Code::VariantCase, (2, 5))),
        (
            "enum M {\n    Move(i64, to: i64)\n}",
            (Code::MixedLabels, (2, 15)),
        ),
        ("enum Empty {}", (Code::EmptyEnum, (1, 6))),
        ("enum E {\n    A\n    A\n}", (Code::DefinedTwice, (3, 5))),
        (
            "enum E {\n    V(x: i64, x: i64)\n}",
            (Code::DefinedTwice, (2, 15)),
        ),
        ("enum E {\n    V(Nope)\n}", (Code::UnknownType, (2, 7))),
        ("enum E { A }\nclass E {}", (Code::DefinedTwice, (2, 7))),
        ("class E {}\nenum E { A }", (Code::DefinedTwice, (2, 6))),
        (
            "enum E {\n    A\n    fn A(self) {}\n}",
            (Code::DefinedTwice, (3, 8)),
        ),
    ];
    for (decls, expected) in rows {
        codes(&with_main(decls), &[expected]);
    }
}

/// A reserved name is reported wherever it is declared. A constructor name or a binding is still
/// declared, so its uses do not cascade. A built-in type's name stays with the built-in, so a use
/// of a user's `Result` reads it: with no prelude here, it finds no type.
#[test]
fn reserved_names_should_be_reported_where_they_are_declared() {
    let rows: [Row<'_>; 8] = [
        ("class Result {}", &[(Code::BuiltInName, (1, 7))]),
        ("fn Option() {}", &[(Code::BuiltInName, (1, 4))]),
        ("enum E {\n    Ok(i64)\n}", &[(Code::BuiltInName, (2, 5))]),
        (
            "fn g() {\n    let Some = 1\n}",
            &[(Code::BuiltInName, (2, 9))],
        ),
        ("fn f(Err: i64) {}", &[(Code::BuiltInName, (1, 6))]),
        ("class C {\n    Ok: i64\n    fn Some(self) {}\n}", &[]),
        (
            "class Result {}\nfn f(r: Result) {}",
            &[(Code::BuiltInName, (1, 7)), (Code::UnknownType, (2, 9))],
        ),
        (
            "fn g() {\n    let Err = 1\n    print(Err)\n}",
            &[(Code::BuiltInName, (2, 9))],
        ),
    ];
    for (decls, expected) in rows {
        codes(&with_main(decls), expected);
    }
}

#[test]
fn enum_named_local() {
    let rows = [
        (
            "enum Shape { Dot }\nfn g() {\n    let Shape = 1\n    print(Shape)\n}",
            (3, 9),
        ),
        ("enum Shape { Dot }\nfn f(Shape: i64) {}", (2, 6)),
        (
            "enum Shape { Dot }\nfn g() {\n    for Shape in [1] {}\n}",
            (3, 9),
        ),
    ];
    for (decls, at) in rows {
        codes(&with_main(decls), &[(Code::EnumNamedLocal, at)]);
    }
}

#[test]
fn never_built() {
    let rows: [Row<'_>; 11] = [
        (
            "enum Bad { Wrap(Bad) }",
            &[(Code::NeverConstructed, (1, 6))],
        ),
        // A field of an unknown type has its own error, and the chain walks past it.
        (
            "enum Bad { Wrap(Nope, Bad) }",
            &[
                (Code::NeverConstructed, (1, 6)),
                (Code::UnknownType, (1, 17)),
            ],
        ),
        // The chain walks past fields of other types, and past a type it reached already.
        (
            "enum Bad { Wrap(i64, Fine, Bad) }\nenum Fine { A }",
            &[(Code::NeverConstructed, (1, 6))],
        ),
        (
            "enum D { Q(K, K) }\nclass K {\n    d: D\n    x: Nope\n}",
            &[
                (Code::NeverConstructed, (1, 6)),
                (Code::UnknownType, (4, 8)),
            ],
        ),
        (
            "enum D { Q(K) }\nclass K { d: D }",
            &[(Code::NeverConstructed, (1, 6))],
        ),
        (
            "enum C { Z(Bad) }\nenum Bad { Wrap(Bad) }",
            &[(Code::NeverConstructed, (2, 6))],
        ),
        // An enum whose error is reported already is not reported again.
        ("enum E {}\nenum F { G(E) }", &[(Code::EmptyEnum, (1, 6))]),
        // The empty enum's node lies past the classes and the enums before it.
        (
            "class C { n: i64 }\nenum A { X }\nenum E {}\nenum F { G(E) }",
            &[(Code::EmptyEnum, (3, 6))],
        ),
        ("enum A { X(B) }\nenum B {\n    Y(A)\n    Z\n}", &[]),
        ("enum L { Cons([L]) }", &[]),
        ("enum L { Cons(L?) }", &[]),
    ];
    for (decls, expected) in rows {
        codes(&with_main(decls), expected);
    }
}

#[test]
fn variant_case_should_omit_fix_for_keywords_and_built_ins() {
    // Lower-case names whose capitalized form is a keyword or built-in must offer no fix, and
    // must keep valid syntax in `front_end`.
    let no_fix = [
        ("none", "none"),
        ("none(x: bool)", "none"),
        ("some", "some"),
        ("some(i64)", "some"),
        ("ok", "ok"),
        ("ok(i64)", "ok"),
        ("err", "err"),
        ("err(i64)", "err"),
        ("option", "option"),
        ("option(i64)", "option"),
        ("result", "result"),
        ("result(i64)", "result"),
    ];
    for (decl, ident) in no_fix {
        let src = with_main(&format!("enum Flags {{\n    {decl}\n}}"));
        let d = diagnostic(&src, Code::VariantCase, (2, 5, ident), &[]);
        assert!(d.help().is_some(), "row `{decl}`");
        assert!(fixes(&src, &d).is_empty(), "row `{decl}`");
        crate::on_compiler_stack(|| {
            crate::fuzz::front_end(src.as_bytes());
        });
    }

    // Names whose capitalized form is valid, or not lower-case, keep their earlier behavior.
    let unchanged = [
        ("north, unchanged", "north", Some("North")),
        ("i64, unchanged", "i64", Some("I64")),
        ("eq, unchanged", "eq", Some("Eq")),
        ("nOne, unchanged", "nOne", Some("NOne")),
        ("_foo, unchanged", "_foo", None),
        ("_1x, unchanged", "_1x", None),
        ("_1, unchanged", "_1", None),
    ];
    for (label, variant, fixed) in unchanged {
        let src = with_main(&format!("enum D {{\n    {variant}\n}}"));
        let d = diagnostic(&src, Code::VariantCase, (2, 5, variant), &[]);
        assert!(d.help().is_none(), "row `{label}`");
        let expected: Vec<FixAt<'_>> = fixed
            .map(|f| (false, vec![(2, 5, variant, f.to_owned())]))
            .into_iter()
            .collect();
        assert_eq!(fixes(&src, &d), expected, "row `{label}`");
    }
}

#[test]
fn long_declaration_chain_checks() {
    // `components` keeps its own stack: a walk that recursed once per enum would need far more
    // than the test thread's stack for this chain.
    const N: usize = 50_000;
    let mut decls = String::new();
    for i in 0..N - 1 {
        writeln!(decls, "enum E{i} {{ A(E{}) }}", i + 1)
            .expect("writing to a string should not fail");
    }
    write!(decls, "enum E{} {{ A }}", N - 1).expect("writing to a string should not fail");
    codes(&with_main(&decls), &[]);
}

#[test]
fn class_cycle_not_repeated() {
    codes(
        &with_main("class N { next: N }\nenum E { V(N) }"),
        &[(Code::NeverConstructed, (1, 11))],
    );
    // `N` and `E` need each other, but only through `N`'s own cycle.
    codes(
        &with_main("class N {\n    next: N\n    e: E\n}\nenum E { V(N) }"),
        &[(Code::NeverConstructed, (2, 5))],
    );
}

/// The enums and the class the construction tests build and name.
const BUILT: &str = "enum Expr {
    Num(i64)
    Add(Expr, Expr)
    fn eval(self) -> i64 {
        0
    }
}
enum State {
    Idle
    Running(i64)
}
enum Light {
    Idle
    On
}
enum Shape {
    Rect(w: i64, h: i64)
    Boxed(Size)
    Pair([i64], i64)
}
class Size {
    width: i64
    height: i64
}";

/// `stmt` as the one statement of `g`, which takes an `Expr` `e` and a `Shape` `s`, beside the
/// declarations of `BUILT`: `stmt` starts at line 2, column 5.
fn in_g(stmt: &str) -> String {
    format!("fn g(e: Expr, s: Shape) {{\n    {stmt}\n}}\n{BUILT}\nfn main() {{}}")
}

#[test]
fn construction_lowers() {
    let rows = [
        ("Expr.Num(2)", "(variant Expr.Num 2)"),
        (
            "Expr.Add(Expr.Num(2), Expr.Num(3))",
            "(variant Expr.Add (variant Expr.Num 2) (variant Expr.Num 3))",
        ),
        ("State.Idle", "(variant State.Idle)"),
        ("Shape.Rect(w: 2, h: 3)", "(variant Shape.Rect 2 3)"),
        (
            "Shape.Boxed(Size(width: 2, height: 3))",
            "(variant Shape.Boxed (new Size 2 3))",
        ),
    ];
    for (value, printed) in rows {
        contains(&in_g(&format!("let _ = {value}")), &[printed]);
    }
    // A variant lives inside its enum, so a class of its name is another thing.
    let src = format!(
        "class Num {{}}\nfn main() {{\n    let _ = Num()\n    let _ = Expr.Num(1)\n}}\n{BUILT}"
    );
    contains(&src, &["(new Num) (variant Expr.Num 1)"]);
}

#[test]
fn construction_spills() {
    // A counted argument before one that exits is spilled, as a constructor's is.
    let src = format!(
        "fn f(xs: [i64], c: bool) -> i64 {{\n    let _ = Shape.Pair(xs, if c {{ return 1 }} else {{ 2 }})\n    0\n}}\n{BUILT}\nfn main() {{}}"
    );
    contains(
        &src,
        &[
            "(block (let #2 xs#0) (let #3 (if c#1 (block (return 1)) (block 2))) (variant Shape.Pair #2 #3))",
        ],
    );
}

#[test]
fn construction_errors() {
    // Each row: the statement, and the code it reports at the column of line 2.
    let rows = [
        ("let _ = Num(2)", Code::BareVariant, 13),
        ("let _ = Idle", Code::BareVariant, 13),
        ("let _ = Expr.Nmu(2)", Code::UnknownVariant, 18),
        ("let _ = State.Idle()", Code::VariantForm, 23),
        ("let _ = Expr.Num", Code::VariantForm, 18),
        ("let _ = Expr.Num(n: 2)", Code::LabeledArgument, 22),
        ("let _ = Expr.Num(1, 2)", Code::ArgumentCount, 13),
        ("let _ = Shape.Rect(h: 3, w: 2)", Code::FieldOutOfOrder, 24),
        ("let _ = Shape.Rect(w: 2)", Code::MissingField, 13),
        ("let _ = Shape.Rect(2, 3)", Code::ArgumentNeedsLabel, 24),
        (
            "let _ = Shape.Rect(w: 2, h: 3, d: 4)",
            Code::TooManyArguments,
            36,
        ),
        ("let _ = Shape.Rect(w: 2, x: 3)", Code::NoMember, 30),
        ("let _ = e.Num(1)", Code::MemberKind, 15),
        ("let _ = Expr.eval(e)", Code::MemberKind, 18),
        ("let _ = s.w", Code::EnumField, 15),
        ("s.w = 5", Code::EnumField, 7),
        // A method read as a field, and a method no enum declares, as on a class.
        ("let _ = e.eval", Code::MethodNotField, 15),
        ("let _ = e.nope()", Code::NoMember, 15),
        // A name no enum has as a variant is no bare variant.
        ("let _ = nope", Code::BindingNotFound, 13),
        // An enum's name, like a class's, is a type, not a value.
        ("let _ = Shape", Code::TypeAsValue, 13),
    ];
    for (stmt, code, col) in rows {
        codes(&in_g(stmt), &[(code, (2, col))]);
    }
}

/// A method named through its type, in a call, is E0120 for a struct and an enum. The fix moves
/// the first argument before the `.`, when that argument has the type. The other arguments make it
/// safe or not. Each row: the parameters, the statement, the code at the type or its member (E0105
/// when the type has no such method), and the fix: none, or whether it is safe. The rows with
/// `Tree.nope`, `Tree.h` (a method of an `extend` block) and `E.g<i64>` give the same before the
/// fix: no row of the table changes them.
#[test]
fn a_method_called_through_its_type_should_get_the_method_form_fix() {
    let decls = "struct Tree {\n    n: i64\n    fn bumpm(self, x: i64) {}\n    fn b2(self, x: i64, y: i64) {}\n    fn put(self, mut x: i64) { x = 1 }\n    fn one(self) {}\n}\nstruct Bx<T> {\n    v: T\n    fn get(self) -> T { self.v }\n}\nenum E {\n    A\n    fn g(self, x: i64) {}\n}\nextend Tree {\n    fn h(self, x: i64) {}\n}\ntype Tr = Tree\nfn mk() -> Tree { Tree(n: 0) }";
    let (member, value) = (Code::MemberKind, Code::TypeAsValue);
    let rows: [(&str, &str, Code, Option<bool>); 22] = [
        ("t: Tree", "Tree.bumpm(t, 1)", member, Some(true)),
        ("t: Tree", "Tr.bumpm(t, 1)", member, Some(true)),
        ("", "Tree.bumpm(mk(), 1)", member, Some(true)),
        ("t: Tree", "Tree.one(t)", member, Some(true)),
        ("b: Bx<i64>", "let _x = Bx.get(b)", member, Some(true)),
        ("e: E", "E.g(e, 1)", member, Some(true)),
        // A first argument that is no postfix form is wrapped in parentheses.
        (
            "a: Tree, b: Tree, c: bool",
            "Tree.bumpm(if c { a } else { b }, 1)",
            member,
            Some(true),
        ),
        // The other argument has the wrong type, or no `mut` at a `mut` parameter.
        ("t: Tree", "Tree.bumpm(t, true)", member, Some(false)),
        ("t: Tree, a: i64", "Tree.put(t, a)", member, Some(false)),
        (
            "t: Tree, mut a: i64",
            "Tree.put(t, mut a)",
            member,
            Some(true),
        ),
        ("t: Tree", "Tree.bumpm(1, 1)", member, None),
        ("t: Tree?", "Tree.bumpm(t, 1)", member, None),
        ("", "Tree.bumpm()", member, None),
        ("", "Tree.bumpm(x: 1)", member, None),
        ("t: Tree", "Tree.bumpm(t, x: 1)", member, None),
        ("t: Tree", "Tree.b2(t, 1, y: 2)", member, None),
        ("mut t: Tree", "Tree.put(mut t, 1)", member, None),
        ("t: Tree", "Tree.bumpm<i64>(t, 1)", member, None),
        ("e: E", "E.g<i64>(e, 1)", member, None),
        ("", "let _m = Tree.bumpm", member, None),
        ("t: Tree", "Tree.nope(t, 1)", value, None),
        ("t: Tree", "Tree.h(t, 1)", value, None),
    ];
    for (params, call, code, fix) in rows {
        let src = format!("{decls}\nfn f({params}) {{\n    {call}\n}}\nfn main() {{}}");
        let ds = diags(&src);
        let of_kind = |d: &&Diagnostic| matches!(d.code(), Code::MemberKind | Code::TypeAsValue);
        let found: Vec<_> = ds.iter().filter(of_kind).collect();
        let codes: Vec<_> = found.iter().map(|d| d.code()).collect();
        assert_eq!(codes, [code], "row `{call}`");
        let fixes = found[0].fixes();
        assert_eq!(
            fixes.iter().map(Fix::safe).collect::<Vec<_>>(),
            fix.into_iter().collect::<Vec<_>>(),
            "row `{call}`: the fixes"
        );
        if fix.is_some() {
            let edits: Vec<_> = fixes.iter().flat_map(Fix::edits).collect();
            let result = apply(&src, &edits);
            let left: Vec<_> = diags(&result).iter().map(Diagnostic::code).collect();
            assert!(
                !left.contains(&Code::MemberKind) && !left.contains(&Code::TypeAsValue),
                "row `{call}`: {result}: {left:?}"
            );
        }
    }
}

/// The fix of E0120 or E0070 that calls a method on its first argument is safe only when the fixed
/// program checks. The method must take the other arguments. Each `mut` argument must be a place
/// that can change. The method's result must fit where the call stands. Each row has the place of
/// the text: an item, or a method of the type `S`. It has the text too. Last, it has the first
/// error of the fixed program, which is none when the fix is safe. A struct and an enum get each
/// row.
#[test]
#[expect(clippy::too_many_lines, reason = "a table of programs, one row each")]
fn a_method_form_fix_should_be_safe_only_when_the_fixed_program_checks() {
    #[derive(Clone, Copy)]
    enum At {
        Item,
        Method,
    }
    use At::{Item, Method};
    const METHODS: &str = "    fn m(self) -> i64 { 1 }\n    fn k(self) {}\n    fn c(self) -> C { C(r: 1) }\n    fn mm(self, mut x: i64) { x = 1 }\n    fn mo(self, mut x: i64?) { x = 1 }\n    fn mp(self, x: i64) {}\n";
    const ITEMS: &str = "interface Sh {\n    fn area(self) -> i64\n}\nstruct C: Sh {\n    r: i64\n    fn area(self) -> i64 { self.r }\n}\nstruct W { n: i64 }\nstruct B<T> {\n    v: T\n    fn get(self) -> T { self.v }\n}\nfn one() -> i64 { 1 }\nfn g(x: string) {}\n";
    let rows: [(At, &str, Option<Code>); 25] = [
        // The result does not fit where the call stands.
        (
            Item,
            "fn f(s: S) -> string { S.m(s) }",
            Some(Code::Mismatch),
        ),
        (
            Item,
            "fn f(s: S) { let x: string = S.m(s) }",
            Some(Code::Mismatch),
        ),
        (Item, "fn f(s: S) { g(S.m(s)) }", Some(Code::Mismatch)),
        (
            Item,
            "fn f(s: S) { let x: i64 = S.k(s) }",
            Some(Code::NoValue),
        ),
        (
            Item,
            "fn f(b: B<i64>) -> string { B.get(b) }",
            Some(Code::Mismatch),
        ),
        // The result fits, or nothing is expected.
        (Item, "fn f(s: S) -> i64? { S.m(s) }", None),
        (Item, "fn f(s: S) -> i64 { S.m(s) }", None),
        (Item, "fn f(s: S) { S.m(s) }", None),
        (Item, "fn f(s: S) -> any Sh { S.c(s) }", None),
        (Item, "fn f(b: B<i64>) -> i64 { B.get(b) }", None),
        // A `mut` argument that is not a place that can change, or has the wrong type.
        (
            Item,
            "fn f(s: S) { S.mm(s, mut 1) }",
            Some(Code::MutArgumentNotPlace),
        ),
        (
            Item,
            "fn f(s: S) { S.mm(s, mut one()) }",
            Some(Code::MutArgumentNotPlace),
        ),
        (
            Item,
            "fn f(s: S) {\n    let a = 1\n    S.mm(s, mut a)\n}",
            Some(Code::MutArgumentNotPlace),
        ),
        (
            Item,
            "fn f(s: S) {\n    let mut a = 1\n    S.mp(s, mut a)\n}",
            Some(Code::MutMarkerNotMut),
        ),
        (
            Item,
            "fn f(s: S) {\n    let mut a = 1\n    S.mo(s, mut a)\n}",
            Some(Code::MutArgumentType),
        ),
        (
            Item,
            "fn f(s: S) {\n    let mut w: W? = W(n: 1)\n    S.mm(s, mut w?.n)\n}",
            Some(Code::MutArgumentType),
        ),
        (
            Item,
            "fn f(s: S) {\n    let mut a = 1\n    S.mm(s, a)\n}",
            Some(Code::MutMarkerMissing),
        ),
        (
            Item,
            "fn f(s: S) {\n    let mut a = 1\n    S.mm(s, mut a)\n}",
            None,
        ),
        // The same, in a call of a method as a function, in a method of the type.
        (
            Method,
            "fn it(self) { mm(self, mut 1) }",
            Some(Code::MutArgumentNotPlace),
        ),
        (
            Method,
            "fn it(self) {\n    let a = 1\n    mm(self, mut a)\n}",
            Some(Code::MutArgumentNotPlace),
        ),
        (
            Method,
            "fn it(self) {\n    let mut a = 1\n    mm(self, mut a)\n}",
            None,
        ),
        (
            Method,
            "fn it(self) {\n    let mut a = 1\n    mp(self, mut a)\n}",
            Some(Code::MutMarkerNotMut),
        ),
        (
            Method,
            "fn it(self) {\n    let mut a = 1\n    mm(self, a)\n}",
            Some(Code::MutMarkerMissing),
        ),
        (Method, "fn it(self) { m(self) }", None),
        (
            Method,
            "fn it(self) { mm(self, 1) }",
            Some(Code::MutMarkerMissing),
        ),
    ];
    let mut red = Vec::new();
    for kind in ["struct S {\n    n: i64\n", "enum S {\n    A\n"] {
        for (at, text, wanted) in rows {
            let (inside, item) = match at {
                Item => ("", text),
                Method => (text, ""),
            };
            let src = format!("{kind}{METHODS}    {inside}\n}}\n{ITEMS}{item}\nfn main() {{}}");
            let ds = diags(&src);
            let forms: Vec<_> = (ds.iter())
                .filter(|d| matches!(d.code(), Code::MemberKind | Code::MethodAsFunction))
                .collect();
            let [form] = forms[..] else {
                red.push(format!("row `{text}`: wanted one form error in {ds:?}"));
                continue;
            };
            let [fix] = form.fixes() else {
                red.push(format!("row `{text}`: wanted one fix in {src}"));
                continue;
            };
            let edits: Vec<_> = fix.edits().iter().collect();
            let result = apply(&src, &edits);
            let first = (diags(&result).into_iter())
                .find(|d| d.code().severity() == Severity::Error)
                .map(|d| d.code());
            if first != wanted || fix.safe() != wanted.is_none() {
                red.push(format!(
                    "row `{text}`: wanted the first error {wanted:?}, safe {}; the fixed program gives {first:?}, the fix is safe: {}\n{result}",
                    wanted.is_none(),
                    fix.safe()
                ));
            }
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// A method whose result type is unknown (E0030) gets an unsafe fix when its call stands where a
/// type is expected: nothing says that the fixed call fits. The fix is safe where nothing is
/// expected.
#[test]
fn a_method_form_fix_should_be_unsafe_when_the_result_type_is_unknown() {
    let rows = [("let _x: i64 = S.u(s)", false), ("S.u(s)", true)];
    for kind in ["struct S {\n    n: i64\n", "enum S {\n    A\n"] {
        for (call, safe) in rows {
            let src = format!(
                "{kind}    fn u(self) -> Nope {{ 1 }}\n}}\nfn f(s: S) {{ {call} }}\nfn main() {{}}"
            );
            let ds = diags(&src);
            let forms: Vec<_> = (ds.iter())
                .filter(|d| d.code() == Code::MemberKind)
                .flat_map(Diagnostic::fixes)
                .map(Fix::safe)
                .collect();
            assert_eq!(forms, [safe], "row `{call}` in {src}");
        }
    }
}

/// A construction that fails keeps the enum's type, as a class's construction does. Each row
/// binds it to a `bool`.
#[test]
fn a_failed_construction_should_keep_its_type() {
    let rows = [
        (
            "Shape.Rect(w: 2)",
            &[(Code::MissingField, (2, 19)), (Code::Mismatch, (2, 19))][..],
        ),
        (
            "Expr.Num(n: 2)",
            &[(Code::Mismatch, (2, 19)), (Code::LabeledArgument, (2, 28))],
        ),
        (
            "Expr.Num(nope)",
            &[(Code::Mismatch, (2, 19)), (Code::BindingNotFound, (2, 28))],
        ),
        (
            "Size(width: nope, height: 1)",
            &[(Code::Mismatch, (2, 19)), (Code::BindingNotFound, (2, 31))],
        ),
    ];
    for (value, expected) in rows {
        codes(&in_g(&format!("let _: bool = {value}")), expected);
    }
}

/// An item that takes a variant's name is what the name means.
#[test]
fn bare_variant_should_yield_to_items() {
    // A class's name, and an enum's.
    for name in ["Size", "Shape"] {
        let src = format!(
            "fn main() {{\n    let _ = {name}\n}}\nenum V {{\n    Size\n    Shape\n}}\n{BUILT}"
        );
        codes(&src, &[(Code::TypeAsValue, (2, 13))]);
    }
    // A binding, a function and a constant each take the name of `State.Idle` as they would
    // without the enum: each row is the statement, and the codes it reports from line 2.
    let rows: [Row<'_>; 4] = [
        (
            "let Idle = 1\n    let _ = Idle(2)",
            &[(Code::FunctionNotFound, (3, 13))],
        ),
        ("let Idle = 1\n    let _ = Idle", &[]),
        (
            "let _ = Idle\n}\nfn Idle() {",
            &[(Code::TypeAsValue, (2, 13))],
        ),
        (
            "let _ = Idle()\n}\nconst Idle = 1\nfn h() {",
            &[(Code::FunctionNotFound, (2, 13))],
        ),
    ];
    for (stmt, expected) in rows {
        codes(&in_g(stmt), expected);
    }
}

/// `State.Idle()` holds nothing: the fix deletes the call's own parentheses, safely only when
/// they hold nothing: arguments' own diagnostics and comments would go with them.
#[test]
fn variant_form_fix() {
    // Each row: the statement, the column of line 2 and text of the label, and the fix's safety.
    let rows = [
        ("let _ = State.Idle()", 23, "()", true),
        ("let _ = (State.Idle())", 24, "()", true),
        ("let _ = State.Idle(1)", 23, "(1)", false),
        (
            "let _ = State.Idle(// note\n    )",
            23,
            "(// note\n    )",
            false,
        ),
    ];
    for (stmt, col, text, safe) in rows {
        let src = in_g(stmt);
        let d = diagnostic(&src, Code::VariantForm, (2, col, text), &[]);
        assert_eq!(
            fixes(&src, &d),
            [(safe, vec![(2, col, text, String::new())])],
            "{stmt}"
        );
        if safe {
            fix_removes_its_code(&src, &d);
        }
    }
}

/// An unlabeled payload given labels: one diagnostic, whose unsafe fix deletes every label.
#[test]
fn variant_labels_fix() {
    let src = in_g("let _ = Expr.Add(a: e, b: e)");
    let d = diagnostic(&src, Code::LabeledArgument, (2, 22, "a"), &[]);
    assert_eq!(
        fixes(&src, &d),
        [(
            false,
            vec![(2, 22, "a: ", String::new()), (2, 28, "b: ", String::new())]
        )]
    );
}

/// `Math` names the enum, so `Math.sqrt` is one of its variants, not the math idiom.
#[test]
fn enum_named_math() {
    codes(
        "enum Math {\n    Pi\n}\nfn main() {\n    let _ = Math.sqrt(2)\n}",
        &[(Code::UnknownVariant, (5, 18))],
    );
}

/// A variant whose payload mixes labels is reported at its declaration; a construction of it
/// checks only its arguments.
#[test]
fn mixed_labels_poison_construction() {
    codes(
        "enum E {\n    V(a: i64, bool)\n}\nfn main() {\n    let _: bool = E.V(1, nope)\n}",
        &[
            (Code::MixedLabels, (2, 15)),
            (Code::BindingNotFound, (5, 26)),
        ],
    );
}

#[test]
fn enum_methods() {
    contains(
        "enum E {\n    A\n    B(i64)\n    fn same(self, o: E) -> bool { self == o }\n}\nfn main() {\n    let _ = E.A.same(E.B(1))\n}",
        &["(call E.same (variant E.A) (variant E.B 1))"],
    );
    clean("enum E {\n    A\n    fn f(self) -> E { self }\n}\nfn main() {}");
}

#[test]
fn enum_name_shadowed() {
    // The local takes no enum's name, so `Shape.Dot` is still the variant.
    codes(
        "enum Shape {\n    Dot\n    Circle(i64)\n}\nfn main() {\n    let Shape = 1\n    let _ = Shape.Dot\n    let _ = Shape.Circle(2)\n}",
        &[(Code::EnumNamedLocal, (6, 9))],
    );
}

#[test]
fn enum_value_rules_should_give_an_enum_the_code_of_a_class() {
    // Each row: the statement, and the code it reports at the column of line 2. An enum gets the
    // code a class gets for each rule.
    let rows = [
        ("let _ = e is e", Code::IsNeedsObjects, 13),
        ("let _ = o is o", Code::IsNeedsObjects, 13),
        ("let _ = e < e", Code::NoOperator, 13),
        ("let _ = p < p", Code::NoOperator, 13),
        ("let _ = e == f", Code::CannotCompare, 13),
    ];
    let decls = "enum E {\n    A(string)\n    B\n}\nenum F { C }\nclass P { x: i64 }";
    for (stmt, code, col) in rows {
        let src =
            format!("fn g(e: E, o: E?, f: F, p: P) {{\n    {stmt}\n}}\n{decls}\nfn main() {{}}");
        codes(&src, &[(code, (2, col))]);
    }
    for value in ["State.Idle", "P(x: 1)"] {
        let src = format!(
            "const S = {value}\nenum State {{ Idle }}\nclass P {{ x: i64 }}\nfn main() {{}}"
        );
        codes(&src, &[(Code::ConstantNotKnown, (1, 11))]);
    }
}

/// A bare variant in parentheses: the fix replaces the whole name, parentheses included, and
/// the fixed source parses no worse than the source.
#[test]
fn parenthesized_bare_variant_fix_should_replace_the_parentheses() {
    // Each row: the value, the declarations and the enums that have the variant.
    let rows = [
        ("(Red)", "enum E {\n    Red\n}", &["E"][..]),
        ("((Red))", "enum E {\n    Red\n}", &["E"]),
        (
            "(Red)",
            "enum E {\n    Red\n}\nenum F {\n    Red\n}",
            &["E", "F"],
        ),
    ];
    for (value, decls, enums) in rows {
        let src = format!("{decls}\nfn main() {{\n    let _ = {value}\n}}");
        let line = decls.lines().count() + 2;
        let d = diagnostic(&src, Code::BareVariant, (line, 13, value), &[]);
        let safe = enums.len() == 1;
        let expected: Vec<_> = enums
            .iter()
            .map(|e| (safe, vec![(line, 13, value, format!("{e}.Red"))]))
            .collect();
        assert_eq!(fixes(&src, &d), expected, "{value}");
        for fix in d.fixes() {
            let fixed = fix.apply(&src);
            assert!(
                crate::front_end::syntax_errors(&fixed) <= crate::front_end::syntax_errors(&src),
                "{fixed}"
            );
        }
        if safe {
            fix_removes_its_code(&src, &d);
        }
    }
}

/// Bare variant recovery preserves the unique enum type when form matches outside constants, so
/// safe fixes match the qualified program and keep downstream diagnostics.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "tables covering all bare-variant recovery cases and unchanged neighbours"
)]
fn bare_variant_recovery_should_keep_its_enum_type_and_preserve_other_diagnostics() {
    let recovered: [(&str, &str, &[Wanted]); 22] = [
        (
            "non-generic unit comparison",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A\n    print(v == E.A)\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "non-generic payload call comparison",
            "enum E {\n    A(i64)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(1)\n    print(v == E.B)\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "non-generic payload call bad arg",
            "enum E {\n    A(i64)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(\"no\")\n    print(v == E.B)\n}",
            &[
                (Code::Mismatch, (7, 15)),
                (Code::BareVariant, (7, 17)),
                (Code::Mismatch, (7, 19)),
            ],
        ),
        (
            "non-generic payload call wrong arity",
            "enum E {\n    A(i64)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(1, 2)\n    print(v == E.B)\n}",
            &[
                (Code::Mismatch, (7, 15)),
                (Code::BareVariant, (7, 17)),
                (Code::ArgumentCount, (7, 17)),
            ],
        ),
        (
            "non-generic labeled payload call",
            "enum E {\n    A(n: i64)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(n: 1)\n    print(v == E.B)\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "non-generic payload call mut arg",
            "enum E {\n    A(i64)\n}\nfn main() {\n    let mut n = 1\n    let _ = A(mut n)\n    print(n)\n}",
            &[
                (Code::BareVariant, (6, 13)),
                (Code::MutMarkerNotMut, (6, 15)),
            ],
        ),
        (
            "generic unit comparison",
            "enum E<T> {\n    A\n    B(T)\n}\nfn main() {\n    let x = 3\n    let v = x > A\n    print(v == E.B(1))\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "generic payload call comparison",
            "enum E<T> {\n    A(T)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(1)\n    print(v == E.A(1))\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "generic wrapper id(A)",
            "enum E {\n    A\n    B\n}\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let x = 3\n    let v = x > id(A)\n    print(v == E.A)\n}",
            &[(Code::Mismatch, (8, 15)), (Code::BareVariant, (8, 20))],
        ),
        (
            "generic wrapper Some(A)",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > Some(A)\n    print(v == E.A)\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 22))],
        ),
        (
            "generic wrapper Bq(v: A)",
            "enum E {\n    A\n    B\n}\nclass Bq<T> {\n    v: T\n}\nfn main() {\n    let x = 3\n    let v = x > Bq(v: A)\n    print(v == E.A)\n}",
            &[(Code::Mismatch, (10, 15)), (Code::BareVariant, (10, 23))],
        ),
        (
            "generic wrapper id(A(1))",
            "enum E {\n    A(i64)\n    B\n}\nfn id<T>(x: T) -> T { x }\nfn main() {\n    let x = 3\n    let v = x > id(A(1))\n    print(v == E.B)\n}",
            &[(Code::Mismatch, (8, 15)), (Code::BareVariant, (8, 20))],
        ),
        (
            "parenthesized bare variant comparison",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > ((A))\n    print(v == E.A)\n}",
            &[(Code::Mismatch, (7, 15)), (Code::BareVariant, (7, 17))],
        ),
        (
            "non-generic let binding compared with integer",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let v = A\n    print(v == 1)\n}",
            &[(Code::BareVariant, (6, 13)), (Code::CannotCompare, (7, 11))],
        ),
        (
            "generic let binding compared with integer",
            "enum E<T> {\n    A\n    B(T)\n}\nfn main() {\n    let v = A\n    print(v == 1)\n}",
            &[(Code::BareVariant, (6, 13)), (Code::CannotCompare, (7, 11))],
        ),
        (
            "if else branch",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let c = true\n    let _ = if c { 1 } else { A }\n}",
            &[(Code::Mismatch, (7, 13)), (Code::BareVariant, (7, 31))],
        ),
        (
            "array literal element",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let _ = [1, A]\n}",
            &[(Code::Mismatch, (6, 13)), (Code::BareVariant, (6, 17))],
        ),
        (
            "binary addition operand",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let _ = 1 + A\n}",
            &[(Code::BareVariant, (6, 17)), (Code::Mismatch, (6, 17))],
        ),
        (
            "generic failing bound",
            "interface I {\n    fn m(self) -> i64\n}\nenum E<T: I> {\n    A(T)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(1)\n    print(v == E.B)\n}",
            &[
                (Code::BareVariant, (10, 17)),
                (Code::NotConform, (10, 19)),
                (Code::CannotCompare, (11, 11)),
            ],
        ),
        (
            "generic wrong arity",
            "enum E<T> {\n    A(T)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A(1, 2)\n    print(v == E.A(1))\n}",
            &[
                (Code::BareVariant, (7, 17)),
                (Code::ArgumentCount, (7, 17)),
                (Code::CannotCompare, (8, 11)),
            ],
        ),
        (
            "generic bare unit in let _",
            "enum Tree<T> {\n    Leaf\n    Node(Tree<T>, T, Tree<T>)\n}\nfn main() {\n    let _ = Leaf\n}",
            &[(Code::BareVariant, (6, 13)), (Code::CannotInfer, (6, 13))],
        ),
        (
            "generic payload call in array reassignment",
            "enum GvOnly<T> {\n    GSolo\n    GPair(T)\n}\nfn main() {\n    let mut v = [GPair(1)]\n    v = if true { [1] } else { [2] }\n}",
            &[(Code::BareVariant, (6, 18)), (Code::Mismatch, (7, 9))],
        ),
    ];

    let constants: [(&str, &str, &[Wanted]); 2] = [
        (
            "constant comparison",
            "enum E {\n    A\n}\nconst C = 3 > A\nfn main() {\n    print(C == E.A)\n}",
            &[(Code::BareVariant, (4, 15)), (Code::CannotCompare, (6, 11))],
        ),
        (
            "constant bare variant",
            "enum E {\n    A\n}\nconst C = A\nfn main() {}",
            &[(Code::BareVariant, (4, 11))],
        ),
    ];

    let unchanged: [(&str, &str, &[Wanted]); 8] = [
        (
            "bare payload variant, unchanged",
            "enum E {\n    A(i64)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A\n    print(v == E.B)\n}",
            &[(Code::BareVariant, (7, 17)), (Code::CannotCompare, (8, 11))],
        ),
        (
            "unit variant called, unchanged",
            "enum E {\n    A\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A()\n    print(v == E.A)\n}",
            &[(Code::BareVariant, (7, 17)), (Code::CannotCompare, (8, 11))],
        ),
        (
            "bare call with type args, unchanged",
            "enum E<T> {\n    A(T)\n    B\n}\nfn main() {\n    let x = 3\n    let v = x > A<i64>(1)\n    print(v == E.A(1))\n}",
            &[(Code::BareVariant, (7, 17)), (Code::CannotCompare, (8, 11))],
        ),
        (
            "applied bare unit variant, unchanged",
            "enum Holder {\n    W\n}\nfn main() {\n    let _ = W<i64>.x\n}",
            &[(Code::BareVariant, (5, 13))],
        ),
        (
            "shared variant across two enums, unchanged",
            "enum E1 {\n    A\n}\nenum E2 {\n    A\n}\nfn main() {\n    let x = 3\n    let v = x > A\n    print(v == E1.A)\n}",
            &[
                (Code::BareVariant, (9, 17)),
                (Code::CannotCompare, (10, 11)),
            ],
        ),
        (
            "generic let mut bare unit, unchanged",
            "enum E<T> {\n    A\n    B(T)\n}\nfn main() {\n    let mut v = A\n    v = E.B(1)\n}",
            &[(Code::BareVariant, (6, 17))],
        ),
        (
            "break after open loop label without label, unchanged",
            "enum E {\n    A\n}\nfn main() {\n    let _ = E: loop { break A }\n}",
            &[(Code::BareVariant, (5, 29))],
        ),
        (
            "break after open loop label with label, unchanged",
            "enum E {\n    A\n}\nfn main() {\n    let _ = F: loop { break F A }\n}",
            &[(Code::BareVariant, (5, 31))],
        ),
    ];

    let mut red = Vec::new();
    for (expect_unsafe_fix, rows) in [
        (false, &recovered[..]),
        (true, &constants[..]),
        (false, &unchanged[..]),
    ] {
        for &(name, src, wanted) in rows {
            let (_, ds) = checked_with(PRELUDE_SOURCE, src);
            let found = errors(src, &ds);
            if found != wanted {
                red.push(format!("row `{name}`: found {found:?}, wanted {wanted:?}"));
            }
            if expect_unsafe_fix {
                let bv = ds
                    .iter()
                    .find(|d| d.code() == Code::BareVariant)
                    .map(|d| d.fixes().iter().map(Fix::safe).collect::<Vec<_>>());
                if bv != Some(vec![false]) {
                    red.push(format!(
                        "row `{name}`: expected unsafe E0117 fix, got {bv:?}"
                    ));
                }
            }
            let breaches = crate::on_compiler_stack(|| crate::front_end::safe_fix_breaches(src));
            if !breaches.is_empty() {
                red.push(format!("row `{name}` safe-fix breaches: {breaches:?}"));
            }
        }
    }

    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}
