use super::*;

fn check_with_prelude(src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    with_prelude();
    checked(src)
}

#[test]
fn indirect_call_should_require_mut_marker() {
    // GIVEN a function value `f` whose first parameter is `mut [i64]`
    // WHEN `f(xs)` omits the `mut` marker
    // THEN it reports E0166 at `xs` with no declaration span
    let src = "\
fn set(mut xs: [i64]) {
    xs[0] = 9
}

fn main() {
    let mut xs = [1, 2]
    let f: (mut [i64]) -> unit = set
    f(xs)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(ds.len(), 1, "{ds:?}");
    let d = &ds[0];
    assert_eq!(d.code(), Code::MutMarkerMissing);
    assert_eq!(at(src, d.span()), (8, 7));
    assert!(
        d.secondary().is_empty(),
        "indirect call E0166 should have no declaration span: {d:?}"
    );
}

#[test]
fn indirect_call_should_reject_extra_mut_marker_and_type_mismatch() {
    // GIVEN a function value with a plain parameter and one with a `mut i64` parameter
    // WHEN called with an extra `mut` marker or a wrong `mut` place type
    // THEN it reports E0167 and E0170 with no declaration span
    let src = "\
fn read(x: i64) -> i64 {
    x
}

fn bump(mut x: i64) {
    x += 1
}

fn main() {
    let mut n = 1
    let mut s = \"hi\"
    let r: (i64) -> i64 = read
    let b: (mut i64) -> unit = bump
    let _ = r(mut n)
    b(mut s)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0].code(), Code::MutMarkerNotMut);
    assert_eq!(at(src, ds[0].span()), (14, 15));
    assert!(ds[0].secondary().is_empty(), "{:?}", ds[0]);
    assert_eq!(ds[1].code(), Code::MutArgumentType);
    assert_eq!(at(src, ds[1].span()), (15, 11));
    assert!(ds[1].secondary().is_empty(), "{:?}", ds[1]);
}

#[test]
fn indirect_call_should_require_move_for_move_only_var() {
    // GIVEN a move-only struct `File` and a function value `cb: (move File) -> i64`
    // WHEN `cb(f)` passes a variable without `move`
    // THEN it reports E0183 at `f`
    let src = "\
struct File: NoCopy {
    fd: i64
}

fn close(move f: File) -> i64 {
    f.fd
}

fn main() {
    let f = File(fd: 1)
    let cb: (move File) -> i64 = close
    let _ = cb(f)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, [(Code::MoveRequired, (12, 16))], "{ds:?}");
}

#[test]
fn innermost_binding_should_hide_top_level_and_poisoned_functions() {
    // GIVEN a local hiding a user `fn`, a local hiding prelude `print`, and a local hiding a
    // duplicate poisoned `fn`
    // WHEN each local is called
    // THEN each reports E0052; the user `fn` case has a secondary span on `fn f`
    let src = "\
fn f(x: i64) -> i64 {
    x
}

fn p() {}
fn p() {}

fn main() {
    let f = 3
    let _ = f(1)
    let print = 2
    print(1)
    let p = 1
    p()
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    let e52: Vec<_> = ds
        .iter()
        .filter(|d| d.code() == Code::FunctionNotFound)
        .collect();
    assert_eq!(e52.len(), 3, "{ds:?}");
    assert_eq!(at(src, e52[0].span()), (10, 13));
    let sec: Vec<_> = e52[0]
        .secondary()
        .iter()
        .map(|(s, _)| at(src, *s))
        .collect();
    assert_eq!(sec, [(1, 4)], "{:?}", e52[0]);
    assert_eq!(at(src, e52[1].span()), (12, 5));
    assert!(e52[1].secondary().is_empty(), "{:?}", e52[1]);
    assert!(e52[1].help().is_some(), "{:?}", e52[1]);
    assert_eq!(at(src, e52[2].span()), (14, 5));
}

#[test]
fn function_values_should_allow_none_eq_and_reject_some_or_pair_eq() {
    // GIVEN an optional function value `opt` and two function values `f` and `g`
    // WHEN comparing `opt == None`, `opt != None`, `f == g`, and `opt == Some(g)`
    // THEN `None` comparisons check clean and the others report E0047
    let clean = "\
fn id(x: i64) -> i64 {
    x
}

