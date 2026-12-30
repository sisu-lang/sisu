//! W0012: a function, method, class, enum or constant that no live code uses. W0013: a field
//! that no live code reads, or a variant that no live code builds. W0014: a local or a parameter
//! that nothing reads.

use std::fmt::Write as _;

use super::*;
use crate::check::unused_names;

const W0012: Code = Code::UnusedItem;
const W0013: Code = Code::UnusedMember;
const W0014: Code = Code::UnusedVariable;

#[test]
fn chained_calls_should_be_cited_in_check_order_when_they_start_at_one_place() {
    judge_unused();
    // Each call of the chain starts at `node`, and the innermost call is checked first.
    let src = "struct Node {\n    n: i64\n    fn next(self) -> Node {\n        self\n    }\n}\nfn old_report(node: Node) {\n    print(node.next().next().next().next().n)\n}\nfn main() {\n    print(Node(n: 1).n)\n}";
    let (_, ds) = checked(src);
    let cited: Vec<Vec<&str>> = (ds.iter())
        .map(|d| d.secondary().iter().map(|(s, _)| &src[s.range()]).collect())
        .collect();
    assert_eq!(
        cited,
        [
            vec![
                "node.next()",
                "node.next().next()",
                "node.next().next().next()"
            ],
            vec![],
        ]
    );
}

/// `is_judged` names the warnings that the checker keeps back when a program has an error. The
/// program has a dead function, a field that nothing reads and an unused variable.
#[test]
fn is_judged_should_name_the_warnings_that_an_error_stops() {
    judge_unused();
    let src = "struct P {\n    x: i64\n}\nfn dead() {}\nfn main() {\n    let _p = P(x: 1)\n    let u = 1\n}";
    // In order of position: the field, the function, the variable.
    let found: Vec<Code> = diags(src).iter().map(Diagnostic::code).collect();
    assert_eq!(found, [W0013, W0012, W0014], "no error");
    let found = diags(&src.replace("let u = 1", "let u: i64 = \"a\""));
    assert!(
        !found.is_empty() && !found.iter().any(is_judged),
        "{found:?}"
    );
}

/// `body`, its lines indented, as the body of `f`, which `main` calls.
fn in_f(body: &str) -> String {
    let body: String = body.lines().flat_map(|line| ["    ", line, "\n"]).collect();
    format!("fn f() {{\n{body}}}\nfn main() {{\n    f()\n}}")
}

/// `body`, its lines indented, as the body of `area`, which `main` calls.
fn in_area(body: &str) -> String {
    let body: String = body.lines().flat_map(|line| ["    ", line, "\n"]).collect();
    format!("fn area(w: i64, h: i64) -> i64 {{\n{body}}}\nfn main() {{\n    print(area(1, 2))\n}}")
}

/// Asserts that `src` gives one W0014, at `pos`, with no fix.
fn unread_without_fix(src: &str, pos: (usize, usize, &str)) {
    let d = diagnostic(src, W0014, pos, &[]);
    assert!(fixes(src, &d).is_empty(), "{d:?}");
}

/// Asserts that `src` gives one W0014, at `pos`, whose one safe fix replaces the name with `_`.
fn unread_with_fix(src: &str, pos: (usize, usize, &str)) -> Diagnostic {
    let d = diagnostic(src, W0014, pos, &[]);
    assert_eq!(
        fixes(src, &d),
        [(true, vec![(pos.0, pos.1, pos.2, "_".to_string())])]
    );
    d
}

#[test]
fn let_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_f("let x = 1"), (2, 9, "x"));
}

#[test]
fn pattern_name_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_with_fix(
        "enum Expr {\n    Add(i64, i64)\n    Num(i64)\n}\nfn f(e: Expr) -> i64 {\n    match e {\n        Add(a, b) => a\n        Num(n) => n\n    }\n}\nfn main() {\n    print(f(Expr.Num(1)) + f(Expr.Add(1, 2)))\n}",
        (7, 16, "b"),
    );
}

#[test]
fn if_let_name_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_with_fix(
        "fn f(o: i64?) {\n    if let v = o { print(1) }\n}\nfn main() {\n    f(None)\n}",
        (2, 12, "v"),
    );
}

#[test]
fn compound_assign_should_not_read_its_target() {
    judge_unused();
    // `diagnostic` asserts the one diagnostic, so no W0002 either.
    unread_without_fix(&in_f("let mut n = 0\nn += 1"), (2, 13, "n"));
}

