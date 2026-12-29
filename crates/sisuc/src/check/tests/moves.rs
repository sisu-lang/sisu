//! Tests for the linear move checker, safe-fix gating, overlap rules, and scaling bounds.

use std::fmt::Write;

use super::*;
use crate::check::moves::MOVE_STEPS;
use crate::diagnostic::Code;
use crate::mir::tests::assert_near_linear_at;
use Code::{
    AssignToImmutable, AssignToSelf, CannotMove, MoveOnlyNeedsCopy, MoveRequired,
    MutArgumentNotPlace, MutParamEmptyAtExit, MutPlaceTwice, Overlap, UseAfterMove,
};

const PREAMBLE: &str = r#"
struct File: NoCopy {
    name: string
    fn size(self) -> i64 { self.name.len() }
    fn write(mut self, line: string) { self.name = "{self.name}{line}" }
    fn close(move self) -> i64 { self.name.len() }
    fn close_with(move self, n: i64) -> i64 { n + self.name.len() }
    fn close_with_file(move self, f: File) -> i64 { f.size() + self.name.len() }
}
struct Conn {
    f: File
    g: File
    id: i64
    name: string
    maybe_id: i64?
}
struct Holder { o: File? }
struct OptConn { f: File?; name: string }
struct Fd: NoCopy {
    fd: i64
    fn close_with(move self, o: Fd) -> i64 { self.fd + o.fd }
}
fn open() -> File { File(name: "f") }
fn g(move f: File) { print(f.close()) }
fn read(f: File) -> i64 { f.size() }
fn t(move f: File) -> bool { f.close() > 0 }
fn first(move f: File, n: i64) { print(n); g(move f) }
fn last(n: i64, move f: File) { print(n); g(move f) }
fn into(move f: File) -> i64 { f.close() }
fn h2(move c: Conn) -> i64 { c.id }
fn h3(move xs: [File]) -> File { File(name: "x") }
fn h_bool(move c: File) -> bool { c.close() > 0 }
fn h_opt_bool(move c: File?) -> bool { true }
fn make_conn() -> Conn { Conn(f: open(), g: open(), id: 1, name: "n", maybe_id: 1) }
fn make_holder() -> Holder { Holder(o: open()) }
fn make_files() -> [File] { [open()] }
fn p() -> bool { true }
fn q() -> bool { false }
fn next_opt() -> i64? { None }
fn next_file() -> File? { None }
"#;

fn codes_of(src: &str) -> Vec<Code> {
    let (_, ds) = checked(src);
    ds.iter()
        .filter(|d| d.code() != Code::NeverReassigned)
        .map(Diagnostic::code)
        .collect()
}

fn check_rows(name: &str, rows: &[(&str, String, Vec<Code>)]) {
    for (label, src, want) in rows {
        let got = codes_of(src);
        assert_eq!(got, *want, "{name} / row `{label}`:\nsrc:\n{src}");
    }
}

fn measure_steps(src: &str) -> usize {
    MOVE_STEPS.set(0);
    drop(checked(src));
    MOVE_STEPS.get()
}

#[test]
fn mut_parameter_exits_should_reject_empty_paths() {
    let rows = [
        (
            "end of body",
            format!("{PREAMBLE}\nfn f(mut c: File) {{ g(move c) }}\nfn main() {{}}"),
            vec![MutParamEmptyAtExit],
        ),
        (
            "early return",
            format!(
                "{PREAMBLE}\nfn f(mut c: File, b: bool) {{ g(move c); if b {{ return }}; c = open() }}\nfn main() {{}}"
            ),
            vec![MutParamEmptyAtExit],
        ),
        (
            "reassigned before exit",
            format!("{PREAMBLE}\nfn f(mut c: File) {{ g(move c); c = open() }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "panic is not an exit",
            format!("{PREAMBLE}\nfn f(mut c: File) {{ g(move c); panic(\"x\") }}\nfn main() {{}}"),
            vec![],
        ),
        (
            "never branch does not exit",
            format!(
                "{PREAMBLE}\nfn f(mut c: File, b: bool) {{ g(move c); if b {{ panic(\"x\") }}; c = open() }}\nfn main() {{}}"
            ),
            vec![],
        ),
        (
            "field of mut self empty at exit",
            format!(
                "{PREAMBLE}\nstruct H {{ f: File\n fn m(mut self) {{ g(move self.f) }} }}\nfn main() {{}}"
            ),
            vec![MutParamEmptyAtExit],
        ),
        (
            "field of mut self restored before exit",
            format!(
                "{PREAMBLE}\nstruct H {{ f: File\n fn m(mut self) {{ g(move self.f); self.f = open() }} }}\nfn main() {{}}"
            ),
            vec![],
        ),
    ];
    check_rows("mut_parameter_exits", &rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering all control-flow and evaluation-order rows"
)]
fn moves_should_follow_control_flow_and_evaluation_order() {
    let rows = [
        (
            "later loop turn",
            format!("{PREAMBLE}\nfn main() {{ let c = open(); while p() {{ g(move c) }} }}"),
            vec![UseAfterMove],
        ),
        (
            "break leaves loop",
            format!("{PREAMBLE}\nfn main() {{ let c = open(); while p() {{ g(move c); break }} }}"),
            vec![],
        ),
        (
            "reassigned in loop body",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); while p() {{ g(move c); c = open() }} }}"
            ),
            vec![],
        ),
        (
            "continue reaches loop head",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); while p() {{ if q() {{ g(move c); continue }}; print(1) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "while condition is part of turn",
            format!("{PREAMBLE}\nfn main() {{ let c = open(); while t(move c) {{ }} }}"),
            vec![UseAfterMove],
        ),
        (
            "while let scrutinee is part of turn",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut o: File? = open(); while let Some(f) = move o {{ g(move f) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "while body may not run",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); while p() {{ c = open() }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "outer continue sees earlier inner turn",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut d = open(); outer: while p() {{ print(d.size()); while q() {{ if q() {{ continue outer }}; d = open(); g(move d) }}; d = open() }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "second jump after undo adds",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); loop {{ if p() {{ c = open(); break }}; break }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "and short-circuit joins",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); let r = q() && {{ c = open(); true }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "or short-circuit joins",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); let r = q() || {{ c = open(); true }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "coalesce joins",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); let n = next_opt() ?? {{ c = open(); 1 }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "left-to-right arg order move then read",
            format!("{PREAMBLE}\nfn main() {{ let c = open(); first(move c, c.size()) }}"),
            vec![UseAfterMove],
        ),
        (
            "left-to-right arg order read then move",
            format!("{PREAMBLE}\nfn main() {{ let c = open(); last(c.size(), move c) }}"),
            vec![],
        ),
        (
            "held read copyable counted beside move",
            format!(
                "{PREAMBLE}\nfn h(a: string, move b: string) {{}}\nfn main() {{ let x = \"a{{1}}\"; h(x, move x) }}"
            ),
            vec![Overlap],
        ),
        (
            "sibling field reads after move",
            format!("{PREAMBLE}\nfn main() {{ let c = make_conn(); g(move c.f); print(c.id) }}"),
            vec![],
        ),
        (
            "whole with empty part cannot move",
            format!("{PREAMBLE}\nfn main() {{ let c = make_conn(); g(move c.f); let d = move c }}"),
            vec![UseAfterMove],
        ),
        (
            "whole after empty part restored",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = make_conn(); g(move c.f); c.f = open(); let d = move c; print(d.id) }}"
            ),
            vec![],
        ),
        (
            "write through empty prefix",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = make_conn(); let _ = h2(move c); c.f = open() }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "mut self on empty field",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = make_conn(); g(move c.f); c.f.write(\"x\") }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "compound assign sibling part beside moved part",
            format!("{PREAMBLE}\nfn main() {{ let mut c = make_conn(); c.id += into(move c.f) }}"),
            vec![],
        ),
        (
            "compound assign rhs emptied holder",
            format!("{PREAMBLE}\nfn main() {{ let mut c = make_conn(); c.id += h2(move c) }}"),
            vec![UseAfterMove],
        ),
        (
            "element assign rhs emptied array",
            format!("{PREAMBLE}\nfn main() {{ let mut xs = [open()]; xs[0] = h3(move xs) }}"),
            vec![UseAfterMove],
        ),
    ];
    check_rows("control_flow_and_order", &rows);
}

#[test]
fn move_rules_should_apply_to_all_types() {
    let setup = format!(
        "{PREAMBLE}\nstruct S {{ n: i64\n x: string\n fn done(move self) -> i64 {{ self.n }}\n fn done_with(move self, o: S) -> i64 {{ o.n }} }}\nstruct M2: NoCopy {{ n: i64\n fn m(move self) {{ let mut s = move self\n s.n = 1\n print(s.n) }} }}"
    );
    let rows = [
        (
            "scalar use after move",
            format!("{setup}\nfn main() {{ let x = 1; let y = move x; print(x) }}"),
            vec![UseAfterMove],
        ),
        (
            "scalar move valid",
            format!("{setup}\nfn main() {{ let x = 1; let y = move x; print(y) }}"),
            vec![],
        ),
        (
            "move temporary",
            format!("{setup}\nfn main() {{ let y = move 1 }}"),
            vec![CannotMove],
        ),
        (
            "move plain string param",
            format!("{setup}\nfn f(x: string) {{ let y = move x; print(y) }}\nfn main() {{}}"),
            vec![CannotMove],
        ),
        (
            "move string read binding",
            format!(
                "{setup}\nfn main() {{ let o: string? = \"a\"; if let Some(s) = o {{ let y = move s; print(y) }} }}"
            ),
            vec![CannotMove],
        ),
        (
            "copyable mut param empty at exit",
            format!(
                "{setup}\nfn f(mut xs: [i64]) {{ let ys = move xs; print(ys) }}\nfn main() {{}}"
            ),
            vec![MutParamEmptyAtExit],
        ),
        (
            "copyable mut param restored",
            format!(
                "{setup}\nfn f(mut xs: [i64]) {{ let ys = move xs; print(ys); xs = [] }}\nfn main() {{}}"
            ),
            vec![],
        ),
        (
            "move call result temporary",
            format!("{setup}\nfn main() {{ let c = make_conn(); print(move c.f.size()) }}"),
            vec![CannotMove],
        ),
        (
            "read field of moved temporary",
            format!("{setup}\nfn main() {{ let c = make_conn(); print((move c).f.size()) }}"),
            vec![],
        ),
        (
            "copyable move self keeps place",
            format!(
                "{setup}\nfn main() {{ let s = S(n: 1, x: \"a{{1}}\"); print(s.done()); print(s.n) }}"
            ),
            vec![],
        ),
        (
            "copyable move self beside read",
            format!(
                "{setup}\nfn main() {{ let s = S(n: 1, x: \"a{{1}}\"); print(s.done_with(s)) }}"
            ),
            vec![],
        ),
        (
            "assign field of move param",
            format!("{setup}\nfn w(move c: Conn) {{ c.id = 1 }}\nfn main() {{}}"),
            vec![AssignToImmutable],
        ),
        (
            "assign field of move self",
            "struct M: NoCopy { n: i64; fn m(move self) { self.n = 1 } }\nfn main() {}".to_string(),
            vec![AssignToImmutable],
        ),
    ];
    check_rows("move_rules_all_types", &rows);
}

