use super::*;
use crate::diagnostic::Diagnostic;
use crate::mir::tests::assert_near_linear_at;

type DiagShape = (Code, (usize, usize), Vec<(usize, usize)>, usize);

/// Returns every diagnostic's code, primary `(line, col)`, secondary `(line, col)` list, and
/// autofix count.
fn shape(src: &str, ds: &[Diagnostic]) -> Vec<DiagShape> {
    ds.iter()
        .map(|d| {
            (
                d.code(),
                at(src, d.span()),
                d.secondary().iter().map(|(s, _)| at(src, *s)).collect(),
                d.fixes().len(),
            )
        })
        .collect()
}

/// Checks `src` with an empty prelude and asserts a single diagnostic with no autofix.
fn expect_one_code_no_fix(label: &str, src: &str, code: Code, pos: (usize, usize)) {
    let (program, ds) = checked(src);
    assert!(program.is_none(), "{label}: expected error {code:?}");
    let got = shape(src, &ds);
    assert_eq!(got.len(), 1, "{label}: {ds:?}");
    assert_eq!(got[0].0, code, "{label}: {ds:?}");
    assert_eq!(got[0].1, pos, "{label}: {ds:?}");
    assert_eq!(got[0].3, 0, "{label}: expected no autofix: {ds:?}");
}

#[test]
fn mixed_bitwise_operators_without_parentheses_should_report_e0192() {
    // GIVEN scalar integer bindings and an optional integer binding
    // WHEN `sisu check` reads mixed bitwise, arithmetic, shift, and `??` expressions
    // THEN each reports NeedsParentheses at the outer operator with expected secondary spans
    let prefix = "fn main() {\n    let a = 1\n    let b = 2\n    let c = 3\n    let d = 4\n    let o: i64? = None\n    let _x = ";
    let rows: &[(&str, usize, &[usize])] = &[
        ("a + b << 2", 20, &[16]),
        ("a - b >> 1", 20, &[16]),
        ("a & b * c", 16, &[20]),
        ("a / b | c", 20, &[16]),
        ("a ^ b % c", 16, &[20]),
        ("a & b | c", 20, &[16]),
        ("a | b ^ c", 20, &[16]),
        ("a << b << c", 21, &[16]),
        ("a << b >> c", 21, &[16]),
        ("o ?? a | b", 16, &[21]),
        ("a + b << c + d", 20, &[16, 25]),
        ("a & b + c & d", 16, &[20]),
    ];
    for &(expr, outer_col, inner_cols) in rows {
        let src = format!("{prefix}{expr}\n}}\n");
        let (program, ds) = crate::front_end::checked(&src);
        assert!(program.is_none(), "expr `{expr}` should fail");
        let got = shape(&src, &ds);
        let want_inner: Vec<(usize, usize)> = inner_cols.iter().map(|&c| (7, c)).collect();
        assert_eq!(
            got,
            vec![(Code::NeedsParentheses, (7, outer_col), want_inner, 0)],
            "expr `{expr}`: {ds:?}"
        );
    }
}

#[test]
fn bitwise_operator_between_two_comparisons_should_report_e0192() {
    // GIVEN integer bindings
    // WHEN `sisu check` reads bitwise operators flanked by comparisons or valid forms
    // THEN bracketed operators report one NeedsParentheses and valid forms check clean
    let prefix = "fn main() {\n    let a = 1\n    let b = 2\n    let c = 3\n    let i = 3\n    let j = 5\n    let n = 4\n    let _x = ";
    let bad: &[(&str, usize, &[usize])] = &[
        ("a > 0 & b > 0", 20, &[16, 24]),
        ("a <= 1 | b >= 0", 21, &[16, 25]),
        ("a == 1 | b != 2", 21, &[16, 25]),
        ("a == 1 & b < 2", 21, &[16, 25]),
        ("a < 1 & b == 2", 20, &[16, 24]),
        ("a > 0 & b < 5", 20, &[16, 24]),
        ("a > 0 ^ b > 0", 20, &[16, 24]),
        ("a < 1 << n < 9", 20, &[16, 25]),
        ("i + 1 < n & j - 1 > 0", 24, &[20, 32]),
        ("a > 0 & b & c > 0", 24, &[16, 28]),
    ];
    for &(expr, outer_col, cmp_cols) in bad {
        let src = format!("{prefix}{expr}\n}}\n");
        let (program, ds) = crate::front_end::checked(&src);
        assert!(program.is_none(), "expr `{expr}` should fail");
        let got = shape(&src, &ds);
        let want_cmp: Vec<(usize, usize)> = cmp_cols.iter().map(|&c| (8, c)).collect();
        assert_eq!(
            got,
            vec![(Code::NeedsParentheses, (8, outer_col), want_cmp, 0)],
            "expr `{expr}`: {ds:?}"
        );
    }
    let valid = ["0 <= i < 1 << n", "a > (0 & b) > 0"];
    for expr in valid {
        let src = format!("{prefix}{expr}\n}}\n");
        let (_, ds) = crate::front_end::checked(&src);
        assert!(errors(&src, &ds).is_empty(), "expr `{expr}`: {ds:?}");
    }
}

