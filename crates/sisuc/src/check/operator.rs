//! Operators: arithmetic, comparison, equality, `is` and `??`.

use super::branch::whole_members;
use super::expr::{fits, if_some, local, open_any, operator, path, takes_unit, typed};
use super::generic::{PickWait, mismatched};
use super::infer::Kind;
use super::interface::Operation;
use super::join::{Heading, JoinForm, JoinMember, Place};
use super::reports::Reported;
use super::{
    Checked, Checker, Expectation, Lowered, Origin, Poisoned, as_optional, beyond_one_layer,
    block_expr, known_type, payload, type_of,
};
use crate::ast::{self, CompareOp, ExprKind};
use crate::diagnostic::{
    Diagnostic, DiagnosticKind, Expected, JoinFormName, NegatedHelp, NoValueCause, OptionalUnwrap,
};
use crate::lang::{self, Dispatch};
use crate::number::{FloatType, IntType, NumberType};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};
use rustc_hash::{FxHashMap, FxHashSet};

/// Result of checking numeric or comparison operands in `Checker::integers`.
struct IntegersOutcome {
    checked: Vec<Checked>,
    ty: Option<Type>,
    mismatched: bool,
    deferred: bool,
}

/// Result of checking `lhs == rhs` or `lhs != rhs` in `Checker::equal_parts`.
struct EqualParts {
    dispatch: Dispatch,
    none: Option<usize>,
    lhs: tir::Expr,
    rhs: tir::Expr,
    deferred: Option<DeferredEqualMeta>,
}

/// Deferred metadata recorded when `equal_parts` defers an open local associated type.
struct DeferredEqualMeta {
    nan_side: Option<DeferredNanSide>,
}

/// Records that a side of a deferred equality is `f32.nan` or `f64.nan`.
#[derive(Clone, Copy)]
pub(super) struct DeferredNanSide {
    nan_ty: FloatType,
}

/// How two settled equality operands align to one concrete type.
#[derive(Clone, Copy)]
enum EqualAlign {
    Same,
    LiftLeft,
    LiftRight,
}

/// Whether `ty` is a function type or an optional wrapping one.
fn is_fn_like(ty: Type) -> bool {
    if matches!(ty.kind(), TypeKind::Function(..)) {
        true
    } else if let TypeKind::Optional(inner) = ty.kind() {
        matches!(inner.kind(), TypeKind::Function(..))
    } else {
        false
    }
}

