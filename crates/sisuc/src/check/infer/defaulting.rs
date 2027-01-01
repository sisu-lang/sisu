//! Open associated-type watching and conformance-defaulting helpers for `Table`.

use std::cell::RefCell;

use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
use super::{ASSOC_OPEN_STEPS, DEFERRED_ASSOC_SCAN_NODES, OPEN_ASSOC_REWRITE_STEPS};
use super::{
    KahnRootKey, Kind, Nominal, PendingWatches, Table, intern_nominal, nominal, nominal_of,
    push_outside_roots,
};
use crate::conformance::ensure_stack;
use crate::number::{FloatType, IntType};
use crate::source::Span;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::Head;

/// Cap on expanded parametric pattern nodes per generic conformance in `GenericPatTrie`.
pub(super) const MAX_PAT_TRIE_NODES: usize = 64;

/// Per-settlement cache of generic conformance pattern tries and selected defaulting matches.
#[derive(Default)]
pub(in crate::check) struct DefaultingCache {
    tries: FxHashMap<(tir::InterfaceId, Head), GenericPatTrie>,
    selected: FxHashMap<(tir::InterfaceId, Type, TypeArgs), Option<usize>>,
}

/// Preorder pattern trie over `[c.target, c.args...]` for generic conformance defaulting lookup.
#[derive(Default)]
pub(super) struct GenericPatTrie {
    exact: FxHashMap<Type, Box<Self>>,
    wild: Option<Box<Self>>,
    array: Option<Box<Self>>,
    optional: Option<Box<Self>>,
    nominal: FxHashMap<(Nominal, usize), Box<Self>>,
    func: FxHashMap<(crate::types::ModeList, usize), Box<Self>>,
    leaves: Vec<usize>,
}

impl GenericPatTrie {
    pub(super) fn insert(&mut self, pat_target: Type, pat_args: TypeArgs, k: usize) {
        let mut pending: Vec<Type> = Vec::with_capacity(1 + pat_args.get().len());
        pending.extend(pat_args.get().iter().rev().copied());
        pending.push(pat_target);
        let mut node = self;
        let mut budget = MAX_PAT_TRIE_NODES;
        while let Some(pat) = pending.pop() {
            #[cfg(test)]
            crate::check::join::HELD_FINAL_STEPS
                .set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
            if !pat.has_param() {
                node = node.exact.entry(pat).or_default();
                continue;
            }
            if budget == 0 {
                node = node.wild.get_or_insert_with(Box::default);
                continue;
            }
            match pat.kind() {
                TypeKind::Param(..) => {
                    node = node.wild.get_or_insert_with(Box::default);
                }
                TypeKind::Array(inner) => {
                    budget -= 1;
                    pending.push(inner);
                    node = node.array.get_or_insert_with(Box::default);
                }
                TypeKind::Optional(inner) => {
                    budget -= 1;
                    pending.push(inner);
                    node = node.optional.get_or_insert_with(Box::default);
                }
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    budget -= 1;
                    let (head, args) = nominal_of(pat);
                    pending.extend(args.get().iter().rev().copied());
                    node = node.nominal.entry((head, args.get().len())).or_default();
                }
                TypeKind::Function(params, ret, modes) => {
                    budget -= 1;
                    pending.push(ret);
                    pending.extend(params.get().iter().rev().copied());
                    node = node.func.entry((modes, params.get().len())).or_default();
                }
                TypeKind::Assoc(..)
                | TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Infer(_) => {
                    node = node.exact.entry(pat).or_default();
                }
            }
        }
        node.leaves.push(k);
    }

    pub(super) fn query(&self, pending: &mut Vec<Type>, visit: &mut impl FnMut(usize)) {
        #[cfg(test)]
        crate::check::join::HELD_FINAL_STEPS.set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
        let Some(got) = pending.pop() else {
            for &k in &self.leaves {
                visit(k);
            }
            return;
        };
        ensure_stack(|| {
            if let Some(child) = self.exact.get(&got) {
                child.query(pending, visit);
            }
            if let Some(child) = &self.wild {
                child.query(pending, visit);
            }
            match got.kind() {
                TypeKind::Array(inner) => {
                    if let Some(child) = &self.array {
                        pending.push(inner);
                        child.query(pending, visit);
                        pending.pop();
                    }
                }
                TypeKind::Optional(inner) => {
                    if let Some(child) = &self.optional {
                        pending.push(inner);
                        child.query(pending, visit);
                        pending.pop();
                    }
                }
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (head, args) = nominal_of(got);
                    if let Some(child) = self.nominal.get(&(head, args.get().len())) {
                        let saved = pending.len();
                        pending.extend(args.get().iter().rev().copied());
                        child.query(pending, visit);
                        pending.truncate(saved);
                    }
                }
                TypeKind::Function(params, ret, modes) => {
                    if let Some(child) = self.func.get(&(modes, params.get().len())) {
                        let saved = pending.len();
                        pending.push(ret);
                        pending.extend(params.get().iter().rev().copied());
                        child.query(pending, visit);
                        pending.truncate(saved);
                    }
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Infer(_)
                | TypeKind::Assoc(..) => {}
            }
        });
        pending.push(got);
    }
}