#[test]
fn parenthesized_bitwise_and_comparison_boundaries_should_check() {
    // GIVEN integer and bool bindings
    // WHEN expressions wrap mixed subexpressions or comparison operands in parentheses
    // THEN valid boundaries check clean and unparenthesized mixes inside parens still report E0192
    let prefix =
        "fn main() {\n    let a = 1\n    let b = 2\n    let c = 3\n    let t = true\n    let _x = ";
    let valid = [
        "(a + b) << 2",
        "t == (1 & b) < 2",
        "a < (1 & b) == t",
        "(a < 1 & b) == t",
        "t == (1 & b < 2)",
    ];
    for expr in valid {
        let src = format!("{prefix}{expr}\n}}\n");
        let (_, ds) = crate::front_end::checked(&src);
        assert!(errors(&src, &ds).is_empty(), "expr `{expr}`: {ds:?}");
    }
    let bad: &[(&str, usize, &[usize])] = &[
        ("(a + b << 2) & c", 21, &[17]),
        ("(a) + (b) << 2", 24, &[18]),
    ];
    for &(expr, outer_col, inner_cols) in bad {
        let src = format!("{prefix}{expr}\n}}\n");
        let (program, ds) = crate::front_end::checked(&src);
        assert!(program.is_none(), "expr `{expr}` should fail");
        let got = shape(&src, &ds);
        let want_inner: Vec<(usize, usize)> = inner_cols.iter().map(|&c| (6, c)).collect();
        assert_eq!(
            got,
            vec![(Code::NeedsParentheses, (6, outer_col), want_inner, 0)],
            "expr `{expr}`: {ds:?}"
        );
    }
}

#[test]
fn nested_generic_types_and_comparisons_before_shr_should_check() {
    // GIVEN a generic struct Box, interface I, and helper make
    // WHEN `sisu check` checks nested `>>`, `>>=`, trailing commas, comparisons, and errors
    // THEN valid programs check clean and invalid closing angles report E0011 or E0004
    let header = "struct Box<T> {\n    v: T\n}\ninterface I<T> {\n    fn id(self, x: T) -> T\n}\ninterface J {\n    fn ok(self) -> bool\n}\nfn make<T>() -> T? { None }\n";
    let valid = [
        "fn main() {\n    let _b: Box<Box<i64>> = Box(v: Box(v: 1))\n}\n",
        "fn main() {\n    let _b: Box<Box<i64>>= Box(v: Box(v: 1))\n}\n",
        "fn main() {\n    let _b: Box<Box<i64,>> = Box(v: Box(v: 1))\n}\n",
        "fn main() {\n    let _b = make<Box<i64,>>()\n}\n",
        "fn main() {\n    let _b: Box<Box<Box<i64>>> = Box(v: Box(v: Box(v: 1)))\n}\n",
        "fn main() {\n    let _b = make<Box<i64>>()\n}\n",
        "fn main() {\n    let a = 1\n    let b = 8\n    let c = 1\n    let _r = a < b >> (c)\n}\n",
        "fn main() {\n    let a = 1\n    let b = 8\n    let c = 8\n    let d = 1\n    let _r = a < b && c >> (d) > 0\n}\n",
        "fn main() {\n    let a = 8\n    let b = 2\n    let _r1 = a > b\n    let _r2 = a >> 1 > b\n}\n",
        "fn main() {\n    let _x = 8 >>\n        1\n}\n",
        "struct Pair {\n    b: Box<Box<i64>>\n    c: i64\n}\nfn main() {\n    let _p = Pair(b: Box(v: Box(v: 1)), c: 2)\n}\n",
        "fn f<T: I<i64>>(x: T) -> T { x }\nfn main() {}\n",
        "fn g<T: I<Box<i64>>\n    & J>(x: T) -> T { x }\nfn main() {}\n",
        "struct Pair {\n    b: Box<Box<i64>>; c: i64\n}\nfn main() {\n    let _p = Pair(b: Box(v: Box(v: 1)), c: 2)\n}\n",
    ];
    for body in valid {
        let src = format!("{header}{body}");
        let (_, ds) = checked(&src);
        assert!(ds.is_empty(), "body `{body}`: {ds:?}");
    }
    let bad = [
        ("fn f<T>>(x: T) { }\nfn main() {}\n", Code::Expected),
        ("extend<T>> Box<T> { }\nfn main() {}\n", Code::Expected),
        (
            "fn make2() -> Box<Box<i64>>\n{\n    Box(v: Box(v: 1))\n}\nfn main() {}\n",
            Code::BraceOnNewLine,
        ),
    ];
    for (body, want) in bad {
        let src = format!("{header}{body}");
        let parsed =
            crate::parser::parse(crate::lexer::lex(&src).expect("source should lex"), false);
        assert!(
            parsed.diagnostics.iter().any(|d| d.code() == want),
            "body `{body}`: {:?}",
            parsed.diagnostics
        );
    }
}

