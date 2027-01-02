//! The ownership pass: it turns each `use`, borrow site and guard mark that lowering left into
//! a move, a copy or an in-place read, by liveness after the statement.
//!
//! - `use x` moves `x` when `x` is not live after the statement, and otherwise reads a copy:
//!   `t = copy x` before the statement, which then moves `t`. In `l = use x` it becomes
//!   `l = move x` or `l = copy x`.
//! - A borrow site reads its root in place when the root is live after the statement. When it
//!   is not, `t = move x` comes before the statement, the place reads `t`, and `release t`
//!   follows: the statement owns the root's value, and releases it. A statement moves a root
//!   once, whatever the number of its borrow sites of that root.
//! - A guard mark, on a `use` of a `match` binding or a borrow site rooted at one, is a read
//!   of a borrowed binding: a copy or an in-place read, whatever liveness says. A `use` of a
//!   borrowed parameter, or a borrow site rooted at one, is read the same way: the pass never
//!   moves a borrowed parameter.

use std::mem;

use super::liveness::{Liveness, liveness};
use super::{
    BlockId, Function, Local, LocalId, Operand, Place, Projection, Rvalue, Statement, Terminator,
};

/// Places the copies, moves and releases of `function`: no `use`, borrow site or guard mark is
/// left.
pub(super) fn place(function: &mut Function) {
    let live = liveness(function);
    let env_mask = function.env_mask();
    let mut placer = Placer {
        live: &live,
        borrowed: &function.borrowed,
        env_mask: env_mask.as_deref(),
        locals: &mut function.locals,
        at: (BlockId(0), 0),
        out: Vec::new(),
        after: Vec::new(),
        moved: Vec::new(),
        touched: Vec::new(),
    };
    for (b, block) in function.blocks.iter_mut().enumerate() {
        // The terminator's position is the block's length as lowered.
        let len = block.stmts.len();
        let mut stmts = mem::take(&mut block.stmts)
            .into_iter()
            .enumerate()
            .peekable();
        placer.out = Vec::with_capacity(len);
        while let Some((i, mut stmt)) = stmts.next() {
            // A counted field store's `take` and store read one borrow site, lowered as two
            // copies of one place: the store decides it, and the `take` follows.
            let mut store = match (&stmt, stmts.peek()) {
                (Statement::Take { place, .. }, next) if place.borrow => {
                    debug_assert!(
                        matches!(next, Some((_, Statement::Store { place: to, .. })) if to == place),
                        "a borrowed take should be followed by the store to its place: lowering's \
                         store() emits them together"
                    );
                    stmts.next()
                }
                _ => None,
            };
            placer.at = (BlockId(b), store.as_ref().map_or(i, |(j, _)| *j));
            placer.statement(&mut stmt);
            if let Some((_, Statement::Store { place: to, .. })) = &mut store
                && let Statement::Take { place, .. } = &stmt
            {
                to.clone_from(place);
            }
            placer.out.push(stmt);
            if let Some((_, mut store)) = store {
                placer.statement(&mut store);
                placer.out.push(store);
            }
            placer.out.append(&mut placer.after);
            placer.end_statement();
        }
        placer.at = (BlockId(b), len);
        placer.terminator(&mut block.term);
        debug_assert!(
            placer.after.is_empty(),
            "a terminator should have no borrow site to release after"
        );
        debug_assert!(
            placer.touched.is_empty(),
            "a terminator should move no borrow-site root"
        );
        block.stmts = mem::take(&mut placer.out);
    }
}

struct Placer<'a> {
    live: &'a Liveness,
    /// `Function::borrowed`.
    borrowed: &'a [bool],
    /// Borrowed closure environment slots, allocated only for capturing closures.
    env_mask: Option<&'a [bool]>,
    locals: &'a mut Vec<Local>,
    /// The statement being placed, as lowering left the block.
    at: (BlockId, usize),
    /// The block's statements so far.
    out: Vec<Statement>,
    /// What goes right after the statement: the releases of its moved borrow-site roots.
    after: Vec<Statement>,
    /// The temporary that this statement moved each borrow-site root into, indexed by the root.
    /// It grows as the pass meets a root.
    moved: Vec<Option<LocalId>>,
    /// The roots with an entry in `moved`, so that the end of the statement clears only those.
    touched: Vec<LocalId>,
}

