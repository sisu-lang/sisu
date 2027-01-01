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
fn mixed_bitwise_operators_without_parentheses_should_report_e0195() {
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
fn bitwise_operator_between_two_comparisons_should_report_e0195() {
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
    // THEN valid boundaries check clean and unparenthesized mixes inside parens still report E0195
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
#[expect(
    clippy::too_many_lines,
    reason = "table-driven check of every invalid bitwise operand row in one test"
)]
fn wrong_bitwise_operand_types_should_report_expected_codes() {
    // GIVEN bindings of every integer width, bool, float, char, string, optional, any, struct, enum
    // WHEN `sisu check` reads invalid bitwise operands and syntax forms
    // THEN each reports the exact diagnostic code, primary span, and zero autofixes
    with_prelude();
    let header = "struct S { v: i64 }\nenum E { A }\nfn main() {\n    let n: i64 = 5\n    let b: u8 = 1\n    let u: u64 = 1\n    let mut ok = true\n    let mut o: i64? = 1\n    let mut c = 'a'\n    let d: any Display = n\n    ";
    let rows: &[(&str, Code, (usize, usize))] = &[
        ("let _ = true & false", Code::NoOperator, (11, 13)),
        ("let _ = true | false", Code::NoOperator, (11, 13)),
        ("let _ = true ^ false", Code::NoOperator, (11, 13)),
        ("ok &= true", Code::NoOperator, (11, 5)),
        ("let _ = ~true", Code::NoOperator, (11, 14)),
        ("let _ = n & ~true", Code::NoOperator, (11, 18)),
        ("if ok & n > 0 { }", Code::NoOperator, (11, 8)),
        ("if n > 0 & ok { }", Code::NoOperator, (11, 16)),
        ("let _m = !n", Code::Mismatch, (11, 15)),
        ("let _m = !(n + 1)", Code::Mismatch, (11, 15)),
        ("if !n { }", Code::Mismatch, (11, 9)),
        ("let _m: u8 = !n", Code::Mismatch, (11, 19)),
        ("let _ = 1.5 | 2.0", Code::NoOperator, (11, 13)),
        ("let _ = 1 & 0.5", Code::NoOperator, (11, 17)),
        ("let k = 1\n    let _ = k & 0.5", Code::NoOperator, (12, 17)),
        ("let _ = 'a' & 'b'", Code::NoOperator, (11, 13)),
        ("let _ = \"a\" | \"b\"", Code::NoOperator, (11, 13)),
        ("let _ = n & o", Code::NoOperator, (11, 17)),
        ("let _ = n & d", Code::NoOperator, (11, 17)),
        ("let _ = [1] & [2]", Code::NoOperator, (11, 13)),
        ("let _ = S(v: 1) & S(v: 2)", Code::NoOperator, (11, 13)),
        ("let _ = E.A | E.A", Code::NoOperator, (11, 13)),
        ("let _ = ~1.5", Code::NoOperator, (11, 14)),
        ("let _ = 1.5 << 2", Code::NoOperator, (11, 13)),
        ("let _ = true << 1", Code::NoOperator, (11, 13)),
        ("o |= 1", Code::NoOperator, (11, 5)),
        ("c |= 'b'", Code::NoOperator, (11, 5)),
        ("let _ = n & b", Code::Mismatch, (11, 15)),
        ("let _r: i64 = b & n", Code::Mismatch, (11, 19)),
        ("let _ = n & u", Code::Mismatch, (11, 15)),
        ("let _ = n << b", Code::Mismatch, (11, 18)),
        ("let _ = n << u", Code::Mismatch, (11, 18)),
        ("let _ = n.shift_right_zero(b)", Code::Mismatch, (11, 32)),
        ("let _ = n.rotate_left(b)", Code::Mismatch, (11, 27)),
        ("let _x: i8 = ~0x80", Code::IntegerDoesNotFit, (11, 19)),
        (
            "let _ = b.wrapping_add(300)",
            Code::IntegerDoesNotFit,
            (11, 28),
        ),
        ("let _ = u.shift_right_zero(1)", Code::NoMember, (11, 15)),
        (
            "let _ = u8.shift_right_zero(b, 1)",
            Code::NoMember,
            (11, 16),
        ),
        ("let _ = i64.count_ones(n)", Code::MathIdiom, (11, 13)),
        (
            "let _ = math.count_ones(n)",
            Code::BindingNotFound,
            (11, 13),
        ),
        ("let _ = print(\"a\") & 1", Code::NoValue, (11, 13)),
        ("let _ = 1 & panic(\"a\")", Code::NoValue, (11, 17)),
    ];
    for &(stmt, code, pos) in rows {
        let src = format!("{header}{stmt}\n}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "stmt `{stmt}` should fail");
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .cloned()
            .collect();
        let got = shape(&src, &errs);
        assert_eq!(got.len(), 1, "stmt `{stmt}`: expected 1 error, got {got:?}");
        assert_eq!(got[0].0, code, "stmt `{stmt}`: {errs:?}");
        assert_eq!(got[0].1, pos, "stmt `{stmt}`: {errs:?}");
        assert_eq!(got[0].3, 0, "stmt `{stmt}`: expected no autofix: {errs:?}");
    }
    let param_cases = [
        ("fn g<T>(x: T) { let _ = x & x }\nfn main() {}\n", (1, 25)),
        ("fn g<T>(x: T) { let _ = 1 << x }\nfn main() {}\n", (1, 30)),
        (
            "fn g<T>(x: T) { let mut n = 1\n    n <<= x }\nfn main() {}\n",
            (2, 11),
        ),
        (
            "fn g<T>(x: T) { let mut n = 1\n    n &= x }\nfn main() {}\n",
            (2, 10),
        ),
    ];
    for (param_src, pos) in param_cases {
        expect_one_code_no_fix(param_src, param_src, Code::ParamLacks, pos);
    }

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
fn known_shift_amounts_out_of_range_should_report_e0196() {
    // GIVEN known shift amounts across widths, constants, conversions, and chars
    // WHEN `sisu check` checks each shift
    // THEN out-of-range known amounts report E0196 and overflowed amounts do not double-report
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
        "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let z = mk() & mk()\n    let _b: u8 = z\n}\n",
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

#[test]
fn member_join_operands_in_bit_not_and_shift_should_join_or_report() {
    // GIVEN conditional and match operands in `~` and `<<`
    // WHEN branches disagree or settle to `u8`
    // THEN disagreeing branches report JoinMismatch at the branch head and valid joins check clean
    let bad = [
        "fn main() {\n    let _ = ~(if false { 1 } else { \"a\" })\n}\n",
        "fn main() {\n    let _ = (if false { 1 } else { \"a\" }) << 1\n}\n",
    ];
    for src in bad {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "{src}");
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "{src}: {ds:?}"
        );
    }
    let ok = [
        "fn main() {\n    let b: u8 = 2\n    let _ = ~(if false { 1 } else { b })\n}\n",
        "fn main() {\n    let b: u8 = 2\n    let _ = (if false { 1 } else { b }) << 1\n}\n",
        "fn main() {\n    let b: u8 = 2\n    let _ = ~(match true { true => 1; false => b })\n}\n",
        "fn main() {\n    let b: u8 = 2\n    let _ = (match true { true => 1; false => b }) << 1\n}\n",
    ];
    for src in ok {
        let (program, ds) = checked(src);
        assert!(program.is_some(), "{src}: {ds:?}");
        assert!(errors(src, &ds).is_empty(), "{src}: {ds:?}");
    }
}

#[test]
fn composite_open_shift_operands_should_report_e0159_without_crashing() {
    // GIVEN composite non-integer locals holding open inference variables
    // WHEN shifted with `<<` or `<<=` and later settled
    // THEN each reports NoOperator (E0159) directly without crashing
    with_prelude();
    let header = "struct Box<T> { v: T }\nfn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    ";
    let cases = [
        "let x = Some(mk())\n    let y = x << 1\n    let _z: i64? = x\n    let _w: i64? = y",
        "let x = [mk()]\n    let y = x << 1\n    let _z: [i64] = x\n    let _w: [i64] = y",
        "let x = Box(v: mk())\n    let y = x << 1\n    let _z: Box<i64> = x\n    let _w: Box<i64> = y",
        "let mut x = Some(mk())\n    x <<= 1\n    let _z: i64? = x",
        "let mut x = [mk()]\n    x <<= 1\n    let _z: [i64] = x",
        "let mut x = Box(v: mk())\n    x <<= 1\n    let _z: Box<i64> = x",
    ];
    for stmt in cases {
        let src = format!("{header}{stmt}\n}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "{stmt}");
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "{stmt}: {errs:?}");
        assert_eq!(errs[0].code(), Code::NoOperator, "{stmt}: {errs:?}");
    }
}

#[test]
fn parenthesized_roots_should_report_one_e0195_and_catch_rhs_compare_bracket() {
    // GIVEN parenthesized mixed expressions and `t == 1 < 2 & b == 3`
    // WHEN parsed and checked
    // THEN each reports exactly one E0195 and never falls through to E0024
    let prefix =
        "fn main() {\n    let a = 1\n    let b = 2\n    let c = 3\n    let t = true\n    let _x = ";
    let cases = [
        "(a + b << 2)",
        "((a + b << 2))",
        "(a < b + c << 2)",
        "t == 1 < 2 & b == 3",
    ];
    for expr in cases {
        let src = format!("{prefix}{expr}\n}}\n");
        let (program, ds) = crate::front_end::checked(&src);
        assert!(program.is_none(), "{expr}");
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "{expr}: {errs:?}");
        assert_eq!(errs[0].code(), Code::NeedsParentheses, "{expr}: {errs:?}");
    }
}

