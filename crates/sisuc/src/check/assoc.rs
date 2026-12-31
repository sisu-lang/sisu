//! Associated types: the types an interface declares and a conformance chooses, `S.Item` written
//! through a type parameter, and the substitution that replaces an associated type of a known
//! type by the type its conformance chose.

use std::rc::Rc;

use rustc_hash::FxHashMap;

use super::attribute::Target;
use super::infer::Table;
use super::interface::Bound;
use super::reports::Reported;
use super::{Checker, Definition, DiagnosticKind, Holder, Symbol, built_in_type};
use crate::ast;
use crate::conformance::{
    BudgetExhausted, Cause, NormalizeMemo, Stuck, normalize_failing, normalize_failing_budgeted,
    normalize_open_budgeted, normalize_open_memo, normalize_open_noting,
};
use crate::diagnostic::{CannotExtendForm, UnknownForm, WideKind};
use crate::source::Span;
use crate::tir::{FuncId, InterfaceId, Type, TypeArgs, TypeKind};

use super::interface::BOUND_CLOSURE_LIMIT;

/// The associated type that a conformance chooses: `type Item = i64`.
pub(super) struct Choice {
    pub(super) name: ast::Ident,
    /// The type chosen; `None` is `Error`.
    pub(super) ty: Option<Type>,
    /// Where the type is written.
    pub(super) at: Span,
}

/// The choices of a class, an enum or a block, in the order they are written, and where each is
/// by name, so that a lookup does not read the others.
#[derive(Default)]
pub(super) struct Choices {
    list: Vec<Choice>,
    by_name: FxHashMap<Symbol, usize>,
}

impl Choices {
    /// `list`, whose names are all different (see `Checker::resolve_choices`).
    pub(super) fn new(list: Vec<Choice>) -> Self {
        let by_name = (list.iter().enumerate())
            .map(|(i, choice)| (choice.name.name, i))
            .collect();
        Choices { list, by_name }
    }

    /// The choice of the associated type `name`.
    pub(super) fn get(&self, name: Symbol) -> Option<&Choice> {
        self.by_name.get(&name).map(|&i| &self.list[i])
    }

    /// The `k`th choice written.
    pub(super) fn at(&self, k: usize) -> &Choice {
        &self.list[k]
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Choice> {
        self.list.iter()
    }

    pub(super) fn iter_mut(&mut self) -> std::slice::IterMut<'_, Choice> {
        self.list.iter_mut()
    }
}

/// What a bare name stands for where associated types are in scope.
pub(super) enum Named {
    /// The associated type, or the type its conformance chose.
    Type(Type),
    /// A type that failed to resolve, or a choice that names itself: reported already.
    Failed,
    /// No associated type of that name.
    Unknown,
}

