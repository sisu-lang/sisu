use super::*;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table row per invalid numeric and byte-conversion diagnostic case"
)]
fn invalid_numeric_and_byte_conversion_uses_should_report_expected_codes_and_spans() {
    // GIVEN programs with invalid receivers, misplaced static methods, bad labels, wrong arity,
    // explicit type arguments, unbound generic aliases, deprecated aliases, and const calls
    let rows: &[(&str, Code, (usize, usize))] = &[
        (
            "fn main() {\n    let _ = u8(1).checked_neg()\n}",
            Code::NoMember,
            (2, 19),
        ),
        (
            "fn main() {\n    let _ = u8(1).saturating_abs()\n}",
            Code::NoMember,
            (2, 19),
        ),
        (
            "fn main() {\n    let _ = u8(1).wrapping_abs()\n}",
            Code::NoMember,
            (2, 19),
        ),
        (
            "fn main() {\n    let _ = 1.to_bits()\n}",
            Code::NoMember,
            (2, 15),
        ),
        (
            "fn main() {\n    let _ = 1.0.swap_bytes()\n}",
            Code::NoMember,
            (2, 17),
        ),
        (
            "fn main() {\n    let x: u32 = 1\n    let _ = x.from_le_bytes([])\n}",
            Code::NoMember,
            (3, 15),
        ),
        (
            "fn main() {\n    let x: f32 = 1.0\n    let _ = x.from_bits(0)\n}",
            Code::NoMember,
            (3, 15),
        ),
        (
            "fn main() {\n    let _ = u32.from_le_bytes\n}",
            Code::NoMember,
            (2, 17),
        ),
        (
            "fn main() {\n    let _ = u32.from_bits(0)\n}",
            Code::NoMember,
            (2, 17),
        ),
        (
            "fn main() {\n    let _ = u32.from_le_byte([1, 2, 3, 4])\n}",
            Code::NoMember,
            (2, 17),
        ),
        (
            "fn main() {\n    let b: u8 = 1\n    let _ = u8.shift_right_zero(b, 1)\n}",
            Code::NoMember,
            (3, 16),
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = i64.missing_method(n)\n}",
            Code::NoMember,
            (3, 17),
        ),
        (
            "type Tag<A> = u32\nfn main() {\n    let _ = Tag.from_le_bytes([])\n}",
            Code::CannotInfer,
            (3, 13),
        ),
        (
            "fn main() {\n    let a: u32 = 1\n    let _ = u32.checked_add(a, a)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
        (
            "fn main() {\n    let a: u32 = 1\n    let _ = u32.to_le_bytes(a)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
        (
            "fn main() {\n    let x: f64 = 1.0\n    let _ = f64.to_bits(x)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
        (
            "fn main() {\n    let _ = u32.from_le_bytes([1, 2], [3, 4])\n}",
            Code::ArgumentCount,
            (2, 13),
        ),
        (
            "fn main() {\n    let _ = u32.from_le_bytes(bs: [1, 2, 3, 4])\n}",
            Code::LabeledArgument,
            (2, 31),
        ),
        (
            "fn main() {\n    let bs: [i64] = [1, 2, 3, 4]\n    let _ = u32.from_le_bytes(bs)\n}",
            Code::Mismatch,
            (3, 31),
        ),
        (
            "fn main() {\n    let _ = u32.from_le_bytes<i64>([])\n}",
            Code::TypeArguments,
            (2, 30),
        ),
        (
            "fn main() {\n    let x: i64 = 1\n    let _ = x.checked_add<i64>(1)\n}",
            Code::TypeArguments,
            (3, 26),
        ),
        (
            "const C = 1.checked_add(2)\nfn main() { print(C) }",
            Code::ConstantNotKnown,
            (1, 11),
        ),
        (
            "const C: f32 = f32.from_bits(0)\nfn main() { print(C) }",
            Code::ConstantNotKnown,
            (1, 16),
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = i64.to_string(n)\n}",
            Code::TypeAsValue,
            (3, 13),
        ),
    ];

    // WHEN `sisu check` runs on each program
    // THEN each reports the exact diagnostic code and primary `line:col` span
    for &(src, code, pos) in rows {
        codes_row(src, src, &[(code, pos)]);
    }
}

#[test]
fn type_arguments_on_numeric_methods_should_report_single_error() {
    // GIVEN explicit type arguments on static and instance numeric methods
    let cases = [
        (
            "fn main() {\n    let _ = u32.from_le_bytes<i64>([])\n}",
            (2, 30),
        ),
        (
            "fn main() {\n    let x: i64 = 1\n    let _ = x.checked_add<i64>(1)\n}",
            (3, 26),
        ),
    ];
    // WHEN checked
    // THEN each produces exactly one error with code E0137 at the angle-bracket span
    for (src, pos) in cases {
        let (_, ds) = checked(src);
        let errs: Vec<_> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .collect();
        assert_eq!(errs.len(), 1, "{src}: {errs:?}");
        assert_eq!(errs[0].code(), Code::TypeArguments, "{src}");
        assert_eq!(at(src, errs[0].span()), pos, "{src}");
    }
}

#[test]
fn static_method_misuse_should_suppress_unsafe_fix_and_suggest_on_typo() {
    // GIVEN static methods called on values or without parens
    let no_fix_cases = [
        (
            "fn main() {\n    let x: u32 = 1\n    let _ = x.from_le_bytes([])\n}",
            (3, 15),
        ),
        (
            "fn main() {\n    let x: f32 = 1.0\n    let _ = x.from_bits(0)\n}",
            (3, 15),
        ),
        ("fn main() {\n    let _ = u32.from_le_bytes\n}", (2, 17)),
    ];
    // WHEN checked
    // THEN each reports E0063 with help and zero fixes
    for (src, pos) in no_fix_cases {
        let ds = diags(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), Code::NoMember, "{src}");
        assert_eq!(at(src, ds[0].span()), pos, "{src}");
        assert!(ds[0].help().is_some(), "{src}");
        assert!(ds[0].fixes().is_empty(), "{src}: {:?}", ds[0].fixes());
    }

    // GIVEN a misspelled static byte-conversion call on `u32`
    let typo_src = "fn main() {\n    let _ = u32.from_le_byte([1, 2, 3, 4])\n}";
    // WHEN checked
    let ds = diags(typo_src);
    // THEN it reports E0063 with an unsafe fix replacing `from_le_byte` with `from_le_bytes`
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::NoMember);
    assert_eq!(at(typo_src, ds[0].span()), (2, 17));
    assert_eq!(
        fixes(typo_src, &ds[0]),
        vec![(
            false,
            vec![(2, 17, "from_le_byte", "from_le_bytes".to_string())]
        )]
    );
}

