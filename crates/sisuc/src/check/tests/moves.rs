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

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering all held implicit-return forms"
)]
fn implicit_return_of_held_nocopy_local_should_report_overlap() {
    let h = "struct Handle: NoCopy { s: string }\n";
    let opt = "struct Handle: NoCopy { s: string }\nenum Opt { Full(Handle); Empty }\n";
    let primary = "\
struct Handle: NoCopy { s: string }
enum Opt { Full(Handle); Empty }
fn f() -> Opt {
    let x = Opt.Full(Handle(s: \"hello\"))
    let Opt.Full(h) = x else { return Opt.Empty }
    print(h.s)
    return x
}
fn main() { let _ = f() }";
    let rows = vec![
        ("let else return", primary.to_owned(), vec![Overlap]),
        (
            "let else tail",
            format!(
                "{opt}fn f() -> Opt {{ let x = Opt.Full(Handle(s: \"hello\")); let Opt.Full(h) = x else {{ return Opt.Empty }}; print(h.s); x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "for return",
            format!(
                "{h}fn f() -> [Handle] {{ let xs = [Handle(s: \"hello\")]; for h in xs {{ print(h.s); return xs }}; xs }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "if let return",
            format!(
                "{h}fn f() -> Handle? {{ let x: Handle? = Handle(s: \"hello\"); if let h = x {{ print(h.s); return x }}; None }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "if let tail",
            format!(
                "{h}fn f() -> Handle? {{ let x: Handle? = Handle(s: \"hello\"); if let h = x {{ print(h.s); x }} else {{ None }} }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "match arm return",
            format!(
                "{opt}fn f() -> Opt {{ let x = Opt.Full(Handle(s: \"hello\")); match x {{ Opt.Full(h) => {{ print(h.s); return x }}; Opt.Empty => Opt.Empty }} }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "match guard return",
            format!(
                "{opt}fn f(cond: bool) -> Opt {{ let x = Opt.Full(Handle(s: \"hello\")); match x {{ Opt.Full(h) if if cond {{ return x }} else {{ h.s.len() > 0 }} => {{ print(h.s); Opt.Empty }}; _ => Opt.Empty }} }}\nfn main() {{ let _ = f(true) }}"
            ),
            vec![Overlap],
        ),
        (
            "wrapped return",
            format!(
                "{h}fn f() -> Handle?? {{ let x: Handle? = Handle(s: \"hello\"); if let h = x {{ print(h.s); return x }}; None }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "move param return",
            format!(
                "{h}fn f(move x: Handle?) -> Handle? {{ if let h = x {{ print(h.s); return x }}; x }}\nfn main() {{ let _ = f(Handle(s: \"hello\")) }}"
            ),
            vec![Overlap],
        ),
        (
            "owned binding return",
            format!(
                "{h}fn f() -> Handle? {{ let x: Handle?? = Some(Some(Handle(s: \"hello\"))); if let opt = move x {{ if let h = opt {{ print(h.s); return opt }} }}; None }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "open call return",
            format!(
                "{h}fn sink(h: Handle, n: i64) {{ print(h.s); print(n) }}\nfn f(cond: bool) -> Handle {{ let h = Handle(s: \"hello\"); sink(h, if cond {{ return h }} else {{ 1 }}); h }}\nfn main() {{ let _ = f(true) }}"
            ),
            vec![Overlap],
        ),
        (
            "open index return",
            format!(
                "{h}fn f(cond: bool) -> [Handle] {{ let xs = [Handle(s: \"hello\")]; print(xs[if cond {{ return xs }} else {{ 0 }}].s); xs }}\nfn main() {{ let _ = f(true) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("implicit_return_of_held_nocopy_local", &rows);

    let (_, ds) = checked(primary);
    assert_eq!(ds.len(), 1, "primary repro diagnostics: {ds:?}");
    assert_eq!(ds[0].code(), Overlap);
    let span = ds[0].span();
    assert_eq!(at(primary, span), (7, 12), "span should start on `x`");
    assert_eq!(
        &primary[span.start()..span.end()],
        "x",
        "span should cover `x` in `return x`"
    );
}

#[test]
fn counted_binding_of_nocopy_enum_should_hold_scrutinee() {
    let opt = "\
struct Handle: NoCopy { s: string }
enum OptStr { Full(Handle, string); Empty }
";
    let wrap = "\
struct Handle: NoCopy { s: string }
enum Wrap<T> { Full(Handle, T); Empty }
";
    let rows = vec![
        (
            "let else return x",
            format!(
                "{opt}fn f() -> OptStr {{ let h = Handle(s: \"hello\"); print(h.s); let x = OptStr.Full(move h, \"tag\"); let OptStr.Full(_, t) = x else {{ return OptStr.Empty }}; print(t); return x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "let else return move x",
            format!(
                "{opt}fn f() -> OptStr {{ let h = Handle(s: \"hello\"); print(h.s); let x = OptStr.Full(move h, \"tag\"); let OptStr.Full(_, t) = x else {{ return OptStr.Empty }}; print(t); return move x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "let else assign x",
            format!(
                "{opt}fn main() {{ let h = Handle(s: \"hello\"); print(h.s); let mut x = OptStr.Full(move h, \"tag\"); let OptStr.Full(_, t) = x else {{ return }}; x = OptStr.Empty; print(t) }}"
            ),
            vec![Overlap],
        ),
        (
            "match return x",
            format!(
                "{opt}fn f() -> OptStr {{ let h = Handle(s: \"hello\"); print(h.s); let x = OptStr.Full(move h, \"tag\"); match x {{ OptStr.Full(_, t) => {{ print(t); return x }}; OptStr.Empty => OptStr.Empty }} }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "match return move x",
            format!(
                "{opt}fn f() -> OptStr {{ let h = Handle(s: \"hello\"); print(h.s); let x = OptStr.Full(move h, \"tag\"); match x {{ OptStr.Full(_, t) => {{ print(t); return move x }}; OptStr.Empty => OptStr.Empty }} }}\nfn main() {{ let _ = f() }}"
            ),
            vec![Overlap],
        ),
        (
            "match assign x",
            format!(
                "{opt}fn main() {{ let h = Handle(s: \"hello\"); print(h.s); let mut x = OptStr.Full(move h, \"tag\"); match x {{ OptStr.Full(_, t) => {{ x = OptStr.Empty; print(t) }}; OptStr.Empty => {{}} }} }}"
            ),
            vec![Overlap],
        ),
        (
            "generic wrap let else return x",
            format!(
                "{wrap}fn g<T>(move x: Wrap<T>) -> Wrap<T> {{ let Wrap.Full(_, t) = x else {{ return Wrap.Empty }}; let _ = t; return x }}\nfn main() {{ let h = Handle(s: \"hello\"); print(h.s); let _ = g(Wrap.Full(move h, \"tag\")) }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("counted_binding_of_nocopy_enum", &rows);
}

#[test]
fn move_required_while_held_by_read_binding_should_omit_safe_fix() {
    let h = "struct Handle: NoCopy { s: string }\n";
    let opt = "struct Handle: NoCopy { s: string }\nenum Opt { Full(Handle); Empty }\n";
    let cases = [
        (
            "let else held binding",
            format!(
                "{opt}fn f() -> Opt {{ let x = Opt.Full(Handle(s: \"hello\")); let Opt.Full(h) = x else {{ return Opt.Empty }}; print(h.s); let y = x; y }}\nfn main() {{ let _ = f() }}"
            ),
            false,
        ),
        (
            "if let held binding",
            format!(
                "{h}fn f() -> Handle? {{ let x: Handle? = Handle(s: \"hello\"); if let h = x {{ print(h.s); let y = x; let _ = y }}; None }}\nfn main() {{ let _ = f() }}"
            ),
            false,
        ),
        (
            "unheld local, unchanged",
            format!(
                "{opt}fn f() -> Opt {{ let x = Opt.Full(Handle(s: \"hello\")); let y = x; y }}\nfn main() {{ let _ = f() }}"
            ),
            true,
        ),
        (
            "disjoint field in open call, unchanged",
            format!(
                "{PREAMBLE}\nfn take_two(a: File, move b: File) {{ print(a.size() + b.close()) }}\nfn main() {{ let c = make_conn(); take_two(c.f, c.g) }}"
            ),
            true,
        ),
    ];
    for (label, src, expect_safe) in &cases {
        let (_, ds) = checked(src);
        let req = ds
            .iter()
            .find(|d| d.code() == MoveRequired)
            .unwrap_or_else(|| panic!("row `{label}` should report MoveRequired, got {ds:?}"));
        assert_eq!(
            req.fixes().iter().any(Fix::safe),
            *expect_safe,
            "row `{label}` safe fix mismatch: {:?}",
            req.fixes()
        );
    }
}

#[test]
fn unheld_return_and_copyable_binding_controls_should_stay_accepted() {
    let opt = "struct Handle: NoCopy { s: string }\nenum Opt { Full(Handle); Empty }\n";
    let opt_int = "struct Handle: NoCopy { s: string }\nenum OptInt { Full(Handle, i64); Empty }\n";
    let box_s = "enum BoxS { Has(string); Empty }\n";
    let pair = "\
struct Handle: NoCopy { s: string }
enum OptStr { Full(Handle, string); Empty }
struct Pair { opt: OptStr; n: i64 }
";
    let rows = vec![
        (
            "uncounted i64 binding assign, unchanged",
            format!(
                "{opt_int}fn main() {{ let h = Handle(s: \"hello\"); print(h.s); let mut x = OptInt.Full(move h, 7); let OptInt.Full(_, n) = x else {{ return }}; x = OptInt.Empty; print(n) }}"
            ),
            vec![],
        ),
        (
            "uncounted i64 binding return, unchanged",
            format!(
                "{opt_int}fn f() -> OptInt {{ let h = Handle(s: \"hello\"); print(h.s); let x = OptInt.Full(move h, 7); let OptInt.Full(_, n) = x else {{ return OptInt.Empty }}; print(n); return x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![],
        ),
        (
            "uncounted i64 match assign, unchanged",
            format!(
                "{opt_int}fn main() {{ let h = Handle(s: \"hello\"); print(h.s); let mut x = OptInt.Full(move h, 7); match x {{ OptInt.Full(_, n) => {{ x = OptInt.Empty; print(n) }}; OptInt.Empty => {{}} }} }}"
            ),
            vec![],
        ),
        (
            "wildcard binding return, unchanged",
            format!(
                "{opt}fn f() -> Opt {{ let h = Handle(s: \"hello\"); print(h.s); let x = Opt.Full(move h); let Opt.Full(_) = x else {{ return Opt.Empty }}; return x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![],
        ),
        (
            "copyable enum match return move, unchanged",
            format!(
                "{box_s}fn f() -> BoxS {{ let x = BoxS.Has(\"tag\"); match x {{ BoxS.Has(t) => {{ print(t); return move x }}; BoxS.Empty => BoxS.Empty }} }}\nfn main() {{ let _ = f() }}"
            ),
            vec![],
        ),
        (
            "copyable enum let else return move, unchanged",
            format!(
                "{box_s}fn f() -> BoxS {{ let x = BoxS.Has(\"tag\"); let BoxS.Has(t) = x else {{ return BoxS.Empty }}; print(t); return move x }}\nfn main() {{ let _ = f() }}"
            ),
            vec![],
        ),
        (
            "copyable if let return, unchanged",
            "fn f() -> string? { let opt: string? = \"tag\"; if let s = opt { print(s); return opt }; None }\nfn main() { let _ = f() }".to_owned(),
            vec![],
        ),
        (
            "copyable for return, unchanged",
            "fn f() -> [string] { let xs = [\"tag\"]; for s in xs { print(s); return xs }; xs }\nfn main() { let _ = f() }".to_owned(),
            vec![],
        ),
        (
            // Checker-only control: `sisu check` accepts disjoint field writes, though `sisu run`
            // hits a pre-existing `mir::certify` borrow-root panic on base and head.
            "disjoint struct field write, unchanged",
            format!(
                "{pair}fn f() -> OptStr {{ let h = Handle(s: \"hello\"); print(h.s); let mut b = Pair(opt: OptStr.Full(move h, \"tag\"), n: 1); let OptStr.Full(_, t) = b.opt else {{ return OptStr.Empty }}; b.n = 2; print(b.n); print(t); OptStr.Empty }}\nfn main() {{ let _ = f() }}"
            ),
            vec![],
        ),
    ];
    check_rows("unheld_return_and_copyable_binding_controls", &rows);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers move-checker trie swap-remove, held overlap, slot conflict, guard, and liveness paths"
)]
fn move_checker_should_cover_trie_overlap_guard_and_liveness_edge_cases() {
    let rows = vec![
        (
            "swap-remove in active mut roots and loop field children",
            format!(
                "{PREAMBLE}
fn swap_mut_and_fields(mut a: File, mut b: File, mut c: Conn) {{
    g(move a)
    g(move b)
    a = open()
    b = open()
    loop {{
        g(move c.f)
        g(move c.g)
        c.f = open()
        c.g = open()
        if p() {{ break }}
    }}
}}
fn main() {{}}
"
            ),
            vec![],
        ),
        (
            "loop origin inside branch, prepass branch refill, and for-break moves",
            format!(
                "{PREAMBLE}
fn loop_in_branch_and_for_break(xs: [i64]) {{
    let mut x = open()
    if p() {{
        loop {{
            if q() {{ break }}
            g(move x)
        }}
    }}
    let _ = x.size()

    let mut y = open()
    loop {{
        g(move y)
        if p() {{ break }} else {{ y = open() }}
    }}

    let mut f1 = open()
    for _ in xs {{
        g(move f1)
        break
    }}
    let _ = f1.size()

    let mut f2 = open()
    g(move f2)
    for _ in xs {{
        f2 = open()
        g(move f2)
        break
    }}
}}
fn main() {{}}
"
            ),
            vec![UseAfterMove, UseAfterMove, UseAfterMove],
        ),
        (
            "HeldTrie multi-level reuse, inactive sibling, descendant, and ancestor overlap",
            format!(
                "{PREAMBLE}
struct PairH: NoCopy {{
    a: File?
    b: File?
}}
fn eat_pair(move p: PairH) {{ let _ = p }}
fn held_trie_cases() {{
    let mut h = make_holder()
    if let v1 = h.o {{
        let _ = v1.size()
        if let v2 = h.o {{ let _ = v2.size() }}
    }}
    let mut p = PairH(a: open(), b: open())
    if let vb = p.b {{ let _ = vb.size() }}
    if let va = p.a {{ let _ = va.size(); p.b = open() }}
    if let va = p.a {{ let _ = va.size(); p = PairH(a: open(), b: open()) }}
    if let va = p.a {{ let _ = va.size(); eat_pair(move p) }}
    let mut oc: Conn? = make_conn()
    if let vc = oc {{ let _ = vc.id; oc?.f?.write(\"x\") }}
}}
fn main() {{}}
"
            ),
            vec![Overlap, Overlap, Overlap],
        ),
        (
            "SlotNode duplicate reads, lit/dyn overlaps, subtree pruning, and AnyIndex format",
            format!(
                "{PREAMBLE}
struct NamedConn: NoCopy {{
    s1: string
    s2: string
    f: File
    g: File
}}
fn make_named() -> NamedConn {{ NamedConn(s1: \"a\", s2: \"b\", f: open(), g: open()) }}
fn two_reads(a: File, b: File) {{ let _ = a.size() + b.size() }}
fn rd_mut(a: File, mut b: File) {{ let _ = a.size(); b.write(\"x\") }}
fn rd2_mut_arr(a: string, b: File, mut cs: [NamedConn]) {{ let _ = a.len() + b.size() + cs.len() }}
fn rd2_mut_struct(a: string, b: string, c: File, mut s: NamedConn) {{ let _ = a.len() + b.len() + c.size() + s.s1.len() }}
fn rd_mut_arr(a: File, mut xs: [File]) {{ let _ = a.size() + xs.len() }}
fn slot_node_cases(i: i64, j: i64) {{
    let c = make_conn()
    two_reads(c.f, c.f)
    let mut xs = [open(), open()]
    two_reads(xs[0], xs[0])
    two_reads(xs[i], xs[i])
    rd_mut(xs[0], mut xs[0])
    rd_mut(xs[i], mut xs[0])
    rd_mut(xs[0], mut xs[i])
    let mut cs = [make_named(), make_named()]
    rd_mut(cs[i].f, mut cs[0].g)
    rd_mut(cs[0].f, mut cs[i].g)
    rd_mut(cs[i].f, mut cs[j].g)
    rd2_mut_arr(cs[0].s1, cs[i].f, mut cs)
    let mut s = make_named()
    rd2_mut_struct(s.s1, s.s2, s.f, mut s)
    let mut mi = 0
    mi += 0
    rd_mut_arr(xs[mi], mut xs)
}}
fn main() {{}}
"
            ),
            vec![Overlap, Overlap, Overlap, Overlap, Overlap, Overlap],
        ),
        (
            "slot_pair_conflicts, copyable move self, ancestor/descendant takes, and 2D arrays",
            format!(
                "{PREAMBLE}
struct CopyS {{ n: i64 }}
struct CopyWrap: NoCopy {{
    s: CopyS
    f: File
}}
extend CopyS {{
    fn eat(move self, mut _p: CopyWrap) -> i64 {{ self.n }}
}}
extend File {{
    fn close_mut_conn(move self, mut _c: Conn) -> i64 {{ self.close() }}
}}
fn mut2_i(mut a: i64, mut b: i64) {{ a += b }}
fn mut2_f(mut a: File, mut b: File) {{ a.write(\"a\"); b.write(\"b\") }}
fn take_f_c(mut a: File, mut c: Conn) {{ a.write(\"a\"); c.id += 1 }}
fn take_e_a(mut a: File, mut xs: [File]) {{ a.write(\"a\"); let _ = xs.len() }}
fn slot_conflict_cases(i: i64, j: i64, k: i64) {{
    let mut c = make_conn()
    mut2_i(mut c.id, mut c.id)
    let mut cw = CopyWrap(s: CopyS(n: 1), f: open())
    let _ = cw.s.eat(mut cw)
    take_f_c(mut c.f, mut c)
    let _ = c.f.close_mut_conn(mut c)
    let mut xs = [open(), open()]
    let mut mi = 0
    mi += 0
    take_e_a(mut xs[0], mut xs)
    take_e_a(mut xs[i], mut xs)
    take_e_a(mut xs[mi], mut xs)
    mut2_f(mut xs[mi], mut xs[mi])
    mut2_f(mut xs[i], mut xs[i])
    mut2_f(mut xs[i], mut xs[0])
    mut2_f(mut xs[0], mut xs[i])
    let mut cs = [make_conn(), make_conn()]
    mut2_f(mut cs[0].f, mut cs[i].f)
    let mut grid = [[open(), open()], [open(), open()]]
    mut2_f(mut grid[0][0], mut grid[i][0])
    mut2_f(mut grid[0][j], mut grid[i][0])
    mut2_f(mut grid[0][0], mut grid[i][j])
    mut2_f(mut grid[0][j], mut grid[i][k])
}}
fn main() {{}}
"
            ),
            vec![
                MutPlaceTwice,
                MutPlaceTwice,
                Overlap,
                MutPlaceTwice,
                MutPlaceTwice,
                MutPlaceTwice,
                Overlap,
                MutPlaceTwice,
                Overlap,
                Overlap,
                Overlap,
                Overlap,
                Overlap,
                Overlap,
                Overlap,
            ],
        ),
        (
            "match guards with diverging guard, earlier refill, and repeated mutation",
            format!(
                "{PREAMBLE}
fn match_guard_edge_cases(x: i64) {{
    let mut a = open()
    match x {{
        0 => {{}}
        1 if {{ if p() {{ g(move a); return }} else {{ true }} }} => {{}}
        _ => {{}}
    }}
    let _ = a.size()

    let mut b = open()
    match x {{
        0 => {{ g(move b); b = open() }}
        1 if {{ g(move b); b = open(); g(move b); true }} => {{ b = open() }}
        _ => {{ b = open() }}
    }}
    let _ = b.size()
}}
fn main() {{}}
"
            ),
            vec![],
        ),
        (
            "place push, pop, compound assign after move, and mutable index assign",
            format!(
                "{PREAMBLE}
fn place_ops_after_move() {{
    let mut i = 0
    i += 0
    let mut ok_xs = [open()]
    ok_xs[i] = open()

    let mut xs = [open()]
    let _ys = move xs
    xs.push(open())
    let _ = xs.pop()

    let mut c = make_conn()
    let _c2 = move c
    c.id += 1
}}
fn main() {{}}
"
            ),
            vec![UseAfterMove, UseAfterMove, UseAfterMove, UseAfterMove],
        ),
        (
            "let-else mixed copyable/move-only on temp part, safe assign, and diverging arg",
            format!(
                "{PREAMBLE}
enum Pair {{ P(i64, File); None2 }}
struct PairBox: NoCopy {{ p: Pair }}
fn make_pair_box() -> PairBox {{ PairBox(p: Pair.P(1, open())) }}
struct NumBox {{ n: i64 }}
fn misc_walk_cases() {{
    let Pair.P(n, f) = make_pair_box().p else {{ return }}
    print(n)
    let _ = f.size()

    let _keep = open()
    let mut nb: NumBox? = NumBox(n: 1)
    nb?.n = 2

    let _ = read(if p() {{ return }} else {{ open() }})
}}
fn main() {{}}
"
            ),
            vec![CannotMove],
        ),
        (
            "move self on plain param and copyable move arg on move self method",
            format!(
                "{PREAMBLE}
struct BoxF: NoCopy {{
    f: File
}}
extend BoxF {{
    fn consume_with_copy(move self, move n: i64) -> i64 {{ n + self.f.close() }}
}}
fn bad_move_self(f: File) {{
    let _ = f.close()
}}
fn good_copy_move_arg() {{
    let b = BoxF(f: open())
    let _ = b.consume_with_copy(1)
}}
fn main() {{}}
"
            ),
            vec![CannotMove],
        ),
        (
            "is_used_later in loop and parent use after field E0183",
            format!(
                "{PREAMBLE}
fn liveness_cases() {{
    let x = open()
    for _ in 0..1 {{
        g(x)
    }}

    let c = make_conn()
    g(c.f)
    let _ = h2(move c)
}}
fn main() {{}}
"
            ),
            vec![MoveRequired, MoveRequired],
        ),
        (
            "UseIndexBuilder sweep across TIR expression and statement kinds",
            format!(
                "{PREAMBLE}
interface Touch {{
    fn touch(mut self, a: File, mut x: i64, y: i64)
}}
struct ClosableMut: NoCopy {{
    f: File
}}
extend ClosableMut {{
    fn close_mut(move self, mut n: i64) -> i64 {{ n += 1; self.f.close() }}
}}
fn bump_val(a: File, mut x: i64, y: i64) {{ x += y + a.size() }}
fn idx() -> i64 {{ 0 }}
fn use_index_sweep<U: Touch>(mut u: U) {{
    let target = open()
    g(target)

    let mut c = make_conn()
    c.f.write(\"a\")
    let mut nums = [1, 2, 3]
    for _ in nums {{}}
    let _ = make_conn().id
    let _ = open().close()
    let _ = 1 < 2 < 3
    let _ = nums[..1]
    let _ = nums[0..]
    let opt: i64? = 1
    if let _ = opt {{}}
    let _ = match 1 {{
        1 if true => 1
        _ => 2
    }}
    let _ = loop {{ break 1 }}
    let mut n = 0
    let cm = ClosableMut(f: open())
    let _ = cm.close_mut(mut n)
    let _ = ClosableMut(f: open()).close_mut(mut n)
    let a = open()
    let fv: (File, mut i64, i64) -> unit = bump_val
    fv(a, mut nums[idx()], 1)
    u.touch(a, mut nums[idx()], 1)
    let _ = nums.pop()
}}
fn main() {{}}
"
            ),
            vec![MoveRequired],
        ),
    ];
    check_rows(
        "move_checker_trie_overlap_guard_and_liveness_edge_cases",
        &rows,
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "move and mut-argument edge cases share one fixture program"
)]
fn move_checker_changed_lines_loop_refill_and_mut_args_edge_cases_should_check_or_report() {
    let valid_src = format!(
        "{PREAMBLE}
struct TwoFields: NoCopy {{ a: File; b: File }}
struct OptBox {{ x: i64? }}
struct Items {{ items: [string] }}
interface Bump {{ fn bump(mut self, mut other: i64) }}
fn use_bump<T: Bump>(mut x: T, mut n: i64, move f: File) {{
    x.bump(mut n)
    g(move f)
}}
fn swap_str(mut a: string, mut b: string) {{ let t = a; a = b; b = t }}
fn take_opt_mut(mut v: i64?) {{ v = None }}
fn read_i(x: i64) {{ print(x) }}
fn loop_refill_and_apart(flag: bool, mut tf: TwoFields, mut s: Items, mut grid: [[string]], i: i64, j: i64) {{
    // M5: move both fields in loop, refill one (`emptied_count` 2 -> 1), then refill both.
    let mut k = 0
    while k < 2 {{
        g(move tf.a)
        g(move tf.b)
        tf.a = open()
        if flag {{
            g(move tf.a)
            tf.a = open()
        }}
        tf.b = open()
        k += 1
    }}
    // `mut_args.rs`: `apart_pairs` edges.
    let r = 0
    swap_str(mut s.items[i], mut s.items[j])
    swap_str(mut grid[0][i], mut grid[0][j])
    swap_str(mut grid[r][i], mut grid[r][j])
    let _ = tf.a.size()
    let _ = tf.b.size()
}}
fn pass_rigid_assoc<T: Iterator>(mut x: T.Item) {{
    let mut y: T.Item? = x
    take_opt_mut_generic(mut y)
    x = x
}}
fn take_opt_mut_generic<U>(mut v: U?) {{ v = None }}
fn main() {{}}
"
    );
    let (prog, ds) = checked(&valid_src);
    assert!(prog.is_some(), "valid moves/mut_args: {ds:?}");
    assert!(
        errors(&valid_src, &ds).is_empty(),
        "valid moves/mut_args: {ds:?}"
    );

    let rows: Vec<(&str, String, Vec<Code>)> = vec![
        (
            "M2 diverging guard move and M6 never-typed if read",
            format!(
                "{PREAMBLE}
fn read_i(x: i64) {{ print(x) }}
fn f(flag: bool, i: i64, move a: File) {{
    match i {{
        1 if {{ g(move a); return }} => {{}}
        _ => {{ let _ = a.size() }}
    }}
    if flag {{ read_i(if flag {{ return }} else {{ return }}) }}
}}
fn main() {{}}
"
            ),
            vec![Code::NoValue, Code::NoValue],
        ),
        (
            "M1 nested field held_count > 0 overlap",
            format!(
                "{PREAMBLE}
struct Outer: NoCopy {{ inner: File? }}
fn consume_opt(move f: File?) {{}}
fn main() {{
    let o = Outer(inner: open())
    if let Some(x) = o.inner {{
        let _ = x.size()
        consume_opt(move o.inner)
    }}
}}
"
            ),
            vec![Overlap],
        ),
        (
            "M3 counted copyable field beside move-only field and mut take",
            format!(
                "{PREAMBLE}
struct Pair: NoCopy {{ s: string; m: File; arr: [File] }}
fn take4(a: string, b: File, mut c: string, mut d: File) {{ c += a; d = open(); let _ = b.size() }}
fn f(mut p: Pair, i: i64) {{
    take4(p.s, p.m, mut p.s, mut p.arr[i])
}}
fn main() {{}}
"
            ),
            vec![],
        ),
        (
            "M4 dynamic-index mut conflict on move-only array elements",
            format!(
                "{PREAMBLE}
struct ArrHolder: NoCopy {{ arr: [File] }}
fn swap_f(mut a: File, mut b: File) {{ let t = move a; a = move b; b = move t }}
fn pair_h(mut a: File, mut b: ArrHolder) {{ a = open(); b = ArrHolder(arr: []) }}
fn f(mut a: [File], mut h: ArrHolder, i: i64, j: i64) {{
    swap_f(mut a[i], mut a[j])
    pair_h(mut h.arr[i + 1], mut h)
}}
fn main() {{}}
"
            ),
            vec![Overlap, MutPlaceTwice],
        ),
        (
            "mut_args optional safe field passed mut",
            format!(
                "{PREAMBLE}
struct OptBox {{ x: i64? }}
fn take_opt_mut(mut v: i64?) {{ v = None }}
fn main() {{
    let mut ob: OptBox? = OptBox(x: 1)
    take_opt_mut(mut ob?.x)
}}
"
            ),
            vec![Code::MutArgumentType],
        ),
        (
            "mut_args self without mut wrong arity and generic mut self overlap",
            format!(
                "{PREAMBLE}
interface Bump {{ fn bump(mut self, mut other: Self) }}
struct S {{ x: i64 }}
fn take_mut_s(mut a: S, _b: i64) {{ a = a }}
extend S {{
    fn bad_self(mut self) {{
        take_mut_s(self)
        self.x += 1
    }}
}}
fn overlap_generic<T: Bump>(mut x: T) {{
    x.bump(mut x)
}}
fn main() {{}}
"
            ),
            vec![Code::ArgumentCount, MutPlaceTwice],
        ),
    ];
    check_rows(
        "move_checker_changed_lines_loop_refill_and_mut_args_edge_cases",
        &rows,
    );
}

#[test]
fn move_checker_dyn_fnval_nested_loop_and_safe_access_edges_should_check_or_report() {
    let valid = format!(
        "{PREAMBLE}
interface Reader {{
    fn read(self, move f: File) -> i64
    fn bump(mut self, mut f: File) -> i64
}}
struct Impl {{ n: i64 }}
extend Impl: Reader {{
    fn read(self, move f: File) -> i64 {{ let _ = f.close(); self.n }}
    fn bump(mut self, mut f: File) -> i64 {{ f = open(); self.n += 1; self.n }}
}}
fn take_fn(cb: (move File, mut File) -> i64, mut f2: File) -> i64 {{
    cb(open(), mut f2)
}}
fn impl_cb(move a: File, mut b: File) -> i64 {{
    let _ = a.close()
    b = open()
    1
}}
fn use_iface<T: Reader>(mut r: T, mut f: File) -> i64 {{
    let x = r.read(open())
    let y = r.bump(mut f)
    x + y
}}
fn main() {{
    let mut f = open()
    let mut r = Impl(n: 1)
    let _ = use_iface(mut r, mut f)
    let mut d: any Reader = Impl(n: 2)
    let _ = d.read(open())
    let _ = d.bump(mut f)
    let _ = take_fn(impl_cb, mut f)
    outer: loop {{
        loop {{
            if true {{ break outer }} else {{ continue outer }}
        }}
    }}
    let opt: File? = open()
    if let Some(x) = opt {{
        let _ = x.size()
    }} else {{
        let _ = f.size()
    }}
}}
"
    );
    let (prog, ds) = checked(&valid);
    assert!(prog.is_some(), "valid moves batch3: {ds:?}");
    assert!(errors(&valid, &ds).is_empty(), "valid moves batch3: {ds:?}");

    let bad = format!(
        "{PREAMBLE}
struct BoxF: NoCopy {{ f: File }}
fn main() {{
    let ob: BoxF? = BoxF(f: open())
    let _ = ob?.f
    let _ = move ob?.f
}}
"
    );
    let (_, ds) = checked(&bad);
    let errs: Vec<Code> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert!(!errs.is_empty(), "bad moves batch3: {ds:?}");
}

const INTERP_PREAMBLE: &str = r#"
struct Token: NoCopy {
    name: string
    fn close(move self) -> i64 { self.name.len() }
}
extend Token: Display {
    fn to_string(self) -> string { self.name }
}
struct Pair: NoCopy { a: Token; b: Token }
struct Tag: NoCopy { id: i64 }
extend Tag: Display {
    fn to_string(self) -> string { "{self.id}" }
}
fn eat(move t: Token) -> i64 { t.name.len() }
fn eat_tag(move t: Tag) -> i64 { t.id }
fn eat_str(move s: string) -> i64 { s.len() }
fn bump(mut t: Token) -> i64 { t.name = "z"; 1 }
fn bump_tag(mut t: Tag) -> i64 { t.id = 9; 1 }
fn take_one(mut xs: [Token]) -> i64 { let _ = xs.pop(); 1 }
fn add_one(mut xs: [Token]) -> i64 { xs.push(Token(name: "x")); 1 }
"#;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covering every failing interpolation held-read overlap neighbour"
)]
fn interpolation_held_read_overlap_should_report_e0188() {
    let p = INTERP_PREAMBLE;
    let rows = [
        (
            "counted NoCopy local moved in later part",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{eat(move tok)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "counted NoCopy local mutated via mut arg in later part",
            format!(
                "{p}\nfn main() {{ let mut tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{bump(mut tok)}}\"); print(tok.name) }}"
            ),
            vec![Overlap],
        ),
        (
            "counted NoCopy local assigned in block in later part",
            format!(
                "{p}\nfn main() {{ let mut tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{ {{ tok = Token(name: \"z\" + \"w\"); 1 }} }}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy move self call in later part",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{tok.close()}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy struct field moved in later part",
            format!(
                "{p}\nfn main() {{ let p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\")); print(\"{{p.a}}:{{eat(move p.a)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy struct field mutated in later part",
            format!(
                "{p}\nfn main() {{ let mut p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\")); print(\"{{p.a}}:{{bump(mut p.a)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy array element vs later mut array pop",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; print(\"{{xs[0]}}:{{take_one(mut xs)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy array element vs later mut array push",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; print(\"{{xs[0]}}:{{add_one(mut xs)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy array element vs same literal index mut",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; print(\"{{xs[0]}}:{{bump(mut xs[0])}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "NoCopy array element vs dynamic index mut",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; let i = 0; let j = 0; print(\"{{xs[i]}}:{{bump(mut xs[j])}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "generic NoCopy Display local moved in later part",
            format!(
                "{p}\nfn eat_g<T: NoCopy>(move t: T) -> i64 {{ 1 }}\nfn run<T: NoCopy & Display>(move t: T) {{ print(\"{{t}}:{{eat_g(move t)}}\") }}\nfn main() {{ run(Token(name: \"a\" + \"b\")) }}"
            ),
            vec![Overlap],
        ),
        (
            "nested interpolation moving outer NoCopy local",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); let inner = Token(name: \"c\"); print(\"{{tok}}:{{\"{{inner}}:{{eat(move tok)}}\"}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "exiting branch moving NoCopy local",
            format!(
                "{p}\nfn run(c: bool) -> string {{ let tok = Token(name: \"a\" + \"b\"); let s = \"early\"; \"{{tok}}:{{if c {{ return s }} else {{ eat(move tok) }}}}\" }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "exiting branch mutating NoCopy local",
            format!(
                "{p}\nfn run(c: bool) -> string {{ let mut tok = Token(name: \"a\" + \"b\"); let s = \"early\"; \"{{tok}}:{{if c {{ return s }} else {{ bump(mut tok) }}}}\" }}\nfn main() {{ print(run(false)) }}"
            ),
            vec![Overlap],
        ),
        (
            "uncounted NoCopy local moved in later part",
            format!(
                "{p}\nfn main() {{ let tag = Tag(id: 7); print(\"{{tag}}:{{eat_tag(move tag)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "uncounted NoCopy local mutated in later part",
            format!(
                "{p}\nfn main() {{ let mut tag = Tag(id: 7); print(\"{{tag}}:{{bump_tag(mut tag)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "counted copyable string moved in later part",
            format!(
                "{p}\nfn main() {{ let s = \"a\" + \"b\"; print(\"{{s}}:{{eat_str(move s)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "counted copyable field moved in later part",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok.name}}:{{eat(move tok)}}\") }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("interpolation_held_read_overlap", &rows);

    let span_rows = [
        (
            "local move spans",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{eat(move tok)}}\") }}"
            ),
            "move tok",
            "tok",
        ),
        (
            "local mut spans",
            format!(
                "{p}\nfn main() {{ let mut tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{bump(mut tok)}}\") }}"
            ),
            "mut tok",
            "tok",
        ),
        (
            "struct field move spans",
            format!(
                "{p}\nfn main() {{ let p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\")); print(\"{{p.a}}:{{eat(move p.a)}}\") }}"
            ),
            "move p.a",
            "p.a",
        ),
        (
            "array element vs mut array spans",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; print(\"{{xs[0]}}:{{take_one(mut xs)}}\") }}"
            ),
            "mut xs",
            "xs[0]",
        ),
    ];
    for (label, src, want_primary, want_secondary) in span_rows {
        let (_, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "row `{label}`: {ds:?}");
        assert_eq!(errs[0].code(), Overlap, "row `{label}`: {ds:?}");
        assert_eq!(
            &src[errs[0].span().range()],
            want_primary,
            "row `{label}` primary span"
        );
        let sec: Vec<&str> = errs[0]
            .secondary()
            .iter()
            .map(|(span, _)| &src[span.range()])
            .collect();
        assert_eq!(sec, vec![want_secondary], "row `{label}` secondary span");
    }
}

#[test]
fn interpolation_nested_field_and_reentrant_frame_should_report_e0188() {
    let p = INTERP_PREAMBLE;
    let rows = [
        (
            "nested struct field held while mutating parent field",
            format!(
                "{p}\nstruct Outer: NoCopy {{ pad: i64; inner: Pair }}\nfn bump_inner(mut x: Pair) -> i64 {{ x.a.name = \"z\"; 1 }}\nfn main() {{ let mut p = Outer(pad: 0, inner: Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\"))); print(\"{{p.inner.a}}:{{bump_inner(mut p.inner)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "reentrant interpolation pops inner frame without dropping outer held read",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{\"{{tok}}\"}}:{{eat(move tok)}}\") }}"
            ),
            vec![Overlap],
        ),
    ];
    check_rows("interpolation_nested_field_and_reentrant_frame", &rows);
}

#[test]
fn interpolation_non_overlapping_reads_should_stay_clean() {
    let p = INTERP_PREAMBLE;
    let rows = [
        (
            "disjoint NoCopy struct fields mutate, unchanged",
            format!(
                "{p}\nfn main() {{ let mut p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\")); print(\"{{p.a}}:{{bump(mut p.b)}}\") }}"
            ),
            vec![],
        ),
        (
            "disjoint NoCopy struct fields move, unchanged",
            format!(
                "{p}\nfn main() {{ let p = Pair(a: Token(name: \"a\" + \"b\"), b: Token(name: \"c\")); print(\"{{p.a}}:{{eat(move p.b)}}\") }}"
            ),
            vec![],
        ),
        (
            "disjoint literal array indexes mutate, unchanged",
            format!(
                "{p}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\"), Token(name: \"c\")]; print(\"{{xs[0]}}:{{bump(mut xs[1])}}\") }}"
            ),
            vec![],
        ),
        (
            "disjoint literal array struct fields mutate, unchanged",
            format!(
                "{p}\nfn main() {{ let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\")), Pair(a: Token(name: \"c\"), b: Token(name: \"d\"))]; print(\"{{ps[0].a}}:{{bump(mut ps[1].a)}}\") }}"
            ),
            vec![],
        ),
        (
            "disjoint 2D mixed literal and dynamic indexes, unchanged",
            format!(
                "{p}\nfn main() {{ let mut grid = [[Pair(a: Token(name: \"a\"), b: Token(name: \"b\")), Pair(a: Token(name: \"c\"), b: Token(name: \"d\"))]]; let i = 0; print(\"{{grid[0][1].a}}:{{bump(mut grid[i][0].a)}}\"); print(\"{{grid[i][0].a}}:{{bump(mut grid[0][1].a)}}\") }}"
            ),
            vec![],
        ),
        (
            "same NoCopy local read twice, unchanged",
            format!(
                "{p}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{tok}}\") }}"
            ),
            vec![],
        ),
        (
            "copyable string mutated in block in later part, unchanged",
            format!(
                "{p}\nfn main() {{ let mut s = \"a\" + \"b\"; print(\"{{s}}:{{ {{ s = \"z\"; 1 }} }}\"); print(s) }}"
            ),
            vec![],
        ),
        (
            "copyable field mutated via parent in later part, unchanged",
            format!(
                "{p}\nfn main() {{ let mut tok = Token(name: \"a\" + \"b\"); print(\"{{tok.name}}:{{bump(mut tok)}}\"); print(tok.name) }}"
            ),
            vec![],
        ),
        (
            "exiting branch with no overlap, unchanged",
            format!(
                "{p}\nfn run(c: bool) -> string {{ let tok = Token(name: \"a\" + \"b\"); let s = \"early\"; \"{{tok}}:{{if c {{ return s }} else {{ 1 }}}}\" }}\nfn main() {{ print(run(false)); print(run(true)) }}"
            ),
            vec![],
        ),
        (
            "diverging middle part before later part and post-if move, unchanged",
            format!(
                "{p}\nfn run(c: bool) -> string {{ let tok = Token(name: \"a\" + \"b\"); let s = \"early\"; if c {{ \"{{tok}}:{{return s}}:{{eat(move tok)}}\" }}; let _ = eat(move tok); \"done\" }}\nfn main() {{ print(run(false)); print(run(true)) }}"
            ),
            vec![],
        ),
    ];
    check_rows("interpolation_non_overlapping_reads", &rows);
}

#[test]
fn interpolation_indexed_field_overlap_should_report_exact_spans() {
    let p = INTERP_PREAMBLE;
    let span_rows = [
        (
            "literal read vs dynamic same-field mut, unchanged",
            format!(
                "{p}\nfn main() {{ let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]; let j = 0; print(\"{{ps[0].a}}:{{bump(mut ps[j].a)}}\") }}"
            ),
            "mut ps[j].a",
            "ps[0].a",
        ),
        (
            "dynamic read vs literal same-field mut, unchanged",
            format!(
                "{p}\nfn main() {{ let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]; let i = 0; print(\"{{ps[i].a}}:{{bump(mut ps[0].a)}}\") }}"
            ),
            "mut ps[0].a",
            "ps[i].a",
        ),
        (
            "2D mixed index same-field conflict, unchanged",
            format!(
                "{p}\nfn main() {{ let mut grid = [[Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]]; let i = 0; print(\"{{grid[0][0].a}}:{{bump(mut grid[i][0].a)}}\") }}"
            ),
            "mut grid[i][0].a",
            "grid[0][0].a",
        ),
    ];
    for (label, src, want_primary, want_secondary) in span_rows {
        let (_, ds) = checked(&src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "row `{label}`: {ds:?}");
        assert_eq!(errs[0].code(), Overlap, "row `{label}`: {ds:?}");
        assert_eq!(
            &src[errs[0].span().range()],
            want_primary,
            "row `{label}` primary span"
        );
        let sec: Vec<&str> = errs[0]
            .secondary()
            .iter()
            .map(|(span, _)| &src[span.range()])
            .collect();
        assert_eq!(sec, vec![want_secondary], "row `{label}` secondary span");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "exhaustive classification over every tir::ExprKind variant with live overlap probes"
)]
fn every_multi_operand_read_expr_kind_should_be_classified_for_held_overlap() {
    const HELD_READ_KINDS: &[&str] = &[
        "Interpolate",
        "Compare",
        "Concat",
        "Equal",
        "Index",
        "Slice",
        "Assert",
        "Call",
        "CallValue",
        "InterfaceCall",
        "DynCall",
        "MutCall",
    ];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum HeldReadClass {
        MultiOperandHeldRead(&'static str),
        MultiOperandPrimitiveRead,
        ControlFlowOrBinding,
        OwnDemandAggregate,
        SingleOrLeaf,
    }

    fn held_read(name: &'static str) -> HeldReadClass {
        assert!(
            HELD_READ_KINDS.contains(&name),
            "classified held-read kind `{name}` should appear in HELD_READ_KINDS"
        );
        HeldReadClass::MultiOperandHeldRead(name)
    }

    fn classify_expr_kind(kind: &tir::ExprKind) -> HeldReadClass {
        use tir::ExprKind;
        match kind {
            ExprKind::Interpolate { .. } => held_read("Interpolate"),
            ExprKind::Compare { .. } => held_read("Compare"),
            ExprKind::Concat { .. } => held_read("Concat"),
            ExprKind::Equal { .. } => held_read("Equal"),
            ExprKind::Index { .. } => held_read("Index"),
            ExprKind::Slice { .. } => held_read("Slice"),
            ExprKind::Assert { .. } => held_read("Assert"),
            ExprKind::Call { .. } => held_read("Call"),
            ExprKind::CallValue { .. } => held_read("CallValue"),
            ExprKind::InterfaceCall { .. } => held_read("InterfaceCall"),
            ExprKind::DynCall { .. } => held_read("DynCall"),
            ExprKind::MutCall { .. } => held_read("MutCall"),
            ExprKind::Math { .. } | ExprKind::Binary { .. } => {
                HeldReadClass::MultiOperandPrimitiveRead
            }
            ExprKind::If { .. }
            | ExprKind::IfSome { .. }
            | ExprKind::Match { .. }
            | ExprKind::Is { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Block(_) => HeldReadClass::ControlFlowOrBinding,
            ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. } => HeldReadClass::OwnDemandAggregate,
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::StructField { .. }
            | ExprKind::Wrap(_)
            | ExprKind::ToAny(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Dbg { .. }
            | ExprKind::Panic(_)
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::Lines(_)
            | ExprKind::File { .. }
            | ExprKind::FromChars(_)
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::Pop { .. } => HeldReadClass::SingleOrLeaf,
        }
    }

    let p = INTERP_PREAMBLE;
    let extra = r#"
fn eat_arr(move xs: [string]) -> i64 { xs.len() }
fn two_move(a: Token, move b: Token) -> i64 { a.name.len() + b.name.len() }
fn two_mut(a: Token, mut b: Token) -> i64 { b.name = "z"; a.name.len() }
interface Reader { fn take_two(self, a: Token, move b: Token) -> i64 }
struct Impl {}
extend Impl: Reader {
    fn take_two(self, a: Token, move b: Token) -> i64 { a.name.len() + b.name.len() }
}
"#;
    let valid_all = format!(
        "{p}\n{extra}\n\
fn use_iface<T: Reader>(r: T, a: Token, move b: Token) -> i64 {{ r.take_two(a, move b) }}\n\
fn main() {{\n\
    let tok = Token(name: \"a\" + \"b\")\n\
    let s = \"a\" + \"b\"\n\
    let xs = [\"a\" + \"b\"]\n\
    let mut mtok = Token(name: \"c\")\n\
    let f: (Token, move Token) -> i64 = two_move\n\
    let r: any Reader = Impl()\n\
    let _ = \"{{tok}}\"\n\
    let _ = s < \"z\"\n\
    let _ = 1.0.min(2.0)\n\
    let _ = s + \"z\"\n\
    let _ = s == \"z\"\n\
    let _ = xs[0]\n\
    let _ = xs[0..1]\n\
    assert(s == \"ab\")\n\
    let _ = two_move(tok, Token(name: \"d\"))\n\
    let _ = f(tok, Token(name: \"e\"))\n\
    let _ = use_iface(Impl(), tok, Token(name: \"f\"))\n\
    let _ = r.take_two(tok, Token(name: \"g\"))\n\
    let _ = two_mut(tok, mut mtok)\n\
}}"
    );
    let (prog, ds) = checked(&valid_all);
    let prog = prog.expect("valid multi-operand program should lower to TIR");
    assert!(errors(&valid_all, &ds).is_empty(), "{ds:?}");
    let mut seen = Vec::new();
    let mut saw_math = false;
    let mut exprs = Vec::new();
    for func in &prog.functions {
        func.body.exprs(&mut exprs);
    }
    for expr in exprs {
        match classify_expr_kind(&expr.kind) {
            HeldReadClass::MultiOperandHeldRead(name) => seen.push(name),
            HeldReadClass::MultiOperandPrimitiveRead => saw_math = true,
            HeldReadClass::ControlFlowOrBinding
            | HeldReadClass::OwnDemandAggregate
            | HeldReadClass::SingleOrLeaf => {}
        }
    }
    assert!(saw_math, "valid probe should lower an ExprKind::Math node");
    // `DynCall` lowers from `InterfaceCall` in monomorphization, so `check` emits
    // `InterfaceCall` for `any Reader` calls.
    for &want in HELD_READ_KINDS {
        if want == "DynCall" {
            continue;
        }
        assert!(
            seen.contains(&want),
            "valid probe should lower an ExprKind::{want} node, saw {seen:?}"
        );
    }

    let probes = [
        (
            "Interpolate",
            format!(
                "{p}\n{extra}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(\"{{tok}}:{{eat(move tok)}}\") }}"
            ),
            vec![Overlap],
        ),
        (
            "Compare",
            format!(
                "{p}\n{extra}\nfn main() {{ let s = \"a\" + \"b\"; print(s < {{ let _ = eat_str(move s); \"z\" }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "Concat",
            format!(
                "{p}\n{extra}\nfn main() {{ let s = \"a\" + \"b\"; print(s + {{ let _ = eat_str(move s); \"z\" }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "Equal",
            format!(
                "{p}\n{extra}\nfn main() {{ let s = \"a\" + \"b\"; print(s == {{ let _ = eat_str(move s); \"z\" }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "Index",
            format!(
                "{p}\n{extra}\nfn main() {{ let mut xs = [Token(name: \"a\" + \"b\")]; print(xs[{{ let _ = take_one(mut xs); 0 }}]) }}"
            ),
            vec![Overlap],
        ),
        (
            "Slice",
            format!(
                "{p}\n{extra}\nfn main() {{ let xs = [\"a\" + \"b\"]; let _ = xs[{{ eat_arr(move xs) }}..1] }}"
            ),
            vec![Overlap],
        ),
        (
            "Assert",
            format!(
                "{p}\n{extra}\nfn main() {{ let s = \"a\" + \"b\"; assert(s == {{ let _ = eat_str(move s); \"z\" }}) }}"
            ),
            vec![Overlap],
        ),
        (
            "Call",
            format!(
                "{p}\n{extra}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(two_move(tok, move tok)) }}"
            ),
            vec![Overlap],
        ),
        (
            "CallValue",
            format!(
                "{p}\n{extra}\nfn main() {{ let f: (Token, move Token) -> i64 = two_move; let tok = Token(name: \"a\" + \"b\"); print(f(tok, move tok)) }}"
            ),
            vec![Overlap],
        ),
        (
            "InterfaceCall",
            format!(
                "{p}\n{extra}\nfn use_iface<T: Reader>(r: T, move tok: Token) -> i64 {{ r.take_two(tok, move tok) }}\nfn main() {{ let tok = Token(name: \"a\" + \"b\"); print(use_iface(Impl(), move tok)) }}"
            ),
            vec![Overlap],
        ),
        (
            "DynCall",
            format!(
                "{p}\n{extra}\nfn main() {{ let r: any Reader = Impl(); let tok = Token(name: \"a\" + \"b\"); print(r.take_two(tok, move tok)) }}"
            ),
            vec![Overlap],
        ),
        (
            "MutCall",
            format!(
                "{p}\n{extra}\nfn main() {{ let mut tok = Token(name: \"a\" + \"b\"); print(two_mut(tok, mut tok)) }}"
            ),
            vec![Overlap],
        ),
    ];
    let probe_labels: Vec<&str> = probes.iter().map(|(label, _, _)| *label).collect();
    assert_eq!(
        probe_labels, HELD_READ_KINDS,
        "every HELD_READ_KINDS entry should have a matching probe row"
    );
    check_rows("multi_operand_read_expr_kind_overlap", &probes);
}

#[test]
fn interpolation_held_read_should_scale_linearly() {
    // Base 16 grows 16x to 256 parts, more than 10x the two-part overlap minimum.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Token: NoCopy { name: string }\n\
             extend Token: Display { fn to_string(self) -> string { self.name } }\n\
             fn main() {\n",
        );
        for i in 0..n {
            let _ = writeln!(s, "let t{i} = Token(name: \"a\" + \"b\")");
        }
        s.push_str("print(\"");
        for i in 0..n {
            let _ = write!(s, "{{t{i}}}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });

    // Base 16 grows 16x to 256 repeated copyable reads followed by 256 copyable mutations.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Keep: NoCopy {}\n\
             fn bump_str(mut x: string) -> i64 { x = \"z\"; 1 }\n\
             fn main() {\n\
             let _keep = Keep()\n\
             let mut v = \"a\" + \"b\"\n\
             print(\"",
        );
        for _ in 0..n {
            s.push_str("{v}");
        }
        for _ in 0..n {
            s.push_str("{bump_str(mut v)}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });

    // Base 16 grows 16x to 256 literal-index reads followed by 256 dynamic-index mutations.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Token: NoCopy { name: string }\n\
             extend Token: Display { fn to_string(self) -> string { self.name } }\n\
             struct Pair: NoCopy { a: Token; b: Token }\n\
             fn bump(mut t: Token) -> i64 { t.name = \"z\"; 1 }\n\
             fn main() {\n\
             let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]\n\
             let j = 0\n\
             print(\"",
        );
        for k in 0..n {
            let _ = write!(s, "{{ps[{k}].a}}");
        }
        for _ in 0..n {
            s.push_str("{bump(mut ps[j].b)}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });

    // Base 16 grows 16x to 256 distinct dynamic-index reads on one array.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Keep: NoCopy {}\n\
             fn main() {\n\
             let _keep = Keep()\n\
             let xs = [\"a\" + \"b\"]\n",
        );
        for k in 0..n {
            let _ = writeln!(s, "let i{k} = 0");
        }
        s.push_str("print(\"");
        for k in 0..n {
            let _ = write!(s, "{{xs[i{k}]}}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });

    // Base 16 grows 16x to 256 dynamic-index field reads and 256 disjoint mutations.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Token: NoCopy { name: string }\n\
             extend Token: Display { fn to_string(self) -> string { self.name } }\n\
             struct Pair: NoCopy { a: Token; b: Token }\n\
             fn bump(mut t: Token) -> i64 { t.name = \"z\"; 1 }\n\
             fn main() {\n\
             let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]\n",
        );
        for k in 0..n {
            let _ = writeln!(s, "let i{k} = 0");
        }
        s.push_str("print(\"");
        for k in 0..n {
            let _ = write!(s, "{{ps[i{k}].a}}");
        }
        for k in 0..n {
            let _ = write!(s, "{{bump(mut ps[i{k}].b)}}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });
}

#[test]
fn interpolation_overlapping_dynamic_mutation_should_scale_linearly() {
    // Base 16 grows 16x to 256 literal `.b` reads, one `.a` read, and 256 dynamic `.a` mutations.
    assert_near_linear_at(16, |n| {
        let mut s = String::from(
            "struct Token: NoCopy { name: string }\n\
             extend Token: Display { fn to_string(self) -> string { self.name } }\n\
             struct Pair: NoCopy { a: Token; b: Token }\n\
             fn bump(mut t: Token) -> i64 { t.name = \"z\"; 1 }\n\
             fn main() {\n\
             let mut ps = [Pair(a: Token(name: \"a\"), b: Token(name: \"b\"))]\n\
             let j = 0\n\
             print(\"",
        );
        for k in 0..n {
            let _ = write!(s, "{{ps[{k}].b}}");
        }
        let _ = write!(s, "{{ps[{n}].a}}");
        for _ in 0..n {
            s.push_str("{bump(mut ps[j].a)}");
        }
        s.push_str("\")\n}");
        measure_steps(&s)
    });
}
