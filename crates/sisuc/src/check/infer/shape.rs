//! Type-shape, nominal-head, and open-root helpers for `check::infer`.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
use super::{HOLE_PLACES_STEPS, WALKED};
use super::{KahnRootKey, Kind, Table};
use crate::conformance::ensure_stack;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::{MARK_INDEX, intern_nominal, nominal, nominal_of};

/// The outer type constructor (head) of an associated type binding in an interface extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::check) enum BindingHead {
    Struct(tir::StructId),
    Enum(tir::EnumId),
    Array,
    Optional,
    Function,
    Any(tir::InterfaceId),
    Number(crate::number::NumberType),
    Bool,
    Char,
    String,
    Unit,
}

/// Returns the outer type constructor of `ty`, or `None` for open, projected, or unheaded types.
pub(in crate::check) fn binding_head(ty: Type) -> Option<BindingHead> {
    match ty.kind() {
        TypeKind::Struct(id, _) => Some(BindingHead::Struct(id)),
        TypeKind::Enum(id, _) => Some(BindingHead::Enum(id)),
        TypeKind::Array(_) => Some(BindingHead::Array),
        TypeKind::Optional(_) => Some(BindingHead::Optional),
        TypeKind::Function(..) => Some(BindingHead::Function),
        TypeKind::Any(id, _) => Some(BindingHead::Any(id)),
        TypeKind::Int(i) => Some(BindingHead::Number(crate::number::NumberType::Int(i))),
        TypeKind::Float(f) => Some(BindingHead::Number(crate::number::NumberType::Float(f))),
        TypeKind::Bool => Some(BindingHead::Bool),
        TypeKind::Char => Some(BindingHead::Char),
        TypeKind::String => Some(BindingHead::String),
        TypeKind::Unit => Some(BindingHead::Unit),
        TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Never | TypeKind::Infer(_) => None,
    }
}

/// Bijective parameter-index map used to compare types up to alpha-renaming.
/// Slot `0` (`Self`) stays fixed to `0`.
#[derive(Default)]
pub(in crate::check) struct AlphaMap {
    a_to_b: FxHashMap<u32, u32>,
    b_to_a: FxHashMap<u32, u32>,
}

impl AlphaMap {
    fn match_param(&mut self, i: u32, j: u32) -> bool {
        if i == 0 || j == 0 {
            return i == j;
        }
        match (self.a_to_b.get(&i), self.b_to_a.get(&j)) {
            (Some(&mapped), Some(_)) => mapped == j,
            (None, None) => {
                self.a_to_b.insert(i, j);
                self.b_to_a.insert(j, i);
                true
            }
            _ => false,
        }
    }
}

/// Compares two type argument lists up to alpha-renaming of non-`Self` type parameters.
pub(in crate::check) fn alpha_eq_args(a: TypeArgs, b: TypeArgs, map: &mut AlphaMap) -> bool {
    a.get().len() == b.get().len()
        && a.get()
            .iter()
            .zip(b.get())
            .all(|(&x, &y)| alpha_eq_type(x, y, map))
}

fn alpha_eq_type(a: Type, b: Type, map: &mut AlphaMap) -> bool {
    match (a.kind(), b.kind()) {
        (TypeKind::Param(_, i), TypeKind::Param(_, j)) => map.match_param(i, j),
        (TypeKind::Array(x), TypeKind::Array(y))
        | (TypeKind::Optional(x), TypeKind::Optional(y)) => alpha_eq_type(x, y, map),
        (TypeKind::Struct(ia, x), TypeKind::Struct(ib, y)) if ia == ib => alpha_eq_args(x, y, map),
        (TypeKind::Enum(ia, x), TypeKind::Enum(ib, y)) if ia == ib => alpha_eq_args(x, y, map),
        (TypeKind::Any(ia, x), TypeKind::Any(ib, y)) if ia == ib => alpha_eq_args(x, y, map),
        (TypeKind::Assoc(base_a, ia, aa, ka), TypeKind::Assoc(base_b, ib, ab, kb))
            if ia == ib && ka == kb =>
        {
            alpha_eq_type(base_a, base_b, map) && alpha_eq_args(aa, ab, map)
        }
        (TypeKind::Function(pa, ra, ma), TypeKind::Function(pb, rb, mb)) if ma == mb => {
            alpha_eq_args(pa, pb, map) && alpha_eq_type(ra, rb, map)
        }
        (
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Param(..)
            | TypeKind::Array(_)
            | TypeKind::Optional(_)
            | TypeKind::Assoc(..)
            | TypeKind::Any(..)
            | TypeKind::Function(..)
            | TypeKind::Infer(_),
            _,
        ) => a == b,
    }
}