#[test]
fn move_self_and_move_param_mutations_should_not_suggest_mut_self() {
    let src_self_field = "struct M: NoCopy {\n    n: i64\n    fn m(move self) {\n        self.n = 1\n    }\n}\nfn main() {}";
    let ds = checked(src_self_field).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), AssignToImmutable);
    assert!(
        ds[0].fixes().is_empty(),
        "should not offer `mut self` fix: {ds:?}"
    );

    let src_self_assign = "struct M: NoCopy {\n    n: i64\n    fn m(move self) {\n        self = M(n: 2)\n    }\n}\nfn main() {}";
    let ds = checked(src_self_assign).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), AssignToSelf);
    assert!(
        ds[0].fixes().is_empty(),
        "should not offer `mut self` fix: {ds:?}"
    );

    let src_self_mut = "struct M: NoCopy {\n    n: i64\n    fn m(move self) {\n        take(mut self)\n    }\n}\nfn take(mut m: M) { m = M(n: 0) }\nfn main() {}";
    let ds = checked(src_self_mut).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), MutArgumentNotPlace);
    assert!(
        ds[0].fixes().is_empty(),
        "should not offer `mut self` fix: {ds:?}"
    );

    let src_param_mut = "struct M: NoCopy {\n    n: i64\n}\nfn take(mut m: M) { m = M(n: 0) }\nfn w(move c: M) {\n    take(mut c)\n}\nfn main() {}";
    let ds = checked(src_param_mut).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), MutArgumentNotPlace);
    assert!(
        ds[0].fixes().is_empty(),
        "should not offer `mut` param fix: {ds:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering the ADR reversal decision list"
)]
fn adr_decision_table_should_match_spec() {
    let extras = "
fn two_f_n(f: File, mut n: i64) { n += f.size() }
fn two_f_f(a: File, mut b: File) {}
fn two_f_m(a: File, move b: File) {}
fn two_mf_m(mut a: File, move b: File) {}
fn two_mf_i(mut a: File, n: i64) {}
fn two_f_i(a: File, n: i64) {}
fn two_mf_mf(mut a: File, mut b: File) {}
fn two_mc_mc(mut a: Conn, mut b: Conn) {}
fn two_mc_i(mut a: Conn, n: i64) {}
fn two_c_mc(a: Conn, mut b: Conn) {}
fn two_c_mf(a: Conn, mut b: File) {}
fn two_fd_fd(a: Fd, mut b: Fd) {}
fn two_fd_m(a: Fd, move b: Fd) {}
fn two_c_m(a: Conn, move b: Conn) {}
fn worker_i_c(n: i64, move c: Conn) {}
fn worker_s_c(s: string, move c: Conn) {}
fn read_opt(o: File?) {}
fn keep_plain<T>(x: T) -> T { x }
fn h_arr(move c: File) -> [i64] { [1] }
fn h_conn(move c: Conn) -> i64 { c.id }
";
    let p = format!("{PREAMBLE}\n{extras}");
    let rows = [
        (
            "for read binding",
            format!(
                "{p}\nfn main() {{ let files = make_files(); for f in files {{ print(f.size()) }} }}"
            ),
            vec![],
        ),
        (
            "for push overlaps binding",
            format!(
                "{p}\nfn main() {{ let mut files = make_files(); for f in files {{ files.push(open()) }} }}"
            ),
            vec![Overlap],
        ),
        (
            "for move binding",
            format!(
                "{p}\nfn main() {{ let files = make_files(); for f in files {{ g(move f) }} }}"
            ),
            vec![CannotMove],
        ),
        (
            "if let element read",
            format!(
                "{p}\nfn main() {{ let xs: [File?] = [open()]; if let Some(f) = xs[0] {{ print(f.size()) }} }}"
            ),
            vec![],
        ),
        (
            "if let element move",
            format!(
                "{p}\nfn main() {{ let xs: [File?] = [open()]; if let Some(f) = xs[0] {{ g(move f) }} }}"
            ),
            vec![CannotMove],
        ),
        (
            "field read beside different root mut",
            format!("{p}\nfn main() {{ let c = make_conn(); let mut n = 0; two_f_n(c.f, mut n) }}"),
            vec![],
        ),
        (
            "field read beside sibling field mut",
            format!("{p}\nfn main() {{ let mut c = make_conn(); two_f_f(c.f, mut c.g) }}"),
            vec![],
        ),
        (
            "two dynamic mut indexes",
            format!(
                "{p}\nfn main() {{ let mut xs = [open(), open()]; let i = 0; let j = 1; two_mf_mf(mut xs[i], mut xs[j]) }}"
            ),
            vec![Overlap],
        ),
        (
            "dynamic mut index distinct fields",
            format!(
                "{p}\nfn main() {{ let mut xs = [make_conn(), make_conn()]; let i = 0; let j = 1; two_mf_mf(mut xs[i].f, mut xs[j].g) }}"
            ),
            vec![],
        ),
        (
            "same literal mut index is E0171",
            format!("{p}\nfn main() {{ let mut xs = [open()]; two_mf_mf(mut xs[0], mut xs[0]) }}"),
            vec![MutPlaceTwice],
        ),
        (
            "same local mut twice is E0171",
            format!("{p}\nfn main() {{ let mut c = make_conn(); two_mc_mc(mut c, mut c) }}"),
            vec![MutPlaceTwice],
        ),
        (
            "different literal mut indexes",
            format!(
                "{p}\nfn main() {{ let mut xs = [open(), open()]; two_mf_mf(mut xs[0], mut xs[1]) }}"
            ),
            vec![],
        ),
        (
            "dynamic read beside dynamic mut",
            format!(
                "{p}\nfn main() {{ let mut xs = [open(), open()]; let i = 0; let j = 1; two_f_f(xs[i], mut xs[j]) }}"
            ),
            vec![Overlap],
        ),
        (
            "whole read beside field mut",
            format!("{p}\nfn main() {{ let mut c = make_conn(); two_c_mf(c, mut c.g) }}"),
            vec![Overlap],
        ),
        (
            "read beside move",
            format!("{p}\nfn main() {{ let c = open(); two_f_m(c, move c) }}"),
            vec![Overlap],
        ),
        (
            "read beside nested move",
            format!("{p}\nfn main() {{ let c = open(); two_f_i(c, into(move c)) }}"),
            vec![Overlap],
        ),
        (
            "mut beside move is empty at take",
            format!("{p}\nfn main() {{ let mut c = open(); two_mf_i(mut c, into(move c)) }}"),
            vec![UseAfterMove],
        ),
        (
            "mut beside move and restore",
            format!(
                "{p}\nfn main() {{ let mut c = open(); two_mf_i(mut c, {{ g(move c); c = open(); 1 }}) }}"
            ),
            vec![],
        ),
        (
            "read beside write in later arg",
            format!(
                "{p}\nfn main() {{ let mut c = make_conn(); two_f_i(c.f, if p() {{ c.f = open(); 1 }} else {{ 2 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "finished read beside mut",
            format!("{p}\nfn main() {{ let mut c = open(); two_mf_i(mut c, c.size()) }}"),
            vec![],
        ),
        (
            "uncounted copyable field beside move",
            format!("{p}\nfn main() {{ let c = make_conn(); worker_i_c(c.id, move c) }}"),
            vec![],
        ),
        (
            "counted copyable field beside move",
            format!("{p}\nfn main() {{ let c = make_conn(); worker_s_c(c.name, move c) }}"),
            vec![Overlap],
        ),
        (
            "uncounted NoCopy holds on move",
            format!("{p}\nfn main() {{ let f = Fd(fd: 1); two_fd_m(f, move f) }}"),
            vec![Overlap],
        ),
        (
            "uncounted NoCopy holds on mut",
            format!("{p}\nfn main() {{ let mut f = Fd(fd: 1); two_fd_fd(f, mut f) }}"),
            vec![Overlap],
        ),
        (
            "uncounted NoCopy holds on move self",
            format!("{p}\nfn main() {{ let f = Fd(fd: 1); print(f.close_with(f)) }}"),
            vec![Overlap],
        ),
        (
            "counted copyable field read beside mut self",
            format!("{p}\nfn main() {{ let mut f = open(); f.write(f.name) }}"),
            vec![],
        ),
        (
            "move self after finished arg read",
            format!("{p}\nfn main() {{ let c = open(); print(c.close_with(c.size())) }}"),
            vec![],
        ),
        (
            "move self overlaps held read",
            format!("{p}\nfn main() {{ let c = open(); print(c.close_with_file(c)) }}"),
            vec![Overlap],
        ),
        (
            "safe access move self on move-only",
            format!("{p}\nfn main() {{ let o: File? = open(); let _ = o?.close() }}"),
            vec![CannotMove],
        ),
        (
            "safe access field read-only chain",
            format!(
                "{p}\nfn main() {{ let mut o: OptConn? = OptConn(f: open(), name: \"a\"); let _ = o?.f?.size(); let _ = o?.f?.name }}"
            ),
            vec![],
        ),
        (
            "safe access field standalone",
            format!(
                "{p}\nfn main() {{ let o: OptConn? = OptConn(f: open(), name: \"a\"); let f = o?.f }}"
            ),
            vec![CannotMove],
        ),
        (
            "part of temporary",
            format!("{p}\nfn main() {{ let f = make_conn().f }}"),
            vec![CannotMove],
        ),
        (
            "read part of temporary",
            format!("{p}\nfn main() {{ print(make_conn().f.size()) }}"),
            vec![],
        ),
        (
            "if let temp holds for block",
            format!("{p}\nfn main() {{ if let Some(f) = make_holder().o {{ print(f.size()) }} }}"),
            vec![],
        ),
        (
            "let else temp rejected",
            format!(
                "{p}\nfn main() {{ let Some(f) = make_holder().o else {{ return }}; print(f.size()) }}"
            ),
            vec![CannotMove],
        ),
        (
            "read binding holds whole array",
            format!(
                "{p}\nfn main() {{ let mut xs: [File?] = [open(), open()]; if let Some(f) = xs[0] {{ xs[1] = None }} }}"
            ),
            vec![Overlap],
        ),
        (
            "match guard read binding cannot move",
            format!(
                "{p}\nfn main() {{ let o: File? = open(); let _ = match move o {{ Some(f) if t(move f) => 1; Some(f) => f.close(); None => 0 }} }}"
            ),
            vec![CannotMove],
        ),
        (
            "match guard overlaps scrutinee",
            format!(
                "{p}\nfn main() {{ let o: File? = open(); let _ = match o {{ Some(f) if h_opt_bool(move o) => 1; Some(f) => f.size(); None => 0 }} }}"
            ),
            vec![Overlap],
        ),
        (
            "failed guard move reaches next arm",
            format!(
                "{p}\nfn main() {{ let c = open(); let k = 1; let _ = match k {{ 1 if t(move c) => 1; _ => c.size() }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "for iterable move rejected",
            format!("{p}\nfn main() {{ let xs = make_files(); for x in move xs {{ }} }}"),
            vec![CannotMove],
        ),
        (
            "coalesce needs move",
            format!("{p}\nfn main() {{ let o: File? = open(); let f = o ?? open() }}"),
            vec![MoveRequired],
        ),
        (
            "coalesce with move accepted",
            format!("{p}\nfn main() {{ let o: File? = open(); let f = move o ?? open() }}"),
            vec![],
        ),
        (
            "branch needs move",
            format!(
                "{p}\nfn main() {{ let a = open(); let b = open(); let y = if p() {{ a }} else {{ b }} }}"
            ),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "branch with move accepted",
            format!(
                "{p}\nfn main() {{ let a = open(); let b = open(); let y = if p() {{ move a }} else {{ move b }} }}"
            ),
            vec![],
        ),
        (
            "mut param return without move is E0183",
            format!("{p}\nfn f(mut c: File) -> File {{ c }}\nfn main() {{}}"),
            vec![MoveRequired],
        ),
        (
            "mut param return with move is E0186",
            format!("{p}\nfn f(mut c: File) -> File {{ move c }}\nfn main() {{}}"),
            vec![MutParamEmptyAtExit],
        ),
        (
            "plain self cannot move field",
            format!("{p}\nextend Conn {{ fn file(self) -> File {{ self.f }} }}\nfn main() {{}}"),
            vec![CannotMove],
        ),
        (
            "move self can move field",
            format!(
                "{p}\nextend Conn {{ fn into_file(move self) -> File {{ move self.f }} }}\nfn main() {{}}"
            ),
            vec![],
        ),
        (
            "generic NoCopy checked at definition",
            format!("{p}\nfn dup<T: NoCopy>(move x: T) -> [T] {{ [x, x] }}\nfn main() {{}}"),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "generic NoCopy double move at definition",
            format!(
                "{p}\nfn dup<T: NoCopy>(move x: T) -> [T] {{ [move x, move x] }}\nfn main() {{}}"
            ),
            vec![UseAfterMove],
        ),
        (
            "plain generic rejects move-only at call",
            format!("{p}\nfn main() {{ let _ = keep_plain(open()) }}"),
            vec![MoveOnlyNeedsCopy],
        ),
        (
            "sibling field read beside field move",
            format!("{p}\nfn main() {{ let c = make_conn(); two_f_m(c.g, move c.f) }}"),
            vec![],
        ),
        (
            "read of if-expression moves branches",
            format!(
                "{p}\nfn main() {{ let a = open(); let b = open(); print(read(if p() {{ a }} else {{ b }})) }}"
            ),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "safe access mut self call on move-only field",
            format!("{p}\nfn main() {{ let mut o: Conn? = make_conn(); o?.f?.write(\"x\") }}"),
            vec![],
        ),
        (
            "let else read binding holds scrutinee",
            format!(
                "{p}\nfn main() {{ let mut o: File? = open(); let Some(f) = o else {{ return }}; o = None; print(f.size()) }}"
            ),
            vec![Overlap],
        ),
        (
            "parenthesized place overlaps",
            format!("{p}\nfn main() {{ let mut c = make_conn(); two_c_mc((c), mut c) }}"),
            vec![Overlap],
        ),
        (
            "iterable runs once",
            format!("{p}\nfn main() {{ let c = open(); for i in h_arr(move c) {{ }} }}"),
            vec![],
        ),
    ];
    check_rows("adr_decision_table", &rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "embeds all 25 spike bad programs directly without depending on .scratch"
)]
fn spike_wrong_programs_should_match_spec() {
    let head = "struct File: NoCopy { name: string; fn size(self) -> i64 { self.name.len() }; fn close(move self) -> i64 { self.size() } }\nfn open() -> File { File(name: \"a\") }\nstruct C { f: File; id: i64 }\ninterface K { fn size(self) -> i64 }\n";
    let g_head = "struct File: NoCopy { name: string; fn size(self) -> i64 { self.name.len() }; fn close(move self) -> i64 { self.size() } }\nfn open() -> File { File(name: \"a\") }\nfn g(move f: File) -> i64 { f.close() }\nstruct C { f: File; id: i64 }\n";
    let cases: &[(&str, String, Vec<Code>)] = &[
        (
            "array_copy.sisu",
            format!("{head}fn main() {{ let xs = [open()]; let ys = xs; print(xs.len() + ys.len()) }}"),
            vec![MoveRequired],
        ),
        (
            "borrow_and_mut.sisu",
            "struct File: NoCopy { name: string; fn size(self) -> i64 { self.name.len() }; fn close(move self) -> i64 { self.size() } }\nfn open() -> File { File(name: \"a\") }\nfn peek(f: File, mut xs: [File]) -> i64 { let old = exchange(mut xs[0], open()); print(old.close()); f.size() }\nfn main() { let mut xs = [open()]; print(peek(xs[0], mut xs)) }".to_string(),
            vec![Code::FunctionNotFound, Overlap],
        ),
        (
            "close_in_branch.sisu",
            format!("{head}fn main() {{ let a = open(); if read_line() == None {{ print(a.close()) }}; print(a.size()) }}"),
            vec![UseAfterMove],
        ),
        (
            "close_in_loop.sisu",
            format!("{head}fn main() {{ let a = open(); for i in 0..2 {{ print(a.close()) }} }}"),
            vec![UseAfterMove],
        ),
        (
            "close_twice.sisu",
            format!("{head}fn main() {{ let a = open(); print(a.close()); print(a.close()) }}"),
            vec![UseAfterMove],
        ),
        (
            "copy_local.sisu",
            format!("{head}fn main() {{ let a = open(); let b = a; print(a.size()); print(b.size()) }}"),
            vec![MoveRequired],
        ),
        (
            "element_read.sisu",
            format!("{head}fn main() {{ let xs = [open()]; let f = xs[0]; print(f.size()) }}"),
            vec![CannotMove],
        ),
        (
            "field_out_of_owned.sisu",
            format!("{head}fn out(move c: C) -> File {{ c.f }}\nfn main() {{ print(out(C(f: open(), id: 1)).size()) }}"),
            vec![MoveRequired],
        ),
        (
            "field_read.sisu",
            format!("{head}fn main() {{ let c = C(f: open(), id: 1); let f = c.f; print(f.size()) }}"),
            vec![MoveRequired],
        ),
        (
            "generic_copy.sisu",
            format!("{head}fn dup<T>(move x: T) -> [T] {{ [x, x] }}\nfn main() {{ print(dup(open()).len()) }}"),
            vec![MoveOnlyNeedsCopy],
        ),
        (
            "holder_copy.sisu",
            format!("{head}fn main() {{ let c = C(f: open(), id: 1); let d = c; print(c.id + d.id) }}"),
            vec![MoveRequired],
        ),
        (
            "if_let_borrowed_param_move.sisu",
            format!("{g_head}fn h(o: File?) -> i64 {{ if let Some(f) = o {{ g(move f) }} else {{ 0 }} }}\nfn main() {{ let o: File? = open(); print(h(o)); print(h(o)) }}"),
            vec![CannotMove],
        ),
        (
            "if_let_element_move.sisu",
            format!("{g_head}fn main() {{ let xs: [File?] = [open()]; if let Some(f) = xs[0] {{ print(g(move f)) }}; print(xs.len()) }}"),
            vec![CannotMove],
        ),
        (
            "if_let_field_move.sisu",
            format!("{g_head}struct O {{ f: File? }}\nfn main() {{ let o = O(f: open()); if let Some(f) = o.f {{ print(g(move f)) }}; print(o.f == None) }}"),
            vec![CannotMove],
        ),
        (
            "if_let_in_loop.sisu",
            format!("{g_head}fn main() {{ let o: File? = open(); for i in 0..2 {{ if let Some(f) = o {{ print(g(move f)) }} }} }}"),
            vec![CannotMove],
        ),
        (
            "if_let_local_used.sisu",
            format!("{g_head}fn main() {{ let o: File? = open(); if let Some(f) = o {{ print(g(move f)) }}; print(o == None) }}"),
            vec![CannotMove],
        ),
        (
            "if_let_mut_param.sisu",
            format!("{g_head}fn h(mut o: File?) -> i64 {{ if let Some(f) = o {{ g(move f) }} else {{ 0 }} }}\nfn main() {{ let mut o: File? = open(); print(h(mut o)); print(h(mut o)) }}"),
            vec![CannotMove],
        ),
        (
            "if_let_then_copy_binding.sisu",
            format!("{g_head}fn main() {{ let o: File? = open(); if let Some(f) = o {{ let a = f; print(g(move f)); print(g(move a)) }} }}"),
            vec![CannotMove, CannotMove],
        ),
        (
            "if_let_twice.sisu",
            format!("{g_head}fn main() {{ let o: File? = open(); if let Some(f) = o {{ print(g(move f)) }}; if let Some(f) = o {{ print(g(move f)) }} }}"),
            vec![CannotMove, CannotMove],
        ),
        (
            "match_copy.sisu",
            format!("{g_head}fn main() {{ let o: File? = open(); match o {{ Some(f) => print(g(move f)); None => print(0) }}; print(o == None) }}"),
            vec![CannotMove],
        ),
        (
            "move_field.sisu",
            format!("{g_head}fn main() {{ let c = C(f: open(), id: 1); print(g(move c.f)) }}"),
            vec![],
        ),
        (
            "plain_param.sisu",
            format!("{head}fn keep(f: File) -> File {{ f }}\nfn main() {{ let a = keep(open()); print(a.size()) }}"),
            vec![CannotMove],
        ),
        (
            "snapshot_holder.sisu",
            format!("{head}struct App {{ f: File; n: i64 }}\nfn main() {{ let mut a = App(f: open(), n: 0); let before = a; a.n = 1; print(before.n + a.n) }}"),
            vec![MoveRequired],
        ),
        (
            "to_any.sisu",
            format!("{head}struct G: NoCopy, K {{ n: i64; fn size(self) -> i64 {{ self.n }} }}\nfn main() {{ let a: any K = G(n: 1); print(a.size()) }}"),
            vec![MoveOnlyNeedsCopy],
        ),
        (
            "use_after_close.sisu",
            format!("{head}fn main() {{ let a = open(); print(a.close()); print(a.size()) }}"),
            vec![UseAfterMove],
        ),
    ];
    for (file, src, want) in cases {
        let got: Vec<Code> = codes_of(src)
            .into_iter()
            .filter(|c| *c != Code::NeverReassigned)
            .collect();
        assert_eq!(got, *want, "spike bad/{file}: want {want:?}, got {got:?}");
    }
}

#[test]
fn spike_safe_programs_should_match_spec() {
    let g_head = "struct File: NoCopy { name: string; fn size(self) -> i64 { self.name.len() }; fn close(move self) -> i64 { self.size() } }\nfn open() -> File { File(name: \"a\") }\nfn g(move f: File) -> i64 { f.close() }\nstruct C { f: File; id: i64 }\n";
    let cases: &[(&str, String, Option<bool>)] = &[
        (
            "if_let_element_read.sisu",
            format!(
                "{g_head}fn main() {{ let xs: [File?] = [open()]; if let Some(f) = xs[0] {{ print(f.size()) }}; print(xs.len()) }}"
            ),
            None,
        ),
        (
            "if_let_read_param.sisu",
            format!(
                "{g_head}fn h(o: File?) -> i64 {{ if let Some(f) = o {{ f.size() }} else {{ 0 }} }}\nfn main() {{ let o: File? = open(); print(h(o)); print(h(o)) }}"
            ),
            None,
        ),
        (
            "read_beside_mut.sisu",
            format!(
                "{g_head}fn two(f: File, mut n: i64) {{ n += f.size() }}\nfn main() {{ let a = open(); let mut n = 0; two(a, mut n); print(n); print(a.size()) }}"
            ),
            None,
        ),
        (
            "read_field_beside_mut.sisu",
            format!(
                "{g_head}fn two(f: File, mut n: i64) {{ n += f.size() }}\nfn main() {{ let c = C(f: open(), id: 1); let mut n = 0; two(c.f, mut n); print(n); print(c.id) }}"
            ),
            None,
        ),
        (
            "if_let_owned_param.sisu",
            format!(
                "{g_head}fn h(move o: File?) -> i64 {{ if let Some(f) = o {{ g(move f) }} else {{ 0 }} }}\nfn main() {{ let o: File? = open(); print(h(move o)) }}"
            ),
            Some(true),
        ),
        (
            "match_move.sisu",
            format!(
                "{g_head}fn main() {{ let o: File? = open(); match o {{ Some(f) => print(g(move f)); None => print(0) }} }}"
            ),
            Some(true),
        ),
    ];
    for (file, src, expect_safe_fix) in cases {
        let (_, ds) = checked(src);
        match expect_safe_fix {
            None => assert!(ds.is_empty(), "spike maybe/{file}: unexpected {ds:?}"),
            Some(safe) => {
                assert_eq!(ds.len(), 1, "spike maybe/{file}: {ds:?}");
                assert_eq!(ds[0].code(), CannotMove, "spike maybe/{file}");
                assert_eq!(
                    ds[0].fixes().iter().any(Fix::safe),
                    *safe,
                    "spike maybe/{file} safe fix"
                );
            }
        }
    }
}

#[test]
fn safe_fix_gating_should_match_spec() {
    let src_loop = format!(
        "{PREAMBLE}\nfn main() {{ let o: File? = open(); for i in 0..2 {{ if let Some(f) = o {{ g(move f) }} }} }}"
    );
    let ds = checked(&src_loop).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), CannotMove);
    assert!(
        !ds[0].fixes().iter().any(Fix::safe),
        "loop should get no safe fix"
    );

    let src_mut = format!(
        "{PREAMBLE}\nfn h(mut o: File?) {{ if let Some(f) = o {{ g(move f) }} }}\nfn main() {{}}"
    );
    let ds: Vec<_> = checked(&src_mut)
        .1
        .into_iter()
        .filter(|d| d.code() != Code::NeverReassigned)
        .collect();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), CannotMove);
    assert!(ds[0].fixes().is_empty(), "mut param should get no fix");

    let src_overlap = format!(
        "{PREAMBLE}\nfn two(a: File, move b: File) {{}}\nfn main() {{ let c = open(); two(c, c) }}"
    );
    let ds = checked(&src_overlap).1;
    let req = ds
        .iter()
        .find(|d| d.code() == MoveRequired)
        .expect("should report MoveRequired");
    assert!(
        !req.fixes().iter().any(Fix::safe),
        "overlapping held read should get no safe fix"
    );

    let src_used =
        format!("{PREAMBLE}\nfn main() {{ let a = open(); let b = a; print(a.size()) }}");
    let ds = checked(&src_used).1;
    let req = ds
        .iter()
        .find(|d| d.code() == MoveRequired)
        .expect("should report MoveRequired");
    assert!(
        !req.fixes().iter().any(Fix::safe),
        "later use should get no safe fix"
    );
}

