use super::*;
use crate::mir::tests::{assert_near_linear_at, assert_near_linear_for_at};

fn check_with_prelude(src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    with_prelude();
    checked(src)
}

#[test]
fn mut_param_fixed_by_expected_type_should_not_emit_w0002() {
    // GIVEN a closure whose `mut` parameter mode comes from its expected function type
    // WHEN unused-name warnings are judged and the closure does not reassign the parameter
    // THEN no W0002 warning is emitted for the parameter
    judge_unused();
    let src = "\
fn main() {
    let f: (mut i64) -> i64 = (mut x) => x
    let mut n = 1
    let _ = f(mut n)
    print(n)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");
    let w0002: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::NeverReassigned)
        .collect();
    assert!(w0002.is_empty(), "{w0002:?}");
}

#[test]
fn move_only_capture_should_reject_open_local_after_write_back() {
    // GIVEN a move-only struct `File`, a direct binding `f`, and an open array `let mut v = []`
    // that becomes `[File]` after a closure captures `v`
    // WHEN checked
    // THEN both closures report E0187 (MoveOnlyNeedsCopy)
    let src = "\
struct File: NoCopy {
    fd: i64
}

fn main() {
    let f = File(fd: 1)
    let g = () => f.fd
    let _ = g
    let mut v = []
    let h = () => v.len()
    v.push(File(fd: 2))
    let _ = h
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(
        found,
        [
            (Code::MoveOnlyNeedsCopy, (7, 19)),
            (Code::MoveOnlyNeedsCopy, (10, 19)),
        ],
        "{ds:?}"
    );
}

#[test]
fn mutating_or_moving_capture_should_report_diagnostic_for_every_place() {
    // GIVEN outer mutable locals of scalar, string, array, and struct types
    // WHEN a closure body mutates a capture across each of the seven write forms or moves it
    // THEN each write reports E0202 (AssignToCapture) and `move` reports E0185 (CannotMove)
    let cases = [
        ("total = 1", Code::AssignToCapture, (16, 21)),
        ("total += 1", Code::AssignToCapture, (16, 21)),
        ("p.x = 2", Code::AssignToCapture, (16, 21)),
        ("xs[0] = 2", Code::AssignToCapture, (16, 21)),
        ("xs.push(2)", Code::AssignToCapture, (16, 21)),
        ("p.move_by(1, 1)", Code::AssignToCapture, (16, 21)),
        ("bump(mut total)", Code::AssignToCapture, (16, 30)),
        ("take(move s)", Code::CannotMove, (16, 26)),
    ];
    for (write, want_code, want_at) in cases {
        let src = format!(
            "\
struct Point {{
    x: i64
    y: i64
    fn move_by(mut self, dx: i64, dy: i64) {{
        self.x += dx
        self.y += dy
    }}
}}
fn bump(mut n: i64) {{ n += 1 }}
fn take(move s: string) {{ let _ = s }}
fn main() {{
    let mut total = 0
    let mut s = \"hi\"
    let mut xs = [1]
    let mut p = Point(x: 1, y: 2)
    let c = () => {{ {write} }}
    let _ = c
}}
"
        );
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "case `{write}` should fail");
        let found: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), at(&src, d.span())))
            .collect();
        assert_eq!(found, [(want_code, want_at)], "case `{write}`: {ds:?}");
    }
}

#[test]
fn assign_to_capture_should_suppress_never_reassigned_on_outer_mut_bindings() {
    // GIVEN outer `let mut`, `mut` parameter, and `mut self` bindings mutated inside closures
    // WHEN checked across direct, read-then-write, and nested closure writes
    // THEN each reports E0202 and emits no W0002 on the touched binding
    let cases = [
        (
            "let mut local",
            "fn main() {\n    let mut total = 0\n    let bump = () => total = 1\n    let _ = bump\n    print(total)\n}\n",
        ),
        (
            "read then write local",
            "fn main() {\n    let mut total = 0\n    let bump = () => {\n        print(total)\n        total = 1\n    }\n    let _ = bump\n    print(total)\n}\n",
        ),
        (
            "nested closure write",
            "fn main() {\n    let mut total = 0\n    let outer = () => {\n        let inner = () => total = 1\n        let _ = inner\n    }\n    let _ = outer\n    print(total)\n}\n",
        ),
        (
            "mut parameter",
            "fn f(mut total: i64) {\n    let bump = () => total = 1\n    let _ = bump\n    print(total)\n}\nfn main() {\n    let mut x = 0\n    f(mut x)\n    print(x)\n}\n",
        ),
        (
            "mut self",
            "struct Point {\n    x: i64\n    fn reset(mut self) {\n        let c = () => self.x = 0\n        let _ = c\n    }\n}\nfn main() {\n    let mut p = Point(x: 1)\n    p.reset()\n    print(p.x)\n}\n",
        ),
        (
            "nested closure mut self",
            "struct Point {\n    x: i64\n    fn reset(mut self) {\n        let outer = () => {\n            let inner = () => self.x = 0\n            let _ = inner\n        }\n        let _ = outer\n    }\n}\nfn main() {\n    let mut p = Point(x: 1)\n    p.reset()\n    print(p.x)\n}\n",
        ),
    ];
    for (row, src) in cases {
        let ds = crate::front_end::front_end(src).1;
        assert!(
            ds.iter().any(|d| d.code() == Code::AssignToCapture),
            "row `{row}`: expected E0202 in {ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::NeverReassigned),
            "row `{row}`: unexpected W0002 in {ds:?}"
        );
    }
}

#[test]
fn closure_param_mode_mismatches_should_report_e0201_for_all_six_pairs() {
    // GIVEN an expected function type and a closure with a different parameter mode
    // WHEN checked across all six `(expected, actual)` pairs of plain, `mut`, and `move`
    // THEN each reports E0205 (ClosureParamMode) at the parameter
    let cases = [
        ("(i64) -> i64", "(mut x) => x"),
        ("(i64) -> i64", "(move x) => x"),
        ("(mut i64) -> i64", "x => x"),
        ("(mut i64) -> i64", "(move x) => x"),
        ("(move i64) -> i64", "x => x"),
        ("(move i64) -> i64", "(mut x) => x"),
    ];
    for (ty, closure) in cases {
        let src = format!(
            "\
fn main() {{
    let f: {ty} = {closure}
    let _ = f
}}
"
        );
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "case `{ty}` = `{closure}` should fail");
        let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
        assert_eq!(
            codes,
            [Code::ClosureParamMode],
            "case `{ty}` = `{closure}`: {ds:?}"
        );
    }
}

