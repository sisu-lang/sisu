//! `if let` and `match`. The scrutinee is evaluated once into `temp`. The arms' patterns test it in
//! order, in place; a binding borrows its part of `temp` while the patterns and the guard run, and
//! is not on the scope stack. An `|` is a choice point: a local `tried` holds the alternative being
//! tried, a dispatch block switches on it to that alternative's test, and a retry block switches on
//! it to the retry target of the alternative that matched, so a later failure resumes the innermost
//! choice point first. `Some(p)` and `None` test an optional with `test_present`, which reads it in
//! place, and `p` tests the value inside through `Projection::Some`. The first arm whose pattern
//! and guard hold commits. When `temp` is a counted enum and the arm binds a counted name or tests
//! a box, the commit takes `temp` apart. An `|` that binds or tests stops it. Each binding moves
//! its part out. Each boxed field (`F`, `F?`, or `F??`) that the pattern binds or inspects becomes
//! a reuse token. The parts nothing
//! moved are released. Otherwise each counted binding copies its value and `temp` is released. Only
//! move-only non-token locals leave or join the scope stack; `mir::drops` releases copyable
//! bindings and temporaries and frees tokens at their last live points. Each edge that leaves a
//! test or a guard before the commit ends the arm's bindings; the edges out of a committed body
//! do not. The last arm's failure is `unreachable`: the checker proves some arm matches.
//!
//! A scrutinee that is a borrowed place, a borrowed parameter or a field without `mut` of one,
//! is not copied. A `match` tests the place itself; its commit copies and releases nothing, and
//! the counted bindings join the scope stack borrowed, so each edge that leaves the arm ends
//! them. An `if let` borrows the optional into a temporary, ended after the join and on each
//! edge that leaves the branches, and its binding borrows the payload. The bindings stay
//! borrowed through the arm.
//!
//! A failure target becomes a block only when an edge reaches it, so every block stays
//! reachable: an arm whose pattern cannot fail and has no guard leaves the arms after it
//! unlowered.
//!
//! `let pattern = scrutinee else { block }` is the one form whose bindings outlive the form. A
//! borrowed binding stays to the end of the enclosing block. So does the borrow temporary of a
//! borrowed place. The `else` block runs on the fail edge. Only a move-only scrutinee temporary
//! stays on the scope stack for its jump to release.
//!
//! The pass edge commits as a `match` does. It releases an owned temporary or takes it apart.
//! In the `Some` form, the owned optional moves its payload out on the pass edge, and holds
//! `None` on the fail edge. After the commit the form pops nothing. Each jump out of the
//! enclosing block releases move-only bindings and ends borrowed ones; `mir::drops` drops
//! copyable bindings and reuse tokens.
//!
//! This is safe because `borrowed_place` gives only places that nothing in the function can
//! write: a borrowed parameter, a field without `mut`, a guarded binding. Every other scrutinee
//! is copied or moved into a temporary, so a later write to it cannot change a binding. A
//! `let mut` name takes no borrow: it can change, so it owns a copy.

use std::mem;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
use super::{DEDUPED, SEEDED};
use super::{Dest, Lowered, Lowering, whole};
use crate::mir::{BlockId, Const, Operand, Place, Projection, Rvalue, Statement, Terminator};
use crate::tir::{
    Arm, BinaryOp, Block, CompareOp, Expr, ExprKind, Inline, LetElseTest, LocalId, Pattern,
    PatternKind, Type, TypeKind,
};

/// An index into `Lowering::targets`: a failure target that has no block until an edge needs it.
#[derive(Clone, Copy)]
pub(super) struct Target(usize);

/// A failure target, and its block once an edge has reached it.
pub(super) struct Lazy {
    block: Option<BlockId>,
    kind: Kind,
}

enum Kind {
    /// The failure of an arm: the next arm's test, after the `end` of each of the arm's
    /// bindings, which the arm adds once it is lowered.
    Fail,
    /// The failure of the alternative `index - 1`: `tried = index`, then the dispatch.
    Next {
        tried: LocalId,
        index: usize,
        dispatch: BlockId,
    },
    /// The retry target of a choice point: a switch on `tried` to the retry target of the
    /// alternative that matched, or to `fail` when `tried` is past the last.
    Retry {
        tried: LocalId,
        retries: Vec<Target>,
        fail: Target,
    },
}

/// Result of checking whether an expression can be borrowed in place.
enum BorrowedPlace {
    /// Evaluating an index operand inside the place diverged.
    Diverged,
    /// The expression is not a borrowable place (no side effects emitted).
    NotBorrowable,
    /// The expression names a borrowable place.
    Place(Place),
}

