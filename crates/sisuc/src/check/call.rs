//! Calls: functions, methods, and the constructors of classes and enum variants, with their
//! arguments and labels.

use std::fmt;

use super::alias::{Through, Via};
use super::expr::{fits, no_member, option_written, path, postfix, typed};
use super::extend::method_holder;
use super::generic::{Declarer, GenericSig, Site, mark, mismatched, written_args};
use super::interface::LangPath;
use super::member::{FieldOwner, Found, SafeMethod};
use super::mut_args::{Callee, MutParts, MutSite, site_of};
use super::names::{self, ItemId, Position, Resolved};
use super::place::{Change, CheckedPlace, Guard, place_root, try_unread};
use super::prelude::PRELUDE;
use super::reports::Reported;
use super::unused_names::Used;
use super::use_kind::Use;
use super::{
    Checked, Checker, Declared, Expectation, Holder, Lowered, Origin, Poisoned, block_expr,
    own_args, type_of,
};
use super::{array, number, string};
use crate::ast::{self, ExprKind};
use crate::diagnostic::{
    BlockBound, CalleeSignature, Code, Definition, Diagnostic, DiagnosticKind, MethodReceiver,
    ReceiverArgument, Suggestion, TypeReceiver, alias, cap_shown, suggestion,
};
use crate::lang::{self, Dispatch};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};

#[cfg(test)]
thread_local! {
    /// How many missing parameters `missing_params` has formatted on this thread.
    pub(super) static MISSING_PARAM_STEPS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Result of checking a `mut self` call's receiver place and optional class guard.
pub(super) type ReceiverCheck =
    Result<(Checked, MutParts, Option<Guard>), Box<(Checked, Option<Reported>)>>;

/// How a method call reaches its receiver.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dot {
    /// `receiver.method(args)`.
    Plain,
    /// `receiver?.method(args)`.
    Safe,
    /// The check of `receiver.method(args)` on the payload of an optional `receiver`. The user
    /// wrote `.` on the optional, so the call is neither of the others. `failed` says that the
    /// check of the optional failed: the payload has no value of its own in any case. `outer` is
    /// the optional receiver's full type, so a missing-member error names `T?` instead of `T`.
    Payload { failed: bool, outer: Type },
}

impl Dot {
    /// The receiver type to show in a missing-member diagnostic: the optional outer type for `.`
    /// on an optional, or the checked type otherwise.
    pub(super) fn owner(self, inner: Type) -> Type {
        match self {
            Self::Payload { outer, .. } => outer,
            Self::Plain | Self::Safe => inner,
        }
    }
}

/// The method that a call written as a function names.
enum Idiom {
    /// A method of an array or a number.
    Built,
    /// A method of a class or an enum.
    /// With the type arguments of the receiver's class or enum.
    Method(tir::FuncId, TypeArgs),
}

