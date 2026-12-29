//! The inference table of one top-level function. It holds the inference variables
//! (`TypeKind::Infer`) and the checks that wait for the type of one. `write_back` deals with each
//! variable that is left when the function is checked.
//!
//! A variable is a union-find node with a kind on its root. Two variables that unify share a root.
//! A root gets a type once, when it unifies with a type that is no variable. A snapshot marks the
//! undo log. A rollback removes each union, each bind, each queued check and each check made since
//! the mark. A check that waits for a variable sits at that variable, and a bind wakes only the
//! checks of its own set.
//! The ids start at 0 in each table, so a type that holds a variable means something only in the
//! table that made it: no check-wide cache keeps a key that holds one (`Type::holds_infer`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use super::generic::OpenEntry;
use super::reports::Reported;
use super::{Checked, Checker, Poisoned};
use crate::conformance::{BudgetExhausted, ensure_stack, spend_budget};
use crate::diagnostic::{DiagnosticKind, Literal, NegatedHelp};
use crate::number::{FloatType, IntType, NumberType};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeArgs, TypeKind};
use crate::types::{Head, InferId, MARK_INDEX};

mod sets;

use sets::{Root, Sets};

#[cfg(test)]
thread_local! {
    /// The obligations that a bind has looked at.
    static OBLIGATION_VISITS: Cell<usize> = const { Cell::new(0) };
    /// The root entries inspected by obligation watch cursors.
    pub(super) static OBLIGATION_ROOT_VISITS: Cell<usize> = const { Cell::new(0) };
    /// The types that `open_roots_in` has walked: the ones that its `seen` set did not hold.
    pub(super) static WALKED: Cell<usize> = const { Cell::new(0) };
    /// The types that `rebuild_in` has rebuilt: the ones that its memo did not hold.
    pub(super) static REBUILDS: Cell<usize> = const { Cell::new(0) };
    /// The types that `rebuild_in` has visited, the ones that its memo held too.
    pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
    /// The snapshots that were taken.
    pub(super) static SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
    /// The variables that `fresh` has made.
    pub(super) static MADE: Cell<usize> = const { Cell::new(0) };
    /// The touched entries that `close_held` has read.
    pub(super) static CLOSE_HELD_ENTRIES: Cell<usize> = const { Cell::new(0) };
    /// The calls to `mark_local` on a type that holds a variable.
    pub(super) static MARK_LOCAL_ENTRIES: Cell<usize> = const { Cell::new(0) };
    /// The distinct types that `mark_local` has walked.
    pub(super) static MARK_LOCAL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The types that `holds_local` has visited, memo hits included.
    pub(super) static HOLDS_LOCAL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The types that `substitute_root_in` has visited, memo hits included.
    pub(super) static SUBSTITUTE_ROOT_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type pairs that `find_mismatch_var` has visited, memo hits included.
    pub(super) static FIND_MISMATCH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The nodes walked around the union-find circle in `Table::bind`.
    pub(super) static BIND_CIRCLE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The held entries that `drop_held_ranges` has inspected.
    pub(super) static DROP_HELD_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The `Assoc` sides that `normalize_assoc_side` has checked.
    pub(super) static UNIFY_ASSOC_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The waiter edges inserted or inspected by deferred `Assoc` wakeups.
    pub(super) static UNIFY_WAKE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The work items that `Table::unify_pairs` has popped.
    pub(super) static UNIFY_WORK_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type visits made by `assoc_open` / `open_all_assocs`, memo hits included.
    pub(super) static ASSOC_OPEN_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive calls made by `normalize_place_against_all`, memo hits included.
    pub(super) static NORMALIZE_PLACE_ALL_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive calls made by `mask_place_for_open_assoc_memo`, memo hits included.
    pub(super) static MASK_PLACE_ASSOC_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type nodes visited by deferred `Assoc` watch scans.
    pub(super) static DEFERRED_ASSOC_SCAN_NODES: Cell<usize> = const { Cell::new(0) };
    /// The walk entries made by `open_open_assocs_in`, memo hits included.
    pub(super) static OPEN_ASSOC_REWRITE_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The root hashes and comparisons made by `FinalKahn` root deduplication.
    pub(super) static KAHN_ROOT_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The radix-sort element passes and distinct types walked by `flush_pending_literal_origins`.
    pub(super) static LITERAL_ORIGIN_FLUSH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The radix-sort element passes walked by `dedup_unsettled`.
    static DEDUP_UNSETTLED_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The recursive entries made by `hole_places_capped`, memo hits included.
    pub(super) static HOLE_PLACES_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The bound conformance checks and open-part unification trials made by `broken_member`.
    pub(super) static BROKEN_MEMBER_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type arguments that `Table::rebuild_args` has inspected.
    pub(super) static REBUILD_ARG_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The direct children that `for_each_open_child` has inspected.
    pub(super) static OPEN_CHILD_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The conformance `MATCH_STEPS` spent inside `Table::unify_speculative`.
    pub(super) static SPECULATIVE_MATCH_STEPS: Cell<usize> = const { Cell::new(0) };
    /// The type substitution steps spent inside `Table::unify_speculative`.
    pub(super) static SPECULATIVE_SUBST_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// What a variable stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// An integer literal: it settles to any integer or float type.
    Int,
    /// A closed `Int` (rule J): it settles to an integer type, not a float type.
    Integer,
    /// A float literal: it settles to `f32` or `f64`.
    Float,
    /// An unknown type: the payload of `None`, the element of `[]`, a type parameter of a call.
    Any,
}

/// The nominal head of a `Struct`, `Enum`, or `Any` type.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Nominal {
    Struct(tir::StructId),
    Enum(tir::EnumId),
    Any(tir::InterfaceId),
}

/// Extracts the nominal head and type arguments of `ty` when `ty` is nominal.
pub(super) fn nominal(ty: Type) -> Option<(Nominal, TypeArgs)> {
    match ty.kind() {
        TypeKind::Struct(id, args) => Some((Nominal::Struct(id), args)),
        TypeKind::Enum(id, args) => Some((Nominal::Enum(id), args)),
        TypeKind::Any(id, args) => Some((Nominal::Any(id), args)),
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
        | TypeKind::Function(..) => None,
    }
}

/// Extracts the nominal head and type arguments of a matched nominal type.
fn nominal_of(ty: Type) -> (Nominal, TypeArgs) {
    let Some(parts) = nominal(ty) else {
        unreachable!("nominal should decompose every nominal type matched by callers");
    };
    parts
}

fn push_outside_roots(
    seen_out: &mut FxHashSet<KahnRootKey>,
    candidate: &[u32],
    outside: &mut Vec<u32>,
) {
    for &root in candidate {
        if seen_out.insert(KahnRootKey(root)) {
            outside.push(root);
        }
    }
}

/// Returns open roots in `candidate` that do not appear in `watched`, keeping first-seen order.
pub(super) fn outside_roots(watched: &[u32], candidate: &[u32]) -> Vec<u32> {
    let mut seen_out: FxHashSet<KahnRootKey> = watched.iter().map(|&r| KahnRootKey(r)).collect();
    let mut outside = Vec::new();
    push_outside_roots(&mut seen_out, candidate, &mut outside);
    outside
}

/// Bottom-up DAG of open, unreported, unpoisoned `Any` roots for linear poison propagation.
#[derive(Default)]
pub(super) struct LiveAnyDag {
    live_children: FxHashMap<Type, usize>,
    root_parents: FxHashMap<u32, Vec<Type>>,
    type_parents: FxHashMap<Type, Vec<Type>>,
}

impl LiveAnyDag {
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn tick() {
        super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
        WALKED.set(WALKED.get() + 1);
    }

    /// Registers `ty` in the DAG and returns whether it reaches any live `Any` root.
    pub(super) fn register(&mut self, table: &Table, ty: Type) -> bool {
        if let Some(&count) = self.live_children.get(&ty) {
            return count > 0;
        }
        let live = match ty.kind() {
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..) => return false,
            TypeKind::Infer(id) => {
                #[cfg(test)]
                Self::tick();
                let root = table.find(id.0);
                let known = table.sets.root(root);
                debug_assert!(
                    known.bound.is_none(),
                    "LiveAnyDag expects resolved types without bound inference variables"
                );
                if known.kind == Kind::Any && !known.poisoned && !known.reported {
                    self.root_parents.entry(root).or_default().push(ty);
                    1
                } else {
                    0
                }
            }
            TypeKind::Array(_)
            | TypeKind::Optional(_)
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..)
                if !ty.holds_infer() =>
            {
                return false;
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => {
                #[cfg(test)]
                Self::tick();
                ensure_stack(|| usize::from(self.register_child(table, ty, inner)))
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                #[cfg(test)]
                Self::tick();
                let (_, args) = nominal_of(ty);
                ensure_stack(|| self.register_children(table, ty, args.get().iter().copied()))
            }
            TypeKind::Function(params, ret, _) => {
                #[cfg(test)]
                Self::tick();
                ensure_stack(|| {
                    self.register_children(
                        table,
                        ty,
                        std::iter::once(ret).chain(params.get().iter().copied()),
                    )
                })
            }
            TypeKind::Assoc(base, _, args, _) => {
                #[cfg(test)]
                Self::tick();
                ensure_stack(|| {
                    self.register_children(
                        table,
                        ty,
                        std::iter::once(base).chain(args.get().iter().copied()),
                    )
                })
            }
        };
        self.live_children.insert(ty, live);
        live > 0
    }

    fn register_child(&mut self, table: &Table, parent: Type, child: Type) -> bool {
        if self.register(table, child) {
            self.type_parents.entry(child).or_default().push(parent);
            true
        } else {
            false
        }
    }

    fn register_children(
        &mut self,
        table: &Table,
        parent: Type,
        children: impl IntoIterator<Item = Type>,
    ) -> usize {
        let mut seen = FxHashSet::default();
        let mut live = 0usize;
        for child in children {
            if seen.insert(child) && self.register_child(table, parent, child) {
                live += 1;
            }
        }
        live
    }

    /// Enqueues every registered `Infer` leaf for `root` once `root` is poisoned.
    pub(super) fn poison_root(&mut self, root: u32, dead_types: &mut VecDeque<Type>) {
        if let Some(nodes) = self.root_parents.remove(&root) {
            dead_types.extend(nodes);
        }
    }

    /// Decrements live child counts of parents of `dead`, enqueuing any that reach zero.
    pub(super) fn propagate_dead(&mut self, dead: Type, dead_types: &mut VecDeque<Type>) {
        let Some(parents) = self.type_parents.remove(&dead) else {
            return;
        };
        for parent in parents {
            #[cfg(test)]
            super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
            let rem = self
                .live_children
                .get_mut(&parent)
                .expect("parent of live child should have a live count");
            *rem -= 1;
            if *rem == 0 {
                dead_types.push_back(parent);
            }
        }
    }
}

/// Cap on expanded parametric pattern nodes per generic conformance in `GenericPatTrie`.
const MAX_PAT_TRIE_NODES: usize = 64;

/// Per-settlement cache of generic conformance pattern tries and selected defaulting matches.
#[derive(Default)]
pub(super) struct DefaultingCache {
    tries: FxHashMap<(tir::InterfaceId, Head), GenericPatTrie>,
    selected: FxHashMap<(tir::InterfaceId, Type, TypeArgs), Option<usize>>,
}

/// Preorder pattern trie over `[c.target, c.args...]` for generic conformance defaulting lookup.
#[derive(Default)]
struct GenericPatTrie {
    exact: FxHashMap<Type, Box<Self>>,
    wild: Option<Box<Self>>,
    array: Option<Box<Self>>,
    optional: Option<Box<Self>>,
    nominal: FxHashMap<(Nominal, usize), Box<Self>>,
    func: FxHashMap<(crate::types::ModeList, usize), Box<Self>>,
    leaves: Vec<usize>,
}

impl GenericPatTrie {
    fn insert(&mut self, pat_target: Type, pat_args: TypeArgs, k: usize) {
        let mut pending: Vec<Type> = Vec::with_capacity(1 + pat_args.get().len());
        pending.extend(pat_args.get().iter().rev().copied());
        pending.push(pat_target);
        let mut node = self;
        let mut budget = MAX_PAT_TRIE_NODES;
        while let Some(pat) = pending.pop() {
            #[cfg(test)]
            super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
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

    fn query(&self, pending: &mut Vec<Type>, visit: &mut impl FnMut(usize)) {
        #[cfg(test)]
        super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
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

/// Partitioned queue of open `Assoc` watch subterms for a deferred value check.
#[derive(Default)]
pub(super) struct PendingWatches {
    any: Vec<Type>,
    any_cursor: usize,
    ints: Vec<Type>,
    int_cursor: usize,
    watching: Option<Type>,
}

impl PendingWatches {
    /// Pops and records the next unsettled watch target, preferring `Kind::Any` before `Int`.
    pub(super) fn take_next(&mut self, table: &Table) -> Option<Type> {
        while self.any_cursor < self.any.len() {
            let sub = table.resolve(self.any[self.any_cursor]);
            self.any_cursor += 1;
            if !sub.holds_infer() {
                continue;
            }
            if table.holds_open_any(sub) {
                self.watching = Some(sub);
                return Some(sub);
            }
            self.ints.push(sub);
        }
        while self.int_cursor < self.ints.len() {
            let sub = table.resolve(self.ints[self.int_cursor]);
            self.int_cursor += 1;
            if !sub.holds_infer() {
                continue;
            }
            self.watching = Some(sub);
            return Some(sub);
        }
        self.watching = None;
        None
    }

    /// Advances to the next unsettled watch only if the previously watched subterm has settled.
    pub(super) fn advance_after_settled(&mut self, table: &Table) -> Option<Type> {
        if let Some(current) = self.watching
            && table.resolve(current).holds_infer()
        {
            return None;
        }
        self.take_next(table)
    }

    /// Whether any queued watch subterm holds a local inference variable.
    pub(super) fn has_local(&self, table: &Table) -> bool {
        self.any[self.any_cursor..]
            .iter()
            .chain(&self.ints[self.int_cursor..])
            .any(|&watch| table.holds_local(watch))
    }
}

/// Substitutes only the parameter indices in `bindings`, memoized by `Type`.
pub(super) fn subst_sparse(ty: Type, bindings: &FxHashMap<usize, Type>) -> Type {
    if !ty.has_param() || bindings.is_empty() {
        return ty;
    }
    let mut memo = FxHashMap::default();
    subst_sparse_in(ty, bindings, &mut memo)
}

fn subst_sparse_in(
    ty: Type,
    bindings: &FxHashMap<usize, Type>,
    memo: &mut FxHashMap<Type, Type>,
) -> Type {
    if !ty.has_param() {
        return ty;
    }
    if let Some(&cached) = memo.get(&ty) {
        return cached;
    }
    let out = ensure_stack(|| match ty.kind() {
        TypeKind::Param(_, idx) => bindings.get(&(idx as usize)).copied().unwrap_or(ty),
        TypeKind::Array(element) => Type::array(subst_sparse_in(element, bindings, memo)),
        TypeKind::Optional(payload) => Type::optional(subst_sparse_in(payload, bindings, memo)),
        TypeKind::Assoc(base, interface, args, k) => {
            let mapped: Vec<Type> = args
                .get()
                .iter()
                .map(|&arg| subst_sparse_in(arg, bindings, memo))
                .collect();
            Type::intern(TypeKind::Assoc(
                subst_sparse_in(base, bindings, memo),
                interface,
                TypeArgs::intern(&mapped),
                k,
            ))
        }
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
            let (head, args) = nominal_of(ty);
            let mapped: Vec<Type> = args
                .get()
                .iter()
                .map(|&arg| subst_sparse_in(arg, bindings, memo))
                .collect();
            intern_nominal(head, TypeArgs::intern(&mapped))
        }
        TypeKind::Function(params, ret, modes) => {
            let mapped: Vec<Type> = params
                .get()
                .iter()
                .map(|&arg| subst_sparse_in(arg, bindings, memo))
                .collect();
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&mapped),
                subst_sparse_in(ret, bindings, memo),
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
        | TypeKind::Infer(_) => ty,
    });
    memo.insert(ty, out);
    out
}

/// Interns a nominal type from its head and type arguments.
pub(super) fn intern_nominal(head: Nominal, args: TypeArgs) -> Type {
    match head {
        Nominal::Struct(id) => Type::intern(TypeKind::Struct(id, args)),
        Nominal::Enum(id) => Type::intern(TypeKind::Enum(id, args)),
        Nominal::Any(id) => Type::intern(TypeKind::Any(id, args)),
    }
}

/// Strips every `Optional` layer in `ty`, recursively across compound and nominal types.
/// When `infer_as` is `Some(hole)`, replaces every `TypeKind::Infer(_)` with `hole`.
pub(super) fn strip_optionals(
    ty: Type,
    infer_as: Option<Type>,
    memo: &mut FxHashMap<Type, Type>,
) -> Type {
    if let Some(&cached) = memo.get(&ty) {
        return cached;
    }
    let out = ensure_stack(|| match ty.kind() {
        TypeKind::Optional(inner) => strip_optionals(inner, infer_as, memo),
        TypeKind::Array(element) => Type::array(strip_optionals(element, infer_as, memo)),
        TypeKind::Assoc(base, interface, args, k) => {
            let args: Vec<_> = args
                .get()
                .iter()
                .map(|&a| strip_optionals(a, infer_as, memo))
                .collect();
            Type::intern(TypeKind::Assoc(
                strip_optionals(base, infer_as, memo),
                interface,
                TypeArgs::intern(&args),
                k,
            ))
        }
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
            let (head, args) = nominal_of(ty);
            let args: Vec<_> = args
                .get()
                .iter()
                .map(|&a| strip_optionals(a, infer_as, memo))
                .collect();
            intern_nominal(head, TypeArgs::intern(&args))
        }
        TypeKind::Function(params, ret, modes) => {
            let args: Vec<_> = params
                .get()
                .iter()
                .map(|&a| strip_optionals(a, infer_as, memo))
                .collect();
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&args),
                strip_optionals(ret, infer_as, memo),
                modes,
            ))
        }
        TypeKind::Infer(_) => infer_as.unwrap_or(ty),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..) => ty,
    });
    memo.insert(ty, out);
    out
}

/// Replaces every concrete non-`Infer` leaf in `ty` with `Type::UNIT` and every `Infer` with
/// `hole`, after stripping `Optional`, producing a mask of where open variables sit.
pub(super) fn open_infer_mask(ty: Type, hole: Type, memo: &mut FxHashMap<Type, Type>) -> Type {
    if let Some(&cached) = memo.get(&ty) {
        return cached;
    }
    let out = ensure_stack(|| match ty.kind() {
        TypeKind::Optional(inner) => open_infer_mask(inner, hole, memo),
        TypeKind::Array(element) => Type::array(open_infer_mask(element, hole, memo)),
        TypeKind::Assoc(base, interface, args, k) => {
            let args: Vec<_> = args
                .get()
                .iter()
                .map(|&a| open_infer_mask(a, hole, memo))
                .collect();
            Type::intern(TypeKind::Assoc(
                open_infer_mask(base, hole, memo),
                interface,
                TypeArgs::intern(&args),
                k,
            ))
        }
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
            let (head, args) = nominal_of(ty);
            let args: Vec<_> = args
                .get()
                .iter()
                .map(|&a| open_infer_mask(a, hole, memo))
                .collect();
            intern_nominal(head, TypeArgs::intern(&args))
        }
        TypeKind::Function(params, ret, modes) => {
            let args: Vec<_> = params
                .get()
                .iter()
                .map(|&a| open_infer_mask(a, hole, memo))
                .collect();
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&args),
                open_infer_mask(ret, hole, memo),
                modes,
            ))
        }
        TypeKind::Infer(_) => hole,
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..) => Type::UNIT,
    });
    memo.insert(ty, out);
    out
}

/// `part_at` for a leaf with `depth` literal layers (`[...]` or `Some(...)`) around it: each layer
/// converts through at most one optional wrapper.
pub(super) fn leaf_part(
    table: &Table,
    place: Type,
    hole: Symbol,
    ty: Type,
    depth: usize,
) -> Option<Type> {
    if depth == 0 {
        return super::join::part_at(table, place, hole, ty);
    }
    ensure_stack(|| match place.kind() {
        TypeKind::Param(name, MARK_INDEX) if name == hole => Some(ty),
        TypeKind::Array(ours) => match ty.kind() {
            TypeKind::Array(theirs) => leaf_part(table, ours, hole, theirs, depth - 1),
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Optional(_)
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..)
            | TypeKind::Infer(_) => None,
        },
        TypeKind::Optional(ours) => match ty.kind() {
            TypeKind::Optional(theirs) => leaf_part(table, ours, hole, theirs, depth - 1),
            TypeKind::Array(theirs) => match ours.kind() {
                TypeKind::Param(name, MARK_INDEX) if name == hole => Some(ty),
                TypeKind::Array(elem) => leaf_part(table, elem, hole, theirs, depth - 1),
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Optional(_)
                | TypeKind::Struct(..)
                | TypeKind::Enum(..)
                | TypeKind::Any(..)
                | TypeKind::Param(..)
                | TypeKind::Assoc(..)
                | TypeKind::Function(..)
                | TypeKind::Infer(_) => None,
            },
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..)
            | TypeKind::Infer(_) => None,
        },
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Struct(..)
        | TypeKind::Enum(..)
        | TypeKind::Any(..)
        | TypeKind::Param(..)
        | TypeKind::Assoc(..)
        | TypeKind::Function(..)
        | TypeKind::Infer(_) => None,
    })
}

/// Whether `ty` matches the exact shape of `place` without peeling an optional layer.
fn leaf_fits_exact(place: Type, ty: Type) -> bool {
    // `leaf_fits` returns early when `!place.has_param()`, and recursion stays inside
    // parameterized `Array` and `Optional` children.
    if matches!(ty.kind(), TypeKind::Infer(_)) {
        return true;
    }
    ensure_stack(|| match place.kind() {
        TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..) => true,
        TypeKind::Array(ours) => {
            matches!(ty.kind(), TypeKind::Array(theirs) if leaf_fits_exact(ours, theirs))
        }
        TypeKind::Optional(ours) => {
            matches!(ty.kind(), TypeKind::Optional(theirs) if leaf_fits_exact(ours, theirs))
        }
        TypeKind::Struct(..) | TypeKind::Enum(..) => nominal(place)
            .zip(nominal(ty))
            .is_some_and(|((p, _), (t, _))| p == t),
        TypeKind::Function(op, _, om) => {
            matches!(ty.kind(), TypeKind::Function(tp, _, tm)
                if om == tm && op.get().len() == tp.get().len())
        }
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_) => false,
    })
}

/// Whether a leaf of type `ty` at literal `depth` fits `place` for some parameter types.
pub(super) fn leaf_fits(place: Type, ty: Type, depth: usize) -> bool {
    if !place.has_param() || matches!(ty.kind(), TypeKind::Infer(_)) {
        return true;
    }
    if depth == 0 {
        return leaf_fits_exact(place, ty)
            || matches!(place.kind(), TypeKind::Optional(inner) if leaf_fits_exact(inner, ty));
    }
    ensure_stack(|| match place.kind() {
        TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..) => true,
        TypeKind::Array(ours) => {
            matches!(ty.kind(), TypeKind::Array(theirs) if leaf_fits(ours, theirs, depth - 1))
        }
        TypeKind::Optional(ours) => match ty.kind() {
            TypeKind::Optional(theirs) => leaf_fits(ours, theirs, depth - 1),
            TypeKind::Array(theirs) => match ours.kind() {
                TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..) => true,
                TypeKind::Array(elem) => leaf_fits(elem, theirs, depth - 1),
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Optional(_)
                | TypeKind::Struct(..)
                | TypeKind::Enum(..)
                | TypeKind::Function(..)
                | TypeKind::Infer(_) => false,
            },
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..)
            | TypeKind::Infer(_) => false,
        },
        TypeKind::Struct(..) | TypeKind::Enum(..) => nominal(place)
            .zip(nominal(ty))
            .is_some_and(|((p, _), (t, _))| p == t),
        TypeKind::Function(op, _, om) => {
            matches!(ty.kind(), TypeKind::Function(tp, _, tm)
                if om == tm && op.get().len() == tp.get().len())
        }
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_) => false,
    })
}

/// Whether `place` names the join mark `hole` at least twice.
pub(super) fn has_multiple_hole_places(place: Type, hole: Symbol) -> bool {
    let mut memo = FxHashMap::default();
    hole_places_capped(place, hole, &mut memo) >= 2
}

/// How many places of `place` name the join mark `hole`, capped at `2` and memoized.
fn hole_places_capped(place: Type, hole: Symbol, memo: &mut FxHashMap<Type, u8>) -> u8 {
    #[cfg(test)]
    HOLE_PLACES_STEPS.set(HOLE_PLACES_STEPS.get() + 1);
    if !place.has_param() {
        return 0;
    }
    if let Some(&cached) = memo.get(&place) {
        return cached;
    }
    let count = ensure_stack(|| match place.kind() {
        TypeKind::Param(name, MARK_INDEX) if name == hole => 1,
        TypeKind::Array(inner) | TypeKind::Optional(inner) => hole_places_capped(inner, hole, memo),
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
            let (_, args) = nominal_of(place);
            let mut total = 0_u8;
            for &arg in args.get() {
                total = total
                    .saturating_add(hole_places_capped(arg, hole, memo))
                    .min(2);
                if total >= 2 {
                    break;
                }
            }
            total
        }
        TypeKind::Function(params, ret, _) => {
            let mut total = hole_places_capped(ret, hole, memo).min(2);
            if total < 2 {
                for &arg in params.get() {
                    total = total
                        .saturating_add(hole_places_capped(arg, hole, memo))
                        .min(2);
                    if total >= 2 {
                        break;
                    }
                }
            }
            total
        }
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..)
        | TypeKind::Assoc(..)
        | TypeKind::Infer(_) => 0,
    });
    memo.insert(place, count);
    count
}

/// Whether `seed` has no concrete non-`any` head at a `hole` (`clash()`) slot of `skeleton`.
/// A concrete non-`any` head at `hole` can never fill `skeleton`, even after merging. Filtering it
/// out before bucketing keeps open-seed grouping linear.
pub(super) fn can_fill_clash(
    table: &Table,
    seed: Type,
    skeleton: Type,
    hole: Type,
    memo: &mut FxHashMap<(Type, Type), bool>,
) -> bool {
    let (mut seed, mut skeleton) = (table.shallow(seed), table.shallow(skeleton));
    while let TypeKind::Optional(inner) = seed.kind() {
        seed = table.shallow(inner);
    }
    while let TypeKind::Optional(inner) = skeleton.kind() {
        skeleton = table.shallow(inner);
    }
    if let Some(&cached) = memo.get(&(seed, skeleton)) {
        return cached;
    }
    let ok = ensure_stack(|| match seed.kind() {
        TypeKind::Infer(_) => true,
        TypeKind::Any(..) if skeleton == hole => true,
        _ if skeleton == hole => false,
        TypeKind::Array(x) => match skeleton.kind() {
            TypeKind::Array(y) => can_fill_clash(table, x, y, hole, memo),
            _ => false,
        },
        TypeKind::Assoc(bx, iface_a, xs, kx) => match skeleton.kind() {
            TypeKind::Assoc(by, iface_b, ys, ky) if iface_a == iface_b && kx == ky => {
                can_fill_clash(table, bx, by, hole, memo)
                    && xs
                        .get()
                        .iter()
                        .zip(ys.get())
                        .all(|(&x, &y)| can_fill_clash(table, x, y, hole, memo))
            }
            _ => false,
        },
        TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
            if let (Some((h1, xs)), Some((h2, ys))) = (nominal(seed), nominal(skeleton))
                && h1 == h2
            {
                xs.get()
                    .iter()
                    .zip(ys.get())
                    .all(|(&x, &y)| can_fill_clash(table, x, y, hole, memo))
            } else {
                false
            }
        }
        TypeKind::Function(px, rx, mx) => match skeleton.kind() {
            TypeKind::Function(py, ry, my) if mx == my && px.get().len() == py.get().len() => {
                px.get()
                    .iter()
                    .zip(py.get())
                    .all(|(&x, &y)| can_fill_clash(table, x, y, hole, memo))
                    && can_fill_clash(table, rx, ry, hole, memo)
            }
            TypeKind::Function(..)
            | TypeKind::Int(_)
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
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Assoc(..) => false,
        },
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Param(..)
        | TypeKind::Optional(_) => seed == skeleton,
    });
    memo.insert((seed, skeleton), ok);
    ok
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn test_infer_type(id: u32) -> Type {
    Type::intern(TypeKind::Infer(InferId(id)))
}

/// Number of slots in `Memo::maps`: five fixed `Open` variants plus one per `NumberType`.
const OPEN_SLOTS: usize = 5 + NumberType::COUNT;

/// What `rebuild` makes of an open variable.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    /// The variable of its root.
    Keep,
    /// `i64` for an `Int` or `Integer`; the root for an `Any`.
    Default,
    /// `i64` for a non-local `Int` or `Integer`; the root for a local variable or an `Any`.
    DefaultNonLocal,
    /// One stand-in for each kind (see `Table::key`).
    Key,
    /// `i64` for a closed `Int` (`Kind::Integer`); the root for any other variable.
    Pick,
    /// `alt` for an `Int`; `alt` if integer or `i64` if float for a closed `Integer`; the root for
    /// an `Any`.
    DefaultAs(NumberType),
}

impl Open {
    const fn slot(self) -> usize {
        match self {
            Open::Keep => 0,
            Open::Default => 1,
            Open::DefaultNonLocal => 2,
            Open::Key => 3,
            Open::Pick => 4,
            Open::DefaultAs(alt) => 5 + alt.index(),
        }
    }
}

/// The value and sign of an integer literal in an `Int` variable, which E0040, E0042 and E0104
/// check when the variable gets its type. They report as `integer` and `negated` do for a known
/// type. `value` is signed in `i64::MIN..=u64::MAX`, and `negative` holds the `-` token span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiteralCheck {
    /// The literal, with its parentheses (and `-` when negative): E0040 and E0042 go here.
    pub(super) span: Span,
    /// The digits token, whose text the message names and where E0104 stands.
    pub(super) literal: Span,
    pub(super) value: i128,
    /// The `-` token when the literal is negative: E0042 and negative E0040 text use it.
    pub(super) negative: Option<Span>,
}

struct DefaultMatchState {
    slots: Vec<Option<Type>>,
    used: Vec<u32>,
    seen_pat: FxHashSet<(Type, Type)>,
    seen_eq: FxHashSet<(Type, Type)>,
}

/// A place in the list of obligations that `generic.rs` and `conform.rs` own. The table holds it
/// and does not read it.
#[derive(Clone, Copy, Eq)]
struct KahnRootKey(u32);

impl PartialEq for KahnRootKey {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        KAHN_ROOT_STEPS.set(KAHN_ROOT_STEPS.get() + 1);
        self.0 == other.0
    }
}

impl std::hash::Hash for KahnRootKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        #[cfg(test)]
        KAHN_ROOT_STEPS.set(KAHN_ROOT_STEPS.get() + 1);
        self.0.hash(state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct ObligationId(pub(super) usize);

/// An entry waiting on an `Int` variable: either a real integer literal or unary `-` on a
/// non-literal operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiteralEntry {
    Literal(LiteralCheck),
    Negation(Span),
    Float { span: Span, f32_bits: u32 },
}

/// A check that was waiting for a type, and can run now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Waiting {
    /// The literal fits `ty`, the type of its variable, or it does not.
    Literal {
        check: LiteralCheck,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// Unary `-` at `at` on a non-literal open `Int` that settled to `ty`.
    Negation {
        at: Span,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// A float literal at `span` with single-rounded `f32` bits that settled to `ty`.
    FloatLiteral {
        span: Span,
        f32_bits: u32,
        ty: Type,
        /// Later use that settled an open local to `ty`, if any.
        use_at: Option<Span>,
    },
    /// The obligation can run on `ty`, the type that held an `Any` variable, which has no open
    /// variable now.
    Obligation { id: ObligationId, ty: Type },
}

/// Source literal (`[]` or `None`) that introduced an open `Any` variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiteralOrigin {
    pub(super) span: Span,
    pub(super) literal: Literal,
}

/// An `Any` variable that no type reached, and that no failed use took: E0050 at `origin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unsettled {
    pub(super) origin: Span,
    pub(super) literal: Option<Literal>,
}

/// The conflict when a settling use at `at` disagrees with the type of an inference variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UseConflict {
    /// The variable root whose type disagreed with the use.
    pub(super) var: InferId,
    /// Where the disagreeing use is written.
    pub(super) at: Span,
    /// The type that the use wanted or supplied at `var`.
    pub(super) ty: Type,
}

/// The earliest local binding in source order that holds an inference variable root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalOwner {
    pub(super) name: Symbol,
    pub(super) decl: Span,
    pub(super) ty: Type,
}

struct Slot {
    /// The next variable of the set, in a circle: two sets join by swapping one `next` of each.
    next: u32,
    origin: Span,
    /// Earliest source literal (`[]` or `None`) that reached this root, if any.
    literal_origin: Option<LiteralOrigin>,
    /// Earliest local declaration holding this root, if any.
    owner: Option<LocalOwner>,
    /// First use that turned an open `Any` root into an `Int` or `Integer`.
    int_use: Option<Span>,
    /// First use that bound this root to a non-variable type.
    bound_use: Option<Span>,
    /// The literal and negation checks made for this variable, not for its set.
    literals: Vec<LiteralEntry>,
    /// The obligations that wait for this variable: each one waits at the one variable that it
    /// needs next. An entry that the obligation has left is stale, and `bind` skips it.
    waiting: Vec<usize>,
}

struct Obligation {
    ty: Type,
    id: ObligationId,
    done: bool,
    /// The variable whose `waiting` list holds this obligation now.
    at: u32,
    /// Cached open roots of `ty`, scanned once by `any_cursor` and once by `int_cursor`.
    roots: Vec<u32>,
    /// Next index in `roots` to scan for an unbound `Kind::Any` root.
    any_cursor: usize,
    /// Next index in `roots` to scan for an unbound `Kind::Int`/`Kind::Integer` root.
    int_cursor: usize,
    /// Whether a root bound to an open type since `roots` was built, requiring one refill.
    dirty_any: bool,
}

/// What `mark_local_in` has already propagated through a cached type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalMark {
    /// Marked `of_local`, with no owning local yet.
    Marked,
    /// Marked `of_local`, with an owning local already propagated.
    Owned,
}

/// What a rollback undoes, most recent last.
enum Undo {
    /// `stamps` are the stamps that `child` and `root` had (see `sets`).
    Union {
        child: u32,
        root: u32,
        was: Root,
        stamps: (usize, usize),
    },
    Bind {
        root: u32,
        stamp: usize,
    },
    Poison {
        root: u32,
        stamp: usize,
    },
    Reported {
        root: u32,
        stamp: usize,
    },
    Done {
        obligation: usize,
    },
    /// A literal check was made for the variable `at`.
    Literal {
        at: u32,
    },
    /// An obligation was made, waiting at the variable `at`.
    Obligation {
        at: u32,
    },
    /// The obligation moved from the variable `from` to the variable `to`.
    Move {
        obligation: usize,
        from: u32,
        to: u32,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The obligation's watch cursors advanced without moving `at`.
    Cursors {
        obligation: usize,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The obligation refilled its cached `roots` list.
    Refill {
        obligation: usize,
        was_roots: Vec<u32>,
        was_any: usize,
        was_int: usize,
        was_dirty: bool,
    },
    /// The open form of the call at `at` settled.
    Settled {
        at: Span,
    },
    /// The argument at `at` was held (see `Table::hold`).
    Held {
        at: Span,
    },
    /// The open call at `at` was dropped (`added` false) or added at the end of the list (`added`
    /// true). `was` is its index before.
    Open {
        at: Span,
        was: Option<usize>,
        added: bool,
    },
    /// `root` received the `of_local` mark.
    Local {
        root: u32,
        stamp: usize,
    },
    /// `ty` entered or updated its earliest owner position in `Table::local_marked`.
    LocalMemo {
        ty: Type,
        was: Option<LocalMark>,
    },
    /// `root` narrowed from `Kind::Int` to `Kind::Integer`.
    Close {
        root: u32,
        stamp: usize,
    },
    /// Appends one entry to `Table::touched`.
    Touch,
    /// Removes entries from the end of `Table::touched`.
    TakeTouched(Vec<u32>),
    /// Appends carried entries to `Table::touched`.
    PushTouched(usize),
    /// `root` changed its owning local.
    Owner {
        root: u32,
        was: Option<LocalOwner>,
    },
    /// `root` changed its first `Int`-narrowing use span.
    IntUse {
        root: u32,
        was: Option<Span>,
    },
    /// `root` changed its first concrete-binding use span.
    BoundUse {
        root: u32,
        was: Option<Span>,
    },
    /// `root` entered the conflicted state after disagreeing uses.
    Conflict {
        root: u32,
        was: Root,
        stamp: usize,
    },
    /// `root` changed its earliest integer literal.
    EarliestLiteral {
        root: u32,
        was: Option<LiteralCheck>,
        stamp: usize,
    },
    /// Appends one entry to `Table::pending_owners`.
    PendingOwner,
    /// `root` changed its earliest literal origin.
    LiteralOrigin {
        root: u32,
        was: Option<LiteralOrigin>,
    },
    /// Appends one entry to `Table::pending_local_origins` or `Table::pending_non_local_origins`.
    PendingLiteralOrigin {
        local: bool,
    },
}

/// A mark in the undo log and in the queue of ready checks.
#[derive(Clone, Copy, Debug)]
pub(super) struct Snapshot {
    open: usize,
    log: usize,
    ready: usize,
    memo: usize,
    local_memo: usize,
    final_bound: usize,
    int_woken: usize,
    final_done: usize,
    final_added: usize,
    final_unions: usize,
}

/// Paired mark for `Table` and `body.hints.candidate_bounds`.
#[derive(Clone, Copy)]
#[must_use = "a candidate snapshot should be kept or rolled back"]
pub(super) struct CandidateMark {
    pub(super) table: Snapshot,
    pub(super) bounds: usize,
}

#[derive(Default)]
pub(super) struct Table {
    /// The parent and the root record of each variable, which `rebuild` reads.
    sets: Sets,
    slots: Vec<Slot>,
    obligations: Vec<Obligation>,
    log: Vec<Undo>,
    /// The checks that became ready inside a snapshot, until the snapshot is kept.
    ready: Vec<Waiting>,
    /// How many snapshots are open: a change is logged, and a check is queued, only while one is.
    open: Cell<usize>,
    /// The generic calls whose closed form is kept and whose open form a join can try. The list
    /// is for the whole function, so a closure's body shares it (see `Checker::open_at`).
    opens: Vec<OpenEntry>,
    /// The index in `opens` of each such call, by the span of its call node.
    open_spans: FxHashMap<Span, usize>,
    /// The span of each call node whose open form settled: its closed form's checks are stale.
    settled: FxHashSet<Span>,
    /// The arguments held out of their calls until a join settles their types (see `Table::hold`).
    held: Vec<HeldArgument>,
    /// Interned types walked by `mark_local`, with whether an owner already walked them.
    local_marked: FxHashMap<Type, LocalMark>,
    /// Deferred `(ty, owner)` propagations skipped when `local_marked` already held `Owned`.
    pending_owners: Vec<(Type, LocalOwner)>,
    /// Deferred `(ty, origin)` propagations whose targets hold only local open variables, flushed
    /// at function end.
    pending_local_origins: Vec<(Type, LiteralOrigin)>,
    /// Deferred `(ty, origin)` propagations whose targets hold at least one non-local open
    /// variable, flushed by `unsettled_non_local`.
    pending_non_local_origins: Vec<(Type, LiteralOrigin)>,
    /// Roots touched in active close segments, truncated by `close_held` or carried by `break`.
    touched: Vec<u32>,
    /// The types that `rebuild` made, one memo for each `Open`. Thus a walk at each level of a
    /// nested type, such as `[[[x]]]`, rebuilds each level once. Without it, the walk rebuilds a
    /// level again for each level above it. An entry is good while no variable that it read has
    /// changed (see `sets`), so a change rebuilds only the types that read the variable.
    rebuilt: RefCell<Memo>,
    /// Stamped memo for `holds_local`, keeping each walk linear in the types the source writes.
    local_holds: RefCell<LocalMemo>,
    /// Whether `settle_final_held` is tracking binds, unions, and obligation transitions.
    track_final: bool,
    /// Nodes whose root bound or transitioned `Any -> Int` while `track_final` is true.
    final_bound: Vec<u32>,
    /// Obligation indices that became `Int`-watching while `track_final` is true.
    int_woken: Vec<usize>,
    /// Obligation indices that finished (`done = true`) while `track_final` is true.
    final_done: Vec<usize>,
    /// Obligation indices added while `track_final` is true.
    final_added: Vec<usize>,
    /// `(small, big)` root merges recorded while `track_final` is true.
    final_unions: Vec<(u32, u32)>,
    /// Single-rounded `f32` values recorded for open float literals by span.
    open_f32_values: FxHashMap<Span, f32>,
}

/// The memo of `Table::rebuilt`, and the entries that it held before each write inside a snapshot,
/// which a rollback puts back.
#[derive(Default)]
struct Memo {
    maps: [FxHashMap<Type, Entry>; OPEN_SLOTS],
    log: Vec<(usize, Type, Option<Entry>)>,
}

/// The memo of `Table::local_holds`, with its snapshot rollback log.
#[derive(Default)]
struct LocalMemo {
    map: FxHashMap<Type, LocalEntry>,
    log: Vec<(Type, Option<LocalEntry>)>,
}

/// A cached open-variable flags answer for one interned type, valid while its read range stays
/// unchanged.
#[derive(Clone, Copy)]
struct LocalEntry {
    flags: u8,
    reads: Reads,
    made: usize,
}

const OPEN_LOCAL: u8 = 1;
const OPEN_NON_LOCAL: u8 = 2;
const OPEN_NON_LOCAL_ANY: u8 = 4;
const OPEN_LOCAL_ANY: u8 = 8;

/// A rebuilt type of `Table::rebuilt`: the ids of the variables that its rebuild read, and the
/// count of changes when it was made.
#[derive(Clone, Copy)]
struct Entry {
    done: Type,
    reads: Reads,
    made: usize,
}

/// The least and the largest id of the variables that a rebuild read.
#[derive(Clone, Copy)]
struct Reads {
    lo: u32,
    hi: u32,
}

impl Reads {
    fn of(id: u32) -> Reads {
        Reads { lo: id, hi: id }
    }

    fn or(reads: Option<Reads>, other: Option<Reads>) -> Option<Reads> {
        match (reads, other) {
            (Some(a), Some(b)) => Some(Reads {
                lo: a.lo.min(b.lo),
                hi: a.hi.max(b.hi),
            }),
            (one, None) | (None, one) => one,
        }
    }
}

/// An argument at an associated type of a parameter that only a join decides, as `v` in
/// `put(v) == ob` with `fn put<S: Source>(v: S.Item) -> S?`. It is checked by itself in place,
/// and held out of its call: the call holds a `None` at its span. When a join gives `want` its
/// type, the value meets it and goes back in place (see `Checker::settle_held`).
pub(super) struct HeldArgument {
    pub(super) at: Span,
    pub(super) want: Type,
    pub(super) value: Checked,
}

/// How `Table::take_held_ready` classifies one held argument.
pub(super) enum HeldReady {
    Ready(Type),
    Drop,
    Wait,
}

/// A generic call whose open form a join can try: an index into the table's list of such calls.
#[derive(Clone, Copy)]
pub(super) struct OpenCall(usize);

/// A mark in the touched-roots list for a close segment.
#[derive(Clone, Copy, Debug)]
pub(super) struct CloseMark(usize);

impl Table {
    /// Marks every open root reachable from `ty` as held by the local `name` declared at `decl`.
    pub(super) fn register_local(&mut self, ty: Type, name: Symbol, decl: Span) {
        if !ty.holds_infer() {
            return;
        }
        let owner = (!decl.in_prelude()).then_some(LocalOwner { name, decl, ty });
        self.mark_local_in(ty, owner, None);
    }

    fn set_owner(&mut self, root: u32, owner: LocalOwner) {
        let was = self.slots[root as usize].owner;
        if was.is_some_and(|existing| existing.decl.start() <= owner.decl.start()) {
            return;
        }
        self.slots[root as usize].owner = Some(owner);
        self.record(Undo::Owner { root, was });
    }

    fn set_int_use(&mut self, root: u32, at: Span) {
        if at == Span::new(0, 0) || self.slots[root as usize].int_use.is_some() {
            return;
        }
        self.slots[root as usize].int_use = Some(at);
        self.record(Undo::IntUse { root, was: None });
    }

    fn set_bound_use(&mut self, root: u32, at: Span) {
        if at == Span::new(0, 0) || self.slots[root as usize].bound_use.is_some() {
            return;
        }
        self.slots[root as usize].bound_use = Some(at);
        self.record(Undo::BoundUse { root, was: None });
    }

    /// Marks every open root reachable from `ty` as held by a local without a written type.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn mark_local(&mut self, ty: Type) {
        self.mark_local_in(ty, None, None);
    }

    fn mark_local_in(&mut self, ty: Type, owner: Option<LocalOwner>, int_use: Option<Span>) {
        if !ty.holds_infer() {
            return;
        }
        #[cfg(test)]
        MARK_LOCAL_ENTRIES.set(MARK_LOCAL_ENTRIES.get() + 1);
        let next_mark = if owner.is_some() {
            LocalMark::Owned
        } else {
            LocalMark::Marked
        };
        let mut stack = vec![ty];
        while let Some(ty) = stack.pop() {
            if !ty.holds_infer() {
                continue;
            }
            let prev = self.local_marked.get(&ty).copied();
            if let Some(prev_mark) = prev {
                let covered = match (prev_mark, owner) {
                    (_, None) | (LocalMark::Owned, _) => true,
                    (LocalMark::Marked, Some(_)) => false,
                };
                if covered {
                    if prev_mark == LocalMark::Owned
                        && let Some(owner) = owner
                    {
                        self.pending_owners.push((ty, owner));
                        self.record(Undo::PendingOwner);
                    }
                    continue;
                }
            }
            self.local_marked.insert(ty, next_mark);
            self.record(Undo::LocalMemo { ty, was: prev });
            #[cfg(test)]
            MARK_LOCAL_STEPS.set(MARK_LOCAL_STEPS.get() + 1);
            match ty.kind() {
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    let known = self.sets.root(root);
                    if let Some(bound) = known.bound {
                        stack.push(bound);
                    } else {
                        if !known.of_local {
                            let stamp = self.sets.set_root(
                                root,
                                Root {
                                    of_local: true,
                                    ..known
                                },
                            );
                            self.record(Undo::Local { root, stamp });
                            self.touch(root);
                        }
                        if let Some(owner) = owner {
                            self.set_owner(root, owner);
                        }
                        if let Some(at) = int_use
                            && matches!(known.kind, Kind::Int | Kind::Integer | Kind::Float)
                        {
                            self.set_int_use(root, at);
                        }
                    }
                }
                TypeKind::Array(inner) | TypeKind::Optional(inner) => stack.push(inner),
                TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
                    stack.extend(args.get());
                }
                TypeKind::Function(params, ret, _) => {
                    stack.extend(params.get());
                    stack.push(ret);
                }
                TypeKind::Assoc(base, _, args, _) => {
                    stack.push(base);
                    stack.extend(args.get());
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => {}
            }
        }
    }

    /// Whether `ty` holds an open root that belongs to a local (`of_local`).
    pub(super) fn holds_local(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_LOCAL) != 0
    }

    /// Whether `ty` holds an open root that does not belong to a local.
    pub(super) fn holds_non_local(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_NON_LOCAL) != 0
    }

    /// Whether `ty` holds an unpoisoned open `Any` root that belongs to a local.
    pub(super) fn holds_local_any(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_LOCAL_ANY) != 0
    }

    /// Whether `ty` holds an unpoisoned open `Any` root that does not belong to a local.
    pub(super) fn holds_non_local_any(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_NON_LOCAL_ANY) != 0
    }

    fn open_flags(&self, ty: Type) -> u8 {
        if !ty.holds_infer() {
            return 0;
        }
        let mut memo = self.local_holds.borrow_mut();
        self.open_flags_in(ty, &mut memo).0
    }

    fn open_flags_in(&self, ty: Type, memo: &mut LocalMemo) -> (u8, Option<Reads>) {
        if !ty.holds_infer() {
            return (0, None);
        }
        #[cfg(test)]
        HOLDS_LOCAL_STEPS.set(HOLDS_LOCAL_STEPS.get() + 1);
        if let Some(&entry) = memo.map.get(&ty)
            && self.sets.newest(entry.reads.lo, entry.reads.hi) <= entry.made
        {
            return (entry.flags, Some(entry.reads));
        }
        let (flags, reads) = ensure_stack(|| match ty.kind() {
            TypeKind::Infer(id) => {
                let root = self.find(id.0);
                let known = self.sets.root(root);
                let (flags, reads) = if let Some(bound) = known.bound {
                    self.open_flags_in(bound, memo)
                } else {
                    let flags = if known.of_local {
                        if known.kind == Kind::Any && !known.poisoned && !known.reported {
                            OPEN_LOCAL | OPEN_LOCAL_ANY
                        } else {
                            OPEN_LOCAL
                        }
                    } else if known.kind == Kind::Any && !known.poisoned && !known.reported {
                        OPEN_NON_LOCAL | OPEN_NON_LOCAL_ANY
                    } else {
                        OPEN_NON_LOCAL
                    };
                    (flags, None)
                };
                (flags, Reads::or(Some(Reads::of(root)), reads))
            }
            TypeKind::Array(inner) | TypeKind::Optional(inner) => self.open_flags_in(inner, memo),
            TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
                self.open_flags_args(args, memo)
            }
            TypeKind::Function(params, ret, _) => {
                let (param_flags, param_reads) = self.open_flags_args(params, memo);
                let (ret_flags, ret_reads) = self.open_flags_in(ret, memo);
                (param_flags | ret_flags, Reads::or(param_reads, ret_reads))
            }
            TypeKind::Assoc(base, _, args, _) => {
                let (base_flags, base_reads) = self.open_flags_in(base, memo);
                let (arg_flags, arg_reads) = self.open_flags_args(args, memo);
                (base_flags | arg_flags, Reads::or(base_reads, arg_reads))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..) => (0, None),
        });
        if let Some(reads) = reads {
            let made = self.sets.changes();
            let was = memo.map.insert(ty, LocalEntry { flags, reads, made });
            if self.open.get() > 0 {
                memo.log.push((ty, was));
            }
        }
        (flags, reads)
    }

    fn open_flags_args(&self, args: TypeArgs, memo: &mut LocalMemo) -> (u8, Option<Reads>) {
        if !args.holds_infer() {
            return (0, None);
        }
        let mut flags = 0_u8;
        let mut reads = None;
        for &arg in args.get() {
            let (arg_flags, read) = self.open_flags_in(arg, memo);
            flags |= arg_flags;
            reads = Reads::or(reads, read);
        }
        (flags, reads)
    }

    /// Whether `ty` resolves directly to a closed `Int` root (`Kind::Integer`).
    pub(super) fn closed_int(&self, ty: Type) -> bool {
        #[cfg(test)]
        super::reached("Table::closed_int");
        if let TypeKind::Infer(id) = self.shallow(ty).kind() {
            self.sets.root(id.0).kind == Kind::Integer
        } else {
            false
        }
    }

    /// Whether `ty` resolves directly to an open inference variable of any kind.
    pub(super) fn is_open_var(&self, ty: Type) -> bool {
        matches!(self.shallow(ty).kind(), TypeKind::Infer(_))
    }

    /// Whether `ty` resolves directly to an open `Any` variable.
    pub(super) fn is_open_any(&self, ty: Type) -> bool {
        matches!(
            self.shallow(ty).kind(),
            TypeKind::Infer(id) if self.sets.root(id.0).kind == Kind::Any
        )
    }

    /// Whether `ty` resolves directly to an open `Float` variable (`Kind::Float`).
    pub(super) fn is_open_float(&self, ty: Type) -> bool {
        matches!(
            self.shallow(ty).kind(),
            TypeKind::Infer(id) if self.sets.root(id.0).kind == Kind::Float
        )
    }

    /// Whether `ty` reaches any unbound `Kind::Any` root, regardless of `poisoned` or `reported`.
    pub(super) fn holds_open_any(&self, ty: Type) -> bool {
        if !ty.holds_infer() {
            return false;
        }
        let mut seen = FxHashSet::default();
        let mut stack = vec![ty];
        while let Some(cur) = stack.pop() {
            if !cur.holds_infer() || !seen.insert(cur) {
                continue;
            }
            #[cfg(test)]
            WALKED.set(WALKED.get() + 1);
            match cur.kind() {
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    let known = self.sets.root(root);
                    if let Some(bound) = known.bound {
                        stack.push(bound);
                    } else if known.kind == Kind::Any {
                        return true;
                    }
                }
                TypeKind::Array(inner) | TypeKind::Optional(inner) => stack.push(inner),
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (_, args) = nominal_of(cur);
                    stack.extend(args.get());
                }
                TypeKind::Function(params, ret, _) => {
                    stack.extend(params.get());
                    stack.push(ret);
                }
                TypeKind::Assoc(base, _, args, _) => {
                    stack.push(base);
                    stack.extend(args.get());
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => {}
            }
        }
        false
    }

    /// Returns the best open `Assoc` (or open interface-argument) subterm of `ty` to watch,
    /// preferring one that holds an open `Kind::Any` variable before an `Int`-only subterm.
    pub(super) fn open_assoc_to_watch(&self, ty: Type) -> Option<Type> {
        let ty = self.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return None;
        }
        let mut seen = FxHashSet::default();
        let mut fallback_int = None;
        self.open_assoc_walk(ty, &mut seen, &mut fallback_int)
            .or(fallback_int)
    }

    fn open_assoc_walk(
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
                    if let Some(&arg) = args
                        .get()
                        .iter()
                        .find(|&&arg| arg.holds_infer() && self.holds_open_any(arg))
                    {
                        return Some(arg);
                    }
                    if let Some(&arg) = args.get().iter().find(|&&arg| arg.holds_infer()) {
                        fallback_int.get_or_insert(arg);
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
    pub(super) fn open_assocs_to_watch_slice(&self, tys: &[Type]) -> PendingWatches {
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
    pub(super) fn open_assocs_to_watch(&self, a: Type, b: Type) -> PendingWatches {
        self.open_assocs_to_watch_slice(&[a, b])
    }

    fn collect_open_assocs_in(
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
    pub(super) fn open_all_assocs(ty: Type) -> Type {
        if !ty.has_assoc() {
            return ty;
        }
        let mut memo = FxHashMap::default();
        Self::open_all_assocs_in(ty, &mut memo)
    }

    fn open_all_assocs_in(ty: Type, memo: &mut FxHashMap<Type, Type>) -> Type {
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
    pub(super) fn fill_assoc_wild(part: Type, closed: Type) -> Option<Type> {
        if !part.holds_assoc_wild() {
            return Some(part);
        }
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
                if p_head != c_head || p_args.get().len() != c_args.get().len() {
                    return None;
                }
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
    pub(super) fn open_open_assocs(
        &mut self,
        ty: Type,
        at: Span,
        opened: &mut Vec<(Type, Type)>,
    ) -> Type {
        let mut memo = FxHashMap::default();
        self.open_open_assocs_in(ty, at, opened, &mut memo)
    }

    fn open_open_assocs_in(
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
    pub(super) fn assoc_and_outside_roots(&self, types: &[Type]) -> (Vec<u32>, Vec<u32>) {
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
    pub(super) fn held_watched_and_outside(
        &self,
        want: Type,
        other: &[Type],
    ) -> (Vec<u32>, Vec<u32>) {
        let resolved_want = self.resolve(want);
        let watched = if resolved_want.holds_infer() {
            self.open_roots(resolved_want)
        } else {
            Vec::new()
        };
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

    fn walk_assoc_roots(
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

    /// Whether `root` resolves to an unbound `Kind::Int` or `Kind::Integer` root.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn is_open_int(&self, root: u32) -> bool {
        let root = self.find(root);
        let known = self.sets.root(root);
        known.bound.is_none() && matches!(known.kind, Kind::Int | Kind::Integer)
    }

    /// Default concrete numeric type for an unbound `Kind::Int`, `Kind::Integer`, or `Kind::Float`
    /// root.
    pub(super) fn default_numeric_ty(&self, root: u32) -> Option<Type> {
        let root = self.find(root);
        let known = self.sets.root(root);
        if known.bound.is_some() {
            return None;
        }
        match known.kind {
            Kind::Int | Kind::Integer => Some(Type::I64),
            Kind::Float => Some(Type::F64),
            Kind::Any => None,
        }
    }

    /// Returns the union-find root of `id`.
    pub(super) fn find_root(&self, id: u32) -> u32 {
        self.find(id)
    }

    /// Enables or disables final-settlement event tracking, clearing buffers when disabled.
    pub(super) fn set_track_final(&mut self, on: bool) {
        self.track_final = on;
        if !on {
            self.final_bound.clear();
            self.int_woken.clear();
            self.final_done.clear();
            self.final_added.clear();
            self.final_unions.clear();
        }
    }

    pub(super) fn take_final_bound(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.final_bound)
    }

    pub(super) fn take_int_woken(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.int_woken)
    }

    pub(super) fn take_final_done(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.final_done)
    }

    pub(super) fn take_final_added(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.final_added)
    }

    pub(super) fn take_final_unions(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.final_unions)
    }

    pub(super) fn drain_held(&mut self) -> Vec<HeldArgument> {
        std::mem::take(&mut self.held)
    }

    pub(super) fn restore_held(&mut self, held: Vec<HeldArgument>) {
        self.held.extend(held);
    }

    pub(super) fn active_obligations(&self) -> Vec<(usize, ObligationId, Type)> {
        self.obligations
            .iter()
            .enumerate()
            .filter(|(_, ob)| !ob.done)
            .map(|(idx, ob)| (idx, ob.id, ob.ty))
            .collect()
    }

    pub(super) fn obligation_info(&self, ob_idx: usize) -> Option<(ObligationId, Type, bool)> {
        self.obligations
            .get(ob_idx)
            .map(|ob| (ob.id, ob.ty, ob.done))
    }

    pub(super) fn mark_obligation_done(&mut self, ob_idx: usize) {
        if let Some(ob) = self.obligations.get_mut(ob_idx)
            && !ob.done
        {
            ob.done = true;
            self.record(Undo::Done { obligation: ob_idx });
            if self.track_final {
                self.final_done.push(ob_idx);
            }
        }
    }

    /// How many variables this table has allocated so far.
    pub(super) fn var_count(&self) -> usize {
        self.slots.len()
    }

    /// Whether any `Any` variable created at or after `since` is still open and unpoisoned.
    pub(super) fn has_unsettled_since(&self, since: usize) -> bool {
        (since..self.slots.len()).any(|id| {
            let root = self.find(
                u32::try_from(id).expect("a table should not hold more than u32::MAX variables"),
            );
            let known = self.sets.root(root);
            known.bound.is_none() && known.kind == Kind::Any && !known.poisoned && !known.reported
        })
    }

    /// `resolve`, with each closed `Int` read as `i64`, each open `Float` read as `f64`, and each
    /// other open root kept.
    pub(super) fn pick_type(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Pick)
    }

    /// Marks the current end of the touched-roots list for a close segment.
    pub(super) fn enter_close(&self) -> CloseMark {
        CloseMark(self.touched.len())
    }

    /// Closes each open `Int` root with `of_local` touched since `mark`, and drops the segment.
    pub(super) fn close_held(&mut self, mark: CloseMark) {
        let len = self.touched.len();
        debug_assert!(mark.0 <= len, "a close mark should sit within `touched`");
        if mark.0 == len {
            return;
        }
        #[cfg(test)]
        CLOSE_HELD_ENTRIES.set(CLOSE_HELD_ENTRIES.get() + (len - mark.0));
        for i in mark.0..len {
            let root = self.find(self.touched[i]);
            let known = self.sets.root(root);
            if known.bound.is_none() && known.kind == Kind::Int && known.of_local {
                let stamp = self.sets.set_root(
                    root,
                    Root {
                        kind: Kind::Integer,
                        ..known
                    },
                );
                self.record(Undo::Close { root, stamp });
            }
        }
        if self.open.get() > 0 {
            let removed = self.touched.split_off(mark.0);
            self.record(Undo::TakeTouched(removed));
        } else {
            self.touched.truncate(mark.0);
        }
    }

    /// Narrows an unbound `Kind::Int` variable `ty` to `Kind::Integer`.
    pub(super) fn narrow_to_integer(&mut self, ty: Type) {
        let TypeKind::Infer(id) = self.resolve(ty).kind() else {
            return;
        };
        let root = self.find(id.0);
        let known = self.sets.root(root);
        if known.bound.is_none() && known.kind == Kind::Int {
            let stamp = self.sets.set_root(
                root,
                Root {
                    kind: Kind::Integer,
                    ..known
                },
            );
            self.record(Undo::Close { root, stamp });
        }
    }

    /// Removes and returns the touched roots added since `mark`, to carry across a `break`.
    pub(super) fn take_touched(&mut self, mark: CloseMark) -> Vec<u32> {
        debug_assert!(
            mark.0 <= self.touched.len(),
            "a close mark should sit within `touched`"
        );
        let removed = self.touched.split_off(mark.0);
        if self.open.get() > 0 && !removed.is_empty() {
            self.record(Undo::TakeTouched(removed.clone()));
        }
        removed
    }

    /// Puts carried touched roots back into the active close segment at a loop's join.
    pub(super) fn push_touched(&mut self, entries: Vec<u32>) {
        if entries.is_empty() {
            return;
        }
        let count = entries.len();
        self.touched.extend(entries);
        if self.open.get() > 0 {
            self.record(Undo::PushTouched(count));
        }
    }

    fn touch(&mut self, root: u32) {
        self.touched.push(root);
        self.record(Undo::Touch);
    }

    /// Keeps the open form of the generic call at `at`. A later entry for the same span, from a
    /// check of the call again, takes its place.
    pub(super) fn add_open(&mut self, at: Span, entry: OpenEntry) {
        let was = self.open_spans.insert(at, self.opens.len());
        self.opens.push(entry);
        self.record(Undo::Open {
            at,
            was,
            added: true,
        });
    }

    /// Holds `value`, the argument at `at`, until `want` has a type. A rollback drops it, with the
    /// check that made it.
    pub(super) fn hold(&mut self, at: Span, want: Type, value: Checked) {
        self.held.push(HeldArgument { at, want, value });
        self.record(Undo::Held { at });
    }

    /// Whether no held argument remains unplaced in the table.
    pub(super) fn held_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Whether any held argument still in the table encloses `at`.
    pub(super) fn held_contains_span(&self, at: Span) -> bool {
        self.held
            .iter()
            .any(|held| held.at.start() <= at.start() && at.end() <= held.at.end())
    }

    /// Returns how many held arguments remain in the table.
    pub(super) fn held_len(&self) -> usize {
        self.held.len()
    }

    /// Removes and returns held arguments at the sorted, disjoint index `ranges`.
    pub(super) fn drop_held_ranges(
        &mut self,
        ranges: &[std::ops::Range<usize>],
    ) -> Vec<HeldArgument> {
        let Some(first) = ranges.first().map(|r| r.start) else {
            return Vec::new();
        };
        let mut dropped = Vec::new();
        let mut kept = Vec::new();
        let mut next_range = 0;
        for (offset, held) in self.held.split_off(first).into_iter().enumerate() {
            #[cfg(test)]
            DROP_HELD_STEPS.set(DROP_HELD_STEPS.get() + 1);
            let idx = first + offset;
            if next_range < ranges.len() && idx >= ranges[next_range].end {
                next_range += 1;
            }
            if next_range < ranges.len() && idx >= ranges[next_range].start {
                dropped.push(held);
            } else {
                kept.push(held);
            }
        }
        self.held.extend(kept);
        dropped
    }

    /// Splits held arguments into ready and dropped batches, keeping waiting entries in the list.
    /// Each `Ready` entry updates its `want` to the returned type. With `within`, this checks
    /// only entries inside that span. A join checks its members just before it, so those are the
    /// last entries in the list.
    pub(super) fn take_held_ready(
        &mut self,
        within: Option<Span>,
        mut ready: impl FnMut(&Self, Type) -> HeldReady,
    ) -> (Vec<HeldArgument>, Vec<HeldArgument>) {
        let inside = |held: &HeldArgument| {
            within.is_none_or(|span| span.start() <= held.at.start() && held.at.end() <= span.end())
        };
        let from = (self.held.iter().rposition(|held| !inside(held))).map_or(0, |i| i + 1);
        if from == self.held.len() {
            return (Vec::new(), Vec::new());
        }
        let mut known = Vec::new();
        let mut dropped = Vec::new();
        let mut open = Vec::new();
        let candidates = self.held.split_off(from);
        for mut held in candidates {
            let resolved = self.resolve(held.want);
            match ready(self, resolved) {
                HeldReady::Ready(want) => {
                    held.want = want;
                    known.push(held);
                }
                HeldReady::Drop => dropped.push(held),
                HeldReady::Wait => open.push(held),
            }
        }
        self.held.extend(open);
        (known, dropped)
    }

    /// The open call at `at`, if any.
    pub(super) fn open_at_span(&self, at: Span) -> Option<OpenCall> {
        self.open_spans.get(&at).copied().map(OpenCall)
    }

    /// Drops the open form of the call at `at`: the call is closed only.
    pub(super) fn forget_open(&mut self, at: Span) {
        let was = self.open_spans.remove(&at);
        self.record(Undo::Open {
            at,
            was,
            added: false,
        });
    }

    /// Notes that the open form of the call at `at` settled.
    pub(super) fn settle(&mut self, at: Span) {
        if self.settled.insert(at) {
            self.record(Undo::Settled { at });
        }
    }

    /// Whether the open form of the call at `at` settled.
    pub(super) fn settled(&self, at: Span) -> bool {
        self.settled.contains(&at)
    }

    /// The open call that the call node `e` is, if it has an open form and has not settled.
    pub(super) fn open_call(&self, e: &tir::Expr) -> Option<OpenCall> {
        if self.settled.contains(&e.span) {
            return None;
        }
        let call = matches!(
            e.kind,
            ExprKind::Call { .. } | ExprKind::Struct { .. } | ExprKind::Variant { .. }
        );
        let index = self.open_spans.get(&e.span).copied();
        index.filter(|_| call).map(OpenCall)
    }

    /// What the open form of `call` needs.
    pub(super) fn open_entry(&self, call: OpenCall) -> &OpenEntry {
        &self.opens[call.0]
    }

    /// `open_entry`, to change.
    pub(super) fn open_entry_mut(&mut self, call: OpenCall) -> &mut OpenEntry {
        &mut self.opens[call.0]
    }

    /// Each call that has an open form and has not settled, in source order.
    pub(super) fn unsettled_opens(&self) -> Vec<OpenCall> {
        let mut opens: Vec<(Span, usize)> = (self.open_spans.iter())
            .filter(|(at, _)| !self.settled.contains(at))
            .map(|(&at, &index)| (at, index))
            .collect();
        opens.sort_unstable_by_key(|&(at, _)| (at.start(), at.end()));
        opens
            .into_iter()
            .map(|(_, index)| OpenCall(index))
            .collect()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// A new variable of `kind`, made at `origin`. Its type is `Infer(id)`.
    pub(super) fn fresh(&mut self, kind: Kind, origin: Span) -> Type {
        #[cfg(test)]
        MADE.set(MADE.get() + 1);
        let id = self.sets.push(kind);
        self.slots.push(Slot {
            next: id,
            origin,
            literal_origin: None,
            owner: None,
            int_use: None,
            bound_use: None,
            literals: Vec::new(),
            waiting: Vec::new(),
        });
        self.touch(id);
        Type::intern(TypeKind::Infer(InferId(id)))
    }

    /// A new `Any` variable from a source literal (`[]` or `None`) at `origin`.
    pub(super) fn fresh_literal(&mut self, literal: Literal, origin: Span) -> Type {
        let ty = self.fresh(Kind::Any, origin);
        let TypeKind::Infer(id) = ty.kind() else {
            unreachable!("`Table::fresh` should return `TypeKind::Infer`");
        };
        self.slots[id.0 as usize].literal_origin = Some(LiteralOrigin {
            span: origin,
            literal,
        });
        ty
    }

    /// Keeps `check` for the `Int` variable `var`, which has no type yet: it reports when the
    /// variable gets one, and once however many variables unify with it.
    pub(super) fn literal(&mut self, var: Type, check: LiteralCheck) {
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a literal check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        let known = self.sets.root(root);
        debug_assert!(
            known.bound.is_none(),
            "a literal check should wait for a variable with no type"
        );
        self.slots[id.0 as usize]
            .literals
            .push(LiteralEntry::Literal(check));
        self.record(Undo::Literal { at: id.0 });
        let start = check.negative.unwrap_or(check.span).start();
        if known
            .earliest_literal
            .is_none_or(|cur| start < cur.negative.unwrap_or(cur.span).start())
        {
            let stamp = self.sets.set_root(
                root,
                Root {
                    earliest_literal: Some(check),
                    ..known
                },
            );
            self.record(Undo::EarliestLiteral {
                root,
                was: known.earliest_literal,
                stamp,
            });
        }
    }

    /// Keeps a waiting E0042 check at `at` for unary `-` on the open `Int` variable `var`.
    pub(super) fn negation(&mut self, var: Type, at: Span) {
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a negation check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        debug_assert!(
            self.sets.root(root).bound.is_none(),
            "a negation check should wait for a variable with no type"
        );
        // Chained negations (`let m = -n; let k = -m`) share one root and report once.
        if self.slots[root as usize]
            .literals
            .iter()
            .any(|entry| matches!(entry, LiteralEntry::Negation(_)))
        {
            return;
        }
        self.slots[root as usize]
            .literals
            .push(LiteralEntry::Negation(at));
        self.record(Undo::Literal { at: root });
    }

    /// Keeps the single-rounded `f32` value for the open `Float` literal at `span`.
    pub(super) fn float_literal(&mut self, var: Type, span: Span, f32_val: f32) {
        // Each span maps to one immutable literal, so overwrites are idempotent without `Undo`.
        self.open_f32_values.insert(span, f32_val);
        let TypeKind::Infer(id) = var.kind() else {
            debug_assert!(false, "a float literal check should wait for a variable");
            return;
        };
        let root = self.find(id.0);
        debug_assert!(
            self.sets.root(root).bound.is_none(),
            "a float literal check should wait for a variable with no type"
        );
        self.slots[id.0 as usize]
            .literals
            .push(LiteralEntry::Float {
                span,
                f32_bits: f32_val.to_bits(),
            });
        self.record(Undo::Literal { at: id.0 });
    }

    /// Returns the single-rounded `f32` value recorded for an open float literal at `span`.
    pub(super) fn open_f32(&self, span: Span) -> Option<f32> {
        self.open_f32_values.get(&span).copied()
    }

    /// Keeps the obligation `id`, which needs `ty` to hold no open variable: it is ready when the
    /// last one gets its type, or now when `ty` holds none.
    pub(super) fn obligation(&mut self, ty: Type, id: ObligationId) {
        let resolved = self.resolve(ty);
        let roots = self.open_roots(resolved);
        if roots.is_empty() {
            self.ready.push(Waiting::Obligation { id, ty: resolved });
            return;
        }
        let ob_idx = self.obligations.len();
        self.obligations.push(Obligation {
            ty,
            id,
            done: false,
            at: 0,
            roots,
            any_cursor: 0,
            int_cursor: 0,
            dirty_any: false,
        });
        // `roots` came fresh from `open_roots(resolved)`, so every entry is unbound and no refill
        // or cursor undo entry is recorded.
        let (at, _) = self.next_watch_root(ob_idx, false);
        let at = at.expect("non-empty open roots should yield a watch root");
        self.obligations[ob_idx].at = at;
        self.slots[at as usize].waiting.push(ob_idx);
        self.record(Undo::Obligation { at });
        if self.track_final {
            self.final_added.push(ob_idx);
        }
    }

    fn inspect_obligation_root(&self, candidate: u32) -> (u32, Root) {
        #[cfg(test)]
        OBLIGATION_ROOT_VISITS.set(OBLIGATION_ROOT_VISITS.get() + 1);
        let root = self.find(candidate);
        (root, self.sets.root(root))
    }

    fn refill_obligation_roots(
        &mut self,
        ob_idx: usize,
        (was_any, was_int, was_dirty): (usize, usize, bool),
    ) {
        let ty = self.obligations[ob_idx].ty;
        let resolved = self.resolve(ty);
        let new_roots = self.open_roots(resolved);
        let ob = &mut self.obligations[ob_idx];
        let was_roots = std::mem::replace(&mut ob.roots, new_roots);
        ob.any_cursor = 0;
        ob.int_cursor = 0;
        ob.dirty_any = false;
        self.record(Undo::Refill {
            obligation: ob_idx,
            was_roots,
            was_any,
            was_int,
            was_dirty,
        });
    }

    /// Scans `any_cursor` for an unbound `Kind::Any` root, refilling once if `dirty_any` is set.
    fn scan_any_cursor(
        &mut self,
        ob_idx: usize,
        saved: &mut (usize, usize, bool),
        refilled: &mut bool,
    ) -> Option<u32> {
        loop {
            while self.obligations[ob_idx].any_cursor < self.obligations[ob_idx].roots.len() {
                let idx = self.obligations[ob_idx].any_cursor;
                self.obligations[ob_idx].any_cursor = idx + 1;
                let candidate = self.obligations[ob_idx].roots[idx];
                let (root, known) = self.inspect_obligation_root(candidate);
                if known.bound.is_none() {
                    if known.kind == Kind::Any {
                        return Some(root);
                    }
                } else if known.bound.is_some_and(Type::holds_infer) {
                    self.obligations[ob_idx].dirty_any = true;
                }
            }
            if !*refilled && self.obligations[ob_idx].dirty_any {
                self.refill_obligation_roots(ob_idx, *saved);
                *saved = (0, 0, false);
                *refilled = true;
                continue;
            }
            return None;
        }
    }

    /// Advances only `any_cursor` on `ob_idx` looking for an unbound `Kind::Any` root.
    fn advance_any_cursor(&mut self, ob_idx: usize) -> (Option<u32>, (usize, usize, bool)) {
        let mut saved = {
            let ob = &self.obligations[ob_idx];
            (ob.any_cursor, ob.int_cursor, ob.dirty_any)
        };
        let mut refilled = false;
        let found = self.scan_any_cursor(ob_idx, &mut saved, &mut refilled);
        (found, saved)
    }

    /// Advances watch cursors on `ob_idx`, preferring unbound `Kind::Any` roots before `Int` roots.
    fn next_watch_root(
        &mut self,
        ob_idx: usize,
        introduced_open: bool,
    ) -> (Option<u32>, (usize, usize, bool)) {
        let mut saved = {
            let ob = &self.obligations[ob_idx];
            (ob.any_cursor, ob.int_cursor, ob.dirty_any)
        };
        if introduced_open {
            self.obligations[ob_idx].dirty_any = true;
        }
        let mut refilled = false;
        loop {
            if let Some(root) = self.scan_any_cursor(ob_idx, &mut saved, &mut refilled) {
                return (Some(root), saved);
            }
            while self.obligations[ob_idx].int_cursor < self.obligations[ob_idx].roots.len() {
                let idx = self.obligations[ob_idx].int_cursor;
                self.obligations[ob_idx].int_cursor = idx + 1;
                let candidate = self.obligations[ob_idx].roots[idx];
                let (root, known) = self.inspect_obligation_root(candidate);
                if known.bound.is_none() {
                    return (Some(root), saved);
                }
                debug_assert!(
                    !known.bound.is_some_and(Type::holds_infer),
                    "any_cursor should already have refilled any open-bound root"
                );
            }
            if !refilled {
                self.refill_obligation_roots(ob_idx, saved);
                saved = (0, 0, false);
                refilled = true;
                continue;
            }
            return (None, saved);
        }
    }

    /// The obligations that still wait for a variable, in the order that they were made.
    pub(super) fn left_waiting(&self) -> Vec<ObligationId> {
        (self.obligations.iter())
            .filter(|obligation| !obligation.done)
            .map(|obligation| obligation.id)
            .collect()
    }

    /// `ty` with each variable that has a type replaced by it. An open variable stays, as the
    /// variable of its root, so two types that name unified variables are the same type.
    pub(super) fn resolve(&self, ty: Type) -> Type {
        self.resolve_budgeted(ty, &mut None)
            .expect("unbounded resolve should not hit a budget")
    }

    /// `resolve`, charging visited nodes and argument lists to `budget`.
    fn resolve_budgeted(
        &self,
        ty: Type,
        budget: &mut Option<&mut usize>,
    ) -> Result<Type, UnifyStop> {
        if !ty.holds_infer() {
            return Ok(ty);
        }
        let mut rebuilt = self.rebuilt.borrow_mut();
        Ok(self.rebuild_in(ty, Open::Keep, &mut rebuilt, budget)?.0)
    }

    /// `resolve`, with each open `Int` variable as `i64`: the type as a diagnostic shows it. An
    /// open `Any` stays open. It binds nothing, so a later use can still settle the variable.
    pub(super) fn default_open(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Default)
    }

    /// `default_open`, keeping each open variable of a local (`of_local`) open.
    pub(super) fn default_non_local(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::DefaultNonLocal)
    }

    /// `resolve`, with each open variable as one stand-in for its kind: two types that differ only
    /// in their open variables of one kind give one key. A join tests one candidate per key. A
    /// key is no type to use: its stand-ins name no variable of the table.
    pub(super) fn key(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Key)
    }

    /// Makes `a` and `b` one type, or changes nothing and gives `None`. An `Int` variable unifies
    /// only with `i64`, `u8`, `f64` or another variable; an `Any` variable with any type that does
    /// not hold it (the occurs check). The checks whose variable got a type are returned; inside a
    /// snapshot they stay queued until `keep` returns them.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(super) fn unify(&mut self, a: Type, b: Type) -> Option<Vec<Waiting>> {
        self.unify_use(a, b, Span::new(0, 0)).ok()
    }

    /// `unify` for a settling use at `at`. On failure, returns the `UseConflict` when an inference
    /// variable disagreed with a type, or `None` when two concrete types disagreed directly.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(super) fn unify_use(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
    ) -> Result<Vec<Waiting>, Option<UseConflict>> {
        self.unify_use_normalizing(a, b, at, |_| None)
    }

    /// `unify_use` that normalizes concrete `TypeKind::Assoc` types via `normalize`.
    #[must_use = "a check that was waiting for a type must be reported"]
    pub(super) fn unify_use_normalizing(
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
    pub(super) fn unify_use_with(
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
    fn unify_speculative(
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

    /// The checks that became ready since `from`, which is still open.
    pub(super) fn ready_since(&self, from: Snapshot) -> Vec<Waiting> {
        self.ready[from.ready..].to_vec()
    }

    /// A mark to `rollback` to, or to `keep`. Each snapshot ends with one of the two.
    pub(super) fn snapshot(&self) -> Snapshot {
        #[cfg(test)]
        SNAPSHOTS.set(SNAPSHOTS.get() + 1);
        let open = self.open.get() + 1;
        self.open.set(open);
        Snapshot {
            open,
            log: self.log.len(),
            ready: self.ready.len(),
            memo: self.rebuilt.borrow().log.len(),
            local_memo: self.local_holds.borrow().log.len(),
            final_bound: self.final_bound.len(),
            int_woken: self.int_woken.len(),
            final_done: self.final_done.len(),
            final_added: self.final_added.len(),
            final_unions: self.final_unions.len(),
        }
    }

    /// Removes each union, bind and queued check since `to`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per undo entry, so rollback reads in one place"
    )]
    pub(super) fn rollback(&mut self, to: Snapshot) {
        while self.log.len() > to.log {
            match self
                .log
                .pop()
                .expect("the log should hold an entry above the mark")
            {
                Undo::Union {
                    child,
                    root,
                    was,
                    stamps,
                } => {
                    self.sets.restore_root(root, was, stamps.1);
                    self.sets.unlink(child, stamps.0);
                    self.swap_next(root, child);
                }
                Undo::Bind { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        bound: None,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Poison { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        poisoned: false,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Reported { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        reported: false,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Done { obligation } => self.obligations[obligation].done = false,
                Undo::Literal { at } => {
                    self.slots[at as usize].literals.pop();
                }
                Undo::Obligation { at } => {
                    self.slots[at as usize].waiting.pop();
                    self.obligations.pop();
                }
                Undo::Move {
                    obligation,
                    from,
                    to,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    self.slots[to as usize].waiting.pop();
                    let ob = &mut self.obligations[obligation];
                    ob.at = from;
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Cursors {
                    obligation,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    let ob = &mut self.obligations[obligation];
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Refill {
                    obligation,
                    was_roots,
                    was_any,
                    was_int,
                    was_dirty,
                } => {
                    let ob = &mut self.obligations[obligation];
                    ob.roots = was_roots;
                    ob.any_cursor = was_any;
                    ob.int_cursor = was_int;
                    ob.dirty_any = was_dirty;
                }
                Undo::Settled { at } => {
                    self.settled.remove(&at);
                }
                Undo::Held { at } => {
                    if let Some(i) = self.held.iter().rposition(|held| held.at == at) {
                        self.held.remove(i);
                    }
                }
                Undo::Open { at, was, added } => {
                    if added {
                        self.opens.pop();
                    }
                    match was {
                        Some(index) => self.open_spans.insert(at, index),
                        None => self.open_spans.remove(&at),
                    };
                }
                Undo::Local { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        of_local: false,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::LocalMemo { ty, was } => match was {
                    Some(prev) => {
                        self.local_marked.insert(ty, prev);
                    }
                    None => {
                        self.local_marked.remove(&ty);
                    }
                },
                Undo::Close { root, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        kind: Kind::Int,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::Touch => {
                    self.touched.pop();
                }
                Undo::TakeTouched(removed) => {
                    self.touched.extend(removed);
                }
                Undo::PushTouched(count) => {
                    self.touched.truncate(self.touched.len() - count);
                }
                Undo::Owner { root, was } => {
                    self.slots[root as usize].owner = was;
                }
                Undo::IntUse { root, was } => {
                    self.slots[root as usize].int_use = was;
                }
                Undo::BoundUse { root, was } => {
                    self.slots[root as usize].bound_use = was;
                }
                Undo::Conflict { root, was, stamp } => {
                    self.sets.restore_root(root, was, stamp);
                }
                Undo::EarliestLiteral { root, was, stamp } => {
                    let known = self.sets.root(root);
                    let root_was = Root {
                        earliest_literal: was,
                        ..known
                    };
                    self.sets.restore_root(root, root_was, stamp);
                }
                Undo::PendingOwner => {
                    self.pending_owners.pop();
                }
                Undo::LiteralOrigin { root, was } => {
                    self.slots[root as usize].literal_origin = was;
                }
                Undo::PendingLiteralOrigin { local } => {
                    if local {
                        self.pending_local_origins.pop();
                    } else {
                        self.pending_non_local_origins.pop();
                    }
                }
            }
        }
        self.ready.truncate(to.ready);
        self.final_bound.truncate(to.final_bound);
        self.int_woken.truncate(to.int_woken);
        self.final_done.truncate(to.final_done);
        self.final_added.truncate(to.final_added);
        self.final_unions.truncate(to.final_unions);
        let memo = &mut *self.rebuilt.borrow_mut();
        for (open, ty, was) in memo.log.drain(to.memo..).rev() {
            match was {
                Some(entry) => memo.maps[open].insert(ty, entry),
                None => memo.maps[open].remove(&ty),
            };
        }
        let local_memo = &mut *self.local_holds.borrow_mut();
        for (ty, was) in local_memo.log.drain(to.local_memo..).rev() {
            match was {
                Some(entry) => local_memo.map.insert(ty, entry),
                None => local_memo.map.remove(&ty),
            };
        }
        self.close(to.open);
    }

    /// Ends the snapshot `to` and keeps what happened since. The checks that became ready are
    /// returned when no outer snapshot is open, and stay queued for the outer one otherwise.
    #[must_use = "a check that was waiting for a type must be reported"]
    fn keep(&mut self, to: Snapshot) -> Vec<Waiting> {
        debug_assert!(to.log <= self.log.len(), "a snapshot should end once");
        self.close(to.open);
        if self.open.get() == 0 {
            self.log.clear();
            self.rebuilt.borrow_mut().log.clear();
            self.local_holds.borrow_mut().log.clear();
            std::mem::take(&mut self.ready)
        } else {
            Vec::new()
        }
    }

    fn close(&self, to_open: usize) {
        let open = self.open.get();
        debug_assert!(open > 0, "a snapshot should be open to end it");
        debug_assert_eq!(
            open, to_open,
            "a nested snapshot should end before its outer snapshot"
        );
        self.open.set(open.saturating_sub(1));
    }

    /// Each variable in `ty` reports nothing more: a failed use reached it.
    pub(super) fn poison(&mut self, ty: Type) {
        for root in self.open_roots(ty) {
            self.poison_root(root);
        }
    }

    /// Marks each open `Any` variable in `ty` as poisoned, skipping types in `seen`.
    /// Calls `on_poisoned` for each previously unreported and unpoisoned `Any` root.
    pub(super) fn poison_any_in(
        &mut self,
        ty: Type,
        seen: &mut FxHashSet<Type>,
        mut on_poisoned: impl FnMut(u32),
    ) {
        for root in self.open_roots_in(ty, seen) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any {
                let was_live = !known.poisoned && !known.reported;
                self.poison_root(root);
                if was_live {
                    on_poisoned(root);
                }
            }
        }
    }

    /// Each open `Any` variable in `ty` reports nothing more.
    pub(super) fn poison_any(&mut self, ty: Type) {
        self.poison_any_in(ty, &mut FxHashSet::default(), |_| {});
    }

    /// Normalizes `ty` by defaulting only the open integer roots that matching conformances need.
    /// Returns the normalized type and the open integer roots that must bind to `i64`.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn normalize_open_defaulting(
        &self,
        conformances: &tir::Conformances,
        loops: &RefCell<super::StuckChoices>,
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
    pub(super) fn normalize_open_defaulting_with(
        &self,
        conformances: &tir::Conformances,
        loops: &RefCell<super::StuckChoices>,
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
        super::assoc::record_stuck_in(loops, stuck);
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
    fn default_symbolic_assoc_ints(&self, ty: Type, used_default_roots: &mut Vec<u32>) -> Type {
        let mut memo = FxHashMap::default();
        let mut seen_roots = FxHashSet::default();
        self.default_symbolic_assoc_ints_in(ty, used_default_roots, &mut memo, &mut seen_roots)
            .0
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive TypeKind pass over symbolic Assoc nodes"
    )]
    fn default_symbolic_assoc_ints_in(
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
        super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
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

    fn find_defaulting(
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

    fn matches_defaulting(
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

    fn match_defaulting_type(&self, pat: Type, got: Type, state: &mut DefaultMatchState) -> bool {
        #[cfg(test)]
        super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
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

    fn types_match_defaulting(&self, a: Type, b: Type, state: &mut DefaultMatchState) -> bool {
        #[cfg(test)]
        super::join::HELD_FINAL_STEPS.set(super::join::HELD_FINAL_STEPS.get() + 1);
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

    /// Each non-local variable in `ty` reports nothing more.
    pub(super) fn poison_non_local(&mut self, ty: Type) {
        if !self.holds_non_local(ty) {
            return;
        }
        for root in self.open_roots(ty) {
            if !self.sets.root(root).of_local {
                self.poison_root(root);
            }
        }
    }

    /// `unsettled_roots`, excluding variables that belong to an open local.
    pub(super) fn unsettled_non_local_roots(&self, ty: Type) -> Vec<u32> {
        if !self.holds_non_local_any(ty) {
            return Vec::new();
        }
        let mut roots = self.open_roots(ty);
        roots.retain(|&root| {
            let known = self.sets.root(root);
            known.kind == Kind::Any && !known.poisoned && !known.reported && !known.of_local
        });
        roots
    }

    /// The first source of each open `Any` variable in `ty` that no failed use reached, which
    /// `write_back` would report, in source order. Each one is poisoned, so that it reports once.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn unsettled(&mut self, ty: Type) -> Vec<Unsettled> {
        self.collect_unsettled(ty, false)
    }

    /// `unsettled`, excluding variables that belong to an open local.
    pub(super) fn unsettled_non_local(&mut self, ty: Type) -> Vec<Unsettled> {
        if !self.holds_non_local_any(ty) {
            return Vec::new();
        }
        self.collect_unsettled(ty, true)
    }

    /// Returns the first source of each unsettled `Any` variable on an open local that
    /// `write_back_with_locals` did not visit, in source order. A failed expression can drop its
    /// TIR subtree before write-back. Each returned variable is poisoned so that it reports once.
    pub(super) fn drain_unsettled_locals(&mut self) -> Vec<Unsettled> {
        let mut found = Vec::new();
        let count = u32::try_from(self.slots.len()).expect("variable count should fit in u32");
        for id in 0..count {
            let root = self.find(id);
            if root != id {
                continue;
            }
            let known = self.sets.root(root);
            if known.bound.is_none()
                && known.kind == Kind::Any
                && known.of_local
                && !known.poisoned
                && !known.reported
            {
                found.push(self.unsettled_entry(root, true));
                self.poison_root(root);
            }
        }
        dedup_unsettled(&mut found);
        found
    }

    fn collect_unsettled(&mut self, ty: Type, skip_local: bool) -> Vec<Unsettled> {
        let mut found = Vec::new();
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            let skip = skip_local && known.of_local;
            if known.kind == Kind::Any && !known.poisoned && !known.reported && !skip {
                found.push(self.unsettled_entry(root, !skip_local));
                self.poison_root(root);
            }
        }
        dedup_unsettled(&mut found);
        found
    }

    /// Builds the `Unsettled` entry for `root`, preferring its earliest source literal origin.
    fn unsettled_entry(&mut self, root: u32, include_local: bool) -> Unsettled {
        self.flush_pending_literal_origins(include_local);
        if let Some(lit) = self.slots[self.find(root) as usize].literal_origin {
            Unsettled {
                origin: lit.span,
                literal: Some(lit.literal),
            }
        } else {
            Unsettled {
                origin: self.first_origin(root),
                literal: None,
            }
        }
    }

    /// The roots of the open non-local variables in `ty`, each once, in walk order.
    pub(super) fn non_local_open_roots(&self, ty: Type) -> Vec<u32> {
        if !self.holds_non_local(ty) {
            return Vec::new();
        }
        let mut roots = self.open_roots(ty);
        roots.retain(|&root| !self.sets.root(root).of_local);
        roots
    }

    /// Whether each open `Any` variable in `ty` (or each open variable when `ty` holds no open
    /// `Any`) was already reported or poisoned. `false` when `ty` holds no open variable.
    pub(super) fn reported_open(&self, ty: Type) -> bool {
        let roots = self.open_roots(ty);
        if roots.is_empty() {
            return false;
        }
        let mut has_any = false;
        let mut all_any_done = true;
        let mut all_poisoned = true;
        for &root in &roots {
            let known = self.sets.root(root);
            if known.kind == Kind::Any {
                has_any = true;
                all_any_done &= known.poisoned || known.reported;
            }
            all_poisoned &= known.poisoned;
        }
        if has_any { all_any_done } else { all_poisoned }
    }

    /// Whether any type in `tys` holds an open variable that already reported an error.
    pub(super) fn slice_reported_open(&self, tys: &[Type]) -> bool {
        tys.iter().any(|&ty| self.reported_open(ty))
    }

    /// Whether either type holds an open variable that already reported an error.
    pub(super) fn pair_reported_open(&self, a: Type, b: Type) -> bool {
        self.slice_reported_open(&[a, b])
    }

    /// Marks each open `Any` variable in `ty` as reported without poisoning it against later
    /// settling uses.
    pub(super) fn mark_reported(&mut self, ty: Type) {
        if !ty.holds_infer() {
            return;
        }
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any && !known.reported {
                let stamp = self.sets.set_root(
                    root,
                    Root {
                        reported: true,
                        ..known
                    },
                );
                self.record(Undo::Reported { root, stamp });
            }
        }
    }

    /// First unreported, unpoisoned open `Any` root in `ty` that belongs to a local, with its
    /// earliest `LocalOwner`.
    pub(super) fn first_open_any_owner(&mut self, ty: Type) -> Option<(u32, LocalOwner)> {
        self.flush_pending_owners();
        for root in self.open_roots(ty) {
            let known = self.sets.root(root);
            if known.kind == Kind::Any
                && !known.reported
                && !known.poisoned
                && let Some(owner) = self.slots[root as usize].owner
            {
                return Some((root, owner));
            }
        }
        None
    }

    /// Propagates deferred `(ty, owner)` pairs in ascending declaration order so every reachable
    /// root holds the earliest local owner while visiting each type at most once.
    fn flush_pending_owners(&mut self) {
        if self.pending_owners.is_empty() {
            return;
        }
        let pending = if self.open.get() == 0 {
            std::mem::take(&mut self.pending_owners)
        } else {
            self.pending_owners.clone()
        };
        let mut earliest: FxHashMap<Type, LocalOwner> = FxHashMap::default();
        for (ty, owner) in pending {
            earliest
                .entry(ty)
                .and_modify(|prev| {
                    if owner.decl.start() < prev.decl.start() {
                        *prev = owner;
                    }
                })
                .or_insert(owner);
        }
        let mut work: Vec<(Type, LocalOwner)> = earliest.into_iter().collect();
        work.sort_by_key(|&(_, owner)| owner.decl.start());
        let mut visited: FxHashSet<Type> = FxHashSet::default();
        let mut stack: Vec<Type> = Vec::new();
        for (ty, owner) in work {
            stack.push(ty);
            while let Some(cur) = stack.pop() {
                if !cur.holds_infer() || !visited.insert(cur) {
                    continue;
                }
                match cur.kind() {
                    TypeKind::Infer(id) => {
                        let root = self.find(id.0);
                        self.set_owner(root, owner);
                        if let Some(bound) = self.sets.root(root).bound {
                            stack.push(bound);
                        }
                    }
                    TypeKind::Array(inner) | TypeKind::Optional(inner) => stack.push(inner),
                    TypeKind::Struct(_, args)
                    | TypeKind::Enum(_, args)
                    | TypeKind::Any(_, args) => stack.extend(args.get()),
                    TypeKind::Function(params, ret, _) => {
                        stack.extend(params.get());
                        stack.push(ret);
                    }
                    TypeKind::Assoc(base, _, args, _) => {
                        stack.push(base);
                        stack.extend(args.get());
                    }
                    TypeKind::Int(_)
                    | TypeKind::Float(_)
                    | TypeKind::Bool
                    | TypeKind::Char
                    | TypeKind::String
                    | TypeKind::Unit
                    | TypeKind::Never
                    | TypeKind::Param(..) => {}
                }
            }
        }
    }

    /// Updates `root`'s earliest literal origin when `origin` starts earlier in the source.
    /// Returns `true` when `root` changed.
    fn set_literal_origin(&mut self, root: u32, origin: LiteralOrigin) -> bool {
        let slot = &mut self.slots[root as usize];
        if slot
            .literal_origin
            .is_some_and(|existing| existing.span.start() <= origin.span.start())
        {
            return false;
        }
        let was = slot.literal_origin;
        slot.literal_origin = Some(origin);
        self.record(Undo::LiteralOrigin { root, was });
        true
    }

    /// Propagates deferred `(ty, origin)` pairs in ascending source order so every reachable root
    /// holds the earliest literal origin while visiting each type at most once.
    fn flush_pending_literal_origins(&mut self, include_local: bool) {
        if self.pending_non_local_origins.is_empty()
            && (!include_local || self.pending_local_origins.is_empty())
        {
            return;
        }
        let mut pending = if self.open.get() == 0 {
            std::mem::take(&mut self.pending_non_local_origins)
        } else {
            self.pending_non_local_origins.clone()
        };
        if include_local {
            if self.open.get() == 0 {
                pending.append(&mut self.pending_local_origins);
            } else {
                pending.extend_from_slice(&self.pending_local_origins);
            }
        }
        let mut earliest: FxHashMap<Type, LiteralOrigin> = FxHashMap::default();
        for (ty, origin) in pending {
            earliest
                .entry(ty)
                .and_modify(|prev| {
                    if origin.span.start() < prev.span.start() {
                        *prev = origin;
                    }
                })
                .or_insert(origin);
        }
        let mut work: Vec<(Type, LiteralOrigin)> = earliest.into_iter().collect();
        sort_work_by_origin_start(&mut work);
        let mut visited: FxHashSet<Type> = FxHashSet::default();
        let mut stack: Vec<Type> = Vec::new();
        for (ty, origin) in work {
            stack.push(ty);
            while let Some(cur) = stack.pop() {
                if !cur.holds_infer() || !visited.insert(cur) {
                    continue;
                }
                #[cfg(test)]
                LITERAL_ORIGIN_FLUSH_STEPS.set(LITERAL_ORIGIN_FLUSH_STEPS.get() + 1);
                if !include_local && !self.holds_non_local(cur) {
                    self.pending_local_origins.push((cur, origin));
                    self.record(Undo::PendingLiteralOrigin { local: true });
                    continue;
                }
                if let TypeKind::Infer(id) = cur.kind() {
                    let root = self.find(id.0);
                    if self.set_literal_origin(root, origin)
                        && let Some(bound) = self.sets.root(root).bound
                    {
                        stack.push(bound);
                    }
                } else {
                    for_each_open_child(cur, |child| stack.push(child));
                }
            }
        }
    }

    /// The earliest literal origin of `root`, if any.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(super) fn literal_origin(&mut self, root: u32) -> Option<LiteralOrigin> {
        self.flush_pending_literal_origins(true);
        self.slots[self.find(root) as usize].literal_origin
    }

    /// Whether the set of `root` is already poisoned.
    pub(super) fn is_root_poisoned(&self, root: u32) -> bool {
        self.sets.root(self.find(root)).poisoned
    }

    /// Placeholder type spelling for `ty` in an E0050-at-use help message.
    pub(super) fn open_placeholder(&self, ty: Type) -> &'static str {
        match self.shallow(ty).kind() {
            TypeKind::Array(_) => "[...]",
            TypeKind::Optional(_) => "...?",
            TypeKind::Infer(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..) => "...",
        }
    }

    /// Literal hint (`[]` or `None`) from an open type's outer shape or tracked literal origin.
    pub(super) fn open_literal_hint(&mut self, ty: Type) -> Option<Literal> {
        match self.shallow(ty).kind() {
            TypeKind::Array(_) => Some(Literal::EmptyArray),
            TypeKind::Optional(_) => Some(Literal::None),
            TypeKind::Infer(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..)
            | TypeKind::Param(..)
            | TypeKind::Assoc(..)
            | TypeKind::Function(..) => {
                self.flush_pending_literal_origins(self.holds_local(ty));
                self.open_roots(ty)
                    .into_iter()
                    .filter_map(|root| self.slots[root as usize].literal_origin)
                    .min_by_key(|origin| origin.span.start())
                    .map(|origin| origin.literal)
            }
        }
    }

    /// Whether `ty` holds at least one non-local open variable and each one is poisoned.
    pub(super) fn reported_open_non_local(&self, ty: Type) -> bool {
        if !self.holds_non_local(ty) {
            return false;
        }
        let roots = self.non_local_open_roots(ty);
        !roots.is_empty() && (roots.iter()).all(|&root| self.sets.root(root).poisoned)
    }

    /// `default_open`, reading each open `Int` (and `Integer` when `alt` is an integer) as `alt`
    /// without mutating the table.
    pub(super) fn default_open_as(&self, ty: Type, alt: NumberType) -> Type {
        self.rebuild(ty, Open::DefaultAs(alt))
    }

    fn poison_root(&mut self, root: u32) {
        let known = self.sets.root(root);
        if !known.poisoned {
            let stamp = self.sets.set_root(
                root,
                Root {
                    poisoned: true,
                    ..known
                },
            );
            self.record(Undo::Poison { root, stamp });
        }
    }

    /// The root of `id`'s set. Outside a snapshot it halves the path as it goes; inside one, a
    /// halved path could outlive the union it went through, so it only reads: the union by size
    /// keeps the paths short.
    fn find(&self, mut id: u32) -> u32 {
        let halving = self.open.get() == 0;
        loop {
            let parent = self.sets.parent(id);
            if parent == id {
                return id;
            }
            if halving {
                let grand = self.sets.parent(parent);
                self.sets.halve(id, grand);
                id = grand;
            } else {
                id = parent;
            }
        }
    }

    fn swap_next(&mut self, a: u32, b: u32) {
        let (next_a, next_b) = (self.slots[a as usize].next, self.slots[b as usize].next);
        self.slots[a as usize].next = next_b;
        self.slots[b as usize].next = next_a;
    }

    fn record(&mut self, undo: Undo) {
        if self.open.get() > 0 {
            self.log.push(undo);
        }
    }

    /// The type of `ty` when it is a variable with a type. Else `ty` as it stands, where an open
    /// variable is the variable of its root.
    pub(super) fn shallow(&self, mut ty: Type) -> Type {
        while let TypeKind::Infer(id) = ty.kind() {
            let root = self.find(id.0);
            match self.sets.root(root).bound {
                Some(bound) => ty = bound,
                None => return Type::intern(TypeKind::Infer(InferId(root))),
            }
        }
        ty
    }

    /// The roots of the open variables in `ty`, each once, in the order that the walk meets them.
    pub(super) fn open_roots(&self, ty: Type) -> Vec<u32> {
        self.open_roots_in(ty, &mut FxHashSet::default())
    }

    /// `open_roots`, skipping each type in `seen` and adding each type it walks to it: a walk that
    /// shares `seen` meets each distinct type once, and finds each root once.
    fn open_roots_in(&self, ty: Type, seen: &mut FxHashSet<Type>) -> Vec<u32> {
        let (mut roots, mut kept) = (Vec::new(), FxHashSet::default());
        let mut stack = vec![ty];
        while let Some(ty) = stack.pop() {
            if !ty.holds_infer() || !seen.insert(ty) {
                continue;
            }
            #[cfg(test)]
            WALKED.set(WALKED.get() + 1);
            match ty.kind() {
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    if let Some(bound) = self.sets.root(root).bound {
                        stack.push(bound);
                    } else if kept.insert(root) {
                        roots.push(root);
                    }
                }
                TypeKind::Array(inner) | TypeKind::Optional(inner) => stack.push(inner),
                TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
                    stack.extend(args.get());
                }
                TypeKind::Function(params, ret, _) => {
                    stack.extend(params.get());
                    stack.push(ret);
                }
                TypeKind::Assoc(base, _, args, _) => {
                    stack.push(base);
                    stack.extend(args.get());
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => {}
            }
        }
        roots
    }

    fn rebuild(&self, ty: Type, open: Open) -> Type {
        if !ty.holds_infer() {
            return ty;
        }
        let mut rebuilt = self.rebuilt.borrow_mut();
        self.rebuild_in(ty, open, &mut rebuilt, &mut None)
            .expect("unbounded rebuild should not hit a budget")
            .0
    }

    /// `rebuild`, with the types it has met, so that each distinct type is rebuilt once while the
    /// variables that it reads do not change. It also gives the ids of the roots that it read.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive match over Open/Kind and TypeKind keeps memoized rebuild in one place"
    )]
    fn rebuild_in(
        &self,
        ty: Type,
        open: Open,
        memo: &mut Memo,
        budget: &mut Option<&mut usize>,
    ) -> Result<(Type, Option<Reads>), UnifyStop> {
        if !ty.holds_infer() {
            return Ok((ty, None));
        }
        spend_budget(budget, 1).map_err(|BudgetExhausted| UnifyStop::Budget)?;
        #[cfg(test)]
        VISITS.set(VISITS.get() + 1);
        if let Some(&entry) = memo.maps[open.slot()].get(&ty)
            && self.sets.newest(entry.reads.lo, entry.reads.hi) <= entry.made
        {
            return Ok((entry.done, Some(entry.reads)));
        }
        #[cfg(test)]
        REBUILDS.set(REBUILDS.get() + 1);
        let (done, reads) = ensure_stack(|| -> Result<(Type, Option<Reads>), UnifyStop> {
            Ok(match ty.kind() {
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    let known = self.sets.root(root);
                    let (done, reads) = match known.bound {
                        Some(bound) => self.rebuild_in(bound, open, memo, budget)?,
                        None => match (open, known.kind) {
                            (Open::Default, Kind::Int | Kind::Integer)
                            | (Open::Pick | Open::DefaultAs(NumberType::Float(_)), Kind::Integer) => {
                                (Type::I64, None)
                            }
                            (
                                Open::Default | Open::Pick | Open::DefaultAs(NumberType::Int(_)),
                                Kind::Float,
                            ) => (Type::F64, None),
                            (Open::DefaultAs(NumberType::Int(int)), Kind::Integer) => {
                                (int.ty(), None)
                            }
                            (Open::DefaultAs(NumberType::Float(ft)), Kind::Float) => {
                                (ft.ty(), None)
                            }
                            (Open::DefaultAs(alt), Kind::Int) => (alt.ty(), None),
                            (Open::DefaultNonLocal, Kind::Int | Kind::Integer)
                                if !known.of_local =>
                            {
                                (Type::I64, None)
                            }
                            (Open::DefaultNonLocal, Kind::Float) if !known.of_local => {
                                (Type::F64, None)
                            }
                            (Open::Key, Kind::Int) => {
                                (Type::intern(TypeKind::Infer(InferId(u32::MAX))), None)
                            }
                            (Open::Key, Kind::Integer) => {
                                (Type::intern(TypeKind::Infer(InferId(u32::MAX - 2))), None)
                            }
                            (Open::Key, Kind::Float) => {
                                (Type::intern(TypeKind::Infer(InferId(u32::MAX - 3))), None)
                            }
                            (Open::Key, Kind::Any) => {
                                (Type::intern(TypeKind::Infer(InferId(u32::MAX - 1))), None)
                            }
                            _ => (Type::intern(TypeKind::Infer(InferId(root))), None),
                        },
                    };
                    (done, Reads::or(Some(Reads::of(root)), reads))
                }
                TypeKind::Array(inner) => {
                    let (inner, reads) = self.rebuild_in(inner, open, memo, budget)?;
                    (Type::array(inner), reads)
                }
                TypeKind::Optional(inner) => {
                    let (inner, reads) = self.rebuild_in(inner, open, memo, budget)?;
                    (Type::optional(inner), reads)
                }
                TypeKind::Struct(id, args) => {
                    let (args, reads) = self.rebuild_args(args, open, memo, budget)?;
                    (Type::intern(TypeKind::Struct(id, args)), reads)
                }
                TypeKind::Enum(id, args) => {
                    let (args, reads) = self.rebuild_args(args, open, memo, budget)?;
                    (Type::intern(TypeKind::Enum(id, args)), reads)
                }
                TypeKind::Any(id, args) => {
                    let (args, reads) = self.rebuild_args(args, open, memo, budget)?;
                    (Type::intern(TypeKind::Any(id, args)), reads)
                }
                TypeKind::Function(params, ret, modes) => {
                    let (params, param_reads) = self.rebuild_args(params, open, memo, budget)?;
                    let (ret, ret_reads) = self.rebuild_in(ret, open, memo, budget)?;
                    (
                        Type::intern(TypeKind::Function(params, ret, modes)),
                        Reads::or(param_reads, ret_reads),
                    )
                }
                TypeKind::Assoc(base, interface, args, k) => {
                    let (base, base_reads) = self.rebuild_in(base, open, memo, budget)?;
                    let (args, reads) = self.rebuild_args(args, open, memo, budget)?;
                    (
                        Type::intern(TypeKind::Assoc(base, interface, args, k)),
                        Reads::or(base_reads, reads),
                    )
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => (ty, None),
            })
        })?;
        if let Some(reads) = reads {
            let made = self.sets.changes();
            let was = memo.maps[open.slot()].insert(ty, Entry { done, reads, made });
            if self.open.get() > 0 {
                memo.log.push((open.slot(), ty, was));
            }
        }
        Ok((done, reads))
    }

    fn rebuild_args(
        &self,
        args: TypeArgs,
        open: Open,
        memo: &mut Memo,
        budget: &mut Option<&mut usize>,
    ) -> Result<(TypeArgs, Option<Reads>), UnifyStop> {
        if !args.holds_infer() {
            return Ok((args, None));
        }
        spend_budget(budget, args.get().len()).map_err(|BudgetExhausted| UnifyStop::Budget)?;
        let mut reads = None;
        let mut list = Vec::with_capacity(args.get().len());
        for &arg in args.get() {
            #[cfg(test)]
            REBUILD_ARG_STEPS.set(REBUILD_ARG_STEPS.get() + 1);
            let (done, read) = self.rebuild_in(arg, open, memo, budget)?;
            reads = Reads::or(reads, read);
            list.push(done);
        }
        Ok((TypeArgs::intern(&list), reads))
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
        normalize: &impl Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop>,
        can_normalize_open: &impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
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
        can_normalize_open: &impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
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
        normalize: &impl Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop>,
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
        can_normalize_open: &impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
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
        normalize: &impl Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop>,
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
        normalize: &impl Fn(Type, &mut Option<&mut usize>) -> Result<Option<Type>, UnifyStop>,
        can_normalize_open: &impl Fn(Type, tir::InterfaceId, TypeArgs) -> bool,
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
                let pick_right = (!l_known.of_local && r_known.of_local)
                    || (l_known.of_local == r_known.of_local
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
                if !self.sets.root(self.find(outer.var.0)).of_local
                    && self.sets.root(self.find(local.var.0)).of_local =>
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
                of_local: was.of_local || other.of_local,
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
                if self.obligations[ob_idx].done || self.obligations[ob_idx].at != node {
                    continue;
                }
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
        if known.of_local {
            let owner = self.slots[root as usize].owner;
            self.mark_local_in(ty, owner, owner.map(|_| at));
        }
        if ty.holds_infer()
            && let Some(origin) = self.slots[root as usize].literal_origin
        {
            let local = known.of_local || !self.holds_non_local(ty);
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
        let use_at = (known.of_local && at != Span::new(0, 0)).then_some(at);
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
    fn occurs(&self, root: u32, ty: Type) -> bool {
        match self.resolve(ty).infer_range() {
            Some((lo, hi)) if (lo..=hi).contains(&root) => self.open_roots(ty).contains(&root),
            _ => false,
        }
    }

    fn bind_raw(&mut self, root: u32, ty: Type) {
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

    /// The first origin in the source of the variables in the set of `root`.
    fn first_origin(&self, root: u32) -> Span {
        let mut at = root;
        let mut first = self.slots[root as usize].origin;
        loop {
            let slot = &self.slots[at as usize];
            if slot.origin.start() < first.start() {
                first = slot.origin;
            }
            at = slot.next;
            if at == root {
                return first;
            }
        }
    }

    /// The earliest local holding `root`, if any.
    pub(super) fn root_owner(&mut self, root: u32) -> Option<LocalOwner> {
        self.flush_pending_owners();
        self.slots[self.find(root) as usize].owner
    }

    /// The first settling use span for `ty` when `ty` is an inference variable, if any.
    pub(super) fn first_use_of(&self, ty: Type) -> Option<Span> {
        let TypeKind::Infer(id) = ty.kind() else {
            return None;
        };
        self.root_first_use(self.find(id.0))
    }

    /// The first use that gave `root` its current type or `Int` kind, if any.
    pub(super) fn root_first_use(&self, root: u32) -> Option<Span> {
        let root = self.find(root);
        let known = self.sets.root(root);
        let slot = &self.slots[root as usize];
        if let Some(bound) = known.bound {
            if bound == Type::I64 || bound == Type::F64 {
                slot.int_use.or(slot.bound_use)
            } else {
                slot.bound_use.or(slot.int_use)
            }
        } else if matches!(known.kind, Kind::Int | Kind::Integer | Kind::Float) {
            slot.int_use
        } else {
            None
        }
    }

    /// Earliest integer literal of a closed `Int` local root that no earlier use settled or
    /// narrowed. Used when an operator, comparison, or compound assignment mixes it with `f64`.
    pub(super) fn closed_int_literal(&self, ty: Type) -> Option<LiteralCheck> {
        let TypeKind::Infer(id) = self.shallow(ty).kind() else {
            return None;
        };
        let root = id.0;
        let known = self.sets.root(root);
        if known.kind != Kind::Integer || !known.of_local || self.root_first_use(root).is_some() {
            return None;
        }
        known.earliest_literal
    }

    /// The conflict record index of `root`, if its uses have already disagreed.
    pub(super) fn root_conflict(&self, root: u32) -> Option<u32> {
        self.sets.root(self.find(root)).conflict
    }

    /// Transitions `root` to the conflicted state, unbinding it so later uses stay quiet or append
    /// groups to conflict record `id`.
    pub(super) fn set_conflict(&mut self, root: u32, id: u32) {
        let root = self.find(root);
        let was = self.sets.root(root);
        if let Some(old) = was.bound {
            self.poison(old);
        }
        let stamp = self.sets.set_root(
            root,
            Root {
                kind: Kind::Any,
                bound: None,
                poisoned: true,
                conflict: Some(id),
                ..was
            },
        );
        self.record(Undo::Conflict { root, was, stamp });
    }

    /// First conflicted open root reachable from `ty`, with its conflict record index.
    pub(super) fn first_conflict_in(&self, ty: Type) -> Option<(u32, u32)> {
        for root in self.open_roots(ty) {
            if let Some(id) = self.sets.root(root).conflict {
                return Some((root, id));
            }
        }
        None
    }

    /// Rebuilds `ty` replacing root `replace` with `with` (defaulted) before following `bound`.
    pub(super) fn substitute_root(&self, ty: Type, replace: u32, with: Type) -> Type {
        let replace = self.find(replace);
        let with = self.default_open(with);
        let mut memo = FxHashMap::default();
        self.substitute_root_in(ty, replace, with, &mut memo)
    }

    fn substitute_root_in(
        &self,
        ty: Type,
        replace: u32,
        with: Type,
        memo: &mut FxHashMap<Type, Type>,
    ) -> Type {
        if !ty.holds_infer() {
            return ty;
        }
        #[cfg(test)]
        SUBSTITUTE_ROOT_STEPS.set(SUBSTITUTE_ROOT_STEPS.get() + 1);
        if let Some(&cached) = memo.get(&ty) {
            return cached;
        }
        let out = ensure_stack(|| match ty.kind() {
            TypeKind::Infer(id) => {
                let root = self.find(id.0);
                if root == replace {
                    return with;
                }
                let known = self.sets.root(root);
                if let Some(bound) = known.bound {
                    self.substitute_root_in(bound, replace, with, memo)
                } else if matches!(known.kind, Kind::Int | Kind::Integer) {
                    Type::I64
                } else if known.kind == Kind::Float {
                    Type::F64
                } else {
                    Type::intern(TypeKind::Infer(InferId(root)))
                }
            }
            TypeKind::Array(inner) => {
                Type::array(self.substitute_root_in(inner, replace, with, memo))
            }
            TypeKind::Optional(inner) => {
                Type::optional(self.substitute_root_in(inner, replace, with, memo))
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let Some((head, args)) = nominal(ty) else {
                    unreachable!("nominal should match Struct, Enum, and Any");
                };
                intern_nominal(head, self.substitute_args(args, replace, with, memo))
            }
            TypeKind::Assoc(base, iface, args, k) => Type::intern(TypeKind::Assoc(
                self.substitute_root_in(base, replace, with, memo),
                iface,
                self.substitute_args(args, replace, with, memo),
                k,
            )),
            TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
                self.substitute_args(params, replace, with, memo),
                self.substitute_root_in(ret, replace, with, memo),
                modes,
            )),
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..) => ty,
        });
        memo.insert(ty, out);
        out
    }

    fn substitute_args(
        &self,
        args: TypeArgs,
        replace: u32,
        with: Type,
        memo: &mut FxHashMap<Type, Type>,
    ) -> TypeArgs {
        if !args.holds_infer() {
            return args;
        }
        let list: Vec<Type> = args
            .get()
            .iter()
            .map(|&arg| self.substitute_root_in(arg, replace, with, memo))
            .collect();
        TypeArgs::intern(&list)
    }

    /// Peels one `Optional` layer from `ty`, following bound variables without resolving the
    /// payload.
    pub(super) fn peel_optional_raw(&self, mut ty: Type) -> Option<Type> {
        loop {
            match ty.kind() {
                TypeKind::Optional(inner) => return Some(inner),
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    ty = self.sets.root(root).bound?;
                }
                _ => return None,
            }
        }
    }

    /// Peels one `Array` layer from `ty`, following bound variables without resolving the element.
    pub(super) fn peel_array_raw(&self, mut ty: Type) -> Option<Type> {
        loop {
            match ty.kind() {
                TypeKind::Array(inner) => return Some(inner),
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    ty = self.sets.root(root).bound?;
                }
                _ => return None,
            }
        }
    }

    /// Peels one `Enum` layer from `ty`, following bound variables without resolving its arguments.
    pub(super) fn peel_enum_raw(&self, mut ty: Type) -> Option<(tir::EnumId, TypeArgs)> {
        loop {
            match ty.kind() {
                TypeKind::Enum(id, args) => return Some((id, args)),
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    ty = self.sets.root(root).bound?;
                }
                _ => return None,
            }
        }
    }

    /// Collects `(first_use, whole_local_type)` for each local root in `ty` settled by an earlier
    /// use, following bound links. Used by join conflict reports.
    pub(super) fn local_settled_uses(&self, ty: Type) -> Vec<(Span, Type)> {
        if !ty.holds_infer() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen_types = FxHashSet::default();
        let mut seen_roots = FxHashSet::default();
        let mut stack = vec![ty];
        while let Some(cur) = stack.pop() {
            if !cur.holds_infer() || !seen_types.insert(cur) {
                continue;
            }
            match cur.kind() {
                TypeKind::Infer(id) => {
                    let root = self.find(id.0);
                    if seen_roots.insert(root) {
                        let known = self.sets.root(root);
                        if known.of_local
                            && let Some(owner) = self.slots[root as usize].owner
                            && let Some(first_use) = self.root_first_use(root)
                        {
                            out.push((first_use, self.default_open(owner.ty)));
                        }
                        if let Some(bound) = known.bound {
                            stack.push(bound);
                        }
                    }
                }
                TypeKind::Array(inner) | TypeKind::Optional(inner) => stack.push(inner),
                TypeKind::Struct(_, args) | TypeKind::Enum(_, args) | TypeKind::Any(_, args) => {
                    stack.extend(args.get());
                }
                TypeKind::Function(params, ret, _) => {
                    stack.extend(params.get());
                    stack.push(ret);
                }
                TypeKind::Assoc(base, _, args, _) => {
                    stack.push(base);
                    stack.extend(args.get());
                }
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => {}
            }
        }
        out
    }

    /// Finds the local inference root in `raw_a` or `raw_b` whose use-settled or conflicted type
    /// disagrees with the other side, returning `(root, opposing_type)`. Prefers `raw_a`.
    pub(super) fn find_mismatch_var(&self, raw_a: Type, raw_b: Type) -> Option<(u32, Type)> {
        let mut seen = FxHashSet::default();
        self.find_mismatch_var_in(raw_a, raw_b, &mut seen)
    }

    fn find_mismatch_var_in(
        &self,
        raw_a: Type,
        raw_b: Type,
        seen: &mut FxHashSet<(Type, Type)>,
    ) -> Option<(u32, Type)> {
        if !raw_a.holds_infer() && !raw_b.holds_infer() {
            return None;
        }
        #[cfg(test)]
        FIND_MISMATCH_STEPS.set(FIND_MISMATCH_STEPS.get() + 1);
        if !seen.insert((raw_a, raw_b)) {
            return None;
        }
        ensure_stack(|| {
            if let TypeKind::Infer(id) = raw_a.kind()
                && let Some(found) = self.mismatch_on_var(id.0, raw_b, seen)
            {
                return Some(found);
            }
            if let TypeKind::Infer(id) = raw_b.kind()
                && let Some(found) = self.mismatch_on_var(id.0, raw_a, seen)
            {
                return Some(found);
            }
            match raw_a.kind() {
                TypeKind::Array(a) => match raw_b.kind() {
                    TypeKind::Array(b) => self.find_mismatch_var_in(a, b, seen),
                    _ => None,
                },
                TypeKind::Optional(a) => match raw_b.kind() {
                    TypeKind::Optional(b) => self.find_mismatch_var_in(a, b, seen),
                    _ => None,
                },
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    if let (Some((x, xs)), Some((y, ys))) = (nominal(raw_a), nominal(raw_b))
                        && x == y
                    {
                        self.find_mismatch_args(xs, ys, seen)
                    } else {
                        None
                    }
                }
                TypeKind::Assoc(base_a, iface_a, args_a, k_a) => match raw_b.kind() {
                    TypeKind::Assoc(base_b, iface_b, args_b, k_b)
                        if iface_a == iface_b && k_a == k_b =>
                    {
                        self.find_mismatch_var_in(base_a, base_b, seen)
                            .or_else(|| self.find_mismatch_args(args_a, args_b, seen))
                    }
                    _ => None,
                },
                TypeKind::Function(pa, ra, ma) => match raw_b.kind() {
                    TypeKind::Function(pb, rb, mb)
                        if ma == mb && pa.get().len() == pb.get().len() =>
                    {
                        self.find_mismatch_args(pa, pb, seen)
                            .or_else(|| self.find_mismatch_var_in(ra, rb, seen))
                    }
                    TypeKind::Function(..)
                    | TypeKind::Int(_)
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
                    | TypeKind::Struct(..)
                    | TypeKind::Enum(..)
                    | TypeKind::Any(..)
                    | TypeKind::Assoc(..) => None,
                },
                TypeKind::Infer(_)
                | TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..) => None,
            }
        })
    }

    fn mismatch_on_var(
        &self,
        var: u32,
        other: Type,
        seen: &mut FxHashSet<(Type, Type)>,
    ) -> Option<(u32, Type)> {
        let root = self.find(var);
        let known = self.sets.root(root);
        let other_shown = self.default_open(other);
        if known.conflict.is_some() {
            return Some((root, other_shown));
        }
        if let Some(bound) = known.bound {
            if let Some(inner) = self.find_mismatch_var_in(bound, other, seen) {
                return Some(inner);
            }
            if known.of_local
                && self.slots[root as usize].owner.is_some()
                && self.root_first_use(root).is_some()
                && self.default_open(bound) != other_shown
            {
                return Some((root, other_shown));
            }
            return None;
        }
        if known.of_local
            && self.slots[root as usize].owner.is_some()
            && self.root_first_use(root).is_some()
            && matches!(known.kind, Kind::Int | Kind::Integer | Kind::Float)
            && self.default_open(Type::intern(TypeKind::Infer(InferId(root)))) != other_shown
        {
            return Some((root, other_shown));
        }
        None
    }

    fn find_mismatch_args(
        &self,
        xs: TypeArgs,
        ys: TypeArgs,
        seen: &mut FxHashSet<(Type, Type)>,
    ) -> Option<(u32, Type)> {
        for (&a, &b) in xs.get().iter().zip(ys.get().iter()) {
            if let Some(found) = self.find_mismatch_var_in(a, b, seen) {
                return Some(found);
            }
        }
        None
    }

    /// Finds an open `Any` root whose occurs check fails when pairing `raw_a` with `raw_b`.
    pub(super) fn find_occurs_var(&self, raw_a: Type, raw_b: Type) -> Option<u32> {
        let mut seen = FxHashSet::default();
        self.find_occurs_var_in(raw_a, raw_b, &mut seen)
    }

    fn find_occurs_var_in(
        &self,
        raw_a: Type,
        raw_b: Type,
        seen: &mut FxHashSet<(Type, Type)>,
    ) -> Option<u32> {
        let (a, b) = (self.shallow(raw_a), self.shallow(raw_b));
        if a == b || (!a.holds_infer() && !b.holds_infer()) || !seen.insert((a, b)) {
            return None;
        }
        if let TypeKind::Infer(id) = a.kind() {
            let root = id.0;
            let known = self.sets.root(root);
            return (known.kind == Kind::Any && known.conflict.is_none() && self.occurs(root, b))
                .then_some(root);
        }
        if let TypeKind::Infer(id) = b.kind() {
            let root = id.0;
            let known = self.sets.root(root);
            return (known.kind == Kind::Any && known.conflict.is_none() && self.occurs(root, a))
                .then_some(root);
        }
        ensure_stack(|| match a.kind() {
            TypeKind::Array(a_in) => match b.kind() {
                TypeKind::Array(b_in) => self.find_occurs_var_in(a_in, b_in, seen),
                _ => None,
            },
            TypeKind::Optional(a_in) => match b.kind() {
                TypeKind::Optional(b_in) => self.find_occurs_var_in(a_in, b_in, seen),
                _ => None,
            },
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                if let (Some((x, xs)), Some((y, ys))) = (nominal(a), nominal(b))
                    && x == y
                {
                    self.find_occurs_args(xs, ys, seen)
                } else {
                    None
                }
            }
            TypeKind::Assoc(base_a, iface_a, args_a, k_a) => match b.kind() {
                TypeKind::Assoc(base_b, iface_b, args_b, k_b)
                    if iface_a == iface_b && k_a == k_b =>
                {
                    self.find_occurs_var_in(base_a, base_b, seen)
                        .or_else(|| self.find_occurs_args(args_a, args_b, seen))
                }
                _ => None,
            },
            TypeKind::Function(pa, ra, ma) => match b.kind() {
                TypeKind::Function(pb, rb, mb) if ma == mb && pa.get().len() == pb.get().len() => {
                    self.find_occurs_args(pa, pb, seen)
                        .or_else(|| self.find_occurs_var_in(ra, rb, seen))
                }
                TypeKind::Function(..)
                | TypeKind::Int(_)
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
                | TypeKind::Struct(..)
                | TypeKind::Enum(..)
                | TypeKind::Any(..)
                | TypeKind::Assoc(..) => None,
            },
            TypeKind::Infer(_)
            | TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..) => None,
        })
    }

    fn find_occurs_args(
        &self,
        xs: TypeArgs,
        ys: TypeArgs,
        seen: &mut FxHashSet<(Type, Type)>,
    ) -> Option<u32> {
        for (&a, &b) in xs.get().iter().zip(ys.get().iter()) {
            if let Some(found) = self.find_occurs_var_in(a, b, seen) {
                return Some(found);
            }
        }
        None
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
struct ConflictHint {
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
fn for_each_open_child_budgeted(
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
fn for_each_open_child(ty: Type, visit: impl FnMut(Type)) {
    for_each_open_child_budgeted(ty, &mut None, visit)
        .expect("unbounded open-child walk should not hit a budget");
}

#[derive(Debug)]
enum UnifyStop {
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

/// What a walk over types calls for each type that it visits.
type Each<'a> = &'a mut dyn FnMut(&mut Type);

/// What the write-back of a function or a constant found, and the state that its walk shares. The
/// walk has two passes over the types. `settle` meets each distinct type once and deals with each
/// open variable in it. Then `put` rebuilds each type, with one memo, so a chain of types that
/// name each other costs a step for each link.
#[derive(Default)]
pub(super) struct Written {
    /// The `Any` variables that no type reached, once for each set, by origin in the source.
    pub(super) unsettled: Vec<Unsettled>,
    /// Waiting literal checks discharged when open `Int`/`Integer` roots default to `i64`.
    pub(super) waiting: Vec<Waiting>,
    /// A type still holds an inference variable.
    pub(super) open: bool,
    /// A visited type holds an associated type (`TypeKind::Assoc`).
    pub(super) has_assoc: bool,
    /// The types that `settle` has walked.
    seen: FxHashSet<Type>,
}

impl Written {
    /// Defaults each open `Int` or `Integer` to `i64` and each open `Float` to `f64`. Queues
    /// attached literal checks once. Reports the first origin of each unsettled `Any` set (E0050)
    /// unless a poisoned value or failed use reached it.
    fn settle(&mut self, table: &mut Table, ty: Type) {
        if !ty.holds_infer() {
            return;
        }
        for root in table.open_roots_in(ty, &mut self.seen) {
            let known = table.sets.root(root);
            match known.kind {
                Kind::Int | Kind::Integer | Kind::Float => {
                    let default_ty = if known.kind == Kind::Float {
                        Type::F64
                    } else {
                        Type::I64
                    };
                    table.bind_raw(root, default_ty);
                    if !known.poisoned {
                        let mut node = root;
                        loop {
                            for &entry in &table.slots[node as usize].literals {
                                if let LiteralEntry::Literal(check) = entry {
                                    self.waiting.push(Waiting::Literal {
                                        check,
                                        ty: default_ty,
                                        use_at: None,
                                    });
                                }
                            }
                            node = table.slots[node as usize].next;
                            if node == root {
                                break;
                            }
                        }
                    }
                }
                Kind::Any => {
                    table.sets.set_root(
                        root,
                        Root {
                            reported: true,
                            ..known
                        },
                    );
                    if !known.poisoned && !known.reported {
                        self.unsettled.push(table.unsettled_entry(root, true));
                    }
                }
            }
        }
    }

    /// Puts the type of each variable in `ty` in its place: the pass after `settle`.
    fn put(&mut self, table: &Table, ty: &mut Type) {
        if ty.holds_infer() {
            *ty = table.resolve(*ty);
            self.open |= ty.holds_infer();
        }
        self.has_assoc |= ty.has_assoc();
    }

    /// The two passes over what `walk` visits, each type once for each pass.
    pub(super) fn walk_types(table: &mut Table, walk: &mut dyn FnMut(Each<'_>)) -> Written {
        let mut written = Written::default();
        walk(&mut |ty| written.settle(table, *ty));
        walk(&mut |ty| written.put(table, ty));
        dedup_unsettled(&mut written.unsettled);
        written
    }
}

fn span_u32(offset: usize) -> u32 {
    u32::try_from(offset).expect("a span offset is stored as u32, so it should fit in u32")
}

/// Sorts `items` stably in ascending `key` order in linear time with a 4-pass byte radix sort.
fn radix_sort_u32<T: Copy>(items: &mut Vec<T>, key: impl Fn(T) -> u32, mut on_step: impl FnMut()) {
    if items.len() <= 1 {
        return;
    }
    let mut scratch = vec![items[0]; items.len()];
    for pass in 0..4 {
        let mut counts = [0usize; 256];
        for &item in items.iter() {
            counts[usize::from(key(item).to_le_bytes()[pass])] += 1;
            on_step();
        }
        let mut sum = 0usize;
        for count in &mut counts {
            let c = *count;
            *count = sum;
            sum += c;
        }
        for &item in items.iter() {
            let bucket = usize::from(key(item).to_le_bytes()[pass]);
            scratch[counts[bucket]] = item;
            counts[bucket] += 1;
        }
        std::mem::swap(items, &mut scratch);
    }
}

/// Sorts unsettled entries in source order and keeps one entry per span.
pub(super) fn dedup_unsettled(unsettled: &mut Vec<Unsettled>) {
    let mut tick = || {
        #[cfg(test)]
        DEDUP_UNSETTLED_STEPS.set(DEDUP_UNSETTLED_STEPS.get() + 1);
    };
    radix_sort_u32(unsettled, |u| span_u32(u.origin.end()), &mut tick);
    radix_sort_u32(unsettled, |u| span_u32(u.origin.start()), &mut tick);
    unsettled.dedup_by_key(|u| u.origin);
}

/// Sorts `work` in ascending `origin.span.start()` order in linear time with a 4-pass
/// byte radix sort so `flush_pending_literal_origins` stays O(n).
fn sort_work_by_origin_start(work: &mut Vec<(Type, LiteralOrigin)>) {
    radix_sort_u32(
        work,
        |(_, origin)| span_u32(origin.span.start()),
        || {
            #[cfg(test)]
            LITERAL_ORIGIN_FLUSH_STEPS.set(LITERAL_ORIGIN_FLUSH_STEPS.get() + 1);
        },
    );
}

/// A checked result whose types the write-back puts in place: each open `Int` is `i64`, and each
/// `Any` set that no type reached is E0050.
pub(super) trait WriteBack {
    /// Whether this result owns locals in `BodyState::locals` that write-back must walk.
    fn walks_locals(&self) -> bool {
        false
    }

    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn write_back_all(&mut self, table: &mut Table) -> Written {
        self.write_back_with_locals(table, &mut [])
    }

    fn write_back_with_locals(&mut self, table: &mut Table, locals: &mut [tir::Local]) -> Written {
        let walk_locals = self.walks_locals();
        let written = Written::walk_types(table, &mut |each| {
            if walk_locals {
                for local in locals.iter_mut() {
                    each(&mut local.ty);
                }
            }
            self.each_type_mut(&mut |ty| each(ty));
        });
        self.each_root_mut(&mut |e| float_literals(e, table));
        written
    }

    /// Calls `f` on each expression at the top of the result.
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr));
    /// Calls `f` on every statement nested inside the result.
    fn each_stmt_mut(&mut self, _f: &mut impl FnMut(&mut tir::Stmt)) {}
    /// Calls `f` on each type in the result.
    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type));
    /// Whether the result kept its checked TIR tree (so held arguments can be put back into it).
    fn is_ok(&self) -> bool {
        true
    }
}

/// Each `Int` node typed `f32` or `f64` becomes a `Float`, and each settled open `f32` float
/// literal uses its single-rounded value recorded on `table`.
pub(super) fn float_literals(e: &mut tir::Expr, table: &Table) {
    if let ExprKind::Int(value) = e.kind
        && let Some(float) = e.ty.float_type()
    {
        #[expect(
            clippy::cast_precision_loss,
            reason = "E0104 has checked that the literal is exact when its variable settled"
        )]
        let x = match float {
            FloatType::F32 => f64::from(value as f32),
            FloatType::F64 => value as f64,
        };
        e.kind = ExprKind::Float(x);
    } else if matches!(e.kind, ExprKind::Float(_))
        && e.ty == Type::F32
        && let Some(f32_val) = table.open_f32(e.span)
    {
        e.kind = ExprKind::Float(f64::from(f32_val));
    }
    e.each_child_mut(&mut |child| float_literals(child, table));
    if let ExprKind::Unary {
        op: crate::ast::UnaryOp::Neg,
        operand,
    } = &e.kind
        && let ExprKind::Float(x) = operand.kind
    {
        e.kind = ExprKind::Float(-x);
    }
}

impl WriteBack for tir::Expr {
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        f(self);
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        tir::Expr::each_stmt_mut(self, f);
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        tir::Expr::each_type_mut(self, f);
    }
}

impl WriteBack for tir::Block {
    fn walks_locals(&self) -> bool {
        true
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        self.each_expr_mut(f);
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        tir::Block::each_stmt_mut(self, f);
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        tir::Block::each_type_mut(self, f);
    }
}

impl<T: WriteBack> WriteBack for Option<T> {
    fn walks_locals(&self) -> bool {
        self.as_ref().is_some_and(WriteBack::walks_locals)
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        if let Some(inner) = self {
            inner.each_root_mut(f);
        }
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        if let Some(inner) = self {
            inner.each_stmt_mut(f);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        if let Some(inner) = self {
            inner.each_type_mut(f);
        }
    }

    fn is_ok(&self) -> bool {
        self.is_some()
    }
}

/// A failed value holds the types it kept, which can hold a variable too.
impl WriteBack for Result<tir::Expr, Poisoned> {
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        if let Ok(expr) = self {
            f(expr);
        }
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        if let Ok(expr) = self {
            expr.each_stmt_mut(f);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        match self {
            Ok(expr) => expr.each_type_mut(f),
            Err(poisoned) => {
                if let Some(ty) = &mut poisoned.ty {
                    f(ty);
                }
                if let Some(misfit) = &mut poisoned.found {
                    f(&mut misfit.ty);
                }
            }
        }
    }

    fn is_ok(&self) -> bool {
        Result::is_ok(self)
    }
}

impl Checker<'_> {
    /// Normalizes concrete associated types in `place` whose paired positions across `expr`'s
    /// value leaves hold no open associated type.
    pub(super) fn normalize_place_for_expr(
        &self,
        place: Type,
        expr: &mut tir::Expr,
        is_nested: bool,
    ) -> Type {
        if !place.has_assoc() {
            return place;
        }
        if !is_nested {
            return self.normalize_place_against(place, expr.ty);
        }
        let mut leaves = Vec::new();
        let mut seen = FxHashSet::default();
        self.collect_nested_leaf_types(expr, &mut leaves, &mut seen);
        if leaves.is_empty() {
            return place;
        }
        self.normalize_place_against_all(place, &leaves)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive ExprKind match without a wildcard arm"
    )]
    fn collect_nested_leaf_types(
        &self,
        expr: &mut tir::Expr,
        out: &mut Vec<Type>,
        seen: &mut FxHashSet<Type>,
    ) {
        ensure_stack(|| match &mut expr.kind {
            ExprKind::If {
                then_block,
                else_block: Some(else_block),
                ..
            }
            | ExprKind::IfSome {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                if let Some(val) = then_block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
                if let Some(val) = else_block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
            }
            ExprKind::Match { arms, .. } if !arms.iter().any(|arm| arm.made) => {
                for arm in arms {
                    if let Some(val) = arm.body.value.as_deref_mut() {
                        self.collect_nested_leaf_types(val, out, seen);
                    }
                }
            }
            ExprKind::Block(block) => {
                if let Some(val) = block.value.as_deref_mut() {
                    self.collect_nested_leaf_types(val, out, seen);
                }
            }
            ExprKind::Loop { body, crossed, .. } => {
                super::join::loop_break_values(body, *crossed, &mut |val| {
                    self.collect_nested_leaf_types(val, out, seen);
                });
            }
            ExprKind::Dbg { operand, .. } => self.collect_nested_leaf_types(operand, out, seen),
            ExprKind::Wrap(inner) => {
                let mut inner_leaves = Vec::new();
                let mut inner_seen = FxHashSet::default();
                self.collect_nested_leaf_types(inner, &mut inner_leaves, &mut inner_seen);
                for ty in inner_leaves {
                    let wrapped = Type::optional(ty);
                    if seen.insert(wrapped) {
                        out.push(wrapped);
                    }
                }
            }
            ExprKind::ArrayLit(elems) => {
                if elems.is_empty() {
                    let resolved = self.table.resolve(expr.ty);
                    if seen.insert(resolved) {
                        out.push(resolved);
                    }
                    return;
                }
                let mut elem_leaves = Vec::new();
                let mut elem_seen = FxHashSet::default();
                for el in elems {
                    self.collect_nested_leaf_types(el, &mut elem_leaves, &mut elem_seen);
                }
                for ty in elem_leaves {
                    let arr = Type::array(ty);
                    if seen.insert(arr) {
                        out.push(arr);
                    }
                }
            }
            ExprKind::ArrayFill { value, .. } => {
                let mut elem_leaves = Vec::new();
                let mut elem_seen = FxHashSet::default();
                self.collect_nested_leaf_types(value, &mut elem_leaves, &mut elem_seen);
                for ty in elem_leaves {
                    let arr = Type::array(ty);
                    if seen.insert(arr) {
                        out.push(arr);
                    }
                }
            }
            ExprKind::If {
                else_block: None, ..
            }
            | ExprKind::IfSome {
                else_block: None, ..
            }
            | ExprKind::Match { .. }
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Call { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::InterfaceCall { .. }
            | ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::StructField { .. }
            | ExprKind::ToAny(_)
            | ExprKind::DynCall { .. }
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Panic(_)
            | ExprKind::ReadLine
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::Words(_)
            | ExprKind::FromChars(_)
            | ExprKind::Math { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Pop { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Concat { .. }
            | ExprKind::Compare { .. }
            | ExprKind::Equal { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. }
            | ExprKind::Assert { .. } => {
                let resolved = self.table.resolve(expr.ty);
                if seen.insert(resolved) {
                    out.push(resolved);
                }
            }
        });
    }

    fn normalize_place_against_all(&self, place: Type, tys: &[Type]) -> Type {
        if !place.has_assoc() || tys.is_empty() {
            return place;
        }
        if let &[single] = tys {
            return self.normalize_place_against(place, single);
        }
        self.normalize_place_against_all_memo(place, tys, &mut FxHashMap::default())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive TypeKind match without a wildcard arm"
    )]
    fn normalize_place_against_all_memo(
        &self,
        place: Type,
        tys: &[Type],
        memo: &mut FxHashMap<(Type, Box<[Type]>), Type>,
    ) -> Type {
        #[cfg(test)]
        NORMALIZE_PLACE_ALL_STEPS.set(NORMALIZE_PLACE_ALL_STEPS.get() + 1);
        if !place.has_assoc() || tys.is_empty() {
            return place;
        }
        let mut resolved = Vec::with_capacity(tys.len());
        let mut seen = FxHashSet::default();
        let mut any_open_assoc = false;
        for &ty in tys {
            let r = self.table.resolve(ty);
            if r.has_assoc() && r.holds_infer() {
                any_open_assoc = true;
            }
            if seen.insert(r) {
                resolved.push(r);
            }
        }
        if !any_open_assoc {
            return self.normalize_open(place).unwrap_or(place);
        }
        let key = (place, resolved.into_boxed_slice());
        if let Some(&cached) = memo.get(&key) {
            return cached;
        }
        let out = ensure_stack(|| match place.kind() {
            TypeKind::Assoc(..) => {
                if key
                    .1
                    .iter()
                    .all(|&ty| super::assoc::open_assoc_to_watch(&self.table, ty).is_none())
                {
                    self.normalize_open(place).unwrap_or(place)
                } else {
                    place
                }
            }
            TypeKind::Optional(p) => {
                let inner_tys: Vec<Type> = key
                    .1
                    .iter()
                    .map(|&ty| {
                        if let TypeKind::Optional(inner) = ty.kind() {
                            inner
                        } else {
                            ty
                        }
                    })
                    .collect();
                Type::optional(self.normalize_place_against_all_memo(p, &inner_tys, memo))
            }
            TypeKind::Array(p) => {
                let mut elem_tys = Vec::new();
                for &ty in &key.1 {
                    if let TypeKind::Array(t) = ty.kind() {
                        elem_tys.push(t);
                    } else if super::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if elem_tys.is_empty() {
                    place
                } else {
                    Type::array(self.normalize_place_against_all_memo(p, &elem_tys, memo))
                }
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (p_head, p_args) = nominal_of(place);
                let arity = p_args.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut matched = false;
                for &ty in &key.1 {
                    if let Some((t_head, t_args)) = nominal(ty)
                        && t_head == p_head
                        && t_args.get().len() == arity
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_args.get()) {
                            slot.push(arg);
                        }
                    } else if super::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_args
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.normalize_place_against_all_memo(p, arg_tys, memo))
                    .collect();
                intern_nominal(p_head, TypeArgs::intern(&mapped))
            }
            TypeKind::Function(p_params, p_ret, p_modes) => {
                let arity = p_params.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut ret_tys = Vec::new();
                let mut matched = false;
                for &ty in &key.1 {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && t_modes == p_modes
                        && t_params.get().len() == arity
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_params.get()) {
                            slot.push(arg);
                        }
                        ret_tys.push(t_ret);
                    } else if super::assoc::open_assoc_to_watch(&self.table, ty).is_some() {
                        return place;
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_params
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.normalize_place_against_all_memo(p, arg_tys, memo))
                    .collect();
                let ret = self.normalize_place_against_all_memo(p_ret, &ret_tys, memo);
                Type::intern(TypeKind::Function(TypeArgs::intern(&mapped), ret, p_modes))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_) => place,
        });
        memo.insert(key, out);
        out
    }

    /// Returns the resolved leaf types of an early join argument when at least one leaf holds an
    /// open associated type that must defer through `tied`.
    pub(super) fn open_assoc_leaves(
        &self,
        value: &mut Checked,
        is_nested: bool,
    ) -> Option<Vec<Type>> {
        match value {
            Ok(expr) if is_nested => {
                let mut leaves = Vec::new();
                let mut seen = FxHashSet::default();
                self.collect_nested_leaf_types(expr, &mut leaves, &mut seen);
                leaves
                    .iter()
                    .any(|&ty| super::assoc::open_assoc_to_watch(&self.table, ty).is_some())
                    .then_some(leaves)
            }
            Ok(expr) => {
                let resolved = self.table.resolve(expr.ty);
                if !resolved.has_assoc() {
                    return None;
                }
                super::assoc::open_assoc_to_watch(&self.table, resolved)
                    .is_some()
                    .then(|| vec![resolved])
            }
            Err(poisoned) => {
                let ty = self.table.resolve(poisoned.ty?);
                super::assoc::open_assoc_to_watch(&self.table, ty)
                    .is_some()
                    .then(|| vec![ty])
            }
        }
    }

    /// Replaces concrete subterms of `place` that align with an open associated type in `tys`
    /// with `Type::assoc_wild()`. Early joins then defer that slot through `tied` without erasing
    /// type parameters or inference variables.
    pub(super) fn mask_place_for_open_assoc(&self, place: Type, tys: &[Type]) -> Type {
        self.mask_place_for_open_assoc_memo(place, tys, &mut FxHashMap::default())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive TypeKind match keeps memoized masking together"
    )]
    fn mask_place_for_open_assoc_memo(
        &self,
        place: Type,
        tys: &[Type],
        memo: &mut FxHashMap<(Type, Box<[Type]>), Type>,
    ) -> Type {
        #[cfg(test)]
        MASK_PLACE_ASSOC_STEPS.set(MASK_PLACE_ASSOC_STEPS.get() + 1);
        let mut resolved = Vec::with_capacity(tys.len());
        let mut seen = FxHashSet::default();
        let mut any_open_assoc = false;
        let mut direct_open_assoc = false;
        for &ty in tys {
            let r = self.table.resolve(ty);
            if seen.insert(r) {
                if r.has_assoc() && r.holds_infer() {
                    any_open_assoc = true;
                    if matches!(r.kind(), TypeKind::Assoc(..))
                        && super::assoc::open_assoc_to_watch(&self.table, r).is_some()
                    {
                        direct_open_assoc = true;
                    }
                }
                resolved.push(r);
            }
        }
        if !any_open_assoc {
            return place;
        }
        if direct_open_assoc && !place.has_param() && !place.holds_infer() && !place.has_assoc() {
            return Type::assoc_wild();
        }
        let key = (place, resolved.into_boxed_slice());
        if let Some(&cached) = memo.get(&key) {
            return cached;
        }
        let out = ensure_stack(|| match place.kind() {
            TypeKind::Optional(p) => {
                let inner_tys: Vec<Type> = key
                    .1
                    .iter()
                    .map(|&ty| {
                        if let TypeKind::Optional(inner) = ty.kind() {
                            inner
                        } else {
                            ty
                        }
                    })
                    .collect();
                Type::optional(self.mask_place_for_open_assoc_memo(p, &inner_tys, memo))
            }
            TypeKind::Array(p) => {
                let mut elem_tys = Vec::new();
                for &ty in &key.1 {
                    if let TypeKind::Array(t) = ty.kind() {
                        elem_tys.push(t);
                    }
                }
                if elem_tys.is_empty() {
                    place
                } else {
                    Type::array(self.mask_place_for_open_assoc_memo(p, &elem_tys, memo))
                }
            }
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                let (p_head, p_args) = nominal_of(place);
                let arity = p_args.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut matched = false;
                for &ty in &key.1 {
                    if let Some((t_head, t_args)) = nominal(ty)
                        && t_head == p_head
                        && t_args.get().len() == arity
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_args.get()) {
                            slot.push(arg);
                        }
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_args
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.mask_place_for_open_assoc_memo(p, arg_tys, memo))
                    .collect();
                intern_nominal(p_head, TypeArgs::intern(&mapped))
            }
            TypeKind::Function(p_params, p_ret, p_modes) => {
                let arity = p_params.get().len();
                let mut per_arg: Vec<Vec<Type>> = vec![Vec::new(); arity];
                let mut ret_tys = Vec::new();
                let mut matched = false;
                for &ty in &key.1 {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && t_modes == p_modes
                        && t_params.get().len() == arity
                    {
                        matched = true;
                        for (slot, &arg) in per_arg.iter_mut().zip(t_params.get()) {
                            slot.push(arg);
                        }
                        ret_tys.push(t_ret);
                    }
                }
                if !matched {
                    return place;
                }
                let mapped: Vec<Type> = p_params
                    .get()
                    .iter()
                    .zip(&per_arg)
                    .map(|(&p, arg_tys)| self.mask_place_for_open_assoc_memo(p, arg_tys, memo))
                    .collect();
                let ret = self.mask_place_for_open_assoc_memo(p_ret, &ret_tys, memo);
                Type::intern(TypeKind::Function(TypeArgs::intern(&mapped), ret, p_modes))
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
            | TypeKind::Assoc(..) => place,
        });
        memo.insert(key, out);
        out
    }

    /// Normalizes concrete associated types in `place` whose paired positions in `ty` hold no
    /// open associated type, leaving positions paired with open associated types un-normalized.
    pub(super) fn normalize_place_against(&self, place: Type, ty: Type) -> Type {
        if !place.has_assoc() {
            return place;
        }
        let ty = self.table.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return self.normalize_open(place).unwrap_or(place);
        }
        self.normalize_place_pair(place, ty, &mut FxHashMap::default())
    }

    fn normalize_place_pair(
        &self,
        place: Type,
        ty: Type,
        memo: &mut FxHashMap<(Type, Type), Type>,
    ) -> Type {
        if !place.has_assoc() {
            return place;
        }
        let ty = self.table.resolve(ty);
        if !ty.has_assoc() || !ty.holds_infer() {
            return self.normalize_open(place).unwrap_or(place);
        }
        if let Some(&done) = memo.get(&(place, ty)) {
            return done;
        }
        let out = ensure_stack(|| {
            let pair_args =
                |p_args: TypeArgs, t_args: TypeArgs, memo: &mut FxHashMap<(Type, Type), Type>| {
                    let mapped: Vec<Type> = p_args
                        .get()
                        .iter()
                        .zip(t_args.get())
                        .map(|(&p, &t)| self.normalize_place_pair(p, t, memo))
                        .collect();
                    TypeArgs::intern(&mapped)
                };
            match place.kind() {
                TypeKind::Assoc(..) => {
                    if super::assoc::open_assoc_to_watch(&self.table, ty).is_none() {
                        self.normalize_open(place).unwrap_or(place)
                    } else {
                        place
                    }
                }
                TypeKind::Optional(p) => {
                    let t = if let TypeKind::Optional(inner) = ty.kind() {
                        inner
                    } else {
                        ty
                    };
                    Type::optional(self.normalize_place_pair(p, t, memo))
                }
                TypeKind::Array(p) => {
                    if let TypeKind::Array(t) = ty.kind() {
                        Type::array(self.normalize_place_pair(p, t, memo))
                    } else {
                        place
                    }
                }
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (p_head, p_args) = nominal_of(place);
                    if let Some((t_head, t_args)) = nominal(ty)
                        && p_head == t_head
                        && p_args.get().len() == t_args.get().len()
                    {
                        intern_nominal(p_head, pair_args(p_args, t_args, memo))
                    } else {
                        place
                    }
                }
                TypeKind::Function(p_params, p_ret, p_modes) => {
                    if let TypeKind::Function(t_params, t_ret, t_modes) = ty.kind()
                        && p_modes == t_modes
                        && p_params.get().len() == t_params.get().len()
                    {
                        Type::intern(TypeKind::Function(
                            pair_args(p_params, t_params, memo),
                            self.normalize_place_pair(p_ret, t_ret, memo),
                            p_modes,
                        ))
                    } else {
                        place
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
                | TypeKind::Infer(_) => place,
            }
        });
        memo.insert((place, ty), out);
        out
    }

    /// Reports the check that was waiting, which `ty` has answered. It is a literal that does not
    /// fit (E0040, E0042 or E0104, as `integer` reports it for a literal whose type is known). Or
    /// it is a bound of a call's decided type parameter that `ty` does not meet.
    pub(super) fn report_waiting(&mut self, waiting: Waiting) {
        let (check, ty, use_at) = match waiting {
            Waiting::Literal { check, ty, use_at } => (check, ty, use_at),
            Waiting::Negation { at, ty, use_at } => {
                if let Some(int) = ty.int_type()
                    && !int.is_signed()
                {
                    self.error(DiagnosticKind::NegatedU8 {
                        ty: int.name(),
                        max: int.max(),
                        at,
                        help: NegatedHelp::None,
                        use_at,
                    });
                }
                return;
            }
            Waiting::FloatLiteral {
                span,
                f32_bits,
                ty,
                use_at,
            } => {
                if ty == Type::F32 && !f32::from_bits(f32_bits).is_finite() {
                    self.error(DiagnosticKind::FloatOutOfRange {
                        ty: "f32",
                        at: span,
                        use_at,
                    });
                }
                return;
            }
            Waiting::Obligation { id, .. } => {
                self.report_obligation(id);
                return;
            }
        };
        let LiteralCheck {
            span,
            literal,
            value,
            negative,
        } = check;
        if let Some(int) = ty.int_type() {
            if negative.is_some() && !int.is_signed() {
                self.error(DiagnosticKind::NegatedU8 {
                    ty: int.name(),
                    max: int.max(),
                    at: span,
                    help: NegatedHelp::Range,
                    use_at,
                });
            } else if !int.contains(value) {
                let extra_help = Self::integer_fit_help(
                    self.source.text(literal),
                    int,
                    value,
                    negative.is_some(),
                    false,
                );
                self.error(DiagnosticKind::IntegerDoesNotFit {
                    text: self.literal_text(literal, negative),
                    ty: int.name(),
                    min: int.min(),
                    max: int.max(),
                    signed: int.is_signed(),
                    at: span,
                    use_at,
                    extra_help,
                });
            }
        } else if let Some(float) = ty.float_type()
            && !float.holds_value_exactly(value)
        {
            let mag = value.unsigned_abs();
            #[expect(
                clippy::cast_precision_loss,
                reason = "the nearest float value is what the diagnostic prints"
            )]
            let nearest = match float {
                FloatType::F32 => format!("{:?}", mag as f32),
                FloatType::F64 => format!("{:?}", mag as f64),
            };
            // E0104 and its fix stand at the digits token without `-`, so `nearest` has no sign.
            self.error(DiagnosticKind::NotExactlyF64 {
                text: self.source.text(literal).to_string(),
                nearest,
                ty: float.name(),
                at: literal,
            });
        }
    }

    /// Checks the deferred obligation `id` once its watched type has settled.
    fn report_obligation(&mut self, id: ObligationId) {
        let Some(entry) = self.table_state.obligations.get(id.0) else {
            return;
        };
        let obligation = match entry {
            super::generic::DeferredCheck::Bound(obligation) => obligation,
            super::generic::DeferredCheck::Copy(copy) => {
                if copy.call.is_some_and(|call| self.table.settled(call)) {
                    return;
                }
                let (at, on, kind) = (copy.at, copy.on, copy.kind.clone());
                let ty = self.resolved(on);
                if !ty.holds_infer() && self.is_move_only(ty) {
                    self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                        ty: self.type_name(ty),
                        at,
                        reason: kind.into_reason(),
                    });
                }
                return;
            }
            super::generic::DeferredCheck::Display(display) => {
                let (at, on) = (display.at, display.on);
                let ty = self.resolved(on);
                if !ty.holds_infer() {
                    self.check_display(ty, at);
                }
                return;
            }
            super::generic::DeferredCheck::MutArg(_) => {
                self.report_mut_arg(id);
                return;
            }
            super::generic::DeferredCheck::TiedArg(_) => {
                self.report_tied_arg(id);
                return;
            }
            super::generic::DeferredCheck::BinaryOp(_) => {
                self.report_binary_op(id);
                return;
            }
            super::generic::DeferredCheck::Compare(_) => {
                self.report_compare(id);
                return;
            }
            super::generic::DeferredCheck::Equal(_) => {
                self.report_equal(id);
                return;
            }
        };
        if obligation.call.is_some_and(|call| self.table.settled(call)) {
            return;
        }
        #[cfg(test)]
        super::interface::BOUND_OBLIGATION_STEPS
            .set(super::interface::BOUND_OBLIGATION_STEPS.get() + 1);
        let (at, bound, on, need_method, implied) = (
            obligation.at,
            obligation.bound,
            obligation.on,
            obligation.need_method,
            obligation.implied,
        );
        if let Some((next_idx, open)) =
            self.first_open_applied_arg(bound, obligation.arg_cursor.get())
        {
            obligation.arg_cursor.set(next_idx);
            let snapshot = self.table.snapshot();
            self.table.obligation(open, id);
            self.keep_snapshot(snapshot);
            return;
        }
        let ty = self.resolved(on);
        let need = need_method.map(|method| self.block_need(method.as_str(), ty));
        // A bound that fails is reported here; the call keeps its type.
        let _ = self.check_applied_bound(at, ty, bound, need, implied);
    }

    /// Checks each obligation that still waits when the function ends, with each open `Int` as
    /// `i64`, as `write_back` gives it. An obligation whose parameter is still open is checked
    /// at its call (see `broken_member`), and an open `Any` reports E0050.
    pub(super) fn report_left_waiting(&mut self) {
        for id in self.table.left_waiting() {
            let Some(entry) = self.table_state.obligations.get(id.0) else {
                continue;
            };
            let obligation = match entry {
                super::generic::DeferredCheck::Bound(obligation) => obligation,
                super::generic::DeferredCheck::Copy(copy) => {
                    let stale = copy.call.is_some_and(|call| self.table.settled(call));
                    let ty = self.table.default_open(copy.on);
                    if !stale
                        && !ty.holds_infer()
                        && !self.table.reported_open(copy.on)
                        && self.is_move_only(ty)
                    {
                        let (at, kind) = (copy.at, copy.kind.clone());
                        self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                            ty: self.type_name(ty),
                            at,
                            reason: kind.into_reason(),
                        });
                    }
                    continue;
                }
                super::generic::DeferredCheck::Display(display) => {
                    let ty = self.table.default_open(display.on);
                    if !ty.holds_infer() && !self.table.reported_open(display.on) {
                        let at = display.at;
                        self.check_display(ty, at);
                    }
                    continue;
                }
                super::generic::DeferredCheck::MutArg(_)
                | super::generic::DeferredCheck::TiedArg(_)
                | super::generic::DeferredCheck::BinaryOp(_)
                | super::generic::DeferredCheck::Compare(_)
                | super::generic::DeferredCheck::Equal(_) => {
                    if let Some((_, tys)) = entry.deferred_types() {
                        let tys: Vec<Type> = tys.to_vec();
                        for ty in tys {
                            self.table.poison_non_local(ty);
                        }
                    }
                    continue;
                }
            };
            let (at, bound, need_method, implied) = (
                obligation.at,
                obligation.bound,
                obligation.need_method,
                obligation.implied,
            );
            let stale = obligation.call.is_some_and(|call| self.table.settled(call));
            let ty = self.table.default_open(obligation.on);
            if stale || ty.holds_infer() || self.table.reported_open(obligation.on) {
                continue;
            }
            let ty = self.normalize_concrete(ty);
            let Some(resolved_bound) = self.default_applied_bound(bound) else {
                continue;
            };
            let need = need_method.map(|method| self.block_need(method.as_str(), ty));
            let _ = self.check_applied_bound(at, ty, resolved_bound, need, implied);
        }
    }

    /// Drains ready waiting checks iteratively so long deferred chains keep O(1) stack depth.
    pub(super) fn drain_waiting(&mut self, ready: Vec<Waiting>) {
        if ready.is_empty() {
            return;
        }
        if self.table_state.draining_waiting {
            self.table_state.pending_waiting.extend(ready);
            return;
        }
        self.table_state.draining_waiting = true;
        self.table_state.pending_waiting.extend(ready);
        while let Some(waiting) = self.table_state.pending_waiting.pop_front() {
            self.report_waiting(waiting);
        }
        self.table_state.draining_waiting = false;
    }

    /// Commits each open `Kind::Int` or `Kind::Integer` root to `i64`, and each `Kind::Float` to
    /// `f64`.
    pub(super) fn commit_default_ints(&mut self, ty: Type) -> bool {
        let resolved = self.table.resolve(ty);
        let roots = self.table.open_roots(resolved);
        self.commit_default_int_roots(&roots)
    }

    /// Commits each listed open `Kind::Int`, `Kind::Integer`, or `Kind::Float` root to its default
    /// numeric type (`i64` or `f64`).
    pub(super) fn commit_default_int_roots(&mut self, roots: &[u32]) -> bool {
        let mut bound = false;
        for &root in roots {
            if let Some(default_ty) = self.table.default_numeric_ty(root) {
                let var = Type::intern(TypeKind::Infer(InferId(root)));
                if self.unify(var, default_ty) {
                    bound = true;
                }
            }
        }
        bound
    }

    /// Makes `a` and `b` one type, if the table lets it, and reports each check that was waiting
    /// for a type that this gave. With `keep`, the only place that reads the checks that the
    /// table gives back.
    pub(super) fn unify(&mut self, a: Type, b: Type) -> bool {
        self.unify_use(a, b, Span::new(0, 0)).is_ok()
    }

    /// Speculatively tests whether `a` and `b` unify within `budget`, then rolls back. Returns
    /// `None` when `budget` runs out.
    pub(super) fn try_unify_speculative(
        &mut self,
        a: Type,
        b: Type,
        budget: &mut usize,
    ) -> Option<bool> {
        self.table.unify_speculative(
            a,
            b,
            budget,
            |ty, budget| {
                super::assoc::normalize_unify_budgeted(&self.conformances, &self.loops, ty, budget)
                    .map_err(|BudgetExhausted| UnifyStop::Budget)
            },
            |base, iface, args| {
                super::assoc::assoc_may_normalize_open(&self.conformances, base, iface, args)
            },
        )
    }

    /// `unify` for a settling use at `at`: reports waiting checks on success, or returns the
    /// `UseConflict` when a variable disagreed with a type.
    pub(super) fn unify_use(
        &mut self,
        a: Type,
        b: Type,
        at: Span,
    ) -> Result<(), Option<UseConflict>> {
        let ready = self.table.unify_use_with(
            a,
            b,
            at,
            |ty| super::assoc::normalize_unify_with(&self.conformances, &self.loops, ty),
            |base, iface, args| {
                super::assoc::assoc_may_normalize_open(&self.conformances, base, iface, args)
            },
        )?;
        self.drain_waiting(ready);
        Ok(())
    }

    /// `unify` for a settling use at `at`, unless a bound that waited for a type that this gives
    /// fails: then it binds nothing. The value that converts then wraps (unify before wrap, within
    /// the bounds).
    pub(super) fn unify_within_bounds_at(&mut self, a: Type, b: Type, at: Span) -> bool {
        let snapshot = self.table.snapshot();
        if self
            .table
            .unify_use_with(
                a,
                b,
                at,
                |ty| super::assoc::normalize_unify_with(&self.conformances, &self.loops, ty),
                |base, iface, args| {
                    super::assoc::assoc_may_normalize_open(&self.conformances, base, iface, args)
                },
            )
            .is_err()
            || !self.ready_bounds_hold(snapshot)
        {
            self.table.rollback(snapshot);
            return false;
        }
        self.keep_snapshot(snapshot);
        true
    }

    /// Paired snapshot of `self.table` and `self.body.hints.candidate_bounds` for speculative
    /// candidate checks that can reach `open_wrap_if_needed`.
    pub(super) fn candidate_snapshot(&self) -> CandidateMark {
        CandidateMark {
            table: self.table.snapshot(),
            bounds: self.body.hints.candidate_bounds.len(),
        }
    }

    /// Keeps table bindings from `mark` while dropping speculative `candidate_bounds` pushed since.
    pub(super) fn keep_candidate(&mut self, mark: CandidateMark) {
        self.keep_snapshot(mark.table);
        self.body.hints.candidate_bounds.truncate(mark.bounds);
    }

    /// Rolls back both `self.table` and `self.body.hints.candidate_bounds` to `mark`.
    pub(super) fn rollback_candidate(&mut self, mark: CandidateMark) {
        self.table.rollback(mark.table);
        self.body.hints.candidate_bounds.truncate(mark.bounds);
    }

    /// Whether each bound that became ready since `snapshot`, which is open, holds. It reports
    /// nothing: the bound reports when the snapshot is kept.
    pub(super) fn ready_bounds_hold(&mut self, snapshot: Snapshot) -> bool {
        (self.table.ready_since(snapshot).into_iter()).all(|waiting| match waiting {
            Waiting::Obligation { id, .. } => !self.obligation_breaks(id),
            Waiting::Literal { .. } | Waiting::Negation { .. } | Waiting::FloatLiteral { .. } => {
                true
            }
        })
    }

    /// Whether the bound of the obligation `id` is known to fail now, as `report_obligation` would
    /// report it. A bound of a call whose open form settled is stale: it holds.
    fn obligation_breaks(&mut self, id: ObligationId) -> bool {
        let Some(entry) = self.table_state.obligations.get(id.0) else {
            return false;
        };
        let obligation = match entry {
            super::generic::DeferredCheck::Bound(obligation) => obligation,
            super::generic::DeferredCheck::Copy(copy) => {
                if copy.call.is_some_and(|call| self.table.settled(call)) {
                    return false;
                }
                let ty = self.resolved(copy.on);
                return !ty.holds_infer() && self.is_move_only(ty);
            }
            super::generic::DeferredCheck::Display(display) => {
                let ty = self.resolved(display.on);
                return !ty.holds_infer() && !self.conforms(ty, self.lang.display, TypeArgs::NONE);
            }
            super::generic::DeferredCheck::MutArg(_)
            | super::generic::DeferredCheck::TiedArg(_)
            | super::generic::DeferredCheck::BinaryOp(_)
            | super::generic::DeferredCheck::Compare(_)
            | super::generic::DeferredCheck::Equal(_) => return false,
        };
        if obligation.call.is_some_and(|call| self.table.settled(call)) {
            return false;
        }
        let (on, bound, arg_cursor) =
            (obligation.on, obligation.bound, obligation.arg_cursor.get());
        self.bound_breaks_applied(on, bound, arg_cursor)
    }

    /// Ends the snapshot `to`, keeps what happened since, and reports each check that became ready
    /// if no outer snapshot is open.
    pub(super) fn keep_snapshot(&mut self, to: Snapshot) {
        let ready = self.table.keep(to);
        self.drain_waiting(ready);
    }

    /// Reports E0050 at the origin of an `Any` variable that no type reached.
    pub(super) fn report_unsettled(&mut self, unsettled: Unsettled) -> Reported {
        match unsettled.literal {
            Some(literal) => self.report_uninferred(literal, unsettled.origin),
            None => self.error(DiagnosticKind::CannotInferAtUse {
                expr: self.source.quote(unsettled.origin),
                local: None,
                help: None,
                fix: None,
                at: unsettled.origin,
            }),
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::ast;
    use crate::check::expectation::{Expectation, Origin};
    use crate::check::tests::joins::with_checker;
    use crate::diagnostic::{Code, Diagnostic, Fix};
    use crate::parser::parse_ok;

    fn at(n: usize) -> Span {
        Span::new(n, n + 1)
    }

    /// The span of the `n`th `text` in `src`.
    fn nth(src: &str, text: &str, n: usize) -> Span {
        let (start, _) = src
            .match_indices(text)
            .nth(n)
            .expect("the text should be in the source");
        Span::new(start, start + text.len())
    }

    fn literal(span: Span, value: i128) -> LiteralCheck {
        LiteralCheck {
            span,
            literal: span,
            value,
            negative: (value < 0).then_some(span),
        }
    }

    #[test]
    fn int_should_unify_with_each_number_type_only() {
        let mut table = Table::default();
        for ty in [Type::I64, Type::U8, Type::F64] {
            let var = table.fresh(Kind::Int, at(0));
            assert!(table.unify(var, ty).is_some(), "{ty:?}");
            assert_eq!(table.resolve(var), ty);
        }
        let other = table.fresh(Kind::Int, at(1));
        let var = table.fresh(Kind::Int, at(2));
        assert!(table.unify(var, other).is_some(), "an Int and an Int");
        for ty in [
            Type::STRING,
            Type::BOOL,
            Type::optional(Type::I64),
            Type::array(Type::I64),
        ] {
            let var = table.fresh(Kind::Int, at(3));
            assert!(table.unify(var, ty).is_none(), "{ty:?}");
            assert_eq!(
                table.resolve(var),
                var,
                "a refused unify leaves the variable open"
            );
        }
    }

    #[test]
    fn any_should_refuse_a_type_that_holds_it() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        assert!(table.unify(a, Type::array(a)).is_none());
        assert_eq!(table.resolve(a), a);
        // The check reads through a bound variable: `B = [A]` then `A = B` is `A = [A]`.
        let b = table.fresh(Kind::Any, at(1));
        assert!(table.unify(b, Type::array(a)).is_some());
        assert!(table.unify(a, b).is_none());
        assert_eq!(table.resolve(a), a);
        assert!(table.unify(a, Type::array(Type::I64)).is_some());
        assert_eq!(table.resolve(b), Type::array(Type::array(Type::I64)));
    }

    #[test]
    fn rollback_should_remove_each_bind_since_the_snapshot() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        let snapshot = table.snapshot();
        assert!(table.unify(a, Type::I64).is_some());
        assert!(table.unify(b, a).is_some());
        assert_eq!(table.resolve(b), Type::I64);
        table.rollback(snapshot);
        assert_eq!(table.resolve(a), a);
        assert_eq!(table.resolve(b), b);
        // `b` is free again: it can take another type and leave `a` open.
        assert!(table.unify(b, Type::STRING).is_some());
        assert_eq!(table.resolve(a), a);
    }

    #[test]
    fn write_back_should_make_an_open_int_i64() {
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        let mut ty = Type::array(var);
        assert_eq!(write_back(&mut table, &mut ty), []);
        assert_eq!(ty, Type::array(Type::I64));
    }

    #[test]
    fn write_back_should_make_an_int_literal_that_settles_to_f64_a_float() {
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        let mut expr = tir::Expr::new(ExprKind::Int(3), var, at(0));
        assert!(table.unify(var, Type::F64).is_some());
        let written = expr.write_back_all(&mut table);
        assert!(written.unsettled.is_empty() && !written.open);
        assert_eq!(expr.ty, Type::F64);
        assert!(matches!(expr.kind, ExprKind::Float(x) if x.to_bits() == 3.0_f64.to_bits()));
    }

    #[test]
    fn write_back_should_return_one_unsettled_per_open_any() {
        let mut table = Table::default();
        let later = table.fresh(Kind::Any, at(10));
        let earlier = table.fresh(Kind::Any, at(5));
        let apart = table.fresh(Kind::Any, at(20));
        assert!(table.unify(later, earlier).is_some());
        let mut types = [Type::array(later), earlier, Type::optional(apart), later];
        let unsettled: Vec<Vec<Unsettled>> = types
            .iter_mut()
            .map(|ty| write_back(&mut table, ty))
            .collect();
        // The two that unified are one entry, at the first origin in the source, once.
        assert_eq!(
            unsettled,
            [
                vec![Unsettled {
                    origin: at(5),
                    literal: None,
                }],
                vec![],
                vec![Unsettled {
                    origin: at(20),
                    literal: None,
                }],
                vec![]
            ]
        );
        assert!(types.iter().all(|ty| ty.holds_infer()));
    }

    #[test]
    fn unsettled_should_name_each_open_any_set_once() {
        let mut table = Table::default();
        let later = table.fresh(Kind::Any, at(10));
        let earlier = table.fresh(Kind::Any, at(5));
        let other = table.fresh(Kind::Any, at(20));
        let int = table.fresh(Kind::Int, at(1));
        assert!(table.unify(later, earlier).is_some());
        let ty = holding(&[Type::optional(later), other, int]);
        // Each set is named at its first origin, in source order; an `Int` is not named.
        assert_eq!(
            table.unsettled(ty),
            [
                Unsettled {
                    origin: at(5),
                    literal: None,
                },
                Unsettled {
                    origin: at(20),
                    literal: None,
                },
            ]
        );
        // Both sets were poisoned: each is named once, and `write_back` reports none.
        assert_eq!(table.unsettled(earlier), []);
        assert_eq!(table.unsettled(other), []);
        let mut written = ty;
        assert_eq!(write_back(&mut table, &mut written), []);
    }

    #[test]
    fn unify_of_two_closed_types_should_take_no_snapshot() {
        let mut table = Table::default();
        SNAPSHOTS.set(0);
        assert_eq!(table.unify(Type::I64, Type::I64), Some(Vec::new()));
        assert_eq!(table.unify(Type::optional(Type::I64), Type::U8), None);
        assert_eq!(SNAPSHOTS.get(), 0);
    }

    #[test]
    fn poisoned_variable_should_report_nothing() {
        let mut table = Table::default();
        let any = table.fresh(Kind::Any, at(0));
        let int = table.fresh(Kind::Int, at(1));
        table.literal(int, literal(at(1), 300));
        table.poison(Type::array(any));
        table.poison(int);
        let mut ty = any;
        assert_eq!(write_back(&mut table, &mut ty), []);
        // A literal that a failed use reached waits for nothing.
        assert_eq!(table.unify(int, Type::U8), Some(Vec::new()));
    }

    #[test]
    fn waiting_literal_check_should_report_once_after_a_union() {
        let src = "fn main() {\n    let a = 300\n    let b = 300\n}\n";
        let (first, second) = (nth(src, "300", 0), nth(src, "300", 1));
        with_checker(src, |c| {
            let (a, b) = (
                c.table.fresh(Kind::Int, first),
                c.table.fresh(Kind::Int, second),
            );
            c.table.literal(a, literal(first, 300));
            c.table.literal(b, literal(second, 300));
            assert!(c.unify(a, b));
            assert!(c.diagnostics.is_empty(), "no type yet, so no report");
            assert!(c.unify(a, Type::U8));
            let reported: Vec<(Code, Span)> =
                c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
            assert_eq!(
                reported,
                [
                    (Code::IntegerDoesNotFit, first),
                    (Code::IntegerDoesNotFit, second)
                ]
            );
            assert!(c.unify(b, Type::U8));
            assert_eq!(
                c.diagnostics.len(),
                2,
                "a second unify reports nothing more"
            );
        });
    }

    #[test]
    fn negative_literal_should_report_e0042_when_it_settles_to_u8() {
        let src = "fn main() {\n    let a = -9223372036854775808\n}\n";
        let span = nth(src, "-9223372036854775808", 0);
        with_checker(src, |c| {
            let var = c.table.fresh(Kind::Int, span);
            c.table.literal(
                var,
                LiteralCheck {
                    span,
                    literal: span,
                    value: i128::from(i64::MIN),
                    negative: Some(span),
                },
            );
            assert!(c.unify(var, Type::U8));
            let reported: Vec<(Code, Span)> =
                c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
            assert_eq!(reported, [(Code::NegatedU8, span)]);
        });
    }

    #[test]
    fn wide_literal_should_report_e0104_when_it_settles_to_f64() {
        let src = "fn main() {\n    let a = 9007199254740993\n}\n";
        let span = nth(src, "9007199254740993", 0);
        with_checker(src, |c| {
            let var = c.table.fresh(Kind::Int, span);
            c.table.literal(var, literal(span, 9_007_199_254_740_993));
            assert!(c.unify(var, Type::F64));
            let reported: Vec<(Code, Span)> =
                c.diagnostics.iter().map(|d| (d.code(), d.span())).collect();
            assert_eq!(reported, [(Code::NotExactlyF64, span)]);
        });
    }

    /// The diagnostics of the value of the first `let` of `main` in `src`, by code, span and fix:
    /// checked as a join member that `ty` then settles when `member`, else under the type `ty`.
    fn literal_reports(src: &str, ty: Type, member: bool) -> Vec<(Code, Span, Vec<Fix>)> {
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
            panic!("`main` should start with a `let`");
        };
        with_checker(src, |c| {
            if member {
                let Ok(value) = c.expr(init, Expectation::Member) else {
                    panic!("the member should check");
                };
                assert!(c.unify(value.ty, ty));
            } else {
                drop(c.expr(init, Expectation::Required(ty, Origin::None)));
            }
            (c.diagnostics.iter())
                .map(|d| (d.code(), d.span(), d.fixes().to_vec()))
                .collect()
        })
    }

    #[test]
    fn negated_member_literal_should_report_e0104_at_its_operand() {
        // The `-` stands outside the token, and the fix writes the operand only.
        let src = "fn main() {\n    let x: f64 = -9007199254740993\n}\n";
        let member = literal_reports(src, Type::F64, true);
        let [(code, span, _)] = &member[..] else {
            panic!("one diagnostic should be reported, not {}", member.len());
        };
        assert_eq!(
            (*code, *span),
            (Code::NotExactlyF64, nth(src, "9007199254740993", 0))
        );
        assert_eq!(member, literal_reports(src, Type::F64, false));
    }

    #[test]
    fn member_literal_in_parentheses_should_name_its_token() {
        // The parentheses stand outside the token: E0040 covers them, and its text does not.
        let src = "fn main() {\n    let x: u8 = (300)\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
            panic!("`main` should start with a `let`");
        };
        with_checker(src, |c| {
            let Ok(value) = c.expr(init, Expectation::Member) else {
                panic!("the member should check");
            };
            let ready = c
                .table
                .unify(value.ty, Type::U8)
                .expect("the literal should take `u8`");
            let [Waiting::Literal { check, .. }] = ready[..] else {
                panic!("the literal's check should be ready");
            };
            assert_eq!(c.source.text(check.literal), "300");
        });
        let member = literal_reports(src, Type::U8, true);
        assert_eq!(member.len(), 1, "E0040 should be reported once");
        assert_eq!(member, literal_reports(src, Type::U8, false));
    }

    #[test]
    fn obligation_on_a_type_with_no_open_variable_should_be_ready_at_once() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        assert!(table.unify(a, Type::I64).is_some());
        let snapshot = table.snapshot();
        // `[A]` holds no open variable: `A` has its type.
        table.obligation(Type::array(a), ObligationId(1));
        let ready = Waiting::Obligation {
            id: ObligationId(1),
            ty: Type::array(Type::I64),
        };
        assert_eq!(table.keep(snapshot), [ready]);
    }

    #[test]
    fn waiting_check_inside_a_rolled_back_snapshot_should_report_nothing() {
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        table.literal(var, literal(at(0), 300));
        let snapshot = table.snapshot();
        assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
        table.rollback(snapshot);
        let snapshot = table.snapshot();
        assert_eq!(
            table.keep(snapshot),
            Vec::new(),
            "the rollback took the queued check"
        );
        // Kept, the check is returned once, and the variable has its type.
        let snapshot = table.snapshot();
        assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
        let ready = table.keep(snapshot);
        assert_eq!(
            ready,
            [Waiting::Literal {
                check: literal(at(0), 300),
                ty: Type::U8,
                use_at: None,
            }]
        );
        assert_eq!(table.unify(var, Type::U8), Some(Vec::new()));
    }

    #[test]
    fn waiting_negation_inside_a_rolled_back_snapshot_should_not_leak() {
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        table.register_local(var, Symbol::intern("n"), at(0));
        let snapshot = table.snapshot();
        table.negation(var, at(4));
        table.rollback(snapshot);
        let ready = table
            .unify_use(var, Type::U8, at(8))
            .expect("the variable should take `u8`");
        assert!(ready.is_empty(), "rolled-back negation should not fire");
    }

    #[test]
    fn obligation_should_wait_for_the_last_variable() {
        let mut table = Table::default();
        let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
        table.obligation(Type::array(a), ObligationId(7));
        table.obligation(Type::optional(b), ObligationId(8));
        table.obligation(
            Type::intern(TypeKind::Struct(
                tir::StructId(0),
                TypeArgs::intern(&[a, b]),
            )),
            ObligationId(9),
        );
        let ready = table.unify(a, Type::I64).expect("A should unify");
        assert_eq!(
            ready,
            [Waiting::Obligation {
                id: ObligationId(7),
                ty: Type::array(Type::I64)
            }]
        );
        let ready = table.unify(b, Type::STRING).expect("B should unify");
        assert_eq!(ready.len(), 2);
    }

    #[test]
    fn default_open_should_show_an_open_int_as_i64() {
        let mut table = Table::default();
        let int = table.fresh(Kind::Int, at(0));
        let any = table.fresh(Kind::Any, at(1));
        let shown = table.default_open(Type::array(Type::optional(int)));
        assert_eq!(shown, Type::array(Type::optional(Type::I64)));
        assert_eq!(table.default_open(Type::array(any)), Type::array(any));
        // It binds nothing: the literal can still settle to `u8`.
        assert!(table.unify(int, Type::U8).is_some());
    }

    /// The write-back of the one type `ty`: the walk of a function, over that type alone.
    fn write_back(table: &mut Table, ty: &mut Type) -> Vec<Unsettled> {
        let mut written = Written::default();
        written.settle(table, *ty);
        written.put(table, ty);
        written.unsettled
    }

    /// A type of `Struct 0` that holds each of `args`.
    fn holding(args: &[Type]) -> Type {
        Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(args)))
    }

    /// A seeded random run of `fresh`, `unify`, `poison`, `mark_local`, `enter_close`,
    /// `close_held`, `snapshot`, `rollback` and `keep`. After each step, `resolve`, `default_open`,
    /// `key`, `pick_type` and `holds_local` match an empty-memo walk. So no memo entry outlives a
    /// change that it read. A rollback can make an unread old entry valid again.
    #[test]
    fn rebuilt_types_should_match_a_rebuild_with_an_empty_memo() {
        for seed in 1..=100_u64 {
            let mut state = seed;
            let mut next = |below: usize| {
                // xorshift64: the run is the same for each seed.
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                usize::try_from(state % below as u64).expect("the value should fit a usize")
            };
            let mut table = Table::default();
            let (mut vars, mut types, mut open, mut closes) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for step in 0..120 {
                match next(11) {
                    0 | 1 => {
                        let kind = if next(3) == 0 { Kind::Int } else { Kind::Any };
                        vars.push(table.fresh(kind, at(step)));
                    }
                    2..=4 if !vars.is_empty() => {
                        let a = random_type(&mut next, &vars, 3);
                        let b = random_type(&mut next, &vars, 3);
                        types.extend([a, b]);
                        drop(table.unify(a, b));
                    }
                    5 if !vars.is_empty() => table.poison(vars[next(vars.len())]),
                    6 => open.push(table.snapshot()),
                    7 if !vars.is_empty() => {
                        let ty = random_type(&mut next, &vars, 3);
                        types.push(ty);
                        table.mark_local(ty);
                    }
                    8 => closes.push(table.enter_close()),
                    9 => {
                        if let Some(mark) = closes.pop()
                            && mark.0 <= table.touched.len()
                        {
                            table.close_held(mark);
                        }
                    }
                    _ => match open.pop() {
                        Some(snapshot) if next(2) == 0 => {
                            table.rollback(snapshot);
                            closes.retain(|mark| mark.0 <= table.touched.len());
                        }
                        Some(snapshot) => {
                            drop(table.keep(snapshot));
                        }
                        None => {}
                    },
                }
                let read: Vec<Type> = (types.iter().chain(&vars))
                    .filter(|_| next(2) == 0)
                    .copied()
                    .collect();
                for ty in read {
                    for (open, read) in [
                        (Open::Keep, table.resolve(ty)),
                        (Open::Default, table.default_open(ty)),
                        (Open::DefaultNonLocal, table.default_non_local(ty)),
                        (Open::Key, table.key(ty)),
                        (Open::Pick, table.pick_type(ty)),
                    ] {
                        let fresh = table
                            .rebuild_in(ty, open, &mut Memo::default(), &mut None)
                            .expect("unbounded rebuild should not hit a budget")
                            .0;
                        assert_eq!(read, fresh, "seed {seed}, step {step}");
                    }
                    let holds = table.holds_local(ty);
                    let fresh_flags = table.open_flags_in(ty, &mut LocalMemo::default()).0;
                    let fresh_holds = (fresh_flags & OPEN_LOCAL) != 0;
                    let direct_holds = table
                        .open_roots(ty)
                        .iter()
                        .any(|&root| table.sets.root(root).of_local);
                    assert_eq!(holds, fresh_holds, "holds memo seed {seed}, step {step}");
                    assert_eq!(holds, direct_holds, "holds direct seed {seed}, step {step}");
                    let non_local = table.holds_non_local(ty);
                    let direct_non_local = table
                        .open_roots(ty)
                        .iter()
                        .any(|&root| !table.sets.root(root).of_local);
                    assert_eq!(
                        non_local, direct_non_local,
                        "non_local direct seed {seed}, step {step}"
                    );
                }
            }
        }
    }

    /// A rollback puts back the stamp that a variable had when the snapshot was taken, not an
    /// older one. So an entry that a change before the snapshot made stale stays stale.
    #[test]
    fn rollback_should_keep_an_entry_stale_that_a_change_before_it_made_stale() {
        let mut table = Table::default();
        let (a, c) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Int, at(1)));
        let ty = Type::array(a);
        assert_eq!(table.default_open(ty), ty);
        // `a` stays the root, and its set is an `Int` now.
        table.unify(a, c).expect("two variables should unify");
        let snapshot = table.snapshot();
        table.poison(a);
        table.rollback(snapshot);
        assert_eq!(table.default_open(ty), Type::array(Type::I64));
    }

    /// A random type of at most `depth` levels over the variables `vars`.
    fn random_type(next: &mut impl FnMut(usize) -> usize, vars: &[Type], depth: u32) -> Type {
        let pick = if depth == 0 { next(3) } else { next(7) };
        match pick {
            0 => vars[next(vars.len())],
            1 => Type::I64,
            2 => Type::BOOL,
            3 => Type::array(random_type(next, vars, depth - 1)),
            4 => Type::optional(random_type(next, vars, depth - 1)),
            _ => holding(&[
                random_type(next, vars, depth - 1),
                random_type(next, vars, depth - 1),
            ]),
        }
    }

    #[test]
    fn write_back_should_report_each_independent_any_set_of_a_type() {
        let mut table = Table::default();
        let (a, b) = (table.fresh(Kind::Any, at(3)), table.fresh(Kind::Any, at(8)));
        let mut expr = tir::Expr::new(ExprKind::Unit, holding(&[a, b]), at(0));
        let written = expr.write_back_all(&mut table);
        assert_eq!(
            written.unsettled,
            [
                Unsettled {
                    origin: at(3),
                    literal: None,
                },
                Unsettled {
                    origin: at(8),
                    literal: None,
                },
            ]
        );
    }

    /// The obligation visits that settling `n` independent obligations costs.
    fn obligation_visits(n: usize) -> usize {
        let mut table = Table::default();
        let vars: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
        for (i, &var) in vars.iter().enumerate() {
            table.obligation(Type::array(var), ObligationId(i));
        }
        OBLIGATION_VISITS.set(0);
        for &var in &vars {
            let ready = table.unify(var, Type::I64).expect("A should unify");
            assert_eq!(ready.len(), 1, "a bind readies its own obligation only");
        }
        OBLIGATION_VISITS.get()
    }

    #[test]
    fn bind_should_visit_only_its_own_obligations() {
        // Each bind looks at its own obligation: the work stays linear in the obligations.
        assert!(obligation_visits(100) <= 200);
        assert!(obligation_visits(200) <= 400);
    }

    #[test]
    fn bind_should_wake_an_obligation_of_a_variable_that_is_no_root() {
        let mut table = Table::default();
        let [a, c, d] = [0, 1, 2].map(|i| table.fresh(Kind::Any, at(i)));
        table.obligation(Type::array(a), ObligationId(1));
        assert!(table.unify(c, d).is_some());
        // `a` joins the bigger set, so it is no root now.
        assert!(table.unify(a, c).is_some());
        let ready = table.unify(c, Type::I64).expect("C should unify");
        assert_eq!(ready.len(), 1);
    }

    #[test]
    fn rollback_should_put_a_moved_obligation_back() {
        let mut table = Table::default();
        let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
        table.obligation(holding(&[a, b]), ObligationId(1));
        // One of the two binds moves the obligation, whichever variable it waits at.
        for var in [a, b] {
            let snapshot = table.snapshot();
            assert!(table.unify(var, Type::I64).is_some());
            table.rollback(snapshot);
        }
        let mut ready = table.unify(a, Type::I64).expect("A should unify");
        ready.extend(table.unify(b, Type::I64).expect("B should unify"));
        assert_eq!(ready.len(), 1);
    }

    /// The types that writing back `n` nested inferred types rebuilds: `A_0` is `i64` and each
    /// `A_i` is `[A_(i-1)]`, and each of them is the type of a node.
    fn rebuilds(n: usize) -> usize {
        let mut table = Table::default();
        let vars: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
        assert!(table.unify(vars[0], Type::I64).is_some());
        for pair in vars.windows(2) {
            assert!(table.unify(pair[1], Type::array(pair[0])).is_some());
        }
        let nodes = vars
            .iter()
            .map(|&var| tir::Expr::new(ExprKind::Unit, var, at(0)))
            .collect();
        let mut expr = tir::Expr::new(ExprKind::ArrayLit(nodes), Type::UNIT, at(0));
        REBUILDS.set(0);
        WALKED.set(0);
        let written = expr.write_back_all(&mut table);
        assert!(!written.open);
        REBUILDS.get()
    }

    #[test]
    fn settle_should_walk_each_type_once_for_a_function() {
        rebuilds(200);
        assert!(WALKED.get() <= 4 * 200, "{}", WALKED.get());
    }

    #[test]
    fn write_back_should_rebuild_each_type_once_for_a_function() {
        assert!(rebuilds(100) <= 400, "{}", rebuilds(100));
        assert!(rebuilds(200) <= 800, "{}", rebuilds(200));
    }

    #[test]
    fn rollback_should_restore_a_union() {
        let mut table = Table::default();
        let (a, b) = (table.fresh(Kind::Any, at(0)), table.fresh(Kind::Any, at(1)));
        let snapshot = table.snapshot();
        assert!(table.unify(a, b).is_some());
        assert!(table.unify(a, Type::I64).is_some());
        table.rollback(snapshot);
        assert!(table.unify(a, Type::STRING).is_some());
        assert!(table.unify(b, Type::I64).is_some());
        assert_eq!(table.resolve(a), Type::STRING);
        assert_eq!(table.resolve(b), Type::I64);
    }

    #[test]
    fn rollback_should_undo_a_union_under_a_longer_path() {
        // A walk inside the snapshot must not halve a path through the union that is undone.
        let mut table = Table::default();
        let [one, two, three, four, five] = [0, 1, 2, 3, 4].map(|i| table.fresh(Kind::Any, at(i)));
        assert!(table.unify(one, two).is_some());
        assert!(table.unify(three, four).is_some());
        assert!(table.unify(four, five).is_some());
        let snapshot = table.snapshot();
        assert!(table.unify(two, three).is_some());
        assert_eq!(table.resolve(two), table.resolve(five));
        table.rollback(snapshot);
        assert!(table.unify(three, Type::I64).is_some());
        assert!(
            table.resolve(two).holds_infer(),
            "`two` is not in the set of `three` any more"
        );
        assert_eq!(table.resolve(two), table.resolve(one));
        assert_eq!(table.resolve(five), Type::I64);
    }

    #[test]
    fn failed_unify_should_leave_no_partial_bind() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let class = |args: &[Type]| {
            Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(args)))
        };
        // `A` binds to `i64` before the second pair, `i64` and `string`, fails.
        assert!(
            table
                .unify(class(&[Type::I64, a]), class(&[Type::STRING, Type::I64]))
                .is_none()
        );
        assert_eq!(table.resolve(a), a);
    }

    #[test]
    fn rollback_should_undo_a_poison() {
        let mut table = Table::default();
        let int = table.fresh(Kind::Int, at(0));
        table.literal(int, literal(at(0), 300));
        let snapshot = table.snapshot();
        table.poison(int);
        table.rollback(snapshot);
        assert_eq!(table.unify(int, Type::U8).map(|ready| ready.len()), Some(1));
    }

    #[test]
    fn union_should_keep_the_poison_of_either_set() {
        let mut table = Table::default();
        let (a, b) = (table.fresh(Kind::Int, at(0)), table.fresh(Kind::Int, at(1)));
        table.literal(a, literal(at(0), 300));
        table.literal(b, literal(at(1), 300));
        table.poison(a);
        assert!(table.unify(b, a).is_some());
        assert_eq!(table.unify(a, Type::U8), Some(Vec::new()));
    }

    #[test]
    fn rollback_should_make_a_done_obligation_wait_again() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        table.obligation(Type::array(a), ObligationId(1));
        let snapshot = table.snapshot();
        assert_eq!(table.unify(a, Type::I64), Some(Vec::new()));
        table.rollback(snapshot);
        let ready = table.unify(a, Type::I64).expect("A should unify");
        assert_eq!(ready.len(), 1);
    }

    #[test]
    fn rollback_should_remove_a_check_made_in_the_snapshot() {
        let mut table = Table::default();
        let (int, any) = (table.fresh(Kind::Int, at(0)), table.fresh(Kind::Any, at(1)));
        let snapshot = table.snapshot();
        table.literal(int, literal(at(0), 300));
        table.obligation(Type::array(any), ObligationId(1));
        table.rollback(snapshot);
        assert_eq!(table.unify(int, Type::U8), Some(Vec::new()));
        assert_eq!(table.unify(any, Type::I64), Some(Vec::new()));
    }

    #[test]
    fn type_that_holds_a_variable_should_count_as_maybe_counted() {
        // The checker asks before `write_back`: no answer here may panic.
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        assert!(var.is_counted(&[], &[]));
    }

    #[test]
    fn checker_keep_should_report_the_checks_that_the_table_gives_back() {
        let src = "fn main() {\n    let a = 300\n}\n";
        let span = nth(src, "300", 0);
        with_checker(src, |c| {
            let var = c.table.fresh(Kind::Int, span);
            c.table.literal(var, literal(span, 300));
            let snapshot = c.table.snapshot();
            assert!(c.unify(var, Type::U8));
            assert!(c.diagnostics.is_empty(), "the check waits for the snapshot");
            c.keep_snapshot(snapshot);
            let reported: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(reported, [Code::IntegerDoesNotFit]);
        });
    }

    #[test]
    fn int_of_a_pending_join_should_stay_open_to_f64() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let var = table.fresh(Kind::Int, at(0));
        table.close_held(mark);
        assert!(!table.closed_int(var));
        assert!(table.unify(var, Type::F64).is_some());
        assert_eq!(table.resolve(var), Type::F64);
    }

    #[test]
    fn closed_int_should_not_unify_with_f64() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let var = table.fresh(Kind::Int, at(0));
        table.mark_local(var);
        table.close_held(mark);
        assert!(table.closed_int(var));
        assert!(table.unify(var, Type::F64).is_none());
        assert!(table.closed_int(var));
        assert!(table.unify(var, Type::I64).is_some());
        assert_eq!(table.resolve(var), Type::I64);
    }

    #[test]
    fn closed_int_should_unify_with_u8() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let var = table.fresh(Kind::Int, at(0));
        table.literal(var, literal(at(0), 300));
        table.mark_local(var);
        table.close_held(mark);
        assert!(table.closed_int(var));
        let other = table.fresh(Kind::Int, at(1));
        assert!(table.unify(var, other).is_some());
        assert!(table.closed_int(other));
        assert!(table.unify(other, Type::F64).is_none());
        let ready = table
            .unify(var, Type::U8)
            .expect("closed Int should take u8");
        assert_eq!(ready.len(), 1);
        assert_eq!(table.resolve(var), Type::U8);
        assert_eq!(table.resolve(other), Type::U8);
    }

    #[test]
    fn int_of_an_open_join_should_stay_open_to_f64() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let var = table.fresh(Kind::Int, at(0));
        table.mark_local(var);
        assert!(table.holds_local(var));
        assert!(!table.closed_int(var));
        let snapshot = table.snapshot();
        assert!(table.unify(var, Type::F64).is_some());
        assert_eq!(table.resolve(var), Type::F64);
        table.rollback(snapshot);
        table.close_held(mark);
        assert!(table.closed_int(var));
        assert!(table.unify(var, Type::F64).is_none());
    }

    #[test]
    fn pick_type_should_read_only_a_closed_int_as_i64() {
        let mut table = Table::default();
        let open_bare = table.fresh(Kind::Int, at(0));
        let open_any = table.fresh(Kind::Any, at(1));
        let mark = table.enter_close();
        let closed = table.fresh(Kind::Int, at(2));
        table.mark_local(closed);
        table.close_held(mark);
        let unclosed_local = table.fresh(Kind::Int, at(3));
        table.mark_local(unclosed_local);
        assert_eq!(table.pick_type(closed), Type::I64);
        assert_eq!(table.pick_type(Type::array(closed)), Type::array(Type::I64));
        assert_eq!(
            table.pick_type(Type::optional(closed)),
            Type::optional(Type::I64)
        );
        assert_eq!(table.pick_type(open_bare), open_bare);
        assert_eq!(table.pick_type(unclosed_local), unclosed_local);
        assert_eq!(table.pick_type(open_any), open_any);
        assert_eq!(
            table.pick_type(Type::array(open_bare)),
            Type::array(open_bare)
        );
    }

    #[test]
    fn inner_close_should_not_close_its_parents_literal() {
        let mut table = Table::default();
        let outer = table.enter_close();
        let parent = table.fresh(Kind::Int, at(0));
        table.mark_local(parent);
        let inner = table.enter_close();
        let child = table.fresh(Kind::Int, at(1));
        table.mark_local(child);
        table.close_held(inner);
        assert!(table.closed_int(child));
        assert!(!table.closed_int(parent));
        let snapshot = table.snapshot();
        assert!(table.unify(parent, Type::F64).is_some());
        table.rollback(snapshot);
        table.close_held(outer);
        assert!(table.closed_int(parent));
        assert!(table.unify(parent, Type::F64).is_none());
    }

    #[test]
    fn union_after_a_close_should_close_at_the_next() {
        let mut table = Table::default();
        let first = table.enter_close();
        let local = table.fresh(Kind::Any, at(0));
        table.mark_local(local);
        table.close_held(first);
        assert!(table.holds_local(local));
        assert!(!table.closed_int(local));
        let next = table.enter_close();
        let lit = table.fresh(Kind::Int, at(1));
        assert!(table.unify(local, lit).is_some());
        assert!(!table.closed_int(local));
        let snapshot = table.snapshot();
        assert!(table.unify(local, Type::F64).is_some());
        table.rollback(snapshot);
        table.close_held(next);
        assert!(table.closed_int(local));
        assert!(table.closed_int(lit));
        assert!(table.unify(local, Type::F64).is_none());
        assert!(table.unify(local, Type::U8).is_some());
    }

    #[test]
    fn bind_of_a_local_root_should_mark_its_parts() {
        let mut table = Table::default();
        let v1 = table.fresh(Kind::Any, at(0));
        let v2 = table.fresh(Kind::Any, at(1));
        table.mark_local(v1);
        table.mark_local(v2);
        let mark = table.enter_close();
        let n1 = table.fresh(Kind::Int, at(2));
        let n2 = table.fresh(Kind::Int, at(3));
        // Bind with the local root on the left and on the right.
        assert!(table.unify(v1, Type::optional(n1)).is_some());
        assert!(table.unify(Type::array(n2), v2).is_some());
        assert!(table.holds_local(n1));
        assert!(table.holds_local(n2));
        assert!(!table.closed_int(n1));
        assert!(!table.closed_int(n2));
        table.close_held(mark);
        assert!(table.closed_int(n1));
        assert!(table.closed_int(n2));
        assert!(table.unify(n1, Type::F64).is_none());
        assert!(table.unify(n2, Type::F64).is_none());
    }

    #[test]
    fn rollback_should_take_back_the_local_mark() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Int, at(0));
        let holder = table.fresh(Kind::Any, at(1));
        table.mark_local(holder);
        let inner = table.fresh(Kind::Int, at(2));
        let snapshot = table.snapshot();
        let mark = table.enter_close();
        table.mark_local(a);
        assert!(table.unify(holder, Type::optional(inner)).is_some());
        assert!(table.holds_local(a));
        assert!(table.holds_local(inner));
        table.close_held(mark);
        assert!(table.closed_int(a));
        assert!(table.closed_int(inner));
        table.rollback(snapshot);
        assert!(!table.holds_local(a));
        assert!(!table.holds_local(inner));
        assert!(!table.closed_int(a));
        assert!(!table.closed_int(inner));
        // Closing now must not close `a` or `inner` because neither is held by a local.
        let after = table.enter_close();
        let other = table.fresh(Kind::Int, at(3));
        assert!(table.unify(a, other).is_some());
        table.close_held(after);
        assert!(!table.closed_int(a));
        // Marking `a` again must still work because the memo entry was rolled back too.
        let again = table.enter_close();
        table.mark_local(a);
        table.close_held(again);
        assert!(table.closed_int(a));
    }

    #[test]
    fn carried_entries_should_close_at_their_join() {
        let mut table = Table::default();
        let local = table.fresh(Kind::Any, at(0));
        table.mark_local(local);
        let loop_mark = table.enter_close();
        let stmt_mark = table.enter_close();
        let val_mark = table.enter_close();
        let lit = table.fresh(Kind::Int, at(1));
        assert!(table.unify(local, lit).is_some());
        let carried = table.take_touched(val_mark);
        table.close_held(stmt_mark);
        assert!(!table.closed_int(local));
        let snapshot = table.snapshot();
        assert!(table.unify(local, Type::F64).is_some());
        table.rollback(snapshot);
        table.push_touched(carried);
        table.close_held(loop_mark);
        assert!(table.closed_int(local));
        assert!(table.unify(local, Type::F64).is_none());
    }

    #[test]
    fn local_array_chain_should_walk_each_type_once_in_mark_local_and_holds_local() {
        let measure = |n: usize| {
            let mut table = Table::default();
            let mut local_ty = table.fresh(Kind::Int, at(0));
            let mut bare_ty = table.fresh(Kind::Int, at(1));
            MARK_LOCAL_ENTRIES.set(0);
            MARK_LOCAL_STEPS.set(0);
            HOLDS_LOCAL_STEPS.set(0);
            table.mark_local(local_ty);
            assert!(table.holds_local(local_ty));
            assert!(!table.holds_local(bare_ty));
            for _ in 0..n {
                local_ty = Type::array(local_ty);
                bare_ty = Type::array(bare_ty);
                table.mark_local(local_ty);
                assert!(table.holds_local(local_ty));
                assert!(!table.holds_local(bare_ty));
            }
            (
                MARK_LOCAL_ENTRIES.get(),
                MARK_LOCAL_STEPS.get(),
                HOLDS_LOCAL_STEPS.get(),
            )
        };
        let (a, b, c) = (measure(40), measure(80), measure(120));
        crate::mir::tests::assert_near_linear_for("mark_local entries: ", a.0, b.0, c.0);
        crate::mir::tests::assert_near_linear_for("mark_local steps: ", a.1, b.1, c.1);
        crate::mir::tests::assert_near_linear_for("holds_local steps: ", a.2, b.2, c.2);
    }

    #[test]
    fn open_lets_then_closes_should_walk_linearly_in_keeps_open() {
        use std::fmt::Write;
        let measure = |k: usize| {
            let mut src = String::from("fn main() {\n    let c = true\n    print(\"{c}\")\n");
            for i in 0..k {
                let _ = writeln!(src, "    let _x{i:05} = 1");
            }
            for _ in 0..k {
                src.push_str("    print(if c { 1 } else { 2 })\n");
            }
            src.push_str("}\n");
            HOLDS_LOCAL_STEPS.set(0);
            VISITS.set(0);
            WALKED.set(0);
            let (_, ds) = crate::check::tests::checked(&src);
            assert!(ds.is_empty(), "{ds:?}");
            let steps = HOLDS_LOCAL_STEPS.get() + VISITS.get() + WALKED.get();
            assert!(
                steps >= k,
                "closes should visit at least one inference entry per close"
            );
            steps
        };
        let (a, b, c) = (measure(40), measure(80), measure(120));
        crate::mir::tests::assert_near_linear_for("open lets then closes steps: ", a, b, c);
    }

    #[test]
    fn open_pair_nest_should_read_close_held_entries_linearly() {
        let measure = |k: usize| {
            let mut pair = String::from("x");
            for _ in 0..=k {
                pair = format!("Pair(a: {pair}, b: 1)");
            }
            let src = format!(
                "struct Pair<A, B> {{\n    a: A\n    b: B\n}}\nfn main() {{\n    let x = 1\n    let v = {pair}\n    let _first = v.a\n    print(v.b)\n}}\n"
            );
            CLOSE_HELD_ENTRIES.set(0);
            let (_, ds) = crate::check::tests::checked(&src);
            assert!(ds.is_empty(), "{ds:?}");
            CLOSE_HELD_ENTRIES.get()
        };
        let (a, b, c) = (measure(10), measure(20), measure(30));
        crate::mir::tests::assert_near_linear_for("close_held entries: ", a, b, c);
    }

    #[test]
    fn closed_int_operand_beside_f64_should_fail_join_operands_without_panicking() {
        let src = "fn main() {\n    let a = 1 + 1.5\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
            panic!("the first statement should be `let`");
        };
        let ast::ExprKind::Binary {
            lhs, rhs, op_span, ..
        } = &init.kind
        else {
            panic!("the initializer should be binary");
        };
        for closed_first in [true, false] {
            with_checker(src, |c| {
                let mark = c.table.enter_close();
                let closed = c.table.fresh(Kind::Int, lhs.span);
                c.table.mark_local(closed);
                c.table.close_held(mark);
                let int_val = tir::Expr::new(ExprKind::Int(1), closed, lhs.span);
                let float_val = tir::Expr::new(ExprKind::Float(1.5), Type::F64, rhs.span);
                let (exprs, mut values) = if closed_first {
                    ([lhs.as_ref(), rhs.as_ref()], [Ok(int_val), Ok(float_val)])
                } else {
                    ([rhs.as_ref(), lhs.as_ref()], [Ok(float_val), Ok(int_val)])
                };
                let joined = c.join_operands(
                    super::super::join::JoinForm::Operator,
                    *op_span,
                    (&exprs, &mut values),
                    None,
                    |_, _, _| None,
                );
                assert!(
                    joined.is_err(),
                    "closed Int beside f64 (closed_first={closed_first}) should fail join"
                );
                let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert!(codes.contains(&Code::Mismatch), "{codes:?}");
            });
        }
    }

    #[test]
    fn closed_int_operand_beside_u8_should_unify_in_join_operands() {
        let src = "fn main() {\n    let a = 1 + 2\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let { init, .. } = &main.body.stmts[0].kind else {
            panic!("the first statement should be `let`");
        };
        let ast::ExprKind::Binary {
            lhs, rhs, op_span, ..
        } = &init.kind
        else {
            panic!("the initializer should be binary");
        };
        with_checker(src, |c| {
            let mark = c.table.enter_close();
            let closed = c.table.fresh(Kind::Int, lhs.span);
            c.table.mark_local(closed);
            c.table.close_held(mark);
            let mut values = [
                Ok(tir::Expr::new(ExprKind::Int(1), closed, lhs.span)),
                Ok(tir::Expr::new(ExprKind::Int(2), Type::U8, rhs.span)),
            ];
            let joined = c.join_operands(
                super::super::join::JoinForm::Operator,
                *op_span,
                (&[lhs.as_ref(), rhs.as_ref()], &mut values),
                None,
                |_, _, _| None,
            );
            assert_eq!(joined.ok(), Some(Type::U8));
            assert_eq!(c.table.resolve(closed), Type::U8);
        });
    }

    fn test_ident(name: &str, span: Span) -> ast::Ident {
        ast::Ident {
            name: Symbol::intern(name),
            span,
        }
    }

    fn declare_open(
        c: &mut Checker<'_>,
        name: &str,
        make: impl FnOnce(&mut Table) -> Type,
        mutable: bool,
        span: Span,
    ) -> Type {
        let ident = test_ident(name, span);
        let kind = if mutable {
            super::super::BindingKind::Var
        } else {
            super::super::BindingKind::Let
        };
        let mark = c.table.enter_close();
        let ty = make(&mut c.table);
        let _ = c.declare(&ident, Some(ty), kind, mutable.then_some(span));
        c.table.close_held(mark);
        ty
    }

    #[test]
    fn compound_assign_should_close_a_local_int_and_drain_touched() {
        let src = "fn main() {\n    n += 1\n    v[0] += 1\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let n_span = nth(src, "n", 1);
        let v_span = nth(src, "v", 0);
        with_checker(src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            let any_n = declare_open(c, "n", |t| t.fresh(Kind::Any, n_span), true, n_span);
            let mut any_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    any_v = t.fresh(Kind::Any, v_span);
                    Type::array(any_v)
                },
                true,
                v_span,
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());

            drop(c.block(&main.body, Expectation::None));
            assert!(
                c.diagnostics.is_empty(),
                "{:?}",
                c.diagnostics
                    .iter()
                    .map(Diagnostic::code)
                    .collect::<Vec<_>>()
            );
            assert!(
                c.table.closed_int(any_n),
                "name compound assign should close the local Int root"
            );
            assert!(
                c.table.closed_int(any_v),
                "indexed compound assign should close the local Int root"
            );
            assert!(c.table.unify(any_n, Type::F64).is_none());
            assert!(c.table.unify(any_v, Type::F64).is_none());
            assert_eq!(
                c.table.touched,
                Vec::<u32>::new(),
                "compound assign should drain touched entries"
            );
        });
    }

    #[test]
    fn operand_and_close_should_close_a_local_int_and_drain_touched() {
        let src = "fn main() {\n    let a = if c { 1 } else { 2 }\n    let b = 1\n    v[0] = [if c { 1 } else { 2 }; { let f: f64 = v[0][0]; 3 }]\n    o = Some(if c { 1 } else { 2 })\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let { init: if_expr, .. } = &main.body.stmts[0].kind else {
            panic!("the first statement should be `let`");
        };
        let ast::StmtKind::Let { init: lit_expr, .. } = &main.body.stmts[1].kind else {
            panic!("the second statement should be `let`");
        };
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            let mark = c.table.enter_close();
            let local_a = c.table.fresh(Kind::Any, span);
            c.table.mark_local(local_a);
            c.table.close_held(mark);
            let (checked, mismatched) =
                c.operand(if_expr, Expectation::Required(local_a, Origin::None));
            assert!(checked.is_ok() && !mismatched);
            assert!(
                c.table.closed_int(local_a),
                "operand should close an unmarked Int unified with a local Any"
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());

            // Direct `settled` / `close` call outside `operand`.
            let mark = c.table.enter_close();
            let local_b = c.table.fresh(Kind::Any, span);
            c.table.mark_local(local_b);
            let unmarked_int = c.table.fresh(Kind::Int, lit_expr.span);
            c.table.close_held(mark);
            let lit_tir = tir::Expr::new(ExprKind::Int(1), unmarked_int, lit_expr.span);
            let (settled, mismatched) = c.settled(
                lit_expr,
                Ok(lit_tir),
                Expectation::Required(local_b, Origin::None),
            );
            assert!(settled.is_ok() && !mismatched);
            assert!(
                c.table.closed_int(local_b),
                "direct settled should close an unmarked Int unified with a local Any"
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());

            // `array_fill` closes the element before checking the length expression.
            let mut local_c = Type::UNIT;
            let mut local_d = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_c = t.fresh(Kind::Any, span);
                    Type::array(Type::array(local_c))
                },
                true,
                span,
            );
            declare_open(
                c,
                "o",
                |t| {
                    local_d = t.fresh(Kind::Any, span);
                    Type::optional(local_d)
                },
                true,
                span,
            );
            let fill_block = ast::Block {
                stmts: vec![main.body.stmts[2].clone()],
                span: main.body.stmts[2].span,
            };
            drop(c.block(&fill_block, Expectation::None));
            assert!(
                c.table.first_conflict_in(local_c).is_some(),
                "array fill should close its element before checking len, so f64 disagrees"
            );
            let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::Mismatch]);
            assert_eq!(c.table.touched, Vec::<u32>::new());

            // `Some(...)` settles its payload against a local optional root.
            let some_block = ast::Block {
                stmts: vec![main.body.stmts[3].clone()],
                span: main.body.stmts[3].span,
            };
            drop(c.block(&some_block, Expectation::None));
            assert!(
                c.table.closed_int(local_d),
                "Some should close an unmarked Int unified with a local optional payload"
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());
        });
    }

    #[test]
    fn break_value_should_keep_a_local_int_open_under_a_bare_variable() {
        let src = "fn main() {\n    a = loop {\n        if c {\n            break v[0] + 1\n        }\n        break 2.5\n    }\n    o = loop {\n        if c {\n            break v2[0] + 1\n        }\n        break 2.5\n    }\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            let mut any_v = Type::UNIT;
            let mut any_v2 = Type::UNIT;
            let mut any_o = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    any_v = t.fresh(Kind::Any, span);
                    Type::array(any_v)
                },
                true,
                span,
            );
            let any_a = declare_open(c, "a", |t| t.fresh(Kind::Any, span), true, span);
            declare_open(
                c,
                "v2",
                |t| {
                    any_v2 = t.fresh(Kind::Any, span);
                    Type::array(any_v2)
                },
                true,
                span,
            );
            declare_open(
                c,
                "o",
                |t| {
                    any_o = t.fresh(Kind::Any, span);
                    Type::optional(any_o)
                },
                true,
                span,
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());

            drop(c.block(&main.body, Expectation::None));
            assert!(
                c.diagnostics.is_empty(),
                "{:?}",
                c.diagnostics
                    .iter()
                    .map(Diagnostic::code)
                    .collect::<Vec<_>>()
            );
            assert_eq!(c.table.default_open(any_v), Type::F64);
            assert_eq!(c.table.default_open(any_a), Type::F64);
            assert_eq!(c.table.resolve(any_v), c.table.resolve(any_a));
            assert_eq!(c.table.default_open(any_v2), Type::F64);
            assert_eq!(c.table.default_open(any_o), Type::F64);
            assert_eq!(c.table.resolve(any_v2), c.table.resolve(any_o));
            assert!(c.table.is_open_float(any_v));
            assert!(c.table.is_open_float(any_v2));
            assert_eq!(c.table.touched, Vec::<u32>::new());
        });
    }

    #[test]
    fn mark_local_should_not_touch_an_already_local_root() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let local = table.fresh(Kind::Any, at(0));
        let other = table.fresh(Kind::Any, at(1));
        table.mark_local(local);
        assert!(table.unify(other, local).is_some());
        table.close_held(mark);
        assert_eq!(table.touched, Vec::<u32>::new());

        // `other` is not in `local_marked`, while its union root already has `of_local == true`.
        table.mark_local(other);
        assert_eq!(
            table.touched,
            Vec::<u32>::new(),
            "mark_local should not push an already-local root to touched"
        );
    }

    #[test]
    fn for_while_let_and_let_else_bindings_should_close_before_later_code() {
        let src = "fn main() {\n    for y in xs {\n        let f: f64 = y\n    }\n    while let y = opt_w {\n        let f: f64 = y\n    }\n    let y = opt_e else {\n        return\n    }\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            c.body.state.ret = Some(Type::UNIT);
            // Insert unmarked `Int` roots so the scrutinees mimic stage-2 open expressions.
            let mark = c.table.enter_close();
            let for_int = c.table.fresh(Kind::Int, span);
            let while_int = c.table.fresh(Kind::Int, span);
            let else_int = c.table.fresh(Kind::Int, span);
            c.table.close_held(mark);
            c.insert_local(
                &test_ident("xs", span),
                Some(Type::array(for_int)),
                super::super::BindingKind::Let,
                None,
            );
            c.insert_local(
                &test_ident("opt_w", span),
                Some(Type::optional(while_int)),
                super::super::BindingKind::Let,
                None,
            );
            c.insert_local(
                &test_ident("opt_e", span),
                Some(Type::optional(else_int)),
                super::super::BindingKind::Let,
                None,
            );
            assert_eq!(c.table.touched, Vec::<u32>::new());

            drop(c.block(&main.body, Expectation::None));
            assert!(
                c.table.closed_int(for_int),
                "for binding should close before its body runs"
            );
            assert!(
                c.table.closed_int(while_int),
                "while let binding should close before its body runs"
            );
            assert!(
                c.table.closed_int(else_int),
                "let else binding should close before later statements run"
            );
            let codes: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::Mismatch, Code::Mismatch]);
            assert_eq!(
                c.table.touched,
                Vec::<u32>::new(),
                "for, while let and let else should drain touched"
            );
        });
    }

    fn declare_any_array(c: &mut Checker<'_>, name: &str, mutable: bool, span: Span) -> Type {
        let mut elem = Type::UNIT;
        declare_open(
            c,
            name,
            |t| {
                elem = t.fresh(Kind::Any, span);
                Type::array(elem)
            },
            mutable,
            span,
        );
        elem
    }

    #[test]
    fn loop_break_should_carry_touched_roots_to_the_loop_join() {
        let src = "fn main() {\n    let a = loop {\n        if c {\n            break v1[0] + 1\n        }\n        break 2.5\n    }\n    let b = loop {\n        if c {\n            break v2[0] + 1\n        }\n    }\n    if c {\n        break v3[0] + 1\n    }\n}\n";
        let program = parse_ok(src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let ast::StmtKind::Let {
            init: second_loop, ..
        } = &main.body.stmts[1].kind
        else {
            panic!("the second statement should be `let`");
        };
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            declare_open(c, "c", |_| Type::BOOL, false, span);
            let any_v1 = declare_any_array(c, "v1", false, span);
            let any_v2 = declare_any_array(c, "v2", false, span);
            let any_v3 = declare_any_array(c, "v3", false, span);

            // First loop fails if `take_touched` is deleted from `break_value`.
            let first = ast::Block {
                stmts: vec![main.body.stmts[0].clone()],
                span: main.body.stmts[0].span,
            };
            drop(c.block(&first, Expectation::None));
            assert!(
                c.diagnostics.is_empty(),
                "{:?}",
                c.diagnostics
                    .iter()
                    .map(Diagnostic::code)
                    .collect::<Vec<_>>()
            );
            assert_eq!(c.table.default_open(any_v1), Type::F64);
            assert!(c.table.is_open_float(any_v1));

            // Second loop uses an open `Required` target so `close_join` keeps `Int` open, and
            // fails if `push_touched` is deleted from `loop_expr`.
            let mark = c.table.enter_close();
            let target = c.table.fresh(Kind::Any, span);
            c.table.close_held(mark);
            let checked = c.expr(second_loop, Expectation::Required(target, Origin::None));
            assert!(checked.is_ok());
            assert!(
                c.diagnostics.is_empty(),
                "{:?}",
                c.diagnostics
                    .iter()
                    .map(Diagnostic::code)
                    .collect::<Vec<_>>()
            );
            assert!(
                c.table.closed_int(any_v2),
                "loop_expr should close carried break entries at its join"
            );

            // Inside an open loop frame, `break` carries its touched root instead of closing it.
            let frame = super::super::LoopFrame::new(
                super::super::LoopKind::Loop,
                span,
                None,
                Expectation::None,
            );
            c.body
                .state
                .loops
                .push(super::super::LoopContext::Body(frame));
            let third = ast::Block {
                stmts: vec![main.body.stmts[2].clone()],
                span: main.body.stmts[2].span,
            };
            drop(c.block(&third, Expectation::None));
            assert!(
                !c.table.closed_int(any_v3),
                "break statement should keep its local Int open until loop_expr finishes"
            );
            let Some(super::super::LoopContext::Body(frame)) = c.body.state.loops.pop() else {
                panic!("the test loop frame should sit on the stack");
            };
            assert_ne!(
                frame.touched,
                Vec::<u32>::new(),
                "break_value should carry touched roots on the loop frame"
            );
        });
    }

    #[test]
    fn rollback_should_undo_take_touched_and_push_touched() {
        let mut table = Table::default();
        let setup = table.enter_close();
        let a = table.fresh(Kind::Int, at(0));
        let b = table.fresh(Kind::Int, at(1));
        table.close_held(setup);
        assert_eq!(table.touched, Vec::<u32>::new());

        let mark = table.enter_close();
        table.mark_local(a);
        assert_eq!(table.touched.len(), 1);

        let snap = table.snapshot();
        let taken = table.take_touched(mark);
        assert_eq!(taken.len(), 1);
        assert_eq!(table.touched, Vec::<u32>::new());
        table.mark_local(b);
        table.push_touched(taken);
        assert_eq!(table.touched.len(), 2);

        table.rollback(snap);
        assert_eq!(table.touched.len(), 1);
        assert!(!table.holds_local(b));
        table.close_held(mark);
        assert!(table.closed_int(a));
        assert!(!table.closed_int(b));
        assert_eq!(table.touched, Vec::<u32>::new());

        // Rollback of `push_touched` alone removes only the pushed entries.
        let carry_mark = table.enter_close();
        let c = table.fresh(Kind::Int, at(2));
        table.mark_local(c);
        let carried = table.take_touched(carry_mark);
        assert_eq!(table.touched, Vec::<u32>::new());
        let push_snap = table.snapshot();
        table.push_touched(carried);
        assert_ne!(table.touched, Vec::<u32>::new());
        table.rollback(push_snap);
        assert_eq!(table.touched, Vec::<u32>::new());
        table.close_held(carry_mark);
        assert!(!table.closed_int(c));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "table-driven cases cover every compound open join shape in one test"
    )]
    fn joins_under_compound_open_required_types_should_keep_local_ints_open() {
        let rows = [
            (
                "loop fill first",
                "arr = loop { if c { break [v[0] + 1; 2] }; break [2.5; 2] }",
                0u8,
            ),
            (
                "loop float first",
                "arr = loop { if c { break [2.5; 2] }; break [v[0] + 1; 2] }",
                0,
            ),
            (
                "if fill first",
                "arr = if c { [v[0] + 1; 2] } else { [2.5; 2] }",
                0,
            ),
            (
                "if float first",
                "arr = if c { [2.5; 2] } else { [v[0] + 1; 2] }",
                0,
            ),
            (
                "match fill first",
                "arr = match k { 0 => [v[0] + 1; 2]; _ => [2.5; 2] }",
                0,
            ),
            (
                "match float first",
                "arr = match k { 0 => [2.5; 2]; _ => [v[0] + 1; 2] }",
                0,
            ),
            (
                "nested array fill first",
                "arr2 = [[v[0] + 1; 2], [2.5; 2]]",
                1,
            ),
            (
                "nested array float first",
                "arr2 = [[2.5; 2], [v[0] + 1; 2]]",
                1,
            ),
            (
                "optional some fill first",
                "opt = if c { Some([v[0] + 1; 2]) } else { Some([2.5; 2]) }",
                2,
            ),
            (
                "optional some float first",
                "opt = if c { Some([2.5; 2]) } else { Some([v[0] + 1; 2]) }",
                2,
            ),
        ];
        let span = Span::new(0, 1);
        for (label, stmt, shape) in rows {
            let src = format!("fn main() {{\n    {stmt}\n}}\n");
            let program = parse_ok(&src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            with_checker(&src, |c| {
                c.body.state.scopes.push(FxHashMap::default());
                declare_open(c, "c", |_| Type::BOOL, false, span);
                declare_open(c, "k", |_| Type::I64, false, span);
                let (mut any_v, mut any_target) = (Type::UNIT, Type::UNIT);
                declare_open(
                    c,
                    "v",
                    |t| {
                        any_v = t.fresh(Kind::Any, span);
                        Type::array(any_v)
                    },
                    true,
                    span,
                );
                let (name, wrap): (&str, fn(Type) -> Type) = match shape {
                    1 => ("arr2", |x| Type::array(Type::array(x))),
                    2 => ("opt", |x| Type::optional(Type::array(x))),
                    _ => ("arr", Type::array),
                };
                declare_open(
                    c,
                    name,
                    |t| {
                        any_target = t.fresh(Kind::Any, span);
                        wrap(any_target)
                    },
                    true,
                    span,
                );
                assert_eq!(c.table.touched, Vec::<u32>::new(), "{label}");

                drop(c.block(&main.body, Expectation::None));
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
                assert_eq!(c.table.default_open(any_v), Type::F64, "{label}");
                assert_eq!(c.table.default_open(any_target), Type::F64, "{label}");
                assert_eq!(
                    c.table.resolve(any_v),
                    c.table.resolve(any_target),
                    "{label}"
                );
                assert!(c.table.is_open_float(any_v), "{label}");
                assert_eq!(c.table.touched, Vec::<u32>::new(), "{label}");
            });
        }
    }

    #[test]
    fn close_open_in_should_keep_local_variables_open_and_close_non_local_ones() {
        let src = "struct Pair<A, B> {\n    a: A\n    b: B\n}\nfn main() {}\n";
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            let pair = tir::StructId(0);
            let pair_of =
                |a: Type, b: Type| Type::intern(TypeKind::Struct(pair, TypeArgs::intern(&[a, b])));

            for expected in [Expectation::None, Expectation::Poisoned] {
                let local_int = c.table.fresh(Kind::Int, span);
                c.table.mark_local(local_int);
                let local_any = c.table.fresh(Kind::Any, span);
                c.table.mark_local(local_any);
                let free_int = c.table.fresh(Kind::Int, span);
                let free_any = c.table.fresh(Kind::Any, span);

                // Pure local Int stays open.
                let val = tir::Expr::new(ExprKind::Int(1), local_int, span);
                let got = c
                    .close_open_in(Ok(val), span, expected)
                    .ok()
                    .expect("local Int should stay open");
                assert_eq!(got.ty, local_int);
                assert!(c.table.resolve(local_int).holds_infer());

                // Pure local Any stays open with no diagnostic; a poisoned context poisons it to
                // suppress cascading E0050 while leaving it unbound.
                let val = tir::Expr::new(ExprKind::None, Type::optional(local_any), span);
                let got = c
                    .close_open_in(Ok(val), span, expected)
                    .ok()
                    .expect("local Any should stay open");
                assert_eq!(got.ty, Type::optional(local_any));
                assert!(c.table.resolve(local_any).holds_infer());
                assert_eq!(
                    c.table.reported_open(local_any),
                    expected == Expectation::Poisoned
                );

                // Mixed local Int and non-local Int closes only the non-local Int.
                let mixed_int = pair_of(local_int, free_int);
                let val = tir::Expr::new(ExprKind::Unit, mixed_int, span);
                let got = c
                    .close_open_in(Ok(val), span, expected)
                    .ok()
                    .expect("mixed Int should succeed");
                assert_eq!(got.ty, pair_of(local_int, Type::I64));
                assert!(c.table.resolve(local_int).holds_infer());

                // Mixed local Any and non-local Any fails for the non-local root only.
                let before = c.diagnostics.len();
                let mixed_any = pair_of(local_any, free_any);
                let val = tir::Expr::new(ExprKind::Unit, mixed_any, span);
                assert!(c.close_open_in(Ok(val), span, expected).is_err());
                assert!(c.table.resolve(local_any).holds_infer());
                assert_eq!(
                    c.table.reported_open(local_any),
                    expected == Expectation::Poisoned
                );
                if expected == Expectation::None {
                    assert_eq!(c.diagnostics.len(), before + 1);
                    assert_eq!(
                        c.diagnostics.iter().last().expect("error").code().as_str(),
                        "E0050"
                    );
                } else {
                    assert_eq!(c.diagnostics.len(), before);
                }
            }
        });
    }

    #[test]
    fn close_join_should_keep_local_variables_open() {
        let src = "struct Pair<A, B> {\n    a: A\n    b: B\n}\nfn main() {}\n";
        let span = Span::new(0, 1);
        with_checker(src, |c| {
            let pair = tir::StructId(0);
            let pair_of =
                |a: Type, b: Type| Type::intern(TypeKind::Struct(pair, TypeArgs::intern(&[a, b])));

            let local_int = c.table.fresh(Kind::Int, span);
            c.table.mark_local(local_int);
            let local_any = c.table.fresh(Kind::Any, span);
            c.table.mark_local(local_any);
            let free_int = c.table.fresh(Kind::Int, span);

            let got = c
                .close_join(local_int, (span, span), Expectation::None)
                .ok()
                .expect("local Int should stay open");
            assert_eq!(got, local_int);
            assert!(c.table.resolve(local_int).holds_infer());

            let got = c
                .close_join(Type::optional(local_any), (span, span), Expectation::None)
                .ok()
                .expect("local Any should stay open");
            assert_eq!(got, Type::optional(local_any));

            let mixed = pair_of(local_int, free_int);
            let got = c
                .close_join(mixed, (span, span), Expectation::None)
                .ok()
                .expect("mixed should close non-local Int");
            assert_eq!(got, pair_of(local_int, Type::I64));
            assert!(c.table.resolve(local_int).holds_infer());
            assert_eq!(c.table.resolve(free_int), Type::I64);
            assert!(c.diagnostics.is_empty());
        });
    }

    #[test]
    fn operator_closes_should_keep_open_local_int_open() {
        let rows = [
            ("arithmetic", "let _a = n + 1"),
            ("comparison", "let _b = n > 5"),
            ("equality", "let _c = n == 5"),
            ("array equality", "let _d = [n] == [5]"),
            ("optional equality", "let _e = Some(n) == Some(5)"),
        ];
        let span = Span::new(0, 1);
        for (label, stmt) in rows {
            let src = format!("fn main() {{\n    {stmt}\n    let b: u8 = n\n}}\n");
            let program = parse_ok(&src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            with_checker(&src, |c| {
                c.body.state.scopes.push(FxHashMap::default());
                let mut local_n = Type::UNIT;
                declare_open(
                    c,
                    "n",
                    |t| {
                        let mark = t.enter_close();
                        local_n = t.fresh(Kind::Int, span);
                        t.mark_local(local_n);
                        t.close_held(mark);
                        local_n
                    },
                    false,
                    span,
                );
                drop(c.block(&main.body, Expectation::None));
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
                assert_eq!(c.table.resolve(local_n), Type::U8, "{label}");
            });
        }
    }

    #[test]
    fn written_eq_conformance_should_dispatch_on_open_local_int() {
        let rows = [
            (
                "exact written conformance",
                "struct Box<T> {\n    v: T\n}\n\
                 extend Box<i64>: Eq {\n    fn eq(self, other: Box<i64>) -> bool {\n        self.v == other.v\n    }\n}\n",
                "let _c = Box(v: n) == Box(v: 5)",
                Type::I64,
                None,
            ),
            (
                "generic written conformance",
                "struct Box<T> {\n    v: T\n}\n\
                 extend<T: Eq> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool {\n        self.v == other.v\n    }\n}\n",
                "let _c = Box(v: n) == Box(v: 5)\n    let b: u8 = n",
                Type::U8,
                Some(Type::U8),
            ),
        ];
        let span = Span::new(0, 1);
        for (label, header, body, want_n, want_method_arg) in rows {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            super::super::tests::joins::with_params(header, "", |c, _| {
                c.body.state.scopes.push(FxHashMap::default());
                let mut local_n = Type::UNIT;
                declare_open(
                    c,
                    "n",
                    |t| {
                        let mark = t.enter_close();
                        local_n = t.fresh(Kind::Int, span);
                        t.mark_local(local_n);
                        t.close_held(mark);
                        local_n
                    },
                    false,
                    span,
                );
                let checked = c.block(&main.body, Expectation::None);
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
                assert_eq!(c.table.resolve(local_n), want_n, "{label}");
                let tir_block = checked.ok().expect("block should check");
                let Some(tir::Stmt::Let { init, .. }) = tir_block.stmts.first() else {
                    panic!("{label}: first statement should be `let _c`");
                };
                let ExprKind::Call { types, .. } = init.kind else {
                    panic!("{label}: written `==` should lower to `ExprKind::Call`");
                };
                match want_method_arg {
                    Some(want_arg) => {
                        assert_eq!(types.get().len(), 1, "{label}: expected one type argument");
                        assert_eq!(c.table.resolve(types.get()[0]), want_arg, "{label}");
                    }
                    None => {
                        assert!(
                            types.get().is_empty(),
                            "{label}: exact conformance takes no type arguments"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn operator_dispatch_should_settle_open_local_int_when_u8_lacks_same_dispatch() {
        let rows = [
            (
                "generic conformance with i64-only bound",
                "interface MyTrait {\n    fn tag(self) -> i64\n}\n\
                 struct Wrap<T> {\n    x: T\n}\n\
                 extend Wrap<i64>: MyTrait {\n    fn tag(self) -> i64 { self.x }\n}\n\
                 struct Box<T> {\n    v: T\n}\n\
                 extend<T: MyTrait> Box<T>: Eq {\n    fn eq(self, other: Box<T>) -> bool {\n        self.v.tag() == other.v.tag()\n    }\n}\n",
                "let _c = Box(v: Wrap(x: n)) == Box(v: Wrap(x: 5))\n    let _b: u8 = n",
            ),
            (
                "separate exact conformances for i64 and u8",
                "struct Box<T> {\n    v: T\n}\n\
                 extend Box<i64>: Eq {\n    fn eq(self, other: Box<i64>) -> bool {\n        self.v == other.v\n    }\n}\n\
                 extend Box<u8>: Eq {\n    fn eq(self, other: Box<u8>) -> bool {\n        self.v == other.v\n    }\n}\n",
                "let _c = Box(v: n) == Box(v: 5)\n    let _b: u8 = n",
            ),
        ];
        let span = Span::new(0, 1);
        for (label, decls, body) in rows {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("{label}: the program should start with `main`");
            };
            super::super::tests::joins::with_params(decls, "", |c, _| {
                c.body.state.scopes.push(FxHashMap::default());
                let mut local_n = Type::UNIT;
                declare_open(
                    c,
                    "n",
                    |t| {
                        let mark = t.enter_close();
                        local_n = t.fresh(Kind::Int, span);
                        t.mark_local(local_n);
                        t.close_held(mark);
                        local_n
                    },
                    false,
                    span,
                );

                drop(c.block(&main.body, Expectation::None));
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert_eq!(codes, vec![Code::Mismatch], "{label}");
                assert!(
                    c.table.first_conflict_in(local_n).is_some(),
                    "{label}: disagreeing `u8` use should report S9 conflict on `n`"
                );
            });
        }
    }

    #[test]
    fn generic_closes_should_keep_open_locals_open_and_record_waits() {
        #[derive(Clone, Copy)]
        enum Expect {
            Wait,
            LocalN(Type),
            LocalV(Type),
        }
        let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
            fn id<T>(x: T) -> T { x }\n\
            fn ignore<T>(_x: T) -> i64 { 0 }\n\
            fn len_of<T>(xs: [T]) -> i64 { xs.len() }\n\
            fn pair<T>(a: T, _b: T) -> T { a }\n\
            fn keep_pair<A, B>(_x: A, _y: B, _p: Pair<A, B>) -> i64 { 0 }\n";
        let rows = [
            (
                "ignore required",
                "let m: i64 = ignore(n)\n    let b: u8 = n",
                Expect::LocalN(Type::U8),
            ),
            (
                "ignore member",
                "let _xs = [ignore(n), 1]\n    let b: u8 = n",
                Expect::LocalN(Type::U8),
            ),
            (
                "len_of required",
                "let m: i64 = len_of(v)\n    v.push(1)",
                Expect::LocalV(Type::I64),
            ),
            (
                "len_of member",
                "let _xs = [len_of(v), 1]\n    v.push(1)",
                Expect::LocalV(Type::I64),
            ),
            (
                "late join",
                "let _z = pair(n, if c { 3 } else { 4 })\n    let b: u8 = n",
                Expect::LocalN(Type::U8),
            ),
            (
                "late argument with local int",
                "let _z = keep_pair(n, 1, if c { Pair(a: 2, b: 3) } else { Pair(a: 4, b: 5) })\n    let b: u8 = n",
                Expect::LocalN(Type::U8),
            ),
            ("id none records wait", "id(v)", Expect::Wait),
        ];
        let span = Span::new(0, 1);
        for (label, body, expect) in rows {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            super::super::tests::joins::with_params(header, "", |c, _| {
                c.body.state.scopes.push(FxHashMap::default());
                declare_open(c, "c", |_| Type::BOOL, false, span);
                let mut local_n = Type::UNIT;
                declare_open(
                    c,
                    "n",
                    |t| {
                        let mark = t.enter_close();
                        local_n = t.fresh(Kind::Int, span);
                        t.mark_local(local_n);
                        t.close_held(mark);
                        local_n
                    },
                    false,
                    span,
                );
                let mut local_v = Type::UNIT;
                declare_open(
                    c,
                    "v",
                    |t| {
                        local_v = t.fresh(Kind::Any, span);
                        Type::array(local_v)
                    },
                    true,
                    span,
                );
                drop(c.block(&main.body, Expectation::None));
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert!(c.diagnostics.is_empty(), "{label}: {codes:?}");
                match expect {
                    Expect::Wait => {
                        assert!(
                            !c.table_state.waits.is_empty(),
                            "{label}: wait should be recorded"
                        );
                        assert!(c.table.resolve(local_v).holds_infer(), "{label}");
                    }
                    Expect::LocalN(want) => {
                        assert_eq!(c.table.resolve(local_n), want, "{label}");
                    }
                    Expect::LocalV(want) => {
                        assert_eq!(c.table.default_open(local_v), want, "{label}");
                    }
                }
            });
        }
    }

    #[test]
    fn close_call_should_not_cascade_or_poison_local_on_mixed_roots() {
        let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
            fn make_pair<U, V, W>(a: U, b: V, _c: W) -> Pair<U, V> {\n    Pair(a: a, b: b)\n}\n\
            fn outer<T>(_x: T) -> i64 {\n    0\n}\n";
        let rows = [
            (
                "nested mixed with poisoned non-local",
                "let _r = outer(make_pair(v, None, None))",
            ),
            (
                "direct mixed non-member close",
                "let _r = outer(Pair(a: v, b: None))",
            ),
        ];
        let span = Span::new(0, 1);
        for (label, body) in rows {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            super::super::tests::joins::with_params(header, "", |c, _| {
                c.body.state.scopes.push(FxHashMap::default());
                let mut local_v = Type::UNIT;
                declare_open(
                    c,
                    "v",
                    |t| {
                        local_v = t.fresh(Kind::Any, span);
                        Type::array(local_v)
                    },
                    true,
                    span,
                );
                drop(c.block(&main.body, Expectation::None));
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert_eq!(codes, [Code::CannotInfer], "{label}: {codes:?}");
                assert!(
                    !c.table.reported_open(local_v),
                    "{label}: local root should stay unpoisoned"
                );
            });
        }
    }

    #[test]
    fn open_waits_should_leave_local_roots_unpoisoned_and_quiet() {
        let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
            fn id<T>(x: T) -> T {\n    x\n}\n";
        let span = Span::new(0, 1);
        let run = |body: &str, check: &dyn Fn(&Checker<'_>, Type)| {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            super::super::tests::joins::with_params(header, "", |c, _| {
                c.body.state.scopes.push(FxHashMap::default());
                declare_open(c, "c", |_| Type::BOOL, false, span);
                let mut local_v = Type::UNIT;
                declare_open(
                    c,
                    "v",
                    |t| {
                        local_v = t.fresh(Kind::Any, span);
                        Type::array(local_v)
                    },
                    true,
                    span,
                );
                drop(c.block(&main.body, Expectation::None));
                check(c, local_v);
            });
        };

        // `open_waits` reports the mixed wait and keeps the local root unpoisoned.
        run(
            "let _ = if c { id(Pair(a: v, b: None)) } else { Pair(a: v, b: None) }",
            &|c, local_v| {
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert_eq!(codes, [Code::CannotInfer], "open_waits mixed: {codes:?}");
                assert!(
                    !c.table.reported_open(local_v),
                    "open_waits mixed: local root should stay unpoisoned"
                );
            },
        );

        // `close_open_in` does not report a recorded wait on a local root.
        run("if c { id(v) } else { v }", &|c, local_v| {
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert!(codes.is_empty(), "open_waits local only: {codes:?}");
            assert!(
                !c.table_state.waits.is_empty(),
                "open_waits local only: wait stays"
            );
            assert!(
                !c.table.reported_open(local_v),
                "open_waits local only: local root should stay unpoisoned"
            );
        });
    }

    #[test]
    fn open_waits_should_keep_unrelated_open_waits_and_prune_settled_waits() {
        let header = "struct Box<T> {\n    v: T\n}\n\
            struct Two<A, B> {\n    a: A\n    b: B\n}\n\
            struct Wrap<A, B, C> {\n    r: Two<A, B>\n    b: Box<C>\n}\n\
            fn id<T>(x: T) -> T {\n    x\n}\n\
            fn make<T>() -> T {\n    panic(\"\")\n}\n\
            fn make_box<T>() -> Box<T> {\n    panic(\"\")\n}\n";
        let span = Span::new(0, 1);
        let run = |body: &str, check: &dyn Fn(&Checker<'_>)| {
            let main_src = format!("fn main() {{\n    {body}\n}}\n");
            let program = parse_ok(&main_src);
            let Some(ast::Item::Function(main)) = program.items.first() else {
                panic!("the program should start with `main`");
            };
            super::super::tests::joins::with_params(header, "", |c, _| {
                c.body.state.ret = Some(Type::UNIT);
                c.body.state.scopes.push(FxHashMap::default());
                declare_open(
                    c,
                    "v",
                    |t| Type::array(t.fresh(Kind::Any, span)),
                    true,
                    span,
                );
                drop(c.block(&main.body, Expectation::None));
                check(c);
            });
        };

        // `open_waits` keeps an unrelated local-root wait inside `within` when closing a
        // non-local open value, and drops an already-settled wait in the same span.
        run("return { let _u = id(v); make_box() }", &|c| {
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::CannotInfer], "unrelated wait: {codes:?}");
            assert_eq!(
                c.table_state.waits.len(),
                1,
                "unrelated local wait should stay in `table_state.waits`"
            );
        });

        run("return { let _s = [make(), \"x\"]; make_box() }", &|c| {
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(codes, [Code::CannotInfer], "settled wait: {codes:?}");
            assert!(
                c.table_state.waits.is_empty(),
                "settled wait should be pruned from `table_state.waits`"
            );
        });

        // Poisoning the second parameter of `Two(a: make(), b: make())` removes its root from
        // `roots`, so inner `make()` does not cascade E0050. `make_box()` stays in `roots` and
        // drains from `waits`, leaving only the two poisoned inner `make()` entries.
        run(
            "return Wrap(r: Two(a: make(), b: make()), b: make_box())",
            &|c| {
                let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
                assert_eq!(
                    codes,
                    [Code::CannotInfer, Code::CannotInfer],
                    "multi-param sibling wait: {codes:?}"
                );
                assert_eq!(
                    c.table_state.waits.len(),
                    2,
                    "only the two poisoned inner `make()` waits should remain in `table_state.waits`"
                );
            },
        );
    }

    #[test]
    fn report_waiting_calls_should_leave_local_roots_unpoisoned() {
        let header = "struct Box<T> {\n    v: T\n}\n\
            struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
            fn mk<A, B>(a: A, b: B) -> Box<Pair<A, B>> {\n    Box(v: Pair(a: a, b: b))\n}\n\
            fn take_box<X>(_b: Box<X>) -> i64 {\n    0\n}\n";
        let main_src = "fn main() {\n    let _r = take_box(mk(v, None))\n}\n";
        let program = parse_ok(main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let span = Span::new(0, 1);
        super::super::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_v = t.fresh(Kind::Any, span);
                    Type::array(local_v)
                },
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            let codes: Vec<_> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(
                codes,
                [Code::CannotInfer],
                "report_waiting_calls mixed: {codes:?}"
            );
            assert!(
                !c.table.reported_open(local_v),
                "report_waiting_calls mixed: local root should stay unpoisoned"
            );
        });
    }

    #[test]
    fn report_waiting_calls_should_ignore_local_only_waits() {
        let header = "struct Pair<A, B> {\n    a: A\n    b: B\n}\n\
            fn id<T>(x: T) -> T {\n    x\n}\n\
            fn take_two<X, Y>(_a: X, _b: Y) -> i64 {\n    0\n}\n";
        let main_src = "fn main() {\n    let _r = take_two(id(x: v), Pair(a: v, b: None))\n}\n";
        let program = parse_ok(main_src);
        let Some(ast::Item::Function(main)) = program.items.first() else {
            panic!("the program should start with `main`");
        };
        let span = Span::new(0, 1);
        super::super::tests::joins::with_params(header, "", |c, _| {
            c.body.state.scopes.push(FxHashMap::default());
            let mut local_v = Type::UNIT;
            declare_open(
                c,
                "v",
                |t| {
                    local_v = t.fresh(Kind::Any, span);
                    Type::array(local_v)
                },
                true,
                span,
            );
            drop(c.block(&main.body, Expectation::None));
            let e0050: Vec<_> = c
                .diagnostics
                .iter()
                .filter(|d| d.code() == Code::CannotInfer)
                .collect();
            assert_eq!(e0050.len(), 1, "report_waiting_calls local wait: {e0050:?}");
            assert_eq!(
                e0050[0].span(),
                nth(main_src, "take_two", 0),
                "report_waiting_calls should blame `take_two`, not local-only `id`"
            );
            assert!(
                !c.table.reported_open(local_v),
                "report_waiting_calls local wait: local root should stay unpoisoned"
            );
        });
    }

    #[test]
    fn unify_use_should_return_conflict_when_variable_disagrees() {
        let mut table = Table::default();
        let var = table.fresh(Kind::Int, at(0));
        table.mark_local(var);
        let mark = table.enter_close();
        let other = table.fresh(Kind::Int, at(1));
        assert!(table.unify(var, other).is_some());
        table.close_held(mark);
        let use_at = at(10);
        let err = table
            .unify_use(var, Type::F64, use_at)
            .expect_err("a closed Int should not unify with f64");
        let conflict = err.expect("disagreement on a variable should produce UseConflict");
        assert_eq!(conflict.at, use_at);
        assert_eq!(conflict.ty, Type::F64);
        assert!(
            matches!(table.shallow(var).kind(), TypeKind::Infer(root) if root == conflict.var),
            "conflict var should be the open root"
        );
        // Once bound to `u8`, a later use wanting `i64` also returns `UseConflict`.
        assert!(table.unify_use(var, Type::U8, at(15)).is_ok());
        let second_at = at(20);
        let err = table
            .unify_use(var, Type::I64, second_at)
            .expect_err("a bound variable should not unify with a different type");
        let conflict = err.expect("disagreement on a bound variable should produce UseConflict");
        assert_eq!(conflict.at, second_at);
        assert_eq!(conflict.ty, Type::I64);
        // Two concrete types disagree without a variable.
        assert_eq!(table.unify_use(Type::I64, Type::STRING, at(30)), Err(None));
    }

    #[test]
    fn unify_use_should_report_conflict_for_compound_bound_and_open_literal() {
        let mut table = Table::default();
        // Compound bound type `[Int]` vs `string` keeps `UseConflict` on the bound local.
        let local_v = table.fresh(Kind::Any, at(0));
        table.mark_local(local_v);
        let elem = table.fresh(Kind::Int, at(1));
        assert!(table.unify_use(local_v, Type::array(elem), at(2)).is_ok());
        let TypeKind::Infer(v_id) = local_v.kind() else {
            panic!("`local_v` should be an inference variable");
        };
        let v_root = InferId(table.find(v_id.0));
        let conflict = table
            .unify_use(local_v, Type::STRING, at(10))
            .expect_err("`[Int]` should not unify with `string`")
            .expect("compound bound mismatch should produce UseConflict");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(10));
        assert_eq!(conflict.ty, Type::STRING);

        // S9 shape: local bound to `string` vs non-local open `Int` attributes conflict to local.
        let local_x = table.fresh(Kind::Any, at(15));
        table.mark_local(local_x);
        assert!(table.unify_use(local_x, Type::STRING, at(16)).is_ok());
        let TypeKind::Infer(x_id) = local_x.kind() else {
            panic!("`local_x` should be an inference variable");
        };
        let x_root = InferId(table.find(x_id.0));
        let lit = table.fresh(Kind::Int, at(20));

        let lr = table
            .unify_use(local_x, lit, at(21))
            .expect_err("bound local `string` should not unify with open `Int`")
            .expect("S9 mismatch (local left) should produce UseConflict");
        assert_eq!(lr.var, x_root);
        assert_eq!(lr.at, at(21));
        assert_eq!(lr.ty, lit);

        let rl = table
            .unify_use(lit, local_x, at(22))
            .expect_err("open `Int` should not unify with bound local `string`")
            .expect("S9 mismatch (local right) should produce UseConflict");
        assert_eq!(rl.var, x_root);
        assert_eq!(rl.at, at(22));
        assert_eq!(rl.ty, lit);
    }

    #[test]
    fn unify_use_should_preserve_enclosing_conflict_for_nested_compound_bound() {
        let two = |a: Type, b: Type| {
            Type::intern(TypeKind::Struct(
                tir::StructId(0),
                TypeArgs::intern(&[a, b]),
            ))
        };
        let root_of = |table: &Table, ty: Type| {
            let TypeKind::Infer(id) = ty.kind() else {
                panic!("expected an inference variable");
            };
            InferId(table.find(id.0))
        };

        // `local_v` bound to `Two<?int, string>` vs `Two<?int2, bool>` blames `local_v`.
        let mut table = Table::default();
        let local_v = table.fresh(Kind::Any, at(0));
        table.mark_local(local_v);
        let int1 = table.fresh(Kind::Int, at(1));
        assert!(
            table
                .unify_use(local_v, two(int1, Type::STRING), at(2))
                .is_ok()
        );
        let v_root = root_of(&table, local_v);
        let int2 = table.fresh(Kind::Int, at(3));
        let rhs = two(int2, Type::BOOL);
        let conflict = table
            .unify_use(local_v, rhs, at(10))
            .expect_err("`Two<?int, string>` should not unify with `Two<?int2, bool>`")
            .expect("nested concrete mismatch inside bound local should produce UseConflict");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(10));
        assert_eq!(conflict.ty, rhs);

        // `local_v` bound to `[?int]` vs `[string]` blames `local_v` with `[string]`.
        let mut table = Table::default();
        let local_v = table.fresh(Kind::Any, at(0));
        table.mark_local(local_v);
        let elem = table.fresh(Kind::Int, at(1));
        assert!(table.unify_use(local_v, Type::array(elem), at(2)).is_ok());
        let v_root = root_of(&table, local_v);
        let want = Type::array(Type::STRING);
        let conflict = table
            .unify_use(local_v, want, at(11))
            .expect_err("`[?int]` should not unify with `[string]`")
            .expect("mismatch inside `[?int]` should blame `local_v`");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(11));
        assert_eq!(conflict.ty, want);

        // `local_v` bound to `[?int]` vs `[[string]]` blames `local_v` with `[[string]]`.
        let want_nested = Type::array(Type::array(Type::STRING));
        let conflict = table
            .unify_use(local_v, want_nested, at(12))
            .expect_err("`[?int]` should not unify with `[[string]]`")
            .expect("mismatch inside `[?int]` vs `[[string]]` should blame `local_v`");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(12));
        assert_eq!(conflict.ty, want_nested);

        // `Two<i64, local_v>` (with `local_v = i64`) vs `Two<i64, string>` blames `local_v`.
        let mut table = Table::default();
        let local_v = table.fresh(Kind::Any, at(0));
        table.mark_local(local_v);
        assert!(table.unify_use(local_v, Type::I64, at(1)).is_ok());
        let v_root = root_of(&table, local_v);
        let conflict = table
            .unify_use(
                two(Type::I64, local_v),
                two(Type::I64, Type::STRING),
                at(13),
            )
            .expect_err("`Two<i64, local_v>` should not unify with `Two<i64, string>`")
            .expect("inner bound local mismatch should produce UseConflict");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(13));
        assert_eq!(conflict.ty, Type::STRING);

        // `local_v` bound to `string?` vs `?int?` blames `local_v` with `?int?`.
        let mut table = Table::default();
        let local_v = table.fresh(Kind::Any, at(0));
        table.mark_local(local_v);
        assert!(
            table
                .unify_use(local_v, Type::optional(Type::STRING), at(1))
                .is_ok()
        );
        let v_root = root_of(&table, local_v);
        let lit = table.fresh(Kind::Int, at(2));
        let opt_lit = Type::optional(lit);
        let conflict = table
            .unify_use(local_v, opt_lit, at(14))
            .expect_err("`string?` should not unify with `?int?`")
            .expect("mismatch inside `Optional` bound local should blame `local_v`");
        assert_eq!(conflict.var, v_root);
        assert_eq!(conflict.at, at(14));
        assert_eq!(conflict.ty, opt_lit);

        // Non-local concrete `Two<i64, string>` vs `Two<i64, bool>` produces `Err(None)`.
        assert_eq!(
            table.unify_use(
                two(Type::I64, Type::STRING),
                two(Type::I64, Type::BOOL),
                at(15)
            ),
            Err(None)
        );
    }

    #[test]
    fn rollback_should_undo_owner_use_spans_and_conflict() {
        let mut table = Table::default();
        let x = table.fresh(Kind::Any, at(0));
        let TypeKind::Infer(id) = table.resolve(x).kind() else {
            panic!("fresh variable should resolve to `Infer`");
        };
        let root_x = id.0;
        let sym_x = Symbol::intern("x");
        let sym_early = Symbol::intern("a");

        // Register owner inside snapshot and roll back.
        let s1 = table.snapshot();
        table.register_local(Type::optional(x), sym_x, at(10));
        assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_x));
        table.rollback(s1);
        assert_eq!(table.root_owner(root_x), None);

        // Register `x` permanently, then union with earlier `a`, set int_use, bind, and
        // conflict inside a snapshot, then roll back cleanly.
        table.register_local(Type::optional(x), sym_x, at(10));
        let a = table.fresh(Kind::Any, at(1));
        table.register_local(Type::optional(a), sym_early, at(2));
        let s2 = table.snapshot();
        assert!(table.unify_use(x, a, at(11)).is_ok());
        assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_early));
        let lit = table.fresh(Kind::Int, at(12));
        assert!(table.unify_use(x, lit, at(12)).is_ok());
        assert_eq!(table.root_first_use(root_x), Some(at(12)));
        assert!(table.unify_use(x, Type::U8, at(14)).is_ok());
        assert_eq!(table.root_first_use(root_x), Some(at(14)));
        table.set_conflict(root_x, 0);
        assert_eq!(table.root_conflict(root_x), Some(0));
        assert!(table.resolve(x).holds_infer());
        table.rollback(s2);

        assert_eq!(table.root_owner(root_x).map(|o| o.name), Some(sym_x));
        assert_eq!(table.root_first_use(root_x), None);
        assert_eq!(table.root_conflict(root_x), None);
        assert!(table.unify_use(x, Type::STRING, at(20)).is_ok());
        assert_eq!(table.resolve(x), Type::STRING);
        assert_eq!(table.root_first_use(root_x), Some(at(20)));
    }

    #[test]
    fn register_local_should_walk_local_array_chain_linearly() {
        let measure = |n: usize| {
            let mut table = Table::default();
            let first = table.fresh(Kind::Int, at(0));
            let TypeKind::Infer(first_id) = first.kind() else {
                panic!("fresh variable should be an inference variable");
            };
            let sym0 = Symbol::intern("x0");
            MARK_LOCAL_STEPS.set(0);
            WALKED.set(0);
            let mut ty = first;
            table.register_local(ty, sym0, at(1));
            for i in 1..=n {
                ty = Type::array(ty);
                let sym = Symbol::intern(&format!("x{i}"));
                table.register_local(ty, sym, at(i + 1));
            }
            assert_eq!(table.root_owner(first_id.0).map(|o| o.name), Some(sym0));
            MARK_LOCAL_STEPS.get() + WALKED.get()
        };
        let (a, b, c) = (measure(40), measure(80), measure(120));
        crate::mir::tests::assert_near_linear_for("register_local steps: ", a, b, c);
    }

    #[test]
    fn substitute_root_should_visit_shared_dag_linearly() {
        let pair = |a: Type, b: Type| {
            Type::intern(TypeKind::Struct(
                tir::StructId(0),
                TypeArgs::intern(&[a, b]),
            ))
        };
        let measure = |depth: usize| {
            let mut table = Table::default();
            let leaf = table.fresh(Kind::Any, at(0));
            let TypeKind::Infer(id) = leaf.kind() else {
                panic!("fresh variable should be an inference variable");
            };
            let mut dag = leaf;
            for _ in 0..depth {
                dag = pair(dag, dag);
            }
            SUBSTITUTE_ROOT_STEPS.set(0);
            let out = table.substitute_root(dag, id.0, Type::STRING);
            assert!(!out.holds_infer());
            SUBSTITUTE_ROOT_STEPS.get()
        };
        let (a, b, c) = (measure(8), measure(12), measure(16));
        crate::mir::tests::assert_near_linear_for("substitute_root DAG steps: ", a, b, c);
    }

    #[test]
    fn find_mismatch_var_should_visit_shared_dag_linearly() {
        let pair = |a: Type, b: Type| {
            Type::intern(TypeKind::Struct(
                tir::StructId(0),
                TypeArgs::intern(&[a, b]),
            ))
        };
        let measure = |depth: usize| {
            let mut table = Table::default();
            let leaf = table.fresh(Kind::Any, at(0));
            table.register_local(leaf, Symbol::intern("p"), at(1));
            assert!(table.unify_use(leaf, Type::I64, at(2)).is_ok());
            let mut dag_a = leaf;
            let mut dag_b = Type::I64;
            for _ in 0..depth {
                dag_a = pair(dag_a, dag_a);
                dag_b = pair(dag_b, dag_b);
            }
            FIND_MISMATCH_STEPS.set(0);
            assert_eq!(table.find_mismatch_var(dag_a, dag_b), None);
            FIND_MISMATCH_STEPS.get()
        };
        let (a, b, c) = (measure(8), measure(12), measure(16));
        crate::mir::tests::assert_near_linear_for("find_mismatch_var DAG steps: ", a, b, c);
    }

    #[test]
    fn find_mismatch_var_should_find_local_root_inside_assoc_type() {
        let assoc = |base: Type, arg: Type| {
            Type::intern(TypeKind::Assoc(
                base,
                tir::InterfaceId(0),
                TypeArgs::intern(&[arg]),
                0,
            ))
        };
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        let TypeKind::Infer(id_a) = a.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let TypeKind::Infer(id_b) = b.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        table.register_local(a, Symbol::intern("a"), at(2));
        table.register_local(b, Symbol::intern("b"), at(3));
        assert!(table.unify_use(a, Type::STRING, at(4)).is_ok());
        assert!(table.unify_use(b, Type::STRING, at(5)).is_ok());

        assert_eq!(
            table.find_mismatch_var(assoc(a, Type::I64), assoc(Type::BOOL, Type::I64)),
            Some((id_a.0, Type::BOOL))
        );
        assert_eq!(
            table.find_mismatch_var(assoc(Type::I64, b), assoc(Type::I64, Type::BOOL)),
            Some((id_b.0, Type::BOOL))
        );
    }

    #[test]
    fn root_first_use_should_keep_int_use_when_bound_to_default_i64() {
        let mut table = Table::default();
        let x = table.fresh(Kind::Any, at(0));
        let TypeKind::Infer(id_x) = x.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let lit_x = table.fresh(Kind::Int, at(12));
        assert!(table.unify_use(x, lit_x, at(12)).is_ok());
        assert_eq!(table.root_first_use(id_x.0), Some(at(12)));
        assert!(table.unify_use(x, Type::I64, at(14)).is_ok());
        assert_eq!(table.root_first_use(id_x.0), Some(at(12)));

        let y = table.fresh(Kind::Any, at(20));
        let TypeKind::Infer(id_y) = y.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let lit_y = table.fresh(Kind::Int, at(22));
        assert!(table.unify_use(y, lit_y, at(22)).is_ok());
        assert!(table.unify_use(y, Type::U8, at(24)).is_ok());
        assert_eq!(table.root_first_use(id_y.0), Some(at(24)));
    }

    #[test]
    fn register_local_should_keep_earliest_owner_through_aliases_and_containers() {
        let mut table = Table::default();
        let x = table.fresh(Kind::Any, at(0));
        let TypeKind::Infer(id) = x.kind() else {
            panic!("fresh variable should be an inference variable");
        };
        let opt = Type::optional(x);
        let sym_a = Symbol::intern("a");
        let sym_b = Symbol::intern("b");
        let sym_c = Symbol::intern("c");
        table.register_local(opt, sym_a, at(10));
        table.register_local(opt, sym_b, at(20));
        table.register_local(Type::array(opt), sym_c, at(30));
        assert_eq!(table.root_owner(id.0).map(|o| o.name), Some(sym_a));
    }

    #[test]
    fn reverse_bind_should_walk_nested_locals_linearly() {
        let measure = |n: usize| {
            let mut table = Table::default();
            let mut receivers = Vec::with_capacity(n);
            for i in 0..n {
                let r = table.fresh(Kind::Any, at(i));
                let sym = Symbol::intern(&format!("r{i}"));
                table.register_local(Type::optional(r), sym, at(i));
                receivers.push(r);
            }
            let first = table.fresh(Kind::Int, at(n));
            let mut chain = Type::array(first);
            table.register_local(chain, Symbol::intern("x0"), at(n));
            for i in 1..n {
                chain = Type::array(chain);
                table.register_local(chain, Symbol::intern(&format!("x{i}")), at(n + i));
            }
            MARK_LOCAL_ENTRIES.set(0);
            MARK_LOCAL_STEPS.set(0);
            for (i, &r) in receivers.iter().enumerate().rev() {
                assert!(table.unify_use(r, chain, at(2 * n + i)).is_ok());
            }
            MARK_LOCAL_ENTRIES.get() + MARK_LOCAL_STEPS.get()
        };
        let (a, b, c) = (measure(40), measure(80), measure(120));
        crate::mir::tests::assert_near_linear_for("reverse bind steps: ", a, b, c);
    }

    #[test]
    fn find_occurs_var_should_detect_cyclic_unification() {
        let mut table = Table::default();
        let elem = table.fresh(Kind::Any, at(0));
        let arr = Type::array(elem);
        table.register_local(arr, Symbol::intern("v"), at(0));
        let err = table
            .unify_use(elem, arr, at(10))
            .expect_err("self-containing array should fail occurs check")
            .expect("occurs check should produce UseConflict");
        assert_eq!(err.at, at(10));
        assert_eq!(err.ty, arr);
        assert_eq!(table.find_occurs_var(elem, arr), Some(err.var.0));
        assert_eq!(
            table.find_occurs_var(arr, Type::array(arr)),
            Some(err.var.0)
        );
    }

    #[test]
    fn rollback_should_undo_mark_reported() {
        let mut table = Table::default();
        let elem = table.fresh(Kind::Any, at(0));
        table.register_local(Type::array(elem), Symbol::intern("v"), at(0));
        assert!(!table.reported_open(elem));
        assert!(table.holds_local_any(elem));

        let snap = table.snapshot();
        table.mark_reported(elem);
        assert!(table.reported_open(elem));
        assert!(!table.holds_local_any(elem));
        table.rollback(snap);

        assert!(!table.reported_open(elem));
        assert!(table.holds_local_any(elem));
    }

    #[test]
    fn rollback_should_undo_reported_propagated_through_bind() {
        let mut table = Table::default();
        let outer = table.fresh(Kind::Any, at(0));
        let inner = table.fresh(Kind::Any, at(1));
        table.register_local(Type::array(outer), Symbol::intern("v"), at(0));
        table.mark_reported(outer);
        assert!(table.reported_open(outer));
        assert!(!table.reported_open(inner));

        let snap = table.snapshot();
        assert!(table.unify_use(outer, Type::array(inner), at(2)).is_ok());
        assert!(table.reported_open(inner));
        table.rollback(snap);

        assert!(!table.reported_open(inner));
        assert!(table.reported_open(outer));
    }

    #[test]
    fn pair_reported_open_should_check_both_sides() {
        let mut table = Table::default();
        let left = table.fresh(Kind::Any, at(0));
        let right = table.fresh(Kind::Any, at(1));
        table.register_local(Type::optional(left), Symbol::intern("a"), at(0));
        table.register_local(Type::optional(right), Symbol::intern("b"), at(1));
        assert!(!table.pair_reported_open(left, right));

        let snap = table.snapshot();
        table.mark_reported(left);
        assert!(table.pair_reported_open(left, right));
        table.rollback(snap);

        table.mark_reported(right);
        assert!(table.pair_reported_open(left, right));
    }

    #[test]
    fn rollback_should_undo_earliest_literal() {
        let mut table = Table::default();
        let mark = table.enter_close();
        let local = table.fresh(Kind::Int, at(10));
        table.register_local(local, Symbol::intern("n"), at(10));
        table.close_held(mark);
        assert_eq!(table.closed_int_literal(local), None);

        // Adding a literal inside a snapshot restores `None` on rollback.
        let s1 = table.snapshot();
        table.literal(local, literal(at(20), 5));
        assert_eq!(
            table.closed_int_literal(local).map(|c| c.span),
            Some(at(20))
        );
        table.rollback(s1);
        assert_eq!(table.closed_int_literal(local), None);

        // Adding an earlier literal on the same root restores the previous one on rollback.
        table.literal(local, literal(at(20), 5));
        let s2 = table.snapshot();
        table.literal(local, literal(at(5), 1));
        assert_eq!(table.closed_int_literal(local).map(|c| c.span), Some(at(5)));
        table.rollback(s2);
        assert_eq!(
            table.closed_int_literal(local).map(|c| c.span),
            Some(at(20))
        );

        // Unioning with a root that holds an earlier literal restores the old earliest on rollback.
        let other = table.fresh(Kind::Int, at(2));
        table.literal(other, literal(at(2), 9));
        let s3 = table.snapshot();
        assert!(table.unify(local, other).is_some());
        assert_eq!(table.closed_int_literal(local).map(|c| c.span), Some(at(2)));
        table.rollback(s3);
        assert_eq!(
            table.closed_int_literal(local).map(|c| c.span),
            Some(at(20))
        );
    }

    #[test]
    fn written_walk_types_should_keep_open_flag_after_later_concrete_type() {
        // GIVEN a reported open `Kind::Any` variable followed by concrete `Type::I64`
        let mut table = Table::default();
        let open = table.fresh(Kind::Any, at(0));
        table.mark_reported(open);
        let mut types = [open, Type::I64];

        // WHEN `Written::walk_types` walks both types
        let written = Written::walk_types(&mut table, &mut |each| {
            for ty in &mut types {
                each(ty);
            }
        });

        // THEN `written.open` stays `true` and no duplicate unsettled error is queued
        assert!(written.open);
        assert_eq!(written.unsettled.len(), 0);
    }

    #[test]
    fn unify_use_normalizing_should_normalize_left_nested_assoc_and_match_assoc_heads() {
        // GIVEN concrete nested `Assoc` on the left, open `Assoc` pairs, and a bound infer conflict
        let mut table = Table::default();
        let box_id = tir::StructId(0);
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let assoc_i64 = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::NONE, 0));
        let left_nested = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[assoc_i64])));
        let right_plain = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[Type::I64])));

        // WHEN `unify_use_normalizing` normalizes `assoc_i64` to `Type::I64`
        // THEN left-side nested concrete `Assoc` unifies with the plain struct
        assert!(
            table
                .unify_use_normalizing(left_nested, right_plain, at(0), |ty| {
                    (ty == assoc_i64).then_some(Type::I64)
                })
                .is_ok()
        );

        // WHEN two open `Assoc` types meet without a non-`Assoc` binding, bare unification fails;
        // a sibling non-`Assoc` slot unions the bases and wakes the deferred `Assoc` pair
        let a = table.fresh(Kind::Any, at(1));
        let b = table.fresh(Kind::Any, at(2));
        let two_id = tir::StructId(1);
        let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
        let assoc_a = Type::intern(TypeKind::Assoc(a, i0, TypeArgs::NONE, 0));
        let assoc_b = Type::intern(TypeKind::Assoc(b, i0, TypeArgs::NONE, 0));
        let assoc_other_iface = Type::intern(TypeKind::Assoc(b, i1, TypeArgs::NONE, 0));
        let assoc_other_item = Type::intern(TypeKind::Assoc(b, i0, TypeArgs::NONE, 1));
        assert!(
            table
                .unify_use_normalizing(assoc_a, assoc_other_iface, at(3), |_| None)
                .is_err()
        );
        assert!(
            table
                .unify_use_normalizing(assoc_a, assoc_other_item, at(4), |_| None)
                .is_err()
        );
        assert!(
            table
                .unify_use_normalizing(assoc_a, assoc_b, at(5), |_| None)
                .is_err()
        );
        assert_ne!(table.resolve(a), table.resolve(b));
        assert!(
            table
                .unify_use_normalizing(two(a, assoc_a), two(b, assoc_b), at(6), |_| None)
                .is_ok()
        );
        assert_eq!(table.resolve(a), table.resolve(b));
        assert_eq!(table.resolve(assoc_a), table.resolve(assoc_b));

        // WHEN a bound infer variable meets a non-`Assoc` compound open type
        // THEN `unify_use_normalizing` fails directly with `UseConflict` instead of deferring
        let bound_var = table.fresh(Kind::Any, at(6));
        assert!(table.unify(bound_var, Type::I64).is_some());
        let open_elem = table.fresh(Kind::Any, at(7));
        let open_box = Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[open_elem])));
        let conflict = table
            .unify_use_normalizing(bound_var, open_box, at(8), |_| None)
            .expect_err("bound i64 variable should conflict with Box<?a>");
        assert!(
            conflict.is_some(),
            "direct mismatch should keep conflict hint from raw left variable"
        );
    }

    #[test]
    fn unify_work_item_should_report_infer_conflict_hints() {
        // GIVEN open variables where one root holds a conflict and another has kind `Any` or `Int`
        let mut table = Table::default();
        let x = table.fresh(Kind::Any, at(0));
        let y_any = table.fresh(Kind::Any, at(1));
        let y_int = table.fresh(Kind::Int, at(2));
        let x_conflict = table.fresh(Kind::Any, at(3));
        let y_conflict = table.fresh(Kind::Any, at(4));
        let root_of = |ty: Type| match ty.kind() {
            TypeKind::Infer(v) => v.0,
            _ => unreachable!("expected infer variable"),
        };
        table.set_conflict(root_of(x), 1);
        table.set_conflict(root_of(x_conflict), 2);
        table.set_conflict(root_of(y_conflict), 3);

        // WHEN unified in `unify_use`
        // THEN a conflicted `Any` unions with a clean `Any`, but conflicts with `Int` or another
        //      conflicted root in either order
        let snap = table.snapshot();
        assert!(table.unify_use(x, y_any, at(20)).is_ok());
        table.rollback(snap);

        assert!(table.unify_use(x, y_int, at(21)).is_err());
        assert!(table.unify_use(y_int, x, at(22)).is_err());
        assert!(table.unify_use(x_conflict, y_conflict, at(23)).is_err());
    }

    #[test]
    fn keep_candidate_should_keep_bindings_and_drop_candidate_bounds() {
        // GIVEN a candidate snapshot with a waiting literal check and a speculative candidate bound
        let src = "fn main() {\n    let a = 300\n}\n";
        let span = nth(src, "300", 0);
        with_checker(src, |c| {
            let var = c.table.fresh(Kind::Int, span);
            c.table.literal(var, literal(span, 300));
            let mark = c.candidate_snapshot();
            let bound = c.apply_bound(
                crate::check::interface::Bound {
                    interface: tir::InterfaceId(0),
                    args: TypeArgs::NONE,
                    at: span,
                },
                &[],
            );
            c.body.hints.candidate_bounds.push((var, bound));
            assert!(c.unify(var, Type::U8));

            // WHEN `keep_candidate` keeps the snapshot
            c.keep_candidate(mark);

            // THEN speculative `candidate_bounds` are truncated and ready table checks fire
            assert_eq!(c.body.hints.candidate_bounds.len(), mark.bounds);
            let reported: Vec<Code> = c.diagnostics.iter().map(Diagnostic::code).collect();
            assert_eq!(reported, [Code::IntegerDoesNotFit]);
        });
    }

    #[test]
    fn table_held_contains_span_should_match_enclosing_entries_only() {
        let mut table = Table::default();
        assert!(!table.held_contains_span(Span::new(10, 20)));

        let dummy = Ok(tir::Expr::new(
            ExprKind::Int(1),
            Type::I64,
            Span::new(10, 20),
        ));
        table.hold(Span::new(10, 20), Type::I64, dummy);

        assert!(table.held_contains_span(Span::new(10, 20)));
        assert!(table.held_contains_span(Span::new(12, 18)));
        assert!(table.held_contains_span(Span::new(10, 15)));
        assert!(table.held_contains_span(Span::new(15, 20)));
        assert!(!table.held_contains_span(Span::new(0, 9)));
        assert!(!table.held_contains_span(Span::new(21, 30)));
        assert!(!table.held_contains_span(Span::new(9, 20)));
        assert!(!table.held_contains_span(Span::new(10, 21)));
        assert!(!table.held_contains_span(Span::new(5, 25)));
    }

    #[test]
    fn unify_use_normalizing_should_not_drop_deferred_assoc_when_sibling_progresses() {
        let triple_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
        let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let triple =
            |x, y, z| Type::intern(TypeKind::Struct(triple_id, TypeArgs::intern(&[x, y, z])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        // Slot order puts `(?U.Item, bool)` on `work` above `(?T, A)` so pass 1 defers it.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(0));
        let u = table.fresh(Kind::Any, at(1));
        let left = triple(t, assoc(t, i0), assoc(u, i0));
        let right = triple(a_ty, Type::STRING, Type::BOOL);
        let norm_a_str = |ty: Type| (ty == assoc(a_ty, i0)).then_some(Type::STRING);
        assert!(
            table
                .unify_use_normalizing(left, right, at(2), norm_a_str)
                .is_err(),
            "unbound sibling assoc must fail when another assoc progresses"
        );

        // Pass 1 defers `(?U.Item, bool)` before `(?T, A)`, and retry 1 pops it before `?U` binds.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(10));
        let u = table.fresh(Kind::Any, at(11));
        let left = triple(t, assoc(u, i0), assoc(t, i0));
        let right = triple(a_ty, Type::BOOL, boxed(u));
        let norm_chain = |ty: Type| {
            if ty == assoc(a_ty, i0) {
                Some(boxed(b_ty))
            } else if ty == assoc(b_ty, i0) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(12), norm_chain)
                .is_err(),
            "multi-pass chained assoc mismatch must fail after second pass binds ?U"
        );

        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(20));
        let u = table.fresh(Kind::Any, at(21));
        let left = triple(t, assoc(u, i0), assoc(t, i0));
        let right = triple(a_ty, Type::STRING, boxed(u));
        assert!(
            table
                .unify_use_normalizing(left, right, at(22), norm_chain)
                .is_ok(),
            "multi-pass chained assoc match must succeed"
        );
        assert_eq!(table.resolve(u), b_ty);

        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(30));
        let u = table.fresh(Kind::Any, at(31));
        let v = table.fresh(Kind::Any, at(32));
        let left = triple(t, assoc(t, i0), assoc(u, i0));
        let right = triple(a_ty, Type::STRING, assoc(v, i1));
        assert!(
            table
                .unify_use_normalizing(left, right, at(33), norm_a_str)
                .is_err(),
            "different-head unbound sibling assoc pair must fail after sibling progress"
        );
    }

    #[test]
    fn unify_use_normalizing_should_keep_assoc_forward_reversed_and_matching_head_controls() {
        let two_id = tir::StructId(0);
        let triple_id = tir::StructId(1);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
        let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
        let triple =
            |x, y, z| Type::intern(TypeKind::Struct(triple_id, TypeArgs::intern(&[x, y, z])));
        let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        // Single-projection forward, unchanged.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(0));
        let norm_a_str = |ty: Type| (ty == assoc(a_ty, i0)).then_some(Type::STRING);
        let fwd = table.unify_use_normalizing(
            two(t, assoc(t, i0)),
            two(a_ty, Type::STRING),
            at(1),
            norm_a_str,
        );
        assert!(fwd.is_ok());
        assert_eq!(table.resolve(t), a_ty);

        // Single-projection reversed, unchanged.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(10));
        let rev = table.unify_use_normalizing(
            two(assoc(t, i0), t),
            two(Type::STRING, a_ty),
            at(11),
            norm_a_str,
        );
        assert!(rev.is_ok());
        assert_eq!(table.resolve(t), a_ty);

        // Bare duplicate matching-head `Assoc` pairs fail; a sibling base slot wakes both.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(20));
        let u = table.fresh(Kind::Any, at(21));
        let bare = table.unify_use_normalizing(
            two(assoc(t, i0), assoc(t, i0)),
            two(assoc(u, i0), assoc(u, i0)),
            at(22),
            |_| None,
        );
        assert!(bare.is_err());
        assert_ne!(table.resolve(t), table.resolve(u));
        let with_base = table.unify_use_normalizing(
            triple(t, assoc(t, i0), assoc(t, i0)),
            triple(u, assoc(u, i0), assoc(u, i0)),
            at(23),
            |_| None,
        );
        assert!(with_base.is_ok());
        assert_eq!(table.resolve(t), table.resolve(u));
        assert_eq!(table.resolve(assoc(t, i0)), table.resolve(assoc(u, i0)));

        // Bound different-head assoc mismatch and match, unchanged.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(30));
        let u = table.fresh(Kind::Any, at(31));
        let norm_mismatch = |ty: Type| {
            if ty == assoc(a_ty, i0) {
                Some(Type::STRING)
            } else if ty == assoc(b_ty, i1) {
                Some(Type::BOOL)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(
                    triple(t, u, assoc(t, i0)),
                    triple(a_ty, b_ty, assoc(u, i1)),
                    at(32),
                    norm_mismatch,
                )
                .is_err()
        );

        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(40));
        let u = table.fresh(Kind::Any, at(41));
        let norm_match = |ty: Type| {
            if ty == assoc(a_ty, i0) || ty == assoc(b_ty, i1) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(
                    triple(t, u, assoc(t, i0)),
                    triple(a_ty, b_ty, assoc(u, i1)),
                    at(42),
                    norm_match,
                )
                .is_ok()
        );
        assert_eq!(table.resolve(t), a_ty);
        assert_eq!(table.resolve(u), b_ty);
    }

    #[test]
    fn unify_use_normalizing_should_not_treat_assoc_as_injective() {
        let two_id = tir::StructId(0);
        let wrap_id = tir::StructId(1);
        let i0 = tir::InterfaceId(0);
        let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
        let wrap = |x| Type::intern(TypeKind::Struct(wrap_id, TypeArgs::intern(&[x])));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));

        // Bare matching-head open `Assoc` pairs must fail and keep both variables separate.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        assert!(
            table
                .unify_use_normalizing(assoc(a), assoc(b), at(2), |_| None)
                .is_err(),
            "bare matching-head Assoc pair must not unify injectively"
        );
        assert_ne!(table.resolve(a), table.resolve(b));

        // Bare open `Assoc` against symbolic `Param(U).Item` must fail and leave `?a` open.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(10));
        assert!(
            table
                .unify_use_normalizing(assoc(a), assoc(param_u), at(11), |_| None)
                .is_err(),
            "bare Assoc against symbolic param Assoc must not bind base"
        );
        assert_eq!(table.resolve(a), a);

        // Forwarding conformance `Wrap<U>.Item = U.Item` must wait for `(?t, Wrap<U>)` before
        // normalizing `?t.Item`.
        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(20));
        let wrapped_u = wrap(param_u);
        let norm_forward = |ty: Type| (ty == assoc(wrapped_u)).then_some(assoc(param_u));
        assert!(
            table
                .unify_use_normalizing(
                    two(t, assoc(t)),
                    two(wrapped_u, assoc(param_u)),
                    at(21),
                    norm_forward,
                )
                .is_ok(),
            "forwarding Assoc conformance must succeed regardless of slot order"
        );
        assert_eq!(table.resolve(t), wrapped_u);

        // Non-`Assoc` slot still binds `?a` to `?b` or `Param(U)` so sibling `Assoc` unifies.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(30));
        let b = table.fresh(Kind::Any, at(31));
        assert!(
            table
                .unify_use_normalizing(two(a, assoc(a)), two(b, assoc(b)), at(32), |_| None)
                .is_ok()
        );
        assert_eq!(table.resolve(a), table.resolve(b));

        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(40));
        assert!(
            table
                .unify_use_normalizing(
                    two(a, assoc(a)),
                    two(param_u, assoc(param_u)),
                    at(41),
                    |_| None,
                )
                .is_ok()
        );
        assert_eq!(table.resolve(a), param_u);
    }

    #[test]
    fn unify_assoc_steps_should_scale_linearly_on_alternating_assoc_chain() {
        // Place `(?t_0, S_0)` at slot 0, even steps ascending, and odd steps descending so a
        // full-queue retry loop resolves only one step per pass.
        let measure = |k: usize, valid: bool| {
            let tuple_id = tir::StructId(0);
            let box_id = tir::StructId(1);
            let i0 = tir::InterfaceId(0);
            let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
            let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
            let s_ty =
                |idx: usize| Type::intern(TypeKind::Struct(tir::StructId(idx + 2), TypeArgs::NONE));

            let mut table = Table::default();
            let vars: Vec<Type> = (0..k).map(|i| table.fresh(Kind::Any, at(i))).collect();
            let mut left_slots = Vec::with_capacity(k + 1);
            let mut right_slots = Vec::with_capacity(k + 1);

            left_slots.push(vars[0]);
            right_slots.push(s_ty(0));

            let push_step = |step: usize, left: &mut Vec<Type>, right: &mut Vec<Type>| {
                left.push(assoc(vars[step - 1]));
                if step == k {
                    right.push(if valid { Type::STRING } else { Type::BOOL });
                } else {
                    right.push(boxed(vars[step]));
                }
            };
            for step in (2..=k).step_by(2) {
                push_step(step, &mut left_slots, &mut right_slots);
            }
            for step in (1..k).step_by(2).rev() {
                push_step(step, &mut left_slots, &mut right_slots);
            }

            let left = Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(&left_slots)));
            let right = Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(&right_slots)));
            let mut map = FxHashMap::default();
            for step in 1..k {
                map.insert(assoc(s_ty(step - 1)), boxed(s_ty(step)));
            }
            map.insert(assoc(s_ty(k - 1)), Type::STRING);

            UNIFY_ASSOC_STEPS.set(0);
            let result =
                table.unify_use_normalizing(left, right, at(k), |ty| map.get(&ty).copied());
            assert_eq!(result.is_ok(), valid);
            if valid {
                assert_eq!(table.resolve(vars[k - 1]), s_ty(k - 1));
            }
            UNIFY_ASSOC_STEPS.get()
        };

        let (v20, v40, v60) = (measure(20, true), measure(40, true), measure(60, true));
        crate::mir::tests::assert_near_linear_for(
            "alternating assoc chain (valid): ",
            v20,
            v40,
            v60,
        );

        let (m20, m40, m60) = (measure(20, false), measure(40, false), measure(60, false));
        crate::mir::tests::assert_near_linear_for(
            "alternating assoc chain (late mismatch): ",
            m20,
            m40,
            m60,
        );
    }

    #[test]
    fn unify_use_should_resolve_reversed_open_assoc_pairs() {
        // Reversed slot order pops `(?a, ?b)` before `(?a.Item, ?b.Item)` so `normalize_assoc_side`
        // must return `resolved` when `normalize` returns `None`.
        let rev_id = tir::StructId(0);
        let i0 = tir::InterfaceId(0);
        let rev = |b, a| Type::intern(TypeKind::Struct(rev_id, TypeArgs::intern(&[b, a])));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));

        let mut table = Table::default();
        let t = table.fresh(Kind::Any, at(0));
        assert!(
            table
                .unify_use(rev(assoc(t), t), rev(assoc(param_u), param_u), at(1))
                .is_ok()
        );
        assert_eq!(table.resolve(t), param_u);

        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(10));
        let b = table.fresh(Kind::Any, at(11));
        assert!(
            table
                .unify_use(rev(assoc(a), a), rev(assoc(b), b), at(12))
                .is_ok()
        );
        assert_eq!(table.resolve(a), table.resolve(b));
        assert_eq!(table.resolve(assoc(a)), table.resolve(assoc(b)));
    }

    #[test]
    fn unify_use_normalizing_should_forward_open_roots_on_multi_root_same_batch_bind() {
        // Pass 1 binds `?r = i64` first and `?t = Box<?u>` second in the same log batch while
        // slot 0 waits on both `?t` and `?r`; `?u` must still receive slot 0 for pass 2.
        let tuple_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
        let d_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc_param =
            |base, arg| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::intern(&[arg]), 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        for (target, want_ok) in [(Type::STRING, true), (Type::BOOL, false)] {
            let mut table = Table::default();
            let t = table.fresh(Kind::Any, at(0));
            let r = table.fresh(Kind::Any, at(1));
            let u = table.fresh(Kind::Any, at(2));
            let d = table.fresh(Kind::Any, at(3));
            // LIFO pops right-to-left: defer slot 0 (`?t`, `?r`), defer slot 1 (`?d`), then bind
            // `?r = i64`, `?t = Box<?u>`, and `?d = D` in one pass.
            let left = tuple(&[d, t, r, assoc1(d), assoc_param(t, r)]);
            let right = tuple(&[d_ty, boxed(u), Type::I64, boxed(u), target]);
            let norm = |ty: Type| {
                if ty == assoc1(d_ty) {
                    Some(boxed(a_ty))
                } else if ty == assoc_param(boxed(a_ty), Type::I64) {
                    Some(Type::STRING)
                } else {
                    None
                }
            };
            let res = table.unify_use_normalizing(left, right, at(10), norm);
            assert_eq!(res.is_ok(), want_ok);
            if want_ok {
                assert_eq!(table.resolve(u), a_ty);
                assert_eq!(table.resolve(t), boxed(a_ty));
                assert_eq!(table.resolve(r), Type::I64);
            }
        }
    }

    #[test]
    fn unify_use_normalizing_should_reregister_when_assoc_normalizes_to_second_assoc() {
        // When an `Assoc` normalizes to a second open `Assoc(?u, I1)`, `defer_assoc` must
        // register the reused slot on `?u` because `(left, right) != raw`.
        let tuple_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
        let b_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let d_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        for (target, want_ok) in [(Type::STRING, true), (Type::BOOL, false)] {
            let mut table = Table::default();
            let t = table.fresh(Kind::Any, at(0));
            let u = table.fresh(Kind::Any, at(1));
            let d = table.fresh(Kind::Any, at(2));
            let left = tuple(&[d, t, assoc1(d), assoc0(t)]);
            let right = tuple(&[d_ty, a_ty, boxed(u), target]);
            let norm = |ty: Type| {
                if ty == assoc0(a_ty) {
                    Some(assoc1(u))
                } else if ty == assoc1(d_ty) {
                    Some(boxed(b_ty))
                } else if ty == assoc1(b_ty) {
                    Some(Type::STRING)
                } else {
                    None
                }
            };
            let res = table.unify_use_normalizing(left, right, at(10), norm);
            assert_eq!(res.is_ok(), want_ok);
            if want_ok {
                assert_eq!(table.resolve(u), b_ty);
            }
        }
    }

    #[test]
    fn unify_use_normalizing_should_merge_waiters_across_union_sizes_and_chains() {
        // Union a smaller-rank variable with two waiters into a larger-rank variable with zero
        // waiters so `child_set.len() > parent_set.len()`, and chain unions before binding.
        let tuple_id = tir::StructId(0);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        let mut table = Table::default();
        let child = table.fresh(Kind::Any, at(0));
        let parent = table.fresh(Kind::Any, at(1));
        let pad = table.fresh(Kind::Any, at(2));
        // Grow `parent` to size 2 so `union(child, parent)` keeps `parent` as root.
        assert!(table.unify(parent, pad).is_some());
        let int_var = table.fresh(Kind::Int, at(3));
        // LIFO pops right-to-left: defer two `Assoc(child, ..)` slots (including `Kind::Int`),
        // union `child` into `parent`, then bind `parent = A`.
        let left = tuple(&[parent, child, int_var, assoc(child, i0)]);
        let right = tuple(&[a_ty, parent, assoc(child, i1), Type::STRING]);
        let norm = |ty: Type| {
            if ty == assoc(a_ty, i0) {
                Some(Type::STRING)
            } else if ty == assoc(a_ty, i1) {
                Some(Type::I64)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(10), norm)
                .is_ok()
        );
        assert_eq!(table.resolve(child), a_ty);
        assert_eq!(table.resolve(int_var), Type::I64);

        // Chained union `?x -> ?y -> ?z` followed by `?z = A` in one pass wakes `?x.Item`.
        let mut table = Table::default();
        let x = table.fresh(Kind::Any, at(20));
        let y = table.fresh(Kind::Any, at(21));
        let z = table.fresh(Kind::Any, at(22));
        let left = tuple(&[z, y, x, assoc(x, i0)]);
        let right = tuple(&[a_ty, z, y, Type::STRING]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(30), norm)
                .is_ok()
        );
        assert_eq!(table.resolve(x), a_ty);

        // Disjoint waiters on both sides of a union merge without waking until the root binds.
        let mut table = Table::default();
        let lhs = table.fresh(Kind::Any, at(40));
        let rhs = table.fresh(Kind::Any, at(41));
        let left = tuple(&[rhs, lhs, assoc(rhs, i1), assoc(lhs, i0)]);
        let right = tuple(&[a_ty, rhs, Type::I64, Type::STRING]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(50), norm)
                .is_ok()
        );
        assert_eq!(table.resolve(lhs), a_ty);
        // Reject when the merged child waiter disagrees after the parent root binds.
        let mut table = Table::default();
        let lhs = table.fresh(Kind::Any, at(60));
        let rhs = table.fresh(Kind::Any, at(61));
        let left = tuple(&[rhs, lhs, assoc(rhs, i1), assoc(lhs, i0)]);
        let right = tuple(&[a_ty, rhs, Type::I64, Type::BOOL]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(70), norm)
                .is_err()
        );
    }

    #[test]
    fn unify_use_normalizing_should_ignore_settled_tombstones_on_bind_and_union() {
        // Slot 0 settles in pass 2 while pass 2 binds or unions another root that lists slot 0.
        // This covers both tombstone checks (`deferred[idx].is_none()`).
        let tuple_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let two_id = tir::StructId(2);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let d_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let two = |x, y| Type::intern(TypeKind::Struct(two_id, TypeArgs::intern(&[x, y])));
        let assoc_args = |base, args: &[Type]| {
            Type::intern(TypeKind::Assoc(base, i0, TypeArgs::intern(args), 0))
        };
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        // Tombstone on `Undo::Bind`: slot 0 settles via `?base = A`, then slot 1 binds `?arg`.
        let mut table = Table::default();
        let base = table.fresh(Kind::Any, at(0));
        let arg = table.fresh(Kind::Any, at(1));
        let trigger = table.fresh(Kind::Any, at(2));
        let left = tuple(&[trigger, base, assoc1(trigger), assoc_args(base, &[arg])]);
        let right = tuple(&[d_ty, a_ty, boxed(arg), Type::STRING]);
        let norm_bind = |ty: Type| match ty.kind() {
            TypeKind::Assoc(b, iface, _, 0) if b == a_ty && iface == i0 => Some(Type::STRING),
            TypeKind::Assoc(b, iface, _, 0) if b == d_ty && iface == i1 => Some(boxed(Type::I64)),
            _ => None,
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(10), norm_bind)
                .is_ok()
        );
        assert_eq!(table.resolve(arg), Type::I64);

        // Tombstone on `Undo::Union`: slot 0 settles via `?base = A`, then slot 1 unions `?lhs`
        // and `?rhs`, which both still hold tombstoned slot 0 in `waiting`.
        let mut table = Table::default();
        let base = table.fresh(Kind::Any, at(20));
        let lhs = table.fresh(Kind::Any, at(21));
        let rhs = table.fresh(Kind::Any, at(22));
        let trigger = table.fresh(Kind::Any, at(23));
        let left = tuple(&[
            trigger,
            base,
            assoc1(trigger),
            assoc_args(base, &[lhs, rhs]),
        ]);
        let right = tuple(&[d_ty, a_ty, two(lhs, rhs), Type::STRING]);
        let norm_union = |ty: Type| match ty.kind() {
            TypeKind::Assoc(b, iface, _, 0) if b == a_ty && iface == i0 => Some(Type::STRING),
            TypeKind::Assoc(b, iface, _, 0) if b == d_ty && iface == i1 => Some(two(lhs, lhs)),
            _ => None,
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(30), norm_union)
                .is_ok()
        );
        assert_eq!(table.resolve(lhs), table.resolve(rhs));
    }

    #[test]
    fn unify_wake_steps_should_scale_linearly_on_shared_root_bound_to_multi_root_type() {
        // GIVEN `m` deferred waiters sharing `?root.Item` where `?root` binds to `_Big<?u_0..u_m>`
        // WHEN checked both with 1-pass settlement and with pass-2 binding of all `u_j`
        // THEN `UNIFY_WAKE_STEPS` scales linearly in `m`
        let big_id = tir::StructId(0);
        let lots_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let i0 = tir::InterfaceId(0);
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let big = |xs: &[Type]| Type::intern(TypeKind::Struct(big_id, TypeArgs::intern(xs)));
        let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));

        let measure = |m: usize, bind_children: bool| -> usize {
            let mut table = Table::default();
            let root = table.fresh(Kind::Any, at(0));
            let child_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(j + 1))).collect();
            let value_vars: Vec<Type> = (0..m)
                .map(|j| table.fresh(Kind::Any, at(m + j + 1)))
                .collect();
            let big_open = big(&child_vars);
            let big_closed = big(&vec![Type::I64; m]);
            let trigger_slot = assoc(root);

            let mut left_fields = Vec::with_capacity(m + 2);
            let mut right_fields = Vec::with_capacity(m + 2);
            // Slot 0 pops last (LIFO), binding `?root` after all `m` waiters defer.
            left_fields.push(root);
            right_fields.push(big_open);
            if bind_children {
                // One extra slot binds all `u_j = i64` once `trigger` wakes on pass 2.
                let gate = table.fresh(Kind::Any, at(2 * m + 1));
                let gate_id = tir::InterfaceId(1);
                let gate_assoc = Type::intern(TypeKind::Assoc(gate, gate_id, TypeArgs::NONE, 0));
                left_fields.push(gate);
                right_fields.push(Type::I64);
                left_fields.push(gate_assoc);
                right_fields.push(big_open);
            }
            for &val in &value_vars {
                left_fields.push(trigger_slot);
                right_fields.push(boxed(val));
            }
            let left = lots(&left_fields);
            let right = lots(&right_fields);
            let gate_assoc_i64 = Type::intern(TypeKind::Assoc(
                Type::I64,
                tir::InterfaceId(1),
                TypeArgs::NONE,
                0,
            ));

            UNIFY_WAKE_STEPS.set(0);
            let result = table.unify_use_normalizing(left, right, at(3 * m), |ty| {
                if ty == gate_assoc_i64 {
                    Some(big_closed)
                } else if bind_children {
                    (ty == assoc(big_closed)).then_some(boxed(Type::I64))
                } else {
                    (ty == assoc(big_open)).then_some(boxed(Type::I64))
                }
            });
            assert!(result.is_ok(), "m={m}, bind_children={bind_children}");
            assert_eq!(table.resolve(value_vars[m - 1]), Type::I64);
            UNIFY_WAKE_STEPS.get()
        };

        let (n20, n40, n60) = (measure(20, false), measure(40, false), measure(60, false));
        crate::mir::tests::assert_near_linear_for(
            "shared root multi-root bind (1-pass): ",
            n20,
            n40,
            n60,
        );
        let (b20, b40, b60) = (measure(20, true), measure(40, true), measure(60, true));
        crate::mir::tests::assert_near_linear_for(
            "shared root multi-root bind (2-pass): ",
            b20,
            b40,
            b60,
        );
    }

    #[test]
    fn wake_deferred_assoc_should_merge_smaller_waiter_set_into_larger() {
        // GIVEN `parent` (size 1, 1 deferred key) and `child` (size 1, 20 deferred keys)
        // WHEN `unify_use_normalizing` unions `(parent, child)` so `parent` stays the union root
        // THEN `wake_deferred_assoc` iterates only the smaller 1-key set instead of the 20-key set
        let tuple_id = tir::StructId(0);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let assoc_i = |base, iface| {
            Type::intern(TypeKind::Assoc(
                base,
                tir::InterfaceId(iface),
                TypeArgs::NONE,
                0,
            ))
        };

        let mut table = Table::default();
        let parent = table.fresh(Kind::Any, at(0));
        let child = table.fresh(Kind::Any, at(1));
        let child_keys = 20usize;

        let mut left_fields = Vec::with_capacity(child_keys + 2);
        let mut right_fields = Vec::with_capacity(child_keys + 2);
        // Slot 0 pops last (LIFO), unioning `(parent, child)` after all 21 keys defer.
        left_fields.push(parent);
        right_fields.push(child);
        left_fields.push(assoc_i(parent, 0));
        right_fields.push(Type::I64);
        for k in 1..=child_keys {
            left_fields.push(assoc_i(child, k));
            right_fields.push(Type::I64);
        }
        let left = tuple(&left_fields);
        let right = tuple(&right_fields);

        UNIFY_WAKE_STEPS.set(0);
        let result = table.unify_use_normalizing(left, right, at(100), |_| None);
        assert!(result.is_err());
        // 21 defer registrations + 1 union move + 1 Phase 2 visit of the moved parent.
        assert_eq!(UNIFY_WAKE_STEPS.get(), child_keys + 3);
    }

    #[test]
    fn unify_pairs_should_reject_failed_bind_immediately_when_not_open_assoc() {
        // GIVEN a failed `bind` on a non-`Assoc` open type ahead of a second conflict
        // WHEN `unify_use_normalizing` runs with the variable on the left and on the right
        // THEN each call fails immediately on the first pair instead of deferring it
        let pair_id = tir::StructId(0);
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));

        let mut left_table = Table::default();
        let int1 = left_table.fresh(Kind::Int, at(0));
        let int2 = left_table.fresh(Kind::Int, at(1));
        let any_elem = left_table.fresh(Kind::Any, at(2));
        let open_arr = Type::array(any_elem);
        let TypeKind::Infer(int1_var) = int1.kind() else {
            panic!("expected infer var");
        };
        let err = left_table
            .unify_use_normalizing(
                pair(int2, int1),
                pair(Type::STRING, open_arr),
                at(10),
                |_| None,
            )
            .expect_err("`?int = [?any]` should fail immediately");
        assert_eq!(err.map(|c| (c.var, c.ty)), Some((int1_var, open_arr)));

        let mut right_table = Table::default();
        let r_int1 = right_table.fresh(Kind::Int, at(20));
        let r_int2 = right_table.fresh(Kind::Int, at(21));
        let r_any_elem = right_table.fresh(Kind::Any, at(22));
        let r_open_arr = Type::array(r_any_elem);
        let TypeKind::Infer(r_int1_var) = r_int1.kind() else {
            panic!("expected infer var");
        };
        let err = right_table
            .unify_use_normalizing(
                pair(Type::STRING, r_open_arr),
                pair(r_int2, r_int1),
                at(30),
                |_| None,
            )
            .expect_err("`[?any] = ?int` should fail immediately");
        assert_eq!(err.map(|c| (c.var, c.ty)), Some((r_int1_var, r_open_arr)));
    }

    #[test]
    fn unify_wake_steps_should_scale_linearly_on_staggered_shared_assoc_waves() {
        // `k` copies of `Wide<?t_0..t_{k-1}>.Item` paired with `bool` beside a `k`-wave chain
        // binding one `?t_j` per wave.
        let wide_id = tir::StructId(0);
        let lots_id = tir::StructId(1);
        let pair_id = tir::StructId(2);
        let i_wide = tir::InterfaceId(0);
        let i_chain = tir::InterfaceId(1);
        let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
        let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let tag = |j: usize| Type::intern(TypeKind::Struct(tir::StructId(10 + j), TypeArgs::NONE));
        let assoc = |base, iface| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        let measure = |k: usize| -> (usize, usize) {
            let mut table = Table::default();
            let t_vars: Vec<Type> = (0..k).map(|j| table.fresh(Kind::Any, at(j))).collect();
            let c_vars: Vec<Type> = (0..k).map(|j| table.fresh(Kind::Any, at(k + j))).collect();
            let wide_open = wide(&t_vars);
            let wide_closed = wide(&vec![Type::I64; k]);
            let shared_assoc = assoc(wide_open, i_wide);

            let mut left_fields = Vec::with_capacity(2 * k + 1);
            let mut right_fields = Vec::with_capacity(2 * k + 1);
            // Index 0 pops last (LIFO), binding `?c_0 = Tag(0)` after every waiter defers.
            left_fields.push(c_vars[0]);
            right_fields.push(tag(0));
            for j in 0..k {
                left_fields.push(assoc(c_vars[j], i_chain));
                if j + 1 < k {
                    right_fields.push(pair(t_vars[j], c_vars[j + 1]));
                } else {
                    right_fields.push(pair(t_vars[j], Type::I64));
                }
            }
            for _ in 0..k {
                left_fields.push(shared_assoc);
                right_fields.push(Type::BOOL);
            }
            let left = lots(&left_fields);
            let right = lots(&right_fields);

            UNIFY_WAKE_STEPS.set(0);
            UNIFY_ASSOC_STEPS.set(0);
            let res = table.unify_use_normalizing(left, right, at(3 * k), |ty| {
                if ty == assoc(wide_closed, i_wide) {
                    return Some(Type::BOOL);
                }
                if let TypeKind::Assoc(base, iface, _, 0) = ty.kind()
                    && iface == i_chain
                    && let TypeKind::Struct(tir::StructId(id), _) = base.kind()
                    && id >= 10
                    && id - 10 < k
                {
                    let j = id - 10;
                    return Some(if j + 1 < k {
                        pair(Type::I64, tag(j + 1))
                    } else {
                        pair(Type::I64, Type::I64)
                    });
                }
                None
            });
            assert!(res.is_ok(), "k={k}: {res:?}");
            assert_eq!(table.resolve(t_vars[k - 1]), Type::I64);
            (UNIFY_WAKE_STEPS.get(), UNIFY_ASSOC_STEPS.get())
        };

        let ((w20, a20), (w40, a40), (w60, a60)) = (measure(20), measure(40), measure(60));
        crate::mir::tests::assert_near_linear_for(
            "staggered shared assoc waves (wake): ",
            w20,
            w40,
            w60,
        );
        crate::mir::tests::assert_near_linear_for(
            "staggered shared assoc waves (assoc): ",
            a20,
            a40,
            a60,
        );
    }

    #[test]
    fn unify_wake_steps_should_scale_linearly_on_distinct_assocs_sharing_multi_root_base() {
        // `m` distinct associated items `0..m` sharing one `Big<?u_0..u_{m-1}>` base, measured
        // under both 1-pass batch binding and `m`-wave staggered binding.
        let big_id = tir::StructId(0);
        let lots_id = tir::StructId(1);
        let pair_id = tir::StructId(2);
        let i_big = tir::InterfaceId(0);
        let i_chain = tir::InterfaceId(1);
        let big = |xs: &[Type]| Type::intern(TypeKind::Struct(big_id, TypeArgs::intern(xs)));
        let lots = |xs: &[Type]| Type::intern(TypeKind::Struct(lots_id, TypeArgs::intern(xs)));
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let tag = |j: usize| Type::intern(TypeKind::Struct(tir::StructId(10 + j), TypeArgs::NONE));
        let assoc_k = |base, k: u32| Type::intern(TypeKind::Assoc(base, i_big, TypeArgs::NONE, k));
        let assoc_chain = |base| Type::intern(TypeKind::Assoc(base, i_chain, TypeArgs::NONE, 0));

        let measure = |m: usize, staggered: bool| -> usize {
            let mut table = Table::default();
            let u_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(j))).collect();
            let big_open = big(&u_vars);
            let big_closed = big(&vec![Type::I64; m]);

            let mut left_fields = Vec::with_capacity(2 * m + 1);
            let mut right_fields = Vec::with_capacity(2 * m + 1);
            if staggered {
                let c_vars: Vec<Type> = (0..m).map(|j| table.fresh(Kind::Any, at(m + j))).collect();
                left_fields.push(c_vars[0]);
                right_fields.push(tag(0));
                for j in 0..m {
                    left_fields.push(assoc_chain(c_vars[j]));
                    if j + 1 < m {
                        right_fields.push(pair(u_vars[j], c_vars[j + 1]));
                    } else {
                        right_fields.push(pair(u_vars[j], Type::I64));
                    }
                }
            } else {
                for &u in &u_vars {
                    left_fields.push(u);
                    right_fields.push(Type::I64);
                }
            }
            for item in 0..m {
                left_fields.push(assoc_k(big_open, u32::try_from(item).unwrap()));
                right_fields.push(Type::BOOL);
            }
            let left = lots(&left_fields);
            let right = lots(&right_fields);

            UNIFY_WAKE_STEPS.set(0);
            let res = table.unify_use_normalizing(left, right, at(3 * m), |ty| {
                if let TypeKind::Assoc(base, iface, _, _) = ty.kind() {
                    if iface == i_big && base == big_closed {
                        return Some(Type::BOOL);
                    }
                    if iface == i_chain
                        && let TypeKind::Struct(tir::StructId(id), _) = base.kind()
                        && id >= 10
                        && id - 10 < m
                    {
                        let j = id - 10;
                        return Some(if j + 1 < m {
                            pair(Type::I64, tag(j + 1))
                        } else {
                            pair(Type::I64, Type::I64)
                        });
                    }
                }
                None
            });
            assert!(res.is_ok(), "m={m}, staggered={staggered}: {res:?}");
            assert_eq!(table.resolve(u_vars[m - 1]), Type::I64);
            UNIFY_WAKE_STEPS.get()
        };

        let (b20, b40, b60) = (measure(20, false), measure(40, false), measure(60, false));
        crate::mir::tests::assert_near_linear_for(
            "distinct assocs sharing multi-root base (batch): ",
            b20,
            b40,
            b60,
        );
        let (s20, s40, s60) = (measure(20, true), measure(40, true), measure(60, true));
        crate::mir::tests::assert_near_linear_for(
            "distinct assocs sharing multi-root base (staggered): ",
            s20,
            s40,
            s60,
        );
    }

    #[test]
    fn unify_use_normalizing_should_resolve_prebound_closed_assoc_returned_by_normalize() {
        // When `normalize` returns `Assoc(?u, I1)` and `?u` is already bound to closed `B`,
        // `normalize_assoc_side` must loop until it resolves `?u` and normalizes `Assoc(B, I1)`.
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
        let b_ty = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        let mut table = Table::default();
        let u = table.fresh(Kind::Any, at(0));
        assert!(table.unify(u, b_ty).is_some());
        let norm = |ty: Type| {
            if ty == assoc0(a_ty) {
                Some(assoc1(u))
            } else if ty == assoc1(b_ty) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(assoc0(a_ty), Type::STRING, at(1), norm)
                .is_ok()
        );
    }

    #[test]
    fn drop_held_ranges_should_drop_disjoint_ranges_and_keep_gaps_and_tail() {
        let mut table = Table::default();
        assert!(table.drop_held_ranges(&[]).is_empty());

        for i in 0..6usize {
            let span = Span::new(i * 10, i * 10 + 5);
            table.hold(
                span,
                Type::I64,
                Ok(tir::Expr::placeholder(Type::I64, span, false, false)),
            );
        }
        // Drop [1..2] and [3..4], keeping prefix [0], gap [2], and two tail entries [4, 5].
        DROP_HELD_STEPS.set(0);
        let dropped = table.drop_held_ranges(&[1..2, 3..4]);
        assert_eq!(DROP_HELD_STEPS.get(), 5);
        assert_eq!(
            dropped.iter().map(|h| h.at.start()).collect::<Vec<_>>(),
            vec![10, 30]
        );
        assert_eq!(
            table.held.iter().map(|h| h.at.start()).collect::<Vec<_>>(),
            vec![0, 20, 40, 50]
        );
    }

    #[test]
    fn unify_use_normalizing_should_handle_prebound_open_and_duplicate_dag_children() {
        let tuple_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let b_ty = Type::intern(TypeKind::Struct(tir::StructId(4), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        // 1. Pre-bound open `?u = Box<?v>` returned by `normalize`: `?v = B` must wake `Assoc`.
        let mut table = Table::default();
        let outer = table.fresh(Kind::Any, at(0));
        let inner = table.fresh(Kind::Any, at(1));
        assert!(table.unify(outer, boxed(inner)).is_some());
        let left = tuple(&[inner, assoc0(a_ty)]);
        let right = tuple(&[b_ty, Type::STRING]);
        let norm_prebound = |ty: Type| {
            if ty == assoc0(a_ty) {
                Some(assoc1(outer))
            } else if ty == assoc1(boxed(b_ty)) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(2), norm_prebound)
                .is_ok()
        );
        assert_eq!(table.resolve(inner), b_ty);

        // 2. Duplicate `Infer` child `Pair<?x, ?x>`, duplicate compound `Pair<Box<?x>, Box<?x>>`,
        // `Array`, `Optional`, and closed child `Pair<i64, ?x>`.
        let mut table = Table::default();
        let var = table.fresh(Kind::Any, at(10));
        let left = tuple(&[
            var,
            assoc0(pair(var, var)),
            assoc0(pair(boxed(var), boxed(var))),
            assoc0(Type::array(var)),
            assoc0(Type::optional(var)),
            assoc0(pair(Type::I64, var)),
        ]);
        let right = tuple(&[
            Type::I64,
            Type::STRING,
            Type::STRING,
            Type::STRING,
            Type::STRING,
            Type::STRING,
        ]);
        let norm_dups = |ty: Type| {
            if ty == assoc0(pair(Type::I64, Type::I64))
                || ty == assoc0(pair(boxed(Type::I64), boxed(Type::I64)))
                || ty == assoc0(Type::array(Type::I64))
                || ty == assoc0(Type::optional(Type::I64))
            {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(11), norm_dups)
                .is_ok()
        );
    }

    #[test]
    fn unify_use_normalizing_should_handle_sibling_binds_and_union_dups() {
        let tuple_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        // Two sibling binds `?left = Box<?shared>` and `?right = Box<?shared>` in Wave 1, then
        // `?shared = i64` in Wave 2.
        let mut table = Table::default();
        let v_left = table.fresh(Kind::Any, at(20));
        let v_right = table.fresh(Kind::Any, at(21));
        let shared = table.fresh(Kind::Any, at(22));
        let other = table.fresh(Kind::Any, at(23));
        let gate = table.fresh(Kind::Any, at(24));
        let left = tuple(&[
            gate,
            v_left,
            v_right,
            assoc1(gate),
            assoc0(pair(v_left, v_right)),
            assoc0(pair(boxed(other), shared)),
        ]);
        let right = tuple(&[
            a_ty,
            boxed(shared),
            boxed(shared),
            pair(shared, other),
            Type::STRING,
            Type::BOOL,
        ]);
        let sibling_hits = Cell::new(0usize);
        let norm_sibling = |ty: Type| {
            if ty == assoc1(a_ty) {
                Some(pair(Type::I64, Type::I64))
            } else if ty == assoc0(pair(boxed(Type::I64), boxed(Type::I64))) {
                sibling_hits.set(sibling_hits.get() + 1);
                Some(Type::STRING)
            } else if ty == assoc0(pair(boxed(Type::I64), Type::I64)) {
                Some(Type::BOOL)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(25), norm_sibling)
                .is_ok()
        );
        assert_eq!(table.resolve(shared), Type::I64);
        assert_eq!(table.resolve(other), Type::I64);
        // Phase 1 must close `Pair` directly without falling back to Phase 2.
        assert_eq!(sibling_hits.get(), 1);

        // Union duplicate-child decrement: `Pair<?x, ?y>.Item` with `?x == ?y`, then `?y = i64`.
        let mut table = Table::default();
        let u_lhs = table.fresh(Kind::Any, at(30));
        let u_rhs = table.fresh(Kind::Any, at(31));
        let gate = table.fresh(Kind::Any, at(32));
        let left = tuple(&[gate, u_lhs, assoc1(gate), assoc0(pair(u_lhs, u_rhs))]);
        let right = tuple(&[a_ty, u_rhs, boxed(u_rhs), Type::STRING]);
        let union_hits = Cell::new(0usize);
        let norm_union_dup = |ty: Type| {
            if ty == assoc1(a_ty) {
                Some(boxed(Type::I64))
            } else if ty == assoc0(pair(Type::I64, Type::I64)) {
                union_hits.set(union_hits.get() + 1);
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(33), norm_union_dup)
                .is_ok()
        );
        assert_eq!(table.resolve(u_lhs), Type::I64);
        assert_eq!(union_hits.get(), 1);
    }

    #[test]
    fn unify_use_normalizing_should_handle_param_narrowing_and_partial_closes() {
        let tuple_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let a_ty = Type::intern(TypeKind::Struct(tir::StructId(3), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        // Closed non-normalizable `Param(U)` paired with open `Assoc(?rhs, I0)` re-defers under
        // narrowed key `(None, Some(Assoc(?rhs, I0)))` and settles in Wave 2.
        let param_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 0));
        let mut table = Table::default();
        let p_lhs = table.fresh(Kind::Any, at(40));
        let p_rhs = table.fresh(Kind::Any, at(41));
        let gate = table.fresh(Kind::Any, at(42));
        let left = tuple(&[gate, p_lhs, assoc1(gate), assoc0(p_lhs)]);
        let right = tuple(&[a_ty, param_u, boxed(p_rhs), assoc0(p_rhs)]);
        let norm_param = |ty: Type| (ty == assoc1(a_ty)).then_some(boxed(param_u));
        assert!(
            table
                .unify_use_normalizing(left, right, at(43), norm_param)
                .is_ok()
        );
        assert_eq!(table.resolve(p_rhs), param_u);

        // Intermediate `Box<?first>` closes in Wave 1 while sibling `?second` stays open until
        // Wave 2.
        let mut table = Table::default();
        let first = table.fresh(Kind::Any, at(50));
        let second = table.fresh(Kind::Any, at(51));
        let gate = table.fresh(Kind::Any, at(52));
        let left = tuple(&[
            gate,
            first,
            assoc1(gate),
            assoc0(pair(boxed(first), second)),
        ]);
        let right = tuple(&[a_ty, Type::I64, boxed(second), Type::STRING]);
        let norm_partial_close = |ty: Type| {
            if ty == assoc1(a_ty) {
                Some(boxed(Type::I64))
            } else if ty == assoc0(pair(boxed(Type::I64), Type::I64)) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(53), norm_partial_close)
                .is_ok()
        );
        assert_eq!(table.resolve(second), Type::I64);
    }

    #[test]
    fn unify_use_normalizing_should_wake_partial_conformance_and_diamond_in_phase_two() {
        let tuple_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));
        let assoc1 = |base| Type::intern(TypeKind::Assoc(base, i1, TypeArgs::NONE, 0));

        // 1. Partial conformance on left side (`Pair<?first, i64>.Item -> string`) and right side
        // (`(string, Pair<i64, ?second>.Item)`), plus multi-hop BFS `Assoc(Box<Pair<...>>)`.
        let mut table = Table::default();
        let first = table.fresh(Kind::Any, at(0));
        let second = table.fresh(Kind::Any, at(1));
        let left = tuple(&[
            first,
            assoc0(pair(first, second)),
            Type::STRING,
            assoc0(boxed(pair(first, second))),
        ]);
        let right = tuple(&[
            Type::I64,
            Type::STRING,
            assoc0(pair(first, second)),
            Type::BOOL,
        ]);
        let norm_partial = |ty: Type| match ty.kind() {
            TypeKind::Assoc(base, iface, _, 0) if iface == i0 => match base.kind() {
                TypeKind::Struct(id, args)
                    if id == pair_id && args.get().first() == Some(&Type::I64) =>
                {
                    Some(Type::STRING)
                }
                TypeKind::Struct(id, args) if id == box_id => {
                    if let TypeKind::Struct(inner_id, inner_args) = args.get()[0].kind()
                        && inner_id == pair_id
                        && inner_args.get().first() == Some(&Type::I64)
                    {
                        Some(Type::BOOL)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(2), norm_partial)
                .is_ok()
        );

        // 2. Diamond upward BFS dedup: both `Box<?lhs>` and `Box<?rhs>` are dirty and share
        // `Pair<Box<?lhs>, Box<?rhs>>`, so `visited.insert(parent)` hits both true and false.
        let mut table = Table::default();
        let d_lhs = table.fresh(Kind::Any, at(10));
        let d_rhs = table.fresh(Kind::Any, at(11));
        let d_inner1 = table.fresh(Kind::Any, at(12));
        let d_inner2 = table.fresh(Kind::Any, at(13));
        let left = tuple(&[d_lhs, d_rhs, assoc0(pair(boxed(d_lhs), boxed(d_rhs)))]);
        let right = tuple(&[boxed(d_inner1), boxed(d_inner2), Type::STRING]);
        let norm_diamond = |ty: Type| {
            (ty == assoc0(pair(boxed(boxed(d_inner1)), boxed(boxed(d_inner2)))))
                .then_some(Type::STRING)
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(14), norm_diamond)
                .is_ok()
        );

        // 3. Settled 2-sided key whose open right side later becomes dirty in Phase 2 exercises
        // `key_waiters.contains_key(&key) == false`.
        let mut table = Table::default();
        let s_left = table.fresh(Kind::Any, at(20));
        let s_mid = table.fresh(Kind::Any, at(21));
        let s_open = table.fresh(Kind::Any, at(22));
        let gate = table.fresh(Kind::Any, at(23));
        let left = tuple(&[gate, s_left, assoc1(gate), assoc0(s_left)]);
        let right = tuple(&[
            Type::I64,
            Type::I64,
            boxed(s_mid),
            assoc0(pair(s_mid, s_open)),
        ]);
        let norm_settled = |ty: Type| {
            if ty == assoc1(Type::I64) {
                Some(boxed(Type::I64))
            } else if ty == assoc0(Type::I64) || ty == assoc0(pair(s_mid, s_open)) {
                Some(Type::STRING)
            } else {
                None
            }
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(24), norm_settled)
                .is_ok()
        );
    }

    #[test]
    fn unify_use_normalizing_should_handle_phase_two_identity_occurs_and_union_eq() {
        let tuple_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let box_id = tir::StructId(2);
        let i0 = tir::InterfaceId(0);
        let tuple = |xs: &[Type]| Type::intern(TypeKind::Struct(tuple_id, TypeArgs::intern(xs)));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc0 = |base| Type::intern(TypeKind::Assoc(base, i0, TypeArgs::NONE, 0));

        // 1. Identity guard in both `normalize_assoc_side` and Phase 2: `normalize(rl) == Some(rl)`
        // must terminate with `Err` instead of looping.
        let mut table = Table::default();
        let id_lhs = table.fresh(Kind::Any, at(30));
        let id_rhs = table.fresh(Kind::Any, at(31));
        let left = tuple(&[id_lhs, assoc0(pair(id_lhs, id_rhs))]);
        let right = tuple(&[Type::I64, Type::STRING]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(32), Some)
                .is_err()
        );

        // 2. Occurs-check deferral `(?rec, Assoc(Box<?rec>, I0))` settled by `?rec = Pair<i64, ?y>`
        // in Phase 2 via partial conformance on `Box<Pair<i64, ?y>>`.
        let mut table = Table::default();
        let rec = table.fresh(Kind::Any, at(40));
        let elem = table.fresh(Kind::Any, at(41));
        let left = tuple(&[rec, rec]);
        let right = tuple(&[pair(Type::I64, elem), assoc0(boxed(rec))]);
        let norm_occurs = |ty: Type| {
            (ty == assoc0(boxed(pair(Type::I64, elem)))).then_some(pair(Type::I64, Type::STRING))
        };
        assert!(
            table
                .unify_use_normalizing(left, right, at(42), norm_occurs)
                .is_ok()
        );
        assert_eq!(table.resolve(elem), Type::STRING);

        // 3. Union equality `(?lhs.Item, ?rhs.Item)` settled by `?lhs == ?rhs` in Phase 2.
        let mut table = Table::default();
        let eq_lhs = table.fresh(Kind::Any, at(50));
        let eq_rhs = table.fresh(Kind::Any, at(51));
        let left = tuple(&[eq_lhs, assoc0(eq_lhs)]);
        let right = tuple(&[eq_rhs, assoc0(eq_rhs)]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(52), |_| None)
                .is_ok()
        );

        // 4. No-progress Phase 2 on 2-sided key `(Assoc(?lhs, I0), Assoc(?rhs, I0))` where `?lhs`
        // unions with unrelated `?other`: `resolve(l) != resolve(r)` leaves the pair deferred.
        let mut table = Table::default();
        let np_lhs = table.fresh(Kind::Any, at(60));
        let np_rhs = table.fresh(Kind::Any, at(61));
        let np_other = table.fresh(Kind::Any, at(62));
        let left = tuple(&[np_lhs, assoc0(np_lhs)]);
        let right = tuple(&[np_other, assoc0(np_rhs)]);
        assert!(
            table
                .unify_use_normalizing(left, right, at(63), |_| None)
                .is_err()
        );
    }

    #[test]
    fn obligation_root_cursor_should_scale_linearly_on_any_to_int_transitions_and_restore_on_rollback()
     {
        let i0 = tir::InterfaceId(0);
        let box_id = tir::StructId(0);
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));

        let measure = |n: usize| {
            let mut table = Table::default();
            let args: Vec<Type> = (0..n).map(|i| table.fresh(Kind::Any, at(i))).collect();
            let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&args), 0));
            OBLIGATION_ROOT_VISITS.set(0);
            let snap = table.snapshot();
            table.obligation(assoc, ObligationId(0));
            drop(table.keep(snap));
            for (i, &arg) in args.iter().rev().enumerate() {
                let prev_at = table.obligations[0].at;
                let int_var = table.fresh(Kind::Int, at(1000 + i));
                assert!(table.unify(arg, int_var).is_some());
                if i + 1 < n {
                    assert_ne!(
                        table.obligations[0].at, prev_at,
                        "step {i} should move the watched root"
                    );
                }
            }
            OBLIGATION_ROOT_VISITS.get()
        };
        crate::mir::tests::assert_near_linear_for_at(
            "obligation root visits on Any->Int transitions: ",
            16,
            measure,
        );

        // Snapshot/rollback control: cursors and `at` restore cleanly.
        let mut table = Table::default();
        let a0 = table.fresh(Kind::Any, at(0));
        let a1 = table.fresh(Kind::Any, at(1));
        let int_arg = table.fresh(Kind::Int, at(2));
        let assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            i0,
            TypeArgs::intern(&[a0, a1, int_arg]),
            0,
        ));
        let snap0 = table.snapshot();
        table.obligation(assoc, ObligationId(0));
        drop(table.keep(snap0));
        let before_at = table.obligations[0].at;
        let before_any = table.obligations[0].any_cursor;
        let before_int = table.obligations[0].int_cursor;
        let before_dirty = table.obligations[0].dirty_any;
        let before_roots = table.obligations[0].roots.clone();

        let snap = table.snapshot();
        let int0 = table.fresh(Kind::Int, at(10));
        assert!(table.unify(a0, int0).is_some());
        let nested_b = table.fresh(Kind::Any, at(11));
        assert!(table.unify(a1, boxed(nested_b)).is_some());
        table.rollback(snap);

        assert_eq!(table.obligations[0].at, before_at);
        assert_eq!(table.obligations[0].any_cursor, before_any);
        assert_eq!(table.obligations[0].int_cursor, before_int);
        assert_eq!(table.obligations[0].dirty_any, before_dirty);
        assert_eq!(table.obligations[0].roots, before_roots);

        // `dirty_any` refill: binding a watched `Any` to `Box<?b?>` refills and watches `?b?`
        // before falling back to `int_arg`.
        let inner_b = table.fresh(Kind::Any, at(20));
        let TypeKind::Infer(inner_id) = inner_b.kind() else {
            unreachable!("fresh should return Infer");
        };
        assert!(table.unify(a0, boxed(inner_b)).is_some());
        assert!(table.unify(a1, Type::I64).is_some());
        assert_eq!(table.obligations[0].at, table.find(inner_id.0));
        assert!(!table.is_open_int(table.obligations[0].at));
    }

    #[test]
    fn held_watch_should_wake_when_watched_root_unions_as_smaller_set_and_rolls_back() {
        let mut table = Table::default();
        // Build a larger `Int` set (`size == 2`) and a smaller `Any` watched root (`size == 1`).
        let big_int1 = table.fresh(Kind::Int, at(0));
        let big_int2 = table.fresh(Kind::Int, at(1));
        assert!(table.unify(big_int1, big_int2).is_some());
        let watched_any = table.fresh(Kind::Any, at(2));
        let TypeKind::Infer(watched_id) = watched_any.kind() else {
            unreachable!("fresh should return Infer");
        };
        let snap0 = table.snapshot();
        table.obligation(watched_any, ObligationId(0));
        drop(table.keep(snap0));

        table.set_track_final(true);
        assert!(table.unify(big_int1, watched_any).is_some());
        let bound = table.take_final_bound();
        let woken = table.take_int_woken();
        assert!(
            bound.contains(&watched_id.0),
            "smaller watched Any root should appear in final_bound: {bound:?}"
        );
        assert!(
            woken.contains(&0),
            "obligation at smaller watched Any root should appear in int_woken: {woken:?}"
        );
        drop(table.take_final_unions());

        // Rolled-back union, bind, and obligation must leave all final-tracking vectors empty.
        let other_any = table.fresh(Kind::Any, at(3));
        let other_int = table.fresh(Kind::Int, at(4));
        let snap = table.snapshot();
        table.obligation(other_any, ObligationId(1));
        assert!(table.unify(other_any, other_int).is_some());
        assert!(table.unify(other_int, Type::I64).is_some());
        assert_ne!(table.final_bound, Vec::<u32>::new());
        assert_ne!(table.int_woken, Vec::<usize>::new());
        assert_ne!(table.final_done, Vec::<usize>::new());
        assert_ne!(table.final_added, Vec::<usize>::new());
        table.rollback(snap);
        assert_eq!(table.final_bound, Vec::<u32>::new());
        assert_eq!(table.int_woken, Vec::<usize>::new());
        assert_eq!(table.final_done, Vec::<usize>::new());
        assert_eq!(table.final_added, Vec::<usize>::new());
        assert_eq!(table.final_unions, Vec::<(u32, u32)>::new());
        table.set_track_final(false);
    }

    #[test]
    fn obligation_rewatch_and_wake_should_handle_any_move_dirty_refill_cursors_rollback_and_int_woken()
     {
        let i0 = tir::InterfaceId(0);
        let box_id = tir::StructId(0);
        let pair_id = tir::StructId(1);
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let root_of = |ty: Type| match ty.kind() {
            TypeKind::Infer(id) => id.0,
            _ => unreachable!("fresh should return Infer"),
        };

        // 1. `rewatch_any_to_int` moves obligation from `?a` to `?b` (`Undo::Move`) and rolls back.
        // `open_roots` pops args LIFO, so `[b, a]` visits `a` before `b`.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        let m = table.fresh(Kind::Int, at(2));
        let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&[b, a]), 0));
        let snap0 = table.snapshot();
        table.obligation(assoc, ObligationId(0));
        drop(table.keep(snap0));
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 1);

        let snap = table.snapshot();
        assert!(table.unify(a, m).is_some());
        assert_eq!(table.obligations[0].at, root_of(b));
        assert_eq!(table.obligations[0].any_cursor, 2);
        table.rollback(snap);
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 1);

        // 2. `advance_any_cursor` sets `dirty_any` and refills when a non-watched root `?x` bound
        // to `Box<?inner>` before `?a` unioned with `?m: Int`.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(10));
        let x = table.fresh(Kind::Any, at(11));
        let inner = table.fresh(Kind::Any, at(12));
        let m = table.fresh(Kind::Int, at(13));
        let assoc = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::intern(&[x, a]), 0));
        let snap0 = table.snapshot();
        table.obligation(assoc, ObligationId(0));
        drop(table.keep(snap0));
        assert_eq!(table.obligations[0].at, root_of(a));
        assert!(table.unify(x, boxed(inner)).is_some());
        assert!(!table.obligations[0].dirty_any);

        let snap = table.snapshot();
        assert!(table.unify(a, m).is_some());
        assert_eq!(table.obligations[0].at, table.find(root_of(inner)));
        assert!(!table.is_open_int(table.obligations[0].at));
        table.rollback(snap);
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 1);
        assert!(!table.obligations[0].dirty_any);

        // 3. `Undo::Cursors` rollback when `rewatch_any_to_int` advances `any_cursor` while
        // staying on `?a`.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(20));
        let int_arg = table.fresh(Kind::Int, at(21));
        let m = table.fresh(Kind::Int, at(22));
        let assoc = Type::intern(TypeKind::Assoc(
            Type::I64,
            i0,
            TypeArgs::intern(&[int_arg, a]),
            0,
        ));
        let snap0 = table.snapshot();
        table.obligation(assoc, ObligationId(0));
        drop(table.keep(snap0));
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 1);

        let snap = table.snapshot();
        assert!(table.unify(a, m).is_some());
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 2);
        table.rollback(snap);
        assert_eq!(table.obligations[0].at, root_of(a));
        assert_eq!(table.obligations[0].any_cursor, 1);

        // 4. `Table::wake` with `track_final = true` moves `Pair<?m, ?a>` to `?m` and pushes to
        // `int_woken`.
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(30));
        let m = table.fresh(Kind::Int, at(31));
        let snap0 = table.snapshot();
        table.obligation(pair(m, a), ObligationId(0));
        drop(table.keep(snap0));
        assert_eq!(table.obligations[0].at, root_of(a));
        table.set_track_final(true);
        assert!(table.unify(a, Type::I64).is_some());
        assert_eq!(table.obligations[0].at, root_of(m));
        assert_eq!(table.take_int_woken(), vec![0]);
        table.set_track_final(false);
    }

    #[test]
    fn open_assocs_to_watch_should_collect_nested_base_and_interface_args() {
        let pair_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let concrete = Type::intern(TypeKind::Struct(tir::StructId(2), TypeArgs::NONE));
        let i0 = tir::InterfaceId(0);
        let i1 = tir::InterfaceId(1);
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc = |base, iface, args: &[Type]| {
            Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(args), 0))
        };

        // 1. Concrete base with open interface args watches only open args, not closed ones.
        let mut table = Table::default();
        let u = table.fresh(Kind::Any, at(0));
        let concrete_open_args = assoc(concrete, i0, &[Type::I64, u]);
        let pending = table.open_assocs_to_watch(concrete_open_args, Type::I64);
        assert_eq!(pending.any, vec![u]);
        assert_eq!(pending.ints, Vec::new());

        // 2. Non-var compound base `Box<?v>` with empty args watches the `Assoc` itself.
        let v = table.fresh(Kind::Any, at(1));
        let boxed_base_assoc = assoc(boxed(v), i0, &[]);
        let pending = table.open_assocs_to_watch(boxed_base_assoc, Type::I64);
        assert_eq!(pending.any, vec![boxed_base_assoc]);
        assert_eq!(pending.ints, Vec::new());

        // 3. Open var base with open interface arg watches the outer `Assoc`, not the arg alone.
        let base_var = table.fresh(Kind::Any, at(2));
        let open_base_and_arg = assoc(base_var, i0, &[u]);
        let pending = table.open_assocs_to_watch(open_base_and_arg, Type::I64);
        assert_eq!(pending.any, vec![open_base_and_arg]);
        assert_eq!(pending.ints, Vec::new());

        // 4. Closed `Assoc` sibling beside an open `Assoc` does not enter `pending`.
        let closed_assoc = assoc(concrete, i0, &[]);
        let open_assoc = assoc(v, i0, &[]);
        let pending = table.open_assocs_to_watch(pair(closed_assoc, open_assoc), Type::I64);
        assert_eq!(pending.any, vec![open_assoc]);
        assert_eq!(pending.ints, Vec::new());

        // 5. Closed `Assoc` base with open interface arg does not recurse into the closed base.
        let outer_closed_base = assoc(closed_assoc, i1, &[u]);
        DEFERRED_ASSOC_SCAN_NODES.set(0);
        let pending = table.open_assocs_to_watch(outer_closed_base, Type::I64);
        assert_eq!(DEFERRED_ASSOC_SCAN_NODES.get(), 1);
        assert_eq!(pending.any, vec![outer_closed_base]);
        assert_eq!(pending.ints, Vec::new());

        // 6. Nested open `Assoc` base pushes only the inner watch when it adds a new `ints` entry.
        // It falls back to the outer watch when the inner base was already seen.
        let m1 = table.fresh(Kind::Int, at(3));
        let m2 = table.fresh(Kind::Int, at(4));
        let inner_seen = assoc(m1, i0, &[]);
        let inner_new = assoc(m2, i0, &[]);
        let outer_new = assoc(inner_new, i1, &[]);
        let outer_seen = assoc(inner_seen, i1, &[]);
        let pending =
            table.open_assocs_to_watch(pair(open_assoc, inner_seen), pair(outer_new, outer_seen));
        assert_eq!(pending.any, vec![open_assoc]);
        assert_eq!(pending.ints, vec![inner_seen, inner_new, outer_seen]);

        // 7. Shared DAG containing an open `Assoc` visits each node once (linear scaling).
        let measure = |depth: usize| {
            let mut t = Table::default();
            let leaf_var = t.fresh(Kind::Any, at(10));
            let mut cur = assoc(leaf_var, i0, &[]);
            for _ in 0..depth {
                cur = pair(cur, cur);
            }
            DEFERRED_ASSOC_SCAN_NODES.set(0);
            let p = t.open_assocs_to_watch(cur, Type::I64);
            assert_eq!(p.any.len(), 1);
            DEFERRED_ASSOC_SCAN_NODES.get()
        };
        assert!(measure(24) < 500);
        crate::mir::tests::assert_near_linear_for_at("open_assocs_to_watch shared DAG", 4, measure);
    }

    fn root_of(table: &Table, ty: Type) -> u32 {
        let TypeKind::Infer(id) = table.shallow(ty).kind() else {
            panic!("expected an open inference variable");
        };
        table.find(id.0)
    }

    #[test]
    fn fresh_literal_should_preserve_origin_across_union_and_rollback() {
        let mut table = Table::default();
        let synth = table.fresh(Kind::Any, at(1));
        let lit = table.fresh_literal(Literal::EmptyArray, at(10));
        assert_eq!(table.literal_origin(root_of(&table, synth)), None);
        assert_eq!(
            table.literal_origin(root_of(&table, lit)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // Union prefers a real literal over an earlier synthetic span, even when `size(synth) >
        // size(lit)`, in both argument orders.
        for swap in [false, true] {
            let mut t = Table::default();
            let s1 = t.fresh(Kind::Any, at(1));
            let s2 = t.fresh(Kind::Any, at(2));
            let s3 = t.fresh(Kind::Any, at(3));
            assert!(t.unify(s1, s2).is_some());
            assert!(t.unify(s1, s3).is_some());
            let arr = t.fresh_literal(Literal::EmptyArray, at(20));
            let snap = t.snapshot();
            if swap {
                assert!(t.unify(arr, s1).is_some());
            } else {
                assert!(t.unify(s1, arr).is_some());
            }
            assert_eq!(
                t.literal_origin(root_of(&t, s1)),
                Some(LiteralOrigin {
                    span: at(20),
                    literal: Literal::EmptyArray,
                })
            );
            // Rollback restores `None` on the larger synthetic set.
            t.rollback(snap);
            assert_eq!(t.literal_origin(root_of(&t, s1)), None);
            assert_eq!(
                t.literal_origin(root_of(&t, arr)),
                Some(LiteralOrigin {
                    span: at(20),
                    literal: Literal::EmptyArray,
                })
            );
        }

        // Union of two literals keeps the earliest source span in both orders, and rollback
        // restores `Some(later)`.
        for swap in [false, true] {
            let mut t = Table::default();
            let earlier = t.fresh_literal(Literal::EmptyArray, at(5));
            let later = t.fresh_literal(Literal::None, at(15));
            let snap = t.snapshot();
            if swap {
                assert!(t.unify(later, earlier).is_some());
            } else {
                assert!(t.unify(earlier, later).is_some());
            }
            assert_eq!(
                t.literal_origin(root_of(&t, later)),
                Some(LiteralOrigin {
                    span: at(5),
                    literal: Literal::EmptyArray,
                })
            );
            t.rollback(snap);
            assert_eq!(
                t.literal_origin(root_of(&t, later)),
                Some(LiteralOrigin {
                    span: at(15),
                    literal: Literal::None,
                })
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers each propagation, deduplication, and snapshot rollback path"
    )]
    fn bind_should_propagate_literal_origin_across_hops_unions_and_snapshots() {
        let pair_id = tir::EnumId(0);
        let pair = |x, y| Type::intern(TypeKind::Enum(pair_id, TypeArgs::intern(&[x, y])));
        let iface = tir::InterfaceId(0);
        let assoc =
            |base, arg| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(&[arg]), 0));

        // 1. Single-hop and multi-hop bind (`?0 := ?1?`, `?1 := ?2?`).
        let mut table = Table::default();
        let first = table.fresh_literal(Literal::EmptyArray, at(10));
        let second = table.fresh(Kind::Any, at(2));
        let third = table.fresh(Kind::Any, at(1));
        assert!(table.unify(first, Type::optional(second)).is_some());
        assert!(table.unify(second, Type::optional(third)).is_some());
        assert_eq!(
            table.literal_origin(root_of(&table, third)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 2. Bind-after-flush while `open == 0`.
        let fourth = table.fresh(Kind::Any, at(0));
        assert!(table.unify(third, Type::optional(fourth)).is_some());
        assert_eq!(
            table.literal_origin(root_of(&table, fourth)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 3. Multi-hop bind overwriting a later literal origin before flush.
        let mut t = Table::default();
        let arr = t.fresh_literal(Literal::EmptyArray, at(10));
        let none = t.fresh_literal(Literal::None, at(20));
        let inner = t.fresh(Kind::Any, at(3));
        assert!(t.unify(arr, Type::optional(inner)).is_some());
        assert!(t.unify(inner, Type::optional(none)).is_some());
        assert_eq!(
            t.literal_origin(root_of(&t, none)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 3b. Union-after-bind before flush propagates through the unified open root.
        let mut t = Table::default();
        let arr = t.fresh_literal(Literal::EmptyArray, at(10));
        let inner = t.fresh(Kind::Any, at(3));
        let unbound_other = t.fresh(Kind::Any, at(1));
        assert!(t.unify(arr, Type::optional(inner)).is_some());
        assert!(t.unify(inner, unbound_other).is_some());
        assert_eq!(
            t.literal_origin(root_of(&t, unbound_other)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 4. Worklist ascending sort and `earliest.and_modify`: push later
        // `Pair<?shared?, ?other>` before earlier `?shared?`, plus duplicate
        // `Pair<?shared?, ?other>` with earlier origin.
        let mut t = Table::default();
        let shared = t.fresh(Kind::Any, at(1));
        let other = t.fresh(Kind::Any, at(2));
        let shared_opt = Type::optional(shared);
        let shared_pair = pair(shared_opt, other);
        let late_outer = t.fresh_literal(Literal::None, at(30));
        let mid_outer = t.fresh_literal(Literal::EmptyArray, at(20));
        let early_shared = t.fresh_literal(Literal::None, at(5));
        assert!(t.unify(late_outer, shared_pair).is_some());
        assert!(t.unify(mid_outer, shared_pair).is_some());
        assert!(t.unify(early_shared, shared_opt).is_some());
        assert_eq!(
            t.literal_origin(root_of(&t, shared)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::None,
            })
        );
        assert_eq!(
            t.literal_origin(root_of(&t, other)),
            Some(LiteralOrigin {
                span: at(20),
                literal: Literal::EmptyArray,
            })
        );

        // 5. `TypeKind::Assoc` propagation reaches open variables in both `base` and `args`.
        let mut t = Table::default();
        let src = t.fresh_literal(Literal::EmptyArray, at(12));
        let base = t.fresh(Kind::Any, at(1));
        let arg = t.fresh(Kind::Any, at(2));
        assert!(t.unify(src, assoc(base, arg)).is_some());
        let expected = Some(LiteralOrigin {
            span: at(12),
            literal: Literal::EmptyArray,
        });
        assert_eq!(t.literal_origin(root_of(&t, base)), expected);
        assert_eq!(t.literal_origin(root_of(&t, arg)), expected);

        // 6. `Pair<?1, ?2>` fan-out deduplicates in `Written::walk_types`,
        // `drain_unsettled_locals`, and `collect_unsettled`.
        let mut t = Table::default();
        let arr = t.fresh_literal(Literal::EmptyArray, at(10));
        let p1 = t.fresh(Kind::Any, at(2));
        let p2 = t.fresh(Kind::Any, at(3));
        assert!(t.unify(arr, pair(p1, p2)).is_some());
        let mut expr = tir::Expr::new(ExprKind::Unit, pair(p1, p2), at(0));
        let written = expr.write_back_all(&mut t);
        assert_eq!(
            written.unsettled,
            [Unsettled {
                origin: at(10),
                literal: Some(Literal::EmptyArray),
            }]
        );

        let mut t = Table::default();
        let arr = t.fresh_literal(Literal::EmptyArray, at(10));
        t.mark_local(arr);
        let p1 = t.fresh(Kind::Any, at(2));
        let p2 = t.fresh(Kind::Any, at(3));
        assert!(t.unify(arr, pair(p1, p2)).is_some());
        assert_eq!(
            t.drain_unsettled_locals(),
            [Unsettled {
                origin: at(10),
                literal: Some(Literal::EmptyArray),
            }]
        );

        let mut t = Table::default();
        let arr = t.fresh_literal(Literal::EmptyArray, at(10));
        let p1 = t.fresh(Kind::Any, at(2));
        let p2 = t.fresh(Kind::Any, at(3));
        assert!(t.unify(arr, pair(p1, p2)).is_some());
        assert_eq!(
            t.unsettled(pair(p1, p2)),
            [Unsettled {
                origin: at(10),
                literal: Some(Literal::EmptyArray),
            }]
        );

        // 7. Separate local-only and non-local-only rollback of `PendingLiteralOrigin` kills
        // swapping the `local` flag in `Table::rollback`.
        let mut t = Table::default();
        let pre_non_local = t.fresh_literal(Literal::EmptyArray, at(5));
        let pre_nl_target = t.fresh(Kind::Any, at(1));
        assert!(
            t.unify(pre_non_local, Type::optional(pre_nl_target))
                .is_some()
        );
        let snap_local = t.snapshot();
        let local_arr = t.fresh_literal(Literal::None, at(10));
        t.mark_local(local_arr);
        let local_target = t.fresh(Kind::Any, at(2));
        assert!(t.unify(local_arr, Type::optional(local_target)).is_some());
        t.rollback(snap_local);
        assert_eq!(t.literal_origin(root_of(&t, local_target)), None);
        assert_eq!(
            t.literal_origin(root_of(&t, pre_nl_target)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::EmptyArray,
            })
        );

        let mut t = Table::default();
        let pre_local = t.fresh_literal(Literal::EmptyArray, at(5));
        t.mark_local(pre_local);
        let pre_local_target = t.fresh(Kind::Any, at(1));
        assert!(
            t.unify(pre_local, Type::optional(pre_local_target))
                .is_some()
        );
        let snap_nl = t.snapshot();
        let nl_arr = t.fresh_literal(Literal::None, at(10));
        let nl_target = t.fresh(Kind::Any, at(2));
        assert!(t.unify(nl_arr, Type::optional(nl_target)).is_some());
        t.rollback(snap_nl);
        assert_eq!(t.literal_origin(root_of(&t, nl_target)), None);
        assert_eq!(
            t.literal_origin(root_of(&t, pre_local_target)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::EmptyArray,
            })
        );

        // 8. Snapshot-open flush preserves pre-snapshot pending entries across rollback (both
        // non-local and local queues).
        let mut t = Table::default();
        let pre = t.fresh_literal(Literal::EmptyArray, at(10));
        let pre_target = t.fresh(Kind::Any, at(2));
        assert!(t.unify(pre, Type::optional(pre_target)).is_some());
        let snap = t.snapshot();
        let inside = t.fresh_literal(Literal::None, at(5));
        let inside_target = t.fresh(Kind::Any, at(3));
        assert!(t.unify(inside, Type::optional(inside_target)).is_some());
        // Flush while snapshot is open: sees both entries, but must not drop pre-snapshot queue.
        assert_eq!(
            t.literal_origin(root_of(&t, inside_target)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::None,
            })
        );
        t.rollback(snap);
        assert_eq!(t.literal_origin(root_of(&t, inside_target)), None);
        assert_eq!(
            t.literal_origin(root_of(&t, pre_target)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        let mut t = Table::default();
        let pre_local = t.fresh_literal(Literal::EmptyArray, at(10));
        t.mark_local(pre_local);
        let pre_local_target = t.fresh(Kind::Any, at(2));
        assert!(
            t.unify(pre_local, Type::optional(pre_local_target))
                .is_some()
        );
        let snap = t.snapshot();
        let inside_local = t.fresh_literal(Literal::None, at(5));
        t.mark_local(inside_local);
        let inside_local_target = t.fresh(Kind::Any, at(3));
        assert!(
            t.unify(inside_local, Type::optional(inside_local_target))
                .is_some()
        );
        assert_eq!(
            t.literal_origin(root_of(&t, inside_local_target)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::None,
            })
        );
        t.rollback(snap);
        assert_eq!(t.literal_origin(root_of(&t, inside_local_target)), None);
        assert_eq!(
            t.literal_origin(root_of(&t, pre_local_target)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 9. Local pending binds stay un-flushed during `unsettled_non_local`.
        let mut t = Table::default();
        let local_arr = t.fresh_literal(Literal::EmptyArray, at(10));
        t.mark_local(local_arr);
        let local_inner = t.fresh(Kind::Any, at(2));
        assert!(t.unify(local_arr, Type::optional(local_inner)).is_some());
        let non_local = t.fresh_literal(Literal::None, at(20));
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        assert_eq!(
            t.unsettled_non_local(non_local),
            [Unsettled {
                origin: at(20),
                literal: Some(Literal::None),
            }]
        );
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);
        assert_eq!(
            t.literal_origin(root_of(&t, local_inner)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );

        // 10. `set_literal_origin` returning `false` skips descending into `bound` for equal or
        // later origins while still descending when improving from `None` or a later origin.
        let mut t = Table::default();
        let mid = t.fresh(Kind::Any, at(1));
        let leaf = t.fresh(Kind::Any, at(2));
        let mut deep = leaf;
        for _ in 0..8 {
            deep = Type::array(deep);
        }
        assert!(t.unify(mid, deep).is_some());
        let first = t.fresh_literal(Literal::None, at(20));
        assert!(t.unify(first, Type::optional(mid)).is_some());
        assert_eq!(
            t.literal_origin(root_of(&t, leaf)),
            Some(LiteralOrigin {
                span: at(20),
                literal: Literal::None,
            })
        );
        let same = t.fresh_literal(Literal::EmptyArray, at(20));
        let later = t.fresh_literal(Literal::EmptyArray, at(30));
        assert!(t.unify(same, Type::optional(mid)).is_some());
        assert!(t.unify(later, Type::optional(mid)).is_some());
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        t.flush_pending_literal_origins(true);
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 2);
        assert_eq!(
            t.literal_origin(root_of(&t, leaf)),
            Some(LiteralOrigin {
                span: at(20),
                literal: Literal::None,
            })
        );
        let earlier = t.fresh_literal(Literal::EmptyArray, at(5));
        assert!(t.unify(earlier, Type::optional(mid)).is_some());
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        assert_eq!(
            t.literal_origin(root_of(&t, leaf)),
            Some(LiteralOrigin {
                span: at(5),
                literal: Literal::EmptyArray,
            })
        );
        assert!(LITERAL_ORIGIN_FLUSH_STEPS.get() > 8);

        // 11. Mixed `Pair<Array^k(?local), ?non_local>` defers the local subtree during
        // `!include_local` without peeling it, then propagates it on full flush.
        let mut t = Table::default();
        let local_leaf = t.fresh(Kind::Any, at(1));
        t.mark_local(local_leaf);
        let mut arr_local = local_leaf;
        for _ in 0..8 {
            arr_local = Type::array(arr_local);
        }
        let non_local_leaf = t.fresh(Kind::Any, at(2));
        let mixed = pair(arr_local, non_local_leaf);
        let src = t.fresh_literal(Literal::EmptyArray, at(10));
        assert!(t.unify(src, mixed).is_some());
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        assert_eq!(
            t.unsettled_non_local(mixed),
            [Unsettled {
                origin: at(10),
                literal: Some(Literal::EmptyArray),
            }]
        );
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 3);
        assert_eq!(
            t.slots[root_of(&t, local_leaf) as usize].literal_origin,
            None
        );
        assert_eq!(
            t.literal_origin(root_of(&t, local_leaf)),
            Some(LiteralOrigin {
                span: at(10),
                literal: Literal::EmptyArray,
            })
        );
    }

    #[test]
    fn report_unsettled_should_emit_cannot_infer_at_use_when_literal_origin_is_absent() {
        let src = "fn main() {\n    let x = 1\n}\n";
        let origin = nth(src, "x", 0);
        with_checker(src, |c| {
            let _ = c.report_unsettled(Unsettled {
                origin,
                literal: None,
            });
            let got: Vec<&Diagnostic> = c.diagnostics.iter().collect();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].code(), Code::CannotInfer);
            assert_eq!(got[0].span(), origin);
            assert!(got[0].label().is_none());
            assert!(got[0].help().is_none());
            assert_eq!(got[0].fixes(), []);
        });
    }

    #[test]
    fn open_literal_hint_should_read_tracked_literal_origin_without_text_sniffing() {
        let mut table = Table::default();
        let synth = table.fresh(Kind::Any, at(1));
        assert_eq!(
            table.open_literal_hint(Type::array(synth)),
            Some(Literal::EmptyArray)
        );
        assert_eq!(
            table.open_literal_hint(Type::optional(synth)),
            Some(Literal::None)
        );
        assert_eq!(table.open_literal_hint(synth), None);

        let arr_elem = table.fresh_literal(Literal::EmptyArray, at(10));
        assert_eq!(table.open_literal_hint(arr_elem), Some(Literal::EmptyArray));

        let none_payload = table.fresh_literal(Literal::None, at(20));
        assert_eq!(table.open_literal_hint(none_payload), Some(Literal::None));

        // Propagated through a generic struct argument too.
        let box_id = tir::StructId(0);
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let bound_var = table.fresh(Kind::Any, at(2));
        assert!(table.unify(arr_elem, boxed(bound_var)).is_some());
        assert_eq!(
            table.open_literal_hint(boxed(bound_var)),
            Some(Literal::EmptyArray)
        );

        let local_arr = table.fresh_literal(Literal::EmptyArray, at(30));
        table.mark_local(local_arr);
        let local_bound = table.fresh(Kind::Any, at(3));
        assert!(table.unify(local_arr, boxed(local_bound)).is_some());
        assert_eq!(
            table.open_literal_hint(boxed(local_bound)),
            Some(Literal::EmptyArray)
        );
    }

    #[test]
    fn flush_pending_literal_origins_should_scale_linearly_and_skip_closed_programs() {
        // Closed program: no unsettled variable, so flush never runs.
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let closed = "fn main() {\n    let a = []\n    if let x = a[0] {\n        let y: i64 = x\n        print(y)\n    }\n}\n";
        let (_, ds) = crate::check::tests::checked(closed);
        assert!(ds.is_empty(), "{ds:?}");
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

        let pair_id = tir::StructId(0);
        let pair = |x, y| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[x, y])));

        // 1. Nesting depth `d`: linear steps when flushing a deep optional chain.
        crate::mir::tests::assert_near_linear_for_at("literal origin depth: ", 32, |d| {
            let mut table = Table::default();
            let root = table.fresh_literal(Literal::EmptyArray, at(10));
            let leaf = table.fresh(Kind::Any, at(1));
            let mut nested = leaf;
            for _ in 0..d {
                nested = Type::optional(nested);
            }
            assert!(table.unify(root, nested).is_some());
            LITERAL_ORIGIN_FLUSH_STEPS.set(0);
            let origin = table.literal_origin(root_of(&table, leaf));
            assert_eq!(
                origin,
                Some(LiteralOrigin {
                    span: at(10),
                    literal: Literal::EmptyArray,
                })
            );
            let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
            assert!(steps >= d);
            steps
        });

        // 2. Shared DAG `Pair<T_{i-1}, T_{i-1}>` of depth `d` with `d` open locals binding into it.
        crate::mir::tests::assert_near_linear_for_at("literal origin shared DAG: ", 32, |d| {
            let mut table = Table::default();
            let leaf = table.fresh(Kind::Any, at(1));
            let mut layers = Vec::with_capacity(d + 1);
            layers.push(leaf);
            for i in 0..d {
                let prev = layers[i];
                layers.push(pair(prev, prev));
            }
            for (i, &layer) in layers.iter().enumerate() {
                let lit = table.fresh_literal(Literal::EmptyArray, at(10 + i));
                assert!(table.unify(lit, layer).is_some());
            }
            LITERAL_ORIGIN_FLUSH_STEPS.set(0);
            let origin = table.literal_origin(root_of(&table, leaf));
            assert_eq!(
                origin,
                Some(LiteralOrigin {
                    span: at(10),
                    literal: Literal::EmptyArray,
                })
            );
            let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
            assert!(steps >= d);
            steps
        });

        // 3. Wide collection of `w` independent open elements.
        crate::mir::tests::assert_near_linear_for_at("literal origin width: ", 32, |w| {
            let mut table = Table::default();
            let mut last = Type::I64;
            for i in 0..w {
                let lit = table.fresh_literal(Literal::EmptyArray, at(100 + i));
                let target = table.fresh(Kind::Any, at(1));
                assert!(table.unify(lit, Type::optional(target)).is_some());
                last = target;
            }
            LITERAL_ORIGIN_FLUSH_STEPS.set(0);
            let origin = table.literal_origin(root_of(&table, last));
            assert_eq!(
                origin,
                Some(LiteralOrigin {
                    span: at(100 + w - 1),
                    literal: Literal::EmptyArray,
                })
            );
            let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
            assert!(steps >= w);
            steps
        });
    }

    #[test]
    fn flush_pending_literal_origins_should_scale_linearly_across_repeated_flushes() {
        use std::fmt::Write;

        let measure = |src: &str, want_errors: usize| {
            LITERAL_ORIGIN_FLUSH_STEPS.set(0);
            let (_, ds) = crate::check::tests::checked(src);
            assert_eq!(ds.len(), want_errors, "{ds:?}");
            assert!(ds.iter().all(|d| d.code() == Code::CannotInfer), "{ds:?}");
            LITERAL_ORIGIN_FLUSH_STEPS.get()
        };

        // 1. Forward local bind chain interleaved with non-local E0050 flushes.
        crate::mir::tests::assert_near_linear_for_at("repeated flush forward: ", 32, |n| {
            let mut src = String::from("fn main() {\n    let a0 = []\n");
            for i in 1..=n {
                let prev = i - 1;
                let _ = writeln!(src, "    let mut a{i} = []");
                let _ = writeln!(src, "    a{i}.push(a{prev})");
                src.push_str("    let _ = ([]) == ([])\n");
            }
            src.push_str("}\n");
            let steps = measure(&src, n + 1);
            assert!(steps >= n);
            steps
        });

        // 2. Reverse local bind chain interleaved with non-local E0050 flushes.
        crate::mir::tests::assert_near_linear_for_at("repeated flush reverse: ", 32, |n| {
            let mut src = String::from("fn main() {\n");
            for i in 0..n {
                let _ = writeln!(src, "    let mut a{i} = []");
            }
            let _ = writeln!(src, "    let a{n} = []");
            for i in (0..n).rev() {
                let next = i + 1;
                let _ = writeln!(src, "    a{i}.push(a{next})");
                src.push_str("    let _ = ([]) == ([])\n");
            }
            src.push_str("}\n");
            let steps = measure(&src, n + 1);
            assert!(steps >= n);
            steps
        });

        // 3. Non-local bind into a growing local chain interleaved with non-local flushes.
        crate::mir::tests::assert_near_linear_for_at("non-local into local chain: ", 32, |n| {
            let mut src = String::from("fn main() {\n    let a0 = []\n");
            for i in 1..=n {
                let prev = i - 1;
                let _ = writeln!(src, "    let mut a{i} = []");
                let _ = writeln!(src, "    a{i}.push(a{prev})");
                let _ = writeln!(src, "    let _ = [a{i}, []]");
                src.push_str("    let _ = ([]) == ([])\n");
            }
            src.push_str("}\n");
            let steps = measure(&src, n + 1);
            assert!(steps >= n);
            steps
        });

        // 4. Repeated non-local `None ?? None` statements flush linearly.
        crate::mir::tests::assert_near_linear_for_at("repeated non-local coalesce: ", 32, |n| {
            let mut src = String::from("fn main() {\n");
            for _ in 0..n {
                src.push_str("    let _ = None ?? None\n");
            }
            src.push_str("}\n");
            let steps = measure(&src, n);
            assert!(steps >= n);
            steps
        });

        // 5. Local bind chain interleaved with non-local `None ?? None` flushes stays linear.
        crate::mir::tests::assert_near_linear_for_at(
            "local chain with non-local bind: ",
            32,
            |n| {
                let mut src = String::from("fn main() {\n    let a0 = []\n");
                for i in 1..=n {
                    let prev = i - 1;
                    let _ = writeln!(src, "    let mut a{i} = []");
                    let _ = writeln!(src, "    a{i}.push(a{prev})");
                    src.push_str("    let _ = None ?? None\n");
                }
                src.push_str("}\n");
                let steps = measure(&src, n + 1);
                assert!(steps >= n);
                steps
            },
        );

        // 6. Distinct pending origins in independent blocks stay linear in `n`.
        let measure_distinct = |n: usize| {
            let mut src = String::from("fn main() {\n");
            for _ in 0..n {
                src.push_str("    let _ = { let mut a = []; a.push(None) }\n");
            }
            src.push_str("}\n");
            let steps = measure(&src, n);
            assert!(steps >= n);
            steps
        };
        crate::mir::tests::assert_near_linear_for_at(
            "distinct pending origins: ",
            32,
            measure_distinct,
        );
        let s32 = measure_distinct(32);
        let s256 = measure_distinct(256);
        assert!(
            s256 <= 9 * s32,
            "8x more distinct pending origins took {s256} steps vs {s32}, over 9x"
        );
    }

    #[test]
    fn sort_work_by_origin_start_should_order_all_u32_bytes_in_linear_time() {
        let entry = |id: u32, start: u32, literal: Literal| {
            (
                Type::intern(TypeKind::Infer(InferId(id))),
                LiteralOrigin {
                    span: Span::new(start as usize, start as usize),
                    literal,
                },
            )
        };

        // Empty and single-entry vectors skip sorting with zero ticks.
        LITERAL_ORIGIN_FLUSH_STEPS.set(0);
        let mut empty: Vec<(Type, LiteralOrigin)> = Vec::new();
        sort_work_by_origin_start(&mut empty);
        assert_eq!(empty, []);
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

        let single_item = entry(0, 42, Literal::EmptyArray);
        let mut single = vec![single_item];
        sort_work_by_origin_start(&mut single);
        assert_eq!(single, [single_item]);
        assert_eq!(LITERAL_ORIGIN_FLUSH_STEPS.get(), 0);

        // Pairs differing in each u32 byte, cross-byte inversions, and a sign-bit crossing pair.
        let mut pairs = vec![
            entry(1, 0x0000_0002, Literal::EmptyArray),
            entry(2, 0x0000_0001, Literal::None),
            entry(3, 0x0000_0200, Literal::EmptyArray),
            entry(4, 0x0000_0100, Literal::None),
            entry(5, 0x0002_0000, Literal::EmptyArray),
            entry(6, 0x0001_0000, Literal::None),
            entry(7, 0x0200_0000, Literal::EmptyArray),
            entry(8, 0x0100_0000, Literal::None),
            entry(9, 0x0000_0201, Literal::EmptyArray),
            entry(10, 0x0000_0102, Literal::None),
            entry(11, 0x0201_0000, Literal::EmptyArray),
            entry(12, 0x0102_0000, Literal::None),
            entry(13, 0xC000_0000, Literal::EmptyArray),
            entry(14, 0x7FFF_FFFF, Literal::None),
            // Equal-key entries keep their original order with distinct types.
            entry(15, 0x0001_0000, Literal::EmptyArray),
            entry(16, 0x0001_0000, Literal::None),
        ];
        let mut expected_pairs = pairs.clone();
        expected_pairs.sort_by_key(|&(_, o)| o.span.start());
        sort_work_by_origin_start(&mut pairs);
        assert_eq!(pairs, expected_pairs);

        // Bit-reversed offsets exercise all four bytes and stay linear in `n`.
        let measure_sort = |n: usize| {
            let mut work: Vec<(Type, LiteralOrigin)> = (0..n)
                .map(|i| {
                    let id = u32::try_from(i).expect("small test index should fit in u32");
                    let start = id.reverse_bits() >> 1;
                    let lit = if i % 2 == 0 {
                        Literal::EmptyArray
                    } else {
                        Literal::None
                    };
                    entry(id, start, lit)
                })
                .collect();
            let mut expected = work.clone();
            expected.sort_by_key(|&(_, o)| o.span.start());
            LITERAL_ORIGIN_FLUSH_STEPS.set(0);
            sort_work_by_origin_start(&mut work);
            assert_eq!(work, expected);
            let steps = LITERAL_ORIGIN_FLUSH_STEPS.get();
            assert!(steps >= n);
            steps
        };
        crate::mir::tests::assert_near_linear_for_at("radix sort work: ", 32, measure_sort);
        let s32 = measure_sort(32);
        let s1024 = measure_sort(1024);
        assert!(
            s1024 <= 35 * s32,
            "32x larger work list took {s1024} steps vs {s32}, over 35x"
        );
    }

    #[test]
    fn dedup_unsettled_should_sort_by_span_and_keep_first_per_origin() {
        let entry = |start: u32, end: u32, literal: Option<Literal>| Unsettled {
            origin: Span::new(start as usize, end as usize),
            literal,
        };

        DEDUP_UNSETTLED_STEPS.set(0);
        let mut empty = Vec::new();
        dedup_unsettled(&mut empty);
        assert_eq!(empty, []);
        assert_eq!(DEDUP_UNSETTLED_STEPS.get(), 0);

        let single_item = entry(42, 50, Some(Literal::EmptyArray));
        let mut single = vec![single_item];
        dedup_unsettled(&mut single);
        assert_eq!(single, [single_item]);
        assert_eq!(DEDUP_UNSETTLED_STEPS.get(), 0);

        // Multi-byte spans cross all four bytes, including equal starts with distinct ends.
        // Duplicate origins appear in both payload orders so keeping the first entry is pinned.
        let mut items = vec![
            entry(0x0000_0002, 0x0000_0003, None),
            entry(0x0000_0001, 0x0000_0002, Some(Literal::EmptyArray)),
            entry(0x0000_0001, 0x0000_0002, None),
            entry(0x0000_0200, 0x0000_0201, None),
            entry(0x0000_0100, 0x0000_0101, None),
            entry(0x0002_0000, 0x0002_0001, None),
            entry(0x0001_0000, 0x0200_0000, None),
            entry(0x0001_0000, 0x0001_0200, None),
            entry(0x0001_0000, 0x0001_0002, None),
            entry(0x0001_0000, 0x0001_0001, Some(Literal::None)),
            entry(0x0001_0000, 0x0100_0000, Some(Literal::EmptyArray)),
            entry(0x0200_0000, 0x0200_0001, None),
            entry(0x0100_0000, 0x0100_0001, None),
            entry(0xC000_0000, 0xC000_0001, None),
            entry(0x7FFF_FFFF, 0x8000_0000, None),
            entry(0x7FFF_FFFF, 0x8000_0000, Some(Literal::EmptyArray)),
        ];
        let expected = vec![
            entry(0x0000_0001, 0x0000_0002, Some(Literal::EmptyArray)),
            entry(0x0000_0002, 0x0000_0003, None),
            entry(0x0000_0100, 0x0000_0101, None),
            entry(0x0000_0200, 0x0000_0201, None),
            entry(0x0001_0000, 0x0001_0001, Some(Literal::None)),
            entry(0x0001_0000, 0x0001_0002, None),
            entry(0x0001_0000, 0x0001_0200, None),
            entry(0x0001_0000, 0x0100_0000, Some(Literal::EmptyArray)),
            entry(0x0001_0000, 0x0200_0000, None),
            entry(0x0002_0000, 0x0002_0001, None),
            entry(0x0100_0000, 0x0100_0001, None),
            entry(0x0200_0000, 0x0200_0001, None),
            entry(0x7FFF_FFFF, 0x8000_0000, None),
            entry(0xC000_0000, 0xC000_0001, None),
        ];
        DEDUP_UNSETTLED_STEPS.set(0);
        dedup_unsettled(&mut items);
        assert_eq!(items, expected);
        assert!(DEDUP_UNSETTLED_STEPS.get() > 0);
    }

    #[test]
    fn dedup_unsettled_should_scale_linearly() {
        crate::mir::tests::assert_near_linear_at(32, |n| {
            let mut items: Vec<Unsettled> = (0..n)
                .map(|i| {
                    let id = u32::try_from(i).expect("small test index should fit in u32");
                    let start = id.reverse_bits() >> 1;
                    let end = start + (id % 5) + 1;
                    let literal = (i % 2 == 0).then_some(Literal::EmptyArray);
                    Unsettled {
                        origin: Span::new(start as usize, end as usize),
                        literal,
                    }
                })
                .collect();
            let mut expected = items.clone();
            expected.sort_by_key(|u| (u.origin.start(), u.origin.end()));
            expected.dedup_by_key(|u| u.origin);
            DEDUP_UNSETTLED_STEPS.set(0);
            dedup_unsettled(&mut items);
            assert_eq!(items, expected);
            let steps = DEDUP_UNSETTLED_STEPS.get();
            assert!(steps >= n);
            steps
        });
    }

    #[test]
    fn clash_helpers_should_handle_associated_types_arrays_and_nominal_mismatches() {
        let mut table = Table::default();
        let hole = Type::intern(TypeKind::Param(Symbol::intern("?"), 99));
        let v = table.fresh(Kind::Any, at(1));
        let iface0 = tir::InterfaceId(0);
        let iface1 = tir::InterfaceId(1);
        let assoc_opt = Type::intern(TypeKind::Assoc(
            Type::optional(v),
            iface0,
            TypeArgs::intern(&[Type::optional(Type::I64)]),
            0,
        ));
        let assoc_stripped = Type::intern(TypeKind::Assoc(
            hole,
            iface0,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let mut strip_memo = FxHashMap::default();
        assert_eq!(
            strip_optionals(assoc_opt, Some(hole), &mut strip_memo),
            assoc_stripped
        );

        let mut mask_memo = FxHashMap::default();
        assert_eq!(
            open_infer_mask(assoc_opt, hole, &mut mask_memo),
            Type::intern(TypeKind::Assoc(
                hole,
                iface0,
                TypeArgs::intern(&[Type::UNIT]),
                0,
            ))
        );

        let mut fill_memo = FxHashMap::default();
        let assoc_same = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface0,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let assoc_other_iface = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface1,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let assoc_other_index = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface0,
            TypeArgs::intern(&[Type::I64]),
            1,
        ));
        assert!(can_fill_clash(
            &table,
            assoc_opt,
            assoc_same,
            hole,
            &mut fill_memo
        ));
        assert!(!can_fill_clash(
            &table,
            assoc_opt,
            assoc_other_iface,
            hole,
            &mut fill_memo
        ));
        assert!(!can_fill_clash(
            &table,
            assoc_opt,
            assoc_other_index,
            hole,
            &mut fill_memo
        ));
        assert!(!can_fill_clash(
            &table,
            assoc_opt,
            Type::I64,
            hole,
            &mut fill_memo
        ));
        assert!(!can_fill_clash(
            &table,
            Type::array(Type::I64),
            Type::I64,
            hole,
            &mut fill_memo
        ));
        let c0 = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
        let c1 = Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::NONE));
        assert!(!can_fill_clash(&table, c0, c1, hole, &mut fill_memo));
    }

    #[test]
    fn occurs_and_mismatch_walks_should_recurse_through_associated_and_nominal_types() {
        let mut table = Table::default();
        let v = table.fresh(Kind::Any, at(1));
        let v_root = match v.kind() {
            TypeKind::Infer(id) => id.0,
            _ => unreachable!("fresh should return an infer variable"),
        };
        let iface0 = tir::InterfaceId(0);
        let iface1 = tir::InterfaceId(1);
        let assoc_a = Type::intern(TypeKind::Assoc(
            v,
            iface0,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let assoc_b = Type::intern(TypeKind::Assoc(
            Type::array(v),
            iface0,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        let assoc_arg_a = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface0,
            TypeArgs::intern(&[v]),
            0,
        ));
        let assoc_arg_b = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface0,
            TypeArgs::intern(&[Type::array(v)]),
            0,
        ));
        let assoc_other = Type::intern(TypeKind::Assoc(
            Type::I64,
            iface1,
            TypeArgs::intern(&[Type::I64]),
            0,
        ));
        assert_eq!(table.find_occurs_var(assoc_a, assoc_b), Some(v_root));
        assert_eq!(
            table.find_occurs_var(assoc_arg_a, assoc_arg_b),
            Some(v_root)
        );
        assert_eq!(table.find_occurs_var(assoc_a, assoc_other), None);
        assert_eq!(table.find_occurs_var(assoc_a, Type::I64), None);

        let any_a = Type::intern(TypeKind::Any(iface0, TypeArgs::intern(&[v])));
        let any_b = Type::intern(TypeKind::Any(iface0, TypeArgs::intern(&[Type::array(v)])));
        let any_other = Type::intern(TypeKind::Any(iface1, TypeArgs::intern(&[Type::I64])));
        assert_eq!(table.find_occurs_var(any_a, any_b), Some(v_root));
        assert_eq!(table.find_occurs_var(any_a, any_other), None);

        let replaced = table.substitute_root(assoc_a, v_root, Type::STRING);
        assert_eq!(
            replaced,
            Type::intern(TypeKind::Assoc(
                Type::STRING,
                iface0,
                TypeArgs::intern(&[Type::I64]),
                0,
            ))
        );
        let param = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        assert_eq!(table.substitute_root(param, v_root, Type::STRING), param);
        assert_eq!(
            table.default_open_as(Type::I64, NumberType::Int(IntType::I64)),
            Type::I64
        );
    }

    #[test]
    fn default_open_as_should_respect_rule_j_and_isolate_memo_slots() {
        // GIVEN an open Int variable, a closed Integer variable, and all ten NumberTypes
        let mut table = Table::default();
        let v_int = table.fresh(Kind::Int, at(1));
        let v_closed = table.fresh(Kind::Integer, at(2));
        let v_local = table.fresh(Kind::Int, at(3));
        table.mark_local(v_local);
        let all_ints = [
            IntType::I8,
            IntType::I16,
            IntType::I32,
            IntType::I64,
            IntType::U8,
            IntType::U16,
            IntType::U32,
            IntType::U64,
        ];
        let all_floats = [FloatType::F32, FloatType::F64];

        // WHEN every NumberType and fixed Open slot is queried twice across both variables
        // THEN each slot returns its own type without cross-slot memo pollution
        for _ in 0..2 {
            assert_eq!(table.resolve(v_int), v_int, "Open::Keep");
            assert_eq!(table.default_open(v_int), Type::I64, "Open::Default");
            assert_eq!(
                table.default_non_local(v_int),
                Type::I64,
                "Open::DefaultNonLocal"
            );
            assert_eq!(
                table.default_open(v_local),
                Type::I64,
                "Open::Default on local"
            );
            assert_eq!(
                table.default_non_local(v_local),
                v_local,
                "Open::DefaultNonLocal on local"
            );
            assert_eq!(
                table.key(v_int),
                Type::intern(TypeKind::Infer(InferId(u32::MAX))),
                "Open::Key on Int"
            );
            assert_eq!(
                table.key(v_closed),
                Type::intern(TypeKind::Infer(InferId(u32::MAX - 2))),
                "Open::Key on Integer"
            );
            assert_eq!(table.pick_type(v_int), v_int, "Open::Pick on Int");
            assert_eq!(
                table.pick_type(v_closed),
                Type::I64,
                "Open::Pick on Integer"
            );
            for int in all_ints {
                assert_eq!(
                    table.default_open_as(v_int, NumberType::Int(int)),
                    int.ty(),
                    "v_int as {int:?}"
                );
                assert_eq!(
                    table.default_open_as(v_closed, NumberType::Int(int)),
                    int.ty(),
                    "v_closed as {int:?}"
                );
            }
            for float in all_floats {
                assert_eq!(
                    table.default_open_as(v_int, NumberType::Float(float)),
                    float.ty(),
                    "v_int as {float:?}"
                );
                assert_eq!(
                    table.default_open_as(v_closed, NumberType::Float(float)),
                    Type::I64,
                    "v_closed as {float:?} must stay i64 under Rule J"
                );
            }
        }
    }

    #[test]
    fn kind_float_lattice_should_enforce_numeric_rules() {
        // GIVEN fresh `Int`, `Integer`, `Float`, and `Any` variables
        let mut table = Table::default();
        let v_int = table.fresh(Kind::Int, at(1));
        let v_float = table.fresh(Kind::Float, at(2));
        let v_any = table.fresh(Kind::Any, at(3));
        let v_closed = table.fresh(Kind::Integer, at(4));

        // WHEN checking `Open` modes and `Open::Key` distinctness
        // THEN each slot returns distinct keys and defaults `Kind::Float` to `f64`
        assert_eq!(table.default_open(v_float), Type::F64);
        assert_eq!(table.default_non_local(v_float), Type::F64);
        assert_eq!(table.pick_type(v_float), Type::F64);
        assert_eq!(
            table.default_open_as(v_float, NumberType::Float(FloatType::F32)),
            Type::F32
        );
        assert_eq!(
            table.default_open_as(v_float, NumberType::Int(IntType::I32)),
            Type::F64
        );
        assert_eq!(
            table.key(v_float),
            Type::intern(TypeKind::Infer(InferId(u32::MAX - 3)))
        );
        assert_ne!(table.key(v_float), table.key(v_int));
        assert_ne!(table.key(v_float), table.key(v_closed));
        assert_ne!(table.key(v_float), table.key(v_any));

        // WHEN unifying `Float + Any` and `Int + Float`
        // THEN both narrow to `Kind::Float`
        assert!(table.unify(v_float, v_any).is_some());
        assert!(table.unify(v_int, v_float).is_some());
        assert_eq!(table.default_open(v_int), Type::F64);
        assert_eq!(table.default_open(v_any), Type::F64);
        assert_eq!(
            table.default_open_as(v_int, NumberType::Float(FloatType::F32)),
            Type::F32
        );

        // WHEN unifying `Integer + Float`
        // THEN unification fails without merging the roots
        assert!(table.unify(v_closed, v_float).is_none());

        // WHEN `Written::settle` defaults a `Kind::Float` with an attached `Int` literal check
        // THEN the literal check is drained with `Type::F64`
        let mut table2 = Table::default();
        let i_var = table2.fresh(Kind::Int, at(10));
        table2.literal(i_var, literal(at(10), 9_007_199_254_740_993));
        let f_var = table2.fresh(Kind::Float, at(11));
        assert!(table2.unify(i_var, f_var).is_some());
        let mut target = f_var;
        let written = Written::walk_types(&mut table2, &mut |each| each(&mut target));
        assert_eq!(target, Type::F64);
        assert!(written.waiting.iter().any(|w| matches!(
            w,
            Waiting::Literal { ty, .. } if *ty == Type::F64
        )));
    }

    #[test]
    fn table_queries_should_handle_concrete_poisoned_and_snapshot_states() {
        let mut table = Table::default();
        assert!(!table.closed_int(Type::I64));
        assert_eq!(table.first_use_of(Type::I64), None);
        assert_eq!(table.local_settled_uses(Type::I64), []);
        assert_eq!(table.non_local_open_roots(Type::I64), Vec::<u32>::new());
        assert!(!table.reported_open_non_local(Type::I64));
        table.mark_reported(Type::I64);

        let v = table.fresh(Kind::Any, at(1));
        let int_v = table.fresh(Kind::Int, at(2));
        let int_closed = table.fresh(Kind::Integer, at(3));
        assert!(!table.closed_int(v));
        assert!(table.closed_int(int_closed));
        assert_eq!(table.closed_int_literal(int_v), None);
        assert_eq!(table.closed_int_literal(int_closed), None);

        table.mark_reported(v);
        table.mark_reported(v);
        table.mark_reported(int_v);
        assert!(table.reported_open(v));
        assert_ne!(table.non_local_open_roots(v), Vec::<u32>::new());
        assert_eq!(table.unsettled_non_local_roots(v), Vec::<u32>::new());

        let p = table.fresh(Kind::Any, at(4));
        table.poison(p);
        assert!(table.reported_open_non_local(p));

        // Reversed occurs check (variable on right) and `Kind::Int` non-occurs.
        let r = table.fresh(Kind::Any, at(5));
        let r_root = match r.kind() {
            TypeKind::Infer(id) => id.0,
            _ => unreachable!("fresh should return an infer variable"),
        };
        assert_eq!(table.find_occurs_var(Type::array(r), r), Some(r_root));
        assert_eq!(table.find_occurs_var(int_v, Type::array(int_v)), None);
        assert_eq!(table.find_occurs_var(Type::array(int_v), int_v), None);
        assert_eq!(table.find_occurs_var(Type::I64, Type::STRING), None);

        // Associated type with same interface and different index does not match.
        let iface0 = tir::InterfaceId(0);
        let a0 = Type::intern(TypeKind::Assoc(r, iface0, TypeArgs::NONE, 0));
        let a1 = Type::intern(TypeKind::Assoc(Type::array(r), iface0, TypeArgs::NONE, 1));
        assert_eq!(table.find_occurs_var(a0, a1), None);
        assert_eq!(table.find_mismatch_var(a0, a1), None);

        // Pending owners flush keeps earliest declaration and works while a snapshot is open.
        let shared = table.fresh(Kind::Any, at(10));
        let late = LocalOwner {
            name: Symbol::intern("late"),
            ty: shared,
            decl: at(20),
        };
        let early = LocalOwner {
            name: Symbol::intern("early"),
            ty: shared,
            decl: at(10),
        };
        table.mark_local_in(shared, Some(late), None);
        let snap = table.snapshot();
        table.mark_local_in(shared, Some(early), None);
        assert_eq!(
            table.first_open_any_owner(shared).map(|(_, owner)| owner),
            Some(early)
        );
        table.rollback(snap);

        // `settle` is idempotent on repeat calls at the same span.
        table.settle(at(30));
        table.settle(at(30));
        assert!(table.settled(at(30)));
    }

    #[test]
    fn table_rollback_wake_and_write_back_should_handle_held_obligations_and_poisoned_misfits() {
        let mut table = Table::default();
        let v1 = table.fresh(Kind::Any, at(1));
        let v2 = table.fresh(Kind::Any, at(2));
        let int_v = table.fresh(Kind::Integer, at(3));

        // Rollback removes a held argument recorded inside the snapshot.
        let snap = table.snapshot();
        let ok_expr = tir::Expr::new(ExprKind::Int(1), Type::I64, at(4));
        table.hold(at(4), v1, Ok(ok_expr));
        assert!(!table.held_empty());
        table.rollback(snap);
        assert!(table.held_empty());

        // `open_literal_hint` reads tracked literal origins on bare infer variables, and
        // `closed_int_literal` returns `None` once bound.
        assert_eq!(table.open_literal_hint(v1), None);
        let arr_lit = table.fresh_literal(Literal::EmptyArray, at(5));
        let none_lit = table.fresh_literal(Literal::None, at(6));
        assert_eq!(table.open_literal_hint(arr_lit), Some(Literal::EmptyArray));
        assert_eq!(table.open_literal_hint(none_lit), Some(Literal::None));
        assert!(table.unify(int_v, Type::I64).is_some());
        assert_eq!(table.closed_int_literal(int_v), None);

        // `unify` defers an open `Assoc` on the right when binding hits an occurs check, then fails
        // once the deferred pair cannot make progress.
        let iface = tir::InterfaceId(0);
        let right_assoc = Type::intern(TypeKind::Assoc(v2, iface, TypeArgs::NONE, 0));
        assert!(table.unify(v2, right_assoc).is_none());

        // `wake` skips obligations that already moved to another variable or finished.
        let wake_snap = table.snapshot();
        let w1 = table.fresh(Kind::Any, at(10));
        let w2 = table.fresh(Kind::Any, at(11));
        let pair_ty = Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[w1, w2]),
        ));
        table.obligation(pair_ty, ObligationId(0));
        // Binding `w1` moves the obligation to `w2`, leaving a stale slot on `w1`.
        assert!(table.unify(w1, Type::I64).is_some());
        // Binding `w2` finishes the obligation.
        assert!(table.unify(w2, Type::I64).is_some());
        assert_ne!(table.ready_since(wake_snap), []);

        // `WriteBack` walks both `Ok(expr)` and `Err(Poisoned)` with `ty` and `found` misfit.
        let a = table.fresh(Kind::Any, at(20));
        let b = table.fresh(Kind::Any, at(21));
        assert!(table.unify(a, Type::I64).is_some());
        assert!(table.unify(b, Type::STRING).is_some());
        let mut ok_res: Checked = Ok(tir::Expr::new(ExprKind::Int(1), a, at(22)));
        let mut roots = 0;
        ok_res.each_root_mut(&mut |_| roots += 1);
        assert_eq!(roots, 1);
        let mut types_seen = 0;
        ok_res.each_type_mut(&mut |_| types_seen += 1);
        assert_eq!(types_seen, 1);
        drop(ok_res.write_back_all(&mut table));

        let mut reports = super::super::reports::Diagnostics::default();
        let reported = reports.error(DiagnosticKind::ArithmeticOnChar { at: at(23) });
        let mut err_res: Checked = Err(Poisoned {
            found: Some(super::super::Misfit { ty: b, entry: 0 }),
            ..Poisoned::typed(a, reported)
        });
        err_res.each_root_mut(&mut |_| roots += 1);
        assert_eq!(roots, 1);
        let mut err_types = 0;
        err_res.each_type_mut(&mut |_| err_types += 1);
        assert_eq!(err_types, 2);
        drop(err_res.write_back_all(&mut table));
        if let Err(p) = &err_res {
            assert_eq!(p.ty, Some(Type::I64));
            assert_eq!(p.found.as_ref().map(|m| m.ty), Some(Type::STRING));
        }
    }

    #[test]
    fn table_filters_occurs_and_write_back_edges_should_handle_all_states() {
        let mut table = Table::default();
        let any_v = table.fresh(Kind::Any, at(1));
        let int_v = table.fresh(Kind::Int, at(2));
        let poisoned_v = table.fresh(Kind::Any, at(3));
        let reported_v = table.fresh(Kind::Any, at(4));
        let local_v = table.fresh(Kind::Any, at(5));
        table.poison(poisoned_v);
        table.mark_reported(reported_v);
        table.mark_local_in(
            local_v,
            Some(LocalOwner {
                name: Symbol::intern("loc"),
                ty: local_v,
                decl: at(5),
            }),
            None,
        );

        // `unsettled_non_local_roots` filters out Int, poisoned, reported, and local variables.
        let mixed = Type::intern(TypeKind::Struct(
            tir::StructId(0),
            TypeArgs::intern(&[any_v, int_v, poisoned_v, reported_v, local_v]),
        ));
        assert_eq!(table.unsettled_non_local_roots(mixed).len(), 1);
        assert!(!table.reported_open_non_local(any_v));

        // `first_open_any_owner` ignores Int and poisoned variables.
        assert_eq!(table.first_open_any_owner(int_v), None);
        assert_eq!(table.first_open_any_owner(poisoned_v), None);

        // `local_settled_uses` deduplicates distinct variables sharing one unified root.
        let dup_a = table.fresh(Kind::Any, at(6));
        let dup_b = table.fresh(Kind::Any, at(7));
        table.mark_local_in(
            dup_a,
            Some(LocalOwner {
                name: Symbol::intern("dup"),
                ty: dup_a,
                decl: at(6),
            }),
            None,
        );
        assert!(table.unify(dup_a, dup_b).is_some());
        assert!(table.unify_use(dup_a, Type::I64, at(8)).is_ok());
        let dup_pair = Type::intern(TypeKind::Struct(
            tir::StructId(1),
            TypeArgs::intern(&[dup_a, dup_b]),
        ));
        assert_eq!(table.local_settled_uses(dup_pair).len(), 1);

        // `find_occurs_var` returns `None` for identical types and for already-conflicted roots.
        let conf_v = table.fresh(Kind::Any, at(8));
        let conf_root = match conf_v.kind() {
            TypeKind::Infer(id) => id.0,
            _ => unreachable!("fresh should return an infer variable"),
        };
        assert_eq!(table.find_occurs_var(conf_v, conf_v), None);
        table.set_conflict(conf_root, 0);
        assert_eq!(table.find_occurs_var(conf_v, Type::array(conf_v)), None);
        assert_eq!(table.find_occurs_var(Type::array(conf_v), conf_v), None);

        // `find_mismatch_var` returns `None` for a local root with no first use or differing Assoc
        // interfaces.
        assert_eq!(table.find_mismatch_var(local_v, Type::STRING), None);
        let a0 = Type::intern(TypeKind::Assoc(
            any_v,
            tir::InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let a1 = Type::intern(TypeKind::Assoc(
            Type::I64,
            tir::InterfaceId(1),
            TypeArgs::NONE,
            0,
        ));
        assert_eq!(table.find_mismatch_var(a0, a1), None);

        // `WriteBack::each_type_mut` handles `None` and untyped `Err(Poisoned)` without panicking.
        let mut none_expr: Option<tir::Expr> = None;
        let mut seen = 0;
        none_expr.each_type_mut(&mut |_| seen += 1);
        let mut reports = super::super::reports::Diagnostics::default();
        let reported = reports.error(DiagnosticKind::ArithmeticOnChar { at: at(9) });
        let mut untyped_err: Checked = Err(Poisoned::untyped(reported));
        untyped_err.each_type_mut(&mut |_| seen += 1);
        assert_eq!(seen, 0);
    }

    #[test]
    fn table_clash_rollback_pending_owners_and_literal_edges_should_handle_all_states() {
        let mut table = Table::default();
        let int_v = table.fresh(Kind::Int, at(2));
        // `can_fill_clash` handles mismatched Assoc bases and nominal-vs-primitive skeletons.
        let hole = Type::intern(TypeKind::Param(
            Symbol::intern("_"),
            crate::types::HOLE_INDEX,
        ));
        let assoc_i = Type::intern(TypeKind::Assoc(
            Type::I64,
            tir::InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let assoc_s = Type::intern(TypeKind::Assoc(
            Type::STRING,
            tir::InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let mut memo = FxHashMap::default();
        assert!(!can_fill_clash(&table, assoc_i, assoc_s, hole, &mut memo));
        let nominal_s = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::NONE));
        assert!(!can_fill_clash(
            &table,
            nominal_s,
            Type::I64,
            hole,
            &mut memo
        ));

        // `unify_use` with empty `Span::new(0, 0)` does not record a bound use.
        let zero_v = table.fresh(Kind::Any, at(10));
        assert!(table.unify_use(zero_v, Type::I64, Span::new(0, 0)).is_ok());

        // Rollback of `Undo::Held` when the held entry was already dropped before rollback.
        let held_snap = table.snapshot();
        let held_v = table.fresh(Kind::Any, at(11));
        table.hold(
            at(11),
            held_v,
            Ok(tir::Expr::new(ExprKind::Int(1), Type::I64, at(11))),
        );
        drop(table.drop_held_ranges(std::slice::from_ref(&(0..1))));
        table.rollback(held_snap);
        assert!(table.held_empty());

        // Pending owners flush picks the earlier declaration when both arrive under a snapshot.
        let pend_v = table.fresh(Kind::Any, at(12));
        let late_owner = LocalOwner {
            name: Symbol::intern("late2"),
            ty: pend_v,
            decl: at(30),
        };
        let early_owner = LocalOwner {
            name: Symbol::intern("early2"),
            ty: pend_v,
            decl: at(15),
        };
        let pend_snap = table.snapshot();
        table.mark_local_in(pend_v, Some(late_owner), None);
        table.mark_local_in(pend_v, Some(early_owner), None);
        assert_eq!(
            table.first_open_any_owner(pend_v).map(|(_, owner)| owner),
            Some(early_owner)
        );
        table.rollback(pend_snap);

        // `reported_open_non_local` returns false for a non-local `Kind::Int` (no `Any` roots).
        assert!(!table.reported_open_non_local(int_v));

        // `unify` with a closed `Assoc` on the right fails without deferring.
        let closed_int = table.fresh(Kind::Int, at(13));
        assert!(table.unify(closed_int, assoc_i).is_none());
    }

    #[test]
    fn table_mismatch_conflict_preference_and_literal_order_should_handle_edge_cases() {
        let mut table = Table::default();
        // `find_mismatch_var` returns `None` when a bound local root has no recorded `first_use`.
        let unbound_use_v = table.fresh(Kind::Any, at(14));
        table.mark_local_in(
            unbound_use_v,
            Some(LocalOwner {
                name: Symbol::intern("nou"),
                ty: unbound_use_v,
                decl: at(14),
            }),
            None,
        );
        assert!(table.unify(unbound_use_v, Type::I64).is_some());
        assert_eq!(table.find_mismatch_var(unbound_use_v, Type::STRING), None);

        // `find_occurs_var` short-circuits via `seen` on repeated non-occurring pairs.
        let w = table.fresh(Kind::Any, at(15));
        let rep_l = Type::intern(TypeKind::Struct(
            tir::StructId(2),
            TypeArgs::intern(&[w, w]),
        ));
        let rep_r = Type::intern(TypeKind::Struct(
            tir::StructId(2),
            TypeArgs::intern(&[Type::I64, Type::I64]),
        ));
        assert_eq!(table.find_occurs_var(rep_l, rep_r), None);

        // `pick_conflict` prefers a local conflict over a non-local one when unifying a pair.
        let nl_v = table.fresh(Kind::Any, at(16));
        let loc_v = table.fresh(Kind::Any, at(17));
        table.mark_local_in(
            loc_v,
            Some(LocalOwner {
                name: Symbol::intern("pref"),
                ty: loc_v,
                decl: at(17),
            }),
            None,
        );
        assert!(table.unify(nl_v, Type::I64).is_some());
        assert!(table.unify_use(loc_v, Type::I64, at(18)).is_ok());
        let p_l = Type::intern(TypeKind::Struct(
            tir::StructId(3),
            TypeArgs::intern(&[nl_v, loc_v]),
        ));
        let p_r = Type::intern(TypeKind::Struct(
            tir::StructId(3),
            TypeArgs::intern(&[Type::STRING, Type::BOOL]),
        ));
        assert!(table.unify_use(p_l, p_r, at(19)).is_err());

        // `Table::literal` keeps the earlier literal span when a later literal joins the same var.
        let lit_mark = table.enter_close();
        let lit_v = table.fresh(Kind::Int, at(20));
        table.register_local(lit_v, Symbol::intern("lv"), at(20));
        table.close_held(lit_mark);
        table.literal(lit_v, literal(at(20), 1));
        table.literal(lit_v, literal(at(30), 2));
        assert_eq!(
            table.closed_int_literal(lit_v).map(|c| c.span),
            Some(at(20))
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers defaulting, DAG memoization, and poison_any_in"
    )]
    fn normalize_open_defaulting_and_poison_any_in_should_preserve_params_and_scale() {
        let mut table = Table::default();
        let mut all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let iface_exact = tir::InterfaceId(0);
        let iface_wrap = tir::InterfaceId(1);
        let iface_pair = tir::InterfaceId(2);
        let iface_param_open = tir::InterfaceId(3);
        let s_box = tir::StructId(0);
        let s_wrap = tir::StructId(1);
        let s_pair = tir::StructId(2);
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
        let wrap_of = |a, b| Type::intern(TypeKind::Struct(s_wrap, TypeArgs::intern(&[a, b])));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));

        // Exact conformance records open integer roots from both target and interface arguments.
        all.add(
            iface_exact,
            tir::Conformance {
                type_params: 0,
                target: box_of(Type::I64),
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: vec![Some(Type::U8)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let t_root = table.fresh(Kind::Int, at(1));
        let a_root = table.fresh(Kind::Int, at(2));
        let exact_assoc = Type::intern(TypeKind::Assoc(
            box_of(t_root),
            iface_exact,
            TypeArgs::intern(&[a_root]),
            0,
        ));
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, exact_assoc)
            .expect("exact defaulting should match");
        assert_eq!(norm, Type::U8);
        assert_eq!(
            used,
            vec![table.open_roots(t_root)[0], table.open_roots(a_root)[0]]
        );

        // Generic `Wrap<i64, B>` defaults only the concrete `i64` slot and keeps `B` open.
        all.add(
            iface_wrap,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(Type::I64, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let k = table.fresh(Kind::Int, at(3));
        let y = table.fresh(Kind::Int, at(4));
        let wrap_assoc = Type::intern(TypeKind::Assoc(
            wrap_of(k, y),
            iface_wrap,
            TypeArgs::NONE,
            0,
        ));
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, wrap_assoc)
            .expect("generic wrap defaulting should match");
        assert_eq!(norm, y);
        assert_eq!(used, vec![table.open_roots(k)[0]]);

        // `Pair<T, T>` keeps equal roots open, defaults distinct roots, and rejects `u8`.
        all.add(
            iface_pair,
            tir::Conformance {
                type_params: 1,
                target: pair_of(p0, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let a = table.fresh(Kind::Int, at(5));
        let b = table.fresh(Kind::Int, at(6));
        let same_assoc = Type::intern(TypeKind::Assoc(
            pair_of(a, a),
            iface_pair,
            TypeArgs::NONE,
            0,
        ));
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, same_assoc)
            .expect("identical roots should match without defaulting");
        assert_eq!(norm, a);
        assert_eq!(used, Vec::<u32>::new());

        let diff_assoc = Type::intern(TypeKind::Assoc(
            pair_of(a, b),
            iface_pair,
            TypeArgs::NONE,
            0,
        ));
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, diff_assoc)
            .expect("distinct open ints should default both roots");
        assert_eq!(norm, a);
        assert_eq!(used, vec![table.open_roots(a)[0], table.open_roots(b)[0]]);

        let bad_assoc = Type::intern(TypeKind::Assoc(
            pair_of(a, Type::U8),
            iface_pair,
            TypeArgs::NONE,
            0,
        ));
        assert!(
            table
                .normalize_open_defaulting(&all, &loops, bad_assoc)
                .is_none()
        );

        // Depth-26 shared DAG stays linear via `seen_eq`.
        let mut dag_a = a;
        let mut dag_b = b;
        for _ in 0..26 {
            dag_a = pair_of(dag_a, dag_a);
            dag_b = pair_of(dag_b, dag_b);
        }
        let dag_assoc = Type::intern(TypeKind::Assoc(
            pair_of(dag_a, dag_b),
            iface_pair,
            TypeArgs::NONE,
            0,
        ));
        crate::check::join::HELD_FINAL_STEPS.set(0);
        assert!(
            table
                .normalize_open_defaulting(&all, &loops, dag_assoc)
                .is_some()
        );
        assert!(
            crate::check::join::HELD_FINAL_STEPS.get() < 200,
            "depth-26 shared DAG should stay linear: {}",
            crate::check::join::HELD_FINAL_STEPS.get()
        );

        // `open_assoc_to_watch` rejects a `Param`-bearing assoc that still holds an open variable.
        all.add(
            iface_param_open,
            tir::Conformance {
                type_params: 1,
                target: pair_of(p0, Type::U8),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::I64)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let open_param_assoc = Type::intern(TypeKind::Assoc(
            pair_of(p0, a),
            iface_param_open,
            TypeArgs::NONE,
            0,
        ));
        assert!(
            table
                .normalize_open_defaulting(&all, &loops, open_param_assoc)
                .is_none()
        );

        // `poison_any_in` skips visited DAG subtrees and reports newly poisoned live `Any` roots.
        let any1 = table.fresh(Kind::Any, at(7));
        let any2 = table.fresh(Kind::Any, at(8));
        let int1 = table.fresh(Kind::Int, at(9));
        let r_any1 = table.open_roots(any1)[0];
        let r_any2 = table.open_roots(any2)[0];
        let shared = pair_of(any1, int1);
        let outer = pair_of(shared, any2);
        let mut seen = FxHashSet::default();
        let mut newly = Vec::new();
        table.poison_any_in(shared, &mut seen, |r| newly.push(r));
        assert_eq!(newly, vec![r_any1]);
        assert!(table.reported_open(any1));
        assert!(!table.reported_open(int1));

        newly.clear();
        table.poison_any_in(outer, &mut seen, |r| newly.push(r));
        assert_eq!(newly, vec![r_any2]);
        assert!(table.reported_open(any2));
    }

    #[test]
    fn holds_open_any_and_live_any_dag_should_distinguish_live_poisoned_and_reported_roots() {
        let mut table = Table::default();
        let live = table.fresh(Kind::Any, at(1));
        let poisoned = table.fresh(Kind::Any, at(2));
        let reported = table.fresh(Kind::Any, at(3));
        let int_var = table.fresh(Kind::Int, at(4));

        table.poison_any(poisoned);
        table.mark_reported(reported);

        let mut dag = LiveAnyDag::default();
        assert!(table.holds_open_any(live));
        assert!(dag.register(&table, live));

        assert!(table.holds_open_any(poisoned));
        assert!(!dag.register(&table, poisoned));

        assert!(table.holds_open_any(reported));
        assert!(!dag.register(&table, reported));

        assert!(!table.holds_open_any(int_var));
        assert!(!dag.register(&table, int_var));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks every defaulting pattern branch in one table setup"
    )]
    fn normalize_open_defaulting_should_match_and_reject_conformance_patterns() {
        let mut table = Table::default();
        let mut all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let s_box = tir::StructId(0);
        let s_wrap = tir::StructId(1);
        let s_pair = tir::StructId(2);
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
        let box_two = |a, b| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[a, b])));
        let wrap_of = |a, b| Type::intern(TypeKind::Struct(s_wrap, TypeArgs::intern(&[a, b])));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
        let assoc = |base, iface, args| Type::intern(TypeKind::Assoc(base, iface, args, 0));

        let int_a = table.fresh(Kind::Int, at(1));
        let int_b = table.fresh(Kind::Int, at(2));
        let any_a = table.fresh(Kind::Any, at(3));
        let r_int_a = table.open_roots(int_a)[0];

        // Non-nominal target returns None from `find_defaulting`.
        let iface_exact = tir::InterfaceId(0);
        let mut used = Vec::new();
        let mut cache = DefaultingCache::default();
        assert_eq!(
            table.find_defaulting(
                &all,
                iface_exact,
                Type::I64,
                TypeArgs::NONE,
                &mut used,
                &mut cache,
            ),
            None
        );
        assert_eq!(used, Vec::<u32>::new());

        // Exact conformance skips open `Any` in either target or interface arguments.
        all.add(
            iface_exact,
            tir::Conformance {
                type_params: 0,
                target: box_of(Type::I64),
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: vec![Some(Type::U8)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(any_a), iface_exact, TypeArgs::intern(&[int_a]))
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(int_a), iface_exact, TypeArgs::intern(&[any_a]))
            ),
            None
        );

        // Generic conformance checks interface argument count, argument elements, and bound params.
        let iface_args = tir::InterfaceId(1);
        all.add(
            iface_args,
            tir::Conformance {
                type_params: 1,
                target: box_of(p0),
                args: TypeArgs::intern(&[Type::I64]),
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(int_a), iface_args, TypeArgs::NONE)
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(int_a), iface_args, TypeArgs::intern(&[Type::U8]))
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(int_a), iface_args, TypeArgs::intern(&[any_a]))
            ),
            None
        );

        let iface_unused = tir::InterfaceId(2);
        all.add(
            iface_unused,
            tir::Conformance {
                type_params: 2,
                target: box_of(p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(box_of(int_a), iface_unused, TypeArgs::NONE)
            ),
            None
        );

        // Array and optional patterns match open ints and reject mismatched kinds or elements.
        let iface_arr = tir::InterfaceId(3);
        all.add(
            iface_arr,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(Type::array(Type::I64), p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let (norm, used) = table
            .normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::array(int_a), Type::U8),
                    iface_arr,
                    TypeArgs::NONE,
                ),
            )
            .expect("array pattern should match open int element");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_int_a]);
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::optional(int_a), Type::U8),
                    iface_arr,
                    TypeArgs::NONE
                )
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::array(any_a), Type::U8),
                    iface_arr,
                    TypeArgs::NONE
                )
            ),
            None
        );

        let iface_opt = tir::InterfaceId(4);
        all.add(
            iface_opt,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(Type::optional(Type::I64), p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        let (norm, used) = table
            .normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::optional(int_a), Type::U8),
                    iface_opt,
                    TypeArgs::NONE,
                ),
            )
            .expect("optional pattern should match open int payload");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_int_a]);
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::optional(any_a), Type::U8),
                    iface_opt,
                    TypeArgs::NONE
                )
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::array(int_a), Type::U8),
                    iface_opt,
                    TypeArgs::NONE
                )
            ),
            None
        );

        // Nominal patterns reject non-nominal, wrong-head, and wrong-arity arguments.
        let iface_nom = tir::InterfaceId(5);
        all.add(
            iface_nom,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(box_of(Type::I64), p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(Type::array(int_a), Type::U8),
                    iface_nom,
                    TypeArgs::NONE
                )
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(pair_of(int_a, int_b), Type::U8),
                    iface_nom,
                    TypeArgs::NONE
                )
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(
                    wrap_of(box_two(int_a, int_b), Type::U8),
                    iface_nom,
                    TypeArgs::NONE
                )
            ),
            None
        );

        // Scalar patterns reject open `Any`, open `Int` on non-`i64`, and nominal types holding
        // open variables.
        let iface_i64 = tir::InterfaceId(6);
        all.add(
            iface_i64,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(Type::I64, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(wrap_of(any_a, Type::U8), iface_i64, TypeArgs::NONE)
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(wrap_of(box_of(int_a), Type::U8), iface_i64, TypeArgs::NONE)
            ),
            None
        );

        let iface_u8 = tir::InterfaceId(7);
        all.add(
            iface_u8,
            tir::Conformance {
                type_params: 1,
                target: wrap_of(Type::U8, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(p0)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(wrap_of(int_a, Type::U8), iface_u8, TypeArgs::NONE)
            ),
            None
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks every repeated-parameter matching branch on Pair<T, T>"
    )]
    fn normalize_open_defaulting_should_match_and_reject_repeated_type_params() {
        let mut table = Table::default();
        let mut all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let iface_pair = tir::InterfaceId(0);
        let iface_a = tir::InterfaceId(1);
        let iface_b = tir::InterfaceId(2);
        let s_box = tir::StructId(0);
        let s_other = tir::StructId(1);
        let s_pair = tir::StructId(2);
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
        let box_two = |a, b| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[a, b])));
        let other_of = |t| Type::intern(TypeKind::Struct(s_other, TypeArgs::intern(&[t])));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
        let pair_item = |a, b| {
            Type::intern(TypeKind::Assoc(
                pair_of(a, b),
                iface_pair,
                TypeArgs::NONE,
                0,
            ))
        };

        all.add(
            iface_pair,
            tir::Conformance {
                type_params: 1,
                target: pair_of(p0, p0),
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::U8)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );

        let int_a = table.fresh(Kind::Int, at(1));
        let int_b = table.fresh(Kind::Int, at(2));
        let any_a = table.fresh(Kind::Any, at(3));
        let float_a = table.fresh(Kind::Float, at(4));
        let float_b = table.fresh(Kind::Float, at(5));
        let closed_int = table.fresh(Kind::Integer, at(6));
        let r_a = table.open_roots(int_a)[0];
        let r_b = table.open_roots(int_b)[0];
        let root_float_a = table.open_roots(float_a)[0];
        let root_float_b = table.open_roots(float_b)[0];

        // Nested equal child (`a == b`) matches while sibling open ints default.
        let (norm, used) = table
            .normalize_open_defaulting(
                &all,
                &loops,
                pair_item(pair_of(Type::I64, int_a), pair_of(Type::I64, int_b)),
            )
            .expect("nested equal children should match");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_a, r_b]);

        // Concrete child mismatch (`!a.holds_infer() && !b.holds_infer()`) rejects.
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(pair_of(Type::U8, int_a), pair_of(Type::BOOL, int_b)),
            ),
            None
        );

        // `(Infer(int), i64)` and `(i64, Infer(int))` default the int root; `Any` rejects.
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, pair_item(int_a, Type::I64))
            .expect("open int should match i64");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_a]);

        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, pair_item(Type::I64, int_b))
            .expect("i64 should match open int");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_b]);

        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(any_a, Type::I64)),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(int_a, any_a)),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(any_a, int_a)),
            None
        );

        // `(Infer(float), f64)` and `(f64, Infer(float))` default the float root; `f32`, `i64`,
        // and `Kind::Integer` vs `f64` reject.
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::F64))
            .expect("open float should match f64");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![root_float_a]);

        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, pair_item(Type::F64, float_b))
            .expect("f64 should match open float");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![root_float_b]);

        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::F32)),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(float_a, Type::I64)),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(closed_int, Type::F64)),
            None
        );
        // Directly cover `match_defaulting_type` matching open float to `f64` and rejecting
        // open float against `f32` and open closed integer against `f64`.
        assert_eq!(
            table.matches_defaulting(Type::F64, TypeArgs::NONE, 0, float_a, TypeArgs::NONE),
            Some((TypeArgs::NONE, vec![root_float_a]))
        );
        assert_eq!(
            table.matches_defaulting(Type::F32, TypeArgs::NONE, 0, float_a, TypeArgs::NONE),
            None
        );
        assert_eq!(
            table.matches_defaulting(Type::F64, TypeArgs::NONE, 0, closed_int, TypeArgs::NONE),
            None
        );

        // Array and optional wrappers recurse through `types_match_defaulting`.
        let (norm, used) = table
            .normalize_open_defaulting(
                &all,
                &loops,
                pair_item(Type::array(int_a), Type::array(Type::I64)),
            )
            .expect("matching arrays should default open int");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_a]);

        let (norm, used) = table
            .normalize_open_defaulting(
                &all,
                &loops,
                pair_item(Type::optional(int_a), Type::optional(Type::I64)),
            )
            .expect("matching optionals should default open int");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_a]);

        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(Type::array(int_a), Type::optional(Type::I64)),
            ),
            None
        );

        // Nominal mismatches reject non-nominal, wrong-head, and wrong-arity peers.
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_item(box_of(int_a), Type::I64)),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(box_of(int_a), other_of(int_a)),
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(box_of(int_a), box_two(int_a, int_b)),
            ),
            None
        );

        // Param-rooted `Assoc` pairs match when interface, slot, base, and args match.
        let assoc_ty = |base, iface, args, k| Type::intern(TypeKind::Assoc(base, iface, args, k));
        let base_open = pair_of(p0, int_a);
        let base_i64 = pair_of(p0, Type::I64);
        let base_u8 = pair_of(p0, Type::U8);
        let a_open = assoc_ty(base_open, iface_a, TypeArgs::intern(&[int_b]), 0);
        let a_i64 = assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::I64]), 0);
        let (norm, used) = table
            .normalize_open_defaulting(&all, &loops, pair_item(a_open, a_i64))
            .expect("matching assoc types should default base and arg ints");
        assert_eq!(norm, Type::U8);
        assert_eq!(used, vec![r_a, r_b]);

        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(
                    a_open,
                    assoc_ty(base_i64, iface_b, TypeArgs::intern(&[Type::I64]), 0)
                ),
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(
                    a_open,
                    assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::I64]), 1)
                ),
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(a_open, assoc_ty(base_i64, iface_a, TypeArgs::NONE, 0)),
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(
                    a_open,
                    assoc_ty(base_u8, iface_a, TypeArgs::intern(&[Type::I64]), 0)
                ),
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_item(
                    a_open,
                    assoc_ty(base_i64, iface_a, TypeArgs::intern(&[Type::U8]), 0)
                ),
            ),
            None
        );
    }

    #[test]
    fn poison_any_in_should_record_only_unpoisoned_unreported_roots() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(1));
        let b = table.fresh(Kind::Any, at(2));
        let c = table.fresh(Kind::Any, at(3));
        let root_a = table.open_roots(a)[0];
        let root_b = table.open_roots(b)[0];
        let root_c = table.open_roots(c)[0];

        table.poison_any(b);
        table.mark_reported(c);

        let mut newly_a = Vec::new();
        table.poison_any_in(a, &mut FxHashSet::default(), |r| newly_a.push(r));
        assert_eq!(newly_a, vec![root_a]);
        assert!(table.is_root_poisoned(root_a));

        let mut newly_b = Vec::new();
        table.poison_any_in(b, &mut FxHashSet::default(), |r| newly_b.push(r));
        assert_eq!(newly_b, Vec::<u32>::new());
        assert!(table.is_root_poisoned(root_b));

        let mut newly_c = Vec::new();
        table.poison_any_in(c, &mut FxHashSet::default(), |r| newly_c.push(r));
        assert_eq!(newly_c, Vec::<u32>::new());
        assert!(table.is_root_poisoned(root_c));
    }

    #[test]
    fn outside_roots_should_exclude_watched_and_preserve_order() {
        assert_eq!(outside_roots(&[2, 5], &[5, 3, 2, 7, 3, 1]), vec![3, 7, 1]);
        assert_eq!(outside_roots(&[], &[4, 4, 2]), vec![4, 2]);
    }

    #[test]
    fn live_any_dag_should_deduplicate_children_and_propagate_multi_hop_poison() {
        let mut table = Table::default();
        let s_pair = tir::StructId(0);
        let e_box = tir::EnumId(0);
        let c_box = tir::StructId(0);
        let iface = tir::InterfaceId(0);
        let a = table.fresh(Kind::Any, at(1));
        let b = table.fresh(Kind::Any, at(2));
        let dead = table.fresh(Kind::Any, at(3));
        let int_v = table.fresh(Kind::Int, at(4));
        table.poison_any(dead);
        let root_a = table.open_roots(a)[0];
        let root_b = table.open_roots(b)[0];
        let root_dead = table.open_roots(dead)[0];

        let dup_pair = Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, a])));
        let arr_a = Type::array(a);
        let opt_dead = Type::optional(dead);
        let enum_b = Type::intern(TypeKind::Enum(e_box, TypeArgs::intern(&[b, Type::I64])));
        let class_node = Type::intern(TypeKind::Struct(
            c_box,
            TypeArgs::intern(&[dup_pair, enum_b]),
        ));
        let any_node = Type::intern(TypeKind::Any(iface, TypeArgs::intern(&[arr_a, int_v])));
        let assoc_node = Type::intern(TypeKind::Assoc(
            a,
            iface,
            TypeArgs::intern(&[a, opt_dead]),
            0,
        ));
        let top = Type::intern(TypeKind::Struct(
            s_pair,
            TypeArgs::intern(&[class_node, assoc_node]),
        ));

        let mut dag = LiveAnyDag::default();
        assert!(!dag.register(&table, Type::I64));
        assert!(!dag.register(&table, Type::array(Type::I64)));
        let closed_compound = Type::array(Type::optional(Type::I64));
        crate::check::join::HELD_FINAL_STEPS.set(0);
        WALKED.set(0);
        assert!(!dag.register(&table, closed_compound));
        assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 0);
        assert_eq!(WALKED.get(), 0);
        assert!(!dag.register(&table, opt_dead));
        // Second call hits cached zero count.
        assert!(!dag.register(&table, opt_dead));
        assert!(dag.register(&table, any_node));
        assert!(dag.register(&table, top));
        // Second call hits cached non-zero count.
        assert!(dag.register(&table, top));

        // Poisoning an unregistered root is a no-op.
        let mut dead_types = VecDeque::new();
        dag.poison_root(root_dead, &mut dead_types);
        assert!(dead_types.is_empty());

        // Poisoning `a` kills `dup_pair`, `arr_a`, `any_node`, and `assoc_node`,
        // while `class_node` and `top` stay live because `enum_b` (`b`) is still live.
        dag.poison_root(root_a, &mut dead_types);
        let mut killed = Vec::new();
        while let Some(ty) = dead_types.pop_front() {
            killed.push(ty);
            dag.propagate_dead(ty, &mut dead_types);
        }
        assert!(killed.contains(&a));
        assert!(killed.contains(&dup_pair));
        assert!(killed.contains(&arr_a));
        assert!(killed.contains(&any_node));
        assert!(killed.contains(&assoc_node));
        assert!(!killed.contains(&class_node));
        assert!(!killed.contains(&top));

        // Poisoning `b` now kills `enum_b`, `class_node`, and `top`.
        dag.poison_root(root_b, &mut dead_types);
        killed.clear();
        while let Some(ty) = dead_types.pop_front() {
            killed.push(ty);
            dag.propagate_dead(ty, &mut dead_types);
        }
        assert!(killed.contains(&b));
        assert!(killed.contains(&enum_b));
        assert!(killed.contains(&class_node));
        assert!(killed.contains(&top));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers every GenericPatTrie branch, cache hit, min-k clash, and budget cap"
    )]
    fn generic_pat_trie_should_index_all_pattern_kinds_and_preserve_first_match_order() {
        let mut table = Table::default();
        let mut all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let mut cache = DefaultingCache::default();
        let s_pair = tir::StructId(0);
        let s_box = tir::StructId(1);
        let e_wrap = tir::EnumId(0);
        let c_wrap = tir::StructId(0);
        let iface_tag = tir::InterfaceId(1);
        let iface = tir::InterfaceId(0);
        let iface_clash = tir::InterfaceId(2);
        let iface_budget = tir::InterfaceId(3);
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
        let box_of = |t| Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[t])));
        let enum_of = |t| Type::intern(TypeKind::Enum(e_wrap, TypeArgs::intern(&[t])));
        let class_of = |t| Type::intern(TypeKind::Struct(c_wrap, TypeArgs::intern(&[t])));
        let any_of = |t| Type::intern(TypeKind::Any(iface_tag, TypeArgs::intern(&[t])));
        let param_assoc = Type::intern(TypeKind::Assoc(p0, iface_tag, TypeArgs::NONE, 0));
        let assoc = |base, id, args| Type::intern(TypeKind::Assoc(base, id, args, 0));

        // Cover array, optional, enum, class, any, parametric Assoc arg, and args-length mismatch.
        for (target, args, out) in [
            (
                pair_of(Type::array(p0), Type::I64),
                TypeArgs::NONE,
                Type::U8,
            ),
            (
                pair_of(Type::optional(p0), Type::I64),
                TypeArgs::NONE,
                Type::BOOL,
            ),
            (pair_of(enum_of(p0), Type::I64), TypeArgs::NONE, Type::CHAR),
            (
                pair_of(class_of(p0), Type::I64),
                TypeArgs::NONE,
                Type::STRING,
            ),
            (pair_of(any_of(p0), Type::I64), TypeArgs::NONE, Type::F64),
            (
                pair_of(p0, Type::BOOL),
                TypeArgs::intern(&[param_assoc]),
                Type::I64,
            ),
            (pair_of(p0, p0), TypeArgs::intern(&[Type::U8]), Type::UNIT),
        ] {
            all.add(
                iface,
                tir::Conformance {
                    type_params: 1,
                    target,
                    args,
                    methods: Vec::new(),
                    assoc: vec![Some(out)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }

        let x1 = table.fresh(Kind::Int, at(1));
        let x2 = table.fresh(Kind::Int, at(2));
        let x3 = table.fresh(Kind::Int, at(3));
        let x4 = table.fresh(Kind::Int, at(4));
        let x5 = table.fresh(Kind::Int, at(5));
        let x6 = table.fresh(Kind::Int, at(6));
        let x7 = table.fresh(Kind::Int, at(7));
        let r1 = table.open_roots(x1)[0];
        let r2 = table.open_roots(x2)[0];

        // Array, optional, enum, class, any queries.
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(Type::array(Type::U8), x1), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::U8, vec![r1]))
        );
        // Same defaulted query hits `cache.selected` (`Some(k)`).
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(Type::array(Type::U8), x2), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::U8, vec![r2]))
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(Type::optional(Type::U8), x3), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::BOOL, vec![table.open_roots(x3)[0]]))
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(enum_of(Type::U8), x4), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::CHAR, vec![table.open_roots(x4)[0]]))
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(class_of(Type::U8), x5), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::STRING, vec![table.open_roots(x5)[0]]))
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(any_of(Type::U8), x6), iface, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::F64, vec![table.open_roots(x6)[0]]))
        );
        // Parametric `Assoc` in `c.args` routes through `exact` and matches identical `T.Item`.
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(
                    pair_of(x7, Type::BOOL),
                    iface,
                    TypeArgs::intern(&[param_assoc]),
                ),
                &mut cache,
            ),
            Some((Type::I64, Vec::new()))
        );
        // Repeated param (`Pair<T, T>`) matches with matching args; wrong args length returns None.
        let x8 = table.fresh(Kind::Int, at(8));
        let x9 = table.fresh(Kind::Int, at(9));
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(x8, x9), iface, TypeArgs::intern(&[Type::U8])),
                &mut cache,
            ),
            Some((
                Type::UNIT,
                vec![table.open_roots(x8)[0], table.open_roots(x9)[0]]
            ))
        );
        // Miss caches `None`, and second identical query hits cached `None`.
        let miss_ty = assoc(pair_of(Type::BOOL, Type::STRING), iface, TypeArgs::NONE);
        assert_eq!(
            table.normalize_open_defaulting_with(&all, &loops, miss_ty, &mut cache),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting_with(&all, &loops, miss_ty, &mut cache),
            None
        );
        // Querying missing array / optional / nominal children exercises None structural lookups.
        let miss_struct = assoc(
            pair_of(Type::array(Type::I64), Type::STRING),
            iface,
            TypeArgs::NONE,
        );
        assert_eq!(
            table.normalize_open_defaulting_with(&all, &loops, miss_struct, &mut cache),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(
                    pair_of(Type::optional(Type::I64), Type::STRING),
                    iface,
                    TypeArgs::NONE
                ),
                &mut cache,
            ),
            None
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(box_of(Type::I64), Type::I64), iface, TypeArgs::NONE),
                &mut cache,
            ),
            None
        );

        // Clashing conformances preserve minimum `k` even when `exact` runs before `wild`.
        // `k = 0` uses `wild` at slot 0; `k = 1` uses `exact[i64]` at slot 0.
        // `query` visits `exact` (`k = 1`), then `wild` (`k = 0`), then `k = 2` (`k >= best_k`).
        for (pat, out) in [
            (pair_of(p0, Type::I64), Type::U8),
            (pair_of(Type::I64, p0), Type::BOOL),
            (pair_of(p0, p0), Type::CHAR),
        ] {
            all.add(
                iface_clash,
                tir::Conformance {
                    type_params: 1,
                    target: pat,
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc: vec![Some(out)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
        }
        let c1 = table.fresh(Kind::Int, at(10));
        let c2 = table.fresh(Kind::Int, at(11));
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(pair_of(c1, c2), iface_clash, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::U8, vec![table.open_roots(c2)[0]]))
        );

        // Deep parametric target exceeds `MAX_PAT_TRIE_NODES` and falls back to `wild` cleanly.
        let mut deep_pat = p0;
        let mut deep_got = table.fresh(Kind::Int, at(12));
        for _ in 0..=MAX_PAT_TRIE_NODES {
            deep_pat = box_of(deep_pat);
            deep_got = box_of(deep_got);
        }
        all.add(
            iface_budget,
            tir::Conformance {
                type_params: 1,
                target: deep_pat,
                args: TypeArgs::NONE,
                methods: Vec::new(),
                assoc: vec![Some(Type::U8)],
                bounds: Vec::new(),
                no_copy: Vec::new(),
            },
        );
        assert_eq!(
            table.normalize_open_defaulting_with(
                &all,
                &loops,
                assoc(deep_got, iface_budget, TypeArgs::NONE),
                &mut cache,
            ),
            Some((Type::U8, Vec::new()))
        );
    }

    #[test]
    fn generic_pat_trie_should_cap_expansion_budget_for_array_optional_and_nominal() {
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let mut arr = p0;
        let mut opt = p0;
        let mut nom = p0;
        for _ in 0..70 {
            arr = Type::array(arr);
            opt = Type::optional(opt);
            nom = Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(&[nom])));
        }
        for ty in [arr, opt, nom] {
            let mut trie = GenericPatTrie::default();
            crate::check::join::HELD_FINAL_STEPS.set(0);
            trie.insert(ty, TypeArgs::NONE, 0);
            assert_eq!(
                crate::check::join::HELD_FINAL_STEPS.get(),
                MAX_PAT_TRIE_NODES + 1
            );
        }
    }

    #[test]
    fn held_watched_and_outside_should_split_want_and_value_roots() {
        let mut table = Table::default();
        let a = table.fresh(Kind::Int, at(1));
        let b = table.fresh(Kind::Int, at(2));
        let (watched, outside) = table.held_watched_and_outside(a, &[a, b]);
        assert_eq!(watched, vec![table.find_root(0)]);
        assert_eq!(outside, vec![table.find_root(1)]);
        assert_ne!(watched, outside);
    }

    #[test]
    fn leaf_part_and_leaf_fits_should_handle_nested_arrays_params_and_nominals() {
        let hole = Symbol::intern("T");
        let param = Type::intern(TypeKind::Param(hole, MARK_INDEX));
        let other = Type::intern(TypeKind::Param(Symbol::intern("U"), MARK_INDEX));
        let assoc_t = Type::intern(TypeKind::Assoc(
            param,
            tir::InterfaceId(0),
            TypeArgs::NONE,
            0,
        ));
        let struct0 =
            |arg| Type::intern(TypeKind::Struct(tir::StructId(0), TypeArgs::intern(&[arg])));
        let struct1 =
            |arg| Type::intern(TypeKind::Struct(tir::StructId(1), TypeArgs::intern(&[arg])));

        let mut table = Table::default();
        let open = table.fresh(Kind::Any, at(1));

        // `leaf_part` accepts `Optional(Param)` with `Array` and rejects other params or scalars.
        assert_eq!(
            leaf_part(
                &table,
                Type::optional(param),
                hole,
                Type::array(Type::I64),
                1
            ),
            Some(Type::array(Type::I64))
        );
        assert_eq!(
            leaf_part(
                &table,
                Type::optional(other),
                hole,
                Type::array(Type::I64),
                1
            ),
            None
        );
        assert_eq!(
            leaf_part(&table, Type::optional(param), hole, Type::I64, 1),
            None
        );

        // `leaf_fits_exact` via `depth == 0` checks nested array shape and open `Infer` elements.
        assert!(leaf_fits(Type::I64, Type::STRING, 0));
        assert!(!leaf_fits(Type::array(Type::optional(param)), Type::I64, 0));
        assert!(!leaf_fits(
            Type::array(Type::optional(param)),
            Type::array(Type::I64),
            0
        ));
        assert!(leaf_fits(
            Type::array(Type::optional(param)),
            Type::array(Type::optional(Type::I64)),
            0
        ));
        assert!(leaf_fits(
            Type::optional(Type::array(param)),
            Type::array(open),
            0
        ));

        // `leaf_fits` at `depth > 0` covers concrete places, open leaves, params, and nominals.
        assert!(leaf_fits(Type::I64, Type::STRING, 1));
        assert!(leaf_fits(param, open, 1));
        assert!(leaf_fits(param, Type::I64, 1));
        assert!(leaf_fits(assoc_t, Type::I64, 1));
        assert!(leaf_fits(Type::optional(param), Type::array(Type::I64), 1));
        assert!(!leaf_fits(Type::optional(param), Type::I64, 1));
        assert!(leaf_fits(struct0(param), struct0(Type::I64), 1));
        assert!(!leaf_fits(struct0(param), struct1(Type::I64), 1));

        // Decrementing `depth` in `Optional`/`Optional` and `Optional`/`Array` arms stops inner
        // peeling once `depth == 0`.
        let opt_arr_opt_arr_param = Type::optional(Type::array(Type::optional(Type::array(param))));
        let opt_arr_arr_i64 = Type::optional(Type::array(Type::array(Type::I64)));
        assert_eq!(
            leaf_part(&table, opt_arr_opt_arr_param, hole, opt_arr_arr_i64, 1),
            None
        );
        assert!(!leaf_fits(opt_arr_opt_arr_param, opt_arr_arr_i64, 1));

        let opt_arr_arr_opt_arr_param =
            Type::optional(Type::array(Type::array(Type::optional(Type::array(param)))));
        let arr_arr_arr_i64 = Type::array(Type::array(Type::array(Type::I64)));
        assert!(!leaf_fits(opt_arr_arr_opt_arr_param, arr_arr_arr_i64, 1));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers symbolic Assoc defaulting and each guard"
    )]
    fn normalize_open_defaulting_should_default_symbolic_assoc_ints_and_preserve_guards() {
        let mut table = Table::default();
        let all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let iface_source = tir::InterfaceId(0);
        let iface_wrap = tir::InterfaceId(1);
        let iface_tag = tir::InterfaceId(2);
        let iface_other = tir::InterfaceId(3);
        let iface_any = tir::InterfaceId(4);
        let s_pair = tir::StructId(0);
        let c_box = tir::StructId(0);
        let e_maybe = tir::EnumId(0);
        let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let p_w = Type::intern(TypeKind::Param(Symbol::intern("W"), 1));
        let p_u = Type::intern(TypeKind::Param(Symbol::intern("U"), 2));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
        let assoc = |base, iface, args: &[Type]| {
            Type::intern(TypeKind::Assoc(base, iface, TypeArgs::intern(args), 0))
        };

        // Guard assertions: non-Int, non-param-rooted, and unresolved open-Assoc args stay `None`.
        let any_var = table.fresh(Kind::Any, at(1));
        let guard_int = table.fresh(Kind::Int, at(2));
        let guard_x = table.fresh(Kind::Int, at(3));
        let guard_y = table.fresh(Kind::Int, at(4));
        let open_non_param = assoc(pair_of(p_t, guard_int), iface_other, &[]);
        for (row, ty) in [
            (
                "param_assoc_with_any_arg, unchanged",
                assoc(p_t, iface_source, &[any_var]),
            ),
            (
                "non_param_nominal_base_with_int_arg, unchanged",
                assoc(pair_of(p_t, Type::I64), iface_source, &[guard_x]),
            ),
            (
                "closed_non_param_assoc_base_with_int_arg, unchanged",
                assoc(
                    assoc(pair_of(p_t, Type::I64), iface_wrap, &[]),
                    iface_source,
                    &[guard_x],
                ),
            ),
            (
                "non_param_assoc_base_closed_by_symbolic_arg, unchanged",
                assoc(
                    assoc(
                        pair_of(p_t, Type::I64),
                        iface_wrap,
                        &[assoc(p_t, iface_source, &[guard_y])],
                    ),
                    iface_source,
                    &[guard_x],
                ),
            ),
            (
                "unresolved_open_assoc_arg, unchanged",
                assoc(p_t, iface_source, &[open_non_param]),
            ),
            (
                "unresolved_open_assoc_in_pair_arg, unchanged",
                assoc(p_t, iface_source, &[pair_of(open_non_param, guard_x)]),
            ),
            (
                "unresolved_open_assoc_in_array_arg, unchanged",
                assoc(p_t, iface_source, &[Type::array(open_non_param)]),
            ),
            (
                "unresolved_open_assoc_in_optional_arg, unchanged",
                assoc(p_t, iface_source, &[Type::optional(open_non_param)]),
            ),
            ("open_non_param_assoc_top, unchanged", open_non_param),
        ] {
            assert_eq!(
                table.normalize_open_defaulting(&all, &loops, ty),
                None,
                "guard `{row}` should return None"
            );
        }

        // Direct symbolic `Assoc` on a type parameter defaults its open integer argument.
        let x1 = table.fresh(Kind::Int, at(10));
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, assoc(p_t, iface_source, &[x1])),
            Some((
                assoc(p_t, iface_source, &[Type::I64]),
                vec![table.open_roots(x1)[0]],
            ))
        );

        // Chained symbolic `Assoc` defaults both outer and inner open integer arguments.
        let y2 = table.fresh(Kind::Int, at(11));
        let x2 = table.fresh(Kind::Int, at(12));
        let nested_open = assoc(assoc(p_w, iface_wrap, &[y2]), iface_source, &[x2]);
        let nested_want = assoc(
            assoc(p_w, iface_wrap, &[Type::I64]),
            iface_source,
            &[Type::I64],
        );
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, nested_open),
            Some((
                nested_want,
                vec![table.open_roots(y2)[0], table.open_roots(x2)[0]],
            ))
        );

        // Chained symbolic `Assoc` with empty outer args re-interns when its base changes.
        let y2b = table.fresh(Kind::Int, at(18));
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(assoc(p_w, iface_wrap, &[y2b]), iface_source, &[]),
            ),
            Some((
                assoc(assoc(p_w, iface_wrap, &[Type::I64]), iface_source, &[]),
                vec![table.open_roots(y2b)[0]],
            ))
        );

        // Chained symbolic `Assoc` with a closed inner `Assoc` base defaults the outer argument.
        let x3 = table.fresh(Kind::Int, at(13));
        let closed_inner = assoc(p_w, iface_wrap, &[]);
        assert_eq!(
            table
                .normalize_open_defaulting(&all, &loops, assoc(closed_inner, iface_source, &[x3]),),
            Some((
                assoc(closed_inner, iface_source, &[Type::I64]),
                vec![table.open_roots(x3)[0]],
            ))
        );

        // Symbolic `Assoc` nested inside another symbolic `Assoc` argument defaults the inner arg.
        let x4 = table.fresh(Kind::Int, at(14));
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                assoc(p_u, iface_tag, &[assoc(p_t, iface_source, &[x4])]),
            ),
            Some((
                assoc(p_u, iface_tag, &[assoc(p_t, iface_source, &[Type::I64])]),
                vec![table.open_roots(x4)[0]],
            ))
        );

        // Sibling open integer outside symbolic `Assoc` stays open.
        let x5 = table.fresh(Kind::Int, at(15));
        let y5 = table.fresh(Kind::Int, at(16));
        assert_eq!(
            table.normalize_open_defaulting(
                &all,
                &loops,
                pair_of(assoc(p_t, iface_source, &[x5]), y5),
            ),
            Some((
                pair_of(assoc(p_t, iface_source, &[Type::I64]), y5),
                vec![table.open_roots(x5)[0]],
            ))
        );

        // `Array`, `Optional`, `Class`, `Enum`, and `Any` wrappers default the inner `Assoc`.
        let x6 = table.fresh(Kind::Int, at(17));
        let r_x6 = table.open_roots(x6)[0];
        let inner_open = assoc(p_t, iface_source, &[x6]);
        let inner_done = assoc(p_t, iface_source, &[Type::I64]);
        for (row, open_wrap, done_wrap) in [
            ("array", Type::array(inner_open), Type::array(inner_done)),
            (
                "optional",
                Type::optional(inner_open),
                Type::optional(inner_done),
            ),
            (
                "struct",
                Type::intern(TypeKind::Struct(c_box, TypeArgs::intern(&[inner_open]))),
                Type::intern(TypeKind::Struct(c_box, TypeArgs::intern(&[inner_done]))),
            ),
            (
                "enum",
                Type::intern(TypeKind::Enum(e_maybe, TypeArgs::intern(&[inner_open]))),
                Type::intern(TypeKind::Enum(e_maybe, TypeArgs::intern(&[inner_done]))),
            ),
            (
                "any",
                Type::intern(TypeKind::Any(iface_any, TypeArgs::intern(&[inner_open]))),
                Type::intern(TypeKind::Any(iface_any, TypeArgs::intern(&[inner_done]))),
            ),
        ] {
            assert_eq!(
                table.normalize_open_defaulting(&all, &loops, open_wrap),
                Some((done_wrap, vec![r_x6])),
                "wrapper `{row}` should default inner symbolic Assoc"
            );
        }

        // Closed symbolic `Assoc` skips `default_symbolic_assoc_ints`.
        let closed_symbolic = assoc(p_t, iface_source, &[Type::I64]);
        crate::check::join::HELD_FINAL_STEPS.set(0);
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, closed_symbolic),
            Some((closed_symbolic, Vec::new()))
        );
        assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 0);

        // Closed `Array` and `Optional` wrapping symbolic `Assoc` skip descending.
        let closed_arr = Type::array(closed_symbolic);
        let closed_opt = Type::optional(closed_symbolic);
        for (row, closed_wrap) in [("array", closed_arr), ("optional", closed_opt)] {
            crate::check::join::HELD_FINAL_STEPS.set(0);
            assert_eq!(
                table.normalize_open_defaulting(&all, &loops, pair_of(closed_wrap, inner_open)),
                Some((pair_of(closed_wrap, inner_done), vec![r_x6])),
                "closed `{row}` wrapper should short-circuit"
            );
            // Outer `Pair`, closed wrapper, and open `Assoc` take 3 steps without descending.
            assert_eq!(
                crate::check::join::HELD_FINAL_STEPS.get(),
                3,
                "closed `{row}` wrapper should not descend into inner Assoc"
            );
        }

        // Closed nominal wrapping symbolic `Assoc` skips descending.
        let closed_pair = pair_of(closed_symbolic, Type::I64);
        crate::check::join::HELD_FINAL_STEPS.set(0);
        assert_eq!(
            table.normalize_open_defaulting(&all, &loops, pair_of(closed_pair, inner_open)),
            Some((pair_of(closed_pair, inner_done), vec![r_x6]))
        );
        assert_eq!(crate::check::join::HELD_FINAL_STEPS.get(), 3);
    }

    #[test]
    fn default_symbolic_assoc_ints_should_scale_linearly() {
        let all = tir::Conformances::default();
        let loops = RefCell::new(FxHashMap::default());
        let iface_source = tir::InterfaceId(0);
        let s_pair = tir::StructId(0);
        let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
        let assoc = |base, args: &[Type]| {
            Type::intern(TypeKind::Assoc(
                base,
                iface_source,
                TypeArgs::intern(args),
                0,
            ))
        };

        crate::mir::tests::assert_near_linear_for_at("nested symbolic assoc chain: ", 32, |d| {
            let mut table = Table::default();
            let mut ty = p_t;
            let mut want = p_t;
            for i in 0..d {
                let x = table.fresh(Kind::Int, at(i));
                ty = assoc(ty, &[x]);
                want = assoc(want, &[Type::I64]);
            }
            crate::check::join::HELD_FINAL_STEPS.set(0);
            let (norm, used) = table
                .normalize_open_defaulting(&all, &loops, ty)
                .expect("nested symbolic assoc chain should default");
            assert_eq!(norm, want);
            assert_eq!(used.len(), d);
            crate::check::join::HELD_FINAL_STEPS.get()
        });

        crate::mir::tests::assert_near_linear_for_at("shared concrete DAG args: ", 16, |n| {
            let mut table = Table::default();
            let mut dag = Type::I64;
            for _ in 0..n {
                dag = pair_of(dag, dag);
            }
            let calls: Vec<_> = (0..n)
                .map(|i| {
                    let x = table.fresh(Kind::Int, at(i));
                    (
                        assoc(p_t, &[pair_of(dag, x)]),
                        assoc(p_t, &[pair_of(dag, Type::I64)]),
                        table.open_roots(x)[0],
                    )
                })
                .collect();
            crate::check::join::HELD_FINAL_STEPS.set(0);
            for (ty, want, root) in calls {
                let (norm, used) = table
                    .normalize_open_defaulting(&all, &loops, ty)
                    .expect("symbolic assoc with concrete DAG arg should default");
                assert_eq!(norm, want);
                assert_eq!(used, vec![root]);
            }
            crate::check::join::HELD_FINAL_STEPS.get()
        });

        crate::mir::tests::assert_near_linear_for_at("shared open assoc DAG: ", 16, |d| {
            let mut table = Table::default();
            let x = table.fresh(Kind::Int, at(0));
            let root = table.open_roots(x)[0];
            let mut ty = assoc(p_t, &[x]);
            let mut want = assoc(p_t, &[Type::I64]);
            for _ in 0..d {
                ty = pair_of(ty, ty);
                want = pair_of(want, want);
            }
            crate::check::join::HELD_FINAL_STEPS.set(0);
            let (norm, used) = table
                .normalize_open_defaulting(&all, &loops, ty)
                .expect("shared open assoc DAG should default");
            assert_eq!(norm, want);
            assert_eq!(used, vec![root]);
            crate::check::join::HELD_FINAL_STEPS.get()
        });
    }

    #[test]
    fn default_symbolic_assoc_ints_should_not_overflow_small_stack() {
        const STACK: usize = 64 * 1024;
        // Without `ensure_stack`, 1,500 levels abort with stack overflow on this 64 KiB stack.
        let levels = 1_500;
        let (done, want, count) = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let mut table = Table::default();
                let iface = tir::InterfaceId(0);
                let p_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
                let mut ty = p_t;
                let mut want = p_t;
                for i in 0..levels {
                    let x = table.fresh(Kind::Int, at(i));
                    ty = Type::intern(TypeKind::Assoc(ty, iface, TypeArgs::intern(&[x]), 0));
                    want = Type::intern(TypeKind::Assoc(
                        want,
                        iface,
                        TypeArgs::intern(&[Type::I64]),
                        0,
                    ));
                }
                let mut used = Vec::new();
                let done = table.default_symbolic_assoc_ints(ty, &mut used);
                (done, want, used.len())
            })
            .expect("the thread should start")
            .join()
            .expect("the walk should not panic");
        assert_eq!(done, want);
        assert_eq!(count, levels);
    }

    #[test]
    fn unify_speculative_should_roll_back_and_skip_binding_circle() {
        let pair_id = tir::StructId(0);
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let mut table = Table::default();
        let vars: Vec<Type> = (0..5).map(|i| table.fresh(Kind::Int, at(i))).collect();
        for &v in &vars[1..] {
            assert!(
                table.unify(vars[0], v).is_some(),
                "unioning open int variables should succeed"
            );
        }
        let v_ok = table.fresh(Kind::Int, at(10));

        BIND_CIRCLE_STEPS.set(0);
        let mut budget = 64;
        let ok = table.unify_speculative(
            pair(vars[0], v_ok),
            pair(Type::U8, Type::U8),
            &mut budget,
            |_, _| Ok(None),
            |_, _, _| true,
        );
        assert_eq!(ok, Some(true), "matching speculative trial should succeed");
        assert_eq!(
            BIND_CIRCLE_STEPS.get(),
            0,
            "speculative bind should skip the union-find circle"
        );
        assert!(
            table.resolve(vars[0]).holds_infer(),
            "successful speculative trial should roll back the shared root"
        );
        assert_eq!(
            table.resolve(v_ok),
            v_ok,
            "successful speculative trial should roll back the second variable"
        );

        // Arg 1 pops first (LIFO) and binds `vars[0] = u8` before arg 0 conflicts.
        BIND_CIRCLE_STEPS.set(0);
        let mut budget = 64;
        let conflict = table.unify_speculative(
            pair(Type::STRING, vars[0]),
            pair(Type::BOOL, Type::U8),
            &mut budget,
            |_, _| Ok(None),
            |_, _, _| true,
        );
        assert_eq!(
            conflict,
            Some(false),
            "conflicting speculative trial should return Some(false)"
        );
        assert_eq!(
            BIND_CIRCLE_STEPS.get(),
            0,
            "conflicting speculative bind should skip the union-find circle"
        );
        assert!(
            table.resolve(vars[0]).holds_infer(),
            "conflicting speculative trial should roll back partial binds"
        );

        BIND_CIRCLE_STEPS.set(0);
        assert!(
            table.unify(vars[0], Type::U8).is_some(),
            "normal unify should bind the shared circle"
        );
        assert_eq!(
            BIND_CIRCLE_STEPS.get(),
            5,
            "normal bind should walk all five circle nodes"
        );
    }

    #[test]
    fn unify_speculative_should_stop_when_budget_runs_out() {
        let wide_id = tir::StructId(0);
        let iface = tir::InterfaceId(0);
        let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        let mut table = Table::default();
        let v = table.fresh(Kind::Int, at(0));
        let mut zero_budget = 0;
        assert_eq!(
            table.unify_speculative(
                v,
                Type::U8,
                &mut zero_budget,
                |_, _| Ok(None),
                |_, _, _| true
            ),
            None,
            "zero budget should stop immediately"
        );
        assert_eq!(table.resolve(v), v, "zero budget should leave v unbound");

        let mut exact_budget = 1;
        assert_eq!(
            table.unify_speculative(
                v,
                Type::U8,
                &mut exact_budget,
                |_, _| Ok(None),
                |_, _, _| true
            ),
            Some(true),
            "exact budget of one should succeed for a single work item"
        );
        assert_eq!(exact_budget, 0, "exact budget should drain cleanly to zero");

        let vars: Vec<Type> = (0..10).map(|i| table.fresh(Kind::Int, at(i + 1))).collect();
        let wide_open = wide(&vars);
        let wide_closed = wide(&[Type::U8; 10]);
        UNIFY_WORK_STEPS.set(0);
        let mut budget = 5;
        assert_eq!(
            table.unify_speculative(
                wide_open,
                wide_closed,
                &mut budget,
                |_, _| Ok(None),
                |_, _, _| true,
            ),
            None,
            "wide nominal arguments should exhaust small budget before pairing"
        );
        assert_eq!(budget, 0, "exhausted nominal budget should reach zero");
        assert_eq!(
            UNIFY_WORK_STEPS.get(),
            1,
            "nominal budget check should stop after the outer pop"
        );

        // Unmemoized `assoc(wide_open)` misses `rebuilt` across all ten variables in `resolve`.
        let wide_assoc = assoc(wide_open);
        UNIFY_WAKE_STEPS.set(0);
        let mut budget = 5;
        assert_eq!(
            table.unify_speculative(
                wide_assoc,
                Type::STRING,
                &mut budget,
                |_, _| Ok(None),
                |_, _, _| true,
            ),
            None,
            "unmemoized assoc normalization should charge memo misses against budget"
        );
        assert_eq!(
            UNIFY_WAKE_STEPS.get(),
            0,
            "memo budget exhaustion should stop before defer_assoc registers waiters"
        );

        // Pre-resolve outside the snapshot so `memo_delta == 0` and all three `defer_assoc` sites
        // hit the `register_open_type` and `mark_phase2` budget checks.
        let _ = table.resolve(wide_assoc);
        let v_int = table.fresh(Kind::Int, at(20));
        for (row, left, right, start_budget) in [
            ("assoc_vs_string", wide_assoc, Type::STRING, 5usize),
            ("var_vs_assoc", v_int, wide_assoc, 5),
            ("assoc_vs_var", wide_assoc, v_int, 5),
            ("defer_mark_phase2", wide_assoc, Type::STRING, 12),
        ] {
            UNIFY_WAKE_STEPS.set(0);
            let mut b = start_budget;
            assert_eq!(
                table.unify_speculative(left, right, &mut b, |_, _| Ok(None), |_, _, _| true),
                None,
                "row `{row}` should stop when defer_assoc exhausts budget"
            );
            assert_eq!(b, 0, "row `{row}` should drain budget to zero");
            assert!(
                UNIFY_WAKE_STEPS.get() > 0,
                "row `{row}` should reach register_open_type before stopping"
            );
        }
    }

    #[test]
    fn unify_speculative_should_stop_on_phase_two_and_wake_budget() {
        let pair_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let wide_id = tir::StructId(2);
        let iface = tir::InterfaceId(0);
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        let mut table = Table::default();
        let root_var = table.fresh(Kind::Any, at(0));
        let root_assoc = assoc(root_var);
        let leaves: Vec<Type> = (0..6).map(|i| table.fresh(Kind::Int, at(i + 1))).collect();
        let wrapped: Vec<Type> = leaves.iter().copied().map(boxed).collect();
        let nested_open = wide(&wrapped);
        let _ = table.resolve(root_assoc);
        let _ = table.resolve(nested_open);

        // Arg 1 (`root_assoc`) pops first (LIFO) and defers before arg 0 binds `root_var`.
        let lhs = pair(root_var, root_assoc);
        let rhs = pair(nested_open, Type::STRING);

        // Budget 10 exhausts inside `wake_deferred_assoc -> register_open_type` (needs 18).
        let mut reg_budget = 10;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut reg_budget, |_, _| Ok(None), |_, _, _| true),
            None,
            "budget 10 should stop inside wake_deferred_assoc register_open_type"
        );
        assert_eq!(reg_budget, 0, "register_open_type stop should drain budget");
        assert_eq!(
            table.resolve(root_var),
            root_var,
            "register_open_type stop should roll back root_var"
        );

        // Budget 20 passes `register_open_type` (18) and stops inside `mark_phase2` (needs 24).
        let mut phase2_budget = 20;
        assert_eq!(
            table.unify_speculative(
                lhs,
                rhs,
                &mut phase2_budget,
                |_, _| Ok(None),
                |_, _, _| true
            ),
            None,
            "budget 20 should stop inside wake_deferred_assoc mark_phase2"
        );
        assert_eq!(phase2_budget, 0, "mark_phase2 stop should drain budget");
        assert_eq!(
            table.resolve(root_var),
            root_var,
            "mark_phase2 stop should roll back root_var"
        );

        let mut full_budget = 64;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut full_budget, |_, _| Ok(None), |_, _, _| true),
            Some(false),
            "sufficient budget should finish wake_deferred_assoc and report conflict"
        );
        assert!(full_budget > 0, "sufficient budget should keep remainder");
        assert_eq!(
            table.resolve(root_var),
            root_var,
            "completed speculative trial should leave root_var unbound"
        );
    }

    #[test]
    fn for_each_open_child_budgeted_should_charge_arity_before_iterating() {
        let wide_id = tir::StructId(0);
        let iface = tir::InterfaceId(0);
        let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));

        let mut table = Table::default();
        let x0 = table.fresh(Kind::Int, at(0));
        let dup_wide = wide(&[x0; 8]);
        let closed_wide = wide(&[
            Type::I64,
            Type::I64,
            Type::I64,
            Type::I64,
            Type::I64,
            Type::I64,
            Type::I64,
            x0,
        ]);
        for (row, ty) in [("dup_open", dup_wide), ("mostly_closed", closed_wide)] {
            OPEN_CHILD_STEPS.set(0);
            let mut rem = 7;
            assert!(
                for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_err(),
                "row `{row}` should stop before iterating eight children"
            );
            assert_eq!(rem, 0, "row `{row}` should drain budget");
            assert_eq!(
                OPEN_CHILD_STEPS.get(),
                0,
                "row `{row}` should inspect zero children when budget is short"
            );
            let mut rem = 8;
            let mut seen = 0usize;
            assert!(
                for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| seen += 1).is_ok(),
                "row `{row}` should succeed with exact arity budget"
            );
            assert_eq!(rem, 0);
            assert_eq!(OPEN_CHILD_STEPS.get(), 8);
            assert!(seen > 0);
        }

        let assoc_ty = Type::intern(TypeKind::Assoc(
            x0,
            iface,
            TypeArgs::intern(&[Type::I64, Type::I64, Type::I64]),
            0,
        ));
        OPEN_CHILD_STEPS.set(0);
        let mut rem = 3;
        assert!(for_each_open_child_budgeted(assoc_ty, &mut Some(&mut rem), |_| {}).is_err());
        assert_eq!(OPEN_CHILD_STEPS.get(), 0);
        let mut rem = 4;
        assert!(for_each_open_child_budgeted(assoc_ty, &mut Some(&mut rem), |_| {}).is_ok());
        assert_eq!(rem, 0);
        assert_eq!(OPEN_CHILD_STEPS.get(), 4);

        for ty in [Type::array(x0), Type::optional(x0)] {
            let mut rem = 0;
            assert!(for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_err());
            let mut rem = 1;
            assert!(for_each_open_child_budgeted(ty, &mut Some(&mut rem), |_| {}).is_ok());
            assert_eq!(rem, 0);
        }
        let mut rem = 0;
        assert!(for_each_open_child_budgeted(Type::I64, &mut Some(&mut rem), |_| {}).is_ok());
    }

    #[test]
    fn resolve_budgeted_should_charge_arity_and_memo_hits() {
        let wide_id = tir::StructId(0);
        let wide = |xs: &[Type]| Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(xs)));

        let mut table = Table::default();
        let mut rem = 0;
        assert_eq!(
            table
                .resolve_budgeted(Type::I64, &mut Some(&mut rem))
                .expect("closed resolve should not hit a budget"),
            Type::I64,
        );

        let vars: Vec<Type> = (1..=8).map(|i| table.fresh(Kind::Int, at(i))).collect();
        let cold_wide = wide(&vars);
        REBUILD_ARG_STEPS.set(0);
        let mut rem = 8;
        assert!(
            table
                .resolve_budgeted(cold_wide, &mut Some(&mut rem))
                .is_err()
        );
        assert_eq!(rem, 0);
        assert_eq!(REBUILD_ARG_STEPS.get(), 0);
        let mut rem = 17;
        assert_eq!(
            table
                .resolve_budgeted(cold_wide, &mut Some(&mut rem))
                .expect("exact resolve budget should succeed"),
            cold_wide,
        );
        assert_eq!(rem, 0);
        assert_eq!(REBUILD_ARG_STEPS.get(), 8);

        // Memo hit on `cold_wide` still charges 1 step before returning.
        VISITS.set(0);
        REBUILD_ARG_STEPS.set(0);
        let mut rem = 0;
        assert!(
            table
                .resolve_budgeted(cold_wide, &mut Some(&mut rem))
                .is_err()
        );
        assert_eq!(VISITS.get(), 0);
        let mut rem = 1;
        assert_eq!(
            table
                .resolve_budgeted(cold_wide, &mut Some(&mut rem))
                .expect("budget of one should pay for a memo hit"),
            cold_wide,
        );
        assert_eq!(rem, 0);
        assert_eq!(VISITS.get(), 1);
        assert_eq!(REBUILD_ARG_STEPS.get(), 0);
    }

    #[test]
    fn resolve_and_normalize_budgeted_should_propagate_exhaustion_through_wrappers() {
        let wide_id = tir::StructId(0);
        let iface = tir::InterfaceId(0);
        let mut table = Table::default();
        let bound_var = table.fresh(Kind::Any, at(20));
        let bound_target = table.fresh(Kind::Int, at(21));
        assert!(table.unify(bound_var, Type::array(bound_target)).is_some());
        let inner_var = table.fresh(Kind::Int, at(22));
        for (row, ty) in [
            ("bound_var", bound_var),
            ("array", Type::array(inner_var)),
            ("optional", Type::optional(inner_var)),
            (
                "struct",
                Type::intern(TypeKind::Struct(wide_id, TypeArgs::intern(&[inner_var]))),
            ),
            (
                "enum",
                Type::intern(TypeKind::Enum(
                    tir::EnumId(0),
                    TypeArgs::intern(&[inner_var]),
                )),
            ),
            (
                "any",
                Type::intern(TypeKind::Any(iface, TypeArgs::intern(&[inner_var]))),
            ),
            (
                "assoc_base",
                Type::intern(TypeKind::Assoc(inner_var, iface, TypeArgs::NONE, 0)),
            ),
            (
                "assoc_args",
                Type::intern(TypeKind::Assoc(
                    Type::I64,
                    iface,
                    TypeArgs::intern(&[inner_var]),
                    0,
                )),
            ),
        ] {
            let mut rem = 1;
            let res = table.resolve_budgeted(ty, &mut Some(&mut rem));
            assert!(res.is_err(), "row `{row}` should stop on budget: {res:?}");
            assert_eq!(rem, 0, "row `{row}` should drain budget");
        }

        let loops = RefCell::new(super::super::StuckChoices::default());
        let conformances = tir::Conformances::default();
        for ty in [
            Type::intern(TypeKind::Assoc(inner_var, iface, TypeArgs::NONE, 0)),
            Type::intern(TypeKind::Assoc(Type::I64, iface, TypeArgs::NONE, 0)),
        ] {
            let mut rem = 0;
            assert_eq!(
                super::super::assoc::normalize_unify_budgeted(
                    &conformances,
                    &loops,
                    ty,
                    &mut Some(&mut rem),
                ),
                Err(BudgetExhausted),
            );
        }
    }

    #[test]
    fn unify_speculative_should_stop_on_union_bind_closed_and_queue_wake_budget() {
        let pair_id = tir::StructId(0);
        let box_id = tir::StructId(1);
        let iface = tir::InterfaceId(0);
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let boxed = |x| Type::intern(TypeKind::Struct(box_id, TypeArgs::intern(&[x])));
        let assoc_k = |base, k| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, k));

        // Closed bind + `closed_queue` + `queue_woken_keys` sweep across every stop point.
        let mut table = Table::default();
        let v0 = table.fresh(Kind::Int, at(0));
        let wrapped = boxed(v0);
        let target = assoc_k(boxed(Type::U8), 0);
        let a = assoc_k(wrapped, 0);
        let lhs = pair(v0, a);
        let rhs = pair(Type::U8, Type::STRING);
        let norm =
            |ty: Type, _: &mut Option<&mut usize>| Ok((ty == target).then_some(Type::STRING));
        let mut full = 256;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut full, norm, |_, _, _| false),
            Some(true),
        );
        let exact = 256 - full;
        for start in 0..exact {
            let mut rem = start;
            assert_eq!(
                table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| false),
                None,
                "closed-wake budget {start} (exact {exact}) should stop cleanly"
            );
            assert_eq!(rem, 0);
            assert_eq!(table.resolve(v0), v0);
        }
        let mut rem = exact;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| false),
            Some(true),
        );
        assert_eq!(rem, 0);
        assert_eq!(table.resolve(v0), v0);

        // `Undo::Union` merging deferred parents across every stop point.
        let u0 = table.fresh(Kind::Any, at(1));
        let u1 = table.fresh(Kind::Any, at(2));
        let u_lhs = pair(
            u0,
            pair(
                pair(assoc_k(u0, 0), assoc_k(u0, 1)),
                pair(assoc_k(u1, 0), assoc_k(u1, 1)),
            ),
        );
        let u_rhs = pair(
            u1,
            pair(
                pair(Type::STRING, Type::STRING),
                pair(Type::STRING, Type::STRING),
            ),
        );
        let mut full = 256;
        assert_eq!(
            table.unify_speculative(u_lhs, u_rhs, &mut full, |_, _| Ok(None), |_, _, _| true),
            Some(false),
        );
        let exact = 256 - full;
        for start in 0..exact {
            let mut rem = start;
            assert_eq!(
                table.unify_speculative(u_lhs, u_rhs, &mut rem, |_, _| Ok(None), |_, _, _| true),
                None,
                "union-wake budget {start} (exact {exact}) should stop cleanly"
            );
            assert_eq!(rem, 0);
            assert_ne!(table.resolve(u0), table.resolve(u1));
        }
    }

    #[test]
    fn unify_speculative_should_stop_on_wake_dirty_assoc_and_final_conflict_budget() {
        let pair_id = tir::StructId(0);
        let iface = tir::InterfaceId(0);
        let pair = |a, b| Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[a, b])));
        let assoc = |base| Type::intern(TypeKind::Assoc(base, iface, TypeArgs::NONE, 0));

        // Phase-2 dirty wakeup through `queue`, `phase2_parents`, `assoc_keys`, `candidate_keys`,
        // `side_progress`, and budgeted `normalize`.
        let mut table = Table::default();
        let v0 = table.fresh(Kind::Int, at(0));
        let v1 = table.fresh(Kind::Int, at(1));
        let a = assoc(pair(v0, v1));
        let partial = assoc(pair(Type::U8, v1));
        let lhs = pair(v0, a);
        let rhs = pair(Type::U8, Type::STRING);
        let norm = |ty: Type, budget: &mut Option<&mut usize>| {
            spend_budget(budget, 1).map_err(|BudgetExhausted| UnifyStop::Budget)?;
            Ok((ty == partial).then_some(Type::STRING))
        };
        let mut full = 256;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut full, norm, |_, _, _| true),
            Some(true),
        );
        let exact = 256 - full;
        for start in 0..exact {
            let mut rem = start;
            assert_eq!(
                table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| true),
                None,
                "dirty-wake budget {start} (exact {exact}) should stop cleanly"
            );
            assert_eq!(rem, 0);
            assert_eq!(table.resolve(v0), v0);
        }
        let mut rem = exact;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut rem, norm, |_, _, _| true),
            Some(true),
        );
        assert_eq!(rem, 0);

        // Two-sided `eq_progress` in `wake_dirty_assoc` (`Undo::Union` makes both sides equal).
        let w0 = table.fresh(Kind::Int, at(2));
        let w1 = table.fresh(Kind::Int, at(3));
        let w2 = table.fresh(Kind::Int, at(4));
        let eq_lhs = pair(w0, assoc(pair(w0, w2)));
        let eq_rhs = pair(w1, assoc(pair(w1, w2)));
        let mut full = 256;
        assert_eq!(
            table.unify_speculative(eq_lhs, eq_rhs, &mut full, |_, _| Ok(None), |_, _, _| true),
            Some(true),
        );
        let exact = 256 - full;
        for start in 0..exact {
            let mut rem = start;
            assert_eq!(
                table.unify_speculative(eq_lhs, eq_rhs, &mut rem, |_, _| Ok(None), |_, _, _| true),
                None,
                "eq-progress budget {start} (exact {exact}) should stop cleanly"
            );
            assert_eq!(rem, 0);
            assert_ne!(table.resolve(w0), table.resolve(w1));
        }

        // Deferred conflict exit resolves both deferred sides under budget.
        let mut full = 256;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut full, |_, _| Ok(None), |_, _, _| false),
            Some(false),
        );
        let exact = 256 - full;
        let mut rem = exact - 1;
        assert_eq!(
            table.unify_speculative(lhs, rhs, &mut rem, |_, _| Ok(None), |_, _, _| false),
            None,
            "deferred conflict resolve should stop cleanly one step short"
        );
        assert_eq!(rem, 0);
        assert_eq!(table.resolve(v0), v0);
    }

    #[test]
    fn table_key_should_canonicalize_distinct_any_roots_apart_from_int_and_integer() {
        let mut table = Table::default();
        let any_a = table.fresh(Kind::Any, at(0));
        let any_b = table.fresh(Kind::Any, at(1));
        let int_v = table.fresh(Kind::Int, at(2));
        let integer_v = table.fresh(Kind::Integer, at(3));
        assert_eq!(
            table.key(any_a),
            table.key(any_b),
            "distinct Kind::Any roots should share one canonical key"
        );
        assert_ne!(
            table.key(any_a),
            table.key(int_v),
            "Kind::Any key should stay distinct from Kind::Int key"
        );
        assert_ne!(
            table.key(any_a),
            table.key(integer_v),
            "Kind::Any key should stay distinct from Kind::Integer key"
        );
    }

    #[test]
    #[should_panic(expected = "a nested snapshot should end before its outer snapshot")]
    fn rollback_should_panic_when_a_nested_snapshot_is_still_open() {
        let mut table = Table::default();
        let outer = table.snapshot();
        let _inner = table.snapshot();
        table.rollback(outer);
    }

    #[test]
    fn leaf_fits_should_match_function_head_without_recursing() {
        use crate::ast::ParamMode;
        use crate::types::HOLE_INDEX;
        // GIVEN `(T?) -> unit`, `(_) -> unit`, and mode/arity mismatches
        let t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
        let place = Type::function(&[Type::optional(t)], Type::UNIT, &[ParamMode::Plain]);
        let got = Type::function(&[hole], Type::UNIT, &[ParamMode::Plain]);
        let bad_mode = Type::function(&[hole], Type::UNIT, &[ParamMode::Mut]);
        let bad_arity = Type::function(&[], Type::UNIT, &[]);
        // WHEN checking `leaf_fits` and `leaf_fits_exact`
        // THEN matching head/mode/arity fits and mismatches do not
        assert!(leaf_fits(place, got, 0));
        assert!(leaf_fits_exact(place, got));
        assert!(!leaf_fits(place, bad_mode, 0));
        assert!(!leaf_fits(place, bad_arity, 0));
        assert!(!leaf_fits_exact(place, bad_mode));
        assert!(!leaf_fits_exact(place, bad_arity));
    }

    #[test]
    fn function_types_should_work_in_infer_rewrite_and_assoc_helpers() {
        use crate::ast::ParamMode;
        use crate::tir::InterfaceId;
        use crate::types::HOLE_INDEX;
        // GIVEN function types holding params, infer vars, optionals, and associated types
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let hole = Type::intern(TypeKind::Param(Symbol::intern("_"), HOLE_INDEX));
        let assoc_a = Type::intern(TypeKind::Assoc(a, InterfaceId(0), TypeArgs::NONE, 0));
        let assoc_b = Type::intern(TypeKind::Assoc(b, InterfaceId(0), TypeArgs::NONE, 0));
        let fn_p = Type::function(&[p0], p0, &[ParamMode::Plain]);
        let fn_i64 = Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain]);
        let fn_mut = Type::function(&[Type::I64], Type::I64, &[ParamMode::Mut]);
        let fn_opt = Type::function(&[Type::optional(a)], b, &[ParamMode::Plain]);
        let fn_infer = Type::function(&[a], b, &[ParamMode::Plain]);
        let fn_assoc = Type::function(&[assoc_a], assoc_b, &[ParamMode::Plain]);

        // WHEN rewritten through substitution, optional stripping, masking, and assoc walks
        let mut bindings = FxHashMap::default();
        bindings.insert(0, Type::I64);
        assert_eq!(
            subst_sparse_in(fn_p, &bindings, &mut FxHashMap::default()),
            fn_i64
        );
        assert_eq!(
            strip_optionals(fn_opt, Some(Type::I64), &mut FxHashMap::default()),
            fn_i64
        );
        assert_eq!(
            open_infer_mask(fn_infer, hole, &mut FxHashMap::default()),
            Type::function(&[hole], hole, &[ParamMode::Plain])
        );
        assert!(can_fill_clash(
            &table,
            fn_infer,
            fn_i64,
            hole,
            &mut FxHashMap::default()
        ));
        assert!(!can_fill_clash(
            &table,
            fn_infer,
            fn_mut,
            hole,
            &mut FxHashMap::default()
        ));
        let mut fallback = None;
        assert_eq!(
            table.open_assoc_walk(fn_assoc, &mut FxHashSet::default(), &mut fallback),
            Some(assoc_a)
        );
        let mut watches = PendingWatches::default();
        table.collect_open_assocs_in(
            fn_assoc,
            &mut FxHashSet::default(),
            &mut FxHashSet::default(),
            &mut watches,
        );
        assert!(watches.take_next(&table).is_some());
        assert_eq!(
            Table::open_all_assocs_in(fn_assoc, &mut FxHashMap::default()),
            Type::function(
                &[Type::assoc_wild()],
                Type::assoc_wild(),
                &[ParamMode::Plain]
            )
        );
        let mut opened = Vec::new();
        let _ = table.open_open_assocs_in(fn_assoc, at(0), &mut opened, &mut FxHashMap::default());
        assert_eq!(opened.len(), 2);
    }

    #[test]
    fn function_types_should_work_in_infer_matching_and_trie_helpers() {
        use crate::ast::ParamMode;
        use crate::tir::InterfaceId;
        // GIVEN function types holding params, infer vars, and associated types
        let mut table = Table::default();
        let a = table.fresh(Kind::Any, at(0));
        let b = table.fresh(Kind::Any, at(1));
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let assoc_a = Type::intern(TypeKind::Assoc(a, InterfaceId(0), TypeArgs::NONE, 0));
        let assoc_b = Type::intern(TypeKind::Assoc(b, InterfaceId(0), TypeArgs::NONE, 0));
        let fn_p = Type::function(&[p0], p0, &[ParamMode::Plain]);
        let fn_i64 = Type::function(&[Type::I64], Type::I64, &[ParamMode::Plain]);
        let fn_bool = Type::function(&[Type::BOOL], Type::BOOL, &[ParamMode::Plain]);
        let fn_infer = Type::function(&[a], b, &[ParamMode::Plain]);
        let fn_assoc = Type::function(&[assoc_a], assoc_b, &[ParamMode::Plain]);

        // WHEN queried for assoc roots, defaulting matches, mismatch/occurs, and trie lookup
        let mut inside = FxHashSet::default();
        let mut outside = Vec::new();
        table.walk_assoc_roots(
            fn_assoc,
            false,
            &mut FxHashSet::default(),
            &mut inside,
            &mut outside,
        );
        assert_eq!(inside.len(), 2);
        let mut used_roots = Vec::new();
        let (_, _, has_open) = table.default_symbolic_assoc_ints_in(
            fn_assoc,
            &mut used_roots,
            &mut FxHashMap::default(),
            &mut FxHashSet::default(),
        );
        assert!(has_open);
        let mut state = DefaultMatchState {
            slots: vec![None; 1],
            used: Vec::new(),
            seen_pat: FxHashSet::default(),
            seen_eq: FxHashSet::default(),
        };
        assert!(table.match_defaulting_type(fn_p, fn_i64, &mut state));
        assert!(!table.match_defaulting_type(fn_p, Type::I64, &mut state));
        assert!(table.types_match_defaulting(fn_i64, fn_i64, &mut state));
        assert!(!table.types_match_defaulting(fn_i64, fn_bool, &mut state));
        let root_a = match a.kind() {
            TypeKind::Infer(id) => id.0,
            _ => unreachable!(),
        };
        assert_eq!(
            table.substitute_root_in(fn_infer, root_a, Type::I64, &mut FxHashMap::default()),
            Type::function(&[Type::I64], b, &[ParamMode::Plain])
        );
        let fn_i64_bool = Type::function(&[Type::I64], Type::BOOL, &[ParamMode::Plain]);
        let fn_a_a = Type::function(&[a], a, &[ParamMode::Plain]);
        assert!(
            table
                .find_mismatch_var_in(fn_a_a, fn_i64_bool, &mut FxHashSet::default())
                .is_none()
        );
        assert!(
            table
                .find_mismatch_var_in(
                    Type::function(&[a], Type::BOOL, &[ParamMode::Plain]),
                    fn_i64,
                    &mut FxHashSet::default()
                )
                .is_none()
        );
        let rec_fn = Type::function(&[a], Type::I64, &[ParamMode::Plain]);
        let _ = table.find_occurs_var_in(a, rec_fn, &mut FxHashSet::default());
        let mut trie = GenericPatTrie::default();
        trie.insert(fn_i64, TypeArgs::NONE, 0);
        let mut hits = Vec::new();
        let mut pending = vec![fn_i64];
        trie.query(&mut pending, &mut |k| hits.push(k));
        assert_eq!(hits, [0]);
    }
}
