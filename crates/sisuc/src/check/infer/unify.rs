//! Type unification, union-find binding, and deferred associated-type wakeups for `Table`.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
use super::{
    BIND_CIRCLE_STEPS, OBLIGATION_VISITS, OPEN_CHILD_STEPS, SPECULATIVE_MATCH_STEPS,
    SPECULATIVE_SUBST_STEPS, UNIFY_ASSOC_STEPS, UNIFY_WAKE_STEPS, UNIFY_WORK_STEPS,
};
use super::{
    Kind, LiteralCheck, LiteralEntry, LocalKind, MarkLocal, Root, Table, Undo, UseConflict,
    Waiting, nominal,
};
use crate::conformance::{BudgetExhausted, spend_budget};
use crate::source::Span;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::InferId;

type NormalizeFn<'a> =
    dyn Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop> + 'a;

impl Table {
    /// Makes `a` and `b` one type, or changes nothing and gives `None`. An `Int` variable unifies
    /// only with `i64`, `u8`, `f64` or another variable; an `Any` variable with any type that does
    /// not hold it (the occurs check). The checks whose variable got a type are returned; inside a
    /// snapshot they stay queued until `keep` returns them.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(in crate::check) fn unify(&mut self, a: Type, b: Type) -> Option<Vec<Waiting>> {
        self.unify_use(a, b, Span::new(0, 0)).ok()
    }

    /// `unify` for a settling use at `at`. On failure, returns the `UseConflict` when an inference
    /// variable disagreed with a type, or `None` when two concrete types disagreed directly.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(in crate::check) fn unify_use(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
    ) -> Result<Vec<Waiting>, Option<UseConflict>> {
        self.unify_use_normalizing(a, b, at, |_| None)
    }

    /// `unify_use` that normalizes concrete `TypeKind::Assoc` types via `normalize`.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(in crate::check) fn unify_use_normalizing(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
        normalize: impl Fn(Type) -> Option<Type>,
    ) -> Result<Vec<Waiting>, Option<UseConflict>> {
        self.unify_use_with(a, b, at, normalize, |_, _, _| true)
    }

    /// `unify_use` that normalizes `TypeKind::Assoc` types via `normalize` and gates Phase-2
    /// open-type wakeups via `can_normalize_open`.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(in crate::check) fn unify_use_with(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
        normalize: impl Fn(Type) -> Option<Type>,
        can_normalize_open: impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
    ) -> Result<Vec<Waiting>, Option<UseConflict>> {
        // Two concrete types with no `Assoc` or wildcard unify only when equal: no snapshot needed.
        if !a.holds_infer()
            && !b.holds_infer()
            && !a.has_assoc()
            && !b.has_assoc()
            && !a.holds_assoc_wild()
            && !b.holds_assoc_wild()
        {
            return if a == b { Ok(Vec::new()) } else { Err(None) };
        }
        let snapshot = self.snapshot();
        match self.unify_pairs(
            a,
            b,
            at,
            &|ty, _| Ok(normalize(ty)),
            &can_normalize_open,
            None,
        ) {
            Ok(()) => Ok(self.keep(snapshot)),
            Err(UnifyStop::Conflict(conflict)) => {
                self.rollback(snapshot);
                Err(conflict.map(|hint| UseConflict {
                    var: InferId(self.find(hint.var.0)),
                    at,
                    ty: self.resolve(hint.ty),
                }))
            }
            Err(UnifyStop::Budget) => {
                unreachable!("unbounded unification should not hit a budget")
            }
        }
    }

    /// Speculatively tests whether `a` and `b` unify within `budget`, then always rolls back.
    /// Returns `Some(true)` on success, `Some(false)` on conflict, and `None` when `budget` runs
    /// out.
    pub(super) fn unify_speculative(
        &mut self,
        a: Type,
        b: Type,
        budget: &mut usize,
        normalize: impl Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop>,
        can_normalize_open: impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
    ) -> Option<bool> {
        #[cfg(test)]
        let match_before = crate::conformance::MATCH_STEPS.get();
        #[cfg(test)]
        let subst_before = crate::types::subst_steps();
        let snapshot = self.snapshot();
        let res = self.unify_pairs(
            a,
            b,
            Span::new(0, 0),
            &normalize,
            &can_normalize_open,
            Some(budget),
        );
        self.rollback(snapshot);
        #[cfg(test)]
        {
            SPECULATIVE_MATCH_STEPS.set(
                SPECULATIVE_MATCH_STEPS.get()
                    + crate::conformance::MATCH_STEPS
                        .get()
                        .saturating_sub(match_before),
            );
            SPECULATIVE_SUBST_STEPS.set(
                SPECULATIVE_SUBST_STEPS.get()
                    + crate::types::subst_steps().saturating_sub(subst_before),
            );
        }
        match res {
            Ok(()) => Some(true),
            Err(UnifyStop::Conflict(_)) => Some(false),
            Err(UnifyStop::Budget) => None,
        }
    }

    /// Whether `left` and `right` unify, by the pairs of their parts. A pair is met once, and a
    /// failure leaves what it did to the caller's rollback.
    ///
    /// Tests of `unify_pairs` must hold linear cost on four shapes:
    /// - an alternating chain;
    /// - `m` waiters on one root bound to an `n`-root type;
    /// - `m` keys sharing one `n`-root child;
    /// - staggered waves binding one root per wave while unready keys wait.
    fn unify_pairs(
        &mut self,
        left: Type,
        right: Type,
        at: Span,
        normalize: &NormalizeFn<'_>,
        can_normalize_open: &dyn Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
        budget: Option<&mut usize>,
    ) -> Result<(), UnifyStop> {
        let mut state = UnifyState {
            work: vec![WorkItem {
                pair: (left, right, None),
                slot: None,
            }],
            deferred: Vec::new(),
            key_waiters: FxHashMap::default(),
            registered: FxHashSet::default(),
            remaining: FxHashMap::default(),
            root_parents: FxHashMap::default(),
            type_parents: FxHashMap::default(),
            phase2_watch: FxHashSet::default(),
            phase2_parents: FxHashMap::default(),
            assoc_keys: FxHashMap::default(),
            dirty_open: FxHashSet::default(),
            met: FxHashSet::default(),
            budget,
        };
        let mut log_cursor = self.log.len();
        loop {
            while let Some(item) = state.work.pop() {
                #[cfg(test)]
                UNIFY_WORK_STEPS.set(UNIFY_WORK_STEPS.get() + 1);
                state.spend(1)?;
                self.unify_work_item(item, at, normalize, can_normalize_open, &mut state)?;
            }
            let log_end = self.log.len();
            self.wake_deferred_assoc(log_cursor, log_end, can_normalize_open, &mut state)?;
            log_cursor = log_end;
            if state.work.is_empty() && !state.dirty_open.is_empty() {
                self.wake_dirty_assoc(normalize, &mut state)?;
            }
            if state.work.is_empty() {
                let Some((raw_left, raw_right, outer)) =
                    state.deferred.into_iter().flatten().next()
                else {
                    return Ok(());
                };
                let left = self.resolve_budgeted(raw_left, &mut state.budget)?;
                let right = self.resolve_budgeted(raw_right, &mut state.budget)?;
                let local = self.conflict_pair(left, right, left, right);
                return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
            }
        }
    }

    /// Re-queues every slot waiting on `keys` in deterministic slot order.
    fn queue_woken_keys(
        &self,
        keys: impl IntoIterator<Item = AssocKey>,
        state: &mut UnifyState<'_>,
    ) -> Result<(), UnifyStop> {
        let mut woken = Vec::new();
        for key in keys {
            if let Some(slots) = state.key_waiters.remove(&key) {
                woken.extend(slots);
            }
        }
        woken.sort_unstable();
        for idx in woken.into_iter().rev() {
            state.spend(1)?;
            #[cfg(test)]
            UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
            let (l, r, o) = state.deferred[idx]
                .take()
                .expect("woken slot should hold a deferred pair");
            let left = self.resolve_budgeted(l, &mut state.budget)?;
            let right = self.resolve_budgeted(r, &mut state.budget)?;
            state.work.push(WorkItem {
                pair: (left, right, o),
                slot: Some(idx),
            });
        }
        Ok(())
    }

    fn decrement_open_parent(
        parent: Type,
        state: &mut UnifyState<'_>,
        closed_queue: &mut VecDeque<Type>,
    ) {
        let rem = state
            .remaining
            .get_mut(&parent)
            .expect("registered open parent should have a remaining count");
        *rem -= 1;
        if *rem == 0 {
            closed_queue.push_back(parent);
        } else if state.phase2_watch.contains(&parent) {
            state.dirty_open.insert(parent);
        }
    }

    /// Registers an open compound type and its open descendants in the dependency DAG once.
    fn register_open_type(&self, ty: Type, state: &mut UnifyState<'_>) -> Result<(), UnifyStop> {
        let mut stack = vec![ty];
        while let Some(t) = stack.pop() {
            if !state.registered.insert(t) {
                continue;
            }
            let mut rem = 0usize;
            for_each_open_child_budgeted(t, &mut state.budget, |child| {
                let inserted = if let TypeKind::Infer(v) = child.kind() {
                    let root = self.find(v.0);
                    state.root_parents.entry(root).or_default().insert(t)
                } else {
                    let added = state.type_parents.entry(child).or_default().insert(t);
                    if added {
                        stack.push(child);
                    }
                    added
                };
                if inserted {
                    #[cfg(test)]
                    UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
                    rem += 1;
                }
            })?;
            state.remaining.insert(t, rem);
        }
        Ok(())
    }

    /// Marks `ty` and its open non-`Infer` descendants as Phase-2-watched in the DAG once.
    fn mark_phase2(ty: Type, state: &mut UnifyState<'_>) -> Result<(), UnifyStop> {
        let mut stack = vec![ty];
        while let Some(t) = stack.pop() {
            if !state.phase2_watch.insert(t) {
                continue;
            }
            for_each_open_child_budgeted(t, &mut state.budget, |child| {
                if !matches!(child.kind(), TypeKind::Infer(_)) {
                    state.phase2_parents.entry(child).or_default().insert(t);
                    stack.push(child);
                }
            })?;
        }
        Ok(())
    }

    /// Replays `self.log[log_cursor..log_end]` on the open-type DAG and wakes every `AssocKey`
    /// whose open side just closed.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive Undo match keeps log replay and closed-queue propagation together"
    )]
    fn wake_deferred_assoc(
        &self,
        log_cursor: usize,
        log_end: usize,
        can_normalize_open: &dyn Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
        state: &mut UnifyState<'_>,
    ) -> Result<(), UnifyStop> {
        let mut closed_queue = VecDeque::new();
        for index in log_cursor..log_end {
            match self.log[index] {
                Undo::Union { child, root, .. } => {
                    let Some(child_set) = state.root_parents.remove(&child) else {
                        continue;
                    };
                    let parent_set = state.root_parents.entry(root).or_default();
                    let smaller = if child_set.len() > parent_set.len() {
                        std::mem::replace(parent_set, child_set)
                    } else {
                        child_set
                    };
                    spend_budget(&mut state.budget, smaller.len())
                        .map_err(|BudgetExhausted| UnifyStop::Budget)?;
                    for parent in smaller {
                        #[cfg(test)]
                        UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
                        if state.phase2_watch.contains(&parent) {
                            state.dirty_open.insert(parent);
                        }
                        if !parent_set.insert(parent) {
                            // `parent` stays in `root_parents[root]`, so `remaining` stays > 0.
                            *state
                                .remaining
                                .get_mut(&parent)
                                .expect("registered open parent should have a remaining count") -=
                                1;
                        }
                    }
                }
                Undo::Bind { root, .. } => {
                    let Some(parents) = state.root_parents.remove(&root) else {
                        continue;
                    };
                    let root_ty = Type::intern(TypeKind::Infer(InferId(root)));
                    let bound = self.resolve_budgeted(root_ty, &mut state.budget)?;
                    if bound.holds_infer() {
                        self.register_open_type(bound, state)?;
                        let mut watch_bound = false;
                        for parent in parents {
                            state.spend(1)?;
                            #[cfg(test)]
                            UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
                            if state.phase2_watch.contains(&parent) {
                                let still_watch = if let TypeKind::Assoc(base, iface, args, _) =
                                    parent.kind()
                                    && base == root_ty
                                    && !state.assoc_keys.get(&parent).is_some_and(|ks| {
                                        ks.iter().any(|k| matches!(k, (Some(_), Some(_))))
                                    }) {
                                    can_normalize_open(bound, iface, args)
                                } else {
                                    true
                                };
                                if still_watch {
                                    state.dirty_open.insert(parent);
                                    state
                                        .phase2_parents
                                        .entry(bound)
                                        .or_default()
                                        .insert(parent);
                                    watch_bound = true;
                                }
                            }
                            if !state.type_parents.entry(bound).or_default().insert(parent) {
                                // `parent` stays in `type_parents[bound]`, so `remaining > 0`.
                                *state.remaining.get_mut(&parent).expect(
                                    "registered open parent should have a remaining count",
                                ) -= 1;
                            }
                        }
                        if watch_bound {
                            Self::mark_phase2(bound, state)?;
                        }
                    } else {
                        for parent in parents {
                            state.spend(1)?;
                            #[cfg(test)]
                            UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
                            Self::decrement_open_parent(parent, state, &mut closed_queue);
                        }
                    }
                }
                Undo::Poison { .. }
                | Undo::Reported { .. }
                | Undo::Done { .. }
                | Undo::Literal { .. }
                | Undo::Obligation { .. }
                | Undo::Move { .. }
                | Undo::Cursors { .. }
                | Undo::Refill { .. }
                | Undo::Settled { .. }
                | Undo::Held { .. }
                | Undo::Open { .. }
                | Undo::Local { .. }
                | Undo::LocalMemo { .. }
                | Undo::Close { .. }
                | Undo::Touch
                | Undo::TakeTouched(_)
                | Undo::PushTouched(_)
                | Undo::Owner { .. }
                | Undo::IntUse { .. }
                | Undo::BoundUse { .. }
                | Undo::Conflict { .. }
                | Undo::EarliestLiteral { .. }
                | Undo::PendingOwner
                | Undo::LiteralOrigin { .. }
                | Undo::PendingLiteralOrigin { .. } => {}
            }
        }
        let mut ready_keys = FxHashSet::default();
        while let Some(node) = closed_queue.pop_front() {
            state.spend(1)?;
            state.phase2_parents.remove(&node);
            if let Some(keys) = state.assoc_keys.get(&node) {
                ready_keys.extend(keys.iter().copied());
            }
            if let Some(parents) = state.type_parents.remove(&node) {
                for parent in parents {
                    state.spend(1)?;
                    #[cfg(test)]
                    UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
                    Self::decrement_open_parent(parent, state, &mut closed_queue);
                }
            }
        }
        self.queue_woken_keys(ready_keys, state)?;
        Ok(())
    }

    /// Phase 2 wakeup: walks dirty Phase-2-watched types once `work` drains and wakes keys that now
    /// make progress.
    fn wake_dirty_assoc(
        &self,
        normalize: &NormalizeFn<'_>,
        state: &mut UnifyState<'_>,
    ) -> Result<(), UnifyStop> {
        let mut visited = FxHashSet::default();
        let mut queue = VecDeque::new();
        for node in state.dirty_open.drain() {
            visited.insert(node);
            queue.push_back(node);
        }
        let mut candidate_keys = FxHashSet::default();
        while let Some(node) = queue.pop_front() {
            state.spend(1)?;
            #[cfg(test)]
            UNIFY_WAKE_STEPS.set(UNIFY_WAKE_STEPS.get() + 1);
            if let Some(keys) = state.assoc_keys.get(&node) {
                spend_budget(&mut state.budget, keys.len())
                    .map_err(|BudgetExhausted| UnifyStop::Budget)?;
                for &key in keys {
                    if state.key_waiters.contains_key(&key) {
                        candidate_keys.insert(key);
                    }
                }
            }
            if let Some(parents) = state.phase2_parents.get(&node) {
                spend_budget(&mut state.budget, parents.len())
                    .map_err(|BudgetExhausted| UnifyStop::Budget)?;
                for &parent in parents {
                    if visited.insert(parent) {
                        queue.push_back(parent);
                    }
                }
            }
        }
        let mut side_cache: FxHashMap<Type, bool> = FxHashMap::default();
        let mut side_progress =
            |side: Option<Type>, budget: &mut Option<&mut usize>| -> Result<bool, UnifyStop> {
                let Some(s) = side else {
                    return Ok(false);
                };
                if let Some(&cached) = side_cache.get(&s) {
                    return Ok(cached);
                }
                let resolved = self.resolve_budgeted(s, budget)?;
                let progress = normalize(resolved, budget)?.is_some_and(|n| n != resolved);
                side_cache.insert(s, progress);
                Ok(progress)
            };
        let mut ready_keys = Vec::new();
        for key in candidate_keys {
            state.spend(1)?;
            let eq_progress = match key {
                (Some(l), Some(r)) => {
                    self.resolve_budgeted(l, &mut state.budget)?
                        == self.resolve_budgeted(r, &mut state.budget)?
                }
                _ => false,
            };
            if eq_progress
                || side_progress(key.0, &mut state.budget)?
                || side_progress(key.1, &mut state.budget)?
            {
                ready_keys.push(key);
            }
        }
        self.queue_woken_keys(ready_keys, state)
    }

    fn defer_assoc(
        &self,
        pair: UnifyPair,
        slot: Option<usize>,
        can_normalize_open: &dyn Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
        state: &mut UnifyState<'_>,
    ) -> Result<(), UnifyStop> {
        let idx = if let Some(idx) = slot {
            idx
        } else {
            let idx = state.deferred.len();
            state.deferred.push(None);
            idx
        };
        let (left, right, _) = pair;
        state.deferred[idx] = Some(pair);
        let key = (assoc_side_key(left), assoc_side_key(right));
        let entry = state.key_waiters.entry(key);
        let is_new = matches!(entry, std::collections::hash_map::Entry::Vacant(_));
        entry.or_default().push(idx);
        if is_new {
            let watch_phase2 = matches!(key, (Some(_), Some(_)))
                || [key.0, key.1].into_iter().flatten().any(|side| {
                    let TypeKind::Assoc(base, iface, args, _) = side.kind() else {
                        unreachable!("`assoc_side_key` should return only `Assoc` types");
                    };
                    can_normalize_open(base, iface, args)
                });
            for side in [key.0, key.1].into_iter().flatten() {
                state.assoc_keys.entry(side).or_default().push(key);
                self.register_open_type(side, state)?;
                if watch_phase2 {
                    Self::mark_phase2(side, state)?;
                }
            }
        }
        Ok(())
    }

    fn normalize_assoc_side(
        &self,
        mut ty: Type,
        normalize: &NormalizeFn<'_>,
        budget: &mut Option<&mut usize>,
    ) -> Result<Type, UnifyStop> {
        while matches!(ty.kind(), TypeKind::Assoc(..)) {
            #[cfg(test)]
            UNIFY_ASSOC_STEPS.set(UNIFY_ASSOC_STEPS.get() + 1);
            let resolved = self.resolve_budgeted(ty, budget)?;
            let Some(normal) = normalize(resolved, budget)? else {
                return Ok(resolved);
            };
            let next = self.shallow(normal);
            if next == resolved {
                return Ok(resolved);
            }
            ty = next;
        }
        Ok(ty)
    }

    fn unify_work_item(
        &mut self,
        WorkItem {
            pair: (raw_left, raw_right, outer),
            slot,
        }: WorkItem,
        at: Span,
        normalize: &NormalizeFn<'_>,
        can_normalize_open: &dyn Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
        state: &mut UnifyState<'_>,
    ) -> Result<(), UnifyStop> {
        let left =
            self.normalize_assoc_side(self.shallow(raw_left), normalize, &mut state.budget)?;
        let right =
            self.normalize_assoc_side(self.shallow(raw_right), normalize, &mut state.budget)?;
        if left == right || left.is_assoc_wild() || right.is_assoc_wild() {
            return Ok(());
        }
        // A type with no variable, `Assoc`, or wildcard equals another only when it is one type.
        if !left.holds_infer()
            && !right.holds_infer()
            && !left.has_assoc()
            && !right.has_assoc()
            && !left.holds_assoc_wild()
            && !right.holds_assoc_wild()
        {
            let local = self.conflict_pair(raw_left, raw_right, left, right);
            return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
        }
        match (left.kind(), right.kind()) {
            (TypeKind::Infer(x), TypeKind::Infer(y)) => {
                let (xk, yk) = (self.sets.root(x.0), self.sets.root(y.0));
                if xk.conflict.is_some() && (yk.kind != Kind::Any || yk.conflict.is_some()) {
                    return Err(UnifyStop::Conflict(Some(ConflictHint {
                        var: x,
                        ty: right,
                    })));
                }
                if yk.conflict.is_some() && xk.kind != Kind::Any {
                    return Err(UnifyStop::Conflict(Some(ConflictHint { var: y, ty: left })));
                }
                if matches!(
                    (xk.kind, yk.kind),
                    (Kind::Integer, Kind::Float) | (Kind::Float, Kind::Integer)
                ) {
                    let local = self.conflict_pair(raw_left, raw_right, left, right);
                    return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
                }
                self.union(x.0, y.0, at);
            }
            (TypeKind::Infer(var), _) => {
                if !self.bind_work_var(var.0, right, at, state.speculative()) {
                    if matches!(right.kind(), TypeKind::Assoc(..)) && right.holds_infer() {
                        self.defer_assoc((left, right, outer), slot, can_normalize_open, state)?;
                    } else {
                        let local = self.conflict_pair(raw_left, raw_right, left, right);
                        return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
                    }
                }
            }
            (_, TypeKind::Infer(var)) => {
                if !self.bind_work_var(var.0, left, at, state.speculative()) {
                    if matches!(left.kind(), TypeKind::Assoc(..)) && left.holds_infer() {
                        self.defer_assoc((left, right, outer), slot, can_normalize_open, state)?;
                    } else {
                        let local = self.conflict_pair(raw_left, raw_right, left, right);
                        return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
                    }
                }
            }
            _ if (matches!(left.kind(), TypeKind::Assoc(..)) && left.holds_infer())
                || (matches!(right.kind(), TypeKind::Assoc(..)) && right.holds_infer()) =>
            {
                // Defer an unresolved `Assoc` before `state.met` so root wakeups re-check it.
                self.defer_assoc((left, right, outer), slot, can_normalize_open, state)?;
            }
            _ if !state.met.insert((left, right)) => {}
            (TypeKind::Array(ours), TypeKind::Array(theirs))
            | (TypeKind::Optional(ours), TypeKind::Optional(theirs)) => {
                let local = self.conflict_pair(raw_left, raw_right, left, right);
                state.work.push(WorkItem {
                    pair: (ours, theirs, self.pick_conflict(outer, local)),
                    slot: None,
                });
            }
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _)
                if let (Some((from, ours)), Some((to, theirs))) =
                    (nominal(left), nominal(right))
                    && from == to =>
            {
                state.spend(ours.get().len())?;
                let local = self.conflict_pair(raw_left, raw_right, left, right);
                let next = self.pick_conflict(outer, local);
                pair_args(&mut state.work, ours, theirs, next);
            }
            (TypeKind::Function(op, or, om), TypeKind::Function(tp, tr, tm))
                if om == tm && op.get().len() == tp.get().len() =>
            {
                state.spend(1 + op.get().len())?;
                let local = self.conflict_pair(raw_left, raw_right, left, right);
                let next = self.pick_conflict(outer, local);
                state.work.push(WorkItem {
                    pair: (or, tr, next),
                    slot: None,
                });
                pair_args(&mut state.work, op, tp, next);
            }
            _ => {
                let local = self.conflict_pair(raw_left, raw_right, left, right);
                return Err(UnifyStop::Conflict(self.pick_conflict(outer, local)));
            }
        }
        Ok(())
    }

    /// The conflict candidate for a pair `(raw_left, raw_right)` whose shallow forms are
    /// `(left, right)`. Prefer an `of_local` root, then a bound root, over an open literal
    /// variable so the conflict blames the local instead of the temporary literal.
    fn conflict_pair(
        &self,
        raw_left: Type,
        raw_right: Type,
        left: Type,
        right: Type,
    ) -> Option<ConflictHint> {
        match (raw_left.kind(), raw_right.kind()) {
            (TypeKind::Infer(l), TypeKind::Infer(r)) => {
                let (l_root, r_root) = (self.find(l.0), self.find(r.0));
                let (l_known, r_known) = (self.sets.root(l_root), self.sets.root(r_root));
                let pick_right = (!l_known.of_local() && r_known.of_local())
                    || (l_known.of_local() == r_known.of_local()
                        && l_known.bound.is_none()
                        && r_known.bound.is_some());
                if pick_right {
                    Some(ConflictHint {
                        var: InferId(r_root),
                        ty: left,
                    })
                } else {
                    Some(ConflictHint {
                        var: InferId(l_root),
                        ty: right,
                    })
                }
            }
            (TypeKind::Infer(id), _) => Some(ConflictHint {
                var: InferId(self.find(id.0)),
                ty: right,
            }),
            (_, TypeKind::Infer(id)) => Some(ConflictHint {
                var: InferId(self.find(id.0)),
                ty: left,
            }),
            _ => None,
        }
    }

    /// Picks between an enclosing conflict `outer` and an inner pair's `local` candidate.
    /// Keeps the outermost `of_local` variable when present, and upgrades a non-local `outer`
    /// to an inner `of_local` variable.
    fn pick_conflict(
        &self,
        outer: Option<ConflictHint>,
        local: Option<ConflictHint>,
    ) -> Option<ConflictHint> {
        match (outer, local) {
            (Some(outer), Some(local))
                if !self.sets.root(self.find(outer.var.0)).of_local()
                    && self.sets.root(self.find(local.var.0)).of_local() =>
            {
                Some(local)
            }
            (Some(outer), _) => Some(outer),
            (None, local) => local,
        }
    }

    /// Puts the open roots `x` and `y` in one set. `Integer` and `Float` win over `Int`, and
    /// numeric kinds win over `Any`.
    fn union(&mut self, x: u32, y: u32, at: Span) {
        let (big, small) = if self.sets.root(x).size >= self.sets.root(y).size {
            (x, y)
        } else {
            (y, x)
        };
        let (was, other) = (self.sets.root(big), self.sets.root(small));
        let child_stamp = self.sets.link(small, big);
        let kind = match (was.kind, other.kind) {
            (Kind::Integer, Kind::Float) | (Kind::Float, Kind::Integer) => {
                unreachable!("unify_work_item should reject Integer/Float union")
            }
            (Kind::Float, Kind::Float | Kind::Int | Kind::Any)
            | (Kind::Int | Kind::Any, Kind::Float) => Kind::Float,
            (Kind::Integer, Kind::Integer | Kind::Int | Kind::Any)
            | (Kind::Int | Kind::Any, Kind::Integer) => Kind::Integer,
            (Kind::Int, Kind::Int | Kind::Any) | (Kind::Any, Kind::Int) => Kind::Int,
            (Kind::Any, Kind::Any) => Kind::Any,
        };
        let root_stamp = self.sets.set_root(
            big,
            Root {
                size: was.size + other.size,
                kind,
                bound: None,
                local: was.local.max(other.local),
                poisoned: was.poisoned || other.poisoned,
                reported: was.reported || other.reported,
                conflict: was.conflict.or(other.conflict),
                earliest_literal: earlier_literal(was.earliest_literal, other.earliest_literal),
            },
        );
        if self.track_final {
            self.final_unions.push((small, big));
        }
        if (was.kind == Kind::Any) != (other.kind == Kind::Any) {
            let any_start = if was.kind == Kind::Any { big } else { small };
            self.rewatch_any_to_int(any_start);
        }
        self.swap_next(big, small);
        self.record(Undo::Union {
            child: small,
            root: big,
            was,
            stamps: (child_stamp, root_stamp),
        });
        if let Some(owner) = self.slots[small as usize].owner {
            self.set_owner(big, owner);
        }
        if let Some(origin) = self.slots[small as usize].literal_origin {
            self.set_literal_origin(big, origin);
        }
        if let Some(existing) = self.slots[small as usize].int_use {
            let current = self.slots[big as usize].int_use;
            if current.is_none_or(|c| existing.start() < c.start()) {
                self.slots[big as usize].int_use = Some(existing);
                self.record(Undo::IntUse {
                    root: big,
                    was: current,
                });
            }
        }
        if (was.kind == Kind::Any && other.kind != Kind::Any)
            || (other.kind == Kind::Any && was.kind != Kind::Any)
        {
            self.set_int_use(big, at);
        }
        self.touch(big);
    }

    /// Walks the `Any`-side circular `next` list on an `Any -> Int` union to move obligations to
    /// remaining `Any` roots or notify final settlement.
    fn rewatch_any_to_int(&mut self, any_start: u32) {
        let mut node = any_start;
        loop {
            if self.track_final {
                self.final_bound.push(node);
            }
            for entry in 0..self.slots[node as usize].waiting.len() {
                let ob_idx = self.slots[node as usize].waiting[entry];
                if self.obligations[ob_idx].done {
                    continue;
                }
                debug_assert_eq!(
                    self.obligations[ob_idx].at, node,
                    "an `Any` node's live waiting obligation should still watch that node"
                );
                let (next, (was_any, was_int, was_dirty)) = self.advance_any_cursor(ob_idx);
                if let Some(next) = next {
                    self.obligations[ob_idx].at = next;
                    self.slots[next as usize].waiting.push(ob_idx);
                    self.record(Undo::Move {
                        obligation: ob_idx,
                        from: node,
                        to: next,
                        was_any,
                        was_int,
                        was_dirty,
                    });
                } else {
                    let ob = &self.obligations[ob_idx];
                    if (ob.any_cursor, ob.int_cursor, ob.dirty_any) != (was_any, was_int, was_dirty)
                    {
                        self.record(Undo::Cursors {
                            obligation: ob_idx,
                            was_any,
                            was_int,
                            was_dirty,
                        });
                    }
                    if self.track_final {
                        self.int_woken.push(ob_idx);
                    }
                }
            }
            node = self.slots[node as usize].next;
            if node == any_start {
                break;
            }
        }
    }

    /// Binds `root` to `other`, or verifies compatibility without binding when `other` holds
    /// `ASSOC_WILD`.
    fn bind_work_var(&mut self, root: u32, other: Type, at: Span, speculative: bool) -> bool {
        if other.holds_assoc_wild() {
            let known = self.sets.root(root);
            known.conflict.is_none() && known.kind == Kind::Any && !self.occurs(root, other)
        } else {
            self.bind(root, other, at, speculative)
        }
    }

    /// Gives the open root `root` the type `ty`, which is no open variable. It fails when the kind
    /// of the root does not take `ty`, or `ty` holds the root. The checks that wait are ready then.
    fn bind(&mut self, root: u32, ty: Type, at: Span, speculative: bool) -> bool {
        debug_assert!(
            !ty.holds_assoc_wild(),
            "ASSOC_WILD should never be bound into the table"
        );
        let known = self.sets.root(root);
        if known.conflict.is_some() {
            return false;
        }
        match known.kind {
            Kind::Int if !ty.is_number() => {
                return false;
            }
            Kind::Integer if !ty.is_int() => {
                return false;
            }
            Kind::Float if !ty.is_float() => {
                return false;
            }
            Kind::Any if self.occurs(root, ty) => return false,
            Kind::Int | Kind::Integer | Kind::Float | Kind::Any => {}
        }
        self.bind_raw(root, ty);
        if speculative {
            return true;
        }
        self.set_bound_use(root, at);
        match known.local {
            LocalKind::NonLocal => {}
            LocalKind::DeferredJoin => {
                let owner = self.slots[root as usize].owner;
                self.mark_local_as(ty, MarkLocal::Deferred, owner, owner.map(|_| at));
            }
            LocalKind::UserLocal => {
                let owner = self.slots[root as usize].owner;
                self.mark_local_as(ty, MarkLocal::Promote, owner, owner.map(|_| at));
            }
        }
        if ty.holds_infer()
            && let Some(origin) = self.slots[root as usize].literal_origin
        {
            let local = known.of_local() || !self.holds_non_local(ty);
            if local {
                self.pending_local_origins.push((ty, origin));
            } else {
                self.pending_non_local_origins.push((ty, origin));
            }
            self.record(Undo::PendingLiteralOrigin { local });
        }
        if known.reported && ty.holds_infer() {
            self.mark_reported(ty);
        }
        let use_at = (known.of_local() && at != Span::new(0, 0)).then_some(at);
        let introduced_open = ty.holds_infer();
        let mut at_node = root;
        loop {
            #[cfg(test)]
            BIND_CIRCLE_STEPS.set(BIND_CIRCLE_STEPS.get() + 1);
            if self.track_final {
                self.final_bound.push(at_node);
            }
            if !known.poisoned {
                for &entry in &self.slots[at_node as usize].literals {
                    match entry {
                        LiteralEntry::Literal(check) => {
                            let use_at = use_at.filter(|&u| {
                                !spans_overlap(u, check.span)
                                    && check.negative.is_none_or(|n| !spans_overlap(u, n))
                            });
                            self.ready.push(Waiting::Literal { check, ty, use_at });
                        }
                        LiteralEntry::Negation(neg_at) => {
                            let use_at = use_at.filter(|&u| !spans_overlap(u, neg_at));
                            self.ready.push(Waiting::Negation {
                                at: neg_at,
                                ty,
                                use_at,
                            });
                        }
                        LiteralEntry::Float { span, f32_bits } => {
                            let use_at = use_at.filter(|&u| !spans_overlap(u, span));
                            self.ready.push(Waiting::FloatLiteral {
                                span,
                                f32_bits,
                                ty,
                                use_at,
                            });
                        }
                    }
                }
            }
            self.wake(at_node, introduced_open);
            at_node = self.slots[at_node as usize].next;
            if at_node == root {
                break;
            }
        }
        true
    }

    /// Looks at each obligation that waits at the variable `at`, whose root just got a type: it is
    /// ready when its type holds no open variable, and else it waits at the next one.
    fn wake(&mut self, at: u32, introduced_open: bool) {
        for entry in 0..self.slots[at as usize].waiting.len() {
            let obligation = self.slots[at as usize].waiting[entry];
            if self.obligations[obligation].done || self.obligations[obligation].at != at {
                continue;
            }
            #[cfg(test)]
            OBLIGATION_VISITS.set(OBLIGATION_VISITS.get() + 1);
            let (next, (was_any, was_int, was_dirty)) =
                self.next_watch_root(obligation, introduced_open);
            if let Some(next) = next {
                self.obligations[obligation].at = next;
                self.slots[next as usize].waiting.push(obligation);
                self.record(Undo::Move {
                    obligation,
                    from: at,
                    to: next,
                    was_any,
                    was_int,
                    was_dirty,
                });
                if self.track_final && self.default_numeric_ty(next).is_some() {
                    self.int_woken.push(obligation);
                }
            } else {
                let ob = &self.obligations[obligation];
                debug_assert_eq!(
                    (ob.any_cursor, ob.int_cursor, ob.dirty_any),
                    (was_any, was_int, was_dirty),
                    "next_watch_root should return None only with reset cursors"
                );
                let ty = self.resolve(ob.ty);
                let id = ob.id;
                self.obligations[obligation].done = true;
                self.record(Undo::Done { obligation });
                self.ready.push(Waiting::Obligation { id, ty });
                if self.track_final {
                    self.final_done.push(obligation);
                }
            }
        }
    }

    /// Whether the open root `root` is in `ty`: the occurs check. A resolved type names only open
    /// roots, so a root outside the range of its variables is not in it.
    // shortcut: a range is wider than a set. Take `let x = 1`, then `Pair(a: Pair(... a: x, b: 1),
    // b: 1)`: the innermost leaf is an older open variable, and the other leaves are new ones. So
    // each root is inside the range, and each bind walks the type. Keep the exact set of the
    // variables of each type when that shape shows in a profile.
    pub(super) fn occurs(&self, root: u32, ty: Type) -> bool {
        match self.resolve(ty).infer_range() {
            Some((lo, hi)) if (lo..=hi).contains(&root) => self.open_roots(ty).contains(&root),
            _ => false,
        }
    }

    pub(super) fn bind_raw(&mut self, root: u32, ty: Type) {
        let known = self.sets.root(root);
        let stamp = self.sets.set_root(
            root,
            Root {
                bound: Some(ty),
                ..known
            },
        );
        self.record(Undo::Bind { root, stamp });
    }
}