#[test]
fn element_write_should_not_read_its_array() {
    judge_unused();
    unread_without_fix(&in_f("let mut xs = [1]\nxs[0] = 2"), (2, 13, "xs"));
}

#[test]
fn parameter_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_area("w * w"), (1, 17, "h"));
}

#[test]
fn main_parameter_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix("fn main(args: [string]) {\n    print(1)\n}", (1, 9, "args"));
}

#[test]
fn underscore_function_should_judge_its_locals() {
    judge_unused();
    unread_without_fix(
        "fn _old_report() {\n    let t = 1\n}\nfn main() {}",
        (2, 9, "t"),
    );
}

#[test]
fn for_fix_should_leave_a_clean_program() {
    judge_unused();
    let src = in_f("for i in 0..3 { print(1) }");
    let d = unread_with_fix(&src, (2, 9, "i"));
    clean(&applied(&src, &d));
}

#[test]
fn shadowed_local_should_warn_when_nothing_reads_it() {
    judge_unused();
    unread_without_fix(&in_f("let x = 1\nlet x = 2\nprint(x)"), (2, 9, "x"));
}

#[test]
fn or_pattern_fix_should_edit_every_alternative() {
    judge_unused();
    let src = "enum Op {\n    Add(i64, i64)\n    Sub(i64, i64)\n}\nfn f(o: Op) -> i64 {\n    match o {\n        Add(a, b) | Sub(a, b) => a\n    }\n}\nfn main() {\n    print(f(Op.Add(1, 2)) + f(Op.Sub(3, 4)))\n}";
    let d = diagnostic(src, W0014, (7, 16, "b"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(
            true,
            vec![(7, 16, "b", "_".to_string()), (7, 28, "b", "_".to_string())]
        )]
    );
    clean(&applied(src, &d));
}

/// An `any` type that live code names uses its interface: in a signature, in the type of a field
/// or a payload of a type that is built, in the type that an alias gives, in a requirement of a
/// used interface, and in an associated type of a conformance.
#[test]
fn interface_should_not_warn_when_live_code_names_it_in_an_any_type() {
    judge_unused();
    let named = "interface Named {\n    fn name(self) -> string\n}\n";
    for (row, rest) in [
        (
            "parameter",
            "fn show(x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(show(None)) }",
        ),
        (
            "return type",
            "fn mk() -> (any Named)? { None }\nfn main() { let _x = mk() }",
        ),
        (
            "method of a class",
            "struct B {\n    fn get(self, x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\n}\nfn main() { print(B().get(None)) }",
        ),
        (
            "method of an extend block",
            "struct B {}\nextend B {\n    fn get(self, x: (any Named)?) -> i64 { if let _ = x { 1 } else { 0 } }\n}\nfn main() { print(B().get(None)) }",
        ),
        (
            "field of a built class",
            "struct H { n: (any Named)? }\nfn main() { let h = H(n: None)\nprint(h.n == None) }",
        ),
        (
            "payload of a built enum",
            "enum E { A((any Named)?) }\nfn main() { let _e = E.A(None) }",
        ),
        (
            "alias in a body",
            "type A = any Named\nfn main() { let _x: A? = None }",
        ),
        (
            "alias in a parameter",
            "type A = any Named\nfn f(x: A?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(f(None)) }",
        ),
        (
            "requirement of a used interface",
            "interface Box {\n    fn get(self) -> (any Named)?\n}\nfn f(x: (any Box)?) -> i64 { if let _ = x { 1 } else { 0 } }\nfn main() { print(f(None)) }",
        ),
        (
            "associated type of a conformance that a method does not name",
            "interface Src {\n    type Item\n}\nstruct B: Src {\n    type Item = (any Named)?\n}\nfn main() { let _b = B() }",
        ),
    ] {
        let src = format!("{named}{rest}");
        let ds = found(&src);
        // `Src` is no use of a conformance, so it is the one warning of the last row.
        let named_warned = ds.iter().any(|d| d.0 == W0012 && d.1 == (1, 11));
        assert!(!named_warned, "{row}: {ds:?}");
    }
}

/// An interface of the prelude is out of the user's sight: nothing in it is unused, as nothing
/// else in the prelude is.
#[test]
fn prelude_interface_should_not_warn_when_nothing_uses_it() {
    judge_unused();
    let prelude = prelude_program("interface Stock {\n    fn stock(self) -> i64\n}\n");
    let src = "fn main() {}";
    let (_, ds) = check(&parse_ok(src), &prelude, src, &[]);
    assert!(ds.is_empty(), "{ds:?}");
}

