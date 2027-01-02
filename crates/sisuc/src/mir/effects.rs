//! Effect classification for mir statements, terminators, and borrow chains.
//!
//! `certify`, `drops`, `liveness`, `pairs`, and `params` share these walks so every pass
//! classifies reads, writes, consumes, and borrow roots the same way.

use crate::tir;

use super::{Const, Function, LocalId, Operand, Place, Projection, Rvalue, Statement, Terminator};

/// Whether operands are read before or after the ownership pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MirState {
    /// Before ownership placement: `Use` and `Guarded` act as `Effect::Consume`.
    Lowered,
    /// After ownership placement: `Use` and `Guarded` panic as bugs.
    Placed,
}

/// What a statement does to one local, in the order its operands run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    /// A read that leaves the value in place for a copy or a scalar result.
    Read,
    /// A read of the root of a place that the statement uses in place.
    ReadInPlace,
    /// A whole local read in place where the operand is consumed: an error for a counted one.
    ReadConsumed,
    /// A move.
    Consume,
    Release,
    ScopeRelease,
    Assign,
    /// `b = borrow p`, or a slice that reads the whole local `p` in place.
    AssignBorrowed,
    End,
    /// The root of a place that a `take`, a store or a `make_unique` writes through. It reads
    /// the local in place, as `ReadInPlace` does, and also ends a borrow of it.
    Write,
    /// `free tok`: a token's block is freed if the token holds one.
    Free,
    /// A construction builds into a token's block.
    Reuse,
}

impl Effect {
    /// Whether the effect consumes, assigns or releases the local.
    pub(super) fn kills(self) -> bool {
        match self {
            Effect::Consume
            | Effect::Release
            | Effect::ScopeRelease
            | Effect::Assign
            | Effect::AssignBorrowed
            | Effect::Free
            | Effect::Reuse => true,
            Effect::Read
            | Effect::ReadInPlace
            | Effect::ReadConsumed
            | Effect::End
            | Effect::Write => false,
        }
    }
}

/// Calls `f` with each local `stmt` mentions, its effect, and the place it roots.
/// In `MirState::Lowered`, `Use` and `Guarded` report `Effect::Consume`.
pub(super) fn statement<'a>(
    stmt: &'a Statement,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    match stmt {
        Statement::Assign { dest, value } => {
            rvalue(value, state, f);
            if let Some(dest) = *dest {
                let borrowed = borrowed_place(value).is_some();
                f(
                    dest,
                    if borrowed {
                        Effect::AssignBorrowed
                    } else {
                        Effect::Assign
                    },
                    None,
                );
            }
        }
        Statement::Take { dest, place }
        | Statement::MoveOut { dest, place }
        | Statement::Pop { dest, place } => {
            self::place(place, Effect::Write, state, f);
            f(*dest, Effect::Assign, None);
        }
        Statement::Store {
            place,
            value,
            reuse,
        } => {
            self::place(place, Effect::Write, state, f);
            consumed(value, state, f);
            if let Some(tok) = reuse {
                f(*tok, Effect::Reuse, None);
            }
        }
        Statement::Push { place, value, .. } => {
            self::place(place, Effect::Write, state, f);
            consumed(value, state, f);
        }
        Statement::Release(local) => f(*local, Effect::Release, None),
        Statement::ScopeRelease(local) => f(*local, Effect::ScopeRelease, None),
        Statement::MakeUnique { place, .. } => self::place(place, Effect::Write, state, f),
        Statement::Check(place) => self::place(place, Effect::ReadInPlace, state, f),
        Statement::End(local) => f(*local, Effect::End, None),
        // The places are the scrutinee's own, so the statement reads nothing else.
        Statement::TakeApart {
            scrutinee,
            tokens,
            bindings,
            rest: _,
        } => {
            f(*scrutinee, Effect::Consume, None);
            for (local, _) in tokens.iter().chain(bindings) {
                f(*local, Effect::Assign, None);
            }
        }
        Statement::Free(local) => f(*local, Effect::Free, None),
        Statement::RecordAssert | Statement::Cover(_) => {}
    }
}