#[test]
fn closure_param_errors_empty_captures_and_jumps_should_report_diagnostics() {
    // GIVEN programs triggering closure count mismatch, open param uses, unconstrained param,
    // empty/partial captures, and `break`/`continue` crossing a closure boundary
    // WHEN checked
    // THEN each reports the required code at the expected span
    let count_src = "\
fn main() {
    let f: (i64, i64) -> i64 = x => x
    let _ = f
}
";
    let (_, ds) = checked(count_src);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::ClosureParamCount],
        "{ds:?}"
    );

    let open_cases = [
        "let f = x => x",
        "let f = (a, b) => a < b",
        "let f = (a, b) => a <= b",
        "let f = (a, b) => a > b",
        "let f = (a, b) => a >= b",
        "let f = (a, b) => a == b",
        "let f = x => x.foo",
        "let f = x => x[0]",
        "let f = x => x(1)",
        "let f = x => { let y: any Display = [x]; let _ = y }",
    ];
    for body in open_cases {
        let src = format!("fn main() {{\n    {body}\n    let _ = f\n}}\n");
        let (program, ds) = check_with_prelude(&src);
        assert!(program.is_none(), "case `{body}` should fail");
        assert!(
            ds.iter().any(|d| d.code() == Code::ClosureParamType),
            "case `{body}` should report E0203: {ds:?}"
        );
        assert!(
            ds.iter()
                .filter(|d| d.code() == Code::ClosureParamType)
                .all(|d| d.fixes().is_empty()),
            "case `{body}` E0203 should have no fix: {ds:?}"
        );
    }

    let empty_cap = "\
fn take(move s: string) { let _ = s }
fn main() {
    let s = \"hi\"
    take(move s)
    let c = () => s.len()
    let _ = c
}
";
    let (_, ds) = checked(empty_cap);
    assert_eq!(
        ds.iter()
            .map(|d| (d.code(), at(empty_cap, d.span())))
            .collect::<Vec<_>>(),
        [(Code::UseAfterMove, (5, 19))],
        "{ds:?}"
    );

    let partial_cap = "\
struct Pair {
    name: string
    x: i64
}
fn take(move s: string) { let _ = s }
fn main() {
    let mut p = Pair(name: \"a\", x: 1)
    take(move p.name)
    let c = () => p.x
    let _ = c
}
";
    let (_, ds) = checked(partial_cap);
    assert_eq!(
        ds.iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| (d.code(), at(partial_cap, d.span())))
            .collect::<Vec<_>>(),
        [(Code::UseAfterMove, (9, 19))],
        "{ds:?}"
    );

    let jump_src = "\
fn main() {
    for _ in 0..3 {
        let f = () => break
        let _ = f
    }
}
";
    let (_, ds) = check_with_prelude(jump_src);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::JumpOutsideLoop],
        "{ds:?}"
    );
    assert!(!ds[0].notes().is_empty(), "{:?}", ds[0]);
}

#[test]
fn closure_body_exits_never_and_closure_only_joins_should_follow_rules() {
    // GIVEN closures with return-only blocks, never-only bodies, early returns emptying a `mut`
    // param, unguided closure-only joins, and expected-type guided closure joins
    // WHEN checked
    // THEN each matches its required diagnostic or clean result
    let ret_only = "\
fn main() {
    let f = (x: i64) => { return x + 1 }
    print(f(2))
}
";
    let (program, ds) = check_with_prelude(ret_only);
    assert!(program.is_some(), "{ds:?}");

    let never_only = "\
fn main() {
    let f = () => panic(\"no\")
    let _ = f
}
";
    let (_, ds) = check_with_prelude(never_only);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::NoValue],
        "{ds:?}"
    );

    let early_ret = "\
struct File: NoCopy {
    fd: i64
}
fn close(move f: File) { let _ = f }
fn main() {
    let f: (mut File) -> unit = (mut c) => {
        close(move c)
        return
    }
    let _ = f
}
";
    let (_, ds) = check_with_prelude(early_ret);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::MutParamEmptyAtExit],
        "{ds:?}"
    );

    let unguided = "\
fn main() {
    let fs = [() => None, () => 1]
    let _ = fs
}
";
    let (_, ds) = check_with_prelude(unguided);
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");

    let guided = "\
fn main() {
    let fs: [() -> i64?] = [() => None, () => 1]
    let _ = fs
}
";
    let (program, ds) = check_with_prelude(guided);
    assert!(program.is_some(), "{ds:?}");
}

#[test]
fn closure_inference_should_settle_from_later_calls_and_join_returns() {
    // GIVEN an unannotated closure called with `i64`, another called with conflicting types,
    // and one joining `None` and `1` across `return` and tail
    // WHEN checked
    // THEN valid inference succeeds and conflicting calls report E0032
    let ok = "\
fn main() {
    let f = x => x + 1
    print(f(2))
    let g = (c: bool) => {
        if c {
            return None
        }
        1
    }
    let _ = g(true)
    let _ = g(false)
}
";
    let (program, ds) = check_with_prelude(ok);
    assert!(program.is_some(), "{ds:?}");

    let eq_ok = "\
fn main() {
    let f = x => x == 1
    let _ = f(2)
}
";
    let (program, ds) = check_with_prelude(eq_ok);
    assert!(program.is_some(), "{ds:?}");

    let str_ok = "\
fn main() {
    let f = x => x + \"!\"
    print(f(\"hi\"))
}
";
    let (program, ds) = check_with_prelude(str_ok);
    assert!(program.is_some(), "{ds:?}");

    let join_guided = "\
fn add(a: i64, b: i64) -> i64 { a + b }
fn main() {
    let fs1 = [add, (a, b) => a * b]
    let fs2 = [(a, b) => a * b, add]
    let _ = fs1
    let _ = fs2
}
";
    let (program, ds) = check_with_prelude(join_guided);
    assert!(program.is_some(), "{ds:?}");

    let conflict = "\
fn main() {
    let f = x => x + 1
    let _ = f(1)
    let _ = f(\"hi\")
}
";
    let (_, ds) = check_with_prelude(conflict);
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn mismatch_for_named_function_should_suggest_wrap_in_closure() {
    // GIVEN a named function `f` whose return converts to `(i64) -> i64?`
    // WHEN passed where the expected function type needs wrapping
    // THEN Mismatch includes help suggesting wrapping it in a closure
    let src = "\
fn f(x: i64) -> i64 {
    x + 1
}
fn main() {
    let g: (i64) -> i64? = f
    let _ = g
}
";
    let (_, ds) = checked(src);
    assert_eq!(
        ds.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        [Code::Mismatch],
        "{ds:?}"
    );
    assert!(ds[0].help().is_some(), "{:?}", ds[0]);
}

#[test]
fn nested_closure_generic_calls_should_check_linearly() {
    // GIVEN nested generic calls each wrapping a closure body
    // WHEN checked
    // THEN each closure body is checked once so expression checks grow linearly with depth
    assert_near_linear_at(2, |n| {
        let mut expr = "x + 1".to_string();
        for _ in 0..n {
            expr = format!("apply(x => {expr}, 1)");
        }
        let src = format!(
            "\
fn apply<T, U>(f: (T) -> U, x: T) -> U {{
    f(x)
}}
fn main() {{
    let _ = {expr}
}}
"
        );
        EXPR_CHECKS.set(0);
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "{ds:?}");
        EXPR_CHECKS.get()
    });
}

#[test]
fn nested_grandparent_and_self_captures_should_have_valid_locals_and_distinct_names() {
    // GIVEN nested closures capturing a grandparent local, outer `self`, and a param at slot 0
    // WHEN checked
    // THEN all lifted closures have distinct names and valid non-placeholder env/capture locals
    let src = "\
struct File: NoCopy {
    fd: i64
}
struct Box2 {
    x: i64
    n: i64
    fn get_nested(self) -> () -> () -> i64 {
        () => () => self.n
    }
    fn add_nested(self) -> (i64) -> () -> i64 {
        (a: i64) => () => self.x + a
    }
}
fn main() {
    let x = 1
    let outer = () => {
        let inner = () => x
        let _ = inner
        x
    }
    let _ = outer
    let b = Box2(x: 2, n: 3)
    let _ = b.get_nested()
    let _ = b.add_nested()
}
";
    let (program, ds) = check_with_prelude(src);
    let program = program.unwrap_or_else(|| panic!("should check cleanly: {ds:?}"));
    let closure_funcs: Vec<_> = program
        .functions
        .iter()
        .filter(|f| f.name.contains(".closure."))
        .collect();
    assert_eq!(closure_funcs.len(), 6, "{closure_funcs:?}");
    let mut names: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for f in &closure_funcs {
        assert!(
            names.insert(f.name.as_str()),
            "duplicate closure name {}",
            f.name
        );
        for slot in &f.env {
            assert!(
                slot.local.0 < f.locals.len(),
                "invalid env local {} in {} (len {})",
                slot.local.0,
                f.name,
                f.locals.len()
            );
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        for e in exprs {
            if let tir::ExprKind::Closure { captures, .. } = &e.kind {
                for cap in captures {
                    assert!(
                        cap.local.0 < f.locals.len(),
                        "invalid capture local {} in {} (len {})",
                        cap.local.0,
                        f.name,
                        f.locals.len()
                    );
                }
            }
        }
    }
}