impl Checker<'_> {
    /// `ty` with the associated types of known types replaced (see `conformance::normalize`).
    /// `None`, after the report of why, when a base has no conformance. A choice that needs its
    /// own associated type is reported once all bodies are checked (see `report_loops`).
    pub(super) fn normalize(&self, ty: Type) -> Option<Type> {
        if !ty.has_assoc() {
            return Some(ty);
        }
        self.normalized(ty, None)
    }

    /// `normalize` of a type that holds an associated type.
    fn normalized(&self, ty: Type, failed: Option<Type>) -> Option<Type> {
        let reduced = reduce_assoc_with(&self.interfaces, &self.body.types.bounds, ty);
        let mut stuck = Vec::new();
        let normal = normalize_failing(&self.conformances, reduced, failed, &mut stuck);
        self.record_stuck(stuck);
        let normal = normal?;
        if normal != reduced && normal.has_assoc() {
            Some(reduce_assoc_with(
                &self.interfaces,
                &self.body.types.bounds,
                normal,
            ))
        } else {
            Some(normal)
        }
    }

    /// `normalize` keeping `Assoc` nodes whose base or interface arguments hold an `Infer`
    /// variable.
    pub(super) fn normalize_open(&self, ty: Type) -> Option<Type> {
        if !ty.has_assoc() {
            return Some(ty);
        }
        let reduced = reduce_assoc_with(&self.interfaces, &self.body.types.bounds, ty);
        let mut stuck = Vec::new();
        let normal = normalize_open_noting(&self.conformances, reduced, &mut stuck);
        self.record_stuck(stuck);
        let normal = normal?;
        if normal != reduced && normal.has_assoc() {
            Some(reduce_assoc_with(
                &self.interfaces,
                &self.body.types.bounds,
                normal,
            ))
        } else {
            Some(normal)
        }
    }

    /// `normalize_open`, reusing `memo` across calls so shared type DAGs normalize once.
    pub(super) fn normalize_open_with_memo(
        &self,
        ty: Type,
        memo: &mut NormalizeMemo,
    ) -> Option<Type> {
        if !ty.has_assoc() {
            return Some(ty);
        }
        let mut stuck = Vec::new();
        let normal = normalize_open_memo(&self.conformances, ty, &mut stuck, memo);
        self.record_stuck(stuck);
        normal
    }

    /// Normalizes an already-resolved `ty` for a deferred check, keeping open `Assoc` nodes when
    /// open variables remain and normalizing strictly once closed.
    pub(super) fn normalize_resolved_for_deferred(&self, ty: Type) -> Option<Type> {
        if ty.holds_infer() {
            self.normalize_open(ty)
        } else {
            self.normalize(ty)
        }
    }

    /// Resolves `ty` and normalizes it for a deferred check, keeping open `Assoc` nodes when open
    /// variables remain and normalizing strictly once closed.
    pub(super) fn normalize_for_deferred(&self, ty: Type) -> Option<Type> {
        self.normalize_resolved_for_deferred(self.table.resolve(ty))
    }

    /// Normalizes `ty` when it holds an associated type and no inference variable, else keeps `ty`.
    pub(super) fn normalize_concrete(&self, ty: Type) -> Type {
        if ty.has_assoc() && !ty.holds_infer() {
            self.normalize(ty).unwrap_or(ty)
        } else {
            ty
        }
    }

    /// Resolves inference variables in `ty` and normalizes any concrete associated type.
    pub(super) fn resolved(&self, ty: Type) -> Type {
        self.normalize_concrete(self.table.resolve(ty))
    }

    fn record_stuck(&self, stuck: Vec<Stuck>) {
        record_stuck_in(&self.loops, stuck);
    }

    /// `ty` with `args` for its type parameters, as `Type::subst`, and then each associated type
    /// of a known type replaced. Every substitution that can put a class or an enum under an
    /// associated type goes through here. `None` poisons the caller, as an unresolved type does.
    pub(super) fn subst(&self, ty: Type, args: &[Type]) -> Option<Type> {
        let (substituted, assoc) = ty.subst_noting_assoc(args);
        if assoc {
            self.normalized(substituted, None)
        } else {
            Some(substituted)
        }
    }

    /// Like `subst`, but keeps `Assoc` nodes whose base or interface arguments hold an open
    /// `Infer` variable.
    pub(super) fn subst_open(&self, ty: Type, args: &[Type]) -> Option<Type> {
        let (substituted, assoc) = ty.subst_noting_assoc(args);
        if assoc {
            self.normalize_open(substituted)
        } else {
            Some(substituted)
        }
    }

    /// Reports each choice that `normalize` found to need its own associated type, or to need
    /// more than `CHOICE_DEPTH_LIMIT` steps, once, at the type it writes (E0030). The associated
    /// types that depend on it stay unknown.
    pub(super) fn report_loops(&mut self) {
        // The diagnostics are sorted by their place, so the order of the map is no matter.
        let loops = std::mem::take(&mut *self.loops.borrow_mut());
        for (place, (assoc, cause)) in loops {
            let at = self.choice_ats[&place];
            let form = match cause {
                Cause::Loops => UnknownForm::ChoiceLoops,
                Cause::TooDeep => UnknownForm::ChoiceTooDeep,
            };
            self.error(DiagnosticKind::UnknownType {
                name: self.type_name(assoc),
                at,
                form,
            });
        }
    }

    /// `subst` for a list of arguments. A type that does not normalize stays as it is: the
    /// report of why comes from the place that built it.
    pub(super) fn subst_args(&self, list: TypeArgs, args: &[Type]) -> TypeArgs {
        let list = list.subst(args);
        if !list.has_assoc() {
            return list;
        }
        let known: Vec<Type> = list
            .get()
            .iter()
            .map(|&ty| self.normalize(ty).unwrap_or(ty))
            .collect();
        TypeArgs::intern(&known)
    }

    /// Resolves the choices `choices` of a class, an enum or a block `owner`, where its type
    /// parameters are in scope. A choice cannot name an associated type of its own conformance.
    /// A choice that repeats a name is reported, and the first stays.
    pub(super) fn resolve_choices(
        &mut self,
        choices: &[ast::AssocChoice],
        owner: &str,
    ) -> Vec<Choice> {
        if choices.is_empty() {
            return Vec::new();
        }
        self.body.types.choosing = choices.iter().map(|choice| choice.name.name).collect();
        let mut first = FxHashMap::default();
        let mut resolved = Vec::new();
        for choice in choices {
            self.attributes(&choice.attrs, Target::Choice, &choice.name);
            let ty = self.resolve(&choice.ty).ok();
            if self.first_definition(&mut first, Definition::Type, Some(owner), &choice.name) {
                resolved.push(Choice {
                    name: choice.name.clone(),
                    ty,
                    at: choice.ty.span,
                });
            }
        }
        self.body.types.choosing.clear();
        resolved
    }

    /// The associated types that a bare name stands for in the method `func` of `owner`: the
    /// choices of its `extend` block, or of its class or enum.
    pub(super) fn assoc_scope(&self, func: FuncId, owner: Option<Type>) -> Rc<Choices> {
        #[cfg(test)]
        super::CHOICE_STEPS.set(super::CHOICE_STEPS.get() + 1);
        match self.signatures[func.0].extension {
            Some(at) => Rc::clone(&self.extensions[at].assoc),
            None => match owner.and_then(super::extend::holder_of) {
                Some(Holder::Struct(id)) => Rc::clone(&self.structs[id.0].assoc),
                Some(Holder::Enum(e)) => Rc::clone(&self.enums[e.0].assoc),
                Some(Holder::Array | Holder::Number(_) | Holder::Interface(_)) | None => {
                    Rc::default()
                }
            },
        }
    }

    /// What the bare `name`, written at `at`, stands for. A name whose choice is being resolved
    /// is reported (E0030).
    pub(super) fn assoc_named(&mut self, name: Symbol, at: Span) -> Named {
        if self.body.types.choosing.contains(&name) {
            let shadows = self.names.struct_id(name).is_some()
                || self.names.enum_id(name).is_some()
                || self.names.alias(name).is_some()
                || built_in_type(name.as_str()).is_some();
            self.error(DiagnosticKind::UnknownType {
                name: name.to_string(),
                at,
                form: UnknownForm::ChoiceNamesItself { shadows },
            });
            return Named::Failed;
        }
        #[cfg(test)]
        super::CHOICE_STEPS.set(super::CHOICE_STEPS.get() + 1);
        match self.body.types.assoc.get(name) {
            Some(Choice { ty: Some(ty), .. }) => Named::Type(*ty),
            Some(_) => Named::Failed,
            None => Named::Unknown,
        }
    }

    /// Resolves the choices of a class or an enum `owner`, as `resolve_choices` does, and puts
    /// them in scope as the bare names its signatures and bodies may use.
    pub(super) fn declare_choices(
        &mut self,
        choices: &[ast::AssocChoice],
        owner: &str,
    ) -> Rc<Choices> {
        let resolved = Rc::new(Choices::new(self.resolve_choices(choices, owner)));
        self.body.types.assoc = Rc::clone(&resolved);
        resolved
    }

    /// Reports that the written type `ty`, a target or an interface argument of an `extend`
    /// block, names an associated type.
    pub(super) fn cannot_extend_assoc(&mut self, ty: &ast::TypeExpr) {
        self.error(DiagnosticKind::CannotExtend {
            written: ty.to_string(),
            at: ty.bare,
            form: CannotExtendForm::Associated,
        });
    }

    /// Reports that the written type `ty`, a listed conformance, names an associated type in an
    /// interface argument.
    pub(super) fn cannot_conform_assoc(&mut self, ty: &ast::TypeExpr) {
        self.error(DiagnosticKind::CannotExtend {
            written: ty.to_string(),
            at: ty.bare,
            form: CannotExtendForm::ListedAssociated,
        });
    }

    /// The type `base.name`, written as `ty`: the associated type `name` of the type parameter or
    /// associated type `base` names, through the one interface of its bounds that declares it.
    /// `Err`, reported, for a base that is no type parameter, a base with no such associated
    /// type, and a base with two.
    pub(super) fn member_type(
        &mut self,
        ty: &ast::TypeExpr,
        base: &ast::TypeExpr,
        name: &ast::Ident,
    ) -> Result<Type, Reported> {
        let base_ty = self.resolve(base)?;
        if !matches!(base_ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..)) {
            let own = matches!(base.kind, ast::TypeKind::SelfType)
                && self.body.types.assoc.get(name.name).is_some();
            return Err(self.error(DiagnosticKind::UnknownType {
                name: name.name.to_string(),
                at: ty.bare,
                form: UnknownForm::ConcreteBase { own },
            }));
        }
        if self.body.types.alias.is_some() {
            // The bounds of an associated type are not known when the aliases resolve, so the
            // body writes no associated type of one.
            if matches!(base_ty.kind(), TypeKind::Assoc(..)) {
                return Err(self.error(DiagnosticKind::UnknownType {
                    name: name.name.to_string(),
                    at: ty.bare,
                    form: UnknownForm::OfAssociatedInAlias {
                        written: self.source.type_text(ty.bare).into_owned(),
                        base: self.source.type_text(base.span).into_owned(),
                    },
                }));
            }
            // The parameter of an alias takes no bound: no closure says which interface it means.
            return self.alias_assoc(ty, base, base_ty, name);
        }
        match base_ty.kind() {
            TypeKind::Assoc(owner, iface, _, k) => {
                let self_read = matches!(owner.kind(), TypeKind::Param(_, 0))
                    && self
                        .pass1b
                        .as_ref()
                        .is_some_and(|p| p.active == Some(iface));
                if self.ensure_assoc_bounds(iface, k as usize, Some(name.name), self_read) {
                    self.interfaces[iface.0].assoc[k as usize].bounds.failed = true;
                    self.body.types.unknown_assoc.insert(base_ty);
                    return Err(self.error(DiagnosticKind::UnknownType {
                        name: name.name.to_string(),
                        at: name.span,
                        form: UnknownForm::BoundsLoop {
                            base: self.type_name(base_ty),
                        },
                    }));
                }
            }
            TypeKind::Param(_, place) if self.pass1b.is_some() => {
                let active_id = self.pass1b.as_ref().and_then(|p| p.active);
                if let Some(id) = active_id
                    && (place as usize) >= 1
                    && (place as usize) < self.interfaces[id.0].type_params.len()
                {
                    let resolving = self.ensure_interface_params(id);
                    if resolving && (self.in_assoc_bound() || self.in_on_demand()) {
                        let place = place as usize;
                        if self.ensure_deferred_self_param(id, place) {
                            if self.pending_param_declares(id, place, name.name) {
                                self.interfaces[id.0].bounds[place].failed = true;
                                if !self.body.types.unknown.contains(&place) {
                                    self.body.types.unknown.push(place);
                                }
                                return Err(self.error(DiagnosticKind::UnknownType {
                                    name: name.name.to_string(),
                                    at: name.span,
                                    form: UnknownForm::BoundsLoop {
                                        base: self.type_name(base_ty),
                                    },
                                }));
                            }
                            let closure = self.closure_len(base_ty);
                            let found = self.lookup_assoc_in_closure(base_ty, closure, name.name);
                            if !found.is_empty() {
                                return self.finish_member_lookup(base_ty, name, &found);
                            }
                            if self.is_unknown(base_ty) {
                                return Err(self.proof(ty.bare)); // proof: unknown state
                            }
                            return self.finish_member_lookup(base_ty, name, &found);
                        }
                    }
                }
            }
            _ => {}
        }
        let closure = self.closure_len(base_ty);
        // A base whose bounds went past the limit, or whose bound failed, is reported already, and
        // unknown.
        if self.is_unknown(base_ty) {
            return Err(self.proof(ty.bare)); // proof: unknown state
        }
        let found = self.lookup_assoc_in_closure(base_ty, closure, name.name);
        self.finish_member_lookup(base_ty, name, &found)
    }

    /// Finds every `(interface, args, k)` in `base_ty`'s closure that declares `name`.
    fn lookup_assoc_in_closure(
        &mut self,
        base_ty: Type,
        closure: usize,
        name: Symbol,
    ) -> Vec<(InterfaceId, TypeArgs, usize)> {
        // The declarations in the order of the closure. The lookup reads the shorter of the closure
        // and the interfaces that declare the name: the closure, entry by entry, or the entries of
        // each such interface in an index that grows with the closure.
        let declared = self.declaring_assoc.get(&name).map_or(0, Vec::len);
        let mut found = Vec::new();
        if closure <= declared {
            for (at, &(interface, args)) in self.closure_entries(base_ty).iter().enumerate() {
                #[cfg(test)]
                super::LOOKUP_STEPS.set(super::LOOKUP_STEPS.get() + 1);
                if let Some(&k) = self.assoc_at.get(&(interface, name)) {
                    found.push((at, interface, args, k));
                }
            }
        } else {
            self.index_closure(base_ty);
            let by_interface = self
                .body
                .types
                .named
                .get(&base_ty)
                .map(|index| &index.by_interface);
            for &(interface, k) in self.declaring_assoc.get(&name).into_iter().flatten() {
                #[cfg(test)]
                super::LOOKUP_STEPS.set(super::LOOKUP_STEPS.get() + 1);
                for &(at, args) in by_interface
                    .and_then(|m| m.get(&interface))
                    .into_iter()
                    .flatten()
                {
                    #[cfg(test)]
                    super::LOOKUP_STEPS.set(super::LOOKUP_STEPS.get() + 1);
                    found.push((at, interface, args, k));
                }
            }
            found.sort_by_key(|&(at, ..)| at);
        }
        let mut result: Vec<_> = found
            .into_iter()
            .map(|(_, interface, args, k)| (interface, args, k))
            .collect();
        // Rule 3: copyable `I: Iterator` implies `I: Iterable` with the same `Item`.
        if result.len() > 1
            && self.is_iterator(self.lang.iterator)
            && self.is_iterable(self.lang.iterable)
            && result.iter().any(|&(i, _, _)| i == self.lang.iterator)
        {
            result.retain(|&(i, _, _)| i != self.lang.iterable);
        }
        result
    }

    /// Resolves `found` for `base_ty.name`, reporting missing or ambiguous declarations.
    fn finish_member_lookup(
        &mut self,
        base_ty: Type,
        name: &ast::Ident,
        found: &[(InterfaceId, TypeArgs, usize)],
    ) -> Result<Type, Reported> {
        match found[..] {
            [(interface, args, k)] => {
                let k = u32::try_from(k).expect("an interface should have fewer than 2^32 types");
                let assoc = Type::intern(TypeKind::Assoc(base_ty, interface, args, k));
                if self.pass1b.is_none()
                    && (base_ty.has_assoc()
                        || self.body.types.bounds.iter().any(|b| {
                            b.list
                                .iter()
                                .any(|x| x.bindings.is_some() || self.is_iterator(x.interface))
                        }))
                {
                    Ok(reduce_assoc_with(
                        &self.interfaces,
                        &self.body.types.bounds,
                        assoc,
                    ))
                } else {
                    Ok(assoc)
                }
            }
            [] => {
                let add = match self.declaring_assoc.get(&name.name).map(Vec::as_slice) {
                    Some(&[(only, _)]) => self.add_bound(base_ty, only),
                    _ => None,
                };
                Err(self.error(DiagnosticKind::UnknownType {
                    name: name.name.to_string(),
                    at: name.span,
                    form: UnknownForm::NoAssociated {
                        base: self.type_name(base_ty),
                        add,
                    },
                }))
            }
            _ => Err(self.error(DiagnosticKind::Ambiguous {
                method: name.name.to_string(),
                receiver: self.type_name(base_ty),
                interfaces: (found.iter())
                    .map(|&(interface, args, _)| self.bound_text(interface, args))
                    .collect(),
                at: name.span,
                help: None,
            })),
        }
    }

    /// How many interfaces the type parameter or associated type `ty` conforms to through its
    /// bounds, which it finds first if the body has not asked yet.
    fn closure_len(&mut self, ty: Type) -> usize {
        match ty.kind() {
            TypeKind::Param(_, place) => self.param_interfaces(place as usize).len(),
            TypeKind::Assoc(..) => self.assoc_interfaces(ty).len(),
            _ => unreachable!("only a type parameter or an associated type has bounds"),
        }
    }

    /// The closure of `ty` that `closure_len` found.
    fn closure_entries(&self, ty: Type) -> &[(InterfaceId, TypeArgs)] {
        match ty.kind() {
            TypeKind::Param(_, place) => (self.body.types.conforming[place as usize].as_deref())
                .expect("the closure of a type parameter should be found by now"),
            _ => &self.body.types.assoc_conforming[&ty],
        }
    }

    /// Indexes by interface the entries of the closure of `ty` that are not indexed yet, after it
    /// has grown: the work follows the entries, not the lookups.
    fn index_closure(&mut self, ty: Type) {
        let done = self.body.types.named.get(&ty).map_or(0, |index| index.done);
        let new = self.closure_entries(ty)[done..].to_vec();
        let index = self.body.types.named.entry(ty).or_default();
        for (at, (interface, args)) in (done..).zip(new) {
            #[cfg(test)]
            super::LOOKUP_STEPS.set(super::LOOKUP_STEPS.get() + 1);
            index
                .by_interface
                .entry(interface)
                .or_default()
                .push((at, args));
            index.done = at + 1;
        }
    }

    /// Whether the type parameter, associated type or `any` type `ty` is unknown in this body.
    /// Its bounds went past the limit (reported as E0157), or one of them failed, or an inherited
    /// interface did (reported where it is written). It finds the closure first, which sets the
    /// state.
    pub(super) fn is_unknown(&mut self, ty: Type) -> bool {
        match ty.kind() {
            TypeKind::Param(_, place) => {
                self.param_interfaces(place as usize);
                self.body.types.unknown.contains(&(place as usize))
            }
            TypeKind::Assoc(..) => {
                self.assoc_interfaces(ty);
                self.body.types.unknown_assoc.contains(&ty)
            }
            TypeKind::Any(..) => self.any_unknown(ty),
            _ => false,
        }
    }

    /// The interfaces that the type parameter or associated type `ty` conforms to through its
    /// bounds and what they inherit, each with its arguments once.
    pub(super) fn interfaces_for(&mut self, ty: Type) -> Vec<(InterfaceId, TypeArgs)> {
        match ty.kind() {
            TypeKind::Param(_, place) => self.param_interfaces(place as usize).to_vec(),
            TypeKind::Assoc(..) => self.assoc_interfaces(ty).to_vec(),
            TypeKind::Any(..) => self.any_interfaces(ty).to_vec(),
            _ => unreachable!("only a type parameter, an associated type or an `any` has bounds"),
        }
    }

    /// Whether the associated type `ty` conforms to `interface` with `args`: through the bounds
    /// of its declaration, or because it is unknown (`is_unknown`).
    pub(super) fn assoc_conforms(
        &mut self,
        ty: Type,
        interface: InterfaceId,
        args: TypeArgs,
    ) -> bool {
        #[cfg(test)]
        super::reached("assoc_conforms");
        self.assoc_interfaces(ty).contains(&(interface, args))
            || self.body.types.unknown_assoc.contains(&ty)
    }

    /// The interfaces that the associated type `ty` conforms to through the bounds of its
    /// declaration, found when first asked for in a body.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
    /// F9 (b)), as for `param_interfaces`: the closure is computed once for each associated type
    /// that a body names, so a body costs the closure's size.
    fn assoc_interfaces(&mut self, ty: Type) -> &[(InterfaceId, TypeArgs)] {
        let TypeKind::Assoc(base, interface, args, k) = ty.kind() else {
            unreachable!("only an associated type should be asked for its closure");
        };
        if self.assoc_is_active(interface, k as usize) {
            self.mark_partial_assoc_read();
        }
        if !self.body.types.assoc_conforming.contains_key(&ty) {
            // The declaration's bounds are over the interface's parameters, `Self` first.
            let mut with = vec![base];
            with.extend_from_slice(args.get());
            let is_identity = is_identity_subst(&with, &self.interfaces[interface.0].type_params);
            let bounds: Vec<Bound> = (self.interfaces[interface.0].assoc[k as usize]
                .bounds
                .list
                .iter())
            .map(|b| {
                if is_identity {
                    return b.clone();
                }
                Bound {
                    interface: b.interface,
                    args: self.subst_args(b.args, &with),
                    bindings: b.bindings.as_ref().map(|list| {
                        list.iter()
                            .map(|eq| super::interface::BoundBinding {
                                declarer: eq.declarer,
                                iargs: self.subst_args(eq.iargs, &with),
                                k: eq.k,
                                ty: self
                                    .subst(eq.ty, &with)
                                    .unwrap_or_else(|| eq.ty.subst(&with)),
                                at: eq.at,
                            })
                            .collect()
                    }),
                    at: b.at,
                }
            })
            .collect();
            let mut out = Vec::new();
            let mut seen = std::mem::take(&mut self.closure_seen);
            let wide = self.interfaces_of(ty, &bounds, &mut out, &mut seen);
            self.closure_seen = seen;
            if let Err(j) = wide {
                self.too_wide_assoc(ty, bounds[j].at);
            }
            let copyable = !self.interfaces[interface.0].assoc[k as usize]
                .bounds
                .poisoned_no_copy;
            if copyable
                && self.is_iterator(self.lang.iterator)
                && out.contains(&(self.lang.iterator, TypeArgs::NONE))
                && !out.contains(&(self.lang.iterable, TypeArgs::NONE))
            {
                out.push((self.lang.iterable, TypeArgs::NONE));
            }
            // The flag is final once its interface signature is done.
            if self.closure_inherits_failed(&out) {
                self.body.types.unknown_assoc.insert(ty);
            }
            self.body.types.assoc_conforming.insert(ty, out);
        }
        if self.interfaces[interface.0].assoc[k as usize].bounds.failed {
            self.body.types.unknown_assoc.insert(ty);
        }
        &self.body.types.assoc_conforming[&ty]
    }

    /// Reports the bound written at `at` of the associated type `ty`, whose closure went past the
    /// limit: once for the bound, whatever bodies read it. The type is then unknown in this body.
    pub(super) fn too_wide_assoc(&mut self, ty: Type, at: Span) {
        self.body.types.unknown_assoc.insert(ty);
        if self.wide_reported.insert(at) {
            let text = self.source.type_text(at);
            self.error(DiagnosticKind::BoundTooWide {
                kind: WideKind::Bound,
                written: format!("{}: {text}", self.type_name(ty)),
                limit: BOUND_CLOSURE_LIMIT,
                at,
            });
        }
    }
}

