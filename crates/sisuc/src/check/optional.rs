//! The ways to write an optional value: `Some(x)`, `Option.Some(x)`, `Option.None` and
//! `Option<T>.None`. The prelude declares `Option`, but the optional type is built in, so none of
//! these makes an enum value.

use super::alias::Through;
use super::generic::{Declarer, GenericSig, Site, mark, written_args};
use super::mut_args::Callee;
use super::{
    Checked, Checker, DiagnosticKind, Expectation, Origin, Poisoned, optional_of, type_of,
};
use crate::ast;
use crate::diagnostic::{Definition, suggestion};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};

impl Checker<'_> {
    /// `Some(args)`, which `site` writes, or `Option.Some(args)` when `member` is its `Some`:
    /// the call of `Some<T>(x: T) -> T?`, which converts `x` to the optional once. `through` is the
    /// alias that the path names. An alias with no parameter fixes the type of the call. An alias
    /// that takes parameters, the `open` ones, has them bound by the call.
    pub(super) fn some(
        &mut self,
        span: Span,
        site: Site<'_>,
        member: Option<&ast::Ident>,
        args: &[ast::Arg],
        through: Option<&Through>,
    ) -> Checked {
        let checked = self.some_of(span, site, member, args, through);
        if checked.is_err() {
            self.body.memos.failed_some_spans.insert(span);
        }
        checked.map_err(|failed| Poisoned {
            failed_some: true,
            ..failed
        })
    }

    /// `some`, before it records a `Some` that gave an error.
    #[expect(
        clippy::too_many_lines,
        reason = "checks all forms of `Some` and rejects valueless `unit` payloads in one place"
    )]
    fn some_of(
        &mut self,
        span: Span,
        site: Site<'_>,
        member: Option<&ast::Ident>,
        args: &[ast::Arg],
        through: Option<&Through>,
    ) -> Checked {
        // Built only for a diagnostic.
        let path = if let Some(member) = member {
            format_args!("{}.{}", site.name.name, member.name)
        } else {
            format_args!("{}", site.name.name)
        };
        self.refuse_mut(
            args,
            Callee::Construct {
                shown: &path,
                labeled: false,
            },
        );
        let open = through.filter(|t| !t.params.is_empty());
        let labeled = match self.positional_shape(span, &path, 1, args) {
            Ok(labeled) => labeled,
            Err(reported) => {
                if let Some(ty) = closed_alias(through) {
                    return Err(Poisoned::typed(ty, reported));
                }
                let (declared, _, ret) = some_shape(open);
                return Err(self.failed_counted_call(
                    (Some(ret), &declared, &[], &[]),
                    site,
                    reported,
                ));
            }
        };
        // An alias `type M<T> = T?` is `Option` over its parameter: an expected optional fixes
        // the parameter as it fixes the one of `Some`.
        let plain = open.is_none_or(|t| {
            matches!(t.ty.kind(), TypeKind::Optional(p)
                if t.params.len() == 1 && p == Type::intern(TypeKind::Param(t.params[0], 0)))
        });
        let expected_resolved = site.expected.ty().map(|ty| self.resolved(ty));
        let expected_opt = expected_resolved.and_then(|ty| {
            let opt = if matches!(ty.kind(), TypeKind::Optional(_)) {
                ty
            } else {
                self.one_layer(ty)?
            };
            match opt.kind() {
                TypeKind::Optional(payload) => Some((ty, opt, payload)),
                _ => None,
            }
        });
        let (arg, found, list) = self.with_expr_flags(
            |f| f.some_payload = Some((span, args[0].value.span)),
            |c| {
                Ok(match expected_opt {
                    // An expected `T?` or `T? | E` fixes `T`, so a literal in the argument takes
                    // that type: the generic call would type an `if` of integer literals by their
                    // default first.
                    Some((want, opt, payload))
                        if site.written.is_empty() && !want.holds_hole() && plain =>
                    {
                        let e = &args[0].value;
                        let pushed = c.active_write_target(span).is_some_and(|target| {
                            if target.wrap_depth == 0
                                && let Some(inner) = c.table.peel_optional_raw(target.raw_ty)
                                && inner.holds_infer()
                            {
                                c.push_write_target(Some(inner), e.span, target.value_span)
                            } else {
                                c.push_wrapped_write_target(target, e.span)
                            }
                        });
                        let guide = if payload.holds_infer() {
                            c.pick_guide(span).map(|(ty, mode)| {
                                let unwrapped = if matches!(ty.kind(), TypeKind::Optional(_)) {
                                    ty
                                } else {
                                    c.one_layer(ty).unwrap_or(ty)
                                };
                                (e.span, super::payload(unwrapped), mode.inside_container())
                            })
                        } else {
                            None
                        };
                        let checked = c.with_pick_guide(guide, |c| {
                            c.value(e, Expectation::Required(payload, Origin::None))
                        });
                        let checked = mark(c.settled(
                            e,
                            checked,
                            Expectation::Required(payload, Origin::None),
                        ));
                        c.pop_write_target(pushed);
                        (checked, opt, TypeArgs::NONE)
                    }
                    // A member gives its argument `Member`: the payload stays open, as the
                    // argument does.
                    None if matches!(site.expected, Expectation::Member)
                        && site.written.is_empty()
                        && plain =>
                    {
                        let guide = c.pick_guide(span).map(|(ty, mode)| {
                            (
                                args[0].value.span,
                                super::payload(ty),
                                mode.inside_container(),
                            )
                        });
                        let checked = c.with_pick_guide(guide, |c| {
                            c.value(&args[0].value, site.expected.payload())
                        });
                        // The type is read only when the argument holds.
                        let found = type_of(&checked).map_or(Type::NEVER, optional_of);
                        (checked, found, TypeArgs::NONE)
                    }
                    _ => {
                        let (declared, payload, ret) = some_shape(open);
                        let sig = GenericSig {
                            name: site.name,
                            variant: member,
                            declared: &declared,
                            owner: &[],
                            params: &[Some(payload)],
                            ret: Some(ret),
                            bounds: &[],
                            checks: open.map_or(&[], |t| &t.checks),
                            mut_site: None,
                            declarer: Declarer::None,
                        };
                        let written = (site.written, site.angles);
                        let (args, list, found) =
                            c.generic_call(span, &sig, written, args, site.expected)?;
                        let held =
                            open.map_or(Ok(()), |t| c.use_checks_in_call(&t.checks, list, span));
                        let found = c.built_type(found, held, span)?;
                        held.map_err(Poisoned::untyped)?;
                        let arg = (args.into_iter().next())
                            .expect("`Some` should have the one argument it checked");
                        (arg, found, list)
                    }
                })
            },
        )?;
        let arg = match arg {
            Ok(inner)
                if self.table.resolve(inner.ty) == Type::UNIT
                    && let Some((at, if_let)) = self.unlifted(&inner) =>
            {
                Err(Poisoned::untyped(
                    self.no_value(at, super::expr::no_else(if_let)),
                ))
            }
            arg => arg,
        };
        // A mismatched argument is one that failed.
        match (arg, labeled) {
            (Ok(inner), None) => Ok(tir::Expr::new(
                tir::ExprKind::Wrap(Box::new(inner)),
                found,
                span,
            )),
            (arg, labeled) => {
                if self.table.open_at_span(span).is_some() {
                    self.table.forget_open(span);
                }
                let reported = (arg.err().map(|failed| failed.reported()))
                    .or(labeled)
                    .expect("a `Some` that fails should have a failed part");
                if let Some(ty) = closed_alias(through) {
                    return Err(Poisoned::typed(ty, reported));
                }
                let (declared, _, ret) = some_shape(open);
                let written = written_args(site, list.get(), 0);
                Err(self.failed_call(
                    (None, true, reported),
                    (Some(ret), declared.len(), &[], &[]),
                    written,
                ))
            }
        }
    }

    /// `Option.member`, or `Option.member(args)` when `call` gives the arguments and the span of
    /// their parentheses, where `site` writes `Option` with the type argument it may have: the
    /// optional built, or an error.
    pub(super) fn option_path(
        &mut self,
        span: Span,
        site: Site<'_>,
        member: &ast::Ident,
        call: Option<(&[ast::Arg], Span)>,
        through: Option<&Through>,
    ) -> Checked {
        match (member.name, call) {
            (Symbol::SOME, Some((args, _))) => self.some(span, site, Some(member), args, through),
            (Symbol::NONE, None) if let Some(t) = through.filter(|t| !t.params.is_empty()) => {
                let sig = GenericSig {
                    name: site.name,
                    variant: Some(member),
                    declared: &t.params,
                    owner: &[],
                    params: &[],
                    ret: Some(t.ty),
                    bounds: &[],
                    checks: &t.checks,
                    mut_site: None,
                    declarer: Declarer::None,
                };
                let written = (site.written, site.angles);
                let (_, list, found) =
                    self.generic_call(span, &sig, written, &[], site.expected)?;
                let held = self.use_checks_in_call(&t.checks, list, span);
                let found = self.built_type(found, held, span)?;
                held.map_err(Poisoned::untyped)?;
                self.none(span, Expectation::Required(found, Origin::None))
            }
            (Symbol::NONE, None) => {
                let mut expected = site.expected;
                if !site.written.is_empty() {
                    let param = [Symbol::intern("T")];
                    let args = (self.type_args(site.name, &param, site.written, site.angles))
                        .map_err(Poisoned::untyped)?;
                    expected = Expectation::Required(optional_of(args.get()[0]), Origin::None);
                }
                self.none(span, expected)
            }
            (Symbol::SOME | Symbol::NONE, _) => {
                let payload = member.name == Symbol::SOME;
                let (held, at) = match call {
                    Some((args, parens)) => (
                        !args.is_empty() || self.comment_in(&[parens.range()]),
                        parens,
                    ),
                    None => (false, member.span),
                };
                let reported = self.error(DiagnosticKind::VariantForm {
                    path: format!("{}.{}", site.name.name, member.name),
                    payload,
                    held,
                    at,
                });
                self.stray(call.map_or(&[], |(args, _)| args));
                Err(Poisoned::untyped(reported))
            }
            _ => {
                let variants = [("None", Definition::Variant), ("Some", Definition::Variant)];
                let reported = self.error(DiagnosticKind::UnknownVariant {
                    enum_name: site.name.name.to_string(),
                    name: member.name.to_string(),
                    at: member.span,
                    suggestion: suggestion(member.name.as_str(), variants),
                });
                self.stray(call.map_or(&[], |(args, _)| args));
                Err(Poisoned::untyped(reported))
            }
        }
    }
}

/// The type that `through`, an alias with no open parameter, names: it fixes the type of a `Some`
/// through it, whatever the arguments are.
fn closed_alias(through: Option<&Through>) -> Option<Type> {
    through.filter(|t| t.params.is_empty()).map(|t| t.ty)
}

/// The type parameters of `Some`, the type of its payload and its result: the alias's `open`
/// parameters and type, else `T`, `T` and `T?`.
fn some_shape(open: Option<&Through>) -> (Vec<Symbol>, Type, Type) {
    let Some(t) = open else {
        let param = Symbol::intern("T");
        let ty = Type::intern(TypeKind::Param(param, 0));
        return (vec![param], ty, optional_of(ty));
    };
    match t.ty.kind() {
        TypeKind::Optional(payload) => (t.params.clone(), payload, t.ty),
        _ => unreachable!("an alias that builds `Some` should name an optional"),
    }
}
