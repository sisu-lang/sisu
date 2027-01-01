use super::*;
use crate::mir::tests::{assert_near_linear_at, assert_near_linear_for_at};

fn check_with_prelude(src: &str) -> (Option<tir::Program>, Vec<Diagnostic>) {
    crate::front_end::front_end(src)
}

// GIVEN invalid `.Variant` expressions and leading-dot patterns
// WHEN the front end checks each program
// THEN each program reports the expected diagnostic code, span, and fix rule
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single table covers every invalid `.Variant` and leading-dot pattern case"
)]
fn dot_variant_invalid_uses_should_report_expected_codes() {
    #[derive(Clone, Copy)]
    enum ExpectFix {
        None,
        Safe(&'static str),
        Unsafe(&'static str),
    }

    let rows: &[(&str, &str, Code, &str, ExpectFix)] = &[
        (
            "untyped let with one enum",
            "enum A { X }\nfn main() { let _v = .X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::Safe("A."),
        ),
        (
            "untyped let with ambiguous enums",
            "enum A { X }\nenum B { X }\nfn main() { let _v = .X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::None,
        ),
        (
            "array with no concrete sibling",
            "enum A { X }\nfn main() { let _xs = [.X, .X] }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::Safe("A."),
        ),
        (
            "equality with dot variant on both sides",
            "enum A { X }\nfn main() { let _ = .X == .X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::Safe("A."),
        ),
        (
            "unannotated loop concrete before dot variant",
            "enum A { X; Y }\nfn main() { let _ = loop { if true { break A.X }; break .Y } }",
            Code::DotVariantNeedsEnum,
            ".Y",
            ExpectFix::Safe("A."),
        ),
        (
            "unannotated loop dot variant before concrete",
            "enum A { X; Y }\nfn main() { let _ = loop { if true { break .Y }; break A.X } }",
            Code::DotVariantNeedsEnum,
            ".Y",
            ExpectFix::Safe("A."),
        ),
        (
            "concrete non-enum expected type",
            "enum A { X }\nfn main() { let _n: i64 = .X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::None,
        ),
        (
            "double optional rejects two wraps",
            "enum A { X }\nfn main() { let _o: A?? = .X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::None,
        ),
        (
            "no backward method-chain inference",
            "enum A { X }\nfn main() { let _ = .X.to_string() }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::Safe("A."),
        ),
        (
            "return dot guards token fusion",
            "enum A { X }\nfn f() { return.X }",
            Code::DotVariantNeedsEnum,
            ".X",
            ExpectFix::Unsafe("A."),
        ),
        (
            "written type args rejected",
            "enum B<T> { One(T) }\nfn main() { let _b: B<i64> = .One<i64>(1) }",
            Code::DotVariantNeedsEnum,
            "<i64>",
            ExpectFix::Safe(""),
        ),
        (
            "enum const rejected",
            "enum A { X }\nconst K: A = .X\nfn main() {}",
            Code::ConstantType,
            "A",
            ExpectFix::None,
        ),
        (
            "deprecated enum warns on dot variant",
            "@deprecated(reason: \"old\")\nenum A { X }\nfn main() { let a: A = .X; print(a) }",
            Code::Deprecated,
            ".X",
            ExpectFix::None,
        ),
        (
            "leading dot in is pattern",
            "enum A { X }\nfn main() { let a = A.X; let _ = a is .X }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot in if let pattern",
            "fn main() { let o: i64? = Some(1); if let .Some(v) = o { print(v) } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot in while let pattern",
            "fn main() { let o: i64? = None; while let .Some(v) = o { print(v) } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot in let else pattern",
            "enum A { X; Y }\nfn main() { let a = A.X; let .X = a else { return } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot at first match arm",
            "enum A { X; Y }\nfn main() { let _ = match A.X { .X => 1; _ => 2 } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot in or alternative",
            "enum A { X; Y }\nfn main() { let _ = match A.X { X | .Y => 1 } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
        (
            "leading dot in nested sub-pattern",
            "enum A { X }\nfn main() { let o: A? = .X; let _ = match o { Some(.X) => 1; None => 0 } }",
            Code::PatternForm,
            ".",
            ExpectFix::Safe(""),
        ),
    ];

    for &(label, src, want_code, want_text, expect_fix) in rows {
        let (_, ds) = check_with_prelude(src);
        let d = ds
            .iter()
            .find(|d| d.code() == want_code && &src[d.span().range()] == want_text)
            .unwrap_or_else(|| {
                panic!("{label}: expected {want_code:?} at {want_text:?}, got {ds:?}")
            });
        let span = d.span();
        let got_text = &src[span.start()..span.end()];
        assert_eq!(got_text, want_text, "{label}: {d:?}");
        match expect_fix {
            ExpectFix::None => {
                assert!(d.fixes().is_empty(), "{label}: unexpected fix {d:?}");
            }
            ExpectFix::Safe(replacement) => {
                let fix = d.fixes().first().unwrap_or_else(|| {
                    panic!("{label}: expected safe fix, got {d:?}");
                });
                assert!(fix.safe(), "{label}: fix should be safe: {d:?}");
                assert_eq!(fix.edits().len(), 1, "{label}: {d:?}");
                assert_eq!(fix.edits()[0].replacement(), replacement, "{label}: {d:?}");
            }
            ExpectFix::Unsafe(replacement) => {
                let fix = d.fixes().first().unwrap_or_else(|| {
                    panic!("{label}: expected unsafe fix, got {d:?}");
                });
                assert!(!fix.safe(), "{label}: fix should be unsafe: {d:?}");
                assert_eq!(fix.edits().len(), 1, "{label}: {d:?}");
                assert_eq!(fix.edits()[0].replacement(), replacement, "{label}: {d:?}");
            }
        }
    }
}

// GIVEN `.Variant` and leading-dot pattern sites immediately after keywords
// WHEN the front end checks each program
// THEN fixes that would fuse tokens are marked unsafe
#[test]
fn dot_variant_and_pattern_fixes_should_guard_token_fusion() {
    let rows = &[
        (
            "return.X",
            "enum A { X }\nfn f() { return.X }",
            Code::DotVariantNeedsEnum,
            false,
        ),
        (
            "break.X",
            "enum A { X }\nfn f() { loop { break.X } }",
            Code::DotVariantNeedsEnum,
            false,
        ),
        (
            "move.X",
            "enum A { X }\nfn f() { let _ = move.X }",
            Code::DotVariantNeedsEnum,
            false,
        ),
        (
            "is.X",
            "enum A { X }\nfn f(a: A) { let _ = a is.X }",
            Code::PatternForm,
            false,
        ),
    ];
    for &(label, src, want_code, want_safe) in rows {
        let (_, ds) = check_with_prelude(src);
        let d = ds
            .iter()
            .find(|d| d.code() == want_code)
            .unwrap_or_else(|| panic!("{label}: expected {want_code:?}, got {ds:?}"));
        let fix = d
            .fixes()
            .first()
            .unwrap_or_else(|| panic!("{label}: expected fix, got {d:?}"));
        assert_eq!(fix.safe(), want_safe, "{label}: fix safety mismatch: {d:?}");
    }

    // Multi-byte UTF-8 characters directly before `.` must not panic when checking token fusion.
    let prelude = prelude_program(PRELUDE_SOURCE);
    for (label, pad) in [("non-ascii letter", "   ä"), ("nbsp", "   \u{00A0}")] {
        assert_eq!(pad.len(), "     ".len());
        let expr_template = "enum A { X }\nfn main() { let _ =      .X }";
        let expr_src = expr_template.replace("     ", pad);
        let lexed = crate::lexer::lex(expr_template).expect("template should lex");
        let parsed = crate::parser::parse(lexed, false);
        let (_, ds) = check_with_mode(
            &parsed.program,
            &prelude,
            &expr_src,
            &[],
            tir::CompileMode::Program,
            false,
        );
        let d = ds
            .iter()
            .find(|d| d.code() == Code::DotVariantNeedsEnum)
            .unwrap_or_else(|| panic!("{label} expr: expected E0209, got {ds:?}"));
        let fix = d
            .fixes()
            .first()
            .unwrap_or_else(|| panic!("{label} expr: expected fix, got {d:?}"));
        assert!(fix.safe(), "{label} expr: fix should be safe: {d:?}");

        let pat_template = "enum A { X }\nfn main() { let a = A.X\nlet _ = a is      .X }";
        let pat_src = pat_template.replace("     ", pad);
        let mut pat_lexed = crate::lexer::lex(pat_template).expect("pattern template should lex");
        pat_lexed.source = source::Source::new(&pat_src, 0);
        let pat_parsed = crate::parser::parse(pat_lexed, false);
        let d = pat_parsed
            .diagnostics
            .iter()
            .find(|d| d.code() == Code::PatternForm)
            .unwrap_or_else(|| {
                panic!(
                    "{label} pattern: expected E0123, got {:?}",
                    pat_parsed.diagnostics
                )
            });
        let fix = d
            .fixes()
            .first()
            .unwrap_or_else(|| panic!("{label} pattern: expected fix, got {d:?}"));
        assert!(fix.safe(), "{label} pattern: fix should be safe: {d:?}");
    }
}

// GIVEN arrays and nested `if`/`match` chains mixing concrete and contextual members
// WHEN checked across growing sizes
// THEN `VALUE_STEPS` scales near linearly in balanced, boundary-ratio, hit, and miss cases
#[test]
fn contextual_member_guidance_should_scale_near_linearly() {
    let measure = |body: String| -> usize {
        let src = format!(
            "\
enum Kind {{
    Plus
    Minus
}}
fn main() {{
    let _c = true
    let xs = {body}
    let _ = xs
}}
"
        );
        VALUE_STEPS.set(0);
        let (program, ds) = check_with_prelude(&src);
        assert!(program.is_some(), "{ds:?}");
        assert!(ds.is_empty(), "{ds:?}");
        VALUE_STEPS.get()
    };

    let measure_miss = |body: String| -> usize {
        let src = format!(
            "\
fn main() {{
    let _c = true
    let xs = [Some(1), {body}]
    let _ = xs
}}
"
        );
        VALUE_STEPS.set(0);
        let (program, ds) = check_with_prelude(&src);
        assert!(program.is_some(), "{ds:?}");
        assert!(ds.is_empty(), "{ds:?}");
        VALUE_STEPS.get()
    };

    // (a) Balanced n/2 concrete + n/2 contextual array elements.
    assert_near_linear_at(16, |n| {
        let half = n / 2;
        let elems: Vec<&str> = std::iter::repeat_n("Kind.Plus", half)
            .chain(std::iter::repeat_n(".Minus", n - half))
            .collect();
        measure(format!("[{}]", elems.join(", ")))
    });

    // (b1) Ratio boundary: 1 concrete of n.
    assert_near_linear_at(16, |n| {
        let elems: Vec<&str> = std::iter::repeat_n(".Minus", n - 1)
            .chain(std::iter::once("Kind.Plus"))
            .collect();
        measure(format!("[{}]", elems.join(", ")))
    });

    // (b2) Ratio boundary: n - 1 concrete of n.
    assert_near_linear_at(16, |n| {
        let elems: Vec<&str> = std::iter::repeat_n("Kind.Plus", n - 1)
            .chain(std::iter::once(".Minus"))
            .collect();
        measure(format!("[{}]", elems.join(", ")))
    });

    // (c1) Nested `if` chain with contextual hit.
    assert_near_linear_for_at("nested if contextual hit VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("Kind.Plus");
        for _ in 0..n {
            expr = format!("if _c {{ .Minus }} else {{ {expr} }}");
        }
        measure(expr)
    });

    // (c2) Nested `match` chain with contextual hit.
    assert_near_linear_for_at("nested match contextual hit VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("Kind.Plus");
        for _ in 0..n {
            expr = format!("match _c {{ true => .Minus; false => {expr} }}");
        }
        measure(expr)
    });

    // (c3) Nested `if` chain with non-contextual `None` miss.
    assert_near_linear_for_at("nested if None miss VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("None");
        for _ in 0..n {
            expr = format!("if _c {{ None }} else {{ {expr} }}");
        }
        measure_miss(expr)
    });

    // (c4) Nested `match` chain with non-contextual `None` miss.
    assert_near_linear_for_at("nested match None miss VALUE_STEPS: ", 4, |n| {
        let mut expr = String::from("None");
        for _ in 0..n {
            expr = format!("match _c {{ true => None; false => {expr} }}");
        }
        measure_miss(expr)
    });
}
