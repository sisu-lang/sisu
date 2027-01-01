//! Interface declarations: their requirements and inheritance, `Self`, the names that may stand
//! where an interface or a type belongs, and the closure of a bound's inherited interfaces.

use std::fmt::Write as _;

use super::*;
use crate::check::cycle;
use crate::check::interface::{Bound, nests_within};
use crate::conformance::CHOICE_DEPTH_LIMIT;

/// The interfaces and classes the rows name, and an empty `main`, after the line a row tests,
/// which is line 1 (a row of several lines moves them down).
const DECLS: &str = "interface Shape {\n    fn area(self) -> f64\n}\ninterface Named {\n    fn name(self) -> string\n}\ninterface Convert<T> {\n    fn convert(self) -> T\n}\ninterface Pair2<A, B> {\n    fn first(self) -> A\n}\ninterface Same {\n    fn same(self, other: Self) -> bool\n}\nstruct Circle {\n    r: f64\n}\nstruct Box<T> {\n    value: T\n}\nstruct Stack<T> {\n    items: [T]\n}\nfn main() {}";

/// `line` on line 1, then `DECLS`.
fn with_decls(line: &str) -> String {
    format!("{line}\n{DECLS}")
}

#[test]
fn an_unknown_type_should_offer_a_similar_interface() {
    let src = with_decls("fn g() {\n    let x: Shap = 1\n}");
    let d = diagnostic(&src, Code::UnknownType, (2, 12, "Shap"), &[]);
    assert_eq!(
        fixes(&src, &d),
        [(false, vec![(2, 12, "Shap", "Shape".to_string())])]
    );
}

/// An interface that inherits one twice, with a parameter and with a type, doubles the closure of
/// its arguments at each level. The check for a requirement declared again reads the interfaces
/// alone: it visits each inherited interface once per interface, `n (n - 1) / 2` in all.
#[test]
fn inherited_requirements_should_be_found_without_arguments() {
    let visits = |levels: usize| {
        let chain = (1..levels)
            .map(|k| {
                format!(
                    "interface L{k}<P0, P1>: L{p}<P0, P1>, L{p}<i64, P1> {{}}\n",
                    p = k - 1
                )
            })
            .collect::<Vec<String>>()
            .concat();
        let src = format!("interface L0<P0, P1> {{\n    fn r(self)\n}}\n{chain}fn main() {{}}");
        INHERIT_VISITS.set(0);
        clean(&src);
        INHERIT_VISITS.get()
    };
    // `Ord` inherits `Eq`: one visit more.
    assert_eq!(visits(12), 66 + 1);
    assert_eq!(visits(24), 276 + 1);
}

/// A requirement adds its own type parameters to the scope of its interface and drops them, so
/// the work grows with the parameters and the requirements, not with their product: one step to
/// index each parameter, and one for each type name that is looked up. Each of the two loops of
/// pass 1b sets the scope of an interface up once.
#[test]
fn the_scope_of_an_interface_should_cost_steps_linear_in_its_parameters() {
    let steps = |n: usize| {
        let params: Vec<_> = (0..n).map(|i| format!("T{i}")).collect();
        let requirements = (0..n)
            .map(|i| format!("    fn r{i}<U{i}>(self, u: U{i}) -> T{i}\n"))
            .collect::<Vec<String>>()
            .concat();
        let src = format!(
            "interface Wide<{}> {{\n{requirements}}}\nfn main() {{}}",
            params.join(", ")
        );
        PARAM_STEPS.set(0);
        clean(&src);
        PARAM_STEPS.get()
    };
    // 2 + 2n to index `Self` and the parameters in the two loops, then 3 for each requirement.
    assert_eq!(steps(32), 162 + LANG_PARAM_STEPS);
    assert_eq!(steps(64), 322 + LANG_PARAM_STEPS);
}

/// The interfaces a bound gives: itself, then what it inherits, each once, with the arguments
/// copied from the bound or from the receiver.
#[test]
fn a_bound_should_give_each_inherited_interface_once() {
    let src = "interface C<X> {}\ninterface A<X>: C<X> {}\ninterface B<X>: C<X> {}\ninterface D<X>: A<X>, B<X> {}\ninterface E<X, Y>: C<Y>, C<i64> {}\ninterface F: C<Self> {}\ninterface Loop<X>: Loop2<X> {}\ninterface Loop2<X>: Loop<X> {}\nfn main() {}";
    let t = |name| Type::intern(TypeKind::Param(Symbol::intern(name), 0));
    let (i64s, strs) = (Type::I64, Type::STRING);
    let receiver = t("R");
    // `D<string>` gives `D`, `A` and `B`, and `C<string>` once.
    assert_eq!(
        closure(src, &[("D", &[strs])], receiver),
        [
            ("D", vec![strs]),
            ("A", vec![strs]),
            ("B", vec![strs]),
            ("C", vec![strs])
        ]
    );
    // An argument is copied by place, and one without a parameter stays.
    assert_eq!(
        closure(src, &[("E", &[strs, i64s])], receiver),
        [("E", vec![strs, i64s]), ("C", vec![i64s])]
    );
    // `Self` is the receiver.
    assert_eq!(
        closure(src, &[("F", &[])], receiver),
        [("F", vec![]), ("C", vec![receiver])]
    );
    // Several bounds give the interfaces they share once, each bound with those it inherits.
    assert_eq!(
        closure(
            src,
            &[("A", &[strs]), ("B", &[strs]), ("A", &[strs])],
            receiver
        ),
        [("A", vec![strs]), ("C", vec![strs]), ("B", vec![strs])]
    );
    // A cycle ends.
    assert_eq!(
        closure(src, &[("Loop", &[i64s])], receiver),
        [("Loop", vec![i64s]), ("Loop2", vec![i64s])]
    );
}

/// The interfaces of `bounds`, each an interface and its arguments, as `interfaces_of` finds them
/// for `receiver`: each with its name and arguments.
fn closure(
    src: &str,
    bounds: &[(&str, &[Type])],
    receiver: Type,
) -> Vec<(&'static str, Vec<Type>)> {
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let items: Vec<&ast::Item> = program.items.iter().collect();
    checker.collect_names(&items, items.len(), &program.broken);
    checker.interface_signatures(&items);
    let bounds: Vec<Bound> = bounds
        .iter()
        .map(|&(name, args)| {
            let Some(Declared::Known(interface)) = checker.names.interface(Symbol::intern(name))
            else {
                panic!("{name} should be an interface");
            };
            Bound::plain(interface, TypeArgs::intern(args), Span::new(0, 0))
        })
        .collect();
    let mut out = Vec::new();
    checker
        .interfaces_of(receiver, &bounds, &mut out, &mut FxHashSet::default())
        .expect("the closure rows should fit the limit");
    out.into_iter()
        .map(|(id, args)| {
            (
                checker.interfaces[id.0].name.name.as_str(),
                args.get().to_vec(),
            )
        })
        .collect()
}

/// The interfaces the conformance rows use. A row is a whole program, and these follow it, so
/// that a position in the row is its own line and column.
const SHAPES: &str = "interface Shape {\n    fn area(self) -> f64\n}\ninterface Named {\n    fn name(self) -> string\n}\ninterface Same {\n    fn same(self, other: Self) -> bool\n}\ninterface Solid: Named {\n    fn volume(self) -> f64\n}\ninterface Label {\n    fn name(self) -> string\n}\ninterface Code {\n    fn name(self) -> i64\n}\ninterface Keep {\n    fn keep<U>(self, x: U) -> U\n}\n";

/// `row`, a program, then the interfaces.
fn with_shapes(row: &str) -> String {
    format!("{row}\n{SHAPES}")
}

/// The interface of the method that the first `let` of `main` that calls one initializes from,
/// through the `Wrap` that an optional adds; `None` for a method that no block declares.
fn called_interface(src: &str) -> Option<String> {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("the program should check");
    let main = (program.functions.iter().find(|f| f.name == "main")).expect("a main");
    for stmt in &main.body.stmts {
        let tir::Stmt::Let { init, .. } = stmt else {
            continue;
        };
        let mut init = init;
        while let tir::ExprKind::Wrap(inner) = &init.kind {
            init = inner;
        }
        if let tir::ExprKind::Call { func, .. } = init.kind {
            let conformance = program.functions[func.0].conformance;
            return conformance.map(|(interface, _)| program.interfaces[interface.0].name.clone());
        }
    }
    panic!("main should call a method in a `let`");
}

/// The type that the call's context expects picks the block when more than one has the method:
/// the only one that returns it, or, under an optional, the only one that returns its payload.
#[test]
fn the_expected_type_should_pick_the_conformance_block() {
    let program = |binding: &str| {
        with_shapes(&format!(
            "struct Circle {{\n    r: f64\n}}\nextend Circle: Label {{\n    fn name(self) -> string {{ \"label\" }}\n}}\nextend Circle: Code {{\n    fn name(self) -> i64 {{ 7 }}\n}}\nfn main() {{\n    let c = Circle(r: 1.0)\n    {binding}\n}}"
        ))
    };
    for (binding, expected) in [
        ("let s: string = c.name()", "Label"),
        ("let k: i64 = c.name()", "Code"),
        ("let o: string? = c.name()", "Label"),
        ("let o: i64? = c.name()", "Code"),
    ] {
        assert_eq!(
            called_interface(&program(binding)).as_deref(),
            Some(expected),
            "{binding}"
        );
    }
}

/// A second conformance that does not write what the first lacks leaves the first's report: the
/// first still fails when the second is removed.
#[test]
fn a_conformance_that_its_duplicate_does_not_meet_should_keep_both_reports() {
    for (row, src, expected) in [
        (
            "two listings and no method",
            "struct C: Shape, Shape {}\nfn main() {}",
            vec![
                (Code::ConformanceBody, (1, 11)),
                (Code::ConformsTwice, (1, 18)),
            ],
        ),
        (
            "a list and an empty block",
            "struct C: Shape {}\nextend C: Shape {}\nfn main() {}",
            vec![
                (Code::ConformanceBody, (1, 11)),
                (Code::ConformsTwice, (2, 11)),
            ],
        ),
        (
            "a block for one instance",
            "struct Box<T>: Shape {}\nextend Box<i64>: Shape {\n    fn area(self) -> f64 { 1.0 }\n}\nfn main() {}",
            vec![
                (Code::ConformanceBody, (1, 16)),
                (Code::ConformsTwice, (2, 18)),
            ],
        ),
        (
            "a block with a bound",
            "struct Box<T>: Shape {}\nextend<U: Named> Box<U>: Shape {\n    fn area(self) -> f64 { 1.0 }\n}\nfn main() {}",
            vec![
                (Code::ConformanceBody, (1, 16)),
                (Code::ConformsTwice, (2, 26)),
            ],
        ),
        // The block covers every `Box`, but gives other interface arguments: `Box<f64>` has no
        // `conv`.
        (
            "a block with other interface arguments",
            "interface Conv<T> {\n    fn conv(self) -> T\n}\nstruct Box<T>: Conv<T> {}\nextend<U> Box<U>: Conv<i64> {\n    fn conv(self) -> i64 { 1 }\n}\nfn main() {}",
            vec![
                (Code::ConformanceBody, (4, 16)),
                (Code::ConformsTwice, (5, 19)),
            ],
        ),
    ] {
        codes_row(row, &with_shapes(src), &expected);
    }
}

/// The method a call takes is the body's, or a plain block's, though blocks of conformances have
/// a method of the name.
#[test]
fn a_types_own_method_should_be_the_one_called_beside_conformance_blocks() {
    let blocks = "extend Circle: Label {\n    fn name(self) -> string { \"label\" }\n}\nextend Circle: Code {\n    fn name(self) -> i64 { 7 }\n}\n";
    let main = "fn main() {\n    let c = Circle(r: 1.0)\n    let s = c.name()\n}";
    for own in [
        "struct Circle {\n    r: f64\n    fn name(self) -> string { \"body\" }\n}\n",
        "struct Circle {\n    r: f64\n}\nextend Circle {\n    fn name(self) -> string { \"plain\" }\n}\n",
    ] {
        let src = with_shapes(&format!("{own}{blocks}{main}"));
        assert_eq!(called_interface(&src), None, "{own}");
    }
}

/// A plain block's method whose bounds fail for the receiver is no candidate: the conformance
/// block that applies answers the call. Without one, the bound is reported; with one that the
/// bounds allow, the plain method still wins.
#[test]
fn a_plain_method_whose_bounds_fail_should_not_hide_an_applicable_conformance() {
    let program = |bound: &str, receiver: &str| {
        format!(
            "interface Flag {{}}\ninterface Get {{\n    fn get(self) -> i64\n}}\nstruct Box<T> {{\n    value: T\n}}\nstruct Node {{}}\nstruct Mark: Flag {{}}\nextend<T: {bound}> Box<T> {{\n    fn get(self) -> i64 {{ 1 }}\n}}\nextend Box<Node>: Get {{\n    fn get(self) -> i64 {{ 2 }}\n}}\nfn main() {{\n    let n = Box(value: {receiver}).get()\n}}"
        )
    };
    let src = program("Flag", "Node()");
    assert_eq!(called_interface(&src).as_deref(), Some("Get"));
    // The receiver meets the bound: the plain method is the type's own.
    assert_eq!(called_interface(&program("Flag", "Mark()")), None);
    // No conformance covers the receiver: the bound is reported at the call.
    // The same call as the argument of a generic call: the plain method has no type parameter of
    // its own, so only the conformance's makes the call wait for the other argument.
    clean(
        "interface Flag {}\ninterface Get2 {\n    fn get<U>(self) -> [U]\n}\nstruct Box<T> {\n    value: T\n}\nstruct Node {}\nextend<T: Flag> Box<T> {\n    fn get(self) -> i64 { 1 }\n}\nextend Box<Node>: Get2 {\n    fn get<U>(self) -> [U] { [] }\n}\nfn take<T>(x: T, y: T) -> T {\n    x\n}\nfn main() {\n    let n = take(Box(value: Node()).get(), [1]).len()\n}",
    );
    let src = program("Flag", "Mark()").replace("Box<Node>: Get", "Box<Mark>: Get");
    assert_eq!(called_interface(&src), None);
    let src = src.replace("Mark()).get()", "Node()).get()");
    codes(&src, &[(Code::NotConform, (17, 13))]);
}

/// `row`, and an empty `main` unless it has one.
fn with_main(row: &str) -> String {
    if row.contains("fn main") {
        row.to_string()
    } else {
        format!("{row}\nfn main() {{}}")
    }
}

