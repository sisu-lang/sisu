//! Type resolution, memoized rebuilding, and local-flag queries for `Table`.

use rustc_hash::FxHashSet;

use super::{
    Entry, Kind, LocalEntry, LocalKind, LocalMark, LocalMemo, LocalOwner, MarkLocal, Memo,
    OPEN_LOCAL, OPEN_LOCAL_ANY, OPEN_NON_LOCAL, OPEN_NON_LOCAL_ANY, Open, Reads, Root, Table, Undo,
    UnifyStop, intern_nominal, nominal_of,
};
#[cfg(test)]
use super::{
    HOLDS_LOCAL_STEPS, MARK_LOCAL_ENTRIES, MARK_LOCAL_STEPS, REBUILD_ARG_STEPS, REBUILDS, VISITS,
    WALKED,
};
use crate::conformance::{BudgetExhausted, ensure_stack, spend_budget};
use crate::number::NumberType;
use crate::source::Span;
use crate::tir::{Type, TypeArgs, TypeKind};
use crate::types::InferId;

impl Table {
    /// Marks every open root reachable from `ty` as held by a local without a written type.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(in crate::check) fn mark_local(&mut self, ty: Type) {
        self.mark_local_in(ty, None, None);
    }

    pub(super) fn mark_local_in(
        &mut self,
        ty: Type,
        owner: Option<LocalOwner>,
        int_use: Option<Span>,
    ) {
        self.mark_local_as(ty, MarkLocal::Local, owner, int_use);
    }

    pub(super) fn mark_local_as(
        &mut self,
        ty: Type,
        mode: MarkLocal,
        owner: Option<LocalOwner>,
        int_use: Option<Span>,
    ) {
        if !ty.holds_infer() {
            return;
        }
        #[cfg(test)]
        MARK_LOCAL_ENTRIES.set(MARK_LOCAL_ENTRIES.get() + 1);
        let needs_promote = matches!(mode, MarkLocal::Promote);
        let mut stack = vec![ty];
        while let Some(ty) = stack.pop() {
            if !ty.holds_infer() {
                continue;
            }
            let prev = self.local_marked.get(&ty).copied();
            if let Some(prev_mark) = prev {
                let covered =
                    (!needs_promote || prev_mark.promoted) && (owner.is_none() || prev_mark.owned);
                if covered {
                    if prev_mark.owned
                        && let Some(owner) = owner
                    {
                        self.pending_owners.push((ty, owner));
                        self.record(Undo::PendingOwner);
                    }
                    continue;
                }
            }
            let next_mark = LocalMark {
                promoted: prev.is_some_and(|p| p.promoted) || needs_promote,
                owned: prev.is_some_and(|p| p.owned) || owner.is_some(),
            };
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
                        let next_local = match (known.local, mode) {
                            (LocalKind::NonLocal, MarkLocal::Deferred) => {
                                Some(LocalKind::DeferredJoin)
                            }
                            (LocalKind::NonLocal, MarkLocal::Local | MarkLocal::Promote)
                            | (LocalKind::DeferredJoin, MarkLocal::Promote) => {
                                Some(LocalKind::UserLocal)
                            }
                            (LocalKind::DeferredJoin, MarkLocal::Deferred | MarkLocal::Local)
                            | (LocalKind::UserLocal, _) => None,
                        };
                        if let Some(local) = next_local {
                            let was = known.local;
                            let stamp = self.sets.set_root(root, Root { local, ..known });
                            self.record(Undo::Local { root, was, stamp });
                            if was == LocalKind::NonLocal {
                                self.touch(root);
                            }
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
    pub(in crate::check) fn holds_local(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_LOCAL) != 0
    }

    /// Whether `ty` holds an open root that does not belong to a local.
    pub(in crate::check) fn holds_non_local(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_NON_LOCAL) != 0
    }

    /// Whether `ty` holds an unpoisoned open `Any` root that belongs to a local.
    pub(in crate::check) fn holds_local_any(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_LOCAL_ANY) != 0
    }

    /// Whether `ty` holds an unpoisoned open `Any` root that does not belong to a local.
    pub(in crate::check) fn holds_non_local_any(&self, ty: Type) -> bool {
        (self.open_flags(ty) & OPEN_NON_LOCAL_ANY) != 0
    }

    fn open_flags(&self, ty: Type) -> u8 {
        if !ty.holds_infer() {
            return 0;
        }
        let mut memo = self.local_holds.borrow_mut();
        self.open_flags_in(ty, &mut memo).0
    }

    pub(super) fn open_flags_in(&self, ty: Type, memo: &mut LocalMemo) -> (u8, Option<Reads>) {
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
                    let flags = if known.of_local() {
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
    pub(in crate::check) fn closed_int(&self, ty: Type) -> bool {
        #[cfg(test)]
        crate::check::reached("Table::closed_int");
        if let TypeKind::Infer(id) = self.shallow(ty).kind() {
            self.sets.root(id.0).kind == Kind::Integer
        } else {
            false
        }
    }

    /// Whether `ty` resolves directly to an open inference variable of any kind.
    pub(in crate::check) fn is_open_var(&self, ty: Type) -> bool {
        matches!(self.shallow(ty).kind(), TypeKind::Infer(_))
    }

    /// Whether `ty` resolves directly to an open `Any` variable.
    pub(in crate::check) fn is_open_any(&self, ty: Type) -> bool {
        matches!(
            self.shallow(ty).kind(),
            TypeKind::Infer(id) if self.sets.root(id.0).kind == Kind::Any
        )
    }

    /// Whether `ty` resolves directly to an open `Float` variable (`Kind::Float`).
    pub(in crate::check) fn is_open_float(&self, ty: Type) -> bool {
        matches!(
            self.shallow(ty).kind(),
            TypeKind::Infer(id) if self.sets.root(id.0).kind == Kind::Float
        )
    }

    /// Whether `ty` resolves directly to an open `Int` or `Integer` variable.
    pub(in crate::check) fn is_open_int_ty(&self, ty: Type) -> bool {
        matches!(
            self.shallow(ty).kind(),
            TypeKind::Infer(id) if matches!(self.sets.root(id.0).kind, Kind::Int | Kind::Integer)
        )
    }

    /// Whether `ty` reaches any unbound `Kind::Any` root, regardless of `poisoned` or `reported`.
    pub(in crate::check) fn holds_open_any(&self, ty: Type) -> bool {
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

    /// `ty` with each variable that has a type replaced by it. An open variable stays, as the
    /// variable of its root, so two types that name unified variables are the same type.
    pub(in crate::check) fn resolve(&self, ty: Type) -> Type {
        self.resolve_budgeted(ty, &mut None)
            .expect("unbounded resolve should not hit a budget")
    }

    /// `resolve`, charging visited nodes and argument lists to `budget`.
    pub(super) fn resolve_budgeted(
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
    pub(in crate::check) fn default_open(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Default)
    }

    /// `default_open`, keeping each open variable of a local (`of_local`) open.
    pub(in crate::check) fn default_non_local(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::DefaultNonLocal)
    }

    /// `resolve`, with each open variable as one stand-in for its kind: two types that differ only
    /// in their open variables of one kind give one key. A join tests one candidate per key. A
    /// key is no type to use: its stand-ins name no variable of the table.
    pub(in crate::check) fn key(&self, ty: Type) -> Type {
        self.rebuild(ty, Open::Key)
    }

    /// `default_open`, reading each open `Int` (and `Integer` when `alt` is an integer) as `alt`
    /// without mutating the table.
    pub(in crate::check) fn default_open_as(&self, ty: Type, alt: NumberType) -> Type {
        self.rebuild(ty, Open::DefaultAs(alt))
    }

    /// The roots of the open variables in `ty`, each once, in the order that the walk meets them.
    pub(in crate::check) fn open_roots(&self, ty: Type) -> Vec<u32> {
        self.open_roots_in(ty, &mut FxHashSet::default())
    }

    /// `open_roots`, skipping each type in `seen` and adding each type it walks to it: a walk that
    /// shares `seen` meets each distinct type once, and finds each root once.
    pub(super) fn open_roots_in(&self, ty: Type, seen: &mut FxHashSet<Type>) -> Vec<u32> {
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

    pub(super) fn rebuild(&self, ty: Type, open: Open) -> Type {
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
    pub(super) fn rebuild_in(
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
                                if !known.of_local() =>
                            {
                                (Type::I64, None)
                            }
                            (Open::DefaultNonLocal, Kind::Float) if !known.of_local() => {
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
                TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..) => {
                    let (head, args) = nominal_of(ty);
                    let (args, reads) = self.rebuild_args(args, open, memo, budget)?;
                    (intern_nominal(head, args), reads)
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
}