/// How many types the W0013 walk of `dbg` read for `src`, which holds a field that nothing reads.
fn shown_visits(src: &str) -> usize {
    judge_unused();
    unused_names::SHOWN_VISITS.set(0);
    let ds = diags(src);
    assert!(
        ds.iter().any(|d| d.code() == W0013),
        "the program should hold a field that nothing reads: {ds:?}"
    );
    unused_names::SHOWN_VISITS.get()
}

/// The chain `E0<T>` to `E{n-1}<T>`: `Ek` has the variants `A([E(k+1)<[T]>])` and
/// `B(E(k+1)<T?>)`, so the instances of the next enum double at each level. The last enum holds
/// the class `P` and the parameter. `main` builds `E0<i64>` and shows it with `dbg`.
fn enum_chain(n: usize) -> String {
    let mut src = String::from("struct P {\n    x: i64\n}\n");
    for k in 0..n - 1 {
        let next = k + 1;
        writeln!(
            src,
            "enum E{k}<T> {{\n    A([E{next}<[T]>])\n    B(E{next}<T?>)\n    Z\n}}"
        )
        .expect("writing to a `String` should succeed");
    }
    let last = n - 1;
    writeln!(src, "enum E{last}<T> {{\n    A(P)\n    B(T)\n}}")
        .expect("writing to a `String` should succeed");
    src + "fn main() {\n    let _p = P(x: 1)\n    let e: E0<i64> = E0.Z\n    dbg(e)\n}"
}

/// The walk reads the structure of the operand and each enum declaration once, not the instances
/// that the declarations make, which double at each level of the chain. Each level costs 5: 3 types
/// that the walk reads and 2 payloads that the declaration walk pushes. A second walk of a
/// declaration pushes its payloads again, so the count grows with the instances.
#[test]
fn shown_by_dbg_should_visit_each_enum_declaration_once() {
    let (short, long) = (6, 12);
    let (few, many) = (
        shown_visits(&enum_chain(short)),
        shown_visits(&enum_chain(long)),
    );
    assert!(
        many - few <= 5 * (long - short),
        "{few} types for {short} enums and {many} types for {long} enums"
    );
    assert!(many > few, "each enum should be read: {few} and {many}");
}

/// The chain `S0<T>` to `S{n-1}<T>` of structs, as `class_chain` is of classes. `Sk` holds
/// `[S(k+1)<[T]>]` and `[S(k+1)<T?>]`. So the instances of the next struct double at each level.
/// The last struct holds `T`. `Unread` is built and nothing reads its field `u`, so the walk runs.
/// `main` builds `S0<i64>` and shows it with `body`.
fn struct_chain(n: usize, body: &str) -> String {
    let mut src = String::new();
    for k in 0..n - 1 {
        let next = k + 1;
        writeln!(
            src,
            "struct S{k}<T> {{\n    a: [S{next}<[T]>]\n    b: [S{next}<T?>]\n}}"
        )
        .expect("writing to a `String` should succeed");
    }
    let last = n - 1;
    writeln!(src, "struct S{last}<T> {{\n    x: T\n}}")
        .expect("writing to a `String` should succeed");
    src + "struct Unread { u: i64 }\n"
        + &format!(
            "fn main() {{\n    let _u = Unread(u: 1)\n    let s: S0<i64> = S0(a: [], b: [])\n    {body}\n}}"
        )
}

/// The struct `W<T>` of `n` fields, and one generic constructor `mk`. `main` prints `n` instances
/// of `W`. Their type arguments are `i64` in `n` different arrays. `Unread` is built and nothing
/// reads its field.
fn wide_instances(n: usize) -> String {
    let fields: Vec<String> = (0..n).map(|k| format!("f{k}: T")).collect();
    let labels: Vec<String> = (0..n).map(|k| format!("f{k}: x")).collect();
    let mut src = format!("struct W<T> {{ {} }}\n", fields.join("; "));
    writeln!(src, "fn mk<T>(x: T) -> W<T> {{ W({}) }}", labels.join(", "))
        .expect("writing to a `String` should succeed");
    writeln!(
        src,
        "struct Unread {{ u: i64 }}\nfn main() {{\n    let _u = Unread(u: 1)"
    )
    .expect("writing to a `String` should succeed");
    for k in 0..n {
        writeln!(src, "    print(mk({}1{}))", "[".repeat(k), "]".repeat(k))
            .expect("writing to a `String` should succeed");
    }
    src + "}"
}