#[test]
fn move_checker_should_depend_only_on_callee_signatures() {
    let empty_body = format!(
        "{PREAMBLE}\nfn take(move f: File) {{}}\nfn main() {{ let c = open(); take(move c); print(c.size()) }}"
    );
    let closing_body = format!(
        "{PREAMBLE}\nfn take(move f: File) {{ print(f.close()) }}\nfn main() {{ let c = open(); take(move c); print(c.size()) }}"
    );
    assert_eq!(codes_of(&empty_body), codes_of(&closing_body));
}

#[test]
fn move_diagnostics_should_point_at_spec_positions() {
    let cases = [
        (
            "move required",
            "struct File: NoCopy {}\nfn main() {\n    let a = File()\n    let b = a\n}",
            MoveRequired,
            (4, 13),
        ),
        (
            "use after move",
            "struct File: NoCopy { fn size(self) -> i64 { 1 } }\nfn g(move f: File) {}\nfn main() { let c = File()\n    g(move c)\n    print(c.size())\n}",
            UseAfterMove,
            (5, 11),
        ),
        (
            "cannot move plain param",
            "struct File: NoCopy {}\nfn keep(f: File) -> File { f }\nfn main() {}",
            CannotMove,
            (2, 28),
        ),
        (
            "mut param empty at exit",
            "struct File: NoCopy {}\nfn consume(move f: File) {}\nfn swap(mut c: File) {\n    consume(move c)\n}\nfn main() {}",
            MutParamEmptyAtExit,
            (5, 1),
        ),
        (
            "move-only to any",
            "interface K {}\nstruct G: NoCopy, K { n: i64 }\nfn main() {\n    let a: any K = G(n: 1)\n}",
            MoveOnlyNeedsCopy,
            (4, 20),
        ),
        (
            "overlap",
            "struct File: NoCopy {}\nstruct Conn { g: File }\nfn two(a: Conn, mut b: File) { b = File() }\nfn main() { let mut c = Conn(g: File())\n    two(c, mut c.g)\n}",
            Overlap,
            (5, 12),
        ),
    ];
    for (label, src, code, pos) in cases {
        let (_, ds) = checked(src);
        assert_eq!(ds.len(), 1, "{label}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{label}");
        assert_eq!(at(src, ds[0].span()), pos, "{label}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single scaling test covering all eight linear shapes"
)]
fn move_checker_should_scale_linearly() {
    // Shape 1: n moves in innermost body of 16 nested loops.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()");
        }
        for _ in 0..16 {
            s.push_str("while true {\n");
        }
        for i in 0..n {
            let _ = writeln!(s, "g(move c{i})");
        }
        for _ in 0..16 {
            s.push_str("break\n}\n");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Shape 2: one move in innermost body of n nested loops (base 8 + 50 vs 200 <= 5x).
    let shape2 = |n: usize| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\nlet c = File()\n",
        );
        for _ in 0..n {
            s.push_str("while true {\n");
        }
        s.push_str("g(move c)\n");
        for _ in 0..n {
            s.push_str("break\n}\n");
        }
        s.push('}');
        measure_steps(&s)
    };
    assert_near_linear_at(8, shape2);
    let at_50 = shape2(50);
    let at_200 = shape2(200);
    assert!(
        at_200 <= at_50 * 5,
        "shape 2 should stay linear: 50 -> {at_50}, 200 -> {at_200}"
    );

    // Shape 3: n moved locals, then n lines of `loop { break }`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()\ng(move c{i})");
        }
        for _ in 0..n {
            s.push_str("loop { break }\n");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Nested `while` loops that each move and reassign a move-only local must stay linear.
    let nested_while_reassign = |n: usize| {
        let mut core = String::from("g(move f)\nf = File()\n");
        for i in 0..n {
            core = format!(
                "let mut i{i} = 0\nwhile i{i} < 1 {{\n{core}g(move f)\nf = File()\ni{i} += 1\n}}\n"
            );
        }
        let s = format!(
            "struct File: NoCopy {{}}\nfn g(move f: File) {{}}\nfn main() {{\nlet mut f = File()\n{core}g(move f)\n}}"
        );
        measure_steps(&s)
    };
    assert_near_linear_at(8, nested_while_reassign);
    let r_50 = nested_while_reassign(50);
    let r_200 = nested_while_reassign(200);
    assert!(
        r_200 <= r_50 * 5,
        "nested while reassign should stay linear: 50 -> {r_50}, 200 -> {r_200}"
    );

    // Shape 4: one loop with n pairs of `g(move c_i); if q() { break }`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn q() -> bool { false }\nfn g(move f: File) {}\nfn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("loop {\n");
        for i in 0..n {
            let _ = writeln!(s, "g(move c{i})\nif q() {{ break }}");
        }
        s.push_str("break\n}\n}");
        measure_steps(&s)
    });

    // Shape 5: n `let Some(a_i) = c.f_i else { return }`, then n writes to `c.g_i`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nstruct C {\n");
        for i in 0..n {
            let _ = writeln!(s, "f{i}: File?\ng{i}: i64");
        }
        s.push_str("}\nfn main() {\nlet mut c = C(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "f{i}: File(), g{i}: 0");
        }
        s.push_str(")\n");
        for i in 0..n {
            let _ = writeln!(s, "let Some(a{i}) = c.f{i} else {{ return }}");
        }
        for i in 0..n {
            let _ = writeln!(s, "c.g{i} = 1");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Shape 6: n moves in one function.
    assert_near_linear_at(32, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()\ng(move c{i})");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Shape 7: n moved locals, then n lines of `if p() { }`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn p() -> bool { false }\nfn g(move f: File) {}\nfn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()\ng(move c{i})");
        }
        for _ in 0..n {
            s.push_str("if p() {}\n");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Shape 8: one call with n `mut` arguments to elements with different literal indexes.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn call(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "mut x{i}: File");
        }
        s.push_str(") {}\nfn main() {\nlet mut xs = [");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str("File()");
        }
        s.push_str("]\ncall(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "mut xs[{i}]");
        }
        s.push_str(")\n}");
        measure_steps(&s)
    });

    // Direct Shape 4 (1000 vs 4000) and Shape 6 (4000 vs 16000).
    let shape4 = |n: usize| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn q() -> bool { false }\nfn g(move f: File) {}\nfn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("loop {\n");
        for i in 0..n {
            let _ = writeln!(s, "g(move c{i})\nif q() {{ break }}");
        }
        s.push_str("break\n}\n}");
        measure_steps(&s)
    };
    let s4_1k = shape4(1000);
    let s4_4k = shape4(4000);
    assert!(
        s4_4k <= s4_1k * 6,
        "shape 4 should stay linear: 1000 -> {s4_1k}, 4000 -> {s4_4k}"
    );

    let shape6 = |n: usize| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()\ng(move c{i})");
        }
        s.push('}');
        measure_steps(&s)
    };
    let s6_4k = shape6(4000);
    let s6_16k = shape6(16000);
    assert!(
        s6_16k <= s6_4k * 6,
        "shape 6 should stay linear: 4000 -> {s6_4k}, 16000 -> {s6_16k}"
    );

    // Shape 9: m-arm match moving distinct locals.
    let match_shape = |m: usize| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn main() {\n");
        for i in 0..m {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("let k = 0\nmatch k {\n");
        for i in 0..m {
            let _ = writeln!(s, "{i} => g(move c{i})");
        }
        s.push_str("_ => {}\n}\n}");
        measure_steps(&s)
    };
    assert_near_linear_at(16, match_shape);
    let m_1k = match_shape(1000);
    let m_4k = match_shape(4000);
    assert!(
        m_4k <= m_1k * 6,
        "m-arm match should stay linear: 1000 -> {m_1k}, 4000 -> {m_4k}"
    );

    // Shape 10: n open-call plain reads enclosing n moves.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn g(move f: File) {}\nfn call(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "a{i}: File");
        }
        s.push_str(", x: i64) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let a{i} = File()\nlet b{i} = File()");
        }
        s.push_str("call(");
        for i in 0..n {
            let _ = write!(s, "a{i}, ");
        }
        s.push_str("{\n");
        for i in 0..n {
            let _ = writeln!(s, "g(move b{i})");
        }
        s.push_str("1\n})\n}");
        measure_steps(&s)
    });

    // Shape 11: m-arm match with guarded moves.
    assert_near_linear_at(16, |m| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn t(move f: File) -> bool { false }\nfn main() {\n",
        );
        for i in 0..m {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("let k = 0\nmatch k {\n");
        for i in 0..m {
            let _ = writeln!(s, "{i} if t(move c{i}) => {{}}");
        }
        s.push_str("_ => {}\n}\n}");
        measure_steps(&s)
    });

    // Shape 12: loop with n fills followed by n conditional breaks.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct File: NoCopy {}\nfn q() -> bool { false }\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let mut c{i} = File()");
        }
        s.push_str("loop {\n");
        for i in 0..n {
            let _ = writeln!(s, "c{i} = File()");
        }
        for _ in 0..n {
            s.push_str("if q() { break }\n");
        }
        s.push_str("break\n}\n}");
        measure_steps(&s)
    });

    // Shape 13: nested loop with n moves interleaved with n `if q() { break outer }`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn q() -> bool { false }\nfn g(move f: File) {}\nfn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("outer: loop {\nloop {\n");
        for i in 0..n {
            let _ = writeln!(s, "g(move c{i})\nif q() {{ break outer }}");
        }
        s.push_str("break\n}\nbreak\n}\n}");
        measure_steps(&s)
    });

    // Shape 15: n sequential inner loops each moving c_i and doing `break outer`.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct File: NoCopy {}\nfn q() -> bool { false }\nfn g(move f: File) {}\nfn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let c{i} = File()");
        }
        s.push_str("outer: loop {\n");
        for i in 0..n {
            let _ = writeln!(
                s,
                "loop {{ g(move c{i}); if q() {{ break outer }}; break }}"
            );
        }
        s.push_str("break\n}\n}");
        measure_steps(&s)
    });

    // Valid move-only `if let` read bindings.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct F: NoCopy { n: i64 }\nfn mk(i: i64) -> F? { Some(F(n: i)) }\nfn main() {\nlet mut t = 0\n",
        );
        for i in 0..n {
            let _ = writeln!(
                s,
                "let o{i} = mk({i})\nif let Some(f) = o{i} {{ t += f.n }}"
            );
        }
        let _ = writeln!(s, "print(t)\n}}");
        measure_steps(&s)
    });

    // Missing `move` marks (`E0183`) burst.
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct F: NoCopy {}\nfn take(move f: F) {}\nfn main() {\n");
        for i in 0..n {
            let _ = writeln!(s, "let f{i} = F()\ntake(f{i})");
        }
        s.push('}');
        measure_steps(&s)
    });

    // Many returns with many locals when a `NoCopy` struct exists elsewhere.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Unused: NoCopy {}\nfn num(i: i64) -> i64? { Some(i) }\nfn run() -> i64 {\nlet mut t = 0\n",
        );
        for i in 0..n {
            let _ = writeln!(
                s,
                "let Some(x{i}) = num({i}) else {{ return t }}\nt += x{i}"
            );
        }
        s.push_str("t\n}\nfn main() { print(run()) }");
        measure_steps(&s)
    });

    // Wide struct partial move and repeated refill (flat and in loop).
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct F: NoCopy {}\nstruct Big {\n");
        for i in 0..n {
            let _ = writeln!(s, "f{i}: F");
        }
        s.push_str("}\nfn take(move f: F) {}\nfn mk() -> Big { Big(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "f{i}: F()");
        }
        s.push_str(") }\nfn main() {\nlet mut b = mk()\n");
        for i in 0..n {
            let _ = writeln!(s, "take(move b.f{i})");
        }
        s.push_str("b = mk()\n");
        for _ in 0..n {
            s.push_str("take(move b.f0)\nb = mk()\n");
        }
        s.push('}');
        measure_steps(&s)
    });
    assert_near_linear_at(16, |n| {
        let mut s = String::from("struct F: NoCopy {}\nstruct Big {\n");
        for i in 0..n {
            let _ = writeln!(s, "f{i}: F");
        }
        s.push_str("}\nfn take(move f: F) {}\nfn mk() -> Big { Big(");
        for i in 0..n {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "f{i}: F()");
        }
        s.push_str(") }\nfn main() {\nlet mut b = mk()\n");
        for i in 0..n {
            let _ = writeln!(s, "take(move b.f{i})");
        }
        s.push_str("b = mk()\nlet mut k = 0\nwhile k < 1 {\n");
        for _ in 0..n {
            s.push_str("take(move b.f0)\nb = mk()\n");
        }
        s.push_str("k += 1\n}\n}");
        measure_steps(&s)
    });

    // Many live `let ... else` read bindings sharing one root (`HeldTrie::pop`).
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct F: NoCopy { n: i64 }\nfn main() {\nlet o: F? = Some(F(n: 1))\nlet mut t = 0\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let Some(f{i}) = o else {{ return }}");
        }
        for i in 0..n {
            let _ = writeln!(s, "t += f{i}.n");
        }
        s.push_str("print(t)\n}");
        measure_steps(&s)
    });
}

