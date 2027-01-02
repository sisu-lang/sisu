//! Type-checking for `fail`, `?`, and `?.` on results, plus failure conversion checks.

use super::join::{Heading, JoinMember, Place};
use super::unused_names::Owner;
use super::{Checked, Checker, Expectation, Poisoned};
use crate::ast;
use crate::diagnostic::{CannotFailTarget, DiagnosticKind, NoConversionHelp};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, InterfaceId, Type, TypeArgs, TypeKind};

/// How a failure converts from the operand's error type to the enclosing function's error type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Conversion {
    Same,
    Convert(InterfaceId, Type),
}

/// Returned by [`Checker::fail_conversion`] when no conversion rule applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NoConversion;

fn try_arm(
    kind: tir::PatternKind,
    bindings: Vec<tir::LocalId>,
    val: tir::Expr,
    body_ty: Type,
    span: Span,
) -> tir::Arm {
    tir::Arm {
        pattern: tir::Pattern { kind, span },
        bindings,
        guard: None,
        body: tir::Block {
            stmts: Vec::new(),
            value: Some(Box::new(val)),
            ty: body_ty,
        },
        reachable: true,
        made: false,
        cover_arm: None,
        cover_guard_false: None,
        cover_span: None,
        cover_guard_if: None,
    }
}

/// Converts a failure expression according to `conv` on the failure path only.
fn lower_fail_conversion(value: tir::Expr, conv: Conversion, span: Span) -> tir::Expr {
    match conv {
        Conversion::Same => value,
        Conversion::Convert(interface, to) => {
            let from = value.ty;
            tir::Expr::new(
                tir::ExprKind::InterfaceCall {
                    interface,
                    iargs: TypeArgs::intern(&[from, to]),
                    method: 0,
                    types: TypeArgs::NONE,
                    args: vec![value],
                },
                to,
                span,
            )
        }
    }
}