/// The walk reads a declaration once for all its printed instances. So a wide declaration with
/// many instances costs the sum of their sizes, not their product.
#[test]
fn shown_walk_should_read_a_wide_declaration_once_for_all_its_instances() {
    let visits = |n| shown_visits(&wide_instances(n));
    assert_near_linear(visits(10), visits(20), visits(30));
}

/// The walk of a shown struct reads the structure of the operand and each struct declaration once.
/// It does not read the instances that the declarations make, which double at each level of the
/// chain. This holds for a generated `print`, for `==` and for `dbg`.
#[test]
fn shown_walk_should_visit_each_struct_declaration_once() {
    for body in ["print(s)", "dbg(s)"] {
        let visits = |n| shown_visits(&struct_chain(n, body));
        assert_near_linear(visits(20), visits(40), visits(60));
    }
    // The proof of a generated `==` grows with the instances, so this chain is shorter.
    let visits = |n| shown_visits(&struct_chain(n, "print(s == s)"));
    assert_near_linear(visits(4), visits(8), visits(12));
}

/// The places of every secondary label in the warning of the item `item`, as (line, column): the
/// type that names it and each cited use.
fn secondaries_at(src: &str, item: &str) -> Vec<(usize, usize)> {
    let (_, ds) = checked(src);
    let mut warnings = ds
        .iter()
        .filter(|d| d.code() == W0012 && &src[d.span().range()] == item);
    let d = warnings.next().expect("the item should get a W0012");
    assert!(warnings.next().is_none(), "one W0012 for `{item}`");
    d.secondary()
        .iter()
        .map(|(span, _)| at(src, *span))
        .collect()
}

/// A row of the table below: the program, the item, and the places of its secondary labels.
type NamedRow = (&'static str, String, &'static str, Vec<(usize, usize)>);

