use super::*;

// GIVEN invalid `is` expressions covering chaining, precedence, negation, bindings,
// irrefutable patterns, non-matchable types, const, and label clash
// WHEN the front end checks each program
// THEN each program reports the expected diagnostic code, span, and fix presence
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covers all invalid `is` cases together"
)]
fn is_pattern_invalid_uses_should_report_expected_codes() {
    // Each row: (label, source, expected code, underlined text, has_safe_fix)
    let rows: &[(&str, &str, Code, &str, bool)] = &[
        (
            "eq chain into is",
            "fn main() { let _ = 1 == 1 is true }",
            Code::EqualityChain,
            "is",
            false,
        ),
        (
            "lt chain into is",
            "fn main() { let _ = 1 < 2 is true }",
            Code::EqualityChain,
            "is",
            false,
        ),
        (
            "is chain into eq",
            "fn main() { let _ = true is true == true }",
            Code::EqualityChain,
            "==",
            false,
        ),
        (
            "is chain into lt",
            "fn main() { let _ = 1 is 1 < 2 }",
            Code::EqualityChain,
            "<",
            false,
        ),
        (
            "is chain into is",
            "fn main() { let _ = true is true is false }",
            Code::EqualityChain,
            "is",
            false,
        ),
        (
            "plus after is",
            "fn main() { let _ = 1 is 1 + 2 }",
            Code::Expected,
            "+",
            false,
        ),
        (
            "coalesce after is",
            "fn main() { let _ = true is true ?? false }",
            Code::Expected,
            "??",
            false,
        ),
        (
            "bitwise mix on is lhs",
            "fn main() { let _ = 1 + 2 & 3 is 0 }",
            Code::NeedsParentheses,
            "&",
            false,
        ),
        (
            "negated non-bool is",
            "fn main() { let o: i64? = None; let _ = !o is None }",
            Code::Mismatch,
            "o",
            true,
        ),
        (
            "negated nocopy optional is",
            "struct H: NoCopy { v: i64 }\nfn main() { let h: H? = None; let _ = !h is None }",
            Code::Mismatch,
            "h",
            true,
        ),
        (
            "parenthesized negated optional is",
            "fn main() { let o: i64? = None; let _ = (!o) is None }",
            Code::Mismatch,
            "o",
            false,
        ),
        (
            "binding in is",
            "fn main() { let o: i64? = Some(1); let _ = o is Some(v) }",
            Code::BindingInIs,
            "v",
            false,
        ),
        (
            "misspelled variant in is",
            "enum S { Idle; Busy }\nfn main() { let _ = S.Idle is Idl }",
            Code::BindingInIs,
            "Idl",
            false,
        ),
        (
            "wildcard is irrefutable",
            "fn main() { let _ = 1 is _ }",
            Code::AlwaysMatches,
            "_",
            false,
        ),
        (
            "exhaustive or is irrefutable",
            "fn main() { let o: i64? = None; let _ = o is Some(_) | None }",
            Code::AlwaysMatches,
            "Some(_) | None",
            false,
        ),
        (
            "non-matchable scrutinee",
            "struct P { x: i64 }\nfn main() { let _ = P(x: 1) is _ }",
            Code::CannotMatch,
            "P(x: 1)",
            false,
        ),
        (
            "is in const",
            "const B: bool = 1 is 1\nfn main() {}",
            Code::ConstantNotKnown,
            "1 is 1",
            false,
        ),
        (
            "label clash with is",
            "fn main() { outer: loop { break outer is 1 } }",
            Code::LabelClash,
            "outer is",
            false,
        ),
    ];
    for &(label, src, code, text, want_safe_fix) in rows {
        let ds = crate::front_end::front_end(src).1;
        assert_eq!(ds.len(), 1, "{label}: {ds:?}");
        let d = &ds[0];
        assert_eq!(d.code(), code, "{label}: {d:?}");
        assert_eq!(
            &src[d.span().range()],
            text,
            "{label}: wrong span {:?}",
            d.span()
        );
        let has_safe_fix = d.fixes().iter().any(Fix::safe);
        assert_eq!(has_safe_fix, want_safe_fix, "{label}: safe fix mismatch");
    }
}