#[test]
fn mut_and_move_calls_should_preserve_move_ownership() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn swap_file(mut a: File, move b: File) -> File {{ b }}\n\
         struct Boxed: NoCopy {{ f: File; fn swap(mut self, move g: File) {{ let old = swap_file(mut self.f, move g); print(old.close()) }} }}\n\
         fn two_mn_mf(mut n: i64, move f: File) {{ n += f.close() }}\n\
         fn three_i_mn_mf(s: i64, mut n: i64, move f: File) {{ n += s + f.close() }}\n\
         fn two_mf_mf(mut a: File, move b: File) {{ let old = swap_file(mut a, move b); print(old.close()) }}\n\
         fn my_exchange(mut a: File, move b: File) -> File {{ swap_file(mut a, move b) }}\n\
         fn two_mf_i(move f: File, n: i64) {{ print(f.close() + n) }}"
    );
    let rows = [
        (
            "two(mut n, move f)",
            format!(
                "{setup}\nfn main() {{ let mut n = 0; let f = open(); two_mn_mf(mut n, move f); print(n) }}"
            ),
            vec![],
        ),
        (
            "three(f.size(), mut n, move f)",
            format!(
                "{setup}\nfn main() {{ let mut n = 0; let f = open(); three_i_mn_mf(f.size(), mut n, move f); print(n) }}"
            ),
            vec![],
        ),
        (
            "two(mut f, open())",
            format!(
                "{setup}\nfn main() {{ let mut f = open(); two_mf_mf(mut f, open()); print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "my_exchange(mut f, move g)",
            format!(
                "{setup}\nfn main() {{ let mut f = open(); let g = open(); let old = my_exchange(mut f, move g); print(old.close()); print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "b.swap(move g)",
            format!(
                "{setup}\nfn main() {{ let mut b = Boxed(f: open()); let g = open(); b.swap(move g); print(b.f.size()) }}"
            ),
            vec![],
        ),
        (
            "two(open(), if p() { return } else { 1 })",
            format!("{setup}\nfn main() {{ two_mf_i(open(), if p() {{ return }} else {{ 1 }}) }}"),
            vec![],
        ),
    ];
    check_rows("mut_and_move_calls", &rows);
}

#[test]
fn mut_call_should_check_outer_holds_move_self_and_safe_access() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct S: NoCopy {{ f: File; fn write_ret(mut self, s: string) -> i64 {{ self.f.write(s); 1 }}; fn close_mut(move self, mut n: i64) -> i64 {{ n += 1; self.f.close() }}; fn take(mut self, n: i64) -> i64 {{ n }} }}\n\
         fn mut_files(mut xs: [File]) -> i64 {{ xs.len() }}\n\
         fn mut_opt(mut o: File?) -> i64 {{ 0 }}\n\
         fn mut_file(mut f: File) -> i64 {{ f.write(\"a\"); 1 }}\n\
         fn two_read_int(f: File, n: i64) -> i64 {{ f.size() + n }}"
    );
    let rows = [
        (
            "for read binding overlaps mut arg",
            format!(
                "{setup}\nfn main() {{ let mut files = [open()]; for f in files {{ print(mut_files(mut files)); print(f.size()) }} }}"
            ),
            vec![Overlap],
        ),
        (
            "if let read binding overlaps mut arg",
            format!(
                "{setup}\nfn main() {{ let mut o: File? = open(); if let Some(f) = o {{ print(mut_opt(mut o)); print(f.size()) }} }}"
            ),
            vec![Overlap],
        ),
        (
            "outer call read overlaps inner mut arg",
            format!(
                "{setup}\nfn main() {{ let mut f = open(); print(two_read_int(f, mut_file(mut f))) }}"
            ),
            vec![Overlap],
        ),
        (
            "outer call read overlaps inner mut self",
            format!(
                "{setup}\nfn main() {{ let mut f = S(f: open()); print(two_read_int(f.f, f.write_ret(\"x\"))) }}"
            ),
            vec![Overlap],
        ),
        (
            "safe mut self arg may not run",
            format!(
                "{setup}\nfn main() {{ let mut o: S? = S(f: open()); let mut c = open(); g(move c); let _ = o?.take({{ c = open(); 1 }}); print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "move self beside mut arg is valid",
            format!(
                "{setup}\nfn main() {{ let s = S(f: open()); let mut n = 0; print(s.close_mut(mut n)); print(n) }}"
            ),
            vec![],
        ),
    ];
    check_rows("mut_call_outer_holds", &rows);
}

#[test]
fn for_array_and_continue_loops_should_propagate_empties() {
    let rows = [
        (
            "for array before move inside while",
            format!(
                "{PREAMBLE}\nfn main() {{ let c = open(); while p() {{ for x in [1, 2] {{ print(x) }}; g(move c) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "for array break refill does not clear empty on zero iterations",
            format!(
                "{PREAMBLE}\nfn main() {{ let xs = [1, 2]; let mut c = open(); g(move c); for x in xs {{ c = open(); break }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "continue outer before inner continue propagates empty",
            format!(
                "{PREAMBLE}\nfn r() -> bool {{ false }}\nfn main() {{ let mut c = open(); outer: while p() {{ print(c.size()); while q() {{ if r() {{ continue outer }}; c = open(); if p() {{ g(move c); continue }}; c = open() }}; c = open() }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "break before inner continue propagates empty after loop",
            format!(
                "{PREAMBLE}\nfn r() -> bool {{ false }}\nfn main() {{ let mut c = open(); while p() {{ print(c.size()); loop {{ if r() {{ break }}; c = open(); if p() {{ g(move c); continue }}; c = open() }} }} }}"
            ),
            vec![UseAfterMove],
        ),
    ];
    check_rows("for_array_and_continue_loops", &rows);
}

#[test]
fn value_producing_read_positions_should_require_move() {
    let setup = format!("{PREAMBLE}\nfn read_opt(o: File?) {{}}");
    let rows = [
        (
            "read(if p() { a } else { b })",
            format!(
                "{setup}\nfn main() {{ let a = open(); let b = open(); print(read(if p() {{ a }} else {{ b }})) }}"
            ),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "read(match ...)",
            format!(
                "{setup}\nfn main() {{ let a = open(); let b = open(); let k = 0; print(read(match k {{ 1 => a; _ => b }})) }}"
            ),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "read(if let ...)",
            format!(
                "{setup}\nfn main() {{ let o: File? = open(); let b = open(); print(read(if let Some(f) = o {{ f }} else {{ b }})) }}"
            ),
            vec![CannotMove, MoveRequired],
        ),
        (
            "read({ ...; a })",
            format!("{setup}\nfn main() {{ let a = open(); print(read({{ let _ = 1; a }})) }}"),
            vec![MoveRequired],
        ),
        (
            "read_opt(f)",
            format!("{setup}\nfn main() {{ let f = open(); read_opt(f) }}"),
            vec![MoveRequired],
        ),
    ];
    check_rows("value_producing_read_positions", &rows);
}

#[test]
fn match_guards_and_fills_should_propagate_accurately() {
    let rows = [
        (
            "match guard move persists after match",
            format!(
                "{PREAMBLE}\nfn main() {{ let c = open(); let k = 1; let _ = match k {{ 1 if t(move c) => 1; _ => 2 }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "match all-arm fill clears empty inside loop",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); while p() {{ g(move c); let k = 1; match k {{ 1 => {{ c = open() }}; _ => {{ c = open() }} }} }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("match_guards_and_fills", &rows);
}

#[test]
fn temporary_move_self_should_evaluate_left_to_right() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn make_file_from(move c: File) -> File {{ c }}\n\
         fn make_file(n: i64) -> File {{ open() }}"
    );
    let rows = [
        (
            "temporary receiver move empties before arg",
            format!(
                "{setup}\nfn main() {{ let c = open(); print(make_file_from(move c).close_with(c.size())) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "temporary receiver read runs before arg move",
            format!(
                "{setup}\nfn main() {{ let c = open(); print(make_file(c.size()).close_with(if t(move c) {{ 1 }} else {{ 2 }})) }}"
            ),
            vec![],
        ),
    ];
    check_rows("temporary_move_self", &rows);
}

#[test]
fn safe_fix_liveness_should_reject_later_uses_and_reorders() {
    let setup = "struct File: NoCopy {\n    name: string\n    fn size(self) -> i64 { self.name.len() }\n    fn close(move self) -> i64 { self.name.len() }\n    fn close_other(move self, move b: File) -> i64 { b.close() + self.close() }\n}\nfn open() -> File { File(name: \"f\") }\nfn g(move f: File) { print(f.close()) }\nfn two_mut_move(mut a: File, move b: File) { print(b.close()) }";
    let cases = [
        (
            "index assign is not a refill",
            format!("{setup}\nfn main() {{ let mut xs = [open()]; let ys = xs; xs[0] = open() }}"),
            false,
        ),
        (
            "index operand uses local after move",
            format!(
                "{setup}\nfn main() {{ let mut xs = [0, 1]; let c = open(); g(c); xs[c.size()] = 3 }}"
            ),
            false,
        ),
        (
            "mut call muts use local after call arg",
            format!("{setup}\nfn main() {{ let mut c = open(); two_mut_move(mut c, c) }}"),
            false,
        ),
        (
            "move self receiver uses local after arg",
            format!("{setup}\nfn main() {{ let c = open(); print(c.close_other(c)) }}"),
            false,
        ),
    ];
    for (name, src, expect_safe) in cases {
        let ds = checked(&src).1;
        let req = ds
            .iter()
            .find(|d| d.code() == MoveRequired)
            .unwrap_or_else(|| panic!("{name}: expected MoveRequired, got {ds:?}"));
        assert_eq!(
            req.fixes().iter().any(Fix::safe),
            expect_safe,
            "{name}: safe fix mismatch in {req:?}"
        );
    }
}

#[test]
fn safe_fix_liveness_should_track_later_reads_inside_assert_expressions() {
    let setup = "struct File: NoCopy {\n    name: string\n    fn size(self) -> i64 { self.name.len() }\n    fn close(move self) -> i64 { self.name.len() }\n}\nstruct Conn: NoCopy { f: File }\nfn open_conn() -> Conn { Conn(f: File(name: \"f\")) }\nfn g(move f: File) { print(f.close()) }\nfn check_bool(f: File) -> bool { f.size() > 0 }";
    let cases = [
        (
            "assert bool reads moved field",
            format!(
                "{setup}\nfn main() {{ let c = open_conn(); g(c.f); assert(check_bool(c.f)) }}"
            ),
            false,
        ),
        (
            "assert compare lhs reads moved field",
            format!(
                "{setup}\nfn main() {{ let c = open_conn(); g(c.f); assert(c.f.size() == 1) }}"
            ),
            false,
        ),
        (
            "assert compare rhs reads moved field",
            format!(
                "{setup}\nfn main() {{ let c = open_conn(); g(c.f); assert(1 == c.f.size()) }}"
            ),
            false,
        ),
        (
            "assert message reads moved field",
            format!(
                "{setup}\nfn main() {{ let c = open_conn(); g(c.f); assert(true, \"{{c.f.size()}}\") }}"
            ),
            false,
        ),
        (
            "assert without later read stays safe",
            format!("{setup}\nfn main() {{ let c = open_conn(); g(c.f); assert(1 == 1, \"ok\") }}"),
            true,
        ),
    ];
    for (name, src, expect_safe) in cases {
        let ds = checked(&src).1;
        let req = ds
            .iter()
            .find(|d| d.code() == MoveRequired)
            .unwrap_or_else(|| panic!("{name}: expected MoveRequired, got {ds:?}"));
        assert_eq!(
            req.fixes().iter().any(Fix::safe),
            expect_safe,
            "{name}: safe fix mismatch in {req:?}"
        );
    }
}

#[test]
fn compound_and_append_writes_should_check_held_overlap() {
    let src = "struct File: NoCopy { name: string; fn size(self) -> i64 { self.name.len() } }\nstruct Row: NoCopy { o: File?; s: string }\nfn main() { let mut xs = [Row(o: File(name: \"a\"), s: \"a\")]; if let Some(f) = xs[0].o { xs[0].s += \"b\"; print(f.size()) } }";
    let ds = checked(src).1;
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        vec![Overlap],
        "{ds:?}"
    );
}

#[test]
fn safe_chain_with_unrelated_mut_self_method_should_read_in_place() {
    let src = "struct Other { n: i64; fn peek(mut self) -> i64 { self.n += 1; self.n } }\n\
               struct File: NoCopy { name: string; fn peek(self) -> i64 { self.name.len() } }\n\
               struct Conn: NoCopy { f: File }\n\
               fn main() { let o: Conn? = Conn(f: File(name: \"a\")); let _ = Other(n: 0); print(o?.f?.peek() ?? 0) }";
    let ds = checked(src).1;
    assert!(ds.is_empty(), "unexpected diagnostics: {ds:?}");
}

#[test]
fn move_self_e0179_and_safe_access_diagnostics_should_be_exact() {
    let src_e0179 = "struct File: NoCopy { fn close(move self) {} }\nstruct Wrap: NoCopy { f: File; fn drop_f(mut self) { self.f.close() } }\nfn main() {}";
    let ds_e0179 = checked(src_e0179).1;
    let codes_e0179: Vec<_> = ds_e0179.iter().map(Diagnostic::code).collect();
    assert_eq!(codes_e0179, vec![MutParamEmptyAtExit], "{ds_e0179:?}");

    let src_move_safe = "struct File: NoCopy { name: string }\nstruct Conn: NoCopy { f: File }\nfn g(move f: File?) {}\nfn main() { let o: Conn? = Conn(f: File(name: \"a\")); g(move o?.f) }";
    let ds_move_safe = checked(src_move_safe).1;
    let codes_move_safe: Vec<_> = ds_move_safe.iter().map(Diagnostic::code).collect();
    assert_eq!(codes_move_safe, vec![CannotMove], "{ds_move_safe:?}");
}

#[test]
fn assign_use_after_move_and_overlap_should_underline_place() {
    let src = format!(
        "{PREAMBLE}\nfn main() {{\n    let mut c = make_conn()\n    print(h2(move c))\n    c.f = open()\n}}"
    );
    let ds = checked(&src).1;
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), UseAfterMove);
    let start = src.find("c.f = open()").expect("should find assignment");
    let end = start + "c.f".len();
    assert_eq!(
        ds[0].span(),
        Span::new(start, end),
        "should underline c.f, not open()"
    );
}

#[test]
fn prepass_fill_id_should_not_leak_from_outer_loop() {
    let rows = [
        (
            "pre-loop fill does not break all-branch refill inside while",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); c = open(); while p() {{ g(move c); if q() {{ c = open() }} else {{ c = open() }} }} }}"
            ),
            vec![],
        ),
        (
            "earlier same-loop fill does not break all-branch refill",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); while p() {{ print(c.size()); c = open(); g(move c); if q() {{ c = open() }} else {{ c = open() }} }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("prepass_fill_id", &rows);
}

#[test]
fn match_guard_refills_should_stay_scoped_to_guard_arm() {
    let rows = [
        (
            "guard refill does not fill post-match state",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); let k = 2; match k {{ 1 if {{ c = open(); false }} => {{}}; _ => {{}} }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "guard refill does not leak into later arm",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); g(move c); let k = 2; match k {{ 1 if {{ c = open(); false }} => {{}}; _ => {{ print(c.size()) }} }}; print(c.size()) }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
    ];
    check_rows("match_guard_refills", &rows);
}

#[test]
fn synthetic_temp_move_self_should_succeed() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct S: NoCopy {{ f: File; fn close_mut(move self, mut n: i64) -> i64 {{ n += 1; self.f.close() }} }}\n\
         fn mk() -> S {{ S(f: open()) }}"
    );
    let rows = [
        (
            "open().close_mut(mut n)",
            format!("{setup}\nfn main() {{ let mut n = 0; print(mk().close_mut(mut n)) }}"),
            vec![],
        ),
        (
            "open().close_with(if p() { return } else { 1 })",
            format!(
                "{setup}\nfn main() {{ print(open().close_with(if p() {{ return }} else {{ 1 }})) }}"
            ),
            vec![],
        ),
    ];
    check_rows("synthetic_temp_move_self", &rows);
}