impl Checker<'_> {
    /// Checks whether a failure of type `from` converts to the enclosing error type `to`.
    /// Rule 1 (`from == to`) passes unchanged; rule 3 uses `Convert<to>`.
    pub(super) fn fail_conversion(
        &mut self,
        from: Type,
        to: Type,
    ) -> Result<Conversion, NoConversion> {
        let from = self.table.resolve(from);
        let to = self.table.resolve(to);
        if from == to {
            return Ok(Conversion::Same);
        }
        let iface = self.lang.convert;
        if self.conforms(from, iface, TypeArgs::intern(&[to])) {
            return Ok(Conversion::Convert(iface, to));
        }
        Err(NoConversion)
    }

    /// Lowers `fail value` to `return Err(conv(value))`, typed `never`.
    fn lower_fail(
        &mut self,
        value: tir::Expr,
        conv: Conversion,
        ret: Type,
        span: Span,
    ) -> tir::Expr {
        let Some((result_id, err_variant)) = self.result_variant(Symbol::ERR) else {
            unreachable!("a value of type `Result` should come with the prelude's `Ok` and `Err`")
        };
        let converted = lower_fail_conversion(value, conv, span);
        let err_val = tir::Expr::new(
            tir::ExprKind::Variant {
                id: result_id,
                variant: err_variant,
                args: vec![converted],
            },
            ret,
            span,
        );
        self.body.memos.fail_returns.insert(span);
        tir::Expr::new(
            tir::ExprKind::Return(Some(Box::new(err_val))),
            Type::NEVER,
            span,
        )
    }

    /// Lowers `value?` on a result to `match value { Ok(v) => v, Err(e) => return Err(conv(e)) }`.
    fn lower_try_result(
        &mut self,
        value: tir::Expr,
        conv: Conversion,
        ok: Type,
        err: Type,
        ret: Type,
        span: Span,
    ) -> tir::Expr {
        let (Some((_, ok_variant)), Some((_, err_variant))) = (
            self.result_variant(Symbol::OK),
            self.result_variant(Symbol::ERR),
        ) else {
            unreachable!("a value of type `Result` should come with the prelude's `Ok` and `Err`")
        };
        let ok_bind = self.fresh(ok);
        let err_bind = self.fresh(err);
        let ok_arm = try_arm(
            tir::PatternKind::Variant {
                variant: ok_variant,
                fields: vec![tir::Pattern {
                    kind: tir::PatternKind::Bind(ok_bind),
                    span,
                }],
            },
            vec![ok_bind],
            tir::Expr::new(tir::ExprKind::Local(ok_bind), ok, span),
            ok,
            span,
        );
        let err_local = tir::Expr::new(tir::ExprKind::Local(err_bind), err, span);
        let err_ret = self.lower_fail(err_local, conv, ret, span);
        let err_arm = try_arm(
            tir::PatternKind::Variant {
                variant: err_variant,
                fields: vec![tir::Pattern {
                    kind: tir::PatternKind::Bind(err_bind),
                    span,
                }],
            },
            vec![err_bind],
            err_ret,
            Type::NEVER,
            span,
        );
        self.body.memos.try_matches.insert(span);
        tir::Expr::new(
            tir::ExprKind::Match {
                temp: self.fresh(self.table.resolve(value.ty)),
                scrutinee: Box::new(value),
                arms: vec![ok_arm, err_arm],
                cover: None,
                cover_header: None,
            },
            ok,
            span,
        )
    }

    /// Lowers `value?` on an optional to `match value { Some(v) => v, None => return None }`.
    fn lower_try_optional(
        &mut self,
        value: tir::Expr,
        payload: Type,
        ret: Type,
        span: Span,
    ) -> tir::Expr {
        let bind = self.fresh(payload);
        let some_arm = try_arm(
            tir::PatternKind::Some(Box::new(tir::Pattern {
                kind: tir::PatternKind::Bind(bind),
                span,
            })),
            vec![bind],
            tir::Expr::new(tir::ExprKind::Local(bind), payload, span),
            payload,
            span,
        );
        let none_ret = tir::Expr::new(
            tir::ExprKind::Return(Some(Box::new(tir::Expr::new(
                tir::ExprKind::None,
                ret,
                span,
            )))),
            Type::NEVER,
            span,
        );
        let none_arm = try_arm(
            tir::PatternKind::None,
            Vec::new(),
            none_ret,
            Type::NEVER,
            span,
        );
        self.body.memos.try_matches.insert(span);
        tir::Expr::new(
            tir::ExprKind::Match {
                temp: self.fresh(self.table.resolve(value.ty)),
                scrutinee: Box::new(value),
                arms: vec![some_arm, none_arm],
                cover: None,
                cover_header: None,
            },
            payload,
            span,
        )
    }

    /// Whether `?` on `ty` type-checks in the enclosing function or closure.
    /// Returns true when the return type is `U | F` and `ty`'s error converts to `F`.
    pub(super) fn would_pass_up(&mut self, ty: Type) -> bool {
        let ty = self.table.resolve(ty);
        let Some((_, err)) = self.result_args(ty) else {
            return false;
        };
        let err = self.table.resolve(err);
        if err.holds_infer() {
            return false;
        }
        let Some(raw_ret) = self.body.state.ret else {
            return false;
        };
        let ret = self.table.resolve(raw_ret);
        let Some((_, target_err)) = self.result_args(ret) else {
            return false;
        };
        if self.in_closure() && target_err.holds_infer() {
            return false;
        }
        self.fail_conversion(err, target_err).is_ok()
    }

    /// Describes the enclosing function or closure for `CannotFail`, `QuestionOnOptional`,
    /// `NoConversion`, and `FailMismatch` diagnostics.
    fn fail_target(&self, ret: Type) -> CannotFailTarget {
        if self.in_closure() {
            return CannotFailTarget::AnnotatedClosure {
                ret: self.type_name(ret),
            };
        }
        match self.body.state.owner {
            Some(Owner::Func(id)) => {
                let sig = &self.signatures[id.0];
                let name = sig.name.rsplit('.').next().unwrap_or(&sig.name).to_string();
                let (ret_text, ret_span) = match self.written_ret(id) {
                    Some((span, text)) => (text, Some(span)),
                    None => ("unit".to_string(), None),
                };
                CannotFailTarget::Function {
                    name,
                    ret: ret_text,
                    ret_span,
                }
            }
            _ => CannotFailTarget::AnnotatedClosure {
                ret: self.type_name(ret),
            },
        }
    }

    /// Returns the written return type span of the enclosing function, if any.
    fn enclosing_ret_span(&self) -> Option<(String, String, Option<Span>)> {
        if self.in_closure() {
            return None;
        }
        let Some(Owner::Func(id)) = self.body.state.owner else {
            return None;
        };
        let sig = &self.signatures[id.0];
        let name = sig.name.rsplit('.').next().unwrap_or(&sig.name).to_string();
        let (ret_text, ret_span) = match self.written_ret(id) {
            Some((span, text)) => (text, Some(span)),
            None => ("unit".to_string(), None),
        };
        Some((name, ret_text, ret_span))
    }

    /// Returns a simple source label for `expr` when it is a variable or field path.
    fn operand_label(&self, expr: &ast::Expr) -> Option<String> {
        match expr.kind {
            ast::ExprKind::Name(_) | ast::ExprKind::Field { .. } => {
                let text = self.source.text(expr.span);
                (!text.contains('\n')).then(|| text.to_string())
            }
            _ => None,
        }
    }

    /// Finds a non-generic enum variant of `target` whose single payload has type `from`.
    fn single_payload_variant(
        &self,
        target: Type,
        from: Type,
    ) -> Option<(String, String, Option<String>)> {
        let TypeKind::Enum(id, _) = target.kind() else {
            return None;
        };
        let info = &self.enums[id.0];
        if !info.type_params.is_empty() {
            return None;
        }
        for variant in &info.variants {
            if let [Some(field_ty)] = variant.fields.as_slice()
                && *field_ty == from
            {
                let label = variant
                    .labels
                    .first()
                    .and_then(|l| l.as_ref())
                    .map(ToString::to_string);
                return Some((
                    info.name.name.to_string(),
                    variant.name.name.to_string(),
                    label,
                ));
            }
        }
        None
    }

    /// Whether the program may write `extend From: Convert<To>` for `from`.
    fn can_extend_convert(&self, from: Type) -> bool {
        if self.is_move_only(from) {
            return false;
        }
        match crate::types::nominal(from).map(|(head, _)| head) {
            Some(crate::types::Nominal::Struct(id)) => !self.is_hidden_struct(id),
            Some(crate::types::Nominal::Enum(id)) => !self.is_result(id),
            Some(crate::types::Nominal::Any(_)) | None => false,
        }
    }

    /// Builds the `NoConversion` help according to the diagnostics table priority order.
    fn no_conversion_help(
        &self,
        from: Type,
        to: Type,
        question: bool,
        operand: &ast::Expr,
    ) -> Option<NoConversionHelp> {
        if matches!(from.kind(), TypeKind::Param(..)) {
            return Some(NoConversionHelp::Bound {
                param: self.type_name(from),
                to: self.type_name(to),
            });
        }
        if matches!(to.kind(), TypeKind::Param(..)) {
            return question.then(|| NoConversionHelp::MatchAndFail {
                to: self.type_name(to),
            });
        }
        if !question && to == Type::STRING {
            let expr = self
                .operand_label(operand)
                .unwrap_or_else(|| "e".to_string());
            return Some(NoConversionHelp::ToString { expr });
        }
        if !question
            && let Some((enum_name, variant, label)) = self.single_payload_variant(to, from)
        {
            let expr = self
                .operand_label(operand)
                .unwrap_or_else(|| "e".to_string());
            return Some(NoConversionHelp::Variant {
                enum_name,
                variant,
                label,
                expr,
            });
        }
        if self.can_extend_convert(from) {
            return Some(NoConversionHelp::Extend {
                from: self.type_name(from),
                to: self.type_name(to),
            });
        }
        question.then(|| NoConversionHelp::MatchAndFail {
            to: self.type_name(to),
        })
    }

    /// Type-checks `fail operand`.
    #[expect(
        clippy::too_many_lines,
        reason = "handles poisoned, closure, open join, unification, conversion, and error reporting in one place"
    )]
    pub(super) fn check_fail(&mut self, span: Span, keyword: Span, operand: &ast::Expr) -> Checked {
        self.body.state.exits += 1;
        let never = |reported| Poisoned::typed(Type::NEVER, reported);
        match (self.body.state.ret, self.body.state.infer_returns.is_some()) {
            (None, false) => {
                // Enclosing return type is poisoned: check operand on its own, no extra error.
                drop(self.expr(operand, Expectation::None));
                Err(never(self.proof(keyword)))
            }
            (None, true) => {
                drop(self.expr(operand, Expectation::None));
                let reported = self.error(DiagnosticKind::CannotFail {
                    question: false,
                    at: keyword,
                    target: CannotFailTarget::UnannotatedClosure,
                    err_ty: None,
                    returns_optional: false,
                });
                Err(never(reported))
            }
            (Some(raw_ret), _) => {
                let ret = self.table.resolve(raw_ret);
                if let Some((_, target_err)) = self.result_args(ret) {
                    if self.in_closure() && target_err.holds_infer() {
                        drop(self.expr(operand, Expectation::None));
                        self.table.poison_any(target_err);
                        let reported = self.error(DiagnosticKind::CannotFail {
                            question: false,
                            at: keyword,
                            target: CannotFailTarget::UnannotatedClosure,
                            err_ty: None,
                            returns_optional: false,
                        });
                        return Err(never(reported));
                    }
                    let mut expr = self
                        .expr(operand, Expectation::Member)
                        .map_err(|p| never(p.reported()))?;
                    let mut from = self.table.resolve(expr.ty);
                    if from == Type::NEVER {
                        return Ok(expr);
                    }
                    if self.table.is_open_var(from)
                        && let Some((form, head)) = self.own_join(operand)
                    {
                        let heading = Heading {
                            head,
                            whole: operand.span,
                            returns: None,
                        };
                        let mut slot = Ok(expr);
                        let joined = {
                            let mut members = [JoinMember {
                                value: &mut slot,
                                at: Place::Whole,
                                label: operand.span,
                            }];
                            self.join_form(form, heading, &mut members, Expectation::Member, None)
                                .map_err(|p| never(p.reported()))?
                        };
                        self.unify(from, joined);
                        expr = slot.map_err(|p| never(p.reported()))?;
                        from = self.table.resolve(expr.ty);
                        if from == Type::NEVER {
                            return Ok(expr);
                        }
                    }
                    let conv = if from.holds_infer() {
                        if self.unify(from, target_err) {
                            Ok(Conversion::Same)
                        } else {
                            expr = self
                                .close_open(Ok(expr), Expectation::None)
                                .map_err(|p| never(p.reported()))?;
                            let defaulted = self.table.default_open(self.table.resolve(expr.ty));
                            if defaulted.holds_infer() {
                                let reported = self.report_open_use(operand.span, defaulted);
                                return Err(never(reported));
                            }
                            from = defaulted;
                            self.fail_conversion(from, target_err)
                        }
                    } else {
                        self.fail_conversion(from, target_err)
                    };
                    if let Ok(conv) = conv {
                        Ok(self.lower_fail(expr, conv, ret, span))
                    } else {
                        let is_err = self.conforms(from, self.lang.error, TypeArgs::NONE);
                        let reported = if is_err {
                            let target_info = self.enclosing_ret_span();
                            let help = self.no_conversion_help(from, target_err, false, operand);
                            self.error(DiagnosticKind::NoConversion {
                                question: false,
                                from: self.type_name(from),
                                to: self.type_name(target_err),
                                at: operand.span,
                                ret_span: target_info.as_ref().and_then(|(_, _, s)| *s),
                                ret_info: target_info.map(|(n, r, _)| (n, r)),
                                help,
                            })
                        } else {
                            let (function, ret_text, ret_span) =
                                self.enclosing_ret_span().unwrap_or_else(|| {
                                    ("closure".to_string(), self.type_name(ret), None)
                                });
                            self.error(DiagnosticKind::FailMismatch {
                                function,
                                want: self.type_name(target_err),
                                got: self.type_name(from),
                                at: operand.span,
                                ret: ret_text,
                                ret_span,
                            })
                        };
                        Err(never(reported))
                    }
                } else {
                    let checked = self.expr(operand, Expectation::None);
                    let err_ty = checked
                        .ok()
                        .map(|expr| self.table.resolve(expr.ty))
                        .filter(|&ty| {
                            ty != Type::NEVER
                                && !ty.holds_infer()
                                && self.conforms(ty, self.lang.error, TypeArgs::NONE)
                        })
                        .map(|ty| self.type_name(ty));
                    let reported = self.error(DiagnosticKind::CannotFail {
                        question: false,
                        at: keyword,
                        target: self.fail_target(ret),
                        err_ty,
                        returns_optional: false,
                    });
                    Err(never(reported))
                }
            }
        }
    }

    /// Type-checks `operand?`.
    pub(super) fn check_try(&mut self, span: Span, question: Span, operand: &ast::Expr) -> Checked {
        let scrutinee = self.expr(operand, Expectation::Member);
        self.check_try_of(span, question, operand, scrutinee)
    }

    /// Type-checks `?` applied to an already-checked `scrutinee` (reused by `?.` on a result).
    pub(super) fn check_try_of(
        &mut self,
        span: Span,
        question: Span,
        operand: &ast::Expr,
        scrutinee: Checked,
    ) -> Checked {
        let expr = match scrutinee {
            Ok(expr) => expr,
            Err(poisoned) => {
                let typed = poisoned.ty.map(|ty| {
                    let ty = self.table.resolve(ty);
                    if let Some((ok, _)) = self.result_args(ty) {
                        ok
                    } else if let TypeKind::Optional(payload) = ty.kind() {
                        payload
                    } else {
                        ty
                    }
                });
                return Err(Poisoned::new(typed, poisoned.reported()));
            }
        };
        let op_ty = self.table.resolve(expr.ty);
        if self.table.is_open_any(op_ty) {
            let reported = self.report_open_use(operand.span, op_ty);
            return Err(Poisoned::untyped(reported));
        }
        if let Some((ok, err)) = self.result_args(op_ty) {
            return self.check_try_result(span, question, operand, expr, ok, err);
        }
        if let TypeKind::Optional(payload) = op_ty.kind() {
            return self.check_try_optional(span, question, expr, op_ty, payload);
        }
        let closed_expr = self.close_open(Ok(expr), Expectation::None)?;
        let op_ty = self.table.default_open(self.table.resolve(closed_expr.ty));
        let reported = self.error(DiagnosticKind::QuestionOnPlain {
            found: self.type_name(op_ty),
            at: operand.span,
            question,
        });
        Err(Poisoned::typed(op_ty, reported))
    }

    fn check_try_result(
        &mut self,
        span: Span,
        question: Span,
        operand: &ast::Expr,
        expr: tir::Expr,
        ok: Type,
        err: Type,
    ) -> Checked {
        match (self.body.state.ret, self.body.state.infer_returns.is_some()) {
            (None, false) => Err(Poisoned::typed(ok, self.proof(question))),
            (None, true) => {
                let reported = self.error(DiagnosticKind::CannotFail {
                    question: true,
                    at: question,
                    target: CannotFailTarget::UnannotatedClosure,
                    err_ty: None,
                    returns_optional: false,
                });
                Err(Poisoned::typed(ok, reported))
            }
            (Some(raw_ret), _) => {
                let ret = self.table.resolve(raw_ret);
                if let Some((_, target_err)) = self.result_args(ret) {
                    if self.in_closure() && target_err.holds_infer() {
                        self.table.poison_any(target_err);
                        let reported = self.error(DiagnosticKind::CannotFail {
                            question: true,
                            at: question,
                            target: CannotFailTarget::UnannotatedClosure,
                            err_ty: None,
                            returns_optional: false,
                        });
                        return Err(Poisoned::typed(ok, reported));
                    }
                    let mut expr = expr;
                    let mut err_resolved = self.table.resolve(err);
                    let conv = if err_resolved.holds_infer() {
                        if self.unify(err_resolved, target_err) {
                            Ok(Conversion::Same)
                        } else {
                            expr = self
                                .close_open(Ok(expr), Expectation::None)
                                .map_err(|p| Poisoned::typed(ok, p.reported()))?;
                            let closed_err =
                                self.result_args(expr.ty).map_or(err_resolved, |(_, e)| e);
                            let defaulted = self.table.default_open(self.table.resolve(closed_err));
                            if defaulted.holds_infer() {
                                let reported = self.report_open_use(operand.span, defaulted);
                                return Err(Poisoned::typed(ok, reported));
                            }
                            err_resolved = defaulted;
                            self.fail_conversion(err_resolved, target_err)
                        }
                    } else {
                        self.fail_conversion(err_resolved, target_err)
                    };
                    if let Ok(conv) = conv {
                        Ok(self.lower_try_result(expr, conv, ok, err_resolved, ret, span))
                    } else {
                        let target_info = self.enclosing_ret_span();
                        let help = self.no_conversion_help(err_resolved, target_err, true, operand);
                        let reported = self.error(DiagnosticKind::NoConversion {
                            question: true,
                            from: self.type_name(err_resolved),
                            to: self.type_name(target_err),
                            at: question,
                            ret_span: target_info.as_ref().and_then(|(_, _, s)| *s),
                            ret_info: target_info.map(|(n, r, _)| (n, r)),
                            help,
                        });
                        Err(Poisoned::typed(ok, reported))
                    }
                } else {
                    let err_resolved = self.table.resolve(err);
                    let err_ty = (!err_resolved.holds_infer()
                        && self.conforms(err_resolved, self.lang.error, TypeArgs::NONE))
                    .then(|| self.type_name(err_resolved));
                    if err_resolved.holds_infer() {
                        self.table.poison_any(err_resolved);
                    }
                    let reported = self.error(DiagnosticKind::CannotFail {
                        question: true,
                        at: question,
                        target: self.fail_target(ret),
                        err_ty,
                        returns_optional: matches!(ret.kind(), TypeKind::Optional(_)),
                    });
                    Err(Poisoned::typed(ok, reported))
                }
            }
        }
    }

    fn check_try_optional(
        &mut self,
        span: Span,
        question: Span,
        expr: tir::Expr,
        opt_ty: Type,
        payload: Type,
    ) -> Checked {
        match (self.body.state.ret, self.body.state.infer_returns.is_some()) {
            (None, false) => Err(Poisoned::typed(payload, self.proof(question))),
            (None, true) => {
                let reported = self.error(DiagnosticKind::QuestionOnOptional {
                    found: self.type_name(opt_ty),
                    at: question,
                    target: CannotFailTarget::UnannotatedClosure,
                    returns_result: false,
                });
                Err(Poisoned::typed(payload, reported))
            }
            (Some(raw_ret), _) => {
                let ret = self.table.resolve(raw_ret);
                if matches!(ret.kind(), TypeKind::Optional(_)) {
                    Ok(self.lower_try_optional(expr, payload, ret, span))
                } else {
                    let reported = self.error(DiagnosticKind::QuestionOnOptional {
                        found: self.type_name(opt_ty),
                        at: question,
                        target: self.fail_target(ret),
                        returns_result: self.result_args(ret).is_some(),
                    });
                    Err(Poisoned::typed(payload, reported))
                }
            }
        }
    }
}