pub(super) const REDUCE_CHAIN_LIMIT: usize = 512;

fn is_identity_subst(with: &[Type], type_params: &[Symbol]) -> bool {
    with.iter().enumerate().all(|(i, &t)| {
        if let TypeKind::Param(name, p) = t.kind() {
            p as usize == i && type_params.get(i).copied() == Some(name)
        } else {
            false
        }
    })
}

#[cfg(test)]
thread_local! {
    /// Non-memoized visits performed by `AssocReducer::step` on this thread.
    pub(super) static REDUCE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reduces associated type projections in `ty` under binding rules 1, 2, 4, and 5. Stops lazily
/// when no binding matches and guards against cyclic bindings.
pub(super) fn reduce_assoc_with(
    interfaces: &[super::interface::InterfaceInfo],
    scope_bounds: &[super::interface::Bounds],
    ty: Type,
) -> Type {
    reduce_assoc_budgeted(interfaces, scope_bounds, ty, &mut None)
        .expect("unbounded reduce_assoc should not hit a budget")
}

/// `reduce_assoc_with`, charging visited nodes to `budget`.
pub(super) fn reduce_assoc_budgeted(
    interfaces: &[super::interface::InterfaceInfo],
    scope_bounds: &[super::interface::Bounds],
    ty: Type,
    budget: &mut Option<&mut usize>,
) -> Result<Type, BudgetExhausted> {
    if !ty.has_assoc() {
        return Ok(ty);
    }
    let mut reducer = AssocReducer {
        interfaces,
        scope_bounds,
        active: rustc_hash::FxHashSet::default(),
        memo: FxHashMap::default(),
        chain_depth: 0,
        exhausted: false,
        budget: budget.as_deref_mut(),
    };
    let (result, _) = reducer.step(ty);
    if reducer.exhausted {
        Err(BudgetExhausted)
    } else {
        Ok(result)
    }
}

pub(super) struct AssocReducer<'a, 'b> {
    interfaces: &'a [super::interface::InterfaceInfo],
    scope_bounds: &'a [super::interface::Bounds],
    active: rustc_hash::FxHashSet<Type>,
    memo: FxHashMap<Type, Type>,
    chain_depth: usize,
    exhausted: bool,
    budget: Option<&'b mut usize>,
}

impl<'a> AssocReducer<'a, '_> {
    pub(super) fn new(
        interfaces: &'a [super::interface::InterfaceInfo],
        scope_bounds: &'a [super::interface::Bounds],
    ) -> Self {
        AssocReducer {
            interfaces,
            scope_bounds,
            active: rustc_hash::FxHashSet::default(),
            memo: FxHashMap::default(),
            chain_depth: 0,
            exhausted: false,
            budget: None,
        }
    }

    pub(super) fn reduce(&mut self, ty: Type) -> Type {
        self.step(ty).0
    }
}