/// The conformances a program records: one for each type and interface, an inherited interface
/// that the list gives included, each with the methods in the order of the requirements.
#[test]
fn conformances_should_list_their_methods_in_the_order_of_the_requirements() {
    let src = with_shapes(
        "interface Both {\n    fn area(self) -> f64\n    fn perimeter(self) -> f64\n}\nstruct Circle: Both {\n    fn perimeter(self) -> f64 { 1.0 }\n    fn area(self) -> f64 { 2.0 }\n}\nstruct Ball: Solid, Named {\n    fn name(self) -> string { \"ball\" }\n    fn volume(self) -> f64 { 1.0 }\n}\nstruct Cube: Solid {\n    fn volume(self) -> f64 { 1.0 }\n    fn name(self) -> string { \"cube\" }\n}\nstruct Disc {\n    r: f64\n}\nextend Disc: Both {\n    fn perimeter(self) -> f64 { 1.0 }\n    fn area(self) -> f64 { 2.0 }\n}\nfn main() {}",
    );
    let (program, ds) = checked(&src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("the program should check");
    let mut found: Vec<(String, String, Vec<String>)> = program
        .conformances
        .iter()
        .map(|(interface, c)| {
            (
                program.interfaces[interface.0].name.clone(),
                program.type_name(c.target),
                c.methods
                    .iter()
                    .map(|f| program.functions[f.0].name.clone())
                    .collect(),
            )
        })
        .collect();
    found.sort();
    let want = |interface: &str, ty: &str, methods: &[&str]| {
        (
            interface.to_string(),
            ty.to_string(),
            methods.iter().map(ToString::to_string).collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        found,
        [
            want("Both", "Circle", &["Circle.area", "Circle.perimeter"]),
            want("Both", "Disc", &["Disc.area", "Disc.perimeter"]),
            want("Display", "$ArrayIter<T>", &["<iterator of T>.to_string"]),
            want(
                "Display",
                "$FilterIter<T, I>",
                &["<iterator of T>.to_string"]
            ),
            want(
                "Display",
                "$FilterSomeIter<T, I>",
                &["<iterator of T>.to_string"]
            ),
            want(
                "Display",
                "$MapIter<U, T, I>",
                &["<iterator of U>.to_string"]
            ),
            want("Display", "$TakeIter<T, I>", &["<iterator of T>.to_string"]),
            want(
                "Display",
                "$TakeWhileIter<T, I>",
                &["<iterator of T>.to_string"]
            ),
            want("Display", "Range<T>", &["Range<T>.to_string"]),
            want("Iterable", "[T]", &["[T].iter"]),
            want("Iterator", "$ArrayIter<T>", &["<iterator of T>.next"]),
            want("Iterator", "$FilterIter<T, I>", &["<iterator of T>.next"]),
            want(
                "Iterator",
                "$FilterSomeIter<T, I>",
                &["<iterator of T>.next"]
            ),
            want("Iterator", "$MapIter<U, T, I>", &["<iterator of U>.next"]),
            want("Iterator", "$TakeIter<T, I>", &["<iterator of T>.next"]),
            want(
                "Iterator",
                "$TakeWhileIter<T, I>",
                &["<iterator of T>.next"]
            ),
            want("Iterator", "Range<i64>", &["Range<i64>.next"]),
            want("Named", "Ball", &["Ball.name"]),
            want("Named", "Cube", &["Cube.name"]),
            want("Solid", "Ball", &["Ball.volume"]),
            want("Solid", "Cube", &["Cube.volume"]),
        ]
    );
}

/// A call of a method that a syntax error took poisons its function, so the program has no `tir`
/// and the checker no error: the parser's error says why. This is checked without the prelude,
/// which declares an enum of its own.
#[test]
fn a_call_of_a_method_lost_to_a_syntax_error_should_withhold_the_program() {
    for src in [
        "struct C {\n    fn f(self) {\n        let = 1\n    }\n}\nfn main() {\n    C().f()\n}",
        "enum E {\n    A\n    fn f(self) {\n        let = 1\n    }\n}\nfn main() {\n    E.A.f()\n}",
        "struct C {}\nextend C {\n    fn f(self) {\n        let = 1\n    }\n}\nfn main() {\n    C().f()\n}",
    ] {
        let lexed = crate::lexer::lex(src).expect("the source should lex");
        let parsed = crate::parser::parse(lexed, false);
        let empty = prelude_program("");
        let (program, ds) = check(&parsed.program, &empty, src, &parsed.diagnostics);
        assert!(program.is_none() && ds.is_empty(), "{src}: {ds:?}");
    }
}

/// Two blocks whose `make` has a type parameter of its own, one returning it and one an array of
/// it, and a `main` that calls it on line 16.
fn make_blocks(statement: &str) -> String {
    format!(
        "interface One {{\n    fn make<U>(self, x: U) -> U\n}}\ninterface Many {{\n    fn make<V>(self, x: V) -> [V]\n}}\nstruct C {{}}\nextend C: One {{\n    fn make<U>(self, x: U) -> U {{ x }}\n}}\nextend C: Many {{\n    fn make<V>(self, x: V) -> [V] {{ [x] }}\n}}\nfn main() {{\n    let c = C()\n    {statement}\n}}"
    )
}

/// The result of a candidate is compared after the call's type arguments replace the method's own
/// type parameters; a result that still holds a parameter cannot be told from the others.
#[test]
fn written_type_arguments_should_pick_the_conformance_block_by_its_result() {
    for (statement, expected) in [
        ("let n: i64 = c.make<i64>(1)", "One"),
        ("let a: [i64] = c.make<i64>(1)", "Many"),
        // The payload of an expected optional, when no result is the optional.
        ("let n: i64? = c.make<i64>(1)", "One"),
    ] {
        assert_eq!(
            called_interface(&make_blocks(statement)).as_deref(),
            Some(expected),
            "{statement}"
        );
    }
    for (statement, expected) in [
        // No type argument is written: the parameters are not bound, and the results are not known.
        ("let n: i64 = c.make(1)", vec![(Code::Ambiguous, (16, 20))]),
        // The results are known and the expected type is neither.
        (
            "let b: bool = c.make<i64>(1)",
            vec![(Code::Ambiguous, (16, 21))],
        ),
        // Written arguments of a wrong number leave the results unknown.
        (
            "let n: i64 = c.make<i64, i64>(1)",
            vec![(Code::Ambiguous, (16, 20))],
        ),
        // A written argument that does not resolve is reported, and the call is not also ambiguous.
        (
            "let n: i64 = c.make<Missing>(1)",
            vec![(Code::UnknownType, (16, 25))],
        ),
    ] {
        codes(&make_blocks(statement), &expected);
    }
}

/// The fix for an unused extend parameter removes the whole list when it is the only
/// parameter and the block does not name it.
#[test]
fn the_fix_of_an_unused_extend_parameter_should_take_out_the_list_when_it_is_certain() {
    let program = |block: &str| with_main(&format!("struct C {{\n    x: i64\n}}\n{block}"));
    let src = program("extend<T> C {\n}");
    let d = diagnostic(&src, Code::CannotExtend, (4, 8, "T"), &[]);
    assert_eq!(
        fixes(&src, &d),
        [(true, vec![(4, 7, "<T> ", " ".to_string())])]
    );
    fix_removes_its_code(&src, &d);
    // The list is the only text between `extend` and the target: one space stays.
    let src = program("extend<T>C {\n}");
    let d = diagnostic(&src, Code::CannotExtend, (4, 8, "T"), &[]);
    assert_eq!(applied(&src, &d), program("extend C {\n}"));
    fix_removes_its_code(&src, &d);
    // A target with arguments names its own parameters, and a parameter it does not name goes.
    let generic =
        |block: &str| with_main(&format!("struct Stack<T> {{\n    items: [T]\n}}\n{block}"));
    let src = generic("extend<T> Stack<i64> {\n}");
    let d = diagnostic(&src, Code::CannotExtend, (4, 8, "T"), &[]);
    assert_eq!(applied(&src, &d), generic("extend Stack<i64> {\n}"));
    fix_removes_its_code(&src, &d);
    // Another use of the name, a second parameter and a comment each leave the list in place.
    for block in [
        "extend<T> C {\n    fn keep(self, x: T) -> T { x }\n}",
        "extend<T, U> C {\n}",
        "extend<T // why\n> C {\n}",
    ] {
        let src = program(block);
        let (_, ds) = checked(&src);
        assert!(ds.iter().all(|d| d.fixes().is_empty()), "{block}: {ds:?}");
    }
}

/// An extension's method is checked against the fields of its class through the class's field
/// index. Each of the `n` methods takes one lookup, and not a scan of the `n` fields.
#[test]
fn extension_methods_should_read_the_fields_of_their_class_once() {
    let indexed = |n: usize| {
        let fields: Vec<String> = (0..n).map(|i| format!("    f{i}: i64\n")).collect();
        let methods: Vec<String> = (0..n)
            .map(|i| format!("    fn m{i}(self) {{}}\n"))
            .collect();
        let (fields, methods) = (fields.concat(), methods.concat());
        let src = format!("struct C {{\n{fields}}}\nextend C {{\n{methods}}}\nfn main() {{}}");
        FIELD_LOOKUPS.set(0);
        clean("fn main() {}");
        let base = FIELD_LOOKUPS.get();
        FIELD_LOOKUPS.set(0);
        clean(&src);
        FIELD_LOOKUPS.get() - base
    };
    assert_eq!(indexed(32), 32);
    assert_eq!(indexed(64), 64);
}

/// The interfaces that one declaration lists share one visited set: each listed interface costs a
/// step, and the steps do not grow with the interfaces listed before it.
#[test]
fn a_declaration_should_close_its_listed_interfaces_in_one_walk() {
    let steps = |n: usize| {
        let interfaces: Vec<String> = (0..n).map(|i| format!("interface I{i} {{}}\n")).collect();
        let listed: Vec<String> = (0..n).map(|i| format!("I{i}")).collect();
        let src = format!(
            "{}struct C: {} {{}}\nfn main() {{}}",
            interfaces.concat(),
            listed.join(", ")
        );
        CLOSURE_STEPS.set(0);
        clean("fn main() {}");
        let base = CLOSURE_STEPS.get();
        CLOSURE_STEPS.set(0);
        clean(&src);
        CLOSURE_STEPS.get() - base
    };
    assert_eq!(steps(32), 32);
    assert_eq!(steps(64), 64);
}

/// The check of choices reads each conformance and each choice a fixed number of times, whatever
/// else the program holds: `n` classes that choose one type each, `n` blocks that do, and one
/// class that chooses `n` types of one interface. The reads of `2n` are at most twice those of `n`.
#[test]
fn the_checks_of_choices_should_read_each_conformance_and_choice_a_fixed_number_of_times() {
    let steps = |src: String| {
        CHOICE_STEPS.set(0);
        clean(&src);
        CHOICE_STEPS.get()
    };
    let classes = |n: usize| {
        let each: Vec<String> = (0..n)
            .map(|i| format!("struct C{i}: Source {{\n    type Item = i64\n}}\n"))
            .collect();
        format!(
            "interface Source {{\n    type Item\n}}\n{}fn main() {{}}",
            each.concat()
        )
    };
    let blocks = |n: usize| {
        let each: Vec<String> = (0..n)
            .map(|i| format!("struct C{i} {{}}\nextend C{i}: Source {{\n    type Item = i64\n}}\n"))
            .collect();
        format!(
            "interface Source {{\n    type Item\n}}\n{}fn main() {{}}",
            each.concat()
        )
    };
    let many = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let chosen: Vec<String> = (0..n).map(|i| format!("    type A{i} = i64\n")).collect();
        format!(
            "interface Source {{\n{}}}\nstruct C: Source {{\n{}}}\nfn main() {{}}",
            declared.concat(),
            chosen.concat()
        )
    };
    let classes: &dyn Fn(usize) -> String = &classes;
    for shape in [classes, &blocks, &many] {
        let (small, large) = (steps(shape(32)), steps(shape(64)));
        assert!(small >= 32, "{small} reads for 32");
        assert!(large <= 2 * small, "{large} reads for 64, {small} for 32");
    }
}

/// A method sees the choices of its class by name, without a copy of them: a class with `n`
/// choices and `n` methods that each write one reads `n` choices to find the others, not `n` for
/// each method. The reads of 64 are at most twice those of 32.
#[test]
fn a_method_should_find_the_choices_of_its_class_without_copying_them() {
    let steps = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let chosen: Vec<String> = (0..n).map(|i| format!("    type A{i} = i64\n")).collect();
        let methods: Vec<String> = (0..n)
            .map(|i| format!("    fn m{i}(self) -> A{i} {{ 1 }}\n"))
            .collect();
        let src = format!(
            "interface Source {{\n{}}}\nstruct C: Source {{\n    n: i64\n{}{}}}\nfn main() {{}}",
            declared.concat(),
            chosen.concat(),
            methods.concat()
        );
        CHOICE_STEPS.set(0);
        clean(&src);
        CHOICE_STEPS.get()
    };
    let (small, large) = (steps(32), steps(64));
    assert!(small >= 32, "{small} reads for 32");
    assert!(large <= 2 * small, "{large} reads for 64, {small} for 32");
}

/// The bound and closure steps and the scopes kept for `list`, a list of type parameters
/// that is checked clean beside the interfaces it names.
fn bound_steps(list: &str) -> (usize, usize) {
    let src = format!(
        "interface Source {{\n    type Item\n}}\ninterface Holds<Y> {{\n    type Item\n}}\ninterface Convert<Y> {{}}\n{list}\nfn main() {{}}"
    );
    BOUND_STEPS.set(0);
    SCOPES_KEPT.set(0);
    CLOSURE_STEPS.set(0);
    let ds = diags(&src);
    assert!(ds.iter().all(|d| d.severity() != Severity::Error), "{ds:?}");
    (BOUND_STEPS.get() + CLOSURE_STEPS.get(), SCOPES_KEPT.get())
}

/// The bounds that write an associated type of another parameter are read a fixed number of
/// times each, and put in scope in place. The steps are the bounds resolved and the
/// entries of closures built. Those of 64 are at most twice those of 32
/// (and a few more), for five lists: a chain of bounds written in reverse (each in a wave of its
/// own); one parameter with `n` bounds that write `S.Item` (a closure that is built once, not
/// after each bound); a chain whose bounds write an associated type of a parameter with `n`
/// bounds (a closure that stays when a wave adds bounds to other parameters); and one parameter
/// whose `n` bounds each write the type that the one before declares (a closure that grows by the
/// closure of each bound); and one interface that declares `n` types, named by `n` bounds of
/// one parameter, which `n` other bounds write (the declarations are read once, not for each
/// bound); and one interface that declares `n` types, named by the bound of each of `n`
/// parameters that one bound writes a type of (a parameter reads the types that its bounds write,
/// not all that the interface declares). The scopes kept are as many for 64 as for 32.
#[test]
fn bounds_that_write_associated_types_should_be_read_a_fixed_number_of_times() {
    let chain = |n: usize| {
        let params: Vec<String> = (0..n)
            .rev()
            .map(|i| {
                if i == 0 {
                    "T0: Source".to_string()
                } else {
                    format!("T{i}: Holds<T{}.Item>", i - 1)
                }
            })
            .collect();
        format!("fn f<{}>() {{}}", params.join(", "))
    };
    let repeated = |n: usize| {
        let bounds: Vec<String> = (0..n).map(|_| "Convert<S.Item>".to_string()).collect();
        format!("fn f<S: Source & {}>(_s: S) {{}}", bounds.join(" & "))
    };
    let beside = |n: usize| {
        let params: Vec<String> = (0..n)
            .rev()
            .map(|i| {
                if i == 0 {
                    "T0: Source".to_string()
                } else {
                    format!("T{i}: Holds2<T{}.Item, Q.Item>", i - 1)
                }
            })
            .collect();
        let each: Vec<String> = (0..n).map(|i| format!("Z{i}")).collect();
        let zs: Vec<String> = (0..n).map(|i| format!("interface Z{i} {{}}\n")).collect();
        format!(
            "{}interface Holds2<Y, Z> {{\n    type Item\n}}\nfn f<{}, Q: Source & {}>() {{}}",
            zs.concat(),
            params.join(", "),
            each.join(" & ")
        )
    };
    let within = |n: usize| {
        let declared: Vec<String> = (0..n)
            .map(|i| format!("interface I{i}<X> {{\n    type N{i}\n}}\n"))
            .collect();
        let bounds: Vec<String> = (1..n)
            .rev()
            .map(|i| format!("I{i}<S.N{}>", i - 1))
            .collect();
        format!(
            "{}fn f<S: I0<i64> & {}>(_s: S) {{}}",
            declared.concat(),
            bounds.join(" & ")
        )
    };
    let many = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let bounds: Vec<String> = (0..n).map(|_| "Big<R.Item>".to_string()).collect();
        let writers: Vec<String> = (0..n).map(|i| format!("U{i}: Convert<T.A{i}>")).collect();
        format!(
            "interface Big<X> {{\n{}}}\nfn f<R: Source, T: {}, {}>() {{}}",
            declared.concat(),
            bounds.join(" & "),
            writers.join(", ")
        )
    };
    let roots = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let owners: Vec<String> = (0..n).map(|i| format!("S{i}: Big<R.Item>")).collect();
        let writers: Vec<String> = (0..n)
            .map(|i| format!("U{i}: Convert<S{i}.A{i}>"))
            .collect();
        format!(
            "interface Big<X> {{\n{}}}\nfn f<R: Source, {}, {}>() {{}}",
            declared.concat(),
            owners.join(", "),
            writers.join(", ")
        )
    };
    let chain: &dyn Fn(usize) -> String = &chain;
    for (name, shape) in [
        ("chain", chain),
        ("repeated", &repeated),
        ("beside", &beside),
        ("within", &within),
        ("many", &many),
        ("roots", &roots),
    ] {
        let ((small, kept_small), (large, kept_large)) =
            (bound_steps(&shape(32)), bound_steps(&shape(64)));
        assert!(small >= 32, "{name}: {small} steps for 32");
        // Twice the steps, and a few more for the work that no bound adds.
        assert!(
            large <= 2 * small + 8,
            "{name}: {large} steps for 64, {small} for 32"
        );
        assert_eq!(
            kept_large, kept_small,
            "{name}: {kept_large} scopes for 64, {kept_small} for 32"
        );
    }
}

