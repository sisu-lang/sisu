//! Members: fields and methods found through `.` and `?.`.

use rustc_hash::FxHashMap;

use super::array::innermost;
use super::call::{Dot, takes_range};
use super::expr::{if_some, local, no_member, no_member_suggested, path};
use super::extend::{holder_of, method_holder};
use super::generic::{Site, named_params};
use super::place::{Change, is_struct};
use super::reports::Reported;
use super::unused_names::Used;
use super::{
    Checked, Checker, ClassInfo, Declared, Expectation, Holder, Poisoned, as_optional, known_type,
    type_of, wrap,
};
use crate::ast;
use crate::conformance;
use crate::diagnostic::{
    AmbiguousHelp, AmbiguousResult, Definition, Diagnostic, DiagnosticKind, Peel, UnwrapHelp,
};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, InterfaceId, Type, TypeArgs, TypeKind};
use crate::types::{Nominal, nominal};

/// How a field access uses the field.
#[derive(Clone, Copy)]
pub(super) enum Access {
    /// A value.
    Read,
    /// The target of an assignment or a compound assignment.
    Assign,
    /// The receiver of a `.push`, which may be a class's own `push`.
    Push,
    /// The receiver of a call of a method that may take `mut self`, and whether the call writes it
    /// (`Change::Receiver`).
    Receiver(bool),
    /// The place of a `mut` argument, which a `?.` cannot be.
    Mut,
}

/// The class or the struct that declares a field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FieldOwner {
    Struct(tir::StructId),
}

impl FieldOwner {
    /// The field-bearing type (struct) and its type arguments, if `ty` is one.
    pub(super) fn of(ty: Type) -> Option<(Self, TypeArgs)> {
        match nominal(ty) {
            Some((Nominal::Struct(id), args)) => Some((Self::Struct(id), args)),
            Some((Nominal::Enum(_) | Nominal::Any(_), _)) | None => None,
        }
    }

    /// The use of its field `index`.
    pub(super) fn used(self, index: usize) -> Used {
        match self {
            Self::Struct(id) => Used::StructField(id, index),
        }
    }
}

/// What a field lookup found: the field's owner, its index, and its type, `None` for `Error`.
pub(super) type FoundField = (FieldOwner, usize, Option<Type>);

/// What a method lookup found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// A method that the program writes.
    Func(tir::FuncId),
    /// An interface extension method matched via `lookup_interface_extension`.
    Extension(super::extend::ExtensionHit),
    /// A struct field holding a function value.
    FuncField {
        owner: FieldOwner,
        index: usize,
        field_ty: Type,
        params: TypeArgs,
        ret: Type,
        modes: crate::types::ModeList,
    },
    /// No written `to_string` answers the call, so the `Display` that the compiler writes does.
    /// `listed` is true when the check of the type arguments has reported the call's list of them.
    GeneratedDisplay { listed: bool },
    /// Copyable `Iterator` implies `Iterable.iter(self) -> Self`, returning a copy of `self`.
    GeneratedIter,
    /// A default requirement body declared in `lang.sisu` (for example `Error.source`).
    DefaultMethod {
        func: tir::FuncId,
        types: TypeArgs,
        interface: InterfaceId,
    },
}

/// Outcome of checking a member under `?.` so `member_of` knows whether to wrap the result.
pub(super) enum SafeMethod {
    Pending,
    Handled,
    /// A parked `?.` place resolved to a non-`mut self` method; read it instead of `park`'s
    /// placeholder local when wrapping the result in `IfSome`.
    ReadParked(Box<super::place::CheckedPlace>),
}

/// Wraps `expr` in `Some(...)` when its type is not already optional.
fn wrap_if_needed(expr: tir::Expr) -> tir::Expr {
    let opt_ty = as_optional(expr.ty);
    if expr.ty == opt_ty {
        expr
    } else {
        wrap(expr, opt_ty)
    }
}