impl AssocReducer<'_, '_> {
    /// Returns `(reduced_type, tainted)`, where `tainted` is true when any subtree hit an active
    /// cycle, the chain limit, or budget exhaustion. Untainted subtrees are memoized even when an
    /// outer ancestor is in `self.active`.
    fn step(&mut self, ty: Type) -> (Type, bool) {
        if self.exhausted || !ty.has_assoc() {
            return (ty, self.exhausted);
        }
        if self.chain_depth >= REDUCE_CHAIN_LIMIT {
            return (ty, true);
        }
        if crate::conformance::spend_budget(&mut self.budget, 1).is_err() {
            self.exhausted = true;
            return (ty, true);
        }
        if let Some(&done) = self.memo.get(&ty) {
            return (done, false);
        }
        #[cfg(test)]
        REDUCE_STEPS.set(REDUCE_STEPS.get() + 1);
        let (result, tainted) = crate::conformance::ensure_stack(|| {
            let mut child_tainted = false;
            let current = ty.map_children(|child| {
                let (next, tainted) = self.step(child);
                child_tainted |= tainted;
                next
            });
            if self.exhausted {
                return (ty, true);
            }
            let TypeKind::Assoc(next_base, iface, next_args, k) = current.kind() else {
                return (current, child_tainted);
            };
            let (rhs, match_tainted) =
                self.match_assoc_binding(current, next_base, iface, next_args, k as usize);
            let Some(rhs) = rhs else {
                return (current, child_tainted || match_tainted);
            };
            if rhs == current {
                return (current, child_tainted || match_tainted);
            }
            if !self.active.insert(current) {
                return (current, true);
            }
            self.chain_depth += 1;
            let (reduced, rhs_tainted) = self.step(rhs);
            self.chain_depth -= 1;
            self.active.remove(&current);
            (reduced, child_tainted || match_tainted || rhs_tainted)
        });
        if !tainted {
            self.memo.insert(ty, result);
        }
        (result, tainted)
    }