impl Checker<'_> {
    /// Whether `ty` is a top-level associated type that holds an open local variable.
    fn is_open_local_assoc(&self, ty: Type) -> bool {
        matches!(ty.kind(), TypeKind::Assoc(..)) && self.table.holds_local(ty)
    }

    /// Whether eager pre-deferral sibling unification may run on `(a, b)`. Skips an open variable
    /// beside another open variable or a bare open local associated type.
    fn can_eager_unify_deferred_pair(&self, a: Type, b: Type) -> bool {
        !((self.table.is_open_var(a) && (self.table.is_open_var(b) || self.is_open_local_assoc(b)))
            || (self.table.is_open_var(b) && self.is_open_local_assoc(a)))
    }

    /// Returns the partitioned open-associated-type watch queue for `tys` when at least one watch
    /// holds a local inference variable.
    fn open_local_assoc_watches(&self, tys: &[Type]) -> Option<super::infer::PendingWatches> {
        let pending = self.table.open_assocs_to_watch_slice(tys);
        pending.has_local(&self.table).then_some(pending)
    }

    /// Whether any operand holds an open local associated type in `tys` or inside an unsettled
    /// `own_join` operand such as `[get(Clash(v: n))]`. Collects nested child types into one slice
    /// so `Table::open_assocs_to_watch_slice` shares one visited set (`O(m + k)`).
    fn operands_may_defer_open_local_assoc(
        &self,
        exprs: &[&ast::Expr],
        checked: &mut [Checked],
        tys: &[Type],
    ) -> bool {
        if self.open_local_assoc_watches(tys).is_some() {
            return true;
        }
        let mut nested = Vec::new();
        for ((&expr, slot), &ty) in exprs.iter().zip(checked.iter_mut()).zip(tys) {
            if ty.holds_infer()
                && self.own_join(expr).is_some()
                && let Ok(tir_expr) = slot
            {
                self.collect_own_join_child_types(tir_expr, &mut nested);
            }
        }
        !nested.is_empty() && self.open_local_assoc_watches(&nested).is_some()
    }

    /// Collects resolved associated-type-bearing types from `expr` and its nested value positions.
    fn collect_own_join_child_types(&self, expr: &mut tir::Expr, out: &mut Vec<Type>) {
        crate::conformance::ensure_stack(|| {
            let ty = self.resolved(expr.ty);
            if ty.has_assoc() && ty.holds_infer() {
                out.push(ty);
            }
            super::join::value_positions(expr, &mut |child| {
                self.collect_own_join_child_types(child, out);
            });
        });
    }

    /// Settles one unsettled `own_join` operand in place, unifying its variable with the join type.
    fn settle_own_join_operand(
        &mut self,
        expr: &ast::Expr,
        slot: &mut Checked,
    ) -> Result<(), Reported> {
        let Some(ty) = type_of(slot).map(|ty| self.resolved(ty)) else {
            return Ok(());
        };
        if !ty.holds_infer() {
            return Ok(());
        }
        let Some((form, join_head)) = self.own_join(expr) else {
            return Ok(());
        };
        let mut one = [std::mem::replace(slot, Ok(unit_value(expr.span)))];
        match self.join_operands(form, join_head, (&[expr], &mut one), None, |_, _, _| None) {
            Ok(joined) => {
                self.unify(ty, joined);
                let [value] = one;
                *slot = value.map(|mut value| {
                    value.ty = self.resolved(value.ty);
                    value
                });
                Ok(())
            }
            Err(reported) => {
                let [value] = one;
                *slot = value.and_then(|_| Err(Poisoned::untyped(reported)));
                Err(reported)
            }
        }
    }

    /// Settles each unsettled `own_join` operand before deferral, poisoning open operands on error.
    fn settle_deferred_own_joins(
        &mut self,
        exprs: &[&ast::Expr],
        checked: &mut [Checked],
    ) -> Result<(), Reported> {
        for (expr, slot) in exprs.iter().zip(checked.iter_mut()) {
            if let Err(reported) = self.settle_own_join_operand(expr, slot) {
                self.poison_open(checked);
                return Err(reported);
            }
        }
        Ok(())
    }

    /// The type of unary `-`, its operand, `expected` passed down, and whether it was reported. A
    /// `u8` operand is an error; an `f64` keeps its type, and an `f64?` is checked against `f64`;
    /// any other is checked against `i64`. Unless `expected` is an `i64` or `i64?`, an operand that
    /// is none of the types `-` takes is reported against all of them; a `char` is not, so that its
    /// message keeps the conversion to `i64`.
    #[expect(
        clippy::too_many_lines,
        reason = "each form of the operand, and the join it waits for, reads in one place"
    )]
    pub(super) fn negated(
        &mut self,
        span: Span,
        operand: &ast::Expr,
        expected: Expectation,
    ) -> Result<(Type, (Checked, bool)), Poisoned> {
        // The operand is a member: `-` converts at its top. A `None` expects an `i64`, as in
        // `None + 1`.
        let given = if self.none_written(operand) {
            Expectation::Required(Type::I64, Origin::None)
        } else {
            Expectation::Member
        };
        let guide = expected
            .ty()
            .map(|ty| self.one_layer(ty).unwrap_or(ty))
            .filter(|ty| NEGATABLE.contains(ty))
            .or_else(|| {
                self.pick_guide(span)
                    .map(|(ty, _)| self.one_layer(ty).unwrap_or(ty))
            })
            .map(|ty| (operand.span, ty, super::PickMode::Exact));
        let before = self.diagnostics.mark();
        let checked = self.with_pick_guide(guide, |c| c.value(operand, given));
        // No `-` takes a `unit`, and the operand may have no expected type.
        let checked = self.refuse_unit(operand, checked);
        // An open operand under a required number takes it, and is then checked as a closed one.
        // Any other open operand waits for its type: `-` gives that type, and the check of a `u8`
        // waits with it. An `Any` variable is an integer here, as no other open type has a `-`.
        let mut checked = checked;
        if let Err(reported) = self.join_member_operand(span, "-", operand, &mut checked) {
            return Err(Poisoned::untyped(reported));
        }
        if let Some(ty) = type_of(&checked)
            && (self.table.is_open_var(ty) || self.is_open_local_assoc(ty))
        {
            let open_assoc = self.is_open_local_assoc(ty);
            let number = (!open_assoc)
                .then(|| expected.ty().map(|ty| self.one_layer(ty).unwrap_or(ty)))
                .flatten()
                .filter(|t| t.is_number());
            // The operand of `-(-x)` already waits with the check of its own `-`.
            let negation = matches!(
                operand.kind,
                ExprKind::Unary {
                    op: ast::UnaryOp::Neg,
                    ..
                }
            );
            if let Some(number) = number
                && !negation
                && self.unify_use(ty, number, operand.span).is_ok()
            {
                match &mut checked {
                    Ok(value) => value.ty = number,
                    Err(failed) => failed.ty = Some(number),
                }
            } else if self.table.first_conflict_in(ty).is_some() {
                return Err(Poisoned::untyped(self.proof(span))); // proof: quiet reader after conflict
            } else {
                let ty = if !open_assoc && self.table.default_open(ty) == Type::I64 {
                    if !negation {
                        self.table.negation(ty, span);
                    }
                    ty
                } else if !open_assoc && self.table.default_open(ty) == Type::F64 {
                    ty
                } else if self.table.holds_local(ty) {
                    self.table_state.deferred_ops.push(DeferredOp::Neg {
                        op_span: span,
                        operand_span: operand.span,
                        ty,
                    });
                    ty
                } else {
                    let int = self.table.fresh(Kind::Int, span);
                    self.table.negation(int, span);
                    self.unify(ty, int);
                    int
                };
                let ty = self.close_number(ty, (span, span), expected)?;
                return Ok((ty, (checked, false)));
            }
        }
        // `-` converts at its top, so an operand that is still open in a part, as `-mk()` with
        // `mk<X>() -> [X]`, closes here: E0050 for a call that nothing binds.
        let checked = self.close_open(checked, Expectation::None);
        if let Some(ty) = type_of(&checked).filter(|ty| ty.has_param()) {
            return Err(Poisoned::untyped(self.param_lacks(operand.span, ty, "-")));
        }
        if let Some(int) = type_of(&checked).and_then(Type::int_type)
            && !int.is_signed()
        {
            // A literal's "does not fit" is moot once its negation is an error. That literal is
            // unsigned only because the context wants one, which the negation rejects.
            let literal = matches!(operand.kind, ExprKind::Int { .. });
            if literal {
                // The operator gives a new poisoned value, so no value outlives the cut reports.
                self.diagnostics.drop_since(before);
            }
            let help = if literal {
                NegatedHelp::Range
            } else if expected == Expectation::Member {
                NegatedHelp::None
            } else if int == IntType::U64 {
                if matches!(expected.ty(), None | Some(Type::I64)) {
                    self.source
                        .quote(operand.span)
                        .map_or(NegatedHelp::None, |operand| NegatedHelp::ConvertU64 {
                            operand,
                        })
                } else {
                    NegatedHelp::None
                }
            } else {
                let signed = match expected.ty() {
                    None => Some(IntType::I64),
                    Some(ty) => ty
                        .int_type()
                        .filter(|t| t.is_signed() && t.max() >= int.max()),
                };
                match signed {
                    Some(signed) => {
                        self.source
                            .quote(operand.span)
                            .map_or(NegatedHelp::None, |operand| NegatedHelp::ConvertSigned {
                                operand,
                                signed: signed.name(),
                            })
                    }
                    None => NegatedHelp::None,
                }
            };
            let reported = self.diagnostics.error(DiagnosticKind::NegatedU8 {
                ty: int.name(),
                max: int.max(),
                at: span,
                help,
                use_at: None,
            });
            return Err(Poisoned {
                mismatch: literal,
                ..Poisoned::untyped(reported)
            });
        }
        let want = type_of(&checked)
            .map(payload)
            .filter(|ty| NEGATABLE.contains(ty))
            .unwrap_or(Type::I64);
        if expected.ty().map(|ty| self.table.default_open(payload(ty))) != Some(Type::I64)
            && let Some(got) = type_of(&checked)
                .map(|got| self.normalize_concrete(self.table.default_open(got)))
                .filter(|&got| got != Type::CHAR && !NEGATABLE.contains(&payload(got)))
        {
            let d = self.takes_mismatch(operand.span, Expected::SignedNumber, got);
            let reported = self.diagnostics.error(d);
            return Ok((want, (Err(Poisoned::untyped(reported)), true)));
        }
        let origin = if expected.ty().map(|t| self.table.default_open(t)) == Some(want) {
            expected.origin()
        } else {
            expected.origin_for(Some(want))
        };
        let checked = self.close(operand, checked, Expectation::Required(want, origin));
        Ok((want, checked))
    }

    /// The form and the head of the join that `e` is at its value. `e` is an `if` or `if let` with
    /// an `else`, a `match`, a non-empty array, or a `loop` whose `break`s give a value. It can
    /// also be a block that ends in one of these, or a `dbg` or `Some` of one.
    pub(super) fn own_join(&self, e: &ast::Expr) -> Option<(JoinForm, Span)> {
        if let Some(arg) = self.wrapped_arg(e) {
            return self.own_join(arg);
        }
        match &e.kind {
            ExprKind::If {
                else_block: Some(_),
                ..
            } => Some((JoinForm::If, self.source.head(e.span, "if".len()))),
            ExprKind::Match { .. } => {
                Some((JoinForm::Match, self.source.head(e.span, "match".len())))
            }
            ExprKind::ArrayLit(elements) if !elements.is_empty() => {
                Some((JoinForm::Array, self.source.head(e.span, "[".len())))
            }
            ExprKind::Loop {
                keyword,
                breaks: true,
                ..
            } => Some((JoinForm::Loop, *keyword)),
            ExprKind::Block(block) => super::tail(block).and_then(|tail| self.own_join(tail)),
            _ => None,
        }
    }

    /// Closes `ty`, the open type of the number that an operator at `at` gives. A member keeps it
    /// open. A required number gives it that number, so that a literal check that waits on it is
    /// reported. Any other context closes it as a join does (see `close_join`), and the caller
    /// takes the value to a required type. `whole` is the span of the operands.
    fn close_number(
        &mut self,
        ty: Type,
        (at, whole): (Span, Span),
        expected: Expectation,
    ) -> Result<Type, Poisoned> {
        match expected {
            Expectation::Member => Ok(ty),
            Expectation::Required(want, _)
                if self
                    .unify_use(ty, self.one_layer(want).unwrap_or(want), whole)
                    .is_ok() =>
            {
                Ok(self.table.resolve(ty))
            }
            Expectation::Required(..) => self.close_join(ty, (at, whole), Expectation::None),
            _ => self.close_join(ty, (at, whole), expected),
        }
    }

    /// The join of the operands `es` of the operator at `head`, its token, checked as `values`:
    /// each is a member, so a nested join's members take part. Operands of one closed type join
    /// with no work. A conflict finds each operand's own type (its join alone, open variables at
    /// their defaults) and gives them to `kind`: a report of `kind` is the operator's, in place of
    /// the conflict. Else a required `number` reports each operand that does not convert to it
    /// (Q33). Else the conflict reports at `head` (ADR 0052).
    pub(super) fn join_operands(
        &mut self,
        form: JoinForm,
        head: Span,
        (es, values): (&[&ast::Expr], &mut [Checked]),
        number: Option<(Type, Origin)>,
        kind: impl FnOnce(&mut Self, &mut [Checked], &[Option<Type>]) -> Option<Reported>,
    ) -> Result<Type, Reported> {
        let types: Vec<Option<Type>> = (values.iter())
            .map(|v| v.as_ref().ok().map(|v| self.table.resolve(v.ty)))
            .collect();
        if let [Some(first), rest @ ..] = types.as_slice()
            && !first.holds_infer()
            && rest.iter().all(|ty| *ty == Some(*first))
        {
            return self.valued(values, *first);
        }
        // Operands of one closed number type, open `Int`s, and open `Float`s join as they unify.
        // Never mix a Rule-J closed `Kind::Integer` with a float target or an open `Kind::Float`.
        let closed = |ty: &Option<Type>| ty.is_some_and(Type::is_number);
        let is_open_int = |c: &Self, ty: &Option<Type>| {
            ty.is_some_and(|ty| c.table.is_open_var(ty) && c.table.default_open(ty) == Type::I64)
        };
        let is_open_float =
            |c: &Self, ty: &Option<Type>| ty.is_some_and(|ty| c.table.is_open_float(ty));
        let has_float = types
            .iter()
            .any(|ty| ty.is_some_and(Type::is_float) || is_open_float(self, ty));
        let has_closed_int = has_float
            && types.iter().any(|ty| {
                ty.is_some_and(|ty| {
                    !ty.is_number() && !self.table.is_open_float(ty) && self.table.closed_int(ty)
                })
            });
        if !(has_float && has_closed_int)
            && let Some(Some(target)) =
                (types.iter().find(|ty| closed(ty))).or_else(|| types.first())
            && (types.iter()).all(|ty| {
                (*ty == Some(*target) && closed(ty))
                    || is_open_int(self, ty)
                    || (is_open_float(self, ty) && !target.is_int())
            })
        {
            let target_span = types
                .iter()
                .zip(es)
                .find(|(ty, _)| **ty == Some(*target) && closed(ty))
                .or_else(|| types.iter().zip(es).find(|(ty, _)| **ty == Some(*target)))
                .map_or(head, |(_, e)| e.span);
            for &ty in types.iter().flatten() {
                if ty == *target {
                    continue;
                }
                let unified = self.unify_use(ty, *target, target_span).is_ok();
                debug_assert!(
                    unified,
                    "a numeric variable should unify with a compatible number or numeric variable"
                );
            }
            return self.valued(values, self.table.resolve(*target));
        }
        let spans: Vec<Span> = es.iter().map(|e| e.span).collect();
        let heading = Heading {
            head,
            whole: spans[0].to(spans[spans.len() - 1]),
            returns: None,
        };
        let mut members = whole_members(values, &spans);
        let super::join::JoinOutcome {
            result: joined,
            waiting: parked,
            ..
        } = self.join_form_holding(
            form,
            (heading, |_: &mut Self| None),
            &mut members,
            (Expectation::Member, None),
            true,
        );
        let Some(parked) = parked else {
            let ty = joined.map_err(|failed| failed.reported())?;
            return self.valued(values, ty);
        };
        let own: Vec<Option<Type>> = (values.iter_mut().zip(&spans))
            .map(|(value, &label)| self.member_own_type(value, label))
            .collect();
        if let Some(reported) = kind(self, values, &own) {
            return Err(reported);
        }
        if let Some((ty, origin)) = number {
            let mut members = whole_members(values, &spans);
            let required = Expectation::Required(ty, origin);
            let joined = self.join_form(form, heading, &mut members, required, None);
            return joined.map_err(|failed| failed.reported());
        }
        let reported = joined
            .expect_err("a held conflict should fail its join")
            .reported();
        self.diagnostics.restore(parked);
        Err(reported)
    }

    /// `ty`, the type that the operands `values` join to, or E0043 at a valueless `if` in one of
    /// them when it is `unit`: such an `if` has no value (see `refuse_settled_valueless`).
    fn valued(&mut self, values: &mut [Checked], ty: Type) -> Result<Type, Reported> {
        if self.table.resolve(ty) == Type::UNIT
            && let Some(reported) =
                (values.iter_mut()).find_map(|value| self.refuse_settled_valueless(value))
        {
            return Err(reported);
        }
        Ok(ty)
    }

    /// The own type of the member `value` at `label`: its join alone, open variables at their
    /// defaults. Nothing is bound.
    fn member_own_type(&mut self, value: &mut Checked, label: Span) -> Option<Type> {
        let mut member = [JoinMember {
            value,
            at: Place::Whole,
            label,
        }];
        let ty = self.join_type(&mut member, None, None)?;
        // The variable of a nested `if` is the type its branches bind it to.
        let mark = self.candidate_snapshot();
        self.member_converts(&mut member[0], ty, false);
        let ty = self.table.resolve(ty);
        self.rollback_candidate(mark);
        Some(self.table.default_open(ty))
    }

    /// A comparison chain: every operand is of one number type, or every one a `string`.
    pub(super) fn compare(
        &mut self,
        span: Span,
        operands: &[ast::Expr],
        ops: &[CompareOp],
    ) -> Checked {
        let operands: Vec<_> = operands.iter().collect();
        let op = |i: usize| ops[i.saturating_sub(1)].text();
        // The join reports at the first operator token.
        let gap = Span::new(operands[0].span.end(), operands[1].span.start());
        let head = self.source.token_in_gap(gap, ops[0].text());
        let cover = if ops.len() >= 2 {
            (0..ops.len() - 1)
                .map(|k| {
                    let op_gap = Span::new(operands[k].span.end(), operands[k + 1].span.start());
                    let op_span = self.source.token_in_gap(op_gap, ops[k].text());
                    tir::BranchCover {
                        origin: tir::CoverOrigin::CompareChain,
                        then_span: op_span,
                        then_body: Some(op_span.to(operands[k + 1].span)),
                        else_span: op_span,
                        else_body: Some(operands[k].span.to(op_span)),
                        header_span: Some(operands[k].span.to(operands[k + 1].span)),
                        then_id: None,
                        else_id: None,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let outcome = self.integers(
            &operands,
            (span, head, Expectation::None),
            Operator::Compare,
            (&op, None),
        );
        let operands = outcome.checked.into_iter().collect::<Result<Vec<_>, _>>();
        if outcome.deferred {
            return match operands {
                Ok(operands) => {
                    self.table_state
                        .deferred_ops
                        .push(DeferredOp::Compare { span });
                    Ok(tir::Expr::new(
                        tir::ExprKind::Compare {
                            operands,
                            ops: ops.to_vec(),
                            cover,
                        },
                        Type::BOOL,
                        span,
                    ))
                }
                Err(failed) => Err(Poisoned::typed(Type::BOOL, failed.reported())),
            };
        }
        match (operands, outcome.ty) {
            (Ok(operands), Some(Type::STRING)) if !outcome.mismatched => {
                Ok(self.string_chain(span, operands, ops, &cover))
            }
            (Ok(operands), Some(ty)) if !outcome.mismatched => {
                self.ordered_chain(span, ty, operands, ops, &cover)
            }
            (operands, _) => typed(
                span,
                Type::BOOL,
                outcome.mismatched,
                operands
                    .map(|operands| tir::ExprKind::Compare {
                        operands,
                        ops: ops.to_vec(),
                        cover: Vec::new(),
                    })
                    .map_err(|failed| failed.reported()),
            ),
        }
    }

    /// A comparison chain over `operands` of the type `ty`, a class, an enum or a type parameter
    /// that has `Ord`: a written `less` is a call, and a type parameter's is the `Compare` that
    /// `mono` lowers again for its type argument. A type that has `Ord` only through the poison
    /// of a broken block gives a poisoned expression, with no diagnostic.
    fn ordered_chain(
        &mut self,
        span: Span,
        ty: Type,
        operands: Vec<tir::Expr>,
        ops: &[CompareOp],
        cover: &[tir::BranchCover],
    ) -> Checked {
        // `integers` gives a type with `Ord`, which it has here only through a broken block.
        let Operation::Run(dispatch) = self.operator_dispatch(ty, self.lang.ord, span) else {
            return Err(Poisoned::untyped(self.proof(span))); // proof: declaration
        };
        Ok(self.ordered_chain_with_dispatch(span, ty, dispatch, operands, ops, cover))
    }

    /// Lowers a comparison chain over `operands` using the already-resolved `Ord` `dispatch`.
    fn ordered_chain_with_dispatch(
        &mut self,
        span: Span,
        ty: Type,
        dispatch: Dispatch,
        operands: Vec<tir::Expr>,
        ops: &[CompareOp],
        cover: &[tir::BranchCover],
    ) -> tir::Expr {
        let (stmts, operands) = self.spill(operands);
        let mut cx = lang::Cx {
            locals: &mut self.body.state.locals,
        };
        let kind = lang::ordered(&mut cx, dispatch, ty, operands, ops, span, cover);
        if matches!(dispatch, Dispatch::Method { .. }) {
            let written = Lowered::Operator(self.lang.ord, ops[0].text());
            self.spellings.insert(span, written);
        }
        let node = tir::Expr::new(kind, Type::BOOL, span);
        if stmts.is_empty() {
            node
        } else {
            block_expr(stmts, Some(node), Type::BOOL, span)
        }
    }

    /// Whether comparison operators run the interface `Ord` for the first operand's type `ty`: a
    /// type that has it, or has it through a broken block.
    fn compares_through_ord(&mut self, ty: Type, at: Span) -> bool {
        matches!(
            self.operator_dispatch(ty, self.lang.ord, at),
            Operation::Run(_) | Operation::Poison
        )
    }

    /// `operation`, reading open `Int` or `Integer` variables as `i64` for lookup while keeping
    /// open type arguments only when every numeric alternative gives the same dispatch.
    fn operator_dispatch(&mut self, ty: Type, interface: tir::InterfaceId, at: Span) -> Operation {
        if ty.holds_infer() {
            let closed = self.table.default_open(ty);
            if !closed.holds_infer() {
                let op = self.operation(closed, interface);
                let Operation::Run(dispatch) = op else {
                    return op;
                };
                if self.same_dispatch_for_alternatives(ty, interface, dispatch) {
                    return match dispatch {
                        Dispatch::Generated => Operation::Run(Dispatch::Generated),
                        Dispatch::Method { func, .. } => {
                            if let Some((_, open_types)) = crate::conformance::find(
                                &self.conformances,
                                interface,
                                ty,
                                TypeArgs::NONE,
                            ) {
                                Operation::Run(Dispatch::Method {
                                    func,
                                    types: open_types,
                                })
                            } else {
                                let _ = self.unify_use(ty, closed, at);
                                Operation::Run(dispatch)
                            }
                        }
                    };
                }
                let _ = self.unify_use(ty, closed, at);
                return Operation::Run(dispatch);
            }
        }
        self.operation(ty, interface)
    }

    /// Whether reading each open `Int` (and `Integer` for integer alternatives) root of `ty` as
    /// each non-`i64` active numeric type gives `closed_dispatch`, without mutating the table.
    fn same_dispatch_for_alternatives(
        &mut self,
        ty: Type,
        interface: tir::InterfaceId,
        closed_dispatch: Dispatch,
    ) -> bool {
        let default_ty = self.table.default_open(ty);
        for &alt in NumberType::ACTIVE {
            if alt == NumberType::Int(IntType::I64) {
                continue;
            }
            let alt_ty = self.table.default_open_as(ty, alt);
            if alt_ty == default_ty {
                continue;
            }
            let same = match (closed_dispatch, self.operation(alt_ty, interface)) {
                (Dispatch::Generated, Operation::Run(Dispatch::Generated)) => true,
                (
                    Dispatch::Method { func: a, .. },
                    Operation::Run(Dispatch::Method { func: b, .. }),
                ) => a == b,
                _ => false,
            };
            if !same {
                return false;
            }
        }
        true
    }

    /// `lhs op rhs`. A logic operator holds each side to `bool`. A number operator joins its two
    /// operands as members (see `integers`). A compound operator stands for a compound
    /// assignment, a statement that a rewrite of the operator would break. `op` comes with its
    /// token's span, where the join reports and where arithmetic on a `char` is reported.
    pub(super) fn binary(
        &mut self,
        span: Span,
        (op, op_span): (ast::BinaryOp, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        expected: Expectation,
        (compound, read): (bool, Option<Checked>),
    ) -> Checked {
        if op.is_bitwise() {
            return match op {
                ast::BinaryOp::Shl | ast::BinaryOp::Shr => {
                    self.shift_binary(span, (op, op_span), lhs, rhs, expected, (compound, read))
                }
                ast::BinaryOp::BitAnd | ast::BinaryOp::BitOr | ast::BinaryOp::BitXor => {
                    self.bitwise_binary(span, (op, op_span), lhs, rhs, expected, (compound, read))
                }
                _ => unreachable!("`is_bitwise` covers `&`, `|`, `^`, `<<`, and `>>`"),
            };
        }
        let Some((tir_op, want)) = operator(op) else {
            return self.equal(span, (op == ast::BinaryOp::Ne, op_span), lhs, rhs);
        };
        if want == Type::BOOL {
            let lhs_span = lhs.span;
            let lhs = self.operand(lhs, Expectation::Required(want, Origin::None));
            return self.logical(span, op_span, lhs_span, tir_op, lhs, rhs);
        }
        let operator = if tir_op == tir::BinaryOp::Add {
            Operator::Plus { compound }
        } else {
            Operator::Arithmetic { compound }
        };
        let start = self.diagnostics.len();
        let op_text = op.text();
        let op = |_| op_text;
        let IntegersOutcome {
            checked,
            ty,
            mismatched,
            ..
        } = self.integers(
            &[lhs, rhs],
            (span, op_span, expected),
            operator,
            (&op, read),
        );
        if checked.iter().any(|c| type_of(c) == Some(Type::CHAR)) {
            let reported = self.error(DiagnosticKind::ArithmeticOnChar { at: op_span });
            return Err(Poisoned::untyped(reported));
        }
        let [l, r]: [Checked; 2] = checked
            .try_into()
            .unwrap_or_else(|_| panic!("`integers` should return one result per operand"));
        // Only an untyped operand is a failed part: a typed poisoned one reads as its type.
        // `integers` gives the type that the others decide, if any ("Poisoned members").
        if ty == Some(Type::STRING) {
            self.label_join_literals(start, [lhs, rhs]);
            return self.concat(span, l, r, mismatched);
        }
        let (l, r) = match (l, r) {
            (Ok(l), Ok(r))
                if ty.is_some_and(Type::holds_infer)
                    && tir_op == tir::BinaryOp::Add
                    && !mismatched =>
            {
                let ty = ty.expect("type should be present when `ty.is_some_and` holds");
                // Spill operands that can exit so a later rewrite from `Binary::Add` to `Concat`
                // keeps the same drop safety as `Checker::concat`.
                return Ok(self.spilled(span, ty, vec![l, r], |operands| {
                    let [lhs, rhs]: [tir::Expr; 2] = operands
                        .try_into()
                        .expect("`spilled` should return two operands for binary addition");
                    tir::ExprKind::Binary {
                        op: tir_op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                        cover: None,
                    }
                }));
            }
            pair => pair,
        };
        let kind = l
            .and_then(|l| {
                r.map(|r| tir::ExprKind::Binary {
                    op: tir_op,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                    cover: None,
                })
            })
            .map_err(|failed| failed.reported());
        match ty {
            Some(ty) => typed(span, ty, mismatched, kind),
            // An operand that decides nothing has failed, and so has one that leaves no type.
            None => Err(Poisoned::untyped(kind.expect_err(
                "an operator with no type should have a failed operand",
            ))),
        }
    }

    /// Fails `value`, the check of `operand`, with the report that its own type `got` is not the
    /// type `want` that its operator takes. It converts nothing: an open `value` stays open, and
    /// each variable of it is poisoned.
    fn operand_mismatch(
        &mut self,
        operand: &ast::Expr,
        value: &mut Checked,
        (want, got): (Type, Type),
    ) {
        if let Some(open) = type_of(value) {
            self.table.poison(open);
        }
        let d = self.mismatch(operand.span, Some(operand), want, got, Origin::None);
        *value = Err(Poisoned::untyped(self.diagnostics.error(d)));
    }

    /// The operands of one number operator, its token at `head`, each checked as a member of one
    /// join (ADR 0052); the type they join to, `None` when it is `Error`; and whether a rule of
    /// the operator reported. A `None` expects that number, else `i64`.
    ///
    /// Before the join, each operand of a closed type meets the rules of the operator's kind
    /// (`kind_rules`). A conflict meets them again with each operand's own type. Else under a
    /// required number each operand that does not convert to it is reported (Q33), and else the
    /// conflict reports at `head`.
    ///
    /// Whether `ty` supports `<`, `<=`, `>`, `>=` (strings, diverging `never`, or `Ord`).
    fn is_ordered(&mut self, ty: Type, whole: Span) -> bool {
        ty == Type::STRING || ty == Type::NEVER || self.compares_through_ord(ty, whole)
    }

    /// Arithmetic gives its type open to a member and to a required number, which it meets,
    /// and else closes it as a join does. A comparison closes its type: a `string` and a type
    /// with `Ord` compare, and any other type lacks `<`.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over the operands, so the rules that depend on each other read in one place"
    )]
    fn integers(
        &mut self,
        operands: &[&ast::Expr],
        (expr_span, head, expected): (Span, Span, Expectation),
        operator: Operator,
        (op, read): (&dyn Fn(usize) -> &'static str, Option<Checked>),
    ) -> IntegersOutcome {
        let done = |checked, ty, mismatched| IntegersOutcome {
            checked,
            ty,
            mismatched,
            deferred: false,
        };
        let arithmetic = operator != Operator::Compare;
        let whole =
            (operands.first().zip(operands.last())).map_or(head, |(a, b)| a.span.to(b.span));
        // A compound assignment's conflict reports at its operator: its place does not convert.
        let number = match expected {
            Expectation::Required(ty, origin)
                if arithmetic
                    && !operator.compound()
                    && self.one_layer(ty).unwrap_or(ty).is_number() =>
            {
                Some((self.one_layer(ty).unwrap_or(ty), origin))
            }
            _ => None,
        };
        let (ty, origin) = number.unwrap_or((Type::I64, Origin::None));
        let none = Expectation::Required(ty, origin);
        // Arithmetic of integer literals only, under a required number or with no context, has
        // that number or `i64`. So its operands take it at once, with no `Int` variables
        // (`1 + 1 + 1`). A literal that does not fit the number stays a member, and reports as
        // one does.
        let mut literals = match expected {
            _ if !arithmetic || operator.compound() => None,
            Expectation::None if !self.open_let_value(whole) => Some((Type::I64, Origin::None)),
            Expectation::None => None,
            _ => number,
        };
        if literals.is_some() && !operands.iter().all(|e| self.int_literal(e)) {
            literals = None;
        }
        let required_pick = number.map(|(t, _)| t).or_else(|| match expected {
            Expectation::Required(ty, _)
                if matches!(operator, Operator::Plus { compound: false })
                    && payload(ty) == Type::STRING =>
            {
                Some(Type::STRING)
            }
            _ => None,
        });
        let mut checked =
            self.check_integer_operands(operands, expr_span, required_pick, literals, read, false);
        // A `None` has no number to be. Beside a `char` the operator is the mistake. Beside a
        // `unit` a comparison holds it to `unit`. Beside a `string?` it is one, so that the
        // `string?` is the mistake. Else it meets the operator's number.
        let others: Vec<Type> = (operands.iter().zip(&checked))
            .filter(|(e, _)| !self.none_operand(e))
            .filter_map(|(_, c)| type_of(c))
            .collect();
        let want = if arithmetic && others.contains(&Type::CHAR) {
            Expectation::Member
        } else if !arithmetic && others.contains(&Type::UNIT) {
            Expectation::Required(Type::UNIT, Origin::None)
        } else if let Some(&ty) = others
            .iter()
            .find(|&&t| t != payload(t) && !t.holds_infer())
        {
            Expectation::Required(ty, Origin::None)
        } else {
            none
        };
        for (i, e) in operands.iter().enumerate() {
            if self.none_operand(e) {
                checked[i] = self.value(e, want);
            }
        }
        if arithmetic {
            for (e, c) in operands.iter().zip(&mut checked) {
                *c = self.refuse_unit(e, std::mem::replace(c, Ok(unit_value(e.span))));
            }
        }
        let own: Vec<Option<Type>> = (checked.iter())
            .map(|c| type_of(c).map(|ty| self.resolved(ty)))
            .map(|ty| ty.filter(|ty| !ty.holds_infer()))
            .collect();
        // An untyped operand is left out of the join. The others join, so that a nested join in
        // them settles. Their join types the operator only when one of them states its type
        // ("Poisoned members"): `a + nope` with `a: u8` is `u8`. The untyped operand may have
        // been meant as a `string`, so the rules of the operator's kind wait.
        if let Some(reported) = checked.iter().find_map(untyped) {
            // A `None` that meets no number is the operator's mismatch, as `1 < None` is.
            let none_failed =
                (operands.iter().zip(&checked)).any(|(e, c)| c.is_err() && self.none_operand(e));
            let typed: Vec<usize> = (0..checked.len())
                .filter(|&i| untyped(&checked[i]).is_none())
                .collect();
            let mut joined = None;
            if !typed.is_empty() {
                let es: Vec<&ast::Expr> = typed.iter().map(|&i| operands[i]).collect();
                let mut values: Vec<Checked> = (typed.iter())
                    .map(|&i| std::mem::replace(&mut checked[i], Err(Poisoned::untyped(reported))))
                    .collect();
                // A lone operand that is a join of its own reports as that join.
                let (form, head) = (typed.len() == 1)
                    .then(|| self.own_join(es[0]))
                    .flatten()
                    .unwrap_or_else(|| (operator.join_form(), head));
                // Its report, if any, is a true one.
                joined = (self.join_operands(form, head, (&es, &mut values), None, |_, _, _| None))
                    .ok()
                    .map(|ty| self.table.resolve(ty))
                    .filter(|ty| {
                        (!ty.holds_infer() || self.table.is_open_float(*ty))
                            && typed.iter().enumerate().any(|(pos, &i)| {
                                own[i].is_some()
                                    || type_of(&values[pos])
                                        .is_some_and(|t| self.table.is_open_float(t))
                            })
                    });
                for (&i, value) in typed.iter().zip(values) {
                    checked[i] = value;
                }
            }
            self.poison_open(&checked);
            if !arithmetic {
                // `a < nope` of a `T` with no `Ord` is a mistake whatever `nope` is. An operand
                // that rejected a type inside it is the first mistake.
                let inner =
                    (checked.iter()).any(|c| matches!(c, Err(Poisoned { mismatch: true, .. })));
                if let Some(ty) = joined.filter(|_| !inner)
                    && !self.is_ordered(ty, whole)
                {
                    let d = self.missing_operator(
                        operands[typed[0]].span,
                        ty,
                        op(typed[0]),
                        self.lang.ord,
                    );
                    self.diagnostics.error(d);
                }
                return done(fail_all(checked, reported), None, none_failed);
            }
            if let Some(ty) =
                joined.filter(|ty| operator.takes().contains(&self.table.default_open(*ty)))
            {
                return done(checked, Some(ty), false);
            }
            return done(fail_all(checked, reported), None, none_failed);
        }
        if checked
            .iter()
            .filter_map(type_of)
            .any(|ty| self.table.first_conflict_in(ty).is_some())
        {
            self.poison_open(&checked);
            return done(fail_all(checked, self.proof(head)), None, true); // proof: quiet reader after conflict
        }
        if !arithmetic {
            let mut tys: Vec<Type> = checked
                .iter()
                .filter_map(type_of)
                .map(|ty| self.resolved(ty))
                .collect();
            let may_defer = tys.len() == operands.len()
                && self.operands_may_defer_open_local_assoc(operands, &mut checked, &tys);
            if may_defer {
                if let Err(reported) = self.settle_deferred_own_joins(operands, &mut checked) {
                    return done(fail_all(checked, reported), None, true);
                }
                for (i, slot) in tys.iter_mut().enumerate() {
                    if let Some(ty) = type_of(&checked[i]) {
                        *slot = self.resolved(ty);
                    }
                }
                let has_conflict = operands.iter().any(|e| {
                    self.table
                        .open_at_span(e.span)
                        .is_some_and(|call| self.table.open_entry(call).conflicts())
                });
                if !has_conflict {
                    for i in 0..tys.len().saturating_sub(1) {
                        let a = self.resolved(tys[i]);
                        let b = self.resolved(tys[i + 1]);
                        if self.can_eager_unify_deferred_pair(a, b) {
                            let _ = self.unify_use(a, b, head);
                        }
                    }
                    for (slot, ty) in checked.iter_mut().zip(&mut tys) {
                        *ty = self.resolved(*ty);
                        if let Ok(expr) = slot {
                            expr.ty = *ty;
                        }
                    }
                }
                if !has_conflict
                    && let Some(mut pending) = self.open_local_assoc_watches(&tys)
                    && let Some(watch) = pending.take_next(&self.table)
                {
                    self.defer_compare(
                        watch,
                        DeferredCompare {
                            expr_span,
                            head,
                            first_op: op(1),
                            operand_spans: operands.iter().map(|e| e.span).collect(),
                            operand_tys: tys,
                            pending,
                        },
                    );
                    return IntegersOutcome {
                        checked,
                        ty: Some(Type::BOOL),
                        mismatched: false,
                        deferred: true,
                    };
                }
            }
        }
        if !arithmetic && own.contains(&Some(Type::UNIT)) {
            let (checked, ty, mismatched) = self.units_compared(operands, checked);
            return done(checked, ty, mismatched);
        }
        // The caller reports the operator.
        if arithmetic && on_char(operator, &own) {
            self.poison_open(&checked);
            return done(checked, Some(Type::CHAR), false);
        }
        if self.kind_rules(operands, (&mut checked, &own), operator, op, false) {
            self.poison_open(&checked);
            return done(checked, None, true);
        }
        if arithmetic
            && operands.len() == 2
            && let (Some(mut lt), Some(mut rt)) = (
                type_of(&checked[0]).map(|ty| self.resolved(ty)),
                type_of(&checked[1]).map(|ty| self.resolved(ty)),
            )
            && (self.is_open_local_assoc(lt) || self.is_open_local_assoc(rt))
        {
            if let Err(reported) = self.settle_deferred_own_joins(operands, &mut checked) {
                return done(fail_all(checked, reported), None, true);
            }
            lt = type_of(&checked[0]).map_or(lt, |ty| self.resolved(ty));
            rt = type_of(&checked[1]).map_or(rt, |ty| self.resolved(ty));
            let can_defer = |ty: Type| {
                self.is_open_local_assoc(ty)
                    || self.table.is_open_var(ty)
                    || operator.takes().contains(&ty)
            };
            if !self
                .table
                .open_at_span(operands[0].span)
                .is_some_and(|call| self.table.open_entry(call).conflicts())
                && !self
                    .table
                    .open_at_span(operands[1].span)
                    .is_some_and(|call| self.table.open_entry(call).conflicts())
                && can_defer(lt)
                && can_defer(rt)
            {
                let mut pending = self.table.open_assocs_to_watch(lt, rt);
                if let Some(watch) = pending.take_next(&self.table) {
                    self.defer_binary_op(
                        watch,
                        DeferredBinaryOp {
                            op_span: head,
                            operator,
                            op_text: op(0),
                            lhs_span: operands[0].span,
                            rhs_span: operands[1].span,
                            tys: [lt, rt],
                            pending,
                        },
                    );
                    let result_ty = if operator.compound() || self.is_open_local_assoc(lt) {
                        lt
                    } else {
                        rt
                    };
                    return match self.close_number(result_ty, (head, whole), expected) {
                        Ok(ty) => done(checked, Some(ty), false),
                        Err(failed) => done(fail_all(checked, failed.reported()), None, true),
                    };
                }
            }
        }
        let pre_pick: Vec<Option<Type>> = checked
            .iter()
            .map(|c| type_of(c).map(|t| self.table.pick_type(t)))
            .collect();
        let errors = self.diagnostics.errors();
        let joined = self.join_operands(
            operator.join_form(),
            head,
            (operands, &mut checked),
            number,
            |c, checked, own| {
                // The caller reports the `char` of an operand that a join hid, as `integers` does.
                if arithmetic && on_char(operator, own) {
                    return Some(c.error(DiagnosticKind::ArithmeticOnChar { at: head }));
                }
                (c.kind_rules(operands, (checked, own), operator, op, true)).then(|| c.proof(head)) // proof: kind rule
            },
        );
        let ty = match joined {
            Ok(ty) => self.table.resolve(ty),
            Err(reported) => {
                self.poison_open(&checked);
                return done(fail_all(checked, reported), None, true);
            }
        };
        // `mk() + mk()` is a number, as `1 + 1` is. An open `Any` local stays open so a later
        // `string` or `f64` use settles it (`finish_deferred_ops` checks it and lowers `+`).
        // A comparison keeps an open `Any` open so it reports E0050 below instead of `i64`.
        let open_assoc = self.is_open_local_assoc(ty);
        let ty = if arithmetic
            && (open_assoc
                || (matches!(ty.kind(), TypeKind::Infer(_))
                    && !self.table.default_open(ty).is_number()))
        {
            if self.table.holds_local(ty) {
                self.table_state.deferred_ops.push(DeferredOp::Binary {
                    op_span: head,
                    operator,
                    lhs_span: operands[0].span,
                    ty,
                });
                ty
            } else {
                let int = self.table.fresh(Kind::Int, head);
                if self.unify(ty, int) {
                    self.table.resolve(ty)
                } else {
                    ty
                }
            }
        } else {
            ty
        };
        if arithmetic {
            let closed = self.normalize_concrete(self.table.default_open(ty));
            // A shape that no number has is the mistake, whatever its open parts are.
            if !open_assoc
                && !matches!(closed.kind(), TypeKind::Infer(_))
                && !operator.takes().contains(&closed)
            {
                // `u8? + u8?`: the joined type is the mistake, at each operand of that type
                // alone. A `1` beside an `i64?` is no mistake.
                let own: Vec<Option<Type>> = (checked.iter())
                    .map(|value| match value {
                        Ok(tir::Expr {
                            kind: tir::ExprKind::Wrap(inner),
                            ..
                        }) => self.normalize_concrete(self.table.default_open(inner.ty)),
                        _ => closed,
                    })
                    .map(Some)
                    .collect();
                // A failed operand has reported: the others are no mistake of their own.
                if !self.kind_rules(operands, (&mut checked, &own), operator, op, true)
                    && checked.iter().all(Result::is_ok)
                {
                    let d = self.takes_mismatch(operands[0].span, operator.expected(), closed);
                    let reported = self.diagnostics.error(d);
                    checked[0] = Err(Poisoned::untyped(reported));
                }
                return done(checked, None, true);
            }
            return match self.close_number(ty, (head, whole), expected) {
                Ok(ty) => done(checked, Some(ty), false),
                Err(failed) => done(fail_all(checked, failed.reported()), None, true),
            };
        }
        let closed =
            self.with_open_let(None, |c| c.close_join(ty, (head, whole), Expectation::None));
        let ty = match closed {
            Ok(ty) => ty,
            Err(failed) => return done(fail_all(checked, failed.reported()), None, true),
        };
        if self.table.default_open(ty).holds_infer() {
            let at = (0..operands.len())
                .find(|&i| {
                    type_of(&checked[i]).is_some_and(|t| self.table.default_open(t).holds_infer())
                })
                .unwrap_or(0);
            let reported = self.report_open_use(operands[at].span, ty);
            return done(fail_all(checked, reported), None, true);
        }
        if self.is_ordered(ty, whole) {
            return done(checked, Some(ty), false);
        }
        // A member that the join could not close, as `[300]` beside a `[u8]`, is the first
        // mistake: the operator's is not reported.
        if self.diagnostics.errors() > errors {
            return done(checked, None, true);
        }
        // The operand of the joined type lacks the operator: `a < Some(a)` gives `T?`.
        let ty_open = self.normalize_concrete(self.table.default_open(ty));
        let at = (0..own.len())
            .find(|&i| own[i] == Some(ty))
            .or_else(|| (0..pre_pick.len()).find(|&i| pre_pick[i] == Some(ty_open)))
            .unwrap_or(0);
        let ord = self.lang.ord;
        let d = self.missing_operator(operands[at].span, ty_open, op(at), ord);
        let reported = self.diagnostics.error(d);
        checked[at] = Err(Poisoned::untyped(reported));
        done(checked, None, true)
    }

    /// Returns the expectation for operand `e` beside `beside` (or `required_pick` for bitwise
    /// `~` operands so `bit_not` suppresses `!` help when an integer is expected).
    fn operand_expectation(
        &self,
        e: &ast::Expr,
        beside: Option<Type>,
        required_pick: Option<Type>,
        bitwise: bool,
    ) -> Expectation {
        if bitwise
            && matches!(
                e.kind,
                ExprKind::Unary {
                    op: ast::UnaryOp::BitNot,
                    ..
                }
            )
            && let Some(int_ty) = beside
                .or(required_pick)
                .map(|ty| self.table.resolve(ty))
                .filter(|&t| self.table.default_open(t).is_int())
        {
            return Expectation::Required(int_ty, Origin::None);
        }
        self.beside_closed(e, beside)
    }

    /// Checks the operands of `integers` left to right when no operand waits for a context pick.
    fn check_plain_operands(
        &mut self,
        operands: &[&ast::Expr],
        required_pick: Option<Type>,
        literals: Option<(Type, Origin)>,
        mut read: Option<Checked>,
        bitwise: bool,
    ) -> Vec<Checked> {
        let mut checked: Vec<Checked> = Vec::with_capacity(operands.len());
        for e in operands {
            // The place of a compound assignment is read once, before its value.
            if let Some(read) = read.take() {
                checked.push(read);
                continue;
            }
            checked.push(if !bitwise && self.none_operand(e) {
                Ok(unit_value(e.span)) // replaced below
            } else {
                let expected = match (literals, &e.kind) {
                    (Some((ty, _)), ExprKind::Int { .. }) => self.beside_closed(e, Some(ty)),
                    (Some((ty, origin)), ExprKind::Binary { .. }) => {
                        Expectation::Required(ty, origin)
                    }
                    _ => self.operand_expectation(
                        e,
                        checked.first().and_then(type_of),
                        required_pick,
                        bitwise,
                    ),
                };
                self.value(e, expected)
            });
        }
        checked
    }

    /// Checks the operands of `integers`, deferring operands that wait for a context pick.
    fn check_integer_operands(
        &mut self,
        operands: &[&ast::Expr],
        expr_span: Span,
        required_pick: Option<Type>,
        literals: Option<(Type, Origin)>,
        mut read: Option<Checked>,
        bitwise: bool,
    ) -> Vec<Checked> {
        if self.ambiguous_methods.is_empty() || literals.is_some() {
            return self.check_plain_operands(operands, required_pick, literals, read, bitwise);
        }
        self.ranked(|c| {
            let mut slots: Vec<Option<Checked>> = (0..operands.len()).map(|_| None).collect();
            let mut early_indices: Vec<usize> = Vec::new();
            let mut self_settling: Vec<usize> = Vec::new();
            let mut pure_waiting: Vec<usize> = Vec::new();
            let mut first_ty: Option<Type> = None;
            for (i, &e) in operands.iter().enumerate() {
                if i == 0
                    && let Some(read) = read.take()
                {
                    first_ty = type_of(&read);
                    slots[i] = Some(read);
                    early_indices.push(i);
                    continue;
                }
                if !bitwise && c.none_operand(e) {
                    slots[i] = Some(Ok(unit_value(e.span)));
                    continue;
                }
                match c.pick_wait(e) {
                    PickWait::SelfSettling => {
                        self_settling.push(i);
                        continue;
                    }
                    PickWait::PureWaiting => {
                        pure_waiting.push(i);
                        continue;
                    }
                    PickWait::Ready => {}
                }
                let expected = c.operand_expectation(e, first_ty, required_pick, bitwise);
                let val = c.value(e, expected);
                if first_ty.is_none() {
                    first_ty = type_of(&val);
                }
                slots[i] = Some(val);
                early_indices.push(i);
            }
            for group in [self_settling, pure_waiting] {
                if group.is_empty() {
                    continue;
                }
                let pick_ty = if let Some(ty) = required_pick {
                    Some(ty)
                } else {
                    let early = if early_indices.is_empty() {
                        None
                    } else {
                        let mut values: Vec<Checked> = early_indices
                            .iter()
                            .map(|&i| slots[i].take().expect("an early operand should be checked"))
                            .collect();
                        let spans: Vec<Span> =
                            early_indices.iter().map(|&i| operands[i].span).collect();
                        let mut members = whole_members(&mut values, &spans);
                        let picked = c.pick_type_from_members(&mut members);
                        for (&i, val) in early_indices.iter().zip(values) {
                            slots[i] = Some(val);
                        }
                        picked
                    };
                    let outer = c.pick_guide(expr_span).map(|(ty, _)| payload(ty));
                    match early {
                        Some((raw, closed)) if !raw.holds_infer() => closed.or(outer),
                        Some((_, closed)) => outer.or(closed),
                        None => outer,
                    }
                };
                for &i in &group {
                    let e = operands[i];
                    slots[i] = Some(c.with_pick_guide(
                        pick_ty.map(|ty| (e.span, ty, super::PickMode::Exact)),
                        |c| c.value(e, Expectation::Member),
                    ));
                }
                early_indices.extend(group);
            }
            slots
                .into_iter()
                .map(|slot| slot.expect("each operand should be checked"))
                .collect()
        })
    }

    /// The expectation of the operand `e` beside an operand of type `beside`. An integer literal
    /// beside a closed number type takes that type: it needs no `Int` variable. It is checked as
    /// a literal written for that type, which reports one that does not fit, as the join would.
    /// Any other operand is a member.
    fn beside_closed(&self, e: &ast::Expr, beside: Option<Type>) -> Expectation {
        match beside.map(|ty| self.table.resolve(ty)) {
            Some(ty) if ty.is_number() && matches!(e.kind, ExprKind::Int { .. }) => {
                Expectation::Required(ty, Origin::None)
            }
            _ => Expectation::Member,
        }
    }

    /// Whether `e` is a `None`, or a block whose value is one: it waits for the operator's
    /// number, as `1 + None` does.
    fn none_operand(&self, e: &ast::Expr) -> bool {
        match &e.kind {
            ExprKind::Block(block) => super::tail(block).is_some_and(|e| self.none_operand(e)),
            _ => self.none_written(e),
        }
    }

    /// Poisons each open variable of `checked` after its operator failed, so that no E0050
    /// follows the report.
    fn poison_open(&mut self, checked: &[Checked]) {
        for ty in checked.iter().filter_map(type_of) {
            if self.table.resolve(ty).holds_infer() {
                self.table.poison(ty);
            }
        }
    }

    /// The rules of the kind of `operator` on the operands `operands`, checked as `checked`.
    /// `own` is the type of each that the rules read (`None` for one they leave). An operand that
    /// a rule reports fails. Whether a rule reported. In `conflict`, the operands did not join.
    /// - Arithmetic on a type parameter lacks the operator.
    /// - `+` with a `string`: each operand of another type is reported against `string`.
    /// - A `char` beside a number in a comparison: the number is reported against `char`.
    /// - Arithmetic on a type it does not take: the operator's expected type category.
    /// - A `X?` of a type `X` that the operator takes: "expected `X`".
    /// - In a conflict of a comparison, a type parameter beside another type: E0047.
    #[expect(
        clippy::too_many_lines,
        reason = "each operator kind rule checks in one pass over the operands"
    )]
    fn kind_rules(
        &mut self,
        operands: &[&ast::Expr],
        (checked, own): (&mut [Checked], &[Option<Type>]),
        operator: Operator,
        op: &dyn Fn(usize) -> &'static str,
        conflict: bool,
    ) -> bool {
        let arithmetic = operator != Operator::Compare;
        let typed = |i: usize| own[i].filter(|&ty| ty != Type::NEVER);
        if arithmetic
            && let Some(i) = (0..own.len()).find(|&i| typed(i).is_some_and(Type::has_param))
        {
            let ty = own[i].expect("the operand should be typed");
            checked[i] = Err(Poisoned::untyped(self.param_lacks(
                operands[i].span,
                ty,
                op(i),
            )));
            return true;
        }
        let mut reported = false;
        if matches!(operator, Operator::Plus { .. }) && own.contains(&Some(Type::STRING)) {
            // A compound assignment's number place does not convert: its value is the mistake.
            let number = |t: Type| payload(t).is_number();
            if let Some(place) = typed(0).filter(|&t| operator.compound() && number(t)) {
                self.operand_mismatch(operands[1], &mut checked[1], (place, Type::STRING));
                return true;
            }
            // A place that `+=` does not take is the mistake, as `x -= 1` with a `bool` `x` is.
            if let Some(place) =
                typed(0).filter(|&t| operator.compound() && payload(t) != Type::STRING)
            {
                let d = self.takes_mismatch(operands[0].span, operator.expected(), place);
                checked[0] = Err(Poisoned::untyped(self.diagnostics.error(d)));
                return true;
            }
            let start = self.diagnostics.len();
            for i in 0..own.len() {
                if let Some(got) = typed(i).filter(|&t| t != Type::STRING) {
                    let beside = own
                        .iter()
                        .enumerate()
                        .find_map(|(k, &t)| t.filter(|_| k != i));
                    let d = self.concat_mismatch(
                        operands[i],
                        got,
                        operands,
                        operator.compound(),
                        beside,
                    );
                    checked[i] = Err(Poisoned::untyped(self.diagnostics.error(d)));
                    reported = true;
                }
            }
            if let [lhs, rhs] = operands {
                self.label_join_literals(start, [lhs, rhs]);
            }
            return reported;
        }
        let number = Type::is_number;
        if !arithmetic && own.contains(&Some(Type::CHAR)) {
            let numbers: Vec<bool> = (0..own.len())
                .map(|i| {
                    typed(i).is_some_and(number)
                        || type_of(&checked[i]).is_some_and(|t| number(self.table.pick_type(t)))
                })
                .collect();
            if let Some(i) = numbers.iter().position(|&n| n) {
                // The first number is the mistake; the others fail with it.
                let reported = self.reject_leader(operands[i], &mut checked[i], Type::CHAR);
                for (k, &is_num) in numbers.iter().enumerate() {
                    if k != i && is_num {
                        checked[k] = Err(Poisoned::untyped(reported));
                    }
                }
                return true;
            }
        }
        for i in 0..own.len() {
            let Some(got) = typed(i) else { continue };
            let taken = operator.takes().contains(&payload(got));
            // A `None` beside a `X?` is not the mistake.
            if got != payload(got) && taken && !self.none_operand(operands[i]) {
                self.operand_mismatch(operands[i], &mut checked[i], (payload(got), got));
                reported = true;
            } else if arithmetic && !taken && !reported {
                let d = self.takes_mismatch(operands[i].span, operator.expected(), got);
                checked[i] = Err(Poisoned::untyped(self.diagnostics.error(d)));
                reported = true;
            }
        }
        if reported || !conflict || arithmetic {
            return reported;
        }
        // A type parameter beside another type cannot be compared, whatever its bounds.
        let pair = (own.iter().enumerate()).find_map(|(k, &a)| {
            let a = a?;
            (own[k + 1..].iter().enumerate()).find_map(|(j, &b)| {
                let b = b?;
                (a != b && (a.has_param() || b.has_param())).then_some((k, k + 1 + j, a, b))
            })
        });
        let Some((k, j, left, right)) = pair else {
            return false;
        };
        let kind = DiagnosticKind::CannotCompare {
            left: self.type_name(left),
            right: self.type_name(right),
            at: operands[k].span.to(operands[j].span),
            functions: matches!(left.kind(), TypeKind::Function(..))
                && matches!(right.kind(), TypeKind::Function(..)),
        };
        let reported = self.diagnostics.error(kind);
        checked[k] = Err(Poisoned::untyped(reported));
        checked[j] = Err(Poisoned::untyped(reported));
        true
    }

    /// The operands of a comparison, checked as `checked`, one of which is a `unit`. An operand
    /// that is a join of its own (`own_join`) and is still open settles first: its leaves meet each
    /// other, so it has a type. An open operand, such as `[]`, is checked against `unit`. Beside an
    /// operand of a type that takes no `unit`, each `unit` operand has no value to compare:
    /// E0043. Otherwise each operand of another type, such as `unit?`, is reported against `unit`.
    fn units_compared(
        &mut self,
        operands: &[&ast::Expr],
        checked: Vec<Checked>,
    ) -> (Vec<Checked>, Option<Type>, bool) {
        let unit = Expectation::Required(Type::UNIT, Origin::None);
        let mut mismatched = false;
        let mut checked = checked;
        for (e, c) in operands.iter().zip(&mut checked) {
            let _ = self.settle_own_join_operand(e, c);
        }
        let mut opened = Vec::with_capacity(checked.len());
        for (e, c) in operands.iter().zip(checked) {
            let open = type_of(&c)
                .map(|ty| self.table.resolve(ty))
                .filter(|ty| ty.holds_infer());
            opened.push(match open {
                Some(ty) if self.unify(ty, Type::UNIT) => c.map(|mut value| {
                    value.ty = Type::UNIT;
                    value
                }),
                // A number literal is its default type: `g() < 1` compares an `i64`.
                Some(ty) if !self.table.default_open(ty).holds_infer() => {
                    let closed = self.close_join(ty, (e.span, e.span), Expectation::None);
                    c.and_then(|mut value| {
                        value.ty = closed?;
                        Ok(value)
                    })
                }
                Some(_) => {
                    let (operand, m) = self.close(e, c, unit);
                    mismatched |= m;
                    operand
                }
                None => c,
            });
        }
        let mut checked = opened;
        let other =
            (checked.iter().filter_map(type_of)).find(|&ty| !takes_unit(ty) && ty != Type::NEVER);
        if other.is_some() {
            for (e, c) in operands.iter().zip(&mut checked) {
                if type_of(c) == Some(Type::UNIT) {
                    let cause = self.no_value_cause(e, c.as_ref().ok(), (Type::UNIT, other), false);
                    *c = Err(Poisoned::untyped(self.no_value(e.span, cause)));
                }
            }
            return (checked, None, false);
        }
        let mut held = Vec::with_capacity(checked.len());
        for (e, c) in operands.iter().zip(checked) {
            let misfit = type_of(&c).is_some_and(|ty| ty != Type::UNIT && ty != Type::NEVER);
            let c = if misfit {
                let (operand, m) = self.close(e, c, unit);
                mismatched |= m;
                operand
            } else {
                c
            };
            held.push(c);
        }
        if let Err(reported) = self.valued(&mut held, Type::UNIT) {
            return (fail_all(held, reported), None, true);
        }
        (held, Some(Type::UNIT), mismatched)
    }

    /// The operand `e`, checked as `checked`, reported against `ty`, the type of a later operand,
    /// and dropped to `Error`. Gives the proof of that report, or of the one that failed `e`.
    fn reject_leader(&mut self, e: &ast::Expr, checked: &mut Checked, ty: Type) -> Reported {
        let reported = match known_type(checked) {
            Ok(found) => {
                // An open number shows as its default: `'a' < 1` finds an `i64`.
                let found = self.table.default_open(found);
                let d = self.mismatch(e.span, Some(e), ty, found, Origin::None);
                self.diagnostics.error(d)
            }
            Err(reported) => reported,
        };
        *checked = Err(Poisoned::untyped(reported));
        reported
    }

    /// `lhs && rhs` or `lhs || rhs`, its `lhs` already checked against `bool`.
    fn logical(
        &mut self,
        span: Span,
        op_span: Span,
        lhs_span: Span,
        op: tir::BinaryOp,
        (l, l_mismatched): (Checked, bool),
        rhs: &ast::Expr,
    ) -> Checked {
        let expected = Expectation::or_poisoned(type_of(&l).and(Some(Type::BOOL)), Origin::None);
        let checked = self.value(rhs, expected);
        let (r, r_mismatched) = self.settled(rhs, checked, expected);
        let origin = if op == tir::BinaryOp::And {
            tir::CoverOrigin::LogicalAnd
        } else {
            tir::CoverOrigin::LogicalOr
        };
        let rhs_span = rhs.span;
        let kind = l
            .and_then(|l| {
                r.map(|r| tir::ExprKind::Binary {
                    op,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                    cover: Some(Box::new(tir::BranchCover {
                        origin,
                        then_span: op_span,
                        then_body: Some(rhs_span),
                        else_span: op_span,
                        else_body: Some(lhs_span.to(op_span)),
                        header_span: Some(lhs_span.to(op_span)),
                        then_id: None,
                        else_id: None,
                    })),
                })
            })
            .map_err(|failed| failed.reported());
        typed(span, Type::BOOL, l_mismatched || r_mismatched, kind)
    }

    /// "expected `want`, found `got`" at `at`: the kind of type an operator takes, `got` not among
    /// them.
    pub(super) fn takes_mismatch(&self, at: Span, want: Expected, got: Type) -> Diagnostic {
        DiagnosticKind::Mismatch {
            want,
            got: self.open_name(got),
            at,
            origin: None,
            fix: None,
            optional_unwrap: OptionalUnwrap::None,
            layers: false,
            same_iterator_name: false,
        }
        .into()
    }

    /// Checks a 2-operand comparison inside `assert`, returning `AssertKind::Compare` without
    /// emitting `W0015` on optional comparisons.
    pub(super) fn compare_for_assert(
        &mut self,
        span: Span,
        operands: &[ast::Expr],
        ops: &[CompareOp],
    ) -> Result<tir::AssertKind, Poisoned> {
        let [lhs_ast, rhs_ast] = operands else {
            unreachable!("`assert_call` should pass two operands to `compare_for_assert`")
        };
        let op = ops[0];
        let refs = [lhs_ast, rhs_ast];
        let op_text = |_: usize| op.text();
        let head = operator_head(&self.source, [lhs_ast.span, rhs_ast.span], op.text());
        let outcome = self.integers(
            &refs,
            (span, head, Expectation::None),
            Operator::Compare,
            (&op_text, None),
        );
        let operands = outcome
            .checked
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|failed| Poisoned::typed(Type::BOOL, failed.reported()))?;
        if outcome.deferred {
            let [lhs, rhs]: [tir::Expr; 2] = operands
                .try_into()
                .expect("`compare_for_assert` should check two operands");
            let assert_op = match op {
                CompareOp::Lt => tir::AssertCompareOp::Lt,
                CompareOp::Le => tir::AssertCompareOp::Le,
                CompareOp::Gt => tir::AssertCompareOp::Gt,
                CompareOp::Ge => tir::AssertCompareOp::Ge,
            };
            self.table_state
                .deferred_ops
                .push(DeferredOp::AssertCompare {
                    cond_span: span,
                    lhs_span: lhs.span,
                    rhs_span: rhs.span,
                    op,
                });
            return Ok(tir::AssertKind::Compare {
                op: assert_op,
                dispatch: tir::AssertCompareDispatch::Generated,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            });
        }
        let Some(ty) = outcome.ty.filter(|_| !outcome.mismatched) else {
            return Err(Poisoned::typed(Type::BOOL, self.proof(span))); // proof: mismatch reported by `integers`
        };
        let resolved_ty = self.table.resolve(ty);
        if self.is_move_only(resolved_ty) {
            return self
                .ordered_chain(span, ty, operands, ops, &[])
                .map(|expr| tir::AssertKind::Bool(Box::new(expr)));
        }
        let dispatch = if ty == Type::STRING {
            tir::AssertCompareDispatch::Generated
        } else {
            let Operation::Run(dispatch) = self.operator_dispatch(ty, self.lang.ord, span) else {
                return Err(Poisoned::untyped(self.proof(span))); // proof: declaration
            };
            match dispatch {
                Dispatch::Generated => tir::AssertCompareDispatch::Generated,
                Dispatch::Method { func, types } => {
                    let written = Lowered::Operator(self.lang.ord, op.text());
                    self.spellings.insert(span, written);
                    tir::AssertCompareDispatch::Method { func, types }
                }
            }
        };
        let [lhs, rhs]: [tir::Expr; 2] = operands
            .try_into()
            .expect("`compare_for_assert` should check two operands");
        let assert_op = match op {
            CompareOp::Lt => tir::AssertCompareOp::Lt,
            CompareOp::Le => tir::AssertCompareOp::Le,
            CompareOp::Gt => tir::AssertCompareOp::Gt,
            CompareOp::Ge => tir::AssertCompareOp::Ge,
        };
        self.dbg_shown.push((
            self.body.state.owner,
            lhs.ty,
            span,
            crate::diagnostic::ShownBy::Assert,
        ));
        Ok(tir::AssertKind::Compare {
            op: assert_op,
            dispatch,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        })
    }

    /// Checks `lhs == rhs` or `lhs != rhs` inside `assert`, returning `AssertKind::Compare`
    /// without emitting `W0015` on optional comparisons.
    pub(super) fn equal_for_assert(
        &mut self,
        span: Span,
        (negated, head): (bool, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
    ) -> Result<tir::AssertKind, Poisoned> {
        let EqualParts {
            dispatch,
            none,
            lhs,
            rhs,
            deferred,
        } = self.equal_parts(span, (negated, head), lhs, rhs)?;
        let op = if negated {
            tir::AssertCompareOp::Ne
        } else {
            tir::AssertCompareOp::Eq
        };
        if let Some(meta) = deferred {
            self.table_state.deferred_ops.push(DeferredOp::AssertEqual {
                cond_span: span,
                lhs_span: lhs.span,
                rhs_span: rhs.span,
                negated,
                none,
                nan_side: meta.nan_side,
            });
            return Ok(tir::AssertKind::Compare {
                op,
                dispatch: tir::AssertCompareDispatch::Generated,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            });
        }
        if self.is_move_only(self.table.resolve(lhs.ty)) {
            let expr = self.spilled(span, Type::BOOL, vec![lhs, rhs], |operands| {
                let [lhs, rhs]: [tir::Expr; 2] = operands.try_into().expect(
                    "`spilled` should hand its closure one operand per input, and there are two",
                );
                lang::equal(dispatch, negated, Box::new(lhs), Box::new(rhs), span)
            });
            return Ok(tir::AssertKind::Bool(Box::new(expr)));
        }
        let dispatch = match none {
            Some(i) => tir::AssertCompareDispatch::NonePresence {
                negated,
                none_on_left: i == 0,
            },
            None => match dispatch {
                Dispatch::Generated => tir::AssertCompareDispatch::Generated,
                Dispatch::Method { func, types } => {
                    tir::AssertCompareDispatch::Method { func, types }
                }
            },
        };
        self.dbg_shown.push((
            self.body.state.owner,
            lhs.ty,
            span,
            crate::diagnostic::ShownBy::Assert,
        ));
        Ok(tir::AssertKind::Compare {
            op,
            dispatch,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        })
    }

    /// `lhs == rhs`, or `!=`, its token at `head`. Each side is a member of one join (ADR 0052),
    /// so neither side is checked against the other. Before the join, these rules read the own
    /// type of each side.
    /// - A `unit` beside a value of another type has no value to compare.
    /// - A side can be the other's type with two or more `?` layers taken off. It is held to that
    ///   type, as a value converts through one `?` only.
    /// - A `None` beside a value that is not optional is reported, as the answer is fixed.
    /// - A number beside a `char` is reported against `char`.
    ///
    /// Sides that do not join report at `head` when both are numbers, else E0047. A side that is
    /// `f64.nan` is warned about.
    fn equal(
        &mut self,
        span: Span,
        (negated, head): (bool, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
    ) -> Checked {
        let EqualParts {
            dispatch,
            none,
            lhs,
            rhs,
            deferred,
        } = self.equal_parts(span, (negated, head), lhs, rhs)?;
        if let Some(meta) = deferred {
            self.table_state.deferred_ops.push(DeferredOp::Equal {
                span,
                negated,
                none,
                nan_side: meta.nan_side,
            });
            return Ok(tir::Expr::new(
                tir::ExprKind::Equal {
                    negated,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                Type::BOOL,
                span,
            ));
        }
        Ok(self.spilled(span, Type::BOOL, vec![lhs, rhs], |operands| {
            let [lhs, rhs]: [tir::Expr; 2] = operands.try_into().expect(
                "`spilled` should hand its closure one operand per input, and there are two",
            );
            lang::equal(dispatch, negated, Box::new(lhs), Box::new(rhs), span)
        }))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the checks of one operator, in the order that they report"
    )]
    fn equal_parts(
        &mut self,
        span: Span,
        (negated, head): (bool, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
    ) -> Result<EqualParts, Poisoned> {
        let sides = [lhs, rhs];
        // Each side is checked once, as a member: a call that cannot infer its parameter there
        // stays open, and the join of the two sides gives it the type of the other. A side that
        // waits for a contextual `.Variant` or a type to pick its method is checked last.
        let lhs_need = self
            .contextual_need(lhs)
            .filter(|&n| n != super::closure::ContextualNeed::Fn);
        let rhs_need = self
            .contextual_need(rhs)
            .filter(|&n| n != super::closure::ContextualNeed::Fn);
        let variant_side = match (lhs_need, rhs_need) {
            (Some(need), None) => Some((true, need)),
            (None, Some(need)) => Some((false, need)),
            _ => None,
        };
        let mut values = if let Some((late, need)) = variant_side {
            let (early, last) = if late { (rhs, lhs) } else { (lhs, rhs) };
            let mut first = self.value(early, Expectation::Member);
            let guides = self.peek_sibling_guides_member(&mut first);
            let last_exp = guides.expectation_for(need, Expectation::Member);
            let second = self.value(last, last_exp);
            if late {
                [second, first]
            } else {
                [first, second]
            }
        } else {
            self.ranked(|c| {
                let lhs_wait = c.pick_wait(lhs);
                let (late, last_wait) = if lhs_wait == PickWait::Ready {
                    (false, None)
                } else {
                    let rhs_wait = c.pick_wait(rhs);
                    if rhs_wait < lhs_wait {
                        (true, Some(lhs_wait))
                    } else {
                        (false, Some(rhs_wait))
                    }
                };
                let (early, last) = if late { (rhs, lhs) } else { (lhs, rhs) };
                let mut first = c.value(early, Expectation::Member);
                let last_wait = last_wait.unwrap_or_else(|| c.pick_wait(last));
                let second = if last_wait == PickWait::Ready {
                    let expected = c.beside_closed(last, type_of(&first));
                    c.value(last, expected)
                } else {
                    let mut member = [JoinMember {
                        value: &mut first,
                        at: Place::Whole,
                        label: early.span,
                    }];
                    let closed = c
                        .pick_type_from_members(&mut member)
                        .and_then(|(_, closed)| closed);
                    c.with_pick_guide(
                        closed.map(|ty| (last.span, ty, super::PickMode::AllowOptional)),
                        |c| c.value(last, Expectation::Member),
                    )
                };
                if late {
                    [second, first]
                } else {
                    [first, second]
                }
            })
        };
        if values.iter().find_map(untyped).is_none() {
            if values
                .iter()
                .filter_map(type_of)
                .any(|ty| self.table.first_conflict_in(ty).is_some())
            {
                self.poison_open(&values);
                return Err(Poisoned::untyped(self.proof(span))); // proof: quiet reader after conflict
            }
            if let (Some(mut lt), Some(mut rt)) = (
                type_of(&values[0]).map(|ty| self.resolved(ty)),
                type_of(&values[1]).map(|ty| self.resolved(ty)),
            ) && self.operands_may_defer_open_local_assoc(&sides, &mut values, &[lt, rt])
            {
                if let Err(reported) = self.settle_deferred_own_joins(&sides, &mut values) {
                    return Err(Poisoned::untyped(reported));
                }
                lt = type_of(&values[0]).map_or(lt, |ty| self.resolved(ty));
                rt = type_of(&values[1]).map_or(rt, |ty| self.resolved(ty));
                let has_conflict = sides.iter().any(|e| {
                    self.table
                        .open_at_span(e.span)
                        .is_some_and(|call| self.table.open_entry(call).conflicts())
                });
                let none = (0..2).find(|&i| self.none_written(sides[i]));
                if !has_conflict {
                    let unified = self.can_eager_unify_deferred_pair(lt, rt)
                        && self.unify_use(lt, rt, head).is_ok();
                    if !unified && none.is_none() {
                        let left_unwrapped = if let TypeKind::Optional(inner) = lt.kind()
                            && self.can_eager_unify_deferred_pair(inner, rt)
                        {
                            self.unify_use(inner, rt, head).is_ok()
                        } else {
                            false
                        };
                        if !left_unwrapped
                            && let TypeKind::Optional(inner) = rt.kind()
                            && self.can_eager_unify_deferred_pair(lt, inner)
                        {
                            let _ = self.unify_use(lt, inner, head);
                        }
                    }
                    lt = self.resolved(lt);
                    rt = self.resolved(rt);
                    if let Ok(expr) = &mut values[0] {
                        expr.ty = lt;
                    }
                    if let Ok(expr) = &mut values[1] {
                        expr.ty = rt;
                    }
                }
                if !has_conflict
                    && let Some(mut pending) = self.open_local_assoc_watches(&[lt, rt])
                    && let Some(watch) = pending.take_next(&self.table)
                {
                    let non_none_path = none.and_then(|i| path(sides[1 - i]));
                    let nan_float = |(e, checked): (&ast::Expr, &Checked)| -> Option<FloatType> {
                        if !matches!(e.kind, ExprKind::Field { .. }) {
                            return None;
                        }
                        let checked = checked.as_ref().ok()?;
                        matches!(checked.kind, tir::ExprKind::Float(x) if x.is_nan())
                            .then_some(checked.ty.float_type())
                            .flatten()
                    };
                    let nan_side = nan_float((lhs, &values[0]))
                        .or_else(|| nan_float((rhs, &values[1])))
                        .map(|nan_ty| DeferredNanSide { nan_ty });
                    self.defer_equal(
                        watch,
                        DeferredEqual {
                            expr_span: span,
                            head,
                            negated,
                            none,
                            non_none_path,
                            lhs_span: lhs.span,
                            rhs_span: rhs.span,
                            tys: [lt, rt],
                            pending,
                        },
                    );
                    let [l, r] = values;
                    return match (l, r) {
                        (Ok(l), Ok(r)) => Ok(EqualParts {
                            dispatch: Dispatch::Generated,
                            none,
                            lhs: l,
                            rhs: r,
                            deferred: Some(DeferredEqualMeta { nan_side }),
                        }),
                        (Err(failed), _) | (_, Err(failed)) => {
                            Err(Poisoned::untyped(failed.reported()))
                        }
                    };
                }
            }
        }
        let types = [
            self.member_own_type(&mut values[0], lhs.span),
            self.member_own_type(&mut values[1], rhs.span),
        ];
        // A `unit` beside a value of another type has no value to compare. An open side, as
        // `none()`, takes it.
        if let [Some(a), Some(b)] = types
            && let Some((side, value, beside)) = [(0, a, b), (1, b, a)]
                .into_iter()
                .find(|&(_, ty, beside)| {
                    ty == Type::UNIT
                        && !takes_unit(beside)
                        && !open_any(beside)
                        && self
                            .one_layer(beside)
                            .is_none_or(|ok| !takes_unit(ok) && !open_any(ok))
                })
                .map(|(i, _, beside)| (sides[i], &values[i], beside))
        {
            let value = value.as_ref().ok();
            let cause = self.no_value_cause(side, value, (Type::UNIT, Some(beside)), false);
            let reported = self.no_value(side.span, cause);
            self.poison_open(&values);
            return Err(Poisoned::untyped(reported));
        }
        // A side converts through one `?` only: `x == 5` on an `i64??` holds `5` to `i64??`.
        if let [Some(a), Some(b)] = types
            && let Some((side, want, got)) = [(rhs, a, b), (lhs, b, a)]
                .into_iter()
                .find(|&(_, want, got)| beyond_one_layer(want, got))
        {
            let d = self.mismatch(side.span, Some(side), want, got, Origin::None);
            self.poison_open(&values);
            return Err(Poisoned::untyped(self.diagnostics.error(d)));
        }
        // A `None` beside a value that is not optional: the answer is fixed.
        let none = (0..2).find(|&i| self.none_written(sides[i]));
        if let Some(i) = none
            && let Some(ty) = types[1 - i].filter(|ty| !ty.holds_infer())
            && !matches!(ty.kind(), TypeKind::Optional(_))
            && self
                .one_layer(ty)
                .is_none_or(|ok| !matches!(ok.kind(), TypeKind::Optional(_)))
            && !self.none_written(sides[1 - i])
        {
            let value = path(sides[1 - i]);
            let reported = self
                .diagnostics
                .error(DiagnosticKind::NeverNone { value, at: span });
            self.poison_open(&values);
            return Err(Poisoned::untyped(reported));
        }
        // A number beside a `char` is the mistake, as in a comparison.
        let number = Type::is_number;
        if let [Some(a), Some(b)] = types.map(|t| t.map(payload))
            && (a == Type::CHAR || b == Type::CHAR)
            && let Some(i) = [a, b].iter().position(|&t| number(t))
        {
            let reported = self.reject_leader(sides[i], &mut values[i], Type::CHAR);
            self.poison_open(&values);
            return Err(Poisoned::untyped(reported));
        }
        // A side with no type (its error is reported) does not say that the other needs `Eq`,
        // except a type parameter, which always did.
        if let Some(failed) = values.iter().find_map(untyped) {
            if !values.iter().any(mismatched)
                && let Some(ty) = types.into_iter().flatten().find(|ty| ty.has_param())
                && self.operation(ty, self.lang.eq) == Operation::Missing
            {
                let side = if types[0] == Some(ty) { lhs } else { rhs };
                let op = if negated { "!=" } else { "==" };
                let d = self.missing_operator(side.span, ty, op, self.lang.eq);
                self.error(d);
            }
            self.poison_open(&values);
            return Err(Poisoned::typed(Type::BOOL, failed));
        }
        let joined = self.join_operands(
            JoinForm::Compare,
            head,
            (&sides, &mut values),
            None,
            |c, _, own| {
                // A bare `Any` variable left open is a failed member's: it is no type to report.
                let bare = |t: Type| matches!(t.kind(), TypeKind::Infer(_));
                if let [Some(a), Some(b)] = *own
                    && !(number(payload(a)) && number(payload(b)))
                    && !bare(a)
                    && !bare(b)
                {
                    let kind = DiagnosticKind::CannotCompare {
                        left: c.open_name(a),
                        right: c.open_name(b),
                        at: span,
                        functions: is_fn_like(a) && is_fn_like(b),
                    };
                    return Some(c.diagnostics.error(kind));
                }
                None
            },
        );
        // A failed side has reported: the close is silent, as in a failed context.
        let close = if values.iter().any(Result::is_err) {
            Expectation::Poisoned
        } else {
            Expectation::None
        };
        let closed = joined
            .map(|ty| self.table.resolve(ty))
            .map_err(Poisoned::untyped)
            .and_then(|ty| self.with_open_let(None, |c| c.close_join(ty, (head, span), close)));
        let ty = match closed {
            Ok(ty) => ty,
            Err(poisoned) => {
                self.poison_open(&values);
                return Err(poisoned);
            }
        };
        if self.table.default_open(ty).holds_infer() {
            let side = (0..2)
                .find(|&i| {
                    none != Some(i)
                        && types[i].is_some_and(|t| self.table.default_open(t).holds_infer())
                })
                .or_else(|| {
                    (0..2).find(|&i| {
                        types[i].is_some_and(|t| self.table.default_open(t).holds_infer())
                    })
                })
                .map_or(lhs, |i| sides[i]);
            let reported = self.report_open_use(side.span, ty);
            return Err(Poisoned::untyped(reported));
        }
        // Function values have no equality, except `f == None` / `f != None` via the niche.
        if none.is_none() && is_fn_like(ty) {
            let kind = DiagnosticKind::CannotCompare {
                left: self.open_name(ty),
                right: self.open_name(ty),
                at: span,
                functions: true,
            };
            return Err(Poisoned::untyped(self.diagnostics.error(kind)));
        }
        // `x == None` tests an optional, which any `T?` is, and needs no `Eq`. Else a type with
        // no `Eq` has no `==`.
        let eq = self.lang.eq;
        let operation = self.operator_dispatch(ty, eq, span);
        let none_tests_optional = none.is_some() && matches!(ty.kind(), TypeKind::Optional(_));
        if !none_tests_optional && operation == Operation::Missing {
            let op = if negated { "!=" } else { "==" };
            // It is at the first side of that type or its payload, as at the `any` side of
            // `1 == d`.
            let side = (0..2)
                .find(|&i| {
                    (types[i].map(|t| self.table.resolve(t)))
                        .is_some_and(|t| t == ty || as_optional(t) == ty)
                })
                .map_or(lhs, |i| sides[i]);
            let d = self.missing_operator(side.span, ty, op, eq);
            return Err(Poisoned::untyped(self.error(d)));
        }
        // A side that failed with a type took part in the join, and has reported. Its type may
        // be a guess, so the comparison states no type (ADR 0049).
        let [Ok(mut l), Ok(mut r)] = values else {
            let failed = values
                .iter()
                .find_map(|value| value.as_ref().err())
                .expect("at least one side should be an error");
            return Err(Poisoned::untyped(failed.reported()));
        };
        l.ty = self.table.resolve(l.ty);
        r.ty = self.table.resolve(r.ty);
        // A struct or an enum with a written `Eq` is compared by a call of its `eq`. Any other
        // type keeps the node that `==` has always had. A type with no `Eq` reaches here only
        // in a comparison with `None`, which tests presence.
        let dispatch = match operation {
            Operation::Run(dispatch) => dispatch,
            // The type has `Eq` only through a broken block, which is reported.
            Operation::Poison => return Err(Poisoned::untyped(self.proof(span))), // proof: declaration
            Operation::Missing => Dispatch::Generated,
        };
        self.record_compared(none_tests_optional, [Some(l.ty), Some(r.ty)]);
        self.nan_comparison(negated, (lhs, &l), (rhs, &r));
        if matches!(dispatch, Dispatch::Method { .. }) {
            let written = Lowered::Operator(eq, if negated { "!=" } else { "==" });
            self.spellings.insert(span, written);
        }
        // The join gave both sides its type.
        (l.ty, r.ty) = (ty, ty);
        Ok(EqualParts {
            dispatch,
            none,
            lhs: l,
            rhs: r,
            deferred: None,
        })
    }

    /// Records that `==` reads the values of the two sides of types `types`. A comparison with
    /// `None` that tests an optional tests presence and reads no field.
    fn record_compared(&mut self, none_tests_optional: bool, types: [Option<Type>; 2]) {
        if !none_tests_optional {
            for ty in types.into_iter().flatten() {
                self.record_shown(ty, self.lang.eq);
            }
        }
    }

    /// The right side of `??`, checked against `expected`: a value, or one that never finishes,
    /// but not a `unit` where `expected` is another type.
    fn fallback(&mut self, rhs: &ast::Expr, expected: Expectation) -> Checked {
        let checked = self.expr(rhs, expected);
        self.refuse_unwanted(rhs, checked, expected, false)
    }

    fn coalesce_outer_guide(
        &self,
        span: Span,
        expected: Expectation,
    ) -> Option<(Type, super::PickMode)> {
        match expected {
            Expectation::Required(want, _) => {
                let want = self.table.resolve(want);
                if want.holds_infer() {
                    self.pick_guide(span)
                } else {
                    Some((want, super::PickMode::Exact))
                }
            }
            Expectation::Member | Expectation::None => self.pick_guide(span),
            Expectation::Poisoned => None,
        }
    }

    /// `lhs ?? rhs`: `rhs` is a `T` or a `T?` beside the `T?` `lhs`, and gives the result its
    /// type, or never finishes, and the result is a `T`. A type written for an `any` result is
    /// what a default that does not join is reported against (see `leaves_written`).
    #[expect(
        clippy::too_many_lines,
        reason = "each form of the default side reads in one place"
    )]
    pub(super) fn coalesce(
        &mut self,
        span: Span,
        (lhs, rhs): (&ast::Expr, &ast::Expr),
        expected: Expectation,
    ) -> Checked {
        // shortcut: chained `??` adds at most two optional layers to a plain target (one to an
        // optional target); track optional depth if deeper chains need picking.
        let lhs_guide = (!self.ambiguous_methods.is_empty())
            .then(|| self.coalesce_outer_guide(span, expected))
            .flatten()
            .map(|(ty, mode)| {
                let mode = if matches!(ty.kind(), TypeKind::Optional(_)) || mode.allows_optional() {
                    super::PickMode::PreferOptional
                } else {
                    super::PickMode::Exact
                };
                (lhs.span, as_optional(ty), mode)
            });
        let mut scrutinee = self.with_pick_guide(lhs_guide, |c| c.value(lhs, Expectation::Member));
        let head = operator_head(&self.source, [lhs.span, rhs.span], "??");
        // An open left side is a join of one member: the join of `??` takes its payload, not it.
        // A nested join's members take part, and its conflict is its own.
        if let Ok(ty) = known_type(&scrutinee)
            && self.table.resolve(ty).holds_infer()
        {
            let (form, head) = self.own_join(lhs).unwrap_or((JoinForm::Coalesce, head));
            let values = std::slice::from_mut(&mut scrutinee);
            match self.join_operands(form, head, (&[lhs], values), None, |_, _, _| None) {
                Ok(joined) => {
                    self.unify(ty, joined);
                }
                Err(reported) => scrutinee = Err(Poisoned::untyped(reported)),
            }
            if let Ok(value) = &mut scrutinee {
                value.ty = self.table.resolve(value.ty);
            }
        }
        // A non-optional left side closes non-local roots as it would alone. An optional or
        // result left side stays open so `??` settles its payload or success (`None ?? 0`,
        // `Err("x") ?? 0`).
        if let Some(ty) = type_of(&scrutinee)
            && let open = self.table.resolve(ty)
            && open.holds_infer()
            && !matches!(open.kind(), TypeKind::Optional(_))
            && !matches!(open.kind(), TypeKind::Enum(id, _) if self.is_result(id))
            // A failed left side has reported: its close is silent.
            && let close = if scrutinee.is_err() { Expectation::Poisoned } else { Expectation::None }
            && let Err(failed) = self.close_join(ty, (lhs.span, lhs.span), close)
        {
            scrutinee = Err(failed);
        }
        let lhs_type = type_of(&scrutinee).map(|ty| self.table.resolve(ty));
        if let Some(TypeKind::Enum(id, args)) = lhs_type.map(Type::kind)
            && self.is_result(id)
        {
            let [ok, err] = *args.get() else {
                unreachable!("the prelude's `Result` should have two type arguments");
            };
            return self.coalesce_result(span, (lhs, rhs), expected, scrutinee, ok, err);
        }
        let Some(TypeKind::Optional(payload)) = lhs_type.map(Type::kind) else {
            // Report an open left operand before `fallback` checks `rhs`, so
            // `Expectation::Poisoned` cannot poison or bind a shared local first.
            if let Some(ty) = lhs_type
                && self.table.is_open_any(ty)
            {
                let reported = self.report_open_use(lhs.span, ty);
                drop(self.fallback(rhs, Expectation::Poisoned));
                return Err(Poisoned::untyped(reported));
            }
            let before = self.diagnostics.len();
            let vars_before = self.table.var_count();
            let default = self.fallback(rhs, Expectation::Poisoned);
            let reported = match known_type(&scrutinee) {
                // The fix deletes the default. So the default needs no report of its own, which
                // the fix would hide. It needs no jump either: a `break` types its loop, and each
                // jump changes how the code flows. A poisoned default has no `tir` to read: it
                // follows an earlier error, or only the left side could type it, as `[]` and
                // `None`. A left side that ends in `}` would end a `let ... else` value in `}`
                // (E0173), so it gets no fix either. Both exits of the check sort the reports, so
                // they are in text order.
                Ok(_) => self.diagnostics.error(DiagnosticKind::CoalesceNotOptional {
                    at: lhs.span,
                    default: (self.diagnostics.len() == before
                        && !self.table.has_unsettled_since(vars_before)
                        && matches!(&default, Ok(e) if !e.exits())
                        && !self.source.text(lhs.span).ends_with('}'))
                    .then(|| Span::new(lhs.span.end(), rhs.span.end())),
                }),
                // A failed left side beside a closed optional default: the whole is of the
                // default's type, whatever the payload is.
                Err(reported) => match type_of(&default).map(|ty| self.table.resolve(ty)) {
                    Some(ty) if !ty.holds_infer() && matches!(ty.kind(), TypeKind::Optional(_)) => {
                        return Err(Poisoned::typed(ty, reported));
                    }
                    _ => reported,
                },
            };
            return Err(Poisoned::untyped(reported));
        };
        // The payload is read from a local that the value binds, so the left member is that read:
        // a whole value, which converts at its top (`oe ?? e` with an `Eye?` and an `any Seen`).
        let raw_payload = scrutinee
            .as_ref()
            .ok()
            .and_then(|e| self.raw_expr_type(e))
            .and_then(|ty| self.table.peel_optional_raw(ty));
        let bind = self.fresh(raw_payload.unwrap_or(payload));
        let mut read = match &scrutinee {
            Ok(_) => Ok(local(bind, payload, lhs.span)),
            Err(failed) => Err(Poisoned::typed(payload, failed.reported())),
        };
        // In a failed context too the default is a member: the join is silent (ADR 0049).
        // A context of another type blames the left side, which the open literal of the default
        // joins: the literal takes the payload's type only when the context agrees.
        let rhs_need = self
            .contextual_need(rhs)
            .filter(|&n| n != super::closure::ContextualNeed::Fn);
        let lhs_ty = lhs_type.expect("checked optional left side should have a type");
        let mut other = if let Some(need) = rhs_need {
            let inner = self.table.resolve(payload);
            let rhs_exp = if matches!(inner.kind(), TypeKind::Optional(_)) {
                Expectation::Required(inner, Origin::None)
            } else if self.table.is_open_any(inner) {
                self.coalesce_open_expected(expected)
            } else if need == super::closure::ContextualNeed::OptionVariant {
                Expectation::Required(lhs_ty, Origin::None)
            } else {
                Expectation::Required(inner, Origin::None)
            };
            self.fallback(rhs, rhs_exp)
        } else {
            self.ranked(|c| {
                if c.waits_for_pick(rhs) {
                    let agreed = expected.ty().is_none_or(|ty| {
                        ty == payload || super::payload(ty) == payload || payload.holds_infer()
                    });
                    let guide = if agreed {
                        if payload.holds_infer() {
                            c.coalesce_outer_guide(span, expected)
                                .map(|(ty, mode)| {
                                    let mode = if c.table.is_open_any(payload)
                                        && mode == super::PickMode::PreferOptional
                                    {
                                        super::PickMode::PreferOptional
                                    } else {
                                        super::PickMode::AllowOptional
                                    };
                                    (ty, mode)
                                })
                                .or_else(|| {
                                    let closed = c.table.default_open(payload);
                                    (!closed.holds_infer())
                                        .then_some((closed, super::PickMode::AllowOptional))
                                })
                        } else {
                            let closed = c.table.default_open(payload);
                            (!closed.holds_infer())
                                .then_some((closed, super::PickMode::AllowOptional))
                        }
                    } else {
                        None
                    };
                    c.with_pick_guide(guide.map(|(ty, mode)| (rhs.span, ty, mode)), |c| {
                        c.fallback(rhs, Expectation::Member)
                    })
                } else {
                    let inner = if expected
                        .ty()
                        .is_none_or(|ty| ty == payload || super::payload(ty) == payload)
                    {
                        c.beside_closed(rhs, Some(payload))
                    } else {
                        Expectation::Member
                    };
                    c.fallback(rhs, inner)
                }
            })
        };
        // A failed default whose type is a nested join's variable lost the values that give it
        // its type: it has none.
        if let Err(failed) = &mut other
            && let Some(ty) = failed.ty
            && self.table.default_open(ty).holds_infer()
        {
            self.table.poison(ty);
            failed.ty = None;
        }
        // A default with no type gives the whole none, as the payload is not its type.
        if let Err(failed) = &other
            && failed.ty.is_none()
        {
            self.table.poison_any(payload);
            if let Some(raw) = raw_payload {
                self.table.poison_any(raw);
            }
            return Err(Poisoned::untyped(failed.reported()));
        }
        let heading = Heading {
            head,
            whole: span,
            returns: None,
        };
        let mut members = [
            JoinMember {
                value: &mut read,
                at: Place::Whole,
                label: lhs.span,
            },
            JoinMember {
                value: &mut other,
                at: Place::Whole,
                label: rhs.span,
            },
        ];
        // Sides of one type keep it, as the branches of an `if` do: the context converts the whole.
        let given = match expected {
            Expectation::Required(want, _)
                if self.lifted_whole(&members, want) || self.agreed_whole(&members, want) =>
            {
                Expectation::None
            }
            Expectation::Required(..) | Expectation::Poisoned => expected,
            _ => Expectation::Member,
        };
        let ty = (self.join_form(JoinForm::Coalesce, heading, &mut members, given, None))
            .and_then(|ty| self.close_join(ty, (span, span), expected))?;
        match (scrutinee, read, other) {
            (Ok(scrutinee), Ok(mut value), Ok(other)) => {
                // The node takes the type of the read, which the join may have closed.
                value.ty = self.table.resolve(value.ty);
                self.body.memos.settled_joins.insert(span);
                let cover = Some(Box::new(tir::BranchCover {
                    origin: tir::CoverOrigin::Coalesce,
                    then_span: head,
                    then_body: Some(lhs.span),
                    else_span: head,
                    else_body: Some(rhs.span),
                    header_span: Some(lhs.span.to(head)),
                    then_id: None,
                    else_id: None,
                }));
                Ok(if_some(
                    tir::IfSomeOrigin::Coalesce,
                    bind,
                    scrutinee,
                    value,
                    Some(other),
                    span,
                    cover,
                ))
            }
            (Err(failed), ..) | (_, Err(failed), _) | (.., Err(failed)) => {
                Err(Poisoned::typed(ty, failed.reported()))
            }
        }
    }

    /// The fallback `other` of a `??` that is one `?` short of `want`: a `T` beside a `T?`
    /// becomes `Some` of it. A value that has no value to lift is reported by `lift`.
    fn lift_fallback(&mut self, other: Checked, want: Type) -> Checked {
        other.and_then(|e| self.lift(e, want))
    }

    /// Forwards an outer enum or optional expectation to a contextual `??` fallback when the
    /// left side's payload is still open.
    fn coalesce_open_expected(&self, expected: Expectation) -> Expectation {
        match expected {
            Expectation::Required(want, origin) => {
                let want_res = self.table.resolve(want);
                if matches!(want_res.kind(), TypeKind::Enum(..) | TypeKind::Optional(_)) {
                    Expectation::Required(want_res, origin)
                } else {
                    Expectation::Member
                }
            }
            _ => Expectation::Member,
        }
    }

    /// `lhs ?? rhs` where `lhs` is a result with success type `ok` and error type `err`: the
    /// success, or `rhs` on a failure. `rhs` is a value of `ok` (with one-layer optional lift for
    /// `T? | E`) or `never`, and runs only on failure. When `ok` is open (`Err("x") ?? 0`),
    /// `rhs` settles `?T`.
    #[expect(
        clippy::too_many_lines,
        reason = "open `?T` join, closed fallback checks, and `Match` lowering read in one place"
    )]
    fn coalesce_result(
        &mut self,
        span: Span,
        (lhs, rhs): (&ast::Expr, &ast::Expr),
        expected: Expectation,
        mut scrutinee: Checked,
        ok: Type,
        err: Type,
    ) -> Checked {
        if err.holds_infer()
            && let close = if scrutinee.is_err() {
                Expectation::Poisoned
            } else {
                Expectation::None
            }
            && let Err(failed) = self.close_join(err, (lhs.span, lhs.span), close)
        {
            scrutinee = Err(failed);
        }
        let ok = self.table.resolve(ok);
        let head = operator_head(&self.source, [lhs.span, rhs.span], "??");
        let (bind, read, other, ty) = if ok.holds_infer() {
            let bind = self.fresh(ok);
            let mut read = match &scrutinee {
                Ok(_) => Ok(local(bind, ok, lhs.span)),
                Err(failed) => Err(Poisoned::typed(ok, failed.reported())),
            };
            let rhs_exp = if self
                .contextual_need(rhs)
                .is_some_and(|n| n != super::closure::ContextualNeed::Fn)
            {
                self.coalesce_open_expected(expected)
            } else {
                Expectation::Member
            };
            let mut other = self.fallback(rhs, rhs_exp);
            let heading = Heading {
                head,
                whole: span,
                returns: None,
            };
            let mut members = [
                JoinMember {
                    value: &mut read,
                    at: Place::Whole,
                    label: lhs.span,
                },
                JoinMember {
                    value: &mut other,
                    at: Place::Whole,
                    label: rhs.span,
                },
            ];
            let given = match expected {
                Expectation::Required(want, _)
                    if self.lifted_whole(&members, want) || self.agreed_whole(&members, want) =>
                {
                    Expectation::None
                }
                Expectation::Required(..) | Expectation::Poisoned => expected,
                _ => Expectation::Member,
            };
            let ty = self
                .join_form(JoinForm::Coalesce, heading, &mut members, given, None)
                .and_then(|ty| self.close_join(ty, (span, span), expected))?;
            self.body.memos.settled_joins.insert(span);
            (bind, read, other, ty)
        } else {
            let other = self.fallback(rhs, Expectation::Required(ok, Origin::None));
            // A value converts to an `any` success type, unless it is a wider `any` type.
            let other = match type_of(&other) {
                Some(got) if got != ok && !self.converts_to_any(ok, got) => {
                    match self.any_conversion(rhs.span, other, ok, got, Origin::None) {
                        Ok((failed, true)) => return failed,
                        Ok((converted, false)) | Err(converted) => converted,
                    }
                }
                _ => other,
            };
            let other = match type_of(&other).or_else(|| self.misfit_type(&other)) {
                Some(ty) if ty == ok || ty == Type::NEVER => other,
                Some(ty) if self.one_layer(ok) == Some(ty) => self.lift_fallback(other, ok),
                Some(ty) => {
                    let want = self.table.resolve(ok);
                    if let Some(steps) = self.conversion_at(ty, want, rhs.span) {
                        other.and_then(|e| self.apply(e, &steps))
                    } else {
                        let d = self.mismatch(rhs.span, Some(rhs), ok, ty, Origin::None);
                        let reported = self.diagnostics.error(d);
                        self.settle_misfit(&other);
                        return Err(Poisoned::untyped(reported));
                    }
                }
                None => {
                    let reported =
                        known_type(&other).expect_err("a value with no type should have failed");
                    return Err(Poisoned::untyped(reported));
                }
            };
            let bind = self.fresh(ok);
            let read = Ok(local(bind, ok, lhs.span));
            (bind, read, other, ok)
        };
        let (scrutinee, mut value, other) = match (scrutinee, read, other) {
            (Ok(scrutinee), Ok(value), Ok(other)) => (scrutinee, value, other),
            (Err(failed), ..) | (_, Err(failed), _) | (.., Err(failed)) => {
                return Err(Poisoned::typed(ty, failed.reported()));
            }
        };
        // The node takes the type of the read, which the join may have closed or widened.
        value.ty = self.table.resolve(value.ty);
        let (Some((_, success)), Some((_, failure))) = (
            self.result_variant(Symbol::OK),
            self.result_variant(Symbol::ERR),
        ) else {
            unreachable!("a value of type `Result` should come with the prelude's `Ok` and `Err`")
        };
        let arm = |kind, bindings, value| tir::Arm {
            pattern: tir::Pattern {
                kind,
                span: lhs.span,
            },
            bindings,
            guard: None,
            body: tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(value)),
                ty,
            },
            reachable: true,
            made: false,
            cover_arm: None,
            cover_guard_false: None,
            cover_span: None,
            cover_guard_if: None,
        };
        let wild = tir::Pattern {
            kind: tir::PatternKind::Wild,
            span: lhs.span,
        };
        let bound = tir::Pattern {
            kind: tir::PatternKind::Bind(bind),
            span: lhs.span,
        };
        let arms = vec![
            arm(
                tir::PatternKind::Variant {
                    variant: success,
                    fields: vec![bound],
                },
                vec![bind],
                value,
            ),
            arm(
                tir::PatternKind::Variant {
                    variant: failure,
                    fields: vec![wild],
                },
                Vec::new(),
                other,
            ),
        ];
        let cover = Some(Box::new(tir::BranchCover {
            origin: tir::CoverOrigin::Coalesce,
            then_span: head,
            then_body: Some(lhs.span),
            else_span: head,
            else_body: Some(rhs.span),
            header_span: Some(lhs.span.to(head)),
            then_id: None,
            else_id: None,
        }));
        Ok(tir::Expr::new(
            tir::ExprKind::Match {
                temp: self.fresh(scrutinee.ty),
                scrutinee: Box::new(scrutinee),
                arms,
                cover,
                cover_header: None,
            },
            ty,
            span,
        ))
    }
}

