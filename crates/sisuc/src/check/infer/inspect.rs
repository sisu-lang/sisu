//! Diagnostic peeling, root substitution, and mismatch walks for `Table`.

use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
use super::{FIND_MISMATCH_STEPS, SUBSTITUTE_ROOT_STEPS};
use super::{Kind, Table, intern_nominal, nominal};
use crate::conformance::ensure_stack;
use crate::source::Span;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use crate::types::InferId;

impl Table {
    /// Rebuilds `ty` replacing root `replace` with `with` (defaulted) before following `bound`.
    pub(in crate::check) fn substitute_root(&self, ty: Type, replace: u32, with: Type) -> Type {
        let replace = self.find(replace);
        let with = self.default_open(with);
        let mut memo = FxHashMap::default();
        self.substitute_root_in(ty, replace, with, &mut memo)
    }

    pub(super) fn substitute_root_in(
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
    pub(in crate::check) fn peel_optional_raw(&self, mut ty: Type) -> Option<Type> {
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
    pub(in crate::check) fn peel_array_raw(&self, mut ty: Type) -> Option<Type> {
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
    pub(in crate::check) fn peel_enum_raw(&self, mut ty: Type) -> Option<(tir::EnumId, TypeArgs)> {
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
    pub(in crate::check) fn local_settled_uses(&self, ty: Type) -> Vec<(Span, Type)> {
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
                        if known.of_local()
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
    pub(in crate::check) fn find_mismatch_var(
        &self,
        raw_a: Type,
        raw_b: Type,
    ) -> Option<(u32, Type)> {
        let mut seen = FxHashSet::default();
        self.find_mismatch_var_in(raw_a, raw_b, &mut seen)
    }

    pub(super) fn find_mismatch_var_in(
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
            if known.of_local()
                && self.slots[root as usize].owner.is_some()
                && self.root_first_use(root).is_some()
                && self.default_open(bound) != other_shown
            {
                return Some((root, other_shown));
            }
            return None;
        }
        if known.of_local()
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
    pub(in crate::check) fn find_occurs_var(&self, raw_a: Type, raw_b: Type) -> Option<u32> {
        let mut seen = FxHashSet::default();
        self.find_occurs_var_in(raw_a, raw_b, &mut seen)
    }

    pub(super) fn find_occurs_var_in(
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