impl Checker<'_> {
    /// `callee(args)`, which `site` writes with its type arguments.
    #[expect(
        clippy::too_many_lines,
        reason = "dispatches every resolved callee kind including prelude-only `$type_name` in one place"
    )]
    pub(super) fn call(&mut self, span: Span, site: Site<'_>, args: &[ast::Arg]) -> Checked {
        let callee = site.name;
        let at = names::Site::new(Position::Callee, false);
        let answer = self.meaning(callee.name, at);
        if callee.span.in_prelude() {
            if callee.name.as_str() == "$type_name" {
                return self.prelude_type_name(span, site.written, args);
            }
            if let Some(checked) = self.prelude_file_intrinsic(span, callee, args) {
                return checked;
            }
        }
        match answer {
            // A broken or rejected name, a constant's included, poisons every use, a built-in's
            // too. The item's own error is reported; its arguments may hold more.
            Resolved::Poisoned(_, reported) => {
                self.stray(args);
                let reported = self.poison_token(reported, callee.span);
                Err(Poisoned::untyped(reported))
            }
            Resolved::BuiltinFunction => self
                .prelude_call(span, callee, args, site.expected)
                .expect("a prelude name should have a call"),
            Resolved::Item(ItemId::Alias(id)) => {
                self.deprecated_use(callee.span, super::attribute::DeprecatedDecl::Alias(id));
                match self.through_site(callee, site.written, site.angles) {
                    Via::To(through) => self.call_through(span, site, args, &through),
                    // A name that resolves to an alias is one: `Not` cannot come.
                    Via::Not | Via::Error => self.failed_alias(callee.span, args),
                }
            }
            Resolved::BuiltinType(to) if !matches!(to, Type::BOOL | Type::UNIT) => {
                self.convert(span, callee.span, to, args)
            }
            Resolved::Item(ItemId::Struct(id)) => {
                self.deprecated_use(callee.span, super::attribute::DeprecatedDecl::Struct(id));
                self.construct_class(span, FieldOwner::Struct(id), site, args, None)
            }
            Resolved::Local { mut local, ty, .. } => {
                if let Some(ty) = ty {
                    let resolved = self.resolved(ty);
                    if let TypeKind::Function(params, ret, modes) = resolved.kind() {
                        if let Some(b) = self.lookup(callee.name) {
                            b.read = true;
                        } else if self.in_closure()
                            && let Some((cap_local, _, _, _)) =
                                self.resolve_capture(callee.name, callee.span, true)
                        {
                            local = cap_local;
                        }
                        let callee_expr =
                            tir::Expr::new(tir::ExprKind::Local(local), resolved, callee.span);
                        let name = callee.name.to_string();
                        return self.call_value(
                            span,
                            callee_expr,
                            &name,
                            (params, ret, modes),
                            site,
                            args,
                        );
                    }
                    if self.table.is_open_var(resolved)
                        && self.table.default_open(resolved).holds_infer()
                    {
                        let reported = self.report_open_use(callee.span, resolved);
                        self.labels(args);
                        self.stray(args);
                        return Err(Poisoned::untyped(reported));
                    }
                }
                self.unknown_call(site, args, answer)
            }
            Resolved::Item(ItemId::Function(func)) => {
                self.deprecated_use(callee.span, super::attribute::DeprecatedDecl::Func(func));
                self.invoke(span, func, None, site, args, MutParts::default())
            }
            Resolved::Item(ItemId::Interface(id)) => {
                self.deprecated_use(callee.span, super::attribute::DeprecatedDecl::Interface(id));
                let kind = self.wrong_kind(callee.name, callee.span, at, answer);
                let reported =
                    self.error(kind.expect("an interface callee should be the wrong kind"));
                self.stray(args);
                Err(Poisoned::untyped(reported))
            }
            // Here `Some` is the prelude's. A user item named `Some` is reported, and the arms
            // above call it.
            Resolved::PreludeVariant if callee.name == Symbol::SOME => {
                self.some(span, site, None, args, None)
            }
            // `Ok` and `Err` are the prelude's, and no user item can take their names.
            Resolved::PreludeVariant => {
                let (id, _) = self
                    .result_variant(callee.name)
                    .expect("a prelude variant other than `Some` should be `Ok` or `Err`");
                self.enum_path(
                    span,
                    id,
                    callee,
                    Some((args, callee.span)),
                    (site, false),
                    None,
                )
            }
            _ => match self.bare_variant(callee.name, callee.span) {
                Some((d, variant)) => {
                    let reported = self.diagnostics.error(d);
                    self.recover_bare_variant(
                        span,
                        variant,
                        callee,
                        Some((args, callee.span)),
                        site,
                        reported,
                    )
                }
                None => self.unknown_call(site, args, answer),
            },
        }
    }

    /// `A(args)`, where the alias `A` names the type `through` says: a class builds an object, as
    /// the class does with the alias's fixed arguments, and a number, `char` or `string` converts.
    /// Any other type has no constructor, which is reported.
    fn call_through(
        &mut self,
        span: Span,
        site: Site<'_>,
        args: &[ast::Arg],
        through: &Through,
    ) -> Checked {
        if let Some((owner, _)) = FieldOwner::of(through.ty) {
            return self.construct_class(span, owner, site, args, Some(through));
        }
        match through.ty.kind() {
            TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Char | TypeKind::String => {
                let converted = self.convert(span, site.name.span, through.ty, args);
                // The parameters of the alias bind to nothing: reported once the call checks.
                if converted.is_ok() && !through.params.is_empty() {
                    let reported = self.report_unbound_alias(site, through, None);
                    return Err(Poisoned::untyped(reported));
                }
                converted
            }
            _ => {
                let reported = self.error(DiagnosticKind::TypeAsValue {
                    name: site.name.name.to_string(),
                    at: site.name.span,
                    alias: Some(self.type_name(through.ty)),
                });
                self.stray(args);
                Err(Poisoned::untyped(reported))
            }
        }
    }

    /// A call of `callee`, which names nothing callable. `len(xs)`, `sum(xs)` and
    /// `contains(xs, v)`, where `xs` is an array with that method, point to the method, and so
    /// do `sqrt(x)` and `max(a, b)`, where the first argument is a number with it, and
    /// `name(p)`, where `p` is an object of a class or an enum that has the method `name`, or an
    /// optional of one. In a method, `name(args)` where its class or enum has the method `name`
    /// points to `self.name(args)`. `site` writes `callee` with its type arguments.
    fn unknown_call(&mut self, site: Site<'_>, args: &[ast::Arg], answer: Resolved) -> Checked {
        let callee = site.name;
        let name = callee.name.as_str();
        let unlabeled = args.iter().all(|arg| arg.label.is_none());
        let mut first_checked = None;
        // The method of the class or the enum that holds the call, not the first argument's.
        let own = (self.body.types.self_type.known()).and_then(|ty| self.idiom_of(callee.name, ty));
        let rest = match args.split_first() {
            Some((first, rest)) if unlabeled => {
                // The first argument is checked as a receiver. Stamp it for the method of `self`:
                // when that method wins, the argument is at its `mut` parameter, if it has one.
                if let Some(Idiom::Method(func, _)) = own {
                    Checker::stamp_mut_params(
                        &args[..1],
                        &self.signatures[func.0].modes,
                        &mut self.body.memos.mut_values,
                    );
                }
                let receiver = self.expr(&first.value, Expectation::Poisoned);
                // When it fits the method of `self`, the call is most likely `self.name(args)`,
                // as in a language that calls a bare method name on `this`.
                let want = self.self_parameter(callee.name, args.len());
                let fits_self =
                    want.is_some_and(|want| receiver.as_ref().is_ok_and(|r| fits(want, r.ty)));
                // A poisoned receiver is not known to have the method.
                let idiom = receiver
                    .as_ref()
                    .ok()
                    .filter(|_| !fits_self)
                    .and_then(|receiver| {
                        let ty = self.table.default_open(receiver.ty);
                        let (ty, optional) = match ty.kind() {
                            TypeKind::Optional(payload) => (payload, true),
                            _ => (ty, false),
                        };
                        Some((self.idiom_of(callee.name, ty)?, ty, optional))
                    });
                if let Some((idiom, ty, optional)) = idiom {
                    let (argument, takes, bound) =
                        self.receiver_call(callee.span, &idiom, name, ty, first, rest);
                    let takes_receiver = match idiom {
                        Idiom::Method(func, _) => {
                            self.fixed_receiver_takes(func, Some(&first.value))
                        }
                        Idiom::Built => true,
                    };
                    let receiver = if optional {
                        MethodReceiver::Optional {
                            argument,
                            value: path(&first.value),
                            takes,
                        }
                    } else {
                        MethodReceiver::Argument {
                            argument,
                            safe: takes && takes_receiver,
                        }
                    };
                    let reported = self.error(DiagnosticKind::MethodAsFunction {
                        name: callee.name.to_string(),
                        at: callee.span,
                        receiver,
                        bound,
                    });
                    return Err(Poisoned::untyped(reported));
                }
                first_checked = Some(receiver);
                rest
            }
            _ => args,
        };
        if let Some(Idiom::Method(func, owner)) = own {
            let takes = self.method_arguments(func, owner, args, first_checked);
            // The first argument was checked without its parameter's type, so `takes` can be
            // false for a correct call. The bound help says to fix the arguments only when the
            // count, a label or a type argument makes the call wrong. `can_take` is true when none
            // of them does, so the call can be right.
            let can_take = args.len() == self.signatures[func.0].params.len()
                && unlabeled
                && site.written.is_empty();
            let bound = self.method_block_bound(func, owner, name, can_take);
            let takes_receiver = self.fixed_receiver_takes(func, None);
            let reported = self.error(DiagnosticKind::MethodAsFunction {
                name: callee.name.to_string(),
                at: callee.span,
                receiver: MethodReceiver::SelfValue {
                    // `self.name<T>(args)` keeps the type arguments, which a method call
                    // does not take (E0137).
                    safe: takes && can_take && takes_receiver,
                },
                bound,
            });
            return Err(Poisoned::untyped(reported));
        }
        self.reject_array_lacking(callee, first_checked.as_ref(), rest)?;
        let at = names::Site::new(Position::Callee, false);
        let all_labeled = args.iter().all(|a| a.label.is_some());
        let kind = self
            .wrong_kind(callee.name, callee.span, at, answer)
            .unwrap_or_else(|| {
                let skip_suggestion = matches!(callee.name.as_str(), "assert_eq" | "assert_ne");
                DiagnosticKind::FunctionNotFound {
                    name: callee.name.to_string(),
                    at: callee.span,
                    suggestion: (!skip_suggestion)
                        .then(|| self.function_suggestion(callee, all_labeled))
                        .flatten(),
                }
            });
        let reported = self.error(kind);
        // No `labels`: the name may have meant a class, whose constructor takes them.
        self.stray(rest);
        Err(Poisoned::untyped(reported))
    }

    /// The function, struct or conversion with a name like `callee`, or another language's name
    /// for one, as a fix. Struct constructors are included only when every argument is labeled (or
    /// there are none), and language-internal structs such as `Range` are excluded. After an
    /// unlabeled `break`, an open loop label is not a candidate.
    fn function_suggestion(&self, callee: &ast::Ident, all_labeled: bool) -> Option<Suggestion> {
        let name = callee.name.as_str();
        let at_start = self.starts_break_value(callee.span);
        let functions = (self.names.function_names())
            .filter(|&sym| {
                !matches!(
                    self.names.function(sym),
                    Some(Declared::Known(id)) if self.signatures[id.0].facts.test.is_some()
                )
            })
            .map(Symbol::as_str)
            .chain(PRELUDE.iter().copied())
            .chain(
                crate::number::NumberType::ACTIVE
                    .iter()
                    .map(|n| n.name())
                    .chain(["char", "string"]),
            )
            .filter(|function| !(at_start && self.is_open_label(function)))
            .map(|function| (function, Definition::Function));
        match alias(name).filter(|p| !(at_start && self.is_open_label(p))) {
            Some(prelude) => Some(Suggestion {
                kind: Definition::Function,
                name: prelude.to_string(),
            }),
            None if all_labeled => suggestion(
                name,
                functions.chain(
                    self.names
                        .struct_names()
                        .filter(|&sym| !self.names.is_lang_name(sym))
                        .map(|s| (s.as_str(), Definition::Struct)),
                ),
            ),
            None => suggestion(name, functions),
        }
    }

    /// Reports the call `callee(first, rest...)` when `first` is an array, or an optional one, that
    /// no block of the prelude gives the method `callee`, as `sum(xs)` on a `[u8]`: no idiom found
    /// the method, but it is the one that the array lacks, as for `xs.sum()`. `Err` when it did.
    fn reject_array_lacking(
        &mut self,
        callee: &ast::Ident,
        first: Option<&Checked>,
        rest: &[ast::Arg],
    ) -> Result<(), Poisoned> {
        let Some(Ok(first)) = first else {
            return Ok(());
        };
        let ty = match first.ty.kind() {
            TypeKind::Optional(payload) => payload,
            _ => first.ty,
        };
        let name = callee.name.as_str();
        let TypeKind::Array(elem) = ty.kind() else {
            return Ok(());
        };
        if !self.is_numeric_iterable_method(callee.name)
            || self.prelude_method_names(ty).contains(&name)
        {
            return Ok(());
        }
        let reported = self.error(DiagnosticKind::SumNeedsNumbers {
            method: name.to_string(),
            ty: self.type_name(elem),
            at: callee.span,
            function: true,
        });
        self.stray(rest);
        Err(Poisoned::untyped(reported))
    }

    /// The type of the first parameter of the method `name` of `self`. `None` unless the method
    /// takes `count` arguments and has no type parameters of its own.
    fn self_parameter(&mut self, name: Symbol, count: usize) -> Option<Type> {
        let Some(Idiom::Method(func, owner)) = self
            .body
            .types
            .self_type
            .known()
            .and_then(|ty| self.idiom_of(name, ty))
        else {
            return None;
        };
        let sig = &self.signatures[func.0];
        let owner = owner.get();
        if sig.type_params.len() > owner.len() || sig.params.len() != count {
            return None;
        }
        sig.params
            .first()
            .copied()
            .flatten()
            .and_then(|ty| self.subst(ty, owner))
    }

    /// How the method `name` belongs to a receiver of type `ty`: a built-in array or `f64`
    /// method, or a method that the program or the prelude writes. Such a method is of a class,
    /// a struct, an enum, an array or an `i64`. `None` when the type has no such method.
    fn idiom_of(&mut self, name: Symbol, ty: Type) -> Option<Idiom> {
        match ty.kind() {
            TypeKind::Array(_) if name.as_str() == "len" => {
                return Some(Idiom::Built);
            }
            _ if number::has_method(ty, name.as_str()).is_some() => return Some(Idiom::Built),
            TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Array(_) | TypeKind::Int(_) => {}
            _ => return None,
        }
        match self.own_method(ty, name) {
            Some(Declared::Known(func)) => Some(Idiom::Method(func, self.owner_args(func, ty))),
            _ => match self.lookup_interface_extension(ty, name) {
                super::extend::ExtensionLookup::One(hit) => {
                    Some(Idiom::Method(hit.func, hit.stands))
                }
                _ => None,
            },
        }
    }

    /// Whether the receiver `first` of the call `callee(first, ...)` starts with an open loop
    /// label, and the call starts the value of an unlabeled `break`. `callee` is the span where
    /// the call starts. The fix then writes the label there, unless it wraps the receiver in
    /// parentheses.
    fn label_starts_receiver(&self, callee: Span, first: &ast::Arg) -> bool {
        let text = self.source.rest(first.value.span.start());
        let end = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(text.len());
        self.starts_break_value(callee) && self.is_open_label(&text[..end])
    }

    /// The rewrite of the call `callee(first, rest...)` to the call of the method `name` on
    /// `first`, a value of type `ty`. `callee` is the span where the call starts. It gives the
    /// receiver argument, whether the method takes `rest`, and the bound of its block that `ty`
    /// does not meet, if any. The rewrite deletes the text before the receiver and between it and
    /// the next argument, except each comment in it. Checks `rest` once, and not `first`.
    fn receiver_call(
        &mut self,
        callee: Span,
        idiom: &Idiom,
        name: &str,
        ty: Type,
        first: &ast::Arg,
        rest: &[ast::Arg],
    ) -> (ReceiverArgument, bool, Option<BlockBound>) {
        let receiver = first.value.span;
        let head = Span::new(callee.start(), receiver.start());
        // The gap ends where the next argument starts, at its `mut` when it has one, so that
        // the fix keeps that `mut`.
        let gap = Span::new(
            receiver.end(),
            rest.first().map_or_else(
                || receiver.end(),
                |arg| arg.mut_keyword.unwrap_or(arg.value.span).start(),
            ),
        );
        let (takes, bound) = self.idiom_call(idiom, name, ty, rest);
        // A comment before the receiver keeps its line break, which must stay in brackets.
        let argument = ReceiverArgument {
            wrap: !postfix(&first.value)
                || self.label_starts_receiver(callee, first)
                || self.comment_in(&[head.range()]),
            head: self.source.removal_parts(head),
            gap: self.source.removal_parts(gap),
        };
        (argument, takes, bound)
    }

    /// `Type.member`, or `Type.member(args)`, where `member` is the method `func` of the struct or
    /// enum `holder`, which `site` writes as `type_name`: E0120. When the first argument is a
    /// value of the type, the fix calls the method on it, as `unknown_call` does. A label, a
    /// `mut` on the first argument, or a type argument of the method (`typed`) leaves no fix. The
    /// fix is safe when the fixed program checks: the method takes the other arguments, and its
    /// result meets the type that `site` expects, and its receiver can change when it takes
    /// `mut self` (`fixed_receiver_takes`). Checks each argument once.
    pub(super) fn method_through_type(
        &mut self,
        func: tir::FuncId,
        holder: Holder,
        member: &ast::Ident,
        (site, type_name, typed): (Site<'_>, &str, bool),
        args: &[ast::Arg],
    ) -> Reported {
        // An argument at a `mut` parameter gets the help of a place. `muts` holds no `self`, so
        // the receiver is not one of them.
        Checker::stamp_mut_params(
            args.get(1..).unwrap_or_default(),
            &self.signatures[func.0].modes,
            &mut self.body.memos.mut_values,
        );
        let unlabeled = args.iter().all(|arg| arg.label.is_none());
        let receiver = match args.split_first() {
            Some((first, rest)) if unlabeled && !typed && first.mut_keyword.is_none() => {
                let ty = (self.expr(&first.value, Expectation::Poisoned).ok())
                    .map(|checked| self.table.default_open(checked.ty))
                    .filter(|ty| method_holder(*ty) == Some(holder));
                if let Some(ty) = ty {
                    let owner = self.owner_args(func, ty);
                    let idiom = Idiom::Method(func, owner);
                    // A method of the declaration has no block, so no bound that `ty` fails.
                    let (argument, takes, _) = self.receiver_call(
                        site.name.span,
                        &idiom,
                        member.name.as_str(),
                        ty,
                        first,
                        rest,
                    );
                    // The fixed call is the method call, so its result must meet the context.
                    // A result that is not known does not.
                    let result =
                        (self.signatures[func.0].ret).and_then(|ret| self.subst(ret, owner.get()));
                    let expected = site.expected.ty();
                    let meets = expected.is_none()
                        || (result.is_some() && self.result_meets((expected, result)));
                    let takes_receiver = self.fixed_receiver_takes(func, Some(&first.value));
                    Some(TypeReceiver {
                        argument,
                        takes,
                        safe: takes && meets && takes_receiver,
                    })
                } else {
                    self.stray(rest);
                    None
                }
            }
            _ => {
                self.stray(args);
                None
            }
        };
        self.error(DiagnosticKind::MemberKind {
            name: member.name.to_string(),
            type_name: type_name.to_string(),
            method: true,
            at: member.span,
            receiver,
        })
    }

    /// Checks the arguments `rest` after the receiver, of type `ty`, of the idiom call of the
    /// method `name`: whether the method takes them, and the bound of its block that the
    /// receiver does not meet, if any.
    fn idiom_call(
        &mut self,
        idiom: &Idiom,
        name: &str,
        ty: Type,
        rest: &[ast::Arg],
    ) -> (bool, Option<BlockBound>) {
        match idiom {
            Idiom::Built => (self.idiom_arguments(name, ty, rest), None),
            Idiom::Method(func, owner) => {
                let takes = self.method_arguments(*func, *owner, rest, None);
                (takes, self.method_block_bound(*func, *owner, name, takes))
            }
        }
    }

    /// Checks the arguments after the receiver of an idiom call of the method `name`, each once.
    /// `receiver` is the receiver's type. For a number, whether the method takes them (see
    /// `number_arguments`). For an array: `len` takes none.
    fn idiom_arguments(&mut self, name: &str, receiver: Type, rest: &[ast::Arg]) -> bool {
        if let Some((params, param_ty)) = number::has_method(receiver, name) {
            return self.number_arguments(receiver, params, param_ty, rest);
        }
        self.stray(rest);
        rest.is_empty()
    }

    /// Checks `args`, the arguments of a call of the method `func`, each once. `first` is the
    /// first one when it is checked already. `owner` is the type arguments of the method's class
    /// or enum. The method call takes them when there are as many as the method has parameters.
    /// Each must fit its parameter type, with `owner` in it, as a call `receiver.method(args)`
    /// checks. An argument has `mut` exactly when its parameter has. Then it is a place that can
    /// change, with no `?.` along it and the parameter's type, as `mut_arg` takes it. A method with
    /// type parameters of its own takes none of them as written, as they are not known.
    fn method_arguments(
        &mut self,
        func: tir::FuncId,
        owner: TypeArgs,
        args: &[ast::Arg],
        first: Option<Checked>,
    ) -> bool {
        let owner = owner.get();
        // An argument at a `mut` parameter gets the help of a place.
        Checker::stamp_mut_params(
            args,
            &self.signatures[func.0].modes,
            &mut self.body.memos.mut_values,
        );
        let sig = &self.signatures[func.0];
        if sig.type_params.len() > owner.len() {
            // The first argument is reported already.
            self.stray(&args[usize::from(first.is_some())..]);
            return false;
        }
        // The method call needs the `mut` that the parameter has, so an argument without it
        // cannot be taken as written (E0166).
        let mut takes = args.len() == sig.params.len()
            && (args.iter().zip(&sig.modes))
                .all(|(arg, mode)| mode.is_mut() == arg.mut_keyword.is_some());
        // The checks below borrow `self` again. Only the parameters that have an argument are
        // made, so that a call with few arguments costs little.
        let params: Vec<_> = sig
            .params
            .iter()
            .take(args.len())
            .map(|ty| ty.and_then(|ty| self.subst(ty, owner)))
            .collect();
        let mut first = first;
        for (i, (arg, &want)) in (args.iter())
            .zip(params.iter().chain(std::iter::repeat(&None)))
            .enumerate()
        {
            let origin = Origin::Parameter {
                function: Origin::id(func.0),
                index: Origin::id(i),
            };
            if let Some(checked) = first.take() {
                takes &= want.is_some_and(|want| {
                    checked.is_ok_and(|checked| fits(want, self.table.default_open(checked.ty)))
                });
            } else if arg.mut_keyword.is_some()
                && self.signatures[func.0]
                    .modes
                    .get(i)
                    .is_some_and(|m| m.is_mut())
            {
                // The call takes a `mut` argument as `mut_arg` does: a place that can change, with
                // no `?.` along it, and exactly the type of the parameter.
                takes &= match self.mut_place(&arg.value) {
                    Ok(place) => {
                        place.path.is_some()
                            && place.chain.is_none()
                            && place.ty.zip(want).is_some_and(|(have, want)| {
                                have == want || {
                                    let snapshot = self.table.snapshot();
                                    let ok = self.table.unify(have, want).is_some();
                                    self.table.rollback(snapshot);
                                    ok
                                }
                            })
                    }
                    Err(_) => false,
                };
            } else {
                let checked = self.expr(&arg.value, Expectation::or_poisoned(want, origin));
                takes &= want.is_some_and(|want| {
                    checked.is_ok_and(|checked| {
                        let got = self.table.default_open(checked.ty);
                        fits(want, got) || {
                            let snapshot = self.table.snapshot();
                            let ok = self.conversion(checked.ty, want).is_some();
                            self.table.rollback(snapshot);
                            ok
                        }
                    })
                });
            }
        }
        takes
    }

    /// The parameter count of the built-in method `name` of `ty`, if `ty` has one: a method of
    /// the prelude's `extend` of an array type or `i64`, or one the compiler writes.
    pub(super) fn built_in_arity(&self, ty: Type, name: &str) -> Option<usize> {
        if matches!(ty.kind(), TypeKind::Array(_) | TypeKind::Int(_))
            && let Some(Declared::Known(func)) = self.own_method(ty, Symbol::intern(name))
        {
            return Some(self.signatures[func.0].params.len());
        }
        match ty.kind() {
            TypeKind::Array(_) => (array::METHODS.iter())
                .find(|(method, _)| *method == name)
                .map(|&(_, params)| params),
            TypeKind::String => (string::METHODS.iter())
                .find(|(method, _)| *method == name)
                .map(|&(_, params)| params),
            TypeKind::Int(_) | TypeKind::Float(_) => {
                number::has_method(ty, name).map(|(params, _)| params)
            }
            _ => None,
        }
    }

    /// Whether `member` of `base`, a path, is a value, whose `<` and `>` were comparisons when
    /// type arguments follow it: a variant without a payload of an enum `base` names without
    /// type arguments, or a constant of `f64`, or another language's name for one.
    fn type_member_value(&mut self, base: &ast::Expr, member: &ast::Ident) -> bool {
        let ExprKind::Name(name) = base.kind else {
            return false;
        };
        let variant = |checker: &Self, id: tir::EnumId| {
            let info = &checker.enums[id.0];
            (info.index.get(&member.name))
                .is_some_and(|&variant| info.variants[variant].fields.is_empty())
        };
        if let Some(Declared::Known(id)) = self.names.enum_id(name) {
            return variant(self, id);
        }
        // An alias is the type that it names, unless a local takes the name.
        if let Via::To(through) = self.through(name)
            && let TypeKind::Enum(id, _) = through.ty.kind()
            && self.alias_visible(name)
        {
            return variant(self, id);
        }
        self.built_in_of(name).is_some_and(|ty| {
            (ty.is_float() && number::constant_named(member.name.as_str()).is_some())
                || (ty.is_int() && matches!(member.name.as_str(), "min" | "max"))
        })
    }

    /// `receiver.method<types>(args)` as written, the type arguments in `angles`, `(args)` at
    /// `parens`, which `safe` makes `receiver?.method(args)`. A type or `math` before the `.`
    /// may make it an idiom. Type arguments on a member the receiver has not are not reported:
    /// the unknown member is. `site` writes the method's name with its type arguments.
    #[expect(
        clippy::too_many_lines,
        reason = "the type path, the parked receiver and the type arguments are steps of one call"
    )]
    pub(super) fn method_expr(
        &mut self,
        span: Span,
        safe: bool,
        receiver: &ast::Expr,
        site: Site<'_>,
        args: &[ast::Arg],
        parens: Span,
    ) -> Checked {
        let (method, types, angles) = (site.name, site.written, site.angles);
        let start = self.diagnostics.len();
        let path = !types.is_empty() && self.path_method(receiver, method);
        // `Option` is generic, as an enum with the variants `Some` and `None` would be.
        let option_variant = matches!(method.name, Symbol::SOME | Symbol::NONE)
            && (option_written(receiver) == Some(false)
                || matches!(receiver.kind, ExprKind::Name(name) if self.names_option(name)));
        if path && (option_variant || self.generic_variant(receiver, method).is_some()) {
            // Its arguments alone could not bind what the list was meant to.
            let reported = self.variant_args(receiver, method, types, angles);
            self.stray(args);
            return Err(Poisoned::untyped(reported));
        }
        if path && self.type_member_value(receiver, method) {
            self.stray(args);
            return Err(self.misread(receiver.span.to(method.span), angles, Some(types)));
        }
        // Whether the list is reported only once the member is found: a path's, or a built-in's.
        let mut deferred = path;
        let checked = if !safe
            && let Some(checked) = self.type_path(
                span,
                receiver,
                method,
                Some((args, parens)),
                (site.expected, !types.is_empty()),
            ) {
            checked
        } else {
            // The receiver of a `push`, or of a call that may take `mut self`, is a place,
            // checked once and held for the call.
            let parked = self.parks_receiver(receiver, method.name, safe);
            let on_place = parked
                && (method.name.as_str() == "push" || (!safe && method.name.as_str() == "pop"));
            let scrutinee = if on_place {
                let place_method = (method.name.as_str() == "pop").then_some(method.name);
                self.push_receiver(receiver, safe, place_method)
            } else if parked {
                self.receiver_place(receiver, method.name, safe)
            } else if !safe && self.chain_mut_self_call(receiver, method.name) {
                self.with_expr_flags(
                    |f| f.write_chain = Some((span, Change::Receiver(method.name, true))),
                    |c| c.value_kept(receiver, Use::Receiver),
                )
            } else {
                self.value_kept(receiver, Use::Receiver)
            };
            let mut call = |c: &mut Self,
                            checked: Checked,
                            raw_scrutinee: Option<&tir::Expr>,
                            safe_method: &mut SafeMethod|
             -> Checked {
                if !path && let Some((first, _)) = types.split_first() {
                    if let Some(value) = c.method_args(&checked, receiver, method, types, angles) {
                        // A field read as a comparison reads the receiver.
                        let parked = c.take_parked(receiver);
                        c.read_parked(parked, &checked, receiver);
                        c.stray_call(type_of(&checked), method.name, args);
                        return Err(value);
                    }
                    // A built-in's generated `to_string`, `eq` and `less` report their own list,
                    // and a `lang.sisu` default method reports its own `E0137` in `invoke_default`.
                    deferred = !matches!(method.name.as_str(), "to_string" | "eq" | "less")
                        && type_of(&checked).map(array::innermost).is_some_and(|ty| {
                            matches!(
                                ty.kind(),
                                TypeKind::Array(_)
                                    | TypeKind::String
                                    | TypeKind::Int(_)
                                    | TypeKind::Float(_)
                            ) && c.default_method_on(ty, method.name).is_none()
                        });
                    // A built-in's method takes no type arguments, so two that could be values
                    // were comparisons, of the method's result: the help calls one that takes
                    // no arguments. An unknown one is reported as unknown.
                    let arity =
                        type_of(&checked).and_then(|ty| c.built_in_arity(ty, method.name.as_str()));
                    if let Some(arity) = arity
                        && types.len() > 1
                        && c.could_be_value(first)
                    {
                        deferred = false;
                        // The comparison reads the receiver.
                        let parked = c.take_parked(receiver);
                        c.read_parked(parked, &checked, receiver);
                        c.stray_call(type_of(&checked), method.name, args);
                        let at = receiver.span.to(method.span);
                        let text = c.source;
                        let compare = (arity == 0).then(|| {
                            let rest = text.slice(at.end()..first.span.end());
                            format!("{}(){rest}", text.text(at))
                        });
                        return Err(c.misread_as(at, compare));
                    }
                }
                let dot = if safe { Dot::Safe } else { Dot::Plain };
                c.method_call(
                    span,
                    dot,
                    checked,
                    receiver,
                    site,
                    args,
                    raw_scrutinee,
                    safe_method,
                )
            };
            match scrutinee {
                // `?.push` onto an array in a place writes the place: no payload is bound.
                scrutinee if on_place && safe => match self.safe_push_receiver(receiver, scrutinee)
                {
                    Ok(array) => {
                        let mut safe_method = SafeMethod::Pending;
                        call(self, Ok(array), None, &mut safe_method)
                    }
                    Err(value) => self.member_of(span, safe, value, receiver, method, call),
                },
                // A `.push` on a place that may be `None` reports its write rule first. The call
                // then finds the array behind the optional, as `?.push` does.
                scrutinee if on_place && self.pushed_may_be_none(&scrutinee) => {
                    let value = self.pushed_value(receiver, scrutinee);
                    let mut safe_method = SafeMethod::Pending;
                    call(self, value, None, &mut safe_method)
                }
                scrutinee => self.member_of(span, safe, scrutinee, receiver, method, call),
            }
        };
        // The member was found unknown, or the receiver of a path that is no idiom was: a name
        // or a type, which has no members.
        let unknown = self.body.memos.rejected_calls.contains(&method.span)
            || self.diagnostics[start..].iter().any(|d| match d.code() {
                Code::NoMember | Code::UnknownVariant => d.span() == method.span,
                Code::BindingNotFound | Code::TypeAsValue => d.span() == receiver.span,
                _ => false,
            });
        if deferred && !unknown {
            self.not_generic(method.name, angles);
        }
        debug_assert!(
            self.body.hints.pushed.as_ref().map(|(at, _)| *at) != Some(receiver.span),
            "the call should take the place that it parked"
        );
        checked
    }

    /// `receiver.method(args)`, `receiver` checked from `receiver_expr`. `dot` says whether it
    /// is `receiver?.method(args)`, or the check of a `.` call on an optional's payload.
    #[expect(
        clippy::too_many_arguments,
        reason = "threads the raw optional scrutinee and handled flag without adding fields to Body"
    )]
    pub(super) fn method_call(
        &mut self,
        span: Span,
        dot: Dot,
        receiver: Checked,
        receiver_expr: &ast::Expr,
        site: Site<'_>,
        args: &[ast::Arg],
        raw_scrutinee: Option<&tir::Expr>,
        safe_method: &mut SafeMethod,
    ) -> Checked {
        self.method_on(
            span,
            dot,
            receiver,
            receiver_expr,
            site,
            args,
            raw_scrutinee,
            safe_method,
        )
    }

    /// Finalizes a defaulted open receiver: unifies it when the call succeeded, or poisons it.
    fn finish_defaulted(&mut self, defaulted: Option<(Type, Type)>, ok: bool, span: Span) {
        if let Some((orig, closed)) = defaulted {
            if ok {
                let _ = self.unify_use(orig, closed, span);
            } else {
                self.table.poison(orig);
            }
        }
    }

    /// `method_call`, whatever the receiver is.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "receiver lookup tries kind-only methods first, threading optional scrutinee state"
    )]
    fn method_on(
        &mut self,
        span: Span,
        dot: Dot,
        mut receiver: Checked,
        receiver_expr: &ast::Expr,
        site: Site<'_>,
        args: &[ast::Arg],
        raw_scrutinee: Option<&tir::Expr>,
        safe_method: &mut SafeMethod,
    ) -> Checked {
        let method = site.name;
        let safe = dot == Dot::Safe;
        // The arguments are not part of the chain that an index ends; `expr` restores the flag.
        let indexed = std::mem::take(&mut self.body.hints.flags.indexed);
        // The place that `method_expr` kept for the receiver: each way out reads or writes it.
        let mut parked = self.take_parked(receiver_expr);
        // A range argument is E0023 once the call is found, as it is anywhere else. A string's
        // `get` takes its range (`string_method`), and so does the `get` of a `string?`, which is
        // E0062 first. An array's `get` takes an `i64`, so a range is E0032, found before
        // the lookup. The `get` of an optional array is E0062 first, then E0032, as through `?.`.
        let gets_range = method.name.as_str() == "get"
            && args
                .iter()
                .any(|a| matches!(a.value.kind, ExprKind::Range(_)));
        if gets_range
            && let Some(array) =
                type_of(&receiver).filter(|ty| matches!(ty.kind(), TypeKind::Array(_)))
        {
            // `base[a..b]` is the help for a `.` call only: through `?.`, or on an optional's
            // payload, it would be E0062.
            let base = (dot == Dot::Plain).then_some(receiver_expr);
            self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
            self.refuse_method(receiver_expr, (type_of(&receiver), method), args, Some(1));
            return self.array_get_range((span, array), base, args);
        }
        let mut defaulted: Option<(Type, Type)> = None;
        loop {
            let receiver_ty = type_of(&receiver).map(|ty| self.resolved(ty));
            let open = receiver_ty.is_some_and(Type::holds_infer);
            if !open {
                let op = self.generated_operator(
                    span,
                    (receiver, receiver_expr),
                    &mut parked,
                    site,
                    args,
                    safe_method,
                );
                receiver = match op {
                    Ok(checked) => {
                        self.finish_defaulted(defaulted, true, span);
                        return checked;
                    }
                    Err(receiver) => receiver,
                };
            }
            // A `push` onto an array writes its place, so it is not a method of the prelude's. A
            // type that is known and is no array has a `push` method of its own. That method reads
            // its receiver and writes nothing, unless it takes `mut self`.
            let own_push = receiver_ty.is_some_and(|ty| !matches!(ty.kind(), TypeKind::Array(_)));
            let result_unwrapped = self
                .body
                .hints
                .flags
                .result_try_q
                .is_some_and(|(recv, _)| recv == receiver_expr.span);
            if method.name.as_str() == "push" && !own_push {
                self.refuse_method(receiver_expr, (receiver_ty, method), args, Some(1));
                return self.push(
                    span,
                    safe && !result_unwrapped,
                    (receiver, parked),
                    receiver_expr,
                    args,
                );
            }
            if (!safe || result_unwrapped) && method.name.as_str() == "pop" && !own_push {
                self.refuse_method(receiver_expr, (receiver_ty, method), args, Some(0));
                return self.pop(span, (receiver, parked), receiver_expr, args);
            }
            if safe && !result_unwrapped && method.name.as_str() == "pop" && !own_push {
                self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                self.stray(args);
                let ret = receiver_ty.and_then(|ty| {
                    if let TypeKind::Array(elem) = ty.kind() {
                        Some(super::optional_of(elem))
                    } else {
                        None
                    }
                });
                let reported = match receiver {
                    Ok(_) => self.error(DiagnosticKind::MayBeNone {
                        value: path(receiver_expr),
                        at: receiver_expr.span,
                        access: None,
                        write: false,
                        peel: None,
                        result_q: None,
                        unwrap: crate::diagnostic::UnwrapHelp::It,
                    }),
                    Err(failed) => {
                        if receiver_ty.is_some_and(|ty| matches!(ty.kind(), TypeKind::Array(_))) {
                            self.stamp_push(receiver_expr);
                        }
                        failed.reported()
                    }
                };
                return Err(Poisoned::new(ret, reported));
            }
            #[cfg(test)]
            if !safe && method.name.as_str() == "push" && receiver.is_ok() && parked.is_some() {
                super::OWN_PUSH_READS.set(super::OWN_PUSH_READS.get() + 1);
            }
            // Only the method of a struct or an enum, or a requirement, can take `mut self`: any
            // other call reads the place.
            let bound = |ty: Type| {
                matches!(
                    ty.kind(),
                    TypeKind::Param(..) | TypeKind::Assoc(..) | TypeKind::Any(..)
                )
            };
            if !open
                && !receiver_ty.is_some_and(|ty| {
                    matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..)) || bound(ty)
                })
            {
                self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
            }
            match receiver_ty {
                // A built-in type, an array and an optional have a `Display` that the compiler
                // writes, and no method of their own named `to_string`.
                Some(ty)
                    if method.name.as_str() == "to_string"
                        && generated_display_only(ty)
                        && !self.is_move_only(ty) =>
                {
                    self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                    if open {
                        let closed = self.table.default_open(ty);
                        if closed.holds_infer() {
                            let reported = self.report_open_use(receiver_expr.span, ty);
                            self.labels(args);
                            self.stray(args);
                            return Err(Poisoned::untyped(reported));
                        }
                        let _ = self.unify_use(ty, closed, span);
                        match &mut receiver {
                            Ok(expr) => expr.ty = closed,
                            Err(failed) => failed.ty = Some(closed),
                        }
                    } else {
                        self.finish_defaulted(defaulted, true, span);
                    }
                    return self.generated_display(span, receiver, site, args, false);
                }
                // A method of the prelude's `extend` of an array type or `i64` answers before the
                // methods the compiler writes.
                Some(ty) if matches!(ty.kind(), TypeKind::Array(_)) => {
                    if let Some(func) = self.prelude_method(ty, method.name) {
                        self.finish_defaulted(defaulted, true, span);
                        self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                        return self.invoke(
                            span,
                            func,
                            Some(receiver),
                            site,
                            args,
                            MutParts::default(),
                        );
                    }
                    self.conforming_methods(ty, method.name);
                    match self.candidates[..] {
                        [(func, ..)] => {
                            self.finish_defaulted(defaulted, true, span);
                            self.read_parked_for(
                                parked.take(),
                                &receiver,
                                receiver_expr,
                                safe_method,
                            );
                            return self.invoke(
                                span,
                                func,
                                Some(receiver),
                                site,
                                args,
                                MutParts::default(),
                            );
                        }
                        [] => {
                            if let Some((at, _)) = self.failed_block {
                                self.finish_defaulted(defaulted, false, span);
                                self.read_parked(parked.take(), &receiver, receiver_expr);
                                self.labels(args);
                                self.stray(args);
                                let reported =
                                    self.report_block_bound(at, ty, span, method.name.as_str());
                                return Err(Poisoned::untyped(reported));
                            }
                        }
                        _ => {}
                    }
                    if (!open || matches!(method.name.as_str(), "len" | "is_empty"))
                        && matches!(
                            self.lookup_interface_extension(ty, method.name),
                            super::extend::ExtensionLookup::None
                        )
                    {
                        self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                        self.refuse_builtin(receiver_expr, ty, method, args);
                        let result = self.array_method(
                            span,
                            dot,
                            (receiver, receiver_expr),
                            ty,
                            method,
                            args,
                        );
                        self.finish_defaulted(defaulted, result.is_ok(), span);
                        return result;
                    }
                }
                Some(ty) if let Some(func) = self.prelude_method(ty, method.name) => {
                    self.finish_defaulted(defaulted, true, span);
                    self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                    return self.invoke(
                        span,
                        func,
                        Some(receiver),
                        site,
                        args,
                        MutParts::default(),
                    );
                }
                Some(Type::STRING) => {
                    if let Some((func, types, interface)) =
                        self.default_method_on(Type::STRING, method.name)
                    {
                        self.finish_defaulted(defaulted, true, span);
                        return self.invoke_default(
                            span,
                            (func, types, interface),
                            receiver,
                            site,
                            args,
                        );
                    }
                    self.refuse_builtin(receiver_expr, Type::STRING, method, args);
                    return self.string_method(span, dot, (receiver, receiver_expr), method, args);
                }
                Some(ty) if ty.is_number() => {
                    self.refuse_builtin(receiver_expr, ty, method, args);
                    let result = self.number_method(span, dot, receiver, ty, method, args);
                    self.finish_defaulted(defaulted, result.is_ok(), span);
                    return result;
                }
                Some(ty) if bound(ty) => {
                    let receiver = (receiver, receiver_expr, parked);
                    return self.bound_method(
                        span,
                        dot,
                        receiver,
                        ty,
                        site,
                        args,
                        raw_scrutinee,
                        safe_method,
                    );
                }
                _ => {}
            }
            // The members of an optional are those of its payload, which `.` does not reach.
            if let Some(ty) = receiver_ty
                && let TypeKind::Optional(payload) = ty.kind()
            {
                self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
                let value = (receiver, receiver_expr);
                return self.method_of_payload(span, value, payload, site, args, indexed);
            }
            if let Some(ty) = receiver_ty
                && open
            {
                // Keep an open receiver open when its own method answers directly.
                // Also keep it open for one unambiguous conformance or interface extension.
                let has_open_method = (matches!(ty.kind(), TypeKind::Array(_))
                    && matches!(
                        self.lookup_interface_extension(ty, method.name),
                        super::extend::ExtensionLookup::One(_)
                    ))
                    || (matches!(ty.kind(), TypeKind::Struct(..) | TypeKind::Enum(..))
                        && (self.own_method(ty, method.name).is_some()
                            || self.function_field(ty, method.name).is_some()
                            || {
                                self.conforming_methods(ty, method.name);
                                let open_count = self.candidates.len();
                                if open_count == 1 && self.failed_block.is_none() {
                                    let closed = self.table.default_open(ty);
                                    if closed != ty && !closed.holds_infer() {
                                        self.conforming_methods(closed, method.name);
                                        self.candidates.len() == 1 && self.failed_block.is_none()
                                    } else {
                                        true
                                    }
                                } else {
                                    false
                                }
                            }
                            || matches!(
                                self.lookup_interface_extension(ty, method.name),
                                super::extend::ExtensionLookup::One(_)
                            )));
                if !has_open_method {
                    let closed = self.table.default_open(ty);
                    if closed.holds_infer() {
                        self.read_parked(parked.take(), &receiver, receiver_expr);
                        let reported = self.report_open_use(receiver_expr.span, ty);
                        self.labels(args);
                        self.stray(args);
                        return Err(Poisoned::untyped(reported));
                    }
                    defaulted = Some((ty, closed));
                    match &mut receiver {
                        Ok(expr) => expr.ty = closed,
                        Err(failed) => failed.ty = Some(closed),
                    }
                    continue;
                }
            }
            let ty = type_of(&receiver);
            let found =
                self.find_method(&receiver, receiver_expr, dot, site, (span, args.is_empty()));
            if let Some((orig, closed)) = defaulted {
                if found.is_ok() {
                    let _ = self.unify_use(orig, closed, span);
                } else {
                    self.table.poison(orig);
                }
            }
            let found_func = match found {
                Ok(Found::Func(func)) => Some((func, None)),
                Ok(Found::Extension(hit)) => Some((hit.func, Some(hit.stands))),
                _ => None,
            };
            if let Some((func, owner_override)) = found_func
                && self.signatures[func.0].self_mode.is_mut()
            {
                let receiver = (receiver, receiver_expr, parked);
                return self.mut_self_call_with_owner(
                    span,
                    dot,
                    func,
                    receiver,
                    site,
                    args,
                    raw_scrutinee,
                    safe_method,
                    owner_override,
                );
            }
            self.read_parked_for(parked, &receiver, receiver_expr, safe_method);
            return match found {
                Ok(Found::Func(func)) => {
                    self.invoke(span, func, Some(receiver), site, args, MutParts::default())
                }
                Ok(Found::Extension(hit)) => self.invoke_with_owner(
                    span,
                    hit.func,
                    Some(receiver),
                    site,
                    args,
                    MutParts::default(),
                    Some(hit.stands),
                ),
                Ok(Found::FuncField {
                    owner,
                    index,
                    field_ty,
                    params,
                    ret,
                    modes,
                }) => {
                    self.record(owner.used(index), span);
                    let base_ty = ty.expect("a function field lookup should have a receiver type");
                    let callee_name = format!("{}.{}", self.type_name(base_ty), method.name);
                    match receiver {
                        Ok(base) => {
                            let callee_expr = tir::Expr::new(
                                tir::ExprKind::StructField {
                                    base: Box::new(base),
                                    index,
                                },
                                field_ty,
                                receiver_expr.span.to(method.span),
                            );
                            self.call_value(
                                span,
                                callee_expr,
                                &callee_name,
                                (params, ret, modes),
                                site,
                                args,
                            )
                        }
                        Err(failed) => {
                            self.labels(args);
                            self.stray(args);
                            Err(Poisoned::new(Some(ret), failed.reported()))
                        }
                    }
                }
                Ok(Found::GeneratedDisplay { listed }) => {
                    self.generated_display(span, receiver, site, args, listed)
                }
                Ok(Found::DefaultMethod {
                    func,
                    types,
                    interface,
                }) => self.invoke_default(span, (func, types, interface), receiver, site, args),
                Ok(Found::GeneratedIter) => {
                    if !site.written.is_empty() {
                        self.not_generic(site.name.name, site.angles);
                    }
                    if !args.is_empty() {
                        let ty = type_of(&receiver)
                            .expect("a call to a generated `iter` should have a receiver type");
                        let reported = self.error(DiagnosticKind::ArgumentCount {
                            name: self.method_name(ty, "iter"),
                            want: 0,
                            want_max: None,
                            found: args.len(),
                            at: span,
                            callee: None,
                        });
                        self.labels(args);
                        self.stray(args);
                        return Err(Poisoned::untyped(reported));
                    }
                    self.labels(args);
                    receiver.map(|expr| {
                        let ty = expr.ty;
                        block_expr(Vec::new(), Some(expr), ty, span)
                    })
                }
                Err((reported, suggested)) => {
                    self.stamp_failed_call(ty, receiver_expr, method.name, suggested, args);
                    self.labels(args);
                    self.stray_call(ty, method.name, args);
                    Err(Poisoned::untyped(reported))
                }
            };
        }
    }

    /// Records the reads of `receiver`, checked from `receiver_expr`, when `parked` holds its
    /// place: the call takes no `mut self`, so it reads the place, as a class's own `push` does.
    pub(super) fn read_parked(
        &mut self,
        parked: Option<CheckedPlace>,
        receiver: &Checked,
        receiver_expr: &ast::Expr,
    ) {
        if let (Some(_), Ok(read)) = (parked, receiver) {
            self.read_pushed(read, receiver_expr);
            self.read_root(place_root(receiver_expr));
        }
    }

    /// Like `read_parked`, and saves `place` when a `?.` call is not `mut self`. `member_of`
    /// then reads the real scrutinee instead of `park`'s placeholder local.
    pub(super) fn read_parked_for(
        &mut self,
        parked: Option<CheckedPlace>,
        receiver: &Checked,
        receiver_expr: &ast::Expr,
        safe_method: &mut SafeMethod,
    ) {
        if let (Some(place), Ok(read)) = (parked, receiver) {
            self.read_pushed(read, receiver_expr);
            self.read_root(place_root(receiver_expr));
            if matches!(safe_method, SafeMethod::Pending)
                && (place.path.is_some() || place.guard.is_some())
            {
                *safe_method = SafeMethod::ReadParked(Box::new(place));
            }
        }
    }

    /// The call of `func`, a method that takes `mut self`, on `receiver`, checked from
    /// `receiver_expr`, whose place is `parked` when `method_expr` kept it (`mut_self_receiver`).
    #[expect(
        clippy::too_many_arguments,
        reason = "threads the raw optional scrutinee, handled flag, and extension owner args"
    )]
    pub(super) fn mut_self_call_with_owner(
        &mut self,
        span: Span,
        dot: Dot,
        func: tir::FuncId,
        receiver: (Checked, &ast::Expr, Option<CheckedPlace>),
        site: Site<'_>,
        args: &[ast::Arg],
        raw_scrutinee: Option<&tir::Expr>,
        safe_method: &mut SafeMethod,
        owner_override: Option<TypeArgs>,
    ) -> Checked {
        let safe = dot == Dot::Safe;
        match self.mut_self_receiver(dot, receiver, site.name, Some(func), raw_scrutinee) {
            Ok((temp, parts, guard)) => {
                let checked = self.invoke_with_owner(
                    span,
                    func,
                    Some(temp),
                    site,
                    args,
                    parts,
                    owner_override,
                );
                Self::finish_safe_mut(span, safe, guard, checked, safe_method)
            }
            Err(err) => {
                let (receiver, reported) = *err;
                let checked = self.invoke_with_owner(
                    span,
                    func,
                    Some(receiver),
                    site,
                    args,
                    MutParts::default(),
                    owner_override,
                );
                match reported {
                    Some(reported) => Err(Poisoned::new(type_of(&checked), reported)),
                    None => checked,
                }
            }
        }
    }

    /// Finishes a `?.` `mut self` call and wraps any class guard. It marks `safe_method` handled
    /// so `member_of` does not wrap the result again.
    pub(super) fn finish_safe_mut(
        span: Span,
        safe: bool,
        guard: Option<Guard>,
        checked: Checked,
        safe_method: &mut SafeMethod,
    ) -> Checked {
        if !safe {
            return checked;
        }
        match checked {
            Ok(expr) => {
                *safe_method = SafeMethod::Handled;
                Ok(Checker::guard_optional(span, guard, expr))
            }
            Err(failed) => Err(failed),
        }
    }

    /// The receiver of a call of `method`, which takes `mut self`: `receiver`, checked from
    /// `receiver_expr`, whose place is `parked` when `method_expr` kept it. The place is the
    /// first `mut` part of the call (ADR 0043): its held report is raised, and its root is
    /// stamped as written. A receiver that is no place is E0021. Gives the temporary that the call
    /// takes, the parts it starts with, and any class guard from a `?.` prefix. When the place
    /// fails, gives the receiver to check the call with, and the report that stands for the call,
    /// if any. `func` is the method, when the call names one and not a requirement. An error here
    /// exists only because it takes `mut self`, so its W0002 fix is unsafe. The call does not
    /// reassign the root of its place (`stamp_call`).
    pub(super) fn mut_self_receiver(
        &mut self,
        dot: Dot,
        (receiver, receiver_expr, parked): (Checked, &ast::Expr, Option<CheckedPlace>),
        method: &ast::Ident,
        func: Option<tir::FuncId>,
        raw_scrutinee: Option<&tir::Expr>,
    ) -> ReceiverCheck {
        let errors = self.diagnostics.errors();
        let failed = match dot {
            Dot::Payload { failed, .. } => failed,
            Dot::Plain | Dot::Safe => receiver.is_err(),
        };
        let (safe_place, guard, reported) = if failed {
            // The call writes the root of its receiver, as a field write does.
            self.reassign_chain_root(receiver_expr);
            (None, None, None)
        } else if receiver.is_err() {
            // The receiver's own error, or the E0062 of a `.` on an optional, is the report.
            (None, None, None)
        } else if let Some(mut place) = parked {
            match func {
                Some(func) => self.stamp_call(receiver_expr, func),
                None => self.stamp_push(receiver_expr),
            }
            self.copy_written(receiver_expr, receiver_expr.span, false);
            let safe_path = if dot == Dot::Safe {
                let path = place.path.take();
                let is_opt = matches!(place.ty.map(Type::kind), Some(TypeKind::Optional(_)));
                let path = (path, is_opt);
                (Some(path), place.guard.take())
            } else {
                (None, None)
            };
            let report = self.place_report(place);
            (safe_path.0, safe_path.1, report)
        } else {
            // A value that is no place: the change of the call would be lost.
            let report = Some(self.error(DiagnosticKind::PushToTemporary {
                at: receiver_expr.span,
                range: None,
                method: Some(method.name),
            }));
            (None, None, report)
        };
        if let Some(func) = func
            && self.diagnostics.errors() != errors
        {
            self.unused_mut.needs_mut_self.insert(func);
        }
        let read = match receiver {
            Ok(read) if reported.is_none() => read,
            receiver => return Err(Box::new((receiver, reported))),
        };
        let ty = read.ty;
        let (path, safe) = match safe_place {
            Some((path, is_opt)) => {
                let mut path = path.unwrap_or_else(|| {
                    let source = raw_scrutinee.cloned().unwrap_or(read);
                    try_unread(source, receiver_expr)
                        .expect("the place that `method_expr` kept should read as its path")
                });
                if is_opt {
                    let op_span = self.source.token_in_gap(
                        Span::new(receiver_expr.span.end(), method.span.start()),
                        "?.",
                    );
                    path.push_some(op_span);
                }
                (path, true)
            }
            None => (
                try_unread(read, receiver_expr)
                    .expect("the place that `method_expr` kept should read as its path"),
                false,
            ),
        };
        // `push` and non-safe `pop` are parked with `Change::Push`, whose `copies_in` is false,
        // so a user-defined `mut self` method must still mark fields along the path read.
        if method.name.as_str() == "push" || (dot != Dot::Safe && method.name.as_str() == "pop") {
            self.read_path_fields(&path, receiver_expr.span);
        }
        let (temp, parts) = self.receiver_slot(receiver_expr, (method.name, func), path, ty, safe);
        Ok((Ok(temp), parts, guard))
    }

    /// Stamps the arguments of `Name.method(args)`, whose receiver has no type. E0105 reports a
    /// class or an interface there, and a failed local can have its name. An argument at a `mut`
    /// parameter of the method, or of the requirement, gets the help of a place. A name that is
    /// none of them, or has no such method, stamps nothing. A local whose value failed has no type
    /// either, nor does a field or index path that failed. A method call on a receiver whose type
    /// failed may still write its root, unless its declared types show a read-only method. A type
    /// name is no binding, so it has no root to stamp.
    fn stamp_type_call(&mut self, receiver: &ast::Expr, method: Symbol, args: &[ast::Arg]) {
        if self.receiver_writes(receiver, method) {
            self.reassign_chain_root(receiver);
        }
        let ExprKind::Name(name) = receiver.kind else {
            return;
        };
        let modes = if let Some(Declared::Known(id)) = self.names.struct_id(name)
            && let Some(&Declared::Known(func)) = self.structs[id.0].methods.get(&method)
        {
            &self.signatures[func.0].modes
        } else if let Some(Declared::Known(id)) = self.names.interface(name)
            && let Some(found) = (self.interfaces[id.0].requirements.iter())
                .find(|requirement| requirement.name.name == method)
        {
            &found.modes
        } else {
            return;
        };
        Checker::stamp_mut_params(args, modes, &mut self.body.memos.mut_values);
    }

    /// Stamps the call `receiver.method(args)` that found no method. `ty` is the receiver's type,
    /// and `suggested` is the nearest method name. With no type, `stamp_type_call` stamps it.
    /// A broken method or a suggested `mut self` method may mutate the receiver, so the call
    /// stamps its root.
    fn stamp_failed_call(
        &mut self,
        ty: Option<Type>,
        receiver: &ast::Expr,
        method: Symbol,
        suggested: Option<Symbol>,
        args: &[ast::Arg],
    ) {
        let Some(ty) = ty else {
            self.stamp_type_call(receiver, method, args);
            return;
        };
        self.stamp_mutating_method(ty, receiver, method);
        if let Some(suggested) = suggested {
            self.stamp_mutating_method(ty, receiver, suggested);
        }
    }

    /// E0167 for each `mut` argument of the call `receiver.method(args)` of a method of the
    /// built-in type `ty`. A method that the type lacks has no parameter to refuse.
    fn refuse_builtin(
        &mut self,
        receiver: &ast::Expr,
        ty: Type,
        method: &ast::Ident,
        args: &[ast::Arg],
    ) {
        let name = method.name.as_str();
        let arity = match ty.kind() {
            // `len` takes no argument, and the caller refuses `push` before this runs.
            TypeKind::Array(_) => array::METHODS.iter().find(|(m, _)| *m == name),
            TypeKind::String => string::METHODS.iter().find(|(m, _)| *m == name),
            _ => None,
        };
        let arity = arity
            .map(|&(_, arity)| arity)
            .or_else(|| number::has_method(ty, name).map(|(arity, _)| arity));
        self.refuse_method(receiver, (Some(ty), method), args, arity);
    }

    /// E0167 for each `mut` argument of the call `receiver.method(args)` of a built-in method that
    /// takes `arity` arguments, when it has that many. `ty` is the type of the receiver, which
    /// names the method when the receiver is on many lines.
    fn refuse_method(
        &mut self,
        receiver: &ast::Expr,
        (ty, method): (Option<Type>, &ast::Ident),
        args: &[ast::Arg],
        arity: Option<usize>,
    ) {
        if arity != Some(args.len()) || args.iter().all(|arg| arg.mut_keyword.is_none()) {
            return;
        }
        let text = self.source.text(receiver.span);
        let name = match ty {
            Some(ty) if !self.one_line(receiver.span) => self.method_name(ty, method.name.as_str()),
            _ => format!("{text}.{}", method.name),
        };
        self.refuse_mut(args, Callee::Unnamed(&name));
    }

    /// Calls a `lang.sisu` default requirement method (such as `Error.source`) with its
    /// conformance type arguments `[Self, interface args...]`.
    fn invoke_default(
        &mut self,
        span: Span,
        (func, types, interface): (tir::FuncId, TypeArgs, tir::InterfaceId),
        receiver: Checked,
        site: Site<'_>,
        args: &[ast::Arg],
    ) -> Checked {
        if !site.written.is_empty() {
            self.not_generic(site.name.name, site.angles);
        }
        self.record(Used::Interface(interface), span);
        self.instantiates = true;
        let sig = &self.signatures[func.0];
        let (name, want_params, raw_ret) = (sig.name.clone(), sig.params.clone(), sig.ret);
        let ret = raw_ret.and_then(|ty| self.subst(ty, types.get()));
        if args.len() != want_params.len() {
            let d = DiagnosticKind::ArgumentCount {
                name,
                want: want_params.len(),
                want_max: None,
                found: args.len(),
                at: span,
                callee: Some(self.callee_signature(func, args.len())),
            };
            return self.rejected(d.into(), args, ret);
        }
        self.labels(args);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        let mut failed = receiver.as_ref().err().map(Poisoned::reported);
        if let Ok(recv) = receiver {
            call_args.push(recv);
        }
        for (i, (arg, want)) in args.iter().zip(want_params).enumerate() {
            let want = want.and_then(|ty| self.subst(ty, types.get()));
            let expected = want.map_or(Expectation::Poisoned, |ty| {
                Expectation::Required(
                    ty,
                    Origin::Parameter {
                        function: Origin::id(func.0),
                        index: Origin::id(i),
                    },
                )
            });
            match self.expr(&arg.value, expected) {
                Ok(checked) => call_args.push(checked),
                Err(err) => {
                    failed.get_or_insert_with(|| err.reported());
                }
            }
        }
        if let Some(reported) = failed {
            return Err(Poisoned::new(ret, reported));
        }
        typed(
            span,
            ret.expect("a valid default method should have a return type"),
            false,
            Ok(tir::ExprKind::Call {
                func,
                types,
                args: call_args,
            }),
        )
    }

    /// `receiver.to_string()` on a value whose `Display` the compiler writes: the text that
    /// `print` writes, as a one-part interpolation (`lang::to_string`). The call takes no
    /// argument and no type argument, as a written method with no type parameter of its own.
    /// With `listed`, the list of type arguments is already reported.
    fn generated_display(
        &mut self,
        span: Span,
        receiver: Checked,
        site: Site<'_>,
        args: &[ast::Arg],
        listed: bool,
    ) -> Checked {
        if !listed && !site.written.is_empty() {
            self.not_generic(site.name.name, site.angles);
        }
        if !args.is_empty() {
            let ty = type_of(&receiver)
                .expect("a call that the compiler's `Display` answers should have a receiver type");
            let d = DiagnosticKind::ArgumentCount {
                name: self.method_name(ty, "to_string"),
                want: 0,
                want_max: None,
                found: args.len(),
                at: span,
                callee: None,
            };
            return self.rejected(d.into(), args, Some(Type::STRING));
        }
        match receiver {
            Ok(receiver) => {
                self.record_shown(receiver.ty, self.lang.display);
                self.spellings.insert(span, Lowered::Method);
                Ok(self.spilled(span, Type::STRING, vec![receiver], |parts| {
                    let [part]: [tir::Expr; 1] = parts
                        .try_into()
                        .expect("`spilled` should hand its closure one operand per input");
                    lang::to_string(part)
                }))
            }
            Err(failed) => Err(Poisoned::typed(Type::STRING, failed.reported())),
        }
    }

    /// `receiver.eq(other)` or `receiver.less(other)` on a type whose `Eq` or `Ord` the compiler
    /// writes: the operator itself, as `==` and `<` make it. `Err` gives the receiver back when
    /// the call is something else: a method that the type writes, which wins (ADR 0023), or a
    /// method of another name. The arguments are checked as for any method: one count, no label,
    /// and the call takes no type argument, and E0167 refuses a `mut` argument. The operator
    /// reads `parked`, the place of `receiver_expr` that `method_expr` kept.
    fn generated_operator(
        &mut self,
        span: Span,
        (receiver, receiver_expr): (Checked, &ast::Expr),
        parked: &mut Option<CheckedPlace>,
        site: Site<'_>,
        args: &[ast::Arg],
        safe_method: &mut SafeMethod,
    ) -> Result<Checked, Checked> {
        let method = site.name;
        let interface = match method.name.as_str() {
            "eq" => self.lang.eq,
            "less" => self.lang.ord,
            _ => return Err(receiver),
        };
        let Some(ty) = type_of(&receiver) else {
            return Err(receiver);
        };
        // A method counts as written when a block covers `ty`, even if its bounds fail: then
        // `find_method` reports the failed bound, and the generated operator is no fallback (only
        // `to_string` has one). `find_method` repeats this lookup: it needs the buffers that this
        // one fills, and a call of any other method must not pay for them here.
        let written = self.own_method(ty, method.name).is_some() || {
            self.conforming_methods(ty, method.name);
            !self.candidates.is_empty() || self.failed_block.is_some()
        };
        if written
            || matches!(ty.kind(), TypeKind::Param(..) | TypeKind::Assoc(..))
            || self.lang_path(ty, interface) != LangPath::Generated
        {
            return Err(receiver);
        }
        self.read_parked_for(parked.take(), &receiver, receiver_expr, safe_method);
        if !site.written.is_empty() {
            self.not_generic(method.name, site.angles);
        }
        if args.len() != 1 {
            let d = DiagnosticKind::ArgumentCount {
                name: self.method_name(ty, method.name.as_str()),
                want: 1,
                want_max: None,
                found: args.len(),
                at: span,
                callee: None,
            };
            return Ok(self.rejected(d.into(), args, Some(Type::BOOL)));
        }
        let labeled = self.labels(args);
        let (other, _) = self.operand(&args[0].value, Expectation::Required(ty, Origin::None));
        let checked = match (receiver, other) {
            (Ok(lhs), Ok(rhs)) if labeled.is_none() => {
                let eq = interface == self.lang.eq;
                self.record_shown(ty, interface);
                // No program shows this label for `less`: only numbers and strings have a
                // generated `Ord`, and no cycle can pass them.
                self.spellings.insert(span, Lowered::Method);
                Ok(self.spilled(span, Type::BOOL, vec![lhs, rhs], |operands| {
                    let [lhs, rhs]: [tir::Expr; 2] = operands
                        .try_into()
                        .expect("`spilled` should hand its closure one operand per input");
                    if eq {
                        lang::equal(
                            Dispatch::Generated,
                            false,
                            Box::new(lhs),
                            Box::new(rhs),
                            span,
                        )
                    } else {
                        tir::ExprKind::Compare {
                            operands: vec![lhs, rhs],
                            ops: vec![ast::CompareOp::Lt],
                            cover: Vec::new(),
                        }
                    }
                }))
            }
            (receiver, other) => {
                let reported = (receiver.err().map(|failed| failed.reported()))
                    .or_else(|| other.err().map(|failed| failed.reported()))
                    .or(labeled)
                    .expect("a generated `eq` or `less` that fails should have a failed part");
                Err(Poisoned::typed(Type::BOOL, reported))
            }
        };
        self.refuse_method(receiver_expr, (Some(ty), method), args, Some(1));
        Ok(checked)
    }

    /// A call of `func`, which `site` writes. `receiver` is a method's `self`; `args` match the
    /// other parameters.
    /// Calls a function value `callee` of type `(params) -> ret` with `modes`.
    fn call_value(
        &mut self,
        span: Span,
        callee: tir::Expr,
        callee_name: &str,
        (params, ret, modes): (TypeArgs, Type, crate::types::ModeList),
        site: Site<'_>,
        args: &[ast::Arg],
    ) -> Checked {
        if !span.in_prelude() {
            self.instantiates = true;
        }
        let labeled = self.labels(args);
        let param_list = params.get();
        let mode_list = modes.get();
        Checker::stamp_mut_params(args, mode_list, &mut self.body.memos.mut_values);
        let (muts, _) = site_of(mode_list, &[], args);
        let mut_site = MutSite {
            callee: callee_name,
            muts: &muts,
            names: &[],
        };
        let mut parts = MutParts::default();
        if param_list.len() != args.len() {
            let reported =
                self.wrong_count(span, callee_name.to_string(), param_list.len(), args, None);
            return Err(self.failed_call((None, true, reported), (Some(ret), 0, &[], &[]), &[]));
        }
        let params_opt: Vec<Option<Type>> = param_list.iter().copied().map(Some).collect();
        let checked: Vec<Checked> = args
            .iter()
            .zip(param_list)
            .enumerate()
            .map(|(i, (arg, &param))| {
                if muts.get(i) == Some(&true)
                    && let Some(checked) =
                        self.mut_argument(arg, i, Some(param), (&mut_site, &mut parts))
                {
                    return checked;
                }
                let origin = Origin::None;
                mark(self.operand(&arg.value, Expectation::Required(param, origin)))
            })
            .collect();
        let result = (site.expected.ty(), Some(ret));
        self.marks(
            args,
            &mut parts,
            &mut_site,
            (&params_opt, Some(TypeArgs::NONE)),
            result,
        );
        let parts = self.mut_overlaps(parts);
        let failed = labeled.is_some() || checked.iter().any(mismatched);
        let parted = (labeled.is_some() && args.iter().any(|a| a.mut_keyword.is_some()))
            || checked.iter().any(Result::is_err);
        let dyn_modes: Vec<tir::DynArgMode> = mode_list
            .iter()
            .map(|m| match m {
                ast::ParamMode::Plain => tir::DynArgMode::MoveOnlyRead,
                ast::ParamMode::Mut => tir::DynArgMode::Mut,
                ast::ParamMode::Move => tir::DynArgMode::Owned,
            })
            .collect();
        match checked.into_iter().collect::<Result<Vec<_>, Poisoned>>() {
            Ok(args) if !failed && parts.is_empty() => {
                let mut operands = Vec::with_capacity(args.len() + 1);
                operands.push(callee);
                operands.extend(args);
                Ok(self.spilled(span, ret, operands, |mut operands| {
                    let callee = operands.remove(0);
                    tir::ExprKind::CallValue {
                        callee: Box::new(callee),
                        args: operands,
                        modes: dyn_modes,
                    }
                }))
            }
            Ok(args) if !failed => {
                let call = tir::Expr::new(
                    tir::ExprKind::CallValue {
                        callee: Box::new(callee),
                        args,
                        modes: dyn_modes,
                    },
                    ret,
                    span,
                );
                Ok(self.mut_call(call, parts))
            }
            Err(failed) => {
                let reported = labeled.unwrap_or_else(|| failed.reported());
                Err(if parted {
                    Poisoned::untyped(reported)
                } else {
                    Poisoned::typed(ret, reported)
                })
            }
            Ok(_) => {
                let reported = labeled.unwrap_or_else(|| self.proof(span)); // proof: held misfit
                Err(if parted {
                    Poisoned::untyped(reported)
                } else {
                    Poisoned::typed(ret, reported)
                })
            }
        }
    }

    fn invoke(
        &mut self,
        span: Span,
        func: tir::FuncId,
        receiver: Option<Checked>,
        site: Site<'_>,
        args: &[ast::Arg],
        parts: MutParts,
    ) -> Checked {
        self.invoke_with_owner(span, func, receiver, site, args, parts, None)
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the steps share the call's signature, receiver, mut parts, and extension owner args"
    )]
    pub(super) fn invoke_with_owner(
        &mut self,
        span: Span,
        func: tir::FuncId,
        receiver: Option<Checked>,
        site: Site<'_>,
        args: &[ast::Arg],
        parts: MutParts,
        owner_override: Option<TypeArgs>,
    ) -> Checked {
        if let Some(test) = &self.signatures[func.0].facts.test {
            let name = self.signatures[func.0].name.clone();
            let defined = test.attr;
            let reported = self.error(DiagnosticKind::CallToTest {
                name,
                at: site.name.span,
                defined,
            });
            self.stray(args);
            return Err(Poisoned::untyped(reported));
        }
        self.record(Used::Func(func), span);
        // A method that meets a requirement uses the interfaces that it meets.
        if let Some(interfaces) = self.meets.get(&func).cloned() {
            for interface in interfaces {
                self.record(Used::Interface(interface), span);
            }
        }
        let labeled = self.labels(args);
        let sig = &self.signatures[func.0];
        let (name, params, ret) = (sig.name.clone(), sig.params.clone(), sig.ret);
        let (muts, names) = site_of(&sig.modes, &sig.param_names, args);
        let mut_site = MutSite {
            callee: &name,
            muts: &muts,
            names: &names,
        };
        let mut parts = parts;
        let shown = sig.param_shown.clone();
        let declared = sig.type_params.clone();
        let bounds = sig.bounds.clone();
        let conforming = sig.conformance.is_some();
        Checker::stamp_mut_params(args, &sig.modes, &mut self.body.memos.mut_values);
        // A method's receiver binds its owner's parameters.
        let owner = match (owner_override, receiver.as_ref().and_then(type_of)) {
            (Some(stands), _) => stands.get(),
            (None, Some(ty)) => self.owner_args(func, ty).get(),
            (None, None) => &[],
        };
        // An extension block whose receiver argument is still open defers its bounds as
        // obligations until the argument settles.
        if let Some(ext_id) = self.signatures[func.0].extension
            && owner.iter().any(|ty| ty.holds_infer())
        {
            let ext_bounds = self.extensions[ext_id].bounds.clone();
            let ext_params = self.extensions[ext_id].type_params.clone();
            let with: Vec<Type> = owner.to_vec();
            for (i, param_bounds) in ext_bounds.iter().enumerate() {
                let on = self.table.resolve(with[i]);
                if self.may_have_move_only()
                    && !param_bounds.no_copy
                    && !param_bounds.poisoned_no_copy
                    && on.holds_infer()
                {
                    self.record_copy_obligation(
                        super::generic::CopyObligation {
                            at: span,
                            on,
                            kind: super::generic::CopyObligationKind::ExtendNeedsCopy {
                                param: ext_params[i],
                            },
                            call: None,
                        },
                        on,
                    );
                }
                for b in &param_bounds.list {
                    let applied = self.apply_bound(b, &with);
                    if let Some((wait_on, arg_cursor)) = self.open_bound_watch(on, &applied) {
                        self.record_bound_obligation(
                            super::generic::BoundObligation {
                                at: span,
                                bound: applied,
                                on,
                                arg_cursor: std::cell::Cell::new(arg_cursor),
                                call: None,
                                need_method: Some(site.name.name),
                                implied: None,
                            },
                            wait_on,
                        );
                    }
                }
            }
        }
        // The method of a conformance block is found by the call, so the list a method that takes
        // none of its own is given is reported here, as `method_args` does for the others.
        if conforming && !site.written.is_empty() && declared.len() <= owner.len() {
            self.not_generic(site.name.name, site.angles);
        }
        if params.len() != args.len() {
            // A method names its receiver's type as the call writes it, not as the block does.
            let name = match receiver.as_ref().and_then(type_of) {
                Some(ty) => self.method_name(ty, site.name.name.as_str()),
                None => name,
            };
            let callee = Some(self.callee_signature(func, args.len()));
            let reported = self.wrong_count(span, name, params.len(), args, callee);
            return Err(self.failed_counted_call((ret, &declared, owner, &bounds), site, reported));
        }
        let checked = if declared.is_empty() {
            let checked = args
                .iter()
                .zip(&params)
                .zip(&shown)
                .enumerate()
                .map(|(i, ((arg, &param), text))| {
                    if muts.get(i) == Some(&true)
                        && let Some(checked) =
                            self.mut_argument(arg, i, param, (&mut_site, &mut parts))
                    {
                        return checked;
                    }
                    if let (Some(want), Some(text)) = (param, text) {
                        self.show(arg.value.span, want, text);
                    }
                    let origin = Origin::Parameter {
                        function: Origin::id(func.0),
                        index: Origin::id(i),
                    };
                    mark(self.operand(&arg.value, Expectation::or_poisoned(param, origin)))
                })
                .collect();
            Ok((checked, TypeArgs::NONE, ret))
        } else {
            // A list on a method that takes none of its own is reported already.
            let written = if declared.len() > owner.len() {
                site.written
            } else {
                &[]
            };
            let sig = GenericSig {
                name: site.name,
                variant: None,
                declared: &declared,
                owner,
                params: &params,
                ret,
                bounds: &bounds,
                checks: &[],
                mut_site: (!muts.is_empty()).then_some(&mut_site),
                declarer: Declarer::Function(func),
            };
            let written = (written, site.angles);
            self.generic_call_mut(span, &sig, written, args, site.expected, &mut parts)
        };
        let list = checked.as_ref().ok().map(|(_, types, _)| *types);
        let result = (
            site.expected.ty(),
            checked.as_ref().ok().and_then(|(_, _, ret)| *ret),
        );
        self.marks(args, &mut parts, &mut_site, (&params, list), result);
        let (checked, types, solved) = checked?;
        self.record_type_args(types);
        let parts = self.mut_overlaps(parts);
        let failed = labeled.is_some() || checked.iter().any(mismatched);
        // A rejected label leaves the result its type, so a variable in it is reported later;
        // a `mut` argument's binding is not done, so then the result keeps no type.
        let parted = (labeled.is_some() && args.iter().any(|a| a.mut_keyword.is_some()))
            || checked.iter().any(Result::is_err);
        let is_move_self = self
            .signatures
            .get(func.0)
            .is_some_and(|sig| sig.self_mode.is_move());
        match (receiver.into_iter().chain(checked).collect(), solved) {
            (Ok(args), Some(solved)) if !failed && parts.is_empty() => {
                let mut expr = self.spilled(span, solved, args, |args| tir::ExprKind::Call {
                    func,
                    types,
                    args,
                });
                if is_move_self {
                    expr.mark_has_move();
                }
                Ok(expr)
            }
            (Ok(args), Some(solved)) if !failed => {
                let mut call =
                    tir::Expr::new(tir::ExprKind::Call { func, types, args }, solved, span);
                if is_move_self {
                    call.mark_has_move();
                }
                Ok(self.mut_call(call, parts))
            }
            (args, solved) => {
                let reported = match (labeled, args) {
                    (Some(reported), _) => reported,
                    (None, Err::<Vec<_>, Poisoned>(failed)) => failed.reported(),
                    // Only a result type that its declaration left with no type is left.
                    (None, Ok(_)) => self.proof(span), // proof: declaration
                };
                let written = written_args(site, types.get(), owner.len());
                Err(self.failed_call(
                    (solved, parted, reported),
                    (ret, declared.len(), owner, &[]),
                    written,
                ))
            }
        }
    }

    /// What a count error calls the method `method` of a receiver of type `ty`: `[i64].len`.
    pub(super) fn method_name(&self, ty: Type, method: &str) -> String {
        format!("{}.{method}", self.type_name(self.table.default_open(ty)))
    }

    /// Builds `CalleeSignature` for a declared function or method when a call passes `found`
    /// arguments.
    pub(super) fn callee_signature(&self, func: tir::FuncId, found: usize) -> CalleeSignature {
        let sig = &self.signatures[func.0];
        let (missing, omitted) = self.missing_params(
            &sig.params,
            &sig.modes,
            &sig.param_names,
            &sig.param_shown,
            found,
            sig.header.in_prelude(),
        );
        CalleeSignature {
            span: sig.span,
            missing,
            omitted,
        }
    }

    /// Builds `CalleeSignature` for an interface requirement when a call passes `found` arguments.
    pub(super) fn requirement_signature(
        &self,
        req: &super::interface::RequirementInfo,
        found: usize,
    ) -> CalleeSignature {
        let (missing, omitted) = self.missing_params(
            &req.params,
            &req.modes,
            &req.param_names,
            &[],
            found,
            req.span.in_prelude(),
        );
        CalleeSignature {
            span: req.name.span,
            missing,
            omitted,
        }
    }

    /// Formats up to `CYCLE_SHOWN + 1` omitted parameters and counts the rest. This keeps `m`
    /// short calls to an `n`-parameter callee `O(m)` instead of `O(m * n)`. Prelude callees drop
    /// uninstantiated generic or associated types so users never see an unexplained `T` or
    /// `Self.Item`.
    fn missing_params(
        &self,
        params: &[Option<Type>],
        modes: &[ast::ParamMode],
        names: &[ast::Ident],
        shown: &[Option<std::rc::Rc<str>>],
        found: usize,
        in_prelude: bool,
    ) -> (Vec<String>, usize) {
        let total = params.len().saturating_sub(found);
        if total == 0 {
            return (Vec::new(), 0);
        }
        let (take, omitted) = cap_shown(total);
        let missing = params
            .iter()
            .zip(modes)
            .zip(names)
            .enumerate()
            .skip(found)
            .take(take)
            .map(|(i, ((&param, &mode), ident))| {
                #[cfg(test)]
                MISSING_PARAM_STEPS.set(MISSING_PARAM_STEPS.get() + 1);
                let name = ident.name.as_str();
                let mode = match mode {
                    ast::ParamMode::Plain => "",
                    ast::ParamMode::Mut => "mut ",
                    ast::ParamMode::Move => "move ",
                };
                let hide_type =
                    in_prelude && param.is_some_and(|ty| ty.has_param() || ty.has_assoc());
                let ty = (!hide_type).then(|| {
                    shown
                        .get(i)
                        .and_then(|s| s.as_deref().map(str::to_string))
                        .or_else(|| param.map(|ty| self.type_name(ty)))
                });
                match ty.flatten() {
                    Some(ty) => format!("{mode}{name}: {ty}"),
                    None => format!("{mode}{name}"),
                }
            })
            .collect();
        (missing, omitted)
    }

    /// A call at `span` of the method `name` that wants `want` arguments and has the wrong count:
    /// the count is the error, unless a comparison misread as a call explains it.
    pub(super) fn wrong_count(
        &mut self,
        span: Span,
        name: String,
        want: usize,
        args: &[ast::Arg],
        callee: Option<CalleeSignature>,
    ) -> Reported {
        self.stray(args);
        match self.misread_in(args) {
            Some(reported) => reported,
            None => self.error(DiagnosticKind::ArgumentCount {
                name,
                want,
                want_max: None,
                found: args.len(),
                at: span,
                callee,
            }),
        }
    }

    /// The token of the report of a comparison misread as a call that one of `args`, checked,
    /// holds, when one does. The comparison took the list's commas around it: as the argument,
    /// or as an operand of its operators. One inside a nested list or a block took that list's
    /// commas instead.
    pub(super) fn misread_in(&self, args: &[ast::Arg]) -> Option<Reported> {
        args.iter().find_map(|arg| self.holds_misread(&arg.value))
    }

    /// The token of `expr`, or of an operand of its operators, when it is a comparison misread
    /// as a call.
    fn holds_misread(&self, expr: &ast::Expr) -> Option<Reported> {
        use ast::ExprKind as K;
        self.body
            .memos
            .misread
            .get(&expr.span.start())
            .copied()
            .or_else(|| match &expr.kind {
                K::Unary { operand, .. } => self.holds_misread(operand),
                K::Binary { lhs, rhs, .. } | K::Coalesce { lhs, rhs, .. } => {
                    self.holds_misread(lhs).or_else(|| self.holds_misread(rhs))
                }
                K::Compare { operands, .. } => operands.iter().find_map(|e| self.holds_misread(e)),
                _ => None,
            })
    }

    /// The node `kind` makes of `operands`, in a block after the bindings `spill` makes of them.
    pub(super) fn spilled(
        &mut self,
        span: Span,
        ty: Type,
        operands: Vec<tir::Expr>,
        kind: impl FnOnce(Vec<tir::Expr>) -> tir::ExprKind,
    ) -> tir::Expr {
        let (stmts, operands) = self.spill(operands);
        let node = tir::Expr::new(kind(operands), ty, span);
        if stmts.is_empty() {
            return node;
        }
        block_expr(stmts, Some(node), ty, span)
    }

    /// Reports each labeled argument, as only a constructor takes labels. The proof of the last
    /// report, when there was one.
    pub(super) fn labels(&mut self, args: &[ast::Arg]) -> Option<Reported> {
        let mut labeled = None;
        for label in args.iter().filter_map(|a| a.label.as_ref()) {
            labeled = Some(self.error(DiagnosticKind::LabeledArgument {
                at: label.span,
                variant: None,
            }));
        }
        labeled
    }

    /// `C(f: e, ...)`, a construction of the class `class`, which `site` writes. Through an alias,
    /// the object has the type that the alias names, and the alias's parameters are the type
    /// arguments that the arguments bind.
    #[expect(
        clippy::too_many_lines,
        reason = "a class and a struct share the one construction, step by step"
    )]
    fn construct_class(
        &mut self,
        span: Span,
        owner: FieldOwner,
        site: Site<'_>,
        args: &[ast::Arg],
        through: Option<&Through>,
    ) -> Checked {
        self.record(
            match owner {
                FieldOwner::Struct(id) => Used::Struct(id),
            },
            span,
        );
        self.refuse_mut(
            args,
            Callee::Construct {
                shown: &site.name.name,
                labeled: true,
            },
        );
        let info = self.owner_info(owner);
        let quiet = self.body.hints.flags.failed_let == Some(span);
        let name = info.name.name.as_str();
        let own = match owner {
            FieldOwner::Struct(id) => TypeKind::Struct(id, own_args(&info.type_params)),
        };
        let (declared, bounds, ret, fields): (_, _, _, Vec<(Symbol, Option<Type>)>) = match through
        {
            None => (
                info.type_params.clone(),
                info.bounds.clone(),
                Type::intern(own),
                info.fields.iter().map(|f| (f.name.name, f.ty)).collect(),
            ),
            // The fields have the types that the alias's arguments for the class's parameters
            // make them.
            Some(through) => {
                let Some((_, list)) = FieldOwner::of(through.ty) else {
                    unreachable!("an alias that builds a value should name a class or a struct");
                };
                let named: Vec<_> = info.fields.iter().map(|f| (f.name.name, f.ty)).collect();
                let fields = (named.into_iter())
                    .map(|(f, ty)| (f, ty.and_then(|ty| self.subst(ty, list.get()))))
                    .collect();
                (through.params.clone(), Vec::new(), through.ty, fields)
            }
        };
        if !declared.is_empty() {
            let names: Vec<_> = fields.iter().map(|(f, _)| *f).collect();
            // An annotation that failed its bound reported it: the value is quiet.
            let bounds = if quiet { &[] } else { &bounds[..] };
            if let Err(reported) = self.shaped(span, &name, &names, args) {
                return Err(self.failed_counted_call(
                    (Some(ret), &declared, &[], bounds),
                    site,
                    reported,
                ));
            }
            let params: Vec<_> = fields.iter().map(|(_, ty)| *ty).collect();
            let alias_checks: &[super::alias::UseCheck] = match through {
                Some(t) if !quiet => &t.checks,
                _ => &[],
            };
            let sig = GenericSig {
                name: site.name,
                variant: None,
                declared: &declared,
                owner: &[],
                params: &params,
                ret: Some(ret),
                bounds,
                checks: alias_checks,
                mut_site: None,
                declarer: Declarer::Fields(owner),
            };
            // An alias's type arguments, when the call wrote them, are applied already.
            let written = (
                if through.is_some() { &[] } else { site.written },
                site.angles,
            );
            let (args, list, ty) = self.generic_call(span, &sig, written, args, site.expected)?;
            // The bounds that the alias's body puts on its parameters, on what they are bound to.
            let held = match through {
                Some(t) if !quiet => self.use_checks_in_call(&t.checks, list, span),
                _ => Ok(()),
            };
            let ty = self.built_type(ty, held, span)?;
            return match (args.into_iter().collect::<Result<Vec<_>, Poisoned>>(), held) {
                (Ok(args), Ok(())) => Ok(self.spilled(span, ty, args, |args| match owner {
                    FieldOwner::Struct(id) => tir::ExprKind::Struct { id, args },
                })),
                (Ok(_), Err(reported)) => Err(Poisoned::untyped(reported)),
                (Err(failed), held) => {
                    if self.table.open_at_span(span).is_some() {
                        self.table.forget_open(span);
                    }
                    let written = written_args(site, list.get(), 0);
                    Err(self.failed_call(
                        (None, true, failed.reported()),
                        (held.is_ok().then_some(ret), declared.len(), &[], &[]),
                        written,
                    ))
                }
            };
        }
        let ty = ret;
        // A mismatch shows a field's alias as written.
        let shown: Vec<_> = (self.owner_info(owner).fields)
            .iter()
            .map(|f| f.shown.clone())
            .collect();
        for ((arg, text), (_, want)) in args.iter().zip(&shown).zip(&fields) {
            if let (Some(want), Some(text)) = (want, text) {
                self.show(arg.value.span, *want, text);
            }
        }
        let field = |index| match owner {
            FieldOwner::Struct(id) => Origin::StructField {
                id: Origin::id(id.0),
                index: Origin::id(index),
            },
        };
        match self.construct(span, &name, &fields, args, field) {
            Ok(args) => Ok(self.spilled(span, ty, args, |args| match owner {
                FieldOwner::Struct(id) => tir::ExprKind::Struct { id, args },
            })),
            Err(reported) => Err(Poisoned::typed(ty, reported)),
        }
    }

    /// Whether the labels of `name(f: e, ...)`, a generic class's constructor or a variant with
    /// labels, name every one of `fields` in declaration order; the first mistake is reported,
    /// and then every argument is checked for its own.
    pub(super) fn shaped(
        &mut self,
        span: Span,
        name: &dyn fmt::Display,
        fields: &[Symbol],
        args: &[ast::Arg],
    ) -> Result<(), Reported> {
        let mistake = args
            .iter()
            .enumerate()
            .find_map(|(i, arg)| misplaced(name, fields, i, arg));
        if let Some(d) = mistake {
            let reported = self.diagnostics.error(d);
            self.stray(args);
            Err(reported)
        } else if let Some(missing) = fields.get(args.len()) {
            // Checking the arguments records a comparison misread as a call.
            self.stray(args);
            Err(match self.misread_in(args) {
                Some(reported) => reported,
                None => self.error(DiagnosticKind::MissingField {
                    field: missing.to_string(),
                    fields: fields.iter().map(ToString::to_string).collect(),
                    at: span,
                }),
            })
        } else {
            Ok(())
        }
    }

    /// The arguments of `name(f: e, ...)`, a class's constructor or a variant with labels,
    /// which name every one of `fields` in declaration order. Only the first mistake is
    /// reported; every argument is still checked for its own. `Err` with the token of a mistake,
    /// here or in an argument. `origin` gives where the type of each field comes from.
    pub(super) fn construct(
        &mut self,
        span: Span,
        name: &dyn fmt::Display,
        fields: &[(Symbol, Option<Type>)],
        args: &[ast::Arg],
        origin: impl Fn(usize) -> Origin,
    ) -> Result<Vec<tir::Expr>, Reported> {
        let names: Vec<_> = fields.iter().map(|(f, _)| *f).collect();
        let (mut failed, mut reported) = (false, None);
        let mut checked = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            if !failed && let Some(d) = misplaced(name, &names, i, arg) {
                reported = Some(self.diagnostics.error(d));
                failed = true;
            }
            if failed {
                checked.push(self.expr(&arg.value, Expectation::Poisoned));
            } else {
                let (arg, mismatched) =
                    self.operand(&arg.value, Expectation::or_poisoned(fields[i].1, origin(i)));
                failed = mismatched;
                checked.push(arg);
            }
        }
        if !failed && let Some(missing) = names.get(args.len()) {
            reported = Some(match self.misread_in(args) {
                Some(reported) => reported,
                None => self.error(DiagnosticKind::MissingField {
                    field: missing.to_string(),
                    fields: names.iter().map(ToString::to_string).collect(),
                    at: span,
                }),
            });
            failed = true;
        }
        match checked.into_iter().collect::<Result<Vec<_>, Poisoned>>() {
            Ok(args) if !failed => Ok(args),
            // A mismatch leaves its argument failed.
            Ok(_) => Err(reported.expect("a construction that fails should have a report")),
            Err(failed) => Err(reported.unwrap_or_else(|| failed.reported())),
        }
    }
}