/// The earlier of `a` and `b` by source start offset, including any leading `-`.
fn earlier_literal(a: Option<LiteralCheck>, b: Option<LiteralCheck>) -> Option<LiteralCheck> {
    match (a, b) {
        (Some(left), Some(right)) => {
            let left_start = left.negative.unwrap_or(left.span).start();
            let right_start = right.negative.unwrap_or(right.span).start();
            if right_start < left_start {
                Some(right)
            } else {
                Some(left)
            }
        }
        (Some(one), None) | (None, Some(one)) => Some(one),
        (None, None) => None,
    }
}

/// Whether two half-open source spans overlap.
fn spans_overlap(a: Span, b: Span) -> bool {
    a.start() < b.end() && b.start() < a.end()
}

/// A candidate variable and opposing type kept across nested `unify_pairs` unwraps.
#[derive(Clone, Copy, Debug)]
pub(super) struct ConflictHint {
    var: InferId,
    ty: Type,
}

type UnifyPair = (Type, Type, Option<ConflictHint>);

/// Grouping key for deferred `Assoc` pairs: the open `Assoc` type on each side, if any.
type AssocKey = (Option<Type>, Option<Type>);

fn assoc_side_key(ty: Type) -> Option<Type> {
    (matches!(ty.kind(), TypeKind::Assoc(..)) && ty.holds_infer()).then_some(ty)
}