#[test]
fn wrong_bitwise_operand_types_should_report_expected_codes() {
    // GIVEN bindings of every integer width, bool, float, char, string, optional, any, struct, enum
    // WHEN `sisu check` reads invalid bitwise operands and syntax forms
    // THEN each reports the exact diagnostic code, primary span, and zero autofixes
    with_prelude();
    let header = "struct S { v: i64 }\nenum E { A }\nfn g<T>(x: T) { let _ = x & x }\nfn main() {\n    let n: i64 = 5\n    let b: u8 = 1\n    let u: u64 = 1\n    let mut ok = true\n    let mut o: i64? = 1\n    let mut c = 'a'\n    let d: any Display = n\n    ";
    let rows: &[(&str, Code, (usize, usize))] = &[
        ("let _ = true & false", Code::NoOperator, (12, 13)),
        ("let _ = true | false", Code::NoOperator, (12, 13)),
        ("let _ = true ^ false", Code::NoOperator, (12, 13)),
        ("ok &= true", Code::NoOperator, (12, 5)),
        ("let _ = ~true", Code::NoOperator, (12, 14)),
        ("let _ = n & ~true", Code::NoOperator, (12, 18)),
        ("if ok & n > 0 { }", Code::NoOperator, (12, 8)),
        ("if n > 0 & ok { }", Code::NoOperator, (12, 16)),
        ("let _m = !n", Code::Mismatch, (12, 15)),
        ("let _m = !(n + 1)", Code::Mismatch, (12, 15)),
        ("if !n { }", Code::Mismatch, (12, 9)),
        ("let _m: u8 = !n", Code::Mismatch, (12, 19)),
        ("let _ = 1.5 | 2.0", Code::NoOperator, (12, 13)),
        ("let _ = 1 & 0.5", Code::NoOperator, (12, 17)),
        ("let k = 1\n    let _ = k & 0.5", Code::NoOperator, (13, 17)),
        ("let _ = 'a' & 'b'", Code::NoOperator, (12, 13)),
        ("let _ = \"a\" | \"b\"", Code::NoOperator, (12, 13)),
        ("let _ = n & o", Code::NoOperator, (12, 17)),
        ("let _ = n & d", Code::NoOperator, (12, 17)),
        ("let _ = [1] & [2]", Code::NoOperator, (12, 13)),
        ("let _ = S(v: 1) & S(v: 2)", Code::NoOperator, (12, 13)),
        ("let _ = E.A | E.A", Code::NoOperator, (12, 13)),
        ("let _ = ~1.5", Code::NoOperator, (12, 14)),
        ("let _ = 1.5 << 2", Code::NoOperator, (12, 13)),
        ("let _ = true << 1", Code::NoOperator, (12, 13)),
        ("o |= 1", Code::NoOperator, (12, 5)),
        ("c |= 'b'", Code::NoOperator, (12, 5)),
        ("let _ = n & b", Code::Mismatch, (12, 15)),
        ("let _r: i64 = b & n", Code::Mismatch, (12, 19)),
        ("let _ = n & u", Code::Mismatch, (12, 15)),
        ("let _ = n << b", Code::Mismatch, (12, 18)),
        ("let _ = n << u", Code::Mismatch, (12, 18)),
        ("let _ = n.shift_right_zero(b)", Code::Mismatch, (12, 32)),
        ("let _ = n.rotate_left(b)", Code::Mismatch, (12, 27)),
        ("let _x: i8 = ~0x80", Code::IntegerDoesNotFit, (12, 19)),
        (
            "let _ = b.wrapping_add(300)",
            Code::IntegerDoesNotFit,
            (12, 28),
        ),
        ("let _ = u.shift_right_zero(1)", Code::NoMember, (12, 15)),
        (
            "let _ = u8.shift_right_zero(b, 1)",
            Code::TypeAsValue,
            (12, 13),
        ),
        ("let _ = i64.count_ones(n)", Code::MathIdiom, (12, 13)),
        (
            "let _ = math.count_ones(n)",
            Code::BindingNotFound,
            (12, 13),
        ),
        ("let _ = print(\"a\") & 1", Code::NoValue, (12, 13)),
        ("let _ = 1 & panic(\"a\")", Code::NoValue, (12, 17)),
    ];
    for &(stmt, code, pos) in rows {
        let src = format!("{header}{stmt}\n}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "stmt `{stmt}` should fail");
        let got = shape(&src, &ds);
        // `fn g<T>` contributes one ParamLacks error at line 3.
        assert!(
            got.iter()
                .any(|&(c, p, _, fixes)| c == code && p == pos && fixes == 0),
            "stmt `{stmt}`: expected {code:?} at {pos:?} with no autofix, got {got:?}"
        );
    }
    let param_src = "fn g<T>(x: T) { let _ = x & x }\nfn main() {}\n";
    expect_one_code_no_fix("param", param_src, Code::ParamLacks, (1, 25));

    let prefix_amp = "fn main() {\n    let n = 1\n    let _p = &n\n}\n";
    let parsed = crate::parser::parse(
        crate::lexer::lex(prefix_amp).expect("source should lex"),
        false,
    );
    assert!(
        parsed
            .diagnostics
            .iter()
            .any(|d| d.code() == Code::Expected && d.fixes().is_empty()),
        "{:?}",
        parsed.diagnostics
    );
    let prefix_pipe = "fn main() {\n    | 1\n}\n";
    let parsed = crate::parser::parse(
        crate::lexer::lex(prefix_pipe).expect("source should lex"),
        false,
    );
    assert!(
        parsed
            .diagnostics
            .iter()
            .any(|d| d.code() == Code::Expected && d.fixes().is_empty()),
        "{:?}",
        parsed.diagnostics
    );
}

#[test]
fn known_shift_amounts_out_of_range_should_report_e0193() {
    // GIVEN known shift amounts across widths, constants, conversions, and chars
    // WHEN `sisu check` checks each shift
    // THEN out-of-range known amounts report E0193 and overflowed amounts do not double-report
    let rows: &[(&str, Code, (usize, usize))] = &[
        (
            "fn main() {\n    let x = 1\n    let _ = x << 64\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = x >> -1\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let b: u8 = 1\n    let _ = b << 8\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let x: i16 = 1\n    let _ = x << 16\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let x: u32 = 1\n    let _ = x >> 32\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let x: u64 = 1\n    let _ = x << 64\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "fn main() {\n    let mut x = 1\n    x <<= 64\n}\n",
            Code::ShiftOutOfRange,
            (3, 11),
        ),
        (
            "fn main() {\n    let mut b: u8 = 1\n    b >>= 8\n}\n",
            Code::ShiftOutOfRange,
            (3, 11),
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = x.shift_right_zero(64)\n}\n",
            Code::ShiftOutOfRange,
            (3, 32),
        ),
        (
            "const LIMIT = 70\nfn main() {\n    let _ = 1 << LIMIT\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "const W = 63\nfn main() {\n    let _ = 1 << (W + 1)\n}\n",
            Code::ShiftOutOfRange,
            (3, 18),
        ),
        (
            "const M = 1 << 64\nfn main() { let _ = M }\n",
            Code::ShiftOutOfRange,
            (1, 16),
        ),
        (
            "const M = 1 << (9223372036854775807 + 1)\nfn main() { let _ = M }\n",
            Code::ConstantPanics,
            (1, 16),
        ),
        (
            "const W = 5\nfn main() {\n    let _ = u8(1) << ((1 + 2) + W)\n}\n",
            Code::ShiftOutOfRange,
            (3, 22),
        ),
        (
            "fn main() {\n    let _ = u8(1) << i64((1 + 2) + u8(5))\n}\n",
            Code::ShiftOutOfRange,
            (2, 22),
        ),
        (
            "fn main() {\n    let _ = u8(1) << i64(u8(3) + u8(5))\n}\n",
            Code::ShiftOutOfRange,
            (2, 22),
        ),
        (
            "fn main() {\n    let _ = u8(1) << i64(wrapping: u64(8))\n}\n",
            Code::ShiftOutOfRange,
            (2, 22),
        ),
        (
            "fn main() {\n    let _ = u8(1) << i64('a')\n}\n",
            Code::ShiftOutOfRange,
            (2, 22),
        ),
    ];
    for &(src, code, pos) in rows {
        expect_one_code_no_fix(src, src, code, pos);
    }
    let runtime_overflow = "fn main() {\n    let _ = u8(1) << i64((200 + 100) - u8(250))\n}\n";
    let (_, ds) = checked(runtime_overflow);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn bit_method_in_const_should_report_e0086() {
    // GIVEN a const initializer calling a bit method
    // WHEN `sisu check` runs
    // THEN it reports ConstantNotKnown (E0086)
    let src = "const C = 1.count_ones()\nfn main() { let _ = C }\n";
    expect_one_code_no_fix("const method", src, Code::ConstantNotKnown, (1, 11));
}

#[test]
fn bitwise_inference_errors_should_report_expected_codes() {
    // GIVEN open integer bitwise expressions constrained to bad types or out-of-range shifts
    // WHEN `sisu check` runs
    // THEN each reports the expected code after inference settles
    let rows: &[(&str, Code, (usize, usize))] = &[
        (
            "fn main() {\n    let x = 1 & 2\n    let _y: f64 = x\n}\n",
            Code::Mismatch,
            (3, 19),
        ),
        (
            "fn main() {\n    let x = 1 << 10\n    let _b: u8 = x\n}\n",
            Code::ShiftOutOfRange,
            (2, 18),
        ),
        (
            "fn main() {\n    let mut x = 1\n    x <<= 10\n    let _b: u8 = x\n}\n",
            Code::ShiftOutOfRange,
            (3, 11),
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = x.wrapping_add(2)\n    let _b: u8 = x\n}\n",
            Code::Mismatch,
            (4, 18),
        ),
    ];
    for &(src, code, pos) in rows {
        expect_one_code_no_fix(src, src, code, pos);
    }
}

