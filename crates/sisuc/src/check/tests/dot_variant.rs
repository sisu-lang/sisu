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
            .unwrap_or_else(|| panic!("{label} expr: expected E0212, got {ds:?}"));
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

#[test]
fn dot_variant_should_handle_open_any_none_call_const_shadowed_and_guides() {
    let (_, open_diags) =
        check_with_prelude("enum A { X }\nfn main() { let xs = []; let _ = xs[0] == .X }");
    assert!(
        open_diags
            .iter()
            .any(|d| d.code() == Code::DotVariantNeedsEnum),
        "{open_diags:?}"
    );

    let (_, none_call_diags) = check_with_prelude("fn main() { let _o: i64? = .None() }");
    assert_eq!(
        none_call_diags
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        vec![Code::VariantForm],
        "{none_call_diags:?}"
    );

    // Constant context rejects `.X` in `constant::gate` before `dot_variant_unknown`.
    let (_, const_diags) = check_with_prelude("enum A { X }\nconst K = .X\nfn main() {}");
    assert!(
        const_diags
            .iter()
            .any(|d| d.code() == Code::ConstantNotKnown),
        "{const_diags:?}"
    );

    let (_, shadow_diags) =
        check_with_prelude("enum A { X }\nenum A { Y }\nfn main() { let _v = .X }");
    assert!(
        shadow_diags
            .iter()
            .any(|d| d.code() == Code::DotVariantNeedsEnum),
        "{shadow_diags:?}"
    );

    // Skipped lexer error inside type args forces `DotVariantForm::TypeArgs { fix: false }`.
    let (_, comment_diags) =
        check_with_prelude("enum B<T> { One(T) }\nfn main() { let _b: B<i64> = .One<i64 $>(1) }");
    let type_args = comment_diags
        .iter()
        .find(|d| d.code() == Code::DotVariantNeedsEnum)
        .expect("commented type args should report E0212");
    assert!(type_args.fixes().is_empty(), "{type_args:?}");

    // Incompatible contextual needs (`Fn` vs `Enum`) in `if` and `match`.
    let (_, mix_if_diags) = check_with_prelude(
        "enum K { A }\nfn f<T>(a: T, b: T) -> i64 { 0 }\n\
         fn main() { let _ = f(if true { x => x } else { .A }, K.A) }",
    );
    assert_eq!(
        mix_if_diags
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        vec![Code::Mismatch, Code::ClosureParamType],
        "{mix_if_diags:?}"
    );

    let (_, mix_match_diags) = check_with_prelude(
        "enum K { A }\nfn f<T>(a: T, b: T) -> i64 { 0 }\n\
         fn main() { let _ = f(match true { true => x => x; false => .A }, K.A) }",
    );
    assert_eq!(
        mix_match_diags
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        vec![Code::Mismatch, Code::ClosureParamType],
        "{mix_match_diags:?}"
    );

    // Open `Any` payload with non-enum expected type and with no expected type.
    let (_, coal_non_enum) =
        check_with_prelude("enum K { A }\nfn main() { let xs = []; let _n: i64 = xs[0] ?? .A }");
    assert_eq!(
        coal_non_enum
            .iter()
            .map(Diagnostic::code)
            .collect::<Vec<_>>(),
        vec![Code::CannotInfer],
        "{coal_non_enum:?}"
    );

    let (_, coal_open) =
        check_with_prelude("enum K { A }\nfn main() { let xs = []; let _ = xs[0] ?? .A }");
    assert_eq!(
        coal_open.iter().map(Diagnostic::code).collect::<Vec<_>>(),
        vec![Code::CannotInfer],
        "{coal_open:?}"
    );

    // Unguided `match` with one contextual arm and one concrete arm.
    let (match_prog, match_diags) = check_with_prelude(
        "enum K { A; B }\nfn main() { let _ = match true { true => .A; false => K.B } }",
    );
    assert!(match_prog.is_some(), "{match_diags:?}");
    assert!(match_diags.is_empty(), "{match_diags:?}");

    // Nested block and `if`/`else` inside sibling guide peek, plus all three guide slots filled.
    let (guide_prog, guide_diags) = check_with_prelude(
        "enum K { A; B }\n\
         fn g(_a: (i64) -> i64, _b: K, _c: i64?, _d: K) -> i64 { 0 }\n\
         fn f<T>(_a: T, _b: T) -> i64 { 0 }\n\
         fn h(cond: bool) -> i64 {\n\
             let _ = f(if cond { let _ = 1; K.A } else { K.B }, .A)\n\
             let _ = f(if cond { None } else { K.A }, .B)\n\
             let _ = f(if cond { K.A } else { K.B }, .A)\n\
             0\n\
         }\n\
         fn main() { let _ = g(x => x, K.A, Some(1), .B); let _ = h(true) }",
    );
    assert!(guide_prog.is_some(), "{guide_diags:?}");
    assert!(guide_diags.is_empty(), "{guide_diags:?}");
}

#[test]
fn dot_variant_sibling_guides_should_stop_when_all_slots_are_full() {
    let (prog, diags) = check_with_prelude(
        "enum K { A; B }\n\
         fn pair<T>(_a: T, _b: T) -> i64 { 0 }\n\
         fn wrap<T>(x: T) -> T { x }\n\
         fn main() {\n\
             let xs = [if true { let _ = 1; Some(K.A) } else { None }, .B]\n\
             let _ = xs.len()\n\
             let _ = pair(if true { None } else { Some(K.A) }, .B)\n\
             let _ = pair(wrap(Some(K.A)), .B)\n\
         }",
    );
    assert!(prog.is_some(), "{diags:?}");
    assert!(diags.is_empty(), "{diags:?}");
}

// GIVEN an open `Err(...)` left side of `??` with an outer enum or optional expected type
// WHEN the front end checks a contextual `.Variant` or `.None` fallback
// THEN it forwards the expected type and accepts the expression without `E0212`
#[test]
fn dot_variant_should_infer_from_expected_type_after_open_result_coalesce() {
    let cases = [
        (
            "enum target with .Plus",
            "enum Kind { Plus; Minus }\nfn main() { let k: Kind = Err(\"bad\") ?? .Plus; print(k) }",
        ),
        (
            "optional enum target with .Plus",
            "enum Kind { Plus; Minus }\nfn main() { let k: Kind? = Err(\"bad\") ?? .Plus; print(k.to_string()) }",
        ),
        (
            "optional enum target with .None",
            "enum Kind { Plus; Minus }\nfn main() { let k: Kind? = Err(\"bad\") ?? .None; print(k.to_string()) }",
        ),
    ];
    for (label, src) in cases {
        let (prog, diags) = check_with_prelude(src);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(prog.is_some(), "{label}: {diags:?}");
        assert!(errors.is_empty(), "{label}: {errors:?}");
    }
}

// GIVEN untyped `.None` or `.Some(x)` expressions
// WHEN the front end reports `E0212`
// THEN the fix replaces `.` with `Option.` rather than falling back to `Enum.`
#[test]
fn dot_variant_untyped_option_variants_should_suggest_option() {
    let cases = [
        "fn main() { let _ = .None }",
        "fn main() { let _ = .Some(1) }",
    ];
    for src in cases {
        let (_, diags) = check_with_prelude(src);
        let d = diags
            .iter()
            .find(|d| d.code() == Code::DotVariantNeedsEnum)
            .unwrap_or_else(|| panic!("{src}: expected E0212, got {diags:?}"));
        assert!(
            d.fixes()
                .iter()
                .any(|f| f.edits().iter().any(|e| e.replacement() == "Option.")),
            "{src}: {diags:?}"
        );
    }
}