#[test]
fn closures_inside_generic_declarations_should_pass_mono() {
    // GIVEN closures inside a generic function, generic struct method, and associated-type function
    // WHEN checked and monomorphized
    // THEN `mono::run` succeeds without panicking and produces concrete closure functions
    let src = "\
interface Source {
    type Item
    fn item(self) -> Item
}
struct IntSrc: Source {
    type Item = i64
    fn item(self) -> i64 { 7 }
}
struct Wrap<T> {
    val: T
    fn getter(self) -> () -> T {
        () => self.val
    }
}
fn make<T>(x: T) -> () -> T {
    () => x
}
fn make_nested<T>(x: T) -> () -> () -> T {
    () => () => x
}
fn wrap_src<S: Source>(s: S) -> () -> S.Item {
    () => s.item()
}
fn main() {
    let f1 = make(1)
    let f2 = make(\"hi\")
    let n1 = make_nested(1)
    let n2 = make_nested(\"hi\")
    let w = Wrap(val: 42)
    let g = w.getter()
    let s = IntSrc()
    let h = wrap_src(s)
    let _ = f1
    let _ = f2
    let _ = n1
    let _ = n2
    let _ = g
    let _ = h
}
";
    let (program, ds) = check_with_prelude(src);
    let program = program.unwrap_or_else(|| panic!("should check cleanly: {ds:?}"));
    for f in &program.functions {
        assert!(!f.ret.holds_infer(), "open ret in {}: {:?}", f.name, f.ret);
        for l in &f.locals {
            assert!(
                !l.ty.holds_infer(),
                "open local {:?} in {}: {:?}",
                l.name,
                f.name,
                l.ty
            );
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        for e in exprs {
            assert!(
                !e.ty.holds_infer(),
                "open expr in {}: {:?} ({:?})",
                f.name,
                e.kind,
                e.ty
            );
        }
    }
    let mono = crate::mono::instantiate(program).expect("mono should succeed");
    let mut env_count = 0usize;
    for f in &mono.functions {
        for slot in &f.env {
            env_count += 1;
            assert!(
                !slot.ty.has_param(),
                "unsubstituted env slot in {}: {:?}",
                f.name,
                slot.ty
            );
            assert_eq!(
                slot.ty, f.locals[slot.local.0].ty,
                "env slot type mismatch in {}",
                f.name
            );
        }
    }
    assert!(env_count > 0, "expected monomorphized closure env slots");
    drop(mono.to_string());
}

#[test]
fn closures_should_settle_held_assoc_calls_and_rewrite_deferred_ops() {
    // GIVEN a closure with a held associated-type call and a closure with deferred string `+`
    // WHEN checked
    // THEN both settle cleanly and the lifted closure TIR contains `ExprKind::Concat`
    let src = "\
interface Seq {
    type Item
    fn first(self) -> Item
}
struct IntSeq: Seq {
    type Item = i64
    fn first(self) -> i64 { 1 }
}
fn take_item<S: Seq>(s: S, x: S.Item) -> S.Item {
    let _ = s
    x
}
fn main() {
    let f = s => take_item(s, 1)
    let _ = f(IntSeq())
    let cat = (a, b) => a + b
    let _ = cat(\"hi\", \"!\")
}
";
    let (program, ds) = check_with_prelude(src);
    let program = program.unwrap_or_else(|| panic!("should check cleanly: {ds:?}"));
    let has_concat = program.functions.iter().any(|f| {
        if !f.name.contains(".closure.") {
            return false;
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        exprs
            .iter()
            .any(|e| matches!(e.kind, tir::ExprKind::Concat { .. }))
    });
    assert!(
        has_concat,
        "expected lifted closure to rewrite `+` to Concat"
    );
}

#[test]
fn generic_call_with_open_return_var_should_guide_late_closure_param() {
    // GIVEN `map_one<T, U>(x: T, f: (T) -> U) -> U` called with a `Point` and `p => p.x`
    // WHEN checked
    // THEN `p` receives type `Point` from `x` in a single pass and field access succeeds
    let src = "\
struct Point {
    x: i64
    y: i64
}
fn map_one<T, U>(x: T, f: (T) -> U) -> U {
    f(x)
}
fn main() {
    let r = map_one(Point(x: 1, y: 2), p => p.x)
    print(r)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");

    assert_near_linear_at(2, |n| {
        let mut expr = "p.x".to_string();
        for _ in 0..n {
            expr = format!("map_one(Point(x: 1, y: 2), p => {{ let _ = {expr}; p }})");
        }
        let src = format!(
            "\
struct Point {{
    x: i64
    y: i64
}}
fn map_one<T, U>(x: T, f: (T) -> U) -> U {{
    f(x)
}}
fn main() {{
    let _ = {expr}
}}
"
        );
        EXPR_CHECKS.set(0);
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "{ds:?}");
        EXPR_CHECKS.get()
    });
}

#[test]
fn expected_non_unit_closure_return_should_reject_unit_bodies() {
    // GIVEN closures whose expected return type is `i64` and whose bodies evaluate to `unit`
    // WHEN checked
    // THEN each reports an error (E0043 or E0032) instead of accepting `unit`
    let cases = [
        "fn noop() {}\nfn main() {\n    let f: () -> i64 = () => noop()\n    let _ = f\n}\n",
        "fn main() {\n    let f: () -> i64 = () => { let x = 1; let _ = x }\n    let _ = f\n}\n",
        "fn main() {\n    let f: (mut i64) -> i64 = (mut x) => x += 1\n    let _ = f\n}\n",
    ];
    for src in cases {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "case should fail: {src}");
        assert!(
            ds.iter().any(|d| matches!(
                d.code(),
                Code::NoValue | Code::BodyHasNoValue | Code::Mismatch
            )),
            "case `{src}`: {ds:?}"
        );
    }
}

