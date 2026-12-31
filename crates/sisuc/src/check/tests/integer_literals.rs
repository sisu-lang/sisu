//! Full-range integer literals, negative literals, and unsigned negation.

use super::*;

#[test]
fn unsigned_negation_should_report_e0042() {
    // GIVEN a negative literal for `u32` and unary `-` on a `u64` value
    let rows = [
        ("let x: u32 = -1", (2, 18)),
        ("let y: u64 = 5; print(-y)", (2, 27)),
    ];

    // WHEN `sisu check` runs on each program
    // THEN each reports E0042 with no autofix
    for (stmt, at) in rows {
        let src = format!("fn main() {{\n    {stmt}\n}}");
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("{src}: expected one diagnostic, got {ds:?}");
        };
        assert_eq!(d.code(), Code::NegatedU8, "{src}");
        assert_eq!(line_col(&src, d.span().start()), at, "{src}");
        assert_eq!(d.fixes(), [], "{src}");
    }
}

#[test]
fn e0009_float_help_should_handle_negative_and_non_finite_f64() {
    // GIVEN a negative E0009 literal under `f64` and a non-finite decimal literal under `f64`
    let neg_src = "fn main() {\n    let x: f64 = -100000000000000000000\n}";
    let huge = format!("1{}", "0".repeat(310));
    let huge_src = format!("fn main() {{\n    let x: f64 = {huge}\n}}");

    // WHEN `sisu check` runs on each
    // THEN the finite negative literal gets help and the non-finite literal gets no help
    let neg = diags(neg_src);
    let [neg_d] = neg.as_slice() else {
        panic!("expected one diagnostic, got {neg:?}");
    };
    assert_eq!(neg_d.code(), Code::IntegerTooLarge);
    assert_eq!(line_col(neg_src, neg_d.span().start()), (2, 18));
    assert!(neg_d.help().is_some(), "finite negative literal needs help");

    let big = diags(&huge_src);
    let [big_d] = big.as_slice() else {
        panic!("expected one diagnostic, got {big:?}");
    };
    assert_eq!(big_d.code(), Code::IntegerTooLarge);
    assert_eq!(line_col(&huge_src, big_d.span().start()), (2, 18));
    assert_eq!(big_d.help(), None, "non-finite f64 literal gets no help");
}

#[test]
fn negated_unsigned_multiline_operand_should_report_e0042() {
    // GIVEN unary `-` on a statement-bearing block operand for `u16` and `u64`
    for ty in ["u16", "u64"] {
        let src = format!(
            "fn main() {{\n    let y: {ty} = 5\n    print(-{{\n        let z = y + 1\n        z\n    }})\n}}"
        );

        // WHEN `sisu check` runs on it
        // THEN it reports E0042 with no help and no autofix
        let ds = diags(&src);
        let [d] = ds.as_slice() else {
            panic!("{ty}: expected one diagnostic, got {ds:?}");
        };
        assert_eq!(d.code(), Code::NegatedU8, "{ty}");
        assert_eq!(line_col(&src, d.span().start()), (3, 11), "{ty}");
        assert_eq!(d.help(), None, "{ty}");
        assert_eq!(d.fixes(), [], "{ty}");
    }
}