/// Substitutes only bound entries of `slots` into `args`, leaving unbound parameters unchanged.
pub(in crate::check) fn subst_partial_args(args: TypeArgs, slots: &[Option<Type>]) -> TypeArgs {
    let list = args.get();
    if list.is_empty() || !list.iter().any(|t| t.has_param()) {
        return args;
    }
    let out: Vec<Type> = list.iter().map(|&t| subst_partial(t, slots)).collect();
    TypeArgs::intern(&out)
}

fn subst_partial(ty: Type, slots: &[Option<Type>]) -> Type {
    if !ty.has_param() {
        return ty;
    }
    match ty.kind() {
        TypeKind::Param(_, i) => slots.get(i as usize).copied().flatten().unwrap_or(ty),
        TypeKind::Array(inner) => Type::intern(TypeKind::Array(subst_partial(inner, slots))),
        TypeKind::Optional(inner) => Type::intern(TypeKind::Optional(subst_partial(inner, slots))),
        TypeKind::Struct(id, args) => {
            Type::intern(TypeKind::Struct(id, subst_partial_args(args, slots)))
        }
        TypeKind::Enum(id, args) => {
            Type::intern(TypeKind::Enum(id, subst_partial_args(args, slots)))
        }
        TypeKind::Any(id, args) => Type::intern(TypeKind::Any(id, subst_partial_args(args, slots))),
        TypeKind::Assoc(base, id, args, k) => Type::intern(TypeKind::Assoc(
            subst_partial(base, slots),
            id,
            subst_partial_args(args, slots),
            k,
        )),
        TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
            subst_partial_args(params, slots),
            subst_partial(ret, slots),
            modes,
        )),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Infer(_) => ty,
    }
}