    pub(super) fn reduce_args(&mut self, args: TypeArgs) -> (TypeArgs, bool) {
        if !args.has_assoc() {
            return (args, false);
        }
        let slice = args.get();
        let mut tainted = false;
        let mut changed: Option<Vec<Type>> = None;
        for (idx, &arg) in slice.iter().enumerate() {
            let (next, t) = self.step(arg);
            tainted |= t;
            if let Some(out) = &mut changed {
                out.push(next);
            } else if next != arg {
                let mut out = Vec::with_capacity(slice.len());
                out.extend_from_slice(&slice[..idx]);
                out.push(next);
                changed = Some(out);
            }
            if self.exhausted {
                return (args, true);
            }
        }
        let out = changed.map_or(args, |v| TypeArgs::intern(&v));
        (out, tainted)
    }

    fn match_assoc_binding(
        &mut self,
        current: Type,
        base: Type,
        iface: InterfaceId,
        iargs: TypeArgs,
        k: usize,
    ) -> (Option<Type>, bool) {
        let mut lazy = Vec::new();
        {
            let (list, with, allows_no_copy): (&[Bound], Option<Vec<Type>>, bool) =
                if let TypeKind::Param(_, place) = base.kind() {
                    let Some(bounds) = self.scope_bounds.get(place as usize) else {
                        return (None, false);
                    };
                    (
                        &bounds.list,
                        None,
                        bounds.no_copy || bounds.poisoned_no_copy,
                    )
                } else if let TypeKind::Assoc(owner, owner_iface, owner_args, owner_k) = base.kind()
                {
                    let iface_info = &self.interfaces[owner_iface.0];
                    let assoc = &iface_info.assoc[owner_k as usize];
                    let mut with = Vec::with_capacity(1 + owner_args.get().len());
                    with.push(owner);
                    with.extend_from_slice(owner_args.get());
                    let is_identity = is_identity_subst(&with, &iface_info.type_params);
                    (
                        &assoc.bounds.list,
                        (!is_identity).then_some(with),
                        assoc.bounds.no_copy || assoc.bounds.poisoned_no_copy,
                    )
                } else {
                    return (None, false);
                };
            for b in list.iter().flat_map(Bound::bindings_iter) {
                if b.declarer != iface || b.k != k {
                    continue;
                }
                let (cand_iargs, cand_ty) = match &with {
                    Some(with) => (b.iargs.subst(with), b.ty.subst(with)),
                    None => (b.iargs, b.ty),
                };
                if cand_iargs == iargs {
                    return (Some(cand_ty), false);
                }
                if cand_iargs.has_assoc() {
                    lazy.push((cand_iargs, cand_ty));
                }
            }
            // Rule 3: copyable `I: Iterator` implies `Iterable` with `I.Iter == I` and
            // `I.Item == I.Iterator.Item`.
            if !allows_no_copy
                && iargs == TypeArgs::NONE
                && self.interfaces.get(iface.0).is_some_and(|info| {
                    info.name.span.in_prelude() && info.name.name.as_str() == "Iterable"
                })
                && let Some(iter_id) = find_iterator_in_bounds(self.interfaces, list)
            {
                let rhs = if k == 0 {
                    Type::intern(TypeKind::Assoc(base, iter_id, TypeArgs::NONE, 0))
                } else {
                    debug_assert_eq!(k, 1, "Iterable should have only Item (0) and Iter (1)");
                    base
                };
                return (Some(rhs), false);
            }
        }
        if lazy.is_empty() {
            return (None, false);
        }
        if !self.active.insert(current) {
            return (None, true);
        }
        self.chain_depth += 1;
        let mut found = None;
        let mut tainted = false;
        for (cand_iargs, cand_ty) in lazy {
            let (reduced, t) = self.reduce_args(cand_iargs);
            tainted |= t;
            if self.exhausted {
                break;
            }
            if reduced == iargs {
                found = Some(cand_ty);
                break;
            }
        }
        self.chain_depth -= 1;
        self.active.remove(&current);
        (found, tainted)
    }
}