impl Checker<'_> {
    /// Reports `MoveOnlyNeedsCopy` when `ty` is a concrete move-only receiver on an extension.
    fn reject_move_only_extend(&mut self, ty: Type, at: Span) -> Option<Reported> {
        (!ty.holds_infer() && self.is_move_only(ty)).then(|| {
            self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                ty: self.type_name(ty),
                at,
                reason: crate::diagnostic::MoveOnlyReason::ExtendNeedsCopy {
                    param: "Self".to_string(),
                },
            })
        })
    }
    /// The table entry of `owner`.
    pub(super) fn owner_info(&self, owner: FieldOwner) -> &ClassInfo {
        match owner {
            FieldOwner::Struct(id) => &self.structs[id.0],
        }
    }

    /// `receiver.member`, which `member` checks on the checked receiver. With `safe`, it is
    /// `receiver?.member`, and `member` checks it on a fresh local bound to the receiver's
    /// value. Its type `U` makes the result a `U?`, or `unit` for a method with no value. A
    /// receiver that is not optional is reported, and the member still checked on it. `name` is
    /// the member's name.
    pub(super) fn member(
        &mut self,
        span: Span,
        safe: bool,
        receiver: &ast::Expr,
        name: &ast::Ident,
        member: impl FnOnce(&mut Self, Checked) -> Checked,
    ) -> Checked {
        let scrutinee = self.value_kept(receiver, self.chain_use());
        self.member_of(span, safe, scrutinee, receiver, name, |c, checked, _, _| {
            member(c, checked)
        })
    }

    /// `member` of the checked `scrutinee`, the receiver `receiver`.
    #[expect(
        clippy::too_many_lines,
        reason = "handles plain and safe-chain member checks including ReadParked flattening"
    )]
    pub(super) fn member_of(
        &mut self,
        span: Span,
        safe: bool,
        scrutinee: Checked,
        receiver: &ast::Expr,
        name: &ast::Ident,
        member: impl FnOnce(&mut Self, Checked, Option<&tir::Expr>, &mut SafeMethod) -> Checked,
    ) -> Checked {
        let mut safe_method = SafeMethod::Pending;
        if !safe {
            return member(self, scrutinee, None, &mut safe_method);
        }
        // On a result, `r?.member` means `(r?).member` (passes the failure up, then accesses
        // the member on the success value as a temporary).
        if let Some(ty) = type_of(&scrutinee)
            && self.result_args(self.table.resolve(ty)).is_some()
        {
            let q_span = self
                .source
                .token_in_gap(Span::new(receiver.span.end(), name.span.start()), "?");
            let tried = self.check_try_of(receiver.span.to(q_span), q_span, receiver, scrutinee);
            let result_try_q = tried.is_ok().then_some((receiver.span, q_span));
            let had_parked = self.take_parked(receiver).is_some();
            if had_parked
                || (name.name.as_str() == "pop"
                    && type_of(&tried).is_some_and(|ty| matches!(ty.kind(), TypeKind::Array(_))))
            {
                let temp_place = match &tried {
                    Ok(expr) => super::place::CheckedPlace::temporary_push(
                        expr.ty,
                        receiver.span.to(q_span),
                        name.name,
                    ),
                    Err(failed) => super::place::CheckedPlace::failed(Some(failed.reported())),
                };
                self.set_parked(receiver.span, temp_place);
            }
            return self.with_expr_flags(
                |f| {
                    if f.safe_call == Some(span) {
                        f.safe_call = None;
                    }
                    f.result_try_q = result_try_q;
                },
                |c| member(c, tried, None, &mut safe_method),
            );
        }
        let payload = match self.safe_payload(&scrutinee, receiver, name) {
            Ok(payload) => payload,
            Err(failed) => {
                let reported = failed.reported();
                // Only its own diagnostics matter.
                drop(member(self, Err(failed), None, &mut safe_method));
                return Err(Poisoned::untyped(reported));
            }
        };
        let op_span = self
            .source
            .token_in_gap(Span::new(receiver.span.end(), name.span.start()), "?.");
        let cover = Some(Box::new(tir::BranchCover {
            origin: tir::CoverOrigin::OptionalChain,
            then_span: op_span,
            then_body: Some(Span::new(op_span.end(), span.end())),
            else_span: op_span,
            else_body: Some(receiver.span.to(op_span)),
            header_span: Some(receiver.span.to(op_span)),
            then_id: None,
            else_id: None,
        }));
        let bind = self.fresh(payload);
        // Flatten chained `?.` accesses (`o?.f?.size()`, `o?.f?.name`) so intermediate move-only
        // fields stay read in place instead of being wrapped into a temporary optional value.
        let mut chain = Vec::new();
        let (member_scrutinee, member_bind, member_input) = match scrutinee {
            Ok(expr) if self.is_move_only(payload) => {
                let expr = unwrap_safe_chain(expr, &mut chain);
                if !chain.is_empty()
                    && let tir::ExprKind::Wrap(inner) = expr.kind
                {
                    (None, None, Ok(*inner))
                } else {
                    (
                        Some(Ok(expr)),
                        Some(bind),
                        Ok(local(bind, payload, receiver.span)),
                    )
                }
            }
            other => (
                Some(other),
                Some(bind),
                Ok(local(bind, payload, receiver.span)),
            ),
        };
        let raw_scrutinee = member_scrutinee.as_ref().and_then(|s| s.as_ref().ok());
        let member = member(self, member_input, raw_scrutinee, &mut safe_method);
        let wrapped = match safe_method {
            SafeMethod::Handled => return member,
            SafeMethod::Pending => match member_bind {
                Some(b) => safe_value(
                    span,
                    b,
                    member_scrutinee.expect("member_scrutinee should be Some when bind is Some"),
                    member,
                    cover,
                ),
                None => member.map(wrap_if_needed),
            },
            SafeMethod::ReadParked(mut place) => {
                #[cfg(test)]
                if name.name.as_str() == "push" {
                    super::PUSHED_VALUES.set(super::PUSHED_VALUES.get() + 1);
                }
                let scrutinee = if let Some(path) = place.path.take() {
                    let expr = self.read_safe_path(path, receiver.span);
                    Ok(Checker::guard_optional(
                        receiver.span,
                        place.guard.take(),
                        expr,
                    ))
                } else if let Some(guard) = place.guard.take() {
                    member_scrutinee
                        .expect("member_scrutinee should be Some when ReadParked runs")
                        .map(|expr| Checker::guard_optional(receiver.span, Some(guard), expr))
                } else {
                    member_scrutinee.expect("member_scrutinee should be Some when ReadParked runs")
                };
                match member_bind {
                    Some(b) => {
                        if self.is_move_only(payload)
                            && let Ok(expr) = scrutinee
                        {
                            let inner = unwrap_safe_chain(expr, &mut chain);
                            if let tir::ExprKind::Wrap(val) = inner.kind {
                                let member = member.map(|mut m| {
                                    replace_local_once(&mut m, b, &val);
                                    wrap_if_needed(m)
                                });
                                return wrap_safe_chain(member, chain);
                            }
                            safe_value(span, b, Ok(inner), member, cover)
                        } else {
                            safe_value(span, b, scrutinee, member, cover)
                        }
                    }
                    None => member.map(wrap_if_needed),
                }
            }
        };
        wrap_safe_chain(wrapped, chain)
    }

    /// The type that `receiver?.name` takes out of the optional `scrutinee`. A receiver that is
    /// no optional, or an optional of an optional, is reported. The `Err` is what the member is
    /// checked on then.
    pub(super) fn safe_payload(
        &mut self,
        scrutinee: &Checked,
        receiver: &ast::Expr,
        name: &ast::Ident,
    ) -> Result<Type, Poisoned> {
        let Some(TypeKind::Optional(payload)) = type_of(scrutinee).map(Type::kind) else {
            return Err(match known_type(scrutinee) {
                Ok(ty) => {
                    let kind = DiagnosticKind::SafeAccessNotOptional {
                        value: path(receiver),
                        at: receiver.span,
                        access: Span::new(receiver.span.end(), name.span.start()),
                    };
                    Poisoned::typed(ty, self.diagnostics.error(kind))
                }
                Err(reported) => Poisoned::untyped(reported),
            });
        };
        // `?.` takes one layer off: on a `C??` it leaves a `C?`, which has no members.
        if matches!(payload.kind(), TypeKind::Optional(_)) {
            // The peeled `push` onto an array fails too (E0021), so give no help.
            let kind = DiagnosticKind::MayBeNone {
                value: path(receiver),
                at: receiver.span,
                access: None,
                write: false,
                peel: Some(Peel {
                    receiver: self.source.text(receiver.span).to_string(),
                    left: self.type_name(payload),
                    member: name.name.to_string(),
                    layers: optional_layers(payload),
                    help: !pushes_array(name, innermost(payload)),
                }),
                result_q: None,
                unwrap: UnwrapHelp::It,
            };
            let reported = self.diagnostics.error(kind);
            // The member is checked on the type that the `??` peeled, so that its arguments
            // report only their own mistakes.
            return Err(Poisoned::typed(innermost(payload), reported));
        }
        Ok(payload)
    }

    /// `base.name`, `base` checked from `receiver`.
    pub(super) fn field(
        &mut self,
        span: Span,
        base: Checked,
        receiver: &ast::Expr,
        name: &ast::Ident,
    ) -> Checked {
        let ty = known_type(&base).map_err(Poisoned::untyped)?;
        if let TypeKind::Optional(payload) = ty.kind() {
            // A base that failed under the chain of a write to a struct has reported the write.
            if let Err(failed) = &base
                && self.body.hints.flags.write_chain.is_some()
                && is_struct(innermost(payload))
            {
                return Err(Poisoned::untyped(failed.reported()));
            }
            let (_, reported) = (self.field_of_payload(payload, receiver, name, Access::Read))
                .map_err(Poisoned::untyped)?;
            // E0062 is reported. The member is untyped: the fix of the E0062 decides it.
            return Err(Poisoned::untyped(reported));
        }
        let (owner, index, ty) =
            (self.find_field(ty, None, receiver, name, Access::Read)).map_err(Poisoned::untyped)?;
        self.record(owner.used(index), span);
        match (base, ty) {
            (Ok(base), Some(ty)) => {
                let base = Box::new(base);
                let kind = match owner {
                    FieldOwner::Struct(_) => tir::ExprKind::StructField { base, index },
                };
                Ok(tir::Expr::new(kind, ty, span))
            }
            (Err(failed), ty) => Err(Poisoned::new(ty, failed.reported())),
            // The field's declared type did not resolve.
            (Ok(_), None) => Err(Poisoned::untyped(self.proof(name.span))), // proof: declaration
        }
    }

    /// The type of field `index` of a value of the class type `base`: `base`'s arguments stand
    /// for its class's parameters. `None` when the field's type is `Error`.
    pub(super) fn field_type(&self, base: Type, index: usize) -> Option<Type> {
        let base = self.resolved(base);
        let Some((owner, args)) = FieldOwner::of(base) else {
            panic!(
                "a field should only be found on a value of a class or struct type, not `{base}`"
            );
        };
        let info = self.owner_info(owner);
        assert_eq!(
            args.get().len(),
            info.type_params.len(),
            "a class or struct type should give each of its type parameters an argument"
        );
        info.fields[index]
            .ty
            .and_then(|ty| self.subst_open(ty, args.get()))
    }

    /// The class, index and type of field `name` of `receiver`, a value of type `base`. `Err` with
    /// the proof when there is none, reported here or before. `access` says how the field is used;
    /// no `()` can follow the access of a field that is not read. A receiver that may be `None`
    /// gets the `?.` fix unless an index follows in the chain (`ExprFlags::indexed`). On an
    /// optional, they are the field's on the payload, after E0062.
    pub(super) fn find_field(
        &mut self,
        ty: Type,
        outer: Option<Type>,
        receiver: &ast::Expr,
        name: &ast::Ident,
        access: Access,
    ) -> Result<FoundField, Reported> {
        let method = |owner, safe: bool| DiagnosticKind::MethodNotField {
            name: name.name.to_string(),
            owner,
            at: name.span,
            call: matches!(access, Access::Read).then_some(safe),
        };
        let shown_ty = self.table.default_open(ty);
        let own_method = |this: &mut Self, found: Declared<tir::FuncId>| {
            this.stamp_mutating_method(ty, receiver, name.name);
            match found {
                Declared::Known(func) => {
                    let no_arguments = this.signatures[func.0].params.is_empty();
                    Ok(method(this.type_name(shown_ty), no_arguments).into())
                }
                // Its own error is reported, and what it held is unknown.
                Declared::Poisoned(reported) => Err(reported),
            }
        };
        let d = if let Some((owner, _)) = FieldOwner::of(ty) {
            let info = self.owner_info(owner);
            if let Some(index) = info.field(name.name) {
                return Ok((owner, index, self.field_type(ty, index)));
            }
            let found_default = if self.own_method(ty, name.name).is_none() {
                self.default_method_on(ty, name.name)
            } else {
                None
            };
            if let Some(found) = self.own_method(ty, name.name) {
                own_method(self, found)?
            } else if let Some((func, _, _)) = found_default {
                let no_arguments = self.signatures[func.0].params.is_empty();
                method(self.type_name(shown_ty), no_arguments).into()
            } else {
                let info = self.owner_info(owner);
                let fields = info.fields.iter().map(|f| f.name.name.as_str());
                let owner_ty = outer.unwrap_or(shown_ty);
                no_member(Definition::Field, self.type_name(owner_ty), name, fields)
            }
        } else {
            match ty.kind() {
                TypeKind::Enum(..) => {
                    if let Some(found) = self.own_method(ty, name.name) {
                        own_method(self, found)?
                    } else if let Some((func, _, _)) = self.default_method_on(ty, name.name) {
                        let no_arguments = self.signatures[func.0].params.is_empty();
                        method(self.type_name(shown_ty), no_arguments).into()
                    } else {
                        DiagnosticKind::EnumField {
                            enum_name: self.type_name(shown_ty),
                            at: name.span,
                        }
                        .into()
                    }
                }
                TypeKind::Array(_) if name.name.as_str() == "len" => {
                    method(self.type_name(shown_ty), true).into()
                }
                TypeKind::String if self.default_method_on(ty, name.name).is_some() => {
                    let (func, _, _) = self
                        .default_method_on(ty, name.name)
                        .expect("default method lookup should remain stable");
                    let no_arguments = self.signatures[func.0].params.is_empty();
                    method(self.type_name(shown_ty), no_arguments).into()
                }
                // A field of the payload gives no value here: `field` and the caller of a write ask
                // for its class, index and type.
                TypeKind::Optional(payload) => {
                    return (self.field_of_payload(payload, receiver, name, access))
                        .map(|(found, _)| found);
                }
                _ if self.table.is_open_any(ty) => {
                    return Err(self.report_open_use(receiver.span, ty));
                }
                _ => {
                    let shown = self.table.default_open(ty);
                    if ty.holds_infer() {
                        self.table.poison(ty);
                    }
                    let owner_ty = outer.unwrap_or(shown);
                    no_member(Definition::Field, self.type_name(owner_ty), name, [])
                }
            }
        };
        Err(self.diagnostics.error(d))
    }

    /// The class, index and type of field `name` of the innermost payload of the optional
    /// `receiver`, whose type is `payload?`, as `find_field` finds them. A `.` checks the member
    /// as `?.` does, on the payload with no value. E0062 follows only when the field is found.
    /// A field that is missing, or of the wrong kind, is the error: the `?.` fix would lead to
    /// it. A `payload` that is optional too gets no `?.` fix: `?.` takes one layer only. Its help
    /// peels the other layers first (`UnwrapHelp::Peel`), unless an index follows (`indexed`) or
    /// the field is a `mut` argument: the peeled `?.` fails there. With the field, the proof of
    /// the E0062.
    pub(super) fn field_of_payload(
        &mut self,
        payload: Type,
        receiver: &ast::Expr,
        name: &ast::Ident,
        access: Access,
    ) -> Result<(FoundField, Reported), Reported> {
        let inner = innermost(payload);
        if self.table.is_open_any(inner) {
            self.table.poison(inner);
            let reported = self.diagnostics.error(self.may_be_none(
                receiver,
                name,
                false,
                false,
                UnwrapHelp::It,
            ));
            return Err(reported);
        }
        let outer = Type::optional(payload);
        let found = self.find_field(inner, Some(outer), receiver, name, access)?;
        Ok((
            found,
            self.struct_may_be_none(payload, receiver, name, access),
        ))
    }

    /// E0062 for the `.` before `name` on `receiver`, an optional of the struct `payload?`, as
    /// `field_of_payload` reports it. An unwrap gives a copy of a struct, so no help names one,
    /// and a write gets no `?.` fix: part 1 cannot write through `?.` on a struct value. A write
    /// after a `?.` in `receiver` is reported as that `?.`'s write (`Checker::chain_write`). A
    /// read under the chain of a write (`ExprFlags::write_chain`) writes too.
    fn struct_may_be_none(
        &mut self,
        payload: Type,
        receiver: &ast::Expr,
        name: &ast::Ident,
        access: Access,
    ) -> Reported {
        let chain = match access {
            Access::Read => self.body.hints.flags.write_chain,
            Access::Assign | Access::Push | Access::Receiver(_) | Access::Mut => None,
        };
        let write = match access {
            Access::Read => chain.is_some_and(|(_, change)| change != Change::MutArg),
            Access::Assign => true,
            Access::Push => self.push_writes(innermost(payload), name.name),
            Access::Receiver(writes) => writes,
            Access::Mut => false,
        };
        let mutable = matches!(access, Access::Mut) || matches!(chain, Some((_, Change::MutArg)));
        if !write && !mutable {
            // A read keeps its fix and its help.
            let fix = payload_fix(payload, self.body.hints.flags.indexed);
            let unwrap = if self.body.hints.flags.indexed {
                UnwrapHelp::It
            } else {
                self.peel_or(payload, (receiver, name), UnwrapHelp::It)
            };
            return (self.diagnostics).error(self.may_be_none(receiver, name, fix, write, unwrap));
        }
        let fix = !mutable && payload_fix(payload, self.body.hints.flags.indexed);
        let unwrap = if write {
            self.reassign_root(receiver);
            UnwrapHelp::Nothing
        } else {
            UnwrapHelp::Nothing
        };
        let d = self.may_be_none(receiver, name, fix, write, unwrap);
        self.diagnostics.error(d)
    }

    /// Whether `push` on the field `name` of struct `ty` writes the field: a `push` onto an
    /// array or onto a value whose `push` takes `mut self`.
    fn push_writes(&mut self, ty: Type, name: Symbol) -> bool {
        let owner = FieldOwner::Struct(crate::types::expect_struct(ty));
        let info = self.owner_info(owner);
        let Some(held) = info
            .field(name)
            .and_then(|index| self.field_type(ty, index))
        else {
            return false;
        };
        let inner = if let TypeKind::Optional(payload) = held.kind() {
            payload
        } else {
            held
        };
        if matches!(inner.kind(), TypeKind::Array(_)) {
            return true;
        }
        self.finds_mut_self(held, Symbol::intern("push"))
    }

    /// Whether the call of `name` on a value of type `ty` finds a method that takes `mut self`, as
    /// `find_method` finds it, with no report. When more conformances answer, each must take it.
    pub(super) fn finds_mut_self(&mut self, ty: Type, name: Symbol) -> bool {
        if !matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..)) {
            return false;
        }
        match self.own_method(ty, name) {
            Some(Declared::Known(func)) if self.plain_block_holds(func, ty) => {
                return self.signatures[func.0].self_mode.is_mut();
            }
            Some(Declared::Poisoned(_)) => return false,
            Some(Declared::Known(_)) | None => {}
        }
        self.conforming_methods(ty, name);
        if !self.candidates.is_empty() {
            return (self.candidates.iter())
                .all(|&(func, ..)| self.signatures[func.0].self_mode.is_mut());
        }
        matches!(
            self.lookup_interface_extension(ty, name),
            super::extend::ExtensionLookup::One(hit)
                if self.signatures[hit.func.0].self_mode.is_mut()
        )
    }

    /// Whether `method` on `ty` takes `mut self` or mutates an array (`push`). Also true for a
    /// broken struct or enum method that may take `mut self`.
    pub(super) fn method_may_mutate(&mut self, ty: Type, method: Symbol) -> bool {
        if matches!(ty.kind(), TypeKind::Array(_)) {
            return matches!(method.as_str(), "push" | "pop");
        }
        if !matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..)) {
            return false;
        }
        self.finds_mut_self(ty, method)
            || matches!(self.own_method(ty, method), Some(Declared::Poisoned(_)))
    }

    /// Stamps the root of `receiver` when `method` on `ty` may mutate it.
    pub(super) fn stamp_mutating_method(&mut self, ty: Type, receiver: &ast::Expr, method: Symbol) {
        if self.method_may_mutate(ty, method) {
            self.reassign_chain_root(receiver);
        }
    }

    /// The method of the class or enum type `ty` that its body or a plain `extend` block gives
    /// the name `name`, if any; a broken one for a method that a syntax error took. The first in
    /// source order wins, and two are reported (E0034) elsewhere.
    pub(super) fn own_method(&self, ty: Type, name: Symbol) -> Option<Declared<tir::FuncId>> {
        let holder = method_holder(ty)?;
        let body = match holder {
            Holder::Struct(s) => self.structs[s.0].methods.get(&name),
            Holder::Enum(e) => self.enums[e.0].methods.get(&name),
            Holder::Array | Holder::String | Holder::Number(_) | Holder::Interface(_) => None,
        };
        if let Some(&body) = body {
            return Some(body);
        }
        let blocks = self.extension_methods.get(&(holder, name));
        let plain = blocks.into_iter().flatten().find_map(|&(at, func)| {
            let ext = &self.extensions[at];
            (ext.interface.is_none() && self.covers(at, ty).is_some())
                .then_some(Declared::Known(func))
        });
        plain.or_else(|| {
            let reported = self.broken_extension_methods.get(&(holder, name))?;
            Some(Declared::Poisoned(*reported))
        })
    }

    /// Fills `Checker.candidates` with the methods named `name` of the conformance blocks that
    /// cover `ty` and whose bounds hold, each with its block's interface, in source order. The
    /// first block that covers `ty` and fails its bounds is `failed_block`.
    ///
    /// The third recorded exception to "A pass is linear in the program" (user, 2026-10-25; ruling
    /// F9 (e)): a call reads every block that holds a method of its name, `n` for `n` blocks, and
    /// only those.
    pub(super) fn conforming_methods(&mut self, ty: Type, name: Symbol) {
        self.candidates.clear();
        self.failed_block = None;
        let Some(holder) = method_holder(ty) else {
            return;
        };
        let key = (holder, name);
        let count = self.extension_methods.get(&key).map_or(0, Vec::len);
        for k in 0..count {
            let (at, func) = self.extension_methods[&key][k];
            let ext = &self.extensions[at];
            // A plain block has no interface, and so no conformance.
            let Some((bound, _)) = ext.interface.as_ref().filter(|_| !ext.duplicate) else {
                continue;
            };
            let (interface, args) = (bound.interface, bound.args);
            let Some(stands) = self.covers(at, ty) else {
                continue;
            };
            if self.block_holds(at, stands) {
                self.candidates
                    .push((func, interface, self.subst_args(args, stands.get())));
            } else {
                self.failed_block.get_or_insert((at, func));
            }
        }
    }

    /// Looks up a field named `name` on `ty`, returning its owner, index, and resolved type.
    pub(super) fn field_hit(
        &self,
        ty: Type,
        name: Symbol,
    ) -> Option<(FieldOwner, usize, Option<Type>)> {
        let (owner, _) = FieldOwner::of(ty)?;
        let index = self.owner_info(owner).field(name)?;
        let field_ty = self.field_type(ty, index).map(|ft| self.resolved(ft));
        Some((owner, index, field_ty))
    }

    /// Looks up a field named `name` on `ty` when its resolved type is a function type.
    pub(super) fn function_field(
        &self,
        ty: Type,
        name: Symbol,
    ) -> Option<(FieldOwner, usize, Type)> {
        let (owner, index, Some(field_ty)) = self.field_hit(ty, name)? else {
            return None;
        };
        if !matches!(field_ty.kind(), TypeKind::Function(..)) {
            return None;
        }
        #[cfg(test)]
        super::reached("function_field");
        Some((owner, index, field_ty))
    }

    /// Whether `ty` is one or more `Optional` layers around a function type.
    fn is_optional_fn(&self, ty: Type) -> bool {
        let mut cur = self.resolved(ty);
        let mut peeled = false;
        while let TypeKind::Optional(inner) = cur.kind() {
            peeled = true;
            cur = self.resolved(inner);
        }
        peeled && matches!(cur.kind(), TypeKind::Function(..))
    }

    /// Reports `MoveOnlyNeedsCopy` for a prelude `Iterable` method called on a move-only
    /// `Iterator`, with receiver-aware help (`for` / `while let` / none) when `dot == Dot::Plain`.
    /// Records the lookup failure so `method_of_payload` suppresses a spurious `E0062`.
    fn reject_move_only_iterator_method(
        &mut self,
        ty: Type,
        receiver_expr: &ast::Expr,
        dot: Dot,
        name: &ast::Ident,
        at: Span,
    ) -> Reported {
        let help = (dot == Dot::Plain)
            .then(|| match &receiver_expr.kind {
                ast::ExprKind::Name(var) => match self.lookup(*var) {
                    Some(b) if b.kind == super::BindingKind::Var && b.mut_param => {
                        Some(crate::diagnostic::IterableMethodHelp::MutParam {
                            name: var.to_string(),
                        })
                    }
                    Some(b) if b.kind == super::BindingKind::Var => {
                        Some(crate::diagnostic::IterableMethodHelp::LetMut {
                            name: var.to_string(),
                        })
                    }
                    Some(b)
                        if matches!(
                            b.kind,
                            super::BindingKind::Let | super::BindingKind::MoveParam
                        ) =>
                    {
                        Some(crate::diagnostic::IterableMethodHelp::Let {
                            name: var.to_string(),
                        })
                    }
                    _ => None,
                },
                ast::ExprKind::Field { .. }
                | ast::ExprKind::Index { .. }
                | ast::ExprKind::SelfValue => None,
                _ => Some(crate::diagnostic::IterableMethodHelp::Temporary),
            })
            .flatten();
        let d = DiagnosticKind::MoveOnlyNeedsCopy {
            ty: self.type_name(ty),
            at,
            reason: crate::diagnostic::MoveOnlyReason::IterableMethod { help },
        }
        .into();
        self.report_lookup_failure(d, name)
    }

    /// Handles `ExtensionLookup::None` for prelude `Iterable` methods on move-only `Iterator`s
    /// (`E0187`) and numeric-element `Iterable` methods (`E0069`) on `Iterable`/`Iterator`
    /// receivers. Shared by `find_method` and `bound_method`.
    pub(super) fn missing_extension_fallback(
        &mut self,
        ty: Type,
        receiver_expr: &ast::Expr,
        dot: Dot,
        name: &ast::Ident,
        span: Span,
    ) -> Option<Reported> {
        let is_iter = self.is_iterator(self.lang.iterator)
            && self.conforms(ty, self.lang.iterator, TypeArgs::NONE);
        if !ty.holds_infer()
            && self.is_move_only(ty)
            && is_iter
            && self.is_prelude_iterable_method(name.name)
        {
            return Some(self.reject_move_only_iterator_method(ty, receiver_expr, dot, name, span));
        }
        let is_iterable = self.is_iterable(self.lang.iterable)
            && self.conforms(ty, self.lang.iterable, TypeArgs::NONE);
        if self.is_numeric_iterable_method(name.name) && (is_iter || is_iterable) {
            let iface = if is_iter {
                self.lang.iterator
            } else {
                self.lang.iterable
            };
            let item_assoc = Type::intern(TypeKind::Assoc(ty, iface, TypeArgs::NONE, 0));
            let item_ty = self.normalize_iter_assoc(item_assoc);
            let d = DiagnosticKind::SumNeedsNumbers {
                method: name.name.to_string(),
                ty: self.type_name(item_ty),
                at: name.span,
                function: false,
            }
            .into();
            return Some(self.report_lookup_failure(d, name));
        }
        None
    }

    /// The method named by `site` of `receiver`, whose checked value is `value`, in the call that
    /// starts at `span`. The type's own method wins; else the method of the one conformance block
    /// that has one, or the one that the call's context picks (`pick_conforming`). `Err` with
    /// the proof when there is none, reported unless the type is `Error`. The type is no
    /// optional: `method_of_payload` takes the method from the payload.
    #[expect(
        clippy::too_many_lines,
        reason = "enforces own, conformance, interface extension, Display, and field lookup order in one place"
    )]
    pub(super) fn find_method(
        &mut self,
        value: &Checked,
        receiver_expr: &ast::Expr,
        dot: Dot,
        site: Site<'_>,
        (span, nullary): (Span, bool),
    ) -> Result<Found, (Reported, Option<Symbol>)> {
        let receiver_span = receiver_expr.span;
        let ty = known_type(value).map_err(|reported| (reported, None))?;
        let name = site.name;
        let mut masked = None;
        let mut deferred_move_only_extend = None;
        match self.own_method(ty, name.name) {
            Some(Declared::Known(func)) if self.plain_block_holds(func, ty) => {
                self.deprecated_use(name.span, super::attribute::DeprecatedDecl::Func(func));
                return Ok(Found::Func(func));
            }
            // A conformance that applies answers the call instead.
            Some(Declared::Known(func)) => masked = Some(func),
            // Its own error is reported; the caller checks the arguments.
            Some(Declared::Poisoned(reported)) => return Err((reported, None)),
            None => {}
        }
        self.conforming_methods(ty, name.name);
        match self.candidates[..] {
            [] => {
                // Static precedence: own method and conformance methods already beat interface
                // extensions. Try interface extensions before generated Display and missing-method
                // fallbacks.
                if masked.is_none() && self.failed_block.is_none() {
                    match self.lookup_interface_extension(ty, name.name) {
                        super::extend::ExtensionLookup::None => {}
                        super::extend::ExtensionLookup::One(hit) => {
                            if self.is_move_only(ty) {
                                deferred_move_only_extend = Some(hit);
                            } else {
                                return self
                                    .finish_extension_hit(hit, name, span)
                                    .map_err(|reported| (reported, None));
                            }
                        }
                        super::extend::ExtensionLookup::Ambiguous(hits) => {
                            let interfaces = hits
                                .iter()
                                .map(|hit| self.bound_text(hit.interface, hit.iargs))
                                .collect();
                            return Err((
                                self.error(DiagnosticKind::Ambiguous {
                                    method: name.name.to_string(),
                                    receiver: self.type_name(ty),
                                    interfaces,
                                    at: name.span,
                                    help: None,
                                }),
                                None,
                            ));
                        }
                    }
                }
                // Every type has a `Display`: when no method `to_string` answers the call, because
                // there is none or its bounds fail for the receiver, the generated one does. No
                // other method has a fallback. A written method whose bounds fail keeps its report
                // when the call has an argument: the call is not the generated one's. The same
                // holds for a list of type arguments, when the written method has type parameters
                // of its own: the generated `to_string` takes none.
                let written = masked.or_else(|| self.failed_block.map(|(_, func)| func));
                let generic = !site.written.is_empty()
                    && written.is_some_and(|func| self.signatures[func.0].own > 0);
                if name.name.as_str() == "to_string"
                    && ((nullary && !generic) || written.is_none())
                    && self.broken_block(ty).is_none()
                    && !self.names_to_string_field(ty)
                    && !self.is_move_only(ty)
                {
                    // A masked method with no type parameter took the list in `method_args`.
                    let listed = masked.is_some_and(|func| self.signatures[func.0].own == 0);
                    return Ok(Found::GeneratedDisplay { listed });
                }
                if deferred_move_only_extend.is_none()
                    && name.name.as_str() == "iter"
                    && self.broken_block(ty).is_none()
                    && self.is_iterator(self.lang.iterator)
                    && self.conforms(ty, self.lang.iterator, TypeArgs::NONE)
                {
                    if let Some(reported) = self.reject_move_only_extend(ty, span) {
                        return Err((reported, None));
                    }
                    return Ok(Found::GeneratedIter);
                }
                if deferred_move_only_extend.is_none()
                    && self.broken_block(ty).is_none()
                    && let Some((func, types, interface)) = self.default_method_on(ty, name.name)
                {
                    return Ok(Found::DefaultMethod {
                        func,
                        types,
                        interface,
                    });
                }
                // No conformance answers, and the bounds of the plain block fail for the receiver.
                if let Some(func) = masked {
                    let at = (self.signatures[func.0].extension)
                        .expect("a method whose block bounds fail should have a block");
                    return Err((
                        self.report_block_bound(at, ty, span, name.name.as_str()),
                        None,
                    ));
                }
                // A block covered the receiver, and its bounds fail: the type argument is wrong.
                if let Some((at, _)) = self.failed_block {
                    return Err((
                        self.report_block_bound(at, ty, span, name.name.as_str()),
                        None,
                    ));
                }
            }
            [(func, ..)] => {
                self.deprecated_use(name.span, super::attribute::DeprecatedDecl::Func(func));
                return Ok(Found::Func(func));
            }
            _ => {
                // Taken while the call picks, so that the buffer is free to the calls it reads.
                let candidates = std::mem::take(&mut self.candidates);
                let picked = self.pick_conforming(ty, site, span, &candidates);
                self.candidates = candidates;
                if let Ok(func) = picked {
                    self.deprecated_use(name.span, super::attribute::DeprecatedDecl::Func(func));
                }
                return picked.map(Found::Func).map_err(|reported| (reported, None));
            }
        }
        // A broken block may have given the type the method.
        if let Some(reported) = self.broken_block(ty) {
            return Err((reported, None));
        }
        // The duplicate conformance of the block is reported.
        if self.in_duplicate_block(ty, name.name) {
            let failed = value.as_ref().err().map(Poisoned::reported);
            return Err((failed.unwrap_or_else(|| self.proof(name.span)), None)); // proof: declaration
        }
        // A rejected block may have given any type the method.
        if let Some(&reported) = self.rejected_methods.get(&name.name) {
            return Err((reported, None));
        }
        // Check struct fields once: a function-typed field is callable; any other field reports
        // `FieldNotMethod` without a second lookup.
        let field_hit = self.field_hit(ty, name.name);
        if let Some((owner, index, Some(resolved_field))) = field_hit
            && let TypeKind::Function(params, ret, modes) = resolved_field.kind()
        {
            return Ok(Found::FuncField {
                owner,
                index,
                field_ty: resolved_field,
                params,
                ret,
                modes,
            });
        }
        if let Some(hit) = deferred_move_only_extend {
            if let Some(reported) = self.reject_move_only_extend(ty, span) {
                return Err((reported, None));
            }
            return self
                .finish_extension_hit(hit, name, span)
                .map_err(|reported| (reported, None));
        }
        if let Some(reported) = self.missing_extension_fallback(ty, receiver_expr, dot, name, span)
        {
            return Err((reported, None));
        }
        let optional_fn =
            field_hit.is_some_and(|(_, _, ft)| ft.is_some_and(|ft| self.is_optional_fn(ft)));
        Err(self.missing_method(
            ty,
            dot,
            receiver_span,
            site,
            nullary,
            (field_hit.is_some(), optional_fn),
        ))
    }

    /// Checks the bounds and deprecation of an interface extension hit and returns it.
    fn finish_extension_hit(
        &mut self,
        hit: super::extend::ExtensionHit,
        name: &ast::Ident,
        span: Span,
    ) -> Result<Found, Reported> {
        if !self.block_holds(hit.at, hit.stands) {
            return Err(self.report_extension_bound(hit.at, hit.stands, span, name.name.as_str()));
        }
        self.deprecated_use(name.span, super::attribute::DeprecatedDecl::Func(hit.func));
        Ok(Found::Extension(hit))
    }

    /// Reports that `ty` has no method `site.name`, and returns its proof and any suggested method
    /// name.
    fn missing_method(
        &mut self,
        ty: Type,
        dot: Dot,
        receiver_span: Span,
        site: Site<'_>,
        nullary: bool,
        (is_field, optional_fn): (bool, bool),
    ) -> (Reported, Option<Symbol>) {
        let name = site.name;
        let extra = self.default_method_names(ty);
        let owner_name = self.type_name(dot.owner(ty));
        // A class and a struct name a field that a call writes as a method alike.
        let in_fields = |info: &ClassInfo| {
            if is_field {
                let parens = (!optional_fn)
                    .then_some(site.parens)
                    .flatten()
                    .filter(|_| nullary)
                    .map(|parens| Span::new(name.span.end(), parens.end()));
                let unwrap_receiver =
                    optional_fn.then(|| self.source.text(receiver_span).to_string());
                (
                    DiagnosticKind::FieldNotMethod {
                        name: name.name.to_string(),
                        owner: self.type_name(ty),
                        at: name.span,
                        parens,
                        unwrap_receiver,
                    }
                    .into(),
                    None,
                )
            } else {
                let methods = info
                    .methods
                    .keys()
                    .map(|m| m.as_str())
                    .chain(extra.iter().map(|m| m.as_str()));
                no_member_suggested(Definition::Method, owner_name.clone(), name, methods)
            }
        };
        let (d, suggested) = if let Some((owner, _)) = FieldOwner::of(ty) {
            in_fields(self.owner_info(owner))
        } else {
            match ty.kind() {
                TypeKind::Enum(id, _) => {
                    let info = &self.enums[id.0];
                    if info.index.contains_key(&name.name) {
                        (
                            DiagnosticKind::MemberKind {
                                name: name.name.to_string(),
                                type_name: self.type_name(ty),
                                method: false,
                                at: name.span,
                                receiver: None,
                            }
                            .into(),
                            None,
                        )
                    } else {
                        let methods = info
                            .methods
                            .keys()
                            .map(|m| m.as_str())
                            .chain(extra.iter().map(|m| m.as_str()));
                        no_member_suggested(Definition::Method, owner_name, name, methods)
                    }
                }
                _ => (no_member(Definition::Method, owner_name, name, []), None),
            }
        };
        (self.report_lookup_failure(d, name), suggested)
    }

    /// Reports `d`, the failure to find the method `name`, and records it for E0062 on an
    /// optional receiver (`SpanMemos::failed_lookups`). Each report of a lookup at `name` comes
    /// here.
    pub(super) fn report_lookup_failure(&mut self, d: Diagnostic, name: &ast::Ident) -> Reported {
        self.body.memos.failed_lookups.insert(name.span);
        self.diagnostics.error(d)
    }

    /// `report_lookup_failure` for a method call that cannot be checked: the arguments report
    /// their own errors, and the call is poisoned.
    pub(super) fn rejected_lookup(
        &mut self,
        d: Diagnostic,
        name: &ast::Ident,
        args: &[ast::Arg],
    ) -> Checked {
        let reported = self.report_lookup_failure(d, name);
        self.labels(args);
        self.stray(args);
        Err(Poisoned::untyped(reported))
    }

    /// `receiver.method(args)` on `value`, a value of type `payload?`, `receiver` its source. A `.`
    /// checks the call as `?.` does: on the innermost payload, with no value. So the method's
    /// name and its arguments report their own mistakes. E0062 comes first, unless the lookup
    /// of the name failed (`SpanMemos::failed_lookups`). A method that is missing, or a field,
    /// stands alone: the `?.` fix would lead to it. `indexed` is `ExprFlags::indexed` of the call:
    /// an index follows it in its chain. The result is poisoned with no type: the fix of the
    /// E0062 decides the type (ADR 0049). A `payload` that is optional too gets the peel help,
    /// unless a `push` writes or an index follows: the peeled `?.` fails there.
    pub(super) fn method_of_payload(
        &mut self,
        span: Span,
        (value, receiver): (Checked, &ast::Expr),
        payload: Type,
        site: Site<'_>,
        args: &[ast::Arg],
        indexed: bool,
    ) -> Checked {
        let inner = innermost(payload);
        if self.table.is_open_any(inner) {
            self.table.poison(inner);
            self.labels(args);
            self.stray(args);
            let d = self.may_be_none(receiver, site.name, false, false, UnwrapHelp::It);
            return Err(Poisoned::untyped(self.diagnostics.error(d)));
        }
        // The report of `value`, else the E0062 below or the failed lookup of the name. No list
        // holds the last two yet.
        let held = match &value {
            Err(failed) => failed.reported(),
            Ok(_) => self.proof(site.name.span), // proof: held misfit
        };
        let checked = Err(Poisoned::typed(inner, held));
        // The call reports its own mistakes, and its type waits for the fix. Clear `open_let_span`
        // because this call's value is discarded and will not bind an open local.
        let dot = Dot::Payload {
            failed: value.is_err(),
            outer: Type::optional(payload),
        };
        let mut safe_method = SafeMethod::Pending;
        self.with_open_let(None, |c| {
            drop(c.method_call(
                span,
                dot,
                checked,
                receiver,
                site,
                args,
                None,
                &mut safe_method,
            ));
        });
        let name = site.name;
        if self.body.memos.failed_lookups.contains(&name.span) {
            return Err(Poisoned::untyped(held));
        }
        // A call of a `mut self` method writes, as a write of a field of the same root does.
        if self.finds_mut_self(inner, name.name) {
            let reported = self.struct_may_be_none(payload, receiver, name, Access::Assign);
            return Err(Poisoned::untyped(reported));
        }
        // A `push` onto an optional array writes: the `?.` fix makes it do nothing.
        let write = pushes_array(name, inner);
        let unwrap = if write {
            UnwrapHelp::Nothing
        } else if indexed {
            UnwrapHelp::It
        } else {
            self.peel_or(payload, (receiver, name), UnwrapHelp::It)
        };
        let fix = payload_fix(payload, indexed)
            && !(name.name.as_str() == "pop" && matches!(inner.kind(), TypeKind::Array(_)));
        let d = self.may_be_none(receiver, name, fix, write, unwrap);
        Err(Poisoned::untyped(self.diagnostics.error(d)))
    }

    /// The help of an E0062 for a `.` after `receiver`, an optional of the `payload?`, before
    /// `name`: the peel help when `payload` is optional too, else `otherwise`.
    fn peel_or(
        &self,
        payload: Type,
        (receiver, name): (&ast::Expr, &ast::Ident),
        otherwise: UnwrapHelp,
    ) -> UnwrapHelp {
        match optional_layers(payload) {
            0 => otherwise,
            layers => UnwrapHelp::Peel {
                receiver: self.source.text(receiver.span).to_string(),
                member: name.name.to_string(),
                layers,
            },
        }
    }

    /// Whether `ty` is a struct with a field `to_string`, which a call of that name does
    /// not reach. The collection of the fields found the answer, so a call reads no field.
    fn names_to_string_field(&self, ty: Type) -> bool {
        FieldOwner::of(ty).is_some_and(|(owner, _)| self.owner_info(owner).names_to_string)
    }

    /// Whether a block that repeats a conformance of `ty` (E0153) declares the method `name`. The
    /// lookup skips the block, and its error says what is wrong.
    ///
    /// shortcut: the methods of such a block are not checked against the interface until the user
    /// removes one of the two conformances. Then the normal check runs.
    fn in_duplicate_block(&self, ty: Type, name: Symbol) -> bool {
        let blocks =
            method_holder(ty).and_then(|holder| self.extension_methods.get(&(holder, name)));
        blocks.is_some_and(|blocks| {
            blocks
                .iter()
                .any(|&(at, _)| self.extensions[at].duplicate && self.covers(at, ty).is_some())
        })
    }

    /// The proof of the report of a broken `extend` block of the class or enum `ty`, if it has
    /// one: it may have given `ty` the method that a call names.
    fn broken_block(&self, ty: Type) -> Option<Reported> {
        let holder = holder_of(ty)?;
        self.broken_extensions
            .get(&self.holder_name(holder))
            .copied()
    }

    /// `own_method`, unless the method is a plain block's and the bounds of its block fail for
    /// `ty`: then a conformance may answer a call (see `find_method`).
    pub(super) fn applicable_method(
        &mut self,
        ty: Type,
        name: Symbol,
    ) -> Option<Declared<tir::FuncId>> {
        match self.own_method(ty, name) {
            Some(Declared::Known(func)) if !self.plain_block_holds(func, ty) => None,
            found => found,
        }
    }

    /// The method `name` that an `extend` block of the prelude gives `ty`, an array or an `i64`,
    /// if any. The method of a class or an enum is `find_method`'s. A method whose block bounds
    /// fail for `ty` is none.
    pub(super) fn prelude_method(&mut self, ty: Type, name: Symbol) -> Option<tir::FuncId> {
        if !matches!(ty.kind(), TypeKind::Array(_) | TypeKind::Int(_)) {
            return None;
        }
        // A block of the prelude has no syntax error, so no method of it is broken.
        if let Some(Declared::Known(func)) = self.applicable_method(ty, name) {
            Some(func)
        } else {
            None
        }
    }

    /// Finds a `lang.sisu` default method that meets `name` on `ty`'s conformance.
    pub(super) fn default_method_on(
        &mut self,
        ty: Type,
        name: Symbol,
    ) -> Option<(tir::FuncId, TypeArgs, InterfaceId)> {
        let count = self.default_requirements.len();
        for i in 0..count {
            let (iface, req_idx, req_name, func) = self.default_requirements[i];
            if req_name != name {
                continue;
            }
            let Some((k, stands)) =
                conformance::find(&self.conformances, iface, ty, TypeArgs::NONE)
            else {
                continue;
            };
            if !self.record_holds(iface, k, stands) {
                continue;
            }
            let c = self.conformances.get(iface, k);
            if c.methods.get(req_idx) == Some(&tir::Meets::Default(func)) {
                let mut with = vec![ty];
                with.extend_from_slice(c.args.subst(stands.get()).get());
                return Some((func, TypeArgs::intern(&with), iface));
            }
        }
        None
    }

    /// Names of `lang.sisu` default methods available on `ty` through its conformances.
    fn default_method_names(&mut self, ty: Type) -> Vec<Symbol> {
        let mut names = Vec::new();
        let count = self.default_requirements.len();
        for i in 0..count {
            let (iface, req_idx, req_name, func) = self.default_requirements[i];
            let Some((k, stands)) =
                conformance::find(&self.conformances, iface, ty, TypeArgs::NONE)
            else {
                continue;
            };
            if !self.record_holds(iface, k, stands) {
                continue;
            }
            if self.conformances.get(iface, k).methods.get(req_idx)
                == Some(&tir::Meets::Default(func))
            {
                names.push(req_name);
            }
        }
        names
    }

    /// The names of the methods that the `extend` blocks of the prelude give `ty`, an array or an
    /// `i64`: what a report of an unknown method suggests.
    pub(super) fn prelude_method_names(&self, ty: Type) -> Vec<&'static str> {
        let holder = method_holder(ty);
        let mut names: Vec<&'static str> = (self.builtin_methods.iter())
            .inspect(|_| {
                #[cfg(test)]
                super::PRELUDE_NAME_STEPS.set(super::PRELUDE_NAME_STEPS.get() + 1);
            })
            .filter(|&&(h, _, at)| Some(h) == holder && self.covers(at, ty).is_some())
            .map(|&(_, name, _)| name.as_str())
            .collect();
        if let TypeKind::Array(elem) = ty.kind()
            && !self.is_move_only(elem)
        {
            names.extend(self.prelude_iterable_names_for_array(elem));
        }
        // Two blocks may give the same name.
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Whether the bounds of the block of the method `func`, which a plain block gives or the
    /// body, hold for a receiver of type `ty`.
    fn plain_block_holds(&mut self, func: tir::FuncId, ty: Type) -> bool {
        let Some(at) = self.signatures[func.0].extension else {
            return true;
        };
        let stands = (self.covers(at, ty))
            .expect("the block of a method that a call found should cover the receiver");
        self.block_holds(at, stands)
    }

    /// The type `ret` that a candidate method returns on a receiver of type `ty`, in a call that
    /// writes `written` for the method's own type parameters: the type arguments of its owner
    /// stand for the owner's parameters. `None` when `ret` still holds a parameter that the call
    /// leaves to inference: the context cannot tell that candidate apart.
    pub(super) fn candidate_result(
        &self,
        func: tir::FuncId,
        ty: Type,
        ret: Type,
        written: &[Type],
    ) -> Option<Type> {
        if !ret.has_param() {
            return Some(ret);
        }
        let mut with = self.owner_args(func, ty).get().to_vec();
        let owner = with.len();
        let sig = &self.signatures[func.0];
        let names = named_params(std::iter::once(Some(ret)), owner + sig.own);
        if !names[owner..].contains(&true) {
            return self.subst(ret, &with);
        }
        if written.len() != sig.own {
            return None;
        }
        with.extend_from_slice(written);
        self.subst(ret, &with)
    }

    /// The method among `candidates`, which are methods of conformance blocks that cover `ty`,
    /// that the call at `span`, which `site` writes, names (see `pick_among`).
    fn pick_conforming(
        &mut self,
        ty: Type,
        site: Site<'_>,
        span: Span,
        candidates: &[(tir::FuncId, InterfaceId, TypeArgs)],
    ) -> Result<tir::FuncId, Reported> {
        if Self::context_failed(site) {
            return Err(self.proof(span)); // proof: quiet reader
        }
        // A result that is `Error` has its own error.
        let results: Option<Vec<Type>> = (candidates.iter())
            .map(|&(func, ..)| self.signatures[func.0].ret)
            .collect();
        let Some(results) = results else {
            return Err(self.proof(span)); // proof: declaration
        };
        let written = self.written_list(site)?;
        let rets: Vec<Option<Type>> = (candidates.iter().zip(results))
            .map(|(&(func, ..), ret)| self.candidate_result(func, ty, ret, &written))
            .collect();
        let interfaces = (candidates.iter())
            .map(|&(_, interface, args)| self.bound_text(interface, args))
            .collect();
        let picked = self.pick_among(ty, site, span, &rets, interfaces)?;
        Ok(candidates[picked].0)
    }

    /// Whether the context of the call that `site` writes failed, and reported it: this call is
    /// poisoned with it, and picking among its candidates would only add to it.
    pub(super) fn context_failed(site: Site<'_>) -> bool {
        site.expected == Expectation::Poisoned
    }

    /// The type arguments that `site` writes, resolved without a report; none when it writes
    /// none. `Err` when a list does not resolve: it is reported, and poisons the call.
    pub(super) fn written_list(&mut self, site: Site<'_>) -> Result<Vec<Type>, Reported> {
        if site.written.is_empty() {
            return Ok(Vec::new());
        }
        self.written_types(site.written)
    }

    /// Finds the candidate of `site` at `span`, on a receiver of type `ty`, whose result in `rets`
    /// matches the context. It checks the expected type first. With `PreferOptional` on a non-safe
    /// call, it next checks one extra optional layer, then an expected optional's payload.
    /// Otherwise it checks the payload first, then one extra optional layer when allowed. A result
    /// that is `None` cannot be told from the others. Otherwise the call is ambiguous, and
    /// `interfaces` names the candidates for the report. When every result is known and distinct
    /// after optional wrapping for `?.`, `AmbiguousHelp::Each` names each answer. It also offers
    /// unsafe `: <T>` fixes for non-cut types when `site` initializes an untyped `let`. Otherwise
    /// `AmbiguousHelp::One` suggests a `let` for the first unique result when one exists.
    pub(super) fn pick_among(
        &mut self,
        ty: Type,
        site: Site<'_>,
        span: Span,
        rets: &[Option<Type>],
        interfaces: Vec<String>,
    ) -> Result<usize, Reported> {
        let expected = site.expected;
        // Whether a result is unknown, so that its candidate may return anything the others do.
        let open = rets.contains(&None);
        let guide = expected
            .ty()
            .map(|ty| self.table.pick_type(ty))
            .filter(|ty| !ty.holds_infer())
            .map(|ty| (ty, super::PickMode::Exact))
            .or_else(|| self.pick_guide(span));
        let safe = self.body.hints.flags.safe_call == Some(span);
        if let Some((want, mode)) = guide.filter(|_| !open) {
            let want = self.table.pick_type(want);
            let matching = |target: Type| {
                let mut hits = candidate_results(rets)
                    .filter(|&(_, ret)| ret.map(|r| self.table.pick_type(r)) == Some(target));
                let first = hits.next().map(|(i, _)| i);
                (first, hits.next().is_some())
            };
            let prefer_opt = mode == super::PickMode::PreferOptional && !safe;
            let (mut first, mut more) = matching(want);
            if first.is_none() && prefer_opt {
                (first, more) = matching(Type::optional(want));
            }
            if first.is_none()
                && let Some(payload) = self.one_layer(want)
            {
                (first, more) = matching(payload);
            }
            if first.is_none() && !prefer_opt && mode.allows_optional() {
                (first, more) = matching(Type::optional(want));
            }
            if let (Some(only), false) = (first, more) {
                return Ok(only);
            }
        }
        let result_of = |ret: Type| if safe { as_optional(ret) } else { ret };
        let mut counts: FxHashMap<Type, usize> = FxHashMap::default();
        for ret in candidate_results(rets).filter_map(|(_, ret)| ret) {
            *counts.entry(result_of(ret)).or_default() += 1;
        }
        debug_assert_eq!(
            rets.len(),
            interfaces.len(),
            "each candidate should have one interface name and one return slot"
        );
        let help = if !open && counts.len() == rets.len() {
            let results = candidate_results(rets)
                .filter_map(|(_, ret)| {
                    ret.map(|ret| {
                        let ret = result_of(ret);
                        let (ty, whole) = match self.whole_type_name(ret) {
                            Some(name) => (name, true),
                            None => (self.type_name(ret), false),
                        };
                        AmbiguousResult { ty, whole }
                    })
                })
                .collect();
            let let_name = (expected == Expectation::None)
                .then(|| self.let_name(span))
                .flatten();
            Some(AmbiguousHelp::Each { results, let_name })
        } else {
            // The first result that exactly one candidate has tells the `let` what to write.
            let unique = candidate_results(rets)
                .filter_map(|(_, ret)| ret.map(result_of))
                .find(|ret| counts[ret] == 1);
            unique.filter(|_| !open).map(|ret| AmbiguousHelp::One {
                call: self.source.text(span).to_string(),
                binding: self.let_binding(span).unwrap_or_else(|| "x".to_string()),
                ty: self.type_name(ret),
            })
        };
        Err(self.error(DiagnosticKind::Ambiguous {
            method: site.name.name.to_string(),
            receiver: self.type_name(ty),
            interfaces,
            at: site.name.span,
            help,
        }))
    }

    /// The types `written`, resolved as a call's type arguments are, without a report: the call
    /// reports them when it checks its arguments. `Err` when one does not resolve; then its
    /// reports stay, as no later step makes them.
    pub(super) fn written_types(
        &mut self,
        written: &[ast::TypeExpr],
    ) -> Result<Vec<Type>, Reported> {
        let before = self.diagnostics.mark();
        let types: Result<Vec<Type>, Reported> =
            written.iter().map(|ty| self.resolve(ty)).collect();
        if types.is_ok() {
            // The types hold no poisoned value, so no value outlives the reports that are cut.
            self.diagnostics.drop_since(before);
        }
        types
    }

    /// `stray` for the arguments of `ty.name(..)`, where a string's `get` allows a range.
    pub(super) fn stray_call(&mut self, ty: Option<Type>, name: Symbol, args: &[ast::Arg]) {
        if takes_range(ty, name) {
            self.get_arguments(args);
        } else {
            self.stray(args);
        }
    }

    /// Checks the arguments of a call that cannot take them, for their own mistakes.
    pub(super) fn stray(&mut self, args: &[ast::Arg]) {
        for arg in args {
            // Only its diagnostics matter.
            drop(self.expr(&arg.value, Expectation::Poisoned));
        }
    }

    /// "`node` may be `None`", at the optional `receiver` of a `.` before `name`. With `fix`, a
    /// `?.` may take the `.`'s place, or for `r?.member` on `S? | E`, wrap `r?` in parentheses.
    /// `write` when `name` is the field that an assignment or a `push` changes, or the `push`
    /// itself. `unwrap` says which unwrap help fits.
    fn may_be_none(
        &self,
        receiver: &ast::Expr,
        name: &ast::Ident,
        fix: bool,
        write: bool,
        unwrap: UnwrapHelp,
    ) -> Diagnostic {
        let from_result_q = self
            .body
            .hints
            .flags
            .result_try_q
            .filter(|&(recv, _)| recv == receiver.span)
            .map(|(_, q)| q);
        let (access, result_q) = if from_result_q.is_some() && write {
            (None, None)
        } else {
            (
                fix.then(|| Span::new(receiver.span.end(), name.span.start())),
                fix.then_some(from_result_q).flatten(),
            )
        };
        DiagnosticKind::MayBeNone {
            value: path(receiver),
            at: receiver.span,
            access,
            write,
            peel: None,
            result_q,
            unwrap,
        }
        .into()
    }
}