/// Calls `visit` for every direct child of `ty` that holds an inference variable, charging
/// direct-child arity to `budget` before iterating.
pub(super) fn for_each_open_child_budgeted(
    ty: Type,
    budget: &mut Option<&mut usize>,
    mut visit: impl FnMut(Type),
) -> Result<(), UnifyStop> {
    let mut check = |child: Type| {
        #[cfg(test)]
        OPEN_CHILD_STEPS.set(OPEN_CHILD_STEPS.get() + 1);
        if child.holds_infer() {
            visit(child);
        }
    };
    match ty.kind() {
        TypeKind::Array(inner) | TypeKind::Optional(inner) => {
            spend_budget(budget, 1).map_err(|BudgetExhausted| UnifyStop::Budget)?;
            check(inner);
        }
        TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
            spend_budget(budget, args.get().len()).map_err(|BudgetExhausted| UnifyStop::Budget)?;
            for &arg in args.get() {
                check(arg);
            }
        }
        TypeKind::Assoc(base, _, args, _) => {
            spend_budget(budget, 1 + args.get().len())
                .map_err(|BudgetExhausted| UnifyStop::Budget)?;
            check(base);
            for &arg in args.get() {
                check(arg);
            }
        }
        TypeKind::Function(params, ret, _) => {
            spend_budget(budget, 1 + params.get().len())
                .map_err(|BudgetExhausted| UnifyStop::Budget)?;
            for &arg in params.get() {
                check(arg);
            }
            check(ret);
        }
        TypeKind::Infer(_)
        | TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..) => {}
    }
    Ok(())
}