#[test]
fn nested_shift_amounts_should_fold_linearly() {
    // GIVEN deeply nested shift amounts with constant (hit) and local (miss) leaves
    // WHEN `sisu check` checks depths 4, 8, 12, 32, and 64
    // THEN SHIFT_FOLD_STEPS grows linearly with zero diagnostics
    let nested = |n: usize, leaf: &str| {
        let mut expr = leaf.to_string();
        for _ in 0..n {
            expr = format!("(0 << {expr})");
        }
        format!("fn main() {{\n    let n = 0\n    let _ = 1 << {expr}\n    let _ = n\n}}\n")
    };
    let measure = |leaf: &'static str| {
        move |n: usize| {
            let src = nested(n, leaf);
            SHIFT_FOLD_STEPS.set(0);
            let (program, ds) = checked(&src);
            assert!(ds.is_empty(), "n={n}, leaf={leaf}: {ds:?}");
            assert!(program.is_some(), "n={n}, leaf={leaf} should check");
            SHIFT_FOLD_STEPS.get()
        }
    };
    assert_near_linear_at(4, measure("0"));
    assert_near_linear_at(4, measure("n"));
}

#[test]
fn open_any_and_assoc_bitwise_operands_should_settle_or_report_e0050() {
    // GIVEN generic functions returning open Any and associated types
    // WHEN bitwise operators use them with or without a settling use
    // THEN settled uses check clean and unsettled uses report E0050
    let ok = [
        "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let _ = ~mk()\n}\n",
        "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let _ = mk() << 1\n}\n",
        "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let x = mk()\n    let _ = x & 1\n    let _b: u8 = x\n}\n",
        "interface Boxed {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct Wrap<T> {\n    v: T\n}\nextend<T> Wrap<T>: Boxed {\n    type Item = T\n    fn item(self) -> T { self.v }\n}\nfn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let b = Wrap(v: mk())\n    let _ = b.item() & 1\n    let _u: u8 = b.v\n}\n",
        "interface Boxed {\n    type Item\n    fn item(self) -> Self.Item\n}\nstruct Wrap<T> {\n    v: T\n}\nextend<T> Wrap<T>: Boxed {\n    type Item = T\n    fn item(self) -> T { self.v }\n}\nfn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let b = Wrap(v: mk())\n    let _ = b.item() << 1\n    let _u: u8 = b.v\n}\n",
    ];
    with_prelude();
    for src in ok {
        let (_, ds) = checked(src);
        assert!(ds.is_empty(), "src `{src}`: {ds:?}");
    }
    let unsettled =
        "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let x = mk()\n    let _ = ~x\n}\n";
    expect_one_code_no_fix("unsettled ~x", unsettled, Code::CannotInfer, (3, 13));
}