#[test]
fn deferred_bitwise_and_shift_errors_should_report_expected_codes() {
    // GIVEN open inference locals used with bitwise, compound, and shift operators
    with_prelude();
    let mk = "fn mk<T>() -> T { panic(\"x\") }\n";
    let cases = [
        (
            "let x = mk()\n    let _ = ~x\n    let _b: bool = x",
            Code::NoOperator,
        ),
        (
            "let x = mk()\n    let _ = ~x\n    let _f: f64 = x",
            Code::NoOperator,
        ),
        (
            "let mut x = mk()\n    let y = mk()\n    x |= y\n    let _b: bool = x\n    let _c: bool = y",
            Code::NoOperator,
        ),
        (
            "let mut x = mk()\n    let y = mk()\n    x ^= y\n    let _b: bool = x\n    let _c: bool = y",
            Code::NoOperator,
        ),
        (
            "let mut x = mk()\n    x <<= 1\n    let _b: bool = x",
            Code::NoOperator,
        ),
        (
            "let x = mk()\n    let y = mk()\n    let _ = x | y\n    let _b: bool = x\n    let _c: bool = y",
            Code::NoOperator,
        ),
    ];
    // WHEN later annotations settle each local to a non-integer type
    // THEN each reports NoOperator (E0159)
    for (body, code) in cases {
        let src = format!("{mk}fn main() {{\n    {body}\n}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "{body}");
        assert!(ds.iter().any(|d| d.code() == code), "{body}: {ds:?}");
    }

    // GIVEN an open local with a conflicting annotation after `~` or `|=`
    let conflict_cases = [
        "let x = mk()\n    let _ = ~x\n    let _a: u8 = x\n    let _b: bool = x",
        "let mut x = mk()\n    let y = mk()\n    x |= y\n    let _a: u8 = x\n    let _b: bool = x\n    let _c: bool = y",
    ];
    // WHEN `finish_deferred_ops` runs
    // THEN it skips the deferred error because the conflict is already reported
    for body in conflict_cases {
        let src = format!("{mk}fn main() {{\n    {body}\n}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_none(), "{body}");
        assert!(
            ds.iter().all(|d| d.code() != Code::NoOperator),
            "{body}: {ds:?}"
        );
    }
}

#[test]
fn bitwise_error_recovery_and_param_paths_should_report_expected_codes() {
    // GIVEN generic parameters and invalid closed compound or bitwise forms
    with_prelude();
    let param_cases = [
        ("fn g<T>(x: T) { let _ = ~x }\nfn main() {}\n", (1, 26)),
        ("fn g<T>(mut x: T) { x &= x }\nfn main() {}\n", (1, 21)),
        (
            "fn g<T>(x: T) { let mut b = true\n    b &= x }\nfn main() {}\n",
            (2, 10),
        ),
        (
            "fn g<T>(x: T) { let mut n: i64 = 1\n    n &= x }\nfn main() {}\n",
            (2, 10),
        ),
        ("fn g<T>(x: T) { let _ = x << 1 }\nfn main() {}\n", (1, 25)),
    ];
    // WHEN checked
    // THEN each reports ParamLacks at the parameter operand
    for (src, pos) in param_cases {
        expect_one_code_no_fix(src, src, Code::ParamLacks, pos);
    }

    // GIVEN closed bool compound ops, multiline place, int-expected `~true`, and open/non-int mixes
    let error_cases = [
        (
            "fn main() {\n    let mut b = true\n    b |= true\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let mut b = true\n    b ^= true\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let mut bs: [bool] = [true]\n    bs[{\n        let i = 0\n        i\n    }] |= true\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let _x: i64 = ~true\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = x & \"a\"\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let x = 1\n    let _ = \"a\" & x\n}\n",
            Code::NoOperator,
        ),
        (
            "fn main() {\n    let mut b = true\n    b &= (1 + \"a\")\n}\n",
            Code::Mismatch,
        ),
        (
            "fn main() {\n    let _ = (1 + \"a\") << 1\n}\n",
            Code::Mismatch,
        ),
        (
            "fn main() {\n    let _ = true << (1 + \"a\")\n}\n",
            Code::Mismatch,
        ),
        (
            "fn main() {\n    let _ = 1 + (\"a\" << 1)\n}\n",
            Code::NoOperator,
        ),
    ];
    // WHEN checked
    // THEN each fails with its expected error code
    for (src, code) in error_cases {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "{src}");
        assert!(ds.iter().any(|d| d.code() == code), "{src}: {ds:?}");
    }
}

#[test]
fn multiline_logical_not_on_integer_should_report_e0032() {
    // GIVEN multiline integer expressions under unary `!` in bool and value positions
    let cases = [
        "fn main() {\n    let n = 1\n    if !{\n        n\n    } {\n    }\n}\n",
        "fn main() {\n    let n = 1\n    let _ = !{\n        n\n    }\n}\n",
    ];
    // WHEN checked
    // THEN each reports Mismatch (E0032) without autofix
    for src in cases {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "{src}");
        assert!(
            ds.iter()
                .any(|d| d.code() == Code::Mismatch && d.fixes().is_empty()),
            "{src}: {ds:?}"
        );
    }
}