/// The place `value` borrows: a `Borrow` place, or the whole local of an unsafe `Slice`.
/// A safe slice releases its base on failure, so it is not a borrow.
pub(super) fn borrowed_place(value: &Rvalue) -> Option<&Place> {
    match value {
        Rvalue::Borrow(place) => Some(place),
        Rvalue::Slice {
            base: Operand::Read(place),
            safe: false,
            ..
        } if place.projections.is_empty() => Some(place),
        Rvalue::Slice { .. }
        | Rvalue::Use(_)
        | Rvalue::Copy(_)
        | Rvalue::CopyStr(_)
        | Rvalue::ByteStr(_)
        | Rvalue::FuncRef { .. }
        | Rvalue::Closure { .. }
        | Rvalue::Unwrap(_)
        | Rvalue::Call { .. }
        | Rvalue::CallValue { .. }
        | Rvalue::Struct { .. }
        | Rvalue::Variant { .. }
        | Rvalue::ArrayLit(_)
        | Rvalue::ArrayFill { .. }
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
        | Rvalue::Dbg { .. } => None,
    }
}

/// The spec's table of operands: a consuming one hands its reference to the receiver.
#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive match over every Rvalue variant"
)]
fn rvalue<'a>(
    value: &'a Rvalue,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    match value {
        // `l = use op` makes `l` own what `op` hands on.
        Rvalue::Use(op)
        | Rvalue::Unwrap(op)
        | Rvalue::Wrap(op)
        | Rvalue::ToAny(op)
        | Rvalue::Trim(op)
        | Rvalue::SetOut { value: op, .. } => {
            consumed(op, state, f);
        }
        Rvalue::Chars(op)
        | Rvalue::Bytes(op)
        | Rvalue::ToBytes { value: op, .. }
        | Rvalue::FromBytes { bytes: op, .. }
        | Rvalue::Words(op)
        | Rvalue::Lines(op)
        | Rvalue::FromChars(op)
        | Rvalue::Len(op)
        | Rvalue::LenWords(op)
        | Rvalue::LenLines(op)
        | Rvalue::Convert { operand: op, .. }
        | Rvalue::Unary { operand: op, .. }
        | Rvalue::Print { operand: op, .. }
        | Rvalue::Dbg { operand: op, .. } => operand(op, state, f),
        Rvalue::MainFailed { lines, left_out } => {
            operand(lines, state, f);
            operand(left_out, state, f);
        }
        Rvalue::File { args, .. } => {
            for op in args {
                operand(op, state, f);
            }
        }
        Rvalue::Copy(place) => self::place(place, Effect::Read, state, f),
        Rvalue::Borrow(place) => self::place(place, Effect::ReadInPlace, state, f),
        Rvalue::CopyStr(_)
        | Rvalue::ByteStr(_)
        | Rvalue::FuncRef { .. }
        | Rvalue::ReadLine
        | Rvalue::Out { .. } => {}
        Rvalue::CallValue {
            callee,
            args,
            modes,
        } => {
            operand(callee, state, f);
            for (op, mode) in args.iter().zip(modes) {
                if *mode == tir::DynArgMode::MoveOnlyRead {
                    operand(op, state, f);
                } else {
                    consumed(op, state, f);
                }
            }
        }
        Rvalue::Closure { captures, .. } => {
            for op in captures {
                consumed(op, state, f);
            }
        }
        // A borrowed argument is read in place, and a move into one hands on nothing: the
        // caller still owns the value after the call.
        Rvalue::Call { args, borrowed, .. } => {
            debug_assert_eq!(
                args.len(),
                borrowed.len(),
                "a call should carry one flag per argument"
            );
            for (op, &borrowed) in args.iter().zip(borrowed) {
                match op {
                    Operand::Move(local) if borrowed => f(*local, Effect::ReadInPlace, None),
                    _ if borrowed => operand(op, state, f),
                    _ => consumed(op, state, f),
                }
            }
        }
        // A `mut` receiver is consumed so `out 0` restores it; otherwise it is read in place.
        Rvalue::DynCall { args, modes, .. } => {
            debug_assert_eq!(
                args.len(),
                modes.len(),
                "a dynamic call should carry one mode per argument"
            );
            if let Some((receiver, rest)) = args.split_first() {
                if modes.first() == Some(&tir::DynArgMode::Mut) {
                    consumed(receiver, state, f);
                } else {
                    operand(receiver, state, f);
                }
                for (op, mode) in rest.iter().zip(&modes[1..]) {
                    if *mode == tir::DynArgMode::MoveOnlyRead {
                        operand(op, state, f);
                    } else {
                        consumed(op, state, f);
                    }
                }
            }
        }
        Rvalue::Variant { args, reuse, .. } | Rvalue::Struct { args, reuse, .. } => {
            for op in args {
                consumed(op, state, f);
            }
            for token in reuse.iter().flatten() {
                f(*token, Effect::Reuse, None);
            }
        }
        Rvalue::ArrayLit(args) => {
            for op in args {
                consumed(op, state, f);
            }
        }
        // An interpolation writes its parts into a new string and keeps none of them.
        Rvalue::Math { operands, .. }
        | Rvalue::Interpolate {
            parts: operands, ..
        } => {
            for op in operands {
                operand(op, state, f);
            }
        }
        Rvalue::ArrayFill { value, len, .. } => {
            consumed(value, state, f);
            operand(len, state, f);
        }
        // The slice takes the base's reference, unless it reads a whole local in place, as pair
        // removal leaves it: then it holds no count. The bounds are numbers.
        Rvalue::Slice {
            base, start, end, ..
        } => {
            if borrowed_place(value).is_some() {
                operand(base, state, f);
            } else {
                consumed(base, state, f);
            }
            for bound in start.iter().chain(end) {
                operand(bound, state, f);
            }
        }
        Rvalue::Concat { lhs, rhs } => {
            consumed(lhs, state, f);
            consumed(rhs, state, f);
        }
        Rvalue::Binary { lhs, rhs, .. }
        | Rvalue::Compare { lhs, rhs, .. }
        | Rvalue::Equal { lhs, rhs, .. } => {
            operand(lhs, state, f);
            operand(rhs, state, f);
        }
    }
}

