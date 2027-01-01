use std::fmt::Write as _;

use super::*;
use crate::check::moves::MOVE_STEPS;
use crate::mir::tests::assert_near_linear_at;

fn check_src(src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    crate::front_end::front_end(src)
}

// GIVEN an `if let` chain whose `else` block refers to a binding from the header
// WHEN the front end checks the program
// THEN it reports `E0033` for the unbound name
#[test]
fn let_chain_bindings_should_not_be_visible_in_else() {
    let src = "\
fn main() {
    let o: i64? = Some(1)
    if let a = o && a > 0 {
        print(a)
    } else {
        print(a)
    }
}";
    let (_, diags) = check_src(src);
    let codes: Vec<_> = diags.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::BindingNotFound], "{diags:?}");
}

// GIVEN move-only structs and enums used in `if` and `while` `let`-chains
// WHEN the move checker validates holds, partial moves, and loop-carried moves
// THEN illegal moves report `E0188` or `E0184`, and clearing clause bindings allows loop reuse
#[test]
fn let_chain_nocopy_should_enforce_holds_partial_moves_and_loop_moves() {
    let cases: &[(&str, &str, Vec<Code>)] = &[
        (
            "move held place in later clause",
            "\
struct Res: NoCopy { v: i64 }
enum Pair { Both(Res, Res); One(Res) }
fn check(p: Pair) -> bool { true }
fn f(move p: Pair) {
    if let Both(a, _) = p && check(move p) {
        print(a.v)
    }
}
fn main() {}",
            vec![Code::Overlap],
        ),
        (
            "move held place in body",
            "\
struct Res: NoCopy { v: i64 }
enum Pair { Both(Res, Res); One(Res) }
fn consume(p: Pair) {}
fn f(move p: Pair) {
    if let Both(a, _) = p && true {
        consume(move p)
    }
}
fn main() {}",
            vec![Code::Overlap],
        ),
        (
            "read conditionally moved place in else",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(cond: bool, move opt: Res?) {
    if cond && let Some(r) = move opt {
        consume(move r)
    } else {
        print(opt == None)
    }
}
fn main() {}",
            vec![Code::UseAfterMove],
        ),
        (
            "read conditionally moved place after if",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(cond: bool, move opt: Res?) {
    if cond && let Some(r) = move opt {
        consume(move r)
    }
    print(opt == None)
}
fn main() {}",
            vec![Code::UseAfterMove],
        ),
        (
            "move outer local in while let chain",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(cond: bool, move outer: Res?) {
    while cond && let Some(r) = move outer {
        consume(move r)
    }
}
fn main() {}",
            vec![Code::UseAfterMove],
        ),
        (
            "positive control clears clause bindings in while let chain",
            "\
struct Res: NoCopy { v: i64 }
fn make() -> Res? { None }
fn consume(r: Res) {}
fn f(cond: bool) {
    while cond && let Some(x) = make() {
        consume(move x)
    }
}
fn main() {}",
            vec![],
        ),
    ];
    for (label, src, want) in cases {
        let (_, diags) = check_src(src);
        let got: Vec<_> = diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, *want, "{label}: {diags:?}");
    }
}

// GIVEN invalid `if` and `while` `let`-chain constructs
// WHEN the front end checks each program
// THEN each program reports the expected diagnostic code at the expected span
#[test]
fn let_chain_invalid_uses_should_report_expected_codes() {
    let rows: &[(&str, &str, Code, &str)] = &[
        (
            "or after let",
            "fn f(o: i64?, flag: bool) { if let x = o || flag { } }\nfn main() {}",
            Code::LetChainOr,
            "||",
        ),
        (
            "or before let",
            "fn f(o: i64?, flag: bool) { if flag || let x = o { } }\nfn main() {}",
            Code::LetChainOr,
            "||",
        ),
        (
            "earlier or mixed with later let",
            "fn f(a: bool, b: bool, o: i64?) { if a || b && let x = o { } }\nfn main() {}",
            Code::LetChainOr,
            "||",
        ),
        (
            "or in while header",
            "fn f(o: i64?, flag: bool) { while let x = o || flag { } }\nfn main() {}",
            Code::LetChainOr,
            "||",
        ),
        (
            "all-irrefutable if let chain",
            "enum W { One(i64) }\nfn f(w1: W, w2: W) { if let One(a) = w1 && let One(b) = w2 { print(a + b) } }\nfn main() {}",
            Code::AlwaysMatches,
            "One(a) = w1 && let One(b)",
        ),
        (
            "all-irrefutable while let chain",
            "enum W { One(i64) }\nfn f(w1: W, w2: W) { while let One(a) = w1 && let One(b) = w2 { break } }\nfn main() {}",
            Code::AlwaysMatches,
            "One(a) = w1 && let One(b)",
        ),
        (
            "bare name on non-optional inside let chain",
            "fn f(flag: bool) { if flag && let x = 5 { print(x) } }\nfn main() {}",
            Code::UnwrapNeedsOptional,
            "5",
        ),
        (
            "let inside parentheses",
            "fn f(o: i64?) { if (let x = o) { } }\nfn main() {}",
            Code::Expected,
            "let",
        ),
        (
            "let under unary not",
            "fn f(o: i64?) { if !let x = o { } }\nfn main() {}",
            Code::Expected,
            "let",
        ),
        (
            "let in match guard",
            "fn f(o: i64?) -> i64 { match 1 { n if let x = o => n\n _ => 0 } }\nfn main() {}",
            Code::Expected,
            "let",
        ),
    ];
    for (label, src, code, needle) in rows {
        let (_, diags) = check_src(src);
        assert!(
            !diags.is_empty(),
            "{label}: expected diagnostic {code:?}, got none"
        );
        let first = &diags[0];
        assert_eq!(first.code(), *code, "{label}: {diags:?}");
        let got = &src[first.span().start()..first.span().end()];
        assert!(
            got.contains(needle) || needle.contains(got),
            "{label}: expected span covering `{needle}`, got `{got}` ({diags:?})"
        );
    }
}

