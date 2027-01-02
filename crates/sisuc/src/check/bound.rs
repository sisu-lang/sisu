//! Methods on a type parameter: a call on a value of type `T` names a requirement of the
//! interfaces that `T`'s bounds give, and is an `InterfaceCall` that `mono` resolves.

use super::call::Dot;
use super::generic::{Declarer, GenericSig, Site, mismatched, named_params, written_args};
use super::interface::Required;
use super::member::SafeMethod;
use super::mut_args::{MutParts, MutSite, site_of};
use super::place::CheckedPlace;
use super::reports::Reported;
use super::{Checked, Checker, Poisoned, type_of};
use crate::ast;
use crate::diagnostic::{Definition, DiagnosticKind};
use crate::source::Span;
use crate::tir::{self, Type, TypeArgs};

impl Checker<'_> {
    /// `receiver.method(args)` on a value of type `ty`, a type parameter or an associated type,
    /// which `site` writes: the call of the requirement that its bounds give. `receiver` is
    /// checked from `receiver_expr`, whose place is `parked` when `method_expr` kept it. A
    /// requirement that takes `mut self` writes the place, as `mut_self_call` does; any other
    /// reads it.
    #[expect(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "checks requirements, interface extensions, mut self dispatch, and raw scrutinee in one place"
    )]
    pub(super) fn bound_method(
        &mut self,
        span: Span,
        dot: Dot,
        (receiver, receiver_expr, parked): (Checked, &ast::Expr, Option<CheckedPlace>),
        ty: Type,
        site: Site<'_>,
        args: &[ast::Arg],
        raw_scrutinee: Option<&tir::Expr>,
        safe_method: &mut SafeMethod,
    ) -> Checked {
        let mut found = self.required(ty, site.name.name);
        // Every copyable type parameter has a `Display`, with no bound, so `to_string` is always a
        // call of it. `mono` lowers it for the type argument. Move-only parameters need a bound.
        if found.is_empty() && site.name.name.as_str() == "to_string" && !self.is_move_only(ty) {
            found.push(Required {
                interface: self.lang.display,
                args: TypeArgs::NONE,
                method: 0,
            });
        }
        // Requirements beat interface extensions on a bound or `any I`.
        if found.is_empty() {
            match self.lookup_interface_extension(ty, site.name.name) {
                super::extend::ExtensionLookup::None => {
                    if let Some(reported) =
                        self.missing_extension_fallback(ty, receiver_expr, dot, site.name, span)
                    {
                        self.read_parked(parked, &receiver, receiver_expr);
                        self.labels(args);
                        self.stray(args);
                        return Err(Poisoned::untyped(reported));
                    }
                }
                super::extend::ExtensionLookup::One(hit) => {
                    if !ty.holds_infer() && self.is_move_only(ty) {
                        self.read_parked(parked, &receiver, receiver_expr);
                        self.labels(args);
                        self.stray(args);
                        let reported = self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                            ty: self.type_name(ty),
                            at: span,
                            reason: crate::diagnostic::MoveOnlyReason::ExtendNeedsCopy {
                                param: "Self".to_string(),
                            },
                        });
                        return Err(Poisoned::untyped(reported));
                    }
                    if !self.block_holds(hit.at, hit.stands) {
                        self.read_parked(parked, &receiver, receiver_expr);
                        self.labels(args);
                        self.stray(args);
                        let reported = self.report_extension_bound(
                            hit.at,
                            hit.stands,
                            span,
                            site.name.name.as_str(),
                        );
                        return Err(Poisoned::untyped(reported));
                    }
                    self.deprecated_use(
                        site.name.span,
                        super::attribute::DeprecatedDecl::Func(hit.func),
                    );
                    if self.signatures[hit.func.0].self_mode.is_mut() {
                        return self.mut_self_call_with_owner(
                            span,
                            dot,
                            hit.func,
                            (receiver, receiver_expr, parked),
                            site,
                            args,
                            raw_scrutinee,
                            safe_method,
                            Some(hit.stands),
                        );
                    }
                    self.read_parked_for(parked, &receiver, receiver_expr, safe_method);
                    return self.invoke_with_owner(
                        span,
                        hit.func,
                        Some(receiver),
                        site,
                        args,
                        MutParts::default(),
                        Some(hit.stands),
                    );
                }
                super::extend::ExtensionLookup::Ambiguous(hits) => {
                    self.read_parked(parked, &receiver, receiver_expr);
                    self.labels(args);
                    self.stray(args);
                    let interfaces = hits
                        .iter()
                        .map(|hit| self.bound_text(hit.interface, hit.iargs))
                        .collect();
                    let reported = self.error(DiagnosticKind::Ambiguous {
                        method: site.name.name.to_string(),
                        receiver: self.type_name(ty),
                        interfaces,
                        at: site.name.span,
                        help: None,
                    });
                    return Err(Poisoned::untyped(reported));
                }
            }
        }
        // A rejected block may have given the type the method (see `Checker.rejected_methods`).
        if found.is_empty()
            && let Some(&reported) = self.rejected_methods.get(&site.name.name)
        {
            self.read_parked(parked, &receiver, receiver_expr);
            return self.call_of_rejected_method(site.name, args, reported);
        }
        let picked = match self.pick_required(ty, dot, site, span, &found) {
            Ok(picked) => picked,
            Err(reported) => {
                self.read_parked(parked, &receiver, receiver_expr);
                self.stamp_candidates(&found, args);
                self.labels(args);
                self.stray(args);
                return Err(Poisoned::untyped(reported));
            }
        };
        self.deprecated_use(
            site.name.span,
            super::attribute::DeprecatedDecl::Requirement(picked.interface, picked.method),
        );
        let requirement = &self.interfaces[picked.interface.0].requirements[picked.method];
        if requirement.self_mut.is_none() {
            self.read_parked_for(parked, &receiver, receiver_expr, safe_method);
            return self.requirement_call(
                span,
                picked,
                (receiver, MutParts::default()),
                ty,
                site,
                args,
            );
        }
        let safe = dot == Dot::Safe;
        match self.mut_self_receiver(
            dot,
            (receiver, receiver_expr, parked),
            site.name,
            None,
            raw_scrutinee,
        ) {
            Ok((temp, parts, guard)) => {
                let checked = self.requirement_call(span, picked, (temp, parts), ty, site, args);
                Checker::finish_safe_mut(span, safe, guard, checked, safe_method)
            }
            Err(err) => {
                let (receiver, reported) = *err;
                let receiver = (receiver, MutParts::default());
                let checked = self.requirement_call(span, picked, receiver, ty, site, args);
                match reported {
                    Some(reported) => Err(Poisoned::new(type_of(&checked), reported)),
                    None => checked,
                }
            }
        }
    }

    /// The call at `span` of the requirement `picked` on `receiver`, of type `ty`, which `site`
    /// writes. `parts` are the `mut` parts the receiver starts the call with. The call's own type
    /// arguments are inferred against the requirement, as for a generic method, and the bounds of
    /// the requirement's own parameters are checked.
    fn requirement_call(
        &mut self,
        span: Span,
        picked: Required,
        (receiver, mut parts): (Checked, MutParts),
        ty: Type,
        site: Site<'_>,
        args: &[ast::Arg],
    ) -> Checked {
        let Required {
            interface,
            args: iargs,
            method,
        } = picked;
        let labeled = self.labels(args);
        // The call keeps copies of the requirement while it checks its arguments, as `invoke`
        // does of a function.
        let info = &self.interfaces[interface.0];
        let requirement = &info.requirements[method];
        let (params, ret) = (requirement.params.clone(), requirement.ret);
        // Only a requirement with a `mut` parameter, or a call with a `mut` argument, pays for a
        // site.
        let (muts, names) = site_of(&requirement.modes, &requirement.param_names, args);
        let name = format!("{}.{}", info.name.name, requirement.name.name);
        let mut declared = info.type_params.clone();
        declared.extend_from_slice(&requirement.own);
        let bounds = requirement.bounds.clone();
        let mut owner = vec![ty];
        owner.extend_from_slice(iargs.get());
        Checker::stamp_mut_params(args, &requirement.modes, &mut self.body.memos.mut_values);
        if params.len() != args.len() {
            let callee = Some(self.requirement_signature(requirement, args.len()));
            let reported = self.wrong_count(span, name, params.len(), args, callee);
            return Err(self.failed_counted_call(
                (ret, &declared, &owner, &bounds),
                site,
                reported,
            ));
        }
        let mut_site = MutSite {
            callee: &name,
            muts: &muts,
            names: &names,
        };
        let sig = GenericSig {
            name: site.name,
            variant: None,
            declared: &declared,
            owner: &owner,
            params: &params,
            ret,
            bounds: &bounds,
            checks: &[],
            mut_site: (!muts.is_empty()).then_some(&mut_site),
            declarer: Declarer::None,
        };
        let written = (site.written, site.angles);
        let result = self.generic_call_mut(span, &sig, written, args, site.expected, &mut parts);
        let list = result.as_ref().ok().map(|(_, list, _)| *list);
        let met = (
            site.expected.ty(),
            result.as_ref().ok().and_then(|(_, _, ret)| *ret),
        );
        self.marks(args, &mut parts, &mut_site, (&params, list), met);
        let (checked, list, solved) = result?;
        let (iargs, types) = list.get().split_at(owner.len());
        self.record_type_args(list);
        let (iargs, types) = (TypeArgs::intern(iargs), TypeArgs::intern(types));
        let parts = self.mut_overlaps(parts);
        let failed = labeled.is_some() || checked.iter().any(mismatched);
        // A rejected label leaves the result its type, so a variable in it is reported later;
        // a `mut` argument's binding is not done, so then the result keeps no type.
        let parted = (labeled.is_some() && args.iter().any(|a| a.mut_keyword.is_some()))
            || checked.iter().any(Result::is_err);
        let method =
            u32::try_from(method).expect("an interface should have fewer than 2^32 requirements");
        let call = move |args| tir::ExprKind::InterfaceCall {
            interface,
            iargs,
            method,
            types,
            args,
        };
        match (std::iter::once(receiver).chain(checked).collect(), solved) {
            (Ok(args), Some(solved)) if !failed && parts.is_empty() => {
                Ok(self.spilled(span, solved, args, call))
            }
            (Ok(args), Some(solved)) if !failed => {
                let call = tir::Expr::new(call(args), solved, span);
                Ok(self.mut_call(call, parts))
            }
            (args, solved) => {
                // A failed part, or a label, holds the proof. With neither, the requirement's
                // result is an associated type that has no choice.
                let reported = match (args, labeled) {
                    (Err(poisoned), _) => poisoned.reported(),
                    (Ok(_), Some(reported)) => reported,
                    (Ok(_), None) => self.proof(span), // proof: declaration
                };
                let written = written_args(site, list.get(), owner.len());
                Err(self.failed_call(
                    (solved, parted, reported),
                    (ret, declared.len(), &owner[..], &[]),
                    written,
                ))
            }
        }
    }

    /// Stamps the arguments at a `mut` parameter of any of the `found` candidates. The call
    /// picks none of them. Each argument gets the help of a place.
    fn stamp_candidates(&mut self, found: &[Required], args: &[ast::Arg]) {
        for one in found {
            let modes = &self.interfaces[one.interface.0].requirements[one.method].modes;
            Checker::stamp_mut_params(args, modes, &mut self.body.memos.mut_values);
        }
    }

    /// The requirement among `found`, which the bounds of `ty` give for the method `site` names,
    /// that the call at `span` takes. With none, reports that `ty` has no such method. With
    /// several, the call's context picks (`pick_among`).
    fn pick_required(
        &mut self,
        ty: Type,
        dot: Dot,
        site: Site<'_>,
        span: Span,
        found: &[Required],
    ) -> Result<Required, Reported> {
        let unknown = self.is_unknown(ty);
        match found {
            // A parameter whose closure is too wide, or whose bound failed, is reported already,
            // and unknown: a method that its walk did not reach is no error, and nor is one that
            // it did, whatever the call is.
            _ if unknown => Err(self.proof(span)), // proof: unknown state
            [] => Err(self.no_bound_method(ty, dot, site.name)),
            [one] => Ok(*one),
            _ => {
                if Self::context_failed(site) {
                    return Err(self.proof(span)); // proof: quiet reader
                }
                // A result that is `Error` has its own error.
                let results: Option<Vec<Type>> = (found.iter())
                    .map(|one| self.interfaces[one.interface.0].requirements[one.method].ret)
                    .collect();
                let Some(results) = results else {
                    return Err(self.proof(span)); // proof: declaration
                };
                let written = self.written_list(site)?;
                let rets: Vec<Option<Type>> = (found.iter().zip(results))
                    .map(|(one, ret)| self.requirement_result(ty, one, ret, &written))
                    .collect();
                let interfaces = (found.iter())
                    .map(|one| self.bound_text(one.interface, one.args))
                    .collect();
                let picked = self.pick_among(ty, site, span, &rets, interfaces)?;
                Ok(found[picked])
            }
        }
    }

    /// The type that the requirement `one` returns, `ret` in its own terms, for a call on `ty`
    /// that writes `written` for the requirement's own type parameters. `None` when `ret` names
    /// one that the call leaves to inference: the context cannot tell that candidate apart.
    pub(super) fn requirement_result(
        &self,
        ty: Type,
        one: &Required,
        ret: Type,
        written: &[Type],
    ) -> Option<Type> {
        #[cfg(test)]
        super::reached("requirement_result");
        let own = self.interfaces[one.interface.0].requirements[one.method]
            .own
            .len();
        let mut with = vec![ty];
        with.extend_from_slice(one.args.get());
        let base = with.len();
        let names = named_params(std::iter::once(Some(ret)), base + own);
        if !names[base..].contains(&true) {
            return self.subst(ret, &with);
        }
        if written.len() != own {
            return None;
        }
        with.extend_from_slice(written);
        self.subst(ret, &with)
    }

    /// Reports that the type parameter `ty` has no method `name`: no interface of its bounds
    /// declares one. The help adds the bound, when exactly one interface of the program declares
    /// a method of that name and it takes no type parameters.
    fn no_bound_method(&mut self, ty: Type, dot: Dot, name: &ast::Ident) -> Reported {
        let add = match self.declaring.get(&name.name).map(Vec::as_slice) {
            Some(&[only]) => self.add_bound(ty, only),
            _ => None,
        };
        let d = DiagnosticKind::NoMember {
            owner: self.type_name(dot.owner(ty)),
            kind: Definition::Method,
            name: name.name.to_string(),
            at: name.span,
            suggestion: None,
            add,
            static_call: None,
        };
        self.report_lookup_failure(d.into(), name)
    }
}