/// A deferred check of a binary arithmetic operator whose operands hold an open local associated
/// type.
pub(super) struct DeferredBinaryOp {
    pub(super) op_span: Span,
    pub(super) operator: Operator,
    pub(super) op_text: &'static str,
    pub(super) lhs_span: Span,
    pub(super) rhs_span: Span,
    /// `[lhs_ty, rhs_ty]`.
    pub(super) tys: [Type; 2],
    pub(super) pending: super::infer::PendingWatches,
}

/// A deferred check of a comparison chain whose operands hold an open local associated type.
pub(super) struct DeferredCompare {
    pub(super) expr_span: Span,
    pub(super) head: Span,
    pub(super) first_op: &'static str,
    pub(super) operand_spans: Vec<Span>,
    pub(super) operand_tys: Vec<Type>,
    pub(super) pending: super::infer::PendingWatches,
}

/// A deferred check of `==` or `!=` whose sides hold an open local associated type.
pub(super) struct DeferredEqual {
    pub(super) expr_span: Span,
    pub(super) head: Span,
    pub(super) negated: bool,
    pub(super) none: Option<usize>,
    pub(super) non_none_path: Option<String>,
    pub(super) lhs_span: Span,
    pub(super) rhs_span: Span,
    /// `[lhs_ty, rhs_ty]`.
    pub(super) tys: [Type; 2],
    pub(super) pending: super::infer::PendingWatches,
}