/// A struct or an enum that nothing builds gets a label at the earliest type that names it. The
/// name is outside the item's own declaration. So the help can say that a deletion of the item
/// takes that type with it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "a table of rows, each one program and its labels"
)]
fn an_unbuilt_type_that_a_type_names_should_point_at_the_name() {
    judge_unused();
    let c = "struct C {\n    n: i64\n}\n";
    let e = "enum E {\n    A\n}\n";
    let main = "fn main() {}";
    let rows: Vec<NamedRow> = vec![
        (
            "a live function",
            format!(
                "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 9)],
        ),
        (
            "a dead function",
            format!("{c}fn f(x: C) -> i64 {{\n    x.n\n}}\n{main}"),
            "C",
            vec![(4, 9)],
        ),
        (
            "an alias",
            format!("{c}type B = C\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an alias of an alias",
            format!("{c}type A = C\ntype B = A\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "a generic struct in an alias",
            format!("struct C<T> {{\n    n: T\n}}\ntype B = C<i64>\n{main}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an enum in an alias",
            format!("{e}type B = E\n{main}"),
            "E",
            vec![(4, 10)],
        ),
        (
            "an alias that a live function names",
            format!(
                "{c}type B = C\nfn f(x: B?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 10)],
        ),
        (
            "its own field",
            format!("struct C {{\n    next: [C]\n}}\n{main}"),
            "C",
            vec![],
        ),
        (
            "its own method",
            format!("enum E {{\n    A\n    fn g(self) -> E {{\n        E.A\n    }}\n}}\n{main}"),
            "E",
            vec![(4, 9)],
        ),
        (
            "its own extend block",
            format!(
                "{c}extend C {{\n    fn g(self) -> i64 {{\n        1\n    }}\n    fn h(self) -> C? {{\n        None\n    }}\n}}\n{main}"
            ),
            "C",
            vec![],
        ),
        (
            "a type argument of a call",
            format!("{c}fn g<T>() -> i64 {{\n    1\n}}\nfn main() {{\n    print(g<C>())\n}}"),
            "C",
            vec![(8, 13)],
        ),
        (
            "a typed let",
            format!("{c}fn main() {{\n    let x: C? = None\n    print(x == None)\n}}"),
            "C",
            vec![(5, 12)],
        ),
        (
            "an interface requirement",
            format!("{c}interface I {{\n    fn g(self) -> C?\n}}\n{main}"),
            "C",
            vec![(5, 19)],
        ),
        (
            "an array of optionals",
            format!("{c}fn f(x: [C?]) -> i64 {{\n    1\n}}\nfn main() {{\n    print(f([]))\n}}"),
            "C",
            vec![(4, 10)],
        ),
        (
            "an alias with a parameter",
            format!("{c}type A<T> = [T]\ntype B = A<C>\n{main}"),
            "C",
            vec![(5, 12)],
        ),
        (
            "a method of another struct",
            format!(
                "{c}struct D {{\n    n: i64\n    fn g(self, x: C) -> i64 {{\n        1\n    }}\n}}\nfn main() {{\n    print(D(n: 1).n)\n}}"
            ),
            "C",
            vec![(6, 19)],
        ),
        (
            "the first of two names",
            format!(
                "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\ntype B = C\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 9)],
        ),
        (
            "an alias before the function",
            format!(
                "{c}type B = C\nfn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    print(f(None))\n}}"
            ),
            "C",
            vec![(4, 10)],
        ),
    ];
    for (row, src, item, want) in rows {
        assert_eq!(secondaries_at(&src, item), want, "{}", named(row));
    }
    // A struct that live code builds gets no warning, whatever names it.
    clean_row(
        "a built struct",
        &format!(
            "{c}fn f(x: C?) -> bool {{\n    x == None\n}}\nfn main() {{\n    let c = C(n: 1)\n    print(c.n)\n    print(f(c))\n}}"
        ),
    );
    // The label comes with the cited use: the type names `E` and the dead function builds it.
    let src = format!("{e}fn f() -> E {{\n    E.A\n}}\n{main}");
    assert_eq!(
        found(&src),
        [
            (W0012, (1, 6), vec![(4, 11), (5, 5)]),
            (W0012, (4, 4), vec![])
        ]
    );
}

/// The W0013 of `src`.
fn unread_fields(src: &str) -> Vec<Found> {
    found(src).into_iter().filter(|f| f.0 == W0013).collect()
}

/// A struct that generated code shows has each field read, through `print` and through a generic
/// call with a `Display` bound. `dbg` shows a field too, and that is not a read: its warning names
/// the `dbg`.
#[test]
fn shown_type_should_count_a_field_as_read() {
    judge_unused();
    // GIVEN a struct whose field no code reads by name
    let decl = "struct Point {\n    x: i64\n}\nfn show<T: Display>(t: T) {\n    print(t)\n}\n";
    for body in ["print(p)", "show(p)"] {
        // WHEN the value is shown by generated code
        let src = format!("{decl}fn main() {{\n    let p = Point(x: 1)\n    {body}\n}}");
        // THEN the field is read
        assert_eq!(unread_fields(&src), [], "{body}");
    }
    let src = format!("{decl}fn main() {{\n    let p = Point(x: 1)\n    dbg(p)\n}}");
    assert_eq!(unread_fields(&src), [(W0013, (2, 5), vec![(9, 5)])]);
}

/// A call may show its type argument, so each field of a struct that is the type argument is
/// read. This holds when a join decides the type after the call, whether the argument is an
/// optional of the variable or the bare variable.
#[test]
fn field_should_count_as_read_through_an_inferred_type_argument() {
    judge_unused();
    // GIVEN a call whose type argument is an open variable until the array's join gives it `Point`
    let decl = "struct Point {\n    x: i64\n}\n";
    for (calls, body) in [
        (
            "fn id<T>(v: T) -> T { v }\n\
            fn first<T>(_xs: [T]) -> T? { None }\n\
            fn make<T>(_c: bool) -> [T] { [] }\n",
            "let _a = [id(first(make(true))), Point(x: 1)]",
        ),
        (
            "fn mk<T>(_c: bool) -> T { panic(\"x\") }\n",
            "let a = [mk(true), Point(x: 1)]\n    print(a.len())",
        ),
    ] {
        // WHEN the program is checked
        let src = format!("{decl}{calls}fn main() {{\n    {body}\n}}");
        // THEN the field `x` is read
        assert_eq!(unread_fields(&src), [], "{body}");
    }
}

/// `dbg` shows a field that a join types after the call, and that is not a read: the warning
/// names the `dbg`, as it does for a type that is known at the call.
#[test]
fn dbg_should_label_a_field_when_a_join_decides_its_type() {
    judge_unused();
    // GIVEN a `dbg` of an empty array whose element type the array's join decides
    let src = "struct Point {\n    x: i64\n}\nfn main() {\n    let a = [dbg([]), [Point(x: 1)]]\n    print(a.len())\n}";
    // WHEN the program is checked
    // THEN the field `x` is not read, and the warning names the `dbg`
    assert_eq!(unread_fields(src), [(W0013, (2, 5), vec![(5, 14)])]);
}
