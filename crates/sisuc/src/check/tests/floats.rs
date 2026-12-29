//! `f64`: literals typed by context, negation, exactness, no mixing with integers, and `f64(n)`.

use super::*;

/// A function `f` over the scalar types, whose body is `let _ = <expr>` on line 2, so `expr`
/// starts at column 13.
fn scalars(expr: &str) -> String {
    format!(
        "fn f(n: i64, x: f64, b: u8, c: char, s: string) {{\n    let _ = {expr}\n}}\nfn main() {{}}"
    )
}

#[test]
fn literal_typing() {
    let rows = [
        ("fn main() { let x: f64 = 1 }", "(let x#0 1.0)"),
        ("fn main() { let x: f64? = 1 }", "(let x#0 (wrap 1.0))"),
        ("fn main() { let x: f64 = 1 + 2 }", "(let x#0 (+ 1.0 2.0))"),
        (
            "fn main() {\n    let x = 2.5\n    let _ = 2 * x\n}",
            "(* 2.0 x#0)",
        ),
        (
            "fn main() {\n    let x = 2.5\n    let _ = x * 2\n}",
            "(* x#0 2.0)",
        ),
        ("fn main() { let _ = 1 + 2.5 }", "(+ 1.0 2.5)"),
        // With no `f64` beside it, an integer literal stays an `i64`.
        ("fn main() { let n = 1 }", "(let n#0 1)"),
    ];
    for (src, part) in rows {
        contains(src, &[part]);
    }
}

#[test]
fn negation_type() {
    // `-x` is an `f64`, so it fits an `f64` and not an `i64`.
    contains(
        "fn main() {\n    let x = 2.5\n    let y = -x\n    let w: f64 = y\n}",
        &["(let y#1 (- x#0))"],
    );
    codes(
        "fn main() {\n    let x = 2.5\n    let y: i64 = -x\n}",
        &[(Code::Mismatch, (3, 18))],
    );
    contains("fn main() { let z: f64 = -1 }", &["(let z#0 -1.0)"]);
    // `-x` with `x: f64?` names `f64` as the type it wants: only its fixture,
    // tests/diagnostics/E0032-negate-optional, can see that.
}