pub(super) struct DefaultMatchState {
    pub(super) slots: Vec<Option<Type>>,
    pub(super) used: Vec<u32>,
    pub(super) seen_pat: FxHashSet<(Type, Type)>,
    pub(super) seen_eq: FxHashSet<(Type, Type)>,
}

impl Table {
    /// Returns the best open `Assoc` (or open interface-argument) subterm of `ty` to watch,
    /// preferring one that holds an open `Kind::Any` variable before an `Int`-only subterm.
    pub(in crate::check) fn open_assoc_to_watch(&self, ty: Type) -> Option<Type> {
        let ty = self.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return None;
        }
        let mut seen = FxHashSet::default();
        let mut fallback_int = None;
        self.open_assoc_walk(ty, &mut seen, &mut fallback_int)
            .or(fallback_int)
    }

    pub(super) fn open_assoc_walk(
        &self,
        ty: Type,
        seen: &mut FxHashSet<Type>,
        fallback_int: &mut Option<Type>,
    ) -> Option<Type> {
        #[cfg(test)]
        DEFERRED_ASSOC_SCAN_NODES.set(DEFERRED_ASSOC_SCAN_NODES.get() + 1);
        if !ty.has_assoc() || !ty.holds_infer() || !seen.insert(ty) {
            return None;
        }
        ensure_stack(|| match ty.kind() {
            TypeKind::Assoc(base, _, args, _) => {
                if args.holds_infer() && !base.has_assoc() && !self.is_open_var(base) {
                    for &arg in args.get() {
                        if arg.holds_infer() {
                            if self.holds_open_any(arg) {
                                return Some(arg);
                            }
                            fallback_int.get_or_insert(arg);
                        }
                    }
                    return None;
                }
                if base.has_assoc()
                    && base.holds_infer()
                    && let Some(found) = self.open_assoc_walk(base, seen, fallback_int)
                {
                    return Some(found);
                }
                if self.holds_open_any(ty) {
                    return Some(ty);
                }
                fallback_int.get_or_insert(ty);
                None
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => {
                self.open_assoc_walk(inner, seen, fallback_int)
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (_, args) = nominal_of(ty);
                for &arg in args.get() {
                    if let Some(found) = self.open_assoc_walk(arg, seen, fallback_int) {
                        return Some(found);
                    }
                }
                None
            }
            TypeKind::Function(params, ret, _) => {
                for &arg in params.get() {
                    if let Some(found) = self.open_assoc_walk(arg, seen, fallback_int) {
                        return Some(found);
                    }
                }
                self.open_assoc_walk(ret, seen, fallback_int)
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => None,
        })
    }

    /// Collects all open `Assoc` watch subterms across `tys` in one linear DAG pass, partitioned
    /// into `Kind::Any`-holding subterms and `Int`-only subterms.
    pub(in crate::check) fn open_assocs_to_watch_slice(&self, tys: &[Type]) -> PendingWatches {
        let mut pending = PendingWatches::default();
        let mut seen = FxHashSet::default();
        let mut seen_watches = FxHashSet::default();
        for &ty in tys {
            let ty = self.resolve(ty);
            if ty.has_assoc() && ty.holds_infer() {
                self.collect_open_assocs_in(ty, &mut seen, &mut seen_watches, &mut pending);
            }
        }
        pending
    }

    /// Collects all open `Assoc` watch subterms in `(a, b)` in one linear DAG pass, partitioned
    /// into `Kind::Any`-holding subterms and `Int`-only subterms.
    pub(in crate::check) fn open_assocs_to_watch(&self, a: Type, b: Type) -> PendingWatches {
        self.open_assocs_to_watch_slice(&[a, b])
    }

    pub(super) fn collect_open_assocs_in(
        &self,
        ty: Type,
        seen: &mut FxHashSet<Type>,
        seen_watches: &mut FxHashSet<Type>,
        pending: &mut PendingWatches,
    ) {
        #[cfg(test)]
        DEFERRED_ASSOC_SCAN_NODES.set(DEFERRED_ASSOC_SCAN_NODES.get() + 1);
        if !ty.has_assoc() || !ty.holds_infer() || !seen.insert(ty) {
            return;
        }
        let push_watch =
            |watch: Type, seen_watches: &mut FxHashSet<Type>, pending: &mut PendingWatches| {
                if !seen_watches.insert(watch) {
                    return;
                }
                if self.holds_open_any(watch) {
                    pending.any.push(watch);
                } else {
                    pending.ints.push(watch);
                }
            };
        ensure_stack(|| match ty.kind() {
            TypeKind::Assoc(base, _, args, _) => {
                if args.holds_infer() && !base.has_assoc() && !self.is_open_var(base) {
                    for &arg in args.get() {
                        if arg.holds_infer() {
                            push_watch(arg, seen_watches, pending);
                        }
                    }
                    return;
                }
                if base.has_assoc() && base.holds_infer() {
                    let before = pending.any.len() + pending.ints.len();
                    self.collect_open_assocs_in(base, seen, seen_watches, pending);
                    if pending.any.len() + pending.ints.len() > before {
                        return;
                    }
                }
                push_watch(ty, seen_watches, pending);
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => {
                self.collect_open_assocs_in(inner, seen, seen_watches, pending);
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (_, args) = nominal_of(ty);
                for &arg in args.get() {
                    self.collect_open_assocs_in(arg, seen, seen_watches, pending);
                }
            }
            TypeKind::Function(params, ret, _) => {
                for &arg in params.get() {
                    self.collect_open_assocs_in(arg, seen, seen_watches, pending);
                }
                self.collect_open_assocs_in(ret, seen, seen_watches, pending);
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => {}
        });
    }

    /// Replaces each `Assoc` subterm of `ty` with the non-binding wildcard marker, memoized by
    /// `Type`.
    pub(in crate::check) fn open_all_assocs(ty: Type) -> Type {
        if !ty.has_assoc() {
            return ty;
        }
        let mut memo = FxHashMap::default();
        Self::open_all_assocs_in(ty, &mut memo)
    }

    pub(super) fn open_all_assocs_in(ty: Type, memo: &mut FxHashMap<Type, Type>) -> Type {
        #[cfg(test)]
        ASSOC_OPEN_STEPS.set(ASSOC_OPEN_STEPS.get() + 1);
        if !ty.has_assoc() {
            return ty;
        }
        if let Some(&cached) = memo.get(&ty) {
            return cached;
        }
        let out = ensure_stack(|| match ty.kind() {
            TypeKind::Assoc(..) => Type::assoc_wild(),
            TypeKind::Array(element) => Type::array(Self::open_all_assocs_in(element, memo)),
            TypeKind::Optional(payload) => Type::optional(Self::open_all_assocs_in(payload, memo)),
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (head, args) = nominal_of(ty);
                let opened: Vec<Type> = args
                    .get()
                    .iter()
                    .map(|&arg| Self::open_all_assocs_in(arg, memo))
                    .collect();
                intern_nominal(head, TypeArgs::intern(&opened))
            }
            TypeKind::Function(params, ret, modes) => {
                let opened: Vec<Type> = params
                    .get()
                    .iter()
                    .map(|&arg| Self::open_all_assocs_in(arg, memo))
                    .collect();
                Type::intern(TypeKind::Function(
                    TypeArgs::intern(&opened),
                    Self::open_all_assocs_in(ret, memo),
                    modes,
                ))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => ty,
        });
        memo.insert(ty, out);
        out
    }

    /// Replaces each `ASSOC_WILD` subterm in `part` with the aligned subterm of `closed`, lifting
    /// `closed` across unmatched outer `Optional` layers of `part`. Returns `None` on mismatch.
    pub(in crate::check) fn fill_assoc_wild(part: Type, closed: Type) -> Option<Type> {
        debug_assert!(
            part.holds_assoc_wild(),
            "callers should filter on `holds_assoc_wild` before calling `fill_assoc_wild`"
        );
        Self::fill_assoc_wild_in(part, closed, &mut FxHashMap::default())
    }

    fn fill_assoc_wild_in(
        part: Type,
        closed: Type,
        memo: &mut FxHashMap<(Type, Type), Option<Type>>,
    ) -> Option<Type> {
        if !part.holds_assoc_wild() {
            return Some(part);
        }
        if part.is_assoc_wild() {
            return Some(closed);
        }
        if let Some(&cached) = memo.get(&(part, closed)) {
            return cached;
        }
        let out = ensure_stack(|| {
            if let TypeKind::Optional(p) = part.kind() {
                let inner = if let TypeKind::Optional(c) = closed.kind() {
                    Self::fill_assoc_wild_in(p, c, memo)?
                } else {
                    Self::fill_assoc_wild_in(p, closed, memo)?
                };
                return Some(Type::optional(inner));
            }
            if let TypeKind::Array(p) = part.kind() {
                let TypeKind::Array(c) = closed.kind() else {
                    return None;
                };
                return Some(Type::array(Self::fill_assoc_wild_in(p, c, memo)?));
            }
            if let Some((p_head, p_args)) = nominal(part) {
                let (c_head, c_args) = nominal(closed)?;
                if p_head != c_head {
                    return None;
                }
                debug_assert_eq!(
                    p_args.get().len(),
                    c_args.get().len(),
                    "equal nominal heads should have equal arity"
                );
                let mapped: Vec<Type> = p_args
                    .get()
                    .iter()
                    .zip(c_args.get())
                    .map(|(&p, &c)| Self::fill_assoc_wild_in(p, c, memo))
                    .collect::<Option<Vec<_>>>()?;
                return Some(intern_nominal(p_head, TypeArgs::intern(&mapped)));
            }
            None
        });
        memo.insert((part, closed), out);
        out
    }

    /// Replaces each open `Assoc` subterm of `ty` with a fresh `Kind::Any` variable, recording
    /// `(fresh_var, original_assoc)` pairs for post-unification re-attachment.
    pub(in crate::check) fn open_open_assocs(
        &mut self,
        ty: Type,
        at: Span,
        opened: &mut Vec<(Type, Type)>,
    ) -> Type {
        let mut memo = FxHashMap::default();
        self.open_open_assocs_in(ty, at, opened, &mut memo)
    }

    pub(super) fn open_open_assocs_in(
        &mut self,
        ty: Type,
        at: Span,
        opened: &mut Vec<(Type, Type)>,
        memo: &mut FxHashMap<Type, Type>,
    ) -> Type {
        #[cfg(test)]
        OPEN_ASSOC_REWRITE_STEPS.set(OPEN_ASSOC_REWRITE_STEPS.get() + 1);
        if !ty.has_assoc() || !ty.holds_infer() {
            return ty;
        }
        if let Some(&cached) = memo.get(&ty) {
            return cached;
        }
        let rewritten = ensure_stack(|| match ty.kind() {
            TypeKind::Assoc(..) => {
                let var = self.fresh(Kind::Any, at);
                opened.push((var, ty));
                var
            }
            TypeKind::Array(inner) => {
                Type::array(self.open_open_assocs_in(inner, at, opened, memo))
            }
            TypeKind::Optional(inner) => {
                Type::optional(self.open_open_assocs_in(inner, at, opened, memo))
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (head, args) = nominal_of(ty);
                let mapped: Vec<Type> = args
                    .get()
                    .iter()
                    .map(|&arg| self.open_open_assocs_in(arg, at, opened, memo))
                    .collect();
                intern_nominal(head, TypeArgs::intern(&mapped))
            }
            TypeKind::Function(params, ret, modes) => {
                let mapped: Vec<Type> = params
                    .get()
                    .iter()
                    .map(|&arg| self.open_open_assocs_in(arg, at, opened, memo))
                    .collect();
                Type::intern(TypeKind::Function(
                    TypeArgs::intern(&mapped),
                    self.open_open_assocs_in(ret, at, opened, memo),
                    modes,
                ))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => ty,
        });
        memo.insert(ty, rewritten);
        rewritten
    }

    /// Splits open roots of `types` into deduplicated roots inside open `Assoc` subterms and
    /// deduplicated roots outside open `Assoc` subterms.
    pub(in crate::check) fn assoc_and_outside_roots(&self, types: &[Type]) -> (Vec<u32>, Vec<u32>) {
        let mut seen: FxHashSet<(Type, bool)> = FxHashSet::default();
        let mut inside: FxHashSet<KahnRootKey> = FxHashSet::default();
        let mut outside_raw: Vec<KahnRootKey> = Vec::new();
        for &ty in types {
            let resolved = self.resolve(ty);
            if resolved.holds_infer() {
                self.walk_assoc_roots(resolved, false, &mut seen, &mut inside, &mut outside_raw);
            }
        }
        let mut seen_out: FxHashSet<KahnRootKey> = FxHashSet::default();
        let mut outside: Vec<u32> = Vec::new();
        for root in outside_raw {
            if !inside.contains(&root) && seen_out.insert(root) {
                outside.push(root.0);
            }
        }
        let inside_vec: Vec<u32> = inside.into_iter().map(|r| r.0).collect();
        (inside_vec, outside)
    }

    /// Splits open roots of a held argument into watched roots from `want` and produced roots from
    /// `other` outside `want`.
    pub(in crate::check) fn held_watched_and_outside(
        &self,
        want: Type,
        other: &[Type],
    ) -> (Vec<u32>, Vec<u32>) {
        let resolved_want = self.resolve(want);
        let watched = self.open_roots(resolved_want);
        let mut seen_out: FxHashSet<KahnRootKey> =
            watched.iter().map(|&r| KahnRootKey(r)).collect();
        let mut outside: Vec<u32> = Vec::new();
        for &ty in other {
            let resolved = self.resolve(ty);
            if !resolved.holds_infer() {
                continue;
            }
            push_outside_roots(&mut seen_out, &self.open_roots(resolved), &mut outside);
        }
        (watched, outside)
    }

    pub(super) fn walk_assoc_roots(
        &self,
        ty: Type,
        in_assoc: bool,
        seen: &mut FxHashSet<(Type, bool)>,
        inside: &mut FxHashSet<KahnRootKey>,
        outside: &mut Vec<KahnRootKey>,
    ) {
        #[cfg(test)]
        DEFERRED_ASSOC_SCAN_NODES.set(DEFERRED_ASSOC_SCAN_NODES.get() + 1);
        if !ty.holds_infer() || !seen.insert((ty, in_assoc)) {
            return;
        }
        ensure_stack(|| match ty.kind() {
            TypeKind::Infer(id) => {
                let root = KahnRootKey(self.find(id.0));
                if in_assoc {
                    inside.insert(root);
                } else {
                    outside.push(root);
                }
            }
            TypeKind::Assoc(base, _, args, _) => {
                self.walk_assoc_roots(base, true, seen, inside, outside);
                for &arg in args.get() {
                    self.walk_assoc_roots(arg, true, seen, inside, outside);
                }
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => {
                self.walk_assoc_roots(inner, in_assoc, seen, inside, outside);
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (_, args) = nominal_of(ty);
                for &arg in args.get() {
                    self.walk_assoc_roots(arg, in_assoc, seen, inside, outside);
                }
            }
            TypeKind::Function(params, ret, _) => {
                for &arg in params.get() {
                    self.walk_assoc_roots(arg, in_assoc, seen, inside, outside);
                }
                self.walk_assoc_roots(ret, in_assoc, seen, inside, outside);
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..) => {}
        });
    }

    /// Normalizes `ty` by defaulting only the open integer roots that matching conformances need.
    /// Returns the normalized type and the open integer roots that must bind to `i64`.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(in crate::check) fn normalize_open_defaulting(
        &self,
        conformances: &tir::Conformances,
        loops: &RefCell<crate::check::StuckChoices>,
        ty: Type,
    ) -> Option<(Type, Vec<u32>)> {
        self.normalize_open_defaulting_with(
            conformances,
            loops,
            ty,
            &mut DefaultingCache::default(),
        )
    }

    /// Normalizes `ty` with a shared `DefaultingCache` across a final-settlement pass.
    pub(in crate::check) fn normalize_open_defaulting_with(
        &self,
        conformances: &tir::Conformances,
        loops: &RefCell<crate::check::StuckChoices>,
        ty: Type,
        cache: &mut DefaultingCache,
    ) -> Option<(Type, Vec<u32>)> {
        let mut used_default_roots = Vec::new();
        let mut stuck = Vec::new();
        let done = crate::conformance::normalize_with(
            conformances,
            ty,
            false,
            &mut |iface, target, args| {
                self.find_defaulting(
                    conformances,
                    iface,
                    target,
                    args,
                    &mut used_default_roots,
                    cache,
                )
            },
            &mut stuck,
        );
        crate::check::assoc::record_stuck_in(loops, stuck);
        let mut done = done?;
        if done.has_assoc() && done.holds_infer() {
            done = self.default_symbolic_assoc_ints(done, &mut used_default_roots);
        }
        if self.open_assoc_to_watch(done).is_some() {
            return None;
        }
        Some((done, used_default_roots))
    }

    /// Defaults open numeric arguments inside param-rooted symbolic associated types.
    pub(super) fn default_symbolic_assoc_ints(
        &self,
        ty: Type,
        used_default_roots: &mut Vec<u32>,
    ) -> Type {
        let mut memo = FxHashMap::default();
        let mut seen_roots = FxHashSet::default();
        self.default_symbolic_assoc_ints_in(ty, used_default_roots, &mut memo, &mut seen_roots)
            .0
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive TypeKind pass over symbolic Assoc nodes"
    )]
    pub(super) fn default_symbolic_assoc_ints_in(
        &self,
        ty: Type,
        used_default_roots: &mut Vec<u32>,
        memo: &mut FxHashMap<Type, (Type, bool, bool)>,
        seen_roots: &mut FxHashSet<Type>,
    ) -> (Type, bool, bool) {
        if matches!(ty.kind(), TypeKind::Param(..)) {
            return (ty, true, false);
        }
        if !ty.has_assoc() {
            return (ty, false, false);
        }
        if let Some(&cached) = memo.get(&ty) {
            return cached;
        }
        #[cfg(test)]
        crate::check::join::HELD_FINAL_STEPS.set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
        let result = ensure_stack(|| match ty.kind() {
            TypeKind::Assoc(base, iface, args, k) => {
                if !ty.holds_infer() {
                    let (_, base_param_rooted, _) = self.default_symbolic_assoc_ints_in(
                        base,
                        used_default_roots,
                        memo,
                        seen_roots,
                    );
                    return (ty, base_param_rooted, false);
                }
                let (base_out, base_param_rooted, _) =
                    self.default_symbolic_assoc_ints_in(base, used_default_roots, memo, seen_roots);
                let mut changed = base_out != base;
                let mut out_args = Vec::with_capacity(args.get().len());
                for &arg in args.get() {
                    let (mut arg_out, _, arg_open_assoc) = self.default_symbolic_assoc_ints_in(
                        arg,
                        used_default_roots,
                        memo,
                        seen_roots,
                    );
                    if base_param_rooted && !arg_open_assoc && arg_out.holds_infer() {
                        for root in self.open_roots_in(arg_out, seen_roots) {
                            if self.default_numeric_ty(root).is_some() {
                                used_default_roots.push(root);
                            }
                        }
                        arg_out = self.default_open(arg_out);
                    }
                    if arg_out != arg {
                        changed = true;
                    }
                    out_args.push(arg_out);
                }
                let out = if changed {
                    Type::intern(TypeKind::Assoc(
                        base_out,
                        iface,
                        TypeArgs::intern(&out_args),
                        k,
                    ))
                } else {
                    ty
                };
                let unresolved = out.holds_infer();
                (out, base_param_rooted && !unresolved, unresolved)
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => {
                if !ty.holds_infer() {
                    return (ty, false, false);
                }
                let (inner_out, _, inner_open_assoc) = self.default_symbolic_assoc_ints_in(
                    inner,
                    used_default_roots,
                    memo,
                    seen_roots,
                );
                let out = if inner_out == inner {
                    ty
                } else if matches!(ty.kind(), TypeKind::Array(_)) {
                    Type::array(inner_out)
                } else {
                    Type::optional(inner_out)
                };
                (out, false, inner_open_assoc)
            }
            TypeKind::Function(params, ret, modes) => {
                if !ty.holds_infer() {
                    return (ty, false, false);
                }
                let mut changed = false;
                let mut any_open_assoc = false;
                let mut out_params = Vec::with_capacity(params.get().len());
                for &param in params.get() {
                    let (param_out, _, param_open_assoc) = self.default_symbolic_assoc_ints_in(
                        param,
                        used_default_roots,
                        memo,
                        seen_roots,
                    );
                    changed |= param_out != param;
                    any_open_assoc |= param_open_assoc;
                    out_params.push(param_out);
                }
                let (ret_out, _, ret_open_assoc) =
                    self.default_symbolic_assoc_ints_in(ret, used_default_roots, memo, seen_roots);
                changed |= ret_out != ret;
                any_open_assoc |= ret_open_assoc;
                let out = if changed {
                    Type::intern(TypeKind::Function(
                        TypeArgs::intern(&out_params),
                        ret_out,
                        modes,
                    ))
                } else {
                    ty
                };
                (out, false, any_open_assoc)
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                if !ty.holds_infer() {
                    return (ty, false, false);
                }
                let (head, args) = nominal_of(ty);
                let mut changed = false;
                let mut any_open_assoc = false;
                let mut out_args = Vec::with_capacity(args.get().len());
                for &arg in args.get() {
                    let (arg_out, _, arg_open_assoc) = self.default_symbolic_assoc_ints_in(
                        arg,
                        used_default_roots,
                        memo,
                        seen_roots,
                    );
                    if arg_out != arg {
                        changed = true;
                    }
                    any_open_assoc |= arg_open_assoc;
                    out_args.push(arg_out);
                }
                let out = if changed {
                    intern_nominal(head, TypeArgs::intern(&out_args))
                } else {
                    ty
                };
                (out, false, any_open_assoc)
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => (ty, false, false),
        });
        memo.insert(ty, result);
        result
    }

    pub(super) fn find_defaulting(
        &self,
        conformances: &tir::Conformances,
        iface: tir::InterfaceId,
        target: Type,
        args: TypeArgs,
        used_default_roots: &mut Vec<u32>,
        cache: &mut DefaultingCache,
    ) -> Option<(usize, TypeArgs)> {
        let head = tir::head_of(target)?;
        let defaulted_target = self.default_open(target);
        let defaulted_args = if args.holds_infer() {
            let list: Vec<Type> = args.get().iter().map(|&a| self.default_open(a)).collect();
            TypeArgs::intern(&list)
        } else {
            args
        };
        if !defaulted_target.holds_infer()
            && !defaulted_args.holds_infer()
            && let &[k, ..] = conformances.exact(iface, defaulted_target, defaulted_args)
        {
            let mut seen = FxHashSet::default();
            for ty in std::iter::once(target).chain(args.get().iter().copied()) {
                for root in self.open_roots_in(ty, &mut seen) {
                    debug_assert!(
                        self.default_numeric_ty(root).is_some(),
                        "defaulted target and args hold no open variables, so every open root should be numeric"
                    );
                    used_default_roots.push(root);
                }
            }
            return Some((k, TypeArgs::NONE));
        }
        let generic = conformances.generic(iface, head);
        if generic.is_empty() {
            return None;
        }
        let cache_key = (iface, defaulted_target, defaulted_args);
        if let Some(&cached) = cache.selected.get(&cache_key) {
            let k = cached?;
            let c = conformances.get(iface, k);
            let (bound, local_used) = self
                .matches_defaulting(c.target, c.args, c.type_params, target, args)
                .expect("cached defaulting conformance should match query");
            used_default_roots.extend(local_used);
            return Some((k, bound));
        }
        let trie = cache.tries.entry((iface, head)).or_insert_with(|| {
            let mut built = GenericPatTrie::default();
            for &k in generic {
                let c = conformances.get(iface, k);
                built.insert(c.target, c.args, k);
            }
            built
        });
        let mut pending: Vec<Type> = Vec::with_capacity(1 + defaulted_args.get().len());
        pending.extend(defaulted_args.get().iter().rev().copied());
        pending.push(defaulted_target);
        let mut best: Option<(usize, TypeArgs, Vec<u32>)> = None;
        trie.query(&mut pending, &mut |k| {
            if best.as_ref().is_some_and(|&(best_k, ..)| k >= best_k) {
                return;
            }
            let c = conformances.get(iface, k);
            if let Some((bound, local_used)) =
                self.matches_defaulting(c.target, c.args, c.type_params, target, args)
            {
                best = Some((k, bound, local_used));
            }
        });
        cache
            .selected
            .insert(cache_key, best.as_ref().map(|&(k, ..)| k));
        let (k, bound, local_used) = best?;
        used_default_roots.extend(local_used);
        Some((k, bound))
    }

    pub(super) fn matches_defaulting(
        &self,
        pat_target: Type,
        pat_args: TypeArgs,
        type_params: usize,
        got_target: Type,
        got_args: TypeArgs,
    ) -> Option<(TypeArgs, Vec<u32>)> {
        if pat_args.get().len() != got_args.get().len() {
            return None;
        }
        let mut state = DefaultMatchState {
            slots: vec![None; type_params],
            used: Vec::new(),
            seen_pat: FxHashSet::default(),
            seen_eq: FxHashSet::default(),
        };
        if !self.match_defaulting_type(pat_target, got_target, &mut state) {
            return None;
        }
        for (&p, &g) in pat_args.get().iter().zip(got_args.get()) {
            if !self.match_defaulting_type(p, g, &mut state) {
                return None;
            }
        }
        let bound: Option<Vec<Type>> = state.slots.into_iter().collect();
        Some((TypeArgs::intern(&bound?), state.used))
    }

    pub(super) fn match_defaulting_type(
        &self,
        pat: Type,
        got: Type,
        state: &mut DefaultMatchState,
    ) -> bool {
        #[cfg(test)]
        crate::check::join::HELD_FINAL_STEPS.set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
        let got = self.shallow(got);
        if !pat.has_param() {
            if pat == got {
                return true;
            }
            if !got.holds_infer() {
                return false;
            }
        }
        if !state.seen_pat.insert((pat, got)) {
            return true;
        }
        ensure_stack(|| {
            if let TypeKind::Param(_, index) = pat.kind() {
                let slot = &mut state.slots[index as usize];
                return match *slot {
                    None => {
                        *slot = Some(got);
                        true
                    }
                    Some(bound) => self.types_match_defaulting(bound, got, state),
                };
            }
            if let TypeKind::Infer(id) = got.kind() {
                if self.default_numeric_ty(id.0) == Some(pat) {
                    state.used.push(self.find(id.0));
                    return true;
                }
                return false;
            }
            match pat.kind() {
                TypeKind::Array(p) => {
                    matches!(got.kind(), TypeKind::Array(g) if self.match_defaulting_type(p, g, state))
                }
                TypeKind::Optional(p) => {
                    matches!(got.kind(), TypeKind::Optional(g) if self.match_defaulting_type(p, g, state))
                }
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (p_head, p_args) = nominal_of(pat);
                    let Some((g_head, g_args)) = nominal(got) else {
                        return false;
                    };
                    p_head == g_head
                        && p_args.get().len() == g_args.get().len()
                        && (p_args.get().iter().zip(g_args.get()))
                            .all(|(&p, &g)| self.match_defaulting_type(p, g, state))
                }
                TypeKind::Function(pp, pr, pm) => {
                    let TypeKind::Function(gp, gr, gm) = got.kind() else {
                        return false;
                    };
                    pm == gm
                        && pp.get().len() == gp.get().len()
                        && (pp.get().iter().zip(gp.get()))
                            .all(|(&p, &g)| self.match_defaulting_type(p, g, state))
                        && self.match_defaulting_type(pr, gr, state)
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Assoc(..)
                | TypeKind::Param(..)
                | TypeKind::Infer(_) => pat == got,
            }
        })
    }

    pub(super) fn types_match_defaulting(
        &self,
        a: Type,
        b: Type,
        state: &mut DefaultMatchState,
    ) -> bool {
        #[cfg(test)]
        crate::check::join::HELD_FINAL_STEPS.set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
        let a = self.shallow(a);
        let b = self.shallow(b);
        if a == b {
            return true;
        }
        if !a.holds_infer() && !b.holds_infer() {
            return false;
        }
        if !state.seen_eq.insert((a, b)) {
            return true;
        }
        ensure_stack(|| match (a.kind(), b.kind()) {
            (TypeKind::Infer(id_a), TypeKind::Infer(id_b))
                if let Some(da) = self.default_numeric_ty(id_a.0)
                    && self.default_numeric_ty(id_b.0) == Some(da) =>
            {
                state.used.push(self.find(id_a.0));
                state.used.push(self.find(id_b.0));
                true
            }
            (TypeKind::Infer(id), TypeKind::Int(IntType::I64))
            | (TypeKind::Int(IntType::I64), TypeKind::Infer(id))
                if self.default_numeric_ty(id.0) == Some(Type::I64) =>
            {
                state.used.push(self.find(id.0));
                true
            }
            (TypeKind::Infer(id), TypeKind::Float(FloatType::F64))
            | (TypeKind::Float(FloatType::F64), TypeKind::Infer(id))
                if self.default_numeric_ty(id.0) == Some(Type::F64) =>
            {
                state.used.push(self.find(id.0));
                true
            }
            (TypeKind::Array(pa), TypeKind::Array(pb))
            | (TypeKind::Optional(pa), TypeKind::Optional(pb)) => {
                self.types_match_defaulting(pa, pb, state)
            }
            (TypeKind::Function(pa, ra, ma), TypeKind::Function(pb, rb, mb)) => {
                ma == mb
                    && pa.get().len() == pb.get().len()
                    && (pa.get().iter().zip(pb.get()))
                        .all(|(&x, &y)| self.types_match_defaulting(x, y, state))
                    && self.types_match_defaulting(ra, rb, state)
            }
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                let (ha, aa) = nominal_of(a);
                let Some((hb, ab)) = nominal(b) else {
                    return false;
                };
                ha == hb
                    && aa.get().len() == ab.get().len()
                    && (aa.get().iter().zip(ab.get()))
                        .all(|(&x, &y)| self.types_match_defaulting(x, y, state))
            }
            (TypeKind::Assoc(base_a, ia, aa, ka), TypeKind::Assoc(base_b, ib, ab, kb)) => {
                ia == ib
                    && ka == kb
                    && aa.get().len() == ab.get().len()
                    && self.types_match_defaulting(base_a, base_b, state)
                    && (aa.get().iter().zip(ab.get()))
                        .all(|(&x, &y)| self.types_match_defaulting(x, y, state))
            }
            (
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Infer(_)
                | TypeKind::Array(_)
                | TypeKind::Optional(_)
                | TypeKind::Assoc(..)
                | TypeKind::Function(..),
                _,
            ) => false,
        })
    }
}