fn main() {
    let opt: ((i64) -> i64)? = id
    let _ = opt == None
    let _ = opt != None
}
";
    let (program, ds) = checked(clean);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());

    let bad = "\
fn id(x: i64) -> i64 {
    x
}

fn main() {
    let f: (i64) -> i64 = id
    let g: (i64) -> i64 = id
    let opt: ((i64) -> i64)? = id
    let _ = f == g
    let _ = opt == Some(g)
}
";
    let (program, ds) = checked(bad);
    assert!(program.is_none());
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(bad, d.span()))).collect();
    assert_eq!(
        found,
        [
            (Code::CannotCompare, (9, 13)),
            (Code::CannotCompare, (10, 13))
        ],
        "{ds:?}"
    );
}

#[test]
fn deprecated_function_value_should_emit_w0017() {
    // GIVEN a `@deprecated` function `old`
    // WHEN `old` is used as a value in `let g = old`
    // THEN it emits W0017 at `old`
    let src = "\
@deprecated(reason: \"old\")
fn old(x: i64) -> i64 {
    x
}

fn main() {
    let g = old
    let _ = g(1)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_some(), "{ds:?}");
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(src, d.span()))).collect();
    assert_eq!(found, [(Code::Deprecated, (7, 13))], "{ds:?}");
}

#[test]
fn function_value_should_suppress_w0012_and_w0002_on_mut_params() {
    // GIVEN a helper with an unused `mut` parameter that is only used as a function value
    // WHEN `sisu check` judges unused names
    // THEN it emits neither W0012 nor W0002
    judge_unused();
    let src = "\
fn helper(mut xs: [i64]) {
    let _ = xs.len()
}

fn main() {
    let mut xs = [1]
    let f: (mut [i64]) -> unit = helper
    f(mut xs)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_some(), "{ds:?}");
    let warnings: Vec<_> = ds
        .iter()
        .filter(|d| matches!(d.code(), Code::UnusedItem | Code::NeverReassigned))
        .collect();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn indirect_call_should_work_on_local_field_and_safe_field() {
    // GIVEN a local function value, a struct with a function field, and an optional struct
    // WHEN called as `f(x)`, `s.on_click()`, and `opt?.on_click()`
    // THEN all three check clean and emit `call-value`
    let src = "\
struct Button {
    on_click: () -> i64
}

fn hit() -> i64 {
    7
}

fn main() {
    let f = hit
    let _ = f()
    let b = Button(on_click: hit)
    let _ = b.on_click()
    let opt: Button? = b
    let _ = opt?.on_click()
}
";
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("should check clean");
    assert!(program.instantiates, "function values must run mono");
    let printed = program.to_string();
    assert!(printed.contains("func-ref"), "{printed}");
    assert!(printed.contains("call-value"), "{printed}");
}

#[test]
fn generic_function_value_should_infer_from_context_and_later_use_and_check_bounds() {
    // GIVEN a generic function `id<T>(x: T) -> T` and a bounded `need_eq<T: Eq>(x: T) -> T`
    // WHEN used as a value with an annotation, a later call, or as a generic argument
    // THEN each infers cleanly and a failing bound is rejected
    let ok = "\
fn id<T>(x: T) -> T {
    x
}

fn apply<T, U>(f: (T) -> U, x: T) -> U {
    f(x)
}

fn take<T>(x: T, f: (T) -> T) -> T {
    f(x)
}

fn main() {
    let f: (i64) -> i64 = id
    let g = id
    let _ = f(1)
    let _ = g(2)
    let _ = apply(id, 3)
    let _ = take(4, id)
}
";
    let (program, ds) = check_with_prelude(ok);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());

    let bad = "\
interface Needs {
    fn go(self)
}

struct NoNeeds {
    x: i64
}

fn need<T: Needs>(x: T) -> T {
    x
}

fn main() {
    let f: (NoNeeds) -> NoNeeds = need
    let _ = f(NoNeeds(x: 1))
}
";
    let (program, ds) = check_with_prelude(bad);
    assert!(program.is_none());
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(bad, d.span()))).collect();
    assert!(found.iter().any(|(c, _)| *c == Code::NotConform), "{ds:?}");
}