/// Calls `visit` for every direct child of `ty` that holds an inference variable.
pub(super) fn for_each_open_child(ty: Type, visit: impl FnMut(Type)) {
    for_each_open_child_budgeted(ty, &mut None, visit)
        .expect("unbounded open-child walk should not hit a budget");
}

#[derive(Debug)]
pub(super) enum UnifyStop {
    Conflict(Option<ConflictHint>),
    Budget,
}

struct WorkItem {
    pair: UnifyPair,
    slot: Option<usize>,
}

struct UnifyState<'a> {
    work: Vec<WorkItem>,
    deferred: Vec<Option<UnifyPair>>,
    key_waiters: FxHashMap<AssocKey, Vec<usize>>,
    registered: FxHashSet<Type>,
    remaining: FxHashMap<Type, usize>,
    root_parents: FxHashMap<u32, FxHashSet<Type>>,
    type_parents: FxHashMap<Type, FxHashSet<Type>>,
    phase2_watch: FxHashSet<Type>,
    phase2_parents: FxHashMap<Type, FxHashSet<Type>>,
    assoc_keys: FxHashMap<Type, Vec<AssocKey>>,
    dirty_open: FxHashSet<Type>,
    met: FxHashSet<(Type, Type)>,
    budget: Option<&'a mut usize>,
}

impl UnifyState<'_> {
    fn speculative(&self) -> bool {
        self.budget.is_some()
    }

    fn spend(&mut self, cost: usize) -> Result<(), UnifyStop> {
        spend_budget(&mut self.budget, cost).map_err(|BudgetExhausted| UnifyStop::Budget)
    }
}

/// Queues the pairs of the arguments `ours` and `theirs`, which share one nominal type.
fn pair_args(
    work: &mut Vec<WorkItem>,
    ours: TypeArgs,
    theirs: TypeArgs,
    outer: Option<ConflictHint>,
) {
    let (ours, theirs) = (ours.get(), theirs.get());
    debug_assert_eq!(
        ours.len(),
        theirs.len(),
        "two uses of one nominal type should have the same number of type arguments"
    );
    work.extend(
        ours.iter()
            .copied()
            .zip(theirs.iter().copied())
            .map(|(a, b)| WorkItem {
                pair: (a, b, outer),
                slot: None,
            }),
    );
}