/// What an interface declares is indexed by name once for the program, and a type is probed once
/// for a bound. The steps are the declarations built and the types `normalize` walks. Those of 64
/// are at most twice those of 32 (and a few more), for an interface that declares `n` types
/// which `n` functions each name through a bound (not one index for each function), for a type
/// that an interface with `n` types, inherited by the bound `Holder`, meets in `n` calls (not
/// every type for each call, and not every declaration read for each call), and for a type that
/// meets `n` interfaces which inherit each other, each with a type (not every type for each
/// interface).
#[test]
fn a_bound_should_build_what_its_interface_declares_once_and_probe_a_type_once() {
    let functions = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let each: Vec<String> = (0..n)
            .map(|i| format!("fn g{i}<S: Big, U: Convert<S.A0>>(_s: S, _u: U) {{}}"))
            .collect();
        format!(
            "interface Big {{\n{}}}\n{}\nfn main() {{}}",
            declared.concat(),
            each.join("\n")
        )
    };
    let calls = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let chosen: Vec<String> = (0..n).map(|i| format!("    type A{i} = i64\n")).collect();
        format!(
            "interface Big {{\n{}}}\ninterface Holder: Big {{}}\nstruct Leaf {{}}\nextend Leaf: Big {{\n{}}}\nextend Leaf: Holder {{}}\nfn need<S: Holder>(_s: S) {{}}\nfn main() {{\n{}}}",
            declared.concat(),
            chosen.concat(),
            "    need(Leaf())\n".repeat(n)
        )
    };
    // `n` interfaces, each inheriting the one before and declaring a type, and a call for each.
    let chain = |n: usize| {
        let mut src = String::from("interface I0 {\n    type T0\n}\n");
        for i in 1..n {
            let _ = writeln!(src, "interface I{i}: I{} {{\n    type T{i}\n}}", i - 1);
        }
        src.push_str("struct Leaf {}\n");
        for i in 0..n {
            let _ = writeln!(src, "extend Leaf: I{i} {{\n    type T{i} = i64\n}}");
            let _ = writeln!(src, "fn go{i}<S: I{i}>(_s: S) {{}}");
        }
        src.push_str("fn main() {\n");
        for i in 0..n {
            let _ = writeln!(src, "    go{i}(Leaf())");
        }
        src + "}"
    };
    let steps = |src: String| {
        DECLARED_BUILT.set(0);
        PROBE_STEPS.set(0);
        conformance::NORMALIZED.set(0);
        let ds = diags(&with_convert_interface(&src));
        assert!(ds.iter().all(|d| d.severity() != Severity::Error), "{ds:?}");
        [
            DECLARED_BUILT.get(),
            conformance::NORMALIZED.get(),
            PROBE_STEPS.get(),
        ]
    };
    // The counters each shape is measured by: the declarations built, the types walked, and the
    // declarations the probes read.
    let functions: &dyn Fn(usize) -> String = &functions;
    for (name, shape, counters) in [
        ("functions", functions, &[0][..]),
        ("calls", &calls, &[1, 2]),
        ("chain", &chain, &[1]),
    ] {
        let (small, large) = (steps(shape(32)), steps(shape(64)));
        for &counter in counters {
            let (small, large) = (small[counter], large[counter]);
            assert!(small >= 32, "{name}: {small} steps for 32");
            assert!(
                large <= 2 * small + 8,
                "{name}: {large} steps for 64, {small} for 32 (counter {counter})"
            );
        }
    }
}

/// `src` and the interface `Convert`, which no shape of a counting test declares.
fn with_convert_interface(src: &str) -> String {
    format!("interface Convert<Y> {{}}\n{src}")
}

/// A type written through a parameter, as `S.Name`, is found by its name in an index of the
/// parameter's closure, which grows with the closure: a lookup reads the entries of the
/// interfaces that declare the name, and no others. The steps are the entries indexed and the
/// entries read. Those of 64 are at most twice those of 32 (and a few more), for one interface
/// that declares `n` types, which a function names through one parameter; for `n` interfaces that
/// declare a type of one name, which a function names through a parameter of one of them; and for
/// one parameter whose `n` bounds each write the type that the one before declares.
#[test]
fn an_associated_type_should_be_found_by_its_name_without_reading_the_others() {
    let names = |n: usize| {
        let declared: Vec<String> = (0..n).map(|i| format!("    type A{i}\n")).collect();
        let params: Vec<String> = (0..n).map(|i| format!("x{i}: S.A{i}")).collect();
        format!(
            "interface Big {{\n{}}}\nfn f<S: Big>({}) {{}}\nfn main() {{}}",
            declared.concat(),
            params.join(", ")
        )
    };
    let shared = |n: usize| {
        let declared: Vec<String> = (0..n)
            .map(|i| format!("interface G{i} {{\n    type Unit\n}}\n"))
            .collect();
        let params: Vec<String> = (0..n).map(|i| format!("x{i}: T.Unit")).collect();
        format!(
            "{}fn f<T: G0>({}) {{}}\nfn main() {{}}",
            declared.concat(),
            params.join(", ")
        )
    };
    let within = |n: usize| {
        let declared: Vec<String> = (0..n)
            .map(|i| format!("interface I{i}<X> {{\n    type N{i}\n}}\n"))
            .collect();
        let bounds: Vec<String> = (1..n)
            .rev()
            .map(|i| format!("I{i}<S.N{}>", i - 1))
            .collect();
        format!(
            "{}fn f<S: I0<i64> & {}>(_s: S) {{}}\nfn main() {{}}",
            declared.concat(),
            bounds.join(" & ")
        )
    };
    let steps = |src: String| {
        LOOKUP_STEPS.set(0);
        let ds = diags(&src);
        assert!(ds.iter().all(|d| d.severity() != Severity::Error), "{ds:?}");
        LOOKUP_STEPS.get()
    };
    let names: &dyn Fn(usize) -> String = &names;
    for (name, shape) in [("names", names), ("shared", &shared), ("within", &within)] {
        let (small, large) = (steps(shape(32)), steps(shape(64)));
        assert!(small >= 32, "{name}: {small} steps for 32");
        assert!(
            large <= 2 * small + 8,
            "{name}: {large} steps for 64, {small} for 32"
        );
    }
}

/// A block that lacks every interface its own inherits reports each one by the place the closure
/// recorded for it, so no report reads an inheritance list again.
#[test]
fn each_missing_inherited_interface_should_be_traced_back_without_a_search() {
    let steps = |n: usize| {
        let interfaces: Vec<String> = (0..n).map(|i| format!("interface I{i} {{}}\n")).collect();
        let listed: Vec<String> = (0..n).map(|i| format!("I{i}")).collect();
        let src = format!(
            "{}interface Root: {} {{}}\nstruct X {{}}\nextend X: Root {{}}\nfn main() {{}}",
            interfaces.concat(),
            listed.join(", ")
        );
        CLOSURE_STEPS.set(0);
        let ds = diags(&src);
        assert_eq!(ds.len(), n, "{ds:?}");
        let total = CLOSURE_STEPS.get();
        CLOSURE_STEPS.set(0);
        clean("fn main() {}");
        total - CLOSURE_STEPS.get()
    };
    // The root, then one read of the inheritance of `Root` for each of the others.
    assert_eq!(steps(32), 1 + 32);
    assert_eq!(steps(64), 1 + 64);
}

/// A call that more than one block answers reads the results of its candidates a fixed number of
/// times: once to count them and once to find the first that one candidate has, however many
/// results are alike.
#[test]
fn an_ambiguous_call_should_read_each_candidate_a_fixed_number_of_times() {
    let steps = |n: usize| {
        // All but the last return a `string`, so a search for the one result that only one
        // candidate has would pass the others `n` times.
        let blocks: Vec<String> = (0..n)
            .map(|i| {
                let (ret, value) = if i + 1 == n { ("i64", "1") } else { ("string", "\"\"") };
                format!(
                    "interface L{i} {{\n    fn name(self) -> {ret}\n}}\nextend C: L{i} {{\n    fn name(self) -> {ret} {{ {value} }}\n}}\n"
                )
            }).collect();
        let src = format!(
            "struct C {{}}\n{}fn main() {{\n    let n = C().name()\n}}",
            blocks.concat()
        );
        PICK_STEPS.set(0);
        codes(&src, &[(Code::Ambiguous, (6 * n + 3, 17))]);
        PICK_STEPS.get()
    };
    assert_eq!(steps(32), 2 * 32);
    assert_eq!(steps(64), 2 * 64);
}

/// A body costs the closure of each bound once, and the index of its requirements by name once:
/// the calls in it read what the first found, whether they repeat a name or not.
#[test]
fn a_body_should_close_and_index_the_bounds_of_a_parameter_once() {
    let steps = |n: usize, distinct: bool| {
        let methods = (0..n).fold(String::new(), |text, i| {
            text + &format!("    fn m{i}(self) -> i64\n")
        });
        let calls = (0..n).fold(String::new(), |text, i| {
            text + &format!("    let _ = x.m{}()\n", if distinct { i } else { 0 })
        });
        let src = format!(
            "interface Wide {{\n{methods}}}\nfn f<T: Wide>(x: T) {{\n{calls}}}\nfn main() {{}}"
        );
        CLOSURE_STEPS.set(0);
        clean("fn main() {}");
        let base = CLOSURE_STEPS.get();
        CLOSURE_STEPS.set(0);
        clean(&src);
        CLOSURE_STEPS.get() - base
    };
    // The bound is read where it is declared and in the body, then a step for each requirement.
    // Each of the two closures has one entry, which is scanned once for a failed inheritance.
    for distinct in [true, false] {
        assert_eq!(steps(8, distinct), 2 + 2 + 8);
        assert_eq!(steps(32, distinct), 2 + 2 + 32);
    }
    // A bound that each call of another generic function checks is read from the closure.
    let checks = |n: usize| {
        let calls = "    g(x)\n".repeat(n);
        let src = format!(
            "interface Same {{\n    fn same(self) -> bool\n}}\nfn g<T: Same>(x: T) {{}}\nfn f<T: Same>(x: T) {{\n{calls}}}\nfn main() {{}}"
        );
        CLOSURE_STEPS.set(0);
        clean(&src);
        CLOSURE_STEPS.get()
    };
    assert_eq!(checks(32), checks(1));
}

/// `n` independent interfaces, each with one method, and the bounds that name them all.
fn independent(n: usize) -> (String, String) {
    let mut interfaces = String::new();
    for i in 0..n {
        writeln!(interfaces, "interface I{i} {{\n    fn m{i}(self)\n}}")
            .expect("writing to a `String` should succeed");
    }
    let bounds: Vec<String> = (0..n).map(|i| format!("I{i}")).collect();
    (interfaces, bounds.join(" & "))
}

/// A call of each of the `n` methods of `independent` on `receiver`, one for each line.
fn calls_of(n: usize, receiver: &str) -> String {
    let mut calls = String::new();
    for i in 0..n {
        writeln!(calls, "    {receiver}.m{i}()").expect("writing to a `String` should succeed");
    }
    calls
}

/// A body reads the inheritance of a closure for a failed bound once, not at each call: `n` bounds
/// and `n` calls of their methods cost `n` steps, so the steps of `n`, `2n` and `3n` grow linearly.
#[test]
fn a_body_should_scan_the_inheritance_of_a_parameter_closure_once() {
    let steps = |n: usize| {
        let (interfaces, bounds) = independent(n);
        let calls = calls_of(n, "x");
        let src = format!("{interfaces}fn f<T: {bounds}>(x: T) {{\n{calls}}}\nfn main() {{}}");
        CLOSURE_STEPS.set(0);
        clean(&src);
        CLOSURE_STEPS.get()
    };
    assert_near_linear(steps(32), steps(64), steps(96));
}

/// The same for an associated type: its closure is read once for each body.
#[test]
fn a_body_should_scan_the_inheritance_of_an_associated_closure_once() {
    let steps = |n: usize| {
        let (interfaces, bounds) = independent(n);
        let calls = calls_of(n, "y");
        let src = format!(
            "{interfaces}interface Holder {{\n    type A: {bounds}\n    fn a(self) -> Self.A\n}}\nfn f<T: Holder>(x: T) {{\n    let y = x.a()\n{calls}}}\nfn main() {{}}"
        );
        CLOSURE_STEPS.set(0);
        clean(&src);
        CLOSURE_STEPS.get()
    };
    assert_near_linear(steps(32), steps(64), steps(96));
}

/// A chain of `n` interfaces, each inheriting the one before it, and a function whose bound is the
/// last: the bound gives `n` interfaces. The function comes first, so that its bound is on line 1.
fn chain(n: usize, call: &str) -> String {
    let mut src = format!("fn _use<T: C{n}>(x: T) {{\n{call}}}\n");
    src += "fn need<T: C1>(_y: T) {}\n";
    src + &ladder("C", n) + "fn main() {}"
}

/// The interfaces `<prefix>1` through `<prefix>n`, each inheriting the one before it; the first
/// declares `deep`.
fn ladder(prefix: &str, n: usize) -> String {
    let mut src = format!("interface {prefix}1 {{\n    fn deep(self) -> i64\n}}\n");
    for k in 2..=n {
        writeln!(src, "interface {prefix}{k}: {prefix}{} {{}}", k - 1)
            .expect("writing to a `String` should succeed");
    }
    src
}

/// The most interfaces that a bound gives is 256, with those it inherits: 256 is fine, and one
/// more is E0157 at the bound, once. The parameter is then unknown in the body, so a method that
/// the walk did not reach draws no report, and the bound of a call that the parameter meets holds.
#[test]
fn a_bound_should_give_at_most_the_limit_of_interfaces() {
    // The call reads the closure of the bound, which is the whole chain.
    clean(&chain(256, "    need(x)\n"));
    codes(
        &chain(257, "    need(x)\n"),
        &[(Code::BoundTooWide, (1, 12))],
    );
    // `deep` is declared by the last interface of a chain that the walk does not finish: it is
    // not found, and that is no report. Nor is a call of a function with a bound that the
    // parameter does not give.
    let src = chain(300, "    print(x.deep())\n    need(x)\n");
    codes(&src, &[(Code::BoundTooWide, (1, 12))]);
    // The same bound read by two bodies is reported once.
    let mut src = String::from(
        "struct K<T: C300> {\n    v: T\n    fn a(self) {\n        need(self.v)\n    }\n    fn b(self) {\n        need(self.v)\n    }\n}\nfn need<T: C1>(_y: T) {}\ninterface C1 {}\n",
    );
    for k in 2..=300 {
        writeln!(src, "interface C{k}: C{} {{}}", k - 1)
            .expect("writing to a `String` should succeed");
    }
    codes(&(src + "fn main() {}"), &[(Code::BoundTooWide, (1, 13))]);
    // The limit holds for each listed interface and not for all of them together: 257 bounds with
    // no inheritance are fine, and so are two chains of 128 and 129 interfaces that share none.
    let names: Vec<String> = (1..=257).map(|k| format!("C{k}")).collect();
    let mut src = format!(
        "fn _use<T: {}>(x: T) {{\n    need(x)\n}}\nfn need<T: C1>(_y: T) {{}}\n",
        names.join(" & ")
    );
    for name in &names {
        writeln!(src, "interface {name} {{}}").expect("writing to a `String` should succeed");
    }
    clean(&(src + "fn main() {}"));
    let (c, d) = (ladder("C", 128), ladder("D", 129));
    let call = "fn _use<T: C128 & D129>(x: T) {\n    need(x)\n    need2(x)\n}\nfn need<T: C1>(_y: T) {}\nfn need2<T: D1>(_y: T) {}\n";
    clean(&format!("{call}{c}{d}fn main() {{}}"));
    // The merged closure is over the limit, and no bound's own is.
    let (c, d) = (ladder("C", 200), ladder("D", 200));
    clean(&format!(
        "fn _use<T: C200 & D200>(x: T) {{}}\n{c}{d}fn main() {{}}"
    ));
    // The bound that passes the limit on its own is the one reported, wherever it stands.
    let wide = ladder("C", 257);
    codes(
        &format!("fn _use<T: D1 & C257>(x: T) {{}}\n{wide}interface D1 {{}}\nfn main() {{}}"),
        &[(Code::BoundTooWide, (1, 17))],
    );
    // The same for the list of a class: each listed interface on its own.
    clean(&format!(
        "struct K: C200, D200 {{\n    fn deep(self) -> i64 {{ 1 }}\n}}\n{c}{d}fn main() {{}}"
    ));
}