/// `statement`'s visitor for a terminator.
pub(super) fn terminator<'a>(
    term: &'a Terminator,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    match term {
        Terminator::Branch { cond: op, .. } | Terminator::SwitchValue { operand: op, .. } => {
            operand(op, state, f);
        }
        Terminator::Return(Some(op)) | Terminator::Panic { message: op, .. } => {
            consumed(op, state, f);
        }
        Terminator::AssertPanic { message, sides, .. } => {
            if let Some(op) = message {
                consumed(op, state, f);
            }
            if let Some((lhs, rhs)) = sides {
                operand(lhs, state, f);
                operand(rhs, state, f);
            }
        }
        Terminator::IfPresent { optional, .. } => f(*optional, Effect::Read, None),
        // A presence test reads in place too, and sets no state on either edge.
        Terminator::SwitchTag { place, .. }
        | Terminator::TestPresent { place, .. }
        | Terminator::TestPresentChain { place, .. } => {
            self::place(place, Effect::ReadInPlace, state, f);
        }
        Terminator::Goto(_) | Terminator::Return(None) | Terminator::Unreachable => {}
    }
}

/// Calls `f` with each local `op` mentions, its effect, and the place it roots.
pub(super) fn operand<'a>(
    op: &'a Operand,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    match op {
        Operand::Read(place) => self::place(place, Effect::ReadInPlace, state, f),
        Operand::Move(local) => f(*local, Effect::Consume, None),
        Operand::Use(local) | Operand::Guarded(local) if state == MirState::Lowered => {
            f(*local, Effect::Consume, None);
        }
        Operand::Use(_) | Operand::Guarded(_) => {
            panic!("the ownership pass should leave no `use` and no guard mark")
        }
        Operand::Const(_) => {}
    }
}