#[test]
fn prelude_exchange_as_value_should_check_and_set_instantiates() {
    // GIVEN the prelude free function `exchange`
    // WHEN assigned to a typed function value
    // THEN it checks clean and sets `instantiates`
    let src = "\
fn main() {
    let mut a = 1
    let f: (mut i64, move i64) -> i64 = exchange
    let _ = f(mut a, 2)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(ds.is_empty(), "{ds:?}");
    let program = program.expect("should check clean");
    assert!(program.instantiates);
}

#[test]
fn ignored_params_should_allow_repeated_underscore_in_named_fn() {
    // GIVEN a named function with two `_` parameters
    // WHEN checked
    // THEN it checks clean with no duplicate-name error
    let src = "\
fn first(x: i64, _: i64, _: string) -> i64 {
    x
}

fn main() {
    let _ = first(1, 2, \"a\")
}
";
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn const_with_declared_function_should_report_constant_not_known() {
    // GIVEN a non-generic user function and the generic prelude function `exchange`
    // WHEN used in a `const` initializer
    // THEN each reports E0086 without panicking
    let user_src = "\
fn id(x: i64) -> i64 {
    x
}

const F = id

fn main() {
    let _ = F
}
";
    let (program, ds) = check_with_prelude(user_src);
    assert!(program.is_none());
    let found: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(user_src, d.span())))
        .collect();
    assert_eq!(found, [(Code::ConstantNotKnown, (5, 11))], "{ds:?}");

    let prelude_src = "\
const F = exchange

fn main() {
    let _ = F
}
";
    let (program, ds) = check_with_prelude(prelude_src);
    assert!(program.is_none());
    let found: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(prelude_src, d.span())))
        .collect();
    assert_eq!(found, [(Code::ConstantNotKnown, (1, 11))], "{ds:?}");
}

#[test]
fn generic_func_ref_should_reject_move_only_for_copy_only_param() {
    // GIVEN copy-only generic functions and a `<T: NoCopy>` generic function
    // WHEN used as function values at a move-only type `File`
    // THEN copy-only functions report E0187 (annotated and late-inferred) and `NoCopy` passes
    let annotated = "\
struct File: NoCopy {
    fd: i64
}

fn copy_id<T>(x: T) -> T {
    let y = x
    y
}

fn main() {
    let f: (File) -> File = copy_id
    let _ = f(File(fd: 1))
}
";
    let (program, ds) = check_with_prelude(annotated);
    assert!(program.is_none(), "{ds:?}");
    let found: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(annotated, d.span())))
        .collect();
    assert!(
        found.iter().any(|(c, _)| *c == Code::MoveOnlyNeedsCopy),
        "{ds:?}"
    );

    let late = "\
struct File: NoCopy {
    fd: i64
}

fn copy_id<T>(x: T) -> T {
    let y = x
    y
}

fn main() {
    let f = copy_id
    let _ = f(File(fd: 1))
}
";
    let (program, ds) = check_with_prelude(late);
    assert!(program.is_none(), "{ds:?}");
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(late, d.span()))).collect();
    assert!(
        found.iter().any(|(c, _)| *c == Code::MoveOnlyNeedsCopy),
        "{ds:?}"
    );

    let mut_param = "\
struct File: NoCopy {
    fd: i64
}

fn touch<T>(mut x: T) {}

fn main() {
    let mut file = File(fd: 1)
    let cb: (mut File) -> unit = touch
    cb(mut file)
}
";
    let (program, ds) = check_with_prelude(mut_param);
    assert!(program.is_none(), "{ds:?}");
    let found: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(mut_param, d.span())))
        .collect();
    assert!(
        found.iter().any(|(c, _)| *c == Code::MoveOnlyNeedsCopy),
        "{ds:?}"
    );

    let allowed = "\
struct File: NoCopy {
    fd: i64
}

fn id_nc<T: NoCopy>(move x: T) -> T {
    move x
}

