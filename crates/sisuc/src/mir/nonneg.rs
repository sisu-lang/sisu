//! Linear-time monotone analysis finding `i64` locals that can never hold a negative value.
//!
//! Each candidate starts `true` only when it is a non-parameter, non-captured `i64` local with at
//! least one `Statement::Assign` write and no indirect or mutating write. A worklist propagates
//! `true -> false` along reverse-dependency edges, visiting each local and edge at most once.
//!
//! Sisu enforces definite assignment, so every reachable read follows a base-case write.
//! Optimistic `true -> false` propagation is therefore sound for loop counters initialized to
//! `0` and updated with checked `i += k` (`k >= 0`).

#[cfg(test)]
use std::cell::Cell;

use super::{
    BinaryOp, Const, Function, LocalId, MathOp, Operand, Rvalue, Statement, Terminator, Type,
};
use crate::tir::{self, DynArgMode};

#[cfg(test)]
thread_local! {
    /// Counts statements visited and worklist edges checked inside `analyze`.
    pub(crate) static NONNEG_STEPS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn bump_steps() {
    NONNEG_STEPS.with(|c| c.set(c.get() + 1));
}

#[cfg(not(test))]
fn bump_steps() {}

/// A `BitAnd(a, b)` constraint that keeps `dest` non-negative while at least one of `a` or `b`
/// remains non-negative.
struct OrConstraint {
    dest: LocalId,
    a: LocalId,
    b: LocalId,
}

/// Returns a bit-vector indexed by `LocalId` where `true` guarantees every runtime value read from
/// that local is in `0..=i64::MAX`.
pub(crate) fn analyze(f: &Function, functions: &[Function], program: &tir::Program) -> Vec<bool> {
    let n = f.locals.len();
    let mut candidate = vec![false; n];
    for (i, local) in f.locals.iter().enumerate().skip(f.params) {
        candidate[i] = local.ty == Type::I64;
    }
    for slot in &f.env {
        candidate[slot.local.0] = false;
    }

    let mut assigned = vec![false; n];
    // Pass 1: record assignments and disqualify indirect or mutating writes.
    for block in &f.blocks {
        for stmt in &block.stmts {
            bump_steps();
            mark_writes_with(
                stmt,
                |id| functions[id.0].muts.as_slice(),
                &mut candidate,
                &mut assigned,
            );
        }
        check_terminator(&block.term);
    }
    for i in 0..n {
        if !assigned[i] {
            candidate[i] = false;
        }
    }

    let mut and_deps: Vec<Vec<LocalId>> = vec![Vec::new(); n];
    let mut or_deps: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut or_constraints: Vec<OrConstraint> = Vec::new();
    let mut queue: Vec<LocalId> = Vec::new();

    // Pass 2: constrain each still-candidate local from every `Assign` targeting it.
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
            if !candidate[dest.0] {
                continue;
            }
            constrain_assign(
                f,
                program,
                *dest,
                value,
                &mut candidate,
                &mut and_deps,
                &mut or_deps,
                &mut or_constraints,
                &mut queue,
            );
        }
    }

    // Pass 3: monotone `true -> false` propagation over reverse-dependency edges.
    while let Some(bad) = queue.pop() {
        for &dep in &and_deps[bad.0] {
            bump_steps();
            disqualify(dep, &mut candidate, &mut queue);
        }
        for &idx in &or_deps[bad.0] {
            bump_steps();
            let c = &or_constraints[idx];
            if !candidate[c.a.0] && !candidate[c.b.0] {
                disqualify(c.dest, &mut candidate, &mut queue);
            }
        }
    }

    candidate
}

fn disqualify(local: LocalId, candidate: &mut [bool], queue: &mut Vec<LocalId>) {
    if candidate[local.0] {
        candidate[local.0] = false;
        queue.push(local);
    }
}

fn disqualify_arg_root(arg: &Operand, candidate: &mut [bool]) {
    if let Some(local) = whole_or_root_local(arg) {
        candidate[local.0] = false;
    }
}