#[test]
fn mut_args_should_not_hoist_past_unhidden_move_only_reads() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct Holder2: NoCopy {{ f: File; n: i64; fn bump(mut self) -> i64 {{ self.n += 1; self.n }} }}\n\
         fn three(c: Holder2, mut n: i64, x: i64) {{ n += c.f.size() + x }}\n\
         fn three_f(mut n: i64, move f: File, x: i64) {{ n += f.close() + x }}\n\
         fn two_c_mx(c: File, mut x: i64) {{ x += c.size() }}"
    );
    let overlap_rows = [
        (
            "three(c, mut n, { c = ...; 1 })",
            format!(
                "{setup}\nfn main() {{ let mut c = Holder2(f: open(), n: 0); let mut n = 0; three(c, mut n, {{ c = Holder2(f: open(), n: 1); 1 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "three(c, mut n, c.bump())",
            format!(
                "{setup}\nfn main() {{ let mut c = Holder2(f: open(), n: 0); let mut n = 0; three(c, mut n, c.bump()) }}"
            ),
            vec![Overlap],
        ),
        (
            "three(c, mut n, { g(move c.f); c.f = open(); 1 })",
            format!(
                "{setup}\nfn main() {{ let mut c = Holder2(f: open(), n: 0); let mut n = 0; three(c, mut n, {{ g(move c.f); c.f = open(); 1 }}) }}"
            ),
            vec![Overlap, Overlap],
        ),
        (
            "two(c, mut xs[{ c = open(); 0 }])",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); let mut xs = [0, 1]; two_c_mx(c, mut xs[{{ c = open(); 0 }}]) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("mut_args_no_hoist_overlap", &overlap_rows);

    let safe_src = format!(
        "{setup}\nfn main() {{ let mut n = 0; let f = open(); three_f(mut n, f, f.size()) }}"
    );
    let ds = checked(&safe_src).1;
    let req = ds
        .iter()
        .find(|d| d.code() == MoveRequired)
        .unwrap_or_else(|| panic!("expected MoveRequired, got {ds:?}"));
    assert!(
        !req.fixes().iter().any(Fix::safe),
        "three(mut n, f, f.size()) should not offer safe fix: {req:?}"
    );
}

#[test]
fn match_guard_single_survivor_and_late_refill_should_be_exact() {
    let rows = [
        (
            "guard move persists when only one arm survives",
            format!(
                "{PREAMBLE}\nfn main() {{ let c = open(); let k = 1; match k {{ 1 if {{ g(move c); false }} => {{ return }}; _ => {{}} }}; print(c.size()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "earlier surviving arm does not trigger false E0184 on later refilled guard move",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); let k = 2; match k {{ 1 => {{}}; 2 if {{ g(move c); p() }} => {{ c = open() }}; _ => {{ c = open() }} }}; print(c.size()) }}"
            ),
            vec![],
        ),
        (
            "earlier surviving arm does not trigger false E0184 inside while loop",
            format!(
                "{PREAMBLE}\nfn main() {{ let mut c = open(); while p() {{ let k = 2; match k {{ 1 => {{}}; 2 if {{ g(move c); p() }} => {{ c = open() }}; _ => {{ c = open() }} }}; print(c.size()) }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("match_guard_single_survivor", &rows);
}

#[test]
fn escaped_loop_jumps_should_respect_ancestor_fills_and_outer_state() {
    let setup = format!("{PREAMBLE}\nstruct Pair: NoCopy {{ a: File; b: File }}");
    let rows = [
        (
            "whole struct refill before break clears inner field continue empty",
            format!(
                "{setup}\nfn main() {{ let mut pr = Pair(a: open(), b: open()); while p() {{ print(pr.a.size()); loop {{ if q() {{ pr = Pair(a: open(), b: open()); break }}; pr.a = open(); g(move pr.a); continue }} }} }}"
            ),
            vec![],
        ),
        (
            "continue outer preserves outer move before inner loop",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); outer: loop {{ print(c.size()); g(move c); loop {{ if p() {{ continue outer }}; break }}; c = open(); if q() {{ break }} }} }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "break outer preserves outer move before inner loop",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); while p() {{ print(c.size()); outer: loop {{ g(move c); loop {{ break outer }} }} }} }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "break outer across three loops preserves outer move",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); while p() {{ print(c.size()); outer: loop {{ g(move c); loop {{ loop {{ break outer }} }} }} }} }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "break outer preserves outer refill before inner loop",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); while p() {{ print(c.size()); g(move c); outer: loop {{ c = open(); loop {{ break outer }} }} }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("escaped_loop_jumps", &rows);
}

