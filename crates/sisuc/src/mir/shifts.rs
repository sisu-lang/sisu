//! Linear-time MIR pass that upgrades shifts by single-def masked or constant locals.
//!
//! Each candidate is a non-parameter, non-captured `i64` local with exactly one `Assign` write
//! and no indirect or mutating write. Memoized resolution computes a sound non-negative upper
//! bound (`0..=bound`) for constants, copies, and `BitAnd` masks, terminating cycles in `O(1)`.
//! When `0 <= bound < width(lhs)`, `Shl`, `Shr`, and `ShrZero` become unchecked.

#[cfg(test)]
use std::cell::Cell;

use super::nonneg::{check_terminator, mark_writes_with, operand_type};
use super::{BinaryOp, Const, Function, LocalId, Operand, Rvalue, Statement, Type};
use crate::tir;

#[cfg(test)]
thread_local! {
    /// Counts statements visited and memoized definitions resolved inside `elide`.
    pub(crate) static SHIFT_ELIDE_STEPS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn bump_steps() {
    SHIFT_ELIDE_STEPS.with(|c| c.set(c.get() + 1));
}

#[cfg(not(test))]
fn bump_steps() {}

#[derive(Clone, Copy)]
enum OperandRef {
    Const(i128),
    Local(LocalId),
    Other,
}

#[derive(Clone, Copy)]
enum Def {
    Const(i128),
    Copy(LocalId),
    Mask(OperandRef, OperandRef),
}

#[derive(Clone, Copy)]
enum ResolveState {
    Unvisited,
    Visiting,
    Done(Option<i128>),
}

/// Upgrades `Shl`, `Shr`, and `ShrZero` whose right operand is a single-def `i64` local proven
/// to lie in `0..width(lhs)`.
pub(crate) fn elide(f: &mut Function, muts: &[Vec<bool>], program: &tir::Program) {
    let n = f.locals.len();
    let mut eligible = vec![false; n];
    for (i, local) in f.locals.iter().enumerate().skip(f.params) {
        eligible[i] = local.ty == Type::I64;
    }
    for slot in &f.env {
        eligible[slot.local.0] = false;
    }

    let mut writes = vec![0u32; n];
    let mut dummy_assigned = vec![false; n];
    for block in &f.blocks {
        for stmt in &block.stmts {
            bump_steps();
            if let Statement::Assign {
                dest: Some(dest), ..
            } = stmt
            {
                writes[dest.0] = writes[dest.0].saturating_add(1);
            }
            mark_writes_with(
                stmt,
                |id| muts[id.0].as_slice(),
                &mut eligible,
                &mut dummy_assigned,
            );
        }
        check_terminator(&block.term);
    }
    for i in 0..n {
        if writes[i] != 1 {
            eligible[i] = false;
        }
    }

    let mut defs: Vec<Option<Def>> = vec![None; n];
    for block in &f.blocks {
        for stmt in &block.stmts {
            bump_steps();
            let Statement::Assign {
                dest: Some(dest),
                value,
            } = stmt
            else {
                continue;
            };
            if !eligible[dest.0] {
                continue;
            }
            defs[dest.0] = def_of(value);
        }
    }

    let mut state = vec![ResolveState::Unvisited; n];
    for (i, &is_eligible) in eligible.iter().enumerate() {
        if is_eligible {
            let _ = resolve_local(LocalId(i), &defs, &mut state);
        }
    }

    for block in &mut f.blocks {
        for stmt in &mut block.stmts {
            bump_steps();
            let Statement::Assign {
                value: Rvalue::Binary { op, lhs, rhs, .. },
                ..
            } = stmt
            else {
                continue;
            };
            let Some(unchecked) = unchecked_shift(*op) else {
                continue;
            };
            let Some(width) = operand_type(&f.locals, program, lhs)
                .int_type()
                .map(|int_ty| i128::from(int_ty.bytes() * 8))
            else {
                continue;
            };
            let Some(bound) = operand_bound(rhs, &state) else {
                continue;
            };
            if (0..width).contains(&bound) {
                *op = unchecked;
            }
        }
    }
}

fn operand_ref(op: &Operand) -> OperandRef {
    match op {
        Operand::Const(Const::Int(c, _)) => OperandRef::Const(i128::from(*c)),
        Operand::Read(p) if p.projections.is_empty() => OperandRef::Local(p.local),
        Operand::Move(l) | Operand::Use(l) | Operand::Guarded(l) => OperandRef::Local(*l),
        Operand::Const(_) | Operand::Read(_) => OperandRef::Other,
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
fn def_of(value: &Rvalue) -> Option<Def> {
    match value {
        Rvalue::Use(op) => match operand_ref(op) {
            OperandRef::Const(c) => Some(Def::Const(c)),
            OperandRef::Local(src) => Some(Def::Copy(src)),
            OperandRef::Other => None,
        },
        Rvalue::Binary {
            op: BinaryOp::BitAnd,
            lhs,
            rhs,
            ..
        } => Some(Def::Mask(operand_ref(lhs), operand_ref(rhs))),
        Rvalue::Binary {
            op:
                BinaryOp::Add
                | BinaryOp::AddUnchecked
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::Rem
                | BinaryOp::And
                | BinaryOp::Or
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Shl
                | BinaryOp::ShlUnchecked
                | BinaryOp::Shr
                | BinaryOp::ShrUnchecked
                | BinaryOp::ShrZero
                | BinaryOp::ShrZeroUnchecked,
            ..
        }
        | Rvalue::Copy(_)
        | Rvalue::CopyStr(_)
        | Rvalue::ByteStr(_)
        | Rvalue::FuncRef { .. }
        | Rvalue::Closure { .. }
        | Rvalue::CallValue { .. }
        | Rvalue::Borrow(_)
        | Rvalue::Unwrap(_)
        | Rvalue::Call { .. }
        | Rvalue::Struct { .. }
        | Rvalue::Variant { .. }
        | Rvalue::ArrayLit(_)
        | Rvalue::ArrayFill { .. }
        | Rvalue::Slice { .. }
        | Rvalue::Wrap(_)
        | Rvalue::ToAny(_)
        | Rvalue::Trim(_)
        | Rvalue::DynCall { .. }
        | Rvalue::Concat { .. }
        | Rvalue::Interpolate { .. }
        | Rvalue::ReadLine
        | Rvalue::MainFailed { .. }
        | Rvalue::Out { .. }
        | Rvalue::SetOut { .. }
        | Rvalue::Chars(_)
        | Rvalue::Bytes(_)
        | Rvalue::ToBytes { .. }
        | Rvalue::FromBytes { .. }
        | Rvalue::Words(_)
        | Rvalue::Lines(_)
        | Rvalue::File { .. }
        | Rvalue::FromChars(_)
        | Rvalue::LenLines(_)
        | Rvalue::Len(_)
        | Rvalue::LenWords(_)
        | Rvalue::Convert { .. }
        | Rvalue::Math { .. }
        | Rvalue::Unary { .. }
        | Rvalue::Compare { .. }
        | Rvalue::Equal { .. }
        | Rvalue::Print { .. }
        | Rvalue::Dbg { .. } => None,
    }
}

fn resolve_local(local: LocalId, defs: &[Option<Def>], state: &mut [ResolveState]) -> Option<i128> {
    bump_steps();
    match state[local.0] {
        ResolveState::Done(res) => return res,
        ResolveState::Visiting => {
            state[local.0] = ResolveState::Done(None);
            return None;
        }
        ResolveState::Unvisited => {}
    }
    state[local.0] = ResolveState::Visiting;
    let res = match defs[local.0] {
        None => None,
        Some(Def::Const(c)) => (c >= 0).then_some(c),
        Some(Def::Copy(src)) => resolve_local(src, defs, state),
        Some(Def::Mask(lhs, rhs)) => {
            let l = resolve_ref(lhs, defs, state);
            let r = resolve_ref(rhs, defs, state);
            match (l, r) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }
    };
    state[local.0] = ResolveState::Done(res);
    res
}

fn resolve_ref(op: OperandRef, defs: &[Option<Def>], state: &mut [ResolveState]) -> Option<i128> {
    match op {
        OperandRef::Const(c) => (c >= 0).then_some(c),
        OperandRef::Local(src) => resolve_local(src, defs, state),
        OperandRef::Other => None,
    }
}

fn operand_bound(op: &Operand, state: &[ResolveState]) -> Option<i128> {
    match operand_ref(op) {
        OperandRef::Const(c) => (c >= 0).then_some(c),
        OperandRef::Local(src) => match state[src.0] {
            ResolveState::Done(res) => res,
            ResolveState::Unvisited | ResolveState::Visiting => None,
        },
        OperandRef::Other => None,
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
const fn unchecked_shift(op: BinaryOp) -> Option<BinaryOp> {
    match op {
        BinaryOp::Shl => Some(BinaryOp::ShlUnchecked),
        BinaryOp::Shr => Some(BinaryOp::ShrUnchecked),
        BinaryOp::ShrZero => Some(BinaryOp::ShrZeroUnchecked),
        BinaryOp::Add
        | BinaryOp::AddUnchecked
        | BinaryOp::Sub
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::Rem
        | BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::BitAnd
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::ShlUnchecked
        | BinaryOp::ShrUnchecked
        | BinaryOp::ShrZeroUnchecked => None,
    }
}