#[test]
fn deprecated_alias_static_call_should_warn_w0017() {
    // GIVEN a deprecated alias of `u32`
    let valid_src = "@deprecated(reason: \"use u32\")\ntype OldWord = u32\nfn main() {\n    print(OldWord.from_be_bytes([0, 0, 0, 7]).to_string())\n}";
    // WHEN a valid static byte-conversion call runs through the alias
    // THEN it reports W0017 at the alias name
    codes(valid_src, &[(Code::Deprecated, (4, 11))]);

    // GIVEN a misspelled static byte-conversion call through the deprecated alias
    let typo_src = "@deprecated(reason: \"use u32\")\ntype Old = u32\nfn main() {\n    let _ = Old.from_le_byte([])\n}";
    // WHEN checked
    // THEN it reports W0017 at `4:13` alongside E0063 at `4:17`
    codes(
        typo_src,
        &[(Code::Deprecated, (4, 13)), (Code::NoMember, (4, 17))],
    );
}

#[test]
fn from_le_bytes_should_refuse_mut_argument() {
    // GIVEN a `mut` argument passed to `u32.from_le_bytes`
    let src = "fn main() {\n    let mut bs: [u8] = [1, 2, 3, 4]\n    let _ = u32.from_le_bytes(mut bs)\n}";
    // WHEN checked
    let ds = diags(src);
    // THEN it reports E0167 with a safe fix removing `mut `
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code(), Code::MutMarkerNotMut);
    assert_eq!(at(src, ds[0].span()), (3, 31));
    assert_eq!(
        fixes(src, &ds[0]),
        vec![(true, vec![(3, 31, "mut ", String::new())])]
    );
}

#[test]
fn math_idiom_and_unbound_alias_should_include_help() {
    // GIVEN unbound generic alias and instance methods called on number type names
    let cases = [
        (
            "type Tag<A> = u32\nfn main() {\n    let _ = Tag.from_le_bytes([])\n}",
            Code::CannotInfer,
            (3, 13),
        ),
        (
            "fn main() {\n    let a: u32 = 1\n    let _ = u32.checked_add(a, a)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
        (
            "fn main() {\n    let a: u32 = 1\n    let _ = u32.to_le_bytes(a)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
        (
            "fn main() {\n    let x: f64 = 1.0\n    let _ = f64.to_bits(x)\n}",
            Code::MathIdiom,
            (3, 13),
        ),
    ];
    // WHEN checked
    // THEN each reports the expected code, span, and non-empty help
    for (src, code, pos) in cases {
        let ds = diags(src);
        assert_eq!(ds.len(), 1, "{src}: {ds:?}");
        assert_eq!(ds[0].code(), code, "{src}");
        assert_eq!(at(src, ds[0].span()), pos, "{src}");
        assert!(ds[0].help().is_some(), "{src}");
    }
}