/// A method that more than one interface of a closure that passed the limit gives is no error
/// either: the parameter is unknown, so the call adds nothing to the report of the bound.
#[test]
fn a_method_of_a_bound_that_is_too_wide_should_add_no_report() {
    let mut src = String::from("fn _use<T: Last>(x: T) {\n    print(x.same())\n}\n");
    src += "interface Base<A> {\n    fn same(self) -> i64\n}\n";
    // A chain of 300 interfaces; `Last` and the chain give `same` twice, with two arguments.
    src += "interface I0 : Base<i64> {}\n";
    for k in 1..300 {
        writeln!(src, "interface I{k}: I{}, Base<[i64]> {{}}", k - 1)
            .expect("writing to a `String` should succeed");
    }
    src += "interface Last: I299, Base<i64> {}\nfn main() {}";
    let ds = diags(&src);
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
    assert_eq!(found, [(Code::BoundTooWide, (1, 12))]);
}

/// The text of the program with `levels` interfaces that each inherit the one before with each
/// of five arguments replaced by `i64` or `f64`, one at a time, besides the unchanged one: the
/// closure of a bound at the last doubles at each level, until it passes the limit.
fn doubling(levels: usize) -> String {
    doubling_interfaces(levels)
        + &format!(
            "fn _use<T: L{levels}<string, string, string, string, string>>(x: T) {{\n    need(x)\n}}\nfn need<T: L0<string, string, string, string, string>>(_y: T) {{}}\nfn main() {{}}"
        )
}

/// The `L0`..`L<levels>` interface declarations that double their inherited closure at each level.
fn doubling_interfaces(levels: usize) -> String {
    let params = ["A", "B", "C", "D", "E"];
    let mut src = String::from("interface L0<A, B, C, D, E> {}\n");
    for k in 1..=levels {
        let mut list = vec![format!("L{}<A, B, C, D, E>", k - 1)];
        for at in 0..5 {
            for ty in ["i64", "f64"] {
                let mut args = params.map(String::from);
                args[at] = ty.to_string();
                list.push(format!("L{}<{}>", k - 1, args.join(", ")));
            }
        }
        writeln!(
            src,
            "interface L{k}<A, B, C, D, E>: {} {{}}",
            list.join(", ")
        )
        .expect("writing to a `String` should succeed");
    }
    src
}

/// A closure that would grow without end stops at the limit: the steps that walk it stay a small
/// multiple of 256 however many levels the program has, and one report is made.
#[test]
fn a_closure_that_doubles_should_stop_at_the_limit() {
    let steps = |levels: usize| {
        CLOSURE_STEPS.set(0);
        let src = doubling(levels);
        let ds = diags(&src);
        let found: Vec<_> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(found, [Code::BoundTooWide], "{levels} levels");
        CLOSURE_STEPS.get()
    };
    // Each entry that the walk reads gives at most 11 inherited interfaces to read.
    assert!(steps(20) <= 11 * 257 + 11, "{}", steps(20));
    assert!(steps(40) <= 11 * 257 + 11, "{}", steps(40));
    // Four levels give less than the limit.
    clean(&doubling(2));
}