fn main() {
    let f: (move File) -> File = id_nc
    let _ = f(File(fd: 1))
}
";
    let (program, ds) = check_with_prelude(allowed);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn indirect_call_should_keep_callee_before_args_in_mut_call_and_spilled() {
    // GIVEN a move-only `f` read while computing the callee and moved in an argument
    // WHEN called through a `mut` call or with a spilled exiting argument
    // THEN both check clean without false E0184 because callee evaluates first
    let mut_call_src = "\
struct File: NoCopy {
    fd: i64
}

struct H {
    cb: (i64, mut i64) -> i64
}

fn dummy(a: i64, mut b: i64) -> i64 {
    b += a
    b
}

fn get_h(f: File) -> H {
    let _ = f.fd
    H(cb: dummy)
}

fn eat(move f: File) -> i64 {
    f.fd
}

fn main() {
    let f = File(fd: 1)
    let mut n = 0
    let _ = get_h(f).cb(eat(move f), mut n)
}
";
    let (program, ds) = check_with_prelude(mut_call_src);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());

    let spilled_src = "\
struct File: NoCopy {
    fd: i64
}

struct H {
    cb: (string, i64) -> i64
}

fn dummy(s: string, n: i64) -> i64 {
    s.len() + n
}

fn get_h(f: File) -> H {
    let _ = f.fd
    H(cb: dummy)
}

fn eat(move f: File) -> string {
    let _ = f.fd
    \"x\"
}

fn run(c: bool) -> i64 {
    let f = File(fd: 1)
    get_h(f).cb(eat(move f), if c { return 0 } else { 1 })
}

fn main() {
    let _ = run(false)
}
";
    let (program, ds) = check_with_prelude(spilled_src);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());

    // GIVEN `f({ f = g; 0 }, mut x)` where the first arg reassigns `f`
    // WHEN lowered to TIR
    // THEN `f` is captured into a hidden let before the `{ f = g; 0 }` setup runs
    let order_src = "\
fn a(n: i64, mut x: i64) {
    x += n
}

fn b(n: i64, mut x: i64) {
    x -= n
}

fn main() {
    let mut f: (i64, mut i64) -> unit = a
    let g: (i64, mut i64) -> unit = b
    let mut x = 1
    f({
        f = g
        0
    }, mut x)
}
";
    let (program, ds) = check_with_prelude(order_src);
    assert!(ds.is_empty(), "{ds:?}");
    let printed = program.expect("should check clean").to_string();
    let call_at = printed.find("call-value").expect("should emit call-value");
    let assign_at = printed
        .find("(= f#0 g#1)")
        .expect("should contain reassignment");
    assert!(
        call_at > assign_at,
        "mut_call should evaluate callee before arg reassignment: {printed}"
    );
    let callee_temp = printed
        .find("(let #")
        .expect("should bind callee temp before arg reassignment");
    assert!(callee_temp < assign_at, "{printed}");
    assert!(
        printed[call_at..].starts_with("call-value #"),
        "call-value should invoke saved temp, not reassigned `f`: {printed}"
    );
}

#[test]
fn loop_indirect_mut_call_should_match_direct_call_move_checks() {
    // GIVEN a loop with an indirect `mut` call that moves `f` in a `mut` index setup
    // WHEN `f` is reassigned before the move and read at the top of the next iteration
    // THEN it reports E0184 just like a direct call
    let bad = "\
struct File: NoCopy {
    fd: i64
}

fn step(g: File, n: i64, mut x: i64) {
    let _ = g.fd
    x += n
}

fn eat(move f: File) -> i64 {
    f.fd
}

fn main() {
    let mut f = File(fd: 1)
    let g = File(fd: 2)
    let mut xs = [0]
    let cb: (File, i64, mut i64) -> unit = step
    let mut i = 0
    while i < 2 {
        let _ = f.fd
        cb(g, {
            f = File(fd: 2)
            0
        }, mut xs[eat(move f)])
        i += 1
    }
}
";
    let (program, ds) = check_with_prelude(bad);
    assert!(program.is_none(), "{ds:?}");
    let found: Vec<_> = ds.iter().map(|d| (d.code(), at(bad, d.span()))).collect();
    assert!(
        found.iter().any(|(c, _)| *c == Code::UseAfterMove),
        "{ds:?}"
    );

    // GIVEN a loop with an indirect `mut` call moving `f` before reassigning `f` in the `mut`
    // index setup
    // WHEN `f` is read at the top of the next iteration
    // THEN it checks clean with no false E0184
    let ok = "\
struct File: NoCopy {
    fd: i64
}