#[test]
fn mut_call_setup_order_should_match_arg_order() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct BoxH: NoCopy {{ n: i64; fn take_3(mut self, f: File, k: i64, mut x: i64) -> i64 {{ self.n += k; x += f.size(); self.n + x }} }}\n\
         fn foo_3(f: File, k: i64, mut x: i64) -> i64 {{ x += f.size() + k; x }}\n\
         fn three_m(f: File, mut x: i64, k: i64) -> i64 {{ x += f.size() + k; x }}"
    );
    let rows = [
        (
            "refill before mut setup move leaves c empty at loop head",
            format!(
                "{setup}\nfn main() {{ let f = open(); let mut c = open(); let mut xs = [0, 1]; while p() {{ print(c.size()); let _ = foo_3(f, {{ c = open(); 1 }}, mut xs[{{ g(move c); 0 }}]) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "safe_mut_call refill before mut setup move leaves c empty at loop head",
            format!(
                "{setup}\nfn main() {{ let f = open(); let mut c = open(); let mut xs = [0, 1]; let mut opt: BoxH? = BoxH(n: 0); while p() {{ print(c.size()); let _ = opt?.take_3(f, {{ c = open(); 1 }}, mut xs[{{ g(move c); 0 }}]) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "move before mut setup refill leaves c full at loop head",
            format!(
                "{setup}\nfn main() {{ let f = open(); let mut c = open(); let mut xs = [0, 1]; while p() {{ print(c.size()); let _ = foo_3(f, {{ g(move c); 1 }}, mut xs[{{ c = open(); 0 }}]) }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("mut_call_setup_order", &rows);

    let safe_src = format!(
        "{setup}\nfn main() {{ let f = open(); let c = open(); let mut xs = [0, 1]; let _ = three_m(f, mut xs[{{ g(c); 0 }}], c.size()) }}"
    );
    let ds = checked(&safe_src).1;
    let req = ds
        .iter()
        .find(|d| d.code() == MoveRequired)
        .unwrap_or_else(|| panic!("expected MoveRequired, got {ds:?}"));
    assert!(
        !req.fixes().iter().any(Fix::safe),
        "three_m(f, mut xs[{{ g(c); 0 }}], c.size()) should not offer safe fix: {req:?}"
    );
}

#[test]
fn move_self_mut_call_prepass_should_propagate_empty() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct F2: NoCopy {{\n\
             name: string\n\
             fn size(self) -> i64 {{ self.name.len() }}\n\
             fn close_with(move self, mut n: i64) -> i64 {{ n += 1; self.name.len() + n }}\n\
             fn close_with2(move self, f: F2, mut x: i64) -> i64 {{ x += f.size(); self.name.len() + x }}\n\
         }}\n\
         struct W2: NoCopy {{ f: F2 }}\n\
         fn open2() -> F2 {{ F2(name: \"a\") }}"
    );
    let rows = [
        (
            "move self with mut arg inside while empties c",
            format!(
                "{setup}\nfn main() {{ let c = open2(); let mut n = 0; let mut i = 0; while i < 2 {{ print(c.size()); let _ = c.close_with(mut n); i += 1 }} }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "move self with mut setup refill before deferred receiver",
            format!(
                "{setup}\nfn main() {{ let mut c = open2(); let f = open2(); let mut xs = [0]; while p() {{ print(c.size()); let _ = c.close_with2(f, mut xs[{{ c = open2(); 0 }}]) }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "field move self with mut arg inside while empties w.f",
            format!(
                "{setup}\nfn main() {{ let w = W2(f: open2()); let mut n = 0; while p() {{ print(w.f.size()); let _ = w.f.close_with(mut n) }} }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
    ];
    check_rows("move_self_mut_call_prepass", &rows);
}

#[test]
fn safe_mut_call_receiver_should_check_empty_overlap_and_liveness() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct B2: NoCopy {{\n\
             n: i64\n\
             fn take_n(mut self, k: i64) -> i64 {{ self.n += k; self.n }}\n\
             fn take_opt_read(mut self, o: B2?) -> i64 {{ self.n += 1; self.n }}\n\
             fn take(mut self, f: File, mut x: i64) -> i64 {{ self.n += 1; x += f.size(); self.n + x }}\n\
         }}\n\
         fn take_opt(move o: B2?) {{ let _ = o }}"
    );
    let rows = [
        (
            "already empty safe receiver",
            format!(
                "{setup}\nfn main() {{ let mut opt: B2? = B2(n: 1); take_opt(move opt); let _ = opt?.take_n(1) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "safe receiver moved by call argument",
            format!(
                "{setup}\nfn main() {{ let mut opt: B2? = B2(n: 1); let _ = opt?.take_n({{ take_opt(move opt); 1 }}) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "safe receiver read by plain argument",
            format!(
                "{setup}\nfn main() {{ let mut opt: B2? = B2(n: 1); let _ = opt?.take_opt_read(opt) }}"
            ),
            vec![Overlap],
        ),
        (
            "safe receiver overlaps active if let read binding",
            format!(
                "{setup}\nfn main() {{ let mut opt: B2? = B2(n: 1); if let Some(b) = opt {{ let _ = opt?.take_n(1); print(b.n) }} }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("safe_mut_call_receiver", &rows);

    let safe_src = format!(
        "{setup}\nfn main() {{ let f = open(); let mut opt: B2? = B2(n: 1); let mut xs = [0, 1]; let _ = opt?.take(f, mut xs[{{ take_opt(opt); 0 }}]) }}"
    );
    let ds = checked(&safe_src).1;
    let req = ds
        .iter()
        .find(|d| d.code() == MoveRequired)
        .unwrap_or_else(|| panic!("expected MoveRequired, got {ds:?}"));
    assert!(
        !req.fixes().iter().any(Fix::safe),
        "opt?.take(f, mut xs[{{ take_opt(opt); 0 }}]) should not offer safe fix: {req:?}"
    );
}

#[test]
fn spill_blocks_should_keep_read_only_move_only_indexing_valid() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn foo_plain(f: File, s: string) -> i64 {{ f.size() + s.len() }}\n\
         fn foo_mut_i(f: File, mut x: i64) -> i64 {{ x += f.size(); x }}\n\
         fn foo_mut_s(f: File, mut s: string) -> i64 {{ s = \"{{s}}!\"; f.size() + s.len() }}"
    );
    let rows = [
        (
            "field len on exiting index",
            format!(
                "{setup}\nfn idx_len(stop: bool) -> i64 {{ let files = [open()]; files[{{ if stop {{ return 77 }}; 0 }}].name.len() }}\nfn main() {{ print(idx_len(false)) }}"
            ),
            vec![],
        ),
        (
            "method size on exiting index",
            format!(
                "{setup}\nfn idx_size(stop: bool) -> i64 {{ let files = [open()]; files[{{ if stop {{ return 77 }}; 0 }}].size() }}\nfn main() {{ print(idx_size(false)) }}"
            ),
            vec![],
        ),
        (
            "plain call with exiting index",
            format!(
                "{setup}\nfn idx_call(stop: bool) -> i64 {{ let files = [open()]; foo_plain(files[{{ if stop {{ return 77 }}; 0 }}], \"hi\") }}\nfn main() {{ print(idx_call(false)) }}"
            ),
            vec![],
        ),
        (
            "temporary array exiting index size",
            format!(
                "{setup}\nfn tmp_size(stop: bool) -> i64 {{ make_files()[{{ if stop {{ return 77 }}; 0 }}].size() }}\nfn main() {{ print(tmp_size(false)) }}"
            ),
            vec![],
        ),
        (
            "mut i64 call with exiting move-only index",
            format!(
                "{setup}\nfn idx_mut_i(stop: bool) -> i64 {{ let files = [open()]; let mut xs = [1]; foo_mut_i(files[{{ if stop {{ return 77 }}; 0 }}], mut xs[0]) }}\nfn main() {{ print(idx_mut_i(false)) }}"
            ),
            vec![],
        ),
        (
            "mut string call with exiting move-only index",
            format!(
                "{setup}\nfn idx_mut_s(stop: bool) -> i64 {{ let files = [open()]; let mut ys = [\"hi\"]; foo_mut_s(files[{{ if stop {{ return 77 }}; 0 }}], mut ys[0]) }}\nfn main() {{ print(idx_mut_s(false)) }}"
            ),
            vec![],
        ),
    ];
    check_rows("spill_blocks_read_only_move_only", &rows);
}

#[test]
fn spill_before_should_keep_move_only_read_order() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn take_f(move f: File) -> string {{ f.name }}\n\
         fn make_s(f: File) -> string {{ f.name }}\n\
         fn foo_fsk(f: File, s: string, k: i64) -> i64 {{ f.size() + s.len() + k }}"
    );
    let rows = [
        (
            "later arg moves c after move-only index reads c",
            format!(
                "{setup}\nfn main() {{ let files = [open()]; let c = open(); let stop = false; print(foo_fsk(files[{{ print(c.size()); 0 }}], take_f(move c), {{ if stop {{ return }}; 1 }})) }}"
            ),
            vec![],
        ),
        (
            "move-only index moves c before later arg reads c",
            format!(
                "{setup}\nfn main() {{ let files = [open()]; let c = open(); let stop = false; print(foo_fsk(files[{{ let _ = take_f(move c); 0 }}], make_s(c), {{ if stop {{ return }}; 1 }})) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "later arg overwrites c while plain read is held",
            format!(
                "{setup}\nfn main() {{ let mut c = open(); let stop = false; print(foo_fsk(c, {{ c = File(name: \"bbbbb\"); \"xx\" + \"y\" }}, {{ if stop {{ return }}; 1 }})) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("spill_before_order", &rows);
}

#[test]
fn temp_rooted_move_only_reads_should_stay_plain_reads() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn foo_mut(f: File, k: i64, mut m: i64) -> i64 {{ m += 1; f.size() + k + m }}\n\
         fn foo_plain3(f: File, s: string, k: i64) -> i64 {{ f.size() + s.len() + k }}"
    );
    let rows = [
        (
            "foo_mut(make_files()[0], 3, mut m)",
            format!(
                "{setup}\nfn main() {{ let mut m = 1; print(foo_mut(make_files()[0], 3, mut m)) }}"
            ),
            vec![],
        ),
        (
            "foo_mut(make_files()[exiting], 3, mut m)",
            format!(
                "{setup}\nfn go(stop: bool) -> i64 {{ let mut m = 1; foo_mut(make_files()[{{ if stop {{ return 77 }}; 0 }}], 3, mut m) }}\nfn main() {{ print(go(false)) }}"
            ),
            vec![],
        ),
        (
            "foo_plain3(make_files()[0], concat, exiting)",
            format!(
                "{setup}\nfn go(stop: bool) -> i64 {{ foo_plain3(make_files()[0], \"x\" + \"y\", {{ if stop {{ return 77 }}; 3 }}) }}\nfn main() {{ print(go(false)) }}"
            ),
            vec![],
        ),
        (
            "foo_mut(make_conn().f, 3, mut m)",
            format!(
                "{setup}\nfn main() {{ let mut m = 1; print(foo_mut(make_conn().f, 3, mut m)) }}"
            ),
            vec![],
        ),
        (
            "foo_plain3(make_conn().f, concat, exiting)",
            format!(
                "{setup}\nfn go(stop: bool) -> i64 {{ foo_plain3(make_conn().f, \"x\" + \"y\", {{ if stop {{ return 77 }}; 3 }}) }}\nfn main() {{ print(go(false)) }}"
            ),
            vec![],
        ),
    ];
    check_rows("temp_rooted_move_only_reads", &rows);
}

#[test]
fn safe_access_receiver_should_hold_against_args() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct S2: NoCopy {{\n\
             n: i64\n\
             fn with_mut_opt(self, mut o: S2?) -> i64 {{ self.n }}\n\
             fn with_k(self, k: i64) -> i64 {{ self.n + k }}\n\
             fn with_mut_x(self, mut x: i64) -> i64 {{ self.n + x }}\n\
             fn with_mut_o(self, mut o: WrapS2?) -> i64 {{ self.n }}\n\
         }}\n\
         struct WrapS2: NoCopy {{ f: S2 }}\n\
         fn take_opt_box(move o: S2?) {{ let _ = o }}"
    );
    let rows = [
        (
            "opt?.with_mut_opt(mut opt)",
            format!(
                "{setup}\nfn main() {{ let mut opt: S2? = S2(n: 1); let _ = opt?.with_mut_opt(mut opt) }}"
            ),
            vec![Overlap],
        ),
        (
            "opt?.with_k({ take_opt(move opt); 1 })",
            format!(
                "{setup}\nfn main() {{ let mut opt: S2? = S2(n: 1); let _ = opt?.with_k({{ take_opt_box(move opt); 1 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "opt?.with_k({ opt = None; 1 })",
            format!(
                "{setup}\nfn main() {{ let mut opt: S2? = S2(n: 1); let _ = opt?.with_k({{ opt = None; 1 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "opt?.with_mut_x(mut xs[{ take_opt(move opt); 0 }])",
            format!(
                "{setup}\nfn main() {{ let mut opt: S2? = S2(n: 1); let mut xs = [1]; let _ = opt?.with_mut_x(mut xs[{{ take_opt_box(move opt); 0 }}]) }}"
            ),
            vec![Overlap],
        ),
        (
            "opt?.with_mut_x(mut xs[{ opt = None; 0 }])",
            format!(
                "{setup}\nfn main() {{ let mut opt: S2? = S2(n: 1); let mut xs = [1]; let _ = opt?.with_mut_x(mut xs[{{ opt = None; 0 }}]) }}"
            ),
            vec![Overlap],
        ),
        (
            "o?.f?.with_k({ o = None; 1 })",
            format!(
                "{setup}\nfn main() {{ let mut o: WrapS2? = WrapS2(f: S2(n: 1)); let _ = o?.f?.with_k({{ o = None; 1 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "o?.f?.with_mut_o(mut o)",
            format!(
                "{setup}\nfn main() {{ let mut o: WrapS2? = WrapS2(f: S2(n: 1)); let _ = o?.f?.with_mut_o(mut o) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("safe_access_receiver_hold", &rows);
}

#[test]
fn index_and_slice_base_should_hold_against_index_exprs() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn take_arr(move xs: [File]) {{ let _ = xs }}"
    );
    let rows = [
        (
            "files[{ take_arr(move files); 0 }].size()",
            format!(
                "{setup}\nfn main() {{ let files = [open()]; print(files[{{ take_arr(move files); 0 }}].size()) }}"
            ),
            vec![Overlap],
        ),
        (
            "files[{ files = ...; 0 }].size()",
            format!(
                "{setup}\nfn main() {{ let mut files = [open()]; print(files[{{ files = [open()]; 0 }}].size()) }}"
            ),
            vec![Overlap],
        ),
        (
            "files[{ files.push(open()); 0 }].size()",
            format!(
                "{setup}\nfn main() {{ let mut files = [open()]; print(files[{{ files.push(open()); 0 }}].size()) }}"
            ),
            vec![Overlap],
        ),
        (
            "files[{ let _ = files.pop(); 0 }].size()",
            format!(
                "{setup}\nfn main() {{ let mut files = [open()]; print(files[{{ let _ = files.pop(); 0 }}].size()) }}"
            ),
            vec![Overlap],
        ),
        (
            "xs[{ let _ = move xs; 0 }]",
            format!(
                "{setup}\nfn main() {{ let xs = [1, 2]; print(xs[{{ let _ = move xs; 0 }}]) }}"
            ),
            vec![Overlap],
        ),
        (
            "xs[{ let _ = move xs; 0 }..1]",
            format!(
                "{setup}\nfn main() {{ let xs = [1, 2]; print(xs[{{ let _ = move xs; 0 }}..1].len()) }}"
            ),
            vec![Overlap],
        ),
        (
            "copyable xs[{ xs.push(1); 0 }] stays valid",
            format!("{setup}\nfn main() {{ let mut xs = [1, 2]; print(xs[{{ xs.push(3); 0 }}]) }}"),
            vec![],
        ),
    ];
    check_rows("index_and_slice_base_hold", &rows);
}

#[test]
fn safe_access_should_follow_call_held_rules() {
    let setup = format!(
        "{PREAMBLE}\n\
         interface HasK {{ fn with_k(self, k: i64) -> i64 }}\n\
         struct BoxMO: NoCopy {{\n\
             n: i64\n\
             fn with_k(self, k: i64) -> i64 {{ self.n + k }}\n\
             fn with_mut_opt(self, mut o: BoxMO?) -> i64 {{ let _ = o; self.n }}\n\
         }}\n\
         struct CopyStrBox: HasK {{\n\
             s: string\n\
             fn with_k(self, k: i64) -> i64 {{ self.s.len() + k }}\n\
         }}\n\
         struct UncountedBox {{ n: i64; fn with_k(self, k: i64) -> i64 {{ self.n + k }} }}"
    );
    let rows = [
        (
            "disjoint literal index write allowed",
            format!(
                "{setup}\nfn main() {{ let mut files: [BoxMO?] = [BoxMO(n: 1), BoxMO(n: 2)]; let _ = files[0]?.with_k({{ files[1] = None; 1 }}) }}"
            ),
            vec![],
        ),
        (
            "disjoint literal index mut arg allowed",
            format!(
                "{setup}\nfn main() {{ let mut files: [BoxMO?] = [BoxMO(n: 1), BoxMO(n: 2)]; let _ = files[0]?.with_mut_opt(mut files[1]) }}"
            ),
            vec![],
        ),
        (
            "copyable counted safe access move rejected",
            format!(
                "{setup}\nfn main() {{ let opt: CopyStrBox? = CopyStrBox(s: \"a\"); let _ = opt?.with_k({{ let _ = move opt; 1 }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "string safe access get move rejected",
            format!(
                "{setup}\nfn main() {{ let s: string? = \"abc\"; let _ = s?.get({{ let _ = move s; 0 }}..1) }}"
            ),
            vec![Overlap],
        ),
        (
            "generic safe access move rejected",
            format!(
                "{setup}\nfn go_gen<T: HasK>(move opt: T?) -> i64 {{ opt?.with_k({{ let _ = move opt; 1 }}) ?? 0 }}\nfn main() {{ let _ = go_gen(CopyStrBox(s: \"a\")) }}"
            ),
            vec![Overlap],
        ),
        (
            "copyable safe access overwrite allowed",
            format!(
                "{setup}\nfn main() {{ let mut opt: CopyStrBox? = CopyStrBox(s: \"a\"); let _ = opt?.with_k({{ opt = None; 1 }}) }}"
            ),
            vec![],
        ),
        (
            "uncounted safe access move allowed",
            format!(
                "{setup}\nfn main() {{ let opt: UncountedBox? = UncountedBox(n: 1); let _ = opt?.with_k({{ let _ = move opt; 1 }}) }}"
            ),
            vec![],
        ),
    ];
    check_rows("safe_access_call_held_rules", &rows);
}

#[test]
fn has_move_should_stop_hoisting_past_place_reads() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct Pt {{ x: i64; y: i64 }}\n\
         fn take_c(move c: File) -> i64 {{ c.close() }}\n\
         fn take_s(move s: string) -> i64 {{ s.len() }}\n\
         fn take_pt(move p: Pt) -> i64 {{ p.x + p.y }}\n\
         fn foo_im_mut(a: i64, k: i64, mut m: i64) -> i64 {{ m += 1; a + k + m }}\n\
         fn foo_pt_mut(a: Pt, k: i64, mut m: i64) -> i64 {{ m += 1; a.x + k + m }}\n\
         fn foo_si_mut(s: string, k: i64, mut m: i64) -> i64 {{ m += 1; s.len() + k + m }}\n\
         fn foo_sii(s: string, k: i64, j: i64) -> i64 {{ s.len() + k + j }}\n\
         fn f3<T>(x: T, k: i64, j: i64) -> i64 {{ let _ = x; k + j }}"
    );
    let rows = [
        (
            "uncounted i64 move with mut m valid",
            format!(
                "{setup}\nfn main() {{ let x = 5; let mut m = 1; print(foo_im_mut(x, {{ let _ = move x; 2 }}, mut m)) }}"
            ),
            vec![],
        ),
        (
            "uncounted struct move with mut m valid",
            format!(
                "{setup}\nfn main() {{ let pt = Pt(x: 1, y: 2); let mut m = 1; print(foo_pt_mut(pt, take_pt(move pt), mut m)) }}"
            ),
            vec![],
        ),
        (
            "c.name held across take_c with mut m",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut m = 1; print(foo_si_mut(c.name, take_c(move c), mut m)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across move-self close with mut m",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut m = 1; print(foo_si_mut(c.name, c.close(), mut m)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across take_c with exiting arg",
            format!(
                "{setup}\nfn run(stop: bool) -> i64 {{ let c = open(); foo_sii(c.name, take_c(move c), {{ if stop {{ return 77 }}; 1 }}) }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across move-self close with exiting arg",
            format!(
                "{setup}\nfn run(stop: bool) -> i64 {{ let c = open(); foo_sii(c.name, c.close(), {{ if stop {{ return 77 }}; 1 }}) }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "string held across take_s with mut m",
            format!(
                "{setup}\nfn main() {{ let s = \"hi\"; let mut m = 1; print(foo_si_mut(s, take_s(move s), mut m)) }}"
            ),
            vec![Overlap],
        ),
        (
            "string held across move with exiting arg",
            format!(
                "{setup}\nfn run(stop: bool) -> i64 {{ let s = \"hi\"; foo_sii(s, {{ let _ = move s; 1 }}, {{ if stop {{ return 77 }}; 2 }}) }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "generic T held across move with exiting arg",
            format!(
                "{setup}\nfn go_t<T>(move x: T, stop: bool) -> i64 {{ f3(x, {{ let _ = move x; 1 }}, {{ if stop {{ return 77 }}; 2 }}) }}\nfn main() {{ print(go_t(\"hi\", false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "concat string held across move with exiting rhs",
            format!(
                "{setup}\nfn run(c: bool) -> string {{ let a = \"hi\"; a + {{ let _ = move a; if c {{ return \"\" }} else {{ \"x\" }} }} }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("has_move_stop_hoisting", &rows);
}

#[test]
fn mut_arg_path_has_move_should_stop_hoisting_past_place_reads() {
    let setup = format!(
        "{PREAMBLE}\n\
         fn take_c(move c: File) -> i64 {{ c.close() }}\n\
         fn foo_i_mut(a: i64, mut x: i64) -> i64 {{ x += a; x }}\n\
         fn foo_s_mut(s: string, mut x: i64) -> i64 {{ x += s.len(); x }}\n\
         fn foo_smi(s: string, mut x: i64, k: i64) -> i64 {{ x += s.len() + k; x }}\n\
         fn f_gen<T>(x: T, mut y: i64) -> i64 {{ let _ = x; y += 1; y }}"
    );
    let rows = [
        (
            "uncounted i64 moved in mut index stays valid",
            format!(
                "{setup}\nfn main() {{ let x = 5; let mut xs = [10]; print(foo_i_mut(x, mut xs[{{ let _ = move x; 0 }}])) }}"
            ),
            vec![],
        ),
        (
            "c.name held across move c in mut index",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut xs = [10]; print(foo_s_mut(c.name, mut xs[{{ let _ = move c; 0 }}])) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across move-self close in mut index",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut xs = [10]; print(foo_s_mut(c.name, mut xs[c.close()])) }}"
            ),
            vec![Overlap],
        ),
        (
            "string held across move s in mut index",
            format!(
                "{setup}\nfn main() {{ let s = \"hi\"; let mut xs = [10]; print(foo_s_mut(s, mut xs[{{ let _ = move s; 0 }}])) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across close in middle mut index",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut xs = [10]; print(foo_smi(c.name, mut xs[c.close()], 1)) }}"
            ),
            vec![Overlap],
        ),
        (
            "generic T held across move x in mut index",
            format!(
                "{setup}\nfn go<T>(move x: T) -> i64 {{ let mut xs = [10]; f_gen(x, mut xs[{{ let _ = move x; 0 }}]) }}\nfn main() {{ print(go(\"hi\")) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("mut_arg_path_has_move", &rows);
}

#[test]
fn mut_call_refresh_exits_should_preserve_move_self_has_move() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct F8: NoCopy {{\n\
             name: string\n\
             fn close_mut(move self, mut k: i64) -> i64 {{ k += 1; self.name.len() + k }}\n\
         }}\n\
         struct BoxG<T>: NoCopy {{\n\
             name: string\n\
             val: T\n\
             fn close_mut(move self, mut k: i64) -> i64 {{ k += 1; self.name.len() + k }}\n\
         }}\n\
         fn open8() -> F8 {{ F8(name: \"a\") }}\n\
         fn foo_si_mut(s: string, k: i64, mut m: i64) -> i64 {{ m += 1; s.len() + k + m }}\n\
         fn foo_sii(s: string, k: i64, j: i64) -> i64 {{ s.len() + k + j }}"
    );
    let rows = [
        (
            "c.name held across move-self mut call with mut m",
            format!(
                "{setup}\nfn main() {{ let c = open8(); let mut k = 0; let mut m = 1; print(foo_si_mut(c.name, c.close_mut(mut k), mut m)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across move-self mut call with exiting arg",
            format!(
                "{setup}\nfn run(stop: bool) -> i64 {{ let c = open8(); let mut k = 0; foo_sii(c.name, c.close_mut(mut k), {{ if stop {{ return 77 }}; 1 }}) }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across block-wrapped move-self mut call with mut m",
            format!(
                "{setup}\nfn main() {{ let c = open8(); let mut k = 0; let mut m = 1; print(foo_si_mut(c.name, {{ c.close_mut(mut k) }}, mut m)) }}"
            ),
            vec![Overlap],
        ),
        (
            "c.name held across if-wrapped move-self mut call with exiting arg",
            format!(
                "{setup}\nfn run(b: bool, stop: bool) -> i64 {{ let c = open8(); let mut k = 0; foo_sii(c.name, if b {{ c.close_mut(mut k) }} else {{ 0 }}, {{ if stop {{ return 77 }}; 1 }}) }}\nfn main() {{ print(run(true, false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "generic Box<i64> name held across move-self mut call",
            format!(
                "{setup}\nfn main() {{ let b: BoxG<i64> = BoxG(name: \"a\", val: 1); let mut k = 0; let mut m = 1; print(foo_si_mut(b.name, b.close_mut(mut k), mut m)) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("mut_call_refresh_exits_has_move", &rows);
}

#[test]
fn generic_placeholder_should_preserve_has_move() {
    let setup = format!(
        "{PREAMBLE}\n\
         interface Has {{ type Item }}\n\
         struct BoxH: Has {{ type Item = i64 }}\n\
         fn take_c(move c: File) -> i64 {{ c.close() }}\n\
         fn g_mut<T: Has>(s: string, k: T.Item, xs: [T], mut m: i64) -> i64 {{ let _ = k; m += 1; s.len() + xs.len() + m }}\n\
         fn g_exit<T: Has>(s: string, k: T.Item, xs: [T], j: i64) -> i64 {{ let _ = k; s.len() + xs.len() + j }}"
    );
    let rows = [
        (
            "held generic arg with mut m keeps move flag",
            format!(
                "{setup}\nfn main() {{ let c = open(); let mut xs = []; let mut m = 1; print(g_mut(c.name, {{ let _ = take_c(move c); 1 }}, xs, mut m)); xs.push(BoxH()) }}"
            ),
            vec![Overlap],
        ),
        (
            "held generic arg with exiting operand keeps move flag",
            format!(
                "{setup}\nfn run(stop: bool) -> i64 {{ let c = open(); let mut xs = []; let r = g_exit(c.name, {{ let _ = take_c(move c); 1 }}, xs, {{ if stop {{ return 77 }}; 1 }}); xs.push(BoxH()); r }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("generic_placeholder_has_move", &rows);
}

#[test]
#[expect(clippy::too_many_lines, reason = "table of move-arg keep rows")]
fn mut_arg_keep_read_and_indices_should_be_checked() {
    let setup = format!(
        "{PREAMBLE}\n\
         struct SVal: NoCopy {{\n\
             n: i64\n\
             fn inc(mut self) -> i64 {{ self.n += 1; self.n }}\n\
         }}\n\
         struct OptBox: NoCopy {{\n\
             n: i64\n\
             fn m_mut(mut self, mut x: i64) -> i64 {{ self.n += 1; x += 1; self.n + x }}\n\
         }}\n\
         fn foo_mut(mut x: i64) -> i64 {{ x += 1; x }}\n\
         fn foo_mut_k(mut x: i64, k: i64) -> i64 {{ x += k; x }}\n\
         fn foo_km(k: i64, mut x: i64) -> i64 {{ x += k; x }}"
    );
    let main = |body: &str| format!("{setup}\nfn main() {{ {body} }}");
    let e0177_rows = [
        (
            "9: move idx then mut xs[idx]",
            main(
                "let idx = 0; let _ = move idx; let mut xs = [10, 20]; print(foo_mut(mut xs[idx]))",
            ),
            vec![UseAfterMove],
        ),
        (
            "10: move idx in arg 0 then mut xs[idx] in arg 1",
            main(
                "let idx = 0; let mut xs = [10, 20]; print(foo_km({ let _ = move idx; 1 }, mut xs[idx]))",
            ),
            vec![UseAfterMove],
        ),
        (
            "neighbour: move i then mut xss[i][j]",
            main(
                "let i = 0; let j = 0; let _ = move i; let mut xss = [[10, 20]]; print(foo_mut(mut xss[i][j]))",
            ),
            vec![UseAfterMove],
        ),
        (
            "neighbour: move j then mut xss[i][j]",
            main(
                "let i = 0; let j = 0; let _ = move j; let mut xss = [[10, 20]]; print(foo_mut(mut xss[i][j]))",
            ),
            vec![UseAfterMove],
        ),
        (
            "neighbour: safe call mut xs[idx] after move idx",
            main(
                "let idx = 0; let _ = move idx; let mut xs = [10]; let mut opt: OptBox? = OptBox(n: 0); print(opt?.m_mut(mut xs[idx]) ?? 0)",
            ),
            vec![UseAfterMove],
        ),
        (
            "neighbour: moved mut-self struct receiver s.inc()",
            main("let mut s = SVal(n: 1); let _ = move s; print(s.inc())"),
            vec![UseAfterMove],
        ),
    ];
    check_rows("mut_arg_keep_read_indices_e0177", &e0177_rows);

    let valid_rows = [
        (
            "valid: mut xs[idx] before move idx",
            main(
                "let idx = 0; let mut xs = [10, 20]; print(foo_mut_k(mut xs[idx], { let _ = move idx; 1 }))",
            ),
            vec![],
        ),
        (
            "valid: mut xs[idx + 0] before move idx",
            main(
                "let idx = 0; let mut xs = [10, 20]; print(foo_mut_k(mut xs[idx + 0], { let _ = move idx; 1 }))",
            ),
            vec![],
        ),
        (
            "valid: mut xss[i][j] before move j",
            main(
                "let i = 0; let j = 0; let mut xss = [[10, 20]]; print(foo_mut_k(mut xss[i][j], { let _ = move j; 1 }))",
            ),
            vec![],
        ),
        (
            "valid: safe xs[idx]?.m_mut before move idx",
            main(
                "let idx = 0; let mut xs: [OptBox?] = [OptBox(n: 1)]; let mut y = 2; print(xs[idx]?.m_mut(mut y) ?? 0); let _ = move idx",
            ),
            vec![],
        ),
    ];
    check_rows("mut_arg_keep_read_indices_valid", &valid_rows);

    let extra_err_rows = [
        (
            "mut xs[0] with move xs in later arg",
            main("let mut xs = [1]; print(foo_mut_k(mut xs[0], { let _ = move xs; 1 }))"),
            vec![UseAfterMove],
        ),
        (
            "duplicate mut xs[idx] with later move idx still rejects",
            format!(
                "{setup}\nfn two_mut_k(mut a: i64, mut b: i64, k: i64) -> i64 {{ a += b + k; a }}\nfn main() {{ let idx = 0; let mut xs = [1]; print(two_mut_k(mut xs[idx], mut xs[idx], {{ let _ = move idx; 1 }})) }}"
            ),
            vec![MutPlaceTwice],
        ),
    ];
    check_rows("mut_arg_keep_read_indices_extra_err", &extra_err_rows);
}

#[test]
fn place_writes_and_safe_receivers_should_spill_local_before_move() {
    let base = "struct SBox { n: i64; fn bump_k(mut self, k: i64) -> i64 { self.n += k; self.n } }";

    // Repro 15: safe receiver `xs[idx]?.bump_k({ let _ = move idx; 1 })` spills `idx`.
    let (prog15, ds15) = checked(&format!(
        "{base}\nfn f() -> i64 {{ let idx = 0; let mut xs: [SBox?] = [SBox(n: 1)]; xs[idx]?.bump_k({{ let _ = move idx; 1 }}) ?? 0 }}\nfn main() {{ print(f()) }}"
    ));
    assert!(ds15.is_empty(), "repro 15 diagnostics: {ds15:?}");
    let f15 = prog15
        .expect("repro 15 program")
        .functions
        .into_iter()
        .find(|f| f.name == "f")
        .expect("fn f");
    let mut found_safe15 = false;
    f15.body.visit_nodes(&mut |n| {
        if let tir::Node::Expr(e) = n
            && let tir::ExprKind::MutCall {
                safe: Some(safe), ..
            } = &e.kind
        {
            assert!(
                matches!(
                    &safe.place,
                    tir::Place::Some(inner)
                        if matches!(
                            &**inner,
                            tir::Place::Index { index, .. }
                                if matches!(&index.kind, tir::ExprKind::Local(id) if f15.locals[id.0].name.is_none())
                        )
                ),
                "repro 15 safe.place index should reference spilled temp, got {:?}",
                safe.place
            );
            found_safe15 = true;
        }
    });
    assert!(found_safe15, "repro 15 should contain safe MutCall");
}

#[test]
fn self_moving_mut_arg_and_compound_paths_should_bind_earlier_locals() {
    let base = "struct SBox {\n\
                    n: i64\n\
                    fn bump_k(mut self, k: i64) -> i64 { self.n += k; self.n }\n\
                }\n\
                fn bump_i(mut x: i64) -> i64 { x += 1; x }";
    let rows = [
        (
            "02a: xss[i][{ move i; 0 }]?.bump_k(1)",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss: [[SBox?]] = [[SBox(n: 1)]]; xss[i][{{ let _ = move i; 0 }}]?.bump_k(1) ?? 0 }}\nfn main() {{ print(f()) }}"
            ),
            vec![],
        ),
        (
            "03: bump_i(mut xss[i][{ move i; 0 }])",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss = [[1, 2]]; bump_i(mut xss[i][{{ let _ = move i; 0 }}]) }}\nfn main() {{ print(f()) }}"
            ),
            vec![],
        ),
        (
            "08 neg: bump_i(mut xss[{ move i; 0 }][i])",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss = [[1, 2]]; bump_i(mut xss[{{ let _ = move i; 0 }}][i]) }}\nfn main() {{ print(f()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "10 neg: xss[{ move i; 0 }][i]?.bump_k(1)",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss: [[SBox?]] = [[SBox(n: 1)]]; xss[{{ let _ = move i; 0 }}][i]?.bump_k(1) ?? 0 }}\nfn main() {{ print(f()) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "11: xss[i][{ move i; 0 }] += 3",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss = [[1, 2]]; xss[i][{{ let _ = move i; 0 }}] += 3; xss[0][0] }}\nfn main() {{ print(f()) }}"
            ),
            vec![],
        ),
        (
            "14: xs[i] += { move i; 3 }",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xs = [1, 2]; xs[i] += {{ let _ = move i; 3 }}; xs[0] }}\nfn main() {{ print(f()) }}"
            ),
            vec![],
        ),
        (
            "16 neg: xss[{ move i; 0 }][i] += 1",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss = [[1, 2]]; xss[{{ let _ = move i; 0 }}][i] += 1; xss[0][0] }}\nfn main() {{ print(f()) }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "17 neg: move i then xss[i][0] += 1",
            format!(
                "{base}\nfn f() -> i64 {{ let i = 0; let mut xss = [[1, 2]]; let _ = move i; xss[i][0] += 1; xss[0][0] }}\nfn main() {{ print(f()) }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
    ];
    check_rows("self_moving_paths", &rows);

    let (prog, ds) = checked(&format!(
        "{base}\nfn f() -> i64 {{ let i = 0; let j = 0; let mut xss = [[1, 2]]; xss[i][j] += 3; xss[0][0] }}\nfn main() {{ print(f()) }}"
    ));
    assert!(ds.is_empty(), "no-move compound diagnostics: {ds:?}");
    let f = prog
        .expect("program")
        .functions
        .into_iter()
        .find(|f| f.name == "f")
        .expect("fn f");
    assert_eq!(
        f.locals.iter().filter(|l| l.name.is_none()).count(),
        0,
        "compound assign with no move should add zero unnamed temps"
    );
}

#[test]
fn move_only_receiver_should_reject_overlapping_mut_arg() {
    let base = "\
struct File: NoCopy {
    name: string
    fn close_with(move self, mut out: string) -> i64 { out = \"{self.name}-x\"; self.name.len() }
}
struct Conn: NoCopy {
    f: File
    xs: [i64]
    fn close_f(move self, mut f: File) -> i64 { f = File(name: \"z\"); self.f.name.len() }
    fn close_x(move self, mut x: i64) -> i64 { x += 1; self.f.name.len() }
}
struct S {
    n: i64
    s: string
    fn done_str(move self, mut out: string, x: i64) -> i64 { out = \"{self.s}-m\"; self.n + x }
}";
    let rows = vec![
        (
            "move-only receiver overlapping mut field",
            format!(
                "{base}\nfn main() {{ let mut f = File(name: \"hi\"); print(f.close_with(mut f.name)) }}"
            ),
            vec![Overlap],
        ),
        (
            "move-only struct receiver overlapping mut move-only field",
            format!(
                "{base}\nfn main() {{ let mut c = Conn(f: File(name: \"hi\"), xs: [1]); print(c.close_f(mut c.f)) }}"
            ),
            vec![Overlap],
        ),
        (
            "move-only struct receiver overlapping mut element",
            format!(
                "{base}\nfn main() {{ let mut c = Conn(f: File(name: \"hi\"), xs: [1]); print(c.close_x(mut c.xs[0])) }}"
            ),
            vec![Overlap],
        ),
        (
            "indexed move-only receiver overlapping mut field",
            format!(
                "{base}\nfn main() {{ let mut fs = [File(name: \"hi\")]; print(fs[0].close_with(mut fs[0].name)) }}"
            ),
            vec![CannotMove],
        ),
        (
            "copyable receiver overlapping mut field stays valid",
            format!(
                "{base}\nfn main() {{ let mut s = S(n: 1, s: \"hi\"); print(s.done_str(mut s.s, 5)) }}"
            ),
            vec![],
        ),
    ];
    check_rows("move_only_recv_mut_overlap", &rows);
}

#[test]
fn let_else_mut_move_only_should_require_owned_scrutinee() {
    let base = "\
struct File: NoCopy {
    name: string
    fn size(self) -> i64 { self.name.len() }
}
struct Handle: NoCopy {
    fd: i64
}
struct BoxOpt: NoCopy {
    opt: File?
}
fn make_opt() -> File? { File(name: \"tmp\") }";
    let rows = vec![
        (
            "let mut from element",
            format!(
                "{base}\nfn main() {{ let opts: [File?] = [File(name: \"hi\")]; let mut f = opts[0] else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![CannotMove],
        ),
        (
            "let mut from struct field",
            format!(
                "{base}\nfn main() {{ let b = BoxOpt(opt: File(name: \"hi\")); let mut f = b.opt else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![MoveRequired],
        ),
        (
            "let mut from local",
            format!(
                "{base}\nfn main() {{ let opt: File? = File(name: \"hi\"); let mut f = opt else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![MoveRequired],
        ),
        (
            "let mut from uncounted NoCopy element",
            format!(
                "{base}\nfn main() {{ let opts: [Handle?] = [Handle(fd: 7)]; let mut h = opts[0] else {{ return }}; h.fd = 9; print(h.fd) }}"
            ),
            vec![CannotMove],
        ),
        (
            "let mut move local",
            format!(
                "{base}\nfn main() {{ let opt: File? = File(name: \"hi\"); let mut f = move opt else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "let mut move struct field",
            format!(
                "{base}\nfn main() {{ let mut b = BoxOpt(opt: File(name: \"hi\")); let mut f = move b.opt else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "let mut from temporary",
            format!(
                "{base}\nfn main() {{ let mut f = make_opt() else {{ return }}; f.name = \"x\"; print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "immutable let from element stays valid",
            format!(
                "{base}\nfn main() {{ let opts: [File?] = [File(name: \"hi\")]; let f = opts[0] else {{ return }}; print(f.size()) }}"
            ),
            vec![],
        ),
        (
            "let mut from copyable optional stays valid",
            "fn main() { let opt: string? = \"hi\"; let mut x = opt else { return }; x = \"yo\"; print(x) }".to_owned(),
            vec![],
        ),
    ];
    check_rows("let_else_mut_move_only", &rows);
}

#[test]
fn let_else_binding_moved_in_loop_should_not_report_use_after_move() {
    let base = format!(
        "{PREAMBLE}\n\
enum Res {{ Good(File); Bad }}\n\
fn make_res(i: i64) -> Res {{ if i == 0 {{ Res.Good(open()) }} else {{ Res.Bad }} }}\n\
fn opt_file(i: i64) -> File? {{ if i == 0 {{ open() }} else {{ None }} }}"
    );
    let rows = vec![
        (
            "let mut some moved in while loop",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ let mut f = opt_file(i) else {{ break }}; g(move f); i += 1 }} }}"
            ),
            vec![],
        ),
        (
            "let some binding from temporary moved in while loop",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ let f = opt_file(i) else {{ break }}; g(move f); i += 1 }} }}"
            ),
            vec![],
        ),
        (
            "let some read binding from local moved in while loop",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ let opt = opt_file(i); let f = opt else {{ break }}; g(move f); i += 1 }} }}"
            ),
            vec![CannotMove],
        ),
        (
            "let match binding moved in while loop",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ let Res.Good(f) = make_res(i) else {{ break }}; g(move f); i += 1 }} }}"
            ),
            vec![],
        ),
        (
            "let mut some moved twice in same iteration still errors",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ let mut f = opt_file(i) else {{ break }}; g(move f); g(move f); i += 1 }} }}"
            ),
            vec![UseAfterMove],
        ),
    ];
    check_rows("let_else_in_loop", &rows);
}

#[test]
fn scrutinee_fix_should_omit_safe_fix_for_indexed_array_element() {
    let rows = [
        (
            "if let from array element",
            format!(
                "{PREAMBLE}\nfn main() {{ let opts: [File?] = [open()]; if let f = opts[0] {{ g(move f) }} }}"
            ),
        ),
        (
            "let else from array element",
            format!(
                "{PREAMBLE}\nfn main() {{ let opts: [File?] = [open()]; let f = opts[0] else {{ return }}; g(move f) }}"
            ),
        ),
        (
            "if let from nested array field",
            format!(
                "{PREAMBLE}\nfn main() {{ let cs: [OptConn] = [OptConn(f: open(), name: \"a\")]; if let o = cs[0].f {{ g(move o) }} }}"
            ),
        ),
    ];
    for (label, src) in &rows {
        let (_, ds) = checked(src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code() != Code::NeverReassigned)
            .collect();
        assert_eq!(
            errs.len(),
            1,
            "row `{label}`: expected 1 error, got {errs:?}"
        );
        assert_eq!(errs[0].code(), CannotMove, "row `{label}`");
        let has_safe_fix = errs[0].fixes().iter().any(Fix::safe);
        assert!(
            !has_safe_fix,
            "row `{label}` emitted a safe fix: {:?}",
            errs[0].fixes()
        );
    }
}

#[test]
fn match_binding_moved_with_continue_in_loop_should_not_report_use_after_move() {
    let base = format!(
        "{PREAMBLE}\n\
enum Res {{ Good(File); Bad }}\n\
fn make_res(i: i64) -> Res {{ if i == 0 {{ Res.Good(open()) }} else {{ Res.Bad }} }}"
    );
    let rows = vec![
        (
            "match arm move followed by continue in while loop",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ i += 1; match make_res(i) {{ Res.Good(f) => {{ g(move f); continue }}; Res.Bad => {{}} }} }} }}"
            ),
            vec![],
        ),
        (
            "match arm move twice in same iteration still errors",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ i += 1; match make_res(i) {{ Res.Good(f) => {{ g(move f); g(move f); continue }}; Res.Bad => {{}} }} }} }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "guarded match arm move followed by continue",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ i += 1; match make_res(i) {{ Res.Good(f) if f.size() > 0 => {{ g(move f); continue }}; _ => {{}} }} }} }}"
            ),
            vec![],
        ),
        (
            "guarded match arm field move followed by continue",
            format!(
                "{base}\nenum BoxRes {{ Good(Holder); Bad }}\nfn make_box(i: i64) -> BoxRes {{ if i == 0 {{ BoxRes.Good(make_holder()) }} else {{ BoxRes.Bad }} }}\nfn main() {{ let mut i = 0; while i < 2 {{ i += 1; match make_box(i) {{ BoxRes.Good(b) if b.o != None => {{ if let f = move b.o {{ g(move f) }}; continue }}; _ => {{}} }} }} }}"
            ),
            vec![],
        ),
        (
            "guarded match move scrutinee followed by continue",
            format!(
                "{base}\nfn main() {{ let mut i = 0; while i < 2 {{ i += 1; let r = make_res(i); match move r {{ Res.Good(f) if f.size() > 0 => {{ g(move f); continue }}; _ => {{}} }} }} }}"
            ),
            vec![],
        ),
    ];
    check_rows("match_continue_in_loop", &rows);
}

