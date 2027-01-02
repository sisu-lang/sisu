use std::fmt::Write;

use super::*;
use crate::mir::nonneg::{NONNEG_STEPS, analyze};

fn nonneg_of(src: &str, name: &str) -> (Vec<bool>, Function) {
    let program = checked(src);
    let mir = build(&program);
    let idx = mir
        .functions
        .iter()
        .position(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    let flags = analyze(&mir.functions[idx], &mir.functions, &program);
    (flags, mir.functions.into_iter().nth(idx).expect("function"))
}

fn local_flag(src: &str, func_name: &str, local_name: &str) -> bool {
    let (flags, f) = nonneg_of(src, func_name);
    let idx = f
        .locals
        .iter()
        .position(|l| l.name.as_deref() == Some(local_name))
        .unwrap_or_else(|| panic!("no local {local_name} in {func_name}"));
    flags[idx]
}

#[test]
fn nonneg_should_prove_positive_rules() {
    // GIVEN `i64` locals built from non-negative constants, `len()`, checked arithmetic,
    // `BitAnd`, `Shr`, zero-extending conversions, and bit-count methods
    // WHEN `mir::nonneg::analyze` runs
    // THEN each such local is marked non-negative
    let src = "fn f(xs: [u8], p: i64, q: i64, c: char) -> i64 {\n\
        let mut i = 0\n\
        let n = xs.len()\n\
        while i < n {\n\
            i += 1\n\
        }\n\
        let masked_const = p & 63\n\
        let masked_local = i & p\n\
        let shifted = i >> 2\n\
        let combined = ((i + 3) * 2) | (masked_const ^ shifted)\n\
        let from_u8 = i64(xs[0])\n\
        let from_char = i64(c)\n\
        let bits = p.count_ones() + q.leading_zeros() + p.trailing_zeros()\n\
        let copied = masked_local\n\
        let _ = combined + from_u8 + from_char + bits + copied\n\
        i\n\
    }";
    for name in [
        "i",
        "n",
        "masked_const",
        "masked_local",
        "shifted",
        "combined",
        "from_u8",
        "from_char",
        "bits",
        "copied",
    ] {
        assert!(local_flag(src, "f", name), "{name} should be non-negative");
    }
}

#[test]
fn nonneg_should_reject_parameters_and_unsafe_operations() {
    // GIVEN `i64` locals from parameters, negative values, `Sub`, `Shl`, signed or wrapping
    // conversions, reassignment to `-1`, `mut` calls, and a decrementing loop
    // WHEN `mir::nonneg::analyze` runs
    // THEN every such local is marked `false`
    let src = "fn bump(mut x: i64) {\n\
        x = -1\n\
    }\n\
    fn f(p: i64, q: i64, b: i8, u: u64, flag: bool) -> i64 {\n\
        let neg = -1\n\
        let sub = p - 1\n\
        let shl = 1 << 2\n\
        let from_i8 = i64(b)\n\
        let from_u64 = i64(wrapping: u)\n\
        let both_bad = p & q\n\
        let mut flipped = 0\n\
        if flag {\n\
            flipped = -1\n\
        }\n\
        let mut mutated = 0\n\
        bump(mut mutated)\n\
        let mut loop_bad = 0\n\
        while loop_bad < 10 {\n\
            if flag {\n\
                loop_bad -= 1\n\
            } else {\n\
                loop_bad += 1\n\
            }\n\
        }\n\
        let mut depends_bad = 0\n\
        depends_bad = loop_bad + 1\n\
        neg + sub + shl + from_i8 + from_u64 + both_bad + flipped + mutated + depends_bad\n\
    }";
    for name in [
        "p",
        "q",
        "neg",
        "sub",
        "shl",
        "from_i8",
        "from_u64",
        "both_bad",
        "flipped",
        "mutated",
        "loop_bad",
        "depends_bad",
    ] {
        assert!(
            !local_flag(src, "f", name),
            "{name} should not be non-negative"
        );
    }
}

#[test]
fn nonneg_should_propagate_or_constraints_for_bit_and() {
    // GIVEN `BitAnd` locals whose operands start as candidates in Pass 2, with one or both
    // later disqualified
    // WHEN `mir::nonneg::analyze` runs Pass 3 propagation
    // THEN the result stays non-negative while either operand stays valid, and flips to `false`
    // only when both operands are disqualified
    let src = "fn f(p: i64, flag: bool) -> i64 {\n\
        let mut good = 0\n\
        let mut bad1 = 0\n\
        let mut bad2 = 0\n\
        let z_right = good & bad1\n\
        let z_left = bad1 & good\n\
        let z_both = bad1 & bad2\n\
        if flag {\n\
            bad1 = p\n\
            bad2 = p\n\
        }\n\
        good + z_right + z_left + z_both\n\
    }";
    assert!(local_flag(src, "f", "z_right"));
    assert!(local_flag(src, "f", "z_left"));
    assert!(!local_flag(src, "f", "z_both"));
}

#[test]
fn nonneg_should_scale_near_linearly_on_copy_chain() {
    // GIVEN `Add` chains (`v1..vn`, `u1..un`) and `BitAnd` `OrConstraint` locals
    // (`w_i = v_i & u_i`) initialized from `0`, then conditionally disqualified AFTER the chains
    // WHEN `mir::nonneg::analyze` runs Pass 2 and Pass 3 propagation for doubling sizes
    // THEN `v{n}` and `w{n}` are disqualified and `NONNEG_STEPS` grows near-linearly
    assert_near_linear_at(16, |n| {
        let mut src = String::from(
            "fn chain(p: i64, flag: bool) -> i64 {\n\
                let mut v0 = 0\n\
                let mut u0 = 0\n",
        );
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    let v{i} = v{prev} + 1");
            let _ = writeln!(src, "    let u{i} = u{prev} + 1");
            let _ = writeln!(src, "    let w{i} = v{i} & u{i}");
        }
        src.push_str(
            "    if flag {\n\
                v0 = p\n\
                u0 = p\n\
            }\n",
        );
        let _ = writeln!(src, "    v{n} + w{n}\n}}");
        let program = checked(&src);
        let mir = build(&program);
        let f = mir
            .functions
            .iter()
            .find(|f| f.name == "chain")
            .expect("chain should exist");
        NONNEG_STEPS.with(|c| c.set(0));
        let flags = analyze(f, &mir.functions, &program);
        for tail in [format!("v{n}"), format!("w{n}")] {
            let idx = f
                .locals
                .iter()
                .position(|l| l.name.as_deref() == Some(tail.as_str()))
                .unwrap_or_else(|| panic!("no local {tail}"));
            assert!(
                !flags[idx],
                "{tail} should be disqualified by Pass 3 propagation"
            );
        }
        NONNEG_STEPS.with(std::cell::Cell::get)
    });
}