/// An operator on open `Any` local operands or deferred comparisons and equalities whose TIR
/// lowering waits for `with_table` write-back.
#[derive(Clone, Copy)]
pub(super) enum DeferredOp {
    Binary {
        op_span: Span,
        operator: Operator,
        lhs_span: Span,
        ty: Type,
    },
    Neg {
        op_span: Span,
        operand_span: Span,
        ty: Type,
    },
    BitNot {
        operand_span: Span,
        ty: Type,
    },
    Bitwise {
        op: &'static str,
        compound: bool,
        lhs_span: Span,
        ty: Type,
    },
    Compare {
        span: Span,
    },
    Equal {
        span: Span,
        negated: bool,
        none: Option<usize>,
        nan_side: Option<DeferredNanSide>,
    },
    AssertCompare {
        cond_span: Span,
        lhs_span: Span,
        rhs_span: Span,
        op: CompareOp,
    },
    AssertEqual {
        cond_span: Span,
        lhs_span: Span,
        rhs_span: Span,
        negated: bool,
        none: Option<usize>,
        nan_side: Option<DeferredNanSide>,
    },
}

#[derive(Clone, Copy)]
struct DeferredEqualLower {
    negated: bool,
    none: Option<usize>,
    nan_side: Option<DeferredNanSide>,
}