// GIVEN a multi-clause `let`-chain binding a `Result` (`T | E`) with a bare name or `_`
// WHEN the front end checks the program
// THEN each `Result` binding reports `E0131` with a label and no duplicate generic `E0131`
#[test]
fn let_chain_result_binding_should_report_plain_result_without_duplicate() {
    let cases = [
        (
            "if let bare name on result",
            "fn main() {\n    let r: i64 | string = Ok(42)\n    if let x = r && true { print(x) }\n}",
            1,
        ),
        (
            "while let bare name on result",
            "fn main() {\n    let r: i64 | string = Ok(42)\n    while let x = r && true { break }\n}",
            1,
        ),
        (
            "if let wildcard on result before cond",
            "fn connect(n: i64) -> i64 | string { Ok(n) }\nfn main() {\n    if let _ = connect(0) && true { }\n}",
            1,
        ),
        (
            "if cond then let wildcard on result",
            "fn connect(n: i64) -> i64 | string { Ok(n) }\nfn main() {\n    let ready = true\n    if ready && let _ = connect(0) { }\n}",
            1,
        ),
        (
            "two result bare bindings in one chain",
            "fn main() {\n    let r1: i64 | string = Ok(1)\n    let r2: i64 | string = Ok(2)\n    if let a = r1 && let b = r2 { print(a); print(b) }\n}",
            2,
        ),
    ];
    for (label, src, want_count) in cases {
        let (_, diags) = check_src(src);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        let codes: Vec<_> = errors.iter().map(|d| d.code()).collect();
        assert_eq!(
            codes,
            vec![Code::AlwaysMatches; want_count],
            "{label}: {diags:?}"
        );
        for diag in errors {
            assert!(diag.label().is_some(), "{label}: {diags:?}");
        }
    }
}

// GIVEN `n`-clause `if let` chains
// WHEN the move checker analyzes them
// THEN `MOVE_STEPS` scales near-linearly with `n`
#[test]
fn let_chain_move_checker_should_scale_near_linearly() {
    let measure = |n: usize| {
        let mut src = String::from(
            "struct Res: NoCopy { v: i64 }\nfn make() -> Res? { None }\nfn main() {\n    if ",
        );
        for i in 0..n {
            if i > 0 {
                src.push_str(" && ");
            }
            let _ = write!(src, "let Some(x{i}) = make()");
        }
        src.push_str(" {\n        print(x0.v)\n    }\n}");
        let parsed = parse_ok(&src);
        let prelude = prelude_program(PRELUDE_SOURCE);
        MOVE_STEPS.set(0);
        let (_, diags) = check(&parsed, &prelude, &src, &[]);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "n={n}: {errors:?}");
        MOVE_STEPS.get()
    };
    assert_near_linear_at(16, measure);
}