// GIVEN `is` expressions joined with `None` in generic calls, array literals, and `if` branches
// WHEN the front end checks each program
// THEN each program checks cleanly with `bool?` join semantics
#[test]
fn is_pattern_should_join_with_none_in_generic_calls_and_joins() {
    let rows = [
        (
            "generic pair is then none",
            "fn pair<T>(a: [T], b: [T]) -> i64 { a.len() + b.len() }\n\
             fn main() { print(pair([1 is 1], [None])) }",
        ),
        (
            "generic pair none then is",
            "fn pair<T>(a: [T], b: [T]) -> i64 { a.len() + b.len() }\n\
             fn main() { print(pair([None], [1 is 1])) }",
        ),
        (
            "array literal is and none",
            "fn main() { let xs = [1 is 1, None]\nprint(xs.len()) }",
        ),
        (
            "if join is and none",
            "fn main() { let v = if true { 1 is 1 } else { None }\nprint(v.to_string()) }",
        ),
    ];
    for (label, src) in rows {
        let (program, ds) = crate::front_end::front_end(src);
        assert!(program.is_some(), "{label}: {ds:?}");
        assert!(ds.is_empty(), "{label}: {ds:?}");
    }
}

#[test]
fn is_pattern_should_handle_open_vars_optional_enum_hint_interp_and_generic_picks() {
    // Open `Any` negation unifies the operand with `bool`.
    let (neg_prog, neg_open) =
        crate::front_end::front_end("fn main() { let xs = []; let _ = !xs[0] is true }");
    assert!(neg_prog.is_some(), "{neg_open:?}");
    assert!(neg_open.is_empty(), "{neg_open:?}");

    // Open var scrutinee skips `always_matches`.
    let (_, open_scrut) =
        crate::front_end::front_end("fn main() { let xs = []; let _ = xs[0] is 1 }");
    assert!(open_scrut.is_empty(), "{open_scrut:?}");

    // Open var in `if let` skips `always_matches` and reports `CannotInfer`.
    let (_, open_let) =
        crate::front_end::front_end("fn main() { let xs = []; if let _ = xs[0] {} }");
    assert!(
        open_let.iter().any(|d| d.code() == Code::CannotInfer),
        "{open_let:?}"
    );

    // Misspelled variant inside `Option<Enum>` produces `BindingInIs`.
    let (_, opt_hint) = crate::front_end::front_end(
        "enum S { Idle; Busy }\nfn main() { let s: S? = Some(S.Idle); let _ = s is idl }",
    );
    assert!(
        opt_hint.iter().any(|d| d.code() == Code::BindingInIs),
        "{opt_hint:?}"
    );

    // Parenthesized `is` inside string interpolation covers `is_parenthesized`.
    let (interp_prog, interp_ds) =
        crate::front_end::front_end("fn main() { print(\"{(1 is 1)}\") }");
    assert!(interp_prog.is_some(), "{interp_ds:?}");
    assert!(interp_ds.is_empty(), "{interp_ds:?}");

    // Generic pick calls cover `is_pick_neutral`, `is_pure_pick_wait`, and `takes_member_mode`.
    let (pick_prog, pick_ds) = crate::front_end::front_end(
        "enum K { A; B }\n\
         fn pair<T>(_a: T, _b: T) -> i64 { 0 }\n\
         fn main() {\n\
             let o: i64? = Some(1)\n\
             let p: i64? = Some(2)\n\
             let _ = pair(if let a = o { let _ = a; None } else { None }, 1 is 1)\n\
             let _ = pair(if let a = o && let b = p { if a + b > 0 { None } else { None } } else { None }, 1 is 1)\n\
             let _ = pair(if true { None } else { None }, 1 is 1)\n\
             let _ = pair(if o is Some(_) { None } else { None }, true)\n\
             let _ = pair(if let a = o && a > 0 { None } else { None }, true)\n\
             let _ = pair(if true { None } else { None }, true)\n\
             let _ = pair(o is Some(_), true)\n\
             let _ = pair(.A, K.B)\n\
         }",
    );
    assert!(pick_prog.is_some(), "{pick_ds:?}");
    let pick_errors: Vec<_> = pick_ds
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(pick_errors.is_empty(), "{pick_errors:?}");
}