/// The results of the candidates of a call, each with its place. The passes over them read through
/// here, so that a test counts the steps.
fn candidate_results(rets: &[Option<Type>]) -> impl Iterator<Item = (usize, Option<Type>)> {
    rets.iter().copied().enumerate().inspect(|_| {
        #[cfg(test)]
        super::PICK_STEPS.set(super::PICK_STEPS.get() + 1);
    })
}

/// Whether `name` is a `push` or `pop` on the array `inner`, a call that writes.
fn pushes_array(name: &ast::Ident, inner: Type) -> bool {
    matches!(name.name.as_str(), "push" | "pop") && matches!(inner.kind(), TypeKind::Array(_))
}

/// The layers of optional that `ty` has.
fn optional_layers(mut ty: Type) -> usize {
    let mut layers = 0;
    while let TypeKind::Optional(inner) = ty.kind() {
        layers += 1;
        ty = inner;
    }
    layers
}

/// Whether E0062 for a `.` on `payload?` offers the `?.` fix. No index follows it in its chain.
/// The `payload` is no optional: `?.` takes one layer only.
fn payload_fix(payload: Type, indexed: bool) -> bool {
    !indexed && !matches!(payload.kind(), TypeKind::Optional(_))
}

/// `receiver?.name`, whose `member` was checked on `bind`, the payload of `scrutinee`: its type
/// `U` makes the result a `U?`, a `unit?` too. A statement discards it as a `unit` (see
/// `Checker::discard`).
pub(super) fn safe_value(
    span: Span,
    bind: tir::LocalId,
    scrutinee: Checked,
    member: Checked,
    cover: Option<Box<tir::BranchCover>>,
) -> Checked {
    let ty = match known_type(&member) {
        Ok(ty) => as_optional(ty),
        // A misfit's found type is optional already (see `Checker::report_unbound`).
        Err(reported) => {
            let found = member.err().and_then(|poisoned| poisoned.found);
            return Err(Poisoned {
                found,
                ..Poisoned::untyped(reported)
            });
        }
    };
    let (scrutinee, member) = match (scrutinee, member) {
        (Ok(scrutinee), Ok(member)) => (scrutinee, member),
        (Err(failed), _) | (_, Err(failed)) => return Err(Poisoned::typed(ty, failed.reported())),
    };
    let none = Some(tir::Expr::new(tir::ExprKind::None, ty, span));
    let value = if member.ty == ty {
        member
    } else {
        wrap(member, ty)
    };
    let source = scrutinee.span;
    Ok(if_some(
        tir::IfSomeOrigin::SafeAccess { source },
        bind,
        scrutinee,
        value,
        none,
        span,
        cover,
    ))
}