#[test]
fn a_float_literal_should_never_be_an_integer() {
    let src = "fn main() {\n    let n: i64 = 1.5\n}";
    let d = diagnostic(src, Code::Mismatch, (2, 18, "1.5"), &[(2, 12)]);
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn exactness() {
    let rows = [
        ("9007199254740993", Some("9007199254740992.0")),
        ("9223372036854775807", Some("9.223372036854776e18")),
        // Exactly -2^63.
        ("-9223372036854775808", None),
        // 2^53, the last integer before the gaps.
        ("9007199254740992", None),
    ];
    for (literal, nearest) in rows {
        let src = format!("fn main() {{\n    let x: f64 = {literal}\n}}");
        match nearest {
            Some(nearest) => {
                let d = diagnostic(&src, Code::NotExactlyF64, (2, 18, literal), &[]);
                assert_eq!(
                    fixes(&src, &d),
                    [(true, vec![(2, 18, literal, nearest.to_string())])]
                );
                fix_removes_its_code(&src, &d);
            }
            None => clean(&src),
        }
    }
}

/// GIVEN an `i64` or a `u8` beside an `f64`, as the operands of one operator
/// WHEN the program is checked
/// THEN the operands join, and the conflict reports at the operator, with a label at each
///   operand (Task 5d-2). Neither operand gets an autofix (ADR 0054).
#[test]
fn mixing_should_report_the_join_at_the_operator() {
    let rows = [
        ("n * x", (15, "*")),
        ("x * n", (15, "*")),
        ("n < x", (15, "<")),
        ("n == x", (15, "==")),
        ("x != n", (15, "!=")),
    ];
    for (expr, (col, head)) in rows {
        let src = scalars(expr);
        let other = col + head.len() + 1;
        let d = diagnostic(&src, Code::Mismatch, (2, col, head), &[(2, 13), (2, other)]);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
    let src = scalars("b * x");
    let d = diagnostic(&src, Code::Mismatch, (2, 15, "*"), &[(2, 13), (2, 17)]);
    assert_eq!(fixes(&src, &d), [], "{src}");
    // The `string` drives `+`, as beside any other type, and is the secondary label.
    diagnostic(
        &scalars("x + \"a\""),
        Code::Mismatch,
        (2, 13, "x"),
        &[(2, 17)],
    );
}

#[test]
fn int_to_float_should_convert_integers_directly() {
    // An `f64`, which the function returns.
    contains(
        "fn g(n: i64) -> f64 { f64(n) }\nfn main() {}",
        &["(f64 n#0)"],
    );
    contains(&scalars("f64(b)"), &["(f64 b#2)"]);
    // `f64(c)` reports E0032 with help and no autofix.
    let rows = [("f64(c)", (17, "c"), None), ("f64(s)", (17, "s"), None)];
    for (expr, (col, found), fixed) in rows {
        let src = scalars(expr);
        let d = diagnostic(&src, Code::Mismatch, (2, col, found), &[]);
        match fixed {
            Some(fixed) => {
                let fixed = scalars(fixed);
                assert_eq!(applied(&src, &d), fixed);
                clean(&fixed);
            }
            None => assert_eq!(fixes(&src, &d), [], "{src}"),
        }
    }
    diagnostic(
        &scalars("f64(x)"),
        Code::AlreadyConverted,
        (2, 17, "x"),
        &[],
    );
}

/// A `char` after an `f64` that rejected the integer before it reports nothing more: that
/// integer, the one converted, was reported already.
#[test]
fn char_after_a_rejected_integer_adds_no_error() {
    codes(
        "fn main() {\n    let n = 1\n    print(n < 1.5 < 'c')\n}",
        &[(Code::Mismatch, (3, 11))],
    );
}

/// Where the context wants an `i64`, the `f64` is the operand reported, with no fix: a declared
/// type is not what changes. The `f64` is reported in either order. A compound assignment joins
/// its place and its value, and reports the conflict at its operator. A declared `i64` place gets
/// no fix, while an untyped closed integer literal labels the literal and offers an unsafe float
/// fix.
#[test]
fn an_f64_operand_under_an_integer_should_be_reported() {
    let rows = [
        (
            "fn main() {\n    let mut n: i64 = 1\n    n += 1.5\n    print(n)\n}",
            (3, 7, "+="),
            &[(3, 5), (3, 10)][..],
            None,
        ),
        (
            "fn f(x: f64) {\n    let mut n: i64 = 1\n    n *= x\n    print(n)\n}\nfn main() {}",
            (3, 7, "*="),
            &[(3, 5), (3, 10)][..],
            None,
        ),
        (
            "fn main() {\n    let mut n = 1\n    n += 1.5\n    print(n)\n}",
            // A compound assignment joins its place and its value: the conflict is at its
            // operator (Task 5d-2).
            (3, 7, "+="),
            &[(2, 17), (3, 5), (3, 10)][..],
            Some((2, 17, "1", "1.0")),
        ),
        (
            "fn f(x: f64) {\n    let mut n = 1\n    n *= x\n    print(n)\n}\nfn main() {}",
            (3, 7, "*="),
            &[(2, 17), (3, 5), (3, 10)][..],
            Some((2, 17, "1", "1.0")),
        ),
        (
            "fn f(n: i64, x: f64) -> i64 {\n    n * x\n}\nfn main() {}",
            (2, 9, "x"),
            &[(1, 25)][..],
            None,
        ),
        (
            "fn f(n: i64, x: f64) -> i64 {\n    x * n\n}\nfn main() {}",
            (2, 5, "x"),
            &[(1, 25)][..],
            None,
        ),
        (
            "fn f(n: i64, x: f64) -> i64 {\n    return n * x\n}\nfn main() {}",
            (2, 16, "x"),
            &[(1, 25)][..],
            None,
        ),
        (
            "fn f(n: i64, x: f64) -> i64 {\n    return x * n\n}\nfn main() {}",
            (2, 12, "x"),
            &[(1, 25)][..],
            None,
        ),
        (
            "fn f(n: i64, x: f64) {\n    let y: i64 = n * x\n    print(y)\n}\nfn main() {}",
            (2, 22, "x"),
            &[(2, 12)][..],
            None,
        ),
        (
            "fn f(n: i64, x: f64) {\n    let y: i64 = x * n\n    print(y)\n}\nfn main() {}",
            (2, 18, "x"),
            &[(2, 12)][..],
            None,
        ),
    ];
    for (src, at, secondary, expected_fix) in rows {
        let d = diagnostic(src, Code::Mismatch, at, secondary);
        match expected_fix {
            Some((line, col, from, to)) => {
                assert_eq!(
                    fixes(src, &d),
                    [(false, vec![(line, col, from, to.to_string())])],
                    "{src}"
                );
            }
            None => assert_eq!(fixes(src, &d), [], "{src}"),
        }
    }
}

/// A row of `a_nested_f64_operand_under_an_integer_should_be_reported`: a body, the line, column
/// and text of its E0032, and the position of each label.
type NestedRow<'a> = (&'a str, (usize, usize, &'a str), &'a [(usize, usize)]);

/// An operator inside an operand is a member of the outer join, which the `i64` of the context
/// does not reach. So the `f64` beside an `i64` in it is a conflict at that operator, however
/// deep it sits (Task 5d-2). It has a label at each operand and no fix. A `+` that a `string`
/// makes a join is reported as before.
#[test]
fn a_nested_f64_operand_under_an_integer_should_be_reported() {
    let function = |body: &str| {
        format!("fn f(x: f64, n: i64, s: string) -> i64 {{\n    {body}\n}}\nfn main() {{}}")
    };
    let rows: [NestedRow<'_>; 5] = [
        ("x * n * n", (2, 7, "*"), &[(2, 5), (2, 9)]),
        ("n * x * n", (2, 7, "*"), &[(2, 5), (2, 9)]),
        ("n * x + n", (2, 7, "*"), &[(2, 5), (2, 9)]),
        ("x * n + n", (2, 7, "*"), &[(2, 5), (2, 9)]),
        ("(n + n * x) - n", (2, 12, "*"), &[(2, 10), (2, 14)]),
    ];
    for (body, at, labels) in rows {
        let src = function(body);
        let d = diagnostic(&src, Code::Mismatch, at, labels);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
    // Under an `i64?` too.
    diagnostic(
        "fn f(x: f64, n: i64) {\n    let y: i64? = x * n * n\n    print(y ?? 0)\n}\nfn main() {}",
        Code::Mismatch,
        (2, 21, "*"),
        &[(2, 19), (2, 23)],
    );
    // A `string` beside an `i64` is reported against `string`, with the unsafe fix to interpolate.
    for (body, at, other) in [
        ("s + n + n", (2, 9, "n"), (2, 5)),
        ("n + s + n", (2, 5, "n"), (2, 9)),
    ] {
        let src = function(body);
        let d = diagnostic(&src, Code::Mismatch, at, &[other]);
        assert_eq!(fixes(&src, &d).len(), 1, "{src}");
    }
}

/// `i64(x)` can fail, so it gives an `i64?`. `u8(x)` and `char(x)` take only an `i64`, and get
/// no fix: no one conversion turns an `f64` into one.
#[test]
fn a_conversion_from_f64_should_give_an_optional_or_no_fix() {
    clean("fn f(x: f64) -> i64? { i64(x) }\nfn main() {}");
    clean("fn f(x: f64) -> i64 { i64(x) ?? 0 }\nfn main() {}");
    // The plain `i64` is a mismatch at the call; see tests/diagnostics/E0032-float-to-int.
    let src = "fn f(x: f64) -> i64 { i64(x) }\nfn main() {}";
    let d = diagnostic(src, Code::Mismatch, (1, 23, "i64(x)"), &[(1, 17)]);
    assert_eq!(fixes(src, &d), [], "{src}");
    clean(&scalars("u8(x)"));
    let src = scalars("char(x)");
    let d = diagnostic(&src, Code::Mismatch, (2, 18, "x"), &[]);
    assert_eq!(fixes(&src, &d), [], "{src}");
}

/// `f64` constants fold with Rust's `f64`, which never fails, and their uses lower to the
/// folded literal. `i64(x)` from an `f64` can fail, so it is an error in a constant; its fix
/// writes the whole number when there is one.
#[test]
fn float_constants() {
    let rows = [
        // A float literal beside an integer one makes both `f64`.
        ("const C = 2 * 3.0", "6.0"),
        ("const C: f64 = 1", "1.0"),
        ("const C = -2.5", "-2.5"),
        ("const C = 0.1 + 0.2", "0.30000000000000004"),
        ("const C = -7.5 % 2.0", "-1.5"),
        ("const C = 1.0 / 0.0", "inf"),
        ("const C = 0.0 / 0.0", "nan"),
        ("const C = 7.0 - 0.5 / 2.0", "6.75"),
        ("const N = 3\nconst C = f64(N)", "3.0"),
        // Negation flips the sign, so it is not `0.0 - x`: `-(0.0)` is `-0.0`.
        ("const C = -(1.0 + 1.5)", "-2.5"),
        ("const C = -(1.0 - 1.0)", "-0.0"),
        // Comparisons are IEEE: `nan` compares false, `-0.0` equals `0.0`.
        ("const C = 0.0 / 0.0 < 1.0", "false"),
        ("const C = 0.0 / 0.0 == 0.0 / 0.0", "false"),
        ("const C = 0.0 / 0.0 != 0.0 / 0.0", "true"),
        ("const C = -0.0 == 0.0", "true"),
        ("const C = 1.0 < 2.0 <= 2.0", "true"),
        ("const C = 2.0 > 1.0 >= 1.5", "false"),
        ("const C = 1.5 > 1.0", "true"),
    ];
    for (constant, value) in rows {
        let src = format!("{constant}\nfn main() {{\n    let x = C\n    print(x)\n}}");
        contains(&src, &[&format!("(let x#0 {value})")]);
    }
    // An integer that overflows inside an `f64` value still panics, on either side of an operator.
    for (src, column) in [
        ("const C = f64(9223372036854775807 + 1)", 15),
        ("const C = f64(9223372036854775807 + 1) * 2.0", 15),
        ("const C = 2.0 * f64(9223372036854775807 + 1)", 21),
    ] {
        codes(
            &format!("{src}\nfn main() {{}}"),
            &[(Code::ConstantPanics, (1, column))],
        );
    }
    // A declared type other than `f64` still holds an `f64` value to it.
    codes(
        "const C: i64 = 1.5\nfn main() {}",
        &[(Code::Mismatch, (1, 16))],
    );
    let error = (Code::ConversionInConstant, (1, 11));
    for (src, fixed) in [
        ("const N = i64(2.5)", None),
        ("const N = i64(2.0)", Some("const N: i64 = 2")),
        ("const N = i64(-0.0)", Some("const N: i64 = 0")),
        (
            "const N = i64(-9223372036854775808.0)",
            Some("const N: i64 = -9223372036854775808"),
        ),
        ("const N = i64(9223372036854775808.0)", None),
        ("const N = i64(1e300)", None),
        ("const N = i64(0.0 / 0.0)", None),
    ] {
        let src = format!("{src}\nfn main() {{}}");
        codes(&src, &[error]);
        let d = &diags(&src)[0];
        match fixed {
            Some(fixed) => {
                assert!(d.fixes().iter().all(Fix::safe), "{src}");
                let fixed = format!("{fixed}\nfn main() {{}}");
                assert_eq!(applied(&src, d), fixed);
                clean(&fixed);
            }
            None => assert_eq!(fixes(&src, d), [], "{src}"),
        }
    }
}

/// `sum` adds an `[f64]` too, into an `f64`, and the `sum(xs)` idiom points to it.
#[test]
fn sum_of_an_f64_array_should_be_an_f64_and_the_function_form_should_offer_the_method() {
    with_prelude();
    contains(
        "fn f(xs: [f64]) {\n    let t: f64 = xs.sum()\n    print(t)\n}\nfn main() {}",
        &["(let t#1 (call [f64].sum xs#0))"],
    );
    let src = "fn f(xs: [f64]) {\n    print(sum(xs))\n}\nfn main() {}";
    let d = diagnostic(src, Code::MethodAsFunction, (2, 11, "sum"), &[]);
    assert_eq!(
        applied(src, &d),
        "fn f(xs: [f64]) {\n    print(xs.sum())\n}\nfn main() {}"
    );
}

/// Interpolation writes an `f64`; an `f64?` warns that it may print `None`.
#[test]
fn interpolation_should_write_an_f64_and_warn_on_an_optional_one() {
    contains(
        "fn f(x: f64) {\n    print(\"{x}!\")\n}\nfn main() {}",
        &["(interp x#0 \"!\")"],
    );
    codes(
        "fn f(x: f64?) {\n    print(\"{x}\")\n}\nfn main() {}",
        &[(Code::PrintsOptional, (2, 13))],
    );
}

/// One method of each result shape. The declared type proves the result: the same call is a
/// mismatch against the wrong type, which every row names.
#[test]
fn number_method_calls_should_have_the_result_type_of_their_rule() {
    with_prelude();
    let rows = [
        ("x.sqrt()", "f64", "bool"),
        ("x.pow(2.0)", "f64", "bool"),
        ("x.hypot(1.0)", "f64", "bool"),
        ("x.is_nan()", "bool", "f64"),
        ("x.is_finite()", "bool", "f64"),
        ("x.is_infinite()", "bool", "f64"),
        ("x.min(1.0)", "f64", "bool"),
        ("x.clamp(0.0, 1.0)", "f64", "bool"),
        ("n.min(1)", "i64", "bool"),
        ("n.max(1)", "i64", "f64"),
        ("n.clamp(0, 1)", "i64", "f64"),
    ];
    for (expr, ty, wrong) in rows {
        let program = |declared: &str| {
            format!(
                "fn f(n: i64, x: f64) {{\n    let y: {declared} = {expr}\n    print(y)\n}}\nfn main() {{}}"
            )
        };
        clean(&program(ty));
        let src = program(wrong);
        let found: Vec<_> = diags(&src).iter().map(Diagnostic::code).collect();
        assert_eq!(found, [Code::Mismatch], "{src}");
    }
    // Through `?.` the result is optional.
    clean("fn f(x: f64?) {\n    let y: f64? = x?.sqrt()\n    print(y ?? 0.0)\n}\nfn main() {}");
    codes(
        "fn f(x: f64?) {\n    let y: f64 = x?.sqrt()\n    print(y)\n}\nfn main() {}",
        &[(Code::Mismatch, (2, 18))],
    );
}

/// The receiver's type is the expected type of each argument, so an integer literal is an
/// `f64`; the receiver comes first among the operands.
#[test]
fn an_integer_literal_argument_should_take_the_type_of_the_receiver() {
    with_prelude();
    contains(
        "fn f(x: f64) {\n    print(x.pow(2))\n}\nfn main() {}",
        &["(math pow x#0 2.0)"],
    );
    contains(
        "fn f(x: f64) {\n    print(x.clamp(0, 1))\n}\nfn main() {}",
        &["(math clamp x#0 0.0 1.0)"],
    );
    contains(
        "fn f(n: i64) {\n    print(n.clamp(0, 1))\n}\nfn main() {}",
        &["(call i64.clamp n#0 0 1)"],
    );
}

/// `Math` prints as `(math <method> <receiver> <arguments>)`, and a literal receiver is the
/// first operand.
#[test]
fn math_prints() {
    contains(
        "fn f(x: f64) {\n    print(x.sqrt())\n    print((-1.0).is_nan())\n    print(x.is_infinite())\n}\nfn main() {}",
        &[
            "(math sqrt x#0)",
            "(math is_nan -1.0)",
            "(math is_infinite x#0)",
        ],
    );
}

#[test]
fn a_float_method_error_should_keep_the_type_of_the_call() {
    let rows = [
        // The count is the method's, as for any method.
        ("x.sqrt(1)", Code::ArgumentCount, (2, 13)),
        ("x.pow()", Code::ArgumentCount, (2, 13)),
        ("x.clamp(1.0)", Code::ArgumentCount, (2, 13)),
        ("x.sqrtt()", Code::NoMember, (2, 15)),
        // `sqrt` is not a method of an `i64`.
        ("n.sqrt()", Code::NoMember, (2, 15)),
        ("b.min(b)", Code::NoMember, (2, 15)),
    ];
    for (expr, code, at) in rows {
        let src = scalars(expr);
        codes(&src, &[(code, at)]);
    }
    // The nearest method is the unsafe fix.
    let src = scalars("x.sqrtt()");
    let d = diagnostic(&src, Code::NoMember, (2, 15, "sqrtt"), &[]);
    assert_eq!(
        fixes(&src, &d),
        [(false, vec![(2, 15, "sqrtt", "sqrt".to_owned())])]
    );
    // An argument of the wrong type is a mismatch at the argument, whatever the method.
    codes(&scalars("x.pow(n)"), &[(Code::Mismatch, (2, 19))]);
    // The call that failed keeps its type `f64`, so the `bool` it cannot be is reported too, with
    // the bad argument or the label.
    for (arg, code) in [("n", Code::Mismatch), ("v: 1.0", Code::LabeledArgument)] {
        let src = format!(
            "fn f(n: i64, x: f64) {{\n    let y: bool = x.pow({arg})\n    print(y)\n}}\nfn main() {{}}"
        );
        codes(&src, &[(Code::Mismatch, (2, 19)), (code, (2, 25))]);
    }
}

/// `f64.<name>` for each constant gives its Rust value.
#[test]
fn f64_constants() {
    use std::f64::consts::{E, PI, TAU};
    let rows = [
        ("pi", PI),
        ("tau", TAU),
        ("e", E),
        ("infinity", f64::INFINITY),
        ("nan", f64::NAN),
        ("max", f64::MAX),
        ("min_positive", f64::MIN_POSITIVE),
        ("epsilon", f64::EPSILON),
    ];
    for (name, x) in rows {
        let printed = if x.is_nan() {
            "nan".to_owned()
        } else {
            format!("{x:?}")
        };
        let src = format!("fn main() {{\n    let y: f64 = f64.{name}\n    print(y)\n}}");
        contains(&src, &[&format!("(let y#0 {printed})")]);
    }
}

#[test]
fn constant_errors_should_suggest_similar_constant_name() {
    let src = "fn main() {\n    let _ = f64.PI\n}";
    let d = diagnostic(src, Code::NoMember, (2, 17, "PI"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(2, 17, "PI", "pi".to_owned())])]
    );
    let src = "fn main() {\n    let _ = i64.MAX\n}";
    let d = diagnostic(src, Code::NoMember, (2, 17, "MAX"), &[]);
    assert_eq!(
        fixes(src, &d),
        [(false, vec![(2, 17, "MAX", "max".to_owned())])]
    );
    // An `i64` has only `min` and `max`, so an unknown constant has no fix.
    let src = "fn main() {\n    let _ = i64.pi\n}";
    let d = diagnostic(src, Code::NoMember, (2, 17, "pi"), &[]);
    assert_eq!(fixes(src, &d), []);
    // Any other type name is the same.
    codes(
        "fn main() {\n    let _ = string.len\n}",
        &[(Code::NoMember, (2, 20))],
    );
}

/// A local named `f64` wins, so `f64.pi` reads a field of an `i64`.
#[test]
fn shadowed_type_path() {
    let src = "fn main() {\n    let f64 = 1\n    let _ = f64.pi\n}";
    // The fixture `E0063-shadowed-type` pins the wording: a field of the local's `i64`, no
    // constant.
    diagnostic(src, Code::NoMember, (3, 17, "pi"), &[]);
}

#[test]
fn type_as_value_should_report_e0105() {
    let class = "struct Point {\n    x: i64\n}\nfn main() {\n    let p = Point\n}";
    let rows = [
        ("fn main() {\n    let x = f64\n}", (2, 13)),
        ("fn main() {\n    print(i64)\n}", (2, 11)),
        ("fn main() {\n    f64 = 1\n}", (2, 5)),
        (class, (5, 13)),
    ];
    for (src, at) in rows {
        codes(src, &[(Code::TypeAsValue, at)]);
    }
}

/// A comparison with `f64.nan` is always false: the warning offers `is_nan` when the other side is
/// an `f64`, and nothing when it is an `f64?`, which `is_nan` would not check.
#[test]
fn a_comparison_with_nan_should_offer_is_nan_only_beside_an_f64() {
    let program =
        |expr: &str| format!("fn f(x: f64, o: f64?) {{\n    let _ = {expr}\n}}\nfn main() {{}}");
    let rows = [
        ("x == f64.nan", (13, "x == f64.nan"), "x.is_nan()"),
        ("f64.nan != x", (13, "f64.nan != x"), "!x.is_nan()"),
        (
            "x + 1.0 == f64.nan",
            (13, "x + 1.0 == f64.nan"),
            "(x + 1.0).is_nan()",
        ),
        ("f64.nan == -x", (13, "f64.nan == -x"), "(-x).is_nan()"),
        ("(x == f64.nan)", (14, "x == f64.nan"), "(x.is_nan())"),
    ];
    for (expr, (col, found), fixed) in rows {
        let src = program(expr);
        let d = diagnostic(&src, Code::NanComparison, (2, col, found), &[]);
        assert!(d.fixes().iter().all(Fix::safe), "{src}");
        let fixed = program(fixed);
        assert_eq!(applied(&src, &d), fixed);
        clean(&fixed);
    }
    for expr in ["o == f64.nan", "f64.nan != o"] {
        let src = program(expr);
        let d = diagnostic(&src, Code::NanComparison, (2, 13, expr), &[]);
        assert_eq!(fixes(&src, &d), []);
    }
    // No other constant, and no other comparison, warns.
    for expr in ["x == f64.pi", "x < f64.nan", "x == x"] {
        clean(&program(expr));
    }
    // A side that failed, or has no `f64` to compare, is reported once, by its own error.
    codes(
        "fn f(xs: [f64]) {\n    let _ = xs == f64.nan\n}\nfn main() {}",
        &[(Code::CannotCompare, (2, 13))],
    );
    codes(
        "fn f(xs: [f64]?) {\n    let _ = xs == f64.nan\n}\nfn main() {}",
        &[(Code::CannotCompare, (2, 13))],
    );
    codes(
        "fn f() {\n    let _ = y == f64.nan\n}\nfn main() {}",
        &[(Code::BindingNotFound, (2, 13))],
    );
    // A comparison that is an error is not also a warning. Its sides join, so the error is at
    // `==` (Task 5d-2).
    codes(
        "fn f(n: i64) {\n    let _ = n == f64.nan\n}\nfn main() {}",
        &[(Code::Mismatch, (2, 15))],
    );
}

#[test]
fn f64_constant_in_const_should_be_accepted() {
    let src = "const TWO_PI = 2 * f64.pi\nfn main() {\n    let x: f64 = TWO_PI\n    print(x)\n}";
    contains(src, &[&format!("{:?}", 2.0 * std::f64::consts::PI)]);
    // The gate lets the member through, so only the unknown name is reported.
    codes(
        "const C = f64.PI\nfn main() {}",
        &[(Code::NoMember, (1, 15))],
    );
    // Only a built-in type's member passes the gate; any other is not known at compile time.
    codes(
        "struct P {\n    x: i64\n}\nconst C = P.x\nfn main() {}",
        &[(Code::ConstantNotKnown, (4, 11))],
    );
    // A constant's own comparison with `nan` still warns, and holds nothing.
    codes(
        "const C = f64.nan == f64.nan\nfn main() {}",
        &[(Code::NanComparison, (1, 11))],
    );
}

/// Math the way other languages write it: a method of `f64` named as a function (E0070), or as a
/// member of `math`, `Math` or `f64` (the new code). Each row's fix is applied, and a safe one
/// leaves a program that checks.
#[test]
fn math_written_another_way_should_be_reported_with_a_fix_where_it_checks() {
    with_prelude();
    let program = |expr: &str| {
        format!(
            "fn f(n: i64, x: f64, y: f64, xs: [i64], ys: [f64]) {{\n    let _ = {expr}\n}}\nfn main() {{}}"
        )
    };
    let function = Code::MethodAsFunction;
    let math = Code::MathIdiom;
    let rows = [
        ("sqrt(x)", function, "sqrt", Some("x.sqrt()")),
        ("pow(x, 2)", function, "pow", Some("x.pow(2)")),
        ("max(n, 3)", function, "max", Some("n.max(3)")),
        ("max(n, n)", function, "max", Some("n.max(n)")),
        (
            "math.sqrt(x + 1.0)",
            math,
            "math.sqrt",
            Some("(x + 1.0).sqrt()"),
        ),
        ("Math.pow(x, 2)", math, "Math.pow", Some("x.pow(2)")),
        ("math.atan2(y, x)", math, "math.atan2", Some("y.atan2(x)")),
        ("math.max(n, 3)", math, "math.max", Some("n.max(3)")),
        (
            "math.sqrt(x).abs()",
            math,
            "math.sqrt",
            Some("x.sqrt().abs()"),
        ),
        ("Math.PI", math, "Math.PI", Some("f64.pi")),
        ("Math.E", math, "Math.E", Some("f64.e")),
        ("math.pi", math, "math.pi", Some("f64.pi")),
        ("math.inf", math, "math.inf", Some("f64.infinity")),
        ("Math.INFINITY", math, "Math.INFINITY", Some("f64.infinity")),
        ("math.NaN", math, "math.NaN", Some("f64.nan")),
        ("f64.max(x, y)", math, "f64.max", Some("x.max(y)")),
        (
            "f64.sqrt(x - 1.0)",
            math,
            "f64.sqrt",
            Some("(x - 1.0).sqrt()"),
        ),
        // No fix where the method call would not check.
        ("math.sqrt(n)", math, "math.sqrt", None),
        ("math.sqrt(x, 2.0)", math, "math.sqrt", None),
        ("math.pow(x)", math, "math.pow", None),
        ("math.pow(x, n)", math, "math.pow", None),
        ("f64.pow(n, 2.0)", math, "f64.pow", None),
        ("math.sqrt()", math, "math.sqrt", None),
        ("math.sqrt(v: x)", math, "math.sqrt", None),
    ];
    for (expr, code, found, fixed) in rows {
        let src = program(expr);
        let d = diagnostic(&src, code, (2, 13, found), &[]);
        match fixed {
            Some(fixed) if code != math || !expr.contains('(') => {
                if code == math {
                    assert!(d.fixes().iter().all(Fix::safe), "{src}");
                }
                let fixed = program(fixed);
                assert_eq!(applied(&src, &d), fixed);
                clean(&fixed);
            }
            _ => assert_eq!(fixes(&src, &d), [], "{src}"),
        }
    }
    // `i64` now defines `abs`, so a bare call reports `MethodAsFunction`.
    codes(&program("abs(n)"), &[(Code::MethodAsFunction, (2, 13))]);
    // An array has only `len`, `sum` and `contains`: a number's method on one is no idiom.
    for expr in ["sqrt(xs)", "abs(xs)", "max(xs, 3)", "sqrt(ys)"] {
        codes(&program(expr), &[(Code::FunctionNotFound, (2, 13))]);
    }
    // A member that is a method or constant, written with no call, has no fix.
    for expr in ["math.sqrt", "Math.max", "math.max"] {
        let src = program(expr);
        let d = diagnostic(&src, math, (2, 13, expr), &[]);
        assert_eq!(fixes(&src, &d), [], "{src}");
    }
    let src = "fn f(b: u8) {\n    let _ = max(b, 3)\n}\nfn main() {}";
    codes(src, &[(Code::MethodAsFunction, (2, 13))]);
    // A call on a number type's name is E0106 with no autofix.
    codes(&program("i64.max(n, 3)"), &[(Code::MathIdiom, (2, 13))]);
    // A method idiom reports with prose help and no autofix.
    let src = "fn f(x: f64) {\n    let _ = math.sqrt( // root\n        x)\n}\nfn main() {}";
    let d = diagnostic(src, math, (2, 13, "math.sqrt"), &[]);
    assert_eq!(fixes(src, &d), [], "{src}");
    // A bad argument is reported once, beside the idiom.
    codes(
        &program("math.sqrt(y_)"),
        &[(Code::MathIdiom, (2, 13)), (Code::BindingNotFound, (2, 23))],
    );
    codes(
        &program("math.pow(x, z_)"),
        &[(Code::MathIdiom, (2, 13)), (Code::BindingNotFound, (2, 25))],
    );
}

/// GIVEN `math.pow` called with a comment before the first argument, or after its comma
/// WHEN it is checked
/// THEN it reports E0106 without an autofix
#[test]
fn math_idiom_call_with_comment_should_not_attach_an_autofix() {
    for body in [
        "print(math.pow(x, // c\n        2.0))",
        "print(math.pow(// c\n        x, 2.0))",
    ] {
        let program = |body: &str| format!("fn f(x: f64) {{\n    {body}\n}}\nfn main() {{}}");
        let src = program(body);
        let d = diagnostic(&src, Code::MathIdiom, (2, 11, "math.pow"), &[]);
        assert_eq!(fixes(&src, &d), [], "{body}");
    }
}

/// GIVEN a constant of `math` whose name follows a comment
/// WHEN the fix is applied after `sound_fixes`
/// THEN the comment goes and the fix is unsafe: keeping the comment would put the next token on
/// a new line, after `f64.pi`
#[test]
fn a_math_constant_fix_after_a_comment_should_stay_unsafe() {
    let src = "fn f() {\n    print(math // c\n        .PI)\n}\nfn main() {}";
    let ds = crate::front_end::sound_fixes(src, &diags(src));
    let [d] = &ds[..] else {
        panic!("one diagnostic: {ds:?}")
    };
    assert_eq!(d.code(), Code::MathIdiom, "{src}");
    let [fix] = d.fixes() else {
        panic!("one fix: {d:?}")
    };
    assert!(!fix.safe(), "{src}");
    assert_eq!(
        fix.apply(src),
        "fn f() {\n    print(f64.pi)\n}\nfn main() {}"
    );
}

/// A class, function or constant named `math` or `Math` is declared, so `math.sqrt` is not the
/// idiom: the path that reports a class, a function or a constant's field reports it.
#[test]
fn declared_math_should_not_be_the_idiom() {
    let class = "struct Math {\n    a: i64\n}\n";
    let rows = [
        (class, "Math.PI", Code::TypeAsValue, (5, 13)),
        (class, "Math.sqrt(x)", Code::TypeAsValue, (5, 13)),
        (class, "Math.sqrt", Code::TypeAsValue, (5, 13)),
        // An interface is declared too, and is a type, as a class is.
        ("interface Math {}\n", "Math.PI", Code::TypeAsValue, (3, 13)),
        (
            "interface Math {}\n",
            "Math.sqrt(x)",
            Code::TypeAsValue,
            (3, 13),
        ),
        ("fn math() {}\n", "math.sqrt(x)", Code::TypeAsValue, (3, 13)),
        ("fn math() {}\n", "math.pi", Code::TypeAsValue, (3, 13)),
        ("const Math = 1\n", "Math.PI", Code::NoMember, (3, 18)),
    ];
    for (item, expr, code, at) in rows {
        let src = format!("{item}fn f(x: f64) {{\n    let _ = {expr}\n}}\nfn main() {{}}");
        codes(&src, &[(code, at)]);
    }
}

/// A local named `math` is a value, so its members are its own; a name no constant or method has
/// is left to the unbound-name error at `math`.
#[test]
fn math_should_be_a_name_like_any_other() {
    let class = "struct M {\n    a: i64\n}\n";
    codes(
        &format!(
            "{class}fn f(x: f64) {{\n    let math = M(a: 1)\n    let _ = math.sqrt(x)\n}}\nfn main() {{}}"
        ),
        &[(Code::NoMember, (6, 18))],
    );
    codes(
        &format!(
            "{class}fn f() {{\n    let Math = M(a: 1)\n    let _ = Math.a\n}}\nfn main() {{}}"
        ),
        &[],
    );
    for expr in ["math.foo", "Math.foo(x)", "math.PI()"] {
        codes(
            &format!("fn f(x: f64) {{\n    let _ = {expr}\n}}\nfn main() {{}}"),
            &[(Code::BindingNotFound, (2, 13))],
        );
    }
}

/// GIVEN multiline operands in E0032 and E0106 diagnostics
/// WHEN the program is checked
/// THEN collapsible operands quote on one line without newlines, and statement blocks omit help
#[test]
fn multiline_help_should_not_contain_raw_newlines() {
    let cases = [
        (
            "fn id(b: u8) -> u8 { b }\nfn f(b: u8) {\n    let _: i64 = id(\n        b\n    )\n}\nfn main() {}",
            Code::Mismatch,
            true,
        ),
        (
            "fn f(b: u8) {\n    let _: i64 = {\n        let t = b\n        t\n    }\n}\nfn main() {}",
            Code::Mismatch,
            false,
        ),
        (
            "fn id(b: u8) -> u8 { b }\nfn f(b: u8, n: i64) {\n    let _ = id(\n        b\n    ) + n\n}\nfn main() {}",
            Code::Mismatch,
            true,
        ),
        (
            "fn id(b: u8) -> u8 { b }\nfn f(b: u8, n: i64) {\n    let _ = id({\n        let t = b\n        t\n    }) + n\n}\nfn main() {}",
            Code::Mismatch,
            false,
        ),
        (
            "fn f(b: u8, n: i64) {\n    let _ = {\n        let t = b\n        t\n    } + n\n}\nfn main() {}",
            Code::Mismatch,
            true,
        ),
        (
            "fn f(x: f64, y: f64) {\n    let _ = math.min(\n        x,\n        y\n    )\n}\nfn main() {}",
            Code::MathIdiom,
            true,
        ),
        (
            "fn f(x: f64, y: f64) {\n    let _ = math.min(\n        {\n            let t = x\n            t\n        },\n        y\n    )\n}\nfn main() {}",
            Code::MathIdiom,
            false,
        ),
        (
            "fn f(x: f64, y: f64) {\n    let _ = math.min(\n        x,\n        {\n            let t = y\n            t\n        }\n    )\n}\nfn main() {}",
            Code::MathIdiom,
            false,
        ),
    ];
    for (src, code, has_help) in cases {
        let (_, ds) = checked(src);
        let matches: Vec<_> = ds.iter().filter(|d| d.code() == code).collect();
        assert_eq!(matches.len(), 1, "{src}\n{ds:?}");
        assert_eq!(matches[0].help().is_some(), has_help, "{src}\n{ds:?}");
    }

    let parens = FxHashMap::default();
    let call_text = "id(\n    b\n)";
    let call_source = Source {
        user: source::Source::new(call_text, 0),
        prelude: source::Source::new("", source::PRELUDE_BASE as usize),
        comments: &[],
        quotes: &[],
        breaks: &[3, 9],
        newlines: &[],
        parens: &parens,
    };
    assert_eq!(
        format_conversion(call_source, "i64", Span::new(0, call_text.len())),
        Some("i64(id(b))".to_string())
    );
    let block_text = "{\n    let t = b\n    t\n}";
    let block_source = Source {
        user: source::Source::new(block_text, 0),
        prelude: source::Source::new("", source::PRELUDE_BASE as usize),
        comments: &[],
        quotes: &[],
        breaks: &[1, 15, 21],
        newlines: &[15],
        parens: &parens,
    };
    assert_eq!(
        format_conversion(block_source, "i64", Span::new(0, block_text.len())),
        None
    );
}

#[test]
fn f32_literals_out_of_range_or_inexact_should_report_e0103_and_e0104() {
    // GIVEN an integer literal inexact in `f32` and a float literal above `f32.max`
    let inexact = "fn main() {\n    let x: f32 = 16777217\n    print(x)\n}";
    let overflow = "fn main() {\n    let x: f32 = 1e39\n    print(x)\n}";

    // WHEN checked
    // THEN E0104 reports with the nearest `f32` fix and E0103 reports at the overflow literal
    let d_inexact = diagnostic(inexact, Code::NotExactlyF64, (2, 18, "16777217"), &[]);
    assert_eq!(
        fixes(inexact, &d_inexact),
        [(true, vec![(2, 18, "16777217", "16777216.0".to_string())])]
    );
    fix_removes_its_code(inexact, &d_inexact);

    let d_overflow = diagnostic(overflow, Code::FloatOutOfRange, (2, 18, "1e39"), &[]);
    assert_eq!(fixes(overflow, &d_overflow), []);
}

#[test]
fn f32_should_reject_struct_name_and_type_argument_parse() {
    // GIVEN `struct f32` and `h(f32.pi < x, x > (1.0))` (parsed as type arguments)
    let struct_src = "struct f32 {\n    x: i64\n}\nfn main() {}";
    let compare_src = "fn h(_a: bool, _b: bool) -> bool { true }\n\
         fn f(x: f32) -> bool { h(f32.pi < x, x > (1.0)) }\n\
         fn main() {}";

    // WHEN checked
    // THEN `struct f32` reports E0026 and `f32.pi < x, x >` reports E0137
    codes(struct_src, &[(Code::BuiltInName, (1, 8))]);
    codes(compare_src, &[(Code::TypeArguments, (2, 26))]);
}

#[test]
fn closed_int_beside_f32_should_report_e0032() {
    // GIVEN a Rule-J closed integer local `n = 5` beside an `f32` value `x`
    let cases = [
        (
            "fn main() {\n    let n = 5\n    let x: f32 = 2.0\n    print(x + n)\n}",
            (4, 13),
        ),
        (
            "fn main() {\n    let n = 5\n    let x: f32 = 2.0\n    print(n + x)\n}",
            (4, 13),
        ),
        (
            "fn main() {\n    let n = 5\n    let x: f32 = 2.0\n    print(x < n)\n}",
            (4, 13),
        ),
        (
            "fn main() {\n    let n = 5\n    let x: f32 = 2.0\n    print(1 < n < x)\n}",
            (4, 13),
        ),
        (
            "fn main() {\n    let n = 5\n    let mut x: f32 = 2.0\n    x += n\n}",
            (4, 7),
        ),
    ];

    // WHEN checked
    // THEN every form reports E0032 instead of panicking in `join_operands`
    for (src, at) in cases {
        codes(src, &[(Code::Mismatch, at)]);
    }
}

#[test]
fn settled_f32_and_f64_should_report_e0032() {
    // GIVEN settled `f32` and `f64` bindings
    let src = "fn main() {\n    let x: f32 = 2.0\n    let y: f64 = 3.0\n    print(x * y)\n}";

    // WHEN checked
    // THEN multiplying them reports E0032 at `*` with no autofix
    let d = diagnostic(src, Code::Mismatch, (4, 13, "*"), &[(4, 11), (4, 15)]);
    assert_eq!(fixes(src, &d), []);
}

#[test]
fn f32_conversion_literal_errors_should_report_e0104_and_e0103() {
    // GIVEN `f32(16777217)`, `f32(1e39)`, and `f32(-1e39)`
    let inexact = "fn main() {\n    let _ = f32(16777217)\n}";
    let pos_overflow = "fn main() {\n    let _ = f32(1e39)\n}";
    let neg_overflow = "fn main() {\n    let _ = f32(-1e39)\n}";

    // WHEN checked
    // THEN E0104 reports for the inexact integer and E0103 for both overflows
    let d = diagnostic(inexact, Code::NotExactlyF64, (2, 17, "16777217"), &[]);
    assert_eq!(
        fixes(inexact, &d),
        [(true, vec![(2, 17, "16777217", "16777216.0".to_string())])]
    );
    codes(pos_overflow, &[(Code::FloatOutOfRange, (2, 17))]);
    codes(neg_overflow, &[(Code::FloatOutOfRange, (2, 18))]);
}

#[test]
fn open_float_and_mixed_int_literals_should_delay_e0103_and_e0104() {
    // GIVEN open float literals and mixed open int+float arithmetic settled later to `f32`
    let delayed_e0103 = "fn main() {\n    let x = 1e39\n    let y: f32 = x\n    print(y)\n}";
    let delayed_neg_e0103 = "fn main() {\n    let x = -1e39\n    let y: f32 = x\n    print(y)\n}";
    let delayed_e0104 =
        "fn main() {\n    let x = 16777217 + 0.5\n    let y: f32 = x\n    print(y)\n}";
    let default_e0104 = "fn main() {\n    let x = 9007199254740993 + 0.5\n    print(x)\n}";
    let ok_f64_default = "fn main() {\n    let x = 1e39\n    print(x)\n}";

    // WHEN checked
    // THEN E0103/E0104 wait for settlement at the literal token; default `f64` accepts `1e39`
    codes(delayed_e0103, &[(Code::FloatOutOfRange, (2, 13))]);
    codes(delayed_neg_e0103, &[(Code::FloatOutOfRange, (2, 14))]);
    codes(delayed_e0104, &[(Code::NotExactlyF64, (2, 13))]);
    codes(default_e0104, &[(Code::NotExactlyF64, (2, 13))]);
    clean(ok_f64_default);
}

#[test]
fn open_float_dispatch_and_rule_j_isolation_should_hold() {
    // GIVEN open floats, receivers, conversions, chained comparisons, and Rule-J closed integers
    let receiver_settles =
        "fn main() {\n    let x = 0.5\n    let _ = x.sqrt()\n    let y: f32 = x\n    print(y)\n}";
    let f64_conv_settles =
        "fn main() {\n    let x = 0.5\n    let _ = f64(x)\n    let y: f32 = x\n    print(y)\n}";
    let i32_conv_settles =
        "fn main() {\n    let x = 0.5\n    let _ = i32(x)\n    let y: f32 = x\n    print(y)\n}";
    let chain_n_then_float = "fn main() {\n    let n = 5\n    print(1 < n < 0.5)\n}";
    let chain_float_then_n = "fn main() {\n    let n = 5\n    print(1 < 0.5 < n)\n}";
    let deferred_any_to_float = "fn id<T>(x: T) -> T { x }\nfn main() {\n    let x = 0.5\n    let y = id(x)\n    print(y + 1.5)\n}";
    let deferred_any_to_f32 = "fn id<T>(x: T) -> T { x }\nfn main() {\n    let x = 0.5\n    let y = id(x)\n    let z: f32 = y\n    print(z)\n}";
    let eq_settles_with_f32 = "struct Box<T> {\n    v: T\n}\n\
        extend Box<f64>: Eq {\n    fn eq(self, other: Box<f64>) -> bool { self.v == other.v }\n}\n\
        extend Box<f32>: Eq {\n    fn eq(self, other: Box<f32>) -> bool { self.v == other.v }\n}\n\
        fn main() {\n    let a = Box(v: 0.5)\n    let b = Box(v: 1.5)\n    print(a == b)\n    let c: Box<f32> = a\n    print(c.v)\n}";
    let eq_stays_open_generic = "struct Box<T> {\n    v: T\n}\n\
        extend<T> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool { true }\n}\n\
        fn main() {\n    let a = Box(v: 0.5)\n    let b = Box(v: 1.5)\n    print(a == b)\n    let c: Box<f32> = a\n    print(c.v)\n}";
    let eq_only_f32 = "struct Box<T> {\n    v: T\n}\n\
        extend Box<f32>: Eq {\n    fn eq(self, other: Box<f32>) -> bool { self.v == other.v }\n}\n\
        fn main() {\n    let a = Box(v: 0.5)\n    let b = Box(v: 1.5)\n    print(a == b)\n    let c: Box<f32> = a\n    print(c.v)\n}";
    let rule_j_array_int_first = "fn main() {\n    let n = 5\n    print([n, 0.5])\n}";
    let rule_j_array_float_first = "fn main() {\n    let n = 5\n    print([0.5, n])\n}";
    let deferred_final_any_to_float = "interface Tag {\n    type Out\n    fn out(self) -> Self.Out\n}\n\
        struct Box<T> {\n    v: T\n}\n\
        extend Box<f64?>: Tag {\n    type Out = f64\n    fn out(self) -> f64 { self.v ?? 0.0 }\n}\n\
        fn take<T: Tag>(b: T, x: T.Out) -> T.Out { x }\n\
        fn main() {\n    let mut b = Box(v: None)\n    let r = take(b, 2.5)\n    b = Box(v: Some(0.5))\n    print(r)\n}";

    // WHEN checked
    // THEN receivers and conversions settle open float to `f64`, chains reject Rule-J mix,
    // and deferred `Any` resolving to open `Float` settles cleanly
    codes(receiver_settles, &[(Code::Mismatch, (4, 18))]);
    codes(
        f64_conv_settles,
        &[(Code::AlreadyConverted, (3, 17)), (Code::Mismatch, (4, 18))],
    );
    codes(i32_conv_settles, &[(Code::Mismatch, (4, 18))]);
    codes(chain_n_then_float, &[(Code::Mismatch, (3, 13))]);
    codes(chain_float_then_n, &[(Code::Mismatch, (3, 13))]);
    clean(deferred_any_to_float);
    clean(deferred_any_to_f32);
    codes(eq_settles_with_f32, &[(Code::Mismatch, (14, 23))]);
    clean(eq_stays_open_generic);
    codes(eq_only_f32, &[(Code::Mismatch, (11, 23))]);
    codes(rule_j_array_int_first, &[(Code::Mismatch, (3, 11))]);
    codes(rule_j_array_float_first, &[(Code::Mismatch, (3, 11))]);
    clean(deferred_final_any_to_float);
}

#[test]
fn generic_float_conformance_defaulting_should_match_and_reject_mismatched_types() {
    // GIVEN a generic conformance `extend<T> Pair<T, T>: Item`
    let decls = "interface Item {\n    type Out\n    fn out(self) -> Self.Out\n}\n\
        struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        extend<T> Pair<T, T>: Item {\n    type Out = T\n    fn out(self) -> T { self.a }\n}\n\
        fn get<P: Item>(p: P) -> P.Out { p.out() }\n";
    let two_open_floats = format!("{decls}fn main() {{\n    print(get(Pair(a: 0.5, b: 1.5)))\n}}");
    let open_and_f64 =
        format!("{decls}fn main() {{\n    print(get(Pair(a: 0.5, b: f64(1.5))))\n}}");
    let open_float_and_int =
        format!("{decls}fn main() {{\n    let n = 1\n    print(get(Pair(a: 0.5, b: n)))\n}}");
    let held_pair = "interface Tag {\n    type Out\n    fn out(self) -> Self.Out\n}\n\
        struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        extend<T> Pair<T, T>: Tag {\n    type Out = T\n    fn out(self) -> T { self.a }\n}\n\
        fn take<P: Tag>(p: P, x: P.Out) -> P.Out { x }\n\
        fn main() {\n    let a = 0.5\n    let b: f64 = 1.5\n    print(take(Pair(a: a, b: b), 2.5))\n}";

    // WHEN checked
    // THEN matching open floats and `f64` default via `Item`, while `Float` vs `Integer` fails
    clean(&two_open_floats);
    clean(&open_and_f64);
    codes(&open_float_and_int, &[(Code::NotConform, (16, 15))]);
    clean(held_pair);
}

#[test]
fn parenthesized_negated_int_and_open_float_conflict_root_should_check() {
    // GIVEN parenthesized negated integer literals under float targets and an unbound `Kind::Float`
    // sibling beside a conflicting `None` field
    let valid_neg =
        "fn main() {\n    let a: f32 = -(3)\n    let b: f64 = -(3)\n    print(\"{a} {b}\")\n}";
    let inexact_neg = "fn main() {\n    let a: f32 = -(16777217)\n    print(a)\n}";
    let conflict = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
        fn take_int(_x: i64?) {}\n\
        fn take_str(_x: string?) {}\n\
        fn main() {\n    let p = Pair(a: 0.5, b: None)\n    take_int(p.b)\n    take_str(p.b)\n    print(p)\n}";

    // WHEN checked
    // THEN valid negated literals pass, inexact `f32` reports E0104, and conflict reports E0032
    clean(valid_neg);
    codes(inexact_neg, &[(Code::NotExactlyF64, (2, 20))]);
    diagnostic(conflict, Code::Mismatch, (10, 14, "p.b"), &[(9, 14)]);
}

#[test]
fn e0100_mixed_int_float_and_single_rounded_f32_should_not_panic_or_double_round() {
    // GIVEN fallible constant conversions over mixed int/float and single-rounded `f32` operands
    let mixed_f64 = "const C = i64(1 + 1.0)\nfn main() {\n    print(C)\n}";
    let mixed_f32 = "const C = i64(1 + f32(1.0))\nfn main() {\n    print(C)\n}";
    let single_round = "const C = i64(1.0000000596046448 + f32(0.0))\nfn main() {\n    print(C)\n}";

    // WHEN checked
    // THEN each reports E0100 cleanly, and the non-whole `f32` expression emits no fix
    codes(mixed_f64, &[(Code::ConversionInConstant, (1, 11))]);
    codes(mixed_f32, &[(Code::ConversionInConstant, (1, 11))]);
    let d = diagnostic(
        single_round,
        Code::ConversionInConstant,
        (1, 11, "i64(1.0000000596046448 + f32(0.0))"),
        &[],
    );
    assert_eq!(fixes(single_round, &d), []);
}

#[test]
fn open_float_patterns_should_report_e0127_and_e0124() {
    // GIVEN open `Some(0.5)` and `0.5` scrutinees in `if let` and `match` patterns
    let if_let_lit =
        "fn main() {\n    let x = Some(0.5)\n    if let 1 = x {\n        print(1)\n    }\n}";
    let if_let_range =
        "fn main() {\n    let x = Some(0.5)\n    if let 0..10 = x {\n        print(1)\n    }\n}";
    let if_let_or =
        "fn main() {\n    let x = Some(0.5)\n    if let 1 | 2 = x {\n        print(1)\n    }\n}";
    let match_some_none = "fn main() {\n    let x = Some(0.5)\n    match x {\n        Some(None) => print(1)\n        _ => print(2)\n    }\n}";
    let match_open_float = "fn main() {\n    let x = 0.5\n    match x {\n        1 => print(1)\n        _ => print(2)\n    }\n}";
    let valid_bind = "fn main() {\n    let x = Some(0.5)\n    if let v = x {\n        let y: f32 = v\n        print(y)\n    }\n}";

    // WHEN checked
    // THEN non-name patterns report E0127, `match` reports only E0124, and binding stays open
    codes(if_let_lit, &[(Code::OnlyNamePosition, (3, 12))]);
    codes(if_let_range, &[(Code::OnlyNamePosition, (3, 12))]);
    codes(
        if_let_or,
        &[
            (Code::OnlyNamePosition, (3, 12)),
            (Code::OnlyNamePosition, (3, 16)),
        ],
    );
    codes(match_some_none, &[(Code::OnlyNamePosition, (4, 14))]);
    codes(match_open_float, &[(Code::CannotMatch, (3, 11))]);
    clean(valid_bind);
}