#[test]
fn unannotated_closure_returns_should_join_through_join_and_wrap_in_tir() {
    // GIVEN unannotated closures joining `None` + `1`, `1` + `None`, `any Shape` + `Circle()`,
    // and a failed `return nope`
    // WHEN checked
    // THEN valid joins wrap/convert every branch in TIR and failed `return` omits spurious E0043
    let wrap_tail = "\
fn main() {
    let f = (c: bool) => {
        if c {
            return None
        }
        1
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(wrap_tail);
    let program = program.unwrap_or_else(|| panic!("wrap_tail should pass: {ds:?}"));
    let tail_wrapped = program.functions.iter().any(|f| {
        if !f.name.contains(".closure.") {
            return false;
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        exprs
            .iter()
            .any(|e| matches!(e.kind, tir::ExprKind::Wrap(_)))
    });
    assert!(tail_wrapped, "expected `1` tail to be wrapped in TIR");

    let wrap_ret = "\
fn main() {
    let f = (c: bool) => {
        if c {
            return 1
        }
        None
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(wrap_ret);
    let program = program.unwrap_or_else(|| panic!("wrap_ret should pass: {ds:?}"));
    let ret_wrapped = program.functions.iter().any(|f| {
        if !f.name.contains(".closure.") {
            return false;
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        exprs.iter().any(|e| {
            matches!(
                &e.kind,
                tir::ExprKind::Return(Some(inner)) if matches!(inner.kind, tir::ExprKind::Wrap(_))
            )
        })
    });
    assert!(ret_wrapped, "expected `return 1` to be wrapped in TIR");

    let any_join = "\
interface Shape {
    fn area(self) -> i64
}
struct Circle: Shape {
    r: i64
    fn area(self) -> i64 { self.r }
}
fn main() {
    let s: any Shape = Circle(r: 1)
    let f = (c: bool) => {
        if c {
            return s
        }
        Circle(r: 2)
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(any_join);
    assert!(program.is_some(), "{ds:?}");

    let failed_ret = "\
fn main() {
    let f = () => {
        return nope
    }
    let _ = f
}
";
    let (program, ds) = checked(failed_ret);
    assert!(program.is_none());
    let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert!(!codes.contains(&Code::NoValue), "{ds:?}");
    assert!(codes.contains(&Code::BindingNotFound), "{ds:?}");
}

#[test]
fn capturing_no_copy_type_param_should_report_e0187() {
    // GIVEN a generic function `<T: NoCopy>` whose closure captures `x: T`
    // WHEN checked
    // THEN it reports E0187 (MoveOnlyNeedsCopy)
    let src = "\
fn bad<T: NoCopy>(x: T) {
    let c = () => { let _ = x }
    let _ = c
}
fn main() {}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    assert!(
        ds.iter().any(|d| d.code() == Code::MoveOnlyNeedsCopy),
        "{ds:?}"
    );
}

#[test]
fn mutating_captured_self_parts_should_report_e0198_and_free_move_self_should_report_e0074() {
    // GIVEN a `mut self` method whose closures mutate parts of captured `self`, and a free
    // function closure calling `take(move self)`
    // WHEN checked
    // THEN every `self` mutation reports E0202 and free-function `move self` reports E0074
    let cases = [
        "self.x = 2",
        "self.xs.push(1)",
        "bump(mut self.x)",
        "self.inner?.y = 2",
    ];
    for write in cases {
        let src = format!(
            "\
struct Inner {{
    y: i64
}}
struct Holder {{
    x: i64
    xs: [i64]
    inner: Inner?
    fn demo(mut self) {{
        let c = () => {{ {write} }}
        let _ = c
    }}
}}
fn bump(mut n: i64) {{ n += 1 }}
fn main() {{}}
"
        );
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "case `{write}` should fail");
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(errors, [Code::AssignToCapture], "case `{write}`: {ds:?}");
    }

    let free_move_self = "\
fn take(move x: i64) { let _ = x }
fn main() {
    let c = () => take(move self)
    let _ = c
}
";
    let (program, ds) = checked(free_move_self);
    assert!(program.is_none());
    assert!(
        ds.iter().any(|d| d.code() == Code::SelfOutsideMethod),
        "{ds:?}"
    );
    assert!(!ds.iter().any(|d| d.code() == Code::CannotMove), "{ds:?}");
}

#[test]
fn unit_closure_return_should_not_blame_enclosing_fn_and_continue_outer_should_be_unknown() {
    // GIVEN `return 1` inside a `() -> unit` closure inside `helper`, and `continue outer` inside
    // a loop inside a closure inside labeled loop `outer`
    // WHEN checked
    // THEN `return 1` reports E0037 with no edit targeting `helper` and no E0043, and
    // `continue outer` reports unknown label (not E0038)
    let unit_ret_cases = [
        "\
fn helper() {
    let f: () -> unit = () => {
        return 1
    }
    let _ = f
}
fn main() {}
",
        "\
fn helper() {
    let f: () -> unit = () => return 1
    let _ = f
}
fn main() {}
",
    ];
    for unit_ret in unit_ret_cases {
        let (program, ds) = checked(unit_ret);
        assert!(program.is_none());
        assert!(
            ds.iter().any(|d| d.code() == Code::UnexpectedReturnValue),
            "{ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::BodyHasNoValue),
            "{ds:?}"
        );
        assert!(!ds.iter().any(|d| d.code() == Code::NoValue), "{ds:?}");
        assert!(
            ds.iter()
                .filter(|d| d.code() == Code::UnexpectedReturnValue)
                .all(|d| d.fixes().is_empty()),
            "{ds:?}"
        );
    }

    let cont_outer = "\
fn main() {
    outer: for _ in 0..3 {
        let f = () => {
            loop {
                continue outer
            }
        }
        let _ = f
    }
}
";
    let (program, ds) = check_with_prelude(cont_outer);
    assert!(program.is_none());
    assert!(
        !ds.iter().any(|d| d.code() == Code::JumpOutsideLoop),
        "{ds:?}"
    );
    assert!(ds.iter().any(|d| d.code() == Code::MissingLabel), "{ds:?}");
}

#[test]
fn mismatch_wrap_in_closure_help_should_guard_modes_move_only_names_and_any_return() {
    // GIVEN named-function mismatches involving `mut i64?`, plain `File?`, function named `x`,
    // and return conversion to `any Shape`
    // WHEN checked
    // THEN only valid wraps offer help, and `fn x` does not pick `x` as the parameter name
    let mut_opt = "\
fn f(mut x: i64?) { let _ = x }
fn main() {
    let g: (mut i64) -> unit = f
    let _ = g
}
";
    let (_, ds) = checked(mut_opt);
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
    assert!(
        ds.iter()
            .filter(|d| d.code() == Code::Mismatch)
            .all(|d| d.help().is_none()),
        "{ds:?}"
    );

    let file_opt = "\
struct File: NoCopy { fd: i64 }
fn f(x: File?) { let _ = x }
fn main() {
    let g: (File) -> unit = f
    let _ = g
}
";
    let (_, ds) = check_with_prelude(file_opt);
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
    assert!(
        ds.iter()
            .filter(|d| d.code() == Code::Mismatch)
            .all(|d| d.help().is_none()),
        "{ds:?}"
    );

    let named_x = "\
fn x(v: i64) -> i64 { v }
fn main() {
    let g: (i64) -> i64? = x
    let _ = g
}
";
    let (_, ds) = checked(named_x);
    assert!(
        ds.iter()
            .any(|d| d.code() == Code::Mismatch && d.help().is_some()),
        "{ds:?}"
    );

    let any_ret = "\
interface Shape { fn area(self) -> i64 }
struct Circle: Shape {
    r: i64
    fn area(self) -> i64 { self.r }
}
fn make() -> Circle { Circle(r: 1) }
fn main() {
    let g: () -> any Shape = make
    let _ = g
}
";
    let (_, ds) = check_with_prelude(any_ret);
    assert!(
        ds.iter()
            .any(|d| d.code() == Code::Mismatch && d.help().is_some()),
        "{ds:?}"
    );
}

#[test]
fn duplicate_closure_params_should_emit_one_error_and_copy_of_capture_should_skip_w0016() {
    // GIVEN a closure with repeated parameter name `(a, a)` and a closure mutating a local copy
    // of a captured `let mut` variable
    // WHEN checked
    // THEN `(a, a)` emits exactly one E0034 and mutating the local copy emits no W0016
    let dup = "\
fn main() {
    let f = (a: i64, a: i64) => a
    let _ = f
}
";
    let (_, ds) = checked(dup);
    let dups: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::AlreadyDeclared)
        .collect();
    assert_eq!(dups.len(), 1, "{ds:?}");

    judge_unused();
    let copy_cap = "\
fn main() {
    let mut x = 1
    let c = () => {
        let mut y = x
        y = 2
        y
    }
    x = 3
    let _ = c
    print(x)
}
";
    let (program, ds) = check_with_prelude(copy_cap);
    assert!(program.is_some(), "{ds:?}");
    let w0016: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::WriteToCopy)
        .collect();
    assert!(w0016.is_empty(), "{w0016:?}");
}

