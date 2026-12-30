//! The tests of the inference table and the join that is built on it.

use super::*;
use crate::check::generic::{MEMBER_WALKS, PickWait};
use crate::check::infer::{self, Kind};
use crate::check::join::{PICK_JOIN_STEPS, SETTLED, VALUE_STEPS};

/// A result that holds no type, so that `with_table` has nothing to write back in the test.
struct Nothing<R>(R);

impl<R> WriteBack for Nothing<R> {
    fn each_root_mut(&mut self, _f: &mut impl FnMut(&mut tir::Expr)) {}

    fn each_type_mut(&mut self, _f: &mut impl FnMut(&mut Type)) {}
}

/// Runs `f` on a checker over `src`, whose names and interface signatures are collected, inside
/// `with_body_table`: the checker has the table of a function with no variable.
pub(in crate::check) fn with_checker<R>(src: &str, f: impl FnOnce(&mut Checker<'_>) -> R) -> R {
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let items: Vec<&ast::Item> = program.items.iter().collect();
    checker.collect_names(&items, items.len(), &program.broken);
    checker.interface_signatures(&items);
    checker
        .with_body_table(Body::default(), |c| Nothing(f(c)))
        .0
        .0
}

/// Runs `f` inside `with_body_table`, in the body of `main` of `src` with `fn probe(<params>)`
/// and `fn main()` added, on the types of the parameters of `probe`. The prelude is declared too.
pub(in crate::check) fn with_params<R>(
    src: &str,
    params: &str,
    f: impl FnOnce(&mut Checker<'_>, &[Type]) -> R,
) -> R {
    let src = format!("{src}fn probe({params}) {{}}\nfn main() {{}}\n");
    let program = parse_ok(&src);
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, &src, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    let at = |name: &str| {
        (checker.signatures.iter())
            .position(|signature| signature.name == name)
            .expect("the program should declare the function")
    };
    let (probe, main) = (at("probe"), at("main"));
    let types: Vec<Type> = (checker.signatures[probe].params.iter())
        .map(|ty| ty.expect("each parameter of `probe` should name a type"))
        .collect();
    // Initialize `lowered_structs` so `is_counted` works when tests type-check struct operators.
    checker.lowered_structs = (checker.structs.iter())
        .map(|s| tir::Struct {
            name: s.name.name.to_string(),
            type_params: Vec::new(),
            fields: Vec::new(),
            counted: true,
            move_only: false,
            instance: false,
            cycle: None,
            reaches: false,
            span: s.name.span,
        })
        .collect();
    // The reads that the `local` helper of the join tests makes are of named locals.
    let named = tir::Local {
        name: Some(String::new()),
        ty: Type::UNIT,
        mutable: false,
    };
    let body = Body {
        state: BodyState {
            owner: Some(Owner::Func(tir::FuncId(main))),
            locals: vec![named; 2048],
            ..BodyState::default()
        },
        ..Body::default()
    };
    checker.with_body_table(body, |c| Nothing(f(c, &types))).0.0
}

#[test]
fn cache_should_not_keep_an_inference_variable_across_functions() {
    // GIVEN two functions whose first open `Any` variable has the same id and a different type
    let src = "interface Holds<T> {\n    fn get(self) -> T\n}\n";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let items: Vec<&ast::Item> = program.items.iter().collect();
    checker.collect_names(&items, items.len(), &program.broken);
    checker.interface_signatures(&items);
    let Some(Declared::Known(holds)) = checker.names.interface(Symbol::intern("Holds")) else {
        panic!("Holds should be an interface");
    };
    let any_of = |arg| Type::intern(TypeKind::Any(holds, TypeArgs::intern(&[arg])));
    let mut closures = Vec::new();
    for settled in [Type::I64, Type::STRING] {
        // WHEN each function asks for the interfaces of `any Holds<A>`
        let closure = checker
            .with_body_table(Body::default(), |c| {
                let var = c.table.fresh(Kind::Any, Span::new(0, 1));
                assert_eq!(var, Type::intern(TypeKind::Infer(crate::types::InferId(0))));
                assert!(c.unify(var, settled), "A should unify with {settled:?}");
                let ty = any_of(var);
                let closure = c.any_interfaces(ty);
                // THEN the key that holds the variable is not kept, so the next lookup is computed
                assert!(!c.any_closures.contains_key(&ty));
                Nothing(closure.to_vec())
            })
            .0
            .0;
        closures.push(closure);
    }
    // A key with no variable is kept, as before.
    checker.any_interfaces(any_of(Type::I64));
    assert!(checker.any_closures.contains_key(&any_of(Type::I64)));
    assert!(closures.iter().all(|closure| !closure.is_empty()));
}

#[test]
fn cache_should_not_keep_a_conformance_leaf_or_probe_of_a_type_that_holds_a_variable() {
    // GIVEN a generic struct and an interface with an associated type
    // The first interface stands for each language interface, which `conforms` answers at once.
    let src = "interface Pad {\n    fn pad(self) -> bool\n}\ninterface Source {\n    type Item\n    fn next(self) -> Item\n}\nstruct Box<T> {\n    item: T\n}\n";
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let items: Vec<&ast::Item> = program.items.iter().collect();
    checker.collect_names(&items, items.len(), &program.broken);
    checker.interface_signatures(&items);
    checker.marked = vec![false; checker.enums.len() + checker.structs.len()];
    let Some(Declared::Known(source)) = checker.names.interface(Symbol::intern("Source")) else {
        panic!("Source should be an interface");
    };
    let Some(Declared::Known(boxed)) = checker.names.struct_id(Symbol::intern("Box")) else {
        panic!("Box should be a struct");
    };
    checker.with_body_table(Body::default(), |c| {
        let var = c.table.fresh(Kind::Any, Span::new(0, 1));
        let held = Type::intern(TypeKind::Struct(boxed, TypeArgs::intern(&[var])));
        // WHEN the checker asks about `Box<A>`: a conformance, its failing part and its probe
        c.conforms(held, source, TypeArgs::NONE);
        c.failing_leaf(held, source, TypeArgs::NONE);
        c.probe_associated(held, source, TypeArgs::NONE);
        let closed = Type::intern(TypeKind::Struct(boxed, TypeArgs::intern(&[Type::I64])));
        c.conforms(closed, source, TypeArgs::NONE);
        c.failing_leaf(closed, source, TypeArgs::NONE);
        // The key with no variable is kept, as before.
        assert!(c.conformed.contains_key(&(closed, source, TypeArgs::NONE)));
        // THEN no check-wide cache keeps a key that holds the variable
        assert!(
            !c.conformed
                .keys()
                .any(|(ty, _, args)| ty.holds_infer() || args.holds_infer())
        );
        assert!(
            !c.leaves
                .keys()
                .any(|(ty, _, args)| ty.holds_infer() || args.holds_infer())
        );
        assert!(
            !c.probed_types
                .iter()
                .any(|(ty, _, args)| ty.holds_infer() || args.holds_infer())
        );
        assert!(!c.probed_assoc.iter().any(|ty| ty.holds_infer()));
        Nothing(())
    });
}

/// The helpers that the join tests name. A row's body goes in `main`, after `LOCALS`.
const HELPERS: &str = "\
fn id<T>(x: T) -> T { x }\n\
fn pick<T>(a: T, b: T) -> T { a }\n\
fn first<T>(xs: [T]) -> T? { if xs.len() > 0 { Some(xs[0]) } else { None } }\n\
fn last<T>(xs: [T]) -> T { xs[xs.len() - 1] }\n\
fn big<T: Ord>(a: T, b: T) -> T { a }\n\
fn bump<T>(mut x: T, y: T) -> T { y }\n\
fn need<T: Seen>(x: T) -> T { x }\n\
fn g<T>(x: T?, y: T) -> T { y }\n\
fn f<T>(x: [T], y: T) -> T { y }\n\
fn h<T>(a: T, b: T?) -> T { a }\n\
fn bad(x: i64) -> u8 { 1 }\n\
fn show(r: Result<u8, bool>) {}\n\
fn u() {}\n\
interface Seen {\n\
    fn seen(self) -> i64\n\
}\n\
struct Eye: Seen {\n\
    v: i64\n\
    fn seen(self) -> i64 { self.v }\n\
}\n\
struct Lid: Seen {\n\
    v: i64\n\
    fn seen(self) -> i64 { self.v }\n\
}\n\
struct Stack<T> {\n\
    items: [T]\n\
    fn top(self) -> T { self.items[0] }\n\
}\n\
struct Two<A, B> {\n\
    a: A\n\
    b: B\n\
}\n\
fn dup<T>(x: T) -> Two<T, T> { Two(a: x, b: x) }\n\
fn ff<T, U>(x: Two<T, U>, y: T, z: U) -> T { y }\n\
fn none<T>() -> T? { None }\n\
fn look<T: Seen>(a: T, b: T) -> i64 { a.seen() }\n\
fn index_of<T: Eq>(xs: [T], x: T) -> i64 { 0 }\n\
fn index_last<T: Eq>(x: T, xs: [T]) -> i64 { 0 }\n\
fn keep<T: Seen>(x: T) -> [T] { [x] }\n\
struct Boxed<T> {\n\
    v: T\n\
}\n\
enum Tree<T> {\n\
    Leaf\n\
    Node(v: T)\n\
}\n\
struct Sw {\n\
    fn wrap<T>(self, v: T) -> T { v }\n\
    fn nothing<T>(self) -> T? { None }\n\
    fn wrap2<T>(self, a: T, b: T) -> T { a }\n\
}\n\
fn osw() -> Sw? { Some(Sw()) }\n";

/// The locals that a row's body can read, first in `main`.
const LOCALS: &str = "\
let c = [1].len() == 1\n\
let d = [1].len() == 2\n\
let a: u8 = 3\n\
let b: u8 = 4\n\
let o: u8? = None\n\
let m: u8? = Some(3)\n\
let n: i64 = 1\n\
let xs: [u8] = [1]\n\
let e: any Seen = Eye(v: 3)\n";

/// The program with `body` in `main`, after `HELPERS` and `LOCALS`.
fn program(body: &str) -> String {
    let mut text = format!("{HELPERS}fn main() {{\n");
    for line in LOCALS.lines().chain(body.lines()) {
        text.push_str("    ");
        text.push_str(line);
        text.push('\n');
    }
    text.push_str("}\n");
    text
}

/// A position of a row's body, (line, column), as a position of its `program`.
fn in_program((line, col): (usize, usize)) -> (usize, usize) {
    (
        HELPERS.lines().count() + 1 + LOCALS.lines().count() + line,
        col + 4,
    )
}

/// The type of the value of `let x` in `main` of `src`, read from the `tir` and printed as the
/// diagnostics print it. `src` checks with no error.
pub(in crate::check) fn join_type(src: &str) -> String {
    let (program, ds) = checked_with(PRELUDE_SOURCE, src);
    let found = errors(src, &ds);
    assert!(found.is_empty(), "{found:?}");
    let program = program.expect("a program with no error should have a `tir`");
    let main = (program.functions.iter())
        .find(|f| f.name == "main")
        .expect("the program should define `main`");
    let ty = (main.body.stmts.iter())
        .find_map(|stmt| match stmt {
            tir::Stmt::Let { local, .. } => {
                let local = &main.locals[local.0];
                (local.name.as_deref() == Some("x")).then_some(local.ty)
            }
            _ => None,
        })
        .expect("`main` should have `let x`");
    program.type_name(ty)
}

/// Each body is valid in its `program`, and its `x` has the type of the row. Asserts once at the
/// end, so that a red run lists each red row.
fn type_rows(rows: &[(&str, &str)]) {
    let red: Vec<String> = (rows.iter())
        .filter_map(|&(body, wanted)| {
            let src = program(body);
            let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
            let found = errors(&src, &ds);
            if !found.is_empty() {
                return Some(format!("row `{body}`: found {found:?}, wanted no error"));
            }
            let ty = join_type(&src);
            (ty != wanted).then(|| format!("row `{body}`: type `{ty}`, wanted `{wanted}`"))
        })
        .collect();
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// `error_rows` on each body in its `program`, with each position given in the body.
fn body_rows(rows: &[(&str, &[Wanted])]) {
    let rows: Vec<ErrorRow<'_>> = (rows.iter())
        .map(|&(body, wanted)| {
            let wanted = (wanted.iter())
                .map(|&(code, at)| (code, in_program(at)))
                .collect();
            (body, program(body), wanted)
        })
        .collect();
    error_rows(&rows);
}

#[test]
fn join_should_keep_the_result_that_main_gives() {
    // GIVEN joins that `main` checks in each order today
    // WHEN each is checked
    // THEN each keeps the result of `main`: no error and the same type, or the same errors
    type_rows(&[
        ("let x = pick(if c { 1 } else { 2 }, a)", "u8"),
        ("let x = pick(a, if c { 1 } else { 2 })", "u8"),
        ("let x = pick(a, loop { break 1 })", "u8"),
        ("let x = pick(1 + 2, a)", "u8"),
        ("let x = pick(a, 1 + 2)", "u8"),
        ("let x = pick([a], [1, 2])", "[u8]"),
        ("let x = pick(o ?? 1, a)", "u8"),
        ("let x = pick(a, o ?? 1)", "u8"),
        ("let x = pick(match n { _ => 1 }, a)", "u8"),
        ("let x = pick(a, match n { _ => 1 })", "u8"),
        ("let x = if c { 1 + 2 } else { a }", "u8"),
        ("let x = if c { a } else { 1 + 2 }", "u8"),
        ("let x = [1 + 2, a]", "[u8]"),
        ("let x = [a, 1 + 2]", "[u8]"),
        ("let x = loop { if c { break a }; break 1 + 2 }", "u8"),
        (
            "let x: Result<[u8], bool> = Ok(dbg([7]))",
            "Result<[u8], bool>",
        ),
        ("let x: [u8] = id([5; 2])", "[u8]"),
        ("let x: u8 = id(1 + loop { break 2 })", "u8"),
        ("let x: u8 = id(loop { break 2 } + 1)", "u8"),
        ("let x: [u8] = id([loop { break 13 }, 2])", "[u8]"),
        ("let x: [u8] = id([2, loop { break 13 }])", "[u8]"),
        ("let x: [u8] = id([1, 2])", "[u8]"),
        ("let x = pick(Some(1 + 2), o)", "u8?"),
        ("let x = pick(o, Some(1 + 2))", "u8?"),
        ("let x = pick(id(1 + 2), a)", "u8"),
        ("let x = pick(a, id(1 + 2))", "u8"),
        ("let x = pick({ 1 + 2 }, a)", "u8"),
        ("let x = pick(a, { 1 + 2 })", "u8"),
        ("let x = pick(if c { 1 + 2 } else { 3 }, a)", "u8"),
        ("let x = pick(a, if c { 1 + 2 } else { 3 })", "u8"),
        ("let x: u8 = if c { 1 + 2 } else { 3 }", "u8"),
        ("let x: u8 = if c { 3 } else { 1 + 2 }", "u8"),
        ("let x: [u8] = [1 + 2, 3]", "[u8]"),
        ("let x: [u8] = [3, 1 + 2]", "[u8]"),
        ("let x: u8 = loop { if c { break 1 + 2 }; break 3 }", "u8"),
        ("let x: u8 = loop { if c { break 3 }; break 1 + 2 }", "u8"),
        (
            "let x = loop { let y: u8 = if c { if d { break 300 } else { 2 } } else { 3 }; print(y); break 1 }",
            "i64",
        ),
    ]);
    body_rows(&[
        ("let x = loop { if c { break }; break return }", &[]),
        (
            "let x = loop { if c { break }; break if d { u() } else { u() } }",
            &[],
        ),
        ("show(Ok(if c { 3 } else { 4 }))", &[]),
        ("show(Ok(if c { 4 } else { 3 }))", &[]),
    ]);
    type_rows(&[("let x = pick([1, 2], [a])", "[u8]")]);
}

#[test]
fn member_at_each_value_position_should_stay_open() {
    // GIVEN a literal at each value position inside an argument of `pick`, beside a `u8`
    // WHEN each is checked
    // THEN the literal takes `u8` from the other argument
    type_rows(&[
        ("let x = pick(a, { 1 })", "u8"),
        ("let x = pick(a, if c { 1 } else { 2 })", "u8"),
        ("let x = pick(a, match n { _ => 1 })", "u8"),
        ("let x = pick([a], [1])", "[u8]"),
        ("let x = pick([a], [1; 2])", "[u8]"),
        ("let x = pick(m, Some(1))", "u8?"),
        ("let x = pick(a, loop { break 1 })", "u8"),
        ("let x = pick(a, dbg(1))", "u8"),
        ("let x = pick(a, id(1))", "u8"),
    ]);
}

#[test]
fn generic_call_in_a_join_should_check_in_each_order() {
    // GIVEN joins that hold a generic call, each in both orders
    // WHEN each is checked
    // THEN each is valid with the type that `main` gives
    type_rows(&[
        ("let x = if c { a } else { id(1) }", "u8"),
        ("let x = if c { id(1) } else { a }", "u8"),
        (
            "let x = if c { a } else { if c { id(1) } else { id(2) } }",
            "u8",
        ),
        (
            "let x = if c { if c { id(1) } else { id(2) } } else { a }",
            "u8",
        ),
        ("let x = if c { id(1) } else { id(a) }", "u8"),
        ("let x = if c { id(a) } else { id(1) }", "u8"),
        (
            "let x = if c { Tree.Leaf } else { Tree.Node(v: a) }",
            "Tree<u8>",
        ),
        (
            "let x = if c { Tree.Node(v: a) } else { Tree.Leaf }",
            "Tree<u8>",
        ),
        ("let x = if c { 1 } else { id(2) }", "i64"),
        ("let x = if c { id(2) } else { 1 }", "i64"),
        ("let x = [None, id(o)]", "[u8?]"),
        ("let x = [id(o), None]", "[u8?]"),
        ("let x = if c { [] } else { id([2]) }", "[i64]"),
        ("let x = if c { id([2]) } else { [] }", "[i64]"),
        ("let x = first(xs) ?? 0", "u8"),
        ("let x = if c { 1 } else { id(a) }", "u8"),
        ("let x = if c { id(a) } else { 1 }", "u8"),
        ("let x = [1, id(a)]", "[u8]"),
        ("let x = [id(a), 1]", "[u8]"),
        ("let x = 1 + id(a)", "u8"),
        ("let x = id(a) + 1", "u8"),
        ("let x = if c { 0 } else { pick(a, 2) }", "u8"),
        ("let x = if c { pick(a, 2) } else { 0 }", "u8"),
        ("let x = pick([m], id([1]))", "[u8?]"),
        ("let x = g(a, 1)", "u8"),
        ("let x = g(1, a)", "u8"),
        ("let x = if c { None } else { last(xs) }", "u8?"),
        ("let x = if c { last(xs) } else { None }", "u8?"),
        ("let y: u8? = last(xs)\nlet x = y", "u8?"),
        ("let x = if c { None } else { big(a, 2) }", "u8?"),
        ("let x = if c { big(a, 2) } else { None }", "u8?"),
        (
            "let mut mb: u8 = 3\nlet x = if c { m } else { bump(mut mb, 1) }",
            "u8?",
        ),
        (
            "let mut mb: u8 = 3\nlet x = if c { bump(mut mb, 1) } else { m }",
            "u8?",
        ),
        (
            "let me: Eye? = Some(Eye(v: 3))\nlet x = if c { me } else { need(Eye(v: 1)) }",
            "Eye?",
        ),
        (
            "let me: Eye? = Some(Eye(v: 3))\nlet x = if c { need(Eye(v: 1)) } else { me }",
            "Eye?",
        ),
        (
            "let s = Stack<u8>(items: [1])\nlet x = if c { m } else { s.top() }",
            "u8?",
        ),
        (
            "let s = Stack<u8>(items: [1])\nlet x = if c { s.top() } else { m }",
            "u8?",
        ),
        ("let x = f(id([1]), m)", "u8?"),
        ("let x = if c { m } else { g(a, 1) }", "u8?"),
        ("let x = if c { g(a, 1) } else { m }", "u8?"),
        (
            "let x = if c { m } else { if d { last(xs) } else { None } }",
            "u8?",
        ),
        (
            "let x = if c { if d { last(xs) } else { None } } else { m }",
            "u8?",
        ),
        ("let t: Two<u8?, u8?> = dup(1)\nlet x = t", "Two<u8?, u8?>"),
    ]);
    type_rows(&[
        ("let x = pick(id([1]), [m])", "[u8?]"),
        ("let x = f([m], id(1))", "u8?"),
    ]);
}

#[test]
fn generic_call_with_no_taker_should_stay_an_error() {
    // GIVEN generic calls whose type no form can take
    // WHEN each is checked
    // THEN each reports one E0032: the call's own join at the call and an `if` at the `if`, as a
    //      join report has no direction (ADR 0052)
    body_rows(&[
        ("let x = f(xs, Some(1))", &[(Code::Mismatch, (1, 9))]),
        (
            "let t: Two<u8?, u8> = Two(a: Some(a), b: a)\nlet x = if c { t } else { dup(a) }",
            &[(Code::Mismatch, (2, 9))],
        ),
        (
            "let t: Two<u8?, u8> = Two(a: Some(a), b: a)\nlet x = if c { dup(a) } else { t }",
            &[(Code::Mismatch, (2, 9))],
        ),
    ]);
}

#[test]
fn one_wrap_through_a_call_should_hold() {
    // GIVEN values that take at most one wrap through a generic call
    // WHEN each is checked
    // THEN each one with two wraps reports E0032, and the others are valid
    body_rows(&[
        ("let q: i64?? = 1", &[(Code::Mismatch, (1, 16))]),
        ("let v: i64?? = h(1, Some(2))", &[(Code::Mismatch, (1, 16))]),
        ("let s: u8?? = id(1)", &[(Code::Mismatch, (1, 15))]),
        ("let v: i64?? = Some(h(1, Some(2)))", &[]),
        ("let v: i64?? = h(1, Some(Some(2)))", &[]),
    ]);
}

#[test]
fn join_should_give_the_same_result_in_each_order() {
    // GIVEN joins in both orders
    // WHEN each is checked
    // THEN both orders give the same result
    type_rows(&[
        (
            "let x = if c { e } else if d { Eye(v: 1) } else { Lid(v: 2) }",
            "any Seen",
        ),
        (
            "let x = if c { Eye(v: 1) } else if d { Lid(v: 2) } else { e }",
            "any Seen",
        ),
        ("let x = if c { a } else { panic(\"no\") }", "u8"),
        ("let x = if c { panic(\"no\") } else { a }", "u8"),
    ]);
    // The array is a member of the `if`'s join: the conflict reports at the `if` (ADR 0052).
    body_rows(&[
        (
            "let mi: i64? = Some(5)\nlet xi: [i64] = [1]\nlet x = if c { [mi] } else { xi }",
            &[(Code::Mismatch, (3, 9))],
        ),
        (
            "let mi: i64? = Some(5)\nlet xi: [i64] = [1]\nlet x = if c { xi } else { [mi] }",
            &[(Code::Mismatch, (3, 9))],
        ),
    ]);
}

#[test]
fn poisoned_member_should_report_nothing_more() {
    // GIVEN joins with a failed member, and loops whose body has an error
    // WHEN each is checked
    // THEN each gives the errors that `main` gives, and nothing more for the failed member
    body_rows(&[
        (
            "let x = if c { nope } else { 1 }\nlet y: u8 = x",
            &[(Code::BindingNotFound, (1, 16))],
        ),
        (
            "let x = if c { nope } else { None }\nprint(x ?? 0)",
            &[(Code::BindingNotFound, (1, 16))],
        ),
        (
            "let x = if c { bad(nope) } else { 1 }\nlet y: string = x",
            &[(Code::BindingNotFound, (1, 20)), (Code::Mismatch, (2, 17))],
        ),
        (
            "let x = if c { bad(nope) } else { bad(nope2) }\nlet y: string = x",
            &[
                (Code::BindingNotFound, (1, 20)),
                (Code::BindingNotFound, (1, 39)),
                (Code::Mismatch, (2, 17)),
            ],
        ),
        (
            "let x = loop { let z: string = 1; break a }",
            &[(Code::Mismatch, (1, 32))],
        ),
        (
            "let x = loop { if c { break bad(nope) }; break 1 }\nlet y: string = x",
            &[(Code::BindingNotFound, (1, 33)), (Code::Mismatch, (2, 17))],
        ),
        (
            "let x = if c { loop { prnt(\"a\"); break a } } else { 1 }\nlet y: u8 = x",
            &[(Code::FunctionNotFound, (1, 23))],
        ),
        (
            "let x = loop { prnt(\"a\"); break None }\nlet y = x ?? 0",
            &[
                (Code::FunctionNotFound, (1, 16)),
                (Code::CannotInfer, (1, 33)),
            ],
        ),
        (
            "let x = loop { prnt(\"a\"); break if d { a } else { o } }\nlet y: string = x",
            &[(Code::FunctionNotFound, (1, 16)), (Code::Mismatch, (2, 17))],
        ),
        (
            "let x = loop { prnt(\"a\"); if c { break [o] }; break id([1]) }\nlet y: string = x",
            &[(Code::FunctionNotFound, (1, 16)), (Code::Mismatch, (2, 17))],
        ),
        (
            "let x = loop { prnt(\"a\"); if c { break if d { a } else { 2 } }; break 1 }\nlet y: string = x",
            &[(Code::FunctionNotFound, (1, 16)), (Code::Mismatch, (2, 17))],
        ),
        (
            "let x = loop { prnt(\"a\"); break if d { None } else { None } }\nlet y = x ?? 0",
            &[
                (Code::FunctionNotFound, (1, 16)),
                (Code::CannotInfer, (1, 40)),
            ],
        ),
        (
            "let x = loop { prnt(\"a\"); if c { break }; break None }",
            &[(Code::FunctionNotFound, (1, 16)), (Code::NoValue, (1, 34))],
        ),
        (
            "let x = [loop { prnt(\"a\"); break a }, 1]\nlet y: [u8] = x",
            &[(Code::FunctionNotFound, (1, 17))],
        ),
        (
            "let x = pick(loop { prnt(\"a\"); break a }, 1)\nlet y: u8 = x",
            &[(Code::FunctionNotFound, (1, 21))],
        ),
        (
            "let x = [loop { prnt(\"a\"); break a }, o]\nlet y: [u8?] = x",
            &[(Code::FunctionNotFound, (1, 17))],
        ),
        (
            "let x = if c { if d { prnt(\"a\"); a } else { a } } else { 1 }\nlet y: u8 = x",
            &[(Code::FunctionNotFound, (1, 23))],
        ),
    ]);
}

#[test]
fn bound_breaking_member_of_a_closed_call_should_give_only_its_bound_error() {
    // GIVEN closed generic calls whose argument of a closed type breaks the bound of its type
    // parameter. Another argument at that parameter stands beside it. The call stands alone,
    // beside `==` and in an `if`
    // WHEN each is checked
    // THEN each gives only E0154 at that argument: the call's join adds no conflict, and the
    // poisoned call adds nothing to the join around it
    body_rows(&[
        ("let x = big(Eye(v: 1), a)", &[(Code::NotConform, (1, 13))]),
        ("let x = big(a, Eye(v: 1))", &[(Code::NotConform, (1, 16))]),
        ("let x = look(a, Eye(v: 2))", &[(Code::NotConform, (1, 14))]),
        ("let x = big(Eye(v: 1), 2)", &[(Code::NotConform, (1, 13))]),
        (
            "let x = big(Boxed(v: 1), 2)",
            &[(Code::NotConform, (1, 13))],
        ),
        (
            "let x = a == big(Eye(v: 1), a)",
            &[(Code::NotConform, (1, 18))],
        ),
        (
            "let x = if c { big(Eye(v: 1), a) } else { a }",
            &[(Code::NotConform, (1, 20))],
        ),
    ]);
}

#[test]
fn closed_part_of_another_member_should_decide_a_part_that_holds_a_literal() {
    // GIVEN `Boxed<u8>`, which conforms to `Seen` where `Boxed<i64>` does not, and
    //       `big(Boxed(v: 1), b)` with `b: Boxed<u8>`
    // WHEN it is checked
    // THEN it checks clean: `b` decides the literal in the other member, and the bound holds
    clean(
        "interface Seen {\n    fn seen(self) -> i64\n}\nstruct Boxed<T> {\n    v: T\n}\n\
         extend Boxed<u8>: Seen {\n    fn seen(self) -> i64 { 1 }\n}\n\
         fn big<T: Seen>(a: T, _b: T) -> T { a }\n\
         fn main() {\n    let b: Boxed<u8> = Boxed(v: 2)\n    let x = big(Boxed(v: 1), b)\n    \
         print(x.seen())\n}\n",
    );
}

#[test]
fn open_call_in_a_call_join_should_take_the_candidate() {
    // GIVEN `pick` of a `Two<u8?, u8?>` and `dup(1)`, in each order
    // WHEN each is checked
    // THEN each is valid: `dup` takes `T = u8?` from the candidate, and `1` wraps inside it
    type_rows(&[
        (
            "let tt: Two<u8?, u8?> = Two(a: None, b: None)\nlet x = pick(tt, dup(1))",
            "Two<u8?, u8?>",
        ),
        (
            "let tt: Two<u8?, u8?> = Two(a: None, b: None)\nlet x = pick(dup(1), tt)",
            "Two<u8?, u8?>",
        ),
    ]);
}

#[test]
fn open_call_whose_candidate_breaks_its_bound_should_stay_closed() {
    // GIVEN `pick` of a `[Eye?]` and `keep(Eye(v: 1))`, in each order: at `[Eye?]`, `keep` would
    //       take `T = Eye?`, which breaks `T: Seen`
    // WHEN each is checked
    // THEN each reports one E0032 at `pick`
    body_rows(&[
        (
            "let ys: [Eye?] = [None]\nlet x = pick(ys, keep(Eye(v: 1)))",
            &[(Code::Mismatch, (2, 9))],
        ),
        (
            "let ys: [Eye?] = [None]\nlet x = pick(keep(Eye(v: 1)), ys)",
            &[(Code::Mismatch, (2, 9))],
        ),
    ]);
}

#[test]
fn poisoned_member_should_poison_its_type_parameter() {
    // GIVEN `f(nope, [none_of()], 1)` with `fn f<T>(a: T, d: [T?], e: T?)`: `nope` names no
    //       binding
    // WHEN it is checked
    // THEN it reports only E0033 at `nope`: `T` is poisoned, and `[none_of()]` adds no E0050
    let src = "fn none_of<X>() -> X? { None }\nfn f<T>(a: T, d: [T?], e: T?) {}\nfn main() {\n    \
               f(nope, [none_of()], 1)\n}\n";
    error_rows(&[(
        "call",
        src.to_owned(),
        vec![(Code::BindingNotFound, (4, 7))],
    )]);
}

#[test]
fn bare_break_in_a_member_loop_should_keep_its_report() {
    // GIVEN loops with a bare `break` beside a `break` with a value, each a member of a join
    // WHEN each is checked
    // THEN each reports E0043 at the bare `break`, as `main` does, and a loop with no value
    //      reports E0043 at the loop
    body_rows(&[
        (
            "let x = if c { loop { if d { break }; break 1 } } else { a }",
            &[(Code::NoValue, (1, 30))],
        ),
        (
            "let x = pick(loop { if d { break }; break 1 }, a)",
            &[(Code::NoValue, (1, 28))],
        ),
        (
            "let x = [loop { if d { break }; break 1 }, a]",
            &[(Code::NoValue, (1, 24))],
        ),
        (
            "let x: u8 = if c { loop { if d { break }; break 1 } } else { 2 }",
            &[(Code::NoValue, (1, 34))],
        ),
        (
            "let x: u8? = loop { if d { break }; break None }",
            &[(Code::NoValue, (1, 28))],
        ),
        (
            "let x = [loop { if d { break }; break 1 }, loop { if c { break }; break a }]",
            &[(Code::NoValue, (1, 24)), (Code::NoValue, (1, 58))],
        ),
        (
            "let x = if c { a } else { outer: loop { loop { if d { break outer }; break outer 1 } } }",
            &[(Code::NoValue, (1, 55))],
        ),
        ("let x: u8 = loop { break }", &[(Code::NoValue, (1, 13))]),
        ("let x = [loop { break }, 1]", &[(Code::NoValue, (1, 10))]),
    ]);
}

#[test]
fn literal_check_should_wait_for_the_join() {
    // GIVEN literals that do not fit the type of their join
    // WHEN each is checked
    // THEN each reports E0040 or E0042 at the literal, in both orders
    body_rows(&[
        (
            "let x: u8 = loop { prnt(\"a\"); if c { break 300 }; break a }",
            &[
                (Code::FunctionNotFound, (1, 20)),
                (Code::IntegerDoesNotFit, (1, 44)),
            ],
        ),
        (
            "let x: u8 = loop { prnt(\"a\"); break -1 }",
            &[
                (Code::FunctionNotFound, (1, 20)),
                (Code::NegatedU8, (1, 37)),
            ],
        ),
        ("let x = [a, 300]", &[(Code::IntegerDoesNotFit, (1, 13))]),
        ("let x = [300, a]", &[(Code::IntegerDoesNotFit, (1, 10))]),
        (
            "let x = if c { a } else { -1 }",
            &[(Code::NegatedU8, (1, 27))],
        ),
        (
            "let x = if c { -1 } else { a }",
            &[(Code::NegatedU8, (1, 16))],
        ),
        (
            "let x = if c { a } else { 256 / 2 }",
            &[(Code::IntegerDoesNotFit, (1, 27))],
        ),
        (
            "let x = if c { 256 / 2 } else { a }",
            &[(Code::IntegerDoesNotFit, (1, 16))],
        ),
    ]);
}

#[test]
fn open_value_in_a_failed_context_should_fail_quietly() {
    // GIVEN a `None` of type `Any?`, whose `Any` is open, in a context that failed
    // WHEN `close` closes it
    // THEN it fails with no type and no report, so no open variable leaves the checker
    let src = "fn main() {\n    None\n}\n";
    let span = Span::new(16, 20);
    with_checker(src, |c| {
        let ty = Type::optional(c.table.fresh(Kind::Any, span));
        let value = tir::Expr::new(tir::ExprKind::None, ty, span);
        let e = ast::Expr {
            kind: ast::ExprKind::NoneLit,
            span,
        };
        let (closed, mismatched) = c.close(&e, Ok(value), Expectation::Poisoned);
        assert!(!mismatched);
        assert!(matches!(closed, Err(Poisoned { ty: None, .. })));
        assert!(c.diagnostics.is_empty(), "the failed context has reported");
        assert_eq!(c.table.unsettled(ty), [], "the `Any` set is poisoned");
    });
}

#[test]
fn poisoned_open_value_in_a_failed_context_should_fail_quietly() {
    // GIVEN a `None` whose `Any` an earlier failed use has poisoned, in a context that failed
    // WHEN `close` closes it
    // THEN it fails with no type, as the variable is still open
    let src = "fn main() {\n    None\n}\n";
    let span = Span::new(16, 20);
    with_checker(src, |c| {
        let ty = Type::optional(c.table.fresh(Kind::Any, span));
        c.table.poison(ty);
        let value = tir::Expr::new(tir::ExprKind::None, ty, span);
        let e = ast::Expr {
            kind: ast::ExprKind::NoneLit,
            span,
        };
        let (closed, _) = c.close(&e, Ok(value), Expectation::Poisoned);
        assert!(matches!(closed, Err(Poisoned { ty: None, .. })));
    });
}

#[test]
fn open_set_shared_with_a_failed_context_should_close_quietly_under_no_type() {
    // GIVEN two `None`s that share one open `Any`, and the error of a context that failed
    // WHEN the first is closed under `Poisoned`, the second under no type, and the function's
    // table is written back
    // THEN the first fails with no type, and the second keeps its poisoned `Any` with no E0050
    // AND the write-back finds the error that covers the open variable
    let src = "fn main() {\n    None\n    None\n}\n";
    let (first, second) = (Span::new(16, 20), Span::new(25, 29));
    let program = parse_ok(src);
    let mut checker = Checker::new(&program, src, "");
    let (closed, _) = checker.with_body_table(Body::default(), |c| {
        let any = c.table.fresh(Kind::Any, first);
        let none = |span| {
            let e = ast::Expr {
                kind: ast::ExprKind::NoneLit,
                span,
            };
            (
                e,
                tir::Expr::new(tir::ExprKind::None, Type::optional(any), span),
            )
        };
        c.diagnostics.error(DiagnosticKind::NegatedU8 {
            ty: "u8",
            max: 255,
            at: first,
            help: crate::diagnostic::NegatedHelp::None,
            use_at: None,
        });
        let (e, value) = none(first);
        let (closed, _) = c.close(&e, Ok(value), Expectation::Poisoned);
        assert!(matches!(closed, Err(Poisoned { ty: None, .. })));
        let (e, value) = none(second);
        c.close(&e, Ok(value), Expectation::None).0
    });
    assert!(closed.is_ok());
    let codes: Vec<Code> = checker.diagnostics.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, [Code::NegatedU8]);
}

#[test]
fn join_after_a_conflict_should_be_untyped() {
    // GIVEN a join of a `u8` and an `i64`, and a `let` with a `u8` type that reads it
    // WHEN it is checked
    // THEN only the join reports E0032, at the `if` (ADR 0052), and the `let` reports nothing
    body_rows(&[(
        "let bi: i64 = 4\nlet x = if c { a } else { bi }\nlet y: u8 = x",
        &[(Code::Mismatch, (2, 9))],
    )]);
}

#[test]
fn coalesce_should_join_its_right_side_with_the_payload() {
    // GIVEN `o ?? 1` with `o: u8?`, and a `let` with a `u8` type that reads it
    // WHEN it is checked
    // THEN it is valid
    body_rows(&[("let x = o ?? 1\nlet y: u8 = x", &[])]);
}

#[test]
fn call_under_a_required_type_should_keep_the_directed_report() {
    // GIVEN a generic call whose two arguments for `T` differ, under a required `u8` and `u8?`
    // WHEN each is checked
    // THEN each reports one E0032 at `"s"`, with a label at `a`, which gave `T` its type
    for (body, primary, label) in [
        ("let y: u8 = pick(a, \"s\")", (1, 21), (1, 18)),
        ("let y: u8? = pick(a, \"s\")", (1, 22), (1, 19)),
    ] {
        let src = program(body);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found: Vec<Found> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .map(|d| {
                let secondary = d.secondary().iter().map(|(s, _)| at(&src, *s)).collect();
                (d.code(), at(&src, d.span()), secondary)
            })
            .collect();
        let wanted = vec![(Code::Mismatch, in_program(primary), vec![in_program(label)])];
        assert_eq!(found, wanted, "row `{body}`");
    }
}

#[test]
fn required_type_should_win_over_the_members() {
    // GIVEN `let x: f64 = if c { 1 } else { 2 }`
    // WHEN it is checked
    // THEN it is valid, and both literals are `f64` in the `tir`
    let src = program("let x: f64 = if c { 1 } else { 2 }");
    let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
    let found = errors(&src, &ds);
    assert!(found.is_empty(), "{found:?}");
    let printed = program.expect("no errors").to_string();
    assert!(
        printed.contains("(let x#")
            && printed.contains("(block 1.0)")
            && printed.contains("(block 2.0)"),
        "{printed}"
    );
}

#[test]
fn join_of_a_type_parameter_should_wrap_at_the_definition() {
    // GIVEN a generic function whose `if` joins a `T` and a `T?`
    // WHEN it is checked
    // THEN it is checked once, at its definition, and the `T` branch is wrapped
    let src = "fn cond<T>(x: T) -> bool { true }\nfn f<T>(a: T, b: T?) -> T? { if cond(a) { a } else { b } }\nfn main() {\n    print(f(1, None) ?? 0)\n}\n";
    let (program, ds) = checked_with(PRELUDE_SOURCE, src);
    let found = errors(src, &ds);
    assert!(found.is_empty(), "{found:?}");
    let printed = program.expect("no errors").to_string();
    assert!(printed.contains("(fn f<T> ((a#0 T) (b#1 T?)) T? (block (if (call cond<T> a#0) (block (wrap a#0)) (block b#1))))"), "{printed}");
}

#[test]
fn join_in_a_constant_should_use_its_own_table() {
    // GIVEN constants whose operators join a literal and a `u8` constant
    // AND a method whose `if` joins a `u8` and a `None`, and a sum of two literals in `main`
    // WHEN it is checked
    // THEN each is valid: the constants are `u8`, the method wraps the `u8`, and the sum in
    //      `main` stays `i64`
    let src = "const A: u8 = 3\nconst K: u8 = 1 + A\nconst L = A + 1\nstruct P {\n    v: u8\n    fn get(self, c: bool) -> u8? { if c { self.v } else { None } }\n}\nfn main() {\n    let x = 300 + 1\n    print(K)\n    print(L)\n    print(x)\n    print(P(v: 2).get(true) ?? 0)\n}\n";
    let (program, ds) = checked_with(PRELUDE_SOURCE, src);
    let found = errors(src, &ds);
    assert!(found.is_empty(), "{found:?}");
    let printed = program.expect("no errors").to_string();
    for part in [
        "(print 4u8) (print 4u8)",
        "(let x#0 (+ 300 1))",
        "(if c#1 (block (wrap (. self#0 v))) (block None))",
    ] {
        assert!(printed.contains(part), "{part} in {printed}");
    }
}

/// Each error of `body` in its `program`: its code, its primary position and its secondary
/// positions, in order. The positions are of the `program`.
fn reports_of(body: &str) -> Vec<Found> {
    let src = program(body);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| {
            let secondary = d.secondary().iter().map(|(s, _)| at(&src, *s)).collect();
            (d.code(), at(&src, d.span()), secondary)
        })
        .collect()
}

/// A row of `one_conflict_rows`: a body, the primary position of its E0032 and the position of
/// each label, all in the body.
type ConflictRow<'a> = (&'a str, (usize, usize), &'a [(usize, usize)]);

/// Each body gives one E0032 at its primary position, with a secondary position at each of
/// `labels`, in any order. Asserts once at the end.
fn one_conflict_rows(rows: &[ConflictRow<'_>]) {
    let red: Vec<String> = (rows.iter())
        .filter_map(|&(body, primary, labels)| {
            let mut found = reports_of(body);
            for (_, _, secondary) in &mut found {
                secondary.sort_unstable();
            }
            let mut labels: Vec<_> = labels.iter().copied().map(in_program).collect();
            labels.sort_unstable();
            let wanted = vec![(Code::Mismatch, in_program(primary), labels)];
            (found != wanted).then(|| format!("row `{body}`: found {found:?}, wanted {wanted:?}"))
        })
        .collect();
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// The fixes of the one diagnostic of `body`, with the positions given in the body.
fn fixes_of(body: &str) -> Vec<Vec<(usize, usize, String, String)>> {
    let src = program(body);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    let ds: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(ds.len(), 1, "row `{body}`: {ds:?}");
    let base = in_program((0, 0));
    fixes(&src, ds[0])
        .into_iter()
        .map(|(_, edits)| {
            (edits.into_iter())
                .map(|(line, col, old, new)| (line - base.0, col - base.1, old.to_owned(), new))
                .collect()
        })
        .collect()
}

#[test]
fn generic_call_should_join_the_arguments_of_each_type_parameter() {
    // GIVEN generic calls whose arguments for one `T` have different types, in each order
    // WHEN each is checked
    // THEN each is valid with the type that one of the arguments gives
    type_rows(&[
        ("let x = look(Eye(v: 1), e)", "i64"),
        ("let x = look(e, Eye(v: 1))", "i64"),
        ("let x: u8? = pick(a, None)", "u8?"),
        ("let x: u8? = pick(None, a)", "u8?"),
        ("let x = pick(a, None)", "u8?"),
        ("let x = pick(None, a)", "u8?"),
        ("let x = pick(loop { break 1 }, a)", "u8"),
    ]);
    type_rows(&[
        ("let x = f([Some(1)], a)", "u8?"),
        ("let x = f([a], Some(1))", "u8?"),
    ]);
}

#[test]
fn inner_call_at_a_place_of_two_parameters_should_stay_closed() {
    // GIVEN `ff(dup(1), m, 2)`, whose `dup(1)` is at `Two<T, U>`, in each order of `m` and `2`
    // WHEN each is checked
    // THEN each reports one E0032 at the call: `dup(1)` gives `T` the type `i64`
    body_rows(&[
        ("let x = ff(dup(1), m, 2)", &[(Code::Mismatch, (1, 9))]),
        ("let x = ff(dup(1), 2, m)", &[(Code::Mismatch, (1, 9))]),
    ]);
}

#[test]
fn part_of_an_argument_should_get_the_argument_label() {
    // GIVEN `index_of(names, nn)`, whose `names: [string]` is at `[T]` and `nn: i64` at `T`, in
    //       each order of the parameters
    // WHEN each is checked
    // THEN each reports one E0032 at the call, with a label at `names` and at `nn`
    one_conflict_rows(&[
        (
            "let names: [string] = [\"a\"]\nlet nn: i64 = 3\nprint(index_of(names, nn))",
            (3, 7),
            &[(3, 16), (3, 23)],
        ),
        (
            "let names: [string] = [\"a\"]\nlet nn: i64 = 3\nprint(index_last(nn, names))",
            (3, 7),
            &[(3, 18), (3, 22)],
        ),
    ]);
}

#[test]
fn call_with_a_failed_join_should_report_once() {
    // GIVEN `pick(a, "s")` as a branch of an `if`, beside a literal, in each order
    // WHEN each is checked
    // THEN each reports one E0032 at `pick`, with a label at `a` and at `"s"`, and the `if` has
    //      no report
    one_conflict_rows(&[
        (
            "let x = if c { pick(a, \"s\") } else { 1 }",
            (1, 16),
            &[(1, 21), (1, 24)],
        ),
        (
            "let x = if c { 1 } else { pick(a, \"s\") }",
            (1, 27),
            &[(1, 32), (1, 35)],
        ),
    ]);
}

#[test]
fn call_under_a_required_type_should_report_once_when_the_arguments_agree() {
    // GIVEN `pick(a, b)` with `a, b: u8`, under a required `string`
    // WHEN it is checked
    // THEN it reports one E0032 at the whole call
    body_rows(&[("let x: string = pick(a, b)", &[(Code::Mismatch, (1, 17))])]);
}

#[test]
fn call_with_an_unknown_and_a_never_argument_should_report_only_the_unknown_name() {
    // GIVEN `pick(nope, panic("x"))`: `nope` names no binding, and `panic("x")` is `never`
    // WHEN it is checked
    // THEN it reports only E0033 at `nope`, and no E0138 for `never`
    body_rows(&[(
        "let x = pick(nope, panic(\"x\"))",
        &[(Code::BindingNotFound, (1, 14))],
    )]);
}

#[test]
fn shared_none_under_a_failed_parameter_type_should_report_only_the_type() {
    // GIVEN two `None`s of one `if` at a parameter, and at a field, whose type names no type
    // WHEN each is checked
    // THEN each reports only E0030 at the type
    let call = "fn f(x: Nope) {}\nfn main() {\n    let c = [1].len() == 1\n    \
                f(if c { None } else { None })\n}\n";
    let build = "struct P { v: Nope }\nfn main() {\n    let c = [1].len() == 1\n    \
                 let p = P(v: if c { None } else { None })\n}\n";
    error_rows(&[
        ("call", call.to_owned(), vec![(Code::UnknownType, (1, 9))]),
        (
            "build",
            build.to_owned(),
            vec![(Code::UnknownType, (1, 15))],
        ),
    ]);
}

#[test]
fn if_and_match_should_join_in_each_order() {
    // GIVEN `if` and `match` joins whose members need a call, a wrap or a nested join, in each
    //       order
    // WHEN each is checked
    // THEN each is valid with the same type in each order
    type_rows(&[
        ("let x = if c { [a] } else { [id(1)] }", "[u8]"),
        ("let x = if c { m } else { Some(id(1)) }", "u8?"),
        ("let x = if c { a } else { id(1) + 0 }", "u8"),
        ("let x = if c { first(xs) } else { Some(0) }", "u8?"),
        (
            "let x = if c { Tree.Node(v: a) } else { Tree.Node(v: 1) }",
            "Tree<u8>",
        ),
        ("let x = if c { [m] } else { id([1]) }", "[u8?]"),
        (
            "let x = if c { Boxed(v: a) } else { Boxed(v: 1) }",
            "Boxed<u8>",
        ),
        (
            "let ys: [u8?] = [Some(1)]\nlet x = if c { ys } else { [1; 3] }",
            "[u8?]",
        ),
        (
            "let x = match c { true => e; false => if d { Eye(v: 1) } else { Lid(v: 2) } }",
            "any Seen",
        ),
        (
            "let x = if c { Some(e) } else { Some(if d { Eye(v: 1) } else { Lid(v: 2) }) }",
            "(any Seen)?",
        ),
        ("let x = if c { Some(id(1)) } else { m }", "u8?"),
        ("let x = if c { Some(0) } else { first(xs) }", "u8?"),
        (
            "let x = if c { Tree.Node(v: 1) } else { Tree.Node(v: a) }",
            "Tree<u8>",
        ),
        (
            "let x = if c { e } else { pick(Eye(v: 1), Lid(v: 2)) }",
            "any Seen",
        ),
        (
            "let x = if c { pick(Eye(v: 1), Lid(v: 2)) } else { e }",
            "any Seen",
        ),
        (
            "let x = if c { Boxed(v: 1) } else { Boxed(v: a) }",
            "Boxed<u8>",
        ),
        (
            "let x = if c { Ok(1) } else { Err(\"s\") }",
            "Result<i64, string>",
        ),
        (
            "let x = if c { Err(\"s\") } else { Ok(1) }",
            "Result<i64, string>",
        ),
        (
            "let tt: Two<u8?, u8?> = Two(a: None, b: None)\nlet x = if c { dup(1) } else { tt }",
            "Two<u8?, u8?>",
        ),
        (
            "let tt: Two<u8?, u8?> = Two(a: None, b: None)\nlet x = if c { tt } else { dup(1) }",
            "Two<u8?, u8?>",
        ),
        (
            "let x = match c { true => if d { Eye(v: 1) } else { Lid(v: 2) }; false => e }",
            "any Seen",
        ),
        (
            "let x = if c { Some(if d { Eye(v: 1) } else { Lid(v: 2) }) } else { Some(e) }",
            "(any Seen)?",
        ),
    ]);
    type_rows(&[
        ("let x = if c { [id(1)] } else { [a] }", "[u8]"),
        ("let x = if c { id([1]) } else { [m] }", "[u8?]"),
        ("let x = if c { [None] } else { [last(xs)] }", "[u8?]"),
        ("let x = if c { [last(xs)] } else { [None] }", "[u8?]"),
        (
            "let ys: [u8?] = [Some(1)]\nlet x = if c { [1; 3] } else { ys }",
            "[u8?]",
        ),
    ]);
    type_rows(&[
        ("let x = if c { id(1) + 0 } else { a }", "u8"),
        ("let x: u8 = if c { a } else { 1 + 2 }", "u8"),
        ("let x: u8 = if c { 1 + 2 } else { a }", "u8"),
    ]);
}

#[test]
fn conflict_should_name_each_member() {
    // GIVEN `if` joins with no candidate, in each order
    // WHEN each is checked
    // THEN each reports one E0032 at the `if`, with a label at each member
    one_conflict_rows(&[
        (
            "let x = if c { Eye(v: 1) } else { Lid(v: 2) }",
            (1, 9),
            &[(1, 16), (1, 35)],
        ),
        (
            "let x = if c { Lid(v: 2) } else { Eye(v: 1) }",
            (1, 9),
            &[(1, 16), (1, 35)],
        ),
        (
            "let bi: i64 = 4\nlet x = if c { a } else { bi }",
            (2, 9),
            &[(2, 16), (2, 27)],
        ),
        (
            "let bi: i64 = 4\nlet x = if c { bi } else { a }",
            (2, 9),
            &[(2, 16), (2, 28)],
        ),
        (
            "let x = if c { 1 } else { \"s\" }",
            (1, 9),
            &[(1, 16), (1, 27)],
        ),
        (
            "let x = if c { \"s\" } else { 1 }",
            (1, 9),
            &[(1, 16), (1, 29)],
        ),
    ]);
    // AND the conflict of a `u8` and an `i64` attaches no autofix under ADR 0054
    assert_eq!(
        fixes_of("let bi: i64 = 4\nlet x = if c { a } else { bi }"),
        Vec::<Vec<_>>::new()
    );
}

#[test]
fn one_interface_should_give_the_fix() {
    // GIVEN `let x = if c { Eye(v: 1) } else { Lid(v: 2) }`, whose members both fit `Seen`
    // WHEN it is checked
    // THEN the one fix writes `: any Seen` after `x`
    assert_eq!(
        fixes_of("let x = if c { Eye(v: 1) } else { Lid(v: 2) }"),
        vec![vec![(1, 6, String::new(), ": any Seen".to_owned())]]
    );
}

#[test]
fn call_whose_own_join_fails_should_wait_for_the_outer_join() {
    // GIVEN `pick(Eye(v: 1), Lid(v: 2))`, whose arguments have no shared type, as an argument
    //       of a call beside `e: any Seen`, in each order
    // WHEN each is checked
    // THEN the inner call takes `any Seen` from the outer join, and each is valid
    type_rows(&[
        ("let x = pick(e, pick(Eye(v: 1), Lid(v: 2)))", "any Seen"),
        ("let x = pick(pick(Eye(v: 1), Lid(v: 2)), e)", "any Seen"),
    ]);
}

#[test]
fn call_whose_own_join_fails_should_report_once_when_no_candidate_opens_it() {
    // GIVEN `pick(a, "s")`, whose arguments have no shared type
    // AND it is a branch, under a type that is not found, in a statement, an argument, or an
    //     argument of a call that fails
    // WHEN each is checked
    // THEN each reports one E0032 at `pick`, and nothing around it reports more
    body_rows(&[
        (
            "let x = if c { 1 } else { pick(a, \"s\") }",
            &[(Code::Mismatch, (1, 27))],
        ),
        (
            "let x: Nope = if c { 1 } else { pick(a, \"s\") }",
            &[(Code::UnknownType, (1, 8)), (Code::Mismatch, (1, 33))],
        ),
        (
            "if c { 1 } else { pick(a, \"s\") }",
            &[(Code::Mismatch, (1, 19))],
        ),
        ("let x = id(pick(a, \"s\"))", &[(Code::Mismatch, (1, 12))]),
        // A `Some` or a `None` beside it is no taker of the failed call either.
        (
            "let x = pick(None, Some(pick(a, \"s\")))",
            &[(Code::Mismatch, (1, 25))],
        ),
        (
            "let x = pick(Some(pick(1, \"s\")), None)",
            &[(Code::Mismatch, (1, 19))],
        ),
        // The outer call fails at `nope`, so no join opens the inner call: the end of the
        // function reports its conflict.
        (
            "let x = pick(pick(a, \"s\"), nope)",
            &[(Code::Mismatch, (1, 14)), (Code::BindingNotFound, (1, 28))],
        ),
    ]);
}

/// A struct with generic methods: `mk` gives its argument and `none` gives `None`.
const METHODS: &str = "struct K {\n    v: i64\n    fn mk<T>(self, x: T) -> T { x }\n    fn none<T>(self) -> T? { None }\n}\n";

#[test]
fn method_call_branch_should_take_the_type_of_the_other_branch() {
    // GIVEN an `if` whose branches are `a: u8` and a generic method call that waits for its
    //       context, in each order
    // WHEN each is checked
    // THEN the call takes the type that `a` gives
    for (body, wanted) in [
        ("let x = if c { a } else { k.mk(1) }", "u8"),
        ("let x = if c { k.none() } else { a }", "u8?"),
    ] {
        let src = format!(
            "{METHODS}fn main() {{\n    let c = [1].len() == 1\n    let a: u8 = 3\n    let k = K(v: 1)\n    {body}\n}}\n"
        );
        assert_eq!(join_type(&src), wanted, "{body}");
    }
}

#[test]
fn dropped_if_should_wrap_a_branch_with_no_value() {
    // GIVEN `if` statements whose first branch is `None`, beside an `if` with no `else` and
    //       beside a loop
    // WHEN each is checked
    // THEN the `if` with no `else` is no error
    body_rows(&[("if c { None } else { if c { u() } }", &[])]);
    // AND each value of the other `if` warns, as the fixture W0004-branch-own-type shows with
    //     the type of its own branch
    let src = program("if c { None } else { loop { break 1 } }");
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    let unused: Vec<_> = (ds.iter())
        .filter(|d| d.code() == Code::UnusedValue)
        .map(|d| at(&src, d.span()))
        .collect();
    assert_eq!(unused, [in_program((1, 8)), in_program((1, 22))]);
}

#[test]
fn if_in_a_failed_context_should_keep_its_literal_and_stay_silent() {
    // GIVEN an `if` under `let x: Nope`, a type that is not found
    // WHEN each is checked
    // THEN a literal takes the type of its sibling, and an open value gives no E0050
    // AND only a conflict of the branches adds an E0032, at the `if`
    body_rows(&[
        (
            "let x: Nope = if c { a } else { \"s\" }",
            &[(Code::UnknownType, (1, 8)), (Code::Mismatch, (1, 15))],
        ),
        (
            "let x: Nope = if c { None } else { 1 }",
            &[(Code::UnknownType, (1, 8))],
        ),
        (
            "let x: Nope = if c { None } else { None }",
            &[(Code::UnknownType, (1, 8))],
        ),
        (
            "let x: Nope = if c { 300 } else { a }",
            &[
                (Code::UnknownType, (1, 8)),
                (Code::IntegerDoesNotFit, (1, 22)),
            ],
        ),
        (
            "let x: Nope = if c { [] } else { loop { break [] } }",
            &[(Code::UnknownType, (1, 8))],
        ),
    ]);
}

#[test]
fn if_under_a_hint_should_join_to_the_sibling_any_type() {
    // GIVEN an `if` of an `Eye` and a `Lid` as an element beside `e: any Seen`
    // WHEN it is checked
    // THEN the array is `[any Seen]`
    type_rows(&[(
        "let x = [e, if d { Eye(v: 1) } else { Lid(v: 2) }]",
        "[any Seen]",
    )]);
}

#[test]
fn if_with_an_open_result_should_close_at_the_if() {
    // GIVEN an `if` of literals as an operand, and an `if` of two `None`
    // WHEN each is checked
    // THEN the literals close to `i64`
    type_rows(&[("let x = 1 + if c { 1 } else { 2 }", "i64")]);
    // AND the `None`s give one E0050, at the first `None`
    body_rows(&[(
        "let x = if c { None } else { None }",
        &[(Code::CannotInfer, (1, 16))],
    )]);
}

/// The value positions that the joins visit and settle when `fn f(c: bool, a: u8) -> u8` is
/// checked, whose body is an `else if` chain of `n` branches of `a`.
fn required_chain_steps(n: usize) -> usize {
    let chain = format!(
        "if c {{ a }}{} else {{ a }}",
        " else if c { a }".repeat(n - 1)
    );
    let src = format!(
        "fn f(c: bool, a: u8) -> u8 {{\n    {chain}\n}}\nfn main() {{\n    print(f(true, 1))\n}}\n"
    );
    VALUE_STEPS.set(0);
    SETTLED.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert!(errors(&src, &ds).is_empty(), "{n} branches");
    VALUE_STEPS.get() + SETTLED.get()
}

#[test]
fn else_if_chain_under_a_required_type_should_cost_linear_value_steps() {
    // GIVEN a function with the result type `u8` whose body is an `else if` chain of 64, 128 and
    //       192 branches
    // WHEN each is checked
    let steps = [
        required_chain_steps(64),
        required_chain_steps(128),
        required_chain_steps(192),
    ];
    // THEN each branch is a value position of a join, and the steps grow linearly
    assert!(steps[1] - steps[0] >= 64, "{steps:?}");
    assert_near_linear(steps[0], steps[1], steps[2]);
}

#[test]
fn no_let_should_give_the_interface_help() {
    // GIVEN `[Eye(v: 1), Lid(v: 2)]` with no `let`
    // WHEN it is checked
    // THEN it reports one E0032 with a help and no fix
    let src = program("print([Eye(v: 1), Lid(v: 2)].len())");
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    let found: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .map(|d| (d.code(), d.help().is_some(), d.fixes().len()))
        .collect();
    assert_eq!(found, vec![(Code::Mismatch, true, 0)]);
}

#[test]
fn array_elements_should_join_in_each_order() {
    // GIVEN arrays whose elements need a wrap, a conversion or a nested join, in each order
    // WHEN each is checked
    // THEN each is valid with the same type in each order
    type_rows(&[
        ("let x = if c { [a] } else { [1, 2] }", "[u8]"),
        (
            "let mi: i64? = Some(5)\nlet x = if c { [mi] } else { [1] }",
            "[i64?]",
        ),
        (
            "let mi: i64? = Some(5)\nlet x = match c { true => [mi]; false => [1] }",
            "[i64?]",
        ),
        (
            "let mi: i64? = Some(5)\nlet x = if let Some(v) = mi { print(v); [mi] } else { [1] }",
            "[i64?]",
        ),
        ("let x = if c { [Some(1)] } else { [None; 2] }", "[i64?]"),
        ("let x = [e, Some(Eye(v: 1))]", "[(any Seen)?]"),
        (
            "let x = [e, if d { Eye(v: 1) } else { Lid(v: 2) }]",
            "[any Seen]",
        ),
        (
            "let x = if c { [e] } else { [if d { Eye(v: 1) } else { Lid(v: 2) }] }",
            "[any Seen]",
        ),
    ]);
    type_rows(&[
        ("let x = if c { [1, 2] } else { [a] }", "[u8]"),
        (
            "let mi: i64? = Some(5)\nlet x = if c { [1] } else { [mi] }",
            "[i64?]",
        ),
        (
            "let mi: i64? = Some(5)\nlet x = match c { true => [1]; false => [mi] }",
            "[i64?]",
        ),
        (
            "let mi: i64? = Some(5)\nlet x = if let Some(v) = mi { print(v); [1] } else { [mi] }",
            "[i64?]",
        ),
        ("let x = if c { [None; 2] } else { [Some(1)] }", "[i64?]"),
        ("let x = [Some(Eye(v: 1)), e]", "[(any Seen)?]"),
        ("let x = [Some(1), a]", "[u8?]"),
        ("let x = [a, Some(1)]", "[u8?]"),
        (
            "let x = [if d { Eye(v: 1) } else { Lid(v: 2) }, e]",
            "[any Seen]",
        ),
        (
            "let x = if c { [if d { Eye(v: 1) } else { Lid(v: 2) }] } else { [e] }",
            "[any Seen]",
        ),
    ]);
}

#[test]
fn operator_operands_should_join_in_each_order() {
    // GIVEN operators, comparisons and `??` whose sides need a wrap or a conversion, in each
    //       order
    // WHEN each is checked
    // THEN each is valid with the same type in each order
    type_rows(&[
        ("let x = a + loop { break 1 }", "u8"),
        ("let x = loop { break 1 } + a", "u8"),
        ("let x = o == Some(1)", "bool"),
        ("let x = [a] == [1]", "bool"),
        ("let x = o ?? Some(1)", "u8?"),
        ("let x = Some(1) == o", "bool"),
        ("let x = [1] == [a]", "bool"),
        ("let x = Some(1) ?? o", "u8?"),
    ]);
    // AND `??` with a right side that is not the payload of its left side reports one E0032
    body_rows(&[("let x = o ?? \"s\"", &[(Code::Mismatch, (1, 11))])]);
}

#[test]
fn compound_on_a_field_should_join_as_on_a_name() {
    // GIVEN a compound assignment to a name, a field and an element, with a value of another type
    // WHEN each is checked
    // THEN each gives one E0032 at the operator, with a label at each side
    one_conflict_rows(&[
        ("let mut s = n\ns += a", (2, 3), &[(2, 1), (2, 6)]),
        ("let mut q = Eye(v: 3)\nq.v += a", (2, 5), &[(2, 1), (2, 8)]),
        ("let mut ys = xs\nys[0] += n", (2, 7), &[(2, 1), (2, 10)]),
    ]);
}

#[test]
fn operator_join_should_give_one_report_in_each_order() {
    // GIVEN operators whose operands do not join, in each order
    // WHEN each is checked
    // THEN each gives one E0032 at the operator, with a label at each operand
    one_conflict_rows(&[
        ("let x = a + xs.len()", (1, 11), &[(1, 9), (1, 13)]),
        ("let x = xs.len() + a", (1, 18), &[(1, 9), (1, 20)]),
        (
            "let ys: [i64] = [1]\nlet x = a + last(ys)",
            (2, 11),
            &[(2, 9), (2, 13)],
        ),
        (
            "let ys: [i64] = [1]\nlet x = last(ys) + a",
            (2, 18),
            &[(2, 9), (2, 20)],
        ),
        (
            "let ys: [i64] = [1]\nlet x = a < last(ys)",
            (2, 11),
            &[(2, 9), (2, 13)],
        ),
        (
            "let ys: [i64] = [1]\nlet x = last(ys) < a",
            (2, 18),
            &[(2, 9), (2, 20)],
        ),
        (
            "let ys: [i64] = [1]\nlet x = a == last(ys)",
            (2, 11),
            &[(2, 9), (2, 14)],
        ),
        (
            "let ys: [i64] = [1]\nlet x = last(ys) == a",
            (2, 18),
            &[(2, 9), (2, 21)],
        ),
    ]);
    // AND an operand that the operator does not take gives one E0032 at it in each order. The
    //     fixture E0032-operator-types holds the text of both orders.
    let message = |body: &str| {
        let src = program(body);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found: Vec<(Code, String)> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .map(|d| (d.code(), src[d.span().start()..d.span().end()].to_owned()))
            .collect();
        found
    };
    for (left, right) in [
        ("let x = 1 + true", "let x = true + 1"),
        ("let x = a + true", "let x = true + a"),
    ] {
        let (l, r) = (message(left), message(right));
        assert_eq!(l.len(), 1, "row `{left}`: {l:?}");
        assert_eq!(l, r, "rows `{left}` and `{right}`");
    }
}

#[test]
fn compound_and_coalesce_conflicts_should_not_attach_an_autofix() {
    // GIVEN `+=` and `??` whose two sides have different types
    // WHEN each is checked
    // THEN each reports one E0032 without an autofix
    one_conflict_rows(&[(
        "let mut s: u8 = 0\nlet bi: i64 = 300\ns += bi\nprint(s)",
        (3, 3),
        &[(3, 1), (3, 6)],
    )]);
    assert_eq!(
        fixes_of("let mut s: u8 = 0\nlet bi: i64 = 300\ns += bi\nprint(s)"),
        Vec::<Vec<_>>::new()
    );
    assert_eq!(
        fixes_of("let mut s: i64 = 0\ns += a\nprint(s)"),
        Vec::<Vec<_>>::new()
    );
    assert_eq!(
        fixes_of("let bi: i64 = 300\nlet s = o ?? bi\nprint(s)"),
        Vec::<Vec<_>>::new()
    );
}

#[test]
fn break_values_should_join_in_each_order() {
    // GIVEN loops whose `break` values need a call or a literal settled by a later value, in each
    //       order
    // WHEN each is checked
    // THEN each is valid with the same type in each order
    type_rows(&[
        ("let x = loop { if c { break a }; break 1 }", "u8"),
        ("let x = loop { if c { break a }; break id(1) }", "u8"),
        ("let x = loop { if c { break id(a) }; break 1 }", "u8"),
        ("let x = loop { if c { break 1 }; break a }", "u8"),
        ("let x = loop { if c { break 1 + 2 }; break a }", "u8"),
        ("let x = loop { if c { break id(1) }; break a }", "u8"),
        ("let x = loop { if c { break 1 }; break id(a) }", "u8"),
    ]);
    // AND a loop whose body failed is `[u8?]`, which a later `let` reports
    body_rows(&[(
        "let x = loop { prnt(\"a\"); if c { break [a] }; break [o] }\nlet y: string = x",
        &[(Code::FunctionNotFound, (1, 16)), (Code::Mismatch, (2, 17))],
    )]);
}

#[test]
fn loop_under_a_required_type_should_report_once_when_the_break_values_agree() {
    // GIVEN a loop whose `break` values `a, b: u8` agree, under a required `string`
    // WHEN it is checked
    // THEN it reports one E0032 at the whole loop
    body_rows(&[(
        "let x: string = loop { if c { break a }; break b }",
        &[(Code::Mismatch, (1, 17))],
    )]);
}

#[test]
fn negation_of_an_open_integer_should_wait_for_its_type() {
    // GIVEN a `-` of a loop, of a generic call and of a call that waits, under a required `u8`
    // WHEN each is checked
    // THEN each reports E0042 at its `-`, as `main` does: the operand waits for its type
    codes(
        concat!(
            "fn id<T>(v: T) -> T { v }\n",
            "fn mk<T>() -> T { panic(\"no\") }\n",
            "fn main() {\n",
            "    let r1: u8? = Some(-loop { break 2 })\n",
            "    let r2: u8? = Some(-id(2))\n",
            "    let r3: u8 = id(-mk())\n",
            "    let r4: u8 = -id(2)\n",
            "}\n",
        ),
        &[
            (Code::NegatedU8, (4, 24)),
            (Code::NegatedU8, (5, 24)),
            (Code::NegatedU8, (6, 21)),
            (Code::NegatedU8, (7, 18)),
        ],
    );
}

#[test]
fn loop_three_operators_deep_should_join_as_its_break_value() {
    // GIVEN a loop that is an operand two operators below the operand of a join
    // WHEN it is checked
    // THEN it is valid: its `break` value is a member of the operators' join
    body_rows(&[("let s: f64 = 1 + (1 + (1 + loop { break 1 }))", &[])]);
    type_rows(&[("let x = a + (2 + (3 + loop { break 3 }))", "u8")]);
}

#[test]
fn pending_join_should_keep_its_literal_open() {
    // GIVEN integer literals whose own join is still open beside an `f64`
    // WHEN each program is checked
    // THEN each is valid because no local holds those literals
    body_rows(&[
        ("let s: f64 = loop { if c { break 1 }; break 2.5 }", &[]),
        ("let s: f64 = 1 + (1 + (1 + loop { break 1 }))", &[]),
        ("let t: f64 = { if c { 1 } else { 2.5 } }", &[]),
    ]);
}

#[test]
fn bare_break_should_require_a_unit_of_each_break_value() {
    // GIVEN loops with a bare `break` beside a `break` with a value that is not a `unit`
    // WHEN each is checked
    // THEN each reports one E0043 at the bare `break`, and nothing for the values
    body_rows(&[
        (
            "let x = loop { if c { break }; break None }",
            &[(Code::NoValue, (1, 23))],
        ),
        (
            "let x = if c { loop { if d { break }; break None } } else { Some(u()) }",
            &[(Code::NoValue, (1, 30))],
        ),
        (
            "let x = if c { loop { if c { break }; break None } } else { o }",
            &[(Code::NoValue, (1, 30))],
        ),
        (
            "let x = loop { if c { break }; break if d { None } else { Some(print(\"a\")) } }",
            &[(Code::NoValue, (1, 23))],
        ),
        (
            "let x: string = loop { if c { break }; if d { break a }; break a }",
            &[(Code::NoValue, (1, 31))],
        ),
        (
            "let x = loop { if c { break }; break if d { 1 } else { \"s\" } }",
            &[(Code::NoValue, (1, 23))],
        ),
    ]);
}

/// A program whose `main` sets `x` to a call of `callee` with a block argument. The block binds
/// `v` to `inner` and its value is `value`, which reads `v` in a nested block. `outer`, if any,
/// is a `v` of `main` before the call.
fn nested_scope(callee: &str, outer: Option<&str>, inner: &str, value: &str) -> String {
    let outer = outer.map_or(String::new(), |v| format!("    let v = {v}\n"));
    format!(
        "fn k(s: string) -> string {{ s }}\nfn id<T>(a: T) -> T {{ a }}\nenum G {{ V(string) }}\nstruct P {{ s: string }}\nfn main() {{\n{outer}    let x = {callee}({{\n        let v = {inner}\n        {value}\n    }})\n    let _ = x\n}}\n"
    )
}

#[test]
fn a_block_argument_should_see_its_own_names_in_a_nested_block() {
    // GIVEN a generic call or `Some` whose block argument binds `v`
    // AND its value reads `v` in a nested block, inside a call, a variant, a construction or `dbg`
    // WHEN it is checked
    // THEN the nested block sees the `v` of the block argument, and the program is valid
    let rows: Vec<ErrorRow<'_>> = [
        ("call", "id", "k({ let a = v; a })"),
        ("variant", "id", "G.V({ let a = v; a })"),
        ("construction", "id", "P(s: { let a = v; a })"),
        ("dbg", "id", "dbg(G.V({ let a = v; a }))"),
        ("some", "Some", "k({ let a = v; a })"),
    ]
    .into_iter()
    .map(|(name, callee, value)| (name, nested_scope(callee, None, "\"ab\"", value), vec![]))
    .collect();
    error_rows(&rows);
}

#[test]
fn a_block_argument_should_report_a_nested_block_in_its_own_scope() {
    // GIVEN `v = "outer"` in `main`, and `id` of a block that binds `v = 1` and whose value is
    //       `k({ let a = v; a })`, where `k` takes a `string`
    // WHEN it is checked
    // THEN the nested block reads the `i64` `v`, and E0032 is at that block
    let src = nested_scope("id", Some("\"outer\""), "1", "k({ let a = v; a })");
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert_eq!(errors(&src, &ds), vec![(Code::Mismatch, (9, 11))], "{src}");
}

#[test]
fn a_call_should_keep_the_caller_type_parameter_of_the_same_name() {
    // GIVEN a generic function whose type parameter has the name of a parameter of its callee
    // AND it calls the callee with that parameter in a type that the call decides
    // WHEN it is checked
    // THEN it is valid, and the call takes the caller's parameter and `i64` as its types
    let two = "struct Two<T, U> { a: T; b: U }\n";
    let g = "enum G<T, U> { A; B(T, U) }\nfn h<T, U>(a: G<T, U>) -> i64 { 1 }\n";
    let rows = [
        (
            "variant",
            format!("{g}fn k<U>(x: U) -> i64 {{ h(G<U, i64>.A) }}\n"),
            "(call h<U, i64> (variant G.A))",
        ),
        (
            "same index",
            format!("{g}fn k<T, U>(x: U) -> i64 {{ h(G<U, i64>.A) }}\n"),
            "(call h<U, i64> (variant G.A))",
        ),
        (
            "swap",
            format!(
                "{two}fn sw<T, U>(p: Two<T, U>) -> Two<U, T> {{ Two(a: p.b, b: p.a) }}\nfn k<U>(x: U) -> Two<i64, U> {{ sw(Two(a: x, b: 1)) }}\n"
            ),
            "(call sw<U, i64>",
        ),
        (
            "first",
            format!(
                "{two}fn fst<T, U>(p: Two<T, U>) -> T {{ p.a }}\nfn k<U>(x: U) -> U {{ fst(Two(a: x, b: 1)) }}\n"
            ),
            "(call fst<U, i64>",
        ),
        (
            "method",
            "enum G<T, U> { A; B(T, U) }\nstruct C<U> {\n    u: U\n    fn m<T>(self, a: G<U, T>) -> T? { None }\n}\nfn k<T>(x: T) -> i64? { C(u: x).m(G<T, i64>.A) }\n".to_string(),
            "(call C.m<T, i64> (struct C x#0) (variant G.A))",
        ),
    ];
    let red: Vec<String> = (rows.iter())
        .filter_map(|(name, src, part)| {
            let src = format!("{src}fn main() {{}}\n");
            let (program, ds) = checked(&src);
            let printed = program.map_or_default(|p| p.to_string());
            (!ds.is_empty() || !printed.contains(part))
                .then(|| format!("row `{name}`: {ds:?}, `{part}` in {printed}"))
        })
        .collect();
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// The functions of the minimal programs of the seeds that `main` accepts (see
/// `the_seeds_that_main_accepts_should_check_clean`).
const SEED_FUNCTIONS: &str = "enum G<T> { A; V(T?, [T]) }
fn h<T>(a: G<T>, b: T) -> T { b }
fn h3<T>(a: G<T>, b: T, c: T) -> T { b }
fn h4<T>(a: G<T>, b: T, d: [G<T>]) -> T { b }
fn hn<T, U>(a: T, b: U, c: G<[T]>) -> T { a }
fn hq<T>(a: G<T>, b: T, d: T?) -> T { b }
fn id<T>(a: T) -> T { a }
fn two<T>(a: T, b: T) -> T { b }
fn pick<T>(a: T?, b: T) -> T { b }
fn sec<T, U>(a: T?, b: U) -> U { b }
fn fst<T, U>(a: T, b: U?) -> T { a }
fn k<T, U>(a: [T], b: U) -> U { b }
fn kk<T, U>(a: T, b: [U]) -> T { a }
fn arr<T>(a: [T], b: T) -> T { b }
fn arrs<T>(a: [T], b: T) -> [T] { a }
";

/// The type of the local `name` of `main` in `program`, as the diagnostics print it.
fn main_local_type(program: &tir::Program, name: &str) -> String {
    let main = (program.functions.iter())
        .find(|f| f.name == "main")
        .expect("the program should define `main`");
    let local = (main.locals.iter())
        .find(|l| l.name.as_deref() == Some(name))
        .expect("`main` should have the local of the row");
    program.type_name(local.ty)
}

/// A row of `own_argument_rows`: a seed, the body of `main`, and a local with its type.
type SeedRow<'a> = (u64, &'a str, Option<(&'a str, &'a str)>);

/// The red rows of `rows`: each body of `main` after `SEED_FUNCTIONS` is valid, and the local
/// that a row names has its type. Each row is named by its seed.
fn own_argument_rows(rows: &[SeedRow<'_>]) -> Vec<String> {
    (rows.iter())
        .filter_map(|&(seed, body, pin)| {
            let body = body.replace('\n', "\n    ");
            let src = format!("{SEED_FUNCTIONS}fn main() {{\n    {body}\n}}\n");
            let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
            let found = errors(&src, &ds);
            if !found.is_empty() {
                return Some(format!("seed {seed}: found {found:?}, wanted no error"));
            }
            let (name, wanted) = pin?;
            let program = program.expect("a program with no error should have a `tir`");
            let ty = main_local_type(&program, name);
            (ty != wanted).then(|| format!("seed {seed}: `{name}` is `{ty}`, wanted `{wanted}`"))
        })
        .collect()
}

#[test]
#[expect(clippy::too_many_lines, reason = "a table of rows, one for each seed")]
fn a_call_beside_a_hint_should_take_its_type_from_its_own_arguments() {
    // GIVEN a generic call beside a hint, whose arguments wait for their type
    // AND give it themselves (the minimal program of each seed that `main` accepts)
    // WHEN it is checked
    // THEN it is valid: the call decides `T` from its own arguments, not from the hint
    let rows: &[SeedRow<'_>] = &[
        (
            75,
            "let n = 1\nlet xo: [i64]? = None\nlet gx: G<[i64]>? = None\nlet x = xo ?? h(gx ?? G<[i64]>.A, [n])\nprint(x.len())",
            Some(("x", "[i64]")),
        ),
        (
            85,
            "let p: u8 = 1\nlet go: G<u8>? = None\nlet v: G<u8> = go ?? k([1.5], G<u8>.V(None, [p]))",
            None,
        ),
        (
            87,
            "let c = true\nlet n = 1\nprint((if c { [n] } else if c { arr([], id([n])) } else { [n] }).sum())",
            None,
        ),
        (
            97,
            "let c = true\nlet x = 1.5\nprint((if c { [x] } else { h(G.V(None, []), [x, x]) }).sum())",
            None,
        ),
        (
            118,
            "let c = true\nlet n = 1\nlet xo: [i64]? = None\nlet x = xo ?? h3(if c { G<[i64]>.A } else { G<[i64]>.A }, [n], [n; 2])\nprint(x.len())",
            Some(("x", "[i64]")),
        ),
        (
            226,
            "let c = true\nlet n = 1\nlet no: i64? = None\nlet x = if c { n } else { h3(dbg(if c { G<i64>.A } else { G<i64>.A }), no ?? 3, no ?? 4) }\nprint(x)",
            Some(("x", "i64")),
        ),
        (
            288,
            "let n = 1\nlet xo: [i64]? = None\nprint((xo ?? sec(0, id([n]))).sum())",
            None,
        ),
        (
            313,
            "let n = 1\nlet xo: [i64]? = None\nlet v: [i64] = xo ?? id(id([n]))",
            None,
        ),
        (
            314,
            "let o: u8? = None\nlet go: G<u8>? = None\nlet x = o ?? h(go ?? G<u8>.A, { loop { break 2 } })\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            356,
            "let c = true\nlet n = 1\nlet xo: [i64]? = None\nlet x = if c { None } else if c { xo } else { pick({ [n] }, id([n])) }",
            Some(("x", "[i64]?")),
        ),
        (
            365,
            "let c = true\nlet n = 1\nprint((if c { [n; 2] } else { two([n, 1], [n]) }).sum())",
            None,
        ),
        (
            379,
            "let n = 1\nlet xo: [i64]? = None\nlet x = xo ?? { h(G<[i64]>.V(None, [[n]]), [n]) }\nprint(x.len())",
            Some(("x", "[i64]")),
        ),
        (
            388,
            "let c = true\nlet x = 1.5\nlet xs: [f64]? = None\nlet fx: f64? = None\nlet y = if c { x } else { hn(fx ?? x, \"\", G.V(xs, [[x]])) }\nprint(y)",
            Some(("y", "f64")),
        ),
        (
            404,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet go: G<u8>? = None\nlet x = if c { p } else if c { None } else { h(go ?? G<u8>.A, o ?? p) }",
            Some(("x", "u8?")),
        ),
        (
            408,
            "let p: u8 = 1\nlet go: G<u8>? = None\nlet g = G<u8>.A\nlet x = go ?? h(G<G<u8>>.V(None, [g]), G<u8>.V(None, [p]))",
            Some(("x", "G<u8>")),
        ),
        (
            423,
            "let p: u8 = 1\nlet o: u8? = None\nprint(p != h({ loop { break G<u8>.A } }, o ?? p))",
            None,
        ),
        (
            466,
            "let c = true\nlet x = 1.5\nfor v in (if c { [x] } else { h(G.V([], [[]]), [x]) }) { print(v) }",
            None,
        ),
        (
            494,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet x = if c { p } else { h(G<u8>.V(None, dbg([p])), o ?? p) }\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            527,
            "let p: u8 = 1\nlet o: u8? = None\nlet go: G<u8>? = None\nlet x = o ?? h(go ?? G<u8>.A, o ?? p)\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            578,
            "let p: u8 = 1\nlet o: u8? = None\nlet x = o ?? pick(o ?? p, o ?? p)\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            580,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet w: [u8] = id([if c { [p] } else { id(if let Some(q) = o { [q] } else { [p] }) }][0])",
            None,
        ),
        (
            596,
            "let p: u8 = 1\nlet o: u8? = None\nlet x = o ?? h(G<u8>.V(None, [p]), o ?? p)\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            667,
            "let p: u8 = 1\nlet o: u8? = None\nlet x = o ?? h(G.V(0, [1]), o ?? p)\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            735,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet go: G<u8>? = None\nlet x = if c { p } else { h3(if let Some(q) = go { q } else { G<u8>.A }, o ?? p, if c { p } else { p }) }\nprint(x)",
            Some(("x", "u8")),
        ),
        (
            745,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet v: u8 = [if c { p } else { h3(G.A, o ?? p, o ?? p) }][0]",
            None,
        ),
        (
            784,
            "let c = true\nlet n = 1\nprint((if c { [n] } else { sec(if c { [1] } else { None }, [n, n]) }).sum())",
            None,
        ),
        (
            788,
            "let c = true\nlet n = 1\nlet x = if c { [n] } else { hq(G.V([n], [[n]]), id([n]), { None }) }\nprint(x.len())",
            Some(("x", "[i64]")),
        ),
        (
            794,
            "let c = true\nlet p: u8 = 1\nlet o: u8? = None\nlet v: u8 = o ?? fst(fst(p, if c { 0 } else { None }), o)",
            None,
        ),
        (
            903,
            "let c = true\nlet n = 1\nprint(if c { None } else if c { if c { [n] } else { None } } else if c { h4(G<[i64]>.V(None, [[n]]), [n, n], []) } else { None })",
            None,
        ),
        (
            916,
            "let n = 1\nlet xo: [i64]? = None\nprint((xo ?? kk([n], [n])).sum())",
            None,
        ),
        (
            995,
            "let c = true\nlet n = 1\nfor v in arrs(if c { [[], [n]][1] } else { id(if c { [] } else { [n] }) }, id<i64>(if c { n } else { n })) { print(v) }",
            None,
        ),
        (
            1012,
            "let o: u8? = None\nlet n = 1\nlet x = match n { 0 => [n]; _ => { loop { break h(if let Some(q) = o { G<[i64]>.A } else { G<[i64]>.A }, [n]) } } }\nprint(x.len())",
            Some(("x", "[i64]")),
        ),
    ];
    let red = own_argument_rows(rows);
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn a_call_under_a_required_optional_should_take_its_type_from_its_own_arguments() {
    // GIVEN a generic call whose value goes into an optional (seed 128)
    // AND whose arguments give their type themselves
    // WHEN it is checked
    // THEN it is valid: `T` is `[i64]`, and the call's value is wrapped once
    let rows: &[SeedRow<'_>] = &[(
        128,
        "let n = 1\nlet mut x: [i64]? = None\nx = h(G<[i64]>.V(None, [[n]]), [n])\nprint(x ?? [])",
        None,
    )];
    let red = own_argument_rows(rows);
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn a_call_beside_a_hint_should_keep_the_type_that_main_gives() {
    // GIVEN a generic call beside a hint, whose arguments give it the type `u8`
    // WHEN it is checked
    // THEN `x` is `u8`, and its `print` gives no W0015
    let rows = [
        "let x = o ?? id(o ?? 4)",
        "let x = o ?? two(o ?? 1, o ?? 4)",
        "let x = o ?? id(if true { p } else { p })",
        "let x = if true { p } else { id(if true { p } else { p }) }",
        "let x = o ?? id({ let q = p; q + 1 })",
        "let x = o ?? id(loop { break p })",
        "let x = o ?? id(loop { break 1 })",
    ];
    let red: Vec<String> = (rows.iter())
        .filter_map(|&line| {
            let src = format!(
                "{SEED_FUNCTIONS}fn main() {{\n    let o: u8? = None\n    let p: u8 = 1\n    {line}\n    print(x)\n}}\n"
            );
            let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
            let codes: Vec<Code> = (ds.iter())
                .map(Diagnostic::code)
                .filter(|&c| c == Code::PrintsOptional || c.severity() == Severity::Error)
                .collect();
            if !codes.is_empty() {
                return Some(format!("row `{line}`: found {codes:?}"));
            }
            let program = program.expect("a program with no error should have a `tir`");
            let ty = main_local_type(&program, "x");
            (ty != "u8").then(|| format!("row `{line}`: `x` is `{ty}`, wanted `u8`"))
        })
        .collect();
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn a_late_argument_beside_a_coalesce_should_take_the_type_of_the_coalesce() {
    // GIVEN programs that main accepts: an argument of a generic call is a `??`, and its
    // sibling is another `??` or an `if` of literals
    // WHEN each is checked
    // THEN each is valid, and `x` is `u8`: each `??` is a member of its own join (Task 5d-2)
    let rows = [
        "let x = pick(o ?? p, o ?? p)",
        // An `if` of literals is a join of literals, so it meets the coalesce as `1` does in
        // `two(1, o ?? 5)`.
        "let x = two(if true { 1 } else { 2 }, o ?? 5)",
    ];
    for line in rows {
        let src = format!(
            "{SEED_FUNCTIONS}fn main() {{\n    let o: u8? = None\n    let p: u8 = 1\n    {line}\n    print(x)\n}}\n"
        );
        let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
        let codes: Vec<Code> = (ds.iter())
            .map(Diagnostic::code)
            .filter(|&c| c.severity() == Severity::Error)
            .collect();
        assert_eq!(codes, [], "row `{line}`");
        let program = program.expect("a program with no error should have a `tir`");
        assert_eq!(main_local_type(&program, "x"), "u8", "row `{line}`");
    }
}

#[test]
fn a_closed_variant_with_an_array_under_an_if_should_join_with_none() {
    // GIVEN an `if` whose branch is a call with a closed variant that holds an array, beside
    //       `None`
    // WHEN it is checked
    // THEN it is valid, and `x` is `u8?`
    let src = format!(
        "{SEED_FUNCTIONS}fn main() {{\n    let c = [1].len() == 1\n    let x = if c {{ h(G<u8>.V(1, [2, 3]), 4) }} else {{ None }}\n    print(x)\n}}\n"
    );
    assert_eq!(join_type(&src), "u8?");
}

/// The functions of the rows of `a_closed_call_whose_known_part_clashes_should_blame_its_argument`.
const BLAME_FUNCTIONS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\ninterface It5 {}\nfn none<T>() -> T? { None }\nfn py<X, Y>(_y: Y, _x: X) -> Two<X, Y> { panic(\"no\") }\nfn g0<T>(_a: Two<T, i64>) {}\nfn gn<T>(_a: Two<T?, i64>, _b: T) {}\nfn gb<T: It5>(_a: Two<T?, i64>, _b: T) {}\n";

#[test]
fn a_closed_call_whose_known_part_clashes_should_blame_its_argument() {
    // GIVEN a generic call whose result type is closed. A known part of its place clashes with
    // the type that one of its arguments gives alone
    // WHEN each is checked
    // THEN the report is at that argument, as on main
    let row =
        |line: &str| format!("{BLAME_FUNCTIONS}fn main() {{\n    let k = 2\n    {line}\n}}\n");
    let at = |col: usize| (BLAME_FUNCTIONS.lines().count() + 3, col + 4);
    error_rows(&[
        (
            "closed call at a closed place",
            row("g0(py(true, 2))"),
            vec![(Code::Mismatch, at(7))],
        ),
        (
            "closed call beside a literal",
            row("gn(py(true, k), 1)"),
            vec![(Code::Mismatch, at(7))],
        ),
        (
            "closed call beside a local",
            row("gn(py(true, 2), k)"),
            vec![(Code::Mismatch, at(7))],
        ),
        (
            "closed call beside a bound that breaks",
            row("gb(py(true, 2), 1)"),
            vec![(Code::Mismatch, at(7)), (Code::NotConform, at(17))],
        ),
    ]);
}

#[test]
fn a_failed_late_argument_should_add_no_report_for_its_siblings() {
    // GIVEN a call whose late argument fails, beside a later late argument at the same type
    // parameter that has no type of its own
    // WHEN each is checked
    // THEN only the failed argument reports, as on main
    let row = |line: &str| {
        format!(
            "fn pick<T>(a: T, b: T) -> T {{ a }}\nfn main() {{\n    let c = [1].len() == 1\n    {line}\n}}\n"
        )
    };
    let at = |col: usize| (4, col + 4);
    let nested = "let v = pick([pick([pick([pick([1], [None])], [None])], [None])], [None])";
    error_rows(&[
        // The array is a member of the call's join: its conflict reports once, at the head of the
        // outer join (ADR 0052).
        (
            "array with a wrong element",
            row("let a = pick([1, \"s\"], [None])"),
            vec![(Code::Mismatch, at(9))],
        ),
        (
            "array with an unknown function",
            row("let b = pick([nope()], [None])"),
            vec![(Code::FunctionNotFound, at(15))],
        ),
        // The branches of an `if` are members of the call's join, so the conflict is at the
        // call (ADR 0052).
        (
            "if with a wrong branch",
            row("let a = pick(if c { 1 } else { \"s\" }, if c { None } else { None })"),
            vec![(Code::Mismatch, at(9))],
        ),
        // Each array is a member: `[None]` beside `[X]` makes `[X?]` (spec, the unify rule), so
        // each level adds one `?` and the program is valid.
        ("nested picks of None", row(nested), vec![]),
    ]);
}

/// The functions of the rows of `two_wraps_through_a_part_should_report_at_the_call`.
const WRAP_FUNCTIONS: &str = "enum Pr<A, B> { P(a: A, b: B) }\nfn kp<Y>(y: Y) -> Pr<i64?, Y> { Pr.P(a: None, b: y) }\nfn kv<X>(x: X) -> Pr<X?, X> { Pr.P(a: None, b: x) }\nfn snd<A, B>(p: Pr<A, B>) -> B { match p { Pr.P(a, b) => b } }\n";

#[test]
fn two_wraps_through_a_part_should_report_at_the_call() {
    // GIVEN a generic call under a type with two wraps, whose result is a part of its one argument
    // WHEN each is checked
    // THEN the report is at the call, in one form for an open and a closed argument (Q24)
    let row = |line: &str| format!("{WRAP_FUNCTIONS}fn main() {{\n    let k = 5\n    {line}\n}}\n");
    let at = |col: usize| (WRAP_FUNCTIONS.lines().count() + 3, col + 4);
    error_rows(&[
        (
            "closed part from a literal",
            row("let x: i64?? = snd(kp(5))"),
            vec![(Code::Mismatch, at(16))],
        ),
        (
            "open part",
            row("let y: i64?? = snd(kv(5))"),
            vec![(Code::Mismatch, at(16))],
        ),
        (
            "closed part from a local",
            row("let z: i64?? = snd(kp(k))"),
            vec![(Code::Mismatch, at(16))],
        ),
    ]);
}

#[test]
fn closed_call_with_an_open_result_should_unify_before_it_wraps() {
    // GIVEN a generic call under a required nested optional, whose arguments decide its type
    //       parameter as an optional with an open payload
    // WHEN it is checked
    // THEN its result unifies with the required type: the call takes that type and no `Wrap`
    for (line, call) in [
        ("let x: i64?? = id(None)", "(let x#0 (call id<i64??> None))"),
        (
            "let x: i64??? = id(None)",
            "(let x#0 (call id<i64???> None))",
        ),
        (
            "let x: i64?? = pair(None, None)",
            "(let x#0 (call pair<i64??> None None))",
        ),
    ] {
        let src = format!(
            "fn id<T>(x: T) -> T {{ x }}\nfn pair<T>(a: T, _b: T) -> T {{ a }}\nfn main() {{\n    {line}\n    print(x == None)\n}}\n"
        );
        let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found = errors(&src, &ds);
        assert!(found.is_empty(), "{line}: {found:?}");
        let printed = program.expect("no errors").to_string();
        assert!(printed.contains(call), "{line}: {call} in {printed}");
    }
}

/// The helpers and locals of the rows of "Unify before wrap" at each conversion point: `none`,
/// whose `T` no argument decides, and `ns`, which has a bound on it.
const UNDECIDED: &str = "\
fn none<T>() -> T? { None }\n\
fn id<T>(x: T) -> T { x }\n\
fn second<T>(_a: T, b: T) -> T { b }\n\
fn pick<T>(a: T, _b: T) -> T { a }\n\
fn opt<T>(x: T) -> T? { Some(x) }\n\
fn h<T>(a: T, _b: T?) -> T { a }\n\
fn empty<T>() -> [T] { [] }\n\
interface Seen {\n\
    fn seen(self) -> i64\n\
}\n\
struct Eye: Seen {\n\
    v: i64\n\
    fn seen(self) -> i64 { self.v }\n\
}\n\
fn ns<T: Seen>() -> T? { None }\n\
fn idb<T: Seen>(x: T) -> T { x }\n\
fn main() {\n\
    let o1: i64? = Some(1)\n\
    let o2: i64?? = Some(Some(2))\n\
    let n2: i64?? = None\n\
    let e2: Eye?? = Some(Some(Eye(v: 1)))\n\
    let c = [1].len() == 2\n\
    let k = [1].len() == 1\n";

/// The red rows of `rows`. Each body goes in `main`, after the locals of `UNDECIDED`. It checks
/// with the error codes of its row. With no error, its `tir` holds the text of its row.
fn undecided_rows(rows: &[(&str, Result<&str, &[Code]>)]) -> Vec<String> {
    (rows.iter())
        .filter_map(|&(body, wanted)| {
            let src = format!("{UNDECIDED}    {body}\n}}\n");
            let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
            let codes: Vec<Code> = errors(&src, &ds).into_iter().map(|(c, _)| c).collect();
            match wanted {
                Err(want) => {
                    (codes != want).then(|| format!("`{body}`: {codes:?}, wanted {want:?}"))
                }
                Ok(_) if !codes.is_empty() => Some(format!("`{body}`: {codes:?}, wanted no error")),
                Ok(text) => {
                    let printed = program.expect("no errors").to_string();
                    (!printed.contains(text)).then(|| format!("`{body}`: no `{text}` in {printed}"))
                }
            }
        })
        .collect()
}

#[test]
fn an_open_call_under_a_nested_optional_should_unify_before_it_wraps() {
    // GIVEN a generic call whose arguments do not decide its type parameter, as `none()`
    // WHEN it converts to a nested optional, under a required type or in a join, in each order
    // THEN its type parameter takes the payload of the target, and the result takes no `Wrap`
    // AND so the value is the outer `None`, as `None` is (S21 rows 11 to 16)
    // AND a bound that the unification breaks makes the result wrap
    let red = undecided_rows(&[
        ("let x: i64?? = none()", Ok("(call none<i64?>)")),
        (
            "let x = if c { o2 } else { none() }",
            Ok("(call none<i64?>)"),
        ),
        (
            "let x = if k { none() } else { o2 }",
            Ok("(call none<i64?>)"),
        ),
        (
            "let x: i64?? = if c { o2 } else { none() }",
            Ok("(call none<i64?>)"),
        ),
        (
            "let x: i64?? = if k { none() } else { o2 }",
            Ok("(call none<i64?>)"),
        ),
        ("let x = second(o2, none())", Ok("(call none<i64?>)")),
        ("let x = pick(none(), o2)", Ok("(call none<i64?>)")),
        (
            "let x: i64?? = id(id(none()))",
            Ok("(call id<i64??> (call id<i64??> (call none<i64?>)))"),
        ),
        (
            "let x: i64?? = id(none())",
            Ok("(call id<i64??> (call none<i64?>))"),
        ),
        ("let x: i64??? = none()", Ok("(call none<i64??>)")),
        (
            "let x: i64?? = if c { None } else { none() }",
            Ok("(call none<i64?>)"),
        ),
        (
            "let x: i64?? = if k { none() } else { None }",
            Ok("(call none<i64?>)"),
        ),
        (
            "let x = if c { e2 } else { ns() }",
            Ok("(wrap (call ns<Eye>))"),
        ),
        (
            "let x = if k { ns() } else { e2 }",
            Ok("(wrap (call ns<Eye>))"),
        ),
        ("let x = second(e2, ns())", Ok("(wrap (call ns<Eye>))")),
    ]);
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

#[test]
fn a_decided_or_bounded_call_under_a_nested_optional_should_keep_its_wrap() {
    // GIVEN a generic call whose arguments decide its type parameter, or whose bound the
    //       unification with the target breaks
    // WHEN it converts to a nested optional
    // THEN its result wraps as on `main`, and a call that no type makes valid stays an error
    let mismatch: &[Code] = &[Code::Mismatch];
    let bound: &[Code] = &[Code::NotConform];
    let red = undecided_rows(&[
        (
            "let x = if c { o2 } else { pick(None, o1) }",
            Ok("(wrap (call pick<i64?>"),
        ),
        (
            "let x = if k { pick(None, o1) } else { o2 }",
            Ok("(wrap (call pick<i64?>"),
        ),
        (
            "let x = if c { o2 } else { pick(none(), o1) }",
            Ok("(wrap (call pick<i64?>"),
        ),
        ("let x: i64?? = Some(none())", Ok("(wrap (call none<i64>))")),
        (
            "let x: i64?? = opt(none())",
            Ok("(call opt<i64?> (call none<i64>))"),
        ),
        (
            "let x = n2 ?? none()\n    let y: i64? = x",
            Ok("(call none<i64>)"),
        ),
        ("let x: Eye?? = ns()", Ok("(wrap (call ns<Eye>))")),
        ("let x: i64?? = h(1, Some(2))", Err(mismatch)),
        ("let x: u8?? = id(1)", Err(mismatch)),
        ("let x: [i64?]?? = empty()", Err(mismatch)),
        ("let x: Eye?? = idb(none())", Err(bound)),
        ("let x: Eye??? = ns()", Err(bound)),
    ]);
    assert!(
        red.is_empty(),
        "{} red rows:\n{}",
        red.len(),
        red.join("\n")
    );
}

/// A held argument whose type no join gives stays held to the end of the function, as in
/// `let a = [put(true)]` (E0050). A later join looks only at the arguments held inside it. So the
/// types that the checker resolves grow in step with the number of such statements. A join that
/// walks the whole list resolves each earlier argument again: n^2. The row with `[1, 2]` gives a
/// join that holds nothing after each held argument.
#[test]
fn held_arguments_with_no_type_should_keep_the_check_linear() {
    const SOURCE: &str = "interface Source {\n    type Item\n    fn first(self) -> Item\n}\n\
        struct Pair: Source, Eq {\n    type Item = bool\n    v: bool\n    fn first(self) -> bool { self.v }\n}\n\
        fn put<S: Source>(v: S.Item) -> S? { None }\n";
    for line in [
        "let a{i} = [put(true)]",
        "let a{i} = [put(true)]; let b{i} = [1, 2]",
    ] {
        let visits = |n: usize| {
            let lines: Vec<String> = (0..n)
                .map(|i| line.replace("{i}", &i.to_string()))
                .collect();
            let src = format!("{SOURCE}fn main() {{\n    {}\n}}", lines.join("\n    "));
            infer::VISITS.set(0);
            drop(diags(&src));
            infer::VISITS.get()
        };
        assert_near_linear_for(
            &format!("`{line}`: "),
            visits(200),
            visits(400),
            visits(600),
        );
    }
}

/// A side of `==` or a default of `??` that needs its sibling's type is checked one time: a call in
/// it that cannot infer alone stays open for the join of the operator. So the expressions checked
/// grow in step with the depth. A side that each level checks two times would double them at each
/// level. The first sizes fail fast on a count that doubles; the parser takes nesting up to 256,
/// and a level of `(o ?? first(b.make(...))) == o` is six.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of rows, each a shape of side"
)]
fn a_side_checked_again_should_keep_the_checks_linear_in_depth() {
    const SOURCE: &str = "interface Source {\n    type Item\n    fn first(self) -> Item\n}\n\
        struct Pair: Source, Eq {\n    type Item = bool\n    v: bool\n    fn first(self) -> bool { self.v }\n}\n\
        fn put<S: Source>(v: S.Item) -> S? { None }\nfn zu<T>() -> u8 { 1 }\nfn zb<T>() -> bool { true }\n\
        fn put2<S: Source>(a: bool, v: S.Item) -> S? { None }\n\
        fn putb<S: Source>(v: S.Item, a: bool) -> S? { None }\n\
        struct B {\n    v: bool\n    fn make<T>(self, c: bool) -> [T] { [] }\n    fn none<T>(self) -> [T] { [] }\n    fn opt<T>(self, c: bool) -> T? { None }\n}\n\
        fn first<T>(xs: [T]) -> T? { None }\nfn first2<T>(xs: [T], c: bool) -> T? { None }\n\
        fn zb1<T>(a: bool) -> bool { a }\nfn make<T>(a: bool) -> [T] { [] }\n\
        fn mk2<T>(b: bool) -> T? { None }\nfn mk<T, U>(b: U) -> T? { None }\nfn id<T>(x: T) -> T { x }\n";
    let nest = |depth: usize, inner: &str, wrap: &dyn Fn(&str) -> String| {
        (0..depth).fold(inner.to_owned(), |side, _| wrap(&side))
    };
    let rows: [(&str, &dyn Fn(usize) -> String); 20] = [
        ("`put(...) == ob`", &|d| {
            nest(d, "true", &|s| format!("put({s}) == ob"))
        }),
        ("`put2(... == ob, true) == ob`", &|d| {
            let side = nest(d, "put2(true, true)", &|s| format!("put2({s} == ob, true)"));
            format!("{side} == ob")
        }),
        ("`putb(true, ... == ob) == ob`", &|d| {
            let side = nest(d, "putb(true, true)", &|s| format!("putb(true, {s} == ob)"));
            format!("{side} == ob")
        }),
        ("`(ob ?? put2(... == ob, true)) == ob`", &|d| {
            let side = nest(d, "put2(true, true)", &|s| {
                format!("put2((ob ?? {s}) == ob, true)")
            });
            format!("(ob ?? {side}) == ob")
        }),
        ("`(zb() == true) == true`", &|d| {
            nest(d, "zb()", &|s| format!("({s}) == true"))
        }),
        ("`o ?? (... ?? zu())`", &|d| {
            nest(d, "zu()", &|s| format!("o ?? ({s})"))
        }),
        ("`o ?? (... zb() == true)`", &|d| {
            nest(d, "zb()", &|s| format!("(o ?? {s}) == true"))
        }),
        ("a string join under `u8`", &|d| {
            nest(d, "\"z\"", &|s| format!("\"a\" + ({s})"))
        }),
        // A call that cannot infer alone stays open for the join of the operator around it.
        ("`first2(b.none(), ... == o) == o`", &|d| {
            nest(d, "true", &|s| {
                format!("first2(B(v: true).none(), {s}) == o")
            })
        }),
        ("`(o ?? first2(b.none(), ...)) == o`", &|d| {
            nest(d, "true", &|s| {
                format!("(o ?? first2(B(v: true).none(), {s})) == o")
            })
        }),
        ("`zb1(... == true) == true`", &|d| {
            nest(d, "true", &|s| format!("zb1({s}) == true"))
        }),
        ("`first(b.make(...)) == o`", &|d| {
            nest(d, "true", &|s| format!("first(B(v: true).make({s})) == o"))
        }),
        ("`(o ?? first(b.make(...))) == o`", &|d| {
            nest(d, "true", &|s| {
                format!("(o ?? first(B(v: true).make({s}))) == o")
            })
        }),
        ("`id(first(b.make(...))) == o`", &|d| {
            nest(d, "true", &|s| {
                format!("id(first(B(v: true).make({s}))) == o")
            })
        }),
        ("`id(b.opt(...)) == o`", &|d| {
            nest(d, "true", &|s| format!("id(B(v: true).opt({s})) == o"))
        }),
        ("`first(make(...)) == o`", &|d| {
            nest(d, "true", &|s| format!("first(make({s})) == o"))
        }),
        ("`mk2(...) == o`", &|d| {
            nest(d, "true", &|s| format!("mk2({s}) == o"))
        }),
        ("`mk(...) == o`", &|d| {
            nest(d, "true", &|s| format!("mk({s}) == o"))
        }),
        ("`mk([..., o]) == o`", &|d| {
            let side = nest(d, "mk(true)", &|s| format!("mk([{s}, o])"));
            format!("{side} == o")
        }),
        ("`o ?? mk(o ?? ...)`", &|d| {
            nest(d, "mk(true)", &|s| format!("o ?? mk({s})"))
        }),
    ];
    for (row, side) in rows {
        let checks = |depth: usize| {
            let src = format!(
                "{SOURCE}fn main() {{\n    let ob: Pair? = None\n    let o: u8? = None\n    let a: u8 = {}\n}}",
                side(depth)
            );
            EXPR_CHECKS.set(0);
            drop(diags(&src));
            EXPR_CHECKS.get()
        };
        assert_near_linear_for(&format!("{row}: "), checks(2), checks(4), checks(6));
        assert_near_linear_for(&format!("{row}: "), checks(14), checks(28), checks(42));
    }
}

/// Deeply nested generic calls check on a small stack without stack overflow.
#[test]
fn deep_nested_calls_should_check_on_a_small_stack() {
    const STACK: usize = 256 * 1024;
    let body = (0..42).fold("true".to_owned(), |side, _| {
        format!("id(first(B(v: true).make({side}))) == o")
    });
    let src = format!(
        "struct B {{\n    v: bool\n    fn make<T>(self, c: bool) -> [T] {{ [] }}\n}}\n\
         fn first<T>(xs: [T]) -> T? {{ None }}\n\
         fn id<T>(x: T) -> T {{ x }}\n\
         fn main() {{\n    let o: u8? = None\n    let a: u8 = {body}\n}}"
    );
    let ast = parse_ok(&src);
    let ds = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let prelude = prelude_program("");
            check(&ast, &prelude, &src, &[]).1
        })
        .expect("the thread should start")
        .join()
        .expect("the checker should not panic");
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| !is_judged(d))
        .map(Diagnostic::code)
        .collect();
    assert_eq!(
        errors,
        vec![Code::Mismatch],
        "expected only E0001 on `let a: u8 = ... == o`, got {ds:?}"
    );
}

/// The header of `a_call_inside_a_member_call_should_take_its_type_from_the_join`.
const MEMBER_CALLS: &str = "fn id<T>(x: T) -> T { x }\nfn first<T>(xs: [T]) -> T? { None }\n\
    fn pick<T>(a: T, b: T) -> T { a }\nfn make<T>(c: bool) -> [T] { [] }\n\
    struct B {\n    v: i64\n    fn make<T>(self, c: bool) -> [T] { [] }\n\
    fn opt<T>(self, c: bool) -> T? { None }\n    fn get<T>(self) -> T? { None }\n}\n\
    struct W {\n    b: B\n}\nfn main() {\n    let b = B(v: 1)\n    let w = W(b: b)\n\
    let o: u8? = None\n    let c = b.v == 1\n";

/// GIVEN a generic call whose argument is a call, a method call or an array literal, or a block
///   whose value is one
/// AND that argument leaves a type parameter open
/// AND the call is a side of `==`, `!=` or `??`, an element or a branch beside `o: u8?`
/// WHEN each is checked
/// THEN the other side gives the open parameter its type at each depth, as on `main`
/// AND the call with no context still reports E0050, at `id` as with a function `make`
#[test]
fn a_call_inside_a_member_call_should_take_its_type_from_the_join() {
    for value in [
        "id(first(b.make(true))) == o",
        "o == id(first(b.make(true)))",
        "id(first(b.make(true))) != o",
        "id(id(first(b.make(true)))) == o",
        "(o ?? id(first(b.make(true)))) == o",
        "o ?? id(first(b.make(true)))",
        "id(b.opt(true)) == o",
        "pick(b.get(), b.get()) == o",
        "pick(b.opt(true), b.opt(true)) == o",
        "o == pick(b.opt(true), b.opt(true))",
        "pick(b.opt(true), b.opt(true)) != o",
        "o ?? pick(b.opt(true), b.opt(true))",
        "Some(pick(b.opt(true), b.opt(true))) == Some(o)",
        "pick(first(b.make(true)), None) == o",
        "[id(first(b.make(true))), o]",
        "if c { id(first(b.make(true))) } else { o }",
        "if c { pick(b.opt(true), b.opt(true)) } else { o }",
        "[id(first(b.make(true)))] == [o]",
        "id(first(b.make(true))) == Some(3)",
        "[pick(b.opt(true), b.opt(true)), o]",
        "pick(b.make(true), b.make(true)) == [o]",
        "id(first(make(true))) == o",
        "id({ b.opt(true) }) == o",
        "id({ let r = w; r.b.opt(true) }) == o",
        "id(first({ let r = w; r.b.make(true) })) == o",
        "o ?? id({ let r = w; r.b.opt(c) })",
        "pick(b.opt(true), { b.opt(true) }) == o",
        "id({ id(b.opt(true)) }) == o",
        "[id({ b.opt(true) }), o]",
    ] {
        let src = format!("{MEMBER_CALLS}    let _x = {value}\n    print(c)\n    print(w.b.v)\n}}");
        clean_row(value, &src);
    }
    let src = format!(
        "{MEMBER_CALLS}    let x = id(first(b.make(true)))\n    print(x)\n    print(w.b.v)\n}}"
    );
    // As with the function `make`, the open parameter is reported at the outer call.
    codes(&src, &[(Code::CannotInfer, (19, 13))]);
}

/// The header of `a_method_that_two_interfaces_answer_should_take_its_type_from_the_other_side`.
const TWO_NAMES: &str = "interface Label {\n    fn name(self) -> string\n}\n\
    interface Code {\n    fn name(self) -> i64\n}\nstruct S {\n}\n\
    extend S: Label {\n    fn name(self) -> string { \"a\" }\n}\n\
    extend S: Code {\n    fn name(self) -> i64 { 7 }\n}\n\
    fn id<T>(x: T) -> T { x }\nfn pick<T>(a: T, b: T) -> T { a }\n\
    fn main() {\n    let s = S()\n    let o: string? = None\n    let t = \"a\"\n";

/// GIVEN a method call `s.name()` that two interfaces answer, one with a `string` and one with
///   an `i64`
/// AND it is the argument of a generic call, at each depth and in a block
/// AND the call is a side of `==`, `!=` or `??` beside a closed `string`
/// WHEN each is checked
/// THEN the other side gives the call its type, which picks the method, as on `main`
/// AND beside a `bool`, no method answers, and E0156 names the two interfaces, as on `main`
#[test]
fn a_method_that_two_interfaces_answer_should_take_its_type_from_the_other_side() {
    for value in [
        "id(s.name()) == \"a\"",
        "\"a\" == id(s.name())",
        "id(s.name()) != t",
        "o ?? id(s.name())",
        "id(id(s.name())) == t",
        "t == id(id(s.name()))",
        "id({ s.name() }) == t",
        "(o ?? id(s.name())) == t",
        "pick(s.name(), t)",
    ] {
        let src = format!("{TWO_NAMES}    let _x = {value}\n    print(o == t)\n}}");
        clean_row(value, &src);
    }
    let src = format!("{TWO_NAMES}    let _x = id(s.name()) == true\n    print(o == t)\n}}");
    codes(&src, &[(Code::Ambiguous, (21, 19))]);
}

/// GIVEN a generic call `h52` whose first argument is at a place of two type parameters
///   (`G2<T, U>`)
/// AND that argument holds an `if` of written types, through `dbg`
/// AND the call is the left side of `?? true`, a member
/// WHEN each is checked
/// THEN the argument keeps its own check, and the call is clean, as on `main`
#[test]
fn an_argument_at_a_place_of_two_parameters_should_keep_its_own_check() {
    const HEADER: &str = "struct G0<T> {\n    g45: T\n}\nenum G2<T, U> {\n    V48(U)\n\
        V49(G2<T, U>, T?, [U])\n}\n\
        fn h52<T, U>(v53: G2<T, U>, v54: T, v55: G0<char>) -> T { v54 }\n\
        fn main() {\n    let c = true\n    let v: i64 = 3\n";
    for value in [
        "h52(dbg(if c { G2<bool?, i64>.V48(v) } else { G2<bool?, i64>.V48(v) }), None, \
         G0(g45: ' ')) ?? true",
        "h52(dbg((if c { G2<bool?, i64>.V48(v) } else { None }) ?? G2<bool?, i64>.V48(v)), \
         if c { false } else { None }, G0(g45: ' ')) ?? true",
    ] {
        let src = format!("{HEADER}    let _x = {value}\n    print(c)\n}}");
        clean_row(value, &src);
    }
}

/// GIVEN `n` lines `let _ = [id(mk2())]`: each is a call that waits with a parameter left open
/// AND `n` valid lines `let _ = [id(mko()), o]`, then `n` lines `let _ = [None]`
/// AND one more line that reports, for `n` = 50, 100 and 150
/// WHEN each is checked
/// THEN the waiting parameters that `open_waits` reads grow in step with `n`: a value reads only
///   the calls inside it
#[test]
fn open_waits_should_read_each_waiting_call_once() {
    const HEADER: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        fn mk2<X>() -> Two<X, bool> { panic(\"no\") }\nfn mko<X>() -> X? { None }\n\
        fn id<V>(v: V) -> V { v }\nfn main() {\n    let o: u8? = None\n    print(o == None)\n";
    let reports = |n: usize| -> String {
        (0..n).fold(String::new(), |text, _| text + "    let _ = [id(mk2())]\n")
    };
    let settled = |n: usize| -> String {
        let valid = (0..n).fold(String::new(), |text, _| {
            text + "    let _ = [id(mko()), o]\n"
        });
        let open = (0..n).fold(String::new(), |text, _| text + "    let _ = [None]\n");
        // One call that reports, so that each count reads it.
        valid + &open + "    let _ = [id(mk2())]\n"
    };
    let rows: [(&str, &dyn Fn(usize) -> String); 2] =
        [("reports", &reports), ("settled, then `[None]`", &settled)];
    for (row, lines) in rows {
        let read = |n: usize| {
            let src = format!("{HEADER}{}}}", lines(n));
            join::WAITS_READ.set(0);
            drop(diags(&src));
            join::WAITS_READ.get()
        };
        assert_near_linear_for(&format!("{row}: "), read(50), read(100), read(150));
    }
}

/// GIVEN `==` and `!=` with a `unit` on one side and an open optional on the other
/// WHEN each is checked
/// THEN each checks clean, as `main` does: the open side takes `unit?`, which a `unit` converts
///   to (#724)
#[test]
fn equal_should_take_a_unit_beside_an_open_side() {
    type_rows(&[
        ("let x = first([]) == u()", "bool"),
        ("let x = none() == u()", "bool"),
        ("let x = u() != none()", "bool"),
        ("let x = id(none()) == u()", "bool"),
        ("let x = id({ Sw().nothing() }) == u()", "bool"),
        ("let x = pick(none(), none()) == u()", "bool"),
    ]);
}

/// GIVEN a generic method call that waits for its type, as an argument of a generic call under a
///   required type
/// AND the same call in a block, with or without a statement before it
/// AND the same call with written type arguments and no required type
/// WHEN it is checked
/// THEN it checks clean, as the same form with a function does: the method call is a member of
///   the call's join
#[test]
fn generic_method_argument_should_take_its_type_from_the_other_arguments() {
    type_rows(&[
        ("let x: i64? = pick(Sw().wrap(None), 1)", "i64?"),
        ("let x: i64? = pick(1, Sw().wrap(None))", "i64?"),
        ("let x: i64? = pick(1, osw()?.wrap(None))", "i64?"),
        ("let x: i64? = pick(1, Sw().nothing())", "i64?"),
        ("let x: i64? = pick(1, { Sw().nothing() })", "i64?"),
        (
            "let x: i64? = pick(1, { let _y = 2; Sw().nothing() })",
            "i64?",
        ),
        (
            "let x: i64? = pick(1, { let _y = 2; osw()?.nothing() })",
            "i64?",
        ),
        // A method call with no argument and written type arguments is a member too.
        ("let x = pick(Sw().nothing<i64>(), 1)", "i64?"),
        ("let x = pick(1, Sw().nothing<i64>())", "i64?"),
        ("let x = Sw().wrap2(Sw().nothing<i64>(), 1)", "i64?"),
        ("let x = pick(osw()?.nothing<i64>(), 1)", "i64?"),
        (
            "let x = pick({ let _k = 1; Sw().nothing<i64>() }, 1)",
            "i64?",
        ),
        ("let x = id(pick(Sw().nothing<i64>(), 1))", "i64?"),
        ("let s = Sw()\nlet x = pick(s.nothing<i64>(), 1)", "i64?"),
    ]);
}

/// GIVEN a value under `-` whose block has a mistake in a statement
/// AND a member of a join whose block ends in an `if` chain with a mistake
/// WHEN it is checked
/// THEN only the mistake is reported, as `main` does: no E0032 of a type against itself, no
///   E0043 of the statement before the tail
///
/// The array-element row is a neighbour: it passed before the fix.
#[test]
fn failed_operand_should_report_only_its_own_error() {
    let tail =
        "    print(1)\n    if c { (if c { a } else { a }) } else if c { a } else { missing }\n}";
    let joins = [
        format!("let x: u8 = o ?? {{\n{tail}"),
        format!("let x: u8 = id({{\n{tail})"),
        format!("let x = pick(a, {{\n{tail})"),
        format!("let x = [{{\n{tail}][0]"),
        format!("let x = a == {{\n{tail}"),
    ];
    let mut rows: Vec<(&str, &[Wanted])> = vec![
        (
            "let x: i64 = -{\n    missing\n    2\n}",
            &[(Code::BindingNotFound, (2, 5))],
        ),
        (
            "let x: i64? = -(if c { 8 } else {\n    missing()\n    2\n})",
            &[(Code::FunctionNotFound, (2, 5))],
        ),
        (
            "let x: u8 = -{\n    missing\n    2\n}",
            &[(Code::NegatedU8, (1, 13)), (Code::BindingNotFound, (2, 5))],
        ),
    ];
    for join in &joins {
        rows.push((join, &[(Code::BindingNotFound, (3, 61))]));
    }
    body_rows(&rows);
}

/// The (line, column) of the first `needle` in `body`, both from 1.
fn in_body(body: &str, needle: &str) -> (usize, usize) {
    let at = body.find(needle).expect("the body should hold the needle");
    let line = body[..at].matches('\n').count();
    (
        line + 1,
        at - body[..at].rfind('\n').map_or(0, |i| i + 1) + 1,
    )
}

/// GIVEN a join with no required type
/// AND a member that states a type, and a member that is a `Some` that failed
/// WHEN its value meets `??`
/// THEN only the mistake in the `Some` is reported: the join is optional, so no E0048
///
/// The last rows hold what the fix must keep. A typed join still reports a later misuse. A join
/// of literals, a `loop` and a call were quiet already. A `Some` that holds makes a join that
/// holds.
#[test]
fn failed_some_in_a_join_should_make_the_join_optional() {
    let missing = |body: &str| [(Code::BindingNotFound, in_body(body, "missing"))];
    let only_missing = [
        "let a = if c { \"s\" } else { Some(missing) }\nprint(a ?? \"u\")",
        "let a = if c { \"s\" } else if c { Some(missing) } else { \"t\" }\nprint(a ?? \"u\")",
        "let a = match 1 { 0 => \"s\"; _ => Some(missing) }\nprint(a ?? \"u\")",
        "let a = [\"s\", Some(missing)]\nprint(a[0] ?? \"u\")",
        "print((if c { \"s\" } else { Some(missing) }) ?? \"u\")",
        "let a = if c { 1.5 } else { Some(missing) }\nprint(a ?? 2.0)",
        "let a = if c { \"s\" } else { Some(Some(missing)) }\nprint(a ?? \"u\")",
        "let a = if c { e } else { Some(missing) }\nprint((a ?? e).seen())",
        // The guards: quiet before the fix.
        "let a = if c { 1 } else { Some(missing) }\nprint(a ?? 0)",
        "let a = loop { if c { break \"s\" }; break Some(missing) }\nprint(a ?? \"u\")",
        "let a = pick(\"s\", Some(missing))\nprint(a ?? \"u\")",
    ];
    let mut rows: Vec<(&str, Vec<Wanted>)> = (only_missing.iter())
        .map(|body| (*body, missing(body).to_vec()))
        .collect();
    let misuse = "let a = if c { \"s\" } else { missing }\nprint(a + 1)";
    rows.push((
        misuse,
        vec![
            (Code::BindingNotFound, in_body(misuse, "missing")),
            (Code::Mismatch, in_body(misuse, "1)")),
        ],
    ));
    rows.push((
        "let a = if c { \"s\" } else { Some(\"t\") }\nprint(a ?? \"u\")",
        vec![],
    ));
    let rows: Vec<ErrorRow<'_>> = (rows.iter())
        .map(|(body, wanted)| {
            let wanted = (wanted.iter())
                .map(|&(code, at)| (code, in_program(at)))
                .collect();
            (*body, program(body), wanted)
        })
        .collect();
    error_rows(&rows);
}

/// GIVEN the fuzz form: an array of two values of one interface and a `Some` of a struct that is
/// defined twice
/// WHEN its element meets `??`
/// THEN only the E0034 of the second definition is reported
#[test]
fn failed_some_of_a_struct_defined_twice_should_make_the_array_optional() {
    let body = "let a = [e, Eye(v: 17), Some(Lid(v: 18))]\nprint((a[2] ?? e).seen())";
    let src = program(body).replacen(
        "fn main()",
        "struct Lid: Seen {\n    v: i64\n    fn seen(self) -> i64 { self.v }\n}\nfn main()",
        1,
    );
    // The second definition is the one that E0034 names.
    let line = src[..src
        .rfind("struct Lid")
        .expect("the program should define `Lid`")]
        .matches('\n')
        .count()
        + 1;
    error_rows(&[("array of Lid", src, vec![(Code::DefinedTwice, (line, 8))])]);
}

/// The functions of `array_of_ifs_at_a_place_of_two_parameters_should_join_beside_none`.
const PLACE_FUNCTIONS: &str = "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn fk<T, U>(x: [Two<T, U>], y: T, z: U) -> T { y }\n";

#[test]
fn array_of_ifs_at_a_place_of_two_parameters_should_join_beside_none() {
    // GIVEN a call whose first argument is an array of an `if`, at a place of two type
    //       parameters
    // AND a `None` and a literal as the two other arguments
    // WHEN it is checked
    // THEN it checks clean, joining the `if` with the `None` beside it
    let row = |line: &str| {
        format!("{PLACE_FUNCTIONS}fn main() {{\n    let c = [1].len() == 1\n    {line}\n}}\n")
    };
    clean(&row(
        "let x = fk([if c { Two(a: 1, b: 1) } else { Two(a: 2, b: 2) }], None, 1)",
    ));
}

/// The functions of `literal_beside_a_known_argument_should_take_its_type_through_a_variant`.
const VARIANT_FUNCTIONS: &str =
    "enum Pr<A, B> {\n    P(a: A, b: B)\n}\nfn hh<T, V>(a: T, b: [Pr<T, V>]) -> T { a }\n";

#[test]
fn literal_beside_a_known_argument_should_take_its_type_through_a_variant() {
    // GIVEN `hh(a: T, b: [Pr<T, V>])` called with a `u8` and an array of two variants, each with
    //       a literal at `T`, the second with a `None` at `V`
    // WHEN it is checked
    // THEN each type argument is closed, and `T` is the `u8` of the first argument
    let src = format!(
        "{VARIANT_FUNCTIONS}fn main() {{\n    let a: u8 = 3\n    let x = hh(a, [Pr.P(a: 1, b: 2), Pr.P(a: 1, b: None)])\n    print(x)\n}}\n"
    );
    assert_eq!(join_type(&src), "u8");
}

#[test]
fn array_with_an_optional_at_each_depth_should_merge_the_optionals() {
    // GIVEN an array of a `[None]` and a `Some` of a nested array of `u8` and `u8?`
    // WHEN it is checked
    // THEN each element takes the `?` of the other at its depth
    type_rows(&[("let x = [[None], Some([[a, m]])]", "[[[u8?]?]?]")]);
}

#[test]
fn call_result_beside_a_literal_should_not_take_an_optional_inside_its_array() {
    // GIVEN an `if` whose branch is the result of a call, `[[u8?]]`, beside a literal that has
    //       an optional at another depth, `[[u8]?]`
    // WHEN it is checked
    // THEN it reports one E0032: the result of a call takes no `?` inside its array
    let body = "let x = if c { id([[o]]) } else { [Some([b])] }";
    one_conflict_rows(&[(
        body,
        in_body(body, "if"),
        &[in_body(body, "id("), in_body(body, "b])")],
    )]);
}

#[test]
fn compound_assignment_should_report_the_value_not_the_place() {
    // GIVEN `x += v` where `v` is an optional or a `None`, and `x` is a number
    // WHEN it is checked
    // THEN the one E0032 is at `v`: the place `x` converts to nothing
    body_rows(&[
        (
            "let mut x: i64 = 1\nx += Some(1)",
            &[(Code::Mismatch, (2, 6))],
        ),
        ("let mut x = 1\nx += none()", &[(Code::Mismatch, (2, 6))]),
    ]);
}

#[test]
fn if_let_with_no_else_should_add_no_label_for_its_made_arm() {
    // GIVEN an array whose element is an array with an `if let` of an enum with no `else`, beside
    //       `[1]`
    // WHEN it is checked
    // THEN the E0032 names the `if let` once, not its block: the made arm has no value position
    let body =
        "let tn: Tree<u8> = Tree.Node(v: a)\nlet x = [[if let Tree.Node(w) = tn { u() }], [1]]";
    one_conflict_rows(&[(
        body,
        in_body(body, "[[if"),
        &[in_body(body, "if let"), in_body(body, "1]]")],
    )]);
}

#[test]
fn members_that_wrap_nothing_should_keep_a_block_and_a_break_with_no_value() {
    // GIVEN `pick` of two blocks with no value, and of two loops with a bare `break`
    // WHEN it is checked
    // THEN no `unit` value is added to a block or to a `break`: no conversion changed it
    let src =
        program("let x = pick({ }, { let q = 1 })\nlet y = pick(loop { break }, loop { break })");
    let (program, ds) = checked_with(PRELUDE_SOURCE, &src);
    let found = errors(&src, &ds);
    assert!(found.is_empty(), "{found:?}");
    let printed = program.expect("no errors").to_string();
    for part in [
        "(call pick<unit> (block) (block (let q#",
        "(call pick<unit> (loop (block (break))) (loop (block (break))))",
    ] {
        assert!(printed.contains(part), "{part} in {printed}");
    }
}

/// The value positions that the joins visit and settle when `main` is `let x<hint> = chain`, where
/// `chain` is `left ?? (left ?? (... ?? end))` with `n` copies of `left`.
fn coalesce_chain_steps(hint: &str, left: &str, end: &str, n: usize) -> usize {
    let chain = (0..n).fold(end.to_owned(), |rest, _| format!("{left} ?? ({rest})"));
    let src = program(&format!("let x{hint} = {chain}"));
    VALUE_STEPS.set(0);
    SETTLED.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert!(errors(&src, &ds).is_empty(), "{n} sides");
    VALUE_STEPS.get() + SETTLED.get()
}

#[test]
fn coalesce_chain_should_cost_linear_value_steps() {
    // GIVEN a chain of 40, 80 and 120 sides of `??`, where each side is a `Some` of a literal
    // AND the chain has no type to meet
    // AND the same chain of an optional local under a written `u8?`
    // WHEN each is checked
    // THEN the steps grow linearly: a `??` whose join settled its sides is not walked again
    for (row, hint, left, end) in [
        ("literals", "", "Some(1)", "2"),
        ("locals under a type", ": u8?", "m", "None"),
    ] {
        let steps = [40, 80, 120].map(|n| coalesce_chain_steps(hint, left, end, n));
        assert_near_linear_for(&format!("{row}: "), steps[0], steps[1], steps[2]);
    }
}

#[test]
fn unit_leaves_of_a_failed_join_should_each_get_their_report() {
    // GIVEN joins with a failed `unit` call, a failed untyped member or an `if` that mixes
    //       `unit` leaves with other leaves
    // WHEN each is checked
    // THEN a `unit` leaf has its own E0043, and a failed untyped member has none
    body_rows(&[
        // The failed call is a `unit` leaf under the required `i64`, and in an array.
        (
            "let x: i64 = if c { u(1) } else { 1 }",
            &[(Code::ArgumentCount, (1, 21)), (Code::NoValue, (1, 21))],
        ),
        (
            "let x = [u(1), 1]",
            &[(Code::ArgumentCount, (1, 10)), (Code::NoValue, (1, 10))],
        ),
        // The untyped member `nope` is no `unit`: it gets no E0043.
        (
            "let x = [u(), 1, nope]",
            &[(Code::NoValue, (1, 10)), (Code::BindingNotFound, (1, 18))],
        ),
        // The inner `if` has a `unit` leaf and a leaf with a value, so each `u()` is reported.
        (
            "let x = [if c { if d { u() } else { 1 } } else { u() }, \"s\"]",
            &[(Code::NoValue, (1, 24)), (Code::NoValue, (1, 50))],
        ),
    ]);
}

#[test]
fn failed_part_of_an_optional_argument_should_offer_no_conversion() {
    // GIVEN `g(Some(n), 1)` with `n: i64`, under the required `f64`
    // WHEN it is checked
    // THEN the one E0032 has no fix: `Some(f64(n))` would not make the call valid
    assert_eq!(fixes_of("let x: f64 = g(Some(n), 1)").len(), 0);
}

/// Annotated `let` forms whose initializers join `A` and `B` (`Filler`) for
/// `annotated_let_join_conflict_should_offer_no_declare_fix`.
const ANNOTATED_LET_JOIN_ROWS: &[(&str, &str)] = &[
    (
        "if, failed annotation (A, B)",
        "let f: any Niller = if c { A() } else { B() }",
    ),
    (
        "if, failed annotation (B, A)",
        "let f: any Niller = if c { B() } else { A() }",
    ),
    (
        "if let, failed annotation",
        "let f: any Niller = if let Some(_) = Some(1) { A() } else { B() }",
    ),
    (
        "match, failed annotation",
        "let f: any Niller = match c { true => A(); false => B() }",
    ),
    (
        "loop, failed annotation",
        "let f: any Niller = loop { if c { break A() }; break B() }",
    ),
    (
        "array, failed annotation",
        "let f: [any Niller] = [A(), B()]",
    ),
    ("array, i64 annotation", "let f: i64 = [A(), B()]"),
    ("mut array, i64 annotation", "let mut f: i64 = [A(), B()]"),
    (
        "parenthesized array, i64 annotation",
        "let f: i64 = ([B(), A()])",
    ),
];

/// Unannotated `let` forms that still receive a `Declare` fix in
/// `unannotated_let_join_conflict_should_offer_the_declare_fix`.
const UNANNOTATED_LET_JOIN_ROWS: &[(&str, &str, &str)] = &[
    (
        "if, unchanged",
        "let f = if c { A() } else { B() }",
        ": any Filler",
    ),
    (
        "mut if, unchanged",
        "let mut f = if c { A() } else { B() }",
        ": any Filler",
    ),
    (
        "if let, unchanged",
        "let f = if let Some(_) = Some(1) { A() } else { B() }",
        ": any Filler",
    ),
    (
        "match, unchanged",
        "let f = match c { true => A(); false => B() }",
        ": any Filler",
    ),
    (
        "loop, unchanged",
        "let f = loop { if c { break A() }; break B() }",
        ": any Filler",
    ),
    ("array, unchanged", "let f = [A(), B()]", ": [any Filler]"),
    (
        "mut array, unchanged",
        "let mut f = [A(), B()]",
        ": [any Filler]",
    ),
];

fn let_join_conflict_program(line: &str) -> String {
    format!(
        "interface Filler {{\n    fn f(self) -> i64\n}}\nstruct A: Filler {{\n    fn f(self) -> i64 {{ 1 }}\n}}\nstruct B: Filler {{\n    fn f(self) -> i64 {{ 2 }}\n}}\nfn main() {{\n    let c = [1].len() == 1\n    {line}\n}}\n"
    )
}

#[test]
fn annotated_let_join_conflict_should_offer_no_declare_fix() {
    // GIVEN annotated `let` statements whose initializers join `A` and `B` (`Filler`)
    // WHEN each is checked
    // THEN E0032 offers no fix and keeps the interface help
    let mut red = Vec::new();
    for &(row, line) in ANNOTATED_LET_JOIN_ROWS {
        let src = let_join_conflict_program(line);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let e0032: Vec<_> = (ds.iter()).filter(|d| d.code() == Code::Mismatch).collect();
        if e0032.len() != 1 || !e0032[0].fixes().is_empty() || e0032[0].help().is_none() {
            red.push(format!(
                "row `{row}`: e0032={:?}",
                e0032
                    .iter()
                    .map(|d| (d.fixes().len(), d.help().is_some()))
                    .collect::<Vec<_>>()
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
fn unannotated_let_join_conflict_should_offer_the_declare_fix() {
    // GIVEN unannotated `let` statements whose initializers join `A` and `B` (`Filler`)
    // WHEN each is checked
    // THEN E0032 offers the `Declare` fix
    for &(row, line, want) in UNANNOTATED_LET_JOIN_ROWS {
        let src = let_join_conflict_program(line);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let e0032: Vec<_> = (ds.iter()).filter(|d| d.code() == Code::Mismatch).collect();
        assert_eq!(e0032.len(), 1, "row `{row}`: {e0032:?}");
        let found = fixes(&src, e0032[0]);
        assert_eq!(found.len(), 1, "row `{row}`: {found:?}");
        assert_eq!(found[0].1.len(), 1, "row `{row}`: {found:?}");
        assert_eq!(found[0].1[0].3, want, "row `{row}`");
    }
}

const MULTI_DEPTH_ANY_DECLS: &str = "\
interface I<T> {
    fn get(self) -> T
}
struct B<T>: I<T> {
    v: T
    fn get(self) -> T { self.v }
}
fn mk<T>(v: T) -> any I<T> { B(v: v) }

interface J {
    fn j(self) -> i64
}
interface K {
    fn k(self) -> i64
}
struct C: J {
    fn j(self) -> i64 { 1 }
}
struct C2: K {
    fn k(self) -> i64 { 2 }
}

interface Seen {
    fn seen(self) -> i64
}
struct Eye: Seen {
    fn seen(self) -> i64 { 1 }
}
struct Lid: Seen {
    fn seen(self) -> i64 { 2 }
}

interface Inner {
    fn id(self) -> i64
}
interface Outer {
    fn tag(self) -> i64
}
struct In: Inner {
    fn id(self) -> i64 { 1 }
}
struct Holder1<T>: Outer {
    v: T
    fn tag(self) -> i64 { 1 }
}
struct Holder2<T>: Outer {
    v: T
    fn tag(self) -> i64 { 2 }
}

interface Base {
    fn base(self) -> i64
}
interface Sub: Base {
    fn sub(self) -> i64
}
struct SubImpl: Base, Sub, Display {
    fn base(self) -> i64 { 1 }
    fn sub(self) -> i64 { 2 }
}

interface P<A, B> {
    fn fst(self) -> A
}
struct PImpl<A, B>: P<A, B> {
    a: A
    b: B
    fn fst(self) -> A { self.a }
}
struct PConst: P<u8, u8?> {
    fn fst(self) -> u8 { 1 }
}
fn mk_p<A, B>(a: A, b: B) -> any P<A, B> { PImpl(a: a, b: b) }

struct Pair<A, B> {
    a: A
    b: B
}
";

fn multi_depth_any_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{MULTI_DEPTH_ANY_DECLS}fn main() {{\n    let c = [1].len() == 1\n    let d = [1].len() == 2\n    {body}\n}}\n"
    )
}

const MULTI_DEPTH_ANY_ROWS: &[(&str, &str, &str)] = &[
    (
        "any I<u8> before mk(1)",
        "let b: any I<u8> = B<u8>(v: 5)\nlet x = if c { [[b], None] } else { [[mk(1), None]] }",
        "[[(any I<u8>)?]?]",
    ),
    (
        "mk(1) before any I<u8>",
        "let b: any I<u8> = B<u8>(v: 5)\nlet x = if c { [[mk(1), None]] } else { [[b], None] }",
        "[[(any I<u8>)?]?]",
    ),
    (
        "two open mk calls",
        "let x = if c { [[mk(1)], None] } else { [[mk(2), None]] }",
        "[[(any I<i64>)?]?]",
    ),
    (
        "any I<u8> before concrete B<u8>",
        "let b: any I<u8> = B<u8>(v: 5)\nlet x = if c { [[b], None] } else { [[B<u8>(v: 1), None]] }",
        "[[(any I<u8>)?]?]",
    ),
    (
        "concrete B<u8> before any I<u8>",
        "let b: any I<u8> = B<u8>(v: 5)\nlet x = if c { [[B<u8>(v: 1), None]] } else { [[b], None] }",
        "[[(any I<u8>)?]?]",
    ),
    (
        "any J before concrete C",
        "let j: any J = C()\nlet x = if c { [[j], None] } else { [[C(), None]] }",
        "[[(any J)?]?]",
    ),
    (
        "concrete C before any J",
        "let j: any J = C()\nlet x = if c { [[C(), None]] } else { [[j], None] }",
        "[[(any J)?]?]",
    ),
    (
        "any Seen before Eye and Lid",
        "let s: any Seen = Eye()\nlet x = if c { [[s], None] } else if d { [[Eye(), None]] } else { [[Lid()]] }",
        "[[(any Seen)?]?]",
    ),
    (
        "Eye and Lid before any Seen",
        "let s: any Seen = Eye()\nlet x = if c { [[Eye(), None]] } else if d { [[Lid()]] } else { [[s], None] }",
        "[[(any Seen)?]?]",
    ),
    (
        "any Outer before Holder1 and Holder2",
        "let o: any Outer = Holder1<any Inner>(v: In())\nlet h1 = Holder1<any Inner>(v: In())\nlet h2 = Holder2<any Inner>(v: In())\nlet x = if c { [[o], None] } else if d { [[h1, None]] } else { [[h2]] }",
        "[[(any Outer)?]?]",
    ),
    (
        "Holder1 and Holder2 before any Outer",
        "let o: any Outer = Holder1<any Inner>(v: In())\nlet h1 = Holder1<any Inner>(v: In())\nlet h2 = Holder2<any Inner>(v: In())\nlet x = if c { [[h1, None]] } else if d { [[h2]] } else { [[o], None] }",
        "[[(any Outer)?]?]",
    ),
    (
        "any Base before any Sub",
        "let base: any Base = SubImpl()\nlet sub: any Sub = SubImpl()\nlet x = if c { [[base], None] } else { [[sub, None]] }",
        "[[(any Base)?]?]",
    ),
    (
        "any Sub before any Base",
        "let base: any Base = SubImpl()\nlet sub: any Sub = SubImpl()\nlet x = if c { [[sub, None]] } else { [[base], None] }",
        "[[(any Base)?]?]",
    ),
    (
        "any Display before any Sub",
        "let disp: any Display = SubImpl()\nlet sub: any Sub = SubImpl()\nlet x = if c { [[disp], None] } else { [[sub, None]] }",
        "[[(any Display)?]?]",
    ),
    (
        "any Sub before any Display",
        "let disp: any Display = SubImpl()\nlet sub: any Sub = SubImpl()\nlet x = if c { [[sub, None]] } else { [[disp], None] }",
        "[[(any Display)?]?]",
    ),
    (
        "split open args concrete first",
        "let b: u8 = 1\nlet x = if c { [[PConst()], None] } else if d { [[mk_p(1, Some(b)), None]] } else { [[mk_p(b, None)]] }",
        "[[(any P<u8, u8?>)?]?]",
    ),
    (
        "split open args open first",
        "let b: u8 = 1\nlet x = if c { [[mk_p(1, Some(b)), None]] } else if d { [[mk_p(b, None)]] } else { [[PConst()], None] }",
        "[[(any P<u8, u8?>)?]?]",
    ),
    (
        "any I<any J> before mk(C())",
        "let b: any I<any J> = B<any J>(v: C())\nlet x = if c { [[[b]], None] } else { [[[mk(C())], None]] }",
        "[[[any I<any J>]?]?]",
    ),
    (
        "mk(C()) before any I<any J>",
        "let b: any I<any J> = B<any J>(v: C())\nlet x = if c { [[[mk(C())], None]] } else { [[[b]], None] }",
        "[[[any I<any J>]?]?]",
    ),
    (
        "nested pair recurses into any I<u8> argument in fill_clash",
        "let u: u8 = 1\nlet j: any J = C()\nlet iu8_opt: any I<u8?> = mk(None)\nlet x = if c { Some(Some(Pair(a: mk(u), b: j))) } else if d { Some(Some(Pair(a: iu8_opt, b: C()))) } else if c { Some(None) } else { None }",
        "Pair<any I<u8?>, any J>??",
    ),
    (
        "nested pair merges compatible seeds in one any_seed_key bucket",
        "let u: u8 = 1\nlet j: any J = C()\nlet x = if c { Some(Some(Pair(a: mk(u), b: j))) } else if d { Some(Some(Pair(a: mk(None), b: j))) } else if c { Some(Some(Pair(a: mk(None), b: C()))) } else { None }",
        "Pair<any I<u8?>, any J>??",
    ),
];

#[test]
fn multi_depth_optional_any_joins_should_merge_in_every_order() {
    // GIVEN multi-depth optional joins containing `any` interfaces, open calls, concrete
    //       conforming structs, inherited interfaces, and split open type arguments
    // WHEN each join is checked in each member order
    // THEN every row checks clean and infers the merged optional `any` type
    let mut red = Vec::new();
    for &(row, body, wanted) in MULTI_DEPTH_ANY_ROWS {
        let src = multi_depth_any_program(body);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found = errors(&src, &ds);
        if !found.is_empty() {
            red.push(format!("row `{row}`: found {found:?}, wanted no error"));
            continue;
        }
        let ty = join_type(&src);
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
fn multi_depth_optional_any_chimeras_and_unrelated_interfaces_should_report_mismatch() {
    // GIVEN multi-depth joins with chimera pairs and unrelated interfaces
    // WHEN each is checked
    // THEN chimeras and unrelated interfaces report E0032
    for (row, body) in [
        (
            "chimera Pair, unchanged",
            "let j: any J = C()\nlet k: any K = C2()\nlet x = if c { [[Pair(a: j, b: C2())], None] } else { [[Pair(a: C(), b: k)]] }",
        ),
        (
            "unrelated any J and any K, unchanged",
            "let j: any J = C()\nlet k: any K = C2()\nlet x = if c { [[j], None] } else { [[k]] }",
        ),
    ] {
        let src = multi_depth_any_program(body);
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found = errors(&src, &ds);
        assert!(
            found.iter().any(|&(code, _)| code == Code::Mismatch),
            "row `{row}`: expected E0032, got {found:?}"
        );
    }
}

#[test]
fn optional_any_seed_in_multi_depth_join_should_preserve_inner_optional() {
    // GIVEN a multi-depth join with an optional `any J` seed beside concrete `C()`
    // WHEN checked
    // THEN the join preserves the inner optional and infers `[[(any J)?]?]`
    let seed_src = multi_depth_any_program(
        "let j: (any J)? = Some(C())\nlet x = if c { [[j], None] } else { [[C()]] }",
    );
    assert_eq!(join_type(&seed_src), "[[(any J)?]?]");
}

/// Shared declarations for two-interface context-pick join tests.
const CONTEXT_PICK_DECLS: &str = "\
interface Label {
    fn name(self) -> string
    fn val(self) -> u8
    fn num(self) -> f64
}
interface Code {
    fn name(self) -> i64
    fn val(self) -> i64
    fn num(self) -> string
}
struct S {
    v: i64
}
extend S: Label {
    fn name(self) -> string { \"a\" }
    fn val(self) -> u8 { 1 }
    fn num(self) -> f64 { 1.5 }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
    fn val(self) -> i64 { 2 }
    fn num(self) -> string { \"c\" }
}
interface Conv<T> {
    fn conv(self) -> T
}
extend S: Conv<string> {
    fn conv(self) -> string { \"a\" }
}
extend S: Conv<i64> {
    fn conv(self) -> i64 { 7 }
}
struct BoxHelper {
    fn id<T>(self, x: T) -> T { x }
    fn first<T>(self, xs: [T]) -> T { xs[0] }
}
enum Boxed<T> {
    One(T)
}
enum OneOf<T, E> {
    Left(T)
}
fn id<T>(x: T) -> T { x }
fn pick<T>(a: T, _b: T) -> T { a }
fn opt<T>(x: T?) -> T { x ?? panic(\"no\") }
fn mk_opt<T>(x: T) -> T? { Some(x) }
fn make_left<T, E>(x: T) -> OneOf<T, E> { OneOf.Left(x) }
fn first_of<T, U>(a: T, _b: U) -> T { a }
fn first<T>(xs: [T]) -> T { xs[0] }
fn wrap_arr<T>(x: T) -> [T] { [x] }
fn f_str(x: string) -> string { x }
";

fn context_pick_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{CONTEXT_PICK_DECLS}fn main() {{\n    let s = S(v: 1)\n    let t: string = \"a\"\n    let k: i64 = 7\n    let u: u8 = 1\n    let o: string? = Some(\"a\")\n    let os: S? = Some(s)\n    let b = BoxHelper()\n    let c = [1].len() == 1\n    {body}\n}}\n"
    )
}

const CONTEXT_PICK_TYPE_ARG_DECLS: &str = "\
interface Label {
    fn get<T>(self, x: T) -> T?
    fn none<T>(self) -> T?
}
interface Code {
    fn get<T>(self, x: T) -> [T]
    fn none<T>(self) -> [T]
}
struct S {}
extend S: Label {
    fn get<T>(self, x: T) -> T? { Some(x) }
    fn none<T>(self) -> T? { None }
}
extend S: Code {
    fn get<T>(self, x: T) -> [T] { [x] }
    fn none<T>(self) -> [T] { [] }
}
interface ArityA {
    fn get(self) -> string
}
interface ArityB {
    fn get(self, n: i64) -> i64
}
struct A {}
extend A: ArityA {
    fn get(self) -> string { \"a\" }
}
extend A: ArityB {
    fn get(self, n: i64) -> i64 { n }
}
fn id<T>(x: T) -> T { x }
";

fn context_pick_type_arg_program(extra: &str, body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{CONTEXT_PICK_TYPE_ARG_DECLS}{extra}fn main() {{\n    let s = S()\n    let a = A()\n    {body}\n}}\n"
    )
}

const CONTEXT_PICK_CONTROL_DECLS: &str = "\
interface Label {
    fn name(self) -> string
    fn val(self) -> u8
    fn none<T>(self) -> T?
    fn tick(mut self) -> string
    fn dup(self) -> string
}
interface Code {
    fn name(self) -> i64
    fn val(self) -> i64
    fn none<T>(self) -> [T]
    fn tick(mut self) -> i64
    fn dup(self) -> string
}
struct S {}
extend S: Label {
    fn name(self) -> string { \"a\" }
    fn val(self) -> u8 { 1 }
    fn none<T>(self) -> T? { None }
    fn tick(mut self) -> string { \"a\" }
    fn dup(self) -> string { \"a\" }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
    fn val(self) -> i64 { 2 }
    fn none<T>(self) -> [T] { [] }
    fn tick(mut self) -> i64 { 2 }
    fn dup(self) -> string { \"b\" }
}
fn id<T>(x: T) -> T { x }
fn opt<T>(x: T?) -> T { x ?? panic(\"no\") }
fn fixed_i64(x: i64) -> i64 { x }
fn take_opt<T>(x: T) -> T? { Some(x) }
";

fn context_pick_control_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{CONTEXT_PICK_CONTROL_DECLS}fn main() {{\n    let mut s = S()\n    let t: string = \"a\"\n    let u: u8 = 1\n    let os: S? = Some(s)\n    let c = [1].len() == 1\n    {body}\n}}\n"
    )
}

fn assert_pick_clean_rows(rows: &[(&str, String, &str)]) {
    for (row, src, call) in rows {
        clean_row(row, src);
        let printed = lowered(src);
        assert!(
            printed.contains(call),
            "row `{row}`: expected `{call}` in {printed}"
        );
    }
}

const CONTEXT_PICK_OPERATOR_ROWS: &[(&str, &str, &str)] = &[
    (
        "id over local block equals string literal",
        "print(id({ let r = s; r.name() }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "id over multi-statement block equals string",
        "print(id({ print(1); s.name() }) == t)",
        "(call S.Label.name",
    ),
    (
        "id call equals integer literal",
        "print(id(s.name()) == 7)",
        "(call S.Code.name",
    ),
    (
        "integer literal equals id call",
        "print(7 == id(s.name()))",
        "(call S.Code.name",
    ),
    (
        "id over if expression equals string",
        "print(id(if s.v == 1 { s.name() } else { t }) == t)",
        "(call S.Label.name",
    ),
    (
        "array of id call equals string array",
        "print([id(s.name())] == [t])",
        "(call S.Label.name",
    ),
    (
        "coalesce right side id over local block",
        "print(o ?? id({ let r = s; r.name() }))",
        "(call S.Label.name",
    ),
    (
        "id over local block not equals string literal",
        "print(id({ let r = s; r.name() }) != \"a\")",
        "(call S.Label.name",
    ),
    (
        "qualified Option.Some equals optional string",
        "print(Option.Some(s.name()) == o)",
        "(call S.Label.name",
    ),
    (
        "generic method id equals string",
        "print(b.id(s.name()) == t)",
        "(call S.Label.name",
    ),
    (
        "generic enum constructor equals typed variant",
        "print(Boxed.One(s.name()) == Boxed.One(\"a\"))",
        "(call S.Label.name",
    ),
    (
        "array fill equals string array",
        "print([s.name(); 2] == [\"a\"])",
        "(call S.Label.name",
    ),
    (
        "array fill inside array join with string array",
        "let _ = [[s.name(); 2], [\"a\"]]",
        "(call S.Label.name",
    ),
    (
        "negated method call equals i64",
        "print(-s.name() == k)",
        "(call S.Code.name",
    ),
    (
        "negated method call inside i64 array",
        "let _ = [-s.name(), k]",
        "(call S.Code.name",
    ),
    (
        "optional chain call equals optional string",
        "print(os?.name() == o)",
        "(call S.Label.name",
    ),
    (
        "optional chain call equals string literal",
        "print(os?.name() == \"a\")",
        "(call S.Label.name",
    ),
    (
        "optional chain call in string array join",
        "let _ = [os?.name(), \"a\"]",
        "(call S.Label.name",
    ),
    (
        "double Some around id equals single-layer optional string",
        "let _ = Some(Some(id(s.name()))) == o",
        "(call S.Label.name",
    ),
    (
        "array of Some around id equals string array",
        "let _ = [Some(id(s.name()))] == [\"a\"]",
        "(call S.Label.name",
    ),
    (
        "parenthesized local block equals string literal",
        "print(({ let r = s; r.name() }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "None coalesce inside string array join",
        "let _ = [None ?? s.name(), \"a\"]",
        "(call S.Label.name",
    ),
    (
        "id over None coalesce equals string literal",
        "print(id(None ?? s.name()) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "Some open int coalesce picks i64 answer",
        "let _ = Some(1) ?? s.val()",
        "(call S.Code.val",
    ),
    (
        "typed string let over None coalesce id picks string",
        "let _: string = None ?? id(s.name())",
        "(call S.Label.name",
    ),
    (
        "typed u8 let over Some open int coalesce picks u8",
        "let _: u8 = Some(1) ?? s.val()",
        "(call S.Label.val",
    ),
    (
        "first of array call equals string literal",
        "print(first([s.name()]) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "first of array call equals Some string",
        "print(first([s.name()]) == Some(\"a\"))",
        "(call S.Label.name",
    ),
    (
        "wrap_arr call equals string array",
        "print(wrap_arr(s.name()) == [\"a\"])",
        "(call S.Label.name",
    ),
    (
        "method first of array call equals string literal",
        "print(b.first([s.name()]) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "generic interface method equals string literal",
        "print(s.conv() == \"a\")",
        "(call S.Conv<string>.conv",
    ),
    (
        "generic interface method through id in int literal array",
        "let _ = [id(s.conv()), 7]",
        "(call S.Conv<i64>.conv",
    ),
];

const CONTEXT_PICK_JOIN_FORM_ROWS: &[(&str, &str, &str)] = &[
    (
        "array with opt wrapper first",
        "let _ = [opt(s.name()), t]",
        "(call S.Label.name",
    ),
    (
        "array with opt wrapper second",
        "let _ = [t, opt(s.name())]",
        "(call S.Label.name",
    ),
    (
        "if with opt wrapper in then branch",
        "let _ = if c { opt(s.name()) } else { t }",
        "(call S.Label.name",
    ),
    (
        "if with opt wrapper in else branch",
        "let _ = if c { t } else { opt(s.name()) }",
        "(call S.Label.name",
    ),
    (
        "match with waiting call in first arm",
        "let _ = match c { true => s.name(); false => t }",
        "(call S.Label.name",
    ),
    (
        "match with waiting call in second arm",
        "let _ = match c { true => t; false => s.name() }",
        "(call S.Label.name",
    ),
    (
        "match with local binding block arm",
        "let _ = match c { true => { let r = s; r.name() }; false => t }",
        "(call S.Label.name",
    ),
    (
        "if let bare in then branch",
        "let _ = if let Some(r) = os { r.name() } else { t }",
        "(call S.Label.name",
    ),
    (
        "if let swapped in else branch",
        "let _ = if let Some(_) = os { t } else { s.name() }",
        "(call S.Label.name",
    ),
    (
        "if let multi-statement then branch",
        "let _ = if let Some(r) = os { print(1); r.name() } else { t }",
        "(call S.Label.name",
    ),
    (
        "bare call on equality left",
        "print(s.name() == t)",
        "(call S.Label.name",
    ),
    (
        "bare call on equality right",
        "print(t == s.name())",
        "(call S.Label.name",
    ),
    (
        "bare call first in array",
        "let _ = [s.name(), t]",
        "(call S.Label.name",
    ),
    (
        "bare call second in array",
        "let _ = [t, s.name()]",
        "(call S.Label.name",
    ),
    (
        "bare call in if then branch",
        "let _ = if c { s.name() } else { t }",
        "(call S.Label.name",
    ),
    (
        "bare call in if else branch",
        "let _ = if c { t } else { s.name() }",
        "(call S.Label.name",
    ),
    (
        "bare call on coalesce right",
        "print(o ?? s.name())",
        "(call S.Label.name",
    ),
    (
        "bare call on numeric addition left",
        "print(s.name() + k)",
        "(call S.Code.name",
    ),
    (
        "bare call on numeric addition right",
        "print(k + s.name())",
        "(call S.Code.name",
    ),
    (
        "bare call on string addition left",
        "print(s.name() + t)",
        "(call S.Label.name",
    ),
    (
        "bare call on string addition right",
        "print(t + s.name())",
        "(call S.Label.name",
    ),
    (
        "bare call on two-operand comparison left",
        "print(s.name() < k)",
        "(call S.Code.name",
    ),
    (
        "bare call on two-operand comparison right",
        "print(k < s.name())",
        "(call S.Code.name",
    ),
    (
        "bare call in three-operand chained comparison",
        "print(0 < s.name() < k)",
        "(call S.Code.name",
    ),
    (
        "bare call on numeric compound assignment",
        "let mut acc: i64 = 1\nacc += s.name()",
        "(call S.Code.name",
    ),
    (
        "bare call on string compound assignment",
        "let mut acc: string = \"x\"\nacc += s.name()",
        "(call S.Label.name",
    ),
    (
        "parenthesized sum of waiting calls equals i64",
        "print((s.name() + s.name()) == k)",
        "(call S.Code.name",
    ),
    (
        "addition with open literal guided by u8 sibling in array",
        "let _ = [s.val() + 1, u]",
        "(call S.Label.val",
    ),
    (
        "addition with open literal under typed u8 let",
        "let _: u8 = s.val() + 1",
        "(call S.Label.val",
    ),
    (
        "array with open int literal and waiting call equals u8 array",
        "print([1, s.val()] == [u])",
        "(call S.Label.val",
    ),
    (
        "three-element array with int literal then u8 then waiting call",
        "let _ = [1, u, s.val()]",
        "(call S.Label.val",
    ),
    (
        "three-element array with waiting call then int literal then u8",
        "let _ = [s.val(), 1, u]",
        "(call S.Label.val",
    ),
    (
        "three-element array with None then string then waiting call",
        "let _ = [None, t, s.name()]",
        "(call S.Label.name",
    ),
    (
        "three-element array with waiting call then None then string",
        "let _ = [s.name(), None, t]",
        "(call S.Label.name",
    ),
    (
        "nested if with id and None guided by string array sibling",
        "let _ = [if c { id(s.name()) } else { None }, t]",
        "(call S.Label.name",
    ),
    (
        "array with open None local and waiting call equals string array",
        "let x = None\nprint([s.name(), x] == [\"a\"])",
        "(call S.Label.name",
    ),
    (
        "if with never else branch guided by equality",
        "print((if c { s.name() } else { loop {} }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "array join under any Display expected type picks from sibling",
        "let _: any Display = [s.name(), \"a\"]",
        "(call S.Label.name",
    ),
    (
        "match on open int local guided by equality",
        "let n = 1\nprint((match n { 1 => s.name(); _ => \"a\" }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "all-waiting array guided by equality",
        "print([s.name(), s.name()] == [\"a\"])",
        "(call S.Label.name",
    ),
    (
        "all-waiting if guided by equality",
        "print((if c { s.name() } else { s.name() }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "all-waiting match guided by equality",
        "print((match c { true => s.name(); false => s.name() }) == \"a\")",
        "(call S.Label.name",
    ),
    (
        "float literal array join with waiting call second",
        "let _ = [1.0, s.num()]",
        "(call S.Label.num",
    ),
    (
        "float literal array join with waiting call first",
        "let _ = [s.num(), 1.0]",
        "(call S.Label.num",
    ),
    (
        "float addition with waiting call left",
        "let _ = s.num() + 1.0",
        "(call S.Label.num",
    ),
    (
        "float addition with waiting call right",
        "let _ = 1.0 + s.num()",
        "(call S.Label.num",
    ),
    (
        "explicit type arg id on left guides bare call on right",
        "print(id<string>(s.name()) == s.name())",
        "(call S.Label.name",
    ),
    (
        "id over typed helper guides bare call on right",
        "print(id(f_str(s.name())) == s.name())",
        "(call S.Label.name",
    ),
    (
        "typed helper call guides bare call on right",
        "print(f_str(s.name()) == s.name())",
        "(call S.Label.name",
    ),
    (
        "nested Some array in if with waiting call first",
        "let _ = if c { Some([s.name()]) } else { Some([t]) }",
        "(call S.Label.name",
    ),
    (
        "nested Some array in if with waiting call second",
        "let _ = if c { Some([t]) } else { Some([s.name()]) }",
        "(call S.Label.name",
    ),
    (
        "nested Some array in match with waiting call first",
        "let _ = match c { true => Some([s.name()]); false => Some([t]) }",
        "(call S.Label.name",
    ),
    (
        "nested Some array in match with waiting call second",
        "let _ = match c { true => Some([t]); false => Some([s.name()]) }",
        "(call S.Label.name",
    ),
];

#[test]
fn context_picked_methods_in_operators_should_check_clean() {
    with_prelude();
    let optional_label_src = "\
interface Label {
    fn name(self) -> string?
}
interface Code {
    fn name(self) -> i64
}
struct S {}
extend S: Label {
    fn name(self) -> string? { Some(\"a\") }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
}
fn id<T>(x: T) -> T { x }
fn main() {
    let s = S()
    print(id(s.name()) == \"a\")
}
"
    .to_string();
    let mut rows: Vec<(&str, String, &str)> = CONTEXT_PICK_OPERATOR_ROWS
        .iter()
        .map(|&(row, body, call)| (row, context_pick_program(body), call))
        .collect();
    rows.push((
        "id over optional-returning method equals string literal",
        optional_label_src,
        "(call S.Label.name",
    ));
    assert_pick_clean_rows(&rows);
}

#[test]
fn written_type_arg_and_arity_ambiguous_methods_should_pick_in_joins() {
    with_prelude();
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "written type arg method equals Some literal",
            context_pick_type_arg_program("", "print(s.none<i64>() == Some(1))"),
            "(call S.Label.none<i64>",
        ),
        (
            "Some literal equals written type arg method",
            context_pick_type_arg_program("", "print(Some(1) == s.none<i64>())"),
            "(call S.Label.none<i64>",
        ),
        (
            "written type arg method with argument equals Some literal",
            context_pick_type_arg_program("", "print(s.get<i64>(1) == Some(1))"),
            "(call S.Label.get<i64>",
        ),
        (
            "written type arg method inside array with Some literal",
            context_pick_type_arg_program("", "let _ = [s.none<i64>(), Some(1)]"),
            "(call S.Label.none<i64>",
        ),
        (
            "type parameter with two bounds picks written type arg method",
            context_pick_type_arg_program(
                "fn bounded<T: Label & Code>(x: T) -> bool {\n    x.none<i64>() == Some(1)\n}\n",
                "print(bounded(s))",
            ),
            "(call Label.none<i64>",
        ),
        (
            "written type arg optional method equals payload literal",
            context_pick_type_arg_program("", "print(s.none<i64>() == 1)"),
            "(call S.Label.none<i64>",
        ),
        (
            "written type arg optional method in array with payload literal",
            context_pick_type_arg_program("", "let _ = [s.none<i64>(), 1]"),
            "(call S.Label.none<i64>",
        ),
        (
            "id over written type arg optional method under optional type",
            context_pick_type_arg_program("", "let b: i64? = id(s.none<i64>())\nprint(b == None)"),
            "(call S.Label.none<i64>",
        ),
        (
            "id over written type arg get method under optional type",
            context_pick_type_arg_program(
                "",
                "let d: i64? = id(s.get<i64>(1))\nprint(d == Some(1))",
            ),
            "(call S.Label.get<i64>",
        ),
        (
            "differing arity conformance picks matching zero-arg method through id",
            context_pick_type_arg_program("", "print(id(a.get()) == \"a\")"),
            "(call A.ArityA.get",
        ),
    ];
    assert_pick_clean_rows(&rows);
}

#[test]
fn all_join_forms_should_pick_ambiguous_methods_in_both_orders() {
    with_prelude();
    let rows: Vec<(&str, String, &str)> = CONTEXT_PICK_JOIN_FORM_ROWS
        .iter()
        .map(|&(row, body, call)| (row, context_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&rows);
}

#[test]
fn context_picked_method_error_changes_should_report_expected_codes() {
    error_rows(&[
        (
            "untyped array of id over local block reports E0050 at id",
            context_pick_control_program("let _ = [id({ let r = s; r.name() })]"),
            vec![(Code::CannotInfer, (40, 14))],
        ),
        (
            "negated u8 method guided by u8 sibling reports E0042",
            context_pick_control_program("let _ = [-s.val(), u]"),
            vec![(Code::NegatedU8, (40, 14))],
        ),
    ]);
}

#[test]
fn ambiguous_method_join_controls_should_stay_unchanged() {
    error_rows(&[
        (
            "missing type argument on ambiguous generic method, unchanged",
            context_pick_control_program("let _ = s.none() == Some(1)"),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "non-matching bool comparison keeps E0156, unchanged",
            context_pick_control_program("let _ = id(s.name()) == true"),
            vec![(Code::Ambiguous, (40, 18))],
        ),
        (
            "equality of two bare ambiguous calls keeps both E0156, unchanged",
            context_pick_control_program("let _ = s.name() == s.name()"),
            vec![(Code::Ambiguous, (40, 15)), (Code::Ambiguous, (40, 27))],
        ),
        (
            "equality of two id-wrapped ambiguous calls keeps both E0050, unchanged",
            context_pick_control_program("let _ = id(s.name()) == id(s.name())"),
            vec![(Code::CannotInfer, (40, 13)), (Code::CannotInfer, (40, 29))],
        ),
        (
            "coalesce left side id call keeps E0050 not E0048, unchanged",
            context_pick_control_program("let _ = id(s.name()) ?? \"b\""),
            vec![(Code::CannotInfer, (40, 13))],
        ),
        (
            "coalesce left side non-optional typed call keeps E0048, unchanged",
            context_pick_control_program("let _ = fixed_i64(s.name()) ?? 1"),
            vec![(Code::CoalesceNotOptional, (40, 13))],
        ),
        (
            "typed i64 let does not pick optional-returning method, unchanged",
            context_pick_control_program("let _: i64 = s.none<i64>()"),
            vec![(Code::Ambiguous, (40, 20))],
        ),
        (
            "later use on untyped let does not pick, unchanged",
            context_pick_control_program("let x = s.name()\nlet _: string = x"),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "numeric addition does not pick optional-returning method, unchanged",
            context_pick_control_program("let _ = s.none<i64>() + 1"),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "mut self ambiguous method in equality keeps E0156, unchanged",
            context_pick_control_program("let _ = s.tick() == \"a\""),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "mut self ambiguous method in array keeps E0156, unchanged",
            context_pick_control_program("let _ = [s.tick(), \"a\"]"),
            vec![(Code::Ambiguous, (40, 16))],
        ),
        (
            "alike return types on bare call keep E0156, unchanged",
            context_pick_control_program("let _ = s.dup() == \"a\""),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "alike return types inside id keep E0156, unchanged",
            context_pick_control_program("let _ = id(s.dup()) == \"a\""),
            vec![(Code::Ambiguous, (40, 18))],
        ),
        (
            "out-of-scope coalesce left side generic call keeps E0050, unchanged",
            context_pick_control_program("let _ = take_opt(s.name()) ?? \"a\""),
            vec![(Code::CannotInfer, (40, 13))],
        ),
        (
            "out-of-scope coalesce left side bare call keeps E0156, unchanged",
            context_pick_control_program("let _ = s.name() ?? \"a\""),
            vec![(Code::Ambiguous, (40, 15))],
        ),
        (
            "out-of-scope coalesce left side optional chain keeps E0156, unchanged",
            context_pick_control_program("let _ = os?.name() ?? \"b\""),
            vec![(Code::Ambiguous, (40, 17))],
        ),
        (
            "if under any Display expected type keeps E0156, unchanged",
            context_pick_control_program("let _: any Display = if c { s.name() } else { \"a\" }"),
            vec![(Code::Ambiguous, (40, 35))],
        ),
        (
            "out-of-scope loop break keeps E0156, unchanged",
            context_pick_control_program(
                "let _ = loop { if c { break opt(s.name()) } else { break t } }",
            ),
            vec![(Code::Ambiguous, (40, 39))],
        ),
    ]);
}

#[test]
fn pick_join_should_do_zero_work_without_ambiguous_methods() {
    let src = "\
fn main() {
    let c = [1].len() == 1
    let o: i64? = Some(1)
    let _ = [1, 2, 3]
    let _ = if c { \"a\" } else { \"b\" }
    let _ = match c {
        true => 1
        false => 2
    }
    let _ = 1 == 2
    let _ = o ?? 2
    let _ = 1 + 2
}
";
    PICK_JOIN_STEPS.set(0);
    clean(src);
    assert_eq!(PICK_JOIN_STEPS.get(), 0);
}

fn measure_member_walks(src: &str) -> usize {
    MEMBER_WALKS.set(0);
    clean(src);
    MEMBER_WALKS.get()
}

fn measure_pick_join_and_value_steps(src: &str) -> (usize, usize) {
    PICK_JOIN_STEPS.set(0);
    VALUE_STEPS.set(0);
    clean(src);
    (PICK_JOIN_STEPS.get(), VALUE_STEPS.get())
}

fn nested_id_program(depth: usize) -> String {
    let inner = format!("{}s.name(){}", "id(".repeat(depth), ")".repeat(depth));
    context_pick_program(&format!("print({inner} == \"a\")"))
}

fn nested_array_program(depth: usize) -> String {
    let lhs = format!("{}id(s.name()){}", "[".repeat(depth), "]".repeat(depth));
    let rhs = format!("{}\"a\"{}", "[".repeat(depth), "]".repeat(depth));
    context_pick_program(&format!("print({lhs} == {rhs})"))
}

fn wide_array_program(waiting: usize, concrete: usize) -> String {
    let mut parts = Vec::with_capacity(waiting + concrete);
    parts.extend(std::iter::repeat_n("id(s.name())", waiting));
    parts.extend(std::iter::repeat_n("\"a\"", concrete));
    context_pick_program(&format!("let _ = [{}]", parts.join(", ")))
}

fn wide_match_program(waiting: usize, concrete: usize) -> String {
    let mut arms = Vec::with_capacity(waiting + concrete + 1);
    for i in 0..waiting {
        arms.push(format!("{i} => id(s.name())"));
    }
    for i in 0..concrete {
        arms.push(format!("{} => \"a\"", waiting + i));
    }
    arms.push("_ => \"a\"".to_string());
    context_pick_program(&format!("let _ = match k {{ {} }}", arms.join("; ")))
}

fn nested_match_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("match k {{ 0 => {expr}; 1 => \"a\"; _ => id(s.name()) }}");
    }
    context_pick_program(&format!("let _ = {expr}"))
}

/// Guards `PICK_JOIN_STEPS`; `ExprKind::Index` stops `value_positions`.
fn nested_indexed_array_chain_program(depth: usize) -> String {
    let mut expr = "[\"a\"]".to_string();
    for _ in 0..depth {
        expr = format!("[{expr}[0], \"a\", id(s.name())]");
    }
    context_pick_program(&format!("let _ = {expr}"))
}

fn nested_else_if_chain_program(depth: usize) -> String {
    let mut expr = "if c { s.name() } else { \"a\" }".to_string();
    for _ in 1..depth {
        expr = format!("if c {{ s.name() }} else {expr}");
    }
    context_pick_program(&format!("let _ = {expr}"))
}

fn nested_dbg_if_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("if c {{ dbg({expr}) }} else {{ \"a\" }}");
    }
    context_pick_program(&format!("let _ = [{expr}, s.name()]"))
}

fn nested_dbg_match_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("match k {{ 0 => dbg({expr}); 1 => \"a\"; _ => id(s.name()) }}");
    }
    context_pick_program(&format!("let _ = {expr}"))
}

fn nested_loop_match_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("match k {{ 0 => loop {{ break {expr} }}; 1 => \"a\"; _ => id(s.name()) }}");
    }
    context_pick_program(&format!("let _ = {expr}"))
}

fn nested_array_fill_if_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("if c {{ [{expr}; 1] }} else {{ [] }}");
    }
    context_pick_program(&format!("let _ = [s.name(), \"a\"]\nlet _ = [{expr}, []]"))
}

fn nested_wrap_if_chain_program(depth: usize) -> String {
    let mut expr = "\"a\"".to_string();
    for _ in 0..depth {
        expr = format!("if c {{ Some({expr}) }} else {{ None }}");
    }
    context_pick_program(&format!(
        "let _ = [s.name(), \"a\"]\nlet _ = [{expr}, None]"
    ))
}

#[test]
fn pick_join_nesting_and_width_should_scale_near_linearly() {
    type ShapeBuilder = fn(usize) -> String;

    // Base n = 8 (8..128) gives ~10x margin above depth 12 while staying under the 256 parser cap.
    assert_near_linear_for_at("nested id MEMBER_WALKS: ", 8, |n| {
        measure_member_walks(&nested_id_program(n))
    });
    assert_near_linear_for_at("nested array MEMBER_WALKS: ", 8, |n| {
        measure_member_walks(&nested_array_program(n))
    });
    assert_near_linear_for_at("nested else-if chain MEMBER_WALKS: ", 8, |n| {
        measure_member_walks(&nested_else_if_chain_program(n))
    });

    // Base n = 16 (16..256) tests both ratio boundaries: 1-of-n and (n-1)-of-n waiting members.
    let wide_shapes: &[(&str, ShapeBuilder)] = &[
        ("wide array 1 waiting", |n| wide_array_program(1, n - 1)),
        ("wide array n-1 waiting", |n| wide_array_program(n - 1, 1)),
        ("wide match 1 waiting", |n| wide_match_program(1, n - 1)),
        ("wide match n-1 waiting", |n| wide_match_program(n - 1, 1)),
    ];
    for &(label, make) in wide_shapes {
        assert_near_linear_for_at(&format!("{label} PICK_JOIN_STEPS: "), 16, |n| {
            measure_pick_join_and_value_steps(&make(n)).0
        });
        assert_near_linear_for_at(&format!("{label} MEMBER_WALKS: "), 16, |n| {
            measure_member_walks(&make(n))
        });
    }

    // Type-uniform multi-member nested chains check pick_join_tys memoization on both counters.
    // Two-level wrappers use base 4 (4..64, 16x span, max 131 levels < 256 parser limit).
    let chain_shapes: &[(&str, usize, ShapeBuilder)] = &[
        ("nested match chain", 8, nested_match_chain_program),
        ("nested else-if chain", 8, nested_else_if_chain_program),
        (
            "nested indexed array chain",
            4,
            nested_indexed_array_chain_program,
        ),
        ("nested dbg if chain", 4, nested_dbg_if_chain_program),
        ("nested dbg match chain", 4, nested_dbg_match_chain_program),
        (
            "nested loop match chain",
            4,
            nested_loop_match_chain_program,
        ),
        (
            "nested array fill if chain",
            4,
            nested_array_fill_if_chain_program,
        ),
        ("nested wrap if chain", 4, nested_wrap_if_chain_program),
    ];
    for &(label, base, make) in chain_shapes {
        assert_near_linear_for_at(&format!("{label} PICK_JOIN_STEPS: "), base, |n| {
            measure_pick_join_and_value_steps(&make(n)).0
        });
        assert_near_linear_for_at(&format!("{label} VALUE_STEPS: "), base, |n| {
            measure_pick_join_and_value_steps(&make(n)).1
        });
    }
}

#[test]
fn member_walk_should_survive_deep_nesting_on_small_stack() {
    let run_on_small_stack = |expr: &str, classify: bool| {
        let src = context_pick_program(expr);
        // Parse on the main thread because the parser uses more than 64 KiB at depth 200.
        let program = parse_ok(&src);
        let handle = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let prelude = prelude_program("");
                let mut checker = Checker::new(&program, &src, &prelude.text);
                let items: Vec<&ast::Item> =
                    program.items.iter().chain(&prelude.program.items).collect();
                checker.declare_items(&items, program.items.len(), &program.broken);
                let main_fn = program
                    .items
                    .iter()
                    .find_map(|item| match item {
                        ast::Item::Function(f) if f.name.name.as_str() == "main" => Some(f),
                        _ => None,
                    })
                    .expect("test program should define main");
                let ast::StmtKind::Expr(value) = &main_fn
                    .body
                    .stmts
                    .last()
                    .expect("main should hold the nested expression")
                    .kind
                else {
                    panic!("last statement in main should be an expression");
                };
                checker
                    .with_body_table(Body::default(), |c| {
                        c.body.state.scopes.push(FxHashMap::default());
                        let mut so_far = stmt::BlockSoFar::default();
                        let end = main_fn.body.stmts.len() - 1;
                        c.block_statements(&main_fn.body, Expectation::None, &mut so_far, end);
                        let wait = c.ranked(|c| {
                            if classify {
                                c.pick_wait(value)
                            } else if c.waits_for_pick(value) {
                                PickWait::PureWaiting
                            } else {
                                PickWait::Ready
                            }
                        });
                        c.body.state.scopes.pop();
                        Nothing(wait)
                    })
                    .0
                    .0
            })
            .expect("a 64 KiB test thread should spawn");
        handle
            .join()
            .expect("pick walk should not overflow a 64 KiB stack")
    };

    // Depth 200 stays under the 256 parser limit and overflows a 64 KiB stack without ensure_stack.
    let mut expr = "s.name()".to_string();
    for i in 0..200 {
        expr = match i % 10 {
            0..=4 => format!("id({expr})"),
            5..=8 => format!("[{expr}]"),
            _ => format!("if c {{ {expr} }} else {{ t }}"),
        };
    }
    assert_eq!(
        run_on_small_stack(&expr, false),
        PickWait::PureWaiting,
        "deeply nested ambiguous call should wait for pick"
    );

    // Depth 200 else-if chain recurses through `is_pure_pick_wait` on a 64 KiB stack.
    let mut chain = "if c { s.name() } else { \"a\" }".to_string();
    for _ in 1..200 {
        chain = format!("if c {{ s.name() }} else {chain}");
    }
    assert_eq!(
        run_on_small_stack(&chain, true),
        PickWait::SelfSettling,
        "deeply nested else-if chain should settle itself"
    );

    // Depth 200 neutral else-if chain recurses through `is_pick_neutral` on a 64 KiB stack.
    let mut neutral = "if c { None } else { None }".to_string();
    for _ in 1..200 {
        neutral = format!("if c {{ None }} else {neutral}");
    }
    let neutral_if = format!("if c {{ {neutral} }} else {{ s.name() }}");
    assert_eq!(
        run_on_small_stack(&neutral_if, true),
        PickWait::PureWaiting,
        "deeply nested neutral branch should stay pure-waiting"
    );
}

#[test]
fn context_picked_method_edge_branches_should_check_clean() {
    with_prelude();
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "indexed compound assign reads lhs before picking rhs",
            context_pick_program("let mut xs = [1]\nxs[0] += s.name()"),
            "(call S.Code.name",
        ),
        (
            "member coalesce with open int payload defaults when no outer guide",
            context_pick_program("let _ = [Some(1) ?? s.val()]"),
            "(call S.Code.val",
        ),
        (
            "dbg forwards pick guide to bare ambiguous method",
            context_pick_program("print(dbg(s.name()) == \"a\")"),
            "(call S.Label.name",
        ),
        (
            "dbg forwards pick guide through generic id wrapper",
            context_pick_program("print(dbg(id(s.name())) == \"a\")"),
            "(call S.Label.name",
        ),
        (
            "safe generic method call wraps return type for pick guide",
            context_pick_program("let ob: BoxHelper? = Some(b)\nprint(ob?.id(s.name()) == o)"),
            "(call S.Label.name",
        ),
        (
            "optional guide peels inner payload for generic enum constructor",
            context_pick_program("print(Boxed.One(s.name()) == Some(Boxed.One(\"a\")))"),
            "(call S.Label.name",
        ),
        (
            "allow_optional guide wraps non-optional guide for optional-returning call",
            context_pick_program("print(mk_opt(s.name()) == \"a\")"),
            "(call S.Label.name",
        ),
        (
            "generic call with return-only type param guides argument from sibling",
            context_pick_program(
                "let r: OneOf<string, i64> = OneOf.Left(\"a\")\nprint(make_left(s.name()) == r)",
            ),
            "(call S.Label.name",
        ),
        (
            "match with non-block return jump arm picks waiting arm from outer guide",
            context_pick_program(
                "let _ = (match c { true => return; false => s.name() }) == \"a\"",
            ),
            "(call S.Label.name",
        ),
        (
            "match with block return jump arm picks waiting arm from outer guide",
            context_pick_program(
                "let _ = (match c { true => { return }; false => s.name() }) == \"a\"",
            ),
            "(call S.Label.name",
        ),
        (
            "if with panic never branch falls back to outer guide",
            context_pick_program("print((if c { s.name() } else { panic(\"no\") }) == \"a\")"),
            "(call S.Label.name",
        ),
    ];
    assert_pick_clean_rows(&rows);
}

const CONTEXT_PICK_NO_AMBIG_SRC: &str = "\
struct B {
    fn opt<T>(self, _c: bool) -> T? { None }
}
fn id<T>(x: T) -> T { x }
fn main() {
    let b = B()
    let _ = [id(b.opt(true))]
}
";

const CONTEXT_PICK_BOUND_EDGE_DECLS: &str = "\
interface Label {
    fn get(self, x: i64) -> i64?
    fn none<T>(self) -> T?
    fn dup(self) -> string
}
interface Code {
    fn get(self, x: i64) -> [i64]
    fn none<T>(self) -> [T]
    fn dup(self) -> string
}
";

fn context_picked_method_edge_error_rows() -> Vec<(&'static str, String, &'static [Code])> {
    let bound_case = |body: &str| {
        format!(
            "{CONTEXT_PICK_BOUND_EDGE_DECLS}fn f<T: Label & Code>(x: T) -> bool {{ {body} }}\nfn main() {{}}\n"
        )
    };
    vec![
        (
            "comparison chain with None operand and waiting call reports mismatch on None",
            context_pick_program("let _ = None < 1 < s.name()"),
            &[Code::Mismatch],
        ),
        (
            "coalesce under disagreeing required type does not pick from lhs",
            context_pick_program("let _: bool = o ?? s.name()"),
            &[Code::Ambiguous],
        ),
        (
            "two-param generic call leaving second param open reports E0050",
            context_pick_program("print(first_of(s.name(), None) == \"a\")"),
            &[Code::CannotInfer],
        ),
        (
            "mismatched return shape in guided generic call reports E0050",
            context_pick_program("print(wrap_arr(s.name()) == \"a\")"),
            &[Code::CannotInfer],
        ),
        (
            "missing written type argument on concrete ambiguous method reports unknown type",
            context_pick_control_program("let _ = s.none<Missing>() == Some(1)"),
            &[Code::UnknownType],
        ),
        (
            "missing written type argument on bound ambiguous method reports unknown type",
            bound_case("x.none<Missing>() == Some(1)"),
            &[Code::UnknownType],
        ),
        (
            "wrong arity on bound ambiguous method reports E0156",
            bound_case("x.get(1, 2) == Some(1)"),
            &[Code::Ambiguous],
        ),
        (
            "alike return types on bound ambiguous method report E0156",
            bound_case("x.dup() == \"a\""),
            &[Code::Ambiguous],
        ),
        (
            "safe call on non-optional ambiguous receiver reports non-optional safe access",
            context_pick_program("let _ = s?.name() == \"a\""),
            &[Code::SafeAccessNotOptional],
        ),
        (
            "primitive receiver on ambiguous method name reports missing member",
            context_pick_program("let _ = 1.name() == \"a\""),
            &[Code::NoMember],
        ),
        (
            "empty block inside id reports cannot compare unit with string",
            context_pick_program("let _ = id({}) == \"a\""),
            &[Code::NoValue],
        ),
        (
            "conflicting early array members leave waiting method unpicked",
            context_pick_program("let _ = [1, \"a\", s.name()]"),
            &[Code::Mismatch, Code::Ambiguous],
        ),
        (
            "unit early array member leaves waiting method unpicked",
            context_pick_program("let _ = [s.name(), print(1)]"),
            &[Code::Ambiguous],
        ),
        (
            "never early array member leaves waiting method unpicked",
            context_pick_program("let _ = [s.name(), panic(\"no\")]"),
            &[Code::Ambiguous, Code::NoValue],
        ),
        (
            "unambiguous generic method in untyped array reports E0050 via fast path",
            CONTEXT_PICK_NO_AMBIG_SRC.to_string(),
            &[Code::CannotInfer],
        ),
    ]
}

#[test]
fn context_picked_method_edge_errors_should_report_expected_codes() {
    for (row, src, expected) in context_picked_method_edge_error_rows() {
        let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
        let found: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(found, expected, "row `{row}`: {ds:?}");
    }
}

#[test]
fn pick_join_table_state_should_save_restore_and_keep_first_entry() {
    with_checker("fn main() {}\n", |c| {
        let s1 = Span::new(1, 2);
        let s2 = Span::new(3, 4);
        let s3 = Span::new(5, 6);
        c.record_pick_join_ty(s1, Some(Type::I64));
        c.record_pick_join_ty(s1, Some(Type::STRING));
        c.record_pick_join_ty(s2, None);
        assert_eq!(c.table_state.pick_join_tys.get(&s1), Some(&Type::I64));
        assert_eq!(c.table_state.pick_join_tys.get(&s2), None);
        assert_eq!(c.table_state.pick_join_log, vec![s1]);

        c.table_state.pick_guide = Some((s1, Type::I64, PickMode::AllowOptional));
        let mark = c.table_state.take_for_speculation();
        assert_eq!(c.table_state.pick_guide, None);
        c.record_pick_join_ty(s3, Some(Type::STRING));
        assert_eq!(c.table_state.pick_join_tys.get(&s3), Some(&Type::STRING));

        c.table_state.restore(mark);
        assert_eq!(c.table_state.pick_join_tys.get(&s3), None);
        assert_eq!(c.table_state.pick_join_tys.get(&s1), Some(&Type::I64));
        assert_eq!(
            c.table_state.pick_guide,
            Some((s1, Type::I64, PickMode::AllowOptional))
        );
    });
}

/// Shared declarations for the join-pick ordering, guide, and operator tests.
const PICK_FIX_ROUND_ONE_DECLS: &str = "\
interface Label {
    fn name(self) -> string
    fn val(self) -> u8
    fn none<T>(self) -> T?
}
interface Code {
    fn name(self) -> i64
    fn val(self) -> i64
    fn none<T>(self) -> [T]
}
struct S {}
extend S: Label {
    fn name(self) -> string { \"a\" }
    fn val(self) -> u8 { 1 }
    fn none<T>(self) -> T? { None }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
    fn val(self) -> i64 { 2 }
    fn none<T>(self) -> [T] { [] }
}
struct Foo {
    fn name(self) -> string { \"foo\" }
}
struct Box<T> {
    v: T
}
struct Rh {
    fn opt<T>(self, x: T?) -> T { x ?? panic(\"no\") }
}
fn id<T>(x: T) -> T { x }
fn pick<T>(a: T, b: T) -> T { a }
fn pick_box<T>(a: [[T]], b: [[T]]) -> [[T]] { a }
fn opt<T>(x: T?) -> T { x ?? panic(\"no\") }
fn opt_wrap<T>(x: T) -> T? { Some(x) }
fn f_str(x: string) -> string { x }
fn set_opt(mut dst: string?) -> string {
    dst = Some(\"hi\")
    \"a\"
}
fn set_opt_i64(mut dst: string?) -> i64 {
    dst = Some(\"hi\")
    1
}
";

fn pick_fix_round_one_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{PICK_FIX_ROUND_ONE_DECLS}fn main() {{\n    let s = S()\n    let foo = Foo()\n    let rh: Rh? = Some(Rh())\n    let c = [1].len() == 1\n    let k: i64 = 0\n    let u: u8 = 1\n    let o: string? = Some(\"a\")\n    let o2: string?? = Some(Some(\"a\"))\n    let oi: i64? = Some(1)\n    let oi2: i64?? = Some(Some(1))\n    {body}\n}}\n"
    )
}

#[test]
fn pick_scan_should_not_prematurely_check_blocks_before_earlier_effects() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "array with if condition settling optional local",
            "let mut x = None\nlet _ = [if { x = Some(\"hi\"); true } { let n = x?.len(); print(n ?? 0); \"a\" } else { \"b\" }, \"c\"]",
            "(if ",
        ),
        (
            "equality with if condition settling optional local",
            "let mut x = None\nlet _ = (if { x = Some(\"hi\"); true } { let n = x?.len(); print(n ?? 0); \"a\" } else { \"b\" }) == \"c\"",
            "(if ",
        ),
        (
            "nested if with inner condition settling optional local",
            "let mut x = None\nlet _ = if c { if { x = Some(\"hi\"); true } { let n = x?.len(); print(n ?? 0); \"a\" } else { \"b\" } } else { \"c\" }",
            "(if ",
        ),
        (
            "array with if condition pushing to open array local",
            "let mut xs = []\nlet _ = [if { xs.push(\"hi\"); true } { print(xs[0].len()); \"a\" } else { \"b\" }, \"c\"]",
            "(if ",
        ),
        (
            "array with earlier element settling optional local for later block",
            "let mut x = None\nlet _ = [set_opt(mut x), { let n = x?.len(); print(n ?? 0); \"b\" }]",
            "(call set_opt",
        ),
        (
            "addition with left operand settling optional local for right block",
            "let mut x = None\nlet _ = set_opt(mut x) + { let n = x?.len(); print(n ?? 0); \"b\" }",
            "(call set_opt",
        ),
        (
            "comparison with left operand settling optional local for right block",
            "let mut x = None\nlet _ = set_opt_i64(mut x) < { let n = x?.len(); print(n ?? 0); 2 }",
            "(call set_opt_i64",
        ),
        (
            "array with earlier element settling optional local for later if let",
            "let mut x = None\nlet _ = [set_opt(mut x), if let Some(_) = Some(1) { let n = x?.len(); print(n ?? 0); \"b\" } else { \"c\" }]",
            "(call set_opt",
        ),
        (
            "array with earlier element settling optional local for later match",
            "let mut x = None\nlet _ = [set_opt(mut x), match k { 0 => { let n = x?.len(); print(n ?? 0); \"b\" }; _ => \"c\" }]",
            "(call set_opt",
        ),
        (
            "array with earlier element settling local before waiting block",
            "let mut x = None\nlet _ = [set_opt(mut x), { let n = x?.len(); print(n ?? 0); s.name() }]",
            "(call S.Label.name",
        ),
        (
            "array with if condition settling local before waiting then branch",
            "let mut x = None\nlet _ = [if { x = Some(\"hi\"); true } { let n = x?.len(); print(n ?? 0); s.name() } else { \"b\" }, \"c\"]",
            "(call S.Label.name",
        ),
        (
            "generic pick with if condition settling optional local",
            "let mut x = None\nlet _ = pick(if { x = Some(\"hi\"); true } { let n = x?.len(); print(n ?? 0); \"a\" } else { \"b\" }, \"c\")",
            "(call pick<string>",
        ),
        (
            "array with if condition mutating local and calling ambiguous method",
            "let mut x = None\nlet _ = [if { x = Some(\"hi\"); s.name() == \"a\" } { let n = x?.len(); print(n ?? 0); s.name() } else { \"b\" }, \"c\"]",
            "(call S.Label.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, pick_fix_round_one_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn late_argument_with_open_int_and_pick_guide_should_keep_guide() {
    with_prelude();
    let rows: &[(&str, &str)] = &[
        (
            "pick open int then waiting call equals u8",
            "print(pick(1, s.val()) == u)",
        ),
        (
            "pick waiting call then open int equals u8",
            "print(pick(s.val(), 1) == u)",
        ),
        (
            "array join of pick with open int and u8",
            "let _ = [pick(1, s.val()), u]",
        ),
        (
            "if join of pick with open int and u8",
            "let _ = if c { pick(1, s.val()) } else { u }",
        ),
        (
            "pick array of open int and array of waiting call equals u8 array",
            "print(pick([1], [s.val()]) == [u])",
        ),
        (
            "pick_box nested array of open int and waiting call equals nested u8 array",
            "print(pick_box([[1]], [[s.val()]]) == [[u]])",
        ),
        (
            "pick nested array of open int then waiting call equals nested u8 array",
            "print(pick([[1]], [[s.val()]]) == [[u]])",
        ),
        (
            "pick nested array of waiting call then open int equals nested u8 array",
            "print(pick([[s.val()]], [[1]]) == [[u]])",
        ),
        (
            "pick Some open int then Some waiting call equals Some u8",
            "print(pick(Some(1), Some(s.val())) == Some(u))",
        ),
        (
            "pick Some waiting call then Some open int equals Some u8",
            "print(pick(Some(s.val()), Some(1)) == Some(u))",
        ),
        (
            "array join of pick Box open int then Box waiting call with Box u8",
            "let _ = [pick(Box(v: 1), Box(v: s.val())), Box(v: u)]",
        ),
        (
            "array join of pick Box waiting call then Box open int with Box u8",
            "let _ = [pick(Box(v: s.val()), Box(v: 1)), Box(v: u)]",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body)| (row, pick_fix_round_one_program(body), "(call S.Label.val"))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn guided_call_bindings_should_respect_late_optional_for_optional_guides() {
    with_prelude();
    let rows: &[(&str, &str)] = &[
        (
            "opt call equals optional string",
            "print(opt(s.name()) == o)",
        ),
        (
            "array join of opt call and optional string",
            "let _ = [opt(s.name()), o]",
        ),
        (
            "if join of opt call and optional string",
            "let _ = if c { opt(s.name()) } else { o }",
        ),
        (
            "opt call equals Some string literal",
            "print(opt(s.name()) == Some(\"a\"))",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body)| (row, pick_fix_round_one_program(body), "(call S.Label.name"))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn coalesce_with_nested_optional_required_type_should_pick() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "nested optional coalesce bare method under single optional type",
            "let x: i64? = oi2 ?? s.name()\nprint(x == None)",
            "(call S.Code.name",
        ),
        (
            "nested optional coalesce optional-returning method under single optional type",
            "let x: i64? = oi2 ?? s.none<i64>()\nprint(x == None)",
            "(call S.Label.none<i64>",
        ),
        (
            "nested optional coalesce id-wrapped method under single optional type",
            "let x: i64? = oi2 ?? id(s.name())\nprint(x == None)",
            "(call S.Code.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, pick_fix_round_one_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn string_plus_with_required_string_type_should_pick() {
    with_prelude();
    let rows: &[(&str, &str)] = &[
        (
            "typed string let over sum of two waiting calls",
            "let x: string = s.name() + s.name()\nprint(x)",
        ),
        (
            "typed optional string let over sum of two waiting calls",
            "let x: string? = s.name() + s.name()\nprint(x == None)",
        ),
        (
            "typed string let over sum of two id-wrapped waiting calls",
            "let x: string = id(s.name()) + id(s.name())\nprint(x)",
        ),
        (
            "typed string let over three-term sum of waiting calls",
            "let x: string = s.name() + s.name() + s.name()\nprint(x)",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body)| (row, pick_fix_round_one_program(body), "(call S.Label.name"))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn pick_fix_round_one_controls_should_stay_unchanged() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "array waiting block settles local before later block, unchanged",
            "let mut x = None\nlet _ = [{ x = Some(\"hi\"); s.name() }, { let n = x?.len(); print(n ?? 0); \"a\" }]",
            "(call S.Label.name",
        ),
        (
            "array unambiguous same-name method settles local before later block, unchanged",
            "let mut x = None\nlet _ = [{ x = Some(\"hi\"); foo.name() }, { let n = x?.len(); print(n ?? 0); \"b\" }]",
            "(call Foo.name",
        ),
        (
            "array typed wrapper around ambiguous method settles local, unchanged",
            "let mut x = None\nlet _ = [{ x = Some(\"hi\"); f_str(s.name()) }, { let n = x?.len(); print(n ?? 0); \"b\" }]",
            "(call S.Label.name",
        ),
        (
            "equality typed wrapper around ambiguous method settles local, unchanged",
            "let mut x = None\nlet _ = { x = Some(\"hi\"); f_str(s.name()) } == { let n = x?.len(); print(n ?? 0); \"b\" }",
            "(call S.Label.name",
        ),
        (
            "addition typed wrapper around ambiguous method settles local, unchanged",
            "let mut x = None\nlet _ = { x = Some(\"hi\"); f_str(s.name()) } + { let n = x?.len(); print(n ?? 0); \"b\" }",
            "(call S.Label.name",
        ),
        (
            "if typed wrapper around ambiguous method settles local, unchanged",
            "let mut x = None\nlet _ = if c { x = Some(\"hi\"); f_str(s.name()) } else { let n = x?.len(); print(n ?? 0); \"b\" }",
            "(call S.Label.name",
        ),
        (
            "match typed wrapper around ambiguous method settles local, unchanged",
            "let mut x = None\nlet _ = match k { 0 => { x = Some(\"hi\"); f_str(s.name()) }; _ => { let n = x?.len(); print(n ?? 0); \"b\" } }",
            "(call S.Label.name",
        ),
        (
            "pick of two int literals equals u8, unchanged",
            "print(pick(1, 2) == u)",
            "(call pick<u8>",
        ),
        (
            "unguided pick with open int and waiting call defaults to i64, unchanged",
            "let x = pick(1, s.val())\nlet _: i64 = x",
            "(call S.Code.val",
        ),
        (
            "typed optional let over id of optional-returning method, unchanged",
            "let _: i64? = id(s.none<i64>())",
            "(call S.Label.none<i64>",
        ),
        (
            "id of optional-returning method equals Some int, unchanged",
            "print(id(s.none<i64>()) == Some(1))",
            "(call S.Label.none<i64>",
        ),
        (
            "safe opt call equals optional string, unchanged",
            "print(rh?.opt(s.name()) == o)",
            "(call S.Label.name",
        ),
        (
            "opt_wrap call equals double optional string, unchanged",
            "print(opt_wrap(s.name()) == o2)",
            "(call S.Label.name",
        ),
        (
            "id of optional-returning method equals double optional i64, unchanged",
            "print(id(s.none<i64>()) == oi2)",
            "(call S.Label.none<i64>",
        ),
        (
            "single optional coalesce bare method under optional type, unchanged",
            "let x: i64? = oi ?? s.name()\nprint(x == None)",
            "(call S.Code.name",
        ),
        (
            "nested optional coalesce optional method under nested optional type, unchanged",
            "let x: i64?? = oi2 ?? s.none<i64>()\nprint(x == None)",
            "(call S.Label.none<i64>",
        ),
        (
            "string addition with concrete literal sibling, unchanged",
            "let x: string = s.name() + \"a\"\nprint(x)",
            "(call S.Label.name",
        ),
        (
            "numeric addition of two waiting calls under i64 type, unchanged",
            "let x: i64 = s.name() + s.name()\nprint(x)",
            "(call S.Code.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, pick_fix_round_one_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn guided_call_bindings_should_not_leak_table_snapshots() {
    with_prelude();
    let decls = "\
interface Label {
    fn name(self) -> string
}
interface Code {
    fn name(self) -> i64
}
struct S {}
extend S: Label {
    fn name(self) -> string { \"a\" }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
}
interface Tag {
    fn tag(self) -> i64
}
struct NoTag {}
fn id<T>(x: T) -> T { x }
fn need_tag<T: Tag>(x: T) -> i64 { x.tag() }
fn main() {
    let s = S()
";
    let line = decls.lines().count() + 1;
    let rows: &[(&str, &str, Wanted)] = &[
        (
            "overflow after guided pick",
            "let _ = id(s.name()) == \"a\"; let n = 300; let u: u8 = n; print(u)",
            (Code::IntegerDoesNotFit, (line, 42)),
        ),
        (
            "array overflow after guided pick",
            "let _ = id(s.name()) == \"a\"; let u: u8 = 1; let _ = [300, u]",
            (Code::IntegerDoesNotFit, (line, 58)),
        ),
        (
            "unsigned negation after guided pick",
            "let _ = id(s.name()) == \"a\"; let n = 1; let neg = -n; let u: u8 = neg; print(u)",
            (Code::NegatedU8, (line, 55)),
        ),
        (
            "missing interface bound after guided pick",
            "let _ = id(s.name()) == \"a\"; let mut xs = []; let _ = [need_tag(xs[0]), 1]; xs.push(NoTag())",
            (Code::NotConform, (line, 60)),
        ),
    ];
    for &(row, body, expected) in rows {
        let src = format!("{decls}    {body}\n}}\n");
        codes_row(row, &src, &[expected]);
    }
}

#[test]
fn open_required_containers_should_keep_pick_guide_in_branches_match_and_coalesce() {
    with_prelude();
    let rows: &[(&str, &str)] = &[
        (
            "if with two waiting array branches under open required array",
            "print(pick([[1]], [if c { [s.val()] } else { [s.val()] }]) == [[u]])",
        ),
        (
            "if with waiting then array branch and concrete u8 else branch",
            "print(pick([[1]], [if c { [s.val()] } else { [u] }]) == [[u]])",
        ),
        (
            "if with concrete u8 then branch and waiting else array branch",
            "print(pick([[1]], [if c { [u] } else { [s.val()] }]) == [[u]])",
        ),
        (
            "if let with two waiting array branches under open required array",
            "print(pick([[1]], [if let Some(_) = oi { [s.val()] } else { [s.val()] }]) == [[u]])",
        ),
        (
            "match with two waiting array arms under open required array",
            "print(pick([[1]], [match k { 0 => [s.val()]; _ => [s.val()] }]) == [[u]])",
        ),
        (
            "match with waiting first array arm and concrete u8 second arm",
            "print(pick([[1]], [match k { 0 => [s.val()]; _ => [u] }]) == [[u]])",
        ),
        (
            "if with two waiting Box branches under open required Box",
            "let _ = [pick([Box(v: 1)], [if c { Box(v: s.val()) } else { Box(v: s.val()) }]), [Box(v: u)]]",
        ),
        (
            "coalesce None with waiting array default under open required array",
            "print(pick([[1]], [None ?? [s.val()]]) == [[u]])",
        ),
        (
            "coalesce Some open int array with waiting array default",
            "print(pick([[1]], [Some([1]) ?? [s.val()]]) == [[u]])",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body)| (row, pick_fix_round_one_program(body), "(call S.Label.val"))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn generic_interface_conformances_should_pick_by_context() {
    with_prelude();
    let conv_bound = "\
interface Conv<T> {
    fn conv(self) -> T
}
fn id<T>(x: T) -> T { x }
fn use_conv<U: Conv<string> & Conv<i64>>(u: U) -> bool {
    id(u.conv()) == \"a\"
}
fn main() {}
";
    let conv_concrete = "\
interface Conv<T> {
    fn conv(self) -> T
}
struct S {}
extend S: Conv<string> {
    fn conv(self) -> string { \"a\" }
}
extend S: Conv<i64> {
    fn conv(self) -> i64 { 1 }
}
fn id<T>(x: T) -> T { x }
fn main() {
    let s = S()
    print(id(s.conv()) == \"a\")
}
";
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "bounded generic interface param with no extend blocks",
            conv_bound.to_string(),
            "(call Conv<string>.conv",
        ),
        (
            "concrete struct with two generic interface conformances",
            conv_concrete.to_string(),
            "(call S.Conv<string>.conv",
        ),
    ];
    assert_pick_clean_rows(&rows);
}

#[test]
fn three_interface_and_bounded_ambiguity_should_pick_by_context() {
    with_prelude();
    let three_decls = "\
interface Label {
    fn name(self) -> string
    fn none<T>(self) -> T?
}
interface Code {
    fn name(self) -> i64
    fn none<T>(self) -> [T]
}
interface Tag {
    fn name(self) -> bool
}
struct S {}
extend S: Label {
    fn name(self) -> string { \"a\" }
    fn none<T>(self) -> T? { None }
}
extend S: Code {
    fn name(self) -> i64 { 2 }
    fn none<T>(self) -> [T] { [] }
}
extend S: Tag {
    fn name(self) -> bool { true }
}
fn id<T>(x: T) -> T { x }
fn pick<T>(a: T, b: T) -> T { a }
fn f_str(x: string) -> string { x }
";
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "concrete struct with three ambiguous interfaces",
            format!(
                "{three_decls}fn main() {{\n    let s = S()\n    let _ = [id(s.name()), \"a\"]\n}}\n"
            ),
            "(call S.Label.name",
        ),
        (
            "bounded param with three ambiguous interfaces",
            format!(
                "{three_decls}fn use_three<U: Label & Code & Tag>(u: U) -> bool {{\n    id(u.name()) == \"a\"\n}}\nfn main() {{}}\n"
            ),
            "(call Label.name",
        ),
        (
            "bounded param direct sibling call",
            format!(
                "{three_decls}fn use_pick<U: Label & Code>(u: U) -> string {{\n    pick(u.name(), \"a\")\n}}\nfn main() {{}}\n"
            ),
            "(call Label.name",
        ),
        (
            "bounded param late sibling call ordered after concrete call",
            format!(
                "{three_decls}fn use_pick_late<U: Label & Code>(u: U) -> string {{\n    pick(u.name(), f_str(u.name()))\n}}\nfn main() {{}}\n"
            ),
            "(call Label.name",
        ),
        (
            "bounded param optional-returning generic method in equality",
            format!(
                "{three_decls}fn use_none<U: Label & Code>(u: U) -> bool {{\n    id(u.none<i64>()) == Some(1)\n}}\nfn main() {{}}\n"
            ),
            "(call Label.none<i64>",
        ),
        (
            "bounded param optional-returning generic method under required optional",
            format!(
                "{three_decls}fn use_none_req<U: Label & Code>(u: U) -> i64? {{\n    let b: i64? = id(u.none<i64>())\n    b\n}}\nfn main() {{}}\n"
            ),
            "(call Label.none<i64>",
        ),
    ];
    assert_pick_clean_rows(&rows);
}

#[test]
fn guided_call_bindings_should_fall_back_to_optional_payload_for_late_optional() {
    with_prelude();
    let src = format!(
        "{PICK_FIX_ROUND_ONE_DECLS}fn opt_to_arr<T>(x: T?) -> [T] {{ [] }}\nfn main() {{\n    let s = S()\n    let o: [i64]? = None\n    let _ = [opt_to_arr(s.none<i64>()), o]\n}}\n"
    );
    assert_pick_clean_rows(&[(
        "late optional call returning array guided by optional array sibling",
        src,
        "(call S.Label.none<i64>",
    )]);
}

#[test]
fn member_walk_control_edges_should_preserve_effects_and_pick_waiting() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "if with jumping then branch settles local in condition before waiting else",
            "let mut x = None\nlet _ = [if { x = Some(\"hi\"); true } { return } else { let n = x?.len(); print(n ?? 0); s.name() }, \"c\"]",
            "(call S.Label.name",
        ),
        (
            "if let with concrete then branch and waiting else branch",
            "let _ = [if let Some(_) = Some(1) { \"a\" } else { s.name() }, \"b\"]",
            "(call S.Label.name",
        ),
        (
            "if let with waiting then branch and jumping else branch",
            "let _ = [if let Some(_) = Some(1) { s.name() } else { return }, \"b\"]",
            "(call S.Label.name",
        ),
        (
            "if let with jumping then branch and waiting else branch",
            "let _ = [if let Some(_) = Some(1) { return } else { s.name() }, \"b\"]",
            "(call S.Label.name",
        ),
        (
            "match with block arms where first arm is concrete and second waits",
            "let _ = [match k { 0 => { \"a\" }; _ => { s.name() } }, \"b\"]",
            "(call S.Label.name",
        ),
        (
            "match with block arms where first arm jumps and second waits",
            "let _ = [match k { 0 => { return }; _ => { s.name() } }, \"b\"]",
            "(call S.Label.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, pick_fix_round_one_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn closed_early_member_should_override_conflicting_outer_pick_guide() {
    with_prelude();
    let body_line = pick_fix_round_one_program("").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "if with concrete string branch overrides conflicting int outer guide",
            "let _ = [if c { \"a\" } else { s.name() }, 1]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
        (
            "string plus with concrete left operand overrides conflicting int outer guide",
            "let _ = [\"a\" + s.name(), 1]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &pick_fix_round_one_program(body), expected);
    }
    let clean = [(
        "if with concrete u8 branch overrides open int outer guide",
        pick_fix_round_one_program("let _ = [if c { u } else { s.val() }, 1]"),
        "(call S.Label.val",
    )];
    assert_pick_clean_rows(&clean);
}

#[test]
fn unguided_generic_and_unit_pick_edges_should_report_expected_errors() {
    with_prelude();
    let body_line = pick_fix_round_one_program("").lines().count() - 1;
    let rows: &[(&str, String, &[Wanted])] = &[
        (
            "array of two unguided id calls on ambiguous method reports E0050 on each id",
            pick_fix_round_one_program("let _ = [id(s.name()), id(s.name())]"),
            &[
                (Code::CannotInfer, (body_line, 14)),
                (Code::CannotInfer, (body_line, 28)),
            ],
        ),
        (
            "non-member id of non-ambiguous open generic method reports E0050 on id",
            pick_fix_round_one_program("let r = Rh(); let _ = id(r.opt(None))"),
            &[(Code::CannotInfer, (body_line, 27))],
        ),
        (
            "bounded ambiguous method inside unguided id reports E0050 on id",
            format!(
                "{PICK_FIX_ROUND_ONE_DECLS}fn use_fail<U: Label & Code>(u: U) {{\n    let _ = id(u.name())\n}}\nfn main() {{}}\n"
            ),
            &[(
                Code::CannotInfer,
                (PICK_FIX_ROUND_ONE_DECLS.lines().count() + 2, 13),
            )],
        ),
        (
            "pick with failing if condition reports single unknown name error",
            pick_fix_round_one_program("let _ = pick(if nope { s.name() } else { \"a\" }, \"b\")"),
            &[(Code::BindingNotFound, (body_line, 21))],
        ),
        (
            "array with pick and failing if condition reports single unknown name error",
            pick_fix_round_one_program(
                "let _ = [pick(if nope { s.name() } else { \"a\" }, \"b\"), \"c\"]",
            ),
            &[(Code::BindingNotFound, (body_line, 22))],
        ),
        (
            "unit early array element leaves waiting method ambiguous",
            pick_fix_round_one_program("let _ = [print(1), s.name()]"),
            &[(Code::Ambiguous, (body_line, 26))],
        ),
        (
            "unit early array element leaves waiting id call unguided",
            pick_fix_round_one_program("let _ = [print(1), id(s.name())]"),
            &[(Code::CannotInfer, (body_line, 24))],
        ),
        (
            "unit early if branch does not override string outer pick guide",
            pick_fix_round_one_program("let _ = [if c { print(1) } else { s.name() }, \"a\"]"),
            &[(Code::NoValue, (body_line, 21))],
        ),
    ];
    for (row, src, expected) in rows {
        codes_row(row, src, expected);
    }
}

#[test]
fn operator_and_coalesce_pick_edges_should_report_expected_errors() {
    with_prelude();
    let body_line = pick_fix_round_one_program("").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "plus of two waiting calls under bool context leaves both ambiguous",
            "let x: bool = s.name() + s.name()",
            &[
                (Code::Ambiguous, (body_line, 21)),
                (Code::Ambiguous, (body_line, 32)),
            ],
        ),
        (
            "u8 required sum reports overflow on out-of-range left literal",
            "let v: u8 = 300 + 1",
            &[(Code::IntegerDoesNotFit, (body_line, 17))],
        ),
        (
            "u8 required sum reports overflow on both out-of-range literals",
            "let v: u8 = 300 + 400",
            &[
                (Code::IntegerDoesNotFit, (body_line, 17)),
                (Code::IntegerDoesNotFit, (body_line, 23)),
            ],
        ),
        (
            "u8 required nested sum reports overflow on inner literal",
            "let v: u8 = (1 + 300) + 1",
            &[(Code::IntegerDoesNotFit, (body_line, 22))],
        ),
        (
            "u8 required nested sum reports overflow on inner and outer literals",
            "let v: u8 = (1 + 300) + 400",
            &[
                (Code::IntegerDoesNotFit, (body_line, 22)),
                (Code::IntegerDoesNotFit, (body_line, 29)),
            ],
        ),
        (
            "double optional u8 coalesce reports overflow on u8 default",
            "let n: u8?? = None; let x: u8? = n ?? 300",
            &[(Code::IntegerDoesNotFit, (body_line, 43))],
        ),
        (
            "single optional u8 coalesce under optional u8 reports overflow on default",
            "let n1: u8? = None; let x: u8? = n1 ?? 300",
            &[(Code::IntegerDoesNotFit, (body_line, 44))],
        ),
        (
            "single optional u8 coalesce under string reports mismatch rather than u8 overflow",
            "let n1: u8? = None; let x: string = n1 ?? 300",
            &[(Code::Mismatch, (body_line, 41))],
        ),
        (
            "double optional u8 coalesce under optional string blames lhs",
            "let n2: u8?? = None; let x: string? = n2 ?? 1",
            &[(Code::Mismatch, (body_line, 43))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &pick_fix_round_one_program(body), expected);
    }
}

const OPTIONAL_GUIDE_PICK_DECLS: &str = "\
interface OptOnly {
    fn dual(self) -> string?
}
interface PlainOnly {
    fn dual(self) -> string
}
interface OptInt {
    fn inum(self) -> i64?
    fn f(self) -> i64?
}
interface PlainInt {
    fn inum(self) -> i64
}
interface Str {
    fn f(self) -> string
}
struct S {}
extend S: OptOnly {
    fn dual(self) -> string? { Some(\"a\") }
}
extend S: PlainOnly {
    fn dual(self) -> string { \"a\" }
}
extend S: OptInt {
    fn inum(self) -> i64? { Some(1) }
    fn f(self) -> i64? { Some(1) }
}
extend S: PlainInt {
    fn inum(self) -> i64 { 1 }
}
extend S: Str {
    fn f(self) -> string { \"a\" }
}
";

fn optional_guide_pick_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{OPTIONAL_GUIDE_PICK_DECLS}fn main() {{\n    let s = S()\n    let c = [1].len() == 1\n    let o: string? = Some(\"a\")\n    let oi: i64? = Some(1)\n    {body}\n}}\n"
    )
}

#[test]
fn self_settling_nested_joins_should_guide_pure_waiting_siblings() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "else-if chain with concrete final else",
            "let _ = if c { s.name() } else if c { s.name() } else { \"a\" }",
            "(call S.Label.name",
        ),
        (
            "else-if chain with concrete middle branch",
            "let _ = if c { s.name() } else if c { \"a\" } else { s.name() }",
            "(call S.Label.name",
        ),
        (
            "if let then branch beside self-settling else-if chain",
            "let _ = if let Some(r) = os { r.name() } else if c { s.name() } else { \"a\" }",
            "(call S.Label.name",
        ),
        (
            "if let scoped local inside nested if beside self-settling else-if chain",
            "let _ = if let Some(r) = os { if c { r.name() } else { r.name() } } else if c { s.name() } else { \"a\" }",
            "(call S.Label.name",
        ),
        (
            "block scoped local inside nested if beside self-settling if",
            "let _ = [{ let r = s; if c { r.name() } else { r.name() } }, if c { s.name() } else { \"a\" }]",
            "(call S.Label.name",
        ),
        (
            "match arm scoped local inside nested if beside self-settling arm",
            "let _ = match os { Some(r) => if c { r.name() } else { r.name() }; None => if c { s.name() } else { \"a\" } }",
            "(call S.Label.name",
        ),
        (
            "equality with waiting left and self-settling sum right",
            "print(s.name() == s.name() + 1)",
            "(call S.Code.name",
        ),
        (
            "equality with waiting left and self-settling if right",
            "print(s.name() == (if c { s.name() } else { \"a\" }))",
            "(call S.Label.name",
        ),
        (
            "equality with waiting array left and self-settling array right",
            "print([s.name()] == [s.name(), \"a\"])",
            "(call S.Label.name",
        ),
        (
            "equality with waiting left and self-settling coalesce right",
            "print(s.name() == (o ?? s.name()))",
            "(call S.Label.name",
        ),
        (
            "array with waiting element before self-settling sum",
            "let _ = [s.name(), s.name() + 1]",
            "(call S.Code.name",
        ),
        (
            "array with self-settling sum before waiting element",
            "let _ = [s.name() + 1, s.name()]",
            "(call S.Code.name",
        ),
        (
            "match with waiting arms around self-settling if arm",
            "let _ = match k { 0 => s.name(); 1 => if c { s.name() } else { \"a\" }; _ => s.name() }",
            "(call S.Label.name",
        ),
        (
            "addition with waiting left and self-settling product right",
            "let _ = s.name() + (s.name() * 1)",
            "(call S.Code.name",
        ),
        (
            "comparison with waiting left and self-settling sum right",
            "print(s.name() < (s.name() + 1))",
            "(call S.Code.name",
        ),
        (
            "array with None coalesce before self-settling optional coalesce",
            "let _ = [None ?? s.name(), o ?? s.name()]",
            "(call S.Label.name",
        ),
        (
            "array with pure waiting generic id before self-settling generic pick",
            "let _ = [id(s.name()), pick(s.name(), \"a\")]",
            "(call S.Label.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, context_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn arithmetic_and_negation_should_peel_optional_outer_pick_guides() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "string sum compared with optional string",
            "print((s.dual() + s.dual()) == o)",
            "(call S.PlainOnly.dual",
        ),
        (
            "int sum compared with optional int",
            "print((s.inum() + s.inum()) == oi)",
            "(call S.PlainInt.inum",
        ),
        (
            "array join of int sum with optional int",
            "let _ = [s.inum() + s.inum(), oi]",
            "(call S.PlainInt.inum",
        ),
        (
            "if join of int sum with optional int",
            "let _ = if c { s.inum() + s.inum() } else { oi }",
            "(call S.PlainInt.inum",
        ),
        (
            "negated method compared with optional int",
            "print(-s.inum() == oi)",
            "(call S.PlainInt.inum",
        ),
        (
            "array join of negated method with optional int",
            "let _ = [-s.inum(), oi]",
            "(call S.PlainInt.inum",
        ),
        (
            "if join of negated method with optional int",
            "let _ = if c { -s.inum() } else { oi }",
            "(call S.PlainInt.inum",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, optional_guide_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);

    let body_line = optional_guide_pick_program("").lines().count() - 1;
    let err_rows: &[(&str, &str, &[Wanted])] = &[
        (
            "negated optional-int method compared with int stays ambiguous",
            "print(-s.f() == 1)",
            &[(Code::Ambiguous, (body_line, 14))],
        ),
        (
            "negated optional-int method compared with optional int stays ambiguous",
            "print(-s.f() == oi)",
            &[(Code::Ambiguous, (body_line, 14))],
        ),
    ];
    for &(row, body, expected) in err_rows {
        codes_row(row, &optional_guide_pick_program(body), expected);
    }
}

#[test]
fn final_fix_round_one_controls_should_stay_unchanged() {
    with_prelude();
    let context_rows: &[(&str, &str, &str)] = &[
        (
            "else-if chain with concrete first branch, unchanged",
            "let _ = if c { \"a\" } else if c { s.name() } else { s.name() }",
            "(call S.Label.name",
        ),
        (
            "nested array with open int and waiting call beside u8 array, unchanged",
            "let _ = [[1, s.val()], [u]]",
            "(call S.Label.val",
        ),
        (
            "array with self-settling else-if chain beside u8 element, unchanged",
            "let _ = [if c { s.val() } else if c { s.val() } else { 1 }, u]",
            "(call S.Label.val",
        ),
        (
            "equality with self-settling sum left and waiting right, unchanged",
            "print(s.name() + 1 == s.name())",
            "(call S.Code.name",
        ),
        (
            "equality with self-settling if left and waiting right, unchanged",
            "print((if c { s.name() } else { \"a\" }) == s.name())",
            "(call S.Label.name",
        ),
        (
            "equality with self-settling array left and waiting array right, unchanged",
            "print([s.name(), \"a\"] == [s.name()])",
            "(call S.Label.name",
        ),
        (
            "equality with self-settling coalesce left and waiting right, unchanged",
            "print((o ?? s.name()) == s.name())",
            "(call S.Label.name",
        ),
        (
            "array block with self-settling if preserves earlier effect, unchanged",
            "let mut x = None\nlet _ = [{ x = Some(\"hi\"); if c { s.name() } else { \"a\" } }, { let n = x?.len(); print(n ?? 0); \"b\" }]",
            "(call S.Label.name",
        ),
    ];
    let mut built: Vec<(&str, String, &str)> = context_rows
        .iter()
        .map(|&(row, body, call)| (row, context_pick_program(body), call))
        .collect();
    built.push((
        "optional string let over waiting string sum, unchanged",
        optional_guide_pick_program("let x: string? = s.dual() + s.dual()\nprint(x == None)"),
        "(call S.PlainOnly.dual",
    ));
    built.push((
        "optional int let over waiting int sum, unchanged",
        optional_guide_pick_program("let x: i64? = s.inum() + s.inum()\nprint(x == None)"),
        "(call S.PlainInt.inum",
    ));
    assert_pick_clean_rows(&built);

    let body_line = context_pick_program("").lines().count() - 1;
    codes_row(
        "equality with if branch holding None stays ambiguous, unchanged",
        &context_pick_program("print(s.name() == (if c { s.name() } else { None }))"),
        &[
            (Code::Ambiguous, (body_line, 13)),
            (Code::Ambiguous, (body_line, 33)),
        ],
    );
}

const SELF_SETTLING_HELPER_DECLS: &str = "\
struct Helper {
    fn pick_m<T>(self, a: T, _b: T) -> T { a }
}
";

fn self_settling_pick_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{CONTEXT_PICK_DECLS}{SELF_SETTLING_HELPER_DECLS}fn main() {{\n    let s = S(v: 1)\n    let k: i64 = 7\n    let u: u8 = 1\n    let o: string? = Some(\"a\")\n    let oi: i64? = Some(1)\n    let h = Helper()\n    let c = [1].len() == 1\n    let d = [1].len() == 1\n    {body}\n}}\n"
    )
}

const SELF_SETTLING_PICK_ROWS: &[(&str, &str, &str)] = &[
    (
        "if with two self-settling branches checks then first to guide else",
        "let _ = if c { if d { s.val() } else { u } } else { if d { s.val() } else { 1 } }",
        "(call S.Label.val",
    ),
    (
        "if with self-settling then branch guides pure-waiting else branch",
        "let _ = if c { if d { s.name() } else { \"a\" } } else { s.name() }",
        "(call S.Label.name",
    ),
    (
        "equality with two self-settling sides checks left first to guide right",
        "print((if c { s.val() } else { u }) == (if c { s.val() } else { 1 }))",
        "(call S.Label.val",
    ),
    (
        "array fill with pure-waiting value waits for self-settling array fill sibling",
        "let _ = [[s.name(); 1], [if c { s.name() } else { \"a\" }; 1]]",
        "(call S.Label.name",
    ),
    (
        "if let with jumping then branch and waiting else is pure-waiting",
        "let _ = [if let Some(_) = oi { return } else { s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "if let with None then branch and waiting else is pure-waiting",
        "let _ = [if let Some(_) = oi { None } else { s.name() }, o ?? s.name()]",
        "(call S.Label.name",
    ),
    (
        "if let with concrete then and waiting else settles pure-waiting sibling",
        "let _ = [s.name(), if let Some(_) = oi { \"a\" } else { s.name() }]",
        "(call S.Label.name",
    ),
    (
        "if let with waiting then and concrete else settles pure-waiting sibling",
        "let _ = [s.name(), if let Some(_) = oi { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "if let with two waiting branches is pure-waiting",
        "let _ = [if let Some(_) = oi { s.name() } else { s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "if let with waiting then and jumping else is pure-waiting",
        "let _ = [if let Some(_) = oi { s.name() } else { return }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "if let with waiting then and None else is pure-waiting",
        "let _ = [if let Some(_) = oi { s.name() } else { None }, o ?? s.name()]",
        "(call S.Label.name",
    ),
    (
        "match with block-jump arm and waiting arm is pure-waiting",
        "let _ = [match k { 0 => { return }; _ => s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "match with bare-jump arm and waiting arm is pure-waiting",
        "let _ = [match k { 0 => return; _ => s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "match with None arm and waiting arm is pure-waiting",
        "let _ = [match k { 0 => None; _ => s.name() }, o ?? s.name()]",
        "(call S.Label.name",
    ),
    (
        "match with concrete block arm and waiting arm settles pure-waiting sibling",
        "let _ = [s.name(), match k { 0 => { \"a\" }; _ => s.name() }]",
        "(call S.Label.name",
    ),
    (
        "match with concrete expr arm and waiting arm settles pure-waiting sibling",
        "let _ = [s.name(), match k { 0 => \"a\"; _ => s.name() }]",
        "(call S.Label.name",
    ),
    (
        "match with two waiting arms is pure-waiting",
        "let _ = [match k { 0 => s.name(); _ => s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "negated waiting call waits for self-settling negated sum",
        "let _ = [-s.name(), -(s.name() + 1)]",
        "(call S.Code.name",
    ),
    (
        "sum of two waiting calls waits for self-settling sum with literal",
        "let _ = [s.name() + s.name(), s.name() + 1]",
        "(call S.Code.name",
    ),
    (
        "generic call with None and wrapped waiting call resolves beside optional",
        "let _ = [pick(None, mk_opt(s.name())), o]",
        "(call S.Label.name",
    ),
    (
        "generic method with None and wrapped waiting call resolves beside optional",
        "let _ = [h.pick_m(None, mk_opt(s.name())), o]",
        "(call S.Label.name",
    ),
    (
        "generic method with None and wrapped waiting call waits for self-settling sibling",
        "let _ = [h.pick_m(None, mk_opt(s.name())), Some(o ?? s.name())]",
        "(call S.Label.name",
    ),
    (
        "generic method with waiting and concrete args settles pure-waiting sibling",
        "let _ = [s.name(), h.pick_m(s.name(), \"a\")]",
        "(call S.Label.name",
    ),
];

#[test]
fn self_settling_tier_and_pure_wait_cases_should_resolve() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = SELF_SETTLING_PICK_ROWS
        .iter()
        .map(|&(row, body, call)| (row, self_settling_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

const MULTI_PARAM_PICK_DECLS: &str = "\
struct Pair<A, B> {
    a: A
    b: B
}
enum Two<A, B> {
    Both(A, B)
}
struct Helper {
    fn pair_m<A, B>(self, a: A, b: B) -> Pair<A, B> { Pair(a: a, b: b) }
}
fn mk_pair<A, B>(a: A, b: B) -> Pair<A, B> { Pair(a: a, b: b) }
fn triple<A, B>(a1: A, _a2: A, b: B) -> Pair<A, B> { Pair(a: a1, b: b) }
fn open_none<T>() -> T? { None }
";

fn multi_param_pick_program(body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{CONTEXT_PICK_DECLS}{MULTI_PARAM_PICK_DECLS}fn main() {{\n    let s = S(v: 1)\n    let k: i64 = 7\n    let o: string? = Some(\"a\")\n    let h = Helper()\n    let c = [1].len() == 1\n    let d = [1].len() == 1\n    {body}\n}}\n"
    )
}

const MULTI_PARAM_PICK_ROWS: &[(&str, &str, &str)] = &[
    (
        "else-if chain with concrete final mk_pair branch",
        "let _ = if c { mk_pair(s.name(), 1) } else if d { mk_pair(s.name(), 1) } else { mk_pair(\"a\", 1) }",
        "(call S.Label.name",
    ),
    (
        "else-if chain with concrete middle mk_pair branch",
        "let _ = if c { mk_pair(s.name(), 1) } else if d { mk_pair(\"a\", 1) } else { mk_pair(s.name(), 1) }",
        "(call S.Label.name",
    ),
    (
        "equality with pure-waiting Pair left and self-settling Pair right",
        "print(Pair(a: s.name(), b: 1) == (if c { Pair(a: s.name(), b: 1) } else { Pair(a: \"a\", b: 1) }))",
        "(call S.Label.name",
    ),
    (
        "equality with pure-waiting mk_pair left and self-settling mk_pair right",
        "print(mk_pair(s.name(), 1) == (if c { mk_pair(s.name(), 1) } else { mk_pair(\"a\", 1) }))",
        "(call S.Label.name",
    ),
    (
        "array with pure-waiting mk_pair before self-settling mk_pair",
        "let _ = [mk_pair(s.name(), 1), if c { mk_pair(s.name(), 1) } else { mk_pair(\"a\", 1) }]",
        "(call S.Label.name",
    ),
    (
        "array with pure-waiting Two.Both before self-settling Two.Both",
        "let _ = [Two.Both(s.name(), 1), if c { Two.Both(s.name(), 1) } else { Two.Both(\"a\", 1) }]",
        "(call S.Label.name",
    ),
    (
        "array with pure-waiting pair_m method before self-settling pair_m",
        "let _ = [h.pair_m(s.name(), 1), if c { h.pair_m(s.name(), 1) } else { h.pair_m(\"a\", 1) }]",
        "(call S.Label.name",
    ),
    (
        "array with triple settled on first param and waiting on second",
        "let _ = [triple(s.name(), \"a\", s.name()), if c { triple(s.name(), \"a\", s.name()) } else { triple(\"a\", \"b\", \"c\") }]",
        "(call S.Label.name",
    ),
];

#[test]
fn multi_param_generic_calls_should_stay_pure_waiting_for_unsettled_params() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = MULTI_PARAM_PICK_ROWS
        .iter()
        .map(|&(row, body, call)| (row, multi_param_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

const DIVERGING_AND_COMPOUND_NEUTRAL_ROWS: &[(&str, &str, &str)] = &[
    (
        "equality with panic branch left and self-settling if right",
        "print((if c { panic(\"x\") } else { s.name() }) == (if c { s.name() } else { \"a\" }))",
        "(call S.Label.name",
    ),
    (
        "equality with nested return if branch left and self-settling if right",
        "print((if c { if d { return } else { return } } else { s.name() }) == (if c { s.name() } else { \"a\" }))",
        "(call S.Label.name",
    ),
    (
        "array with panic branch if before self-settling if",
        "let _ = [if c { panic(\"x\") } else { s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "array with panic match arm before self-settling if",
        "let _ = [match k { 0 => panic(\"x\"); _ => s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "array with diverging loop branch before self-settling if",
        "let _ = [if c { loop {} } else { s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "array with nested return if branch before self-settling if",
        "let _ = [if c { if d { return } else { return } } else { s.name() }, if c { s.name() } else { \"a\" }]",
        "(call S.Label.name",
    ),
    (
        "equality with open_none coalesce left and self-settling if right",
        "print((open_none() ?? s.name()) == (if c { s.name() } else { \"a\" }))",
        "(call S.Label.name",
    ),
    (
        "equality with nested None if left and self-settling coalesce right",
        "print((if c { if d { None } else { None } } else { s.name() }) == (o ?? s.name()))",
        "(call S.Label.name",
    ),
    (
        "equality with array of None branch left and self-settling array if right",
        "print((if c { [None] } else { [s.name()] }) == (if c { [s.name()] } else { [o] }))",
        "(call S.Label.name",
    ),
    (
        "equality with id of None branch left and self-settling coalesce right",
        "print((if c { id(None) } else { s.name() }) == (o ?? s.name()))",
        "(call S.Label.name",
    ),
];

#[test]
fn diverging_and_compound_neutral_forms_should_stay_pure_waiting() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = DIVERGING_AND_COMPOUND_NEUTRAL_ROWS
        .iter()
        .map(|&(row, body, call)| (row, multi_param_pick_program(body), call))
        .collect();
    assert_pick_clean_rows(&built);

    let todo_row = "array with todo branch if before self-settling if";
    let todo_src = multi_param_pick_program(
        "let _ = [if c { todo(\"x\") } else { s.name() }, if c { s.name() } else { \"a\" }]",
    );
    let (program, ds) = checked(&todo_src);
    let codes: Vec<Code> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::TodoLeft], "row `{todo_row}`: {ds:?}");
    let printed = program
        .expect("todo branch row should lower without errors")
        .to_string();
    assert!(
        printed.contains("(call S.Label.name"),
        "row `{todo_row}`: expected `(call S.Label.name` in {printed}"
    );
}

const UNARY_NEGATION_PICK_DECLS: &str = "\
interface AI {
    fn name(self) -> i64
    fn num(self) -> i64
    fn neg_iu(self) -> i64
    fn tri(self) -> i64
    fn inum(self) -> i64
}
interface AS {
    fn name(self) -> string
    fn fnum(self) -> string
    fn tri(self) -> string
    fn opti(self) -> string
}
interface AF {
    fn fnum(self) -> f64
    fn num(self) -> f64
    fn tri(self) -> f64
}
interface AU {
    fn neg_iu(self) -> u8
}
interface AO {
    fn inum(self) -> i64?
    fn opti(self) -> i64?
}
interface Both: AI, AS {}
interface MutI {
    fn mname(mut self) -> i64
}
interface MutS {
    fn mname(mut self) -> string
}
struct S {}
extend S: AI {
    fn name(self) -> i64 { 1 }
    fn num(self) -> i64 { 2 }
    fn neg_iu(self) -> i64 { 3 }
    fn tri(self) -> i64 { 4 }
    fn inum(self) -> i64 { 5 }
}
extend S: AS {
    fn name(self) -> string { \"a\" }
    fn fnum(self) -> string { \"b\" }
    fn tri(self) -> string { \"c\" }
    fn opti(self) -> string { \"d\" }
}
extend S: AF {
    fn fnum(self) -> f64 { 1.5 }
    fn num(self) -> f64 { 2.5 }
    fn tri(self) -> f64 { 3.5 }
}
extend S: AU {
    fn neg_iu(self) -> u8 { 3 }
}
extend S: AO {
    fn inum(self) -> i64? { Some(5) }
    fn opti(self) -> i64? { Some(6) }
}
extend S: Both {}
extend S: MutI {
    fn mname(mut self) -> i64 { 7 }
}
extend S: MutS {
    fn mname(mut self) -> string { \"m\" }
}
struct NegBox {
    x: i64
    y: i64?
    z: f64
    w: f64?
}
enum NegE {
    One(i64)
    Opt(i64?)
}
fn id<T>(x: T) -> T { x }
fn take_i64(x: i64) -> i64 { x }
fn take_opt_i64(x: i64?) -> i64? { x }
fn take_f64(x: f64) -> f64 { x }
fn take_opt_f64(x: f64?) -> f64? { x }
";

fn unary_negation_pick_program(extra: &str, body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{UNARY_NEGATION_PICK_DECLS}{extra}fn main() {{\n    let s = S()\n    let os: S? = Some(s)\n    let oi: i64? = Some(1)\n    let u: u8 = 1\n    let k: i64 = 7\n    let nums: [i64] = [1, 2]\n    let c = [1].len() == 1\n    {body}\n}}\n"
    )
}

const UNARY_NEGATION_PICK_ROWS: &[(&str, &str, &str, &str)] = &[
    (
        "i64 let picks i64 over string",
        "",
        "let _x: i64 = -s.name()",
        "(call S.AI.name",
    ),
    (
        "optional i64 let picks i64 over string",
        "",
        "let _y: i64? = -s.name()",
        "(call S.AI.name",
    ),
    (
        "f64 let picks f64 over string",
        "",
        "let _z: f64 = -s.fnum()",
        "(call S.AF.fnum",
    ),
    (
        "optional f64 let picks f64 over string",
        "",
        "let _w: f64? = -s.fnum()",
        "(call S.AF.fnum",
    ),
    (
        "i64 let picks i64 over f64",
        "",
        "let _x: i64 = -s.num()",
        "(call S.AI.num",
    ),
    (
        "optional i64 let picks i64 over f64",
        "",
        "let _y: i64? = -s.num()",
        "(call S.AI.num",
    ),
    (
        "f64 let picks f64 over i64",
        "",
        "let _z: f64 = -s.num()",
        "(call S.AF.num",
    ),
    (
        "optional f64 let picks f64 over i64",
        "",
        "let _w: f64? = -s.num()",
        "(call S.AF.num",
    ),
    (
        "i64 let picks plain i64 over optional i64",
        "",
        "let _x: i64 = -s.inum()",
        "(call S.AI.inum",
    ),
    (
        "optional i64 let picks plain i64 over optional i64",
        "",
        "let _y: i64? = -s.inum()",
        "(call S.AI.inum",
    ),
    (
        "double negation under optional i64 picks plain i64 over optional i64",
        "",
        "let _z: i64? = -(-s.inum())",
        "(call S.AI.inum",
    ),
    (
        "i64 let picks i64 over u8",
        "",
        "let _x: i64 = -s.neg_iu()",
        "(call S.AI.neg_iu",
    ),
    (
        "optional i64 let picks i64 over u8",
        "",
        "let _y: i64? = -s.neg_iu()",
        "(call S.AI.neg_iu",
    ),
    (
        "i64 let resolves three-way ambiguity to i64",
        "",
        "let _x: i64 = -s.tri()",
        "(call S.AI.tri",
    ),
    (
        "f64 let resolves three-way ambiguity to f64",
        "",
        "let _z: f64 = -s.tri()",
        "(call S.AF.tri",
    ),
    (
        "mut self struct method picks i64",
        "",
        "let mut ms = S()\nlet _x: i64 = -ms.mname()",
        "(call S.MutI.mname",
    ),
    (
        "double negation under i64",
        "",
        "let _x: i64 = -(-s.name())",
        "(call S.AI.name",
    ),
    (
        "double negation under optional i64",
        "",
        "let _y: i64? = -(-s.name())",
        "(call S.AI.name",
    ),
    (
        "triple negation under i64",
        "",
        "let _x: i64 = -(-(-s.name()))",
        "(call S.AI.name",
    ),
    (
        "parenthesized operand under i64",
        "",
        "let _x: i64 = -(s.name())",
        "(call S.AI.name",
    ),
    (
        "call argument expecting i64",
        "",
        "let _ = take_i64(-s.name())",
        "(call S.AI.name",
    ),
    (
        "call argument expecting optional i64",
        "",
        "let _ = take_opt_i64(-s.name())",
        "(call S.AI.name",
    ),
    (
        "call argument expecting f64",
        "",
        "let _ = take_f64(-s.fnum())",
        "(call S.AF.fnum",
    ),
    (
        "call argument expecting optional f64",
        "",
        "let _ = take_opt_f64(-s.fnum())",
        "(call S.AF.fnum",
    ),
    (
        "function return expecting i64",
        "fn ret_i64(s: S) -> i64 { -s.name() }\n",
        "let _ = ret_i64(s)",
        "(call S.AI.name",
    ),
    (
        "function return expecting optional i64",
        "fn ret_opt_i64(s: S) -> i64? { -s.name() }\n",
        "let _ = ret_opt_i64(s)",
        "(call S.AI.name",
    ),
    (
        "function return expecting f64",
        "fn ret_f64(s: S) -> f64 { -s.fnum() }\n",
        "let _ = ret_f64(s)",
        "(call S.AF.fnum",
    ),
    (
        "assignment to i64 local",
        "",
        "let mut x: i64 = 0\nx = -s.name()",
        "(call S.AI.name",
    ),
    (
        "assignment to optional i64 local",
        "",
        "let mut x: i64? = None\nx = -s.name()",
        "(call S.AI.name",
    ),
    (
        "settled open optional local",
        "",
        "let mut x = None\nlet n: i64 = 1\nx = Some(n)\nx = -s.name()",
        "(call S.AI.name",
    ),
    (
        "settled open array local push",
        "",
        "let mut xs = []\nlet n: i64 = 1\nxs.push(n)\nxs.push(-s.name())",
        "(call S.AI.name",
    ),
    (
        "struct fields expecting i64 and optional i64",
        "",
        "let _ = NegBox(x: -s.name(), y: -s.name(), z: 1.0, w: 1.0)",
        "(call S.AI.name",
    ),
    (
        "struct fields expecting f64 and optional f64",
        "",
        "let _ = NegBox(x: 1, y: 1, z: -s.fnum(), w: -s.fnum())",
        "(call S.AF.fnum",
    ),
    (
        "enum payload expecting i64",
        "",
        "let _ = NegE.One(-s.name())",
        "(call S.AI.name",
    ),
    (
        "enum payload expecting optional i64",
        "",
        "let _ = NegE.Opt(-s.name())",
        "(call S.AI.name",
    ),
    (
        "bounded type parameter returning i64",
        "fn gen_i64<T: AI & AS>(t: T) -> i64 { -t.name() }\n",
        "let _ = gen_i64(s)",
        "(call AI.name",
    ),
    (
        "bounded type parameter returning optional i64",
        "fn gen_opt_i64<T: AI & AS>(t: T) -> i64? { -t.name() }\n",
        "let _ = gen_opt_i64(s)",
        "(call AI.name",
    ),
    (
        "dynamic any Both under i64",
        "",
        "let a: any Both = s\nlet _x: i64 = -a.name()",
        "(call AI.name",
    ),
    (
        "dynamic any Both under optional i64",
        "",
        "let a: any Both = s\nlet _y: i64? = -a.name()",
        "(call AI.name",
    ),
    (
        "negated if with method before open int literal under f64",
        "",
        "let _z: f64 = -(if c { s.num() } else { 1 })",
        "(call S.AF.num",
    ),
    (
        "negated if with open int literal before method under f64",
        "",
        "let _z: f64 = -(if c { 1 } else { s.num() })",
        "(call S.AF.num",
    ),
    (
        "negated sum with open int literal under f64",
        "",
        "let _z: f64 = -(s.num() + 1)",
        "(call S.AF.num",
    ),
    (
        "negated if under i64",
        "",
        "let _x: i64 = -(if c { s.name() } else { s.name() })",
        "(call S.AI.name",
    ),
    (
        "negated if let under i64",
        "",
        "let _x: i64 = -(if let Some(r) = os { r.name() } else { s.name() })",
        "(call S.AI.name",
    ),
    (
        "negated match under i64",
        "",
        "let _x: i64 = -(match k { 0 => s.name(); _ => s.name() })",
        "(call S.AI.name",
    ),
    (
        "negated block under i64",
        "",
        "let _x: i64 = -{ s.name() }",
        "(call S.AI.name",
    ),
    (
        "negated None coalesce under i64",
        "",
        "let _x: i64 = -(None ?? s.name())",
        "(call S.AI.name",
    ),
    (
        "negated dbg under i64",
        "",
        "let _x: i64 = -dbg(s.name())",
        "(call S.AI.name",
    ),
    (
        "negated id under i64",
        "",
        "let _x: i64 = -id(s.name())",
        "(call S.AI.name",
    ),
    (
        "negated sum under i64",
        "",
        "let _x: i64 = -(s.name() + s.name())",
        "(call S.AI.name",
    ),
    (
        "array literal expecting i64 elements",
        "",
        "let _x: [i64] = [-s.name()]",
        "(call S.AI.name",
    ),
    (
        "array literal expecting optional i64 elements",
        "",
        "let _x: [i64?] = [-s.name()]",
        "(call S.AI.name",
    ),
    (
        "array fill expecting i64 elements",
        "",
        "let _x: [i64] = [-s.name(); 2]",
        "(call S.AI.name",
    ),
    (
        "Some wrapper expecting optional i64",
        "",
        "let _x: i64? = Some(-s.name())",
        "(call S.AI.name",
    ),
    (
        "Option.Some wrapper expecting optional i64",
        "",
        "let _x: i64? = Option.Some(-s.name())",
        "(call S.AI.name",
    ),
    (
        "id wrapper expecting i64",
        "",
        "let _x: i64 = id(-s.name())",
        "(call S.AI.name",
    ),
    (
        "id wrapper expecting optional i64",
        "",
        "let _x: i64? = id(-s.name())",
        "(call S.AI.name",
    ),
    (
        "if wrapper expecting i64",
        "",
        "let _x: i64 = if c { -s.name() } else { -s.name() }",
        "(call S.AI.name",
    ),
    (
        "if wrapper expecting optional i64",
        "",
        "let _x: i64? = if c { -s.name() } else { -s.name() }",
        "(call S.AI.name",
    ),
    (
        "loop break wrapper expecting i64",
        "",
        "let _x: i64 = loop { break -s.name() }",
        "(call S.AI.name",
    ),
    (
        "array index consumer expecting i64",
        "",
        "let _ = nums[-s.name()]",
        "(call S.AI.name",
    ),
    (
        "for range bound consumer expecting i64",
        "",
        "for _i in -s.name()..1 {}",
        "(call S.AI.name",
    ),
    (
        "array fill count consumer expecting i64",
        "",
        "let _ = [1; -s.name()]",
        "(call S.AI.name",
    ),
];

#[test]
fn unary_negation_should_forward_required_outer_type_to_pick_method() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = UNARY_NEGATION_PICK_ROWS
        .iter()
        .map(|&(row, extra, body, call)| (row, unary_negation_pick_program(extra, body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn unary_negation_on_safe_call_should_pick_before_rejecting_optional() {
    with_prelude();
    let body_line = unary_negation_pick_program("", "").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "safe call under i64 picks i64 and reports optional mismatch",
            "let _x: i64 = -os?.name()",
            &[(Code::Mismatch, (body_line, 20))],
        ),
        (
            "safe call under optional i64 picks i64 and reports optional mismatch",
            "let _y: i64? = -os?.name()",
            &[(Code::Mismatch, (body_line, 21))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &unary_negation_pick_program("", body), expected);
    }
}

#[test]
fn unary_negation_pick_controls_should_stay_unchanged() {
    with_prelude();
    let body_line = unary_negation_pick_program("", "").lines().count() - 1;
    let err_rows: &[(&str, &str, &[Wanted])] = &[
        (
            "optional-returning candidate under i64 stays ambiguous, unchanged",
            "let _x: i64 = -s.opti()",
            &[(Code::Ambiguous, (body_line, 22))],
        ),
        (
            "optional-returning candidate under optional i64 stays ambiguous, unchanged",
            "let _y: i64? = -s.opti()",
            &[(Code::Ambiguous, (body_line, 23))],
        ),
        (
            "u8 required type stays ambiguous, unchanged",
            "let _x: u8 = -s.neg_iu()",
            &[(Code::Ambiguous, (body_line, 21))],
        ),
        (
            "optional u8 required type stays ambiguous, unchanged",
            "let _x: u8? = -s.neg_iu()",
            &[(Code::Ambiguous, (body_line, 22))],
        ),
        (
            "string required type stays ambiguous, unchanged",
            "let _x: string = -s.name()",
            &[(Code::Ambiguous, (body_line, 25))],
        ),
        (
            "string required type on three-way ambiguity stays ambiguous, unchanged",
            "let _x: string = -s.tri()",
            &[(Code::Ambiguous, (body_line, 25))],
        ),
        (
            "bool required type stays ambiguous, unchanged",
            "let _x: bool = -s.name()",
            &[(Code::Ambiguous, (body_line, 23))],
        ),
        (
            "double optional i64 required type stays ambiguous, unchanged",
            "let _x: i64?? = -s.name()",
            &[(Code::Ambiguous, (body_line, 24))],
        ),
        (
            "double optional f64 required type stays ambiguous, unchanged",
            "let _x: f64?? = -s.fnum()",
            &[(Code::Ambiguous, (body_line, 24))],
        ),
        (
            "unsettled open int local stays ambiguous, unchanged",
            "let mut x = None\nx = Some(1)\nx = -s.name()",
            &[(Code::Ambiguous, (body_line + 2, 12))],
        ),
        (
            "outer join u8 guide keeps E0042, unchanged",
            "let _ = [-s.neg_iu(), u]",
            &[(Code::NegatedU8, (body_line, 14))],
        ),
    ];
    for &(row, body, expected) in err_rows {
        codes_row(row, &unary_negation_pick_program("", body), expected);
    }

    let clean_rows: &[(&str, &str, &str)] = &[
        (
            "outer join with int literal picks i64, unchanged",
            "let _ = [-s.name(), 1]",
            "(call S.AI.name",
        ),
        (
            "sum of negated calls under i64 picks i64, unchanged",
            "let _x: i64 = -s.name() + -s.name()",
            "(call S.AI.name",
        ),
        (
            "sum of negated calls under optional i64 picks i64, unchanged",
            "let _x: i64? = -s.name() + -s.name()",
            "(call S.AI.name",
        ),
    ];
    let built: Vec<(&str, String, &str)> = clean_rows
        .iter()
        .map(|&(row, body, call)| (row, unary_negation_pick_program("", body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

const COALESCE_LHS_PICK_DECLS: &str = "\
interface Show {}
struct BoxS {}
extend BoxS: Show {}
interface A {
    fn opt(self) -> i64?
    fn opt2(self) -> i64?
    fn opt_iu(self) -> i64?
    fn fopt(self) -> f64?
    fn sopt(self) -> string?
    fn val(self) -> i64
    fn val_opt(self) -> i64
    fn val_dbl(self) -> i64
    fn opt_nest(self) -> i64?
    fn opt_dbl(self) -> i64??
    fn opt_tri(self) -> i64???
    fn opt_arr(self) -> [i64]?
    fn opt_u(self) -> unit?
    fn tri(self) -> i64?
    fn opt_n(self, n: i64) -> i64?
}
interface B {
    fn opt(self) -> string
    fn opt2(self) -> string?
    fn opt_iu(self) -> u8?
    fn fopt(self) -> string
    fn sopt(self) -> i64
    fn val(self) -> string
    fn val_opt(self) -> i64?
    fn val_dbl(self) -> i64??
    fn opt_nest(self) -> i64??
    fn opt_dbl(self) -> string??
    fn opt_tri(self) -> string???
    fn opt_arr(self) -> [string]?
    fn opt_u(self) -> string
    fn tri(self) -> string?
    fn opt_n(self, n: i64) -> string?
    fn mk_any(self) -> string
    fn mk_conc(self) -> string
}
interface C {
    fn tri(self) -> bool?
}
interface Conv<T> {
    fn conv(self) -> T?
}
interface OtherConv {
    fn conv(self) -> string
}
interface MkAny {
    fn mk_any(self) -> (any Show)?
}
interface MkConcrete {
    fn mk_conc(self) -> BoxS?
}
interface HasItem {
    type Item
    fn item_opt(self) -> Self.Item?
}
interface OtherItem {
    fn item_opt(self) -> string
}
struct S {}
extend S: A {
    fn opt(self) -> i64? { Some(1) }
    fn opt2(self) -> i64? { Some(1) }
    fn opt_iu(self) -> i64? { Some(1) }
    fn fopt(self) -> f64? { Some(1.0) }
    fn sopt(self) -> string? { Some(\"x\") }
    fn val(self) -> i64 { 1 }
    fn val_opt(self) -> i64 { 1 }
    fn val_dbl(self) -> i64 { 1 }
    fn opt_nest(self) -> i64? { Some(1) }
    fn opt_dbl(self) -> i64?? { Some(Some(1)) }
    fn opt_tri(self) -> i64??? { Some(Some(Some(1))) }
    fn opt_arr(self) -> [i64]? { Some([1]) }
    fn opt_u(self) -> unit? { Some(g()) }
    fn tri(self) -> i64? { Some(1) }
    fn opt_n(self, n: i64) -> i64? { Some(n) }
}
extend S: B {
    fn opt(self) -> string { \"a\" }
    fn opt2(self) -> string? { Some(\"a\") }
    fn opt_iu(self) -> u8? { Some(1) }
    fn fopt(self) -> string { \"a\" }
    fn sopt(self) -> i64 { 1 }
    fn val(self) -> string { \"a\" }
    fn val_opt(self) -> i64? { Some(1) }
    fn val_dbl(self) -> i64?? { Some(Some(2)) }
    fn opt_nest(self) -> i64?? { Some(Some(1)) }
    fn opt_dbl(self) -> string?? { Some(Some(\"a\")) }
    fn opt_tri(self) -> string??? { Some(Some(Some(\"a\"))) }
    fn opt_arr(self) -> [string]? { Some([\"a\"]) }
    fn opt_u(self) -> string { \"a\" }
    fn tri(self) -> string? { Some(\"a\") }
    fn opt_n(self, n: i64) -> string? { let _ = n; Some(\"a\") }
    fn mk_any(self) -> string { \"a\" }
    fn mk_conc(self) -> string { \"a\" }
}
extend S: C {
    fn tri(self) -> bool? { Some(true) }
}
extend S: Conv<i64> {
    fn conv(self) -> i64? { Some(1) }
}
extend S: Conv<string> {
    fn conv(self) -> string? { Some(\"a\") }
}
extend S: MkAny {
    fn mk_any(self) -> (any Show)? { Some(BoxS()) }
}
extend S: MkConcrete {
    fn mk_conc(self) -> BoxS? { Some(BoxS()) }
}
extend S: HasItem {
    type Item = i64
    fn item_opt(self) -> i64? { Some(1) }
}
extend S: OtherItem {
    fn item_opt(self) -> string { \"a\" }
}
struct UConv {}
extend UConv: Conv<i64> {
    fn conv(self) -> i64? { Some(1) }
}
extend UConv: OtherConv {
    fn conv(self) -> string { \"a\" }
}
struct BoxI { v: i64 }
enum OptE { One(i64) }
fn g() {}
fn id<T>(x: T) -> T { x }
fn first<T>(a: T, b: T) -> T { a }
fn pick<T>(a: T, b: T) -> T { a }
fn open_none<T>() -> T? { None }
fn bump<T>(mut x: T, y: T) -> T { x = y; x }
fn pair_pick<T, U>(a: T, b: U, c: T, d: U) -> T { a }
fn take_i64(x: i64) -> i64 { x }
";

fn coalesce_lhs_pick_program(extra: &str, body: &str) -> String {
    let body = body.replace('\n', "\n    ");
    format!(
        "{COALESCE_LHS_PICK_DECLS}{extra}fn main() {{\n    let s = S()\n    let os: S? = Some(s)\n    let u: u8 = 1\n    let k: i64 = 7\n    let xs: [i64] = [1, 2]\n    let c = [1].len() == 1\n    {body}\n}}\n"
    )
}

const COALESCE_LHS_PICK_ROWS: &[(&str, &str, &str, &str)] = &[
    (
        "required i64 picks optional i64 over string",
        "",
        "let _x: i64 = s.opt() ?? 1",
        "(call S.A.opt",
    ),
    (
        "required i64 picks optional i64 over optional string",
        "",
        "let _x: i64 = s.opt2() ?? 1",
        "(call S.A.opt2",
    ),
    (
        "required i64 picks optional i64 over plain i64",
        "",
        "let _x: i64 = s.val_opt() ?? 1",
        "(call S.B.val_opt",
    ),
    (
        "required i64 picks single optional i64 over double optional",
        "",
        "let _x: i64 = s.opt_nest() ?? 1",
        "(call S.A.opt_nest",
    ),
    (
        "required u8 picks optional u8 over optional i64",
        "",
        "let _x: u8 = s.opt_iu() ?? 1",
        "(call S.B.opt_iu",
    ),
    (
        "required f64 picks optional f64 over string",
        "",
        "let _: f64 = s.fopt() ?? 1.0",
        "(call S.A.fopt",
    ),
    (
        "f64 array join with coalesce first picks optional f64",
        "",
        "let _ = [s.fopt() ?? 1.0, 2.0]",
        "(call S.A.fopt",
    ),
    (
        "f64 array join with coalesce second picks optional f64",
        "",
        "let _ = [2.0, s.fopt() ?? 1.0]",
        "(call S.A.fopt",
    ),
    (
        "required optional string picks optional string over i64",
        "",
        "let _: string? = s.sopt() ?? None",
        "(call S.A.sopt",
    ),
    (
        "string concat with coalesce first picks optional string",
        "",
        "let _ = (s.sopt() ?? \"y\") + \"z\"",
        "(call S.A.sopt",
    ),
    (
        "string concat with coalesce second picks optional string",
        "",
        "let _ = \"z\" + (s.sopt() ?? \"y\")",
        "(call S.A.sopt",
    ),
    (
        "required optional i64 with literal rhs picks optional i64",
        "",
        "let _x: i64? = s.opt2() ?? 1",
        "(call S.A.opt2",
    ),
    (
        "required optional i64 with Some rhs picks optional i64",
        "",
        "let _x: i64? = s.opt2() ?? Some(1)",
        "(call S.A.opt2",
    ),
    (
        "required optional i64 with None rhs picks optional i64",
        "",
        "let _x: i64? = s.opt2() ?? None",
        "(call S.A.opt2",
    ),
    (
        "required optional i64 picks single optional over double optional",
        "",
        "let _x: i64? = s.opt_nest() ?? None",
        "(call S.A.opt_nest",
    ),
    (
        "required optional i64 with None picks double optional i64",
        "",
        "let _x: i64? = s.opt_dbl() ?? None",
        "(call S.A.opt_dbl",
    ),
    (
        "required optional i64 with literal picks double optional i64",
        "",
        "let _x: i64? = s.opt_dbl() ?? 1",
        "(call S.A.opt_dbl",
    ),
    (
        "required double optional i64 picks double optional over single optional",
        "",
        "let _x: i64?? = s.opt_nest() ?? None",
        "(call S.B.opt_nest",
    ),
    (
        "required double optional i64 picks double optional i64 over string",
        "",
        "let _x: i64?? = s.opt_dbl() ?? None",
        "(call S.A.opt_dbl",
    ),
    (
        "required double optional i64 with outer Some picks double optional i64",
        "",
        "let _x: i64?? = Some(s.opt_dbl() ?? None)",
        "(call S.A.opt_dbl",
    ),
    (
        "safe call non-optional method under required i64",
        "",
        "let _x: i64 = os?.val() ?? 1",
        "(call S.A.val",
    ),
    (
        "safe call non-optional method under required optional i64",
        "",
        "let _x: i64? = os?.val() ?? None",
        "(call S.A.val",
    ),
    (
        "safe call optional method under required i64",
        "",
        "let _x: i64 = os?.opt() ?? 1",
        "(call S.A.opt",
    ),
    (
        "diverging return rhs under required i64",
        "",
        "let _x: i64 = s.opt() ?? return",
        "(call S.A.opt",
    ),
    (
        "diverging panic rhs inside array join",
        "",
        "let _ = [s.opt() ?? panic(\"x\"), 1]",
        "(call S.A.opt",
    ),
    (
        "diverging infinite loop rhs inside array join",
        "",
        "let _ = [s.opt() ?? (loop {}), 1]",
        "(call S.A.opt",
    ),
    (
        "array join with open_none sibling before coalesce",
        "",
        "let _ = [open_none(), s.opt() ?? 1, 2]",
        "(call S.A.opt",
    ),
    (
        "array join with None sibling before coalesce",
        "",
        "let _ = [None, s.opt() ?? 1, 2]",
        "(call S.A.opt",
    ),
    (
        "nested array join with None and Some siblings",
        "",
        "let _ = [[None], [s.opt() ?? 1], [Some(2)]]",
        "(call S.A.opt",
    ),
    (
        "unit required outer type picks optional unit",
        "",
        "let _u: unit = s.opt_u() ?? g()",
        "(call S.A.opt_u",
    ),
    (
        "unit return pick guide picks optional unit",
        "fn ret_unit(s: S) { return s.opt_u() ?? g() }\n",
        "ret_unit(s)",
        "(call S.A.opt_u",
    ),
    (
        "three-way ambiguity under required i64",
        "",
        "let _x: i64 = s.tri() ?? 1",
        "(call S.A.tri",
    ),
    (
        "generic interface method under required i64",
        "",
        "let _x: i64 = s.conv() ?? 1",
        "(call S.Conv<i64>.conv",
    ),
    (
        "bounded type parameter return picks optional i64",
        "fn gen_bound<T: A & B>(t: T) -> i64 { t.opt() ?? 1 }\n",
        "let _ = gen_bound(s)",
        "(call A.opt",
    ),
    (
        "rigid caller type parameter array join picks Conv<T>",
        "fn gen_param<T, U: Conv<T> & OtherConv>(u: U, d: T) { let _ = [u.conv() ?? d, d] }\n",
        "gen_param(UConv(), 1)",
        "(call Conv<T>.conv",
    ),
    (
        "rigid caller associated type array join picks HasItem",
        "fn gen_assoc<T: HasItem & OtherItem>(t: T, d: T.Item) { let _ = [t.item_opt() ?? d, d] }\n",
        "gen_assoc(s, 1)",
        "(call HasItem.item_opt",
    ),
    (
        "concrete associated type nested array join picks HasItem",
        "",
        "let _ = [[s.item_opt() ?? 1], [2]]",
        "(call S.HasItem.item_opt",
    ),
    (
        "open associated type nested array join picks HasItem",
        "fn gen_assoc_nested<T: HasItem & OtherItem>(t: T, d: T.Item) { let _ = [[t.item_opt() ?? d], [d]] }\n",
        "gen_assoc_nested(s, 1)",
        "(call HasItem.item_opt",
    ),
    (
        "any Show required outer type picks MkAny",
        "",
        "let _: any Show = s.mk_any() ?? BoxS()",
        "(call S.MkAny.mk_any",
    ),
    (
        "optional any Show required outer type picks MkAny",
        "",
        "let _: (any Show)? = s.mk_any() ?? None",
        "(call S.MkAny.mk_any",
    ),
    (
        "function argument consumer expects i64",
        "",
        "let _ = take_i64(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "struct field consumer expects i64",
        "",
        "let _ = BoxI(v: s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "enum payload consumer expects i64",
        "",
        "let _ = OptE.One(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "function return consumer expects i64",
        "fn ret_i64(s: S) -> i64 { s.opt() ?? 1 }\n",
        "let _ = ret_i64(s)",
        "(call S.A.opt",
    ),
    (
        "array index consumer expects i64",
        "",
        "let _ = xs[s.opt() ?? 0]",
        "(call S.A.opt",
    ),
    (
        "for range bound consumer expects i64",
        "",
        "for _i in 0..(s.opt() ?? 1) {}",
        "(call S.A.opt",
    ),
    (
        "array fill count consumer expects i64",
        "",
        "let _ = [0; s.opt() ?? 1]",
        "(call S.A.opt",
    ),
    (
        "nested array fill element inside array join",
        "",
        "let _ = [[s.opt() ?? 1; 2], [2]]",
        "(call S.A.opt",
    ),
    (
        "assignment to i64 local",
        "",
        "let mut x: i64 = 0\nx = s.opt() ?? 1",
        "(call S.A.opt",
    ),
    (
        "compound add assignment to i64 local",
        "",
        "let mut x: i64 = 0\nx += s.opt() ?? 1",
        "(call S.A.opt",
    ),
    (
        "less-than comparison with coalesce on left",
        "",
        "let _ = (s.opt() ?? 1) < 2",
        "(call S.A.opt",
    ),
    (
        "less-than comparison with coalesce on right",
        "",
        "let _ = 2 < (s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "subtraction with coalesce on left",
        "",
        "let _ = (s.opt() ?? 1) - 2",
        "(call S.A.opt",
    ),
    (
        "subtraction with coalesce on right",
        "",
        "let _ = 2 - (s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "Some wrapper under required optional i64",
        "",
        "let _: i64? = Some(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "Some wrapper inside array join",
        "",
        "let _ = [Some(s.opt() ?? 1), Some(2)]",
        "(call S.A.opt",
    ),
    (
        "dbg wrapper under required i64",
        "",
        "let _: i64 = dbg(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "dbg wrapper inside array join",
        "",
        "let _ = [dbg(s.opt() ?? 1), 2]",
        "(call S.A.opt",
    ),
    (
        "id wrapper under required i64",
        "",
        "let _: i64 = id(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "id wrapper inside array join",
        "",
        "let _ = [id(s.opt() ?? 1), 2]",
        "(call S.A.opt",
    ),
    (
        "unary negation wrapper under required optional i64",
        "",
        "let _: i64? = -(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "both sides ambiguous under required i64",
        "",
        "let _x: i64 = s.opt() ?? s.val()",
        "(call S.A.opt",
    ),
    (
        "both sides ambiguous optional under required optional i64",
        "",
        "let _x: i64? = s.opt2() ?? s.opt2()",
        "(call S.A.opt2",
    ),
    (
        "both sides ambiguous inside array join",
        "",
        "let _ = [s.opt() ?? s.val(), 1]",
        "(call S.A.opt",
    ),
    (
        "left-nested coalesce chain under required i64",
        "",
        "let _x: i64 = (s.opt2() ?? None) ?? 1",
        "(call S.A.opt2",
    ),
    (
        "double left-nested coalesce chain under required i64",
        "",
        "let _x: i64 = ((s.opt2() ?? None) ?? None) ?? 1",
        "(call S.A.opt2",
    ),
    (
        "right-associative coalesce chain with None first",
        "",
        "let _x: i64 = None ?? s.opt() ?? 1",
        "(call S.A.opt",
    ),
    (
        "right-associative coalesce chain with two ambiguous calls",
        "",
        "let _x: i64 = s.opt2() ?? s.opt2() ?? 1",
        "(call S.A.opt2",
    ),
    (
        "outer Some(1) coalesce with parenthesized inner coalesce on rhs",
        "",
        "let _x: i64 = Some(1) ?? (s.opt() ?? 2)",
        "(call S.A.opt",
    ),
    (
        "block wrapper on coalesce lhs",
        "",
        "let _x: i64 = { s.opt() } ?? 1",
        "(call S.A.opt",
    ),
    (
        "dbg wrapper on coalesce lhs",
        "",
        "let _x: i64 = dbg(s.opt()) ?? 1",
        "(call S.A.opt",
    ),
    (
        "id wrapper on coalesce lhs",
        "",
        "let _x: i64 = id(s.opt()) ?? 1",
        "(call S.A.opt",
    ),
    (
        "if with None else branch on coalesce lhs",
        "",
        "let _x: i64 = (if c { s.opt() } else { None }) ?? 1",
        "(call S.A.opt",
    ),
    (
        "if with ambiguous branches on coalesce lhs",
        "",
        "let _x: i64 = (if c { s.opt() } else { s.opt() }) ?? 1",
        "(call S.A.opt",
    ),
    (
        "match with None fallback arm on coalesce lhs",
        "",
        "let _x: i64 = (match k { 0 => s.opt(); _ => None }) ?? 1",
        "(call S.A.opt",
    ),
    (
        "Some wrapper on coalesce lhs under required i64",
        "",
        "let _x: i64 = Some(s.val()) ?? 1",
        "(call S.A.val",
    ),
    (
        "Some wrapper on coalesce lhs under required optional i64",
        "",
        "let _x: i64? = Some(s.opt()) ?? None",
        "(call S.A.opt",
    ),
    (
        "array join with coalesce first",
        "",
        "let _ = [s.opt() ?? 1, 2]",
        "(call S.A.opt",
    ),
    (
        "array join with coalesce second",
        "",
        "let _ = [2, s.opt() ?? 1]",
        "(call S.A.opt",
    ),
    (
        "array join with double optional coalesce and int literal",
        "",
        "let _ = [s.opt_dbl() ?? None, 2]",
        "(call S.A.opt_dbl",
    ),
    (
        "array fill element expecting i64",
        "",
        "let _: [i64] = [s.opt() ?? 1; 2]",
        "(call S.A.opt",
    ),
    (
        "if join with coalesce in then branch",
        "",
        "let _ = if c { s.opt() ?? 1 } else { 2 }",
        "(call S.A.opt",
    ),
    (
        "if join with coalesce in else branch",
        "",
        "let _ = if c { 2 } else { s.opt() ?? 1 }",
        "(call S.A.opt",
    ),
    (
        "three-branch else-if join with coalesce branches",
        "",
        "let _ = if c { s.opt() ?? 1 } else if k == 0 { s.opt() ?? 2 } else { 3 }",
        "(call S.A.opt",
    ),
    (
        "if-let join with coalesce in then branch",
        "",
        "let _ = if let Some(_) = os { s.opt() ?? 1 } else { 2 }",
        "(call S.A.opt",
    ),
    (
        "if-let join with coalesce in else branch",
        "",
        "let _ = if let Some(_) = os { 2 } else { s.opt() ?? 1 }",
        "(call S.A.opt",
    ),
    (
        "match join with coalesce arm",
        "",
        "let _ = match k { 0 => s.opt() ?? 1; _ => 2 }",
        "(call S.A.opt",
    ),
    (
        "guarded match join with coalesce in guarded arm",
        "",
        "let _ = match os { Some(r) if c => r.opt() ?? 1; _ => 2 }",
        "(call S.A.opt",
    ),
    (
        "guarded match join with coalesce in fallback arm",
        "",
        "let _ = match os { Some(_) if c => 2; _ => s.opt() ?? 1 }",
        "(call S.A.opt",
    ),
    (
        "equality join with coalesce on left",
        "",
        "let _ = (s.opt() ?? 1) == 2",
        "(call S.A.opt",
    ),
    (
        "equality join with coalesce on right",
        "",
        "let _ = 2 == (s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "addition join with coalesce on left",
        "",
        "let _ = (s.opt() ?? 1) + 2",
        "(call S.A.opt",
    ),
    (
        "addition join with coalesce on right",
        "",
        "let _ = 2 + (s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "unary negation under required i64",
        "",
        "let _: i64 = -(s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "unary negation of coalesce inside array join",
        "",
        "let _ = [-(s.opt() ?? 1), 2]",
        "(call S.A.opt",
    ),
    (
        "generic pick call with coalesce first",
        "",
        "let _ = pick(s.opt() ?? 1, 1)",
        "(call S.A.opt",
    ),
    (
        "generic pick call with coalesce second",
        "",
        "let _ = pick(1, s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "generic pick call with nested array coalesce",
        "",
        "let _ = pick([[1]], [s.opt_arr() ?? []])",
        "(call S.A.opt_arr",
    ),
    (
        "array join over generic pick call with u8 sibling",
        "",
        "let _ = [pick(1, s.opt_iu() ?? 1), u]",
        "(call S.B.opt_iu",
    ),
    (
        "generic mut argument call with coalesce second",
        "",
        "let mut n: i64 = 1\nlet _ = bump(mut n, s.opt() ?? 1)",
        "(call S.A.opt",
    ),
    (
        "two-parameter generic call with distinct coalesce arguments",
        "",
        "let _ = pair_pick(s.opt() ?? 1, s.opt2() ?? \"a\", 2, \"b\")",
        "(call S.B.opt2",
    ),
    (
        "self-settling if lhs beside u8 sibling with coalesce first",
        "",
        "let _ = [(if c { s.opt_iu() } else { Some(1) }) ?? 1, u]",
        "(call S.B.opt_iu",
    ),
    (
        "self-settling if lhs beside u8 sibling with coalesce second",
        "",
        "let _ = [u, (if c { s.opt_iu() } else { Some(1) }) ?? 1]",
        "(call S.B.opt_iu",
    ),
    (
        "resolved open optional local target",
        "",
        "let mut x = None\nx = Some(i64(1))\nx = s.opt2() ?? None",
        "(call S.A.opt2",
    ),
    (
        "open array local settled before join with coalesce",
        "",
        "let mut a = []\na = [2]\nlet _ = [a, [s.opt() ?? 1]]",
        "(call S.A.opt",
    ),
    (
        "side-effecting lhs argument settles local before rhs reads it",
        "",
        "let mut y = None\nlet _: string = s.opt_n({ y = Some(\"hi\"); 1 }) ?? { let _ = y?.len(); \"a\" }",
        "(call S.B.opt_n",
    ),
    (
        "side-effecting if condition settles local before sibling reads it",
        "",
        "let mut x = None\nlet _ = [if { x = Some(\"hi\"); true } { s.opt2() ?? \"a\" } else { \"b\" }, { let n = x?.len(); let _ = n; \"c\" }]",
        "(call S.B.opt2",
    ),
    (
        "loop break if expression under required i64",
        "",
        "let _: i64 = loop { break if c { s.opt() ?? 1 } else { 2 } }",
        "(call S.A.opt",
    ),
    (
        "loop break if expression inside array join",
        "",
        "let _ = [loop { break if c { s.opt() ?? 1 } else { 2 } }, 3]",
        "(call S.A.opt",
    ),
];

#[test]
fn coalesce_lhs_should_forward_required_outer_type_and_pick_guide() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = COALESCE_LHS_PICK_ROWS
        .iter()
        .map(|&(row, extra, body, call)| (row, coalesce_lhs_pick_program(extra, body), call))
        .collect();
    assert_pick_clean_rows(&built);

    let todo_row = "diverging todo rhs inside array join";
    let todo_src = coalesce_lhs_pick_program("", "let _ = [s.opt() ?? todo(\"x\"), 1]");
    let (program, ds) = checked(&todo_src);
    let codes: Vec<Code> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::TodoLeft], "row `{todo_row}`: {ds:?}");
    let printed = program
        .expect("todo coalesce row should lower without errors")
        .to_string();
    assert!(
        printed.contains("(call S.A.opt"),
        "row `{todo_row}`: expected `(call S.A.opt` in {printed}"
    );
}

const COALESCE_LHS_DOUBLE_OPT_ROWS: &[(&str, &str, &str)] = &[
    (
        "required optional i64 with None rhs prefers double optional over plain i64",
        "let _x: i64? = s.val_dbl() ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "required optional i64 with literal rhs prefers double optional over plain i64",
        "let _x: i64? = s.val_dbl() ?? 1",
        "(call S.B.val_dbl",
    ),
    (
        "array join with coalesce None first prefers double optional over plain i64",
        "let _ = [s.val_dbl() ?? None, 2]",
        "(call S.B.val_dbl",
    ),
    (
        "array join with coalesce None second prefers double optional over plain i64",
        "let _ = [2, s.val_dbl() ?? None]",
        "(call S.B.val_dbl",
    ),
    (
        "array join with coalesce literal first prefers double optional over plain i64",
        "let _ = [s.val_dbl() ?? 1, 2]",
        "(call S.B.val_dbl",
    ),
    (
        "array join with coalesce literal second prefers double optional over plain i64",
        "let _ = [2, s.val_dbl() ?? 1]",
        "(call S.B.val_dbl",
    ),
    (
        "chained coalesce under required i64 prefers double optional over plain i64",
        "let _x: i64 = (s.val_dbl() ?? None) ?? 1",
        "(call S.B.val_dbl",
    ),
    (
        "id wrapper on coalesce lhs prefers double optional over plain i64",
        "let _x: i64? = id(s.val_dbl()) ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "block wrapper on coalesce lhs prefers double optional over plain i64",
        "let _x: i64? = { s.val_dbl() } ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "dbg wrapper on coalesce lhs prefers double optional over plain i64",
        "let _x: i64? = dbg(s.val_dbl()) ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "if wrapper on coalesce lhs prefers double optional over plain i64",
        "let _x: i64? = (if c { s.val_dbl() } else { s.val_dbl() }) ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "match wrapper on coalesce lhs prefers double optional over plain i64",
        "let _x: i64? = (match k { 0 => s.val_dbl(); _ => s.val_dbl() }) ?? None",
        "(call S.B.val_dbl",
    ),
];

#[test]
fn coalesce_lhs_should_prefer_double_optional_over_non_optional() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = COALESCE_LHS_DOUBLE_OPT_ROWS
        .iter()
        .map(|&(row, body, call)| (row, coalesce_lhs_pick_program("", body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

const COALESCE_LHS_GENERIC_MODE_EXTRA: &str = "\
struct Box<T> { v: T? }
fn mk_box<T>(v: T?) -> Box<T>? { Some(Box(v: v)) }
fn mk_box2<T>(a: T, b: T) -> Box<T>? { Some(Box(v: None)) }
fn arr_opt<T>(v: T?) -> [T]? { None }
fn wrap_opt<T>(v: T) -> T? { Some(v) }
fn id_opt2<T>(a: T?, b: T?) -> T? { a }
extend S {
    fn pass_box<T>(self, x: T?) -> Box<T> { Box(v: x) }
    fn pass<T>(self, x: T) -> T { x }
}
";

const COALESCE_LHS_GENERIC_MODE_ROWS: &[(&str, &str, &str)] = &[
    (
        "first with Some(1) first downgrades PreferOptional on second arg",
        "let _x: i64? = first(Some(1), s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "first with Some(1) second downgrades PreferOptional on first arg",
        "let _x: i64? = first(s.val_dbl(), Some(1)) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "first with Some(1) and literal rhs downgrades PreferOptional",
        "let _x: i64? = first(Some(1), s.val_dbl()) ?? 1",
        "(call S.A.val_dbl",
    ),
    (
        "first with Some(1) inside array join downgrades PreferOptional",
        "let _ = [first(Some(1), s.val_dbl()) ?? None, 2]",
        "(call S.A.val_dbl",
    ),
    (
        "mk_box2 with Some(1) downgrades PreferOptional on second arg",
        "let _x: Box<i64?>? = mk_box2(Some(1), s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "mk_box wrapping T in Box<T>? downgrades PreferOptional",
        "let _x: Box<i64>? = mk_box(s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "arr_opt wrapping T in [T]? downgrades PreferOptional",
        "let _x: [i64]? = arr_opt(s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "safe pass_box wrapping T in Box<T> downgrades PreferOptional",
        "let _x: Box<i64>? = os?.pass_box(s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "wrap_opt returning T? for bare T param downgrades PreferOptional",
        "let _ = [wrap_opt(s.val_dbl()) ?? None, Some(Some(1))]",
        "(call S.A.val_dbl",
    ),
    (
        "id_opt2 with T? param and Some(1) downgrades PreferOptional",
        "let _x: i64? = id_opt2(Some(1), s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "safe pass returning bare T downgrades PreferOptional",
        "let _ = [os?.pass(s.val_dbl()) ?? None, Some(Some(1))]",
        "(call S.A.val_dbl",
    ),
];

#[test]
fn coalesce_lhs_generic_call_should_downgrade_prefer_optional_when_wrapped_or_constrained() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = COALESCE_LHS_GENERIC_MODE_ROWS
        .iter()
        .map(|&(row, body, call)| {
            (
                row,
                coalesce_lhs_pick_program(COALESCE_LHS_GENERIC_MODE_EXTRA, body),
                call,
            )
        })
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn coalesce_lhs_non_optional_and_mismatch_should_pick_before_reporting() {
    with_prelude();
    let body_line = coalesce_lhs_pick_program("", "").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "non-optional candidate under required i64 picks i64 and reports E0048",
            "let _x: i64 = s.val() ?? 1",
            &[(Code::CoalesceNotOptional, (body_line, 19))],
        ),
        (
            "non-optional candidate inside array join picks i64 and reports E0048",
            "let _ = [s.val() ?? 1, 2]",
            &[(Code::CoalesceNotOptional, (body_line, 14))],
        ),
        (
            "non-optional candidate with None rhs under optional i64 reports E0048",
            "let _x: i64? = s.val() ?? None",
            &[(Code::CoalesceNotOptional, (body_line, 20))],
        ),
        (
            "optional lhs under required i64 picks i64 and reports mismatch on string rhs",
            "let _x: i64 = s.opt2() ?? \"a\"",
            &[(Code::Mismatch, (body_line, 31))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &coalesce_lhs_pick_program("", body), expected);
    }

    fix_rows(&[
        FixRow {
            id: "non-optional lhs under required i64 safe fix leaves clean code",
            src: coalesce_lhs_pick_program("", "let _x: i64 = s.val() ?? 1"),
            reports: vec![
                Report::new(Code::CoalesceNotOptional, ("let _x: i64 = ", "s.val()"))
                    .fix(true, 1, ("s.val() ?? 1", "s.val()"))
                    .after(After::Clean),
            ],
        },
        FixRow {
            id: "non-optional lhs in array join safe fix leaves clean code",
            src: coalesce_lhs_pick_program("", "let _ = [s.val() ?? 1, 2]"),
            reports: vec![
                Report::new(Code::CoalesceNotOptional, ("let _ = [", "s.val()"))
                    .fix(true, 1, ("s.val() ?? 1", "s.val()"))
                    .after(After::Clean),
            ],
        },
        FixRow {
            id: "non-optional lhs with None rhs under optional i64 carries no fix",
            src: coalesce_lhs_pick_program("", "let _x: i64? = s.val() ?? None"),
            reports: vec![Report::new(
                Code::CoalesceNotOptional,
                ("let _x: i64? = ", "s.val()"),
            )],
        },
    ]);
}

const COALESCE_LHS_CLEAN_CONTROLS: &[(&str, &str, &str)] = &[
    (
        "Some(1) coalesce rhs beside ambiguous sibling, unchanged",
        "let _ = [Some(1) ?? s.val(), s.val()]",
        "(call S.A.val",
    ),
    (
        "None coalesce with self-settling if rhs beside ambiguous sibling, unchanged",
        "let _ = [None ?? (if c { s.val() } else { 1 }), s.val()]",
        "(call S.A.val",
    ),
    (
        "None coalesce with ambiguous rhs first in array join, unchanged",
        "let _ = [None ?? s.val(), 2]",
        "(call S.A.val",
    ),
    (
        "None coalesce with ambiguous rhs second in array join, unchanged",
        "let _ = [2, None ?? s.val()]",
        "(call S.A.val",
    ),
    (
        "generic pick with None coalesce first, unchanged",
        "let _ = pick(None ?? s.val(), 1)",
        "(call S.A.val",
    ),
    (
        "generic pick with None coalesce second, unchanged",
        "let _ = pick(1, None ?? s.val())",
        "(call S.A.val",
    ),
    (
        "self-settling if lhs with literal rhs beside ambiguous sibling, unchanged",
        "let _ = [(if c { s.opt() } else { Some(1) }) ?? 1, s.val()]",
        "(call S.A.opt",
    ),
    (
        "self-settling if lhs with ambiguous rhs beside ambiguous sibling, unchanged",
        "let _ = [(if c { s.opt() } else { Some(1) }) ?? s.val(), s.val()]",
        "(call S.A.opt",
    ),
    (
        "assignment to open local settled by lhs side effect, unchanged",
        "let mut x = None\nx = ({ x = Some(i64(1)); None }) ?? s.val()",
        "(call S.A.val",
    ),
    (
        "None coalesce with ambiguous rhs under required i64, unchanged",
        "let _x: i64 = None ?? s.val()",
        "(call S.A.val",
    ),
    (
        "safe call val_dbl coalesce with None picks plain i64, unchanged",
        "let _x: i64? = os?.val_dbl() ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "safe call opt_dbl coalesce with None picks double optional i64, unchanged",
        "let _x: i64? = os?.opt_dbl() ?? None",
        "(call S.A.opt_dbl",
    ),
    (
        "Some wrapper around val_dbl coalesce with None picks plain i64, unchanged",
        "let _x: i64? = Some(s.val_dbl()) ?? None",
        "(call S.A.val_dbl",
    ),
    (
        "Some wrapper around val_dbl coalesce in double optional array picks plain i64, unchanged",
        "let _x = [Some(s.val_dbl()) ?? None, Some(Some(1))]",
        "(call S.A.val_dbl",
    ),
    (
        "unconstrained generic pass-through on val_dbl coalesce prefers double optional, unchanged",
        "let _x: i64? = first(s.val_dbl(), s.val_dbl()) ?? None",
        "(call S.B.val_dbl",
    ),
    (
        "array join over first with open int and if branch, unchanged",
        "let oi: i64? = Some(1)\nlet _ = [first(1, if c { s.val() } else { 1 }), oi]",
        "(call S.A.val",
    ),
    (
        "first with optional local coalesce waiting rhs, unchanged",
        "let oi: i64? = Some(5)\nlet _ = first(oi ?? s.val(), 1)",
        "(call S.A.val",
    ),
    (
        "array join over if with opt_iu and Some(1) beside u8, unchanged",
        "let _ = [if c { s.opt_iu() } else { Some(1) }, u]",
        "(call S.B.opt_iu",
    ),
    (
        "unguided if with val_dbl and Some(1) picks A.val_dbl, unchanged",
        "let _ = if c { s.val_dbl() } else { Some(1) }",
        "(call S.A.val_dbl",
    ),
    (
        "if with val_dbl and None under optional i64 coalesce picks B.val_dbl, unchanged",
        "let _x: i64? = (if c { s.val_dbl() } else { None }) ?? None",
        "(call S.B.val_dbl",
    ),
];

#[test]
fn coalesce_lhs_pick_controls_should_stay_unchanged() {
    with_prelude();
    let body_line = coalesce_lhs_pick_program("", "").lines().count() - 1;
    let err_rows: &[(&str, &str, &[Wanted])] = &[
        (
            "double optional candidate under plain i64 stays ambiguous, unchanged",
            "let _x: i64 = s.opt_dbl() ?? 1",
            &[(Code::Ambiguous, (body_line, 21))],
        ),
        (
            "plain candidate under double optional i64 stays ambiguous, unchanged",
            "let _x: i64?? = s.val() ?? None",
            &[(Code::Ambiguous, (body_line, 23))],
        ),
        (
            "unrelated bool required type stays ambiguous, unchanged",
            "let _x: bool = s.opt2() ?? 1",
            &[(Code::Ambiguous, (body_line, 22))],
        ),
        (
            "untyped discard binding stays ambiguous, unchanged",
            "let _ = s.opt() ?? 1",
            &[(Code::Ambiguous, (body_line, 15))],
        ),
        (
            "non-optional outer lhs keeps E0048 and inner E0156, unchanged",
            "let _ = 1 ?? (s.opt() ?? 2)",
            &[
                (Code::CoalesceNotOptional, (body_line, 13)),
                (Code::Ambiguous, (body_line, 21)),
            ],
        ),
        (
            "downstream call after untyped let stays ambiguous, unchanged",
            "let x = s.opt() ?? 1\nlet _ = take_i64(x)",
            &[(Code::Ambiguous, (body_line, 15))],
        ),
        (
            "concrete struct candidate under any Show stays ambiguous, unchanged",
            "let _: any Show = s.mk_conc() ?? BoxS()",
            &[(Code::Ambiguous, (body_line, 25))],
        ),
        (
            "loop with separate break statements stays ambiguous, unchanged",
            "let _ = loop { if c { break s.opt() ?? 1 } else { break 2 } }",
            &[(Code::Ambiguous, (body_line, 35))],
        ),
        (
            "plain i64 target with val_dbl keeps E0048, unchanged",
            "let _x: i64 = s.val_dbl() ?? 1",
            &[(Code::CoalesceNotOptional, (body_line, 19))],
        ),
        (
            "Some wrapper around val_dbl under double optional i64 keeps E0032, unchanged",
            "let _x: i64?? = Some(s.val_dbl()) ?? Some(1)",
            &[(Code::Mismatch, (body_line, 21))],
        ),
        (
            "triple chained coalesce stays ambiguous past two-layer cap, unchanged",
            "let _x: i64 = ((s.opt_tri() ?? None) ?? None) ?? 1",
            &[(Code::Ambiguous, (body_line, 23))],
        ),
        (
            "chained Some(1) coalesce with val_dbl under optional i64 keeps E0048, unchanged",
            "let _x: i64? = (Some(1) ?? s.val_dbl()) ?? None",
            &[(Code::CoalesceNotOptional, (body_line, 20))],
        ),
        (
            "chained None coalesce with val_dbl under plain i64 keeps E0048, unchanged",
            "let _x: i64 = (None ?? s.val_dbl()) ?? 1",
            &[(Code::CoalesceNotOptional, (body_line, 19))],
        ),
    ];
    for &(row, body, expected) in err_rows {
        codes_row(row, &coalesce_lhs_pick_program("", body), expected);
    }

    fix_rows(&[FixRow {
        id: "plain i64 target with val_dbl keeps safe E0048 fix, unchanged",
        src: coalesce_lhs_pick_program("", "let _x: i64 = s.val_dbl() ?? 1"),
        reports: vec![
            Report::new(Code::CoalesceNotOptional, ("let _x: i64 = ", "s.val_dbl()"))
                .fix(true, 1, ("s.val_dbl() ?? 1", "s.val_dbl()"))
                .after(After::Clean),
        ],
    }]);

    let built: Vec<(&str, String, &str)> = COALESCE_LHS_CLEAN_CONTROLS
        .iter()
        .map(|&(row, body, call)| (row, coalesce_lhs_pick_program("", body), call))
        .collect();
    assert_pick_clean_rows(&built);

    clean_row(
        "plain optional local coalesce in array join, unchanged",
        &coalesce_lhs_pick_program("", "let oi: i64? = Some(1)\nlet _ = [oi ?? 2, 3]"),
    );
}

fn left_nested_coalesce_expr(base_lhs: &str, depth: usize) -> String {
    let mut expr = base_lhs.to_string();
    for _ in 0..depth {
        expr = format!("({expr} ?? None)");
    }
    format!("{expr} ?? 1")
}

fn right_nested_coalesce_expr(depth: usize) -> String {
    format!("{}(s.opt() ?? 1)", "None ?? ".repeat(depth))
}

#[test]
fn coalesce_lhs_pick_wait_should_scale_near_linearly() {
    with_prelude();
    // Base 4 (4..64) stays under the 256 parser cap for two-level `(e ?? None)` wrappers.
    assert_near_linear_for_at("left-nested pure-waiting coalesce MEMBER_WALKS: ", 4, |n| {
        let expr = left_nested_coalesce_expr("s.opt()", n);
        measure_member_walks(&coalesce_lhs_pick_program(
            "",
            &format!("let _ = [{expr}, 2]"),
        ))
    });
    assert_near_linear_for_at(
        "left-nested self-settling coalesce MEMBER_WALKS: ",
        4,
        |n| {
            let expr = left_nested_coalesce_expr("(if c { s.opt_iu() } else { Some(1) })", n);
            measure_member_walks(&coalesce_lhs_pick_program(
                "",
                &format!("let _ = [{expr}, u]"),
            ))
        },
    );
    // Base 8 (8..128) stays under the 256 parser cap for paren-free right-associative chains.
    assert_near_linear_for_at("right-associative coalesce MEMBER_WALKS: ", 8, |n| {
        let expr = right_nested_coalesce_expr(n);
        measure_member_walks(&coalesce_lhs_pick_program(
            "",
            &format!("let _ = [{expr}, 2]"),
        ))
    });
}

#[test]
fn coalesce_lhs_pick_wait_should_survive_small_stack() {
    let run_on_small_stack = |expr: &str| {
        let src = coalesce_lhs_pick_program("", expr);
        // Parse on the main thread because the parser uses more than 64 KiB at depth 120.
        let program = parse_ok(&src);
        let handle = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let prelude = prelude_program("");
                let mut checker = Checker::new(&program, &src, &prelude.text);
                let items: Vec<&ast::Item> =
                    program.items.iter().chain(&prelude.program.items).collect();
                checker.declare_items(&items, program.items.len(), &program.broken);
                let main_fn = program
                    .items
                    .iter()
                    .find_map(|item| match item {
                        ast::Item::Function(f) if f.name.name.as_str() == "main" => Some(f),
                        _ => None,
                    })
                    .expect("test program should define main");
                let ast::StmtKind::Expr(value) = &main_fn
                    .body
                    .stmts
                    .last()
                    .expect("main should hold the nested expression")
                    .kind
                else {
                    panic!("last statement in main should be an expression");
                };
                checker
                    .with_body_table(Body::default(), |c| {
                        c.body.state.scopes.push(FxHashMap::default());
                        let mut so_far = stmt::BlockSoFar::default();
                        let end = main_fn.body.stmts.len() - 1;
                        c.block_statements(&main_fn.body, Expectation::None, &mut so_far, end);
                        let wait = c.ranked(|c| c.pick_wait(value));
                        c.body.state.scopes.pop();
                        Nothing(wait)
                    })
                    .0
                    .0
            })
            .expect("a 64 KiB test thread should spawn");
        handle
            .join()
            .expect("coalesce pick walk should not overflow a 64 KiB stack")
    };

    // Depth 120 stays under the 256 parser cap and overflows a 64 KiB stack without ensure_stack.
    let pure_left = left_nested_coalesce_expr("s.opt()", 120);
    assert_eq!(
        run_on_small_stack(&pure_left),
        PickWait::PureWaiting,
        "deep left-nested coalesce should stay PureWaiting"
    );

    let settling_left = left_nested_coalesce_expr("(if c { s.opt() } else { Some(1) })", 120);
    assert_eq!(
        run_on_small_stack(&settling_left),
        PickWait::SelfSettling,
        "deep left-nested self-settling coalesce should stay SelfSettling"
    );

    // Depth 200 stays under the 256 parser cap for paren-free right-associative chains.
    let pure_right = right_nested_coalesce_expr(200);
    assert_eq!(
        run_on_small_stack(&pure_right),
        PickWait::PureWaiting,
        "deep right-nested coalesce should stay PureWaiting"
    );
}

const FINAL_FIX1_OPEN_ASSOC_EXTRA: &str = "\
interface Assoc {
    type Item
    fn item(self) -> Self.Item
}
struct AI {}
extend AI: Assoc {
    type Item = i64
    fn item(self) -> i64 { 42 }
}
fn mk<T: Assoc>(a: T, _k: i64) -> T.Item { a.item() }
fn mk_opt<T: Assoc>(a: T, _k: i64) -> T.Item? { Some(a.item()) }
";

#[test]
fn coalesce_lhs_guided_generic_late_join_should_settle_closed_arguments() {
    with_prelude();
    let rows: &[(&str, &str, &str, &str)] = &[
        (
            "first with if branch and None under optional i64 picks first<i64?>",
            "",
            "let _x: i64? = first(if c { s.opt() } else { Some(1) }, None) ?? None",
            "(call first<i64?> ",
        ),
        (
            "array join over first with if branch and None picks first<i64?>",
            "",
            "let _ = [first(if c { s.opt() } else { Some(1) }, None) ?? None, 2]",
            "(call first<i64?> ",
        ),
        (
            "first with if branch and Some(Some(2)) wraps if expression",
            "",
            "let _x: i64? = first(if c { s.opt() } else { Some(1) }, Some(Some(2))) ?? None",
            "(wrap (if ",
        ),
        (
            "id with if branch and optional local under i64 picks id<i64?>",
            "",
            "let oi: i64? = Some(5)\nlet _y: i64 = id(if c { s.opt() } else { oi }) ?? 0",
            "(call id<i64?> ",
        ),
        (
            "first with plain if branch and Some(2) wraps if expression",
            "",
            "let _x: i64 = first(if c { s.val() } else { 1 }, Some(2)) ?? 0",
            "(wrap (if ",
        ),
        (
            "first with Some of if branch and Some of opt wraps both branches",
            "",
            "let _x: i64? = first(Some(if c { s.val() } else { 1 }), Some(s.opt())) ?? None",
            "(block (wrap (call S.A.val s#0))) (block (wrap 1))",
        ),
        (
            "first with Some of array and Some of opt array wraps both elements",
            "",
            "let _xs: [i64?] = first(Some([s.val(), 1]), Some([s.opt()])) ?? []",
            "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
        ),
        (
            "first with if branch and val_dbl selects A.val_dbl",
            "",
            "let _x: i64? = first(if c { s.opt() } else { Some(1) }, s.val_dbl()) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "first with val_dbl first and if branch second selects A.val_dbl",
            "",
            "let _x: i64? = first(s.val_dbl(), if c { s.opt() } else { Some(1) }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "first with match branch and val_dbl selects A.val_dbl",
            "",
            "let _x: i64? = first(match k { 0 => s.opt(); _ => Some(1) }, s.val_dbl()) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "array join over first with if branch and val_dbl selects A.val_dbl",
            "",
            "let _ = [first(if c { s.opt() } else { Some(1) }, s.val_dbl()) ?? 1, 2]",
            "(call S.A.val_dbl",
        ),
        (
            "first with Some array of open-assoc mk_opt and plain val wraps val",
            FINAL_FIX1_OPEN_ASSOC_EXTRA,
            "let _xs: [i64?] = first(Some([mk_opt(AI(), 0), s.val()]), Some([s.opt()])) ?? []",
            "(wrap (call S.A.val s#0))",
        ),
        (
            "closed late-join param settles while sibling return param stays openable",
            "fn second_of<T, U>(a: T, b: T, c: U) -> U { c }\n",
            "let oi: i64? = Some(5)\nlet _ = [second_of(Some([s.val(), 1]), Some([s.opt_iu(), oi]), 1), u]",
            "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, extra, body, call)| (row, coalesce_lhs_pick_program(extra, body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn coalesce_lhs_guided_generic_late_join_should_reject_incompatible_arguments() {
    with_prelude();
    let body_line = coalesce_lhs_pick_program("", "").lines().count() - 1;
    let assoc_body_line = coalesce_lhs_pick_program(FINAL_FIX1_OPEN_ASSOC_EXTRA, "")
        .lines()
        .count()
        - 1;
    let rows: &[(&str, &str, &str, &[Wanted])] = &[
        (
            "first with plain if branch and s.opt reports E0156",
            "",
            "let _x: i64 = first(if c { s.val() } else { 1 }, s.opt()) ?? 0",
            &[(Code::Ambiguous, (body_line, 56))],
        ),
        (
            "first with Some array of plain val and Some opt_dbl array reports E0032 inside array",
            "",
            "let _x: [i64?]? = first(Some([s.val(), 1]), Some([s.opt_dbl()])) ?? None",
            &[
                (Code::Mismatch, (body_line, 35)),
                (Code::Mismatch, (body_line, 44)),
            ],
        ),
        (
            "first with Some if of plain val and Some opt_dbl reports E0032",
            "",
            "let _x: i64?? = first(Some(if c { s.val() } else { 1 }), Some(s.opt_dbl())) ?? None",
            &[
                (Code::Mismatch, (body_line, 39)),
                (Code::Mismatch, (body_line, 56)),
            ],
        ),
        (
            "first with Some array of open-assoc plain mk and opt_dbl reports E0032",
            FINAL_FIX1_OPEN_ASSOC_EXTRA,
            "let _xs: [i64??] = first(Some([mk(AI(), 0), s.val()]), Some([s.opt_dbl()])) ?? []",
            &[
                (Code::Mismatch, (assoc_body_line, 36)),
                (Code::Mismatch, (assoc_body_line, 49)),
            ],
        ),
        (
            "closed late-join param reports E0032 while sibling return param stays openable",
            "fn second_of<T, U>(a: T, b: T, c: U) -> U { c }\n",
            "let oi_dbl: i64?? = Some(Some(5))\nlet _ = [second_of(Some([s.val(), 1]), Some([s.opt_nest(), oi_dbl]), 1), u]",
            &[
                (Code::Mismatch, (body_line + 2, 30)),
                (Code::Mismatch, (body_line + 2, 39)),
            ],
        ),
    ];
    for &(row, extra, body, expected) in rows {
        codes_row(row, &coalesce_lhs_pick_program(extra, body), expected);
    }
}

#[test]
fn generic_call_with_non_waiting_coalesce_lhs_should_stay_in_early_join() {
    with_prelude();
    let extra = "fn fi(x: i64) -> i64? { Some(x) }\n";
    let rows: &[(&str, &str, &str)] = &[
        (
            "first with typed call coalesce lhs first",
            "let oi: i64? = Some(5)\nlet _ = first(fi(s.val()) ?? oi, 2)",
            "(call S.A.val",
        ),
        (
            "first with typed call coalesce lhs second",
            "let oi: i64? = Some(5)\nlet _ = first(2, fi(s.val()) ?? oi)",
            "(call S.A.val",
        ),
        (
            "first with Some arithmetic coalesce lhs first",
            "let _ = first(Some(s.val() + 1) ?? None, 2)",
            "(call S.A.val",
        ),
        (
            "first with Some arithmetic coalesce lhs second",
            "let _ = first(2, Some(s.val() + 1) ?? None)",
            "(call S.A.val",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, coalesce_lhs_pick_program(extra, body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn coalesce_lhs_branch_with_open_early_member_should_respect_depth_and_downgrade_mode() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "if with val_dbl and Some(1) under optional i64 picks A.val_dbl",
            "let _x: i64? = (if c { s.val_dbl() } else { Some(1) }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "if with Some(1) and val_dbl under optional i64 picks A.val_dbl",
            "let _x: i64? = (if c { Some(1) } else { s.val_dbl() }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "if let with val_dbl and Some(1) under optional i64 picks A.val_dbl",
            "let _x: i64? = (if let Some(_) = os { s.val_dbl() } else { Some(1) }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "match with val_dbl first and Some(1) second picks A.val_dbl",
            "let _x: i64? = (match k { 0 => s.val_dbl(); _ => Some(1) }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "match with Some(1) first and val_dbl second picks A.val_dbl",
            "let _x: i64? = (match k { 0 => Some(1); _ => s.val_dbl() }) ?? None",
            "(call S.A.val_dbl",
        ),
        (
            "array join over if with val_dbl and Some(1) keeps plain i64",
            "let ys = [(if c { s.val_dbl() } else { Some(1) }) ?? 1, 2]\nlet _ = ys[0] + 1",
            "(call S.A.val_dbl",
        ),
        (
            "array join over swapped if with Some(1) and val_dbl keeps plain i64",
            "let ys = [(if c { Some(1) } else { s.val_dbl() }) ?? 1, 2]\nlet _ = ys[0] + 1",
            "(call S.A.val_dbl",
        ),
        (
            "array join over match with val_dbl and Some(1) keeps plain i64",
            "let ys = [(match k { 0 => s.val_dbl(); _ => Some(1) }) ?? 1, 2]\nlet _ = ys[0] + 1",
            "(call S.A.val_dbl",
        ),
        (
            "equality over if with val_dbl and Some(1) picks A.val_dbl",
            "let _ = ((if c { s.val_dbl() } else { Some(1) }) ?? 1) == 2",
            "(call S.A.val_dbl",
        ),
        (
            "if with opt_nest and Some(Some(1)) under optional i64 picks B.opt_nest",
            "let _y: i64? = (if c { s.opt_nest() } else { Some(Some(1)) }) ?? None",
            "(call S.B.opt_nest",
        ),
        (
            "if with Some(Some(1)) and opt_nest under optional i64 picks B.opt_nest",
            "let _y: i64? = (if c { Some(Some(1)) } else { s.opt_nest() }) ?? None",
            "(call S.B.opt_nest",
        ),
        (
            "array join over if with opt_nest and Some(Some(1)) picks B.opt_nest",
            "let _ = [(if c { s.opt_nest() } else { Some(Some(1)) }) ?? None, 2]",
            "(call S.B.opt_nest",
        ),
        (
            "match with opt_nest and Some(Some(1)) under optional i64 picks B.opt_nest",
            "let _y: i64? = (match k { 0 => s.opt_nest(); _ => Some(Some(1)) }) ?? None",
            "(call S.B.opt_nest",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, coalesce_lhs_pick_program("", body), call))
        .collect();
    assert_pick_clean_rows(&built);

    let body_line = coalesce_lhs_pick_program("", "").lines().count() - 1;
    codes_row(
        "if with val_dbl and plain int under optional i64 coalesce reports E0048",
        &coalesce_lhs_pick_program(
            "",
            "let _x: i64? = (if c { s.val_dbl() } else { 1 }) ?? None",
        ),
        &[(Code::CoalesceNotOptional, (body_line, 20))],
    );
}

#[test]
fn coalesce_rhs_should_keep_prefer_optional_when_lhs_payload_is_open_any() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "chained None coalesce with val_dbl under optional i64 and None",
            "let _x: i64? = (None ?? s.val_dbl()) ?? None",
            "(call S.B.val_dbl",
        ),
        (
            "chained None coalesce with val_dbl under optional i64 and literal",
            "let _x: i64? = (None ?? s.val_dbl()) ?? 1",
            "(call S.B.val_dbl",
        ),
        (
            "chained open_none coalesce with val_dbl under optional i64",
            "let _x: i64? = (open_none() ?? s.val_dbl()) ?? None",
            "(call S.B.val_dbl",
        ),
        (
            "array join with chained None coalesce first",
            "let _ = [(None ?? s.val_dbl()) ?? None, 2]",
            "(call S.B.val_dbl",
        ),
        (
            "array join with chained None coalesce second",
            "let _ = [2, (None ?? s.val_dbl()) ?? None]",
            "(call S.B.val_dbl",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, call)| (row, coalesce_lhs_pick_program("", body), call))
        .collect();
    assert_pick_clean_rows(&built);
}

const INNER_GENERIC_SETTLE_EXTRA: &str = "\
interface StrExtA {
    fn sval_dbl(self) -> string
    fn sopt_nest(self) -> string?
}
interface StrExtB {
    fn sval_dbl(self) -> string??
    fn sopt_nest(self) -> string??
}
extend S: StrExtA {
    fn sval_dbl(self) -> string { \"c\" + \"d\" }
    fn sopt_nest(self) -> string? { Some(\"c\") }
}
extend S: StrExtB {
    fn sval_dbl(self) -> string?? { Some(Some(\"x\" + \"y\")) }
    fn sopt_nest(self) -> string?? { Some(Some(\"x\")) }
}
interface ValIuA {
    fn val_iu(self) -> i64
}
interface ValIuB {
    fn val_iu(self) -> u8
}
extend S: ValIuA {
    fn val_iu(self) -> i64 { 1 }
}
extend S: ValIuB {
    fn val_iu(self) -> u8 { 2 }
}
struct Boxed<T> { v: T }
enum Wrap<T> { One(T) }
struct Pair<T, U> { x: T; y: U }
fn id_eq<T: Eq>(x: T) -> T { x }
fn id_bad<T: Show>(x: T) -> T { x }
fn opt_none<T>(_x: i64) -> T? { None }
fn drop_it<T>(_x: T) {}
fn to_i64<T>(_x: T) -> i64 { 42 }
fn to_i64_two<T>(_a: T, _b: T) -> i64 { 42 }
fn fst<T, U>(p: Pair<T, U>?) -> T? { if let Some(v) = p { Some(v.x) } else { None } }
fn f_pair<T, U>(_a: T, b: Pair<T, U>?) -> Pair<T, U>? { b }
fn f_pair2<T, U>(a: T, b: [U]?) -> Pair<T, [U]?> { Pair(x: a, y: b) }
fn with_assoc_ret<U: HasItem, T>(_u: U, x: Pair<[T], U.Item>?) -> [T]? { if let Some(p) = x { Some(p.x) } else { None } }
fn take_opt<T>(x: T?) -> T? { x }
fn noop_arg(_x: i64) {}
";

const INNER_GENERIC_SETTLE_ROWS: &[(&str, &str, &str)] = &[
    (
        "id over Some array of val and literal wraps elements in array join",
        "let _r: [i64?] = [id(Some([s.val(), 1])), Some([Some(2)])][0] ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "Some Boxed of val and literal array wraps elements in array join",
        "let _r: Boxed<[i64?]> = [Some(Boxed(v: [s.val(), 1])), Some(Boxed(v: [Some(2)]))][0] ?? Boxed(v: [])",
        "(array (wrap (call S.A.val s#0)) (wrap 1))",
    ),
    (
        "id over Some array of sopt and string wraps elements in array join",
        "let _r: [string??] = [id(Some([s.sopt(), Some(\"e\" + \"f\")])), Some([Some(Some(\"z\"))])][0] ?? []",
        "(wrap (call S.A.sopt s#0))",
    ),
    (
        "Some over id array of sopt and string wraps elements in array join",
        "let _r: [string??] = [Some(id([s.sopt(), Some(\"e\" + \"f\")])), Some([Some(Some(\"z\"))])][0] ?? []",
        "(wrap (call S.A.sopt s#0))",
    ),
    (
        "id over Some if of val and literal wraps branches in array join",
        "let _r: i64? = [id(Some(if c { s.val() } else { 1 })), Some(Some(2))][0] ?? None",
        "(wrap (call id<i64?> (wrap (if ",
    ),
    (
        "if join over id Some array and Some opt array wraps elements",
        "let _r: [i64?] = (if c { id(Some([s.val(), 1])) } else { Some([s.opt()]) }) ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "array join with Some opt array before id Some array wraps elements",
        "let _r: [i64?] = [Some([s.opt()]), id(Some([s.val(), 1]))][1] ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "id over Some if coalesced with Some wraps branches",
        "let _r: i64? = id(Some(if c { s.val() } else { 1 })) ?? Some(2)",
        "(call id<i64?> (wrap (if ",
    ),
    (
        "id over Some if coalesced with None wraps branches",
        "let _r: i64? = id(Some(if c { s.val() } else { 1 })) ?? None",
        "(call id<i64?> (wrap (if ",
    ),
    (
        "Some Boxed string array read through safe field wraps elements",
        "let _r: [string??] = [Some(Boxed(v: [s.sopt(), Some(\"e\" + \"f\")])), Some(Boxed(v: [Some(Some(\"z\"))]))][0]?.v ?? []",
        "(wrap (call S.A.sopt s#0))",
    ),
    (
        "Some Wrap enum over val and literal array wraps elements",
        "let _r: Wrap<[i64?]> = [Some(Wrap.One([s.val(), 1])), Some(Wrap.One([Some(2)]))][0] ?? Wrap.One([])",
        "(array (wrap (call S.A.val s#0)) (wrap 1))",
    ),
    (
        "Some Wrap enum over sopt and string array wraps elements",
        "let _r: Wrap<[string??]> = [Some(Wrap.One([s.sopt(), Some(\"e\" + \"f\")])), Some(Wrap.One([Some(Some(\"z\"))]))][0] ?? Wrap.One([])",
        "(wrap (call S.A.sopt s#0))",
    ),
    (
        "Eq-bounded id over Some array wraps elements in array join",
        "let _r: [i64?] = [id_eq(Some([s.val(), 1])), Some([Some(2)])][0] ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "id over Some array with u8 sibling selects u8 val_iu and wraps",
        "let _r: [u8?] = [id(Some([s.val_iu(), 1])), Some([Some(u)])][0] ?? []",
        "(wrap (array (wrap (call S.ValIuB.val_iu s#0)) (wrap 1u8)))",
    ),
    (
        "unannotated let binding over id Some array settles as i64 array",
        "let x = id(Some([s.val(), 1]))\nlet _ = (x ?? [])[0]",
        "(call S.A.val s#0)",
    ),
    (
        "id over Some array fill of if wraps branches in array join",
        "let _r: [i64?] = [id(Some([if c { s.val() } else { 1 }; 2])), Some([Some(2)])][0] ?? []",
        "(block (wrap (call S.A.val s#0))) (block (wrap 1))",
    ),
    (
        "first with string array and open double-optional sibling wraps elements",
        "let _r: [string??] = first(Some([s.sopt(), Some(\"e\" + \"f\")]), Some([Some(opt_none(s.val()))])) ?? []",
        "(wrap (call S.A.sopt s#0))",
    ),
    (
        "first with val array and open optional sibling wraps elements",
        "let _r: [i64?] = first(Some([s.val(), 1]), Some([opt_none(s.val())])) ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "id over Some array mixing val and Some literal wraps val",
        "let _r: [i64?] = [id(Some([s.val(), Some(1)])), None][0] ?? []",
        "(wrap (call S.A.val s#0))",
    ),
    (
        "unit-returning generic call settles late array argument in array join",
        "let _ = [drop_it(Some([s.val(), 1])), drop_it(Some([1]))]",
        "(call S.A.val s#0)",
    ),
    (
        "generic call whose parameter is absent from return settles late argument",
        "let _ = [to_i64(Some([s.val(), 1])), 1][0]",
        "(call S.A.val s#0)",
    ),
    (
        "generic call with open integer parameter skips closed late-join settling",
        "let _ = [to_i64_two(1, if c { let _ = take_i64(s.val()); 1 } else { 2 }), 1][0]",
        "(call to_i64_two<i64> ",
    ),
    (
        "fst opens returned parameter while keeping unreturned parameter closed",
        "let _r: i64? = [fst(Some(if c { Pair(x: take_i64(s.val()), y: \"a\") } else { Pair(x: 2, y: \"b\") })), Some(Some(3))][0] ?? None",
        "(wrap (call fst<i64, string> ",
    ),
    (
        "fst opens returned array parameter while keeping unreturned parameter closed",
        "let _r: [i64?] = [fst(Some(if c { Pair(x: [take_i64(s.val()), 1], y: \"a\") } else { Pair(x: [2], y: \"b\") })), Some([Some(3)])][0] ?? []",
        "(call fst<[i64?], string> ",
    ),
    (
        "pair builder opens late second parameter when first is already open",
        "let _r: Pair<i64, [i64?]?> = [f_pair2(1, Some([s.val(), 1])), Pair(x: 1, y: Some([Some(2)]))][0]",
        "(wrap (array (wrap (call S.A.val s#0)) (wrap 1)))",
    ),
    (
        "associated-type pair builder opens returned array element parameter",
        "let _r: [i64?] = [with_assoc_ret(s, Some(if c { Pair(x: [s.val(), 1], y: 1) } else { Pair(x: [2], y: 1) })), Some([Some(3)])][0] ?? []",
        "(array (wrap (call S.A.val s#0)) (wrap 1))",
    ),
    (
        "id over Some dbg of if wraps branches in array join",
        "let _r: i64? = [id(Some(dbg(if c { s.val() } else { 1 }))), Some(Some(2))][0] ?? None",
        "(wrap (call id<i64?> (wrap (dbg ",
    ),
    (
        "id over Some match wraps arms in array join",
        "let _r: i64? = [id(Some(match k { 0 => s.val(); _ => 1 })), Some(Some(2))][0] ?? None",
        "(wrap (call id<i64?> (wrap (match ",
    ),
    (
        "id over Some if-let wraps branches in array join",
        "let _r: i64? = [id(Some(if let Some(_) = os { s.val() } else { 1 })), Some(Some(2))][0] ?? None",
        "(wrap (call id<i64?> (wrap (match ",
    ),
    (
        "id over Some array with loop break wraps elements in array join",
        "let _r: [i64?] = [id(Some([s.val(), loop { break 1 }])), Some([Some(2)])][0] ?? []",
        "(wrap (array (wrap (call S.A.val s#0)) ",
    ),
];

#[test]
fn inner_generic_late_join_should_settle_and_wrap_open_arguments() {
    with_prelude();
    let built: Vec<(&str, String, &str)> = INNER_GENERIC_SETTLE_ROWS
        .iter()
        .map(|&(row, body, call)| {
            (
                row,
                coalesce_lhs_pick_program(INNER_GENERIC_SETTLE_EXTRA, body),
                call,
            )
        })
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn inner_generic_late_join_should_reject_closed_and_invalid_arguments() {
    with_prelude();
    let body_line = coalesce_lhs_pick_program(INNER_GENERIC_SETTLE_EXTRA, "")
        .lines()
        .count()
        - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "first over id Some string array and sval_dbl rejects with E0032",
            "let _r: [string??] = first(id(Some([s.sopt(), Some(\"e\" + \"f\")])), Some([s.sval_dbl()])) ?? []",
            &[(Code::Mismatch, (body_line, 26))],
        ),
        (
            "first over Some id string array and sopt_nest rejects with E0032",
            "let _r: [string??] = first(Some(id([s.sopt(), Some(\"e\" + \"f\")])), Some([s.sopt_nest()])) ?? []",
            &[(Code::Mismatch, (body_line, 26))],
        ),
        (
            "first over id Some if and Some opt rejects with E0156",
            "let _r: i64? = first(id(Some(if c { s.val() } else { 1 })), Some(s.opt())) ?? None",
            &[(Code::Ambiguous, (body_line, 72))],
        ),
        (
            "first over id Some array and Some opt array rejects with E0156",
            "let _r: [i64?] = first(id(Some([s.val(), 1])), Some([s.opt()])) ?? []",
            &[(Code::Ambiguous, (body_line, 60))],
        ),
        (
            "first over Some Boxed array and Some Boxed opt array rejects with E0156",
            "let _r: Boxed<[i64?]> = first(Some(Boxed(v: [s.val(), 1])), Some(Boxed(v: [s.opt()]))) ?? Boxed(v: [])",
            &[(Code::Ambiguous, (body_line, 82))],
        ),
        (
            "id Some array coalesced with optional array rejects with E0032",
            "let _r: [i64?] = id(Some([s.val(), 1])) ?? [Some(2)]",
            &[(Code::Mismatch, (body_line, 22))],
        ),
        (
            "first with Some opt array before id Some array rejects with E0156",
            "let _r: [i64?] = first(Some([s.opt()]), id(Some([s.val(), 1]))) ?? []",
            &[(Code::Ambiguous, (body_line, 36))],
        ),
        (
            "first over nested id id Some array and Some opt array rejects with E0156",
            "let _r: [i64?] = first(id(id(Some([s.val(), 1]))), Some([s.opt()])) ?? []",
            &[(Code::Ambiguous, (body_line, 64))],
        ),
        (
            "array join over nested id id Some array and optional array rejects with E0032",
            "let _r: [i64?] = [id(id(Some([s.val(), 1]))), Some([Some(2)])][0] ?? []",
            &[(Code::Mismatch, (body_line, 22))],
        ),
        (
            "unannotated let binding over id Some array does not widen to optional elements",
            "let x = id(Some([s.val(), 1]))\nlet _y: [i64?]? = x",
            &[(Code::Mismatch, (body_line + 1, 23))],
        ),
        (
            "id Some array with mismatched take_i64 and bool reports E0032",
            "let _ = [id(Some([take_i64(s.val()), true])), None]",
            &[(Code::Mismatch, (body_line, 22))],
        ),
        (
            "id Some if with valueless branch reports E0043",
            "let d = [1].len() == 2\nlet _ = [id(Some(if c { if d { 1 } } else { noop_arg(s.val()) })), None]",
            &[(Code::NoValue, (body_line + 1, 29))],
        ),
        (
            "first with val array and Boxed optional sibling reports E0032 on both elements",
            "let _r = first(Some([s.val(), 1]), Some([Boxed(v: opt_none(s.val()))])) ?? [Boxed(v: Some(2))]",
            &[
                (Code::Mismatch, (body_line, 26)),
                (Code::Mismatch, (body_line, 35)),
            ],
        ),
        (
            "pair builder with early first parameter and late optional second rejects with E0032",
            "let _r: Pair<i64, i64?> = f_pair(1, Some(if c { Pair(x: 1, y: s.val()) } else { Pair(x: 1, y: 2) })) ?? Pair(x: 0, y: None)",
            &[(Code::Mismatch, (body_line, 31))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(
            row,
            &coalesce_lhs_pick_program(INNER_GENERIC_SETTLE_EXTRA, body),
            expected,
        );
    }
}

#[test]
fn inner_generic_late_join_controls_should_stay_unchanged() {
    with_prelude();
    let body_line = coalesce_lhs_pick_program(INNER_GENERIC_SETTLE_EXTRA, "")
        .lines()
        .count()
        - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "late-wrapped take_opt argument stays closed in array join, unchanged",
            "let _ = [take_opt([s.val(), 1]), Some([Some(2)])][0]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
        (
            "late-wrapped take_opt array-fill argument stays closed in array join, unchanged",
            "let _ = [take_opt([if c { s.val() } else { 1 }; 2]), Some([Some(2)])][0]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
        (
            "bounded id_bad over Some array keeps E0154, unchanged",
            "let _ = [id_bad(Some([s.val(), 1])), Some([Some(2)])]",
            &[(Code::NotConform, (body_line, 21))],
        ),
        (
            "needs-target late join stays closed in outer array join, unchanged",
            "let _ = [first(Some([take_i64(s.val()), 1]), Some([opt_none(s.val())])), Some([Some(Some(2))])][0] ?? []",
            &[(Code::Mismatch, (body_line, 13))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(
            row,
            &coalesce_lhs_pick_program(INNER_GENERIC_SETTLE_EXTRA, body),
            expected,
        );
    }
    let bad_ret_extra =
        format!("{INNER_GENERIC_SETTLE_EXTRA}fn bad_ret<T>(_x: T) -> Missing {{}}\n");
    let bad_ret_line = coalesce_lhs_pick_program(&bad_ret_extra, "")
        .lines()
        .count()
        - 1;
    codes_row(
        "callee with missing return type reports E0001 and settles late join, unchanged",
        &coalesce_lhs_pick_program(&bad_ret_extra, "let _ = [bad_ret(Some([s.val(), 1])), 1]"),
        &[(Code::UnknownType, (bad_ret_line - 8, 25))],
    );
}

const MULTI_LATE_AND_OPT_NUM_EXTRA: &str = "\
interface StrValA {
    fn sval(self) -> string
}
interface StrValB {
    fn sval(self) -> i64
}
extend S: StrValA {
    fn sval(self) -> string { \"a\" }
}
extend S: StrValB {
    fn sval(self) -> i64 { 2 }
}
interface FValA {
    fn fval(self) -> f64
}
interface FValB {
    fn fval(self) -> string
}
extend S: FValA {
    fn fval(self) -> f64 { 1.5 }
}
extend S: FValB {
    fn fval(self) -> string { \"a\" }
}
fn take_str(x: string) -> string { x }
fn second<T>(_a: T, b: T) -> T { b }
fn opt<T>(x: T?) -> T? { x }
fn two_opt_a<T>(a: T?, _b: T?) -> T? { a }
fn two_opt_b<T>(_a: T?, b: T?) -> T? { b }
fn two_arr_b<T>(_a: [T], b: [T]) -> [T] { b }
fn three_arr_c<T>(_a: [T], _b: [T], c: [T]) -> [T] { c }
fn pair_late<T, U>(a: T?, _b: T?, c: U?) -> Pair<T?, U?> { Pair(x: a, y: c) }
";

fn multi_late_program(body: &str) -> String {
    let extra = format!("{INNER_GENERIC_SETTLE_EXTRA}{MULTI_LATE_AND_OPT_NUM_EXTRA}");
    coalesce_lhs_pick_program(&extra, body)
}

#[test]
fn multi_argument_late_nested_join_should_reject_invalid_arguments() {
    with_prelude();
    let body_line = multi_late_program("").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "two_opt_b string first argument rejects mismatched int in second argument",
            "let _r: string = [two_opt_b(Some(if c { s.sval() } else { \"x\" }), Some(if c { take_str(s.sval()) } else { 42 })), None][0] ?? \"\"",
            &[(Code::Mismatch, (body_line, 76))],
        ),
        (
            "two_opt_b i64 first argument rejects mismatched string in second argument",
            "let _r: i64 = [two_opt_b(Some(if c { s.val() } else { 1 }), Some(if c { take_i64(s.val()) } else { \"hello\" })), None][0] ?? 0",
            &[(Code::Mismatch, (body_line, 70))],
        ),
        (
            "two_opt_b rejects optional second argument after non-optional first argument",
            "let _r: i64 = [two_opt_b(Some(if c { s.val() } else { 1 }), Some(if c { s.val() } else { Some(2) })), None][0] ?? 0",
            &[(Code::Mismatch, (body_line, 94))],
        ),
        (
            "two_opt_a rejects valueless if branch beside typed branch with E0032",
            "let d = [1].len() == 2\nlet _r: i64 = [two_opt_a(Some(if c { s.val() } else { 1 }), Some(if c { if d { 1 } } else { take_i64(s.val()) })), None][0] ?? 0",
            &[(Code::Mismatch, (body_line + 1, 70))],
        ),
        (
            "two_opt_a rejects valueless if branch beside unit branch with E0043",
            "let d = [1].len() == 2\nlet _r: i64 = [two_opt_a(Some(if c { s.val() } else { 1 }), Some(if c { if d { 1 } } else { noop_arg(s.val()) })), None][0] ?? 0",
            &[(Code::NoValue, (body_line + 1, 70))],
        ),
        (
            "two_arr_b rejects mismatched bool in second array argument",
            "let _ = [two_arr_b([s.val(), 1], [take_i64(s.val()), true]), [2]][0]",
            &[(Code::Mismatch, (body_line, 38))],
        ),
        (
            "two_arr_b rejects optional element in second argument after plain first argument",
            "let _ = [two_arr_b([s.val(), 1], [s.val(), Some(2)])][0]",
            &[(Code::Mismatch, (body_line, 48))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &multi_late_program(body), expected);
    }
}

#[test]
fn multi_argument_and_wrapped_late_nested_join_should_settle_cleanly() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "two_opt_b wraps string?? if branches in second argument",
            "let _r: string?? = [two_opt_b(Some(if c { s.sopt() } else { Some(Some(\"g\" + \"h\")) }), Some(if c { s.sopt() } else { Some(\"e\" + \"f\") })), None][0] ?? None",
            "(block (wrap (call S.A.sopt s#0))) (block (wrap (wrap (concat \"e\" \"f\"))))",
        ),
        (
            "two_arr_b wraps second array elements to match optional first argument",
            "let _r: [i64?] = [two_arr_b([s.val(), Some(2)], [s.val(), 1])][0]",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "two_arr_b with optional outer sibling wraps second array elements",
            "let _r: [i64?] = [two_arr_b([s.val(), Some(2)], [s.val(), 1]), [Some(3)]][0]",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "three_arr_c wraps second and third array elements to match first argument",
            "let _r: [i64?] = [three_arr_c([s.val(), Some(2)], [s.val(), 1], [s.val(), 3])][0]",
            "(array (wrap (call S.A.val s#0)) (wrap 1)) (array (wrap (call S.A.val s#0)) (wrap 3))",
        ),
        (
            "id over Some if with plain and Some branch binds double optional",
            "let _r: i64?? = [id(Some(if c { s.val() } else { Some(2) }))][0]",
            "(call id<i64??> ",
        ),
        (
            "opt over Some if with plain and Some branch binds single optional parameter",
            "let _r: i64?? = [opt(Some(if c { s.val() } else { Some(2) }))][0]",
            "(call opt<i64?> ",
        ),
        (
            "id over Some match with plain and Some arm binds double optional",
            "let _r: i64?? = [id(Some(match k { 0 => s.val(); _ => Some(2) }))][0]",
            "(call id<i64??> ",
        ),
        (
            "id over Some dbg of if with plain and Some branch binds double optional",
            "let _r: i64?? = [id(Some(dbg(if c { s.val() } else { Some(2) })))][0]",
            "(call id<i64??> ",
        ),
        (
            "id over dbg of if with plain and Some branch binds optional",
            "let _r: i64? = [id(dbg(if c { s.val() } else { Some(2) }))][0]",
            "(call id<i64?> ",
        ),
        (
            "id over nested Some Some if binds triple optional",
            "let _r: i64??? = [id(Some(Some(if c { s.val() } else { Some(2) })))][0]",
            "(call id<i64???> ",
        ),
        (
            "two_opt_a with deeper Some if first argument wraps second argument",
            "let _r: i64?? = [two_opt_a(Some(if c { take_i64(s.val()) } else { Some(2) }), Some(if c { take_i64(s.val()) } else { 3 }))][0]",
            "(call two_opt_a<i64?> ",
        ),
        (
            "pair_late keeps closed first parameter while opening second parameter",
            "let _r: Pair<i64??, i64??> = [pair_late(Some(if c { take_i64(s.val()) } else { Some(2) }), Some(if c { take_i64(s.val()) } else { 1 }), Some(if c { take_i64(s.val()) } else { 3 })), Pair(x: Some(Some(4)), y: Some(Some(5)))][0]",
            "(call pair_late<i64?, i64?> ",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, expected)| (row, multi_late_program(body), expected))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn optional_number_target_should_keep_required_expectation_in_joins() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "first with optional i64 literal array and val array wraps element",
            "let _r: [i64?] = first(Some([Some(1)]), Some([s.val()])) ?? []",
            "(array (wrap (call S.A.val s#0)))",
        ),
        (
            "second with optional i64 literal array and val literal array wraps elements",
            "let _r: [i64?] = second(Some([Some(1)]), Some([s.val(), 1])) ?? []",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "swapped first with val literal array before optional literal array wraps elements",
            "let _r: [i64?] = first(Some([s.val(), 1]), Some([Some(1)])) ?? []",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "Some over first array join wraps element under optional number target",
            "let _r: [i64?] = Some(first([Some(1)], [s.val()])) ?? []",
            "(array (wrap (call S.A.val s#0)))",
        ),
        (
            "second with id-wrapped val literal array wraps elements",
            "let _r: [i64?] = second(Some([Some(1)]), id(Some([s.val(), 1]))) ?? []",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "first over Boxed optional i64 arrays wraps elements",
            "let _r: Boxed<[i64?]> = first(Some(Boxed(v: [s.val(), 1])), Some(Boxed(v: [Some(1)]))) ?? Boxed(v: [])",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "first over Wrap enum optional i64 arrays wraps elements",
            "let _r: Wrap<[i64?]> = first(Some(Wrap.One([s.val(), 1])), Some(Wrap.One([Some(1)]))) ?? Wrap.One([])",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "first over Pair optional i64 arrays wraps elements",
            "let _r: Pair<[i64?], i64> = first(Some(Pair(x: [s.val(), 1], y: 1)), Some(Pair(x: [Some(1)], y: 2))) ?? Pair(x: [], y: 0)",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "second with u8 val_iu first wraps u8 elements",
            "let _r: [u8?] = second(Some([Some(1)]), Some([s.val_iu(), 1])) ?? []",
            "(array (wrap (call S.ValIuB.val_iu s#0)) (wrap 1u8))",
        ),
        (
            "second with literal before u8 val_iu wraps u8 elements",
            "let _r: [u8?] = second(Some([Some(1)]), Some([1, s.val_iu()])) ?? []",
            "(array (wrap 1u8) (wrap (call S.ValIuB.val_iu s#0)))",
        ),
        (
            "array join over second with optional number target wraps elements",
            "let _r: [i64?] = [second(Some([Some(1)]), Some([s.val(), 1])), Some([Some(2)])][0] ?? []",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "equality over second with optional number target wraps elements",
            "let _ = second(Some([Some(1)]), Some([s.val(), 1])) == Some([Some(1)])",
            "(array (wrap (call S.A.val s#0)) (wrap 1))",
        ),
        (
            "second with double-optional i64 array wraps elements",
            "let _r: [i64??] = second(Some([Some(Some(1))]), Some([Some(s.val()), Some(1)])) ?? []",
            "(array (wrap (wrap (call S.A.val s#0))) (wrap (wrap 1)))",
        ),
        (
            "second with optional number target wraps inside if branches",
            "let _r: i64? = second(Some(Some(1)), Some(if c { s.val() } else { 1 })) ?? None",
            "(block (wrap (call S.A.val s#0))) (block (wrap 1))",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, expected)| (row, multi_late_program(body), expected))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn multi_argument_and_optional_number_join_controls_should_stay_unchanged() {
    with_prelude();
    let body_line = multi_late_program("").lines().count() - 1;
    let reject_rows: &[(&str, &str, &[Wanted])] = &[
        (
            "two_arr_b closed by target rejects double-wrap in outer array join, unchanged",
            "let _ = [two_arr_b([take_i64(s.val()), Some(2)], [take_i64(s.val()), 1]), [Some(Some(3))]][0]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
        (
            "three_arr_c closed by target does not repush openable parameter, unchanged",
            "let _ = [three_arr_c([take_i64(s.val()), Some(2)], [take_i64(s.val()), 1], [take_i64(s.val()), Some(3)]), [Some(Some(4))]][0]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
        (
            "pair_late closed first parameter rejects double-wrap in outer array join, unchanged",
            "let _ = [pair_late(Some(if c { take_i64(s.val()) } else { Some(2) }), Some(if c { take_i64(s.val()) } else { 1 }), Some(if c { take_i64(s.val()) } else { 3 })), Pair(x: Some(Some(Some(4))), y: Some(Some(5)))][0]",
            &[(Code::Mismatch, (body_line, 13))],
        ),
    ];
    for &(row, body, expected) in reject_rows {
        codes_row(row, &multi_late_program(body), expected);
    }

    let clean_rows: &[(&str, &str, &str)] = &[
        (
            "two_arr_b with two openable arguments opens both in outer join, unchanged",
            "let _r: [i64?] = [two_arr_b([s.val(), 1], [s.val(), 2]), [Some(3)]][0]",
            "(call two_arr_b<i64?> ",
        ),
        (
            "three_arr_c with three openable arguments opens all in outer join, unchanged",
            "let _r: [i64?] = [three_arr_c([s.val(), 1], [s.val(), 2], [s.val(), 3]), [Some(4)]][0]",
            "(call three_arr_c<i64?> ",
        ),
        (
            "first over None array and mixed optional array keeps open Any target, unchanged",
            "let _r: [i64??] = first(Some([None]), Some([Some(1), Some(Some(2))])) ?? []",
            "(call first<[i64??]?> ",
        ),
        (
            "first over None and mixed optional if keeps open Any target, unchanged",
            "let _r: i64?? = first(Some(None), Some(if c { Some(1) } else { Some(Some(2)) })) ?? None",
            "(call first<i64???> ",
        ),
        (
            "local optional int array wraps bare element assignment, unchanged",
            "let n = 1\nlet mut xs = [Some(n)]\nxs = [2, 3]",
            "(array (wrap 2) (wrap 3))",
        ),
        (
            "local int inside optional array stays open for later u8 assignment, unchanged",
            "let mut n = 1\nlet _xs = second(Some([Some(n)]), Some([2, 3])) ?? []\nlet u2: u8 = 3\nn = u2",
            "(call second<[u8?]?> ",
        ),
        (
            "second over optional f64 array wraps elements, unchanged",
            "let _r: [f64?] = second(Some([Some(1.0)]), Some([s.fval(), 1.0])) ?? []",
            "(array (wrap (call S.FValA.fval s#0)) (wrap 1.0))",
        ),
        (
            "second over optional i64 match wraps arms, unchanged",
            "let _r: i64? = second(Some(Some(1)), Some(match k { 0 => s.val(); _ => 1 })) ?? None",
            "(block (wrap (call S.A.val s#0)))",
        ),
    ];
    let built: Vec<(&str, String, &str)> = clean_rows
        .iter()
        .map(|&(row, body, expected)| (row, multi_late_program(body), expected))
        .collect();
    assert_pick_clean_rows(&built);
    codes_row(
        "bounded generic call with loop argument reports E0154 at call span, unchanged",
        "interface Nm {\n    fn nm(self) -> string\n}\nstruct Lone {\n    n: i64\n}\nfn named<T: Nm>(a: T) -> T {\n    a\n}\nfn main() {\n    let a: Lone = named(loop { break Lone(n: 1) })\n    print(a.n)\n}\n",
        &[(Code::NotConform, (11, 19))],
    );
}

const BARE_OPT_LATE_JOIN_EXTRA: &str = "\
fn two_dbl_opt_a<T>(a: T??, _b: T??) -> T?? { a }
fn two_dbl_opt_b<T>(_a: T??, b: T??) -> T?? { b }
fn dbl_and_plain<T>(a: T??, _b: [T]) -> T?? { a }
fn two_tri_opt_a<T>(a: T???, _b: T???) -> T??? { a }
fn dbl_opt_id<T>(a: T??) -> T?? { a }
fn dbl_opt_box<T>(a: T??) -> Boxed<T??> { Boxed(v: a) }
";

fn bare_opt_late_program(body: &str) -> String {
    let extra = format!(
        "{INNER_GENERIC_SETTLE_EXTRA}{MULTI_LATE_AND_OPT_NUM_EXTRA}{BARE_OPT_LATE_JOIN_EXTRA}"
    );
    coalesce_lhs_pick_program(&extra, body)
}

#[test]
fn bare_optional_late_nested_join_should_wrap_fewer_layer_arguments() {
    with_prelude();
    let rows: &[(&str, &str, &str)] = &[
        (
            "two_dbl_opt_b wraps single-optional first argument to double optional",
            "let _r: i64?? = [two_dbl_opt_b(Some(if c { s.val() } else { 1 }), Some(if c { s.val() } else { Some(2) }))][0]",
            "(call two_dbl_opt_b<i64> (wrap (wrap (if ",
        ),
        (
            "two_opt_b wraps plain dbg-if first argument to optional",
            "let _r: i64?? = [two_opt_b(dbg(if c { take_i64(s.val()) } else { 1 }), dbg(if c { take_i64(s.val()) } else { Some(2) }))][0]",
            "(call two_opt_b<i64> (wrap (dbg ",
        ),
        (
            "dbl_opt_id wraps single-optional argument in array join",
            "let _r: i64?? = [dbl_opt_id(Some(if c { take_i64(s.val()) } else { 1 })), Some(Some(2))][0]",
            "(call dbl_opt_id<i64> (wrap (wrap (if ",
        ),
        (
            "dbl_opt_id wraps single-optional argument on coalesce left side",
            "let _r: i64? = dbl_opt_id(Some(if c { take_i64(s.val()) } else { 1 })) ?? None",
            "(call dbl_opt_id<i64> (wrap (wrap (if ",
        ),
        (
            "dbl_opt_id stays closed at i64 and outer array wraps call result once",
            "let _r: i64??? = [dbl_opt_id(Some(if c { take_i64(s.val()) } else { 1 })), Some(Some(Some(2)))][0]",
            "(wrap (call dbl_opt_id<i64> (wrap (wrap (if ",
        ),
        (
            "two_dbl_opt_b wraps heap string single-optional first argument to double optional",
            "let _r: string?? = [two_dbl_opt_b(Some(if c { s.sval() } else { \"c\" + \"d\" }), Some(if c { s.sval() } else { Some(\"e\" + \"f\") }))][0]",
            "(call two_dbl_opt_b<string> (wrap (wrap (if ",
        ),
    ];
    let built: Vec<(&str, String, &str)> = rows
        .iter()
        .map(|&(row, body, expected)| (row, bare_opt_late_program(body), expected))
        .collect();
    assert_pick_clean_rows(&built);
}

#[test]
fn bare_optional_late_nested_join_should_reject_mismatch_and_double_wrap() {
    with_prelude();
    let body_line = bare_opt_late_program("").lines().count() - 1;
    let rows: &[(&str, &str, &[Wanted])] = &[
        (
            "two_dbl_opt_a rejects mismatched string second argument after i64 first argument",
            "let _r: string?? = [two_dbl_opt_a(Some(if c { take_i64(s.val()) } else { 1 }), Some(if c { take_str(s.sval()) } else { Some(\"z\" + \"w\") }))][0]",
            &[
                (Code::Mismatch, (body_line, 96)),
                (Code::Mismatch, (body_line, 129)),
            ],
        ),
        (
            "dbl_and_plain rejects mismatched string array after i64 double-optional first argument",
            "let _r: string?? = [dbl_and_plain(Some(if c { take_i64(s.val()) } else { 1 }), [take_str(s.sval()), \"x\" + \"y\"])][0]",
            &[
                (Code::Mismatch, (body_line, 85)),
                (Code::Mismatch, (body_line, 105)),
            ],
        ),
        (
            "two_tri_opt_a rejects two-layer lift from single optional to triple optional",
            "let _r: i64??? = [two_tri_opt_a(Some(if c { take_i64(s.val()) } else { 1 }), Some(if c { Some(Some(take_i64(s.val()))) } else { Some(Some(2)) }))][0]",
            &[(Code::Mismatch, (body_line, 37))],
        ),
        (
            "two_dbl_opt_a rejects two-layer lift from plain dbg-if to double optional",
            "let _r: i64?? = [two_dbl_opt_a(dbg(if c { take_i64(s.val()) } else { 1 }), Some(if c { take_i64(s.val()) } else { Some(2) }))][0]",
            &[(Code::Mismatch, (body_line, 36))],
        ),
        (
            "dbl_opt_id closed by target rejects four-layer optional sibling in outer array",
            "let _r = [dbl_opt_id(Some(if c { take_i64(s.val()) } else { 1 })), Some(Some(Some(Some(2))))][0]",
            &[(Code::Mismatch, (body_line, 14))],
        ),
        (
            "dbl_opt_box closed by target rejects reopening in outer array join",
            "let _r = [dbl_opt_box(Some(if c { take_i64(s.val()) } else { 1 })), Boxed(v: Some(Some(Some(2))))][0]",
            &[(Code::Mismatch, (body_line, 14))],
        ),
        (
            "dbl_opt_id closed by target rejects reopening array element type in outer array",
            "let _r = [dbl_opt_id(Some(if c { [s.val(), 1] } else { [2] })), Some(Some([Some(2)]))][0]",
            &[(Code::Mismatch, (body_line, 14))],
        ),
    ];
    for &(row, body, expected) in rows {
        codes_row(row, &bare_opt_late_program(body), expected);
    }
}

#[test]
fn resolve_should_return_reported_err_on_unknown_type_and_failed_self_type() {
    with_checker("fn main() {}\n", |c| {
        let span = Span::new(0, 7);
        let unknown_ty = ast::TypeExpr {
            kind: ast::TypeKind::Name(Symbol::intern("Missing")),
            optional: 0,
            span,
            bare: span,
        };
        let result = c.resolve(&unknown_ty);
        assert!(result.is_err());
        let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::UnknownType]);

        c.body.types.self_type = SelfType::Failed;
        let self_ty = ast::TypeExpr {
            kind: ast::TypeKind::SelfType,
            optional: 0,
            span,
            bare: span,
        };
        let result = c.resolve(&self_ty);
        assert!(result.is_err());
        assert_eq!(c.diagnostics.len(), 1);
    });
}

#[test]
fn watch_obligation_should_keep_snapshot_and_wake_waiting_checks() {
    with_params("struct File: NoCopy { n: i64 }\n", "f: File", |c, tys| {
        // GIVEN a fresh `Any` variable watched by a queued `Display` check
        c.holds_table = c.holds_table();
        let span = Span::new(0, 1);
        let var = c.table.fresh(Kind::Any, span);
        c.queue_obligation(
            var,
            generic::DeferredCheck::Display(generic::DisplayObligation { at: span, on: var }),
        );
        // WHEN the variable unifies with a non-`Display` type
        assert!(c.unify(var, tys[0]));
        // THEN the waking check reports `CannotDisplay`
        let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::CannotDisplay]);

        // WHEN a `Display` check watches an already-closed non-`Display` type with no later unify
        c.queue_obligation(
            tys[0],
            generic::DeferredCheck::Display(generic::DisplayObligation {
                at: span,
                on: tys[0],
            }),
        );
        // THEN `watch_obligation` drains it immediately and reports a second `CannotDisplay`
        let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
        assert_eq!(codes, [Code::CannotDisplay, Code::CannotDisplay]);
    });
}

#[test]
fn speculate_should_roll_back_table_diagnostics_locals_and_table_state() {
    with_checker("fn main() {}\n", |c| {
        // GIVEN a Checker with outer state across all fields rolled back by `speculate`
        let kept_span = Span::new(1, 2);
        let spec_span = Span::new(3, 4);
        let var = c.table.fresh(Kind::Any, kept_span);
        let diag_var = c.table.fresh(Kind::Any, kept_span);
        c.record_dropped_held(kept_span);
        let diag_count = c.diagnostics.iter().count();
        let locals_len = c.body.state.locals.len();
        let dbg_len = c.dbg_shown.len();
        let read_len = c.read_shown.len();
        let pending_len = c.pending.len();

        // WHEN `speculate` mutates every rolled-back field and returns a value
        let out = c.speculate(|c| {
            assert!(c.unify(var, Type::I64));
            assert_eq!(c.table.resolve(var), Type::I64);
            let _ = c.report_open_use(spec_span, diag_var);
            assert_eq!(c.diagnostics.iter().count(), diag_count + 1);
            c.body.state.locals.push(tir::Local {
                name: Some("spec".to_string()),
                ty: Type::I64,
                mutable: false,
            });
            assert_eq!(c.body.state.locals.len(), locals_len + 1);
            assert!(!c.is_dropped_held(kept_span));
            c.record_dropped_held(spec_span);
            assert!(c.is_dropped_held(spec_span));
            c.dbg_shown.push((
                c.body.state.owner,
                Type::I64,
                spec_span,
                crate::diagnostic::ShownBy::Dbg,
            ));
            assert_eq!(c.dbg_shown.len(), dbg_len + 1);
            c.read_shown
                .push((c.body.state.owner, Type::I64, c.lang.display));
            assert_eq!(c.read_shown.len(), read_len + 1);
            c.pending.push(Pending {
                func: tir::FuncId(0),
                param: false,
                name: "spec".to_string(),
                at: spec_span,
                fix: Vec::new(),
                remove: None,
                copy: None,
                needs: Vec::new(),
            });
            assert_eq!(c.pending.len(), pending_len + 1);
            42
        });

        // THEN `speculate` returns the closure value and restores every field
        assert_eq!(out, 42);
        assert_eq!(c.table.resolve(var), var);
        assert_eq!(c.diagnostics.iter().count(), diag_count);
        assert_eq!(c.body.state.locals.len(), locals_len);
        assert!(c.is_dropped_held(kept_span));
        assert!(!c.is_dropped_held(spec_span));
        assert_eq!(c.dbg_shown.len(), dbg_len);
        assert_eq!(c.read_shown.len(), read_len);
        assert_eq!(c.pending.len(), pending_len);
    });
}

#[test]
fn with_open_let_should_restore_outer_span_after_nested_override() {
    with_checker("fn main() {}\n", |c| {
        // GIVEN an active outer `open_let_span`
        let outer = Span::new(1, 2);
        let inner = Span::new(3, 4);
        c.table_state.open_let_span = Some(outer);

        // WHEN `with_open_let` clears it and then overrides it with nested spans
        c.with_open_let(None, |c| {
            assert_eq!(c.table_state.open_let_span, None);
        });
        assert_eq!(c.table_state.open_let_span, Some(outer));

        c.with_open_let(Some(inner), |c| {
            assert_eq!(c.table_state.open_let_span, Some(inner));
            c.with_open_let(None, |c| {
                assert_eq!(c.table_state.open_let_span, None);
            });
            assert_eq!(c.table_state.open_let_span, Some(inner));
        });

        // THEN the outer span is restored after each call returns
        assert_eq!(c.table_state.open_let_span, Some(outer));
    });
}