/// One peeled `SafeAccess` guard entry from `unwrap_safe_chain`.
type SafeChainEntry = (
    tir::IfSomeOrigin,
    tir::LocalId,
    tir::Expr,
    Span,
    Option<Box<tir::BranchCover>>,
);

/// Peels nested `SafeAccess` `IfSome` nodes whose `then_block` is a single value and whose
/// `else_block` is `None`, returning the innermost value and recording the outer guards.
fn unwrap_safe_chain(mut expr: tir::Expr, chain: &mut Vec<SafeChainEntry>) -> tir::Expr {
    loop {
        let span = expr.span;
        let ty = expr.ty;
        let tir::ExprKind::IfSome {
            origin,
            bind,
            scrutinee,
            then_block,
            else_block,
            cover,
        } = expr.kind
        else {
            return expr;
        };
        if matches!(*origin, tir::IfSomeOrigin::SafeAccess { .. })
            && let Some(else_block) = &else_block
            && matches!(
                else_block.value.as_deref().map(|v| &v.kind),
                Some(tir::ExprKind::None)
            )
        {
            chain.push((*origin, bind, *scrutinee, span, cover));
            expr = *then_block
                .value
                .expect("a plain safe-access node should carry a value");
            continue;
        }
        return tir::Expr::new(
            tir::ExprKind::IfSome {
                origin,
                bind,
                scrutinee,
                then_block,
                else_block,
                cover,
            },
            ty,
            span,
        );
    }
}

/// Re-wraps `result` inside the `SafeAccess` guards popped by `unwrap_safe_chain`.
fn wrap_safe_chain(result: Checked, chain: Vec<SafeChainEntry>) -> Checked {
    let mut expr = result?;
    let ty = expr.ty;
    for (origin, bind, scrutinee, span, cover) in chain.into_iter().rev() {
        let none = Some(tir::Expr::new(tir::ExprKind::None, ty, span));
        expr = if_some(origin, bind, scrutinee, expr, none, span, cover);
    }
    Ok(expr)
}

/// Replaces `Local(target)` with a clone of `replacement` inside `expr`.
fn replace_local_once(expr: &mut tir::Expr, target: tir::LocalId, replacement: &tir::Expr) {
    if matches!(expr.kind, tir::ExprKind::Local(id) if id == target) {
        *expr = replacement.clone();
        return;
    }
    expr.each_child_mut(&mut |child| replace_local_once(child, target, replacement));
}