/// The mistake in argument `i` of `name(...)`, a class's constructor or a variant with labels,
/// whose fields are `fields`, if any.
fn misplaced(
    name: &dyn fmt::Display,
    fields: &[Symbol],
    i: usize,
    arg: &ast::Arg,
) -> Option<Diagnostic> {
    let Some(field) = fields.get(i) else {
        let start = arg
            .label
            .as_ref()
            .map_or(arg.value.span, |l| l.span)
            .start();
        return Some(
            DiagnosticKind::TooManyArguments {
                class: name.to_string(),
                fields: fields.len(),
                at: Span::new(start, arg.value.span.end()),
            }
            .into(),
        );
    };
    let Some(label) = &arg.label else {
        return Some(
            DiagnosticKind::ArgumentNeedsLabel {
                field: field.to_string(),
                at: arg.value.span,
            }
            .into(),
        );
    };
    if label.name == *field {
        None
    } else if fields.contains(&label.name) {
        Some(
            DiagnosticKind::FieldOutOfOrder {
                field: field.to_string(),
                found: label.name.to_string(),
                fields: fields.iter().map(ToString::to_string).collect(),
                at: label.span,
            }
            .into(),
        )
    } else {
        Some(no_member(
            Definition::Field,
            name.to_string(),
            label,
            fields.iter().map(|field| field.as_str()),
        ))
    }
}

/// Whether the `Display` of a value of type `ty` is the compiler's alone: a number, a `bool`, a
/// `char`, a `string`, an array or an optional. A class or an enum may write its own, and a type
/// parameter is a call through its bounds.
fn generated_display_only(ty: Type) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Array(_)
            | TypeKind::Optional(_)
    )
}

/// Whether `ty.name(..)` takes a range as its argument: the `get` of a `string`, or of an optional
/// `string`, which reports that it may be `None` before it reads the range. A receiver whose type
/// is not known (`None`) reported itself, so its `get` may take one too.
pub(super) fn takes_range(ty: Option<Type>, name: Symbol) -> bool {
    name.as_str() == "get" && ty.is_none_or(|ty| array::innermost(ty) == Type::STRING)
}