#[derive(Clone, Copy)]
struct DeferredAssertCompareLower {
    cond_span: Span,
    op: CompareOp,
}

#[derive(Clone, Copy)]
struct DeferredAssertEqualLower {
    cond_span: Span,
    negated: bool,
    none: Option<usize>,
    nan_side: Option<DeferredNanSide>,
}

struct DeferredRewrites {
    need_concat: bool,
    compares: FxHashSet<Span>,
    equals: FxHashMap<Span, DeferredEqualLower>,
    assert_compares: FxHashMap<(Span, Span), DeferredAssertCompareLower>,
    assert_equals: FxHashMap<(Span, Span), DeferredAssertEqualLower>,
}

impl DeferredRewrites {
    fn is_empty(&self) -> bool {
        !self.need_concat
            && self.compares.is_empty()
            && self.equals.is_empty()
            && self.assert_compares.is_empty()
            && self.assert_equals.is_empty()
    }
}

/// Shift bound waiting for an open integer left operand to settle.
#[derive(Clone, Copy)]
enum ShiftBound {
    Exact(i128),
    Mask(i128),
}

/// Deferred shift range check or masked-shift elision queued for `with_table` write-back.
#[derive(Clone, Copy)]
pub(super) struct DeferredShift {
    lhs_ty: Type,
    shift_span: Span,
    amount_span: Span,
    bound: ShiftBound,
}