#[test]
fn expected_closure_return_should_reject_mismatched_optional_any_and_open_tails() {
    // GIVEN closures whose body mismatches an expected optional, `any`, or concrete return type
    // WHEN checked
    // THEN each reports E0032 (Mismatch) and poisons open variables without cascading E0050
    let cases = [
        "\
fn main() {
    let f: () -> i64? = () => \"hi\"
    let _ = f
}
",
        "\
struct A { n: i64 }
struct B { n: i64 }
fn main() {
    let f: () -> A? = () => B(n: 1)
    let _ = f
}
",
        "\
interface Shape { fn area(self) -> i64 }
struct Circle: Shape {
    r: i64
    fn area(self) -> i64 { self.r }
}
fn main() {
    let opt: Circle? = Circle(r: 1)
    let f: () -> any Shape = () => opt
    let _ = f
}
",
        "\
fn main() {
    let f: () -> string = () => {
        let x = 1
        x
    }
    let _ = f
}
",
        "\
fn main() {
    let f: () -> i64 = () => {
        let mut v = []
        v.push(1)
        v
    }
    let _ = f
}
",
        "\
fn main() {
    let f: () -> i64 = () => {
        let x = Some(1)
        x
    }
    let _ = f
}
",
        "\
fn main() {
    let mut x = None
    let f: () -> string = () => x
    x = Some(1)
    let _ = f
}
",
    ];
    for src in cases {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "case should report E0032:\n{src}\n{ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::CannotInfer),
            "case should not emit cascading E0050:\n{src}\n{ds:?}"
        );
    }
}

#[test]
fn optional_unit_closure_should_reject_valueless_bodies_and_accept_unit_value_tails() {
    // GIVEN `() -> unit?` and `(bool) -> unit?` closures with valueless or value-bearing bodies
    // WHEN checked
    // THEN valueless bodies fail like `fn -> unit?` and value-bearing `unit` tails succeed
    let rejected = [
        (
            "fn main() {\n    let f: () -> unit? = () => {}\n    let _ = f\n}\n",
            Code::BodyHasNoValue,
        ),
        (
            "fn main() {\n    let f: () -> unit? = () => { let x = 1; let _ = x }\n    let _ = f\n}\n",
            Code::BodyHasNoValue,
        ),
        (
            "fn main() {\n    let f: (bool) -> unit? = c => { if c { print(\"hi\") } }\n    let _ = f\n}\n",
            Code::BodyHasNoValue,
        ),
        (
            "fn main() {\n    let f: (bool) -> unit? = c => if c { print(\"hi\") }\n    let _ = f\n}\n",
            Code::BodyHasNoValue,
        ),
        (
            "fn main() {\n    let f: (mut i64) -> unit? = (mut x) => x += 1\n    let _ = f\n}\n",
            Code::BodyHasNoValue,
        ),
        (
            "fn main() {\n    let f: (bool) -> unit? = c => { if c { 1 } }\n    let _ = f\n}\n",
            Code::NoValue,
        ),
        (
            "fn main() {\n    let f: (bool, bool) -> unit? = (c, d) => if c { if d { print(\"hi\") } } else { print(\"lo\") }\n    let _ = f\n}\n",
            Code::NoValue,
        ),
    ];
    for (src, want_code) in rejected {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter().any(|d| d.code() == want_code),
            "case should report {want_code:?}:\n{src}\n{ds:?}"
        );
    }

    let accepted = [
        "fn noop() {}\nfn main() {\n    let f: () -> unit? = () => noop()\n    let _ = f\n}\n",
        "fn noop() {}\nfn main() {\n    let f: () -> unit? = () => { noop() }\n    let _ = f\n}\n",
    ];
    for src in accepted {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_some(), "case should pass:\n{src}\n{ds:?}");
    }
}

#[test]
fn generic_call_with_open_return_var_should_infer_closure_returns() {
    // GIVEN `map_one<T, U>(x: T, f: (T) -> U) -> U` called with closures that use `return`
    // WHEN checked
    // THEN returns join into `U`, `never`-only leaves `U` open, and unconstrained fails E0050
    let passing = [
        "\
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    map_one(1, n => { if n > 0 { return } })
}
",
        "\
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    let r = map_one(1, n => { if n > 0 { return 1 }; None })
    let _ = r
}
",
        "\
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    let r = map_one(1, n => { if n > 0 { return 1 } else { return None } })
    let _ = r
}
",
        "\
interface Shape { fn area(self) -> i64 }
struct Circle: Shape {
    r: i64
    fn area(self) -> i64 { self.r }
}
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    let s: any Shape = Circle(r: 1)
    let r = map_one(true, c => { if c { return Circle(r: 2) }; s })
    let _ = r
}
",
        "\
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    let r: i64 = map_one(1, _ => loop {})
    let _ = r
}
",
    ];
    for src in passing {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_some(), "case should pass:\n{src}\n{ds:?}");
    }

    let unconstrained_never = "\
fn map_one<T, U>(x: T, f: (T) -> U) -> U { f(x) }
fn main() {
    let r = map_one(1, _ => loop {})
    let _ = r
}
";
    let (program, ds) = check_with_prelude(unconstrained_never);
    assert!(program.is_none());
    assert!(ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");
}

