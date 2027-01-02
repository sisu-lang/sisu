//! Stage 2 body-local inference: a `let` without a type keeps its open variables until a later
//! use settles them, or reports at the value when no use settles them.

use super::*;
use crate::diagnostic::{CannotInferUseHelp, Expected, Literal, MismatchOrigin};

/// Checks `src` with no error diagnostics and finds `function` in the typed tree. Returns the
/// type of the first local named `name`, formatted as diagnostics write types.
pub(in crate::check) fn local_type(src: &str, function: &str, name: &str) -> String {
    let (program, ds) = checked(src);
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "unexpected errors in {src}:\n{errors:?}");
    let program = program.expect("a program without errors should produce tir");
    let func = (program.functions.iter())
        .find(|f| f.name == function)
        .unwrap_or_else(|| panic!("the program should define `{function}`"));
    let local = (func.locals.iter())
        .find(|l| l.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("`{function}` should have local `{name}`"));
    program.type_name(local.ty)
}

#[test]
fn warning_should_read_the_settled_type() {
    judge_unused();
    // GIVEN a `let` whose variable settles after a `print` or an unused-value expression
    // WHEN `sisu check` runs on each program
    // THEN warnings read the settled type, with no false W0013 and with W0004 naming `u8`
    let shown = "struct Point {\n    x: i64\n}\nfn main() {\n    let mut v = []\n    print(v)\n    v.push(Point(x: 1))\n    print(v.len())\n}\n";
    let ds = diags(shown);
    assert!(ds.is_empty(), "expected no warnings, found {ds:?}");
    assert_eq!(local_type(shown, "main", "v"), "[Point]");

    let unused = "fn main() {\n    let n = 2\n    n\n    let b: u8 = n\n    print(b)\n}\n";
    let ds = diags(unused);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(at(unused, ds[0].span()), (3, 5));
    let expected: Diagnostic = DiagnosticKind::UnusedValue {
        ty: "u8".to_string(),
        at: ds[0].span(),
        arm: false,
        sites: vec![(ds[0].span(), false)],
        lazy: None,
    }
    .into();
    assert_eq!(ds[0], expected);
}

#[test]
fn no_settling_use_should_report_at_the_value() {
    // GIVEN an open `let` or generic call with no settling use
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0050 at the value with the expected diagnostic fields
    let none_src = "fn main() {\n    let x = None\n}\n";
    let d = diagnostic(none_src, Code::CannotInfer, (2, 13, "None"), &[]);
    let expected: Diagnostic = DiagnosticKind::CannotInfer {
        literal: Literal::None,
        binding: Some("x".to_string()),
        at: d.span(),
    }
    .into();
    assert_eq!(d, expected);

    let call_none_src = "fn none<T>() -> T? {\n    None\n}\nfn main() {\n    let x = none()\n}\n";
    let d = diagnostic(call_none_src, Code::CannotInfer, (5, 13, "none"), &[]);
    let expected: Diagnostic = DiagnosticKind::CannotInferParam {
        param: "T".to_string(),
        callee: "none".to_string(),
        example: "none<...>(...)".to_string(),
        at: d.span(),
        in_result: true,
    }
    .into();
    assert_eq!(d, expected);

    let len_of_src =
        "fn len_of<T>(xs: [T]) -> i64 {\n    xs.len()\n}\nfn main() {\n    let x = len_of([])\n}\n";
    let d = diagnostic(len_of_src, Code::CannotInfer, (5, 13, "len_of"), &[]);
    let expected: Diagnostic = DiagnosticKind::CannotInferParam {
        param: "T".to_string(),
        callee: "len_of".to_string(),
        example: "len_of<...>(...)".to_string(),
        at: d.span(),
        in_result: false,
    }
    .into();
    assert_eq!(d, expected);
}

#[test]
fn conversion_should_not_cross_a_let() {
    // GIVEN `let x = [1]`, then `let y: [i64?] = x`, then `print(y.len())`
    // WHEN `sisu check` runs on it
    // THEN it reports one E0032 at `x` expecting `[i64?]` and finding `[i64]`
    let src = "fn main() {\n    let x = [1]\n    let y: [i64?] = x\n    print(y.len())\n}\n";
    let d = diagnostic(src, Code::Mismatch, (3, 21, "x"), &[(3, 12)]);
    let origin_at = d.secondary()[0].0;
    let expected: Diagnostic = DiagnosticKind::Mismatch {
        want: Expected::Types(vec!["[i64?]".to_string()]),
        got: "[i64]".to_string(),
        at: d.span(),
        origin: Some(MismatchOrigin::Declared {
            at: origin_at,
            ty: "[i64?]".to_string(),
        }),
        fix: None,
        optional_unwrap: OptionalUnwrap::None,
        layers: false,
        same_iterator_name: false,
    }
    .into();
    assert_eq!(d, expected);
}

#[test]
fn closed_int_should_stay_rejected() {
    // GIVEN a local holding a closed `Int` used beside `f64`, `string`, or negated under `f64`
    // WHEN `sisu check` runs on each program
    // THEN each stays rejected with E0032, and assigning to `f64` after `n / 2` offers `f64(n)`
    let float_op_rows = [
        (
            "closed Int plus f64",
            "fn main() {\n    let n = 7\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            vec![(2, 13), (3, 11), (3, 15)],
            (2, 13, "7", "7.0"),
        ),
        (
            "closed Int element times f64",
            "fn main() {\n    let xs = [1, 2]\n    print(xs[0] * 1.5)\n}\n",
            (3, 17, "*"),
            vec![(2, 15), (3, 11), (3, 19)],
            (2, 15, "1", "1.0"),
        ),
    ];
    for (row, src, pos, secondary, edit) in float_op_rows {
        let d = diagnostic_row(row, src, Code::Mismatch, pos, &secondary);
        assert_eq!(
            fixes(src, &d),
            [(false, vec![(edit.0, edit.1, edit.2, edit.3.to_string())])],
            "row `{row}`"
        );
    }

    let rows = [
        (
            "closed Int into string",
            "fn main() {\n    let n = 2\n    let s: string = n\n    print(s)\n}\n",
            (3, 21, "n"),
            vec![(3, 12)],
        ),
        (
            "negated closed Int into f64",
            "fn main() {\n    let n = 7\n    let f: f64 = -n\n    print(f)\n}\n",
            (3, 18, "-n"),
            vec![(3, 12)],
        ),
    ];
    for (row, src, pos, secondary) in rows {
        diagnostic_row(row, src, Code::Mismatch, pos, &secondary);
    }

    let division_then_float =
        "fn main() {\n    let n = 7\n    print(n / 2)\n    let f: f64 = n\n    print(f)\n}\n";
    let d = diagnostic(
        division_then_float,
        Code::Mismatch,
        (4, 18, "n"),
        &[(4, 12)],
    );
    let origin_at = d.secondary()[0].0;
    let expected: Diagnostic = DiagnosticKind::Mismatch {
        want: Expected::Types(vec!["f64".to_string()]),
        got: "i64".to_string(),
        at: d.span(),
        origin: Some(MismatchOrigin::Declared {
            at: origin_at,
            ty: "f64".to_string(),
        }),
        fix: None,
        optional_unwrap: OptionalUnwrap::None,
        layers: false,
        same_iterator_name: false,
    }
    .into();
    assert_eq!(d, expected);
    assert_eq!(fixes(division_then_float, &d), []);
}

#[test]
fn array_literal_write_should_reject_incompatible_elements_and_later_uses() {
    // GIVEN an open local written with an array literal whose elements or later uses disagree
    // WHEN `sisu check` runs on each program
    // THEN each reports E0032
    let rows = [
        (
            "typed read disagrees with assigned array literal",
            "fn main() {\n    let mut r = []\n    r = [1]\n    let t: [string] = r\n    print(t.len())\n}\n",
            (4, 23, "r"),
        ),
        (
            "push disagrees with assigned array literal",
            "fn main() {\n    let mut r = []\n    r = [1]\n    r.push(\"a\")\n    print(r.len())\n}\n",
            (4, 12, "\"a\""),
        ),
        (
            "heterogeneous array literal pushed to empty array",
            "fn main() {\n    let mut v = []\n    v.push([1, \"a\"])\n    let y: [[string]] = v\n    print(y.len())\n}\n",
            (3, 12, "["),
        ),
        (
            "heterogeneous array literal assigned to open None",
            "fn main() {\n    let mut x = None\n    x = [1, \"a\"]\n    let y: [u8]? = x\n    print(y ?? [])\n}\n",
            (3, 9, "["),
        ),
        (
            "typed read disagrees with assigned optional array literal",
            "fn main() {\n    let mut r = [None]\n    r = [Some(1)]\n    let t: [string?] = r\n    print(t.len())\n}\n",
            (4, 24, "r"),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::Mismatch, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
    }
}

#[test]
fn binding_pattern_should_settle_nothing() {
    // GIVEN `let x = None`, then `match x { Some(y) => print(1); _ => print(2) }`
    // WHEN `sisu check` runs on it
    // THEN it reports one E0050 at `None`
    let src = "fn main() {\n    let x = None\n    match x {\n        Some(y) => print(1)\n        _ => print(2)\n    }\n}\n";
    let d = diagnostic(src, Code::CannotInfer, (2, 13, "None"), &[]);
    let expected: Diagnostic = DiagnosticKind::CannotInfer {
        literal: Literal::None,
        binding: Some("x".to_string()),
        at: d.span(),
    }
    .into();
    assert_eq!(d, expected);
}

#[test]
fn method_should_settle_an_int_receiver() {
    with_prelude();
    // GIVEN `let xs = [1, 2, 3]`, `print(xs.sum())`, `let ys: [u8] = xs`, `print(ys.len())`
    // WHEN `sisu check` runs on it
    // THEN `xs` settles to `[i64]` and the `let ys: [u8] = xs` line reports one E0032 at `xs`
    let valid = "fn main() {\n    let xs = [1, 2, 3]\n    print(xs.sum())\n}\n";
    assert_eq!(local_type(valid, "main", "xs"), "[i64]");

    let src = "fn main() {\n    let xs = [1, 2, 3]\n    print(xs.sum())\n    let ys: [u8] = xs\n    print(ys.len())\n}\n";
    let (program, ds) = checked(src);
    assert!(program.is_none(), "expected error, got {ds:?}");
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::Mismatch);
    assert_eq!(at(src, errors[0].span()), (4, 20));
    assert_eq!(&src[errors[0].span().range()], "xs");
}

#[test]
fn optional_receiver_should_need_unwrapping() {
    // GIVEN `let x = None`, then a method call or field access on `x`
    // WHEN `sisu check` runs on each program
    // THEN each reports only E0062 at `x` with unwrap help, no fix, and no E0050
    let rows = [
        (
            "method call on open None",
            "fn main() {\n    let x = None\n    print(x.len())\n}\n",
            (3, 11, "x"),
        ),
        (
            "field access on open None",
            "fn main() {\n    let x = None\n    print(x.size)\n}\n",
            (3, 11, "x"),
        ),
    ];
    for (row, src, pos) in rows {
        let d = diagnostic_row(row, src, Code::MayBeNone, pos, &[]);
        assert!(d.help().is_some(), "row `{row}` should have unwrap help");
        assert!(d.fixes().is_empty(), "row `{row}` should have no fix");
    }
}

#[test]
fn conversion_should_settle_an_int_to_i64() {
    // GIVEN `let n = 1`, `let d: any Display = n`, `print(d)`, `let b: u8 = n`, `print(b)`
    // WHEN `sisu check` runs on it
    // THEN it reports one E0032 at `n` of the `let b: u8 = n` line
    let src = "fn main() {\n    let n = 1\n    let d: any Display = n\n    print(d)\n    let b: u8 = n\n    print(b)\n}\n";
    let (program, ds) = checked(src);
    assert!(program.is_none(), "expected error, got {ds:?}");
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::Mismatch);
    assert_eq!(at(src, errors[0].span()), (5, 17));
    assert_eq!(&src[errors[0].span().range()], "n");
}

#[test]
fn comparison_should_need_the_type_of_an_open_any() {
    // GIVEN an open `Any` local used in `==`, `<`, or a conversion to `any Display`
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0050 at the use, not at the `let` value
    let rows = [
        (
            "equality on open empty array",
            "fn main() {\n    let mut v = []\n    print(v == [])\n    v.push(1)\n}\n",
            (3, 11, "v"),
        ),
        (
            "ordering comparison on open None",
            "fn main() {\n    let mut a = None\n    print(a < a)\n}\n",
            (3, 11, "a"),
        ),
        (
            "conversion to `any Display` on open empty array",
            "fn main() {\n    let mut d = []\n    let x: any Display = d\n    print(x)\n}\n",
            (3, 26, "d"),
        ),
        (
            "equality with None on open None",
            "fn main() {\n    let mut best = None\n    if best == None {\n        best = Some(1)\n    }\n    print(best ?? 0)\n}\n",
            (3, 8, "best"),
        ),
        (
            "inequality with None on open None",
            "fn main() {\n    let mut best = None\n    if best != None {\n        best = Some(1)\n    }\n    print(best ?? 0)\n}\n",
            (3, 8, "best"),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
    }
}

#[test]
fn open_local_returned_as_any_should_report_e0050() {
    // GIVEN a function returning `any Display` or `(any Display)?` whose tail is an open `[]`
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0050 at the tail without panicking
    let rows = [
        (
            "direct `any Display` return",
            "fn f() -> any Display {\n    let v = []\n    v\n}\nfn main() {\n    print(f())\n}\n",
            (3, 5, "v"),
        ),
        (
            "optional `(any Display)?` return",
            "fn f() -> (any Display)? {\n    let v = []\n    v\n}\nfn main() {\n    print(f() ?? 1)\n}\n",
            (3, 5, "v"),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
    }
}

#[test]
fn match_on_open_type_should_check_exhaustiveness() {
    // GIVEN an open `None` or generic enum matched without covering every variant
    // WHEN `sisu check` runs on each program
    // THEN each reports E0114
    let rows = [
        (
            "open None missing None arm",
            "fn main() {\n    let x = None\n    let n = match x {\n        Some(y) => y\n    }\n    let z: i64? = x\n    print(n)\n    print(z ?? 0)\n}\n",
            (3, 13, "match"),
        ),
        (
            "open generic enum missing B arm",
            "enum E<T> {\n    A(T)\n    B\n}\nfn main() {\n    let x = E.A(None)\n    let n = match x {\n        E.A(y) => y\n    }\n    let z: E<i64?> = x\n    print(n ?? 0)\n    print(z)\n}\n",
            (7, 13, "match"),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::NonExhaustive, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
    }
}

#[test]
fn match_on_open_any_scrutinee_should_reject_unmatchable_types() {
    // GIVEN a bare open `Any` scrutinee matched by a binding arm before settling to `f64` or struct
    // WHEN `sisu check` runs on each program
    // THEN each reports an error at `w[0]`
    let rows = [
        (
            "bare open Any settled later to f64",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        match w[0] {\n            x => print(x)\n        }\n    }\n    w.push(1.5)\n    print(w.len())\n}\n",
            Code::CannotInfer,
            (4, 15, "w[0]"),
        ),
        (
            "bare open Any settled later to struct",
            "struct P {\n    x: i64\n}\nfn main() {\n    let mut w = []\n    if w.len() > 0 {\n        match w[0] {\n            x => print(x)\n        }\n    }\n    w.push(P(x: 1))\n    print(w.len())\n}\n",
            Code::CannotInfer,
            (7, 15, "w[0]"),
        ),
        (
            "bare open Any settled inside arm body to f64",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        match w[0] {\n            x => {\n                let f: f64 = x\n                print(f)\n            }\n        }\n    }\n    w.push(1.5)\n    print(w.len())\n}\n",
            Code::CannotMatch,
            (4, 15, "w[0]"),
        ),
    ];
    for (row, src, code, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), code, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
    }
}

#[test]
fn let_else_on_open_single_variant_enum_should_report_always_matches() {
    // GIVEN an open single-variant enum in `let ... else`
    // WHEN `sisu check` runs on it
    // THEN it reports E0131 at the pattern
    let src = "enum Single<T> {\n    One(T)\n}\nfn main() {\n    let x = Single.One(None)\n    let One(y) = x else {\n        return\n    }\n    let z: Single<i64?> = x\n    print(y ?? 0)\n    print(z)\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::AlwaysMatches);
    assert_eq!(at(src, errors[0].span()), (6, 9));
}

#[test]
fn match_on_open_option_should_warn_on_unreachable_arm() {
    // GIVEN an open `None` matched with `_` before `None`
    // WHEN `sisu check` runs on it
    // THEN it reports W0006 at the unreachable `None` arm
    let src = "fn main() {\n    let x = None\n    match x {\n        _ => print(1)\n        None => print(2)\n    }\n    let z: i64? = x\n    print(z ?? 0)\n}\n";
    let ds = diags(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::UnreachableArm);
    assert_eq!(at(src, ds[0].span()), (5, 9));
}

#[test]
fn multi_param_open_call_should_report_one_e0050() {
    // GIVEN an unsettled generic call with two open type parameters
    // WHEN `sisu check` runs on it
    // THEN it reports one E0050 at the call
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn mk<A, B>() -> Two<A, B> {\n    panic(\"no\")\n}\nfn main() {\n    let x = mk()\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::CannotInfer);
    assert_eq!(at(src, errors[0].span()), (9, 13));
}

#[test]
fn printing_open_any_settled_to_optional_should_warn() {
    // GIVEN a bare open `Any` element printed before settling to an optional
    // WHEN `sisu check` runs on it
    // THEN it emits W0015 at the printed expression
    let src = "fn main() {\n    let mut v = []\n    if v.len() > 0 {\n        print(v[0])\n    }\n    v.push(Some(1))\n}\n";
    let ds = diags(src);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::PrintsOptional);
    assert_eq!(at(src, ds[0].span()), (4, 15));
}

#[test]
fn unknown_method_on_open_int_should_not_cascade_mismatch() {
    // GIVEN an open integer local with an unknown method call before a `u8` read
    // WHEN `sisu check` runs on it
    // THEN it reports only E0063 and no cascading E0032
    let src = "fn main() {\n    let n = 1\n    print(n.nonexistent())\n    let b: u8 = n\n    print(b)\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::NoMember);
    assert_eq!(at(src, errors[0].span()), (3, 13));
}

#[test]
fn bind_param_should_keep_open_local_unsettled_without_panicking() {
    // GIVEN a generic call whose fallback unifies a fresh parameter variable with an open local
    // WHEN the local stays unsettled
    // THEN `sisu check` reports E0050 without panicking
    let rows = [
        (
            "unsettled local compared with empty array",
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn take<T, U>(mut x: T, mut y: Two<T, [U]>, z: [U]) {\n    let _ = x\n    let _ = y\n    let _ = z\n}\nfn main() {\n    let mut a = []\n    let mut b = []\n    let mut c = []\n    let mut t = Two(a: [1], b: b)\n    take(mut a, mut t, c)\n    print(c == [])\n}\n",
        ),
        (
            "unsettled local left after printing settled sibling",
            "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn take<T, U>(mut x: T, mut y: Two<T, [U]>, z: [U]) {\n    let _ = x\n    let _ = y\n    let _ = z\n}\nfn main() {\n    let mut a = []\n    let mut b = []\n    let mut c = []\n    let mut t = Two(a: [1], b: b)\n    take(mut a, mut t, c)\n    print(a)\n}\n",
        ),
    ];
    for (row, src) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert!(
            !errors.is_empty() && errors.iter().all(|d| d.code() == Code::CannotInfer),
            "row `{row}`: {errors:?}"
        );
    }
}

#[test]
fn bind_param_should_report_conflict_when_unified_locals_disagree() {
    // GIVEN an open local passed inside a generic `mut` argument through `bind_param`'s fallback
    // WHEN later pushes give that local and the struct field different element types
    // THEN `sisu check` reports one E0032 and no E0050
    let src = "struct Two<A, B> {\n    a: A\n    b: B\n}\nfn take<T, U>(mut x: T, mut y: Two<T, [U]>) {\n    let _ = x\n    let _ = y\n}\nfn main() {\n    let mut a = []\n    let mut b = []\n    let mut t = Two(a: [1], b: b)\n    take(mut a, mut t)\n    b.push(1)\n    t.b.push(\"x\")\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::Mismatch);
    assert_eq!(at(src, errors[0].span()), (15, 14));
}

#[test]
fn unwrap_pattern_on_open_any_should_reject_non_optional_or_enum() {
    // GIVEN an `if let`, `while let`, or `let ... else` on a bare open `Any` scrutinee
    // WHEN the pattern settles the scrutinee to a non-optional, non-enum type
    // THEN `sisu check` reports E0051 at the scrutinee
    let rows = [
        (
            "if let integer literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let 1 = w[0] {\n            print(99)\n        }\n    }\n    w.push(1)\n}\n",
            (4, 20),
        ),
        (
            "let else integer literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let 1 = w[0] else {\n            return\n        }\n        print(99)\n    }\n    w.push(2)\n}\n",
            (4, 17),
        ),
        (
            "while let integer literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        while let 1 = w[0] {\n            break\n        }\n    }\n    w.push(1)\n}\n",
            (4, 23),
        ),
        (
            "if let char literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let 'a' = w[0] {}\n    }\n    w.push('a')\n}\n",
            (4, 22),
        ),
        (
            "if let string literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let \"hi\" = w[0] {}\n    }\n    w.push(\"hi\")\n}\n",
            (4, 23),
        ),
        (
            "if let bool literal",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let true = w[0] {}\n    }\n    w.push(true)\n}\n",
            (4, 23),
        ),
        (
            "if let range pattern",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let 1..5 = w[0] {}\n    }\n    w.push(1)\n}\n",
            (4, 23),
        ),
        (
            "if let or-literal pattern",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let 1 | 2 = w[0] {}\n    }\n    w.push(1)\n}\n",
            (4, 24),
        ),
        (
            "let else or-literal pattern",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let 1 | 2 = w[0] else {\n            return\n        }\n    }\n    w.push(1)\n}\n",
            (4, 21),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::UnwrapNeedsOptional, "row `{row}`");
        assert_eq!(at(src, errors[0].span()), pos, "row `{row}`");
    }
}

#[test]
fn unwrap_pattern_on_open_any_should_reject_wildcard_or() {
    // GIVEN an `if let` or `while let` with `_ | _` on a bare open `Any` scrutinee
    // WHEN `sisu check` runs on it
    // THEN it reports E0050 at the scrutinee
    let rows = [
        (
            "if let wildcard-or",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let _ | _ = w[0] {\n            print(1)\n        }\n    }\n    w.push(1)\n}\n",
            (4, 24),
        ),
        (
            "while let wildcard-or",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        while let _ | _ = w[0] {\n            break\n        }\n    }\n    w.push(1)\n}\n",
            (4, 27),
        ),
    ];
    for (row, src, pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(at(src, errors[0].span()), pos, "row `{row}`");
    }
}