#[test]
fn struct_type_parameter_bounds_should_report_when_past_the_limit() {
    let wide = ladder("C", 257) + "fn main() {}";
    let l4 = doubling_interfaces(4);

    // Must-pass rows that hold before and after the fix.
    let c256 = ladder("C", 256);
    let (c200, d200) = (ladder("C", 200), ladder("D", 200));
    for (row, src, expected) in [
        (
            "struct bound at limit, unchanged",
            format!("struct _S<T: C256> {{}}\n{c256}fn main() {{}}"),
            vec![],
        ),
        (
            "two struct bounds whose union passes limit, unchanged",
            format!("struct _S<T: C200 & D200> {{}}\n{c200}{d200}fn main() {{}}"),
            vec![],
        ),
        (
            "wide struct bound read by two methods, unchanged",
            format!(
                "struct S<T: C257> {{ v: T; fn a(self) {{ need(self.v) }}; fn b(self) {{ need(self.v) }} }}\nfn need<T: C1>(_y: T) {{}}\n{wide}"
            ),
            vec![(Code::BoundTooWide, (1, 13))],
        ),
        (
            "wide struct bound method call adds no error, unchanged",
            format!("struct S<T: C257> {{ v: T; fn a(self) {{ print(self.v.deep(1)) }} }}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 13))],
        ),
        (
            "wide conformance on struct, unchanged",
            format!("struct _S: C257 {{}}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 12))],
        ),
        (
            "wide bound on struct extension, unchanged",
            format!("struct _Box<T> {{ v: T }}\nextend<T: C257> _Box<T> {{}}\n{wide}"),
            vec![(Code::BoundTooWide, (2, 11))],
        ),
        (
            "wide bound on struct method, unchanged",
            format!("struct S {{\n    fn m<T: C257>(self, _x: T) {{}}\n}}\n{wide}"),
            vec![(Code::BoundTooWide, (2, 13))],
        ),
    ] {
        codes_row(row, &src, &expected);
    }

    // Every row in this table fails before `read_declared_bounds` walks `self.structs`.
    let mut red = Vec::new();
    for (row, src, expected) in [
        (
            "single wide bound on struct",
            format!("struct _S<T: C257> {{}}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 14))],
        ),
        (
            "wide bound on second struct parameter",
            format!("struct _S<A, T: C257> {{ a: A; t: T }}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 17))],
        ),
        (
            "wide second bound on struct parameter",
            format!("struct _S<T: D1 & C257> {{}}\ninterface D1 {{}}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 19))],
        ),
        (
            "two wide parameters on struct",
            format!("struct _S<A: C257, B: C257> {{ a: A; b: B }}\n{wide}"),
            vec![(Code::BoundTooWide, (1, 14)), (Code::BoundTooWide, (1, 23))],
        ),
        (
            "doubling hierarchy bound on struct",
            format!(
                "struct _S<T: L4<string, string, string, string, string>> {{}}\n{l4}fn main() {{}}"
            ),
            vec![(Code::BoundTooWide, (1, 14))],
        ),
    ] {
        let (program, ds) = checked(&src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(&src, d.span()))).collect();
        if found != expected || program.is_some() {
            red.push(format!("row `{row}`: found {found:?}, wanted {expected:?}"));
        }
    }
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// The checks that wait for every conformance run with their scope set up once: `n` bounded
/// parameters with an applied type each, in a signature and in the fields of a class, cost the
/// parameters and the types, and not their product.
#[test]
fn bound_checks_that_wait_should_set_up_their_scope_once() {
    let steps = |n: usize, class: bool| {
        let params: Vec<String> = (0..n).map(|i| format!("T{i}: I")).collect();
        let types: Vec<String> = (0..n).map(|i| format!("x{i}: C<T{i}>")).collect();
        let fields: Vec<String> = (0..n).map(|i| format!("    f{i}: C<T{i}>\n")).collect();
        let user = if class {
            format!("struct K<{}> {{\n{}}}", params.join(", "), fields.concat())
        } else {
            format!("fn f<{}>({}) {{}}", params.join(", "), types.join(", "))
        };
        let src =
            format!("{user}\ninterface I {{}}\nstruct C<T: I> {{\n    v: T\n}}\nfn main() {{}}");
        PARAM_STEPS.set(0);
        clean(&src);
        PARAM_STEPS.get()
    };
    // A constant number of steps for each parameter, and 7 besides (the interface `I` is set up
    // in the two loops); a replay of the scope for each check would add a step for each pair.
    for class in [false, true] {
        assert_eq!(steps(16, class), 7 * 16 + 7 + LANG_PARAM_STEPS);
        assert_eq!(steps(32, class), 7 * 32 + 7 + LANG_PARAM_STEPS);
    }
}

/// The payloads of an enum's variants are resolved with the enum's scope set up once: `n`
/// bounded parameters and `n` variants, each with an applied type in its payload, cost the
/// parameters and the variants, and not their product.
#[test]
fn the_variants_of_an_enum_should_share_the_scope_of_its_parameters() {
    let steps = |n: usize| {
        let params: Vec<String> = (0..n).map(|i| format!("T{i}: I")).collect();
        let variants: Vec<String> = (0..n).map(|i| format!("    V{i}(C<T{i}>)\n")).collect();
        let src = format!(
            "enum E<{}> {{\n{}}}\ninterface I {{}}\nstruct C<T: I> {{\n    v: T\n}}\nfn main() {{}}",
            params.join(", "),
            variants.concat()
        );
        PARAM_STEPS.set(0);
        clean(&src);
        PARAM_STEPS.get()
    };
    let (small, large) = (steps(16), steps(32));
    assert!(small >= 16, "{small} steps for 16");
    assert!(large <= 2 * small, "{large} steps for 32, {small} for 16");
}

/// A bound that two conformances of a type share costs one answer for each type: with
/// `extend<T: A & B> Box<T>: A` and `: B`, asking `Box^n<Leaf>: A` steps a number linear in
/// `n`, where an uncached walk would double the steps at each level.
#[test]
fn repeated_conformance_queries_should_cost_linear_steps() {
    let steps = |n: usize| {
        let mut ty = String::from("Leaf");
        for _ in 0..n {
            ty = format!("Box<{ty}>");
        }
        let src = format!(
            "interface A {{\n    fn a(self) -> i64\n}}\ninterface B {{\n    fn b(self) -> i64\n}}\nstruct Leaf: A, B {{\n    fn a(self) -> i64 {{ 1 }}\n    fn b(self) -> i64 {{ 2 }}\n}}\nstruct Box<T> {{\n    value: T\n}}\nextend<T: A & B> Box<T>: A {{\n    fn a(self) -> i64 {{ 1 }}\n}}\nextend<T: A & B> Box<T>: B {{\n    fn b(self) -> i64 {{ 2 }}\n}}\nfn need<T: A>(x: T) -> i64 {{ x.a() }}\nfn make(l: Leaf) -> i64 {{\n    need(l)\n}}\nfn go(x: {ty}) -> i64 {{\n    need(x)\n}}\nfn main() {{}}"
        );
        CONFORMS_STEPS.set(0);
        clean(&src);
        CONFORMS_STEPS.get()
    };
    // Two answers for each level, `A` and `B`, and a constant number besides.
    let (small, large) = (steps(8), steps(16));
    assert_eq!(large - small, 2 * 8, "{small} then {large}");
    assert_eq!(steps(32) - large, 2 * 16);
}

/// The number of edges of the instantiation graph of `src`, which checks clean, and how many
/// edges Bellman–Ford relaxed.
fn graph_cost(src: &str) -> (usize, usize) {
    cycle::EDGES.set(0);
    cycle::BELLMAN_FORD_STEPS.set(0);
    clean(src);
    (cycle::EDGES.get(), cycle::BELLMAN_FORD_STEPS.get())
}

/// `n` generic classes that conform to `Run`, and `n` generic functions that each call `x.run()`
/// on a bound: the hub of `Run` gives one edge for each call and one for each conformance
/// parameter, besides what the calls of the functions give. An edge for each pair of a call and a
/// conformance would give `n * n`.
#[test]
fn interface_edges_should_stay_linear() {
    const N: usize = 200;
    let mut src = String::from(
        "interface Run {\n    fn run(self)\n}\nstruct Leaf: Run {\n    fn run(self) {}\n}\n",
    );
    for i in 0..N {
        write!(
            src,
            "struct C{i}<T> {{\n    v: T\n}}\nextend<T: Run> C{i}<T>: Run {{\n    fn run(self) {{ go{i}(self.v) }}\n}}\nfn go{i}<U: Run>(x: U) {{\n    x.run()\n}}\n"
        )
        .expect("writing to a `String` should succeed");
    }
    src += "fn main() {\n    go0(Leaf())\n}";
    let (base_edges, base_relaxed) = graph_cost("fn main() {}");
    cycle::SEARCHED.set((0, 0));
    let (edges, relaxed) = graph_cost(&src);
    assert!(
        edges - base_edges <= 6 * N + 14,
        "{edges} edges (base {base_edges})"
    );
    // One component of all the functions and the hub, with no weight above 0: the first pass
    // changes nothing, so Bellman–Ford reads each edge of the component once. The edges into
    // the parameters' second nodes lead nowhere in this graph, so they are outside it.
    let (_, searched) = cycle::SEARCHED.get();
    assert!(searched >= 3 * N, "{searched} edges in the component");
    assert_eq!(
        relaxed - base_relaxed,
        searched,
        "{relaxed} steps (base {base_relaxed})"
    );
    // A requirement with a type parameter of its own: the calls pass their own argument, and the
    // conformances take it, through a hub for the parameter that costs an edge for each.
    let mut src = String::from("interface Keep {\n    fn keep<U>(self, x: U) -> U\n}\n");
    for i in 0..N {
        write!(
            src,
            "struct C{i}<T> {{\n    v: T\n}}\nextend<T> C{i}<T>: Keep {{\n    fn keep<U>(self, x: U) -> U {{ x }}\n}}\nfn call{i}<T, V: Keep>(v: V, t: T) -> T {{\n    v.keep(t)\n}}\n"
        )
        .expect("writing to a `String` should succeed");
    }
    src += "fn main() {\n    print(call0(C0(v: 1), 2))\n}";
    let (edges, _) = graph_cost(&src);
    assert!(
        edges - base_edges <= 6 * N + 14,
        "{edges} edges (base {base_edges})"
    );
}

/// The worst input of the search for a cycle: one component that holds every function and the hub,
/// with a cycle of positive weight, so that Bellman–Ford makes a pass for each node and one more,
/// and each pass reads each edge of the component. `n` classes that conform to `Run` and `n`
/// functions that call `x.run()`: `2n + 3` nodes (the hub, a parameter of each, and two types) and
/// `3n + 2` edges. The cost is the nodes plus one, times the edges, which a pass that changes
/// nothing would cut to the edges (`interface_edges_should_stay_linear`).
#[test]
fn a_cycle_in_a_large_component_should_cost_the_nodes_times_the_edges() {
    const N: usize = 200;
    let mut src = String::from(
        "interface Run {\n    fn run(self)\n}\nstruct Leaf: Run {\n    fn run(self) {}\n}\nstruct Wrap<T> {\n    v: T\n}\nextend<T: Run> Wrap<T>: Run {\n    fn run(self) {}\n}\n",
    );
    for i in 0..N {
        // The first method gives the next call a type that nests the parameter twice, and the
        // conformance takes one level off.
        let call = if i == 0 {
            format!("go{i}(Wrap(v: Wrap(v: self.v)))")
        } else {
            format!("go{i}(self.v)")
        };
        write!(
            src,
            "struct C{i}<T> {{\n    v: T\n}}\nextend<T: Run> C{i}<T>: Run {{\n    fn run(self) {{ {call} }}\n}}\nfn go{i}<U: Run>(x: U) {{\n    x.run()\n}}\n"
        )
        .expect("writing to a `String` should succeed");
    }
    src += "fn main() {\n    go0(Leaf())\n}";
    let (base_edges, base_relaxed) = graph_cost("fn main() {}");
    cycle::EDGES.set(0);
    cycle::BELLMAN_FORD_STEPS.set(0);
    cycle::SEARCHED.set((0, 0));
    let found: Vec<_> = checked(&src).1.iter().map(Diagnostic::code).collect();
    assert_eq!(found, [Code::InstantiationCycle]);
    // The edges of `3n + 3`, and one more for each call's argument, into the second node of the
    // parameter that it gives.
    assert_eq!(cycle::EDGES.get() - base_edges, 6 * N + 5);
    // The contract of the search: at most one pass for each node and one more, of the edges inside
    // the component. The search ran, and the size is the component's, not the graph's.
    let (nodes, edges) = cycle::SEARCHED.get();
    let steps = cycle::BELLMAN_FORD_STEPS.get() - base_relaxed;
    assert!(nodes > N && edges > N, "{nodes} nodes, {edges} edges");
    assert!(steps > 0, "the search should run");
    assert!(
        steps <= (nodes + 1) * edges,
        "{steps} steps for {nodes} nodes and {edges} edges"
    );
}

/// `n` interfaces that each have one conformance and one function, so that the graph holds `n`
/// components of their own, each with a negative weight, searched on its own. Finding the nodes of
/// a component reads the nodes once for all the components: an interface more gives the same few
/// nodes more, not a pass over all of them.
#[test]
fn the_nodes_of_the_components_should_be_gathered_in_one_pass() {
    let gathered = |n: usize| {
        let mut src = String::new();
        for i in 0..n {
            write!(
                src,
                "interface R{i} {{\n    fn run(self)\n}}\nstruct C{i}<T> {{\n    v: T\n}}\nextend<T: R{i}> C{i}<T>: R{i} {{\n    fn run(self) {{ go{i}(self.v) }}\n}}\nfn go{i}<U: R{i}>(x: U) {{\n    x.run()\n}}\n"
            )
            .expect("writing to a `String` should succeed");
        }
        src += "fn main() {}";
        cycle::GATHER_STEPS.set(0);
        cycle::BELLMAN_FORD_STEPS.set(0);
        clean(&src);
        // Each component is searched: it reads at least one edge.
        assert!(cycle::BELLMAN_FORD_STEPS.get() >= n);
        cycle::GATHER_STEPS.get()
    };
    let (small, large) = (gathered(100), gathered(200));
    assert!(small > 0, "the nodes should be gathered");
    assert!(
        large <= 2 * small,
        "{small} nodes read for 100 interfaces, {large} for 200"
    );
}

/// A missing inherited interface has help that writes the block to add, with the interface's
/// arguments; the text is pinned by `E0154-inherited-arguments`.
#[test]
fn an_inherited_interface_with_arguments_should_have_help() {
    let (_, ds) = checked(&with_shapes(&with_main(
        "interface G<T> {}\ninterface I: G<i64> {}\nstruct C {}\nextend C: I {}",
    )));
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert!(ds[0].help().is_some(), "{ds:?}");
}

/// A component with no weight below zero is not searched: the first growing edge is the label,
/// and the cost stays that of the walk that builds the graph.
#[test]
fn a_component_without_a_negative_weight_should_not_be_searched() {
    let (_, base_steps) = graph_cost("fn main() {}");
    for src in [
        "fn nest<T>(x: T, n: i64) {\n    if n > 0 {\n        nest([x], n - 1)\n    }\n}\nfn main() {\n    nest(1, 3)\n}",
        "fn f<T>(x: T) {\n    g([x])\n}\nfn g<T>(x: T) {\n    f(x)\n}\nfn main() {}",
    ] {
        cycle::BELLMAN_FORD_STEPS.set(0);
        let found: Vec<_> = checked(src).1.iter().map(Diagnostic::code).collect();
        assert_eq!(found, [Code::InstantiationCycle], "{src}");
        assert_eq!(cycle::BELLMAN_FORD_STEPS.get(), base_steps, "{src}");
    }
}

/// The generic interface `Convert`, three classes of degrees, two conformances of `Celsius` to it
/// and the items the generic-interface rows use. A row is a whole program, and these follow it, so
/// that a position in the row is its own line and column.
const CONVERT: &str = "interface Convert<T> {\n    fn convert(self) -> T\n}\nstruct Fahrenheit {\n    d: f64\n}\nstruct Kelvin {\n    d: f64\n}\nstruct Celsius {\n    d: f64\n}\nextend Celsius: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\nextend Celsius: Convert<Kelvin> {\n    fn convert(self) -> Kelvin { Kelvin(d: self.d) }\n}\nstruct Holder {\n    k: Kelvin\n}\nstruct Box<T> {\n    value: T\n}\nfn take_kelvin(k: Kelvin) -> f64 { k.d }\nfn take<T>(a: T, b: T) -> T { a }\nfn unbox<T>(b: Box<T>, x: T) -> T { x }\n";

/// `row`, a program, then `CONVERT`.
fn with_convert(row: &str) -> String {
    format!("{row}\n{CONVERT}")
}

/// A `main` that holds `statements` after a `Celsius` and a `Kelvin`.
fn convert_main(statements: &str) -> String {
    format!(
        "fn main() {{\n    let c = Celsius(d: 1.0)\n    let k = Kelvin(d: 1.0)\n    {statements}\n}}"
    )
}

/// A call that two conformances of a generic interface answer, and the context does not pick, is
/// ambiguous; so is a conformance that comes twice, a bound that the type meets with other
/// arguments, and a block that overlaps another by its interface arguments.
#[test]
fn generic_interfaces_should_report_what_the_context_cannot_pick() {
    let m = convert_main;
    for (src, expected) in [
        // No expected type, and an expected type that no candidate returns.
        (m("let x = c.convert()"), vec![(Code::Ambiguous, (4, 15))]),
        (
            m("let x: f64 = c.convert()"),
            vec![(Code::Ambiguous, (4, 20))],
        ),
        // A third conformance.
        (
            format!(
                "struct Rankine {{\n    d: f64\n}}\nextend Celsius: Convert<Rankine> {{\n    fn convert(self) -> Rankine {{ Rankine(d: self.d) }}\n}}\n{}",
                m("let x = c.convert()")
            ),
            vec![(Code::Ambiguous, (10, 15))],
        ),
        // The same conformance twice, and a block over every `T` beside one for `i64`.
        (
            format!(
                "struct Dup {{}}\nextend Dup: Convert<Kelvin> {{\n    fn convert(self) -> Kelvin {{ Kelvin(d: 0.0) }}\n}}\nextend Dup: Convert<Kelvin> {{\n    fn convert(self) -> Kelvin {{ Kelvin(d: 1.0) }}\n}}\n{}",
                m("")
            ),
            vec![(Code::ConformsTwice, (5, 13))],
        ),
        (
            format!(
                "extend<T> Box<T>: Convert<T> {{\n    fn convert(self) -> T {{ self.value }}\n}}\nextend<U> Box<U>: Convert<i64> {{\n    fn convert(self) -> i64 {{ 1 }}\n}}\n{}",
                m("")
            ),
            vec![(Code::ConformsTwice, (4, 19))],
        ),
        // The occurs check keeps `Convert<[U]>` and `Convert<T>` apart, and so do other targets.
        (
            format!(
                "extend<T> Box<T>: Convert<T> {{\n    fn convert(self) -> T {{ self.value }}\n}}\nextend<U> Box<U>: Convert<[U]> {{\n    fn convert(self) -> [U] {{ [self.value] }}\n}}\nextend<V> Box<[V]>: Convert<V> {{\n    fn convert(self) -> V {{ self.value[0] }}\n}}\n{}",
                m("")
            ),
            vec![],
        ),
        // A bound that the type meets with other arguments.
        (
            "struct Plain {\n    d: f64\n}\nextend Plain: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\nfn to<T: Convert<Kelvin>>(x: T) -> Kelvin {\n    x.convert()\n}\nfn main() {\n    to(Plain(d: 1.0))\n}".to_string(),
            vec![(Code::NotConform, (11, 8))],
        ),
    ] {
        codes(&with_convert(&src), &expected);
    }
    // Two arguments, and a result that appears in two candidates: the help is the first result
    // that exactly one candidate has; its text is pinned by `E0156-pairs`.
    let pairs = "interface I<T, U> {\n    fn m(self) -> T\n}\nstruct C {}\nextend C: I<i64, bool> {\n    fn m(self) -> i64 { 1 }\n}\nextend C: I<i64, char> {\n    fn m(self) -> i64 { 2 }\n}\nextend C: I<string, bool> {\n    fn m(self) -> string { \"s\" }\n}\nfn main() {\n    let c = C()\n    let x = c.m()\n}";
    let (_, ds) = checked(pairs);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::Ambiguous]
    );
    assert!(ds[0].help().is_some(), "{ds:?}");
}

/// The interface of the first method that `main` calls in a `let`, and its arguments.
fn called_conformance(src: &str) -> Option<String> {
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("the program should check");
    let main = (program.functions.iter().find(|f| f.name == "main")).expect("a main");
    for stmt in &main.body.stmts {
        let tir::Stmt::Let { init, .. } = stmt else {
            continue;
        };
        let mut init = init;
        while let tir::ExprKind::Wrap(inner) = &init.kind {
            init = inner;
        }
        if let tir::ExprKind::Call { func, .. } = init.kind {
            return program.functions[func.0].conformance.map(|(_, args)| {
                let names: Vec<_> = (args.get().iter())
                    .map(|ty| match ty.kind() {
                        TypeKind::Struct(id, _) => program.structs[id.0].name.clone(),
                        _ => ty.to_string(),
                    })
                    .collect();
                names.join(", ")
            });
        }
    }
    panic!("main should call a method in a `let`");
}

/// The expected type picks the conformance by the arguments of its interface: a `let`'s type, and
/// the payload of an optional.
#[test]
fn expected_types_should_pick_one_conformance_of_a_generic_interface() {
    for (statement, expected) in [
        ("let f: Fahrenheit = c.convert()", "Fahrenheit"),
        ("let k: Kelvin = c.convert()", "Kelvin"),
        ("let k: Kelvin? = c.convert()", "Kelvin"),
    ] {
        let src = with_convert(&convert_main(statement));
        assert_eq!(
            called_conformance(&src).as_deref(),
            Some(expected),
            "{statement}"
        );
    }
}

/// The program of issue 226 with `levels` levels in the type that `Leaf` chooses: `Leaf.B` is
/// `Outer<..Outer<Leaf>..>`, `Outer<T>.B` is `W<T>`, and `W<T>.B` is `T.B.B.B`, which closes a
/// loop that is `levels` choices long. The choice of `W` is on line 17, column 14. `uses` is the
/// rest of the program after `get`, which writes `S.B.B.B`.
pub(crate) fn long_loop(levels: usize, uses: &str) -> String {
    let nested = format!("{}Leaf{}", "Outer<".repeat(levels), ">".repeat(levels));
    format!(
        "interface Base {{\n    type B: Holder\n}}\ninterface Holder: Base {{}}\nstruct Leaf {{}}\nextend Leaf: Base {{\n    type B = {nested}\n}}\nextend Leaf: Holder {{}}\nstruct Outer<T> {{}}\nextend<T: Holder> Outer<T>: Base {{\n    type B = W<T>\n}}\nextend<T: Holder> Outer<T>: Holder {{}}\nstruct W<T> {{}}\nextend<T: Holder> W<T>: Base {{\n    type B = T.B.B.B\n}}\nextend<T: Holder> W<T>: Holder {{}}\nfn get<S: Holder>(_s: S) {{\n    let _x: [S.B.B.B] = []\n}}\n{uses}"
    )
}

/// Two associated types that each grow the type in their own way make `2^n` types in `n` steps. A
/// probe stops after `PROBE_BUDGET` declarations for each bound it meets, so the check does a
/// bounded amount of work and finds no error: the program is valid, and `mono` meets only the
/// types that its calls name.
#[test]
fn a_probe_of_branching_growth_should_stop_at_its_budget() {
    let src = "interface Base {\n    type A: Holder\n    type B: Holder\n}\ninterface Holder: Base {}\nstruct Leaf {}\nextend Leaf: Base {\n    type A = W<Leaf>\n    type B = W<Leaf>\n}\nextend Leaf: Holder {}\nstruct W<T> {}\nextend<T> W<T>: Base {\n    type A = W<W<T>>\n    type B = W<[T]>\n}\nextend<T> W<T>: Holder {}\nfn get<S: Holder>(_s: S) {\n    let _x: [S.A] = []\n}\nfn main() {\n    get(Leaf())\n}";
    PROBE_STEPS.set(0);
    codes(src, &[]);
    let steps = PROBE_STEPS.get();
    // The one probe that the call starts uses the whole budget (8 associated types for each
    // level of the limit); the other bounds of the program take a few steps.
    let budget = 8 * CHOICE_DEPTH_LIMIT;
    assert!((budget..budget + 64).contains(&steps), "{steps} steps");
}

/// A class, an enum, an array, and an optional each add one nesting level. A type fits a
/// limit when its deepest part fits. The type below shares `X` between the places
/// at two depths: its depth is measured once, and the limit left at the second place is what
/// counts, not the one that `X` was measured with. A type with `2^n` paths and `n` distinct types
/// is measured in `n` steps, so the check ends.
#[test]
fn nests_within_should_count_each_level_and_measure_a_shared_type_once() {
    use crate::tir::{EnumId, StructId};
    type Wrap = fn(Type) -> Type;
    let wraps: [(&str, Wrap); 4] = [
        ("struct", |t| {
            Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&[t])))
        }),
        ("enum", |t| {
            Type::intern(TypeKind::Enum(EnumId(0), TypeArgs::intern(&[t])))
        }),
        ("array", Type::array),
        ("optional", Type::optional),
    ];
    let within = |ty, limit| nests_within(ty, limit, &mut FxHashMap::default());
    for (kind, wrap) in wraps {
        let ty = (0..4).fold(Type::I64, |t, _| wrap(t));
        assert!(within(ty, 4), "{kind} of depth 4 within 4");
        assert!(!within(ty, 3), "{kind} of depth 4 within 3");
        assert!(within(Type::I64, 0), "{kind}: a leaf within 0");
    }
    let wrap = wraps[0].1;
    let shared = (0..3).fold(Type::I64, |t, _| wrap(t));
    let deep = (0..3).fold(shared, |t, _| wrap(t));
    let pair = Type::intern(TypeKind::Struct(
        StructId(1),
        TypeArgs::intern(&[wrap(shared), deep]),
    ));
    // `shared` is 3 deep, `deep` is 6, and the pair is 7.
    assert!(within(pair, 7), "the pair within 7");
    assert!(!within(pair, 6), "the pair within 6");
    let doubled = |levels| {
        (0..levels).fold(Type::I64, |t, _| {
            Type::intern(TypeKind::Struct(StructId(2), TypeArgs::intern(&[t, t])))
        })
    };
    // Two shared arguments per level show the property from two levels on. The sizes 8, 16 and 24
    // are 4x to 12x that, and the largest ends in seconds if the memo fails: `2^25` visits.
    let visits = |levels| {
        NESTING_STEPS.set(0);
        assert!(within(doubled(levels), levels));
        NESTING_STEPS.get()
    };
    assert_near_linear(visits(8), visits(16), visits(24));
    let doubled = doubled(100);
    assert!(
        within(doubled, 100) && !within(doubled, 99),
        "100 shared levels"
    );
}

/// What the checker's probe does not follow, `mono` meets and reports: no panic, no program, and
/// the E0030 of the choice, at the type it writes, once, however the call that needs it is
/// written. Either the loop nests deeper than the probe goes (200 choices), or the chain needs
/// more steps than the limit (`W<Leaf>.B` is the 129th).
#[test]
fn mono_should_report_a_chain_that_the_probe_did_not_follow() {
    crate::on_compiler_stack(|| {
        let direct = "fn main() {\n    get(Leaf())\n}";
        let through = "fn pass<S: Holder>(s: S) {\n    get(s)\n}\nfn main() {\n    pass(Leaf())\n}";
        // `plain<i64>` waits on the worklist when `get<Leaf>` fails, and is not walked.
        let queued = "fn plain<T>(t: T) -> T {\n    t\n}\nfn main() {\n    get(Leaf())\n    print(plain(1))\n}";
        for levels in [CHOICE_DEPTH_LIMIT + 1, 200] {
            for (how, uses) in [
                ("direct", direct),
                ("through a generic function", through),
                ("with more work queued", queued),
            ] {
                let src = long_loop(levels, uses);
                let (program, diagnostics) = crate::front_end::front_end(&src);
                let found: Vec<_> = (diagnostics.iter())
                    .filter(|d| d.severity() == Severity::Error)
                    .map(|d| (d.code(), at(&src, d.span())))
                    .collect();
                let row = format!("{levels} levels, {how}");
                assert_eq!(found, [(Code::UnknownType, (17, 14))], "{row}");
                assert!(program.is_none(), "{row}: no program after an error");
            }
        }
    });
}