fn step(g: File, n: i64, mut x: i64) {
    let _ = g.fd
    x += n
}

fn eat(move f: File) -> i64 {
    f.fd
}

fn main() {
    let mut f = File(fd: 1)
    let g = File(fd: 2)
    let mut xs = [0]
    let cb: (File, i64, mut i64) -> unit = step
    let mut i = 0
    while i < 2 {
        let _ = f.fd
        cb(g, eat(move f), mut xs[{
            f = File(fd: 2)
            0
        }])
        i += 1
    }
}
";
    let (program, ds) = check_with_prelude(ok);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn ignored_params_should_allow_mut_and_move_underscore_in_fns_and_methods() {
    // GIVEN named functions and struct methods with `mut _` and `move _` parameters
    // WHEN checked with unused-name warnings enabled
    // THEN they check clean with no W0002 on `mut _`
    judge_unused();
    let src = "\
struct File: NoCopy {
    fd: i64
}

struct S {
    fn am(self, mut _: i64) {}
    fn bm(self, move _: File) {}
}

fn a(mut _: i64) {}
fn b(move _: File) {}

fn main() {
    let mut n = 1
    let mut m = 2
    a(mut n)
    b(File(fd: 1))
    let s = S()
    s.am(mut m)
    s.bm(File(fd: 2))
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
fn indirect_call_missing_mut_should_offer_add_fix_and_let_mut_help() {
    // GIVEN an indirect call omitting `mut` on a `let mut` variable and on an immutable `let`
    // WHEN checked
    // THEN the mutable variable gets a safe `add mut` fix and the immutable one gets help
    let src = "\
fn inc(mut x: i64) {
    x += 1
}

fn main() {
    let mut a = 1
    let b = 2
    let f: (mut i64) -> unit = inc
    f(a)
    f(b)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0].code(), Code::MutMarkerMissing);
    assert_eq!(ds[0].fixes().len(), 1, "{:?}", ds[0]);
    assert!(ds[0].fixes()[0].safe(), "{:?}", ds[0]);
    assert_eq!(ds[1].code(), Code::MutMarkerMissing);
    assert!(ds[1].fixes().is_empty(), "{:?}", ds[1]);
    assert!(ds[1].help().is_some(), "{:?}", ds[1]);
}

#[test]
fn calling_unsettled_open_local_should_report_e0050_not_e0052() {
    // GIVEN locals bound to open `[]` elements and `None`
    // WHEN called as functions
    // THEN each reports E0050 (CannotInferAtUse) and never E0052
    let arr_src = "\
fn add(x: i64) -> i64 {
    x + 1
}

fn main() {
    let mut xs = []
    let f = xs[0]
    let _ = f(1)
    xs.push(add)
}
";
    let (program, ds) = checked(arr_src);
    assert!(program.is_none());
    assert!(
        ds.iter().all(|d| d.code() != Code::FunctionNotFound),
        "{ds:?}"
    );
    assert!(ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");

    let none_src = "\
fn main() {
    let a = None
    let _ = a()
}
";
    let (program, ds) = checked(none_src);
    assert!(program.is_none());
    assert!(ds.iter().any(|d| d.code() == Code::CannotInfer), "{ds:?}");
}

#[test]
fn indirect_call_should_reject_type_args_and_poisoned_receiver_field() {
    // GIVEN a local function value, a struct with a function field, and a broken receiver
    // WHEN called with explicit type arguments or through a failed receiver expression
    // THEN each call reports the expected error without panicking
    let src = "\
struct Boxed {
    f: (i64) -> i64
}

fn inc(x: i64) -> i64 {
    x + 1
}