// GIVEN recursive functions with `let`-chains in `if` headers
// WHEN the recursion checker runs
// THEN short-circuited later clauses do not emit `W0010`, while unconditional recursion does
#[test]
fn let_chain_recursion_should_respect_short_circuiting() {
    let cases: &[(&str, &str, bool)] = &[
        (
            "short-circuited later clause",
            "\
fn f(n: i64) -> i64? {
    if n > 0 && let x = f(n - 1) {
        Some(x + 1)
    } else {
        None
    }
}
fn main() { print(f(1) == None) }",
            false,
        ),
        (
            "unconditional recursion in first clause",
            "\
fn g(n: i64) -> i64? {
    if g(n - 1) == None && n > 0 {
        Some(1)
    } else {
        None
    }
}
fn main() { print(g(1) == None) }",
            true,
        ),
        (
            "unconditional recursion after irrefutable first clause",
            "\
enum Wrap {
    One(i64)
}
fn k(w: Wrap, n: i64) -> i64 {
    if let One(_) = w && k(w, n - 1) > 0 {
        1
    } else {
        2
    }
}
fn main() { print(k(Wrap.One(1), 1)) }",
            true,
        ),
        (
            "recursion in both then and else after refutable clause",
            "\
fn m(n: i64, o: i64?) -> i64 {
    if n > 0 && let x = o {
        m(n - 1, Some(x))
    } else {
        m(n - 1, o)
    }
}
fn main() { print(m(1, Some(2))) }",
            true,
        ),
    ];
    for (label, src, expect_w0010) in cases {
        let (_, diags) = check_src(src);
        let got = diags
            .iter()
            .any(|d| d.code() == Code::UnconditionalRecursion);
        assert_eq!(got, *expect_w0010, "{label}: {diags:?}");
    }
}

// GIVEN multi-clause `if let` chains returning `.Variant` inside generic calls
// WHEN the checker ranks and guides contextual members
// THEN bindings stay in scope and `.Variant` resolves from the sibling argument
#[test]
fn let_chain_in_generic_call_should_guide_dot_variant() {
    let src = "\
enum Kind {
    Plus
    Minus
}
fn pair<T>(a: T, b: T) -> [T] {
    [a, b]
}
fn main() {
    let o: i64? = Some(2)
    let p: i64? = Some(3)
    let xs = pair(if let a = o && a > 0 { let _ = a; .Minus } else { .Plus }, Kind.Plus)
    let ys = pair(if let Some(a) = o && let Some(b) = p { let _ = a + b; .Minus } else { .Plus }, Kind.Plus)
    print(xs.len() + ys.len())
}";
    let (_, diags) = check_src(src);
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covers jump, move, diverging, and failed-while let-chain cases"
)]
fn let_chain_should_handle_jumps_moves_diverging_clauses_and_failed_while_body() {
    let cases: &[(&str, &str, Vec<Code>)] = &[
        (
            "jump in later cond clause",
            "\
fn f(o: i64?) -> i64 {
    if let a = o && return a {
        0
    } else {
        1
    }
}
fn main() { print(f(Some(1))) }",
            vec![],
        ),
        (
            "move-only optional field held in let chain",
            "\
struct Res: NoCopy { v: i64 }
struct Holder: NoCopy { opt: Res? }
fn f(h: Holder, c: bool) {
    if let Some(r) = h.opt && c {
        print(r.v)
    }
}
fn main() {}",
            vec![],
        ),
        (
            "diverging then with move in clause",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(cond: bool, move opt: Res?) {
    if let Some(r) = move opt && cond {
        consume(move r)
        return
    } else {
        print(opt == None)
    }
}
fn main() {}",
            vec![Code::UseAfterMove],
        ),
        (
            "multiple refutable clauses move then touch same local",
            "\
struct Res: NoCopy { v: i64 }
fn check(r: Res) -> bool { true }
fn f(move r: Res, o: i64?) -> i64 {
    if check(move r) && let x = o {
        x
    } else {
        r.v
    }
}
fn main() {}",
            vec![Code::UseAfterMove],
        ),
        (
            "move inside block clause of let chain",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(move r: Res, o: i64?) -> i64 {
    if { consume(move r); true } && let x = o && x > 0 {
        x
    } else {
        0
    }
}
fn main() {}",
            vec![],
        ),
        (
            "reassign after move in later clause",
            "\
struct Res: NoCopy { v: i64 }
fn consume(r: Res) {}
fn f(move r: Res, o: i64?) -> i64 {
    let mut m = move r
    if { consume(move m); true } && { m = Res(v: 2); true } && let x = o {
        x + m.v
    } else {
        0
    }
}
fn main() {}",
            vec![],
        ),
        (
            "failed body in while let chain",
            "\
fn f(c: bool, o: i64?) {
    while c && let x = o {
        let _ = x + missing
    }
}
fn main() {}",
            vec![Code::BindingNotFound],
        ),
        (
            "wrong break value in while let chain",
            "\
fn f(c: bool, o: i64?) {
    while c && let x = o {
        let _ = x
        break 1
    }
}
fn main() {}",
            vec![Code::BreakValueNotLoop],
        ),
        (
            "flatten unparenthesized and before let clause",
            "\
fn f(a: bool, b: bool, o: i64?) -> i64 {
    if a && b && let x = o { x } else { 0 }
}
fn main() { print(f(true, true, Some(1))) }",
            vec![],
        ),
    ];
    for (label, src, want) in cases {
        let (_, diags) = check_src(src);
        let got: Vec<_> = diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(&got, want, "{label}: {diags:?}");
    }
}