#[test]
fn escaped_break_after_refill_should_keep_outer_use_after_move() {
    let base = format!("{PREAMBLE}\nstruct BoxF {{ f: File }}");
    let rows = vec![
        (
            "inner while refills then conditionally breaks outer",
            format!(
                "{base}\nfn main() {{ let mut f = open(); g(move f); let mut i = 0; outer: while i < 1 {{ i += 1; let mut j = 0; while j < 1 {{ j += 1; f = open(); if p() {{ break outer }} }} }}; g(move f) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "inner for refills then conditionally breaks outer",
            format!(
                "{base}\nfn main() {{ let mut f = open(); g(move f); let mut i = 0; outer: while i < 1 {{ i += 1; for _ in [1] {{ f = open(); if p() {{ break outer }} }} }}; g(move f) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "inner while refills struct field then conditionally breaks outer",
            format!(
                "{base}\nfn main() {{ let mut b = BoxF(f: open()); g(move b.f); let mut i = 0; outer: while i < 1 {{ i += 1; let mut j = 0; while j < 1 {{ j += 1; b.f = open(); if p() {{ break outer }} }} }}; g(move b.f) }}"
            ),
            vec![UseAfterMove],
        ),
        (
            "three nested loops break from innermost to outer",
            format!(
                "{base}\nfn main() {{ let mut f = open(); g(move f); let mut i = 0; outer: while i < 1 {{ i += 1; let mut j = 0; while j < 1 {{ j += 1; let mut k = 0; while k < 1 {{ k += 1; f = open(); if p() {{ break outer }} }} }} }}; g(move f) }}"
            ),
            vec![UseAfterMove],
        ),
    ];
    check_rows("escaped_break_outer", &rows);
}

#[test]
fn overlapping_move_only_and_copyable_mut_args_should_report_overlap() {
    let base = "struct File: NoCopy { name: string }\n\
struct Row {\n\
    f: File\n\
    s: string\n\
    fn bump(mut self, mut s: string) { self.s = \"self\"; s = \"arg\" }\n\
}\n\
fn two_sr(mut s: string, mut r: Row) { s = \"s\"; r.s = \"r\" }\n\
fn two_rs(mut r: Row, mut s: string) { r.s = \"r\"; s = \"s\" }\n\
fn two_sf(mut s: string, mut f: File) { s = \"s\"; f.name = \"f\" }";
    let rows = vec![
        (
            "copyable field then move-only row",
            format!(
                "{base}\nfn main() {{ let mut rows = [Row(f: File(name: \"a\"), s: \"b\"), Row(f: File(name: \"c\"), s: \"d\")]; let i = 0; let j = 0; two_sr(mut rows[j].s, mut rows[i]) }}"
            ),
            vec![Overlap],
        ),
        (
            "move-only row then copyable field",
            format!(
                "{base}\nfn main() {{ let mut rows = [Row(f: File(name: \"a\"), s: \"b\"), Row(f: File(name: \"c\"), s: \"d\")]; let i = 0; let j = 0; two_rs(mut rows[i], mut rows[j].s) }}"
            ),
            vec![Overlap],
        ),
        (
            "move-only mut self receiver and copyable field",
            format!(
                "{base}\nfn main() {{ let mut rows = [Row(f: File(name: \"a\"), s: \"b\"), Row(f: File(name: \"c\"), s: \"d\")]; let i = 0; let j = 0; rows[i].bump(mut rows[j].s) }}"
            ),
            vec![Overlap],
        ),
        (
            "distinct literal indexes allowed",
            format!(
                "{base}\nfn main() {{ let mut rows = [Row(f: File(name: \"a\"), s: \"b\"), Row(f: File(name: \"c\"), s: \"d\")]; two_sr(mut rows[0].s, mut rows[1]) }}"
            ),
            vec![],
        ),
        (
            "disjoint fields of one struct allowed",
            format!(
                "{base}\nfn main() {{ let mut r = Row(f: File(name: \"a\"), s: \"b\"); two_sf(mut r.s, mut r.f) }}"
            ),
            vec![],
        ),
    ];
    check_rows("mixed_move_only_copyable_overlap", &rows);
}

#[test]
fn use_after_move_in_assert_should_report_e0184() {
    let base = "\
struct Tok: NoCopy { id: i64 }
fn take(move t: Tok) -> i64 { t.id }";
    let rows = vec![
        (
            "compare assert with message after move",
            format!(
                "{base}\nfn main() {{ let t = Tok(id: 1); let _ = take(move t); assert(t.id == 1, \"{{t.id}}\") }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
        (
            "bool assert after move",
            format!(
                "{base}\nfn main() {{ let t = Tok(id: 1); let _ = take(move t); assert(t.id > 0 && t.id < 2) }}"
            ),
            vec![UseAfterMove, UseAfterMove],
        ),
    ];
    check_rows("use_after_move_in_assert", &rows);
}