fn find_iterator_in_bounds(
    interfaces: &[super::interface::InterfaceInfo],
    list: &[Bound],
) -> Option<InterfaceId> {
    let mut stack: Vec<InterfaceId> = list
        .iter()
        .filter(|b| b.args == TypeArgs::NONE)
        .map(|b| b.interface)
        .collect();
    let mut seen = rustc_hash::FxHashSet::default();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let info = &interfaces[id.0];
        if info.name.span.in_prelude() && info.name.name.as_str() == "Iterator" {
            return Some(id);
        }
        for b in &info.inherits {
            if b.args == TypeArgs::NONE {
                stack.push(b.interface);
            }
        }
    }
    None
}

/// Normalizes `ty` for unification using disjoint checker fields so callers may borrow
/// `self.table`. Concrete `Assoc` types normalize strictly; open `Assoc` types normalize only when
/// their conformance already resolves them to a different type without stalling.
pub(super) fn normalize_unify_with(
    conformances: &crate::tir::Conformances,
    interfaces: &[super::interface::InterfaceInfo],
    scope_bounds: &[super::interface::Bounds],
    loops: &std::cell::RefCell<super::StuckChoices>,
    ty: Type,
) -> Option<Type> {
    normalize_unify_budgeted(conformances, interfaces, scope_bounds, loops, ty, &mut None)
        .expect("unbounded normalize_unify should not hit a budget")
}