impl Checker<'_> {
    /// Queues a deferred binary arithmetic check watching `watch`.
    fn defer_binary_op(&mut self, watch: Type, entry: DeferredBinaryOp) {
        self.queue_obligation(watch, super::generic::DeferredCheck::BinaryOp(entry));
    }

    /// Queues a deferred comparison check watching `watch`.
    fn defer_compare(&mut self, watch: Type, entry: DeferredCompare) {
        self.queue_obligation(watch, super::generic::DeferredCheck::Compare(entry));
    }

    /// Queues a deferred equality check watching `watch`.
    fn defer_equal(&mut self, watch: Type, entry: DeferredEqual) {
        self.queue_obligation(watch, super::generic::DeferredCheck::Equal(entry));
    }

    /// Re-checks a deferred binary arithmetic operator once its watched open associated type
    /// settles.
    #[expect(
        clippy::too_many_lines,
        reason = "settled operand validation mirrors `kind_rules` in one priority order"
    )]
    pub(super) fn report_binary_op(&mut self, id: super::infer::ObligationId) {
        #[cfg(test)]
        super::mut_args::DEFERRED_CHECK_STEPS.set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (op_span, operator, op_text, lhs_span, rhs_span, entry_lhs, entry_rhs) =
            match self.table_state.obligations.get(id.0) {
                Some(super::generic::DeferredCheck::BinaryOp(entry)) => (
                    entry.op_span,
                    entry.operator,
                    entry.op_text,
                    entry.lhs_span,
                    entry.rhs_span,
                    entry.tys[0],
                    entry.tys[1],
                ),
                Some(
                    super::generic::DeferredCheck::Bound(_)
                    | super::generic::DeferredCheck::Copy(_)
                    | super::generic::DeferredCheck::Display(_)
                    | super::generic::DeferredCheck::MutArg(_)
                    | super::generic::DeferredCheck::TiedArg(_)
                    | super::generic::DeferredCheck::Compare(_)
                    | super::generic::DeferredCheck::Equal(_)
                    | super::generic::DeferredCheck::Join(_),
                )
                | None => return,
            };
        let Some((lhs, rhs)) = self.settled_pair(id, entry_lhs, entry_rhs) else {
            return;
        };
        if self.table.pair_reported_open(lhs, rhs) {
            return;
        }
        let poison_pair = |c: &mut Self| {
            if lhs.holds_infer() {
                c.table.poison(lhs);
            }
            if rhs.holds_infer() {
                c.table.poison(rhs);
            }
        };
        if let Some((span, ty)) = [(lhs_span, lhs), (rhs_span, rhs)]
            .into_iter()
            .find(|(_, ty)| ty.has_param())
        {
            poison_pair(self);
            let _ = self.param_lacks(span, ty, op_text);
            return;
        }
        if on_char(operator, &[Some(lhs), Some(rhs)]) {
            poison_pair(self);
            self.error(DiagnosticKind::ArithmeticOnChar { at: op_span });
            return;
        }
        if matches!(operator, Operator::Plus { .. }) && (lhs == Type::STRING || rhs == Type::STRING)
        {
            if self.unify_use(lhs, rhs, op_span).is_ok() {
                self.table_state.deferred_ops.push(DeferredOp::Binary {
                    op_span,
                    operator,
                    lhs_span,
                    ty: Type::STRING,
                });
                return;
            }
            let l = self.table.default_open(lhs);
            let r = self.table.default_open(rhs);
            poison_pair(self);
            let d = if operator.compound() {
                if (Operator::Arithmetic { compound: false })
                    .takes()
                    .contains(&l)
                {
                    self.mismatch(rhs_span, None, l, Type::STRING, Origin::None)
                } else if payload(l) != Type::STRING {
                    self.takes_mismatch(lhs_span, operator.expected(), l)
                } else if l != Type::STRING {
                    self.mismatch(lhs_span, None, Type::STRING, l, Origin::None)
                } else {
                    self.mismatch(rhs_span, None, Type::STRING, r, Origin::None)
                }
            } else {
                let (bad_span, bad_ty) = if l == Type::STRING {
                    (rhs_span, r)
                } else {
                    (lhs_span, l)
                };
                self.mismatch(bad_span, None, Type::STRING, bad_ty, Origin::None)
            };
            self.diagnostics.error(d);
            return;
        }
        for (span, ty) in [(lhs_span, lhs), (rhs_span, rhs)] {
            if !self.table.is_open_var(ty) && !operator.takes().contains(&ty) {
                poison_pair(self);
                let base = payload(ty);
                let d = if ty != base && operator.takes().contains(&base) {
                    self.mismatch(span, None, base, ty, Origin::None)
                } else {
                    self.takes_mismatch(span, operator.expected(), ty)
                };
                self.diagnostics.error(d);
                return;
            }
        }
        if self.unify_use(lhs, rhs, op_span).is_ok() {
            return;
        }
        let l = self.table.default_open(lhs);
        let r = self.table.default_open(rhs);
        poison_pair(self);
        let shown_op = self.source.text(op_span).to_string();
        let form = if operator.compound() {
            JoinFormName::Compound(shown_op)
        } else {
            JoinFormName::Operator(shown_op)
        };
        let d = DiagnosticKind::JoinMismatch {
            form,
            head: op_span,
            groups: vec![
                (self.open_name(l), vec![lhs_span]),
                (self.open_name(r), vec![rhs_span]),
            ],
            parts: Vec::new(),
            uses: Vec::new(),
            integer_literal: None,
            interfaces: Vec::new(),
            fix: None,
            same_iterator_name: false,
        };
        self.diagnostics.error(d);
    }

    /// Re-checks a deferred comparison chain once its watched open associated type settles.
    #[expect(
        clippy::too_many_lines,
        reason = "settled comparison validation mirrors `integers` in one priority order"
    )]
    pub(super) fn report_compare(&mut self, id: super::infer::ObligationId) {
        #[cfg(test)]
        super::mut_args::DEFERRED_CHECK_STEPS.set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (expr_span, head, first_op, operand_spans, entry_tys) =
            match self.table_state.obligations.get(id.0) {
                Some(super::generic::DeferredCheck::Compare(entry)) => (
                    entry.expr_span,
                    entry.head,
                    entry.first_op,
                    entry.operand_spans.clone(),
                    entry.operand_tys.clone(),
                ),
                Some(
                    super::generic::DeferredCheck::Bound(_)
                    | super::generic::DeferredCheck::Copy(_)
                    | super::generic::DeferredCheck::Display(_)
                    | super::generic::DeferredCheck::MutArg(_)
                    | super::generic::DeferredCheck::TiedArg(_)
                    | super::generic::DeferredCheck::BinaryOp(_)
                    | super::generic::DeferredCheck::Equal(_)
                    | super::generic::DeferredCheck::Join(_),
                )
                | None => return,
            };
        let mut tys = Vec::with_capacity(entry_tys.len());
        for entry_ty in entry_tys {
            let Some(normal) = self.normalize_for_deferred(entry_ty) else {
                return;
            };
            tys.push(normal);
        }
        let mut pending = self.table.open_assocs_to_watch_slice(&tys);
        if let Some(watch) = pending.take_next(&self.table) {
            if self.table.slice_reported_open(&tys) {
                return;
            }
            if let Some(super::generic::DeferredCheck::Compare(stored)) =
                self.table_state.obligations.get_mut(id.0)
            {
                stored.operand_tys = tys;
                stored.pending = pending;
            }
            self.watch_obligation(watch, id);
            return;
        }
        if self.table.slice_reported_open(&tys)
            || tys
                .iter()
                .any(|&ty| self.table.first_conflict_in(ty).is_some())
        {
            return;
        }
        let poison_all = |c: &mut Self, tys: &[Type]| {
            for &ty in tys {
                if ty.holds_infer() {
                    c.table.poison(ty);
                }
            }
        };
        if tys.contains(&Type::UNIT) {
            for ty in &mut tys {
                if ty.holds_infer() && self.unify(*ty, Type::UNIT) {
                    *ty = Type::UNIT;
                }
            }
            if tys.iter().any(|&ty| !takes_unit(ty)) {
                poison_all(self, &tys);
                for (&span, &ty) in operand_spans.iter().zip(&tys) {
                    if ty == Type::UNIT {
                        let _ = self.no_value(span, NoValueCause::Plain);
                    }
                }
                return;
            }
            for (&span, &ty) in operand_spans.iter().zip(&tys) {
                if ty != Type::UNIT {
                    poison_all(self, &tys);
                    let d = self.mismatch(span, None, Type::UNIT, ty, Origin::None);
                    self.diagnostics.error(d);
                    return;
                }
            }
            return;
        }
        if tys.contains(&Type::CHAR)
            && let Some(i) = tys
                .iter()
                .position(|&ty| self.table.default_open(ty).is_number())
        {
            let got = self.table.default_open(tys[i]);
            poison_all(self, &tys);
            let d = self.mismatch(operand_spans[i], None, Type::CHAR, got, Origin::None);
            self.diagnostics.error(d);
            return;
        }
        for (&span, &ty) in operand_spans.iter().zip(&tys) {
            if ty != payload(ty) && Operator::Compare.takes().contains(&payload(ty)) {
                poison_all(self, &tys);
                let d = self.mismatch(span, None, payload(ty), ty, Origin::None);
                self.diagnostics.error(d);
                return;
            }
        }
        let mut unified: Option<(Span, Type)> = None;
        for (&span, &ty) in operand_spans.iter().zip(&tys) {
            let Some((prev_span, prev)) = unified else {
                unified = Some((span, ty));
                continue;
            };
            let prev = self.table.resolve(prev);
            let cur = self.table.resolve(ty);
            if self.unify_use(prev, cur, head).is_ok() {
                unified = Some((prev_span, self.table.resolve(prev)));
                continue;
            }
            let prev_default = self.table.default_open(prev);
            let cur_default = self.table.default_open(cur);
            poison_all(self, &tys);
            if prev_default.has_param() || cur_default.has_param() {
                let kind = DiagnosticKind::CannotCompare {
                    left: self.open_name(prev_default),
                    right: self.open_name(cur_default),
                    at: prev_span.to(span),
                    functions: matches!(prev_default.kind(), TypeKind::Function(..))
                        && matches!(cur_default.kind(), TypeKind::Function(..)),
                };
                self.diagnostics.error(kind);
            } else {
                let mut groups: Vec<(String, Vec<Span>)> = Vec::new();
                let mut group_index: FxHashMap<String, usize> = FxHashMap::default();
                for (&op_span, &op_ty) in operand_spans.iter().zip(&tys) {
                    let name = self.open_name(self.table.default_open(op_ty));
                    if let Some(&idx) = group_index.get(&name) {
                        groups[idx].1.push(op_span);
                    } else {
                        let idx = groups.len();
                        group_index.insert(name.clone(), idx);
                        groups.push((name, vec![op_span]));
                    }
                }
                let d = DiagnosticKind::JoinMismatch {
                    form: JoinFormName::Compare,
                    head,
                    groups,
                    parts: Vec::new(),
                    uses: Vec::new(),
                    integer_literal: None,
                    interfaces: Vec::new(),
                    fix: None,
                    same_iterator_name: false,
                };
                self.diagnostics.error(d);
            }
            return;
        }
        let Some((_, ty)) = unified else {
            return;
        };
        let ty = self.table.resolve(ty);
        if self.table.default_open(ty).holds_infer() {
            let at = operand_spans
                .iter()
                .zip(&tys)
                .find(|(_, ty)| self.table.default_open(**ty).holds_infer())
                .map_or(operand_spans[0], |(&span, _)| span);
            let _ = self.report_open_use(at, ty);
            return;
        }
        if ty != Type::STRING && !self.compares_through_ord(ty, expr_span) {
            let ty_open = self.normalize_concrete(self.table.default_open(ty));
            let d = self.missing_operator(operand_spans[0], ty_open, first_op, self.lang.ord);
            self.diagnostics.error(d);
        }
    }

    /// Re-checks a deferred `==` or `!=` once its watched open associated type settles.
    #[expect(
        clippy::too_many_lines,
        reason = "settled equality validation mirrors `equal_parts` in one priority order"
    )]
    pub(super) fn report_equal(&mut self, id: super::infer::ObligationId) {
        #[cfg(test)]
        super::mut_args::DEFERRED_CHECK_STEPS.set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (
            expr_span,
            head,
            negated,
            none,
            non_none_path,
            lhs_span,
            rhs_span,
            entry_lhs,
            entry_rhs,
        ) = match self.table_state.obligations.get(id.0) {
            Some(super::generic::DeferredCheck::Equal(entry)) => (
                entry.expr_span,
                entry.head,
                entry.negated,
                entry.none,
                entry.non_none_path.clone(),
                entry.lhs_span,
                entry.rhs_span,
                entry.tys[0],
                entry.tys[1],
            ),
            Some(
                super::generic::DeferredCheck::Bound(_)
                | super::generic::DeferredCheck::Copy(_)
                | super::generic::DeferredCheck::Display(_)
                | super::generic::DeferredCheck::MutArg(_)
                | super::generic::DeferredCheck::TiedArg(_)
                | super::generic::DeferredCheck::BinaryOp(_)
                | super::generic::DeferredCheck::Compare(_)
                | super::generic::DeferredCheck::Join(_),
            )
            | None => return,
        };
        let Some((lhs, rhs)) = self.settled_pair(id, entry_lhs, entry_rhs) else {
            return;
        };
        if self.table.pair_reported_open(lhs, rhs)
            || self.table.first_conflict_in(lhs).is_some()
            || self.table.first_conflict_in(rhs).is_some()
        {
            return;
        }
        let poison_pair = |c: &mut Self| {
            if lhs.holds_infer() {
                c.table.poison(lhs);
            }
            if rhs.holds_infer() {
                c.table.poison(rhs);
            }
        };
        let default_l = self.table.default_open(lhs);
        let default_r = self.table.default_open(rhs);
        if let Some(unit_span) = [(lhs_span, lhs, default_r), (rhs_span, rhs, default_l)]
            .into_iter()
            .find(|&(_, ty, beside)| {
                ty == Type::UNIT
                    && !takes_unit(beside)
                    && !open_any(beside)
                    && self
                        .one_layer(beside)
                        .is_none_or(|ok| !takes_unit(ok) && !open_any(ok))
            })
            .map(|(span, _, _)| span)
        {
            poison_pair(self);
            let _ = self.no_value(unit_span, NoValueCause::Plain);
            return;
        }
        if none.is_none()
            && let Some((side_span, want, got)) = [
                (rhs_span, default_l, default_r),
                (lhs_span, default_r, default_l),
            ]
            .into_iter()
            .find(|&(_, want, got)| beyond_one_layer(want, got))
        {
            poison_pair(self);
            let d = self.mismatch(side_span, None, want, got, Origin::None);
            self.diagnostics.error(d);
            return;
        }
        if let Some(i) = none {
            let other = if i == 0 { rhs } else { lhs };
            if !other.holds_infer()
                && !matches!(other.kind(), TypeKind::Optional(_))
                && self
                    .one_layer(other)
                    .is_none_or(|ok| !matches!(ok.kind(), TypeKind::Optional(_)))
            {
                poison_pair(self);
                self.diagnostics.error(DiagnosticKind::NeverNone {
                    value: non_none_path,
                    at: expr_span,
                });
                return;
            }
        }
        let pl = payload(default_l);
        let pr = payload(default_r);
        if (pl == Type::CHAR || pr == Type::CHAR)
            && let Some((num_span, num_ty)) = [(lhs_span, default_l, pl), (rhs_span, default_r, pr)]
                .into_iter()
                .find(|&(_, _, p)| p.is_number())
                .map(|(span, ty, _)| (span, ty))
        {
            poison_pair(self);
            let d = self.mismatch(num_span, None, Type::CHAR, num_ty, Origin::None);
            self.diagnostics.error(d);
            return;
        }
        let ty = if self.unify_use(lhs, rhs, head).is_ok() {
            self.table.resolve(lhs)
        } else if let TypeKind::Optional(inner) = lhs.kind()
            && self.unify_use(inner, rhs, head).is_ok()
        {
            self.table.resolve(lhs)
        } else if let TypeKind::Optional(inner) = rhs.kind()
            && self.unify_use(inner, lhs, head).is_ok()
        {
            self.table.resolve(rhs)
        } else if self.converts_to_any(rhs, lhs) {
            lhs
        } else if self.converts_to_any(lhs, rhs) {
            rhs
        } else {
            let l = self.table.default_open(lhs);
            let r = self.table.default_open(rhs);
            poison_pair(self);
            if payload(l).is_number() && payload(r).is_number() {
                let d = DiagnosticKind::JoinMismatch {
                    form: JoinFormName::Compare,
                    head,
                    groups: vec![
                        (self.open_name(l), vec![lhs_span]),
                        (self.open_name(r), vec![rhs_span]),
                    ],
                    parts: Vec::new(),
                    uses: Vec::new(),
                    integer_literal: None,
                    interfaces: Vec::new(),
                    fix: None,
                    same_iterator_name: false,
                };
                self.diagnostics.error(d);
            } else {
                let kind = DiagnosticKind::CannotCompare {
                    left: self.open_name(l),
                    right: self.open_name(r),
                    at: expr_span,
                    functions: is_fn_like(l) && is_fn_like(r),
                };
                self.diagnostics.error(kind);
            }
            return;
        };
        let ty = self.table.resolve(ty);
        if self.table.default_open(ty).holds_infer() {
            let at = [(0, lhs_span, lhs), (1, rhs_span, rhs)]
                .into_iter()
                .find(|&(i, _, t)| none != Some(i) && self.table.default_open(t).holds_infer())
                .or_else(|| {
                    [(0, lhs_span, lhs), (1, rhs_span, rhs)]
                        .into_iter()
                        .find(|&(_, _, t)| self.table.default_open(t).holds_infer())
                })
                .map_or(lhs_span, |(_, span, _)| span);
            let _ = self.report_open_use(at, ty);
            return;
        }
        if none.is_none() && is_fn_like(ty) {
            poison_pair(self);
            let kind = DiagnosticKind::CannotCompare {
                left: self.open_name(ty),
                right: self.open_name(ty),
                at: expr_span,
                functions: true,
            };
            self.diagnostics.error(kind);
            return;
        }
        if none.is_none()
            && self.operator_dispatch(ty, self.lang.eq, expr_span) == Operation::Missing
        {
            let op = if negated { "!=" } else { "==" };
            let ty_open = self.normalize_concrete(self.table.default_open(ty));
            poison_pair(self);
            let d = self.missing_operator(lhs_span, ty_open, op, self.lang.eq);
            self.error(d);
        }
    }

    /// Validates deferred operators after `write_back_with_locals` and lowers deferred string
    /// `+`, comparisons, equalities, and asserts in one post-order TIR pass.
    /// Resolves and normalizes a deferred operator type, or returns `None` when still open.
    fn settle_deferred_op_type(&self, table: &super::infer::Table, ty: Type) -> Option<Type> {
        let resolved = self.normalize_concrete(table.default_open(ty));
        (!resolved.holds_infer() && !table.reported_open(ty)).then_some(resolved)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "validates each deferred operator kind and builds the rewrite maps in one loop"
    )]
    pub(super) fn finish_deferred_ops<R: super::infer::WriteBack>(
        &mut self,
        table: &super::infer::Table,
        ops: Vec<DeferredOp>,
        result: &mut R,
    ) {
        let mut rewrites = DeferredRewrites {
            need_concat: false,
            compares: FxHashSet::default(),
            equals: FxHashMap::default(),
            assert_compares: FxHashMap::default(),
            assert_equals: FxHashMap::default(),
        };
        for op in ops {
            match op {
                DeferredOp::Binary {
                    op_span,
                    operator,
                    lhs_span,
                    ty,
                } => {
                    let Some(resolved) = self.settle_deferred_op_type(table, ty) else {
                        continue;
                    };
                    if resolved == Type::CHAR {
                        self.error(DiagnosticKind::ArithmeticOnChar { at: op_span });
                    } else if matches!(operator, Operator::Plus { .. }) && resolved == Type::STRING
                    {
                        rewrites.need_concat = true;
                    } else if !operator.takes().contains(&resolved) {
                        let base = payload(resolved);
                        let d = if resolved != base && operator.takes().contains(&base) {
                            self.mismatch(lhs_span, None, base, resolved, Origin::None)
                        } else {
                            self.takes_mismatch(lhs_span, operator.expected(), resolved)
                        };
                        self.diagnostics.error(d);
                    }
                }
                DeferredOp::Neg {
                    op_span,
                    operand_span,
                    ty,
                } => {
                    let Some(resolved) = self.settle_deferred_op_type(table, ty) else {
                        continue;
                    };
                    if let Some(int) = resolved.int_type()
                        && !int.is_signed()
                    {
                        let use_at = table.first_use_of(ty);
                        self.error(DiagnosticKind::NegatedU8 {
                            ty: int.name(),
                            max: int.max(),
                            at: op_span,
                            help: NegatedHelp::None,
                            use_at,
                        });
                    } else if !NEGATABLE.contains(&resolved) {
                        let base = payload(resolved);
                        let d = if resolved == Type::CHAR {
                            self.mismatch(operand_span, None, Type::I64, resolved, Origin::None)
                        } else if resolved != base && NEGATABLE.contains(&base) {
                            self.mismatch(operand_span, None, base, resolved, Origin::None)
                        } else {
                            self.takes_mismatch(operand_span, Expected::SignedNumber, resolved)
                        };
                        self.diagnostics.error(d);
                    }
                }
                DeferredOp::BitNot { operand_span, ty } => {
                    let Some(resolved) = self.settle_deferred_op_type(table, ty) else {
                        continue;
                    };
                    if resolved.int_type().is_none() {
                        let form = if resolved == Type::BOOL {
                            crate::diagnostic::NoOperatorForm::BoolBitNot
                        } else {
                            crate::diagnostic::NoOperatorForm::Operator { make: None }
                        };
                        self.error(DiagnosticKind::NoOperator {
                            ty: self.type_name(resolved),
                            op: "~".to_string(),
                            at: operand_span,
                            leaf: None,
                            form,
                            needs: None,
                        });
                    }
                }
                DeferredOp::Bitwise {
                    op,
                    compound,
                    lhs_span,
                    ty,
                } => {
                    let Some(resolved) = self.settle_deferred_op_type(table, ty) else {
                        continue;
                    };
                    if resolved.int_type().is_none() {
                        let shown_op = if compound {
                            format!("{op}=")
                        } else {
                            op.to_string()
                        };
                        let form = if resolved == Type::BOOL && compound {
                            match op {
                                "&" => crate::diagnostic::NoOperatorForm::BoolCompound {
                                    logical: "&&",
                                    place: self.source.quote(lhs_span),
                                },
                                "|" => crate::diagnostic::NoOperatorForm::BoolCompound {
                                    logical: "||",
                                    place: self.source.quote(lhs_span),
                                },
                                "^" => crate::diagnostic::NoOperatorForm::BoolCompoundXor,
                                _ => crate::diagnostic::NoOperatorForm::Operator { make: None },
                            }
                        } else if resolved == Type::BOOL && matches!(op, "&" | "|" | "^") {
                            crate::diagnostic::NoOperatorForm::BoolBitwise { op }
                        } else {
                            crate::diagnostic::NoOperatorForm::Operator { make: None }
                        };
                        self.error(DiagnosticKind::NoOperator {
                            ty: self.type_name(resolved),
                            op: shown_op,
                            at: lhs_span,
                            leaf: None,
                            form,
                            needs: None,
                        });
                    }
                }
                DeferredOp::Compare { span } => {
                    rewrites.compares.insert(span);
                }
                DeferredOp::Equal {
                    span,
                    negated,
                    none,
                    nan_side,
                } => {
                    rewrites.equals.insert(
                        span,
                        DeferredEqualLower {
                            negated,
                            none,
                            nan_side,
                        },
                    );
                }
                DeferredOp::AssertCompare {
                    cond_span,
                    lhs_span,
                    rhs_span,
                    op,
                } => {
                    rewrites.assert_compares.insert(
                        (lhs_span, rhs_span),
                        DeferredAssertCompareLower { cond_span, op },
                    );
                }
                DeferredOp::AssertEqual {
                    cond_span,
                    lhs_span,
                    rhs_span,
                    negated,
                    none,
                    nan_side,
                } => {
                    rewrites.assert_equals.insert(
                        (lhs_span, rhs_span),
                        DeferredAssertEqualLower {
                            cond_span,
                            negated,
                            none,
                            nan_side,
                        },
                    );
                }
            }
        }
        if !rewrites.is_empty() {
            #[cfg(test)]
            if rewrites.need_concat {
                super::reached("finish_deferred_ops");
            }
            result.each_root_mut(&mut |expr| self.rewrite_deferred_expr(expr, &rewrites));
            if rewrites.need_concat {
                result.each_stmt_mut(&mut rewrite_string_compound);
            }
        }
    }

    /// Whether a deferred operand type is still unresolved after write-back.
    fn is_open_deferred_type(ty: Type) -> bool {
        ty.holds_infer() || ty.has_assoc()
    }

    /// Computes how two settled equality operand types align, or `None` if incompatible or open.
    fn plan_deferred_equal_align(lt: Type, rt: Type) -> Option<(Type, EqualAlign)> {
        if Self::is_open_deferred_type(lt) || Self::is_open_deferred_type(rt) {
            return None;
        }
        if lt == rt {
            Some((lt, EqualAlign::Same))
        } else if fits(lt, rt) {
            Some((lt, EqualAlign::LiftRight))
        } else if fits(rt, lt) {
            Some((rt, EqualAlign::LiftLeft))
        } else {
            None
        }
    }

    /// Applies `align` to two settled equality operands.
    fn apply_deferred_equal_align(
        align: EqualAlign,
        settled_ty: Type,
        l: tir::Expr,
        r: tir::Expr,
    ) -> (tir::Expr, tir::Expr) {
        match align {
            EqualAlign::Same => (l, r),
            EqualAlign::LiftLeft => (super::wrap(l, settled_ty), r),
            EqualAlign::LiftRight => (l, super::wrap(r, settled_ty)),
        }
    }

    /// Emits `W0005` for a deferred equality with `f32.nan` or `f64.nan` when the settled partner
    /// is a matching float or optional float. Offers no fix because `.is_nan()` on an open local
    /// associated type does not type-check before the local settles.
    fn warn_deferred_nan(&mut self, nan_side: Option<DeferredNanSide>, negated: bool, at: Span) {
        let Some(nan) = nan_side else { return };
        self.diagnostics.warn(DiagnosticKind::NanComparison {
            ty: nan.nan_ty.name(),
            at,
            negated,
            fix: None,
        });
    }

    /// Rewrites deferred string additions, comparisons, equalities, and asserts in one post-order
    /// pass guarded by `ensure_stack`.
    #[expect(
        clippy::too_many_lines,
        reason = "handles each deferred TIR rewrite kind in one post-order pass"
    )]
    fn rewrite_deferred_expr(&mut self, expr: &mut tir::Expr, rewrites: &DeferredRewrites) {
        crate::conformance::ensure_stack(|| {
            expr.each_child_mut(&mut |child| self.rewrite_deferred_expr(child, rewrites));
            if rewrites.need_concat
                && expr.ty == Type::STRING
                && let tir::ExprKind::Binary {
                    op: tir::BinaryOp::Add,
                    lhs,
                    rhs,
                    ..
                } = &mut expr.kind
            {
                let lhs = std::mem::replace(lhs, Box::new(unit_value(Span::new(0, 0))));
                let rhs = std::mem::replace(rhs, Box::new(unit_value(Span::new(0, 0))));
                expr.kind = tir::ExprKind::Concat { lhs, rhs };
                return;
            }
            if rewrites.compares.contains(&expr.span)
                && let tir::ExprKind::Compare {
                    operands,
                    ops,
                    cover,
                } = &mut expr.kind
            {
                let settled_ty = operands[0].ty;
                if Self::is_open_deferred_type(settled_ty)
                    || !operands.iter().all(|op| op.ty == settled_ty)
                {
                    return;
                }
                let dispatch = if settled_ty == Type::STRING {
                    None
                } else if let Operation::Run(dispatch) = self.operation(settled_ty, self.lang.ord) {
                    Some(dispatch)
                } else {
                    return;
                };
                let span = expr.span;
                let operands = std::mem::take(operands);
                let ops = std::mem::take(ops);
                let cover = std::mem::take(cover);
                *expr = match dispatch {
                    None => self.string_chain(span, operands, &ops, &cover),
                    Some(dispatch) => self.ordered_chain_with_dispatch(
                        span, settled_ty, dispatch, operands, &ops, &cover,
                    ),
                };
                return;
            }
            if let Some(&info) = rewrites.equals.get(&expr.span)
                && let tir::ExprKind::Equal { lhs, rhs, .. } = &mut expr.kind
            {
                let (lt, rt) = (lhs.ty, rhs.ty);
                let Some((settled_ty, align)) = Self::plan_deferred_equal_align(lt, rt) else {
                    return;
                };
                let dispatch = match self.operation(settled_ty, self.lang.eq) {
                    Operation::Run(dispatch) => dispatch,
                    Operation::Missing if info.none.is_some() => Dispatch::Generated,
                    Operation::Missing | Operation::Poison => return,
                };
                let nan_at = lhs.span.to(rhs.span);
                let span = expr.span;
                if info.none.is_none() {
                    self.record_shown(lt, self.lang.eq);
                    self.record_shown(rt, self.lang.eq);
                }
                self.warn_deferred_nan(info.nan_side, info.negated, nan_at);
                if matches!(dispatch, Dispatch::Method { .. }) {
                    let written =
                        Lowered::Operator(self.lang.eq, if info.negated { "!=" } else { "==" });
                    self.spellings.insert(span, written);
                }
                let lhs = std::mem::replace(lhs, Box::new(unit_value(Span::new(0, 0))));
                let rhs = std::mem::replace(rhs, Box::new(unit_value(Span::new(0, 0))));
                let (l, r) = Self::apply_deferred_equal_align(align, settled_ty, *lhs, *rhs);
                *expr = self.spilled(span, Type::BOOL, vec![l, r], |operands| {
                    let [l, r]: [tir::Expr; 2] = operands
                        .try_into()
                        .expect("`spilled` should return two operands for deferred equality");
                    lang::equal(dispatch, info.negated, Box::new(l), Box::new(r), span)
                });
                return;
            }
            if let tir::ExprKind::Assert { kind, .. } = &mut expr.kind
                && let tir::AssertKind::Compare {
                    op,
                    dispatch: slot,
                    lhs,
                    rhs,
                } = kind
            {
                let key = (lhs.span, rhs.span);
                if let Some(&info) = rewrites.assert_compares.get(&key) {
                    let (lt, rt) = (lhs.ty, rhs.ty);
                    if Self::is_open_deferred_type(lt) || Self::is_open_deferred_type(rt) {
                        return;
                    }
                    if lt != rt {
                        return;
                    }
                    let settled_ty = lt;
                    let dispatch = if settled_ty == Type::STRING {
                        Dispatch::Generated
                    } else if let Operation::Run(dispatch) =
                        self.operation(settled_ty, self.lang.ord)
                    {
                        dispatch
                    } else {
                        return;
                    };
                    if self.is_move_only(settled_ty) {
                        let lhs = std::mem::replace(lhs, Box::new(unit_value(info.cond_span)));
                        let rhs = std::mem::replace(rhs, Box::new(unit_value(info.cond_span)));
                        let lowered = self.ordered_chain_with_dispatch(
                            info.cond_span,
                            settled_ty,
                            dispatch,
                            vec![*lhs, *rhs],
                            &[info.op],
                            &[],
                        );
                        *kind = tir::AssertKind::Bool(Box::new(lowered));
                        return;
                    }
                    self.dbg_shown.push((
                        self.body.state.owner,
                        settled_ty,
                        info.cond_span,
                        crate::diagnostic::ShownBy::Assert,
                    ));
                    if settled_ty != Type::STRING {
                        *slot = match dispatch {
                            Dispatch::Generated => tir::AssertCompareDispatch::Generated,
                            Dispatch::Method { func, types } => {
                                let written = Lowered::Operator(self.lang.ord, info.op.text());
                                self.spellings.insert(info.cond_span, written);
                                tir::AssertCompareDispatch::Method { func, types }
                            }
                        };
                    }
                } else if let Some(&info) = rewrites.assert_equals.get(&key) {
                    let (lt, rt) = (lhs.ty, rhs.ty);
                    let Some((settled_ty, align)) = Self::plan_deferred_equal_align(lt, rt) else {
                        return;
                    };
                    let dispatch = match self.operation(settled_ty, self.lang.eq) {
                        Operation::Run(dispatch) => dispatch,
                        Operation::Missing if info.none.is_some() => Dispatch::Generated,
                        Operation::Missing | Operation::Poison => return,
                    };
                    let nan_at = lhs.span.to(rhs.span);
                    if info.none.is_none() {
                        self.record_shown(lt, self.lang.eq);
                        self.record_shown(rt, self.lang.eq);
                    }
                    self.warn_deferred_nan(info.nan_side, info.negated, nan_at);
                    if matches!(dispatch, Dispatch::Method { .. }) {
                        let written =
                            Lowered::Operator(self.lang.eq, if info.negated { "!=" } else { "==" });
                        self.spellings.insert(info.cond_span, written);
                    }
                    let op = *op;
                    let lhs = std::mem::replace(lhs, Box::new(unit_value(info.cond_span)));
                    let rhs = std::mem::replace(rhs, Box::new(unit_value(info.cond_span)));
                    let (l, r) = Self::apply_deferred_equal_align(align, settled_ty, *lhs, *rhs);
                    if self.is_move_only(settled_ty) {
                        let lowered =
                            self.spilled(info.cond_span, Type::BOOL, vec![l, r], |operands| {
                                let [l, r]: [tir::Expr; 2] = operands.try_into().expect(
                                    "`spilled` should return two operands for deferred assert equality",
                                );
                                lang::equal(
                                    dispatch,
                                    info.negated,
                                    Box::new(l),
                                    Box::new(r),
                                    info.cond_span,
                                )
                            });
                        *kind = tir::AssertKind::Bool(Box::new(lowered));
                    } else {
                        self.dbg_shown.push((
                            self.body.state.owner,
                            settled_ty,
                            info.cond_span,
                            crate::diagnostic::ShownBy::Assert,
                        ));
                        let assert_dispatch = match info.none {
                            Some(i) => tir::AssertCompareDispatch::NonePresence {
                                negated: info.negated,
                                none_on_left: i == 0,
                            },
                            None => match dispatch {
                                Dispatch::Generated => tir::AssertCompareDispatch::Generated,
                                Dispatch::Method { func, types } => {
                                    tir::AssertCompareDispatch::Method { func, types }
                                }
                            },
                        };
                        *kind = tir::AssertKind::Compare {
                            op,
                            dispatch: assert_dispatch,
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                        };
                    }
                }
            }
        });
    }

    /// Evaluates `expr` as a compile-time integer constant using settled `IntType`s, memoized per
    /// `Span` in `TableState::known_ints`.
    pub(super) fn known_int(&mut self, expr: &tir::Expr) -> Option<(i128, IntType)> {
        if let Some(&cached) = self.table_state.known_ints.get(&expr.span) {
            return cached;
        }
        #[cfg(test)]
        super::SHIFT_FOLD_STEPS.set(super::SHIFT_FOLD_STEPS.get() + 1);
        let result = self.compute_known_int(expr);
        if self
            .table_state
            .known_ints
            .insert(expr.span, result)
            .is_none()
        {
            self.table_state.known_int_log.push(expr.span);
        }
        result
    }

    fn compute_known_int(&mut self, expr: &tir::Expr) -> Option<(i128, IntType)> {
        let int_ty = self.resolved(expr.ty).int_type()?;
        match &expr.kind {
            tir::ExprKind::Int(n) => int_ty.contains(*n).then_some((*n, int_ty)),
            tir::ExprKind::Unary { op, operand } => {
                let (v, _) = self.known_int(operand)?;
                match op {
                    tir::UnaryOp::Neg => {
                        let neg = v.checked_neg()?;
                        int_ty.contains(neg).then_some((neg, int_ty))
                    }
                    tir::UnaryOp::BitNot => Some((super::constant::bit_not_int(v, int_ty), int_ty)),
                    tir::UnaryOp::Not => None,
                }
            }
            tir::ExprKind::Binary { op, lhs, rhs, .. } => {
                // `shift_right_zero` is a method rejected in `const` (E0086).
                if matches!(op, tir::BinaryOp::ShrZero | tir::BinaryOp::ShrZeroUnchecked) {
                    return None;
                }
                let (l, _) = self.known_int(lhs)?;
                let (r, _) = self.known_int(rhs)?;
                super::constant::fold_int_binary(*op, l, r, int_ty).map(|v| (v, int_ty))
            }
            tir::ExprKind::Convert { operand, wrapping } => {
                let v = if let tir::ExprKind::Char(c) = &operand.kind {
                    i128::from(u32::from(*c))
                } else {
                    self.known_int(operand)?.0
                };
                if *wrapping {
                    Some((super::constant::wrap_int(v, int_ty), int_ty))
                } else {
                    int_ty.contains(v).then_some((v, int_ty))
                }
            }
            tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::ByteStr(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit
            | tir::ExprKind::Local(_)
            | tir::ExprKind::FuncRef { .. }
            | tir::ExprKind::Closure { .. }
            | tir::ExprKind::Call { .. }
            | tir::ExprKind::CallValue { .. }
            | tir::ExprKind::InterfaceCall { .. }
            | tir::ExprKind::Variant { .. }
            | tir::ExprKind::Struct { .. }
            | tir::ExprKind::StructField { .. }
            | tir::ExprKind::Wrap(_)
            | tir::ExprKind::ToAny(_)
            | tir::ExprKind::DynCall { .. }
            | tir::ExprKind::Print { .. }
            | tir::ExprKind::Dbg { .. }
            | tir::ExprKind::Panic(_)
            | tir::ExprKind::ReadLine
            | tir::ExprKind::MainFailed { .. }
            | tir::ExprKind::TypeName(_)
            | tir::ExprKind::ArrayLit(_)
            | tir::ExprKind::ArrayFill { .. }
            | tir::ExprKind::Index { .. }
            | tir::ExprKind::Slice { .. }
            | tir::ExprKind::Len(_)
            | tir::ExprKind::Chars(_)
            | tir::ExprKind::Bytes(_)
            | tir::ExprKind::ToBytes { .. }
            | tir::ExprKind::FromBytes { .. }
            | tir::ExprKind::Words(_)
            | tir::ExprKind::Lines(_)
            | tir::ExprKind::File { .. }
            | tir::ExprKind::FromChars(_)
            | tir::ExprKind::Math { .. }
            | tir::ExprKind::Move { .. }
            | tir::ExprKind::Interpolate { .. }
            | tir::ExprKind::Concat { .. }
            | tir::ExprKind::Compare { .. }
            | tir::ExprKind::Equal { .. }
            | tir::ExprKind::If { .. }
            | tir::ExprKind::IfSome { .. }
            | tir::ExprKind::Match { .. }
            | tir::ExprKind::Is { .. }
            | tir::ExprKind::Loop { .. }
            | tir::ExprKind::Break { .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::Return(_)
            | tir::ExprKind::Block(_)
            | tir::ExprKind::Pop { .. }
            | tir::ExprKind::MutCall { .. }
            | tir::ExprKind::Assert { .. } => None,
        }
    }

    /// Returns the known constant mask `c` when `expr` is `e & c` or `c & e`.
    fn known_mask(&mut self, expr: &tir::Expr) -> Option<i128> {
        let tir::ExprKind::Binary {
            op: tir::BinaryOp::BitAnd,
            lhs,
            rhs,
            ..
        } = &expr.kind
        else {
            return None;
        };
        if let Some((c, _)) = self.known_int(rhs) {
            return Some(c);
        }
        self.known_int(lhs).map(|(c, _)| c)
    }

    /// Checks a shift amount against `lhs_ty` and returns the unchecked shift variant when the
    /// amount or mask is proven in range. Defers the decision when `lhs_ty` is still open.
    pub(super) fn check_shift_amount(
        &mut self,
        base_op: tir::BinaryOp,
        shift_span: Span,
        lhs_ty: Type,
        rhs: &tir::Expr,
    ) -> tir::BinaryOp {
        let unchecked = unchecked_shift(base_op);
        let resolved_lhs = self.resolved(lhs_ty);
        if let Some((amount, _)) = self.known_int(rhs) {
            if let Some(int_ty) = resolved_lhs.int_type() {
                let width = i128::from(int_ty.bytes() * 8);
                if amount < 0 || amount >= width {
                    self.error(DiagnosticKind::ShiftOutOfRange {
                        at: rhs.span,
                        amount,
                        ty: int_ty.name(),
                        max: u8::try_from(width - 1).expect("bit width should fit in u8"),
                    });
                    return base_op;
                }
                return unchecked;
            }
            if resolved_lhs.holds_infer() {
                self.table_state.deferred_shifts.push(DeferredShift {
                    lhs_ty,
                    shift_span,
                    amount_span: rhs.span,
                    bound: ShiftBound::Exact(amount),
                });
            }
            return base_op;
        }
        if let Some(mask) = self.known_mask(rhs) {
            if let Some(int_ty) = resolved_lhs.int_type() {
                let width = i128::from(int_ty.bytes() * 8);
                return if mask >= 0 && mask < width {
                    unchecked
                } else {
                    base_op
                };
            }
            if resolved_lhs.holds_infer() {
                self.table_state.deferred_shifts.push(DeferredShift {
                    lhs_ty,
                    shift_span,
                    amount_span: rhs.span,
                    bound: ShiftBound::Mask(mask),
                });
            }
        }
        base_op
    }

    /// Resolves deferred shift range checks and upgrades in-range open shifts to unchecked ops
    /// across both `ExprKind::Binary` and `Stmt::Compound`.
    pub(super) fn finish_deferred_shifts(
        &mut self,
        table: &super::infer::Table,
        shifts: Vec<DeferredShift>,
        rewrite: impl FnOnce(&mut dyn FnMut(&mut tir::Expr), &mut dyn FnMut(&mut tir::Stmt)),
    ) {
        let mut to_unchecked = FxHashSet::default();
        for entry in shifts {
            if table.reported_open(entry.lhs_ty) {
                continue;
            }
            let Some(int_ty) = self
                .normalize_concrete(table.default_open(entry.lhs_ty))
                .int_type()
            else {
                continue;
            };
            let width = i128::from(int_ty.bytes() * 8);
            match entry.bound {
                ShiftBound::Exact(amount) => {
                    if amount < 0 || amount >= width {
                        self.error(DiagnosticKind::ShiftOutOfRange {
                            at: entry.amount_span,
                            amount,
                            ty: int_ty.name(),
                            max: u8::try_from(width - 1).expect("bit width should fit in u8"),
                        });
                    } else {
                        to_unchecked.insert(entry.shift_span);
                    }
                }
                ShiftBound::Mask(mask) => {
                    if mask >= 0 && mask < width {
                        to_unchecked.insert(entry.shift_span);
                    }
                }
            }
        }
        if !to_unchecked.is_empty() {
            rewrite(
                &mut |expr| upgrade_shift_expr(expr, &to_unchecked),
                &mut |stmt| upgrade_shift_stmt(stmt, &to_unchecked),
            );
        }
    }

    /// Joins an open `Expectation::Member` operand so branch conflicts report at their head.
    fn join_member_operand(
        &mut self,
        span: Span,
        op_text: &str,
        operand: &ast::Expr,
        checked: &mut Checked,
    ) -> Result<(), Reported> {
        if let Some(ty) = type_of(checked).filter(|&ty| self.table.is_open_var(ty)) {
            let (form, head) = self
                .own_join(operand)
                .unwrap_or_else(|| (JoinForm::Operator, self.source.head(span, op_text.len())));
            let values = std::slice::from_mut(checked);
            let joined =
                self.join_operands(form, head, (&[operand], values), None, |_, _, _| None)?;
            self.unify(ty, joined);
        }
        match checked {
            Ok(value) => value.ty = self.resolved(value.ty),
            Err(failed) => {
                failed.ty = failed.ty.map(|ty| self.resolved(ty));
            }
        }
        Ok(())
    }

    /// Poisons `open` and reports `NoOperator` for `op` against an open float's default type.
    fn reject_open_float(&mut self, ty: Type, op: String, at: Span, open: &[Checked]) -> Reported {
        let closed = self.normalize_concrete(self.table.default_open(ty));
        self.poison_open(open);
        self.error(DiagnosticKind::NoOperator {
            ty: self.type_name(closed),
            op,
            at,
            leaf: None,
            form: crate::diagnostic::NoOperatorForm::Operator { make: None },
            needs: None,
        })
    }

    /// Checks unary bitwise `~`.
    pub(super) fn bit_not(
        &mut self,
        span: Span,
        operand: &ast::Expr,
        expected: Expectation,
    ) -> Result<(Type, (Checked, bool)), Poisoned> {
        let given = match expected.ty().and_then(Type::int_type) {
            Some(int_ty) if matches!(operand.kind, ExprKind::Int { .. }) => {
                Expectation::Required(int_ty.ty(), Origin::None)
            }
            _ => Expectation::Member,
        };
        let guide = expected
            .ty()
            .map(payload)
            .filter(|ty| ty.is_int())
            .or_else(|| {
                self.pick_guide(span)
                    .map(|(ty, _)| payload(ty))
                    .filter(|ty| ty.is_int())
            })
            .map(|ty| (operand.span, ty, super::PickMode::Exact));
        let checked = self.with_pick_guide(guide, |c| c.value(operand, given));
        let mut checked = self.refuse_unit(operand, checked);
        if let Err(reported) = self.join_member_operand(span, "~", operand, &mut checked) {
            return Err(Poisoned::untyped(reported));
        }
        if let Err(ref failed) = checked
            && failed.ty.is_none()
        {
            return Err(checked.expect_err("matched Err above"));
        }
        if let Some(ty) = type_of(&checked)
            && (self.table.is_open_var(ty) || self.is_open_local_assoc(ty))
        {
            let open_assoc = self.is_open_local_assoc(ty);
            if self.table.first_conflict_in(ty).is_some() {
                return Err(Poisoned::untyped(self.proof(span)));
            }
            if self.table.is_open_float(ty) {
                return Err(Poisoned::untyped(self.reject_open_float(
                    ty,
                    "~".to_string(),
                    operand.span,
                    &[checked],
                )));
            }
            let target = expected
                .ty()
                .filter(|_| !open_assoc)
                .and_then(Type::int_type);
            if let Some(int_ty) = target
                && self.unify_use(ty, int_ty.ty(), operand.span).is_ok()
            {
                let ty = int_ty.ty();
                match &mut checked {
                    Ok(value) => value.ty = ty,
                    Err(failed) => failed.ty = Some(ty),
                }
                return Ok((ty, (checked, false)));
            }
            let ty = if !open_assoc && self.table.default_open(ty) == Type::I64 {
                self.table.narrow_to_integer(ty);
                ty
            } else if self.table.holds_local(ty) {
                self.table_state.deferred_ops.push(DeferredOp::BitNot {
                    operand_span: operand.span,
                    ty,
                });
                ty
            } else {
                let int = self.table.fresh(Kind::Integer, span);
                self.unify(ty, int);
                int
            };
            let ty = self.close_number(ty, (span, span), expected)?;
            return Ok((ty, (checked, false)));
        }
        let checked = self.close_open(checked, Expectation::None);
        let Some(ty) = type_of(&checked) else {
            return Err(checked.expect_err("failed operand should carry error"));
        };
        if ty.has_param() {
            return Err(Poisoned::untyped(self.param_lacks(operand.span, ty, "~")));
        }
        if ty.int_type().is_some() {
            return Ok((ty, (checked, false)));
        }
        let form = if ty == Type::BOOL
            && !expected
                .ty()
                .is_some_and(|t| self.table.default_open(t).is_int())
        {
            crate::diagnostic::NoOperatorForm::BoolBitNot
        } else {
            crate::diagnostic::NoOperatorForm::Operator { make: None }
        };
        let reported = self.error(DiagnosticKind::NoOperator {
            ty: self.type_name(ty),
            op: "~".to_string(),
            at: operand.span,
            leaf: None,
            form,
            needs: None,
        });
        Err(Poisoned::untyped(reported))
    }

    /// Checks binary `&`, `|`, `^`, and compound `&=`, `|=`, `^=`.
    #[expect(
        clippy::too_many_lines,
        reason = "implements the numbered operand precedence rules for bitwise ops in one place"
    )]
    fn bitwise_binary(
        &mut self,
        span: Span,
        (op, op_span): (ast::BinaryOp, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        expected: Expectation,
        (compound, read): (bool, Option<Checked>),
    ) -> Checked {
        let tir_op = match op {
            ast::BinaryOp::BitAnd => tir::BinaryOp::BitAnd,
            ast::BinaryOp::BitOr => tir::BinaryOp::BitOr,
            ast::BinaryOp::BitXor => tir::BinaryOp::BitXor,
            _ => unreachable!("only `&`, `|`, and `^` call `bitwise_binary`"),
        };
        let op_text = op.text();
        let shown_op = if compound {
            format!("{op_text}=")
        } else {
            op_text.to_string()
        };
        let number = match expected {
            Expectation::Required(ty, origin) if !compound && payload(ty).is_int() => {
                Some((payload(ty), origin))
            }
            _ => None,
        };
        let read = if compound {
            let l = match read {
                Some(r) => r,
                None => self.value(lhs, Expectation::Member),
            };
            let l = self.refuse_unit(lhs, l);
            let l_ty_opt = type_of(&l).map(|t| self.resolved(t));
            if let Some(l_ty) = l_ty_opt
                && !l_ty.holds_infer()
            {
                if l_ty.has_param() {
                    drop(self.expr(rhs, Expectation::Poisoned));
                    return Err(Poisoned::untyped(
                        self.param_lacks(lhs.span, l_ty, &shown_op),
                    ));
                }
                if l_ty.int_type().is_none() {
                    let r = self.value(rhs, Expectation::Poisoned);
                    let r = self.refuse_unit(rhs, r);
                    if let Err(ref failed) = r
                        && failed.ty.is_none()
                    {
                        return r;
                    }
                    if let Some(r_ty) = type_of(&r).filter(|t| t.has_param()) {
                        return Err(Poisoned::untyped(
                            self.param_lacks(rhs.span, r_ty, &shown_op),
                        ));
                    }
                    let form = if l_ty == Type::BOOL {
                        match op {
                            ast::BinaryOp::BitAnd => {
                                crate::diagnostic::NoOperatorForm::BoolCompound {
                                    logical: "&&",
                                    place: self.source.quote(lhs.span),
                                }
                            }
                            ast::BinaryOp::BitOr => {
                                crate::diagnostic::NoOperatorForm::BoolCompound {
                                    logical: "||",
                                    place: self.source.quote(lhs.span),
                                }
                            }
                            ast::BinaryOp::BitXor => {
                                crate::diagnostic::NoOperatorForm::BoolCompoundXor
                            }
                            _ => unreachable!("only `&`, `|`, `^` call `bitwise_binary`"),
                        }
                    } else {
                        crate::diagnostic::NoOperatorForm::Operator { make: None }
                    };
                    let reported = self.error(DiagnosticKind::NoOperator {
                        ty: self.type_name(l_ty),
                        op: shown_op,
                        at: lhs.span,
                        leaf: None,
                        form,
                        needs: None,
                    });
                    return Err(Poisoned::untyped(reported));
                }
                let r = self.value(rhs, Expectation::Required(l_ty, Origin::None));
                let r = self.refuse_unit(rhs, r);
                let (r, r_mismatch) = if let Some(r_ty) = type_of(&r).filter(|t| t.has_param()) {
                    (
                        Err(Poisoned::untyped(
                            self.param_lacks(rhs.span, r_ty, &shown_op),
                        )),
                        true,
                    )
                } else {
                    self.settled(rhs, r, Expectation::Required(l_ty, Origin::None))
                };
                let kind = l
                    .and_then(|l| {
                        r.map(|r| tir::ExprKind::Binary {
                            op: tir_op,
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                            cover: None,
                        })
                    })
                    .map_err(|failed| failed.reported());
                return typed(span, l_ty, r_mismatch, kind);
            }
            Some(l)
        } else {
            read
        };
        let [l, r]: [Checked; 2] = self
            .check_integer_operands(&[lhs, rhs], span, number.map(|(t, _)| t), None, read, true)
            .try_into()
            .unwrap_or_else(|_| {
                panic!("`check_integer_operands` should return one result per operand")
            });
        let mut checked = [self.refuse_unit(lhs, l), self.refuse_unit(rhs, r)];
        if let Some(reported) = checked.iter().find_map(untyped) {
            self.poison_open(&checked);
            return Err(Poisoned::untyped(reported));
        }
        if checked
            .iter()
            .filter_map(type_of)
            .any(|ty| self.table.first_conflict_in(ty).is_some())
        {
            self.poison_open(&checked);
            return Err(Poisoned::untyped(self.proof(op_span))); // proof: quiet reader after conflict
        }
        let pre: [Type; 2] = [
            type_of(&checked[0]).map_or(Type::UNIT, |t| self.resolved(t)),
            type_of(&checked[1]).map_or(Type::UNIT, |t| self.resolved(t)),
        ];
        if let Some((err_span, ty)) = [(lhs.span, pre[0]), (rhs.span, pre[1])]
            .into_iter()
            .find(|(_, ty)| ty.has_param())
        {
            self.poison_open(&checked);
            return Err(Poisoned::untyped(self.param_lacks(err_span, ty, &shown_op)));
        }
        let pre_is_open_int: [bool; 2] = [
            self.table.is_open_var(pre[0]) && self.table.default_open(pre[0]) == Type::I64,
            self.table.is_open_var(pre[1]) && self.table.default_open(pre[1]) == Type::I64,
        ];
        let pre_is_open_float: [bool; 2] = [
            self.table.is_open_float(pre[0]),
            self.table.is_open_float(pre[1]),
        ];
        if let Some(bool_span) = if pre[0] == Type::BOOL
            && (pre[1] == Type::BOOL || pre[1].is_int() || pre_is_open_int[1])
        {
            Some(lhs.span)
        } else if pre[1] == Type::BOOL && (pre[0].is_int() || pre_is_open_int[0]) {
            Some(rhs.span)
        } else {
            None
        } {
            self.poison_open(&checked);
            let form = if compound {
                crate::diagnostic::NoOperatorForm::Operator { make: None }
            } else {
                crate::diagnostic::NoOperatorForm::BoolBitwise { op: op_text }
            };
            let reported = self.error(DiagnosticKind::NoOperator {
                ty: "bool".to_string(),
                op: shown_op,
                at: bool_span,
                leaf: None,
                form,
                needs: None,
            });
            return Err(Poisoned::untyped(reported));
        }
        let form = if compound {
            JoinForm::Compound { assigned: 0 }
        } else {
            JoinForm::Operator
        };
        let joined = self.join_operands(
            form,
            op_span,
            (&[lhs, rhs], &mut checked),
            number,
            |c, _, own| {
                for (open_idx, other_idx, bad_span) in [(0, 1, rhs.span), (1, 0, lhs.span)] {
                    if pre_is_open_int[open_idx]
                        && let Some(bad_ty) = own[other_idx]
                        && !bad_ty.is_int()
                    {
                        return Some(c.error(DiagnosticKind::NoOperator {
                            ty: c.type_name(bad_ty),
                            op: shown_op.clone(),
                            at: bad_span,
                            leaf: None,
                            form: crate::diagnostic::NoOperatorForm::Operator { make: None },
                            needs: None,
                        }));
                    }
                }
                None
            },
        );
        let ty = match joined {
            Ok(ty) => self.table.resolve(ty),
            Err(reported) => {
                self.poison_open(&checked);
                return Err(Poisoned::untyped(reported));
            }
        };
        let open_assoc = self.is_open_local_assoc(ty);
        let ty = if open_assoc || self.table.is_open_var(ty) {
            if self.table.is_open_float(ty) {
                let bad_span = if pre_is_open_float[0] {
                    lhs.span
                } else if pre_is_open_float[1] {
                    rhs.span
                } else {
                    lhs.span
                };
                return Err(Poisoned::untyped(
                    self.reject_open_float(ty, shown_op, bad_span, &checked),
                ));
            }
            if !open_assoc && self.table.default_open(ty) == Type::I64 {
                self.table.narrow_to_integer(ty);
                ty
            } else if self.table.holds_local(ty) {
                self.table_state.deferred_ops.push(DeferredOp::Bitwise {
                    op: op_text,
                    compound,
                    lhs_span: lhs.span,
                    ty,
                });
                ty
            } else {
                let int = self.table.fresh(Kind::Integer, op_span);
                let _ = self.unify(ty, int);
                self.table.resolve(ty)
            }
        } else {
            let closed = self.normalize_concrete(self.table.default_open(ty));
            if closed.int_type().is_none() {
                let bad_span = if !pre[0].is_int() && !pre_is_open_int[0] {
                    lhs.span
                } else {
                    rhs.span
                };
                self.poison_open(&checked);
                let reported = self.error(DiagnosticKind::NoOperator {
                    ty: self.type_name(closed),
                    op: shown_op,
                    at: bad_span,
                    leaf: None,
                    form: crate::diagnostic::NoOperatorForm::Operator { make: None },
                    needs: None,
                });
                return Err(Poisoned::untyped(reported));
            }
            closed
        };
        let out_ty = if ty.holds_infer() {
            self.close_number(ty, (op_span, span), expected)?
        } else {
            ty
        };
        let [l, r] = checked;
        let kind = l
            .and_then(|l| {
                r.map(|r| tir::ExprKind::Binary {
                    op: tir_op,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                    cover: None,
                })
            })
            .map_err(|failed| failed.reported());
        typed(span, out_ty, false, kind)
    }

    /// Checks shift operators `<<`, `>>`, and compound `<<=`, `>>=`.
    #[expect(
        clippy::too_many_lines,
        reason = "checks lhs rules, open-var deferral, rhs rules, and shift bounds in one place"
    )]
    fn shift_binary(
        &mut self,
        span: Span,
        (op, op_span): (ast::BinaryOp, Span),
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        expected: Expectation,
        (compound, read): (bool, Option<Checked>),
    ) -> Checked {
        let base_op = match op {
            ast::BinaryOp::Shl => tir::BinaryOp::Shl,
            ast::BinaryOp::Shr => tir::BinaryOp::Shr,
            _ => unreachable!("only `<<` and `>>` call `shift_binary`"),
        };
        let shown_op = if compound {
            format!("{}=", op.text())
        } else {
            op.text().to_string()
        };
        let guide = (!compound)
            .then(|| {
                expected
                    .ty()
                    .map(payload)
                    .filter(|ty| ty.is_int())
                    .or_else(|| {
                        self.pick_guide(span)
                            .map(|(ty, _)| payload(ty))
                            .filter(|ty| ty.is_int())
                    })
            })
            .flatten()
            .map(|ty| (lhs.span, ty, super::PickMode::Exact));
        let mut l = match read {
            Some(r) => r,
            None => self.with_pick_guide(guide, |c| c.value(lhs, Expectation::Member)),
        };
        l = self.refuse_unit(lhs, l);
        if !compound && let Err(reported) = self.join_member_operand(span, op.text(), lhs, &mut l) {
            return Err(Poisoned::untyped(reported));
        }
        let l_ty_opt = type_of(&l).map(|t| self.resolved(t));
        if let Some(l_ty) = l_ty_opt {
            if l_ty.has_param() {
                drop(self.expr(rhs, Expectation::Poisoned));
                return Err(Poisoned::untyped(
                    self.param_lacks(lhs.span, l_ty, &shown_op),
                ));
            }
            if (!self.table.is_open_var(l_ty)
                && !self.is_open_local_assoc(l_ty)
                && l_ty.int_type().is_none())
                || self.table.is_open_float(l_ty)
            {
                let closed_ty = if self.table.is_open_float(l_ty) {
                    self.poison_open(std::slice::from_ref(&l));
                    self.normalize_concrete(self.table.default_open(l_ty))
                } else {
                    let l_closed = self.close_open(l, Expectation::None);
                    let closed_ty = type_of(&l_closed).unwrap_or(l_ty);
                    l = l_closed;
                    closed_ty
                };
                let r = self.value(rhs, Expectation::Poisoned);
                let r = self.refuse_unit(rhs, r);
                if let Err(ref failed) = r
                    && failed.ty.is_none()
                {
                    return r;
                }
                if let Err(ref failed) = l
                    && failed.ty.is_none()
                {
                    return l;
                }
                let reported = self.error(DiagnosticKind::NoOperator {
                    ty: self.type_name(closed_ty),
                    op: shown_op,
                    at: lhs.span,
                    leaf: None,
                    form: crate::diagnostic::NoOperatorForm::Operator { make: None },
                    needs: None,
                });
                return Err(Poisoned::untyped(reported));
            }
        }
        let l_ty = l_ty_opt.map(|ty| {
            let open_assoc = self.is_open_local_assoc(ty);
            if open_assoc || self.table.is_open_var(ty) {
                if !open_assoc && self.table.default_open(ty) == Type::I64 {
                    self.table.narrow_to_integer(ty);
                    ty
                } else if self.table.holds_local(ty) {
                    self.table_state.deferred_ops.push(DeferredOp::Bitwise {
                        op: op.text(),
                        compound,
                        lhs_span: lhs.span,
                        ty,
                    });
                    ty
                } else {
                    let int = self.table.fresh(Kind::Integer, op_span);
                    let _ = self.unify(ty, int);
                    self.table.resolve(ty)
                }
            } else {
                ty
            }
        });
        let r = self.value(rhs, Expectation::Required(Type::I64, Origin::ShiftAmount));
        let r = self.refuse_unit(rhs, r);
        let (r, r_mismatch) = if let Some(r_ty) = type_of(&r).filter(|t| t.has_param()) {
            self.poison_open(&[l]);
            return Err(Poisoned::untyped(
                self.param_lacks(rhs.span, r_ty, &shown_op),
            ));
        } else {
            self.settled(
                rhs,
                r,
                Expectation::Required(Type::I64, Origin::ShiftAmount),
            )
        };
        if let Err(ref failed) = l
            && failed.ty.is_none()
        {
            return l;
        }
        let Some(out_ty) = l_ty else {
            return Err(l.expect_err("failed left operand should carry error"));
        };
        let kind = l
            .and_then(|l| {
                r.map(|r| {
                    let final_op = self.check_shift_amount(base_op, span, l.ty, &r);
                    tir::ExprKind::Binary {
                        op: final_op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                        cover: None,
                    }
                })
            })
            .map_err(|failed| failed.reported());
        typed(span, out_ty, r_mismatch, kind)
    }
}