#[test]
fn array_fill_under_open_none_should_report_later_element_conflict() {
    // GIVEN an open `None` local assigned `[None; 3]` and then `[Some("a")]`
    // WHEN a later assignment writes `[Some(1)]`
    // THEN `sisu check` reports E0032 at `1`
    let src = "fn main() {\n    let mut x = None\n    x = [None; 3]\n    x = [Some(\"a\")]\n    x = [Some(1)]\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::Mismatch);
    assert_eq!(at(src, errors[0].span()), (5, 15));
}

#[test]
fn branch_of_open_array_under_any_should_report_one_e0050() {
    // GIVEN an `if` or `match` with an open `[]` local branch under `any Display`
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0050 and no E0032
    let rows = [
        (
            "if with same open array under any Display",
            "fn f() -> any Display {\n    let v = []\n    if true {\n        v\n    } else {\n        v\n    }\n}\nfn main() {\n    print(f())\n}\n",
        ),
        (
            "if with same open array under optional any Display",
            "fn f() -> (any Display)? {\n    let v = []\n    if true {\n        v\n    } else {\n        v\n    }\n}\nfn main() {\n    print(f())\n}\n",
        ),
        (
            "match with same open array under any Display",
            "fn f() -> any Display {\n    let v = []\n    match true {\n        true => v\n        false => v\n    }\n}\nfn main() {\n    print(f())\n}\n",
        ),
        (
            "typed let of if with open array under any Display",
            "fn main() {\n    let v = []\n    let d: any Display = if true {\n        v\n    } else {\n        v\n    }\n    print(d)\n}\n",
        ),
        (
            "if with open array and concrete array under any Display",
            "fn f() -> any Display {\n    let v = []\n    if true {\n        v\n    } else {\n        [1]\n    }\n}\nfn main() {\n    print(f())\n}\n",
        ),
        (
            "if with open array and int under any Display",
            "fn f() -> any Display {\n    let v = []\n    if true {\n        v\n    } else {\n        1\n    }\n}\nfn main() {\n    print(f())\n}\n",
        ),
    ];
    for (row, src) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::CannotInfer, "row `{row}`");
    }
}

#[test]
fn unwrap_pattern_on_open_any_should_keep_always_matches_report() {
    // GIVEN an `if let` with `Some(_) | None` on a bare open `Any` scrutinee
    // WHEN `sisu check` runs on it
    // THEN it reports E0131 at the pattern
    let src = "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        if let Some(_) | None = w[0] {}\n    }\n    w.push(Some(1))\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code(), Code::AlwaysMatches);
    assert_eq!(at(src, errors[0].span()), (4, 16));
}

#[test]
fn let_without_else_on_open_any_should_report_refutable_pattern() {
    // GIVEN a `let` without `else` matching a bare open `Any` scrutinee
    // WHEN the pattern settles the scrutinee to an optional or enum type
    // THEN `sisu check` reports E0174 at the pattern without panicking
    let rows = [
        (
            "let Some(x) on open Any",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let Some(x) = w[0]\n        print(x)\n    }\n    w.push(Some(1))\n}\n",
            (4, 13),
        ),
        (
            "let Some(_) | None on open Any",
            "fn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let Some(_) | None = w[0]\n    }\n    w.push(Some(1))\n}\n",
            (4, 13),
        ),
        (
            "let enum variant on open Any",
            "enum E {\n    A(i64)\n    B\n}\nfn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let E.A(x) = w[0]\n        print(x)\n    }\n    w.push(E.A(1))\n}\n",
            (8, 13),
        ),
        (
            "let exhaustive enum or-pattern on open Any",
            "enum Color {\n    Red\n    Blue\n}\nfn main() {\n    let mut w = []\n    if w.len() > 0 {\n        let Color.Red | Color.Blue = w[0]\n    }\n    w.push(Color.Red)\n}\n",
            (8, 13),
        ),
    ];
    for (row, src, want_pos) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::RefutablePattern, "row `{row}`");
        assert_eq!(at(src, errors[0].span()), want_pos, "row `{row}`");
    }
}

#[test]
fn optional_field_index_place_should_resolve_held_ty_after_index_settlement() {
    // GIVEN an optional generic struct whose field holds an open array
    // WHEN `?.` indexing settles the element to an optional array before `.push(2)`
    // THEN `sisu check` reports both E0062 diagnostics
    let src = "struct Box<T> {\n    xs: [T]\n}\nfn main() {\n    let mut v = []\n    let b = Box(xs: v)\n    let ob = Some(b)\n    ob?.xs[{ v.push(Some([1])); 0 }].push(2)\n    print(b.xs.len())\n}\n";
    let (_, ds) = checked(src);
    let codes: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .map(Diagnostic::code)
        .collect();
    assert_eq!(codes, vec![Code::MayBeNone, Code::MayBeNone], "{ds:?}");
}

#[test]
fn expected_type_errors_should_use_resolved_type_when_subexpression_settles_open_local() {
    // GIVEN an invalid value evaluated after a block settles an open expected type
    // WHEN `sisu check` checks the value against the expected type
    // THEN it reports the concrete-type diagnostic (E0154, E0040, E0104) instead of E0032
    let rows = [
        (
            "non-conforming string after block settles any interface",
            "interface S {\n    fn id(self) -> i64\n}\nstruct C {\n    n: i64\n}\nextend C: S {\n    fn id(self) -> i64 {\n        self.n\n    }\n}\nfn main() {\n    let mut v = []\n    let s: any S = C(n: 1)\n    v[0] = { v.push(s); \"hi\" }\n}\n",
            Code::NotConform,
        ),
        (
            "out-of-range u8 literal after block settles u8",
            "fn main() {\n    let x: u8 = 1\n    let mut v = []\n    v[0] = { v.push(x); 256 }\n}\n",
            Code::IntegerDoesNotFit,
        ),
        (
            "inexact f64 literal after block settles f64",
            "fn main() {\n    let mut v = []\n    v[0] = { v.push(1.0); 9007199254740993 }\n}\n",
            Code::NotExactlyF64,
        ),
    ];
    for (row, src, want_code) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), want_code, "row `{row}`");
    }
}

