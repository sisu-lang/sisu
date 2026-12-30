//! Enum declarations: variants and payloads, the reserved names, which enums can be built, the
//! boxes that break a cycle, and which enums are counted.

use std::fmt::Write as _;

use super::*;

/// `decls` with an empty `main`.
fn with_main(decls: &str) -> String {
    format!("{decls}\nfn main() {{}}")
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

/// The enums and the struct the construction tests build and name.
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
struct Size {
    width: i64
    height: i64
}";

/// `stmt` as the one statement of `g`, which takes an `Expr` `e` and a `Shape` `s`, beside the
/// declarations of `BUILT`: `stmt` starts at line 2, column 5.
fn in_g(stmt: &str) -> String {
    format!("fn g(e: Expr, s: Shape) {{\n    {stmt}\n}}\n{BUILT}\nfn main() {{}}")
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
            "enum E {\n    A\n    B\n}\nstruct Bq<T> {\n    v: T\n}\nfn main() {\n    let x = 3\n    let v = x > Bq(v: A)\n    print(v == E.A)\n}",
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