fn main() {
    let f: (i64) -> i64 = inc
    let _ = f<i64>(1)
    let b = Boxed(f: inc)
    let _ = b.f<i64>(1)
    let _ = missing().f(1)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    let codes: Vec<_> = ds.iter().map(Diagnostic::code).collect();
    assert!(codes.contains(&Code::TypeArguments), "{ds:?}");
    assert!(codes.contains(&Code::FunctionNotFound), "{ds:?}");
}

#[test]
fn indirect_call_should_reject_labeled_and_mut_mismatch() {
    // GIVEN a function value with a `mut` parameter and a plain parameter
    // WHEN called with a label, a `mut` argument, and a mismatched argument
    // THEN the checker rejects the call with argument errors
    let src = "\
fn step(mut x: i64, y: i64) -> i64 {
    x += y
    x
}

fn main() {
    let mut n = 1
    let f: (mut i64, i64) -> i64 = step
    let _ = f(mut n, y: \"bad\")
    let _ = f(x: mut n, 1)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert!(!ds.is_empty(), "{ds:?}");
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn func_ref_should_reject_test_function_and_handle_generic_mismatch() {
    // GIVEN a `@test` function and a generic function
    // WHEN referenced as values with incompatible expected function types
    // THEN the `@test` reference is rejected and generic unification guards arity and modes
    let src = "\
@test
fn t() {}

fn id<T>(x: T) -> T {
    x
}

fn main() {
    let _ = t
    let _: (i64, i64) -> i64 = id
    let _: (mut i64) -> i64 = id
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    assert!(ds.iter().any(|d| d.code() == Code::CallToTest), "{ds:?}");
    assert!(ds.iter().any(|d| d.code() == Code::Mismatch), "{ds:?}");
}

#[test]
fn function_type_should_work_in_aliases_interfaces_and_bounds() {
    // GIVEN valid function types in aliases and interface requirements, and invalid bounds or
    // bare interface parameters
    // WHEN checked
    // THEN the valid program checks cleanly and the invalid one reports exact E0148 and E0147
    let valid = "\
interface Maker {
    type Item
    fn make(self, f: (Self.Item) -> Self.Item) -> Self.Item
}

type FnAlias = (i64, mut string, move i64) -> bool
type Higher = (FnAlias) -> unit

fn main() {}
";
    clean(valid);

    let invalid = "\
interface Maker {
    type Item
    fn make(self, f: (Self.Item) -> Self.Item) -> Self.Item
}

interface Wrap<T: Box<Self.Item>> {
    type Item
}

interface FnBound<T: Box<(Self.Item) -> Self.Item>> {
    type Item
}

struct Box<T> {
    value: T
}

interface BadIface {
    fn take(self, f: (Maker) -> unit)
}

fn bad_bound<T: (i64) -> i64>(x: T) -> T {
    x
}

fn main() {}
";
    let (program, ds) = checked(invalid);
    assert!(program.is_none());
    assert_eq!(
        errors(invalid, &ds),
        [
            (Code::NotAnInterface, (6, 19)),
            (Code::NotAnInterface, (10, 22)),
            (Code::InterfaceAsType, (19, 23)),
            (Code::NotAnInterface, (22, 17)),
        ],
        "{ds:?}"
    );
}

#[test]
fn function_value_should_reject_comparing_with_non_function() {
    // GIVEN a function value and an integer
    // WHEN compared with `<` and `==`
    // THEN `<` reports `Mismatch` (E0032) and `==` reports `CannotCompare` (E0047)
    let src = "\
fn f(x: i64) -> i64 {
    x
}

fn main() {
    let g: (i64) -> i64 = f
    let _ = g < 1
    let _ = 1 < g
    let _ = g == 1
    let _ = 1 == g
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    assert_eq!(
        errors(src, &ds),
        [
            (Code::Mismatch, (7, 15)),
            (Code::Mismatch, (8, 15)),
            (Code::CannotCompare, (9, 13)),
            (Code::CannotCompare, (10, 13)),
        ],
        "{ds:?}"
    );
}

#[test]
fn function_value_should_support_mut_and_move_calls_with_recursion_and_fields() {
    // GIVEN a struct holding a function field taking `mut` and `move` arguments
    // WHEN called recursively alongside a move-only value and an exiting argument
    // THEN the program checks cleanly
    let src = "\
struct Res: NoCopy {
    v: i64
}

struct Holder {
    cb: (mut i64, move Res) -> i64
}

fn consume(mut n: i64, move r: Res) -> i64 {
    n += r.v
    n
}

fn rec(n: i64, h: Holder, move r: Res) -> i64 {
    if n == 0 {
        return r.v
    }
    let mut xs = [1, 2]
    let _ = h.cb(mut xs[0], move r)
    let r2 = Res(v: n)
    rec(n - 1, h, move r2)
}

fn main() {
    let h = Holder(cb: consume)
    let r = Res(v: 3)
    let _ = rec(1, h, move r)
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn function_value_call_with_exiting_arg_should_check() {
    // GIVEN a function value and a helper that returns early inside an argument position
    // WHEN the function value is called with that exiting argument
    // THEN the checker accepts the call
    let src = "\
fn take(a: string, b: i64) -> i64 {
    b
}

fn run(flag: bool) -> i64 {
    let f: (string, i64) -> i64 = take
    let s = \"hello\"
    f(s, if flag { return 0 } else { 1 })
}

fn main() {
    let _ = run(true)
}
";
    let (program, ds) = checked(src);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn function_value_field_call_on_failed_receiver_should_report_poisoned_receiver() {
    // GIVEN a struct with a function field and a failed expression returning that struct
    // WHEN the function field is called through the failed expression
    // THEN only the receiver error is reported
    let src = "\
struct S {
    f: (i64) -> i64
}

fn make(x: i64) -> S {
    S(f: inc)
}

fn inc(x: i64) -> i64 {
    x + 1
}

fn main() {
    let _ = make(\"bad\").f(1)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::Mismatch);
}

#[test]
fn function_value_mut_non_place_should_report_e0169_without_param_name() {
    // GIVEN a function value with a `mut` parameter and a non-`mut` local inside another fn
    // WHEN called with `mut x`
    // THEN it reports E0169 at `x` without panicking on the missing parameter name
    let src = "\
fn inc(mut x: i64) {
    x += 1
}

fn caller(x: i64) {
    let f: (mut i64) -> unit = inc
    f(mut x)
}

fn main() {}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(
        errors(src, &ds),
        [(Code::MutArgumentNotPlace, (7, 11))],
        "{ds:?}"
    );
}

#[test]
fn function_value_generic_polymorphic_recursion_and_assoc_nesting_should_check() {
    // GIVEN valid higher-order generics with associated types and a polymorphically recursive fn
    // WHEN checked
    // THEN the valid program checks cleanly and the recursive one reports E0140 at the call
    let valid = "\
fn apply<T, U>(f: (T) -> U, x: T) -> U {
    f(x)
}

interface Transform {
    type Out
    fn run(self) -> Self.Out
}

struct FnBox<T> {
    f: (T) -> T
}

struct IntT: Transform {
    type Out = (i64) -> i64
    fn run(self) -> (i64) -> i64 {
        id
    }
}

fn id(x: i64) -> i64 {
    x
}

fn use_transform<T: Transform>(t: T) -> T.Out {
    t.run()
}

fn main() {
    let _ = apply(id, 1)
    let _ = use_transform(IntT())
    let _ = FnBox(f: id)
}
";
    clean(valid);

    let recursive = "\
fn wrap<T>(x: T) -> i64 {
    wrap<(T) -> T>(id_fn)
}

fn id_fn<T>(x: T) -> T {
    x
}

fn main() {
    let _ = wrap(1)
}
";
    let (program, ds) = checked(recursive);
    assert!(program.is_none());
    assert_eq!(
        errors(recursive, &ds),
        [(Code::InstantiationCycle, (2, 5))],
        "{ds:?}"
    );
}