/// `normalize_unify_with`, charging normalization and conformance matching to `budget`.
pub(super) fn normalize_unify_budgeted(
    conformances: &crate::tir::Conformances,
    interfaces: &[super::interface::InterfaceInfo],
    scope_bounds: &[super::interface::Bounds],
    loops: &std::cell::RefCell<super::StuckChoices>,
    ty: Type,
    budget: &mut Option<&mut usize>,
) -> Result<Option<Type>, BudgetExhausted> {
    if !ty.has_assoc() {
        return Ok(None);
    }
    let reduced = reduce_assoc_budgeted(interfaces, scope_bounds, ty, budget)?;
    let mut stuck = Vec::new();
    let normal = if reduced.holds_infer() {
        normalize_open_budgeted(conformances, reduced, &mut stuck, budget)?
            .filter(|&done| done != ty)
    } else {
        normalize_failing_budgeted(conformances, reduced, None, &mut stuck, budget)?
            .map(|done| {
                if done != reduced && done.has_assoc() {
                    reduce_assoc_budgeted(interfaces, scope_bounds, done, budget)
                } else {
                    Ok(done)
                }
            })
            .transpose()?
    };
    record_stuck_in(loops, stuck);
    Ok(normal)
}

/// Whether an open `Assoc(base, interface, args, _)` can normalize before all its variables close.
pub(super) fn assoc_may_normalize_open(
    conformances: &crate::tir::Conformances,
    base: Type,
    interface: InterfaceId,
    args: TypeArgs,
) -> bool {
    base.has_assoc()
        || args.has_assoc()
        || crate::tir::head_of(base)
            .is_none_or(|head| !conformances.generic(interface, head).is_empty())
}

/// Returns the best open `Assoc` (or open interface-argument) subterm of `ty` to watch,
/// preferring one that holds an open `Kind::Any` variable before an `Int`-only subterm.
pub(super) fn open_assoc_to_watch(table: &Table, ty: Type) -> Option<Type> {
    table.open_assoc_to_watch(ty)
}

/// Picks the best open `Assoc` watch target from `a` and `b`, preferring whichever holds an open
/// `Kind::Any` variable.
pub(super) fn pick_open_assoc_pair(table: &Table, a: Type, b: Type) -> Option<Type> {
    let first = open_assoc_to_watch(table, a);
    if let Some(watch) = first
        && table.holds_open_any(watch)
    {
        return Some(watch);
    }
    let second = open_assoc_to_watch(table, b);
    if let Some(watch) = second
        && table.holds_open_any(watch)
    {
        return Some(watch);
    }
    first.or(second)
}