fn unchecked_shift(op: tir::BinaryOp) -> tir::BinaryOp {
    match op {
        tir::BinaryOp::Shl => tir::BinaryOp::ShlUnchecked,
        tir::BinaryOp::Shr => tir::BinaryOp::ShrUnchecked,
        tir::BinaryOp::ShrZero => tir::BinaryOp::ShrZeroUnchecked,
        other => other,
    }
}

fn upgrade_shift_expr(expr: &mut tir::Expr, to_unchecked: &FxHashSet<Span>) {
    expr.each_child_mut(&mut |child| upgrade_shift_expr(child, to_unchecked));
    if to_unchecked.contains(&expr.span)
        && let tir::ExprKind::Binary { op, .. } = &mut expr.kind
    {
        *op = unchecked_shift(*op);
    }
}

fn upgrade_shift_stmt(stmt: &mut tir::Stmt, to_unchecked: &FxHashSet<Span>) {
    if let tir::Stmt::Compound { op, span, .. } = stmt
        && to_unchecked.contains(span)
    {
        *op = unchecked_shift(*op);
    }
}

/// Rewrites `Stmt::Compound { op: Add }` whose settled value type is `string` into `Append`.
fn rewrite_string_compound(stmt: &mut tir::Stmt) {
    if let tir::Stmt::Compound {
        place,
        op: tir::BinaryOp::Add,
        value,
        cover,
        ..
    } = stmt
        && value.ty == Type::STRING
    {
        let place = std::mem::replace(place, tir::Place::Local(tir::LocalId(0)));
        let value = std::mem::replace(value, unit_value(Span::new(0, 0)));
        let cover = std::mem::take(cover);
        *stmt = tir::Stmt::Append {
            place,
            value,
            cover,
        };
    }
}