// GIVEN a multi-clause `if let` chain in a generic call argument whose `then` block binds a
// local from the chain bindings
// WHEN the front end checks and lowers the program
// THEN it emits no diagnostics and `mir::certify` accepts every function
#[test]
fn let_chain_in_generic_call_should_share_bindings_with_then_block() {
    let cases: &[(&str, &str)] = &[
        (
            "two let clauses with local statement in then",
            "\
enum Kind { Plus; Minus }
fn pair<T>(a: T, _b: T) -> T { a }
fn pick(o: i64?, p: i64?) -> Kind {
    pair(
        if let a = o && let b = p {
            let s = a + b
            if s == 30 { .Minus } else { .Plus }
        } else {
            .Plus
        },
        Kind.Plus
    )
}
fn main() {
    match pick(Some(10), Some(20)) {
        Kind.Minus => print(\"minus\")
        Kind.Plus => print(\"plus\")
    }
}",
        ),
        (
            "cond clause between let clauses with local statement in then",
            "\
enum Kind { Plus; Minus }
fn pair<T>(a: T, _b: T) -> T { a }
fn pick(o: i64?, p: i64?) -> Kind {
    pair(
        if let a = o && a > 0 && let b = p {
            let s = a + b
            if s == 30 { .Minus } else { .Plus }
        } else {
            .Plus
        },
        Kind.Plus
    )
}
fn main() {
    match pick(Some(10), Some(20)) {
        Kind.Minus => print(\"minus\")
        Kind.Plus => print(\"plus\")
    }
}",
        ),
        (
            "nested multi-clause let chains in generic call argument",
            "\
enum Kind { Plus; Minus }
fn pair<T>(a: T, _b: T) -> T { a }
fn pick(o: i64?, p: i64?, q: i64?) -> Kind {
    pair(
        if let a = o && let b = p {
            let s = a + b
            if let c = q && c > 0 {
                let total = s + c
                if total == 35 { .Minus } else { .Plus }
            } else {
                .Plus
            }
        } else {
            .Plus
        },
        Kind.Plus
    )
}
fn main() {
    match pick(Some(10), Some(20), Some(5)) {
        Kind.Minus => print(\"minus\")
        Kind.Plus => print(\"plus\")
    }
}",
        ),
    ];
    for (label, src) in cases {
        let (program, diags) = check_src(src);
        assert!(
            diags.is_empty(),
            "{label}: unexpected diagnostics: {diags:?}"
        );
        let program = program.expect("program should type-check");
        drop(crate::mir::build(&program));
    }
}

// GIVEN a multi-clause `if let` chain in a generic call argument whose `else` block reads a
// header binding
// WHEN the front end checks the program
// THEN it reports `E0033` for the unbound name
#[test]
fn let_chain_else_in_generic_call_should_not_see_header_bindings() {
    let else_src = "\
enum Kind { Plus; Minus }
fn pair<T>(a: T, _b: T) -> T { a }
fn pick(o: i64?, p: i64?) -> Kind {
    pair(
        if let a = o && let b = p {
            let s = a + b
            if s == 30 { .Minus } else { .Plus }
        } else {
            print(a)
            Kind.Plus
        },
        Kind.Plus
    )
}
fn main() {}";
    let (_, diags) = check_src(else_src);
    let codes: Vec<_> = diags.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::BindingNotFound], "{diags:?}");
}

// GIVEN a standalone multi-clause `if let` chain in a scope with ambiguous methods
// WHEN branch ordering inspects the `then` block
// THEN it sees the header bindings without emitting `E0033`
#[test]
fn let_chain_with_ambiguous_method_should_see_header_bindings_during_pick_wait() {
    let src = "\
interface Tag1 { fn tag(self) -> i64 }
interface Tag2 { fn tag(self) -> i64 }
struct A { x: i64 }
struct B { x: i64 }
extend A: Tag1 { fn tag(self) -> i64 { self.x } }
extend B: Tag2 { fn tag(self) -> i64 { self.x } }
fn f(o: A?, p: i64?) -> i64 {
    let r = if let a = o && let b = p {
        let s = b + 1
        let _s = s
        a.tag()
    } else {
        B(x: 0).tag()
    }
    r
}
fn main() { print(f(Some(A(x: 1)), Some(2))) }";
    let (program, diags) = check_src(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
    let program = program.expect("program should type-check");
    drop(crate::mir::build(&program));
}