pub(super) fn record_stuck_in(loops: &std::cell::RefCell<super::StuckChoices>, stuck: Vec<Stuck>) {
    if !stuck.is_empty() {
        let mut known = loops.borrow_mut();
        for Stuck {
            assoc,
            interface,
            index,
            k,
            cause,
        } in stuck
        {
            known.entry((interface, index, k)).or_insert((assoc, cause));
        }
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::ast;
    use crate::check::infer::Kind;
    use crate::check::interface::{AssocInfo, Bound, BoundBinding, Bounds, InterfaceInfo};
    use crate::source::Span;
    use crate::symbol::Symbol;
    use crate::tir::{Conformances, InterfaceId, TypeArgs};
    use crate::types::{Type, TypeKind};

    #[test]
    fn pick_open_assoc_pair_and_may_normalize_open_should_follow_priority_rules() {
        let mut table = Table::default();
        let i0 = InterfaceId(0);
        let int_v = table.fresh(Kind::Int, Span::new(0, 1));
        let any_v = table.fresh(Kind::Any, Span::new(1, 2));
        let int_assoc = Type::intern(TypeKind::Assoc(int_v, i0, TypeArgs::NONE, 0));
        let any_assoc = Type::intern(TypeKind::Assoc(any_v, i0, TypeArgs::NONE, 0));

        // Int-only on left, Any on right -> prefers right (`Any`).
        assert_eq!(
            pick_open_assoc_pair(&table, int_assoc, any_assoc),
            Some(any_assoc)
        );
        // Int-only on both -> falls back to left (`Int`).
        assert_eq!(
            pick_open_assoc_pair(&table, int_assoc, int_assoc),
            Some(int_assoc)
        );

        // `assoc_may_normalize_open` returns true when `args.has_assoc()` holds on empty
        // conformances.
        let conformances = Conformances::default();
        let args_with_assoc = TypeArgs::intern(&[int_assoc]);
        assert!(assoc_may_normalize_open(
            &conformances,
            Type::I64,
            i0,
            args_with_assoc
        ));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one table of reducer fixtures exercises all stopping rules together"
    )]
    fn assoc_reducer_should_handle_budget_cycles_chain_limit_and_lazy_args() {
        let span = Span::new(0, 1);
        let mk_iface = |name: &str, assocs: &[&str]| InterfaceInfo {
            name: ast::Ident {
                name: Symbol::intern(name),
                span,
            },
            type_params: Vec::new(),
            inherits: Vec::new(),
            inherits_at: Vec::new(),
            inherits_failed: false,
            requirements: Vec::new(),
            bounds: Vec::new(),
            assoc: assocs
                .iter()
                .map(|a| AssocInfo {
                    name: ast::Ident {
                        name: Symbol::intern(a),
                        span,
                    },
                    bounds: Bounds::default(),
                })
                .collect(),
            deprecated: None,
        };

        let i_a = InterfaceId(0);
        let i_b = InterfaceId(1);
        let i_g = InterfaceId(2);
        let interfaces = vec![
            mk_iface("A", &["X", "Y"]),
            mk_iface("B", &["X", "Y"]),
            mk_iface("G", &["Item"]),
        ];
        let param_t = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
        let assoc_a = |k| Type::intern(TypeKind::Assoc(param_t, i_a, TypeArgs::NONE, k));
        let assoc_b = |k| Type::intern(TypeKind::Assoc(param_t, i_b, TypeArgs::NONE, k));
        let assoc_g =
            |arg| Type::intern(TypeKind::Assoc(param_t, i_g, TypeArgs::intern(&[arg]), 0));

        // 1. Direct self-cycle `T.A.X = T.A.X`, mutual cycle `T.A.Y = T.B.X` & `T.B.X = T.A.Y`,
        // lazy `cand_iargs` cycle `T.G<T.G<bool>.Item>.Item = i64`, plus reduced mismatch.
        let bindings = vec![
            BoundBinding {
                declarer: i_a,
                iargs: TypeArgs::NONE,
                k: 0,
                ty: assoc_a(0),
                at: span,
            },
            BoundBinding {
                declarer: i_a,
                iargs: TypeArgs::NONE,
                k: 1,
                ty: assoc_b(0),
                at: span,
            },
            BoundBinding {
                declarer: i_b,
                iargs: TypeArgs::NONE,
                k: 0,
                ty: assoc_a(1),
                at: span,
            },
            BoundBinding {
                declarer: i_g,
                iargs: TypeArgs::intern(&[Type::I64]),
                k: 0,
                ty: Type::STRING,
                at: span,
            },
            BoundBinding {
                declarer: i_g,
                iargs: TypeArgs::intern(&[assoc_g(Type::BOOL)]),
                k: 0,
                ty: Type::I64,
                at: span,
            },
        ];
        let mut t_bounds = Bounds::default();
        t_bounds.list.push(Bound {
            interface: i_a,
            args: TypeArgs::NONE,
            bindings: Some(Rc::from(bindings)),
            at: span,
        });
        let scope = vec![t_bounds];

        let mut reducer = AssocReducer::new(&interfaces, &scope);
        assert_eq!(reducer.step(assoc_a(0)).0, assoc_a(0));
        assert_eq!(reducer.step(assoc_a(1)).0, assoc_a(1));
        assert_eq!(reducer.step(assoc_g(Type::BOOL)).0, assoc_g(Type::BOOL));

        // 2. Budget exhaustion on nested assoc and lazy `cand_iargs`.
        let mut budget = 1usize;
        let mut r_budget = AssocReducer {
            budget: Some(&mut budget),
            ..AssocReducer::new(&interfaces, &scope)
        };
        let _ = r_budget.step(assoc_g(assoc_a(1)));
        assert!(r_budget.exhausted);

        let mut budget3 = 1usize;
        let mut r_budget3 = AssocReducer {
            budget: Some(&mut budget3),
            ..AssocReducer::new(&interfaces, &scope)
        };
        let _ = r_budget3.step(assoc_g(Type::BOOL));
        assert!(r_budget3.exhausted);

        // 3. Chain depth limit (`REDUCE_CHAIN_LIMIT` exceeded).
        let chain_len = REDUCE_CHAIN_LIMIT + 4;
        let long_names: Vec<String> = (0..chain_len).map(|i| format!("K{i}")).collect();
        let long_refs: Vec<&str> = long_names.iter().map(String::as_str).collect();
        let long_ifaces = vec![mk_iface("Chain", &long_refs)];
        let i_chain = InterfaceId(0);
        let chain_k = |k: u32| Type::intern(TypeKind::Assoc(param_t, i_chain, TypeArgs::NONE, k));
        let chain_bindings: Vec<BoundBinding> = (0..chain_len - 1)
            .map(|k| BoundBinding {
                declarer: i_chain,
                iargs: TypeArgs::NONE,
                k,
                ty: chain_k(u32::try_from(k + 1).expect("chain index should fit in u32")),
                at: span,
            })
            .collect();
        let mut c_bounds = Bounds::default();
        c_bounds.list.push(Bound {
            interface: i_chain,
            args: TypeArgs::NONE,
            bindings: Some(Rc::from(chain_bindings)),
            at: span,
        });
        let c_scope = vec![c_bounds];
        let mut r_chain = AssocReducer::new(&long_ifaces, &c_scope);
        let out = r_chain.step(chain_k(0)).0;
        let last = u32::try_from(chain_len - 1).expect("chain index should fit in u32");
        assert_ne!(out, chain_k(last));

        // 4. Exhausted short-circuit, tainted child/match propagation, `find_iterator_in_bounds`
        // diamond + generic-arg inheritance, and `normalize_unify_with` on non-assoc.
        assert_eq!(r_budget.step(Type::I64), (Type::I64, true));
        let mut r_taint = AssocReducer::new(&long_ifaces, &c_scope);
        let missing_k = Type::intern(TypeKind::Assoc(
            chain_k(0),
            i_chain,
            TypeArgs::NONE,
            u32::try_from(chain_len - 1).expect("chain index should fit in u32"),
        ));
        assert!(r_taint.step(missing_k).1);

        let mut d_ifaces = vec![
            mk_iface("A", &[]),
            mk_iface("B", &[]),
            mk_iface("C", &[]),
            mk_iface("D", &[]),
        ];
        d_ifaces[0].inherits = vec![
            Bound {
                interface: InterfaceId(1),
                args: TypeArgs::NONE,
                bindings: None,
                at: span,
            },
            Bound {
                interface: InterfaceId(2),
                args: TypeArgs::NONE,
                bindings: None,
                at: span,
            },
            Bound {
                interface: InterfaceId(3),
                args: TypeArgs::intern(&[Type::I64]),
                bindings: None,
                at: span,
            },
        ];
        d_ifaces[1].inherits = vec![Bound {
            interface: InterfaceId(3),
            args: TypeArgs::NONE,
            bindings: None,
            at: span,
        }];
        d_ifaces[2].inherits = vec![Bound {
            interface: InterfaceId(3),
            args: TypeArgs::NONE,
            bindings: None,
            at: span,
        }];
        assert!(
            find_iterator_in_bounds(
                &d_ifaces,
                &[Bound {
                    interface: InterfaceId(0),
                    args: TypeArgs::NONE,
                    bindings: None,
                    at: span,
                }]
            )
            .is_none()
        );
        let empty_conf = Conformances::default();
        let loops = std::cell::RefCell::new(crate::conformance::StuckChoices::default());
        assert_eq!(
            normalize_unify_with(&empty_conf, &d_ifaces, &[], &loops, Type::I64),
            None
        );
    }
}