/// `body` inside `main` after the ambiguous `Label` and `Code` declarations (`Label` returning
/// `string` and `Code` returning `i64`), with optional `extra` top-level items before `fn main`.
fn ambiguous_pick_program(extra: &str, body: &str) -> String {
    format!(
        "interface Label {{\n    fn name(self) -> string\n}}\ninterface Code {{\n    fn name(self) -> i64\n}}\nstruct S {{}}\nextend S: Label {{\n    fn name(self) -> string {{\n        \"a\"\n    }}\n}}\nextend S: Code {{\n    fn name(self) -> i64 {{\n        2\n    }}\n}}\nfn id<T>(x: T) -> T {{ x }}\nfn take(n: i64) {{}}\nfn pair<T>(a: T, b: T) {{}}\nstruct P {{\n    n: i64\n}}\n{extra}fn main() {{\n    let s = S()\n    let k: i64 = 7\n    let o: i64? = None\n    {body}\n}}"
    )
}

/// Ambiguous `Label` and `Code` declarations with custom return types (`label_ret`, `label_body`)
/// and (`code_ret`, `code_body`) for `Label.name` and `Code.name`.
fn ambiguous_pick_with_returns(
    (label_ret, label_body): (&str, &str),
    (code_ret, code_body): (&str, &str),
    body: &str,
) -> String {
    format!(
        "interface Label {{\n    fn name(self) -> {label_ret}\n}}\ninterface Code {{\n    fn name(self) -> {code_ret}\n}}\nstruct S {{}}\nextend S: Label {{\n    fn name(self) -> {label_ret} {{\n        {label_body}\n    }}\n}}\nextend S: Code {{\n    fn name(self) -> {code_ret} {{\n        {code_body}\n    }}\n}}\nfn id<T>(x: T) -> T {{ x }}\nfn take(n: i64) {{}}\nfn pair<T>(a: T, b: T) {{}}\nstruct P {{\n    n: i64\n}}\nfn main() {{\n    let s = S()\n    let k: i64 = 7\n    let o: i64? = None\n    {body}\n}}"
    )
}