/// An operand in a consuming position. Only a move or a copy hands on a reference, so a whole
/// local read in place there hands on one it keeps; a value read through a projection is
/// uncounted, or a copy would have made it owned.
fn consumed<'a>(
    op: &'a Operand,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    match op {
        Operand::Read(place) if place.projections.is_empty() => {
            f(place.local, Effect::ReadConsumed, Some(place));
        }
        Operand::Read(_)
        | Operand::Move(_)
        | Operand::Use(_)
        | Operand::Guarded(_)
        | Operand::Const(_) => operand(op, state, f),
    }
}

/// The root of `place` with `root`'s effect, then each index operand.
fn place<'a>(
    place: &'a Place,
    root: Effect,
    state: MirState,
    f: &mut impl FnMut(LocalId, Effect, Option<&'a Place>),
) {
    f(place.local, root, Some(place));
    for projection in &place.projections {
        if let Projection::Index { index, .. } = projection {
            operand(index, state, f);
        }
    }
}

/// Whether a store of `value` moves a counted reference into its place.
pub(super) fn counted_value(function: &Function, value: &Operand) -> bool {
    match value {
        Operand::Move(local) => function.locals[local.0].counted,
        Operand::Read(place) => {
            place.projections.is_empty() && function.locals[place.local.0].counted
        }
        Operand::Const(Const::None { counted, .. }) => *counted,
        Operand::Const(_) | Operand::Use(_) | Operand::Guarded(_) => false,
    }
}

/// The root of `local`'s borrow chain, when it is a `match` binding: the owners followed from
/// it to a local that is not a binding.
pub(super) fn root(function: &Function, local: LocalId) -> Option<LocalId> {
    let mut root = *function.owners.get(&local)?;
    // A chain is at most as long as the map, so a cycle cannot loop for ever.
    for _ in 0..function.owners.len() {
        match function.owners.get(&root) {
            Some(&owner) => root = owner,
            None => break,
        }
    }
    Some(root)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    fn whole(local: LocalId) -> Place {
        Place {
            local,
            projections: Vec::new(),
            borrow: false,
            guard: false,
        }
    }

    fn collect(stmt: &Statement, state: MirState) -> Vec<(LocalId, Effect)> {
        let mut effects = Vec::new();
        statement(stmt, state, &mut |local, effect, _| {
            effects.push((local, effect));
        });
        effects
    }

    #[test]
    fn effects_should_consume_use_and_guard_operands_in_lowered_mir() {
        for op in [Operand::Use(LocalId(0)), Operand::Guarded(LocalId(0))] {
            let stmt = Statement::Assign {
                dest: Some(LocalId(1)),
                value: Rvalue::Use(op),
            };
            assert_eq!(
                collect(&stmt, MirState::Lowered),
                vec![(LocalId(0), Effect::Consume), (LocalId(1), Effect::Assign)]
            );
        }
    }

    #[test]
    #[should_panic(expected = "the ownership pass should leave no `use` and no guard mark")]
    fn effects_should_panic_on_use_operand_in_placed_mir() {
        let stmt = Statement::Assign {
            dest: Some(LocalId(1)),
            value: Rvalue::Use(Operand::Use(LocalId(0))),
        };
        drop(collect(&stmt, MirState::Placed));
    }

    #[test]
    fn effects_should_visit_reads_before_writes_for_assign_take_and_take_apart() {
        let x = LocalId(0);
        let assign_stmt = Statement::Assign {
            dest: Some(x),
            value: Rvalue::Use(Operand::Use(x)),
        };
        assert_eq!(
            collect(&assign_stmt, MirState::Lowered),
            vec![(x, Effect::Consume), (x, Effect::Assign)]
        );

        let take_stmt = Statement::Take {
            dest: x,
            place: whole(x),
        };
        assert_eq!(
            collect(&take_stmt, MirState::Placed),
            vec![(x, Effect::Write), (x, Effect::Assign)]
        );

        let take_apart_stmt = Statement::TakeApart {
            scrutinee: x,
            tokens: Vec::new(),
            bindings: vec![(x, whole(x))],
            rest: Vec::new(),
        };
        assert_eq!(
            collect(&take_apart_stmt, MirState::Placed),
            vec![(x, Effect::Consume), (x, Effect::Assign)]
        );
    }
}