impl Placer<'_> {
    fn statement(&mut self, stmt: &mut Statement) {
        match stmt {
            Statement::Assign { value, .. } => self.rvalue(value),
            Statement::Take { place, .. }
            | Statement::MoveOut { place, .. }
            | Statement::Pop { place, .. }
            | Statement::MakeUnique { place, .. }
            | Statement::Check(place) => self.place(place),
            Statement::Store { place, value, .. } | Statement::Push { place, value, .. } => {
                self.place(place);
                self.operand(value);
            }
            // A take-apart's places are its scrutinee's own, read where it consumes it.
            Statement::Release(_)
            | Statement::ScopeRelease(_)
            | Statement::End(_)
            | Statement::TakeApart { .. }
            | Statement::Free(_)
            | Statement::RecordAssert
            | Statement::Cover(_) => {}
        }
    }

    fn rvalue(&mut self, value: &mut Rvalue) {
        match value {
            // `l = use x` needs no temporary.
            Rvalue::Use(Operand::Use(local) | Operand::Guarded(local)) => {
                let local = *local;
                let guarded = matches!(value, Rvalue::Use(Operand::Guarded(_)));
                *value = if self.keeps(local, guarded) {
                    Rvalue::Copy(whole(local))
                } else {
                    Rvalue::Use(Operand::Move(local))
                };
            }
            Rvalue::Use(op)
            | Rvalue::Unwrap(op)
            | Rvalue::Wrap(op)
            | Rvalue::ToAny(op)
            | Rvalue::Trim(op)
            | Rvalue::SetOut { value: op, .. }
            | Rvalue::Chars(op)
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
            | Rvalue::Dbg { operand: op, .. } => self.operand(op),
            Rvalue::MainFailed { lines, left_out } => {
                self.operand(lines);
                self.operand(left_out);
            }
            Rvalue::Copy(place) | Rvalue::Borrow(place) => self.place(place),
            Rvalue::CopyStr(_)
            | Rvalue::ByteStr(_)
            | Rvalue::FuncRef { .. }
            | Rvalue::ReadLine
            | Rvalue::Out { .. } => {}
            Rvalue::CallValue { callee, args, .. } => {
                self.operand(callee);
                for op in args {
                    self.operand(op);
                }
            }
            Rvalue::Call { args, .. }
            | Rvalue::Closure { captures: args, .. }
            | Rvalue::DynCall { args, .. }
            | Rvalue::Struct { args, .. }
            | Rvalue::Variant { args, .. }
            | Rvalue::File { args, .. }
            | Rvalue::ArrayLit(args)
            | Rvalue::Interpolate { parts: args, .. }
            | Rvalue::Math { operands: args, .. } => {
                for op in args {
                    self.operand(op);
                }
            }
            Rvalue::Slice {
                base, start, end, ..
            } => {
                self.operand(base);
                for bound in start.iter_mut().chain(end) {
                    self.operand(bound);
                }
            }
            Rvalue::ArrayFill {
                value: lhs,
                len: rhs,
                ..
            }
            | Rvalue::Concat { lhs, rhs }
            | Rvalue::Binary { lhs, rhs, .. }
            | Rvalue::Compare { lhs, rhs, .. }
            | Rvalue::Equal { lhs, rhs, .. } => {
                self.operand(lhs);
                self.operand(rhs);
            }
        }
    }

    fn terminator(&mut self, term: &mut Terminator) {
        match term {
            Terminator::Branch { cond: op, .. }
            | Terminator::SwitchValue { operand: op, .. }
            | Terminator::Return(Some(op))
            | Terminator::Panic { message: op, .. } => self.operand(op),
            Terminator::AssertPanic { message, sides, .. } => {
                if let Some(op) = message {
                    self.operand(op);
                }
                if let Some((lhs, rhs)) = sides {
                    self.operand(lhs);
                    self.operand(rhs);
                }
            }
            Terminator::SwitchTag { place, .. }
            | Terminator::TestPresent { place, .. }
            | Terminator::TestPresentChain { place, .. } => {
                self.place(place);
            }
            Terminator::Goto(_)
            | Terminator::IfPresent { .. }
            | Terminator::Return(None)
            | Terminator::Unreachable => {}
        }
    }

    /// Whether `local` stays put: a `use` of it reads a copy, and a borrow site rooted at it
    /// reads it in place. Always for a guard binding or a borrowed parameter, otherwise when
    /// `local` is live after the statement.
    fn keeps(&self, local: LocalId, guarded: bool) -> bool {
        guarded
            || self.borrowed.get(local.0) == Some(&true)
            || self
                .env_mask
                .is_some_and(|mask| mask.get(local.0) == Some(&true))
            || self.live.live_after(local, self.at)
    }

    /// A `use` becomes a move of its local, or of a copy made just before the statement.
    fn operand(&mut self, op: &mut Operand) {
        match *op {
            Operand::Use(local) | Operand::Guarded(local) => {
                *op = if self.keeps(local, matches!(op, Operand::Guarded(_))) {
                    let copy = self.temp(local);
                    self.out.push(Statement::Assign {
                        dest: Some(copy),
                        value: Rvalue::Copy(whole(local)),
                    });
                    Operand::Move(copy)
                } else {
                    Operand::Move(local)
                };
            }
            Operand::Read(ref mut place) => self.place(place),
            Operand::Const(_) | Operand::Move(_) => {}
        }
    }

    /// Clears a borrow site: its root stays in place, or moves into a temporary released
    /// after the statement when the statement is the root's last use. A statement moves a root
    /// once: its other borrow sites of that root read the same temporary.
    fn place(&mut self, place: &mut Place) {
        for projection in &mut place.projections {
            if let Projection::Index { index, .. } = projection {
                self.operand(index);
            }
        }
        let guard = mem::take(&mut place.guard);
        if !mem::take(&mut place.borrow) || self.keeps(place.local, guard) {
            return;
        }
        if let Some(&Some(root)) = self.moved.get(place.local.0) {
            place.local = root;
            return;
        }
        let root = self.temp(place.local);
        if self.moved.len() <= place.local.0 {
            self.moved.resize(place.local.0 + 1, None);
        }
        self.moved[place.local.0] = Some(root);
        self.touched.push(place.local);
        self.out.push(Statement::Assign {
            dest: Some(root),
            value: Rvalue::Use(Operand::Move(place.local)),
        });
        place.local = root;
        self.after.push(Statement::Release(root));
    }

    /// Ends the statement: the next one moves a root again, into a temporary of its own.
    fn end_statement(&mut self) {
        for root in self.touched.drain(..) {
            self.moved[root.0] = None;
        }
    }

    /// A new counted temporary of `local`'s type, scoped to the block being placed.
    fn temp(&mut self, local: LocalId) -> LocalId {
        let ty = self.locals[local.0].ty;
        self.locals.push(Local {
            name: None,
            ty,
            counted: true,
            move_only: self.locals[local.0].move_only,
            scope: self.at.0,
            token: false,
        });
        LocalId(self.locals.len() - 1)
    }
}

/// `local` with no projections.
fn whole(local: LocalId) -> Place {
    Place {
        local,
        projections: Vec::new(),
        borrow: false,
        guard: false,
    }
}