fn whole_or_root_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Const(_) => None,
        Operand::Read(p) => Some(p.local),
        Operand::Move(l) | Operand::Use(l) | Operand::Guarded(l) => Some(*l),
    }
}

#[derive(Clone, Copy)]
enum OperandKind {
    NonNegConst,
    Local(LocalId),
    Unknown,
}

fn classify_operand(op: &Operand) -> OperandKind {
    match op {
        Operand::Const(Const::Int(c, _)) if *c >= 0 => OperandKind::NonNegConst,
        Operand::Read(p) if p.projections.is_empty() => OperandKind::Local(p.local),
        Operand::Move(l) | Operand::Use(l) | Operand::Guarded(l) => OperandKind::Local(*l),
        Operand::Const(_) | Operand::Read(_) => OperandKind::Unknown,
    }
}

pub(super) fn operand_type(locals: &[super::Local], program: &tir::Program, op: &Operand) -> Type {
    match op {
        Operand::Const(Const::Int(_, ty) | Const::Float(_, ty) | Const::None { ty, .. }) => *ty,
        Operand::Const(Const::Bool(_)) => Type::BOOL,
        Operand::Const(Const::Char(_)) => Type::CHAR,
        Operand::Const(Const::Str(_)) => Type::STRING,
        Operand::Const(Const::Unit) => Type::UNIT,
        Operand::Move(l) | Operand::Use(l) | Operand::Guarded(l) => locals[l.0].ty,
        Operand::Read(place) => {
            let mut ty = locals[place.local.0].ty;
            for proj in &place.projections {
                ty = proj.projected(program, ty);
            }
            ty
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
pub(super) fn mark_writes_with<'a>(
    stmt: &Statement,
    muts_of: impl Fn(tir::FuncId) -> &'a [bool],
    candidate: &mut [bool],
    assigned: &mut [bool],
) {
    match stmt {
        Statement::Assign { dest, value } => {
            if let Some(d) = dest {
                assigned[d.0] = true;
            }
            mark_rvalue_mut_args(value, muts_of, candidate);
        }
        Statement::Take { dest, place }
        | Statement::MoveOut { dest, place }
        | Statement::Pop { dest, place } => {
            candidate[dest.0] = false;
            candidate[place.local.0] = false;
        }
        Statement::Store { place, .. } | Statement::Push { place, .. } => {
            candidate[place.local.0] = false;
        }
        Statement::TakeApart {
            tokens, bindings, ..
        } => {
            for &(local, _) in tokens.iter().chain(bindings.iter()) {
                candidate[local.0] = false;
            }
        }
        Statement::MakeUnique { .. }
        | Statement::Release(_)
        | Statement::ScopeRelease(_)
        | Statement::Check(_)
        | Statement::End(_)
        | Statement::Free(_)
        | Statement::RecordAssert
        | Statement::Cover(_) => {}
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
fn mark_rvalue_mut_args<'a>(
    value: &Rvalue,
    muts_of: impl Fn(tir::FuncId) -> &'a [bool],
    candidate: &mut [bool],
) {
    match value {
        Rvalue::Call { func, args, .. } => {
            let muts = muts_of(*func);
            for (k, arg) in args.iter().enumerate() {
                if muts.get(k).copied().unwrap_or(false) {
                    disqualify_arg_root(arg, candidate);
                }
            }
        }
        Rvalue::DynCall { args, modes, .. } | Rvalue::CallValue { args, modes, .. } => {
            for (k, arg) in args.iter().enumerate() {
                if modes.get(k) == Some(&DynArgMode::Mut) {
                    disqualify_arg_root(arg, candidate);
                }
            }
        }
        Rvalue::Use(_)
        | Rvalue::Copy(_)
        | Rvalue::CopyStr(_)
        | Rvalue::ByteStr(_)
        | Rvalue::FuncRef { .. }
        | Rvalue::Closure { .. }
        | Rvalue::Borrow(_)
        | Rvalue::Unwrap(_)
        | Rvalue::Struct { .. }
        | Rvalue::Variant { .. }
        | Rvalue::ArrayLit(_)
        | Rvalue::ArrayFill { .. }
        | Rvalue::Slice { .. }
        | Rvalue::Wrap(_)
        | Rvalue::ToAny(_)
        | Rvalue::Trim(_)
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
        | Rvalue::Len(_)
        | Rvalue::LenWords(_)
        | Rvalue::LenLines(_)
        | Rvalue::Convert { .. }
        | Rvalue::Math { .. }
        | Rvalue::Unary { .. }
        | Rvalue::Binary { .. }
        | Rvalue::Compare { .. }
        | Rvalue::Equal { .. }
        | Rvalue::Print { .. }
        | Rvalue::Dbg { .. } => {}
    }
}

/// Guards that no `Terminator` variant silently gains local writes in the future.
#[deny(clippy::wildcard_enum_match_arm)]
pub(super) fn check_terminator(term: &Terminator) {
    match term {
        Terminator::Goto(_)
        | Terminator::Branch { .. }
        | Terminator::IfPresent { .. }
        | Terminator::SwitchTag { .. }
        | Terminator::TestPresent { .. }
        | Terminator::TestPresentChain { .. }
        | Terminator::SwitchValue { .. }
        | Terminator::Return(_)
        | Terminator::Panic { .. }
        | Terminator::AssertPanic { .. }
        | Terminator::Unreachable => {}
    }
}

fn require_non_neg(
    dest: LocalId,
    op: &Operand,
    candidate: &mut [bool],
    and_deps: &mut [Vec<LocalId>],
    queue: &mut Vec<LocalId>,
) {
    match classify_operand(op) {
        OperandKind::NonNegConst => {}
        OperandKind::Local(src) if candidate[src.0] => and_deps[src.0].push(dest),
        OperandKind::Local(_) | OperandKind::Unknown => disqualify(dest, candidate, queue),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes the monotone worklist state directly without allocating a wrapper struct"
)]
#[deny(clippy::wildcard_enum_match_arm)]
fn constrain_assign(
    f: &Function,
    program: &tir::Program,
    dest: LocalId,
    value: &Rvalue,
    candidate: &mut [bool],
    and_deps: &mut [Vec<LocalId>],
    or_deps: &mut [Vec<usize>],
    or_constraints: &mut Vec<OrConstraint>,
    queue: &mut Vec<LocalId>,
) {
    match value {
        Rvalue::Len(_) | Rvalue::LenWords(_) | Rvalue::LenLines(_) => {}
        Rvalue::Use(op) => require_non_neg(dest, op, candidate, and_deps, queue),
        Rvalue::Binary { op, lhs, rhs, .. } => constrain_binary(
            dest,
            *op,
            lhs,
            rhs,
            candidate,
            and_deps,
            or_deps,
            or_constraints,
            queue,
        ),
        Rvalue::Convert { operand, wrapping } => {
            let from = operand_type(&f.locals, program, operand);
            let zero_extended = !*wrapping
                && (from == Type::CHAR
                    || from
                        .int_type()
                        .is_some_and(|int_ty| !int_ty.is_signed() && int_ty.bytes() < 8));
            if !zero_extended {
                disqualify(dest, candidate, queue);
            }
        }
        Rvalue::Math { op, .. } => {
            if !math_op_is_bit_count(*op) {
                disqualify(dest, candidate, queue);
            }
        }
        Rvalue::Copy(_)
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
        | Rvalue::Unary { .. }
        | Rvalue::Compare { .. }
        | Rvalue::Equal { .. }
        | Rvalue::Print { .. }
        | Rvalue::Dbg { .. } => disqualify(dest, candidate, queue),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes the monotone worklist state directly without allocating a wrapper struct"
)]
#[deny(clippy::wildcard_enum_match_arm)]
fn constrain_binary(
    dest: LocalId,
    op: BinaryOp,
    lhs: &Operand,
    rhs: &Operand,
    candidate: &mut [bool],
    and_deps: &mut [Vec<LocalId>],
    or_deps: &mut [Vec<usize>],
    or_constraints: &mut Vec<OrConstraint>,
    queue: &mut Vec<LocalId>,
) {
    match op {
        BinaryOp::Add
        | BinaryOp::AddUnchecked
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::Rem
        | BinaryOp::BitOr
        | BinaryOp::BitXor => {
            require_non_neg(dest, lhs, candidate, and_deps, queue);
            if candidate[dest.0] {
                require_non_neg(dest, rhs, candidate, and_deps, queue);
            }
        }
        BinaryOp::BitAnd => match (classify_operand(lhs), classify_operand(rhs)) {
            (OperandKind::NonNegConst, _) | (_, OperandKind::NonNegConst) => {}
            (OperandKind::Local(a), OperandKind::Local(b)) => {
                match (candidate[a.0], candidate[b.0]) {
                    (true, true) => {
                        let idx = or_constraints.len();
                        or_constraints.push(OrConstraint { dest, a, b });
                        or_deps[a.0].push(idx);
                        or_deps[b.0].push(idx);
                    }
                    (true, false) => and_deps[a.0].push(dest),
                    (false, true) => and_deps[b.0].push(dest),
                    (false, false) => disqualify(dest, candidate, queue),
                }
            }
            (OperandKind::Local(a), OperandKind::Unknown)
            | (OperandKind::Unknown, OperandKind::Local(a)) => {
                if candidate[a.0] {
                    and_deps[a.0].push(dest);
                } else {
                    disqualify(dest, candidate, queue);
                }
            }
            (OperandKind::Unknown, OperandKind::Unknown) => disqualify(dest, candidate, queue),
        },
        BinaryOp::Shr | BinaryOp::ShrUnchecked | BinaryOp::ShrZero | BinaryOp::ShrZeroUnchecked => {
            require_non_neg(dest, lhs, candidate, and_deps, queue);
        }
        BinaryOp::Sub | BinaryOp::Shl | BinaryOp::ShlUnchecked | BinaryOp::And | BinaryOp::Or => {
            disqualify(dest, candidate, queue);
        }
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
const fn math_op_is_bit_count(op: MathOp) -> bool {
    match op {
        MathOp::CountOnes
        | MathOp::LeadingZeros
        | MathOp::TrailingZeros
        | MathOp::CountZeros
        | MathOp::LeadingOnes
        | MathOp::TrailingOnes => true,
        MathOp::Abs
        | MathOp::Sqrt
        | MathOp::Floor
        | MathOp::Ceil
        | MathOp::Trunc
        | MathOp::Round
        | MathOp::Sin
        | MathOp::Cos
        | MathOp::Tan
        | MathOp::Asin
        | MathOp::Acos
        | MathOp::Atan
        | MathOp::Atan2
        | MathOp::Exp
        | MathOp::Ln
        | MathOp::Log10
        | MathOp::Log2
        | MathOp::Pow
        | MathOp::Hypot
        | MathOp::Min
        | MathOp::Max
        | MathOp::Clamp
        | MathOp::IsNan
        | MathOp::IsFinite
        | MathOp::IsInfinite
        | MathOp::RotateLeft
        | MathOp::RotateRight
        | MathOp::WrappingAdd
        | MathOp::WrappingSub
        | MathOp::WrappingMul
        | MathOp::CheckedAdd
        | MathOp::CheckedSub
        | MathOp::CheckedMul
        | MathOp::CheckedDiv
        | MathOp::CheckedRem
        | MathOp::CheckedShl
        | MathOp::CheckedShr
        | MathOp::CheckedNeg
        | MathOp::CheckedAbs
        | MathOp::SaturatingAdd
        | MathOp::SaturatingSub
        | MathOp::SaturatingMul
        | MathOp::SaturatingNeg
        | MathOp::SaturatingAbs
        | MathOp::WrappingNeg
        | MathOp::WrappingAbs
        | MathOp::WrappingShl
        | MathOp::WrappingShr
        | MathOp::SwapBytes
        | MathOp::ReverseBits
        | MathOp::ToBits
        | MathOp::FromBits => false,
    }
}