#[test]
fn mut_param_unused_in_function_should_warn() {
    // GIVEN a function with an unused `mut` parameter and a `_` `mut` parameter
    // WHEN checked
    // THEN W0002 is reported for the named unused `mut` parameter only
    let src = "\
fn unused_mut(mut x: i64, mut _: i64) -> i64 {
    1
}

fn main() {
    let mut a = 1
    let mut b = 2
    let _ = unused_mut(mut a, mut b)
}
";
    let (program, ds) = checked(src);
    assert!(program.is_some(), "{ds:?}");
    assert!(
        ds.iter().any(|d| d.code() == Code::NeverReassigned),
        "{ds:?}"
    );
}

#[test]
fn parser_should_reject_malformed_function_type_lookalikes_in_expressions() {
    // GIVEN parenthesized expressions that resemble function types without `->`
    // WHEN parsed and checked separately
    // THEN each reports its exact error code and position
    let cases = [
        ("() == ()", (Code::Expected, (2, 14))),
        ("(mut x)", (Code::MutNotArgument, (2, 14))),
        ("(a, b)", (Code::Expected, (2, 15))),
        ("(a)", (Code::BindingNotFound, (2, 13))),
    ];
    for (expr, expected) in cases {
        let src = format!("fn main() {{\n    let _ = {expr}\n}}\n");
        let found = front_end_found(&src);
        assert_eq!(found, [expected], "{expr}: {found:?}");
    }
}