#[test]
fn shift_right_zero_wrong_arity_and_type_call_should_report_expected_codes() {
    // GIVEN invalid `shift_right_zero` calls and unknown type-method calls
    let cases = [
        (
            "fn main() {\n    let n = 1\n    let _ = n.shift_right_zero()\n}\n",
            Code::ArgumentCount,
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = n.shift_right_zero(1, 2)\n}\n",
            Code::ArgumentCount,
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = i64.shift_right_zero(n, 1)\n}\n",
            Code::MathIdiom,
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = i64.missing_method(n)\n}\n",
            Code::NoMember,
        ),
    ];
    // WHEN checked
    // THEN each reports its expected error code
    for (src, code) in cases {
        let (program, ds) = checked(src);
        assert!(program.is_none(), "{src}");
        assert!(ds.iter().any(|d| d.code() == code), "{src}: {ds:?}");
    }
}

#[test]
fn known_int_log_should_clear_on_table_state_restore() {
    use super::joins::with_checker;
    use crate::number::IntType;

    // GIVEN a Checker with a memoized known_int span recorded after a save
    with_checker("fn main() {}\n", |c| {
        let mark = c.table_state.take_for_speculation();
        let span = Span::new(10, 11);
        let expr = tir::Expr::new(tir::ExprKind::Int(3), IntType::I64.ty(), span);
        assert_eq!(c.known_int(&expr), Some((3, IntType::I64)));
        assert!(c.table_state.known_ints.contains_key(&span));

        // WHEN restore rolls back to the mark
        c.table_state.restore(mark);

        // THEN the memoized entry is removed
        assert!(!c.table_state.known_ints.contains_key(&span));
    });
}

