//! Tests for `move` syntax, `move self`, `NoCopy` declarations and bounds, and move-only status.

use super::*;
use crate::check::enums::TYPE_WALK_STEPS;
use crate::conformance::{Generated, generated};
use crate::diagnostic::Code;
use crate::mir::tests::assert_near_linear_at;
use crate::tir::{Type, TypeArgs, TypeKind};
use Code::{
    AnyForm, BuiltInName, CannotExtend, ConformanceBody, ConformsTwice, Expected, InterfaceAsType,
    MoveSelfInRequirement, NoCopyNotAllowed, TypeAsValue, UnknownType,
};

#[test]
fn move_self_should_not_meet_mut_self_requirement() {
    let src =
        "interface K { fn add(mut self) }\nstruct S: K { fn add(move self) {} }\nfn main() {}";
    let (_, ds) = checked(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), ConformanceBody);
    assert_eq!(at(src, ds[0].span()), (2, 18));
}

#[test]
fn move_marks_should_match_requirement() {
    let file = "struct File: NoCopy { name: string }\n";
    let rows = [
        (
            "move self on plain self requirement",
            format!(
                "{file}interface R {{ fn read(self) }}\nstruct S: R {{ fn read(move self) {{}} }}\nfn main() {{}}"
            ),
            vec![(ConformanceBody, (3, 18))],
        ),
        (
            "move param on plain param requirement",
            format!(
                "{file}interface P {{ fn put(self, f: File) }}\nstruct S: P {{ fn put(self, move f: File) {{}} }}\nfn main() {{}}"
            ),
            vec![(ConformanceBody, (3, 18))],
        ),
        (
            "plain param on move param requirement",
            format!(
                "{file}interface P {{ fn put(self, move f: File) }}\nstruct S: P {{ fn put(self, f: File) {{}} }}\nfn main() {{}}"
            ),
            vec![(ConformanceBody, (3, 18))],
        ),
        (
            "matching move param requirement",
            format!(
                "{file}interface P {{ fn put(self, move f: File) }}\nstruct S: P {{ fn put(self, move f: File) {{}} }}\nfn main() {{}}"
            ),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn move_self_in_interface_requirement_should_report_code_at_move_self() {
    let src = "interface Closable {\n    fn close(move self)\n}\nfn main() {}";
    let ds = crate::front_end::checked(src).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), MoveSelfInRequirement);
    assert_eq!(at(src, ds[0].span()), (2, 14));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering all allowed and disallowed NoCopy positions"
)]
fn no_copy_should_be_allowed_only_on_structs_and_valid_bounds() {
    let head = "struct File: NoCopy {}\ninterface K {}\ninterface R { fn n(self) -> i64 }\n";
    let rows = [
        (
            "extend struct",
            format!("{head}extend File: NoCopy {{}}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 14))],
        ),
        (
            "enum declaration",
            format!("{head}enum E: NoCopy {{ A }}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 9))],
        ),
        (
            "interface inherit",
            format!("{head}interface I: NoCopy {{}}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 14))],
        ),
        (
            "any NoCopy param",
            format!("{head}fn f(x: any NoCopy) {{}}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 13))],
        ),
        (
            "any NoCopy value gives single error",
            format!("{head}fn main() {{\n    let a: any NoCopy = File()\n}}"),
            vec![(NoCopyNotAllowed, (5, 16))],
        ),
        (
            "extend enum",
            format!("{head}enum E {{ A }}\nextend E: NoCopy {{}}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (5, 11))],
        ),
        (
            "associated type bound",
            format!("{head}interface I {{ type A: NoCopy }}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 23))],
        ),
        (
            "interface type param",
            format!("{head}interface I<T: NoCopy> {{ fn m(self, x: T) }}\nfn main() {{}}"),
            vec![(NoCopyNotAllowed, (4, 16))],
        ),
        (
            "extend primitive",
            format!("{head}extend i64: NoCopy {{}}\nfn main() {{}}"),
            vec![(CannotExtend, (4, 8))],
        ),
        (
            "extend interface",
            format!("{head}extend R: NoCopy {{}}\nfn main() {{}}"),
            vec![(InterfaceAsType, (4, 8))],
        ),
        (
            "any R & NoCopy",
            format!("{head}fn f(x: any R & NoCopy) {{}}\nfn main() {{}}"),
            vec![(AnyForm, (4, 15))],
        ),
        (
            "NoCopy as type",
            format!("{head}fn f(x: NoCopy) {{}}\nfn main() {{}}"),
            vec![(InterfaceAsType, (4, 9))],
        ),
        (
            "NoCopy as value",
            format!("{head}fn f() {{ let x = NoCopy() }}\nfn main() {{}}"),
            vec![(TypeAsValue, (4, 18))],
        ),
        (
            "struct NoCopy redeclares language interface",
            format!("{head}struct NoCopy {{}}\nfn main() {{}}"),
            vec![(BuiltInName, (4, 8))],
        ),
        (
            "beside conformance",
            format!("{head}struct S: NoCopy, K {{}}\nfn main() {{}}"),
            vec![],
        ),
        (
            "beside bound",
            format!("{head}fn f<T: NoCopy & R>(x: T) -> i64 {{ x.n() }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "interface requirement",
            format!("{head}interface I {{ fn m<T: NoCopy>(self, x: T) }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "enum type param",
            format!("{head}enum E<T: NoCopy> {{ A(T) }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "extend type param",
            format!(
                "{head}struct B<T: NoCopy> {{ v: T }}\nextend<T: NoCopy> B<T> {{ fn m(self) {{}} }}\nfn main() {{ B(v: File()).m() }}"
            ),
            vec![],
        ),
        (
            "primitive meets NoCopy",
            format!("{head}fn f<T: NoCopy>(x: T) {{}}\nfn main() {{ f(1) }}"),
            vec![],
        ),
        (
            "let NoCopy is valid",
            "fn main() {\n    let NoCopy = 1\n    print(NoCopy)\n}".to_string(),
            vec![],
        ),
        (
            "type alias to any NoCopy",
            "type Bad = any NoCopy\nfn main() {}".to_string(),
            vec![(NoCopyNotAllowed, (1, 16))],
        ),
        (
            "type alias to any Display is valid",
            "type Shown = any Display\nfn f(x: Shown) { print(x) }\nfn main() { f(1) }".to_string(),
            vec![],
        ),
        (
            "bound does not give copy",
            "fn p<T>(x: T) {}\nfn f<T: NoCopy>(x: T) { p(x) }\nfn main() {}".to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (2, 27))],
        ),
        (
            "uncounted NoCopy struct needs move",
            "struct D: NoCopy { n: i64 }\nfn main() {\n    let a = D(n: 1)\n    let b = a\n}"
                .to_string(),
            vec![(Code::MoveRequired, (4, 13))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn any_r_and_no_copy_should_have_no_help() {
    let src = "interface R { fn n(self) -> i64 }\nfn f(x: any R & NoCopy) {}\nfn main() {}";
    let ds = crate::front_end::checked(src).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), AnyForm);
    let lines = source::LineIndex::new(src);
    let json = crate::diagnostic::json::diagnostic(&ds[0], "test.sisu", src, &lines);
    assert!(json.contains("\"help\":null"), "{json}");
}

#[test]
fn no_copy_as_type_should_offer_no_any_help() {
    let src = "type A = NoCopy\nfn main() {}";
    let (_, ds) = checked(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), InterfaceAsType);
    let lines = source::LineIndex::new(src);
    let json = crate::diagnostic::json::diagnostic(&ds[0], "test.sisu", src, &lines);
    assert!(json.contains("\"help\":null"), "{json}");
}

#[test]
fn extend_struct_no_copy_help_should_depend_on_existing_mark() {
    let unmarked = "struct File {}\nextend File: NoCopy {}\nfn main() {}";
    let marked = "struct File: NoCopy {}\nextend File: NoCopy {}\nfn main() {}";
    let (_, ds_unmarked) = checked(unmarked);
    let (_, ds_marked) = checked(marked);
    assert_eq!(ds_unmarked.len(), 1, "{ds_unmarked:?}");
    assert_eq!(ds_marked.len(), 1, "{ds_marked:?}");
    assert_eq!(ds_unmarked[0].code(), NoCopyNotAllowed);
    assert_eq!(ds_marked[0].code(), NoCopyNotAllowed);
    let l_unmarked = source::LineIndex::new(unmarked);
    let l_marked = source::LineIndex::new(marked);
    let j_unmarked =
        crate::diagnostic::json::diagnostic(&ds_unmarked[0], "test.sisu", unmarked, &l_unmarked);
    let j_marked =
        crate::diagnostic::json::diagnostic(&ds_marked[0], "test.sisu", marked, &l_marked);
    assert!(!j_unmarked.contains("\"help\":null"), "{j_unmarked}");
    assert!(j_marked.contains("\"help\":null"), "{j_marked}");
}

#[test]
fn mut_move_arg_and_move_self_annotation_should_be_e0011() {
    let rows = [
        (
            "f(mut move x)",
            "fn f(mut x: i64) {}\nfn main() {\n    let mut a = 1\n    f(mut move a)\n}".to_string(),
            vec![(Expected, (4, 11))],
        ),
        (
            "f(mut x: move c)",
            "fn f(mut x: i64) {}\nfn main() {\n    let mut a = 1\n    f(mut x: move a)\n}"
                .to_string(),
            vec![(Expected, (4, 14))],
        ),
        (
            "f(x: mut move c)",
            "fn f(mut x: i64) {}\nfn main() {\n    let mut a = 1\n    f(x: mut move a)\n}"
                .to_string(),
            vec![(Expected, (4, 14))],
        ),
        (
            "move self with type annotation",
            "struct S {\n    fn close(move self: S) {}\n}\nfn main() {}".to_string(),
            vec![(Expected, (2, 23))],
        ),
        (
            "move self with type annotation in extend",
            "struct S {}\nextend S {\n    fn close(move self: S) {}\n}\nfn main() {}".to_string(),
            vec![(Expected, (3, 23))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn const_move_should_be_e0086() {
    let src = "const X = move 1\nfn main() {}";
    let (_, ds) = checked(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::ConstantNotKnown);
    assert_eq!(at(src, ds[0].span()), (1, 11));
}

#[test]
fn holds_table_move_only_should_be_linear_on_alias_dag() {
    let make = |depth: usize| {
        use std::fmt::Write as _;
        let mut src =
            String::from("struct S0: NoCopy {}\nstruct P<A: NoCopy, B: NoCopy> { a: A; b: B }\n");
        src.push_str("type A0 = S0\n");
        for i in 1..=depth {
            let _ = writeln!(src, "type A{i} = P<A{}, A{}>", i - 1, i - 1);
        }
        let _ = writeln!(src, "struct Root {{ x: A{depth} }}");
        src.push_str("fn main() {}\n");
        src
    };
    let steps = |depth: usize| {
        let src = make(depth);
        TYPE_WALK_STEPS.set(0);
        let (_, ds) = checked(&src);
        assert!(
            ds.iter().all(|d| d.code().severity() != Severity::Error),
            "{ds:?}"
        );
        TYPE_WALK_STEPS.get()
    };
    assert_near_linear_at(8, steps);
}

#[test]
fn layout_types_should_propagate_move_only_through_arrays_enums_and_cycles() {
    // Declare `Wrap`, `Boxed`, `A`, and `B` before `File` so a single pass would miss them.
    let src = "\
struct Wrap { xs: [File] }
enum Boxed { Items([File]) }
struct A { bs: [B] }
struct B { xs: [A]; fs: [File] }
struct Plain { n: i64 }
struct File: NoCopy { fd: i64 }
struct Tag<T: NoCopy> { id: i64 }
enum Mark<T: NoCopy> { One(i64) }
fn main() {
    let _t1: Tag<File>? = None
    let _t2: Tag<i64>? = None
    let _m1: Mark<File>? = None
    let _m2: Mark<i64>? = None
}
";
    let (program, ds) = checked(src);
    assert!(
        ds.iter().all(|d| d.code().severity() != Severity::Error),
        "{ds:?}"
    );
    let program = program.expect("program should check");
    let struct_flag = |p: &tir::Program, name: &str| {
        p.structs
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("missing struct {name}"))
            .move_only
    };
    let enum_flag = |p: &tir::Program, name: &str| {
        p.enums
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing enum {name}"))
            .move_only
    };
    assert!(struct_flag(&program, "File"));
    assert!(struct_flag(&program, "Wrap"));
    assert!(struct_flag(&program, "A"));
    assert!(struct_flag(&program, "B"));
    assert!(!struct_flag(&program, "Plain"));
    assert!(enum_flag(&program, "Boxed"));

    let mono = crate::mono::instantiate(program).expect("mono should succeed");
    assert!(struct_flag(&mono, "Tag<File>"));
    assert!(!struct_flag(&mono, "Tag<i64>"));
    assert!(enum_flag(&mono, "Mark<File>"));
    assert!(!enum_flag(&mono, "Mark<i64>"));
}

fn with_move_only_probe<R>(
    src: &str,
    params: &str,
    ty: &str,
    f: impl FnOnce(&mut Checker<'_>, Type) -> R,
) -> R {
    use std::fmt::Write as _;
    let mut full = src.to_string();
    if params.is_empty() {
        let _ = writeln!(full, "fn probe(x: {ty}) {{}}");
    } else {
        let _ = writeln!(full, "fn probe<{params}>(x: {ty}) {{}}");
    }
    let lexed = crate::lexer::lex(&full).expect("source should lex");
    let program = crate::parser::parse(lexed, false).program;
    let prelude = prelude_program("");
    let mut checker = Checker::new(&program, &full, &prelude.text);
    let items: Vec<&ast::Item> = program.items.iter().chain(&prelude.program.items).collect();
    checker.declare_items(&items, program.items.len(), &program.broken);
    checker.holds_table = checker.holds_table();
    let probe = checker
        .signatures
        .iter()
        .find(|s| s.name == "probe")
        .expect("probe should exist");
    let param_ty = probe.params[0].expect("probe param type should resolve");
    let (scope, bounds) = (probe.type_params.clone(), probe.bounds.clone());
    let (out, _) = checker.with_body(Body::default(), |c| {
        c.body.types.set_type_scope(&scope, bounds);
        f(c, param_ty)
    });
    out
}

#[test]
fn is_move_only_should_classify_types_and_scale_on_branching_dag() {
    let base = "struct File: NoCopy {}\n";
    let rows = [
        ("NoCopy struct", base, "", "File", true),
        ("array of File", base, "", "[File]", true),
        ("optional File", base, "", "File?", true),
        ("copyable primitive", base, "", "i64", false),
        ("bounded param", base, "T: NoCopy", "T", true),
        ("plain param", base, "T", "T", false),
    ];
    for (name, src, params, ty, want) in rows {
        let got = with_move_only_probe(src, params, ty, |c, t| c.is_move_only(t));
        assert_eq!(got, want, "row `{name}`");
    }

    let concrete_steps = |depth: usize| {
        use std::fmt::Write as _;
        let mut src = String::from(
            "struct S0: NoCopy {}\nstruct P<A: NoCopy, B: NoCopy> { a: A; b: B }\ntype A0 = S0\n",
        );
        for i in 1..=depth {
            let _ = writeln!(src, "type A{i} = P<A{}, A{}>", i - 1, i - 1);
        }
        with_move_only_probe(&src, "", &format!("A{depth}"), |c, t| {
            c.holds_table = c.holds_table();
            TYPE_WALK_STEPS.set(0);
            assert!(c.is_move_only(t));
            TYPE_WALK_STEPS.get()
        })
    };
    assert_near_linear_at(8, concrete_steps);

    let param_steps = |params: &'static str, want: bool| {
        move |depth: usize| {
            use std::fmt::Write as _;
            // Include a `NoCopy` struct so `is_move_only` takes the full DAG walk instead of the
            // fast path.
            let mut param_src = String::from(
                "struct File: NoCopy {}\nstruct P<A: NoCopy, B: NoCopy> { a: A; b: B }\n",
            );
            param_src.push_str("type A0<T> = [T]\n");
            for i in 1..=depth {
                let _ = writeln!(param_src, "type A{i}<T> = P<A{}<T>, A{}<T>>", i - 1, i - 1);
            }
            with_move_only_probe(&param_src, params, &format!("A{depth}<T>"), |c, t| {
                TYPE_WALK_STEPS.set(0);
                assert_eq!(c.is_move_only(t), want);
                TYPE_WALK_STEPS.get()
            })
        }
    };
    assert_near_linear_at(8, param_steps("T: NoCopy", true));
    assert_near_linear_at(8, param_steps("T", false));
}

#[test]
fn interface_param_no_copy_should_not_suppress_other_errors() {
    let src = "\
interface A { type Item }
interface Convert<X> {}
interface B<T: A & NoCopy, U: Convert<T.Item>> { fn m(self, x: T.Missing, y: U) }
fn main() {}
";
    let (_, ds) = checked(src);
    let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert!(codes.contains(&NoCopyNotAllowed), "{ds:?}");
    assert!(codes.contains(&UnknownType), "{ds:?}");
}

#[test]
fn duplicate_no_copy_on_struct_should_be_e0153() {
    let src = "struct File: NoCopy, NoCopy {}\nfn main() {}";
    let (_, ds) = checked(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), ConformsTwice);
    assert_eq!(at(src, ds[0].span()), (1, 22));
}

#[test]
fn generated_no_copy_should_hold_for_every_type() {
    let src = "struct S {}\nfn main() {}";
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("program should check");
    let s = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
    assert_eq!(
        generated(program.lang, s, program.lang.no_copy),
        Generated::Holds
    );
    assert_eq!(
        generated(program.lang, Type::I64, program.lang.no_copy),
        Generated::Holds
    );
}

#[test]
fn plain_type_parameter_should_reject_move_only() {
    let file = "struct File: NoCopy {}\n";
    let rows = [
        (
            "generic function",
            format!("{file}fn f<T>(x: T) {{}}\nfn main() {{\n    f(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 7))],
        ),
        (
            "generic struct",
            format!("{file}struct B<T> {{ v: T }}\nfn main() {{\n    let _ = B(v: File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 18))],
        ),
        (
            "alias is only a name",
            format!("{file}type A<T> = [T]\nfn f(x: A<File>) {{}}\nfn main() {{}}"),
            vec![],
        ),
        (
            "alias to plain struct rejects move-only",
            format!(
                "{file}struct B<T> {{ v: T }}\ntype A<T> = B<T>\nfn f(x: A<File>) {{}}\nfn main() {{}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (4, 9))],
        ),
        (
            "generic interface",
            format!(
                "{file}interface I<T> {{ fn m(self, x: T) }}\nfn f<U: I<File>>(x: U) {{}}\nfn main() {{}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (3, 11))],
        ),
        (
            "NoCopy opt-in function",
            format!("{file}fn f<T: NoCopy>(x: T) {{}}\nfn main() {{\n    f(File())\n}}"),
            vec![],
        ),
        (
            "copyable instance of NoCopy struct",
            format!(
                "{file}struct B<T: NoCopy> {{ v: T }}\nfn main() {{\n    let b = B(v: 1)\n    let c = b\n    print(b.v + c.v)\n}}"
            ),
            vec![],
        ),
        (
            "associated type choice",
            format!(
                "{file}interface I {{ type A }}\nstruct S: I {{\n    type A = File\n}}\nfn main() {{}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (4, 14))],
        ),
        (
            "NoCopy param without Display in print",
            "fn f<T: NoCopy>(x: T) {\n    print(x)\n}\nfn main() {}".to_string(),
            vec![(Code::CannotDisplay, (2, 11))],
        ),
        (
            "NoCopy param with Display in print",
            "fn f<T: NoCopy & Display>(x: T) {\n    print(x)\n}\nfn main() {}".to_string(),
            vec![],
        ),
        (
            "plain extend method on move-only instance",
            format!(
                "{file}struct B<T: NoCopy> {{ v: T }}\nextend<T> B<T> {{ fn m(self) {{}} }}\nfn main() {{\n    B(v: File()).m()\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (5, 5))],
        ),
        (
            "Option and Result opt in for move-only types",
            format!("{file}fn f(a: Option<File>, b: Result<File, string>) {{}}\nfn main() {{}}"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn plain_type_parameter_help_should_match_owner() {
    let iface_src = "struct File: NoCopy {}\ninterface I<T> { fn m(self, x: T) }\nfn f<U: I<File>>(x: U) {}\nfn main() {}";
    let fn_src = "struct File: NoCopy {}\nfn f<T>(x: T) {}\nfn main() {\n    f(File())\n}";
    let eq_src = "struct File: NoCopy {}\nextend File: Eq {\n    fn eq(self, other: File) -> bool { true }\n}\nfn f<T: Eq>(x: T) {}\nfn main() {\n    f(File())\n}";
    let check_one = |src: &str, want_fix: bool| {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{src}\n{ds:?}");
        assert_eq!(ds[0].code(), Code::MoveOnlyNeedsCopy);
        assert_eq!(!ds[0].fixes().is_empty(), want_fix, "{src}\n{ds:?}");
    };
    check_one(iface_src, false);
    check_one(fn_src, false);
    check_one(eq_src, false);
}

#[test]
fn written_and_mut_bound_type_args_should_reject_move_only() {
    let file = "struct File: NoCopy {}\n";
    let rows = [
        (
            "written arg on generic fn",
            format!("{file}fn id<T>(x: T) {{}}\nfn main() {{\n    id<File>(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 8))],
        ),
        (
            "written arg with no value args",
            format!("{file}fn mk<T>() {{}}\nfn main() {{\n    mk<File>()\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 8))],
        ),
        (
            "written arg on generic method",
            format!(
                "{file}struct S {{\n    fn m<T>(self) {{}}\n}}\nfn main() {{\n    S().m<File>()\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (6, 11))],
        ),
        (
            "mut-bound generic param",
            format!(
                "{file}fn touch<T>(mut x: T) {{}}\nfn main() {{\n    let mut f = File()\n    touch(mut f)\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (5, 15))],
        ),
        (
            "exchange on move-only after opt-in",
            format!(
                "{file}fn main() {{\n    let mut f = File()\n    let _ = exchange(mut f, File())\n}}"
            ),
            vec![],
        ),
        (
            "unit enum variant with written type arg",
            format!("{file}enum E<T> {{\n    A\n}}\nfn main() {{\n    let _ = E<File>.A\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (6, 15))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn plain_generic_conformance_should_not_match_move_only() {
    let head = "struct File: NoCopy {}\nstruct Box<T: NoCopy> {\n    v: T\n}\ninterface K {}\n";
    let rows = [
        (
            "plain extend Eq does not cover Box<File>",
            format!(
                "{head}extend<T> Box<T>: Eq {{\n    fn eq(self, other: Box<T>) -> bool {{ true }}\n}}\nfn main() {{\n    let _ = Box(v: File()) == Box(v: File())\n}}"
            ),
            vec![(Code::NoOperator, (10, 13))],
        ),
        (
            "plain extend Display does not cover Box<File>",
            format!(
                "{head}extend<T> Box<T>: Display {{\n    fn to_string(self) -> string {{ \"box\" }}\n}}\nfn main() {{\n    print(Box(v: File()))\n}}"
            ),
            vec![(Code::CannotDisplay, (10, 11))],
        ),
        (
            "plain extend K does not cover Box<File>",
            format!(
                "{head}extend<T> Box<T>: K {{}}\nfn need<X: NoCopy & K>(x: X) {{}}\nfn main() {{\n    need(Box(v: File()))\n}}"
            ),
            vec![(Code::NotConform, (9, 10))],
        ),
        (
            "NoCopy extend K covers Box<File>",
            format!(
                "{head}extend<T: NoCopy> Box<T>: K {{}}\nfn need<X: NoCopy & K>(x: X) {{}}\nfn main() {{\n    need(Box(v: File()))\n}}"
            ),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn to_string_method_should_require_display_for_move_only() {
    let file = "struct File: NoCopy {\n    fd: i64\n}\n";
    let rows = [
        (
            "concrete move-only struct",
            format!("{file}fn main() {{\n    let _ = File(fd: 1).to_string()\n}}"),
            vec![(Code::NoMember, (5, 25))],
        ),
        (
            "NoCopy type param without Display",
            "fn f<T: NoCopy>(x: T) {\n    let _ = x.to_string()\n}\nfn main() {}".to_string(),
            vec![(Code::NoMember, (2, 15))],
        ),
        (
            "array of move-only struct",
            format!("{file}fn main() {{\n    let _ = [File(fd: 1)].to_string()\n}}"),
            vec![(Code::NoMember, (5, 27))],
        ),
        (
            "optional of move-only struct",
            format!("{file}fn main() {{\n    let o: File? = None\n    let _ = o.to_string()\n}}"),
            vec![(Code::NoMember, (6, 15))],
        ),
        (
            "written Display allows to_string",
            format!(
                "{file}extend File: Display {{\n    fn to_string(self) -> string {{ \"f\" }}\n}}\nfn main() {{\n    let _ = File(fd: 1).to_string()\n}}"
            ),
            vec![],
        ),
        (
            "NoCopy and Display bound allows to_string",
            "fn f<T: NoCopy & Display>(x: T) {\n    let _ = x.to_string()\n}\nfn main() {}"
                .to_string(),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn alias_in_program_without_no_copy_structs_should_keep_applied_check() {
    let rows = [
        (
            "struct alias",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nfn f<T: NoCopy>(x: A<T>) {}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (3, 20))],
        ),
        (
            "enum alias",
            "enum E<T> { V(T) }\ntype A<T> = E<T>\nfn f<T: NoCopy>(x: A<T>) {}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (3, 20))],
        ),
        (
            "compound NoCopy bound",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nfn f<T: Eq & NoCopy>(x: A<T>) {}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (3, 25))],
        ),
        (
            "struct type param",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nstruct S<T: NoCopy> { x: A<T> }\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (3, 26))],
        ),
        (
            "struct method",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nstruct S {\n    fn m<T: NoCopy>(self, x: A<T>) {}\n}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (4, 30))],
        ),
        (
            "enum type param",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nenum E<T: NoCopy> { V(A<T>) }\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (3, 23))],
        ),
        (
            "enum method",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nenum E {\n    V\n    fn m<T: NoCopy>(self, x: A<T>) {}\n}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (5, 30))],
        ),
        (
            "extend method",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nstruct W {}\nextend W {\n    fn m<T: NoCopy>(self, x: A<T>) {}\n}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (5, 30))],
        ),
        (
            "extend type param",
            "struct B<T> { v: T }\ntype A<T> = B<T>\nextend<T: NoCopy> B<T> {\n    fn m(self, x: A<T>) {}\n}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (4, 19))],
        ),
        (
            "interface method",
            "struct B<T> { v: T }\ntype A<T> = B<T>\ninterface I {\n    fn m<T: NoCopy>(self, x: A<T>)\n}\nfn main() {}"
                .to_string(),
            vec![(Code::MoveOnlyNeedsCopy, (4, 30))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn unbounded_generic_alias_chain_without_no_copy_should_skip_use_checks() {
    use std::fmt::Write;
    let mut src = String::from("enum P<A, B> {\n    X(A)\n    Y(B)\n}\ntype B0<T> = P<T, T>\n");
    for i in 1..=20 {
        writeln!(src, "type B{i}<T> = P<B{}<T>, B{}<T>>", i - 1, i - 1)
            .expect("writing to a string should succeed");
    }
    src.push_str("fn main() {\n    let b0: B0<i64> = P.Y(1)\n");
    for i in 1..=20 {
        writeln!(src, "    let b{i}: B{i}<i64> = P.X(b{})", i - 1)
            .expect("writing to a string should succeed");
    }
    src.push_str("    let _ = b20\n}\n");
    alias::USE_CHECK_STEPS.set(0);
    let (_, ds) = checked_with(PRELUDE_SOURCE, &src);
    assert!(ds.is_empty(), "expected no diagnostics, got {ds:?}");
    assert_eq!(alias::USE_CHECK_STEPS.get(), 0);
}

#[test]
fn open_vars_settled_to_move_only_should_report_copy_and_display_errors() {
    let file = "struct File: NoCopy {}\n";
    let rows = [
        (
            "open array print",
            format!(
                "{file}fn main() {{\n    let mut xs = []\n    print(xs)\n    xs.push(File())\n}}"
            ),
            vec![(Code::CannotDisplay, (4, 11))],
        ),
        (
            "open array interpolate",
            format!(
                "{file}fn main() {{\n    let mut xs = []\n    let _ = \"{{xs}}\"\n    xs.push(File())\n}}"
            ),
            vec![(Code::CannotDisplay, (4, 15))],
        ),
        (
            "open array slice",
            format!(
                "{file}fn main() {{\n    let mut xs = []\n    let _ = xs[0..0]\n    xs.push(File())\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (4, 13))],
        ),
        (
            "open array fill",
            format!(
                "{file}fn main() {{\n    let mut xs = []\n    let _ = [xs; 2]\n    xs.push(File())\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (4, 14))],
        ),
        (
            "open array dbg",
            format!(
                "{file}fn main() {{\n    let mut xs = []\n    let _ = dbg(xs)\n    xs.push(File())\n}}"
            ),
            vec![(Code::MoveOnlyNeedsCopy, (4, 17))],
        ),
        (
            "open array plain extend method",
            format!(
                "{file}struct B<T: NoCopy> {{ v: T }}\nextend<T> B<T> {{ fn m(self) {{}} }}\nfn main() {{\n    let mut xs = []\n    B(v: xs).m()\n    xs.push(File())\n}}"
            ),
            vec![
                (Code::MoveOnlyNeedsCopy, (6, 5)),
                (Code::MoveRequired, (6, 10)),
            ],
        ),
        (
            "open optional print",
            format!("{file}fn main() {{\n    let mut o = None\n    print(o)\n    o = File()\n}}"),
            vec![(Code::CannotDisplay, (4, 11))],
        ),
        (
            "open optional interpolate",
            format!(
                "{file}fn main() {{\n    let mut o = None\n    let _ = \"{{o}}\"\n    o = File()\n}}"
            ),
            vec![(Code::CannotDisplay, (4, 15))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn safe_access_pop_should_report_may_be_none_without_safe_fix() {
    let opt_src = "fn main() {\n    let o: [i64]? = None\n    let _ = o?.pop()\n}";
    let (_, ds) = checked(opt_src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::MayBeNone);

    let field_src = "struct Holder { xs: [i64] }\nfn main() {\n    let mut o: Holder? = None\n    let _ = o?.xs.pop()\n}";
    let (_, ds2) = checked(field_src);
    assert_eq!(ds2.len(), 1, "{ds2:?}");
    assert_eq!(ds2[0].code(), Code::MayBeNone);
    assert!(
        ds2[0].fixes().iter().all(|f| !f.safe()),
        "o?.xs.pop() should have no safe fix: {ds2:?}"
    );
}

#[test]
fn pop_should_mark_receiver_read_and_skip_w0016() {
    let rows = [
        (
            "while let pop local array",
            "fn main() {\n    let mut xs = [1, 2]\n    while let Some(x) = xs.pop() {\n        print(x)\n    }\n}"
                .to_string(),
            vec![],
        ),
        (
            "if let pop struct field",
            "struct Holder { xs: [i64] }\nfn main() {\n    let mut s = Holder(xs: [1, 2])\n    if let Some(x) = s.xs.pop() {\n        print(x)\n    }\n}"
                .to_string(),
            vec![],
        ),
        (
            "pop on copy of element skips W0016",
            "struct Bank { accounts: [[i64]] }\nfn main() {\n    let bank = Bank(accounts: [[1, 2]])\n    let mut a = bank.accounts[0]\n    print(a.pop().to_string())\n}"
                .to_string(),
            vec![],
        ),
        (
            "is_empty on open empty array",
            "fn main() {\n    let mut xs = []\n    print(xs.is_empty())\n    xs.push(1)\n}"
                .to_string(),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn copy_requiring_positions_should_report_e0180() {
    let head = "struct File: NoCopy {}\ninterface K {}\nextend File: K {}\n";
    let rows = [
        (
            "conversion to any",
            format!("{head}fn main() {{\n    let _a: any K = File()\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (5, 21))],
        ),
        (
            "slice",
            format!("{head}fn main() {{\n    let xs = [File()]\n    let _s = xs[0..1]\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (6, 14))],
        ),
        (
            "array fill",
            format!("{head}fn main() {{\n    let _ys = [File(); 2]\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (5, 16))],
        ),
        (
            "dbg",
            format!("{head}fn main() {{\n    let _ = dbg(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (5, 17))],
        ),
        (
            "array fill of None for optional move-only is valid",
            format!("{head}fn main() {{\n    let _ys: [File?] = [None; 2]\n}}"),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn move_only_type_should_have_no_generated_conformance() {
    let file = "struct File: NoCopy { n: i64 }\n";
    let rows = [
        (
            "no generated eq",
            format!("{file}fn main() {{\n    let _ = File(n: 1) == File(n: 1)\n}}"),
            vec![(Code::NoOperator, (3, 13))],
        ),
        (
            "written File Eq does not generate array Eq",
            format!(
                "{file}extend File: Eq {{\n    fn eq(self, other: File) -> bool {{ self.n == other.n }}\n}}\nfn main() {{\n    let _ = [File(n: 1)] == [File(n: 1)]\n}}"
            ),
            vec![(Code::NoOperator, (6, 13))],
        ),
        (
            "no generated print",
            format!("{file}fn main() {{\n    print(File(n: 1))\n}}"),
            vec![(Code::CannotDisplay, (3, 11))],
        ),
        (
            "no generated eprint",
            format!("{file}fn main() {{\n    eprint(File(n: 1))\n}}"),
            vec![(Code::CannotDisplay, (3, 12))],
        ),
        (
            "written Display allows print",
            format!(
                "{file}extend File: Display {{\n    fn to_string(self) -> string {{ \"File\" }}\n}}\nfn main() {{\n    print(File(n: 1))\n}}"
            ),
            vec![],
        ),
        (
            "no generated Display in interpolation",
            format!("{file}fn main() {{\n    let _ = \"{{File(n: 1)}}\"\n}}"),
            vec![(Code::CannotDisplay, (3, 15))],
        ),
        (
            "dbg is E0187",
            format!("{file}fn main() {{\n    let _ = dbg(File(n: 1))\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (3, 17))],
        ),
        (
            "optional None comparison stays valid",
            format!("{file}fn main() {{\n    let o: File? = None\n    print(o == None)\n}}"),
            vec![],
        ),
        (
            "typed const of struct type is E0085",
            format!("{file}const F: File = File(n: 1)\nfn main() {{}}"),
            vec![(Code::ConstantType, (2, 10))],
        ),
        (
            "untyped const of struct type is E0086",
            format!("{file}const F = File(n: 1)\nfn main() {{}}"),
            vec![(Code::ConstantNotKnown, (2, 11))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn array_pop_on_immutable_root_should_be_e0001() {
    let rows = [
        (
            "immutable let binding",
            "fn main() {\n    let xs = [1, 2]\n    let _ = xs.pop()\n}".to_string(),
            vec![(Code::AssignToImmutable, (3, 13))],
        ),
        (
            "temporary array literal",
            "fn main() {\n    let _ = [1, 2].pop()\n}".to_string(),
            vec![(Code::AssignToExpression, (2, 13))],
        ),
        (
            "user pop method stays allowed on immutable struct",
            "struct S {\n    fn pop(self) -> i64 { 1 }\n}\nfn main() {\n    let s = S()\n    print(s.pop())\n}"
                .to_string(),
            vec![],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn move_only_wrapper_should_not_get_generated_eq_or_display() {
    let src = "\
struct File: NoCopy { n: i64 }
extend File: Eq {
    fn eq(self, other: File) -> bool { self.n == other.n }
}
extend File: Display {
    fn to_string(self) -> string { \"File\" }
}
struct Conn { f: File }
fn main() {
    let _a = [File(n: 1)] == [File(n: 1)]
    let _b = Conn(f: File(n: 1)) == Conn(f: File(n: 1))
    print(Conn(f: File(n: 1)))
}
";
    let (_, ds) = checked(src);
    let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert_eq!(
        codes,
        vec![Code::NoOperator, Code::NoOperator, Code::CannotDisplay],
        "{ds:?}"
    );
}

#[test]
fn open_receiver_on_plain_conformance_and_prelude_methods_should_reject_move_only() {
    let file = "struct File: NoCopy {}\n";
    let box_k = format!(
        "{file}struct Box<T: NoCopy> {{ v: T }}\ninterface K {{ fn dup_len(self) -> i64; fn touch(mut self) }}\nextend<T> Box<T>: K {{\n    fn dup_len(self) -> i64 {{ 1 }}\n    fn touch(mut self) {{}}\n}}\n"
    );
    let box_disp = format!(
        "{file}struct Box<T: NoCopy> {{ v: T }}\nextend<T> Box<T>: Display {{\n    fn to_string(self) -> string {{ \"b\" }}\n}}\n"
    );
    let box_eq = format!(
        "{file}struct Box<T: NoCopy> {{ v: T }}\nextend<T> Box<T>: Eq {{\n    fn eq(self, other: Box<T>) -> bool {{ true }}\n}}\n"
    );
    let rows = [
        (
            "plain conformance dup_len on open receiver",
            format!("{box_k}fn main() {{\n    let mut xs = []\n    let _ = Box(v: xs).dup_len()\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (10, 13)), (Code::MoveRequired, (10, 20))],
        ),
        (
            "plain conformance mut self touch on open receiver",
            format!("{box_k}fn main() {{\n    let mut xs = []\n    let mut b = Box(v: xs)\n    b.touch()\n    xs.push(File())\n}}"),
            vec![(Code::MoveRequired, (10, 24)), (Code::MoveOnlyNeedsCopy, (11, 5))],
        ),
        (
            "plain conformance Display to_string on open receiver",
            format!("{box_disp}fn main() {{\n    let mut xs = []\n    let _ = Box(v: xs).to_string()\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (8, 13)), (Code::MoveRequired, (8, 20))],
        ),
        (
            "plain conformance Eq eq on open receiver",
            format!("{box_eq}fn main() {{\n    let mut xs = []\n    let b = Box(v: xs)\n    let _ = b.eq(b)\n    xs.push(File())\n}}"),
            vec![(Code::MoveRequired, (8, 20)), (Code::MoveOnlyNeedsCopy, (9, 13))],
        ),
        (
            "prelude first on open array",
            format!("{file}fn main() {{\n    let mut xs = []\n    let _ = xs.first()\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 13))],
        ),
        (
            "prelude last on open array",
            format!("{file}fn main() {{\n    let mut xs = []\n    let _ = xs.last()\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 13))],
        ),
        (
            "prelude get on open array",
            format!("{file}fn main() {{\n    let mut xs = []\n    let _ = xs.get(0)\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (4, 13))],
        ),
        (
            "prelude contains on open array",
            format!("{file}extend File: Eq {{ fn eq(self, other: File) -> bool {{ true }} }}\nfn main() {{\n    let mut xs = []\n    let _ = xs.contains(File())\n    xs.push(File())\n}}"),
            vec![(Code::MoveOnlyNeedsCopy, (5, 13))],
        ),
        (
            "generic fn with NoCopy bound and zero NoCopy structs",
            "struct Box<T: NoCopy> { v: T }\ninterface K { fn k(self) }\nextend<T> Box<T>: K { fn k(self) {} }\nfn f<U: NoCopy>(u: U) {\n    let mut xs = []\n    let b = Box(v: xs)\n    b.k()\n    xs.push(u)\n}\nfn main() {}"
                .to_string(),
            vec![
                (Code::MoveRequired, (6, 20)),
                (Code::MoveOnlyNeedsCopy, (7, 5)),
                (Code::CannotMove, (8, 13)),
            ],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn safe_pop_on_non_optional_unknown_and_double_optional_should_not_duplicate_e0062() {
    let rows = [
        (
            "non-optional array safe pop emits only E0049",
            "fn main() {\n    let mut xs = [1, 2]\n    let _ = xs?.pop()\n}".to_string(),
            vec![(Code::SafeAccessNotOptional, (3, 13))],
        ),
        (
            "unknown binding safe pop emits only E0033",
            "fn main() {\n    let _ = nope?.pop()\n}".to_string(),
            vec![(Code::BindingNotFound, (2, 13))],
        ),
        (
            "double optional safe pop emits single E0062",
            "fn main() {\n    let mut o: [i64]?? = None\n    let _ = o?.pop()\n}".to_string(),
            vec![(Code::MayBeNone, (3, 13))],
        ),
    ];
    error_rows(&rows);
    let (_, ds) = checked_with(
        PRELUDE_SOURCE,
        "fn main() {\n    let mut xs = [1, 2]\n    let _ = xs?.pop()\n}",
    );
    assert!(
        ds.iter().all(|d| d.code() != Code::NeverReassigned),
        "xs?.pop() should not emit W0002: {ds:?}"
    );
}