#[test]
fn optional_function_field_call_should_give_help_and_no_fix() {
    // GIVEN a struct with optional function fields of type `(() -> unit)?` and `(() -> unit)??`
    // WHEN called directly without unwrapping
    // THEN each reports E0058 with no fix and suggests `if let` unwrapping
    let src = "\
struct Button {
    on_click: (() -> unit)?
    double_click: (() -> unit)??
}

fn hi() {
    print(\"hi\")
}

fn main() {
    let b = Button(on_click: hi, double_click: Some(hi))
    b.on_click()
    b.double_click()
}
";
    let (program, ds) = check_with_prelude(src);
    assert!(program.is_none());
    assert_eq!(
        errors(src, &ds),
        [
            (Code::FieldNotMethod, (12, 7)),
            (Code::FieldNotMethod, (13, 7))
        ],
        "{ds:?}"
    );
    for (d, field) in ds.iter().zip(["on_click", "double_click"]) {
        assert!(d.fixes().is_empty(), "expected no fix for {field}: {d:?}");
        assert!(d.help().is_some(), "expected help for {field}: {d:?}");
    }
}

#[test]
fn open_generic_struct_should_allow_calling_function_field() {
    // GIVEN open generic structs holding function-typed fields, including behind `?.`
    // WHEN the function field is called before the struct's type parameter settles
    // THEN each program checks cleanly without E0050
    let cb_fixed = "\
struct Box<T> {
    xs: [T]
    cb: (i64) -> i64
}

fn inc(x: i64) -> i64 {
    x + 1
}

fn main() {
    let mut b = Box(xs: [], cb: inc)
    print(b.cb(1))
    b.xs.push(\"hi\")
}
";
    clean(cb_fixed);

    let cb_param = "\
struct Box<T> {
    cb: (T) -> T
}

fn id<T>(x: T) -> T {
    x
}

fn main() {
    let b = Box(cb: id)
    print(b.cb(1))
}
";
    clean(cb_param);

    let cb_optional = "\
struct Box<T> {
    xs: [T]
    cb: (i64) -> i64
}

fn inc(x: i64) -> i64 {
    x + 1
}

fn main() {
    let opt = Some(Box(xs: [], cb: inc))
    print(opt?.cb(1) ?? 0)
    if let b = opt {
        let mut b2 = b
        b2.xs.push(\"hi\")
    }
}
";
    let (program, ds) = check_with_prelude(cb_optional);
    assert!(ds.is_empty(), "{ds:?}");
    assert!(program.is_some());
}

#[test]
fn shadowed_function_value_with_type_args_should_report_single_e0137() {
    // GIVEN a local function value that shadows a non-generic top-level function
    // WHEN called with explicit type arguments
    // THEN it reports exactly one E0137 diagnostic
    let src = "\
fn inc(x: i64) -> i64 {
    x + 1
}

fn main() {
    let inc: (i64) -> i64 = inc
    print(inc<i64>(1))
}
";
    let (program, ds) = checked(src);
    assert!(program.is_none());
    assert_eq!(errors(src, &ds), [(Code::TypeArguments, (7, 14))], "{ds:?}");
}
