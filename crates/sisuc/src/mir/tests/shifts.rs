use std::fmt::Write;

use super::*;
use crate::mir::certify::certify_in;
use crate::mir::shifts::{SHIFT_ELIDE_STEPS, elide};

fn shift_ops_in(src: &str, name: &str) -> Vec<BinaryOp> {
    let program = checked(src);
    let mir = build(&program);
    let f = mir
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    assert_eq!(certify_in(f, &mir.functions), Ok(()));
    let mut ops = Vec::new();
    for block in &f.blocks {
        for stmt in &block.stmts {
            if let Statement::Assign {
                value: Rvalue::Binary { op, .. },
                ..
            } = stmt
                && matches!(
                    op,
                    BinaryOp::Shl
                        | BinaryOp::ShlUnchecked
                        | BinaryOp::Shr
                        | BinaryOp::ShrUnchecked
                        | BinaryOp::ShrZero
                        | BinaryOp::ShrZeroUnchecked
                )
            {
                ops.push(*op);
            }
        }
    }
    ops
}

#[test]
fn shifts_should_elide_single_def_masked_and_constant_locals() {
    // GIVEN single-def masked locals, copy chains, and constant locals in range
    // WHEN `mir::build` runs `mir::shifts::elide`
    // THEN each shift is upgraded to its unchecked variant and certified
    let src = "fn f(w: u64, x: i64, y: u32, z: u8, cur: i64) -> u64 {\n\
        let bit = cur & 63\n\
        let r1 = w >> bit\n\
        let r2 = x >> bit\n\
        let k = cur & 31\n\
        let r3 = y << k\n\
        let a = cur & 7\n\
        let b = a\n\
        let r4 = z >> b\n\
        let c = 5\n\
        let r5 = x << c\n\
        r1 + u64(wrapping: r2) + u64(r3) + u64(r4) + u64(wrapping: r5)\n\
    }";
    let ops = shift_ops_in(src, "f");
    assert_eq!(
        ops,
        vec![
            BinaryOp::ShrUnchecked,
            BinaryOp::ShrUnchecked,
            BinaryOp::ShlUnchecked,
            BinaryOp::ShrUnchecked,
            BinaryOp::ShlUnchecked,
        ]
    );
}

#[test]
fn shifts_should_keep_checks_for_unsafe_locals() {
    // GIVEN out-of-range masks, negative constants, reassigned locals, parameters, and `mut` args
    // WHEN `mir::build` runs `mir::shifts::elide`
    // THEN every shift stays checked and certified
    let src = "fn clobber(mut v: i64) {\n\
        v = 64\n\
    }\n\
    fn f(w: u64, y: u32, cur: i64, p: i64) -> u64 {\n\
        let wide = cur & 64\n\
        let r1 = w >> wide\n\
        let wide32 = cur & 32\n\
        let r2 = y << wide32\n\
        let neg = -1\n\
        let r3 = w >> neg\n\
        let mut reassigned = cur & 63\n\
        reassigned = 64\n\
        let r4 = w >> reassigned\n\
        let r5 = w >> p\n\
        let mut mutated = cur & 63\n\
        clobber(mut mutated)\n\
        let r6 = w >> mutated\n\
        r1 + u64(r2) + r3 + r4 + r5 + r6\n\
    }";
    let ops = shift_ops_in(src, "f");
    assert_eq!(
        ops,
        vec![
            BinaryOp::Shr,
            BinaryOp::Shl,
            BinaryOp::Shr,
            BinaryOp::Shr,
            BinaryOp::Shr,
            BinaryOp::Shr,
        ]
    );
}

#[test]
fn shifts_should_scale_near_linearly_on_long_copy_chain() {
    // GIVEN a chain of `n` single-def locals copying a masked value into a shift
    // WHEN `mir::shifts::elide` runs for doubling sizes
    // THEN `SHIFT_ELIDE_STEPS` grows near-linearly
    assert_near_linear_at(16, |n| {
        let mut src = String::from("fn chain(w: u64, cur: i64) -> u64 {\n    let v0 = cur & 63\n");
        for i in 1..=n {
            let prev = i - 1;
            let _ = writeln!(src, "    let v{i} = v{prev}");
        }
        let _ = writeln!(src, "    w >> v{n}\n}}");
        let program = checked(&src);
        let mut mir = build(&program);
        let muts: Vec<Vec<bool>> = mir.functions.iter().map(|f| f.muts.clone()).collect();
        let f = mir
            .functions
            .iter_mut()
            .find(|f| f.name == "chain")
            .expect("chain should exist");
        SHIFT_ELIDE_STEPS.with(|c| c.set(0));
        elide(f, &muts, &program);
        SHIFT_ELIDE_STEPS.with(std::cell::Cell::get)
    });
}