impl Lowering<'_> {
    fn target(&mut self, kind: Kind) -> Target {
        self.targets.push(Lazy { block: None, kind });
        Target(self.targets.len() - 1)
    }

    /// The block of `target`, made with its statements and terminator on the first call.
    fn realize(&mut self, target: Target) -> BlockId {
        if let Some(block) = self.targets[target.0].block {
            return block;
        }
        let block = self.new_block();
        self.targets[target.0].block = Some(block);
        match &mut self.targets[target.0].kind {
            Kind::Fail => {}
            Kind::Next {
                tried,
                index,
                dispatch,
            } => {
                let (tried, index, dispatch) = (*tried, *index, *dispatch);
                self.blocks[block.0].stmts.push(Statement::Assign {
                    dest: Some(tried),
                    value: Rvalue::Use(Operand::Const(index_const(index))),
                });
                self.blocks[block.0].term = Terminator::Goto(dispatch);
            }
            Kind::Retry {
                tried,
                retries,
                fail,
            } => {
                let (tried, retries, fail) = (*tried, mem::take(retries), *fail);
                let arms = (0..)
                    .zip(retries)
                    .map(|(i, retry)| (index_const(i), self.realize(retry)))
                    .collect();
                let otherwise = Some(self.realize(fail));
                self.blocks[block.0].term = Terminator::SwitchValue {
                    operand: Operand::Read(whole(tried)),
                    arms,
                    otherwise,
                };
            }
        }
        block
    }

    /// The place `e` names when it is a borrowed place of a counted value.
    /// Accepts a borrowed parameter, a match or `if let` binding, or a non-`mut` field of one.
    /// Also accepts a local, struct field, or index place of a move-only value.
    /// Marks the parameter at its root consulted.
    fn borrowed_place(&mut self, e: &Expr) -> BorrowedPlace {
        if !self.counted(e.ty) {
            return BorrowedPlace::NotBorrowable;
        }
        let move_only = self.is_move_only(e.ty);
        match &e.kind {
            ExprKind::Local(local) if self.borrowed.get(local.0) == Some(&true) => {
                self.consulted[local.0] = true;
                BorrowedPlace::Place(whole(*local))
            }
            ExprKind::Local(local) if self.env_locals.get(local.0) == Some(&true) => {
                BorrowedPlace::Place(whole(*local))
            }
            ExprKind::Local(local) if move_only => BorrowedPlace::Place(whole(*local)),
            // A guarded binding outside the guard stack is one that its arm's body reads, and it
            // is guarded there only when the arm borrows. The outer `match` marked the root.
            ExprKind::Local(local) if self.guarded[local.0] && !self.guard.contains(local) => {
                BorrowedPlace::Place(whole(*local))
            }
            ExprKind::StructField { base, index } if move_only => {
                let mut place = match self.borrowed_place(base) {
                    BorrowedPlace::Place(place) => place,
                    other => return other,
                };
                self.push_field(&mut place, base.ty, *index);
                BorrowedPlace::Place(place)
            }
            ExprKind::Index { base, index } if move_only => {
                let mut place = match self.borrowed_place(base) {
                    BorrowedPlace::Place(place) => place,
                    other => return other,
                };
                let Some(op) = self.operand(index) else {
                    return BorrowedPlace::Diverged;
                };
                let at = match op {
                    Operand::Read(p)
                        if p.projections.is_empty()
                            && p.local.0 < self.declared.len()
                            && self.declared[p.local.0].mutable =>
                    {
                        let t = self.temp(index.ty);
                        self.push(Statement::Assign {
                            dest: Some(t),
                            value: Rvalue::Use(Operand::Read(p)),
                        });
                        Operand::Read(whole(t))
                    }
                    other => other,
                };
                place.projections.push(Projection::Index {
                    index: at,
                    span: index.span,
                });
                BorrowedPlace::Place(place)
            }
            _ => BorrowedPlace::NotBorrowable,
        }
    }

    /// `if let bind = scrutinee { then } else { else_ }`: the optional into a temporary, then
    /// `if_present`. The `Some` edge moves the payload out into `bind`. A borrowed place is
    /// borrowed into the temporary instead, which is ended where the branches join and on each
    /// edge that leaves them, and `bind` borrows the payload.
    #[expect(
        clippy::too_many_arguments,
        reason = "adds optional coverage metadata beside existing if_some inputs"
    )]
    pub(super) fn if_some(
        &mut self,
        bind: LocalId,
        scrutinee: &Expr,
        then_block: &Block,
        else_block: Option<&Block>,
        cover: Option<&crate::tir::BranchCover>,
        ty: Type,
        dest: Dest,
    ) -> Lowered {
        let place = match self.borrowed_place(scrutinee) {
            BorrowedPlace::Diverged => return None,
            BorrowedPlace::NotBorrowable => {
                let optional = self.temp_of(scrutinee)?;
                return self.branch_present(
                    optional,
                    Some((bind, optional, false)),
                    then_block,
                    else_block,
                    cover,
                    ty,
                    dest,
                );
            }
            BorrowedPlace::Place(place) => place,
        };
        let optional = self.temp(scrutinee.ty);
        self.owners.insert(optional, place.local);
        self.push(Statement::Assign {
            dest: Some(optional),
            value: Rvalue::Borrow(place),
        });
        self.scope.push((optional, true));
        let value = self.branch_present(
            optional,
            Some((bind, optional, true)),
            then_block,
            else_block,
            cover,
            ty,
            dest,
        );
        let popped = self.scope.pop();
        debug_assert_eq!(
            popped,
            Some((optional, true)),
            "the optional should top the scope stack"
        );
        if value.is_some() {
            self.push(Statement::End(optional));
        }
        value
    }

    /// `bind`, the name that unwraps `optional`, takes the payload where the optional holds one,
    /// in the current block, which is its scope. From a `borrowed` optional it borrows the
    /// payload, and is guarded; otherwise it moves the payload out.
    pub(super) fn bind_payload(&mut self, bind: LocalId, optional: LocalId, borrowed: bool) {
        self.locals[bind.0].scope = self.here();
        let payload = if borrowed {
            self.owners.insert(bind, optional);
            self.guarded[bind.0] = true;
            Rvalue::Borrow(Place {
                projections: vec![Projection::Some],
                ..whole(optional)
            })
        } else {
            Rvalue::Unwrap(self.owned(optional))
        };
        self.push(Statement::Assign {
            dest: Some(bind),
            value: payload,
        });
        if self.locals[bind.0].counted && (borrowed || self.tracks_scope(bind)) {
            self.scope.push((bind, borrowed));
        }
    }

    /// `let pattern = scrutinee else { else_block }`. The scrutinee is evaluated, then `test`
    /// branches to the fail block, where `else_block` runs, and to the pass block, where the names
    /// are bound. The borrowed bindings and the borrow temporary of a borrowed place stay on the
    /// scope stack to the end of the enclosing block. An owned temporary is released or taken
    /// apart where the pass edge commits. The form adds no pop or truncate of its own after the
    /// commit. `None` when the scrutinee cannot fall through.
    pub(super) fn let_else(
        &mut self,
        scrutinee: &Expr,
        test: &LetElseTest,
        else_block: &Block,
        cover: Option<&crate::tir::BranchCover>,
    ) -> Option<()> {
        match test {
            LetElseTest::Some { bind } => self.let_else_some(*bind, scrutinee, else_block, cover),
            LetElseTest::Match {
                temp,
                pattern,
                bindings,
            } => self.let_else_match(scrutinee, *temp, pattern, bindings, else_block, cover),
        }
    }

    /// Lowers `let bind = optional else { else_block }`, as `CondClause::LetSome` lowers `if let`.
    /// A borrowed place goes into a temporary that `fail` ends before `else_block`, while `pass`
    /// pushes it onto `self.scope` and borrows the payload into `bind`. A `let mut` name, or any
    /// other scrutinee, copies into an owned optional, whose payload `bind` takes.
    fn let_else_some(
        &mut self,
        bind: LocalId,
        scrutinee: &Expr,
        else_block: &Block,
        cover: Option<&crate::tir::BranchCover>,
    ) -> Option<()> {
        let place = if self.declared[bind.0].mutable {
            None
        } else {
            match self.borrowed_place(scrutinee) {
                BorrowedPlace::Diverged => return None,
                BorrowedPlace::NotBorrowable => None,
                BorrowedPlace::Place(place) => Some(place),
            }
        };
        let (optional, borrowed) = if let Some(place) = place {
            let optional = self.temp(scrutinee.ty);
            self.owners.insert(optional, place.local);
            self.push(Statement::Assign {
                dest: Some(optional),
                value: Rvalue::Borrow(place),
            });
            (optional, true)
        } else {
            (self.temp_of(scrutinee)?, false)
        };
        let (pass, fail) = (self.new_block(), self.new_block());
        self.terminate(Terminator::IfPresent {
            optional,
            some: pass,
            none: fail,
        });
        // End a borrowed optional before `else_block`, because no binding exists on `fail`.
        self.current = Some(fail);
        if borrowed {
            self.push(Statement::End(optional));
        }
        self.cover(cover.and_then(|c| c.else_id));
        self.else_edge(else_block);
        self.current = Some(pass);
        if borrowed {
            self.scope.push((optional, true));
        }
        self.cover(cover.and_then(|c| c.then_id));
        self.bind_payload(bind, optional, borrowed);
        Some(())
    }

    /// The form `let pattern = scrutinee else { else_block }` for an enum, or for an optional
    /// with a pattern. It lowers one arm of a `match`. The scrutinee is in `temp`, or is tested
    /// in place when it is a borrowed place. The fail edge ends the pattern's names, then runs
    /// `else_block` with a move-only `temp` on the scope stack. The pass edge commits.
    fn let_else_match(
        &mut self,
        scrutinee: &Expr,
        temp: LocalId,
        pattern: &Pattern,
        bindings: &[LocalId],
        else_block: &Block,
        cover: Option<&crate::tir::BranchCover>,
    ) -> Option<()> {
        let borrowed = match self.borrowed_place(scrutinee) {
            BorrowedPlace::Diverged => return None,
            BorrowedPlace::NotBorrowable => None,
            BorrowedPlace::Place(place) => Some(place),
        };
        let borrows = borrowed.is_some();
        let (place, counted) = if let Some(place) = borrowed {
            (place, false)
        } else {
            self.locals[temp.0].scope = self.here();
            self.into(scrutinee, Dest::Local(temp))?;
            (whole(temp), self.locals[temp.0].counted)
        };
        for &binding in bindings {
            self.owners.insert(binding, place.local);
        }
        let guards = self.guard.len();
        if counted && self.tracks_scope(temp) {
            self.scope.push((temp, false));
        }
        let start = self.here();
        for &binding in bindings {
            self.locals[binding.0].scope = start;
        }
        self.open_guards(bindings);
        let mut or_tried = FxHashMap::default();
        let fail = self.target(Kind::Fail);
        self.test(pattern, &place, scrutinee.ty, fail, Some(&mut or_tried));
        let pass = self.here();
        self.close_guards(guards);
        let fail = self.targets[fail.0]
            .block
            .expect("the checker should reject a pattern that cannot fail (E0131)");
        self.blocks[fail.0]
            .stmts
            .extend(bindings.iter().map(|&binding| Statement::End(binding)));
        self.current = Some(fail);
        self.cover(cover.and_then(|c| c.else_id));
        self.else_edge(else_block);
        self.current = Some(pass);
        let parts = if counted
            && (matches!(scrutinee.ty.kind(), TypeKind::Enum(..))
                || (matches!(scrutinee.ty.kind(), TypeKind::Optional(..))
                    && self.is_move_only(scrutinee.ty)))
        {
            self.parts(pattern, &place, scrutinee.ty, bindings)
        } else {
            None
        };
        if parts.is_none()
            && counted
            && self.is_move_only(scrutinee.ty)
            && self.needs_move_or(pattern, scrutinee.ty, bindings)
        {
            self.commit_move_or(temp, pattern, &place, scrutinee.ty, bindings, &or_tried);
        } else {
            self.commit(temp, counted, borrows, guards, bindings, parts);
        }
        self.cover(cover.and_then(|c| c.then_id));
        Some(())
    }

    /// `else_block` of a `let ... else`, lowered at the current block. The checker proved that it
    /// does not finish, so it gives no value, and its jumps release what the scope stack holds.
    fn else_edge(&mut self, else_block: &Block) {
        let value = self.block(else_block, Dest::Discard);
        debug_assert!(
            value.is_none(),
            "the checker should prove that the `else` block does not finish"
        );
    }

    /// `match scrutinee { arms }`, with the scrutinee in `temp`, or tested in place when it is a
    /// borrowed place. A `match` on a borrowed parameter marks it in `reuses` when the scrutinee
    /// holds the parameter's last mention and no loop encloses it. An arm must take a box of an
    /// enum or struct `F` apart and build a `Variant` or `Struct` with a non-`None` boxed `F`
    /// field. The arm compares `built` before and after its body.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps match lowering, reuse seeding, and Or commit together"
    )]
    pub(super) fn match_expr(
        &mut self,
        scrutinee: &Expr,
        temp: LocalId,
        arms: &[Arm],
        cover: Option<&crate::tir::BranchCover>,
        ty: Type,
        dest: Dest,
    ) -> Lowered {
        let borrowed = match self.borrowed_place(scrutinee) {
            BorrowedPlace::Diverged => return None,
            BorrowedPlace::NotBorrowable => None,
            BorrowedPlace::Place(place) => Some(place),
        };
        let borrows = borrowed.is_some();
        let seed = (borrowed.as_ref())
            .filter(|place| {
                place.projections.is_empty()
                    && matches!(scrutinee.ty.kind(), TypeKind::Enum(..))
                    && self.borrowed.get(place.local.0) == Some(&true)
                    && !self.is_move_only(scrutinee.ty)
            })
            .map(|place| place.local)
            // A later read, or a loop, makes the scrutinee a copy that shares the box.
            .filter(|&local| self.frames.is_empty() && self.mentions.last_in(local, scrutinee));
        // `counted`: whether the scrutinee is in a temporary that owns a reference.
        let (place, counted) = if let Some(place) = borrowed {
            (place, false)
        } else {
            self.locals[temp.0].scope = self.here();
            self.into(scrutinee, Dest::Local(temp))?;
            (whole(temp), self.locals[temp.0].counted)
        };
        let dest = self.target_dest(ty, dest);
        for arm in arms {
            for &binding in &arm.bindings {
                self.owners.insert(binding, place.local);
            }
        }
        let (outer, guards) = (self.scope.len(), self.guard.len());
        let mut join = None;
        for (arm_index, arm) in arms.iter().enumerate() {
            if counted && self.tracks_scope(temp) {
                self.scope.push((temp, false));
            }
            let start = self.here();
            for &binding in &arm.bindings {
                self.locals[binding.0].scope = start;
            }
            self.open_guards(&arm.bindings);
            let mut or_tried = FxHashMap::default();
            let fail = self.target(Kind::Fail);
            let retry = self.test(
                &arm.pattern,
                &place,
                scrutinee.ty,
                fail,
                Some(&mut or_tried),
            );
            let passed = match &arm.guard {
                None => true,
                Some(guard) => self.guard_holds(guard, retry, arm.cover_guard_false),
            };
            if passed {
                let parts = if counted
                    && (matches!(scrutinee.ty.kind(), TypeKind::Enum(..))
                        || (matches!(scrutinee.ty.kind(), TypeKind::Optional(..))
                            && self.is_move_only(scrutinee.ty)))
                {
                    self.parts(&arm.pattern, &place, scrutinee.ty, &arm.bindings)
                } else {
                    None
                };
                if parts.is_none()
                    && counted
                    && self.is_move_only(scrutinee.ty)
                    && self.needs_move_or(&arm.pattern, scrutinee.ty, &arm.bindings)
                {
                    self.close_guards(guards);
                    self.commit_move_or(
                        temp,
                        &arm.pattern,
                        &place,
                        scrutinee.ty,
                        &arm.bindings,
                        &or_tried,
                    );
                } else {
                    self.commit(temp, counted, borrows, guards, &arm.bindings, parts);
                }
                let arm_cover = match cover {
                    Some(c) => {
                        debug_assert!(
                            arm_index < 2,
                            "a covered two-arm match should have at most two arms"
                        );
                        if arm_index == 0 { c.then_id } else { c.else_id }
                    }
                    None => arm.cover_arm,
                };
                self.cover(arm_cover);
                let noted = match seed {
                    Some(_) => self.noted(&arm.pattern, &place, scrutinee.ty, &arm.bindings),
                    None => Vec::new(),
                };
                self.arm(outer, &arm.body, dest, &mut join);
                if let Some(param) = seed
                    && noted.iter().any(|&(f, count)| {
                        #[cfg(test)]
                        SEEDED.set(SEEDED.get() + 1);
                        self.built_of(f) != count
                    })
                {
                    self.reuses[param.0] = true;
                }
                if borrows {
                    for &binding in &arm.bindings {
                        self.guarded[binding.0] = false;
                    }
                }
            }
            self.scope.truncate(outer);
            self.close_guards(guards);
            let Some(fail) = self.targets[fail.0].block else {
                self.current = None;
                break;
            };
            self.blocks[fail.0]
                .stmts
                .extend(arm.bindings.iter().map(|&binding| Statement::End(binding)));
            self.current = Some(fail);
        }
        self.current = join;
        join.map(|_| match dest {
            Dest::Local(local) => Some(local),
            Dest::Discard | Dest::Temp => None,
        })
    }

    /// Lowers `guard` and branches on it: on to the arm's commit when it holds, to `retry` when
    /// it does not. False when the guard cannot fall through, so the arm cannot commit.
    fn guard_holds(&mut self, guard: &Expr, retry: Target, guard_false: Option<u32>) -> bool {
        let Some(cond) = self.operand(guard) else {
            return false;
        };
        let then = self.new_block();
        let retry_bb = self.realize(retry);
        let guard_fail_id = if self.verify { guard_false } else { None };
        let else_ = guard_fail_id.map_or(retry_bb, |_| self.new_block());
        self.terminate(Terminator::Branch { cond, then, else_ });
        if let Some(id) = guard_fail_id {
            self.current = Some(else_);
            self.push(Statement::Cover(id));
            self.goto(retry_bb);
        }
        self.current = Some(then);
        true
    }

    /// The commit of an arm whose pattern and guard held. With `parts`, it takes `temp` apart.
    /// Each counted binding's borrow ends. `take_apart` moves those bindings out, makes each bound
    /// or tested box (`F`, `F?`, or `F??`) a token, and releases each rest.
    /// A move-only `temp` leaves the scope stack with no release. Otherwise each counted binding
    /// copies its borrowed value. When `counted`, a move-only `temp` emits `ScopeRelease` and
    /// leaves the scope stack, and a copyable `temp` emits `Release`. Only move-only non-token
    /// bindings join the scope stack; `mir::drops` drops copyable bindings and tokens. When the
    /// match `borrows` its scrutinee, the bindings copy nothing: they stay borrowed through the
    /// body, and join the scope stack as borrowed, so each edge that leaves the arm ends them.
    fn commit(
        &mut self,
        temp: LocalId,
        counted: bool,
        borrows: bool,
        guards: usize,
        bindings: &[LocalId],
        parts: Option<Parts>,
    ) {
        self.close_guards(guards);
        if borrows {
            for &binding in bindings {
                self.guarded[binding.0] = true;
                if self.locals[binding.0].counted {
                    self.scope.push((binding, true));
                }
            }
            return;
        }
        if let Some(parts) = parts {
            self.take_apart(temp, bindings, parts);
            return;
        }
        for &binding in bindings {
            if self.locals[binding.0].counted {
                self.push(Statement::Assign {
                    dest: Some(binding),
                    value: Rvalue::Copy(whole(binding)),
                });
            }
        }
        if counted {
            if self.tracks_scope(temp) {
                self.push(Statement::ScopeRelease(temp));
                let popped = self.scope.pop();
                debug_assert_eq!(
                    popped,
                    Some((temp, false)),
                    "`temp` should top the scope stack"
                );
            } else {
                self.push(Statement::Release(temp));
            }
        }
        for &binding in bindings {
            if self.tracks_scope(binding) {
                self.scope.push((binding, false));
            }
        }
    }

    /// Whether `pattern` contains an `Or` whose alternatives bind a counted name or test a box.
    fn needs_move_or(&self, pattern: &Pattern, ty: Type, _bindings: &[LocalId]) -> bool {
        self.has_taking_or(pattern, ty)
    }

    fn has_taking_or(&self, pattern: &Pattern, ty: Type) -> bool {
        match &pattern.kind {
            PatternKind::Or(alternatives) => alternatives
                .iter()
                .any(|alt| self.binds_or_tests(alt, ty) || self.has_taking_or(alt, ty)),
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let payloads = &self.program.enums[id.0].variants[*variant].fields;
                fields
                    .iter()
                    .zip(payloads)
                    .any(|(sub, payload)| self.has_taking_or(sub, payload.ty))
            }
            PatternKind::Some(inner) => {
                let payload = crate::types::expect_optional(ty);
                self.has_taking_or(inner, payload)
            }
            PatternKind::Wild
            | PatternKind::Bind(_)
            | PatternKind::None
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_) => false,
        }
    }

    /// Commits a move-only pattern with one or more `Or` nodes in linear time. Copyable boxed
    /// bindings are copied first, remaining borrows end, and each `Or` switches on its `tried`
    /// local before joining ahead of the next sibling field.
    fn commit_move_or(
        &mut self,
        temp: LocalId,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        bindings: &[LocalId],
        or_tried: &FxHashMap<usize, LocalId>,
    ) {
        let mut copied = FxHashSet::default();
        self.collect_copy_or_bindings(pattern, ty, false, false, &mut copied);
        for &binding in bindings {
            if !self.locals[binding.0].counted {
                continue;
            }
            if copied.contains(&binding) {
                self.push(Statement::Assign {
                    dest: Some(binding),
                    value: Rvalue::Copy(whole(binding)),
                });
            } else {
                self.push(Statement::End(binding));
            }
        }
        self.move_or_walk(temp, pattern, place, ty, &copied, or_tried);
        self.push(Statement::ScopeRelease(temp));
        let popped = self.scope.pop();
        debug_assert_eq!(
            popped,
            Some((temp, false)),
            "`temp` should top the scope stack"
        );
        for &binding in bindings {
            if self.tracks_scope(binding) {
                self.scope.push((binding, false));
            }
        }
    }

    fn collect_copy_or_bindings(
        &self,
        pattern: &Pattern,
        ty: Type,
        boxed: bool,
        in_copy_box: bool,
        copied: &mut FxHashSet<LocalId>,
    ) {
        match &pattern.kind {
            PatternKind::Bind(binding)
                if self.locals[binding.0].counted
                    && (in_copy_box || (boxed && !self.is_move_only(ty))) =>
            {
                copied.insert(*binding);
            }
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let payloads = &self.program.enums[id.0].variants[*variant].fields;
                for (sub, payload) in fields.iter().zip(payloads) {
                    let child_copy =
                        in_copy_box || (payload.boxed && !self.is_move_only(payload.ty));
                    self.collect_copy_or_bindings(
                        sub,
                        payload.ty,
                        payload.boxed,
                        child_copy,
                        copied,
                    );
                }
            }
            PatternKind::Some(inner) => {
                let payload = crate::types::expect_optional(ty);
                let child_copy = in_copy_box || (boxed && !self.is_move_only(ty));
                let child_boxed = boxed && matches!(payload.kind(), TypeKind::Optional(..));
                self.collect_copy_or_bindings(inner, payload, child_boxed, child_copy, copied);
            }
            PatternKind::Or(alternatives) => {
                for alt in alternatives {
                    self.collect_copy_or_bindings(alt, ty, boxed, in_copy_box, copied);
                }
            }
            PatternKind::Bind(_)
            | PatternKind::Wild
            | PatternKind::None
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_) => {}
        }
    }

    fn move_or_walk(
        &mut self,
        temp: LocalId,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        copied: &FxHashSet<LocalId>,
        or_tried: &FxHashMap<usize, LocalId>,
    ) {
        match &pattern.kind {
            PatternKind::Bind(binding)
                if self.locals[binding.0].counted && !copied.contains(binding) =>
            {
                self.push(Statement::MoveOut {
                    dest: *binding,
                    place: Place {
                        local: temp,
                        projections: place.projections.clone(),
                        borrow: false,
                        guard: false,
                    },
                });
            }
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let payloads = &self.program.enums[id.0].variants[*variant].fields;
                for (field, (sub, payload)) in fields.iter().zip(payloads).enumerate() {
                    let mut at = place.clone();
                    at.projections.push(Projection::Payload {
                        variant: *variant,
                        field,
                    });
                    self.move_or_walk(temp, sub, &at, payload.ty, copied, or_tried);
                }
            }
            PatternKind::Some(inner) => {
                let payload = crate::types::expect_optional(ty);
                let mut at = place.clone();
                at.projections.push(Projection::Some);
                self.move_or_walk(temp, inner, &at, payload, copied, or_tried);
            }
            PatternKind::Or(alternatives) => {
                if !alternatives
                    .iter()
                    .any(|alt| self.binds_or_tests(alt, ty) || self.has_taking_or(alt, ty))
                {
                    return;
                }
                let key = std::ptr::from_ref(pattern) as usize;
                let tried = *or_tried
                    .get(&key)
                    .expect("an `Or` pattern test should record its `tried` local");
                let dispatch = self.here();
                let join = self.new_block();
                let mut arms = Vec::with_capacity(alternatives.len());
                for (i, alternative) in alternatives.iter().enumerate() {
                    let block = self.new_block();
                    self.current = Some(block);
                    self.move_or_walk(temp, alternative, place, ty, copied, or_tried);
                    self.goto(join);
                    arms.push((index_const(i), block));
                }
                let last = arms
                    .pop()
                    .expect("an `Or` pattern should have at least one alternative")
                    .1;
                self.blocks[dispatch.0].term = Terminator::SwitchValue {
                    operand: Operand::Read(whole(tried)),
                    arms,
                    otherwise: Some(last),
                };
                self.current = Some(join);
            }
            PatternKind::Bind(_)
            | PatternKind::Wild
            | PatternKind::None
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_) => {}
        }
    }

    /// Each enum or struct whose box the owned form's commit of `pattern` takes apart, with its
    /// count in `built`. It builds the whole `Parts` to read its tokens, as the commit does.
    fn noted(
        &mut self,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        bindings: &[LocalId],
    ) -> Vec<(Inline, usize)> {
        self.stamp += 1;
        let mut noted: Vec<(Inline, usize)> = Vec::new();
        let tokens = self
            .parts(pattern, place, ty, bindings)
            .map(|parts| parts.tokens);
        for (token, _) in tokens.into_iter().flatten() {
            let Some(f) = token.inline_type() else {
                continue;
            };
            #[cfg(test)]
            DEDUPED.set(DEDUPED.get() + 1);
            let (count, stamp) = self.built.entry(f).or_default();
            if *stamp != self.stamp {
                *stamp = self.stamp;
                #[cfg(test)]
                SEEDED.set(SEEDED.get() + 1);
                noted.push((f, *count));
            }
        }
        noted
    }

    /// The take-apart commit of `parts` on `temp`, whose arm binds `bindings`.
    fn take_apart(&mut self, temp: LocalId, bindings: &[LocalId], parts: Parts) {
        // The certifier applies `temp`'s kill before the statement's own effects, so a binding
        // still borrowing from it there would break rule 3.
        for &(binding, _) in &parts.moved {
            self.push(Statement::End(binding));
        }
        let tokens: Vec<(LocalId, Place)> = (parts.tokens.into_iter())
            .map(|(ty, place)| (self.token(ty), place))
            .collect();
        let rest = (parts.rest.into_iter().zip(parts.kept))
            .filter_map(|(place, kept)| kept.then_some(place))
            .collect();
        self.push(Statement::TakeApart {
            scrutinee: temp,
            tokens,
            bindings: parts.moved,
            rest,
        });
        if self.tracks_scope(temp) {
            let popped = self.scope.pop();
            debug_assert_eq!(
                popped,
                Some((temp, false)),
                "`temp` should top the scope stack"
            );
        }
        for &binding in bindings {
            if self.tracks_scope(binding) {
                self.scope.push((binding, false));
            }
        }
    }

    /// What an arm's commit takes apart of a scrutinee at `place`, of the enum type `ty`, or
    /// `None` when the arm keeps the copying commit: when an `|` has an alternative that binds a
    /// counted name or tests a box, whose places differ per alternative, or when there is
    /// nothing to take apart, none of `bindings` counted and no tested box.
    fn parts(
        &self,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        bindings: &[LocalId],
    ) -> Option<Parts> {
        let mut parts = Parts {
            tokens: Vec::new(),
            moved: Vec::new(),
            rest: vec![place.clone()],
            kept: vec![false],
        };
        self.walk_parts(pattern, place, ty, false, 0, &mut parts)?;
        let binds = bindings
            .iter()
            .any(|binding| self.locals[binding.0].counted);
        (binds || !parts.tokens.is_empty()).then_some(parts)
    }

    /// Walks `pattern` as `test` does, at `place`, a part of value `value` of `parts.rest`, of
    /// type `ty`, which is a boxed payload field when `boxed`. `None` for an `|` that the
    /// take-apart cannot follow.
    fn walk_parts(
        &self,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        boxed: bool,
        value: usize,
        parts: &mut Parts,
    ) -> Option<()> {
        match &pattern.kind {
            PatternKind::Bind(binding) if self.locals[binding.0].counted => {
                if boxed {
                    parts.token(ty.without_optionals(), place);
                }
                parts.moved.push((*binding, place.clone()));
            }
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let value = if boxed { parts.token(ty, place) } else { value };
                let payloads = &self.program.enums[id.0].variants[*variant].fields;
                for (field, (sub, payload)) in fields.iter().zip(payloads).enumerate() {
                    let mut at = place.clone();
                    at.projections.push(Projection::Payload {
                        variant: *variant,
                        field,
                    });
                    self.walk_parts(sub, &at, payload.ty, payload.boxed, value, parts)?;
                }
            }
            PatternKind::Or(alternatives) => {
                if (alternatives.iter()).any(|alternative| self.binds_or_tests(alternative, ty)) {
                    return None;
                }
                parts.kept[value] |= self.counted(ty);
            }
            // `Some` proved the current layer is present: keep walking optional layers, or unbox
            // the leaf box as a reuse token with its trailing `Projection::Some`.
            PatternKind::Some(inner) if boxed => {
                let payload = crate::types::expect_optional(ty);
                let mut at = place.clone();
                at.projections.push(Projection::Some);
                if matches!(payload.kind(), TypeKind::Optional(..)) {
                    return self.walk_parts(inner, &at, payload, true, value, parts);
                }
                let value = parts.token(payload, &at);
                self.walk_parts(inner, &at, payload, false, value, parts)?;
            }
            // An inline optional's value is a step of the path, as a payload is.
            PatternKind::Some(inner) => {
                let payload = crate::types::expect_optional(ty);
                let mut at = place.clone();
                at.projections.push(Projection::Some);
                self.walk_parts(inner, &at, payload, false, value, parts)?;
            }
            // A part nothing moves stays in its value: `_`, `None`, a string literal, an
            // uncounted binding or test, which leave nothing counted.
            PatternKind::Wild
            | PatternKind::Bind(_)
            | PatternKind::None
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_) => parts.kept[value] |= self.counted(ty),
        }
        Some(())
    }

    /// Whether `pattern`, of type `ty`, an alternative of an `|` or a part of one, binds a
    /// counted name or tests a box inside it.
    fn binds_or_tests(&self, pattern: &Pattern, ty: Type) -> bool {
        match &pattern.kind {
            PatternKind::Bind(binding) => self.locals[binding.0].counted,
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let payloads = &self.program.enums[id.0].variants[*variant].fields;
                fields.iter().zip(payloads).any(|(sub, payload)| {
                    payload.boxed
                        && matches!(sub.kind, PatternKind::Bind(_) | PatternKind::Variant { .. })
                        || self.binds_or_tests(sub, payload.ty)
                })
            }
            PatternKind::Or(alternatives) => alternatives
                .iter()
                .any(|alternative| self.binds_or_tests(alternative, ty)),
            PatternKind::Some(sub) => {
                let payload = crate::types::expect_optional(ty);
                self.binds_or_tests(sub, payload)
            }
            PatternKind::Wild
            | PatternKind::None
            | PatternKind::Bool(_)
            | PatternKind::Range { .. }
            | PatternKind::Str(_) => false,
        }
    }

    /// Tests `pattern` against the value of type `ty` at `place`: jumps to `fail` when it does
    /// not match, and leaves `current` where it does, with each binding borrowing its part.
    /// Returns the target that a test after this one fails to, its retry target: `fail` for a
    /// pattern with no `|`, the retry target of its last sub-test for a variant, and for an `|`
    /// a switch that resumes the alternative that matched. Each statement that reads `place`
    /// keeps its own copy of it, and the tests after it still need it.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per PatternKind variant keeps pattern test lowering flat"
    )]
    fn test(
        &mut self,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        fail: Target,
        mut or_tried: Option<&mut FxHashMap<usize, LocalId>>,
    ) -> Target {
        match &pattern.kind {
            PatternKind::Wild => fail,
            PatternKind::Bind(binding) => {
                self.push(Statement::Assign {
                    dest: Some(*binding),
                    value: Rvalue::Borrow(place.clone()),
                });
                fail
            }
            PatternKind::Variant { variant, fields } => {
                let id = crate::types::expect_enum(ty);
                let next = self.new_block();
                let otherwise = Some(self.realize(fail));
                self.terminate(Terminator::SwitchTag {
                    place: place.clone(),
                    arms: vec![(*variant, next)],
                    otherwise,
                });
                self.current = Some(next);
                let program = self.program;
                let payloads = &program.enums[id.0].variants[*variant].fields;
                let mut retry = fail;
                for (field, (sub, payload)) in fields.iter().zip(payloads).enumerate() {
                    if matches!(sub.kind, PatternKind::Wild) {
                        continue;
                    }
                    // Each field's place extends the variant's path.
                    let mut at = place.clone();
                    at.projections.push(Projection::Payload {
                        variant: *variant,
                        field,
                    });
                    retry = self.test(sub, &at, payload.ty, retry, or_tried.as_deref_mut());
                }
                retry
            }
            PatternKind::Bool(value) => {
                let (pass, other) = (self.new_block(), self.realize(fail));
                let (then, else_) = if *value { (pass, other) } else { (other, pass) };
                self.terminate(Terminator::Branch {
                    cond: Operand::Read(place.clone()),
                    then,
                    else_,
                });
                self.current = Some(pass);
                fail
            }
            PatternKind::Range { lo, hi } if lo == hi => {
                self.switch_value(place, bound(*lo, ty), fail);
                fail
            }
            PatternKind::Range { lo, hi } => {
                let mut compare = |op, n| {
                    let value = Rvalue::Compare {
                        op,
                        lhs: Operand::Read(place.clone()),
                        rhs: Operand::Const(bound(n, ty)),
                    };
                    let local = self.temp(Type::BOOL);
                    self.push(Statement::Assign {
                        dest: Some(local),
                        value,
                    });
                    Operand::Read(whole(local))
                };
                let (lhs, rhs) = (compare(CompareOp::Ge, *lo), compare(CompareOp::Le, *hi));
                let inside = self.temp(Type::BOOL);
                self.push(Statement::Assign {
                    dest: Some(inside),
                    value: Rvalue::Binary {
                        op: BinaryOp::And,
                        lhs,
                        rhs,
                        span: pattern.span,
                    },
                });
                let (then, else_) = (self.new_block(), self.realize(fail));
                self.terminate(Terminator::Branch {
                    cond: Operand::Read(whole(inside)),
                    then,
                    else_,
                });
                self.current = Some(then);
                fail
            }
            PatternKind::Str(text) => {
                self.switch_value(place, Const::Str(Arc::clone(text)), fail);
                fail
            }
            PatternKind::Or(alternatives) => {
                if let Some(or_tried) = or_tried {
                    let (retry, tried) = self.alternatives(alternatives, place, ty, fail, or_tried);
                    or_tried.insert(std::ptr::from_ref(pattern) as usize, tried);
                    retry
                } else {
                    self.alternatives_no_retry(alternatives, place, ty, fail);
                    fail
                }
            }
            PatternKind::Some(_) | PatternKind::None => {
                self.test_optional(pattern, place, ty, fail, or_tried)
            }
        }
    }

    /// `test` of a `Some(p)` or `None` pattern: `test_present`, then `p` against the value
    /// inside, which the `some` projection reaches.
    fn test_optional(
        &mut self,
        pattern: &Pattern,
        place: &Place,
        ty: Type,
        fail: Target,
        or_tried: Option<&mut FxHashMap<usize, LocalId>>,
    ) -> Target {
        let payload = crate::types::expect_optional(ty);
        let (next, other) = (self.new_block(), self.realize(fail));
        let PatternKind::Some(inner) = &pattern.kind else {
            self.terminate(Terminator::TestPresent {
                place: place.clone(),
                some: other,
                none: next,
            });
            self.current = Some(next);
            return fail;
        };
        self.terminate(Terminator::TestPresent {
            place: place.clone(),
            some: next,
            none: other,
        });
        self.current = Some(next);
        if matches!(inner.kind, PatternKind::Wild) {
            return fail;
        }
        let mut at = place.clone();
        at.projections.push(Projection::Some);
        self.test(inner, &at, payload, fail, or_tried)
    }

    /// `switch place [literal: next] otherwise fail`, leaving `current` at `next`.
    fn switch_value(&mut self, place: &Place, literal: Const, fail: Target) {
        let (next, otherwise) = (self.new_block(), self.realize(fail));
        self.terminate(Terminator::SwitchValue {
            operand: Operand::Read(place.clone()),
            arms: vec![(literal, next)],
            otherwise: Some(otherwise),
        });
        self.current = Some(next);
    }

    /// `a0 | … | am`: `tried = 0`, then the dispatch, a switch on `tried` to each
    /// alternative's test. An alternative's failure sets `tried` to the next index and goes
    /// back to the dispatch, which goes to `fail` past the last. Every alternative's success
    /// joins in one block, where `current` is left. Returns the retry target.
    fn alternatives(
        &mut self,
        alternatives: &[Pattern],
        place: &Place,
        ty: Type,
        fail: Target,
        or_tried: &mut FxHashMap<usize, LocalId>,
    ) -> (Target, LocalId) {
        let tried = self.temp(Type::I64);
        self.locals[tried.0].name = Some("tried".to_owned());
        self.push(Statement::Assign {
            dest: Some(tried),
            value: Rvalue::Use(Operand::Const(index_const(0))),
        });
        let (dispatch, join) = (self.new_block(), self.new_block());
        self.goto(dispatch);
        let mut starts = Vec::with_capacity(alternatives.len());
        let mut retries = Vec::with_capacity(alternatives.len());
        for (i, alternative) in alternatives.iter().enumerate() {
            let start = self.new_block();
            let next = self.target(Kind::Next {
                tried,
                index: i + 1,
                dispatch,
            });
            self.current = Some(start);
            retries.push(self.test(alternative, place, ty, next, Some(or_tried)));
            self.goto(join);
            starts.push((index_const(i), start));
        }
        let otherwise = Some(self.realize(fail));
        self.blocks[dispatch.0].term = Terminator::SwitchValue {
            operand: Operand::Read(whole(tried)),
            arms: starts,
            otherwise,
        };
        self.current = Some(join);
        let target = self.target(Kind::Retry {
            tried,
            retries,
            fail,
        });
        (target, tried)
    }

    /// Lowers `a0 | ... | am` as a straight-line DAG with no `tried` local or loop header,
    /// for binding-free and guard-free `is` pattern tests.
    fn alternatives_no_retry(
        &mut self,
        alternatives: &[Pattern],
        place: &Place,
        ty: Type,
        fail: Target,
    ) {
        let join = self.new_block();
        for (i, alternative) in alternatives.iter().enumerate() {
            let is_last = i + 1 == alternatives.len();
            let alt_fail = if is_last {
                fail
            } else {
                self.target(Kind::Fail)
            };
            self.test(alternative, place, ty, alt_fail, None);
            if self.current.is_some() {
                self.goto(join);
            }
            if !is_last {
                let Some(next_bb) = self.targets[alt_fail.0].block else {
                    break;
                };
                self.current = Some(next_bb);
            }
        }
        self.current = Some(join);
    }

    /// Dedicated read-only place resolver used only by `lower_is`, accepting counted and uncounted
    /// `NoCopy` locals, struct fields, and index places without touching `borrowed_place`.
    fn test_place(&mut self, e: &Expr) -> BorrowedPlace {
        let move_only = self.is_move_only(e.ty);
        if let ExprKind::Local(local) = &e.kind {
            if self.borrowed.get(local.0) == Some(&true) {
                self.consulted[local.0] = true;
                return BorrowedPlace::Place(whole(*local));
            }
            if self.env_locals.get(local.0) == Some(&true)
                || move_only
                || (self.guarded[local.0] && !self.guard.contains(local))
            {
                return BorrowedPlace::Place(whole(*local));
            }
            return BorrowedPlace::NotBorrowable;
        }
        if !move_only {
            return BorrowedPlace::NotBorrowable;
        }
        if let ExprKind::StructField { base, index } = &e.kind {
            let mut place = match self.test_place(base) {
                BorrowedPlace::Place(place) => place,
                other => return other,
            };
            self.push_field(&mut place, base.ty, *index);
            return BorrowedPlace::Place(place);
        }
        if let ExprKind::Index { base, index } = &e.kind {
            let mut place = match self.test_place(base) {
                BorrowedPlace::Place(place) => place,
                other => return other,
            };
            let Some(op) = self.operand(index) else {
                return BorrowedPlace::Diverged;
            };
            let at = match op {
                Operand::Read(p)
                    if p.projections.is_empty()
                        && p.local.0 < self.declared.len()
                        && self.declared[p.local.0].mutable =>
                {
                    let t = self.temp(index.ty);
                    self.push(Statement::Assign {
                        dest: Some(t),
                        value: Rvalue::Use(Operand::Read(p)),
                    });
                    Operand::Read(whole(t))
                }
                other => other,
            };
            place.projections.push(Projection::Index {
                index: at,
                span: index.span,
            });
            return BorrowedPlace::Place(place);
        }
        BorrowedPlace::NotBorrowable
    }

    fn prepare_is(&mut self, scrutinee: &Expr) -> Option<(Place, Option<LocalId>)> {
        let (place, owned) = match self.test_place(scrutinee) {
            BorrowedPlace::Diverged => return None,
            BorrowedPlace::Place(place) => (place, None),
            BorrowedPlace::NotBorrowable => {
                let temp = self.temp_of(scrutinee)?;
                let counted = self.locals[temp.0].counted;
                (whole(temp), counted.then_some(temp))
            }
        };
        if let Some(temp) = owned
            && self.tracks_scope(temp)
        {
            self.scope.push((temp, false));
        }
        Some((place, owned))
    }

    fn finish_is_scope(&mut self, owned: Option<LocalId>) {
        if let Some(temp) = owned
            && self.tracks_scope(temp)
        {
            let popped = self.scope.pop();
            debug_assert_eq!(
                popped,
                Some((temp, false)),
                "the `is` scrutinee temp should top the scope stack"
            );
        }
    }

    /// Lowers `scrutinee is pattern` into `dest`, testing places in place and releasing any owned
    /// temporary on both the pass and fail paths before joining.
    pub(super) fn lower_is(&mut self, scrutinee: &Expr, pattern: &Pattern, dest: Dest) -> Lowered {
        let (place, owned) = self.prepare_is(scrutinee)?;
        let dest = self.target_dest(Type::BOOL, dest);
        let result = match dest {
            Dest::Discard => None,
            Dest::Local(local) => Some(local),
            Dest::Temp => unreachable!("target_dest should resolve Dest::Temp"),
        };
        let fail = self.target(Kind::Fail);
        let _retry = self.test(pattern, &place, scrutinee.ty, fail, None);
        let join = self.new_block();
        if self.current.is_some() {
            if let Some(out) = result {
                self.push(Statement::Assign {
                    dest: Some(out),
                    value: Rvalue::Use(Operand::Const(Const::Bool(true))),
                });
            }
            self.release(owned);
            self.goto(join);
        }
        if let Some(fail_block) = self.targets[fail.0].block {
            self.current = Some(fail_block);
            if let Some(out) = result {
                self.push(Statement::Assign {
                    dest: Some(out),
                    value: Rvalue::Use(Operand::Const(Const::Bool(false))),
                });
            }
            self.release(owned);
            self.goto(join);
        }
        self.finish_is_scope(owned);
        self.current = Some(join);
        Some(result)
    }

    /// Branches straight to `then_bb` or `else_bb` on `expr`, allocating each target only when
    /// a path reaches it. Returns `(then_reached, else_reached)`.
    #[expect(
        clippy::too_many_lines,
        reason = "dispatches And, Or, Not, Is, and leaf conditions into branch targets"
    )]
    fn lower_cond_branch(
        &mut self,
        expr: &Expr,
        then_bb: &mut Option<BlockId>,
        else_bb: &mut Option<BlockId>,
    ) -> (bool, bool) {
        match &expr.kind {
            ExprKind::Binary {
                op: op @ (BinaryOp::And | BinaryOp::Or),
                lhs,
                rhs,
                cover,
            } => {
                let and = *op == BinaryOp::And;
                let sc_id = if self.verify {
                    cover.as_deref().and_then(|c| c.else_id)
                } else {
                    None
                };
                let mut rhs_bb = None;
                let mut sc_bb = None;
                let (lhs_rhs, lhs_sc) = if and {
                    if sc_id.is_some() {
                        self.lower_cond_branch(lhs, &mut rhs_bb, &mut sc_bb)
                    } else {
                        self.lower_cond_branch(lhs, &mut rhs_bb, else_bb)
                    }
                } else {
                    let (to_sc, to_rhs) = if sc_id.is_some() {
                        self.lower_cond_branch(lhs, &mut sc_bb, &mut rhs_bb)
                    } else {
                        self.lower_cond_branch(lhs, then_bb, &mut rhs_bb)
                    };
                    (to_rhs, to_sc)
                };
                let mut then_reached = false;
                let mut else_reached = false;
                if lhs_sc {
                    if let Some(id) = sc_id
                        && let Some(bb) = sc_bb
                    {
                        self.current = Some(bb);
                        self.push(Statement::Cover(id));
                        let target = if and { &mut *else_bb } else { &mut *then_bb };
                        let target = *target.get_or_insert_with(|| self.new_block());
                        self.goto(target);
                    }
                    if and {
                        else_reached = true;
                    } else {
                        then_reached = true;
                    }
                }
                if lhs_rhs && let Some(bb) = rhs_bb {
                    self.current = Some(bb);
                    self.cover(cover.as_deref().and_then(|c| c.then_id));
                    let (rhs_then, rhs_else) = self.lower_cond_branch(rhs, then_bb, else_bb);
                    then_reached |= rhs_then;
                    else_reached |= rhs_else;
                }
                (then_reached, else_reached)
            }
            ExprKind::Unary {
                op: crate::tir::UnaryOp::Not,
                operand,
            } => {
                let (else_reached, then_reached) =
                    self.lower_cond_branch(operand, else_bb, then_bb);
                (then_reached, else_reached)
            }
            ExprKind::Is { scrutinee, pattern } => {
                let Some((place, owned)) = self.prepare_is(scrutinee) else {
                    return (false, false);
                };
                let fail = self.target(Kind::Fail);
                let _ = self.test(pattern, &place, scrutinee.ty, fail, None);
                let pass_bb = self.current;
                let mut else_reached = false;
                if let Some(fail_bb) = self.targets[fail.0].block {
                    self.current = Some(fail_bb);
                    self.release(owned);
                    let target = *else_bb.get_or_insert_with(|| self.new_block());
                    self.goto(target);
                    else_reached = true;
                }
                self.finish_is_scope(owned);
                let mut then_reached = false;
                if let Some(pass_bb) = pass_bb {
                    self.current = Some(pass_bb);
                    self.release(owned);
                    let target = *then_bb.get_or_insert_with(|| self.new_block());
                    self.goto(target);
                    then_reached = true;
                }
                (then_reached, else_reached)
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Call { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::InterfaceCall { .. }
            | ExprKind::DynCall { .. }
            | ExprKind::Struct { .. }
            | ExprKind::StructField { .. }
            | ExprKind::Variant { .. }
            | ExprKind::Wrap(_)
            | ExprKind::ToAny(_)
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Dbg { .. }
            | ExprKind::Panic(_)
            | ExprKind::Assert { .. }
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::FromChars(_)
            | ExprKind::Math { .. }
            | ExprKind::Unary {
                op: crate::tir::UnaryOp::Neg | crate::tir::UnaryOp::BitNot,
                ..
            }
            | ExprKind::Binary {
                op:
                    BinaryOp::Add
                    | BinaryOp::AddUnchecked
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::BitAnd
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
            | ExprKind::Move { .. }
            | ExprKind::Pop { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Concat { .. }
            | ExprKind::Compare { .. }
            | ExprKind::Equal { .. }
            | ExprKind::If { .. }
            | ExprKind::IfSome { .. }
            | ExprKind::Match { .. }
            | ExprKind::Block(_)
            | ExprKind::Loop { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. } => {
                let Some(cond) = self.operand(expr) else {
                    return (false, false);
                };
                let t = *then_bb.get_or_insert_with(|| self.new_block());
                let e = *else_bb.get_or_insert_with(|| self.new_block());
                self.terminate(Terminator::Branch {
                    cond,
                    then: t,
                    else_: e,
                });
                (true, true)
            }
        }
    }

    /// Lowers one `CondClause` of an `If` chain. Returns `false` if evaluation or matching
    /// cannot continue to the next clause (diverged or always-failing).
    #[expect(
        clippy::too_many_lines,
        reason = "handles Cond, LetSome, and LetPattern clauses with own-failure cleanup and box reuse"
    )]
    pub(super) fn lower_if_clause(
        &mut self,
        clause: &crate::tir::CondClause,
        frames: &mut Vec<ClauseCleanup>,
        guarded_to_clear: &mut Vec<LocalId>,
        seeds: &mut Vec<(LocalId, Vec<(Inline, usize)>)>,
        else_entry: &mut Option<BlockId>,
    ) -> bool {
        let clause_cover = clause.cover();
        match clause {
            crate::tir::CondClause::Cond { expr, .. } => {
                let else_id = if self.verify {
                    clause_cover.and_then(|c| c.else_id)
                } else {
                    None
                };
                let direct_else = else_id.is_none() && frames.is_empty();
                let mut then_bb = None;
                let mut fail_bb = if direct_else { *else_entry } else { None };
                let (then_reached, else_reached) = if is_compound_branch_expr(expr)
                    && expr_touches_counted(expr, &self.locals, self.program)
                {
                    let Some(cond) = self.operand(expr) else {
                        return false;
                    };
                    let t = *then_bb.get_or_insert_with(|| self.new_block());
                    let e = *fail_bb.get_or_insert_with(|| self.new_block());
                    self.terminate(Terminator::Branch {
                        cond,
                        then: t,
                        else_: e,
                    });
                    (true, true)
                } else {
                    self.lower_cond_branch(expr, &mut then_bb, &mut fail_bb)
                };
                if else_reached && let Some(fb) = fail_bb {
                    if direct_else {
                        *else_entry = Some(fb);
                    } else {
                        self.current = Some(fb);
                        self.cover(else_id);
                        let target = self.resolve_fail(frames, else_entry);
                        self.goto(target);
                    }
                }
                let Some(tb) = then_reached.then_some(then_bb).flatten() else {
                    return false;
                };
                self.current = Some(tb);
                self.cover(clause_cover.and_then(|c| c.then_id));
                true
            }
            crate::tir::CondClause::LetSome {
                bind, scrutinee, ..
            } => {
                let clause_scope_mark = self.scope.len();
                let (optional, borrowed) = match self.borrowed_place(scrutinee) {
                    BorrowedPlace::Diverged => return false,
                    BorrowedPlace::NotBorrowable => {
                        let Some(optional) = self.temp_of(scrutinee) else {
                            return false;
                        };
                        (optional, false)
                    }
                    BorrowedPlace::Place(place) => {
                        let optional = self.temp(scrutinee.ty);
                        self.owners.insert(optional, place.local);
                        self.push(Statement::Assign {
                            dest: Some(optional),
                            value: Rvalue::Borrow(place),
                        });
                        self.scope.push((optional, true));
                        (optional, true)
                    }
                };
                let then_bb = self.new_block();
                let else_id = if self.verify {
                    clause_cover.and_then(|c| c.else_id)
                } else {
                    None
                };
                let own_release = borrowed;
                let fail_bb = if else_id.is_some() || own_release {
                    self.new_block()
                } else {
                    self.resolve_fail(frames, else_entry)
                };
                self.terminate(Terminator::IfPresent {
                    optional,
                    some: then_bb,
                    none: fail_bb,
                });
                if else_id.is_some() || own_release {
                    self.current = Some(fail_bb);
                    if borrowed {
                        self.push(Statement::End(optional));
                    }
                    if let Some(id) = else_id {
                        self.push(Statement::Cover(id));
                    }
                    let target = self.resolve_fail(frames, else_entry);
                    self.goto(target);
                }
                self.current = Some(then_bb);
                self.cover(clause_cover.and_then(|c| c.then_id));
                self.bind_payload(*bind, optional, borrowed);
                if borrowed {
                    guarded_to_clear.push(*bind);
                }
                let entries = self.scope[clause_scope_mark..].to_vec();
                if !entries.is_empty() {
                    frames.push(ClauseCleanup {
                        entries,
                        block: None,
                    });
                }
                true
            }
            crate::tir::CondClause::LetPattern {
                pattern,
                bindings,
                scrutinee,
                ..
            } => {
                let clause_scope_mark = self.scope.len();
                let borrowed = match self.borrowed_place(scrutinee) {
                    BorrowedPlace::Diverged => return false,
                    BorrowedPlace::NotBorrowable => None,
                    BorrowedPlace::Place(place) => Some(place),
                };
                let borrows = borrowed.is_some();
                let seed = (borrowed.as_ref())
                    .filter(|place| {
                        place.projections.is_empty()
                            && matches!(scrutinee.ty.kind(), TypeKind::Enum(..))
                            && self.borrowed.get(place.local.0) == Some(&true)
                            && !self.is_move_only(scrutinee.ty)
                    })
                    .map(|place| place.local)
                    .filter(|&local| {
                        self.frames.is_empty() && self.mentions.last_in(local, scrutinee)
                    });
                let temp = self.temp(scrutinee.ty);
                let (place, counted) = if let Some(place) = borrowed {
                    (place, false)
                } else {
                    self.locals[temp.0].scope = self.here();
                    if self.into(scrutinee, Dest::Local(temp)).is_none() {
                        return false;
                    }
                    (whole(temp), self.locals[temp.0].counted)
                };
                if counted && self.tracks_scope(temp) {
                    self.scope.push((temp, false));
                }
                for &binding in bindings {
                    self.owners.insert(binding, place.local);
                }
                let start = self.here();
                for &binding in bindings {
                    self.locals[binding.0].scope = start;
                }
                let guards = self.guard.len();
                self.open_guards(bindings);
                let mut or_tried = FxHashMap::default();
                let fail = self.target(Kind::Fail);
                let _ = self.test(pattern, &place, scrutinee.ty, fail, Some(&mut or_tried));
                let pass_bb = self.current;

                // Own-failure edge: end uncommitted borrows, release own scrutinee temp, cover,
                // then jump through the reverse-drop cleanup chain for prior clauses.
                if let Some(fail_bb) = self.targets[fail.0].block {
                    self.blocks[fail_bb.0]
                        .stmts
                        .extend(bindings.iter().map(|&binding| Statement::End(binding)));
                    self.current = Some(fail_bb);
                    if counted {
                        if self.tracks_scope(temp) {
                            self.push(Statement::ScopeRelease(temp));
                        } else {
                            self.push(Statement::Release(temp));
                        }
                    }
                    self.cover(clause_cover.and_then(|c| c.else_id));
                    let target = self.resolve_fail(frames, else_entry);
                    self.goto(target);
                }

                self.current = pass_bb;
                let parts = if counted
                    && (matches!(scrutinee.ty.kind(), TypeKind::Enum(..))
                        || (matches!(scrutinee.ty.kind(), TypeKind::Optional(..))
                            && self.is_move_only(scrutinee.ty)))
                {
                    self.parts(pattern, &place, scrutinee.ty, bindings)
                } else {
                    None
                };
                if parts.is_none()
                    && counted
                    && self.is_move_only(scrutinee.ty)
                    && self.needs_move_or(pattern, scrutinee.ty, bindings)
                {
                    self.close_guards(guards);
                    self.commit_move_or(temp, pattern, &place, scrutinee.ty, bindings, &or_tried);
                } else {
                    self.commit(temp, counted, borrows, guards, bindings, parts);
                }
                if borrows {
                    guarded_to_clear.extend(bindings.iter().copied());
                }
                self.cover(clause_cover.and_then(|c| c.then_id));
                if let Some(param) = seed {
                    let noted = self.noted(pattern, &place, scrutinee.ty, bindings);
                    seeds.push((param, noted));
                }
                let entries = self.scope[clause_scope_mark..].to_vec();
                if !entries.is_empty() {
                    frames.push(ClauseCleanup {
                        entries,
                        block: None,
                    });
                }
                true
            }
        }
    }

    /// Lazily realizes the `O(n)` reverse-drop cleanup chain for committed clause bindings
    /// leading to `else_entry`.
    // shortcut: copyable counted bindings rely on `mir::drops` last-use releases on failure edges
    // rather than explicit cleanup blocks (ADR 0067), matching nested `if let` today; upgrade when
    // custom drop blocks require deterministic reverse drop order.
    fn resolve_fail(
        &mut self,
        frames: &mut [ClauseCleanup],
        else_entry: &mut Option<BlockId>,
    ) -> BlockId {
        let saved = self.current;
        let mut target = None;
        let mut start = 0;
        for i in (0..frames.len()).rev() {
            if let Some(bb) = frames[i].block {
                target = Some(bb);
                start = i + 1;
                break;
            }
        }
        let mut next =
            target.unwrap_or_else(|| *else_entry.get_or_insert_with(|| self.new_block()));
        for frame in &mut frames[start..] {
            let bb = self.new_block();
            self.current = Some(bb);
            for &(local, borrowed) in frame.entries.iter().rev() {
                self.push(if borrowed {
                    Statement::End(local)
                } else {
                    Statement::ScopeRelease(local)
                });
            }
            self.goto(next);
            frame.block = Some(bb);
            next = bb;
        }
        self.current = saved;
        next
    }
}

/// Whether `clause` is a compound boolean condition that `lower_cond_branch` may fan out to
/// multiple false edges.
pub(super) fn is_compound_branch_cond(clause: &crate::tir::CondClause) -> bool {
    matches!(clause, crate::tir::CondClause::Cond { expr, .. } if is_compound_branch_expr(expr))
}

fn is_compound_branch_expr(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Binary {
            op: BinaryOp::And | BinaryOp::Or,
            ..
        } | ExprKind::Unary {
            op: crate::tir::UnaryOp::Not,
            ..
        }
    )
}

