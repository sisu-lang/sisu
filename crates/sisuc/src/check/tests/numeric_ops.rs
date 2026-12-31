use super::*;

#[test]
fn invalid_receiver_class_should_report_e0063() {
    // GIVEN numeric instance methods called on the wrong receiver class
    let rows = [
        ("fn main() {\n    let _ = u8(1).checked_neg()\n}", (2, 19)),
        (
            "fn main() {\n    let _ = u8(1).saturating_abs()\n}",
            (2, 19),
        ),
        ("fn main() {\n    let _ = u8(1).wrapping_abs()\n}", (2, 19)),
        ("fn main() {\n    let _ = 1.to_bits()\n}", (2, 15)),
        ("fn main() {\n    let _ = 1.0.swap_bytes()\n}", (2, 17)),
    ];
    // WHEN checked
    // THEN each reports E0063 at the method name
    for (src, pos) in rows {
        codes_row(src, src, &[(Code::NoMember, pos)]);
    }
}

#[test]
fn unknown_static_numeric_calls_should_report_e0063_and_keep_e0105_for_interface_methods() {
    // GIVEN unknown static calls on number type names and a language-interface call on `i64`
    let e0063_rows = [
        ("fn main() {\n    let _ = u32.from_bits(0)\n}", (2, 17)),
        (
            "fn main() {\n    let b: u8 = 1\n    let _ = u8.shift_right_zero(b, 1)\n}",
            (3, 16),
        ),
        (
            "fn main() {\n    let n = 1\n    let _ = i64.missing_method(n)\n}",
            (3, 17),
        ),
    ];
    // WHEN checked
    // THEN unknown static calls report E0063 at the method name and `i64.to_string(n)` keeps E0105
    for (src, pos) in e0063_rows {
        codes_row(src, src, &[(Code::NoMember, pos)]);
    }
    let iface = "fn main() {\n    let n = 1\n    let _ = i64.to_string(n)\n}";
    codes(iface, &[(Code::TypeAsValue, (3, 13))]);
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
fn bad_static_call_arguments_and_const_calls_should_report_expected_codes() {
    // GIVEN wrong arity, labels, element type mismatch, and const numeric calls
    let rows = [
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
            "const C = 1.checked_add(2)\nfn main() { print(C) }",
            Code::ConstantNotKnown,
            (1, 11),
        ),
        (
            "const C: f32 = f32.from_bits(0)\nfn main() { print(C) }",
            Code::ConstantNotKnown,
            (1, 16),
        ),
    ];
    // WHEN checked
    // THEN each reports the expected code and primary `line:col` span
    for (src, code, pos) in rows {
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
fn to_bytes_and_static_edge_forms_should_check_with_expected_codes() {
    // GIVEN `to_le_bytes` with extra arg, static calls on values with labeled/empty args, bare
    // `f32.from_bits`, applied generic alias static call, and non-number `bool.from_le_bytes`
    type SpanExpect = (Code, (usize, usize));
    let rows: [(&str, &[SpanExpect]); 5] = [
        (
            "fn main() {\n    let _ = u32(1).to_le_bytes(0)\n}",
            &[(Code::ArgumentCount, (2, 13))],
        ),
        (
            "fn main() {\n    let x: u32 = 1\n    let _ = x.from_le_bytes(bs: [])\n}",
            &[(Code::NoMember, (3, 15)), (Code::LabeledArgument, (3, 29))],
        ),
        (
            "fn main() {\n    let x: u32 = 1\n    let _ = x.from_le_bytes()\n}",
            &[(Code::NoMember, (3, 15))],
        ),
        (
            "fn main() {\n    let _ = f32.from_bits\n}",
            &[(Code::NoMember, (2, 17))],
        ),
        (
            "fn main() {\n    let _ = bool.from_le_bytes([])\n}",
            &[(Code::TypeAsValue, (2, 13))],
        ),
    ];
    // WHEN checked
    // THEN each reports the expected code and span
    for (src, expected) in rows {
        codes_row(src, src, expected);
    }

    // GIVEN an applied generic alias of `u32` calling `from_le_bytes`
    let ok_src = "type Tag<A> = u32\nfn main() {\n    let _ = Tag<i64>.from_le_bytes([])\n}";
    // WHEN checked
    // THEN it reports no diagnostics
    codes(ok_src, &[]);
}