pub(super) fn push_outside_roots(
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
pub(in crate::check) fn outside_roots(watched: &[u32], candidate: &[u32]) -> Vec<u32> {
    let mut seen_out: FxHashSet<KahnRootKey> = watched.iter().map(|&r| KahnRootKey(r)).collect();
    let mut outside = Vec::new();
    push_outside_roots(&mut seen_out, candidate, &mut outside);
    outside
}

/// Bottom-up DAG of open, unreported, unpoisoned `Any` roots for linear poison propagation.
#[derive(Default)]
pub(in crate::check) struct LiveAnyDag {
    live_children: FxHashMap<Type, usize>,
    root_parents: FxHashMap<u32, Vec<Type>>,
    type_parents: FxHashMap<Type, Vec<Type>>,
}

impl LiveAnyDag {
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn tick() {
        crate::check::join::HELD_FINAL_STEPS.set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
        WALKED.set(WALKED.get() + 1);
    }

    /// Registers `ty` in the DAG and returns whether it reaches any live `Any` root.
    pub(in crate::check) fn register(&mut self, table: &Table, ty: Type) -> bool {
        if let Some(&count) = self.live_children.get(&ty) {
            return count > 0;
        }
        if !ty.holds_infer() {
            return false;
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
    pub(in crate::check) fn poison_root(&mut self, root: u32, dead_types: &mut VecDeque<Type>) {
        if let Some(nodes) = self.root_parents.remove(&root) {
            dead_types.extend(nodes);
        }
    }

    /// Decrements live child counts of parents of `dead`, enqueuing any that reach zero.
    pub(in crate::check) fn propagate_dead(&mut self, dead: Type, dead_types: &mut VecDeque<Type>) {
        let Some(parents) = self.type_parents.remove(&dead) else {
            return;
        };
        for parent in parents {
            #[cfg(test)]
            crate::check::join::HELD_FINAL_STEPS
                .set(crate::check::join::HELD_FINAL_STEPS.get() + 1);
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

/// Partitioned queue of open `Assoc` watch subterms for a deferred value check.
#[derive(Default)]
pub(in crate::check) struct PendingWatches {
    pub(super) any: Vec<Type>,
    any_cursor: usize,
    pub(super) ints: Vec<Type>,
    int_cursor: usize,
    watching: Option<Type>,
}

impl PendingWatches {
    /// Pops and records the next unsettled watch target, preferring `Kind::Any` before `Int`.
    pub(in crate::check) fn take_next(&mut self, table: &Table) -> Option<Type> {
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
    pub(in crate::check) fn advance_after_settled(&mut self, table: &Table) -> Option<Type> {
        if let Some(current) = self.watching
            && table.resolve(current).holds_infer()
        {
            return None;
        }
        self.take_next(table)
    }

    /// Whether any queued watch subterm holds a local inference variable.
    pub(in crate::check) fn has_local(&self, table: &Table) -> bool {
        self.any[self.any_cursor..]
            .iter()
            .chain(&self.ints[self.int_cursor..])
            .any(|&watch| table.holds_local(watch))
    }
}

/// Substitutes only the parameter indices in `bindings`, memoized by `Type`.
pub(in crate::check) fn subst_sparse(ty: Type, bindings: &FxHashMap<usize, Type>) -> Type {
    if !ty.has_param() || bindings.is_empty() {
        return ty;
    }
    let mut memo = FxHashMap::default();
    subst_sparse_in(ty, bindings, &mut memo)
}

pub(super) fn subst_sparse_in(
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

/// Strips every `Optional` layer in `ty`, recursively across compound and nominal types.
/// When `infer_as` is `Some(hole)`, replaces every `TypeKind::Infer(_)` with `hole`.
pub(in crate::check) fn strip_optionals(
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
pub(in crate::check) fn open_infer_mask(
    ty: Type,
    hole: Type,
    memo: &mut FxHashMap<Type, Type>,
) -> Type {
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
/// converts through at most one optional or result wrapper.
pub(in crate::check) fn leaf_part(
    table: &Table,
    result: Option<tir::EnumId>,
    place: Type,
    hole: Symbol,
    ty: Type,
    depth: usize,
) -> Option<Type> {
    if depth == 0 {
        return crate::check::parts::part_at(table, result, place, hole, ty);
    }
    ensure_stack(|| match place.kind() {
        TypeKind::Param(name, MARK_INDEX) if name == hole => Some(ty),
        TypeKind::Array(ours) => match ty.kind() {
            TypeKind::Array(theirs) => leaf_part(table, result, ours, hole, theirs, depth - 1),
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
            TypeKind::Optional(theirs) => leaf_part(table, result, ours, hole, theirs, depth - 1),
            TypeKind::Array(theirs) => {
                leaf_part_array(table, result, ours, hole, ty, theirs, depth)
            }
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
        TypeKind::Enum(id, args) if result == Some(id) => {
            let ours = args.get()[0];
            match ty.kind() {
                TypeKind::Enum(tid, targs) if tid == id => {
                    leaf_part(table, result, ours, hole, targs.get()[0], depth - 1)
                }
                TypeKind::Array(theirs) => {
                    leaf_part_array(table, result, ours, hole, ty, theirs, depth)
                }
                TypeKind::Optional(theirs) => {
                    leaf_part_optional(table, result, ours, hole, ty, theirs, depth)
                }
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
            }
        }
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

/// Matches an array `theirs` against `ours` inside a wrapped layer of `leaf_part`.
fn leaf_part_array(
    table: &Table,
    result: Option<tir::EnumId>,
    ours: Type,
    hole: Symbol,
    ty: Type,
    theirs: Type,
    depth: usize,
) -> Option<Type> {
    match ours.kind() {
        TypeKind::Param(name, MARK_INDEX) if name == hole => Some(ty),
        TypeKind::Array(elem) => leaf_part(table, result, elem, hole, theirs, depth - 1),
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
    }
}

/// Matches an optional `theirs` against `ours` inside a result layer of `leaf_part`.
fn leaf_part_optional(
    table: &Table,
    result: Option<tir::EnumId>,
    ours: Type,
    hole: Symbol,
    ty: Type,
    theirs: Type,
    depth: usize,
) -> Option<Type> {
    match ours.kind() {
        TypeKind::Param(name, MARK_INDEX) if name == hole => Some(ty),
        TypeKind::Optional(inner) => leaf_part(table, result, inner, hole, theirs, depth - 1),
        TypeKind::Int(_)
        | TypeKind::Float(_)
        | TypeKind::Bool
        | TypeKind::Char
        | TypeKind::String
        | TypeKind::Unit
        | TypeKind::Never
        | TypeKind::Array(_)
        | TypeKind::Struct(..)
        | TypeKind::Enum(..)
        | TypeKind::Any(..)
        | TypeKind::Param(..)
        | TypeKind::Assoc(..)
        | TypeKind::Function(..)
        | TypeKind::Infer(_) => None,
    }
}

/// Whether `ty` matches the exact shape of `place` without peeling an optional layer.
pub(super) fn leaf_fits_exact(place: Type, ty: Type) -> bool {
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
pub(in crate::check) fn leaf_fits(place: Type, ty: Type, depth: usize) -> bool {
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
pub(in crate::check) fn has_multiple_hole_places(place: Type, hole: Symbol) -> bool {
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
            let mut total = 0_u8;
            for arg in std::iter::once(ret).chain(params.get().iter().copied()) {
                total = total
                    .saturating_add(hole_places_capped(arg, hole, memo))
                    .min(2);
                if total >= 2 {
                    break;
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
pub(in crate::check) fn can_fill_clash(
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
mod tests {
    use super::*;
    use crate::ast::ParamMode;
    use crate::tir::{EnumId, InterfaceId, StructId};
    use crate::types::ModeList;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "all shape-comparison cases share the same interned test types"
    )]
    fn alpha_eq_args_should_match_bijectively_and_fix_self() {
        let p0 = Type::intern(TypeKind::Param(Symbol::intern("Self"), 0));
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("A"), 1));
        let p2 = Type::intern(TypeKind::Param(Symbol::intern("B"), 2));
        let s0 = StructId(1);
        let e0 = EnumId(2);
        let i0 = InterfaceId(3);
        let wrap = |t: Type| {
            let opt = Type::optional(t);
            let en = Type::intern(TypeKind::Enum(e0, TypeArgs::intern(&[opt])));
            let an = Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[en])));
            let as_ = Type::intern(TypeKind::Assoc(an, i0, TypeArgs::intern(&[t]), 0));
            Type::intern(TypeKind::Function(
                TypeArgs::intern(&[
                    as_,
                    Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[p0]))),
                ]),
                Type::array(t),
                ModeList::intern(&[ParamMode::Plain, ParamMode::Plain]),
            ))
        };
        assert!(alpha_eq_args(
            TypeArgs::intern(&[wrap(p1), p2]),
            TypeArgs::intern(&[wrap(p2), p1]),
            &mut AlphaMap::default(),
        ));
        assert!(!alpha_eq_args(
            TypeArgs::intern(&[p0]),
            TypeArgs::intern(&[p1]),
            &mut AlphaMap::default(),
        ));
        assert!(!alpha_eq_args(
            TypeArgs::intern(&[p1, p1]),
            TypeArgs::intern(&[p1, p2]),
            &mut AlphaMap::default(),
        ));
        assert!(!alpha_eq_args(
            TypeArgs::intern(&[p1]),
            TypeArgs::intern(&[p1, p2]),
            &mut AlphaMap::default(),
        ));
        // Self on right side, repeated parameter mismatch, and unequal head/arity/mode pairs.
        assert!(!alpha_eq_args(
            TypeArgs::intern(&[p1]),
            TypeArgs::intern(&[p0]),
            &mut AlphaMap::default(),
        ));
        assert!(!alpha_eq_args(
            TypeArgs::intern(&[p1, p2]),
            TypeArgs::intern(&[p1, p1]),
            &mut AlphaMap::default(),
        ));
        let s1 = StructId(9);
        let e1 = EnumId(9);
        let i1 = InterfaceId(9);
        let f_plain = Type::intern(TypeKind::Function(
            TypeArgs::intern(&[p1]),
            Type::I64,
            ModeList::intern(&[ParamMode::Plain]),
        ));
        let f_mut = Type::intern(TypeKind::Function(
            TypeArgs::intern(&[p1]),
            Type::I64,
            ModeList::intern(&[ParamMode::Mut]),
        ));
        let f_ret = Type::intern(TypeKind::Function(
            TypeArgs::intern(&[p1]),
            Type::BOOL,
            ModeList::intern(&[ParamMode::Plain]),
        ));
        for (a, b) in [
            (
                Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Struct(s1, TypeArgs::intern(&[p1]))),
            ),
            (
                Type::intern(TypeKind::Enum(e0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Enum(e1, TypeArgs::intern(&[p1]))),
            ),
            (
                Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Any(i1, TypeArgs::intern(&[p1]))),
            ),
            (
                Type::intern(TypeKind::Assoc(p1, i0, TypeArgs::NONE, 0)),
                Type::intern(TypeKind::Assoc(p1, i1, TypeArgs::NONE, 0)),
            ),
            (
                Type::intern(TypeKind::Assoc(p1, i0, TypeArgs::NONE, 0)),
                Type::intern(TypeKind::Assoc(p1, i0, TypeArgs::NONE, 1)),
            ),
            (f_plain, f_mut),
            (f_plain, f_ret),
        ] {
            assert!(
                !alpha_eq_args(
                    TypeArgs::intern(&[a]),
                    TypeArgs::intern(&[b]),
                    &mut AlphaMap::default(),
                ),
                "distinct types {a:?} and {b:?} should not be alpha-equal"
            );
        }
    }

    #[test]
    fn subst_partial_args_should_substitute_all_type_kinds() {
        let p1 = Type::intern(TypeKind::Param(Symbol::intern("T"), 1));
        let s0 = StructId(1);
        let e0 = EnumId(2);
        let i0 = InterfaceId(3);
        let compound = Type::intern(TypeKind::Function(
            TypeArgs::intern(&[
                Type::array(p1),
                Type::optional(p1),
                Type::intern(TypeKind::Struct(s0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Enum(e0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[p1]))),
                Type::intern(TypeKind::Assoc(p1, i0, TypeArgs::intern(&[p1]), 0)),
            ]),
            Type::I64,
            ModeList::NONE,
        ));
        let out = subst_partial_args(
            TypeArgs::intern(&[compound, Type::BOOL]),
            &[None, Some(Type::STRING)],
        );
        assert_eq!(out.get()[1], Type::BOOL);
        assert_ne!(out.get()[0], compound);
        assert!(!out.get()[0].has_param());
        assert_eq!(
            subst_partial_args(TypeArgs::intern(&[Type::I64]), &[Some(Type::BOOL)]),
            TypeArgs::intern(&[Type::I64]),
        );
    }
}
