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