#[test]
fn bitwise_operators_should_propagate_context_and_sibling_pick_types() {
    // GIVEN two interfaces A and B with the same method name `m` returning `i64` and `u8`
    // WHEN `x.m()` appears inside bitwise, shift, or `~` expressions with context or sibling types
    // THEN every expression picks the expected method answer with zero errors
    with_prelude();
    let header = "interface A {\n    fn m(self) -> i64\n}\ninterface B {\n    fn m(self) -> u8\n}\nfn take(v: u8) { let _ = v }\nfn f<T: A & B>(x: T) {\n    let b: u8 = 1\n    ";
    let cases = [
        "let _c: u8 = x.m() | 4",
        "let _ = x.m() & b",
        "let _ = b & x.m()",
        "take(x.m() << 1)",
        "let _ = [x.m() & 1, b]",
        "let _ = b == x.m() & 1",
        "let _ = (x.m() | 4) + 1",
        "let _ = [~x.m(), b]",
        "let _c: u8 = (x.m() + 4) | 1",
        "let mut k = 1\n    k &= x.m()",
    ];
    for stmt in cases {
        let src = format!("{header}{stmt}\n}}\nfn main() {{}}\n");
        let (program, ds) = checked(&src);
        assert!(program.is_some(), "stmt `{stmt}`: {ds:?}");
        assert!(errors(&src, &ds).is_empty(), "stmt `{stmt}`: {ds:?}");
    }
}