/// The operator whose operands `integers` checks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operator {
    /// A comparison chain.
    Compare,
    /// `+`, which also joins `string`s; `compound` for a compound assignment's.
    Plus { compound: bool },
    /// `- * / %`; `compound` for a compound assignment's.
    Arithmetic { compound: bool },
}

impl Operator {
    /// Whether the operator is that of a compound assignment, whose left side is its place.
    fn compound(self) -> bool {
        matches!(
            self,
            Operator::Plus { compound: true } | Operator::Arithmetic { compound: true }
        )
    }

    /// The form of the join of its two operands.
    fn join_form(self) -> JoinForm {
        match self {
            Operator::Compare => JoinForm::Compare,
            op if op.compound() => JoinForm::Compound { assigned: 0 },
            _ => JoinForm::Operator,
        }
    }

    /// The expectation wording for a mismatch on this operator.
    pub(super) fn expected(self) -> Expected {
        match self {
            Operator::Plus { .. } => Expected::NumberOrString,
            Operator::Arithmetic { .. } => Expected::Number,
            Operator::Compare => {
                unreachable!("`takes_mismatch` should only run for arithmetic and `+` operators")
            }
        }
    }

    /// The types the operator takes.
    pub(super) fn takes(self) -> &'static [Type] {
        const COMPARE_TYPES: [Type; NumberType::ACTIVE.len() + 2] =
            active_with(&[Type::CHAR, Type::STRING]);
        const PLUS_TYPES: [Type; NumberType::ACTIVE.len() + 1] = active_with(&[Type::STRING]);
        const ARITHMETIC_TYPES: [Type; NumberType::ACTIVE.len()] = active_with(&[]);
        match self {
            Operator::Compare => &COMPARE_TYPES,
            Operator::Plus { .. } => &PLUS_TYPES,
            Operator::Arithmetic { .. } => &ARITHMETIC_TYPES,
        }
    }
}

/// Collects `NumberType::ACTIVE` followed by `extras`.
const fn active_with<const N: usize>(extras: &[Type]) -> [Type; N] {
    let mut out = [Type::UNIT; N];
    let mut i = 0;
    while i < NumberType::ACTIVE.len() {
        out[i] = NumberType::ACTIVE[i].ty();
        i += 1;
    }
    let mut j = 0;
    while j < extras.len() {
        out[i + j] = extras[j];
        j += 1;
    }
    assert!(i + j == N, "operator type table length mismatch");
    out
}

const fn is_negatable(number: NumberType) -> bool {
    match number {
        NumberType::Int(int) => int.is_signed(),
        NumberType::Float(_) => true,
    }
}

const NEGATABLE_COUNT: usize = {
    let mut count = 0;
    let mut i = 0;
    while i < NumberType::ACTIVE.len() {
        if is_negatable(NumberType::ACTIVE[i]) {
            count += 1;
        }
        i += 1;
    }
    count
};

const NEGATABLE_TYPES: [Type; NEGATABLE_COUNT] = {
    let mut out = [Type::UNIT; NEGATABLE_COUNT];
    let mut i = 0;
    let mut w = 0;
    while i < NumberType::ACTIVE.len() {
        if is_negatable(NumberType::ACTIVE[i]) {
            out[w] = NumberType::ACTIVE[i].ty();
            w += 1;
        }
        i += 1;
    }
    assert!(w == NEGATABLE_COUNT, "negatable type table length mismatch");
    out
};

/// The types unary `-` takes. Unsigned integers are their own error: they cannot be negative.
pub(super) const NEGATABLE: &[Type] = &NEGATABLE_TYPES;

/// The span of the operator token `text` between the operands at `left` and `right`: the head of
/// their join. Skips whitespace and `//` comments so comment text cannot take the span.
fn operator_head(source: &super::Source<'_>, [left, right]: [Span; 2], text: &str) -> Span {
    source.token_in_gap(Span::new(left.end(), right.start()), text)
}

/// A `unit` value at `span`, in the place of a value that is not checked yet.
fn unit_value(span: Span) -> tir::Expr {
    tir::Expr::new(tir::ExprKind::Unit, Type::UNIT, span)
}

/// Each of `checked` failed, as `reported` proves: the operator's operands after its report.
fn fail_all(checked: Vec<Checked>, reported: Reported) -> Vec<Checked> {
    (checked.into_iter())
        .map(|_| Err(Poisoned::untyped(reported)))
        .collect()
}

/// The proof of the failure of `checked` when it failed with no type.
fn untyped(checked: &Checked) -> Option<Reported> {
    match checked {
        Err(failed) if failed.ty.is_none() => Some(failed.reported()),
        _ => None,
    }
}

/// Whether arithmetic over operands of the types `own` is on a `char`: a `char` beside a
/// `string` under `+` is a value that the `string` takes, and is reported against it.
fn on_char(operator: Operator, own: &[Option<Type>]) -> bool {
    own.contains(&Some(Type::CHAR))
        && !(matches!(operator, Operator::Plus { .. }) && own.contains(&Some(Type::STRING)))
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{NEGATABLE, Operator, active_with, is_negatable};
    use crate::number::NumberType;
    use crate::types::Type;

    #[test]
    fn operator_type_tables_should_match_active_and_negatable_numbers() {
        let base: [Type; NumberType::ACTIVE.len()] = active_with(&[]);
        assert_eq!(
            base.as_slice(),
            Operator::Arithmetic { compound: false }.takes()
        );
        let with_str: [Type; NumberType::ACTIVE.len() + 1] = active_with(&[Type::STRING]);
        assert_eq!(
            with_str.as_slice(),
            Operator::Plus { compound: false }.takes()
        );
        let negatable: Vec<Type> = NumberType::ACTIVE
            .iter()
            .copied()
            .filter(|&n| is_negatable(n))
            .map(NumberType::ty)
            .collect();
        assert_eq!(negatable.as_slice(), NEGATABLE);
    }
}