/// These rows mirror the B0 Step 8 pick-neighbour sweep across each required-type form.
fn closed_int_pick_rows() -> Vec<(&'static str, String, &'static str)> {
    vec![
        (
            "a typed let with open Int in scope",
            ambiguous_pick_program("", "let j = 7\n    let z: i64 = s.name()\n    print(z + j)"),
            "(call S.Code.name",
        ),
        (
            "a parameter with open Int in scope",
            ambiguous_pick_program("", "let j = 7\n    take(s.name())\n    print(j)"),
            "(call S.Code.name",
        ),
        (
            "a result with open Int in scope",
            ambiguous_pick_program(
                "fn r(s: S) -> i64 {\n    s.name()\n}\n",
                "let j = 7\n    print(r(s) + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "a field with open Int in scope",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let p = P(n: s.name())\n    print(p.n + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "an assignment to a closed Int local",
            ambiguous_pick_program("", "let mut j = 7\n    j = s.name()\n    print(j)"),
            "(call S.Code.name",
        ),
        (
            "a wrap with open Int in scope",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let z: i64? = s.name()\n    print((z ?? 0) + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "a branch under a required type with open Int condition",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let z: i64 = if j > 1 {\n        s.name()\n    } else {\n        0\n    }\n    print(z)",
            ),
            "(call S.Code.name",
        ),
        (
            "an array element under a required type with open Int in scope",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let z: [i64] = [s.name()]\n    print(z.len() + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "a type fixed through T",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let z: i64 = id(s.name())\n    print(z + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "a type fixed through Some with open Int in scope",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let z: i64? = Some(s.name())\n    print((z ?? 0) + j)",
            ),
            "(call S.Code.name",
        ),
        (
            "a type fixed through a generic constructor with open Int in scope",
            ambiguous_pick_program(
                "",
                "let j = 7\n    let r: Result<i64, string> = Ok(s.name())\n    print(r == Ok(1) && j == 7)",
            ),
            "(call S.Code.name",
        ),
        (
            "pair with closed j first",
            ambiguous_pick_program("", "let j = 7\n    pair(j, s.name())"),
            "(call S.Code.name",
        ),
        (
            "pair with s.name() first beside closed j",
            ambiguous_pick_program("", "let j = 7\n    pair(s.name(), j)"),
            "(call S.Code.name",
        ),
    ]
}

fn open_and_payload_pick_rows() -> Vec<(&'static str, String, &'static str)> {
    vec![
        (
            "pushing into an open Int array picks i64 over u8",
            "interface Small {\n    fn name(self) -> u8\n}\ninterface Code {\n    fn name(self) -> i64\n}\nstruct S {}\nextend S: Small {\n    fn name(self) -> u8 {\n        1\n    }\n}\nextend S: Code {\n    fn name(self) -> i64 {\n        1\n    }\n}\nfn main() {\n    let s = S()\n    let mut v = [0]\n    v.push(s.name())\n    print(v.len())\n}\n".to_string(),
            "(call S.Code.name",
        ),
        (
            "an open Int fits only the integer answer",
            ambiguous_pick_program("", "let mut q = 0\n    q = s.name()\n    print(q)"),
            "(call S.Code.name",
        ),
        (
            "an open Int reads as i64 for the pick",
            ambiguous_pick_with_returns(
                ("u8", "1"),
                ("i64", "2"),
                "let mut q = 0\n    q = s.name()\n    print(q)",
            ),
            "(call S.Code.name",
        ),
        (
            "the exact answer picks before the payload",
            ambiguous_pick_with_returns(
                ("i64?", "None"),
                ("i64", "2"),
                "let z: i64? = s.name()\n    print(z ?? 0)",
            ),
            "(call S.Label.name",
        ),
        (
            "an open Int from a sibling argument reads as i64",
            ambiguous_pick_program("", "let j = 7\n    pair(j, s.name())"),
            "(call S.Code.name",
        ),
        (
            "beside_side reads an open Int as i64",
            ambiguous_pick_program("", "let j = 7\n    print(id(s.name()) == j)"),
            "(call S.Code.name",
        ),
        (
            "equality with an integer literal picks i64",
            ambiguous_pick_program("", "print(id(s.name()) == 7)"),
            "(call S.Code.name",
        ),
    ]
}

fn assert_lowered_pick_rows(rows: &[(&str, String, &str)]) {
    for (row, src, part) in rows {
        let printed = lowered(src);
        assert!(printed.contains(part), "row `{row}`: {part} in {printed}");
    }
}

#[test]
fn pick_should_read_a_closed_int_as_i64() {
    with_prelude();
    // GIVEN an open `Int` local closed before a pick, or an optional beside its payload
    // WHEN `sisu check` runs on each closed-integer and optional-payload call
    // THEN each row is valid and picks the matching `i64` or exact optional answer
    assert_lowered_pick_rows(&closed_int_pick_rows());
    assert_lowered_pick_rows(&open_and_payload_pick_rows());
}

#[test]
fn pick_under_an_open_any_should_report_once() {
    // GIVEN `let mut v = []` and `v.push(s.name())` where `s.name()` is ambiguous
    // WHEN `sisu check` runs on it
    // THEN it reports only one E0156 at `name` and no E0050 at `[]`
    let src = ambiguous_pick_program(
        "",
        "let mut v = []\n    v.push(s.name())\n    print(v.len())",
    );
    let (_, ds) = checked(&src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::Ambiguous);
    assert_eq!(&src[errors[0].span().range()], "name");
}

/// Asserts that `src` gives one `Ambiguous` diagnostic matching `(method, receiver, pairs)` and
/// `let_name`.
fn assert_ambiguous_each(
    src: &str,
    method: &str,
    receiver: &str,
    pairs: &[(&str, &str)],
    name_pos: Option<usize>,
) -> Vec<Diagnostic> {
    let (_, ds) = checked(src);
    let let_name = name_pos.map(|start| Span::new(start, start + 1));
    let expected: Diagnostic = DiagnosticKind::Ambiguous {
        method: method.to_string(),
        receiver: receiver.to_string(),
        interfaces: pairs.iter().map(|&(i, _)| i.to_string()).collect(),
        at: ds[0].span(),
        help: Some(crate::diagnostic::AmbiguousHelp::Each {
            results: pairs
                .iter()
                .map(|&(_, ty)| crate::diagnostic::AmbiguousResult {
                    ty: ty.to_string(),
                    whole: true,
                })
                .collect(),
            let_name,
        }),
    }
    .into();
    assert_eq!(ds, vec![expected]);
    ds
}

/// Byte offset of `name` in `let <name> = ` inside `src`.
fn let_name_pos(src: &str, needle: &str) -> usize {
    src.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` should be in the program"))
        + "let ".len()
}

/// A program with three distinct `Convert<T>` answers on `Celsius` and an untyped `let x`.
const CONVERT_THREE: &str = "interface Convert<T> {\n    fn convert(self) -> T\n}\nstruct Fahrenheit {\n    d: f64\n}\nstruct Kelvin {\n    d: f64\n}\nstruct Rankine {\n    d: f64\n}\nstruct Celsius {\n    d: f64\n}\nextend Celsius: Convert<Fahrenheit> {\n    fn convert(self) -> Fahrenheit { Fahrenheit(d: self.d) }\n}\nextend Celsius: Convert<Kelvin> {\n    fn convert(self) -> Kelvin { Kelvin(d: self.d) }\n}\nextend Celsius: Convert<Rankine> {\n    fn convert(self) -> Rankine { Rankine(d: self.d) }\n}\nfn main() {\n    let c = Celsius(d: 100.0)\n    let x = c.convert()\n    print(c.d)\n}";

#[test]
fn different_results_should_name_each_answer() {
    // GIVEN ambiguous calls whose answers each have a distinct result type
    let later_use =
        ambiguous_pick_program("", "let x = s.name()\n    let y: i64 = x\n    print(y)");
    let join_member = ambiguous_pick_program("", "print(s.name() == true)");
    let typed_let = ambiguous_pick_program("", "let b: bool = s.name()");
    let wildcard_let = ambiguous_pick_program("", "let _ = s.name()");
    let mut_let = ambiguous_pick_program("", "let mut m = s.name()\n    print(m)");

    // WHEN `sisu check` runs on them
    // THEN each gets E0156 with help and unsafe `: <T>` fixes only for an untyped `let`
    fix_rows(&[
        FixRow {
            id: "a later use does not pick",
            src: later_use.clone(),
            reports: vec![
                Report::new(Code::Ambiguous, ("s.", "name"))
                    .help(true)
                    .fix(false, 1, ("let x =", "let x: string ="))
                    .fix(false, 1, ("let x =", "let x: i64 =")),
            ],
        },
        FixRow {
            id: "a non-picking join member under no required type reports each answer",
            src: join_member.clone(),
            reports: vec![Report::new(Code::Ambiguous, ("s.", "name")).help(true)],
        },
        FixRow {
            id: "a typed let that matches neither answer gets no fix",
            src: typed_let,
            reports: vec![Report::new(Code::Ambiguous, ("s.", "name")).help(true)],
        },
        FixRow {
            id: "a wildcard let gets no fix",
            src: wildcard_let,
            reports: vec![Report::new(Code::Ambiguous, ("s.", "name")).help(true)],
        },
        FixRow {
            id: "a mutable untyped let gets unsafe fixes after the name",
            src: mut_let,
            reports: vec![
                Report::new(Code::Ambiguous, ("s.", "name"))
                    .help(true)
                    .fix(false, 1, ("let mut m =", "let mut m: string ="))
                    .fix(false, 1, ("let mut m =", "let mut m: i64 =")),
            ],
        },
        FixRow {
            id: "three distinct answers get three unsafe fixes after the let name",
            src: CONVERT_THREE.to_string(),
            reports: vec![
                Report::new(Code::Ambiguous, ("c.", "convert"))
                    .help(true)
                    .fix(false, 1, ("let x =", "let x: Fahrenheit ="))
                    .fix(false, 1, ("let x =", "let x: Kelvin ="))
                    .fix(false, 1, ("let x =", "let x: Rankine =")),
            ],
        },
    ]);

    let x_start = let_name_pos(&later_use, "let x = ");
    let ds_later = assert_ambiguous_each(
        &later_use,
        "name",
        "S",
        &[("Label", "string"), ("Code", "i64")],
        Some(x_start),
    );
    assert_eq!(
        fixes(&later_use, &ds_later[0]),
        vec![
            (false, vec![(28, 10, "", ": string".to_string())]),
            (false, vec![(28, 10, "", ": i64".to_string())]),
        ]
    );
    assert_ambiguous_each(
        &join_member,
        "name",
        "S",
        &[("Label", "string"), ("Code", "i64")],
        None,
    );

    let three_x = let_name_pos(CONVERT_THREE, "let x = ");
    let ds_three = assert_ambiguous_each(
        CONVERT_THREE,
        "convert",
        "Celsius",
        &[
            ("Convert<Fahrenheit>", "Fahrenheit"),
            ("Convert<Kelvin>", "Kelvin"),
            ("Convert<Rankine>", "Rankine"),
        ],
        Some(three_x),
    );
    assert_eq!(
        fixes(CONVERT_THREE, &ds_three[0]),
        vec![
            (false, vec![(27, 10, "", ": Fahrenheit".to_string())]),
            (false, vec![(27, 10, "", ": Kelvin".to_string())]),
            (false, vec![(27, 10, "", ": Rankine".to_string())]),
        ]
    );
}

#[test]
fn shared_result_should_keep_the_help_of_main() {
    // GIVEN ambiguous calls with a shared result, an unknown generic result, an associated type,
    // or all equal results
    let pairs = "interface I<T, U> {\n    fn m(self) -> T\n}\nstruct C {}\nextend C: I<i64, bool> {\n    fn m(self) -> i64 { 1 }\n}\nextend C: I<i64, char> {\n    fn m(self) -> i64 { 2 }\n}\nextend C: I<string, bool> {\n    fn m(self) -> string { \"s\" }\n}\nfn main() {\n    let c = C()\n    let x = c.m()\n}";
    let generic = "interface One {\n    fn make<U>(self, x: U) -> U\n}\ninterface Many {\n    fn make<V>(self, x: V) -> [V]\n}\nstruct C {}\nextend C: One {\n    fn make<U>(self, x: U) -> U { x }\n}\nextend C: Many {\n    fn make<V>(self, x: V) -> [V] { [x] }\n}\nfn main() {\n    let n: i64 = C().make(1)\n    print(n)\n}";
    let associated = "interface Source {\n    type Item\n}\ninterface Feed {\n    type Item\n}\nfn show<S: Source & Feed>(x: S.Item) {}\nfn main() {}";
    let same = "interface A {\n    fn name(self) -> string\n}\ninterface B {\n    fn name(self) -> string\n}\nstruct C {}\nextend C: A {\n    fn name(self) -> string { \"a\" }\n}\nextend C: B {\n    fn name(self) -> string { \"b\" }\n}\nfn main() {\n    let c = C()\n    let n = c.name()\n}";

    // WHEN `sisu check` runs on each
    // THEN `pairs` keeps its help with no fix, and the other three keep no help and no fix
    fix_rows(&[
        FixRow {
            id: "shared result and unique result keep main help without fixes",
            src: pairs.to_string(),
            reports: vec![Report::new(Code::Ambiguous, ("c.", "m")).help(true)],
        },
        FixRow {
            id: "unknown generic result keeps no help and no fix",
            src: generic.to_string(),
            reports: vec![Report::new(Code::Ambiguous, ("C().", "make"))],
        },
        FixRow {
            id: "associated type keeps no help and no fix",
            src: associated.to_string(),
            reports: vec![Report::new(Code::Ambiguous, ("S.", "Item"))],
        },
        FixRow {
            id: "same result type keeps no help and no fix",
            src: same.to_string(),
            reports: vec![Report::new(Code::Ambiguous, ("c.", "name"))],
        },
    ]);
}

#[test]
fn safe_call_should_wrap_ambiguous_results_as_optional() {
    // GIVEN ambiguous safe calls whose answers return plain, optional, or shared result types
    let plain_and_plain = ambiguous_pick_with_returns(
        ("string", "\"a\""),
        ("i64", "2"),
        "let c: S? = Some(s)\n    let n = c?.name()\n    print(n == None)",
    );
    let optional_and_plain = ambiguous_pick_with_returns(
        ("string?", "None"),
        ("i64", "2"),
        "let c: S? = Some(s)\n    let n = c?.name()\n    print(n == None)",
    );
    let optional_and_same_payload = ambiguous_pick_with_returns(
        ("string?", "None"),
        ("string", "\"b\""),
        "let c: S? = Some(s)\n    let n = c?.name()\n    print(n == None)",
    );
    let typed_optional_let = ambiguous_pick_with_returns(
        ("string", "\"a\""),
        ("i64", "2"),
        "let c: S? = Some(s)\n    let b: bool? = c?.name()\n    print(b == None)",
    );
    let bound_safe = ambiguous_pick_program(
        "fn pick<T: Label & Code>(c: T?) {\n    let n = c?.name()\n    print(n == None)\n}\n",
        "",
    );

    // WHEN `sisu check` runs on each safe call
    // THEN each answer type becomes optional before comparing results and emitting help or fixes
    fix_rows(&[
        FixRow {
            id: "two plain results wrap as optionals with unsafe fixes",
            src: plain_and_plain.clone(),
            reports: vec![
                Report::new(Code::Ambiguous, ("c?.", "name"))
                    .help(true)
                    .fix(false, 1, ("let n =", "let n: string? ="))
                    .fix(false, 1, ("let n =", "let n: i64? =")),
            ],
        },
        FixRow {
            id: "one optional and one plain distinct result keep both optional fixes",
            src: optional_and_plain.clone(),
            reports: vec![
                Report::new(Code::Ambiguous, ("c?.", "name"))
                    .help(true)
                    .fix(false, 1, ("let n =", "let n: string? ="))
                    .fix(false, 1, ("let n =", "let n: i64? =")),
            ],
        },
        FixRow {
            id: "optional and plain of the same payload match and give no help",
            src: optional_and_same_payload,
            reports: vec![Report::new(Code::Ambiguous, ("c?.", "name"))],
        },
        FixRow {
            id: "a typed let on a safe call keeps optional help without fixes",
            src: typed_optional_let.clone(),
            reports: vec![Report::new(Code::Ambiguous, ("c?.", "name")).help(true)],
        },
        FixRow {
            id: "a safe call on a bounded type parameter wraps both optional fixes",
            src: bound_safe.clone(),
            reports: vec![
                Report::new(Code::Ambiguous, ("c?.", "name"))
                    .help(true)
                    .fix(false, 1, ("let n =", "let n: string? ="))
                    .fix(false, 1, ("let n =", "let n: i64? =")),
            ],
        },
    ]);

    for (src, receiver, let_name) in [
        (
            &plain_and_plain,
            "S",
            Some(let_name_pos(&plain_and_plain, "let n = ")),
        ),
        (
            &optional_and_plain,
            "S",
            Some(let_name_pos(&optional_and_plain, "let n = ")),
        ),
        (&typed_optional_let, "S", None),
        (
            &bound_safe,
            "T",
            Some(let_name_pos(&bound_safe, "let n = ")),
        ),
    ] {
        assert_ambiguous_each(
            src,
            "name",
            receiver,
            &[("Label", "string?"), ("Code", "i64?")],
            let_name,
        );
    }
}

/// A deep reverse chain of member-bearing associated-type bounds resolves without stack overflow.
#[test]
fn deep_associated_type_bound_chain_should_resolve_without_overflow() {
    crate::on_compiler_stack(|| {
        let mut src = String::from(
            "interface Has<X> {\n    type Inner\n}\ninterface I0<T: I1> {\n    fn f(self, x: T.A.Inner)\n}\n",
        );
        for i in 1..200 {
            let _ = writeln!(
                src,
                "interface I{i} {{\n    type Next: I{}\n    type A: Has<Self.Next.A.Inner>\n}}",
                i + 1
            );
        }
        src.push_str("interface I200 {\n    type B\n    type A: Has<Self.B>\n}\nfn main() {}");
        clean(&src);
    });
}

/// Resolving K member-bearing associated types over a parameter closure of size C is O(K + C).
#[test]
fn associated_type_member_bounds_should_compute_parameter_closures_once() {
    let wide_src = |k: usize, c: usize| {
        let mut src = String::from(
            "interface Has<X, Y> {\n    type Out\n}\ninterface C0 {\n    type Item\n}\n",
        );
        for i in 1..c {
            let _ = writeln!(src, "interface C{i}: C{} {{}}", i - 1);
        }
        let _ = writeln!(
            src,
            "interface I<U: C{}, T: J<U>> {{\n    fn f(self, x: T.A0.Out)\n}}",
            c - 1
        );
        let _ = writeln!(src, "interface J<U: C{}> {{\n    type B", c - 1);
        for i in 0..k {
            let _ = writeln!(src, "    type A{i}: Has<U.Item, Self.B>");
        }
        src.push_str("}\nfn main() {}");
        src
    };
    let chain_src = |n: usize| {
        let mut src = String::from(
            "interface Has<X> {\n    type Inner\n}\ninterface I0<T: I1> {\n    fn f(self, x: T.A.Inner)\n}\n",
        );
        for i in 1..n {
            let _ = writeln!(
                src,
                "interface I{i} {{\n    type Next: I{}\n    type A: Has<Self.Next.A.Inner>\n}}",
                i + 1
            );
        }
        let _ = writeln!(
            src,
            "interface I{n} {{\n    type B\n    type A: Has<Self.B>\n}}\nfn main() {{}}"
        );
        src
    };
    let measure = |src: &str| {
        CLOSURE_STEPS.set(0);
        LOOKUP_STEPS.set(0);
        BOUND_STEPS.set(0);
        SCOPES_KEPT.set(0);
        clean(src);
        (
            CLOSURE_STEPS.get() + LOOKUP_STEPS.get() + BOUND_STEPS.get(),
            SCOPES_KEPT.get(),
        )
    };
    // Fixed C = 30 with K = 20, 40, 60: steps grow linearly in K and scopes stay constant.
    let (s20, k20) = measure(&wide_src(20, 30));
    let (s40, k40) = measure(&wide_src(40, 30));
    let (s60, k60) = measure(&wide_src(60, 30));
    assert_near_linear(s20, s40, s60);
    assert_eq!(k20, k40);
    assert_eq!(k40, k60);
    assert!(
        s60 - s20 < 40 * 10,
        "step delta {} should be O(K), not O(K * C)",
        s60 - s20
    );

    // Scaling K and C together detects O(K * C) regressions immediately.
    let (both20, _) = measure(&wide_src(20, 20));
    let (both40, _) = measure(&wide_src(40, 40));
    let (both60, _) = measure(&wide_src(60, 60));
    assert_near_linear(both20, both40, both60);

    // Reverse chain of interfaces: closure, lookup, and bound steps scale linearly in N.
    let (c20, _) = measure(&chain_src(20));
    let (c40, _) = measure(&chain_src(40));
    let (c60, _) = measure(&chain_src(60));
    assert_near_linear(c20, c40, c60);

    // Deferred Self-member parameter bounds do not clone scopes per parameter.
    let self_params_src = |n: usize| {
        let mut src = String::from("interface Has<X> {\n    type Inner\n}\ninterface P<");
        for i in 0..n {
            if i > 0 {
                src.push_str(", ");
            }
            let _ = write!(src, "U{i}: Has<Self.A.Inner>");
        }
        src.push_str("> {\n    type A: Has<i64>\n}\nfn main() {}");
        src
    };
    let (p20, scopes20) = measure(&self_params_src(20));
    let (p40, scopes40) = measure(&self_params_src(40));
    let (p60, scopes60) = measure(&self_params_src(60));
    assert_near_linear(p20, p40, p60);
    assert_eq!(scopes20, scopes40);
    assert_eq!(scopes40, scopes60);
}

/// Temporary Pass 1b state is dropped once `interface_signatures` completes.
#[test]
fn interface_signatures_should_leave_all_states_done_and_work_bodies_cleared() {
    let src = "interface Has<X> {\n    type Inner\n}\ninterface I<T: J<i64>> {\n    fn f(self, x: T.A.Inner)\n}\ninterface J<U: Has<Self.B.Inner>> {\n    type B: Has<i64>\n    type A: Has<Self.B>\n}\ninterface Loop {\n    type A: Has<Self.A.Inner>\n}\nfn main() {}";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let items: Vec<&ast::Item> = program.items.iter().collect();
    checker.collect_names(&items, items.len(), &program.broken);
    checker.interface_signatures(&items);
    assert!(checker.interfaces_resolved);
    assert!(checker.pass1b.is_none());
}

/// Mutual parameter and associated-type cycles emit `BoundsLoop` help for first and later params.
#[test]
fn mutual_param_assoc_cycle_should_emit_bounds_loop_help() {
    for (name, src, want) in [
        (
            "first param mutual cycle",
            "interface Has<X> {\n    type Inner\n}\ninterface J<U: Has<Self.A.Inner>> {\n    type A: Has<U.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (5, 19)),
        ),
        (
            "second param mutual cycle",
            "interface Has<X> {\n    type Inner\n}\ninterface J<X, U: Has<Self.A.Inner>> {\n    type A: Has<U.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (5, 19)),
        ),
    ] {
        let (_, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        assert_eq!(found, [want], "{name}");
        assert!(
            ds[0].help().is_some(),
            "{name}: mutual param-assoc cycle should emit BoundsLoop help"
        );
    }
}

#[test]
fn safe_call_should_suggest_optional_when_one_answer_is_unique() {
    // GIVEN an ambiguous safe call where two answers share a result type and one is unique
    let pairs_safe = "interface Pair2<T, U> {\n    fn first(self) -> T\n}\nstruct Tag {\n    n: i64\n}\nextend Tag: Pair2<i64, bool> {\n    fn first(self) -> i64 { self.n }\n}\nextend Tag: Pair2<i64, char> {\n    fn first(self) -> i64 { self.n + 1 }\n}\nextend Tag: Pair2<string, bool> {\n    fn first(self) -> string { \"tag\" }\n}\nfn main() {\n    let t: Tag? = Some(Tag(n: 1))\n    let n = t?.first()\n    print(n == None)\n}";

    // WHEN `sisu check` runs on it
    // THEN the single-let help suggests the optional type of the unique answer
    fix_rows(&[FixRow {
        id: "a shared payload with one unique answer suggests an optional let",
        src: pairs_safe.to_string(),
        reports: vec![Report::new(Code::Ambiguous, ("t?.", "first")).help(true)],
    }]);

    let (_, ds) = checked(pairs_safe);
    assert_eq!(
        ds,
        vec![
            DiagnosticKind::Ambiguous {
                method: "first".to_string(),
                receiver: "Tag".to_string(),
                interfaces: vec![
                    "Pair2<i64, bool>".to_string(),
                    "Pair2<i64, char>".to_string(),
                    "Pair2<string, bool>".to_string(),
                ],
                at: ds[0].span(),
                help: Some(crate::diagnostic::AmbiguousHelp::One {
                    call: "t?.first()".to_string(),
                    binding: "n".to_string(),
                    ty: "string?".to_string(),
                }),
            }
            .into()
        ]
    );
}

/// Missing associated types in interface parameter and associated-type bounds emit plain E0030
/// without loop help.
#[test]
fn missing_associated_type_in_interface_bounds_should_report_without_loop_help() {
    for (name, src, want) in [
        (
            "K1: Conv does not declare Inner",
            "interface Conv<X> {}\ninterface K<U: Conv<U.Inner>> {}\nfn main() {}",
            (Code::UnknownType, (2, 23)),
        ),
        (
            "K2: self-declaring bound Has2<U.Inner> gives plain E0030",
            "interface Has2<X> {\n    type Inner\n}\ninterface K<U: Has2<U.Inner>> {}\nfn main() {}",
            (Code::UnknownType, (4, 23)),
        ),
        (
            "M: assoc bound Conv does not declare Inner",
            "interface Conv<X> {}\ninterface M {\n    type A: Conv<Self.A.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (3, 25)),
        ),
        (
            "N: non-declaring assoc bound Has2 is not forced so Self.A gives plain E0030",
            "interface Conv<X> {}\ninterface Has2<X> {\n    type Out\n}\ninterface N<U: Conv<Self.A.Inner>> {\n    type A: Has2<U.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (5, 28)),
        ),
        (
            "N2: declaring assoc bound Has2 resolves on demand so U gives plain E0030",
            "interface Conv<X> {}\ninterface Has2<X> {\n    type Inner\n}\ninterface N<U: Conv<Self.A.Inner>> {\n    type A: Has2<U.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (6, 20)),
        ),
        (
            "S13: self-declaring assoc bound Has<Self.A.Inner> gives plain E0030",
            "interface Has<X> {\n    type Inner\n}\ninterface I {\n    type A: Has<Self.A.Inner>\n}\nfn main() {}",
            (Code::UnknownType, (5, 24)),
        ),
    ] {
        let (_, ds) = checked(src);
        let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
        assert_eq!(found, [want], "{name}");
        assert!(
            ds[0].help().is_none(),
            "{name}: missing associated type should not emit BoundsLoop help"
        );
    }
}

#[test]
fn truncated_result_type_should_omit_broken_e0156_fix() {
    // GIVEN an ambiguous call in an untyped `let` where a candidate's return type exceeds the
    // 256-byte display limit and is cut with `...`
    let long_a = "VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<i64, i64>, i64>, i64>, \
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<i64, i64>>";
    let long_b = "VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<\
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<string, string>, string>, string>, \
        VeryLongStructNameForTestingTypeTruncationBeyondLimit<string, string>>";
    let one_cut = format!(
        "struct VeryLongStructNameForTestingTypeTruncationBeyondLimit<A, B> {{\n    a: A\n    b: B\n}}\ninterface I1 {{\n    fn f(self) -> {long_a}\n}}\ninterface I2 {{\n    fn f(self) -> i64\n}}\nstruct S {{}}\nextend S: I1 {{\n    fn f(self) -> {long_a} {{\n        panic(\"x\")\n    }}\n}}\nextend S: I2 {{\n    fn f(self) -> i64 {{\n        2\n    }}\n}}\nfn main() {{\n    let s = S()\n    let x = s.f()\n    print(x)\n}}"
    );
    let safe_cut = format!(
        "struct VeryLongStructNameForTestingTypeTruncationBeyondLimit<A, B> {{\n    a: A\n    b: B\n}}\ninterface I1 {{\n    fn f(self) -> {long_a}\n}}\ninterface I2 {{\n    fn f(self) -> i64\n}}\nstruct S {{}}\nextend S: I1 {{\n    fn f(self) -> {long_a} {{\n        panic(\"x\")\n    }}\n}}\nextend S: I2 {{\n    fn f(self) -> i64 {{\n        2\n    }}\n}}\nfn main() {{\n    let s: S? = Some(S())\n    let x = s?.f()\n    print(x == None)\n}}"
    );
    let both_cut = format!(
        "struct VeryLongStructNameForTestingTypeTruncationBeyondLimit<A, B> {{\n    a: A\n    b: B\n}}\ninterface I1 {{\n    fn f(self) -> {long_a}\n}}\ninterface I2 {{\n    fn f(self) -> {long_b}\n}}\nstruct S {{}}\nextend S: I1 {{\n    fn f(self) -> {long_a} {{\n        panic(\"x\")\n    }}\n}}\nextend S: I2 {{\n    fn f(self) -> {long_b} {{\n        panic(\"y\")\n    }}\n}}\nfn main() {{\n    let s = S()\n    let x = s.f()\n    print(x)\n}}"
    );

    // WHEN `sisu check` runs on each program
    // THEN only candidates with whole, non-truncated type names get unsafe `: <T>` fixes
    fix_rows(&[
        FixRow {
            id: "one truncated candidate omits its fix and keeps the other",
            src: one_cut,
            reports: vec![Report::new(Code::Ambiguous, ("s.", "f")).help(true).fix(
                false,
                1,
                ("let x = ", "let x: i64 = "),
            )],
        },
        FixRow {
            id: "safe call with one truncated candidate keeps the optional fix for the other",
            src: safe_cut,
            reports: vec![Report::new(Code::Ambiguous, ("s?.", "f")).help(true).fix(
                false,
                1,
                ("let x = ", "let x: i64? = "),
            )],
        },
        FixRow {
            id: "two truncated candidates keep the help and emit no fixes",
            src: both_cut,
            reports: vec![Report::new(Code::Ambiguous, ("s.", "f")).help(true)],
        },
    ]);
}

#[test]
fn duplicate_assoc_binding_in_bound_should_be_defined_twice() {
    let bound_src = "\
fn f<I: Iterator<Item = i64, Item = string>>(mut it: I) {
    let _ = it.next()
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, bound_src);
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.code(), at(bound_src, d.span())))
        .collect();
    assert_eq!(errors, [(Code::DefinedTwice, (1, 30))]);

    let extend_src = "\
interface Has {
    type Item
    fn get(self) -> Item
}
extend Has<Item = i64, Item = string> {
    fn f(self) -> i64 { 1 }
}
fn main() {}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, extend_src);
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.code(), at(extend_src, d.span())))
        .collect();
    assert_eq!(errors, [(Code::DefinedTwice, (5, 24))]);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "interface conformance fixtures share one contract table"
)]
fn interface_deferred_bindings_self_members_and_broken_conformances_should_check_or_report() {
    let valid = "\
interface Map<K> { type V }
struct Table {}
extend Table: Map<i64> { type V = i64 }
fn put<K, V, M: Map<K, V = V>>(_m: M, _k: K, _v: V) {}

interface Container {
    type Elem
    type Iter: Iterator<Item = Self.Elem>
}
interface Tag<T> {}
interface Complex<
    A: Tag<[Self.X]>,
    B: Tag<(i64) -> Self.X>,
    C: Tag<any Tag<Self.X>>
> {
    type X
}
struct FnPair { f: (i64) -> i64; g: (i64) -> i64 }
fn id_i(x: i64) -> i64 { x }
fn main() {
    put(Table(), 1, 2)
    let _p = FnPair(f: id_i, g: id_i)
}
";
    let (prog, ds) = checked_with(PRELUDE_SOURCE, valid);
    assert!(prog.is_some(), "valid interfaces: {ds:?}");
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "valid interfaces: {errs:?}");

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "deferred bound mismatch and uninferred binding",
            "\
interface Map<K> { type V }
struct Table {}
extend Table: Map<i64> { type V = i64 }
fn put<K, V, M: Map<K, V = V>>(_m: M, _k: K, _v: V) {}
fn get<K, V, M: Map<K, V = V>>(_m: M, _k: K) -> V { loop {} }
fn main() {
    put(Table(), 1, \"bad\")
    let _ = get(Table(), 1)
}
",
            &[Code::NotConform, Code::CannotInfer],
        ),
        (
            "ambiguous binding, unknown binding RHS, function bound, bad Self assoc, conflicting binding",
            "\
interface A { type X }
interface B { type X }
interface C: A, B {}
fn f1<T: C<X = i64>>(_x: T) {}
fn f2<T: Iterator<Item = Missing>>(_x: T) {}
fn f3<T: (i64) -> i64>(_x: T) {}
interface BadContainer {
    type Iter: Iterator<Item = Self.Missing>
}
fn need<T: Iterator<Item = i64>>(_x: T) {}
fn conflict<T: Iterator<Item = string>>(x: T) { need(x) }
fn main() {}
",
            &[
                Code::Ambiguous,
                Code::UnknownType,
                Code::NotAnInterface,
                Code::ProjectionInBinding,
                Code::NotConform,
            ],
        ),
        (
            "broken Eq conformance and bad fields in eq",
            "\
struct Broken { f: (i64) -> i64 }
extend Broken: Eq {}
struct BadFields { a: Missing; b: (i64) -> i64 }
fn id_i(x: i64) -> i64 { x }
fn main() {
    let _ = Broken(f: id_i) == Broken(f: id_i)
}
",
            &[Code::ConformanceBody, Code::UnknownType, Code::NoOperator],
        ),
        (
            "self-member invalid projection bases",
            "\
interface Tag<T> {}
interface BadBases<D: Tag<Self.Missing>, E: Tag<[Self.Missing]>> {
    type X
}
fn main() {}
",
            &[Code::UnknownType, Code::UnknownType],
        ),
        (
            "diverging interpolation in print",
            "fn main() { loop { print(\"{break}\") } }\n",
            &[Code::PrintNever],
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
    reason = "pass-1b and open-binding fixtures share one contract table"
)]
fn interface_pass1b_open_bindings_meets_and_assoc_edges_should_check_or_report() {
    let valid_cases = [
        (
            "names_self_member in array and fn, Iterator & Iterable, head_changed, probed fn twice",
            "\
interface J<T> {}
interface SelfRefs<T: J<[Self.X]> & J<(Self.X) -> i64> & J<(i64) -> Self.X>> {
    type X
}
fn both_iter<T: Iterator & Iterable>(_x: T) {}
interface HasA { type A }
interface Need<X> {}
interface Duo<T: HasA<A = i64>, U: Need<T.A>> {}
interface Probe { type Out }
struct Pair<A, B> { a: A; b: B }
struct PS {}
extend PS: Probe { type Out = Pair<(i64) -> i64, (i64) -> i64> }
fn use_p<T: Probe>(_x: T) {}
fn main() {
    use_p(PS())
}
",
        ),
        (
            "open bindings and iargs defaulted at end of body",
            "\
interface Super<A> { type Out }
interface Sub<A>: Super<A> {}
struct S {}
extend S: Super<i64> { type Out = i64 }
extend S: Sub<i64> {}
fn check_sub<T: Sub<A, Out = B>, A, B>(_x: T, _a: A, _b: B) {}
fn main() {
    check_sub(S(), 1, 2)
}
",
        ),
        (
            "cross-assoc self_read in Pass 1b",
            "\
interface HasX { type X }
interface B<T> {}
interface CrossAssoc {
    type A: B<Self.C.X>
    type C: HasX
}
fn main() {}
",
        ),
        (
            "assoc_rule3 diamond and generic super-interface in find_iterator_in_bounds",
            "\
interface Base {}
interface L: Base {}
interface R: Base {}
interface Gen<X> {}
interface SubIter: L, R, Gen<i64>, Iterator {}
fn get_item<T: SubIter>(x: T.Item) -> T.Item { x }
fn main() {}
",
        ),
    ];
    for (row, src) in valid_cases {
        let (prog, ds) = checked_with(PRELUDE_SOURCE, src);
        assert!(prog.is_some(), "valid row `{row}`: {ds:?}");
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "valid row `{row}`: {errs:?}");
    }

    let err_cases: &[(&str, &str, &[Code])] = &[
        (
            "check_display and conforms_display on NEVER",
            "\
fn show<T: Display>(_x: T) {}
fn f(c: bool) {
    if c {
        print(if c { return } else { return })
    }
    if c {
        let x = if c { return } else { return }
        show(x)
    }
}
fn main() { f(false) }
",
            &[Code::PrintNever, Code::NoValue],
        ),
        (
            "has_disallowed_resolved_assoc and NotInterface::Function inheritance",
            "\
interface Has { type Item }
interface J { type Out }
struct Pair<A, B> { a: A; b: B }
interface Good {
    type B
    type A: J<Out = Self.B>
}
interface Bad<T: Has> {
    type A: J<Out = Pair<T.Item, T.Item>>
}
interface BadFn<T: Has>: (T.Item) -> i64 {}
fn main() {}
",
            &[Code::ProjectionInBinding, Code::NotAnInterface],
        ),
        (
            "NoCopy on assoc with member-bearing bound, NoCopy with binding, InterfaceAsType in fn",
            "\
interface A { type X }
interface B<T> {}
interface C { type Y: A & NoCopy & B<Self.Y.X> }
fn bad_nc<T: NoCopy<Item = i64>>(_x: T) {}
fn bad_fn(_g: (Display) -> i64) {}
fn main() {}
",
            &[
                Code::NoCopyNotAllowed,
                Code::UnknownType,
                Code::InterfaceAsType,
            ],
        ),
        (
            "meets NoCopy and assoc binding mismatch plus missing super-interface",
            "\
interface Has { type Item }
interface I1 { fn f<T: NoCopy>(self, x: T) }
interface I2 { fn f<T: Has<Item = i64>>(self, x: T) }
struct S {}
extend S: I1 { fn f<T>(self, _x: T) {} }
extend S: I2 { fn f<T: Has<Item = string>>(self, _x: T) {} }
interface BadSuper: Missing {}
fn bad_bounds<T: BadSuper & Missing2>(_x: T) {}
fn main() {}
",
            &[
                Code::ConformanceBody,
                Code::ConformanceBody,
                Code::UnknownType,
                Code::UnknownType,
            ],
        ),
        (
            "first_binding_mismatch unknown, missing Item, open expected, and failing open Int arg",
            "\
interface Conv<U> {}
struct S {}
fn need_conv<T: Conv<U>, U>(_x: T, _y: U) {}
fn need_iter<T: Iterator<Item = i64>>(_x: T) {}
fn need_iter_open<T: Iterator<Item = U>, U>(_x: T, _u: U?) {}
struct BadIter {}
extend BadIter: Iterator { fn next(mut self) -> i64? { None } }
fn from_unknown<U: Missing>(u: U) { need_iter(u) }
fn main() {
    need_conv(S(), 1)
    need_iter(BadIter())
    need_iter_open(BadIter(), None)
}
",
            &[
                Code::ConformanceBody,
                Code::UnknownType,
                Code::NotConform,
                Code::CannotInfer,
            ],
        ),
        (
            "Pass 1b on-demand mutual interface bounds and unknown param in assoc bound",
            "\
interface HasX { type X }
interface HasY { type Y }
interface J<T> {}
interface I1<T: Missing> { type A: J<T.X> }
interface I2<T: J<U.X> & HasY, U: HasX & J<T.Y>> {}
fn main() {}
",
            &[Code::UnknownType],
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
fn interface_and_conform_move_only_never_and_iterable_edges_should_check_or_report() {
    let valid = "\
struct File: NoCopy { fd: i64 }
struct Box<T: NoCopy> { v: T }
interface Tag {}
extend<T: NoCopy> Box<T>: Tag {}
fn need_tag<T: Tag & NoCopy>(_x: T) {}
struct MyIter { cur: i64 }
extend MyIter: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
fn main() {
    let b = Box(v: File(fd: 1))
    need_tag(b)
    for _ in MyIter(cur: 0) {}
}
";
    let (prog, ds) = checked_with(PRELUDE_SOURCE, valid);
    assert!(prog.is_some(), "valid iface batch3: {ds:?}");
    assert!(errors(valid, &ds).is_empty(), "valid iface batch3: {ds:?}");

    let bad = "\
struct File: NoCopy { fd: i64 }
struct Box<T> { v: T }
interface Tag {}
extend<T> Box<T>: Tag {}
fn need_tag<T: Tag>(_x: T) {}
fn need_copy<T>(_x: T) {}
struct BadIter: NoCopy { cur: i64 }
extend BadIter: Iterator {
    type Item = i64
    fn next(mut self) -> i64? { None }
}
fn main() {
    need_copy(File(fd: 1))
    let b = Box(v: File(fd: 1))
    need_tag(b)
    for _ in BadIter(cur: 0) {}
}
";
    let (_, ds) = checked_with(PRELUDE_SOURCE, bad);
    let errs: Vec<Code> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert!(errs.len() >= 2, "bad iface batch3: {ds:?}");
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row for each case of the table")]
fn inherited_interface_should_reject_associated_type_alias_arguments() {
    let prelude = "\
interface Source {
    type Val
}
interface Has<U> {}
type It<T> = T.Val
struct Good: Source {
    type Val = i64
    n: i64
}
";
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "primary repro",
            format!(
                "{prelude}\
interface Child: Has<It<Good>> {{}}
struct ItemBox: Child {{}}
fn needs_i64<T: Has<i64>>(x: T) {{
    let _ = x
}}
fn main() {{
    needs_i64(ItemBox())
}}
"
            ),
            vec![
                (Code::InheritedArgument, (10, 22)),
                (Code::NotConform, (16, 15)),
            ],
        ),
        (
            "enum conformance",
            format!(
                "{prelude}\
interface Child: Has<It<Good>> {{}}
enum E: Child {{
    A
}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "transitive inheritance",
            format!(
                "{prelude}\
interface Mid: Has<It<Good>> {{}}
interface Child: Mid {{}}
struct ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 20))],
        ),
        (
            "nested alias",
            "\
interface Source {
    type Val
}
interface Has<U> {}
type It<T> = [T.Val]
struct Good: Source {
    type Val = i64
    n: i64
}
interface Child: Has<It<Good>> {}
struct ItemBox: Child {}
fn main() {}
"
            .to_owned(),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "wrapped optional alias",
            format!(
                "{prelude}\
interface Child: Has<It<Good>?> {{}}
struct ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "wrapped generic struct alias",
            format!(
                "{prelude}\
struct Box<T> {{ v: T }}
interface Child: Has<Box<It<Good>>> {{}}
struct ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (11, 22))],
        ),
        (
            "non-conforming base",
            format!(
                "{prelude}\
struct Bad {{ n: i64 }}
interface Child: Has<It<Bad>> {{}}
struct ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![
                (Code::InheritedArgument, (11, 22)),
                (Code::NotConform, (11, 22)),
            ],
        ),
        (
            "cyclic associated type",
            format!(
                "{prelude}\
struct Loop: Source {{
    type Val = It<Loop>
}}
interface Child: Has<It<Loop>> {{}}
struct ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![
                (Code::UnknownType, (11, 16)),
                (Code::InheritedArgument, (13, 22)),
            ],
        ),
        (
            "extend conformance",
            format!(
                "{prelude}\
interface Child: Has<It<Good>> {{}}
struct ItemBox {{}}
extend ItemBox: Has<i64> {{}}
extend ItemBox: Child {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "generic bound and any",
            format!(
                "{prelude}\
interface Child: Has<It<Good>> {{}}
fn needs_i64<T: Has<i64>>(x: T) {{ let _ = x }}
fn f<T: Child>(x: T) {{ needs_i64(x) }}
fn g(x: any Child) -> any Has<i64> {{ x }}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "mixed valid then invalid inheritance",
            format!(
                "{prelude}\
interface Other {{}}
interface Child: Other, Has<It<Good>> {{}}
struct ItemBox: Child {{}}
fn needs_other<T: Other>(x: T) {{ let _ = x }}
fn main() {{ needs_other(ItemBox()) }}
"
            ),
            vec![(Code::InheritedArgument, (11, 29))],
        ),
        (
            "mixed invalid then valid inheritance",
            format!(
                "{prelude}\
interface Other {{}}
interface Child: Has<It<Good>>, Other {{}}
struct ItemBox: Child {{}}
fn needs_other<T: Other>(x: T) {{ let _ = x }}
fn main() {{ needs_other(ItemBox()) }}
"
            ),
            vec![(Code::InheritedArgument, (11, 22))],
        ),
        (
            "overlapping direct and inherited conformance",
            format!(
                "{prelude}\
interface Child: Has<It<Good>> {{}}
struct ItemBox: Has<i64>, Child {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 22))],
        ),
        (
            "two bad arguments on generic interface",
            format!(
                "{prelude}\
interface Pair<A, B> {{}}
interface Child<T>: Pair<It<Good>, [T]> {{}}
fn main() {{}}
"
            ),
            vec![
                (Code::InheritedArgument, (11, 26)),
                (Code::InheritedArgument, (11, 36)),
            ],
        ),
        (
            "generic interface with associated-type alias",
            format!(
                "{prelude}\
interface GenericChild<U>: Has<It<Good>> {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 32))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn inherited_interface_alias_controls_should_keep_existing_behavior() {
    let prelude = "\
interface Source {
    type Val
}
interface Has<U> {}
type It<T> = T.Val
struct Good: Source {
    type Val = i64
    n: i64
}
";
    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "valid non-associated alias, unchanged",
            "\
interface Has<U> {}
type Num = i64
interface Child: Has<Num> {}
struct ItemBox: Child {}
fn needs_i64<T: Has<i64>>(x: T) { let _ = x }
fn main() { needs_i64(ItemBox()) }
"
            .to_owned(),
            Vec::new(),
        ),
        (
            "valid bare parameter, unchanged",
            "\
interface Has<U> {}
interface Child<T>: Has<T> {}
struct ItemBox: Child<i64> {}
fn needs_i64<T: Has<i64>>(x: T) { let _ = x }
fn main() { needs_i64(ItemBox()) }
"
            .to_owned(),
            Vec::new(),
        ),
        (
            "parameterized associated-type alias, unchanged",
            format!(
                "{prelude}\
interface Child<T: Source>: Has<It<T>> {{}}
fn main() {{}}
"
            ),
            vec![(Code::InheritedArgument, (10, 33))],
        ),
        (
            "direct struct conformance with associated-type alias, unchanged",
            format!(
                "{prelude}\
struct ItemBox: Has<It<Good>> {{}}
fn main() {{}}
"
            ),
            vec![(Code::CannotExtend, (10, 17))],
        ),
    ];
    error_rows(&rows);
}