/// Returns whether any expression node inside `expr` has a counted type or names a counted local.
fn expr_touches_counted(
    expr: &Expr,
    locals: &[crate::mir::Local],
    program: &crate::tir::Program,
) -> bool {
    let mut found = false;
    expr.visit_nodes(&mut |node| {
        if found {
            return;
        }
        if let crate::tir::Node::Expr(e) = node
            && (e.ty.is_counted(&program.enums, &program.structs)
                || matches!(e.kind, ExprKind::Local(id) if locals.get(id.0).is_some_and(|l| l.counted)))
        {
            found = true;
        }
    });
    found
}

/// Committed scope entries for one `let`-chain clause and its lazy cleanup block.
pub(super) struct ClauseCleanup {
    entries: Vec<(LocalId, bool)>,
    block: Option<BlockId>,
}

/// The value of `tried` that names the alternative `index`.
fn index_const(index: usize) -> Const {
    let index = i64::try_from(index).expect("an alternative's index should fit in an `i64`");
    Const::Int(index, Type::I64)
}

/// The bound `n` of a range pattern on `ty`: a code point for `char`.
fn bound(n: i128, ty: Type) -> Const {
    if ty == Type::CHAR {
        let c = u32::try_from(n)
            .ok()
            .and_then(char::from_u32)
            .expect("the checker should give a `char` range code points");
        Const::Char(c)
    } else {
        Const::Int(super::pack_i64(n), ty)
    }
}

/// What a take-apart commit moves and frees; see `Lowering::parts`.
struct Parts {
    /// Each tested or boxed place, outermost first: the inner type it holds and its place.
    tokens: Vec<(Type, Place)>,
    /// Each counted binding that moves out of its place, with the place.
    moved: Vec<(LocalId, Place)>,
    /// The scrutinee's place, then each token's, and whether that value keeps a counted part
    /// nothing moves or tests.
    rest: Vec<Place>,
    kept: Vec<bool>,
}

impl Parts {
    /// Records the box at `place`, of the enum or struct `ty`, as a token and a value of its own.
    fn token(&mut self, ty: Type, place: &Place) -> usize {
        self.tokens.push((ty, place.clone()));
        self.rest.push(place.clone());
        self.kept.push(false);
        self.rest.len() - 1
    }
}
