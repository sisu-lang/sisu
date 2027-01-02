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

fn find_local(f: &Function, name: &str) -> LocalId {
    LocalId(
        f.locals
            .iter()
            .position(|l| l.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no local {name} in {}", f.name)),
    )
}

#[test]
fn shifts_should_terminate_on_copy_cycle_without_upgrading() {
    // GIVEN two single-def `i64` locals forming a copy cycle `a = b; b = a` in synthetic MIR
    // WHEN `mir::shifts::elide` runs
    // THEN cycle detection returns `None`, leaves the shift checked, and certifies
    let src = "fn f(w: u64, flag: bool) -> u64 {\n\
        let a = 1\n\
        let b = 2\n\
        if flag { w >> a } else { w >> b }\n\
    }";
    let program = checked(src);
    let mut mir = build(&program);
    let f = mir
        .functions
        .iter_mut()
        .find(|f| f.name == "f")
        .expect("f should exist");
    let a = find_local(f, "a");
    let b = find_local(f, "b");
    for block in &mut f.blocks {
        for stmt in &mut block.stmts {
            match stmt {
                Statement::Assign {
                    dest: Some(d),
                    value,
                } if *d == a => {
                    *value = Rvalue::Use(read(b));
                }
                Statement::Assign {
                    dest: Some(d),
                    value,
                } if *d == b => {
                    *value = Rvalue::Use(read(a));
                }
                Statement::Assign {
                    value: Rvalue::Binary { op, .. },
                    ..
                } if *op == BinaryOp::ShrUnchecked => *op = BinaryOp::Shr,
                _ => {}
            }
        }
    }
    let muts: Vec<Vec<bool>> = mir.functions.iter().map(|g| g.muts.clone()).collect();
    let idx = mir
        .functions
        .iter()
        .position(|g| g.name == "f")
        .expect("f should exist");
    elide(&mut mir.functions[idx], &muts, &program);
    let f = &mir.functions[idx];
    assert_eq!(certify_in(f, &mir.functions), Ok(()));
    let mut shifts = Vec::new();
    for block in &f.blocks {
        for stmt in &block.stmts {
            if let Statement::Assign {
                value: Rvalue::Binary { op, .. },
                ..
            } = stmt
                && matches!(op, BinaryOp::Shr | BinaryOp::ShrUnchecked)
            {
                shifts.push(*op);
            }
        }
    }
    assert_eq!(shifts, vec![BinaryOp::Shr, BinaryOp::Shr]);
}

#[test]
fn shifts_should_handle_projected_places_in_source() {
    // GIVEN a struct field shift target, a projected mask operand, and an array element shift
    // WHEN `mir::build` runs `mir::shifts::elide`
    // THEN bounded masks upgrade and the unknown element shift stays checked
    let src = "struct S { k: i64; v: u64 }\n\
    fn f(s: S, arr: [i64], cur: i64) -> u64 {\n\
        let bit = cur & 63\n\
        let r1 = s.v >> bit\n\
        let m_proj = s.k & 63\n\
        let r2 = s.v >> m_proj\n\
        let m_unk = arr[0]\n\
        let r3 = s.v >> m_unk\n\
        r1 + r2 + r3\n\
    }";
    let ops = shift_ops_in(src, "f");
    assert_eq!(
        ops,
        vec![
            BinaryOp::ShrUnchecked,
            BinaryOp::ShrUnchecked,
            BinaryOp::Shr,
        ]
    );
}

#[test]
fn shifts_should_handle_const_mask_and_projected_operands_in_synthetic_mir() {
    // GIVEN synthetic MIR with `m_cc = 63 & 15`, `m_proj = s.k & s.k`, `s.v >> m_cc`, and
    // `s.v >> s.k`
    // WHEN `mir::shifts::elide` runs
    // THEN the constant-constant mask upgrades, projected operands stay checked, and MIR certifies
    let synth_src = "struct S { k: i64; v: u64 }\n\
    fn g(s: S, cur: i64) -> u64 {\n\
        let m_cc = 1\n\
        let m_proj = cur\n\
        let r1 = s.v >> m_cc\n\
        let r2 = s.v >> m_proj\n\
        r1 + r2\n\
    }";
    let program = checked(synth_src);
    let mut mir = build(&program);
    let idx = mir
        .functions
        .iter()
        .position(|g| g.name == "g")
        .expect("g should exist");
    let s = find_local(&mir.functions[idx], "s");
    let m_cc = find_local(&mir.functions[idx], "m_cc");
    let m_proj = find_local(&mir.functions[idx], "m_proj");
    let k_idx = program.structs[0]
        .fields
        .iter()
        .position(|field| field.label.as_deref() == Some("k"))
        .expect("k field should exist");
    let v_idx = program.structs[0]
        .fields
        .iter()
        .position(|field| field.label.as_deref() == Some("v"))
        .expect("v field should exist");
    let s_k = Place {
        local: s,
        projections: vec![Projection::StructField { index: k_idx }],
        borrow: false,
        guard: false,
    };
    let s_v = Place {
        local: s,
        projections: vec![Projection::StructField { index: v_idx }],
        borrow: false,
        guard: false,
    };
    let mut seen_r1 = false;
    for block in &mut mir.functions[idx].blocks {
        for stmt in &mut block.stmts {
            match stmt {
                Statement::Assign {
                    dest: Some(d),
                    value,
                } if *d == m_cc => {
                    *value = Rvalue::Binary {
                        op: BinaryOp::BitAnd,
                        lhs: Operand::Const(Const::Int(63, Type::I64)),
                        rhs: Operand::Const(Const::Int(15, Type::I64)),
                        span: Span::new(0, 0),
                    };
                }
                Statement::Assign {
                    dest: Some(d),
                    value,
                } if *d == m_proj => {
                    *value = Rvalue::Binary {
                        op: BinaryOp::BitAnd,
                        lhs: Operand::Read(s_k.clone()),
                        rhs: Operand::Read(s_k.clone()),
                        span: Span::new(0, 0),
                    };
                }
                Statement::Assign {
                    value: Rvalue::Binary { op, lhs, rhs, .. },
                    ..
                } if matches!(op, BinaryOp::Shr | BinaryOp::ShrUnchecked) => {
                    *op = BinaryOp::Shr;
                    if seen_r1 {
                        *rhs = Operand::Read(s_k.clone());
                    } else {
                        *lhs = Operand::Read(s_v.clone());
                        seen_r1 = true;
                    }
                }
                _ => {}
            }
        }
    }
    let muts: Vec<Vec<bool>> = mir.functions.iter().map(|g| g.muts.clone()).collect();
    elide(&mut mir.functions[idx], &muts, &program);
    let f = &mir.functions[idx];
    assert_eq!(certify_in(f, &mir.functions), Ok(()));
    let mut ops = Vec::new();
    for block in &f.blocks {
        for stmt in &block.stmts {
            if let Statement::Assign {
                value: Rvalue::Binary { op, .. },
                ..
            } = stmt
                && matches!(op, BinaryOp::Shr | BinaryOp::ShrUnchecked)
            {
                ops.push(*op);
            }
        }
    }
    assert_eq!(ops, vec![BinaryOp::ShrUnchecked, BinaryOp::Shr]);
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
