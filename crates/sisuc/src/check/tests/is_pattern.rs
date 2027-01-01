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