#[test]
fn nested_return_in_unannotated_closure_should_restore_inner_wrapped_payload() {
    // GIVEN an unannotated closure with a `return` inside another `return`'s block payload
    // WHEN checked
    // THEN inner `return 1` is wrapped in TIR and zero `None` placeholders typed as `i64` remain
    let src = "\
fn main() {
    let f = (c: bool) => {
        return {
            if c {
                return 1
            }
            None
        }
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(src);
    let program = program.unwrap_or_else(|| panic!("should check cleanly: {ds:?}"));
    let closure = program
        .functions
        .iter()
        .find(|f| f.name.contains(".closure."))
        .expect("closure function should exist");
    let mut exprs = Vec::new();
    closure.body.exprs(&mut exprs);
    let has_wrapped_one = exprs.iter().any(|e| {
        matches!(
            &e.kind,
            tir::ExprKind::Return(Some(inner))
                if matches!(
                    &inner.kind,
                    tir::ExprKind::Wrap(wrapped) if matches!(wrapped.kind, tir::ExprKind::Int(1))
                )
        )
    });
    assert!(
        has_wrapped_one,
        "expected inner `return 1` to contain Wrap(Int(1))"
    );
    let has_i64_none = exprs
        .iter()
        .any(|e| matches!(e.kind, tir::ExprKind::None) && e.ty == Type::I64);
    assert!(
        !has_i64_none,
        "found unrestored ExprKind::None placeholder typed as i64"
    );
}

#[test]
fn unannotated_closure_bare_return_with_value_should_report_no_value() {
    // GIVEN unannotated closures mixing bare `return` with `None` or `1`, and mismatched returns
    // WHEN checked
    // THEN bare `return` + value reports E0043/E0036 without wrapping into `unit?`, and mismatched
    // returns report E0032
    let bare_cases = [
        "fn main() {\n    let f = (c: bool) => { if c { return }; None }\n    let _ = f\n}\n",
        "fn main() {\n    let f = (c: bool) => { if c { return } else { return None } }\n    let _ = f\n}\n",
        "fn main() {\n    let f = (c: bool) => { if c { return }; 1 }\n    let _ = f\n}\n",
    ];
    for src in bare_cases {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter()
                .any(|d| matches!(d.code(), Code::NoValue | Code::ReturnNeedsValue)),
            "case should report E0043 or E0036:\n{src}\n{ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::CannotInfer),
            "case should not emit cascading E0050:\n{src}\n{ds:?}"
        );
    }

    let mismatch = "\
fn main() {
    let f = (c: bool) => {
        while c {
            return \"hi\"
        }
        1
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(mismatch);
    assert!(program.is_none());
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn nested_return_in_failing_outer_return_should_report_no_value_without_panicking() {
    // GIVEN an unannotated closure whose outer `return` fails `join_form` while holding a nested
    // `return`
    // WHEN checked
    // THEN it reports E0043 cleanly without tripping any restore assertion
    let src = "\
fn main() {
    let f = (c: bool, d: bool) => {
        return {
            if c {
                return None
            }
            if d {
                print(\"hi\")
            }
        }
    }
    let _ = f
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    assert!(ds.iter().any(|d| d.code() == Code::NoValue), "{ds:?}");
}

#[test]
fn open_expected_return_resolved_in_body_should_convert_and_discard_like_expected() {
    // GIVEN `id_fn<T>(f: (T) -> T) -> (T) -> T` where the closure body binds `T` to `i64?`,
    // `any Shape`, `unit?`, or `unit`
    // WHEN checked
    // THEN valid conversions and `unit` discards pass, and bare or mismatched returns fail
    let passing = [
        "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: i64? = x; let _ = y; 1 })
    let _ = f
}
",
        "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: i64? = x; let _ = y; if true { return 1 }; 2 })
    let _ = f
}
",
        "\
interface Shape { fn area(self) -> i64 }
struct Circle: Shape {
    r: i64
    fn area(self) -> i64 { self.r }
}
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: any Shape = x; let _ = y; Circle(r: 1) })
    let _ = f
}
",
        "\
fn noop() {}
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: unit? = x; let _ = y; noop() })
    let _ = f
}
",
        "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: unit = x; let _ = y; 1 })
    let _ = f
}
",
    ];
    for src in passing {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_some(), "case should pass:\n{src}\n{ds:?}");
    }

    let rejected = [
        (
            "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: i64 = x; let _ = y; if true { return }; 1 })
    let _ = f
}
",
            Code::ReturnNeedsValue,
        ),
        (
            "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: unit = x; let _ = y; if true { return 1 } })
    let _ = f
}
",
            Code::UnexpectedReturnValue,
        ),
        (
            "\
fn id_fn<T>(f: (T) -> T) -> (T) -> T { f }
fn main() {
    let f = id_fn(x => { let y: unit? = x; let _ = y; if true { print(\"hi\") } })
    let _ = f
}
",
            Code::BodyHasNoValue,
        ),
    ];
    for (src, want_code) in rejected {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter().any(|d| d.code() == want_code),
            "case should report {want_code:?}:\n{src}\n{ds:?}"
        );
    }
}

#[test]
fn generic_function_with_many_closures_should_not_panic_in_cycle_check() {
    // GIVEN a generic function containing 40 `() => x` closures
    // WHEN checked (including `instantiation_cycles`)
    // THEN it checks cleanly without out-of-bounds panic
    use std::fmt::Write as _;
    let mut body = String::new();
    for i in 0..40 {
        let _ = writeln!(body, "    let f{i} = () => x");
        let _ = writeln!(body, "    let _ = f{i}");
    }
    let src = format!("fn make<T>(x: T) {{\n{body}}}\nfn main() {{\n    make(1)\n}}\n");
    let (program, ds) = check_with_prelude(&src);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn generic_cycle_through_closure_should_report_e0140_without_panicking() {
    // GIVEN a generic function whose closure recurses with a growing type `[x]`
    // WHEN checked
    // THEN it reports E0140 (InstantiationCycle) without panicking
    let src = "\
fn boom<T>(x: T) {
    let f = () => boom([x])
    let _ = f
}
fn main() {
    boom(1)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none(), "{ds:?}");
    assert!(
        ds.iter().any(|d| d.code() == Code::InstantiationCycle),
        "{ds:?}"
    );
}

#[test]
fn inferred_closure_return_should_accept_if_match_array_and_loop_bodies() {
    // GIVEN unannotated and generic-return closures whose bodies are array literals, `if`,
    // `match`, `loop`, or `{ return [...] }`
    // WHEN checked
    // THEN every case checks cleanly with no spurious E0050
    let src = "\
fn map<A, B>(xs: [A], f: (A) -> B) -> [B] {
    let mut out: [B] = []
    for x in xs {
        out.push(f(x))
    }
    out
}

fn main() {
    let a = map([1, 2], y => [y, y * 10])
    let b = map([1, 2], y => if y > 1 { \"a\" } else { \"b\" })
    let c = map([1, 2], y => match y { 1 => \"one\"; _ => \"other\" })
    let d = () => loop { break 7 }
    let e = map([1, 2], y => { return [y] })
    let f = (y: i64) => [y, y + 1]
    let g = (y: i64) => if y > 0 { 1 } else { 2 }
    let h = (y: i64) => match y { 0 => \"zero\"; _ => \"nonzero\" }
    let _ = a.len() + b.len() + c.len() + d() + e.len() + f(1).len() + g(1) + h(1).len()
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn joins_with_closures_should_check_non_closure_members_first_in_both_orders() {
    // GIVEN array, `if`, and `match` joins mixing a named function with an unannotated closure in
    // both orders, plus a closure-only join `[() => None, () => 1]`
    // WHEN checked
    // THEN every mixed join checks cleanly in both orders and the closure-only join reports E0032
    let valid = "\
fn str_len(s: string) -> i64 {
    s.len()
}
fn to_opt(x: i64) -> i64? {
    x
}

fn main() {
    let flag = true
    let a1 = [str_len, s => s.len()]
    let a2 = [s => s.len(), str_len]
    let o1 = [to_opt, x => x]
    let o2 = [x => x, to_opt]
    let i1 = if flag { s => s.len() } else { str_len }
    let i2 = if flag { str_len } else { s => s.len() }
    let m1 = match flag {
        true => s => s.len()
        false => str_len
    }
    let m2 = match flag {
        true => str_len
        false => s => s.len()
    }
    let m3 = match flag {
        true => { s => s.len() }
        false => { str_len }
    }
    let m4 = match flag {
        true => { str_len }
        false => { s => s.len() }
    }
    let f1 = a1[0]
    let f2 = a2[1]
    let g1 = o1[0]
    let g2 = o2[1]
    let _ = f1(\"a\") + f2(\"b\") + i1(\"c\") + i2(\"d\") + m1(\"e\") + m2(\"f\") + m3(\"g\") + m4(\"h\")
    let _ = g1(1)
    let _ = g2(2)
}
";
    let (program, ds) = check_with_prelude(valid);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");

    let closure_only = "\
fn main() {
    let xs = [() => None, () => 1]
    let _ = xs
}
";
    let (program, ds) = check_with_prelude(closure_only);
    assert!(program.is_none(), "{ds:?}");
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn wrap_in_closure_help_should_not_suggest_wrap_for_optional_to_any_return() {
    // GIVEN a named function returning `i64?` used where `(i64) -> any Display` is expected
    // WHEN checked
    // THEN it reports E0032 with no wrap-in-closure help
    let src = "\
fn opt_val(x: i64) -> i64? {
    x
}
fn main() {
    let f: (i64) -> any Display = opt_val
    let _ = f
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none(), "{ds:?}");
    let mismatches: Vec<_> = ds.iter().filter(|d| d.code() == Code::Mismatch).collect();
    assert_eq!(mismatches.len(), 1, "{ds:?}");
    assert!(mismatches[0].help().is_none(), "{:?}", mismatches[0]);
}

#[test]
fn written_closure_param_mismatch_should_report_single_e0032() {
    // GIVEN closures whose written parameter type disagrees with a concrete or inferred expected
    // function type. Covers let, generic call, struct field, array element, and return positions.
    // WHEN checked
    // THEN each reports exactly one E0032 (Mismatch)
    let cases = [
        "\
fn main() {
    let f: (i64) -> i64 = (x: string) => 1
    let _ = f
}
",
        "\
fn apply<T>(x: T, f: (T) -> i64) -> i64 {
    f(x)
}
fn main() {
    let _ = apply(1, (x: string) => 1)
}
",
        "\
struct Holder {
    f: (i64) -> i64
}
fn main() {
    let _ = Holder(f: (x: string) => 1)
}
",
        "\
fn main() {
    let xs: [(i64) -> i64] = [(x: string) => 1]
    let _ = xs
}
",
        "\
fn make() -> (i64) -> i64 {
    (x: string) => 1
}
fn main() {
    let _ = make()
}
",
    ];
    for src in cases {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(errs, [Code::Mismatch], "case:\n{src}\n{ds:?}");
    }
}

#[test]
fn unit_closure_expr_body_should_emit_w0004_with_valid_fix() {
    // GIVEN a `() -> unit` closure whose non-block expression body produces an unused `i64`
    // WHEN checked
    // THEN it emits W0004 at the body and its autofix wraps in `{ let _ = ... }` cleanly
    let src = "\
fn main() {
    let g: () -> unit = () => 1 + 2
    g()
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");
    let w0004: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::UnusedValue)
        .collect();
    assert_eq!(w0004.len(), 1, "{ds:?}");
    assert_eq!(at(src, w0004[0].span()), (2, 31));
    let fixed = applied(src, w0004[0]);
    assert_eq!(
        fixed,
        "fn main() {\n    let g: () -> unit = () => { let _ = 1 + 2 }\n    g()\n}\n"
    );
    let (fixed_prog, fixed_ds) = check_with_prelude(&fixed);
    assert!(fixed_prog.is_some(), "{fixed_ds:?}");
    assert!(fixed_ds.is_empty(), "{fixed_ds:?}");
}