#[test]
fn bitwise_after_type_conflict_should_report_only_e0032() {
    // GIVEN an array with a type conflict between `i64` and `string`
    // WHEN an element is used with `&`
    // THEN only Mismatch (E0032) is reported with zero NoOperator (E0159)
    with_prelude();
    let src = "fn main() {\n    let mut a = []\n    a.push(1)\n    a.push(\"s\")\n    print(a[0] & 1)\n}\n";
    let (program, ds) = checked(src);
    assert!(program.is_none(), "{ds:?}");
    let errs: Vec<_> = ds
        .iter()
        .filter(|d| d.code().severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code(), Code::Mismatch, "{errs:?}");
}

#[test]
fn bitnot_bool_should_keep_help_alone_and_omit_help_inside_int_bitwise() {
    // GIVEN `~true` alone and inside `n & ~true`
    // WHEN checked
    // THEN `~true` alone suggests `!` and `n & ~true` omits help
    let alone = "fn main() {\n    let _ = ~true\n}\n";
    let (_, ds_alone) = checked(alone);
    assert_eq!(ds_alone.len(), 1, "{ds_alone:?}");
    assert_eq!(ds_alone[0].code(), Code::NoOperator, "{ds_alone:?}");
    assert!(ds_alone[0].help().is_some(), "{ds_alone:?}");

    let inside = "fn main() {\n    let n = 5\n    let _ = n & ~true\n}\n";
    let (_, ds_inside) = checked(inside);
    assert_eq!(ds_inside.len(), 1, "{ds_inside:?}");
    assert_eq!(ds_inside[0].code(), Code::NoOperator, "{ds_inside:?}");
    assert!(ds_inside[0].help().is_none(), "{ds_inside:?}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "operator edge cases share one diagnostic table"
)]
fn operator_edge_paths_should_report_unsigned_neg_bitwise_shift_and_unit_errors() {
    with_prelude();
    let error_cases: &[(&str, &str, &[Code])] = &[
        (
            "negated out-of-range u8 literal",
            "fn main() { let _x: u8 = -(300) }\n",
            &[Code::NegatedU8],
        ),
        (
            "negated u64 under i32 expectation",
            "fn f(x: u64) -> i32 { -x }\nfn main() {}\n",
            &[Code::NegatedU8],
        ),
        (
            "bitnot untyped operand",
            "fn main() { let _ = ~nope }\n",
            &[Code::BindingNotFound],
        ),
        (
            "bitnot open container",
            "fn mk<T>() -> [T] { [] }\nfn main() { let _ = ~mk() }\n",
            &[Code::CannotInfer],
        ),
        (
            "bitnot conflicted local",
            "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let x = mk()\n    let _: i64 = x\n    let _: string = x\n    let _ = ~x\n}\n",
            &[Code::Mismatch],
        ),
        (
            "bitnot bool under integer expectation",
            "fn main() { let _x: i64 = ~true }\n",
            &[Code::NoOperator],
        ),
        (
            "compound bitwise untyped lhs",
            "fn main() { let mut x = nope\n    x &= 1 }\n",
            &[Code::BindingNotFound],
        ),
        (
            "compound bitwise non-int lhs with poisoned rhs",
            "fn main() { let mut b = true\n    b &= (true < false) }\n",
            &[Code::NoOperator],
        ),
        (
            "bool bitwise int and string permutations",
            "fn main() {\n    let _ = true & 1\n    let _ = true & \"a\"\n    let _ = \"a\" & true\n    let mut x = 1\n    x &= true\n}\n",
            &[
                Code::NoOperator,
                Code::Mismatch,
                Code::Mismatch,
                Code::NoOperator,
            ],
        ),
        (
            "open float join in bitwise",
            "fn main() { let _ = (if true { 1.0 } else { 2.0 }) & (if true { 1.0 } else { 2.0 }) }\n",
            &[Code::NoOperator],
        ),
        (
            "open int joined with closed float in bitwise",
            "fn f(x: f64) { let _ = 1 & x }\nfn main() {}\n",
            &[Code::NoOperator],
        ),
        (
            "negative constant shift amount",
            "fn f(x: i64) -> i64 { x << -1 }\nfn main() {}\n",
            &[Code::ShiftOutOfRange],
        ),
        (
            "non-int shift with poisoned rhs",
            "fn main() { let _ = \"a\" << (true < false) }\n",
            &[Code::NoOperator],
        ),
        (
            "open container shift lhs",
            "fn mk<T>() -> [T] { [] }\nfn main() { let _ = mk() << 1 }\n",
            &[Code::CannotInfer],
        ),
        (
            "deferred binary on optional non-taken type",
            "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let x = mk()\n    let _ = x + x\n    let _: bool? = x\n}\n",
            &[Code::Mismatch],
        ),
        (
            "deferred ops on poisoned open int",
            "fn mk<T>() -> T { panic(\"x\") }\nfn main() {\n    let x = mk()\n    let _ = x + x\n    let _ = -x\n    let _ = ~x\n    let _ = x & x\n    let _ = x << 1\n    let _ = x + 1\n    let _ = x + true\n}\n",
            &[Code::Mismatch],
        ),
        (
            "valueless if in unit comparison",
            "fn mk<T>() -> T { panic(\"x\") }\nfn f(c: bool) -> bool {\n    let a = (if c { if c { 1 } } else { mk() }) < {}\n    let b = (if c { if c { 1 } } else { mk() }) == {}\n    a && b\n}\nfn main() {}\n",
            &[Code::NoValue, Code::NoValue],
        ),
        (
            "none compared with diverging return",
            "fn f() -> bool { None == return false }\nfn main() {}\n",
            &[Code::NoValue],
        ),
        (
            "char compared with typed poisoned arithmetic",
            "fn f(x: u8) -> bool { 'a' == (x + nope) }\nfn main() {}\n",
            &[Code::Mismatch, Code::BindingNotFound],
        ),
        (
            "never compared with unknown binding",
            "fn f() -> bool { (return false) < nope }\nfn main() {}\n",
            &[Code::NoValue, Code::BindingNotFound],
        ),
    ];
    for &(row, src, want) in error_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }

    // Valid open-assoc bitwise/shift and compound shift upgrade alongside non-shift compound.
    let ok_src = "\
interface Source {
    type Item
    fn get(self) -> Self.Item
}
struct Box<T> { v: T }
extend Box<i64>: Source {
    type Item = i64
    fn get(self) -> i64 { 1 }
}
fn get<S: Source>(s: S) -> S.Item { s.get() }
fn main() {
    let k = 1
    let _a = ~get(Box(v: k))
    let _b = get(Box(v: k)) & get(Box(v: k))
    let _c = get(Box(v: k)) << 1
    let _: i64 = k
    let mut x = 1
    let mut y = 2
    x <<= 1
    y += 1
    let _: u8 = x
    print(y)
}
";
    let (program, ds) = checked(ok_src);
    assert!(program.is_some(), "{ds:?}");
    assert!(errors(ok_src, &ds).is_empty(), "{ds:?}");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "deferred operator and use-report cases share one diagnostic table"
)]
fn operator_reported_open_bitwise_shift_and_use_report_edges_should_report_expected_codes() {
    let error_cases: &[(&str, &str, &[Code])] = &[
        (
            "deferred ops and shift on open local later settled to bool",
            "\
fn main() {
    let mut a = []; let _ = a[0] + a[0]; print(a[0]); a.push(true)
    let mut b = []; let _ = -b[0]; print(b[0]); b.push(true)
    let mut c = []; let _ = ~c[0]; print(c[0]); c.push(true)
    let mut d = []; let _ = d[0] & d[0]; print(d[0]); d.push(true)
    let mut e = []; let _ = e[0] << 1; print(e[0]); e.push(true)
}
",
            &[
                Code::Mismatch,
                Code::Mismatch,
                Code::NoOperator,
                Code::NoOperator,
                Code::NoOperator,
            ],
        ),
        (
            "deferred ops and shift on reported_open local later settled",
            "\
fn main() {
    let mut a = []; let _ = a[0] + a[0]; a[0].foo(); a.push(true)
    let mut b = []; let _ = -b[0]; b[0].foo(); b.push(true)
    let mut c = []; let _ = ~c[0]; c[0].foo(); c.push(true)
    let mut d = []; let _ = d[0] & d[0]; d[0].foo(); d.push(true)
    let mut e = []; let _ = e[0] << 1; e[0].foo(); e.push(true)
}
",
            &[
                Code::Mismatch,
                Code::CannotInfer,
                Code::Mismatch,
                Code::CannotInfer,
                Code::NoOperator,
                Code::CannotInfer,
                Code::NoOperator,
                Code::CannotInfer,
                Code::NoOperator,
                Code::CannotInfer,
            ],
        ),
        (
            "never shift lhs and bitwise mismatches with bool and None",
            "\
fn f(n: i64) {
    let _ = panic(\"x\") << 1
    let _ = panic(\"x\") << (n & 7)
    let _ = n & true
    let _ = 1 & None
    let _ = None & 1
    let _ = panic(\"a\") < panic(\"b\")
}
fn main() {}
",
            &[
                Code::NoValue,
                Code::NoValue,
                Code::NoOperator,
                Code::NoOperator,
                Code::NoOperator,
                Code::NoValue,
                Code::NoValue,
            ],
        ),
        (
            "typed poisoned operands in bitwise and shift plus assert NoEq",
            "\
struct NoEq { n: i64 }
fn f(x: i64) -> i64 { x }
fn main() {
    let _ = \"a\" & f(nope)
    let _ = \"a\" << f(nope)
    let s: string = 1
    let _ = s << 1
    let mut x = None
    assert(x == None)
    x = NoEq(n: 1)
}
",
            &[
                Code::Mismatch,
                Code::BindingNotFound,
                Code::NoOperator,
                Code::BindingNotFound,
                Code::Mismatch,
                Code::NoOperator,
                Code::CannotInfer,
            ],
        ),
        (
            "use_report wrapped array target, conflicted push, open Pair, and join literal edges",
            "\
struct Pair<A, B> { a: A; b: B }
fn main() {
    let mut x = None
    x = Some([1])
    x = Some([\"a\"])

    let mut v = []
    v.push(1)
    v.push(\"a\")
    let y = None
    v.push(y)

    let mut p = Pair(a: None, b: None)
    p = Pair(a: 1, b: None)
    p = Pair(a: \"bad\", b: None)

    let n = 1
    let _ = [unknown_name, n, 1.5]
    let _ = if true { let m = 1; m } else { 1.5 }
    let mut c = 1
    c = \"bad\"
    let _ = [c, [1; 3]]
    let _ = [c, Some(1)]
}
",
            &[
                Code::Mismatch,
                Code::Mismatch,
                Code::CannotInfer,
                Code::CannotInfer,
                Code::Mismatch,
                Code::BindingNotFound,
                Code::Mismatch,
                Code::Mismatch,
                Code::Mismatch,
            ],
        ),
    ];
    for &(row, src, want) in error_cases {
        let (_, ds) = checked(src);
        let got: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(got, want, "row `{row}`: {ds:?}");
    }
}

#[test]
fn deferred_open_assoc_operators_and_bitwise_shift_edges_should_check_or_report() {
    let prelude_defs = "\
interface BoxI { type Item }
struct IntBox {}
extend IntBox: BoxI { type Item = i64 }
struct StrBox {}
extend StrBox: BoxI { type Item = string }
struct UnitBox {}
extend UnitBox: BoxI { type Item = unit }
struct CharBox {}
extend CharBox: BoxI { type Item = char }
struct OptBox {}
extend OptBox: BoxI { type Item = i64? }
struct FnBox {}
extend FnBox: BoxI { type Item = (i64) -> i64 }
struct NoEq {}
struct NoEqBox {}
extend NoEqBox: BoxI { type Item = NoEq }
fn item<B: BoxI>(_b: B) -> B.Item { panic(\"x\") }
fn ret_never(c: bool) -> bool { if c { 1 < (if c { return true } else { 2 }) < 3 } else { false } }
";
    let valid = format!(
        "{prelude_defs}
fn main() {{
    let mut bi = []
    let vi = item(bi[0])
    let _ = vi + vi
    let _ = vi < vi < vi
    let _ = vi == vi
    let _ = vi != vi
    assert(vi == vi)
    assert(vi < vi)
    let _ = ~vi
    let _ = vi << 1
    let mut mi = vi
    mi <<= 1
    mi >>= (1 & 3)
    bi.push(IntBox())

    let mut bs = []
    let vs = item(bs[0])
    let _ = vs + vs
    let _ = vs < vs
    let _ = vs == vs
    assert(vs == vs)
    assert(vs < vs)
    bs.push(StrBox())

    let mut bo = []
    let vo = item(bo[0])
    let _ = vo == None
    let _ = None == vo
    let _ = vo == 1
    let _ = 1 == vo
    assert(vo == None)
    bo.push(OptBox())

    let mut bc = []
    let vc = item(bc[0])
    let _ = vc == 'a'
    let _ = vc < 'z'
    bc.push(CharBox())

    let _ = ret_never(false)
}}
"
    );
    let (prog, ds) = checked(&valid);
    assert!(prog.is_some(), "valid deferred ops: {ds:?}");
    assert!(errors(&valid, &ds).is_empty(), "valid deferred ops: {ds:?}");

    let err_cases: &[(&str, &str)] = &[(
        "deferred open-assoc unit, char+num, string+int, fn eq, and no-eq",
        "fn main() {\n\
                let mut bu = []; let vu = item(bu[0]); let _ = vu == 1; let _ = vu < 1; bu.push(UnitBox())\n\
                let mut bc = []; let vc = item(bc[0]); let _ = vc + 1; let _ = vc == 1; let _ = vc < 1; bc.push(CharBox())\n\
                let mut bs = []; let vs = item(bs[0]); let _ = vs + 1; let _ = vs - vs; bs.push(StrBox())\n\
                let mut bf = []; let vf = item(bf[0]); let _ = vf == vf; bf.push(FnBox())\n\
                let mut bn = []; let vn = item(bn[0]); let _ = vn == vn; let _ = vn != vn; let _ = vn < vn; bn.push(NoEqBox())\n\
                let mut bi = []; let vi = item(bi[0]); let _ = vi == None; bi.push(IntBox())\n\
                let mut bit_a = []; let _ = bit_a[0] & true; bit_a.push(1)\n\
                let mut bit_b = []; let _ = true & bit_b[0]; bit_b.push(1)\n\
                let mut bit_f = []; let _ = ~bit_f[0]; bit_f.push(1.5)\n\
                let mut sh_f = []; let _ = sh_f[0] << 1; sh_f.push(1.5)\n\
                let mut sh_ov = []; let _ = sh_ov[0] << 99; sh_ov.push(1)\n\
                let mut sh_c = []; let mut x = sh_c[0]; x <<= 99; sh_c.push(1)\n\
                let _: i64 = ~true\n\
            }\n",
    )];
    for &(row, body) in err_cases {
        let src = format!("{prelude_defs}{body}");
        let (_, ds) = checked(&src);
        let errs: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert!(errs.len() >= 10, "row `{row}`: {ds:?}");
    }
}

#[test]
fn overflowing_radix_literals_and_pattern_mismatch_edges_should_report() {
    let (_, comment_ds) = checked(
        "enum PatE { Unit; One(i64) }\n\
         fn pat_edges(e: PatE, x: i64) {\n\
             let _: i64 = 0b1000000000000000000000000000000000000000000000000000000000000000\n\
             let _: i64 = 0o1000000000000000000000\n\
             match x {}\n\
             match e { PatE.Unit() => {}; PatE.One => {} }\n\
         }\n\
         fn main(x: i64 // bad param\n) {}\n",
    );
    assert_ne!(comment_ds.len(), 0);
}
