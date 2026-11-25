//! Stage 2 body-local inference: a `let` without a type keeps its open variables until a later
//! use settles them, or reports at the value when no use settles them.

use super::*;
use crate::diagnostic::{Conversion, Expected, Literal, MismatchFix, MismatchOrigin};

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
#[ignore = "red until the switch task"]
fn required_type_should_settle_the_local() {
    // GIVEN a `let` without a type and a later use under a required type
    // WHEN `sisu check` runs on each program
    // THEN each program is valid and the local has the expected settled type
    let rows = [
        (
            "an `Int` stays open until a use",
            "fn main() {\n    let n = 2\n    let b: u8 = n\n    print(b)\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "an argument of a concrete parameter settles",
            "fn take(b: u8) {}\nfn main() {\n    let n = 2\n    take(n)\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "a `return` settles",
            "fn f() -> u8 {\n    let n = 2\n    return n\n}\nfn main() {\n    print(f())\n}\n",
            "f",
            "n",
            "u8",
        ),
        (
            "a field settles",
            "struct P {\n    v: u8\n}\nfn main() {\n    let n = 2\n    let p = P(v: n)\n    print(p.v)\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "an assignment to a typed place settles",
            "fn main() {\n    let mut q: u8 = 0\n    let n = 2\n    q = n\n    print(q)\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "a condition settles",
            "fn main() {\n    let v = []\n    if v.len() > 0 && v[0] {\n        print(1)\n    }\n}\n",
            "main",
            "v",
            "[bool]",
        ),
        (
            "the same, through `Some`",
            "fn main() {\n    let n = 2\n    let o: u8? = Some(n)\n    print(o ?? 0)\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "a value written into a typed place settles",
            "fn main() {\n    let mut out: [u8] = []\n    let n = 65\n    out.push(n)\n    print(out.len())\n}\n",
            "main",
            "n",
            "u8",
        ),
        (
            "a join under a required type: the tail of a function",
            "fn f(c: bool) -> u8 {\n    let n = 2\n    if c {\n        n\n    } else {\n        0\n    }\n}\nfn main() {\n    print(f(true))\n}\n",
            "f",
            "n",
            "u8",
        ),
        (
            "a branch under a typed `let`",
            "fn main() {\n    let c = [1].len() == 1\n    let n = 2\n    let b: u8 = if c {\n        n\n    } else {\n        0\n    }\n    print(b)\n}\n",
            "main",
            "n",
            "u8",
        ),
    ];
    for (row, src, func, name, want) in rows {
        assert_eq!(local_type(src, func, name), want, "row `{row}`");
    }
}

#[test]
#[ignore = "red until the switch task"]
fn printing_should_settle_nothing() {
    // GIVEN an open local passed to `dbg` or `print` before settling
    // WHEN `sisu check` runs on each program
    // THEN `dbg` and `print` settle nothing
    let rows = [
        (
            "dbg as a statement settles nothing",
            "fn main() {\n    let mut v = []\n    dbg(v)\n    v.push(1)\n    print(v.len())\n}\n",
            "v",
            "[i64]",
        ),
        (
            "`print` settles nothing for an `Int`",
            "fn main() {\n    let n = 2\n    print(n)\n    let b: u8 = n\n    print(b)\n}\n",
            "n",
            "u8",
        ),
    ];
    for (row, src, name, want) in rows {
        assert_eq!(local_type(src, "main", name), want, "row `{row}`");
    }
}

#[test]
#[ignore = "red until the switch task"]
fn copied_local_should_share_the_open_variable() {
    // GIVEN `let x = None`, then `let y = x`, then `let b: u8? = y`, then `print(b ?? 0)`
    // WHEN `sisu check` runs on it
    // THEN both `x` and `y` take the type `u8?`
    let src =
        "fn main() {\n    let x = None\n    let y = x\n    let b: u8? = y\n    print(b ?? 0)\n}\n";
    assert_eq!(local_type(src, "main", "x"), "u8?");
    assert_eq!(local_type(src, "main", "y"), "u8?");
}

#[test]
#[ignore = "red until the switch task"]
fn later_use_should_settle_a_parameter() {
    // GIVEN `let x = none()`, then `print(x ?? 1)`
    // WHEN `sisu check` runs on it
    // THEN it is valid and `x: i64?`
    let src = "fn none<T>() -> T? {\n    None\n}\nfn main() {\n    let x = none()\n    print(x ?? 1)\n}\n";
    assert_eq!(local_type(src, "main", "x"), "i64?");
}

#[test]
#[ignore = "red until the switch task"]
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
        ty: None,
        at: d.span(),
        regroup: None,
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
        conversion: false,
        layers: false,
    }
    .into();
    assert_eq!(d, expected);
}

#[test]
fn closed_int_should_stay_rejected() {
    // GIVEN a local holding a closed `Int` used beside `f64`, `string`, or negated under `f64`
    // WHEN `sisu check` runs on each program
    // THEN each stays rejected with E0032, and assigning to `f64` after `n / 2` offers `f64(n)`
    let rows = [
        (
            "closed Int plus f64",
            "fn main() {\n    let n = 7\n    print(n + 1.5)\n}\n",
            (3, 13, "+"),
            vec![(3, 11), (3, 15)],
        ),
        (
            "closed Int element times f64",
            "fn main() {\n    let xs = [1, 2]\n    print(xs[0] * 1.5)\n}\n",
            (3, 17, "*"),
            vec![(3, 11), (3, 19)],
        ),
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
        fix: Some(MismatchFix::Convert(Conversion {
            to: "f64",
            through: None,
            operand: d.span(),
        })),
        conversion: false,
        layers: false,
    }
    .into();
    assert_eq!(d, expected);
    assert_eq!(
        fixes(division_then_float, &d),
        [(
            false,
            vec![
                (4, 18, "", "f64(".to_string()),
                (4, 19, "", ")".to_string())
            ]
        )]
    );
}