#[test]
fn nested_move_only_capture_should_emit_single_e0187() {
    // GIVEN a move-only struct captured through two nested closures `() => () => f.fd`
    // WHEN checked
    // THEN it reports E0187 (MoveOnlyNeedsCopy) exactly once
    let src = "\
struct File: NoCopy {
    fd: i64
}
fn main() {
    let f = File(fd: 1)
    let c = () => () => f.fd
    let _ = c
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none(), "{ds:?}");
    let found: Vec<_> = ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.code(), at(src, d.span())))
        .collect();
    assert_eq!(found, [(Code::MoveOnlyNeedsCopy, (6, 25))], "{ds:?}");
}

#[test]
fn mid_body_settled_closure_return_should_settle_nested_joins() {
    // GIVEN `make<R>(f: (bool, R) -> R) -> (bool, R) -> R` where the body settles `R` mid-body
    // before a single-slot nested `if` tail or valueless `unit` tail
    // WHEN checked
    // THEN mismatches fail with E0032, valueless tails fail with E0031, `i64?` emits `Wrap`,
    // `any Display` emits `ToAny`, and `1` + `None` settles cleanly without E0050
    let mismatches = [
        "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: i64 = x; if b { \"hi\" } else { 1 } })
    let _ = f
}
",
        "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: string = x; if b { 12345 } else { \"ok\" } })
    let _ = f
}
",
    ];
    for src in mismatches {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "case should report E0032:\n{src}\n{ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::CannotInfer),
            "case should not emit E0050:\n{src}\n{ds:?}"
        );
    }

    let valueless = "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: i64 = x; let _ = b })
    let _ = f
}
";
    let (program, ds) = check_with_prelude(valueless);
    assert!(program.is_none(), "{ds:?}");
    assert!(
        ds.iter().any(|d| d.code() == Code::BodyHasNoValue),
        "{ds:?}"
    );

    let wrap_src = "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: i64? = x; if b { 1 } else { 2 } })
    let _ = f
}
";
    let (program, ds) = check_with_prelude(wrap_src);
    let program = program.unwrap_or_else(|| panic!("wrap_src should pass: {ds:?}"));
    assert!(ds.is_empty(), "{ds:?}");
    let has_wrap = program.functions.iter().any(|f| {
        if !f.name.contains(".closure.") {
            return false;
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        exprs
            .iter()
            .any(|e| matches!(e.kind, tir::ExprKind::Wrap(_)))
    });
    assert!(has_wrap, "expected `i64?` branches to emit Wrap in TIR");

    let any_src = "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: any Display = x; if b { 1 } else { \"hi\" } })
    let _ = f
}
";
    let (program, ds) = check_with_prelude(any_src);
    let program = program.unwrap_or_else(|| panic!("any_src should pass: {ds:?}"));
    assert!(ds.is_empty(), "{ds:?}");
    let has_to_any = program.functions.iter().any(|f| {
        if !f.name.contains(".closure.") {
            return false;
        }
        let mut exprs = Vec::new();
        f.body.exprs(&mut exprs);
        exprs
            .iter()
            .any(|e| matches!(e.kind, tir::ExprKind::ToAny { .. }))
    });
    assert!(
        has_to_any,
        "expected `any Display` branches to emit ToAny in TIR"
    );

    let opt_none_src = "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, x) => { let _: i64? = x; if b { 1 } else { None } })
    let _ = f
}
";
    let (program, ds) = check_with_prelude(opt_none_src);
    assert!(program.is_some(), "opt_none_src should pass: {ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn unit_closure_return_paths_should_settle_held_back_joins() {
    // GIVEN closures whose return type settles to `unit` via a bare `return` or mid-body binding
    // alongside held-back `if`, `match`, or `loop` joins
    // WHEN checked
    // THEN value-bearing or mismatched joins fail cleanly and `unit` branch tails pass
    let bare_no_value = [
        "fn main() {\n    let f = (b: bool) => if b { return } else { \"hello\" }\n    let _ = f\n}\n",
        "fn main() {\n    let f = (b: bool) => { if b { return }; loop { break 42 } }\n    let _ = f\n}\n",
    ];
    for src in bare_no_value {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter().any(|d| d.code() == Code::NoValue),
            "case should report E0043:\n{src}\n{ds:?}"
        );
        assert!(
            !ds.iter().any(|d| d.code() == Code::CannotInfer),
            "case should not emit E0050:\n{src}\n{ds:?}"
        );
    }

    let bare_mismatch_cases = [
        "fn main() {\n    let f = (b: bool) => { if b { return }; return if !b { \"hi\" } else { 1 } }\n    let _ = f\n}\n",
        "fn main() {\n    let f = (b: bool) => { if b { return }; if !b { \"hi\" } else { 1 } }\n    let _ = f\n}\n",
    ];
    for src in bare_mismatch_cases {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_none(), "case should fail:\n{src}");
        assert!(
            ds.iter()
                .any(|d| matches!(d.code(), Code::Mismatch | Code::NoValue)),
            "{ds:?}"
        );
        assert!(!ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");
    }

    let settled_unit_ret_mismatch = "\
fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }
fn main() {
    let f = make((b, u) => { let _: unit = u; return if b { \"hi\" } else { 1 } })
    let _ = f
}
";
    let (program, ds) = check_with_prelude(settled_unit_ret_mismatch);
    assert!(program.is_none(), "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| matches!(d.code(), Code::Mismatch | Code::UnexpectedReturnValue)),
        "{ds:?}"
    );
    assert!(!ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");

    let passing = [
        "fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }\nfn main() {\n    let f = make((b, u) => { let _: unit = u; if b { print(1) } else { print(2) } })\n    let _ = f\n}\n",
        "fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }\nfn main() {\n    let f = make((b, u) => { let _: unit = u; match b { true => print(1); false => print(2) } })\n    let _ = f\n}\n",
        "fn make<R>(f: (bool, R) -> R) -> (bool, R) -> R { f }\nfn main() {\n    let f = make((b, u) => { let _: unit = u; if b { return print(1) }; print(2) })\n    let _ = f\n}\n",
        "fn main() {\n    let f = (b: bool) => { if b { return }; return if !b { print(1) } else { print(2) } }\n    let _ = f\n}\n",
    ];
    for src in passing {
        let (program, ds) = check_with_prelude(src);
        assert!(program.is_some(), "case should pass:\n{src}\n{ds:?}");
        assert!(
            ds.is_empty(),
            "case should have no diagnostics:\n{src}\n{ds:?}"
        );
    }
}

#[test]
fn ranked_path_closure_joins_should_guide_closures_in_array_if_and_match() {
    // GIVEN two interfaces sharing `tag` so `ambiguous_methods` is non-empty and joins use the
    // ranked path. Array, `if`, and `match` joins mix `str_len` and unannotated closures.
    // WHEN checked
    // THEN the ranked path runs (`PICK_JOIN_STEPS > 0`) and every join guides its closure cleanly
    let src = "\
interface TagA {
    fn tag(self) -> i64
}
interface TagB {
    fn tag(self) -> i64
}
struct A: TagA {
    fn tag(self) -> i64 { 1 }
}
struct B: TagB {
    fn tag(self) -> i64 { 2 }
}
fn str_len(s: string) -> i64 {
    s.len()
}
fn main() {
    let flag = true
    let a = A()
    let b = B()
    let a1 = [str_len, s => s.len()]
    let a2 = [s => s.len(), str_len]
    let i1 = if flag { s => s.len() } else { str_len }
    let i2 = if flag { str_len } else { s => s.len() }
    let m1 = match flag {
        true => s => s.len()
        false => str_len
    }
    let m2 = match flag {
        true => str_len
        false => s => s.len()
    }
    let g1 = a1[0]
    let g2 = a2[1]
    let c1 = if flag { s => s.len() } else if !flag { s => s.len() + 1 } else { str_len }
    let c2 = if flag { str_len } else if !flag { s => s.len() } else { s => s.len() + 1 }
    let n1 = [if flag { str_len } else { str_len }, s => s.len()]
    let g3 = n1[1]
    let f = if flag { if flag { str_len } else { str_len } } else { s => s.len() }
    let m = match flag {
        true => if flag { str_len } else { str_len }
        false => s => s.len()
    }
    let _ = a.tag() + b.tag() + g1(\"a\") + g2(\"b\") + g3(\"c\") + i1(\"c\") + i2(\"d\") + m1(\"e\") + m2(\"f\") + c1(\"g\") + c2(\"h\") + f(\"i\") + m(\"j\")
}
";
    join::PICK_JOIN_STEPS.set(0);
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
    assert!(
        join::PICK_JOIN_STEPS.get() > 0,
        "expected ranked path to run pick_type_from_members"
    );
}

#[test]
fn closure_first_generic_call_should_unify_written_param_type() {
    // GIVEN `apply_first<T>(f: (T) -> i64, x: T) -> i64` called with a written-type closure first
    // WHEN checked with a matching `i64` argument and a mismatching `string` argument
    // THEN the matching call succeeds and the mismatching call reports E0032
    let ok = "\
fn apply_first<T>(f: (T) -> i64, x: T) -> i64 {
    f(x)
}
fn main() {
    let r = apply_first((x: i64) => x + 1, 2)
    print(r)
}
";
    let (program, ds) = check_with_prelude(ok);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");

    let bad = "\
fn apply_first<T>(f: (T) -> i64, x: T) -> i64 {
    f(x)
}
fn main() {
    let _ = apply_first((x: i64) => x + 1, \"hi\")
}
";
    let (program, ds) = check_with_prelude(bad);
    assert!(program.is_none(), "{ds:?}");
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");

    let pair_ok = "\
fn pair<T>(f: (T, T) -> i64) -> (T, T) -> i64 {
    f
}
fn main() {
    let f = pair((x: string, y) => x.len() + y.len())
    print(f(\"a\", \"bc\"))
}
";
    let (program, ds) = check_with_prelude(pair_ok);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");

    let pair_bad = "\
fn pair<T>(f: (T, T) -> i64) -> (T, T) -> i64 {
    f
}
fn main() {
    let f = pair((x: string, y) => x.len() + y.len())
    let _ = f(\"a\", 1)
}
";
    let (program, ds) = check_with_prelude(pair_bad);
    assert!(program.is_none(), "{ds:?}");
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn nested_joins_and_else_if_chains_should_guide_sibling_closures() {
    // GIVEN `if / else if / else` chains in both directions and array or `match` joins mixing a
    // nested `if` join with an unannotated closure in both orders
    // WHEN checked
    // THEN every sibling closure receives the candidate function type and compiles cleanly
    let src = "\
fn str_len(s: string) -> i64 {
    s.len()
}
fn main() {
    let a = true
    let b = false
    let flag = true
    let f1 = if a { s => s.len() } else if b { s => s.len() + 1 } else { str_len }
    let f2 = if a { str_len } else if b { s => s.len() } else { s => s.len() + 1 }
    let a1 = [if flag { str_len } else { str_len }, s => s.len()]
    let a2 = [s => s.len(), if flag { str_len } else { str_len }]
    let a3 = [Some(if flag { str_len } else { str_len }), s => s.len()]
    let a4 = [loop { break str_len }, s => s.len()]
    let opt: i64? = Some(1)
    let a5 = [if let _ = opt { str_len } else { str_len }, s => s.len()]
    let m1 = match flag {
        true => if flag { str_len } else { str_len }
        false => s => s.len()
    }
    let m2 = match flag {
        true => s => s.len()
        false => if flag { str_len } else { str_len }
    }
    let g1 = a1[1]
    let g2 = a2[0]
    let g4 = a4[1]
    let g5 = a5[1]
    let _ = a3
    let _ = f1(\"a\") + f2(\"b\") + g1(\"c\") + g2(\"d\") + g4(\"g\") + g5(\"h\") + m1(\"e\") + m2(\"f\")
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_some(), "{ds:?}");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn nested_closure_join_chains_should_peek_linearly() {
    // GIVEN fast-path `else if`, `match`, and `dbg`-wrapped `if` chains mixing closures with a
    // trailing `str_len`
    // WHEN checked across growing depths
    // THEN `VALUE_STEPS` grows linearly with chain depth
    let measure = |body: String| -> usize {
        let src = format!(
            "\
fn str_len(s: string) -> i64 {{
    s.len()
}}
fn main() {{
    let c = true
    let f = {body}
    let _ = f(\"hi\")
}}
"
        );
        VALUE_STEPS.set(0);
        let (program, ds) = check_with_prelude(&src);
        assert!(program.is_some(), "{ds:?}");
        assert!(ds.is_empty(), "{ds:?}");
        VALUE_STEPS.get()
    };

    assert_near_linear_for_at("else-if closure chain VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("str_len");
        for i in (0..n).rev() {
            expr = format!("if c {{ s => s.len() + {i} }} else {{ {expr} }}");
        }
        measure(expr)
    });

    assert_near_linear_for_at("left-nested if closure chain VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("str_len");
        for i in (0..n).rev() {
            expr = format!("if c {{ {expr} }} else {{ s => s.len() + {i} }}");
        }
        measure(expr)
    });

    assert_near_linear_for_at("match closure chain VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("str_len");
        for i in (0..n).rev() {
            expr = format!("match c {{ true => s => s.len() + {i}; false => {expr} }}");
        }
        measure(expr)
    });

    assert_near_linear_for_at("dbg-if closure chain VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("str_len");
        for i in (0..n).rev() {
            expr = format!("dbg(if c {{ {expr} }} else {{ s => s.len() + {i} }})");
        }
        measure(expr)
    });
}