#[test]
fn failed_sibling_or_argument_should_not_cascade_e0050_on_open_let() {
    // GIVEN an open `let` whose sibling join branch or generic-call argument already errored
    // WHEN `sisu check` runs on the program
    // THEN it reports only the primary error and no cascading E0050
    let rows = [
        (
            "if join with untyped failed then branch and open None local",
            "fn main() {\n    let v = None\n    let _ = if true {\n        missing\n    } else {\n        v\n    }\n}\n",
            Code::BindingNotFound,
        ),
        (
            "if join with open None local and untyped failed else branch",
            "fn main() {\n    let v = None\n    let _ = if true {\n        v\n    } else {\n        missing\n    }\n}\n",
            Code::BindingNotFound,
        ),
        (
            "untyped let initialized by generic enum call whose block argument failed",
            "enum G<T> {\n    V0(T)\n    V1(i64)\n}\nstruct S {\n    fn m(self, a: i64, b: i64) -> i64 {\n        a + b\n    }\n}\nfn main() {\n    let v = G.V1({\n        print(S().m(3))\n        1\n    })\n    let _ = match v {\n        G.V0(x) | G.V1(x) => x\n    }\n}\n",
            Code::ArgumentCount,
        ),
    ];
    for (row, src, want_code) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), want_code, "row `{row}`");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "parameterized table covering every use-conflict shape and label span"
)]
fn uses_should_be_named_together() {
    type SpanAt<'a> = (usize, usize, &'a str);
    type ExactUseRow<'a> = (
        &'a str,
        &'a str,
        &'a str,
        (&'a str, &'a str),
        &'a [(&'a str, &'a str)],
    );
    with_prelude();
    // GIVEN an untyped local whose uses disagree, alone, across shared locals, in a join, or
    //       after a method call
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0032 with primary and secondary labels at the uses that bring types
    let rows: Vec<(&str, &str, SpanAt<'_>, Vec<SpanAt<'_>>, bool)> = vec![
        (
            "two conflicting assignments to open None",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    print(x ?? \"b\")\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")")],
            true,
        ),
        (
            "third conflicting assignment adds a label to the same report",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    x = Some(true)\n    print(x ?? \"b\")\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")"), (5, 9, "Some(true)")],
            true,
        ),
        (
            "non-settling safe call after conflict reports nothing more",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    print(x?.len())\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")")],
            true,
        ),
        (
            "two locals sharing a variable name the first in source",
            "fn main() {\n    let mut v = []\n    let mut w = []\n    let both = [v, w]\n    v.push(1)\n    w.push(\"s\")\n    print(both.len())\n}\n",
            (6, 12, "\"s\""),
            vec![(5, 12, "1")],
            true,
        ),
        (
            "join under no required type names earlier settling use",
            "fn main() {\n    let n = 2\n    let a: u8 = n\n    let b: i64 = 3\n    print(n + b)\n    print(a)\n}\n",
            (5, 13, "+"),
            vec![(3, 17, "n"), (5, 11, "n"), (5, 15, "b")],
            false,
        ),
        (
            "method call settles integer receiver before conflicting typed let",
            "fn main() {\n    let n = 2\n    print(n.max(3))\n    let b: u8 = n\n    print(b)\n}\n",
            (4, 17, "n"),
            vec![(3, 11, "n.max(3)")],
            true,
        ),
        (
            "push of integer closes before push of float",
            "fn main() {\n    let mut v = []\n    v.push(7)\n    print(v[0] / 2)\n    v.push(2.5)\n}\n",
            (5, 12, "2.5"),
            vec![(3, 12, "7")],
            true,
        ),
        (
            "assignment of integer closes before assignment of float",
            "fn main() {\n    let mut x = None\n    x = 7\n    x = 2.5\n    print(x ?? 0)\n}\n",
            (4, 9, "2.5"),
            vec![(3, 9, "7")],
            true,
        ),
        (
            "coalesce integer closes at print before float optional let",
            "fn main() {\n    let x = None\n    print((x ?? 7) / 2)\n    let y: f64? = x\n    print(y ?? 0.0)\n}\n",
            (4, 19, "x"),
            vec![(3, 17, "7")],
            true,
        ),
        (
            "array index settles integer local to i64 before u8 let",
            "fn main() {\n    let xs = [5, 6]\n    let i = 0\n    print(xs[i])\n    let b: u8 = i\n    print(b)\n}\n",
            (5, 17, "i"),
            vec![(4, 14, "i")],
            true,
        ),
        (
            "conversion to any Display settles integer local to i64 before u8 let",
            "fn main() {\n    let n = 1\n    let d: any Display = n\n    print(d)\n    let b: u8 = n\n    print(b)\n}\n",
            (5, 17, "n"),
            vec![(3, 26, "n")],
            true,
        ),
        (
            "match arms that disagree on open optional report together",
            "fn main() {\n    let x = None\n    match x {\n        Some(\"a\") => print(1)\n        Some(1) => print(2)\n        _ => print(3)\n    }\n}\n",
            (5, 9, "Some(1)"),
            vec![(4, 9, "Some(\"a\")")],
            true,
        ),
        (
            "integer pattern settles open integer local to i64 before u8 let",
            "fn main() {\n    let n = 2\n    match n {\n        300 => print(1)\n        _ => print(2)\n    }\n    let b: u8 = n\n    print(b)\n}\n",
            (7, 17, "n"),
            vec![(4, 9, "300")],
            true,
        ),
        (
            "range bound settles open integer local to i64 before u8 let",
            "fn main() {\n    let n = 3\n    for j in 0..n {\n        print(j)\n    }\n    let b: u8 = n\n    print(b)\n}\n",
            (6, 17, "n"),
            vec![(3, 17, "n")],
            true,
        ),
        (
            "array fill count settles open integer local to i64 before u8 let",
            "fn main() {\n    let n = 3\n    let zs = [0; n]\n    let b: u8 = n\n    print(zs.len())\n    print(b)\n}\n",
            (4, 17, "n"),
            vec![(3, 18, "n")],
            true,
        ),
        (
            "loop break integer closes in print before push of float",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    print(loop {\n        if c {\n            break v[0]\n        }\n        break 1\n    })\n    v.push(2.5)\n}\n",
            (10, 12, "2.5"),
            vec![(8, 15, "1")],
            true,
        ),
        (
            "wrapped integer held through bind closes before wrapped float",
            "fn main() {\n    let mut v = []\n    v.push(Some(1))\n    v.push(Some(2.5))\n}\n",
            (4, 12, "Some(2.5)"),
            vec![(3, 12, "Some(1)")],
            true,
        ),
        (
            "nested array integer held through bind closes before float array",
            "fn main() {\n    let mut rows = []\n    rows.push([1, 2])\n    rows.push([0.5, 1.5])\n}\n",
            (4, 15, "[0.5, 1.5]"),
            vec![(3, 15, "[1, 2]")],
            true,
        ),
        (
            "statement if branches pushing int then float disagree",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    if c {\n        v.push(1)\n    } else {\n        v.push(2.5)\n    }\n}\n",
            (7, 16, "2.5"),
            vec![(5, 16, "1")],
            true,
        ),
        (
            "statement if with trailing counter pushing int then float disagrees",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    let mut count = 0\n    if c {\n        v.push(1)\n        count += 1\n    } else {\n        v.push(2.5)\n    }\n    print(count)\n}\n",
            (9, 16, "2.5"),
            vec![(6, 16, "1")],
            true,
        ),
        (
            "value if bound to discard pushing int then float disagrees",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    let _ = if c {\n        v.push(1)\n    } else {\n        v.push(2.5)\n    }\n}\n",
            (7, 16, "2.5"),
            vec![(5, 16, "1")],
            true,
        ),
        (
            "non-joined sibling generic arguments close integer division before float coalesce",
            "fn pair<A, B>(_a: A, _b: B) {}\nfn main() {\n    let mut a = None\n    pair((a ?? 1) / 2, a ?? 2.5)\n}\n",
            (4, 26, "??"),
            vec![(4, 16, "1"), (4, 24, "a"), (4, 29, "2.5")],
            false,
        ),
        (
            "if condition closes integer division before float assignment in body",
            "fn main() {\n    let mut a = None\n    if (a ?? 1) / 2 == 0 {\n        a = Some(2.5)\n    }\n}\n",
            (4, 13, "Some(2.5)"),
            vec![(3, 14, "1")],
            true,
        ),
        (
            "untyped let join holding open local closes before float let",
            "fn main() {\n    let c = [1].len() == 1\n    let mut a = None\n    let m = if c {\n        a ?? 1\n    } else {\n        2\n    }\n    let f: f64 = m\n    print(f)\n}\n",
            (9, 18, "m"),
            vec![(5, 14, "1")],
            true,
        ),
    ];

    for (row, src, pos, secondary, has_label) in rows {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "row `{row}` should fail");
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let d = errors[0];
        assert_eq!(d.code(), Code::Mismatch, "row `{row}`");
        assert_eq!(
            (at(src, d.span()), &src[d.span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}` primary span"
        );
        assert_eq!(d.label().is_some(), has_label, "row `{row}` primary label");
        let got_secondary: Vec<_> = d
            .secondary()
            .iter()
            .map(|(s, _)| (at(src, *s).0, at(src, *s).1, &src[s.range()]))
            .collect();
        assert_eq!(got_secondary, secondary, "row `{row}` secondary labels");
    }

    // Receiver settles to i64 first, so passing a u8 argument reports E0032 at the argument.
    let method_arg_src = "fn main() {\n    let n = 2\n    let b: u8 = 3\n    print(n.max(b))\n}\n";
    let d = diagnostic(method_arg_src, Code::Mismatch, (4, 17, "b"), &[]);
    assert!(
        d.label().is_none(),
        "directed mismatch has no primary label"
    );

    // Structural `DiagnosticKind::UsesDisagree` checks: verify local names (including first local
    // in source for shared variables) and whole local types.
    let exact_uses: &[ExactUseRow<'_>] = &[
        (
            "shared locals name first local with whole array types",
            "fn main() {\n    let mut v = []\n    let mut w = []\n    let both = [v, w]\n    v.push(1)\n    w.push(\"s\")\n    print(both.len())\n}\n",
            "v",
            ("\"s\"", "[string]"),
            &[("1", "[i64]")],
        ),
        (
            "third conflicting assignment merges into one report",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    x = Some(true)\n    print(x ?? \"b\")\n}\n",
            "x",
            ("Some(1)", "i64?"),
            &[("Some(\"a\")", "string?"), ("Some(true)", "bool?")],
        ),
        (
            "nested array push reports whole nested array types",
            "fn main() {\n    let mut rows = []\n    rows.push([1, 2])\n    rows.push([0.5, 1.5])\n}\n",
            "rows",
            ("[0.5, 1.5]", "[[f64]]"),
            &[("[1, 2]", "[[i64]]")],
        ),
        (
            "wrapped push reports whole optional array types",
            "fn main() {\n    let mut v = []\n    v.push(Some(1))\n    v.push(Some(2.5))\n}\n",
            "v",
            ("Some(2.5)", "[f64?]"),
            &[("Some(1)", "[i64?]")],
        ),
        (
            "if-branch local names earliest shared local with optional types",
            "fn main() {\n    let c = [1].len() == 1\n    let mut a = None\n    let m = if c {\n        a ?? 1\n    } else {\n        2\n    }\n    let f: f64 = m\n    print(f)\n}\n",
            "a",
            ("m", "f64?"),
            &[("1", "i64?")],
        ),
    ];
    for &(row, src, name, (at_text, ty), others) in exact_uses {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`");
        let span_of = |needle: &str| {
            let start = src
                .rfind(needle)
                .unwrap_or_else(|| panic!("row `{row}` should hold `{needle}`"));
            Span::new(start, start + needle.len())
        };
        let want: Diagnostic = DiagnosticKind::UsesDisagree {
            name: name.to_string(),
            at: span_of(at_text),
            ty: ty.to_string(),
            others: others
                .iter()
                .map(|&(text, other_ty)| (span_of(text), other_ty.to_string()))
                .collect(),
        }
        .into();
        assert_eq!(errors[0], &want, "row `{row}`");
    }

    let positioned_uses = [
        (
            "negated open local settled by typed let disagrees with later u8 let",
            "fn main() {\n    let n = 5\n    let m: i64 = -n\n    print(m)\n    let b: u8 = n\n    print(b)\n}\n",
            "n",
            (5, 17, "n", "u8"),
            (3, 19, "n", "i64"),
        ),
        (
            "added open local settled by typed let disagrees with later i64 let",
            "fn main() {\n    let n = 5\n    let a: u8 = n + 1\n    let c: i64 = n\n    print(a)\n    print(c)\n}\n",
            "n",
            (4, 18, "n", "i64"),
            (3, 17, "n + 1", "u8"),
        ),
    ];
    for (row, src, name, primary, other) in positioned_uses {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let want: Diagnostic = DiagnosticKind::UsesDisagree {
            name: name.to_string(),
            at: span_at(src, primary.0, primary.1, primary.2),
            ty: primary.3.to_string(),
            others: vec![(span_at(src, other.0, other.1, other.2), other.3.to_string())],
        }
        .into();
        assert_eq!(errors[0], &want, "row `{row}`");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "parameterized table covering quiet post-conflict uses across expression forms"
)]
fn use_after_a_conflict_should_report_nothing() {
    // GIVEN an untyped local whose uses already disagreed
    // WHEN non-settling uses, repeated-group uses, or new-group uses follow
    // THEN non-settling and repeated-group uses stay quiet, a new group adds one label, and a
    //      mismatch against a local's own `let` stays a directed E0032
    with_prelude();
    let quiet_optional_rows = [
        (
            "safe call after int-then-string conflict",
            "fn main() {\n    let mut x = None\n    x = Some(1)\n    x = Some(\"a\")\n    print(x?.len())\n}\n",
            (4, 9, "Some(\"a\")"),
            vec![(3, 9, "Some(1)")],
        ),
        (
            "equality with None after conflict",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    print(x == None)\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")")],
        ),
        (
            "conversion to any Display after conflict",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let y: any Display = x\n    print(y)\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")")],
        ),
        (
            "if let binding after conflict",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    if let Some(z) = x {\n        print(z)\n    }\n}\n",
            (4, 9, "Some(1)"),
            vec![(3, 9, "Some(\"a\")")],
        ),
        (
            "indexed method, duplicate group, and third group after array conflict",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(1)\n    print(v[0].len())\n    v.push(\"b\")\n    v.push(true)\n}\n",
            (4, 12, "1"),
            vec![(3, 12, "\"a\""), (7, 12, "true")],
        ),
        (
            "indexed method after int-then-string array conflict",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    v.push(\"a\")\n    print(v[0].len())\n}\n",
            (4, 12, "\"a\""),
            vec![(3, 12, "1")],
        ),
        (
            "arithmetic after int-then-string array conflict",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    v.push(\"s\")\n    let t = v[0] * 2\n    print(t)\n}\n",
            (4, 12, "\"s\""),
            vec![(3, 12, "1")],
        ),
        (
            "arithmetic after method-settled integer conflict",
            "fn main() {\n    let n = 2\n    print(n.max(3))\n    let b: u8 = n\n    print(b)\n    print(n + 1)\n}\n",
            (4, 17, "n"),
            vec![(3, 11, "n.max(3)")],
        ),
        (
            "compound assignment after array conflict",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    v.push(\"s\")\n    let mut t = 0\n    t += v[0]\n    print(t)\n}\n",
            (4, 12, "\"s\""),
            vec![(3, 12, "1")],
        ),
        (
            "if let payload arithmetic after optional conflict",
            "fn main() {\n    let mut x = None\n    x = Some(1)\n    x = Some(\"s\")\n    if let Some(y) = x {\n        print(y + 1)\n    }\n}\n",
            (4, 9, "Some(\"s\")"),
            vec![(3, 9, "Some(1)")],
        ),
        (
            "for binding arithmetic after array conflict",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    v.push(\"s\")\n    for y in v {\n        print(y + 1)\n    }\n}\n",
            (4, 12, "\"s\""),
            vec![(3, 12, "1")],
        ),
    ];

    for (row, src, pos, secondary) in quiet_optional_rows {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "row `{row}` should fail");
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let d = errors[0];
        assert_eq!(d.code(), Code::Mismatch, "row `{row}`");
        assert_eq!(
            (at(src, d.span()), &src[d.span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}` primary span"
        );
        assert!(d.label().is_some(), "row `{row}` should have primary label");
        let got_secondary: Vec<_> = d
            .secondary()
            .iter()
            .map(|(s, _)| (at(src, *s).0, at(src, *s).1, &src[s.range()]))
            .collect();
        assert_eq!(got_secondary, secondary, "row `{row}` secondary labels");
    }

    // A local whose type came from its own `let` keeps the directed E0032.
    let typed_let =
        "fn main() {\n    let mut x: string? = None\n    x = Some(1)\n    print(x ?? \"\")\n}\n";
    let d = diagnostic(typed_let, Code::Mismatch, (3, 14, "1"), &[]);
    assert!(
        d.label().is_none(),
        "directed mismatch has no primary label"
    );

    let literal_let = "fn main() {\n    let mut a = 1\n    a = \"x\"\n    print(a)\n}\n";
    let d = diagnostic(literal_let, Code::Mismatch, (3, 9, "\"x\""), &[(2, 13)]);
    assert!(
        d.label().is_some(),
        "directed mismatch with a secondary span labels its primary span"
    );
}

fn span_at(src: &str, line: usize, col: usize, text: &str) -> Span {
    let mut offset = 0;
    for (cur_line, chunk) in (1..).zip(src.split_inclusive('\n')) {
        if cur_line == line {
            let start = offset + col - 1;
            let end = start + text.len();
            assert_eq!(
                &src[start..end],
                text,
                "expected `{text}` at {line}:{col} in:\n{src}"
            );
            return Span::new(start, end);
        }
        offset += chunk.len();
    }
    panic!("line {line} out of range in:\n{src}");
}

type UseLabel<'a> = (usize, usize, &'a str, &'a str);

fn assert_uses_disagree(
    row: &str,
    src: &str,
    name: &str,
    primary: UseLabel<'_>,
    others: &[UseLabel<'_>],
) {
    let (_, ds) = checked(src);
    let errors: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
    let want: Diagnostic = DiagnosticKind::UsesDisagree {
        name: name.to_string(),
        at: span_at(src, primary.0, primary.1, primary.2),
        ty: primary.3.to_string(),
        others: others
            .iter()
            .map(|&(line, col, text, ty)| (span_at(src, line, col, text), ty.to_string()))
            .collect(),
    }
    .into();
    assert_eq!(errors[0], &want, "row `{row}`");
}

#[test]
fn conflicted_join_should_extract_matching_part_for_sibling() {
    let rows: &[(&str, &str, &str, UseLabel<'_>, &[UseLabel<'_>])] = &[
        (
            "if join on conflicted optional does not double-wrap Some(true)",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let y = if true { x } else { Some(true) }\n    print(y)\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[
                (3, 9, "Some(\"a\")", "string?"),
                (5, 34, "Some(true)", "bool?"),
            ],
        ),
        (
            "if join on conflicted optional deduplicates existing i64? group",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let n = if true { x } else { Some(1) }\n    print(n)\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[(3, 9, "Some(\"a\")", "string?")],
        ),
        (
            "array join on conflicted optional does not double-wrap Some(true)",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let y = [x, Some(true)]\n    print(y.len())\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[
                (3, 9, "Some(\"a\")", "string?"),
                (5, 17, "Some(true)", "bool?"),
            ],
        ),
        (
            "if join on conflicted array does not double-wrap [bool]",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(1)\n    let bs: [bool] = [true]\n    let y = if true { v } else { bs }\n    print(y.len())\n}\n",
            "v",
            (4, 12, "1", "[i64]"),
            &[(3, 12, "\"a\"", "[string]"), (6, 34, "bs", "[bool]")],
        ),
        (
            "if join on conflicted array ignores mismatched scalar sibling",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(1)\n    let y = if true { v } else { 2.5 }\n    print(y)\n}\n",
            "v",
            (4, 12, "1", "[i64]"),
            &[(3, 12, "\"a\"", "[string]")],
        ),
        (
            "array join on conflicted array appends array literal sibling",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(1)\n    let w = [v, [2.5]]\n    print(w.len())\n}\n",
            "v",
            (4, 12, "1", "[i64]"),
            &[(3, 12, "\"a\"", "[string]"), (5, 17, "[2.5]", "[f64]")],
        ),
        (
            "if join on conflicted array appends array literal sibling",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    v.push(1)\n    let w = if true { v } else { [true] }\n    print(w.len())\n}\n",
            "v",
            (4, 12, "1", "[i64]"),
            &[(3, 12, "\"a\"", "[string]"), (5, 34, "[true]", "[bool]")],
        ),
        (
            "if join on conflicted optional wraps scalar sibling (passes before and after)",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let y = if true { x } else { 2.5 }\n    print(y)\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[(3, 9, "Some(\"a\")", "string?"), (5, 34, "2.5", "f64?")],
        ),
        (
            "coalesce on conflicted optional wraps scalar sibling (passes before and after)",
            "fn main() {\n    let mut x = None\n    x = Some(\"a\")\n    x = Some(1)\n    let k = x ?? 2.5\n    print(k)\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[(3, 9, "Some(\"a\")", "string?"), (5, 18, "2.5", "f64?")],
        ),
    ];
    for &(row, src, name, primary, others) in rows {
        assert_uses_disagree(row, src, name, primary, others);
    }
}

#[test]
fn enum_variant_patterns_should_report_uses_disagree() {
    with_prelude();
    let rows: &[(&str, &str, &str, UseLabel<'_>, &[UseLabel<'_>])] = &[
        (
            "Result payload patterns report uses disagree",
            "fn main() {\n    let x = Err(\"e\")\n    match x {\n        Ok(\"a\") => print(1)\n        Ok(1) => print(2)\n        Err(_) => print(3)\n    }\n}\n",
            "x",
            (5, 9, "Ok(1)", "i64 | string"),
            &[(4, 9, "Ok(\"a\")", "string | string")],
        ),
        (
            "generic user enum payload patterns report uses disagree",
            "enum Box<T> {\n    Full(T)\n    Empty\n}\nfn main() {\n    let b = Box.Empty\n    match b {\n        Box.Full(\"a\") => print(1)\n        Box.Full(1) => print(2)\n        Box.Empty => print(3)\n    }\n}\n",
            "b",
            (9, 9, "Box.Full(1)", "Box<i64>"),
            &[(8, 9, "Box.Full(\"a\")", "Box<string>")],
        ),
        (
            "disagreeing generic enum patterns report uses disagree",
            "enum A<T> {\n    X(T)\n}\nenum B<T> {\n    Y(T)\n}\nfn main() {\n    let v = []\n    match v[0] {\n        A.X(1) => print(1)\n        B.Y(2) => print(2)\n    }\n}\n",
            "v",
            (11, 9, "B.Y(2)", "[B<i64>]"),
            &[(10, 9, "A.X(1)", "[A<i64>]")],
        ),
        (
            "type-aliased enum patterns report uses disagree",
            "enum Color {\n    Red\n    Blue\n}\nenum Shape {\n    Circle\n    Square\n}\ntype C = Color\ntype S = Shape\nfn main() {\n    let v = []\n    match v[0] {\n        C.Red => print(1)\n        S.Circle => print(2)\n        _ => print(3)\n    }\n}\n",
            "v",
            (15, 9, "S.Circle", "[Shape]"),
            &[(14, 9, "C.Red", "[Color]")],
        ),
        (
            "if let Result payload patterns report uses disagree",
            "fn main() {\n    let x = Err(\"e\")\n    if let Ok(\"a\") = x {}\n    if let Ok(1) = x {}\n}\n",
            "x",
            (4, 12, "Ok(1)", "i64 | string"),
            &[(3, 12, "Ok(\"a\")", "string | string")],
        ),
    ];
    for &(row, src, name, primary, others) in rows {
        assert_uses_disagree(row, src, name, primary, others);
    }
}

#[test]
fn nested_some_writes_should_report_uses_disagree() {
    let rows: &[(&str, &str, &str, UseLabel<'_>, &[UseLabel<'_>])] = &[
        (
            "double Some assignment reports uses disagree",
            "fn main() {\n    let mut x = None\n    x = Some(Some(\"a\"))\n    x = Some(Some(1))\n    print(x)\n}\n",
            "x",
            (4, 9, "Some(Some(1))", "i64??"),
            &[(3, 9, "Some(Some(\"a\"))", "string??")],
        ),
        (
            "triple Some assignment reports uses disagree",
            "fn main() {\n    let mut x = None\n    x = Some(Some(Some(\"a\")))\n    x = Some(Some(Some(1)))\n    print(x)\n}\n",
            "x",
            (4, 9, "Some(Some(Some(1)))", "i64???"),
            &[(3, 9, "Some(Some(Some(\"a\")))", "string???")],
        ),
        (
            "double Some push reports uses disagree",
            "fn main() {\n    let mut v = []\n    v.push(Some(Some(\"a\")))\n    v.push(Some(Some(1)))\n    print(v.len())\n}\n",
            "v",
            (4, 12, "Some(Some(1))", "[i64??]"),
            &[(3, 12, "Some(Some(\"a\"))", "[string??]")],
        ),
        (
            "double Some then single Some reports uses disagree (passes before and after)",
            "fn main() {\n    let mut x = None\n    x = Some(Some(\"a\"))\n    x = Some(1)\n    print(x)\n}\n",
            "x",
            (4, 9, "Some(1)", "i64?"),
            &[(3, 9, "Some(Some(\"a\"))", "string??")],
        ),
    ];
    for &(row, src, name, primary, others) in rows {
        assert_uses_disagree(row, src, name, primary, others);
    }
}

#[test]
fn int_group_label_should_stay_at_first_int_use_after_i64_bind() {
    with_prelude();
    let rows: &[(&str, &str, &str, UseLabel<'_>, &[UseLabel<'_>])] = &[
        (
            "array push int then max method keeps label at push",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    print(v[0].max(2))\n    v.push(2.5)\n}\n",
            "v",
            (5, 12, "2.5", "[f64]"),
            &[(3, 12, "1", "[i64]")],
        ),
        (
            "optional int then any Display keeps label at Some(1)",
            "fn main() {\n    let mut x = None\n    x = Some(1)\n    let d: any Display = x ?? 0\n    print(d)\n    x = Some(2.5)\n}\n",
            "x",
            (6, 9, "Some(2.5)", "f64?"),
            &[(3, 9, "Some(1)", "i64?")],
        ),
        (
            "array push int then u8 binding moves label to u8 use (passes before and after)",
            "fn main() {\n    let mut v = []\n    v.push(1)\n    let b: u8 = v[0]\n    print(b)\n    v.push(2.5)\n}\n",
            "v",
            (6, 12, "2.5", "[f64]"),
            &[(4, 17, "v[0]", "[u8]")],
        ),
    ];
    for &(row, src, name, primary, others) in rows {
        assert_uses_disagree(row, src, name, primary, others);
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "parameterized table covering open-use E0050 with and without later settling uses"
)]
fn use_should_read_the_uses_before_it() {
    // GIVEN an open local read by a use that needs the type at once
    // WHEN `sisu check` runs on each program
    // THEN an earlier settling use makes the program valid
    // AND otherwise the use reports one E0050 with an unsafe fix if settled later
    type UsePos<'a> = (usize, usize, &'a str);
    type FixAt<'a> = (usize, usize, &'a str);
    with_prelude();

    let valid_rows = [
        (
            "push before element method settles the element",
            "fn main() {\n    let mut v = []\n    v.push(\"a\")\n    print(v[0].len())\n}\n",
            "v",
            "[string]",
        ),
        (
            "first branch pushes before second branch reads element method",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    let n = if c {\n        v.push(\"a\")\n        1\n    } else {\n        v[0].len()\n    }\n    print(n)\n}\n",
            "v",
            "[string]",
        ),
    ];
    for (row, src, name, want) in valid_rows {
        assert_eq!(local_type(src, "main", name), want, "row `{row}`");
    }

    let with_fix_rows: Vec<(&str, &str, UsePos<'_>, FixAt<'_>)> = vec![
        (
            "element method before push reports at element with unsafe fix",
            "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push(\"a\")\n}\n",
            (3, 11, "v[0]"),
            (2, 14, ": [string]"),
        ),
        (
            "second element method before push still reports once at first use with fix",
            "fn main() {\n    let mut v = []\n    print(v[0].len())\n    print(v[0].len())\n    v.push(\"a\")\n}\n",
            (3, 11, "v[0]"),
            (2, 14, ": [string]"),
        ),
        (
            "swapped branch order reports at element in first branch with unsafe fix",
            "fn main() {\n    let c = [1].len() == 1\n    let mut v = []\n    let n = if c {\n        v[0].len()\n    } else {\n        v.push(\"a\")\n        1\n    }\n    print(n)\n}\n",
            (5, 9, "v[0]"),
            (3, 14, ": [string]"),
        ),
        (
            "comparison on open optional before assignment reports at use with unsafe fix",
            "fn main() {\n    let mut a = None\n    if a == None {\n        print(1)\n    }\n    a = Some(1)\n    print(a ?? 0)\n}\n",
            (3, 8, "a"),
            (2, 14, ": i64?"),
        ),
        (
            "conversion to any Display before push reports at use with unsafe fix",
            "fn main() {\n    let mut v = []\n    let d: any Display = v\n    v.push(1)\n    print(d)\n}\n",
            (3, 26, "v"),
            (2, 14, ": [i64]"),
        ),
    ];
    for (row, src, pos, fix) in with_fix_rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let d = errors[0];
        assert_eq!(d.code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(
            (at(src, d.span()), &src[d.span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
        assert!(d.label().is_some(), "row `{row}` should label the use");
        assert!(
            d.help().is_none(),
            "row `{row}` should replace help with fix"
        );
        assert_eq!(
            fixes(src, d),
            [(false, vec![(fix.0, fix.1, "", fix.2.to_string())])],
            "row `{row}`"
        );
    }

    let no_fix_rows: Vec<(&str, &str, UsePos<'_>)> = vec![
        (
            "element method with no later use reports help and no fix",
            "fn main() {\n    let v = []\n    print(v[0].len())\n}\n",
            (3, 11, "v[0]"),
        ),
        (
            "coalesce on open element with no later use reports help and no fix",
            "fn main() {\n    let v = []\n    print(v[0] ?? 1)\n}\n",
            (3, 11, "v[0]"),
        ),
        (
            "concrete extension method on empty array reports at receiver with no fix",
            "fn main() {\n    let xs = []\n    print(xs.sum())\n}\n",
            (3, 11, "xs"),
        ),
        (
            "bare variant on open optional payload reports at variant with no fix",
            "enum Color {\n    Red\n    Blue\n}\nfn main() {\n    let x = None\n    match x {\n        Some(Red) => print(1)\n        _ => print(2)\n    }\n}\n",
            (8, 14, "Red"),
        ),
        (
            "comparison on open optional with no later use reports help and no fix",
            "fn main() {\n    let mut a = None\n    if a == None {\n        print(1)\n    }\n}\n",
            (3, 8, "a"),
        ),
        (
            "conversion to any Display with no later use reports help and no fix",
            "fn main() {\n    let mut v = []\n    let d: any Display = v\n    print(d)\n}\n",
            (3, 26, "v"),
        ),
    ];
    for (row, src, pos) in no_fix_rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let d = errors[0];
        assert_eq!(d.code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(
            (at(src, d.span()), &src[d.span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
        assert!(d.label().is_some(), "row `{row}` should label the use");
        assert!(d.help().is_some(), "row `{row}` should include help");
        assert!(d.fixes().is_empty(), "row `{row}` should have no fix");
    }
}

#[test]
fn use_after_an_unknown_type_should_report_nothing() {
    // GIVEN an open local that already reported E0050 at a use
    // WHEN later non-settling or settling uses follow
    // THEN non-settling uses stay quiet, a settling use settles the local and adds the fix, and
    //      write-back emits no second E0050
    with_prelude();

    let quiet_src = "fn main() {\n    let mut v = []\n    print(v[0].len())\n    print(v[0].len())\n    print(v[0] ?? 1)\n    let d: any Display = v\n    print(d)\n    print(v == [])\n    print(v[0][0])\n    for x in v[0] {\n        print(x)\n    }\n}\n";
    let (_, ds) = checked(quiet_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "later non-settling uses: {errors:?}");
    assert_eq!(errors[0].code(), Code::CannotInfer);
    assert_eq!(at(quiet_src, errors[0].span()), (3, 11));
    assert_eq!(&quiet_src[errors[0].span().range()], "v[0]");
    assert!(errors[0].label().is_some());
    assert!(errors[0].help().is_some());
    assert_eq!(errors[0].fixes(), []);

    let settle_src = "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push(\"a\")\n    let n: i64 = v[0].len()\n    print(n)\n}\n";
    let (_, ds) = checked(settle_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "later settling use: {errors:?}");
    assert_eq!(errors[0].code(), Code::CannotInfer);
    assert_eq!(at(settle_src, errors[0].span()), (3, 11));
    assert_eq!(&settle_src[errors[0].span().range()], "v[0]");
    assert!(errors[0].label().is_some());
    assert_eq!(
        fixes(settle_src, errors[0]),
        [(false, vec![(2, 14, "", ": [string]".to_string())])]
    );

    let conflict_src = "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push(\"a\")\n    v.push(1)\n}\n";
    let (_, ds) = checked(conflict_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(
        errors.len(),
        2,
        "disagreeing uses after open-use E0050: {errors:?}"
    );
    assert_eq!(errors[0].code(), Code::CannotInfer);
    assert_eq!(at(conflict_src, errors[0].span()), (3, 11));
    assert!(errors[0].label().is_some());
    assert!(
        errors[0].fixes().is_empty(),
        "conflicted local should not emit a fix"
    );
    assert_eq!(errors[1].code(), Code::Mismatch);
    assert_eq!(at(conflict_src, errors[1].span()), (5, 12));

    let partial_quiet_rows = [
        (
            "push of empty array after open-use E0050 reports no second E0050",
            "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push([])\n}\n",
            (3, 11, "v[0]"),
        ),
        (
            "nested open use after push of empty array reports no extra E0050",
            "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push([])\n    print(v[0][0].len())\n}\n",
            (3, 11, "v[0]"),
        ),
        (
            "assign Some(None) after open-use E0050 reports no second E0050",
            "fn main() {\n    let mut x = None\n    print(x == None)\n    x = Some(None)\n}\n",
            (3, 11, "x"),
        ),
    ];
    for (row, src, pos) in partial_quiet_rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(errors[0].code(), Code::CannotInfer, "row `{row}`");
        assert_eq!(
            (at(src, errors[0].span()), &src[errors[0].span().range()]),
            ((pos.0, pos.1), pos.2),
            "row `{row}`"
        );
        assert!(errors[0].label().is_some(), "row `{row}`");
        assert!(errors[0].help().is_some(), "row `{row}`");
        assert!(errors[0].fixes().is_empty(), "row `{row}`");
    }

    // Partial settling then concrete push upgrades the first E0050 (passes before and after).
    let partial_then_settle = "fn main() {\n    let mut v = []\n    print(v[0].len())\n    v.push([])\n    v[0].push(\"a\")\n}\n";
    let (_, ds) = checked(partial_then_settle);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(
        errors.len(),
        1,
        "partial settle then concrete push: {errors:?}"
    );
    assert_eq!(errors[0].code(), Code::CannotInfer);
    assert_eq!(at(partial_then_settle, errors[0].span()), (3, 11));
    assert_eq!(
        fixes(partial_then_settle, errors[0]),
        [(false, vec![(2, 14, "", ": [[string]]".to_string())])]
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "parameterized table covering occurs-check shapes across writes and generic calls"
)]
fn type_should_not_contain_itself() {
    // GIVEN an open array or optional unified with a type that contains its own variable
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0032 at the argument or value with no cascading E0050
    with_prelude();

    let push_self = "fn main() {\n    let mut v = []\n    v.push(v)\n    print(v.len())\n}\n";
    let (_, ds) = checked(push_self);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "push self: {errors:?}");
    let d = errors[0];
    assert_eq!(d.code(), Code::Mismatch);
    assert_eq!(
        (at(push_self, d.span()), &push_self[d.span().range()]),
        ((3, 12), "v")
    );
    assert_eq!(d.secondary(), []);
    let want: Diagnostic = DiagnosticKind::TypeContainsItself {
        name: Some("v".to_string()),
        at: d.span(),
    }
    .into();
    assert_eq!(d, &want, "push self should report TypeContainsItself");

    let assign_wrapped =
        "fn main() {\n    let mut v = []\n    let mut w = [v]\n    v = w\n    print(v.len())\n}\n";
    let (_, ds) = checked(assign_wrapped);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "assign wrapped: {errors:?}");
    let d = errors[0];
    assert_eq!(d.code(), Code::Mismatch);
    assert_eq!(
        (
            at(assign_wrapped, d.span()),
            &assign_wrapped[d.span().range()]
        ),
        ((4, 9), "w")
    );
    let want: Diagnostic = DiagnosticKind::TypeContainsItself {
        name: Some("v".to_string()),
        at: d.span(),
    }
    .into();
    assert_eq!(d, &want, "assign wrapped should report TypeContainsItself");

    // Additional occurs-check shapes: optional wraps, mutual arrays, generic calls, and repeats.
    let extra_rows = [
        (
            "optional self-wrap reports TypeContainsItself",
            "fn main() {\n    let mut x = None\n    x = Some(x)\n    print(x)\n}\n",
            "x",
            (3, 9, "Some(x)"),
        ),
        (
            "mutual array cycle reports TypeContainsItself at closing push",
            "fn main() {\n    let mut v = []\n    let mut w = []\n    v.push(w)\n    w.push(v)\n    print(v.len())\n}\n",
            "v",
            (5, 12, "v"),
        ),
        (
            "second self-push stays quiet after first occurs error",
            "fn main() {\n    let mut v = []\n    v.push(v)\n    v.push(v)\n    print(v.len())\n}\n",
            "v",
            (3, 12, "v"),
        ),
        (
            "optional assignment to array of self reports TypeContainsItself",
            "fn main() {\n    let mut x = None\n    x = [x]\n    print(x)\n}\n",
            "x",
            (3, 9, "[x]"),
        ),
        (
            "optional assignment to struct holding self reports TypeContainsItself",
            "struct Box<T> {\n    val: T\n}\nfn main() {\n    let mut x = None\n    x = Box(val: x)\n    print(x)\n}\n",
            "x",
            (6, 9, "Box(val: x)"),
        ),
        (
            "optional assignment to local array of self reports TypeContainsItself",
            "fn main() {\n    let mut x = None\n    let v = [x]\n    x = v\n    print(x)\n}\n",
            "x",
            (4, 9, "v"),
        ),
        (
            "nested optional assignment to Some array of self reports TypeContainsItself",
            "fn main() {\n    let mut x = Some(None)\n    x = Some([x])\n    print(x)\n}\n",
            "x",
            (3, 9, "Some([x])"),
        ),
        (
            "generic call array-then-bare cycle with later push reports TypeContainsItself",
            "fn f<T>(a: [T], b: T) {}\nfn main() {\n    let mut v = []\n    f(v, v)\n    v.push(1)\n    print(v.len())\n}\n",
            "v",
            (4, 7, "v"),
        ),
        (
            "generic call array-then-bare cycle reports TypeContainsItself",
            "fn f<T>(a: [T], b: T) {}\nfn main() {\n    let v = []\n    f(v, v)\n    print(v.len())\n}\n",
            "v",
            (4, 7, "v"),
        ),
        (
            "generic call bare-then-array cycle reports TypeContainsItself",
            "fn f<T>(a: T, b: [T]) {}\nfn main() {\n    let x = []\n    f(x, x)\n    print(x.len())\n}\n",
            "x",
            (4, 10, "x"),
        ),
        (
            "generic call mut optional-then-bare cycle reports TypeContainsItself",
            "fn f<T>(mut a: T?, mut b: T) {}\nfn main() {\n    let mut x = None\n    f(mut x, mut x)\n    print(x)\n}\n",
            "x",
            (4, 18, "x"),
        ),
        (
            "generic call array-optional-then-array cycle reports TypeContainsItself",
            "fn f<T>(a: [T?], b: [T]) {}\nfn main() {\n    let v = [None]\n    f(v, v)\n    print(v.len())\n}\n",
            "v",
            (4, 7, "v"),
        ),
        (
            "generic call mut array-then-bare cycle reports TypeContainsItself",
            "fn f<T>(mut a: [T], mut b: T) {}\nfn main() {\n    let mut v = []\n    f(mut v, mut v)\n    print(v.len())\n}\n",
            "v",
            (4, 18, "v"),
        ),
    ];
    for (row, src, name, pos) in extra_rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let d = errors[0];
        let want: Diagnostic = DiagnosticKind::TypeContainsItself {
            name: Some(name.to_string()),
            at: span_at(src, pos.0, pos.1, pos.2),
        }
        .into();
        assert_eq!(d, &want, "row `{row}`");
    }
}

#[test]
fn generic_call_with_optional_param_should_allow_open_optional_wrap() {
    // GIVEN a generic function `fn f<T>(a: T, b: T?)` called with an open optional local
    // WHEN `sisu check` runs on it
    // THEN valid calls accept automatic optional wrapping and cycles still report E0032
    with_prelude();

    let settled_later = "fn f<T>(a: T, b: T?) {}\nfn main() {\n    let mut x = None\n    f(x, x)\n    x = 1\n    print(x ?? 0)\n}\n";
    let (_, ds) = checked(settled_later);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "settled later: {errors:?}");
    assert_eq!(local_type(settled_later, "main", "x"), "i64?");

    let opt_first = "fn f<T>(a: T?, b: T) {}\nfn main() {\n    let mut x = None\n    f(x, x)\n    x = 1\n    print(x ?? 0)\n}\n";
    let (_, ds) = checked(opt_first);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "opt first: {errors:?}");
    assert_eq!(local_type(opt_first, "main", "x"), "i64?");

    let two_vars = "fn f<T>(a: T, b: T?) {}\nfn main() {\n    let mut x = None\n    let y = x\n    f(x, y)\n    x = 1\n    print(x ?? 0)\n}\n";
    let (_, ds) = checked(two_vars);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "two vars: {errors:?}");
    assert_eq!(local_type(two_vars, "main", "x"), "i64?");

    let unsettled = "fn f<T>(a: T, b: T?) {}\nfn main() {\n    let x = None\n    f(x, x)\n}\n";
    let (_, ds) = checked(unsettled);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "unsettled: {errors:?}");
    assert_eq!(errors[0].code(), Code::CannotInfer);
}

#[test]
fn open_use_on_compound_type_should_blame_unreported_local() {
    // GIVEN a compound value holding two open locals where one already reported E0050
    // WHEN a later open use reads the compound value
    // THEN the second E0050 blames the unreported local rather than the already-reported one
    with_prelude();

    let src = "struct Pair<A, B> {\n    a: A\n    b: B\n}\nfn main() {\n    let v = []\n    let w = []\n    let p = Pair(a: v, b: w)\n    print(w[0].len())\n    let d: any Display = p\n    print(d)\n}\n";
    let (_, ds) = checked(src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2, "two open locals in Pair: {errors:?}");
    let want_first: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("w[0]".to_string()),
        local: Some("w".to_string()),
        help: Some(CannotInferUseHelp::Literal {
            binding: "w".to_string(),
            literal: Literal::EmptyArray,
        }),
        fix: None,
        at: span_at(src, 9, 11, "w[0]"),
    }
    .into();
    let want_second: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("p".to_string()),
        local: Some("v".to_string()),
        help: Some(CannotInferUseHelp::Literal {
            binding: "v".to_string(),
            literal: Literal::EmptyArray,
        }),
        fix: None,
        at: span_at(src, 10, 26, "p"),
    }
    .into();
    assert_eq!(errors[0], &want_first);
    assert_eq!(errors[1], &want_second);

    // Two locals unified into one root stay quiet on the second use (passes before and after).
    let unified_src = "fn main() {\n    let v = []\n    let w = []\n    let p = [v, w]\n    print(w[0].len())\n    let d: any Display = p\n    print(d)\n}\n";
    let (_, ds) = checked(unified_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "unified locals stay quiet: {errors:?}");
    let want_unified: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("w[0]".to_string()),
        local: Some("v".to_string()),
        help: Some(CannotInferUseHelp::Literal {
            binding: "v".to_string(),
            literal: Literal::EmptyArray,
        }),
        fix: None,
        at: span_at(unified_src, 5, 11, "w[0]"),
    }
    .into();
    assert_eq!(errors[0], &want_unified);
}

#[test]
fn open_use_should_report_earliest_local_and_upgrade_fix() {
    // GIVEN open-use edge cases: shared locals, generic call wait, and pattern bindings
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0050 with exact structural fields and no broken fix
    with_prelude();

    let shared_src = "fn main() {\n    let mut v = []\n    let w = v\n    print(w[0].len())\n    v.push(\"a\")\n}\n";
    let (_, ds) = checked(shared_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "shared local: {errors:?}");
    let want: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("w[0]".to_string()),
        local: Some("v".to_string()),
        help: None,
        fix: Some((span_at(shared_src, 2, 13, "v"), "[string]".to_string())),
        at: span_at(shared_src, 4, 11, "w[0]"),
    }
    .into();
    assert_eq!(errors[0], &want);

    let wait_no_settle = "fn none<T>() -> T? {\n    None\n}\nfn main() {\n    let x = none()\n    if x == None {\n        print(1)\n    }\n}\n";
    let (_, ds) = checked(wait_no_settle);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "waiting call no settle: {errors:?}");
    let want: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("x".to_string()),
        local: Some("x".to_string()),
        help: Some(CannotInferUseHelp::Binding {
            binding: "x".to_string(),
            placeholder: "...?",
        }),
        fix: None,
        at: span_at(wait_no_settle, 6, 8, "x"),
    }
    .into();
    assert_eq!(errors[0], &want);

    let wait_settle = "fn none<T>() -> T? {\n    None\n}\nfn main() {\n    let x = none()\n    if x == None {\n        print(1)\n    }\n    print(x ?? 1)\n}\n";
    let (_, ds) = checked(wait_settle);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "waiting call with settle: {errors:?}");
    let want: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("x".to_string()),
        local: Some("x".to_string()),
        help: None,
        fix: Some((span_at(wait_settle, 5, 9, "x"), "i64?".to_string())),
        at: span_at(wait_settle, 6, 8, "x"),
    }
    .into();
    assert_eq!(errors[0], &want);

    let pattern_bind = "fn main() {\n    let x = None\n    let Some(y) = x else {\n        return\n    }\n    print(y.len())\n    let s: string = y\n    print(s)\n}\n";
    let (_, ds) = checked(pattern_bind);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "pattern binding: {errors:?}");
    let want: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("y".to_string()),
        local: Some("x".to_string()),
        help: None,
        fix: Some((span_at(pattern_bind, 2, 9, "x"), "string?".to_string())),
        at: span_at(pattern_bind, 6, 11, "y"),
    }
    .into();
    assert_eq!(errors[0], &want);

    let fill_local = "fn main() {\n    let v = [None; 3]\n    print(v[0] == None)\n}\n";
    let (_, ds) = checked(fill_local);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "open array fill comparison: {errors:?}");
    let want: Diagnostic = DiagnosticKind::CannotInferAtUse {
        expr: Some("v[0]".to_string()),
        local: Some("v".to_string()),
        help: Some(CannotInferUseHelp::Binding {
            binding: "v".to_string(),
            placeholder: "[...]",
        }),
        fix: None,
        at: span_at(fill_local, 3, 11, "v[0]"),
    }
    .into();
    assert_eq!(errors[0], &want);
}

#[test]
fn literal_should_not_fit_the_type_a_use_gives() {
    // GIVEN an open integer local whose literal does not fit the `u8` a later use gives
    // WHEN `sisu check` runs on each program
    // THEN each reports one E0040 or E0042 at the literal with a second label at the use.
    //      Direct, in-expression, and join-local literals keep no second label.
    with_prelude();

    let rows = [
        (
            "typed let settles out-of-range local literal",
            "fn main() {\n    let n = 300\n    let b: u8 = n\n    print(b)\n}\n",
            Code::IntegerDoesNotFit,
            (2, 13, "300"),
            vec![(3, 17, "n")],
        ),
        (
            "typed let settles negative local literal to u8",
            "fn main() {\n    let n = -5\n    let b: u8 = n\n    print(b)\n}\n",
            Code::NegatedU8,
            (2, 13, "-5"),
            vec![(3, 17, "n")],
        ),
        (
            "typed let settles large negative local literal once",
            "fn main() {\n    let n = -300\n    let b: u8 = n\n    print(b)\n}\n",
            Code::NegatedU8,
            (2, 13, "-300"),
            vec![(3, 17, "n")],
        ),
        (
            "reassigned large negative literal settles to u8 once",
            "fn main() {\n    let mut n = 1\n    n = -300\n    let b: u8 = n\n    print(b)\n}\n",
            Code::NegatedU8,
            (3, 9, "-300"),
            vec![(4, 17, "n")],
        ),
        (
            "element read settles out-of-range array literal",
            "fn main() {\n    let v = [300]\n    let b: u8 = v[0]\n    print(b)\n    print(v.len())\n}\n",
            Code::IntegerDoesNotFit,
            (2, 14, "300"),
            vec![(3, 17, "v[0]")],
        ),
        (
            "addition settles out-of-range local literal",
            "fn main() {\n    let n = 300\n    let a: u8 = 1\n    print(n + a)\n}\n",
            Code::IntegerDoesNotFit,
            (2, 13, "300"),
            vec![(4, 15, "a")],
        ),
        (
            "equality settles out-of-range local literal",
            "fn main() {\n    let n = 300\n    let a: u8 = 1\n    print(n == a)\n}\n",
            Code::IntegerDoesNotFit,
            (2, 13, "300"),
            vec![(4, 16, "a")],
        ),
        (
            "typed let over addition settles out-of-range local literal",
            "fn main() {\n    let n = 300\n    let b: u8 = n + 1\n    print(b)\n}\n",
            Code::IntegerDoesNotFit,
            (2, 13, "300"),
            vec![(3, 17, "n + 1")],
        ),
        (
            "direct typed let keeps no second label",
            "fn main() {\n    let b: u8 = 300\n    print(b)\n}\n",
            Code::IntegerDoesNotFit,
            (2, 17, "300"),
            vec![],
        ),
        (
            "in-expression out-of-range literal keeps no overlapping second label",
            "fn main() {\n    let n = 1\n    let b: u8 = n + 300\n    print(b)\n}\n",
            Code::IntegerDoesNotFit,
            (3, 21, "300"),
            vec![],
        ),
        (
            "non-local array join literal keeps no second label",
            "fn main() {\n    let a: u8 = 1\n    let xs = [a, 300]\n    print(xs.len())\n}\n",
            Code::IntegerDoesNotFit,
            (3, 18, "300"),
            vec![],
        ),
    ];
    for (row, src, code, pos, secondary) in rows {
        let starts: Vec<_> = secondary
            .iter()
            .map(|&(line, col, _)| (line, col))
            .collect();
        let d = diagnostic_row(row, src, code, pos, &starts);
        let got_secondary: Vec<_> = d
            .secondary()
            .iter()
            .map(|(s, _)| (at(src, *s).0, at(src, *s).1, &src[s.range()]))
            .collect();
        assert_eq!(got_secondary, secondary, "row `{row}` secondary spans");
    }
}

/// One row expecting E0032, a literal label, and one unsafe float fix.
type ClosedIntFloatFixRow<'a> = (
    &'a str,
    &'a str,
    (usize, usize, &'a str),
    &'a [(usize, usize)],
    (usize, usize, &'a str, &'a str),
);

/// Checks each row that expects E0032, a literal label, and one unsafe float fix that checks clean.
fn assert_closed_int_float_fixes(rows: &[ClosedIntFloatFixRow<'_>]) {
    for &(row, src, pos, secondary, edit) in rows {
        let d = diagnostic_row(row, src, Code::Mismatch, pos, secondary);
        assert_eq!(
            fixes(src, &d),
            [(false, vec![(edit.0, edit.1, edit.2, edit.3.to_string())])],
            "row `{row}`"
        );
        let fixed = applied(src, &d);
        let (_, ds) = checked(&fixed);
        let errors: Vec<_> = ds
            .iter()
            .filter(|diag| diag.code().severity() == Severity::Error)
            .collect();
        assert!(
            errors.is_empty(),
            "row `{row}` fix should check cleanly:\n{fixed}\n{errors:?}"
        );
    }
}

#[test]
fn float_beside_a_closed_int_should_name_the_literal() {
    // GIVEN an arithmetic operator or compound assignment mixing `f64` and a closed integer local
    // WHEN `sisu check` runs on each program
    // THEN each reports E0032 labeling the literal with an unsafe `.0` fix that checks cleanly
    with_prelude();

    assert_closed_int_float_fixes(&[
        (
            "compound assignment adds float to closed zero",
            "fn main() {\n    let xs: [f64] = [1.5, 2.5]\n    let mut sum = 0\n    for x in xs {\n        sum += x\n    }\n    print(sum)\n}\n",
            (5, 13, "+="),
            &[(3, 19), (5, 9), (5, 16)],
            (3, 19, "0", "0.0"),
        ),
        (
            "addition with closed zero on left",
            "fn main() {\n    let n = 0\n    let x: f64 = 1.5\n    print(n + x)\n}\n",
            (4, 13, "+"),
            &[(2, 13), (4, 11), (4, 15)],
            (2, 13, "0", "0.0"),
        ),
        (
            "addition with closed zero on right",
            "fn main() {\n    let n = 0\n    let x: f64 = 1.5\n    print(x + n)\n}\n",
            (4, 13, "+"),
            &[(2, 13), (4, 11), (4, 15)],
            (2, 13, "0", "0.0"),
        ),
        (
            "compound assignment with non-zero decimal literal",
            "fn main() {\n    let mut sum = 42\n    let x: f64 = 1.5\n    sum += x\n    print(sum)\n}\n",
            (4, 9, "+="),
            &[(2, 19), (4, 5), (4, 12)],
            (2, 19, "42", "42.0"),
        ),
        (
            "decimal literal with digit separator",
            "fn main() {\n    let n = 1_000\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            &[(2, 13), (3, 11), (3, 15)],
            (2, 13, "1_000", "1_000.0"),
        ),
        (
            "negative decimal literal",
            "fn main() {\n    let n = -5\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            &[(2, 13), (3, 11), (3, 15)],
            (2, 13, "-5", "-5.0"),
        ),
        (
            "negated open local beside float labels the literal",
            "fn main() {\n    let n = 0\n    let m = -n\n    print(m + 1.5)\n}\n",
            (4, 13, "+"),
            &[(2, 13), (4, 11), (4, 15)],
            (2, 13, "0", "0.0"),
        ),
    ]);
}

#[test]
fn comparison_beside_a_closed_int_should_name_the_literal() {
    // GIVEN a comparison operator mixing `f64` and a closed integer literal local
    // WHEN `sisu check` runs on each program
    // THEN each reports E0032 labeling the literal with an unsafe `.0` fix that checks cleanly
    with_prelude();

    assert_closed_int_float_fixes(&[
        (
            "less-than comparison with closed integer on left",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(n < x)\n}\n",
            (4, 13, "<"),
            &[(2, 13), (4, 11), (4, 15)],
            (2, 13, "5", "5.0"),
        ),
        (
            "equality comparison with closed integer on right",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(x == n)\n}\n",
            (4, 13, "=="),
            &[(2, 13), (4, 11), (4, 16)],
            (2, 13, "5", "5.0"),
        ),
        (
            "inequality comparison with closed integer on left",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(n != x)\n}\n",
            (4, 13, "!="),
            &[(2, 13), (4, 11), (4, 16)],
            (2, 13, "5", "5.0"),
        ),
        (
            "less-or-equal comparison with closed integer on left",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(n <= x)\n}\n",
            (4, 13, "<="),
            &[(2, 13), (4, 11), (4, 16)],
            (2, 13, "5", "5.0"),
        ),
        (
            "greater-than comparison with closed integer on left",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(n > x)\n}\n",
            (4, 13, ">"),
            &[(2, 13), (4, 11), (4, 15)],
            (2, 13, "5", "5.0"),
        ),
        (
            "greater-or-equal comparison with closed integer on left",
            "fn main() {\n    let n = 5\n    let x: f64 = 1.5\n    print(n >= x)\n}\n",
            (4, 13, ">="),
            &[(2, 13), (4, 11), (4, 16)],
            (2, 13, "5", "5.0"),
        ),
    ]);
}

#[test]
fn prefixed_integer_beside_a_float_should_get_no_fix() {
    // GIVEN a non-decimal integer literal local mixed with `f64`
    // WHEN `sisu check` runs on each program
    // THEN each labels the literal without offering a broken float fix
    with_prelude();

    let rows = [
        (
            "hex literal labels literal with no float fix",
            "fn main() {\n    let n = 0xff\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            vec![(2, 13), (3, 11), (3, 15)],
        ),
        (
            "binary literal labels literal with no float fix",
            "fn main() {\n    let n = 0b1010\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            vec![(2, 13), (3, 11), (3, 15)],
        ),
        (
            "octal literal labels literal with no float fix",
            "fn main() {\n    let n = 0o77\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            vec![(2, 13), (3, 11), (3, 15)],
        ),
    ];
    for (row, src, pos, secondary) in rows {
        let d = diagnostic_row(row, src, Code::Mismatch, pos, &secondary);
        assert!(d.fixes().is_empty(), "row `{row}` should offer no fix");
    }
}

#[test]
fn declared_or_used_local_beside_a_float_should_get_no_literal_label() {
    // GIVEN a typed, non-literal, or previously used `i64` local mixed with `f64`
    // WHEN `sisu check` runs on each program
    // THEN none adds a literal label or float fix
    with_prelude();

    let rows = [
        (
            "typed i64 local gets no literal label or fix",
            "fn main() {\n    let mut sum: i64 = 0\n    let x: f64 = 1.5\n    sum += x\n    print(sum)\n}\n",
            (4, 9, "+="),
            vec![(4, 5), (4, 12)],
        ),
        (
            "typed i64 local in comparison gets no literal label or fix",
            "fn main() {\n    let n: i64 = 5\n    let x: f64 = 1.5\n    print(n < x)\n}\n",
            (4, 13, "<"),
            vec![(4, 11), (4, 15)],
        ),
        (
            "non-literal initializer gets no literal label or fix",
            "fn count() -> i64 {\n    0\n}\nfn main() {\n    let mut sum = count()\n    let x: f64 = 1.5\n    sum += x\n    print(sum)\n}\n",
            (7, 9, "+="),
            vec![(7, 5), (7, 12)],
        ),
        (
            "local already bound to i64 keeps earlier-use label and no float fix",
            "fn main() {\n    let n = 0\n    let a: i64 = n\n    print(n + 1.5)\n    print(a)\n}\n",
            (4, 13, "+"),
            vec![(3, 18), (4, 11), (4, 15)],
        ),
        (
            "use-narrowed array element keeps earlier-use label without duplicating literal",
            "fn main() {\n    let mut v = []\n    v.push(7)\n    print(v[0] + 1.5)\n}\n",
            (4, 16, "+"),
            vec![(3, 12), (4, 11), (4, 18)],
        ),
    ];
    for (row, src, pos, secondary) in rows {
        let d = diagnostic_row(row, src, Code::Mismatch, pos, &secondary);
        assert!(d.fixes().is_empty(), "row `{row}` should offer no fix");
    }
}

#[test]
fn failed_sibling_or_poisoned_context_should_not_cascade_e0050_on_open_local() {
    // GIVEN an unannotated local `None` or `[]` beside an untyped failed sibling or in a
    //     poisoned context
    // WHEN `sisu check` runs
    // THEN it reports only the primary error and no cascading E0050 on the local.
    //      An unrelated error still reports E0050, and a later valid use still unifies the local.
    with_prelude();

    let rows: [(&str, &str, &[Code]); 15] = [
        (
            "callee parameter with unknown type poisons open array without panic",
            "fn wants_optional(_p: NoSuchType?) -> i64 { 0 }\nfn main() {\n    let wrong = []\n    print(wants_optional(wrong))\n}\n",
            &[Code::UnknownType],
        ),
        (
            "callee parameter with unknown type poisons open None without panic",
            "fn show(_p: string0) -> string { \"\" }\nfn main() {\n    let x = Option.None\n    print(show(x))\n}\n",
            &[Code::UnknownType],
        ),
        (
            "struct field with unknown type poisons open array without panic",
            "struct S { _f: NoSuch }\nfn main() {\n    let wrong = []\n    let _ = S(_f: wrong)\n}\n",
            &[Code::UnknownType],
        ),
        (
            "coalesce right side fails untyped",
            "fn main() {\n    let v = None\n    let _ = v ?? missing\n}\n",
            &[Code::BindingNotFound],
        ),
        (
            "coalesce left side fails untyped",
            "fn main() {\n    let v = []\n    let _ = missing ?? v\n}\n",
            &[Code::BindingNotFound],
        ),
        (
            "loop break open local then untyped failed dbg break",
            "struct S { b: bool }\nfn main() {\n    let v = []\n    let _ = {\n        let mut i = 1\n        loop {\n            if i == 0 { break v }\n            i -= 1\n            break dbg(if (S(b: \"x\").b) { [\"a\"] } else { [\"b\"] })\n        }\n    }\n}\n",
            &[Code::Mismatch],
        ),
        (
            "loop untyped failed dbg break then break open local",
            "struct S { b: bool }\nfn main() {\n    let v = []\n    let _ = {\n        let mut i = 1\n        loop {\n            if i == 0 { break dbg(if (S(b: \"x\").b) { [\"a\"] } else { [\"b\"] }) }\n            i -= 1\n            break v\n        }\n    }\n}\n",
            &[Code::Mismatch],
        ),
        (
            "generic call open local then untyped failed sibling",
            "fn f<T>(_a: T, _b: T) {}\nfn main() {\n    let v = []\n    f(v, missing)\n}\n",
            &[Code::BindingNotFound],
        ),
        (
            "generic call untyped failed sibling then open local",
            "fn f<T>(_a: T, _b: T) {}\nfn main() {\n    let v = []\n    f(missing, v)\n}\n",
            &[Code::BindingNotFound],
        ),
        (
            "generic struct constructor open local then untyped failed field",
            "struct Pair<A> { a: A; b: A }\nfn main() {\n    let v = []\n    let _ = Pair(a: v, b: missing)\n}\n",
            &[Code::BindingNotFound],
        ),
        (
            "unknown callee with open local argument",
            "fn main() {\n    let v = []\n    let _ = missing(v)\n}\n",
            &[Code::FunctionNotFound],
        ),
        (
            "declared unknown type initialized by open local",
            "fn main() {\n    let v = []\n    let _x: NoSuch = v\n}\n",
            &[Code::UnknownType],
        ),
        (
            "poisoned use still lets a later valid use unify and report conflicts",
            "fn main() {\n    let v = []\n    let _ = missing(v)\n    let _a: [i64] = v\n    let _b: [string] = v\n}\n",
            &[Code::FunctionNotFound, Code::Mismatch],
        ),
        (
            "unrelated error does not silence an unused open local",
            "fn main() {\n    let v = []\n    let _ = missing(1)\n}\n",
            &[Code::CannotInfer, Code::FunctionNotFound],
        ),
        (
            "unrelated error does not silence E0050 on dbg of an open local",
            "fn main() {\n    print(nope)\n    let v = []\n    print(dbg(v).len())\n}\n",
            &[Code::BindingNotFound, Code::CannotInfer],
        ),
    ];
    for (row, src, want) in rows {
        let got: Vec<Code> = diags(src)
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code())
            .collect();
        assert_eq!(got, want, "row `{row}`:\n{src}");
    }
}

#[test]
fn format_specs_on_open_locals_should_resolve_after_settlement() {
    // GIVEN string interpolations with `.precision` on open locals
    // WHEN later uses settle the local to `f64`, settle it to `i64`, or leave it unsettled
    // THEN `f64` checks clean, `i64` reports E0111 with `i64`, and unsettled reports only E0050
    with_prelude();

    let valid = "fn main() {\n    let mut v = []\n    let mut i = 0\n    while i < 2 {\n        if i == 1 {\n            print(\"{v[0]:.2}\")\n        }\n        v.push(1.5)\n        i += 1\n    }\n}\n";
    assert_eq!(local_type(valid, "main", "v"), "[f64]");

    let wrong_int = "fn main() {\n    let mut v = []\n    let mut i = 0\n    while i < 2 {\n        if i == 1 {\n            print(\"{v[0]:.2}\")\n        }\n        v.push(42)\n        i += 1\n    }\n}\n";
    let (_, ds) = checked(wrong_int);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "i64 precision: {errors:?}");
    let want: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "i64".to_string(),
        at: span_at(wrong_int, 6, 25, ":.2"),
        help: Some(crate::diagnostic::PrecisionHelp::Convert(
            "v[0]".to_string(),
        )),
    }
    .into();
    assert_eq!(errors[0], &want);

    let unsettled = "fn main() {\n    let x = None\n    print(\"{x:.2}\")\n}\n";
    let got: Vec<Code> = diags(unsettled)
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| d.code())
        .collect();
    assert_eq!(got, [Code::CannotInfer], "unsettled precision: {got:?}");
}

#[test]
fn qualified_enum_pattern_on_open_local_should_check_bounds() {
    // GIVEN a generic enum with an interface bound and a type alias for it
    // WHEN a qualified or aliased enum pattern settles an open local with a non-conforming type
    // THEN `sisu check` rejects each form with E0154
    let header = "interface Foo {\n    fn foo(self) -> i64\n}\n\
        enum Wrap<T: Foo> {\n    One(T)\n    Empty\n}\n\
        type W<T> = Wrap<T>\n\
        struct Bar {\n    n: i64\n}\n";
    let rows = [
        (
            "match with qualified enum pattern",
            format!(
                "{header}fn main() {{\n    let mut v = []\n    if false {{\n        match v[0] {{\n            Wrap.One(x) => {{ let b: Bar = x; print(b.n) }}\n            Wrap.Empty => print(2)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "match with aliased enum pattern",
            format!(
                "{header}fn main() {{\n    let mut v = []\n    if false {{\n        match v[0] {{\n            W.One(x) => {{ let b: Bar = x; print(b.n) }}\n            W.Empty => print(2)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "if let with qualified enum pattern",
            format!(
                "{header}fn main() {{\n    let mut v = []\n    if false {{\n        if let Wrap.One(x) = v[0] {{\n            let b: Bar = x\n            print(b.n)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "let else with qualified enum pattern",
            format!(
                "{header}fn main() {{\n    let mut v = []\n    if false {{\n        let Wrap.One(x) = v[0] else {{ return }}\n        let b: Bar = x\n        print(b.n)\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
    ];
    for (row, src) in rows {
        let got: Vec<Code> = diags(&src)
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code())
            .collect();
        assert_eq!(got, [Code::NotConform], "row `{row}`:\n{src}");
    }
}

#[test]
fn function_tail_return_should_report_labels_and_conflicts_like_return() {
    // GIVEN functions whose tail expressions settle or conflict with an open local
    // WHEN `sisu check` runs on each program
    // THEN E0040 and E0042 label the tail, tail conflicts report E0032, and conflicted locals stay
    // quiet
    with_prelude();

    let fit = "fn f() -> u8 {\n    let n = 300\n    n\n}\nfn main() { print(f()) }\n";
    diagnostic_row(
        "tail u8 E0040",
        fit,
        Code::IntegerDoesNotFit,
        (2, 13, "300"),
        &[(3, 5)],
    );

    let fit_opt = "fn f() -> u8? {\n    let n = 300\n    n\n}\nfn main() { print(f() ?? 0) }\n";
    diagnostic_row(
        "tail u8? E0040",
        fit_opt,
        Code::IntegerDoesNotFit,
        (2, 13, "300"),
        &[(3, 5)],
    );

    let neg = "fn f() -> u8 {\n    let n = 5\n    let m = -n\n    print(m)\n    n\n}\nfn main() { print(f()) }\n";
    diagnostic_row(
        "tail u8 E0042",
        neg,
        Code::NegatedU8,
        (3, 13, "-n"),
        &[(5, 5)],
    );

    let tail_conflict = "fn f() -> [string] {\n    let mut v = []\n    v.push(1)\n    v\n}\nfn main() { print(f().len()) }\n";
    assert_uses_disagree(
        "tail return reports S9 conflict",
        tail_conflict,
        "v",
        (4, 5, "v", "[string]"),
        &[(3, 12, "1", "[i64]")],
    );

    let after_conflict = "fn f(c: bool) -> string? {\n    let mut x = None\n    if c {\n        return x\n    }\n    x = Some(1)\n    x\n}\nfn main() { print(f(false) ?? \"\") }\n";
    assert_uses_disagree(
        "tail return after conflict stays quiet",
        after_conflict,
        "x",
        (6, 9, "Some(1)", "i64?"),
        &[(4, 16, "x", "string?")],
    );
}

#[test]
fn nested_open_locals_should_keep_earliest_owner_and_report_uses_disagree_in_both_orders() {
    // GIVEN an earlier open local `a` that holds a later open local `b`
    // WHEN later uses settle `a` and `b` to disagreeing types in either order
    // THEN each reports `UsesDisagree` naming `a` with labels on both uses
    let rows: &[(&str, &str, &str, UseLabel<'_>, &[UseLabel<'_>])] = &[
        (
            "Some(b) settled via a then b.push names a",
            "fn main() {\n    let mut a = None\n    let mut b = []\n    a = Some(b)\n    a = Some([1])\n    b.push(\"s\")\n    print(a == None)\n}\n",
            "a",
            (6, 12, "\"s\"", "[string]?"),
            &[(5, 9, "Some([1])", "[i64]?")],
        ),
        (
            "Some(b) settled via b.push then a = Some([1]) names a",
            "fn main() {\n    let mut a = None\n    let mut b = []\n    a = Some(b)\n    b.push(\"s\")\n    a = Some([1])\n    print(a == None)\n}\n",
            "a",
            (6, 9, "Some([1])", "[i64]?"),
            &[(5, 12, "\"s\"", "[string]?")],
        ),
        (
            "a.push(b) settled via a then b names a",
            "fn main() {\n    let mut a = []\n    let mut b = []\n    a.push(b)\n    a.push([1])\n    b.push(\"s\")\n    print(a.len())\n}\n",
            "a",
            (6, 12, "\"s\"", "[[string]]"),
            &[(5, 12, "[1]", "[[i64]]")],
        ),
        (
            "a.push(b) settled via b then a names a",
            "fn main() {\n    let mut a = []\n    let mut b = []\n    a.push(b)\n    b.push(\"s\")\n    a.push([1])\n    print(a.len())\n}\n",
            "a",
            (6, 12, "[1]", "[[i64]]"),
            &[(5, 12, "\"s\"", "[[string]]")],
        ),
        (
            "coalesce linking a and b names a",
            "fn main() {\n    let mut a = None\n    let mut b = None\n    let c = a ?? b\n    a = Some(Some(1))\n    b = Some(\"s\")\n    print(c == None)\n}\n",
            "a",
            (6, 9, "Some(\"s\")", "string??"),
            &[(5, 9, "Some(Some(1))", "i64??")],
        ),
    ];
    for &(row, src, name, primary, others) in rows {
        assert_uses_disagree(row, src, name, primary, others);
    }
}

#[test]
fn operator_dispatch_and_convert_should_record_int_use_for_uses_disagree() {
    // GIVEN an open integer settled by operator dispatch or a conversion call
    // WHEN a later use gives it `u8`
    // THEN `UsesDisagree` labels the operator or conversion call
    let dispatch = "struct Box<T> {\n    v: T\n}\nextend Box<i64>: Eq {\n    fn eq(self, other: Box<i64>) -> bool { self.v == other.v }\n}\nfn main() {\n    let b = Box(v: 1)\n    print(b == b)\n    let c: Box<u8> = b\n    print(c.v)\n}\n";
    assert_uses_disagree(
        "operator dispatch settles Box(v: 1) to Box<i64>",
        dispatch,
        "b",
        (10, 22, "b", "Box<u8>"),
        &[(9, 11, "b == b", "Box<i64>")],
    );

    let convert = "fn main() {\n    let n = 5\n    let x = i64(n)\n    print(x)\n    let b: u8 = n\n    print(b)\n}\n";
    let (_, ds) = checked(convert);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2, "convert settle: {errors:?}");
    let want: Diagnostic = DiagnosticKind::UsesDisagree {
        name: "n".to_string(),
        at: span_at(convert, 5, 17, "n"),
        ty: "u8".to_string(),
        others: vec![(span_at(convert, 3, 17, "n"), "i64".to_string())],
    }
    .into();
    assert_eq!(errors[1], &want);
}

#[test]
fn comparing_one_open_int_many_times_should_scale_linearly() {
    // GIVEN one open integer local compared in N `if` conditions and settled at the end
    // WHEN `sisu check` runs for N = 50, 100, and 150
    // THEN `Table::bind`'s circle walk runs only once on final settlement, scaling linearly in N
    let measure = |n: usize| {
        use std::fmt::Write as _;
        let mut src = String::from("fn main() {\n    let n = 5\n");
        for i in 0..n {
            let _ = writeln!(src, "    if n == {i} {{ print({i}) }}");
        }
        src.push_str("    let b: u8 = n\n    print(b)\n}\n");
        infer::BIND_CIRCLE_STEPS.set(0);
        let (_, ds) = checked(&src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "n={n}: {errors:?}");
        infer::BIND_CIRCLE_STEPS.get()
    };
    let (a, b, c) = (measure(50), measure(100), measure(150));
    assert_near_linear_for("bind circle steps: ", a, b, c);
}

#[test]
fn arithmetic_on_open_any_locals_should_wait_for_later_settlement() {
    // GIVEN arithmetic (`+`, `-`, `*`, `%`, unary `-`, `+=`) on two open `Any` locals
    // WHEN a later use settles the local to `string`, `f64`, or a disallowed type
    // THEN valid `string` and `f64` programs check clean and disallowed types report their error
    let valid_rows = [
        (
            "plus on open array elements settled to string",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        print(a[0] + a[1])\n    }\n    a.push(\"x\")\n}\n",
            "a",
            "[string]",
        ),
        (
            "accumulator loop on open optional settled to f64",
            "fn main() {\n    let xs = [1.5, 2.5]\n    let mut best = None\n    for x in xs {\n        if let Some(b) = best {\n            best = Some(b + b)\n        }\n        best = Some(x)\n    }\n    print(best ?? 0.0)\n}\n",
            "best",
            "f64?",
        ),
        (
            "unary minus on open array element settled to f64",
            "fn main() {\n    let mut a = []\n    if a.len() > 0 {\n        print(-a[0])\n    }\n    a.push(1.5)\n}\n",
            "a",
            "[f64]",
        ),
        (
            "multiply and remainder on open array elements settled to f64",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        print(a[0] * a[1])\n        print(a[0] % a[1])\n    }\n    a.push(1.5)\n}\n",
            "a",
            "[f64]",
        ),
        (
            "compound += on open array elements settled to string",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        a[0] += a[1]\n    }\n    a.push(\"x\")\n}\n",
            "a",
            "[string]",
        ),
        (
            "compound += on open array elements settled to f64",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        a[0] += a[1]\n    }\n    a.push(1.5)\n}\n",
            "a",
            "[f64]",
        ),
    ];
    for (row, src, name, want) in valid_rows {
        assert_eq!(local_type(src, "main", name), want, "row `{row}`");
    }

    let invalid_rows: [(&str, &str, &[Code]); 4] = [
        (
            "plus on open array elements settled to bool",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        print(a[0] + a[1])\n    }\n    a.push(true)\n}\n",
            &[Code::Mismatch],
        ),
        (
            "minus on open array elements settled to string",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        print(a[0] - a[1])\n    }\n    a.push(\"x\")\n}\n",
            &[Code::Mismatch],
        ),
        (
            "plus on open array elements settled to char",
            "fn main() {\n    let mut a = []\n    if a.len() > 1 {\n        print(a[0] + a[1])\n    }\n    a.push('a')\n}\n",
            &[Code::ArithmeticOnChar],
        ),
        (
            "unary minus on open array element settled to u8",
            "fn main() {\n    let mut a = []\n    if a.len() > 0 {\n        print(-a[0])\n    }\n    a.push(1)\n    let b: u8 = a[0]\n    print(b)\n}\n",
            &[Code::NegatedU8],
        ),
    ];
    for (row, src, want) in invalid_rows {
        let got: Vec<Code> = diags(src)
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code())
            .collect();
        assert_eq!(got, want, "row `{row}`:\n{src}");
    }
}

#[test]
fn mismatch_against_open_int_local_should_show_i64_not_underscore() {
    // GIVEN an open integer local or array of integer literals
    // WHEN a non-number literal (`None`, `[]`, `[None]`) is written to it
    // THEN E0032 names `i64` or `[i64]`, never `_`
    let rows = [
        (
            "assign None to open int local",
            "fn main() {\n    let mut a = 1\n    a = None\n    print(a)\n}\n",
            DiagnosticKind::Mismatch {
                want: Expected::Types(vec!["i64".to_string()]),
                got: "None".to_string(),
                at: span_at(
                    "fn main() {\n    let mut a = 1\n    a = None\n    print(a)\n}\n",
                    3,
                    9,
                    "None",
                ),
                origin: Some(MismatchOrigin::Assigned {
                    name: "a".to_string(),
                    ty: "i64".to_string(),
                    at: span_at(
                        "fn main() {\n    let mut a = 1\n    a = None\n    print(a)\n}\n",
                        2,
                        13,
                        "a",
                    ),
                }),
                fix: None,
                optional_unwrap: OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            },
        ),
        (
            "push None to open int array",
            "fn main() {\n    let mut v = [1]\n    v.push(None)\n    print(v.len())\n}\n",
            DiagnosticKind::Mismatch {
                want: Expected::Types(vec!["i64".to_string()]),
                got: "None".to_string(),
                at: span_at(
                    "fn main() {\n    let mut v = [1]\n    v.push(None)\n    print(v.len())\n}\n",
                    3,
                    12,
                    "None",
                ),
                origin: None,
                fix: None,
                optional_unwrap: OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            },
        ),
        (
            "assign empty array to open int local",
            "fn main() {\n    let mut b = 1\n    b = []\n    print(b)\n}\n",
            DiagnosticKind::Mismatch {
                want: Expected::Types(vec!["i64".to_string()]),
                got: "[]".to_string(),
                at: span_at(
                    "fn main() {\n    let mut b = 1\n    b = []\n    print(b)\n}\n",
                    3,
                    9,
                    "[]",
                ),
                origin: Some(MismatchOrigin::Assigned {
                    name: "b".to_string(),
                    ty: "i64".to_string(),
                    at: span_at(
                        "fn main() {\n    let mut b = 1\n    b = []\n    print(b)\n}\n",
                        2,
                        13,
                        "b",
                    ),
                }),
                fix: None,
                optional_unwrap: OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            },
        ),
    ];
    for (row, src, kind) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let want: Diagnostic = kind.into();
        assert_eq!(errors[0], &want, "row `{row}`");
    }
}

#[test]
fn aliased_optional_and_nested_enum_patterns_should_check_bounds() {
    // GIVEN optional-enum aliases and an unbounded enum alias wrapping a bounded struct
    // WHEN a pattern settles an open local with a non-conforming type
    // THEN `sisu check` rejects each form with E0154
    let opt_header = "interface Foo {\n    fn foo(self) -> i64\n}\n\
        enum Wrap<T: Foo> {\n    One(T)\n    Empty\n}\n\
        type OptWrap<T> = Wrap<T>?\n\
        type OptOptWrap<T> = Wrap<T>??\n\
        struct Bar {\n    n: i64\n}\n";
    let nested_header = "interface Foo {\n    fn foo(self) -> i64\n}\n\
        struct Box<T: Foo> {\n    v: T\n}\n\
        enum Plain<U> {\n    One(U)\n    Empty\n}\n\
        type Ali<T> = Plain<Box<T>>\n\
        struct Bar {\n    n: i64\n}\n";
    let rows = [
        (
            "match with optional enum alias",
            format!(
                "{opt_header}fn main() {{\n    let mut v = []\n    if false {{\n        match v[0] {{\n            OptWrap.None => print(1)\n            OptWrap.Some(One(x)) => {{ let b: Bar = x; print(b.n) }}\n            OptWrap.Some(Empty) => print(2)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "if let with optional enum alias",
            format!(
                "{opt_header}fn main() {{\n    let mut v = []\n    if false {{\n        if let OptWrap.Some(One(x)) = v[0] {{\n            let b: Bar = x\n            print(b.n)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "let else with optional enum alias",
            format!(
                "{opt_header}fn main() {{\n    let mut v = []\n    if false {{\n        let OptWrap.Some(One(x)) = v[0] else {{ return }}\n        let b: Bar = x\n        print(b.n)\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "if let with double optional enum alias",
            format!(
                "{opt_header}fn main() {{\n    let mut v = []\n    if false {{\n        if let OptOptWrap.Some(Some(One(x))) = v[0] {{\n            let b: Bar = x\n            print(b.n)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "match with nested bounded struct inside enum alias",
            format!(
                "{nested_header}fn main() {{\n    let mut v = []\n    if false {{\n        match v[0] {{\n            Ali.One(x) => {{ let b: Bar = x.v; print(b.n) }}\n            Ali.Empty => print(2)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
        (
            "if let with nested bounded struct inside enum alias",
            format!(
                "{nested_header}fn main() {{\n    let mut v = []\n    if false {{\n        if let Ali.One(x) = v[0] {{\n            let b: Bar = x.v\n            print(b.n)\n        }}\n    }}\n    print(v.len())\n}}\n"
            ),
        ),
    ];
    for (row, src) in rows {
        let got: Vec<Code> = diags(&src)
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code())
            .collect();
        assert_eq!(got, [Code::NotConform], "row `{row}`:\n{src}");
    }
}

#[test]
fn deferred_format_patching_should_scale_linearly() {
    // GIVEN N deferred formatted interpolations or one interpolation with N formatted parts
    // WHEN `sisu check` runs for N = 50, 100, and 150
    // THEN `patch_deferred_formats` visits each format in linear time
    let measure_many = |n: usize| {
        use std::fmt::Write as _;
        let mut src = String::from("fn main() {\n    let mut v = []\n    if false {\n");
        for _ in 0..n {
            let _ = writeln!(src, "        print(\"{{v[0]:5}}\")");
        }
        src.push_str("    }\n    v.push(42)\n    print(v[0])\n}\n");
        string::DEFERRED_FORMAT_STEPS.set(0);
        let (_, ds) = checked(&src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "many n={n}: {errors:?}");
        string::DEFERRED_FORMAT_STEPS.get()
    };
    let (a, b, c) = (measure_many(50), measure_many(100), measure_many(150));
    assert_near_linear_for("deferred format many interpolations: ", a, b, c);

    let measure_parts = |n: usize| {
        let mut src =
            String::from("fn main() {\n    let mut v = []\n    if false {\n        print(\"");
        for _ in 0..n {
            src.push_str("{v[0]:5}");
        }
        src.push_str("\")\n    }\n    v.push(42)\n    print(v[0])\n}\n");
        string::DEFERRED_FORMAT_STEPS.set(0);
        let (_, ds) = checked(&src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "parts n={n}: {errors:?}");
        string::DEFERRED_FORMAT_STEPS.get()
    };
    let (a, b, c) = (measure_parts(50), measure_parts(100), measure_parts(150));
    assert_near_linear_for("deferred format many parts: ", a, b, c);
}

#[test]
fn precision_spec_on_open_int_local_should_wait_for_settlement() {
    // GIVEN an open integer local formatted with `.precision`
    // WHEN a later use settles the local to `u8`, `u8?`, or leaves it to default to `i64`
    // THEN `u8` and `u8?` report E0111 with no broken fix and `i64` keeps its `f64(...)` fix
    with_prelude();

    let u8_src =
        "fn main() {\n    let n = 5\n    print(\"{n:.2}\")\n    let b: u8 = n\n    print(b)\n}\n";
    let (_, ds) = checked(u8_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "u8 precision: {errors:?}");
    let want_u8: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "u8".to_string(),
        at: span_at(u8_src, 3, 14, ":.2"),
        help: Some(crate::diagnostic::PrecisionHelp::Convert("n".to_string())),
    }
    .into();
    assert_eq!(errors[0], &want_u8);

    let arith_u8_src = "fn main() {\n    let n = 5\n    print(\"{n + 1:.2}\")\n    let b: u8 = n\n    print(b)\n}\n";
    let (_, ds) = checked(arith_u8_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "arith u8 precision: {errors:?}");
    let want_arith_u8: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "u8".to_string(),
        at: span_at(arith_u8_src, 3, 18, ":.2"),
        help: Some(crate::diagnostic::PrecisionHelp::Convert(
            "n + 1".to_string(),
        )),
    }
    .into();
    assert_eq!(errors[0], &want_arith_u8);

    let opt_u8_src = "fn main() {\n    let x = Some(5)\n    print(\"{x:.2}\")\n    let y: u8? = x\n    print(y ?? 0)\n}\n";
    let (_, ds) = checked(opt_u8_src);
    assert_eq!(ds.len(), 1, "optional u8 precision without W0015: {ds:?}");
    let want_opt: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "u8?".to_string(),
        at: span_at(opt_u8_src, 3, 14, ":.2"),
        help: None,
    }
    .into();
    assert_eq!(&ds[0], &want_opt);

    // Valid baseline: default i64 keeps its `f64(n)` fix, and width/pretty stay clean on `u8`.
    let i64_src = "fn main() {\n    let n = 5\n    print(\"{n:.2}\")\n}\n";
    let (_, ds) = checked(i64_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "i64 precision: {errors:?}");
    let want_i64: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "i64".to_string(),
        at: span_at(i64_src, 3, 14, ":.2"),
        help: Some(crate::diagnostic::PrecisionHelp::Convert("n".to_string())),
    }
    .into();
    assert_eq!(errors[0], &want_i64);

    let width_src = "fn main() {\n    let n = 5\n    print(\"{n:5}\")\n    print(\"{n:#}\")\n    let b: u8 = n\n    print(b)\n}\n";
    assert_eq!(local_type(width_src, "main", "n"), "u8");

    let float_src = "fn main() {\n    let f = 1 + 0.5\n    print(\"{f:.2}\")\n}\n";
    assert_eq!(local_type(float_src, "main", "f"), "f64");
}

#[test]
fn nested_join_open_arg_should_report_occurs_conflict_without_panicking() {
    // GIVEN a generic call whose open argument is a nested join whose leaves form an occurs cycle
    // WHEN the checker settles the nested join against the parameter's target type
    // THEN each shape reports E0032 `TypeContainsItself` cleanly without panicking
    with_prelude();

    let rows = [
        (
            "if join in (T??, T) on open array element",
            "fn f<T>(a: T??, b: T) -> T?? {\n    if true { a } else { Some(Some(b)) }\n}\nfn main() {\n    let mut v = []\n    if false {\n        let r = f(if true { v[0] } else { v[0] }, v[0])\n        print((r ?? Some(0)) ?? 0)\n    }\n    v.push(1)\n    print(v[0])\n}\n",
            "v",
            (7, 29, "v[0]"),
        ),
        (
            "if join in (T??, T) on open None",
            "fn f<T>(a: T??, b: T) -> T?? {\n    if true { a } else { Some(Some(b)) }\n}\nfn main() {\n    let mut x = None\n    let r = f(if true { x } else { x }, x)\n    x = Some(1)\n    print(((r ?? Some(Some(0))) ?? Some(0)) ?? 0)\n}\n",
            "x",
            (6, 25, "x"),
        ),
        (
            "if join in (T, [T]) on open array element",
            "fn f<T>(b: T, a: [T]) -> i64 {\n    a.len()\n}\nfn main() {\n    let mut v = []\n    if false {\n        let r = f(v[0], if true { v[0] } else { v[0] })\n        print(r)\n    }\n    v.push(1)\n    print(v[0])\n}\n",
            "v",
            (7, 35, "v[0]"),
        ),
        (
            "array literal in (T, [[T]]) on open array element",
            "fn f<T>(b: T, a: [[T]]) -> i64 {\n    a.len()\n}\nfn main() {\n    let mut v = []\n    if false {\n        let r = f(v[0], [v[0]])\n        print(r)\n    }\n    v.push(1)\n    print(v[0])\n}\n",
            "v",
            (7, 26, "v[0]"),
        ),
        (
            "if join in (Box<T>?, T) on open array element",
            "struct Box<T> {\n    v: T\n}\nfn f<T>(a: Box<T>?, b: T) -> i64 {\n    0\n}\nfn main() {\n    let mut v = []\n    if false {\n        let r = f(if true { v[0] } else { v[0] }, v[0])\n        print(r)\n    }\n    v.push(1)\n    print(v[0])\n}\n",
            "v",
            (10, 29, "v[0]"),
        ),
        (
            "mixed valid other-local branch and invalid occurs branch in (T, [T])",
            "fn f<T>(b: T, a: [T]) -> i64 {\n    a.len()\n}\nfn main() {\n    let mut v = []\n    let mut w = []\n    if false {\n        let r = f(v[0], if true { w[0] } else { v[0] })\n        print(r)\n    }\n    v.push(1)\n    w.push([1])\n    print(v[0])\n}\n",
            "v",
            (8, 49, "v[0]"),
        ),
        (
            "match join in (T???, T?) on open None",
            "fn f<T>(a: T???, b: T?) -> i64 {\n    0\n}\nfn main() {\n    let mut x = None\n    let r = f(match true { true => x; false => x }, x)\n    x = Some(1)\n    print(r)\n}\n",
            "x",
            (6, 36, "x"),
        ),
        (
            "loop join in (T, [T]) on open array element",
            "fn f<T>(b: T, a: [T]) -> i64 {\n    a.len()\n}\nfn main() {\n    let mut v = []\n    if false {\n        let r = f(v[0], loop { break v[0] })\n        print(r)\n    }\n    v.push(1)\n    print(v[0])\n}\n",
            "v",
            (7, 38, "v[0]"),
        ),
    ];

    for (row, src, name, (line, col, needle)) in rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        let want: Diagnostic = DiagnosticKind::TypeContainsItself {
            name: Some(name.to_string()),
            at: span_at(src, line, col, needle),
        }
        .into();
        assert_eq!(errors[0], &want, "row `{row}`");
    }
}

#[test]
fn alias_pattern_should_settle_open_optional_and_generic_enum_locals() {
    // GIVEN an open `None`, open `Some(1)`, or open generic-enum local matched against a type alias
    // WHEN the pattern uses an optional or generic-enum alias qualifier
    // THEN valid alias patterns settle the local, bounded aliases enforce E0154, and disagreeing
    // aliases report E0032
    with_prelude();

    let valid_rows = [
        (
            "if let OptI64.Some on open None",
            "type OptI64 = i64?\nfn main() {\n    let mut x = None\n    if let OptI64.Some(y) = x {\n        print(y)\n    }\n    x = Some(1)\n    print(x ?? 0)\n}\n",
            "x",
            "i64?",
        ),
        (
            "match OptI64 on open None",
            "type OptI64 = i64?\nfn main() {\n    let mut x = None\n    match x {\n        OptI64.None => print(0)\n        OptI64.Some(y) => print(y)\n    }\n    x = Some(1)\n    print(x ?? 0)\n}\n",
            "x",
            "i64?",
        ),
        (
            "while let OptI64.Some on open None",
            "type OptI64 = i64?\nfn main() {\n    let mut x = None\n    while let OptI64.Some(y) = x {\n        print(y)\n        x = None\n    }\n    x = Some(1)\n    print(x ?? 0)\n}\n",
            "x",
            "i64?",
        ),
        (
            "let OptI64.Some else on open None",
            "type OptI64 = i64?\nfn main() {\n    let mut x = None\n    if false {\n        let OptI64.Some(y) = x else { return }\n        print(y)\n    }\n    x = Some(1)\n    print(x ?? 0)\n}\n",
            "x",
            "i64?",
        ),
        (
            "if let OptU8.Some on open Some(1)",
            "type OptU8 = u8?\nfn main() {\n    let mut x = Some(1)\n    if let OptU8.Some(y) = x {\n        print(y)\n    }\n    print(x ?? 0)\n}\n",
            "x",
            "u8?",
        ),
        (
            "if let OptWrap.Some(One(y)) on open None with valid Good",
            "interface Foo {\n    fn foo(self) -> i64\n}\nenum Wrap<T: Foo> {\n    One(T)\n    Empty\n}\ntype OptWrap<T> = Wrap<T>?\nstruct Good: Foo {\n    n: i64\n    fn foo(self) -> i64 { self.n }\n}\nfn main() {\n    let mut x = None\n    if let OptWrap.Some(One(y)) = x {\n        let g: Good = y\n        print(g.n)\n    }\n    x = Some(Wrap.One(Good(n: 5)))\n    print(1)\n}\n",
            "x",
            "Wrap<Good>?",
        ),
        (
            "match PlainI64 on open generic enum",
            "enum Plain<U> {\n    One(U)\n    Empty\n}\ntype PlainI64 = Plain<i64>\nfn main() {\n    let mut x = Plain.Empty\n    match x {\n        PlainI64.One(y) => print(y)\n        PlainI64.Empty => print(0)\n    }\n    x = Plain.One(5)\n    print(1)\n}\n",
            "x",
            "Plain<i64>",
        ),
        (
            "if let Some(PlainI64.One) on open Some(Plain.Empty)",
            "enum Plain<U> {\n    One(U)\n    Empty\n}\ntype PlainI64 = Plain<i64>\nfn main() {\n    let mut x = Some(Plain.Empty)\n    if let Some(PlainI64.One(y)) = x {\n        print(y)\n    }\n    x = Some(Plain.One(5))\n    print(1)\n}\n",
            "x",
            "Plain<i64>?",
        ),
        (
            "if let Ali.One on open Plain.Empty with valid Good",
            "interface Foo {\n    fn foo(self) -> i64\n}\nstruct Box<T: Foo> {\n    v: T\n}\nenum Plain<U> {\n    One(U)\n    Empty\n}\ntype Ali<T> = Plain<Box<T>>\nstruct Good: Foo {\n    n: i64\n    fn foo(self) -> i64 { self.n }\n}\nfn main() {\n    let mut x = Plain.Empty\n    if let Ali.One(b) = x {\n        let g: Good = b.v\n        print(g.n)\n    }\n    x = Plain.One(Box(v: Good(n: 5)))\n    print(1)\n}\n",
            "x",
            "Plain<Box<Good>>",
        ),
    ];

    for (row, src, name, want) in valid_rows {
        assert_eq!(local_type(src, "main", name), want, "row `{row}`");
    }

    let invalid_bound_rows = [
        (
            "OptWrap on open None with non-conforming Bad",
            "interface Foo {\n    fn foo(self) -> i64\n}\nenum Wrap<T: Foo> {\n    One(T)\n    Empty\n}\ntype OptWrap<T> = Wrap<T>?\nstruct Bad {\n    n: i64\n}\nfn main() {\n    let mut x = None\n    if let OptWrap.Some(One(y)) = x {\n        let b: Bad = y\n        print(b.n)\n    }\n    print(1)\n}\n",
        ),
        (
            "Ali on open Plain.Empty with non-conforming Bad",
            "interface Foo {\n    fn foo(self) -> i64\n}\nstruct Box<T: Foo> {\n    v: T\n}\nenum Plain<U> {\n    One(U)\n    Empty\n}\ntype Ali<T> = Plain<Box<T>>\nstruct Bad {\n    n: i64\n}\nfn main() {\n    let mut x = Plain.Empty\n    if let Ali.One(b) = x {\n        let bad: Bad = b.v\n        print(bad.n)\n    }\n    print(1)\n}\n",
        ),
    ];

    for (row, src) in invalid_bound_rows {
        let (_, ds) = checked(src);
        let errors: Vec<_> = (ds.iter())
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "row `{row}`: {errors:?}");
        assert_eq!(
            errors[0].code(),
            Code::NotConform,
            "row `{row}`: {errors:?}"
        );
    }

    let conflict_src = "type OptI64 = i64?\ntype OptStr = string?\nfn main() {\n    let mut x = None\n    if let OptI64.Some(y) = x {\n        print(y)\n    }\n    if let OptStr.Some(z) = x {\n        print(z)\n    }\n}\n";
    let (_, ds) = checked(conflict_src);
    let errors: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "conflicting optional aliases: {errors:?}");
    let want_conflict: Diagnostic = DiagnosticKind::UsesDisagree {
        name: "x".to_string(),
        at: span_at(conflict_src, 8, 12, "OptStr.Some(z)"),
        ty: "string?".to_string(),
        others: vec![(
            span_at(conflict_src, 5, 12, "OptI64.Some(y)"),
            "i64?".to_string(),
        )],
    }
    .into();
    assert_eq!(errors[0], &want_conflict);
}

#[test]
fn precision_spec_on_open_any_local_settled_to_optional_should_omit_w0015() {
    // GIVEN an open `Any` element formatted with `.precision` before a later use settles it
    // WHEN the later use settles the element to `f64?` or `i64?`
    // THEN the checker emits only E0111 with no W0015 warning, while width without precision warns
    with_prelude();

    let float_opt_src = "fn main() {\n    let mut v = []\n    if false {\n        print(\"{v[0]:.2}\")\n    }\n    v.push(Some(1.5))\n    print(v.len())\n}\n";
    let (_, ds) = checked(float_opt_src);
    assert_eq!(
        ds.len(),
        1,
        "open Any to f64? precision without W0015: {ds:?}"
    );
    let want_float_opt: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "f64?".to_string(),
        at: span_at(float_opt_src, 4, 21, ":.2"),
        help: Some(crate::diagnostic::PrecisionHelp::Default {
            part: "v[0]".to_string(),
            spec: ":.2".to_string(),
        }),
    }
    .into();
    assert_eq!(&ds[0], &want_float_opt);

    let int_opt_src = "fn main() {\n    let mut v = []\n    if false {\n        print(\"{v[0]:.2}\")\n    }\n    v.push(Some(1))\n    print(v.len())\n}\n";
    let (_, ds) = checked(int_opt_src);
    assert_eq!(
        ds.len(),
        1,
        "open Any to i64? precision without W0015: {ds:?}"
    );
    let want_int_opt: Diagnostic = DiagnosticKind::PrecisionNeedsF64 {
        ty: "i64?".to_string(),
        at: span_at(int_opt_src, 4, 21, ":.2"),
        help: None,
    }
    .into();
    assert_eq!(&ds[0], &want_int_opt);

    let width_opt_src = "fn main() {\n    let mut v = []\n    if false {\n        print(\"{v[0]:5}\")\n    }\n    v.push(Some(1.5))\n    print(v.len())\n}\n";
    let (_, ds) = checked(width_opt_src);
    assert_eq!(ds.len(), 1, "open Any to f64? width keeps W0015: {ds:?}");
    assert_eq!(ds[0].code(), Code::PrintsOptional);
}

#[test]
fn bare_param_waiting_method_in_open_let_should_infer() {
    with_prelude();
    let src = "interface PickBool {\n    fn f(self) -> bool\n}\n\
        interface PickInt {\n    fn f(self) -> i64\n}\n\
        struct S {}\n\
        extend S: PickBool {\n    fn f(self) -> bool { true }\n}\n\
        extend S: PickInt {\n    fn f(self) -> i64 { 1 }\n}\n\
        struct Bm {\n    fn opt<T>(self, c: bool) -> T? { None }\n}\n\
        fn id<T>(x: T) -> T { x }\n\
        fn main() {\n    let s = S()\n    let mut x = id(Bm().opt(s.f()))\n    x = Some(true)\n    print(x ?? false)\n}\n";
    let (_, ds) = checked(src);
    assert_eq!(errors(src, &ds), []);
}

#[test]
fn failed_open_let_call_should_still_report_non_result_param_e0050() {
    with_prelude();
    let src = "fn f<T, U>(a: T?, b: U?, c: f64) -> T? { a }\n\
        fn main() {\n    let mut x = f(None, None, missing)\n    x = Some(1)\n}\n";
    let (_, ds) = checked(src);
    let errs: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 2, "expected 2 errors, found: {errs:?}");
    let want_infer: Diagnostic = DiagnosticKind::CannotInferParam {
        param: "U".to_string(),
        callee: "f".to_string(),
        example: "f<..., ...>(...)".to_string(),
        at: span_at(src, 3, 17, "f"),
        in_result: false,
    }
    .into();
    assert_eq!(errs[0], &want_infer);
    assert_eq!(errs[1].code(), Code::BindingNotFound);
    assert_eq!(errs[1].span(), span_at(src, 3, 31, "missing"));
}

#[test]
fn failed_mut_arg_should_still_report_open_non_result_sibling_e0050() {
    with_prelude();
    let src = "fn f<T, U, V>(a: T?, mut b: U, c: V?) -> T? { a }\n\
        fn main() {\n    let mut x = f(None, mut 1, None)\n    x = Some(1)\n}\n";
    let (_, ds) = checked(src);
    let errs: Vec<_> = (ds.iter())
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 2, "expected 2 errors, found: {errs:?}");
    let want_infer: Diagnostic = DiagnosticKind::CannotInferParam {
        param: "V".to_string(),
        callee: "f".to_string(),
        example: "f<..., ..., ...>(...)".to_string(),
        at: span_at(src, 3, 17, "f"),
        in_result: false,
    }
    .into();
    assert_eq!(errs[0], &want_infer);
    assert_eq!(errs[1].code(), Code::MutArgumentNotPlace);
    assert_eq!(errs[1].span(), span_at(src, 3, 29, "1"));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table covers each literal-origin propagation neighbour"
)]
fn unsettled_literal_origin_should_point_at_earliest_source_literal() {
    enum WantErr {
        CannotInfer {
            pos: (usize, usize),
            slice: &'static str,
        },
        Other(Code, (usize, usize)),
    }

    let infer = |line, col, slice| WantErr::CannotInfer {
        pos: (line, col),
        slice,
    };

    let rows: Vec<(&str, &str, Vec<WantErr>)> = vec![
        (
            "if let unwrap on empty array",
            "fn main() {\n    let a = []\n    if let x = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "while let unwrap on empty array",
            "fn main() {\n    let a = []\n    while let x = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "let else unwrap on empty array",
            "fn main() {\n    let a = []\n    let x = a[0] else {\n        return\n    }\n    print(1)\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "if let wildcard on empty array",
            "fn main() {\n    let a = []\n    if let _ = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "if let Some on empty array",
            "fn main() {\n    let a = []\n    if let Some(x) = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "if let None on empty array",
            "fn main() {\n    let a = []\n    if let None = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "if let Option.Some on empty array",
            "fn main() {\n    let a = []\n    if let Option.Some(x) = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "if let Node.Leaf on empty array",
            "enum Node<U> {\n    Leaf(U)\n    Empty\n}\nfn main() {\n    let items = []\n    if let Node.Leaf(u) = items[0] {\n        print(1)\n    }\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "if let optional alias Maybe.Some on empty array",
            "type Maybe<U> = U?\nfn main() {\n    let items = []\n    if let Maybe.Some(u) = items[0] {\n        print(1)\n    }\n}\n",
            vec![infer(3, 17, "[]")],
        ),
        (
            "if let enum alias Wrap.Leaf on empty array",
            "enum Node<U> {\n    Leaf(U)\n    Empty\n}\ntype Wrap<U> = Node<U>\nfn main() {\n    let items = []\n    if let Wrap.Leaf(u) = items[0] {\n        print(1)\n    }\n}\n",
            vec![infer(7, 17, "[]")],
        ),
        (
            "match Some and None on empty array",
            "fn main() {\n    let items = []\n    match items[0] {\n        Some(u) => print(1)\n        None => print(2)\n    }\n}\n",
            vec![infer(2, 17, "[]")],
        ),
        (
            "match Node.Leaf and Node.Empty on empty array",
            "enum Node<U> {\n    Leaf(U)\n    Empty\n}\nfn main() {\n    let items = []\n    match items[0] {\n        Node.Leaf(u) => print(1)\n        Node.Empty => print(2)\n    }\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "nested match on None",
            "fn main() {\n    let found = None\n    match found {\n        Some(Some(y)) => print(1)\n        _ => print(2)\n    }\n}\n",
            vec![infer(2, 17, "None")],
        ),
        (
            "nested if let on None",
            "fn main() {\n    let found = None\n    if let Some(y) = found {\n        if let z = y {\n            print(1)\n        }\n    }\n}\n",
            vec![infer(2, 17, "None")],
        ),
        (
            "nested match on Option.None",
            "fn main() {\n    let found = Option.None\n    match found {\n        Some(Some(y)) => print(1)\n        _ => print(2)\n    }\n}\n",
            vec![infer(2, 17, "Option.None")],
        ),
        (
            "nested match on parenthesized None",
            "fn main() {\n    let found = (None)\n    match found {\n        Some(Some(y)) => print(1)\n        _ => print(2)\n    }\n}\n",
            vec![infer(2, 17, "(None)")],
        ),
        (
            "generic call expecting optional on empty array",
            "fn take<U>(x: U?) {}\nfn main() {\n    let items = []\n    take(items[0])\n}\n",
            vec![infer(3, 17, "[]")],
        ),
        (
            "generic call expecting array on empty array",
            "fn take<U>(x: [U]) {}\nfn main() {\n    let items = []\n    take(items[0])\n}\n",
            vec![infer(3, 17, "[]")],
        ),
        (
            "generic call expecting enum on empty array",
            "enum Node<U> {\n    Leaf(U)\n    Empty\n}\nfn take<U>(x: Node<U>) {}\nfn main() {\n    let items = []\n    take(items[0])\n}\n",
            vec![infer(7, 17, "[]")],
        ),
        (
            "generic call expecting struct on empty array",
            "struct Box<U> {\n    v: U\n}\nfn take<U>(x: Box<U>) {}\nfn main() {\n    let items = []\n    take(items[0])\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "generic call expecting any interface on empty array",
            "interface Show<U> {\n    fn show(self) -> U\n}\nfn take<U>(x: any Show<U>) {}\nfn main() {\n    let items = []\n    take(items[0])\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "generic call expecting nested optional on None",
            "fn take<U>(x: U??) {}\nfn main() {\n    let found = None\n    take(found)\n}\n",
            vec![infer(3, 17, "None")],
        ),
        (
            "earlier synthetic span in union",
            "fn id_drop<U>(x: U) {}\nfn main() {\n    id_drop({\n        let items = []\n        items[0]\n    })\n}\n",
            vec![infer(4, 21, "[]")],
        ),
        (
            "earlier synthetic span in bind",
            "fn main() {\n    if let x = {\n        let items = []\n        items[0]\n    } {\n        print(1)\n    }\n}\n",
            vec![infer(3, 21, "[]")],
        ),
        (
            "parenthesized empty array in if let",
            "fn main() {\n    let items = ([])\n    if let x = items[0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 17, "([])")],
        ),
        (
            "multi-hop if let on empty array",
            "fn main() {\n    let a = []\n    if let x = a[0] {\n        if let y = x {\n            print(1)\n        }\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "local hop into if let on empty array",
            "fn main() {\n    let a = []\n    let w = a[0]\n    if let x = w {\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "two-parameter enum partial settle",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn main() {\n    let items = []\n    if let Pair.One(u) = items[0] {\n        let _: i64 = u\n        print(1)\n    }\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "two-parameter enum both open deduplicated",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn main() {\n    let items = []\n    if let Pair.One(u) = items[0] {\n        print(1)\n    }\n}\n",
            vec![infer(6, 17, "[]")],
        ),
        (
            "push None into empty array",
            "fn main() {\n    let mut a = []\n    a.push(None)\n}\n",
            vec![infer(2, 17, "[]")],
        ),
        (
            "push empty array into empty array",
            "fn main() {\n    let mut a = []\n    a.push([])\n}\n",
            vec![infer(2, 17, "[]")],
        ),
        (
            "join empty array earlier than None",
            "fn main() {\n    let a = []\n    let b = None\n    let _ = [a[0], b]\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "reversed join with empty array earlier than None",
            "fn main() {\n    let a = []\n    let b = None\n    let _ = [b, a[0]]\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "drain_unsettled_locals after failed return drops tir",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn f() -> i64 {\n    let items = []\n    if let Pair.One(u) = items[0] {\n        print(1)\n    }\n    \"bad\"\n}\nfn main() {\n    print(f())\n}\n",
            vec![infer(6, 17, "[]"), WantErr::Other(Code::Mismatch, (10, 5))],
        ),
        (
            "non-local None coalesced with None",
            "fn main() {\n    let _ = None ?? None\n}\n",
            vec![infer(2, 13, "None")],
        ),
        (
            "union after bind keeps earlier empty array",
            "fn main() {\n    let a = []\n    let b = None\n    if let x = a[0] {\n        let _ = [x, b]\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "two pending entries for same type keep earlier empty array",
            "fn main() {\n    let a = []\n    let b = []\n    if let x = b[0] {\n        let _ = [b, a]\n        print(1)\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "two distinct pending types sharing an open subtype keep earlier empty array",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn take<U>(a: Pair<U?, i64>, b: U?) {}\nfn main() {\n    let early = []\n    let late = []\n    take(late[0], early[0])\n}\n",
            vec![infer(7, 17, "[]")],
        ),
        (
            "two-parameter call with opt before items reports both literals",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn take<U, V>(x: Pair<U, V>, y: U?) {}\nfn main() {\n    let opt = None\n    let items = []\n    take(items[0], opt)\n}\n",
            vec![infer(7, 15, "None"), infer(8, 17, "[]")],
        ),
        (
            "two-parameter call with items before opt reports items once",
            "enum Pair<U, V> {\n    One(U)\n    Two(V)\n}\nfn take<U, V>(x: Pair<U, V>, y: U?) {}\nfn main() {\n    let items = []\n    let opt = None\n    take(items[0], opt)\n}\n",
            vec![infer(7, 17, "[]")],
        ),
        (
            "bind after flush keeps literal origin of earlier empty array",
            "fn main() {\n    let a = []\n    if let x = a[0] {\n        let _ = if true { [] } else { [] }\n        if let y = x {\n            print(1)\n        }\n    }\n}\n",
            vec![infer(2, 13, "[]"), infer(4, 27, "[]")],
        ),
        (
            "for loop item unwrapped from empty array",
            "fn main() {\n    let a = []\n    for item in a {\n        if let x = item {\n            print(1)\n        }\n    }\n}\n",
            vec![infer(2, 13, "[]")],
        ),
        (
            "repeat of empty array unwrapped",
            "fn main() {\n    let a = [[]; 3]\n    if let x = a[0][0] {\n        print(1)\n    }\n}\n",
            vec![infer(2, 14, "[]")],
        ),
        (
            "repeat of None unwrapped",
            "fn main() {\n    let a = [None; 3]\n    if let x = a[0] {\n        if let y = x {\n            print(1)\n        }\n    }\n}\n",
            vec![infer(2, 14, "None")],
        ),
        (
            "block returning empty array local unwrapped",
            "fn main() {\n    let a = {\n        let b = []\n        b\n    }\n    if let x = a[0] {\n        print(1)\n    }\n}\n",
            vec![infer(3, 17, "[]")],
        ),
    ];

    let mut red = Vec::new();
    for (name, src, wanted) in rows {
        let (_, ds) = checked_with(PRELUDE_SOURCE, src);
        let errs: Vec<&Diagnostic> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        if errs.len() != wanted.len() {
            red.push(format!(
                "row `{name}`: found {} errors ({:?}), wanted {}",
                errs.len(),
                errors(src, &ds),
                wanted.len()
            ));
            continue;
        }
        for (i, (d, want)) in errs.iter().zip(wanted.iter()).enumerate() {
            match want {
                WantErr::CannotInfer { pos, slice } => {
                    let got_pos = at(src, d.span());
                    let got_slice = &src[d.span().range()];
                    if d.code() != Code::CannotInfer
                        || got_pos != *pos
                        || got_slice != *slice
                        || !d.fixes().is_empty()
                    {
                        red.push(format!(
                            "row `{name}`[{i}]: got ({:?}, {:?}, {got_slice:?}, fixes={}), wanted (CannotInfer, {pos:?}, {slice:?}, fixes=0)",
                            d.code(),
                            got_pos,
                            d.fixes().len()
                        ));
                    }
                }
                WantErr::Other(code, pos) => {
                    let got = (d.code(), at(src, d.span()));
                    if got != (*code, *pos) {
                        red.push(format!(
                            "row `{name}`[{i}]: got {got:?}, wanted ({code:?}, {pos:?})"
                        ));
                    }
                }
            }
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
fn open_local_should_work_with_associated_types_tail_conversions_and_warnings() {
    let assoc_clash = "\
interface HasItem {
    type Item
    fn item(self) -> Self.Item
}
fn f<T: HasItem>(x: T) {
    let a = [Some(x.item()), None, Some(Some(x.item()))]
    print(a.len())
}
fn main() {}
";
    assert_eq!(local_type(assoc_clash, "f", "a"), "[T.Item??]");

    let tail_convert = "\
interface Show {
    fn show(self) -> string
}
struct S: Show {
    v: i64
    fn show(self) -> string { \"s\" }
}
fn as_any() -> any Show {
    let mut a = []
    a.push(S(v: 1))
    a[0]
}
fn as_opt() -> i64? {
    let mut a = []
    let x = a[0]
    a.push(1)
    x
}
fn main() {
    print(as_any().show())
    print(as_opt() ?? 0)
}
";
    assert_eq!(local_type(tail_convert, "as_any", "a"), "[S]");
    assert_eq!(local_type(tail_convert, "as_opt", "a"), "[i64]");

    let open_conv = "\
fn main() {
    let x = 1
    let a = f64(x)
    let b = u8(x)
    print(a)
    print(b)
}
";
    assert_eq!(local_type(open_conv, "main", "x"), "i64");
    assert_eq!(local_type(open_conv, "main", "a"), "f64");
    assert_eq!(local_type(open_conv, "main", "b"), "u8?");

    let warn_opt = "\
fn main() {
    let mut a = []
    print(a[0])
    a.push(Some(1))
}
";
    let (_, ds) = checked(warn_opt);
    let found: Vec<_> = ds
        .iter()
        .map(|d| (d.code(), at(warn_opt, d.span())))
        .collect();
    assert_eq!(found, vec![(Code::PrintsOptional, (3, 11))]);
}

#[test]
fn open_locals_should_handle_calls_loops_tail_returns_interface_bounds_and_join_uses() {
    with_prelude();
    let valid_num = "fn main() {\n    let x = 5\n    print(x.min(3))\n}\n";
    let (program, ds) = checked_with(PRELUDE_SOURCE, valid_num);
    assert!(errors(valid_num, &ds).is_empty(), "{ds:?}");
    let program = program.expect("a program without errors should produce tir");
    let main_fn = (program.functions.iter())
        .find(|f| f.name == "main")
        .expect("the program should define `main`");
    let x = (main_fn.locals.iter())
        .find(|l| l.name.as_deref() == Some("x"))
        .expect("`main` should have local `x`");
    assert_eq!(program.type_name(x.ty), "i64");

    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "open tail return mismatch and failed body with open tail",
            "fn tail_mismatch() -> string {\n    let x = 1\n    x\n}\n\
            fn tail_failed() -> i64 {\n    let x = 1\n    let _ = missing\n    x\n}\n\
            fn main() {}\n"
                .to_string(),
            vec![(Code::Mismatch, (3, 5)), (Code::BindingNotFound, (7, 13))],
        ),
        (
            "non-enum alias member, shadowed enum alias, failed generic struct, unused open, and dbg unit",
            "type N = i64\nenum E {\n    A\n}\ntype EA = E\nstruct Pair<A, B> {\n    first: A\n    second: B\n}\nfn unit_fn() {}\n\
            fn main() {\n    let _m1 = N.foo\n    let EA = 1\n    let _m2 = EA.A\n    let _p = Pair(first: None, second: missing)\n    let a = []\n    a[0]\n    let _d1: i64 = dbg(unit_fn())\n    let _d2 = dbg()\n}\n"
                .to_string(),
            vec![
                (Code::NoMember, (12, 17)),
                (Code::EnumNamedLocal, (13, 9)),
                (Code::BindingNotFound, (15, 40)),
                (Code::CannotInfer, (16, 13)),
                (Code::NoValue, (18, 20)),
                (Code::PrintArgument, (19, 15)),
            ],
        ),
        (
            "already-reported open print, failed loop break with open break, spaced negation, and partial pair conflict",
            "struct Pair<A, B> {\n    first: A\n    second: B\n}\n\
            fn main() {\n    let mut b = []\n    b[0].foo()\n    print(b[0])\n    b.push(Some(1))\n    let c = true\n    let _l = loop {\n        if c {\n            break missing\n        } else {\n            break []\n        }\n    }\n    let _n = - 5\n    let _j = [_n, 1.5]\n    let p2 = Pair(first: None, second: None)\n    let _x1: Pair<i64?, i64?> = p2\n    let _x2: Pair<string?, i64?> = p2\n}\n"
                .to_string(),
            vec![
                (Code::CannotInfer, (7, 5)),
                (Code::BindingNotFound, (13, 19)),
                (Code::Mismatch, (19, 14)),
                (Code::Mismatch, (22, 36)),
            ],
        ),
        (
            "applied any interface bound, unknown struct field, and recursive Eq struct",
            "interface NeedEq<T: Eq> {\n    fn f(self, x: T) -> bool\n}\n\
            struct NonEq {\n    d: any Display\n}\n\
            struct BadField: Eq {\n    x: UnknownType\n}\n\
            struct Rec: Eq {\n    next: Rec\n}\n\
            fn bad_any(x: any NeedEq<NonEq>) { print(1) }\n\
            fn main() {}\n"
                .to_string(),
            vec![
                (Code::UnknownType, (8, 8)),
                (Code::NeverConstructed, (10, 8)),
                (Code::NotConform, (13, 26)),
            ],
        ),
        (
            "let pattern without else on open local",
            "fn main() {\n    let a = []\n    let Some(x) = a[0]\n    print(x)\n}\n".to_string(),
            vec![
                (Code::CannotInfer, (2, 13)),
                (Code::RefutablePattern, (3, 9)),
            ],
        ),
        (
            "join earlier uses, duplicate use spans, failed member with open int, and optional array write",
            "fn main() {\n    let mut a = []\n    let _j = [a[0], \"hi\"]\n    a.push(1)\n    let mut b = []\n    b.push(1)\n    let _j2 = [b[0], b[0], \"hi\"]\n    let mut c = []\n    c.push(1)\n    let _j3 = [c[0], missing, 1.5]\n    let mut d = []\n    d[0] = Some([1])\n    let _w: [[string]?] = d\n}\n"
                .to_string(),
            vec![
                (Code::Mismatch, (4, 12)),
                (Code::Mismatch, (7, 15)),
                (Code::Mismatch, (10, 15)),
                (Code::BindingNotFound, (10, 22)),
                (Code::Mismatch, (13, 27)),
            ],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn generic_class_and_rejected_bound_inference_should_handle_holes_and_suppress_cascades() {
    let valid = "struct Box<T> {\n    val: T\n}\n\
        struct Holder<T> {\n    val: T\n    fn id<U>(self, x: U) -> U { x }\n}\n\
        interface Seq {\n    type Item: Eq\n    fn head(self) -> Self.Item\n}\n\
        struct IntSeq: Seq {\n    type Item = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\n\
        fn take_box<T>(b: Box<T>) -> T { b.val }\n\
        fn opt_only<T>(x: T?) -> T? { x }\n\
        fn same<T>(a: T, b: T) -> T { a }\n\
        fn check_head<T: Seq>(s: T, want: T.Item) -> bool { s.head() == want }\n\
        fn swap_in<T>(mut x: T, y: T) -> T {\n    x = y\n    x\n}\n\
        fn main() {\n\
            let b = take_box(Box(val: 1))\n\
            let o1 = opt_only(1)\n\
            let o2 = opt_only(Some(2))\n\
            let c = true\n\
            let d1 = same(dbg(if c { 1 } else { 2 }), 3)\n\
            let d2 = same(Some(if c { 1 } else { 2 }), None)\n\
            let h: Holder<i64>? = Some(Holder(val: 1))\n\
            let s1: i64? = h?.id(4)\n\
            let mut seqs = []\n\
            let ok = check_head(seqs[0], 1)\n\
            seqs.push(IntSeq(v: 1))\n\
            let mut xs = []\n\
            let sw: i64 = swap_in(mut xs[0], xs[0])\n\
            print(b)\n\
            print(o1 ?? 0)\n\
            print(o2 ?? 0)\n\
            print(d1)\n\
            print(d2 ?? 0)\n\
            print(s1 ?? 0)\n\
            print(ok)\n\
            print(sw)\n\
        }\n";
    let (res, _) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {res:?}");
    assert_eq!(local_type(valid, "main", "seqs"), "[IntSeq]");
    assert_eq!(local_type(valid, "main", "xs"), "[i64]");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "generic class mismatch, fill holes through class, and rejected bound cascades",
        "interface Tag {\n    fn tag(self) -> i64\n}\n\
            struct Box<T> {\n    val: T\n}\n\
            struct Other<T> {\n    val: T\n}\n\
            struct Two<A, B> {\n    a: A\n    b: B\n}\n\
            struct Holder<T> {\n    val: T\n    fn id<U>(self, x: U) -> U { x }\n}\n\
            fn take_box<T>(b: Box<T>) -> T { b.val }\n\
            fn same_box<T>(a: Box<T>, b: Box<T>) -> T { a.val }\n\
            fn mk_two<A, B>(a: A) -> Two<A, B> { panic(\"x\") }\n\
            fn need<T: Tag>(x: T) -> T { x }\n\
            fn need_box<T: Tag>(x: Box<T>) -> Box<T> { x }\n\
            fn need_pair<T: Tag>(a: T, b: T) -> T { a }\n\
            fn inner<U>(x: U) -> U { x }\n\
            fn inner_box<U>(x: Box<U>) -> Box<U> { x }\n\
            fn opt_only<T>(x: T?) -> T? { x }\n\
            fn swap_in<T>(mut x: T, y: T) -> T { x = y; x }\n\
            fn main() {\n\
                let _e1 = take_box(Other(val: 1))\n\
                let _e2 = same_box(Box(val: 1), Box(val: \"hi\"))\n\
                let n: i64 = 1\n\
                let _e3: Two<string, u8> = mk_two(n)\n\
                let _e4 = need(inner(1))\n\
                let _e5 = need_box(inner_box(Box(val: 1)))\n\
                let _e6 = need(inner(None))\n\
                let _e7 = need_pair(inner(1), inner(2))\n\
                let _e8 = opt_only(Some(Some(1)))\n\
                let h: Holder<i64>? = Some(Holder(val: 1))\n\
                let _e9: i64 = h?.id(4)\n\
                let mut xs = []\n\
                let _e10: string = swap_in(mut xs[0], 1)\n\
            }\n"
        .to_string(),
        vec![
            (Code::Mismatch, (29, 20)),
            (Code::Mismatch, (30, 11)),
            (Code::Mismatch, (32, 35)),
            (Code::NotConform, (33, 16)),
            (Code::NotConform, (34, 20)),
            (Code::CannotInfer, (35, 11)),
            (Code::NotConform, (36, 21)),
            (Code::Mismatch, (39, 16)),
            (Code::Mismatch, (41, 20)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn open_local_methods_and_operators_should_handle_display_prelude_compound_and_deferred_edges() {
    let valid = "interface Ping {\n    fn ping(self) -> i64\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        extend<T> Box<T>: Ping {\n    fn ping(self) -> i64 { 1 }\n}\n\
        fn main() {\n\
            let a = [1]\n\
            let _ = a.get(0)\n\
            let b = [1]\n\
            let _ = b[0].min(2)\n\
            let c = Box(val: 1)\n\
            print(c.ping())\n\
            let mut xs = []\n\
            let d = Box(val: xs[0])\n\
            print(d.ping())\n\
            xs.push(1)\n\
        }\n";
    let (res, diags) = checked_with(PRELUDE_SOURCE, valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let prelude_err = "struct Plain {\n    x: i64\n}\n\
        fn main() {\n\
            let _ = sum([1, 2])\n\
            let _ = [Plain(x: 1)].sort()\n\
        }\n";
    let (res, diags) = checked_with(PRELUDE_SOURCE, prelude_err);
    assert!(res.is_none());
    let codes: Vec<Code> = diags.iter().map(Diagnostic::code).collect();
    assert_eq!(codes, vec![Code::MethodAsFunction, Code::NoMember]);

    let rows: Vec<ErrorRow<'_>> = vec![(
        "open to_string, open array and number method errors, char compound assign, misfit compare, and deferred ops",
        "fn mk<T>() -> [T] { [] }\n\
            fn main() {\n\
                let a = []\n\
                let _s = a.to_string()\n\
                let b = [1]\n\
                let _p = b.get(0, 1)\n\
                let c = [1]\n\
                let _n = c[0].sqrt()\n\
                let mut num = 1\n\
                num += 'a'\n\
                let _cmp = mk() == 1\n\
                let d = []\n\
                d[0].foo()\n\
                let _d1 = d[0] + d[0]\n\
                let _d2 = -d[0]\n\
                let mut e = []\n\
                e.push(1)\n\
                e.push(\"hi\")\n\
                let _e1 = -e[0]\n\
                let mut f = []\n\
                let _f1 = f[0] + f[0]\n\
                f.push(Some(1))\n\
            }\n"
        .to_string(),
        vec![
            (Code::CannotInfer, (4, 10)),
            (Code::ArgumentCount, (6, 10)),
            (Code::NoMember, (8, 15)),
            (Code::ArithmeticOnChar, (10, 5)),
            (Code::CannotCompare, (11, 12)),
            (Code::CannotInfer, (13, 1)),
            (Code::Mismatch, (18, 8)),
            (Code::Mismatch, (21, 11)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn any_conversions_and_interface_conformance_edges_should_report_expected_diagnostics() {
    let valid = "fn main() {\n\
            let x = 1\n\
            let a: any Display = x\n\
            print(a.to_string())\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "any mismatches, failed parent interface bound, bad and cyclic struct eq, and never join leaves",
        "interface I {\n    fn f(self) -> i64\n}\n\
            interface J {\n    fn g(self) -> i64\n}\n\
            interface Sub: Missing {}\n\
            struct S {\n    v: i64\n}\n\
            struct Bad {\n    x: UnknownType\n}\n\
            struct Rec {\n    next: Rec\n}\n\
            extend S: J {\n    fn g(self) -> i64 { self.v }\n}\n\
            fn use_sub<T: Sub>(x: T) {}\n\
            fn eq_bad(a: Bad, b: Bad) -> bool { a == b }\n\
            fn eq_rec(a: Rec, b: Rec) -> bool { a == b }\n\
            fn unit_fn() {}\n\
            fn main() {\n\
                let j: any J = S(v: 1)\n\
                let _a1: any I = j\n\
                let o: S? = Some(S(v: 1))\n\
                let _a2: any I = o\n\
                let _a3: any I = unit_fn()\n\
                let c = true\n\
                let _j1: string = if c { 1 } else { panic(\"x\") }\n\
                let _j2 = [unit_fn(), 1, if c { panic(\"a\") } else { panic(\"b\") }]\n\
            }\n"
        .to_string(),
        vec![
            (Code::UnknownType, (7, 16)),
            (Code::UnknownType, (12, 8)),
            (Code::NeverConstructed, (14, 8)),
            (Code::NotConform, (26, 18)),
            (Code::Mismatch, (28, 18)),
            (Code::NoValue, (29, 18)),
            (Code::Mismatch, (31, 19)),
            (Code::NoValue, (32, 12)),
            (Code::NoValue, (32, 26)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn generic_context_holes_rejected_bounds_and_late_calls_should_report_expected_diagnostics() {
    let valid = "interface Match<U> {\n    fn ok(self, u: U) -> bool\n}\n\
        interface Seq {\n    type Item: Eq\n    fn head(self) -> Self.Item\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        struct Key {\n    v: i64\n}\n\
        struct IntSeq: Seq {\n    type Item = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\n\
        extend Key: Match<Key> {\n    fn ok(self, u: Key) -> bool { self.v == u.v }\n}\n\
        fn mk_box<T>() -> Box<T> { panic(\"x\") }\n\
        fn mk_eq<T: Eq>() -> T { panic(\"x\") }\n\
        fn mk_match<T: Match<U>, U>() -> Pair<T, U> { panic(\"x\") }\n\
        fn take_seq_item<T: Seq>(s: T, x: T.Item) -> [T.Item] { [s.head(), x] }\n\
        fn main() {\n\
            let _b: Box<i64> = mk_box()\n\
            let mut a = []\n\
            a.push(mk_eq())\n\
            a.push(1)\n\
            let mut p = []\n\
            p.push(mk_match())\n\
            p.push(Pair(a: Key(v: 1), b: Key(v: 2)))\n\
            let mut seqs = []\n\
            let _items = take_seq_item(seqs[0], 1)\n\
            seqs.push(IntSeq(v: 1))\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "class context mismatch, rejected bound propagation, holes, safe call on open array, and late arg mismatch",
        "interface Tag {\n    fn tag(self) -> i64\n}\n\
        interface Seq {\n    type Item: Eq\n    fn head(self) -> Self.Item\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        struct Other<T> {\n    val: T\n}\n\
        struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        struct Holder<T> {\n    val: T\n    fn id<U>(self, x: U) -> U { x }\n}\n\
        fn mk_id<U>() -> U { panic(\"x\") }\n\
        fn mk_box<U>() -> Box<U> { panic(\"x\") }\n\
        fn mk_two<A, B>() -> Two<A, B> { panic(\"x\") }\n\
        fn mk_two_bool<X>() -> Two<X, bool> { panic(\"x\") }\n\
        fn need_pair<T: Tag>(a: T, b: T) -> T { a }\n\
        fn need_pair_box<T: Tag>(a: Box<T>, b: Box<T>) -> Box<T> { a }\n\
        fn need_assoc<T: Seq>(a: T, b: T.Item) -> T { a }\n\
        fn mk_hole_pair<T, U>(a: T, b: Two<T, U>) -> Two<T, U> { b }\n\
        fn take_late<A, B>(x: Two<A, B>, y: Two<A, string>) -> Two<A, B> { x }\n\
        fn main() {\n\
            let _c1: Other<i64> = mk_box()\n\
            let _r1 = need_pair(1, mk_id())\n\
            let _r2 = need_pair_box(Box(val: 1), mk_box())\n\
            let _r3 = need_pair(1, mk_box())\n\
            let _r4 = need_assoc(1, mk_id())\n\
            let _h1 = mk_hole_pair(1, mk_two())\n\
            let h: Holder<i64>? = Some(Holder(val: 1))\n\
            let mut arr = [[]]\n\
            arr[0] = h?.id(1)\n\
            let _l1 = take_late(Two(a: None, b: 1), mk_two_bool())\n\
        }\n"
        .to_string(),
        vec![
            (Code::Mismatch, (32, 23)),
            (Code::NotConform, (33, 21)),
            (Code::NotConform, (34, 25)),
            (Code::NotConform, (35, 21)),
            (Code::NotConform, (36, 22)),
            (Code::CannotInfer, (37, 27)),
            (Code::Mismatch, (40, 16)),
            (Code::Mismatch, (41, 41)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn generic_eq_and_join_any_clashes_should_handle_edge_cases() {
    let valid = "struct Wrap<T> {\n    v: T\n}\n\
        extend<T: Eq> Wrap<T>: Eq {\n    fn eq(self, other: Self) -> bool { self.v == other.v }\n}\n\
        fn main() {\n\
            let _ = Wrap(v: 1) == Wrap(v: 2)\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "unbound type param equal, nested optional array write conflict, optional conflict sibling, and any join clash",
        "interface I {\n    fn f(self) -> i64\n}\n\
        struct S1: I {\n    fn f(self) -> i64 { 1 }\n}\n\
        struct S2: I {\n    fn f(self) -> i64 { 2 }\n}\n\
        struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        fn cmp_unbound<T>(x: T) -> bool {\n\
            let _ = x == missing\n\
            x == (1 + \"hi\")\n\
        }\n\
        fn main() {\n\
            let mut e = []\n\
            e[0] = Some([1])\n\
            e[1] = Some([1, \"hi\"])\n\
            let mut g = []\n\
            g.push([1])\n\
            g.push([\"hi\"])\n\
            let _g1 = [g[0], Some([true])]\n\
            let x: any I = S1()\n\
            let y: (any I)? = Some(S2())\n\
            let a = []\n\
            let b = []\n\
            let _cl = [Two(a: x, b: a[0]), Two(a: y, b: a[0]), Two(a: x, b: b[0]), Two(a: S1(), b: 1), Two(a: S2(), b: \"hi\")]\n\
        }\n"
        .to_string(),
        vec![
            (Code::ParamLacks, (15, 9)),
            (Code::BindingNotFound, (15, 14)),
            (Code::ParamLacks, (16, 1)),
            (Code::Mismatch, (16, 7)),
            (Code::Mismatch, (21, 13)),
            (Code::Mismatch, (24, 8)),
            (Code::Mismatch, (30, 11)),
            (Code::CannotInfer, (30, 12)),
            (Code::CannotInfer, (30, 52)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn assoc_shadowing_generic_enum_classes_and_any_signatures_should_handle_edge_cases() {
    let valid = "interface Conv<U> {\n    fn to(self) -> U\n}\n\
        interface Seq {\n    type Item\n}\n\
        interface Dup {\n    fn f(self, a: [i64], b: [i64]) -> i64\n}\n\
        struct D: Dup {\n    fn f(self, a: [i64], b: [i64]) -> i64 { a.len() + b.len() }\n}\n\
        fn use_conv<T: Seq, U: Conv<T.Item>>(u: U) -> T.Item { u.to() }\n\
        fn take_dup(d: any Dup) -> i64 { d.f([1], [2]) }\n\
        fn main() {\n\
            let _ = take_dup(D())\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "assoc shadowing struct and enum, and generic enum wrapping class and unknown field",
        "interface IS {\n    type S\n}\n\
        struct S {\n    x: i64\n}\n\
        extend S: IS {\n    type S = S\n}\n\
        interface IE {\n    type E\n}\n\
        enum E {\n    A\n}\n\
        extend E: IE {\n    type E = E\n}\n\
        struct C {\n    v: i64\n}\n\
        struct Hold<T> {\n    x: T\n}\n\
        enum WrapE<T> {\n    One(Hold<T>)\n}\n\
        fn use_wrap(a: WrapE<C>, b: WrapE<UnknownType>) {}\n\
        fn main() {}\n"
            .to_string(),
        vec![
            (Code::UnknownType, (8, 14)),
            (Code::UnknownType, (17, 14)),
            (Code::UnknownType, (28, 35)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn explicit_type_arg_rejection_mut_generic_class_and_optional_lift_should_handle_edge_cases() {
    let valid = "struct Box<T> {\n    val: T\n}\n\
        fn take_mut_box<T>(mut b: Box<T>) { let _ = b }\n\
        fn take_mut_ctx<T>(mut x: T) -> T { x }\n\
        fn lift_back<T>(x: T?, y: i64) -> T? {\n    let _ = y\n    x\n}\n\
        fn lift_other<T, U>(x: U?, y: T) -> T? {\n    let _ = x\n    Some(y)\n}\n\
        fn main() {\n\
            let mut b = Box(val: 1)\n\
            take_mut_box(mut b)\n\
            let mut a = []\n\
            let _n: i64 = take_mut_ctx(mut a[0])\n\
            let _l1 = lift_back(Some(1), 2)\n\
            let _l2 = lift_other(Some(\"a\"), 3)\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "explicit bound rejection cascades, mut generic class mismatch, mut against context, and self in failed mut call",
        "interface Tag {\n    fn tag(self) -> i64\n}\n\
        interface Seq {\n    type Item: Eq\n    fn head(self) -> Self.Item\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        struct Other<T> {\n    val: T\n}\n\
        struct S {\n    v: i64\n    fn bad(mut self) {\n        need_mut<i64>(self)\n    }\n}\n\
        fn mk_id<U>() -> U { panic(\"x\") }\n\
        fn mk_box<U>() -> Box<U> { panic(\"x\") }\n\
        fn need<T: Tag>(x: T) -> T { x }\n\
        fn need_box<T: Tag>(x: Box<T>) -> Box<T> { x }\n\
        fn need_pair<T: Tag>(a: T, b: T) -> T { a }\n\
        fn need_assoc<T: Seq>(a: T, b: T.Item) -> T { a }\n\
        fn need_mut<T: Tag>(mut x: T) { let _ = x }\n\
        fn take_mut_box<T>(mut b: Box<T>) { let _ = b }\n\
        fn take_mut_ctx<T>(mut x: T) -> T { x }\n\
        fn main() {\n\
            let _e1 = need<i64>(mk_id())\n\
            let _e2 = need_box<i64>(mk_box())\n\
            let _e3 = need_pair<i64>(1, mk_id())\n\
            let _e4 = need_pair<i64>(mk_id(), mk_id())\n\
            let _e5 = need_assoc<i64>(1, mk_id())\n\
            let mut n = 1\n\
            need_mut<i64>(mut n)\n\
            let mut o = Other(val: 1)\n\
            take_mut_box(mut o)\n\
            let _m1: string = take_mut_ctx(mut n)\n\
            let mut b = []\n\
            b.push(1)\n\
            let _m2: string = take_mut_ctx(mut b[0])\n\
        }\n"
        .to_string(),
        vec![
            (Code::NotConform, (17, 18)),
            (Code::MutMarkerMissing, (17, 23)),
            (Code::NotConform, (30, 16)),
            (Code::NotConform, (31, 20)),
            (Code::NotConform, (32, 21)),
            (Code::NotConform, (33, 21)),
            (Code::NotConform, (34, 22)),
            (Code::NotConform, (36, 10)),
            (Code::MutArgumentType, (38, 18)),
            (Code::MutArgumentType, (39, 36)),
            (Code::MutArgumentType, (42, 36)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn tail_conversions_broken_extends_parser_and_interface_edges_should_handle_edge_cases() {
    let valid = "interface Seq {\n    type Item: Display\n    fn head(self) -> Self.Item\n}\n\
        struct IntSeq: Seq {\n    type Item = i64\n    v: i64\n    fn head(self) -> i64 { self.v }\n}\n\
        fn get_item<T: Seq>(s: T) -> T.Item { s.head() }\n\
        fn show_head<T: Seq>(s: T) -> any Display { s.head() }\n\
        fn open_any() -> any Display {\n    let x = 1\n    x\n}\n\
        fn norm_open() {\n    let mut a = []\n    let s = IntSeq(v: 1)\n    a.push(get_item(s))\n}\n\
        struct S {\n    v: i64\n}\n\
        fn main() {\n\
            let _ = show_head(IntSeq(v: 1))\n\
            let _ = open_any()\n\
            norm_open()\n\
            let opt_s: S? = Some(S(v: 1))\n\
            if let s = opt_s {\n                print(s.v)\n            }\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![
        (
            "misfit tail return, broken parent interface bounds, generic open interface bound, multiline receiver error, broken extend method, and return in const",
            "interface BadSub: Missing {}\n\
            interface Get<U> {\n    fn get(self) -> U\n}\n\
            struct Box<T> {\n    val: T\n}\n\
            struct S {\n    v: i64\n}\n\
            extend S: Missing {\n    fn m(self) {}\n}\n\
            extend<T: BadSub & AlsoMissing> Box<T> {\n    fn tag(self) -> i64 { 1 }\n}\n\
            fn use_bad<T: BadSub & AlsoMissing>(x: T) {}\n\
            fn mk_box<T>() -> Box<T> { panic(\"x\") }\n\
            fn bad_ret() -> i64 { mk_box() }\n\
            fn need_get<T: Get<U>, U>(x: T) -> U { x.get() }\n\
            const BAD_CONST: i64 = {\n    return 1\n}\n\
            fn main() {\n\
                let _ml = (if true {\n                    1\n                } else {\n                    2\n                }).bad_method()\n\
                let _be = S(v: 1).bad_method()\n\
                let _ng = need_get(1)\n\
                let mut x = 1\n\
                x = if true { return } else { x }\n\
            }\n"
            .to_string(),
            vec![
                (Code::UnknownType, (1, 19)),
                (Code::UnknownType, (11, 11)),
                (Code::UnknownType, (14, 20)),
                (Code::UnknownType, (17, 24)),
                (Code::Mismatch, (19, 23)),
                (Code::ConstantNotKnown, (21, 24)),
                (Code::NoMember, (29, 20)),
                (Code::CannotInfer, (31, 11)),
            ],
        ),
        (
            "label after let equals",
            "fn main() {\n    let x = outer: if true { 1 } else { 2 }\n}\n".to_string(),
            vec![(Code::LabelNotOnLoop, (2, 13))],
        ),
        (
            "double colon typo",
            "fn main() {\n    let _ = Foo::bar\n}\n".to_string(),
            vec![(Code::MatchIdiom, (2, 16))],
        ),
    ];
    error_rows(&rows);
}

#[test]
fn string_format_conversion_and_parenthesized_edges_should_handle_open_and_join_cases() {
    let valid = "type ArrOpt<T> = [T]?\n\
        fn main() {\n\
            let _a: ArrOpt<i64> = ArrOpt.Some([1])\n\
            let _b = Some<i64>(1)\n\
            let c = [1]\n\
            let _d = [c[0]; 2]\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "deferred formats before open report and conflict, string on open int, precision on ident, concat with None and error, inclusive range bounds, and failed fills",
        "fn main() {\n\
            let mut a = []\n\
            let _s1 = \"{a[0]:5}\"\n\
            a[0].foo()\n\
            a.push(1)\n\
            let mut b = []\n\
            let _s2 = \"{b[0]:5}\"\n\
            b.push(1)\n\
            b.push(\"hi\")\n\
            let c = [1]\n\
            let _c1 = string(c[0])\n\
            let x = 1\n\
            let _p = \"{x:.2}\"\n\
            let _jn = (missing + \"a\") + None\n\
            let xs = [1, 2]\n\
            let n = 1\n\
            let _r1 = xs[0..=n]\n\
            let _r2 = xs[0..=9223372036854775807]\n\
            let _r3 = xs.get(0..1, missing)\n\
            for i in 0.. {\n                print(i)\n                break\n            }\n\
            let _f1: [string] = [c[0]; 2]\n\
            let _f2 = [missing; \"bad\"]\n\
            let _f3 = [[missing; \"bad\"], [1]]\n\
            let mut arr: [i64] = []\n\
            arr[0] = Some(1)\n\
        }\n"
        .to_string(),
        vec![
            (Code::CannotInfer, (4, 1)),
            (Code::Mismatch, (9, 8)),
            (Code::Mismatch, (11, 18)),
            (Code::PrecisionNeedsF64, (13, 13)),
            (Code::BindingNotFound, (14, 12)),
            (Code::Mismatch, (14, 29)),
            (Code::ArgumentCount, (19, 11)),
            (Code::Mismatch, (19, 18)),
            (Code::BindingNotFound, (19, 24)),
            (Code::RangeOutsideFor, (20, 10)),
            (Code::Mismatch, (24, 22)),
            (Code::BindingNotFound, (25, 12)),
            (Code::Mismatch, (25, 21)),
            (Code::BindingNotFound, (26, 13)),
            (Code::Mismatch, (26, 22)),
            (Code::Mismatch, (28, 10)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn generic_open_method_bounds_late_empty_array_and_required_join_should_handle_edge_cases() {
    let valid = "interface Match<U> {\n    fn ok(self, u: U) -> bool\n}\n\
        struct Key {\n    v: i64\n}\n\
        extend Key: Match<Key> {\n    fn ok(self, u: Key) -> bool { self.v == u.v }\n}\n\
        fn take_late_arr<T>(a: T, b: [T]) -> T { a }\n\
        fn need_match<T: Match<U>, U>(a: T, b: U) -> T { a }\n\
        fn main() {\n\
            let _a = take_late_arr(1, [])\n\
            let mut ks = []\n\
            let mut us = []\n\
            let _k: Key = need_match(ks[0], us[0])\n\
            ks.push(Key(v: 1))\n\
            us.push(Key(v: 2))\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "open owner generic method with bound failure, non-matching open generic interface, and reported open non-local call",
        "interface Match<U> {\n    fn ok(self, u: U) -> bool\n}\n\
        struct Box<T> {\n    val: T\n    fn pair<U: Match<T>>(self, u: U) -> U { u }\n}\n\
        fn id<T>(x: T) -> T { x }\n\
        fn main() {\n\
            let a = []\n\
            let b = Box(val: a[0])\n\
            let _p = b.pair<i64>(missing)\n\
            let mut x = []\n\
            let _n = id(id(None))\n\
            let _m: i64 = id(x[0])\n\
        }\n"
        .to_string(),
        vec![
            (Code::CannotInfer, (11, 9)),
            (Code::BindingNotFound, (12, 22)),
            (Code::CannotInfer, (14, 10)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn member_display_fallbacks_duplicate_conformances_and_range_end_help_should_report() {
    let valid = "interface Tag {\n    fn tag(self) -> i64\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        extend<T: Tag> Box<T> {\n    fn to_string(self) -> string { \"box\" }\n}\n\
        fn main() {\n\
            let b: Box<i64> = Box(val: 1)\n\
            let _s = b.to_string()\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "masked to_string with arg or type arg, to_string field shadowing, duplicate conformance method, inclusive range writes, and multiline trailing comment span",
        "interface Tag {\n    fn tag(self) -> i64\n}\n\
        interface Dup {\n    fn ping(self) -> i64\n}\n\
        interface Fmt {\n    fn to_string<U>(self) -> string\n}\n\
        struct Box<T> {\n    val: T\n}\n\
        extend<T: Tag> Box<T> {\n    fn to_string(self) -> string { \"box\" }\n}\n\
        struct GenBox<T> {\n    val: T\n}\n\
        extend<T: Tag> GenBox<T>: Fmt {\n    fn to_string<U>(self) -> string { \"g\" }\n}\n\
        struct Fielded {\n    to_string: i64\n}\n\
        struct Two {}\n\
        extend Two: Dup {\n    fn ping(self) -> i64 { 1 }\n}\n\
        extend Two: Dup {\n    fn ping(self) -> i64 { 2 }\n}\n\
        fn main() {\n\
            let b: Box<i64> = Box(val: 1)\n\
            let _a = b.to_string(\",\")\n\
            let gb: GenBox<i64> = GenBox(val: 1)\n\
            let _t = gb.to_string<i64>()\n\
            let f = Fielded(to_string: 1)\n\
            let _fs = f.to_string()\n\
            let _dup = Two().ping()\n\
            let mut s = \"abcd\"\n\
            let n = 2\n\
            s[0..=1] = \"x\"\n\
            s[0..=9223372036854775807] = \"x\"\n\
            s[0..=n] = \"x\"\n\
            s[0..=n + 1] = \"x\"\n\
            s[0..n\n// tail\n] = \"x\"\n\
        }\n"
        .to_string(),
        vec![
            (Code::ConformsTwice, (29, 13)),
            (Code::NotConform, (34, 10)),
            (Code::NotConform, (36, 10)),
            (Code::FieldNotMethod, (38, 13)),
            (Code::AssignToExpression, (42, 1)),
            (Code::AssignToExpression, (43, 1)),
            (Code::AssignToExpression, (44, 1)),
            (Code::AssignToExpression, (45, 1)),
            (Code::AssignToExpression, (46, 1)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn deferred_formats_blocks_joins_patterns_interfaces_and_calls_should_cover_edge_cases() {
    let valid = "interface B {\n    type Out\n}\n\
        interface A<T: B> {\n    type Item: B\n}\n\
        fn fmt_param<T: Display>(v: T) {\n\
            let mut a = []\n\
            let _s = \"{a[0]:10}\"\n\
            a.push(v)\n\
        }\n\
        fn main() {\n\
            let mut a = []\n\
            let _s1 = \"{a:10} {a:<10} {a:#}\"\n\
            a.push(1)\n\
            let mut nums = []\n\
            let _s2 = \"{nums[0]:10} {nums[0]:#}\"\n\
            nums.push(u8(1))\n\
            let mut floats = []\n\
            let _s3 = \"{floats[0]:.2}\"\n\
            floats.push(1.5)\n\
            fmt_param(1)\n\
        }\n";
    let (res, diags) = checked(valid);
    assert!(res.is_some(), "expected clean check, got {diags:?}");

    let rows: Vec<ErrorRow<'_>> = vec![(
        "mutual interface bounds, block kept None in add, open wrap ord, never leaf in required join, non-open any join, literal mismatch in if let, same-line unreachable arm, wide assoc interface, fill_holes with open target, bool conversion call, generic alias conversion, and deferred precision on u8",
        "interface I {\n    fn f(self) -> i64\n}\n\
        interface Sub: Missing {}\n\
        interface C<U: D<U>> {\n    type X: D<U>\n}\n\
        interface D<V: C<V>> {\n    type Y\n}\n\
        type Num<T> = i64\n\
        struct Wrap<T> {\n    x: T\n}\n\
        struct Two<A, B> {\n    a: A\n    b: B\n}\n\
        fn use_assoc<T: Sub>(x: T.Foo) {}\n\
        fn mk_two<A, B>(a: A) -> Two<A, B> { panic(\"x\") }\n\
        fn main() {\n\
            let _k = { None } + 1\n\
            let a = []\n\
            let w = Wrap(x: a[0])\n\
            let _ord = w < w\n\
            let c = true\n\
            let d = false\n\
            let _s: string = if c { if d { return } else { 1 } } else { 2 }\n\
            let _a: any I = if c { [1] } else { [2] }\n\
            let n = 1\n\
            if let \"a\" = n {}\n\
            let _m = match n { _ => 1; 2 => 3 }\n\
            let mut oa = []\n\
            let _fh = [mk_two(1), oa[0]]\n\
            let _bc = bool(1)\n\
            let _ga = Num(1)\n\
            let mut ints = []\n\
            let _pz = \"{ints[0]:.2}\"\n\
            ints.push(u8(1))\n\
        }\n"
        .to_string(),
        vec![
            (Code::UnknownType, (4, 16)),
            (Code::NotConform, (5, 18)),
            (Code::NotConform, (6, 15)),
            (Code::NotConform, (8, 18)),
            (Code::Mismatch, (22, 12)),
            (Code::CannotInfer, (25, 12)),
            (Code::Mismatch, (28, 18)),
            (Code::NotConform, (29, 17)),
            (Code::UnwrapNeedsOptional, (31, 14)),
            (Code::CannotInfer, (34, 12)),
            (Code::TypeAsValue, (35, 11)),
            (Code::CannotInfer, (36, 11)),
            (Code::PrecisionNeedsF64, (38, 20)),
        ],
    )];
    error_rows(&rows);
}

#[test]
fn prelude_call_broken_display_multiline_write_dbg_empty_enum_and_holds_fold_should_report() {
    let (_, prelude_diags) =
        checked_with(PRELUDE_SOURCE, "fn main() {\n    let _ = sum([1, 2])\n}\n");
    assert_eq!(
        prelude_diags
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        vec![Code::MethodAsFunction]
    );

    let rows: Vec<ErrorRow<'_>> = vec![(
        "builtin type args on len, broken extend to_string, multiline optional struct write, neg None, zero-arg dbg, empty enum mut arg, two-param struct holds fold, wrapped array write mismatch, non-convertible any join, and self mut arg on wrong-arity call",
        "struct Obj {\n    v: i64\n}\n\
        struct Bad {\n    x: UnknownType\n}\n\
        struct Pair<A, B> {\n    a: A\n    b: B\n    n: i64\n}\n\
        interface PairArg<T> {\n    fn pair(self, p: Pair<T, T>) -> i64\n}\n\
        struct Broken {}\n\
        extend Broken: Missing {}\n\
        struct Count {\n    x: i64\n    fn inc(mut self) { self.x += 1 }\n    fn call_wrong(mut self) { take_two(self) }\n}\n\
        enum Empty {\n    E\n}\n\
        fn id<T>(x: T) -> T { x }\n\
        fn unit_fn() {}\n\
        fn take_two(mut a: Count, b: i64) { let _ = a\n let _ = b }\n\
        fn make_bad_pair() -> Pair<Bad, i64> { panic(\"x\") }\n\
        fn use_pair_arg(p: any PairArg<i64>) { let _ = p }\n\
        fn main() {\n\
            let a = [1]\n\
            let _l = a.len<i64, i64>()\n\
            let _bt = Broken().to_string()\n\
            let mut oc: Count? = Some(Count(x: 1))\n\
            (\n                oc\n            ).inc()\n\
            let _neg = -id(None)\n\
            let _d1: i64 = dbg()\n\
            let _d2: i64 = dbg(unit_fn())\n\
            let mut m = 1\n\
            let _em = Empty.E(mut m)\n\
            let p1 = Pair(a: Obj(v: 1), b: 2, n: 1)\n\
            while p1.n > 0 {}\n\
            let p2 = make_bad_pair()\n\
            while p2.n > 0 {}\n\
            let mut opt_arr: [i64]? = None\n\
            opt_arr = [1, \"x\"]\n\
            let c = true\n\
            let _a1: any Display = if c { unit_fn() } else { 1 }\n\
            let _a2: any Display = if c { Some(1) } else { 1 }\n\
            let _a3: any Display = return\n\
        }\n"
        .to_string(),
        vec![
            (Code::UnknownType, (5, 8)),
            (Code::UnknownType, (16, 16)),
            (Code::ArgumentCount, (20, 31)),
            (Code::TypeArguments, (33, 15)),
            (Code::MayBeNone, (36, 1)),
            (Code::CannotInfer, (39, 13)),
            (Code::PrintArgument, (40, 16)),
            (Code::NoValue, (41, 16)),
            (Code::VariantForm, (43, 18)),
            (Code::MutMarkerNotMut, (43, 19)),
            (Code::Mismatch, (49, 15)),
            (Code::NoValue, (51, 31)),
            (Code::Mismatch, (52, 36)),
            (Code::NoValue, (53, 24)),
        ],
    )];
    error_rows(&rows);
}
