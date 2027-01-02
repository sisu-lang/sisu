//! Array expressions: literals and their element join, `[v; n]`, indexing and methods.

use super::branch::branch_expectation;
use super::expr::{no_member_suggested, path, read_jump, typed};
use super::generic::{PickWait, mismatch_poison, mismatched};
use super::join::{Heading, JoinForm, JoinMember, Place};
use super::place::{Change, is_struct};
use super::reports::Reported;
use super::{Checked, Checker, Declared, Expectation, Misfit, Origin, Poisoned, type_of};
use crate::ast;
use crate::diagnostic::{
    Definition, Diagnostic, DiagnosticKind, Expected, IndexUsage, Literal, OptionalUnwrap,
    UnwrapHelp,
};
use crate::source::Span;
use crate::tir::{self, Type, TypeKind};

/// The methods of an array that the compiler writes, with their parameter counts. `push` and
/// `pop` are not answered here: they write their receiver's place, which `Checker::push` and
/// `Checker::pop` check. The prelude's `extend` blocks give an array its other methods.
pub(super) const METHODS: &[(&str, usize)] =
    &[("len", 0), ("is_empty", 0), ("push", 1), ("pop", 0)];

impl Checker<'_> {
    /// `[a, b, ...]`: the elements are the members of one join (`JoinForm::Array`), under the
    /// element of the expected array type (see `element_expectation`). A `[]` takes its type
    /// from `expected` (see `empty_array`).
    pub(super) fn array_lit(
        &mut self,
        span: Span,
        elements: &[ast::Expr],
        expected: Expectation,
    ) -> Checked {
        if elements.is_empty() {
            return self.empty_array(span, expected);
        }
        let inner = self.element_expectation(expected);
        let member = branch_expectation(self.branches_expect(inner));
        let outer_target = self.active_write_target(span).and_then(|target| {
            (target.wrap_depth == 0)
                .then(|| self.table.peel_array_raw(target.raw_ty))
                .flatten()
                .filter(|ty| ty.holds_infer())
                .map(|raw_ty| (raw_ty, target.value_span))
        });
        let values = self.check_array_elements(span, elements, member, expected, outer_target);
        // The join takes blocks: each element is the value of a block of its own, which the join
        // settles inside, as it settles the value of a branch.
        let blocks = (values.into_iter())
            .map(|value| {
                value.map(|e| tir::Block {
                    stmts: Vec::new(),
                    ty: e.ty,
                    value: Some(Box::new(e)),
                })
            })
            .collect();
        let spans: Vec<Span> = elements.iter().map(|e| e.span).collect();
        let heading = Heading {
            head: self.source.head(span, "[".len()),
            whole: span,
            returns: None,
        };
        let binding = self.let_name(span);
        // When `expected` is a required open array or open `Any`, still join the elements with
        // `inner` (`None`). Skip `close_join` so `close` unifies `[elem]` with `want`.
        let keep_open = matches!(
            expected,
            Expectation::Required(want, _)
                if inner == Expectation::None
                    && (expected_element(Some(want), &self.table, self.result_id()).is_some()
                        || self.table.is_open_any({
                            let want = self.table.resolve(want);
                            self.one_layer(want).unwrap_or(want)
                        }))
        );
        let open_let = if keep_open {
            Some(span)
        } else {
            self.table_state.open_let_span
        };
        let (blocks, element) = self.with_open_let(open_let, |c| {
            c.join_blocks(
                (JoinForm::Array, heading, binding),
                blocks,
                (&spans, false, false),
                inner,
            )
        });
        let checked: Vec<Checked> = (blocks.into_iter())
            .map(|block| {
                block.map(|block| {
                    *block
                        .value
                        .expect("an element's block should hold its value")
                })
            })
            .collect();
        match element {
            // An element that the element type rejected makes the array `Error`, as a branch that
            // the type of an `if` rejects makes the `if` one: no report follows from its type.
            Ok(element) => {
                let rejected = checked.iter().any(mismatched);
                let array = self.array(span, element, checked, rejected);
                if let Ok(e) = &array {
                    let status = self.array_branches(e);
                    self.body.memos.array_branches.insert(span, status);
                }
                array
            }
            Err(poisoned) => Err(Poisoned {
                ty: poisoned.ty.map(Type::array),
                found: (poisoned.found).map(|found| Misfit {
                    ty: Type::array(found.ty),
                    ..found
                }),
                failed_some: false,
                ..poisoned
            }),
        }
    }

    /// Checks one element of an array literal with `outer_target` active when present.
    fn check_one_element(
        &mut self,
        e: &ast::Expr,
        member: Expectation,
        outer_target: Option<(Type, Span)>,
    ) -> Checked {
        let pushed = outer_target.is_some_and(|(raw_ty, value_span)| {
            self.push_write_target(Some(raw_ty), e.span, value_span)
        });
        let checked = self.element_value(e, member);
        self.pop_write_target(pushed);
        checked
    }

    /// Computes a pick guide from already-checked array elements at `early_indices`.
    fn array_early_pick(
        &mut self,
        elements: &[ast::Expr],
        slots: &mut [Option<Checked>],
        early_indices: &[usize],
    ) -> Option<(Type, Option<Type>)> {
        if early_indices.is_empty() {
            return None;
        }
        let mut early_vals: Vec<Checked> = early_indices
            .iter()
            .map(|&i| slots[i].take().expect("an early element should be checked"))
            .collect();
        let early_spans: Vec<Span> = early_indices.iter().map(|&i| elements[i].span).collect();
        let mut members: Vec<JoinMember<'_>> = early_vals
            .iter_mut()
            .zip(&early_spans)
            .map(|(value, &label)| JoinMember {
                value,
                at: Place::Whole,
                label,
            })
            .collect();
        let picked = self.pick_type_from_members(&mut members);
        for (&i, val) in early_indices.iter().zip(early_vals) {
            slots[i] = Some(val);
        }
        picked
    }

    /// Checks array elements with concrete elements first so each contextual element gets one
    /// sibling guide for its own `ContextualNeed` without re-checking.
    fn check_array_elements_guided(
        &mut self,
        elements: &[ast::Expr],
        member: Expectation,
        outer_target: Option<(Type, Span)>,
    ) -> Vec<Checked> {
        let mut slots: Vec<Option<Checked>> = (0..elements.len()).map(|_| None).collect();
        let mut deferred = Vec::new();
        for (i, e) in elements.iter().enumerate() {
            if let Some(need) = self
                .contextual_need(e)
                .filter(|&n| !self.has_concrete_contextual_expectation(member, n))
            {
                deferred.push((i, need));
            } else {
                slots[i] = Some(self.check_one_element(e, member, outer_target));
            }
        }
        let mut guides = super::closure::SiblingGuides::default();
        for slot in &mut slots {
            if let Some(val) = slot.as_mut() {
                guides.merge(self.peek_sibling_guides_member(val));
            }
        }
        for (i, need) in deferred {
            let ctx_exp = guides.expectation_for(need, member);
            slots[i] = Some(self.check_one_element(&elements[i], ctx_exp, outer_target));
        }
        slots
            .into_iter()
            .map(|slot| slot.expect("each array element should be checked"))
            .collect()
    }

    /// Checks the elements of `array_lit`, deferring elements that wait for a context pick and
    /// recording the pre-`default_open` array type for `Expectation::Member` joins.
    fn check_array_elements(
        &mut self,
        span: Span,
        elements: &[ast::Expr],
        member: Expectation,
        expected: Expectation,
        outer_target: Option<(Type, Span)>,
    ) -> Vec<Checked> {
        let outer_guide = self.pick_guide(span).and_then(|(ty, mode)| {
            expected_element(Some(ty), &self.table, self.result_id())
                .map(|el| (el, mode.inside_container()))
        });
        let guide_ctx = self.should_guide_contextual_members(member, elements);
        let mut values: Vec<Checked> = if self.ambiguous_methods.is_empty()
            || matches!(member, Expectation::Required(ty, _) if !ty.holds_infer())
        {
            if guide_ctx {
                self.check_array_elements_guided(elements, member, outer_target)
            } else {
                elements
                    .iter()
                    .map(|e| self.check_one_element(e, member, outer_target))
                    .collect()
            }
        } else {
            self.ranked(|c| {
                let mut slots: Vec<Option<Checked>> = (0..elements.len()).map(|_| None).collect();
                let mut early_indices: Vec<usize> = Vec::new();
                let mut self_settling: Vec<usize> = Vec::new();
                let mut pure_waiting: Vec<usize> = Vec::new();
                let mut deferred: Vec<(usize, super::closure::ContextualNeed)> = Vec::new();
                for (i, e) in elements.iter().enumerate() {
                    if guide_ctx
                        && let Some(need) = c
                            .contextual_need(e)
                            .filter(|&n| !c.has_concrete_contextual_expectation(member, n))
                    {
                        deferred.push((i, need));
                        continue;
                    }
                    match c.pick_wait(e) {
                        PickWait::Ready => {
                            slots[i] = Some(c.check_one_element(e, member, outer_target));
                            early_indices.push(i);
                        }
                        PickWait::SelfSettling => self_settling.push(i),
                        PickWait::PureWaiting => pure_waiting.push(i),
                    }
                }
                let wait_exp = if matches!(member, Expectation::Required(..)) {
                    member
                } else {
                    Expectation::Member
                };
                for group in [self_settling, pure_waiting] {
                    if group.is_empty() {
                        continue;
                    }
                    let early = c.array_early_pick(elements, &mut slots, &early_indices);
                    let effective = super::branch::effective_pick_guide(early, outer_guide);
                    for &i in &group {
                        let guide = effective.map(|(ty, allow)| (elements[i].span, ty, allow));
                        slots[i] = Some(c.with_pick_guide(guide, |c| {
                            c.check_one_element(&elements[i], wait_exp, outer_target)
                        }));
                    }
                    early_indices.extend(group);
                }
                if !deferred.is_empty() {
                    let early = c.array_early_pick(elements, &mut slots, &early_indices);
                    let effective = super::branch::effective_pick_guide(early, outer_guide);
                    let mut guides = super::closure::SiblingGuides::default();
                    for &i in &early_indices {
                        if let Some(val) = slots[i].as_mut() {
                            guides.merge(c.peek_sibling_guides_member(val));
                        }
                    }
                    guides.merge(c.collect_sibling_guides([early.map(|(raw, _)| raw)]));
                    for (i, need) in deferred {
                        let ctx_exp = guides.expectation_for(need, wait_exp);
                        let guide = effective.map(|(ty, allow)| (elements[i].span, ty, allow));
                        slots[i] = Some(c.with_pick_guide(guide, |c| {
                            c.check_one_element(&elements[i], ctx_exp, outer_target)
                        }));
                    }
                }
                slots
                    .into_iter()
                    .map(|slot| slot.expect("each array element should be checked"))
                    .collect()
            })
        };
        if expected == Expectation::Member && !self.ambiguous_methods.is_empty() {
            let spans: Vec<Span> = elements.iter().map(|e| e.span).collect();
            let mut members: Vec<JoinMember<'_>> = values
                .iter_mut()
                .zip(&spans)
                .map(|(value, &label)| JoinMember {
                    value,
                    at: Place::Whole,
                    label,
                })
                .collect();
            let raw = self.pick_type_from_members(&mut members).map(|(ty, _)| ty);
            self.record_pick_join_ty(span, raw.map(Type::array));
        }
        values
    }

    /// Checks the fill value of `[value; len]`, forwarding any outer array pick guide to `value`.
    fn element_value_at(&mut self, value: &ast::Expr, hint: Expectation, span: Span) -> Checked {
        let guide = self.pick_guide(span).and_then(|(ty, mode)| {
            expected_element(Some(ty), &self.table, self.result_id())
                .map(|el| (value.span, el, mode.inside_container()))
        });
        self.with_pick_guide(guide, |c| c.value(value, hint))
    }

    /// What each element of an array under `expected` takes: the element `E` of an expected
    /// `[E]` or `[E]?`, required, from the origin of `expected`. A type that is no array, or an
    /// open join target as from a `[]` beside the array, is no type to meet. Then the elements
    /// join, and the context meets their type.
    fn element_expectation(&self, expected: Expectation) -> Expectation {
        match expected {
            Expectation::Required(..) => {
                match expected_element(expected.ty(), &self.table, self.result_id()) {
                    Some(element)
                        if !self.bare_variable(element) || self.optional_open_number(element) =>
                    {
                        Expectation::Required(element, expected.origin())
                    }
                    _ => Expectation::None,
                }
            }
            other => other,
        }
    }

    /// The value of the element `e` under `expected`: not `never`, and no `unit` where the
    /// context takes none (see `value_of`).
    fn element_value(&mut self, e: &ast::Expr, expected: Expectation) -> Checked {
        let checked = read_jump(self.expr(e, expected));
        self.value_of(e, checked, expected, false)
    }

    /// `[]` under `expected`: an array of the expected element type. An expected optional of an
    /// open variable, and a member, give it an open element, which the join gives its type.
    fn empty_array(&mut self, span: Span, expected: Expectation) -> Checked {
        if let Some(element) = expected_element(expected.ty(), &self.table, self.result_id()) {
            return self.array(span, element, Vec::new(), false);
        }
        // An optional or result of an open variable, an open `Any` context, or an untyped `let`
        // takes `[]` with an open element variable.
        let open = (expected == Expectation::None && self.open_let_value(span))
            || expected.ty().is_some_and(|ty| {
                let mut ty = self.table.resolve(ty);
                let wrapped = self.one_layer(ty).is_some();
                while let Some(inner) = self.one_layer(ty) {
                    ty = self.table.resolve(inner);
                }
                (wrapped && matches!(ty.kind(), TypeKind::Infer(_))) || self.table.is_open_any(ty)
            });
        let d = match expected {
            // A member's `[]` is an `[Any]`: the join gives its element.
            _ if open => {
                let element = self.table.fresh_literal(Literal::EmptyArray, span);
                return self.array(span, element, Vec::new(), false);
            }
            Expectation::Member => {
                let element = self.table.fresh_literal(Literal::EmptyArray, span);
                return self.array(span, element, Vec::new(), false);
            }
            Expectation::Poisoned => {
                return Err(Poisoned::untyped(self.poisoned_context(span)));
            }
            Expectation::Required(ty, _) => DiagnosticKind::Mismatch {
                want: Expected::Types(vec![self.want_name(span, self.table.default_open(ty))]),
                got: "[]".to_string(),
                at: span,
                origin: self.origin_fact(expected.origin()),
                fix: None,
                optional_unwrap: OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            },
            Expectation::None => {
                let reported = self.report_uninferred(Literal::EmptyArray, span);
                return Err(Poisoned::untyped(reported));
            }
        };
        Err(mismatch_poison(self.error(d)))
    }

    /// The `ArrayLit` of `checked`, an `[element]`, unless an element failed. `mismatched`
    /// when the literal's rule reported an element, which makes it `Error`.
    pub(super) fn array(
        &mut self,
        span: Span,
        element: Type,
        checked: Vec<Checked>,
        mismatched: bool,
    ) -> Checked {
        let ty = Type::array(element);
        match checked.into_iter().collect::<Result<Vec<_>, _>>() {
            Ok(elements) => Ok(self.spilled(span, ty, elements, tir::ExprKind::ArrayLit)),
            Err(failed) => Err(Poisoned {
                ty: (!mismatched).then_some(ty),
                mismatch: mismatched,
                ..Poisoned::untyped(failed.reported())
            }),
        }
    }

    /// `[value; len]`: `value` is checked with the expected element type as its expectation, then
    /// against it, and `len` against `i64`. A `value` of a class, under any layers of optional,
    /// is reported, as every slot would hold the same object; the literal `None` is not. That
    /// rule sees `value`'s own type, before a mismatch with the element type erases it.
    #[expect(
        clippy::too_many_lines,
        reason = "checks same-object, move-only, open-fill, and length constraints in one place"
    )]
    pub(super) fn array_fill(
        &mut self,
        span: Span,
        value: &ast::Expr,
        len: &ast::Expr,
        expected: Expectation,
    ) -> Checked {
        let element = expected_element(expected.ty(), &self.table, self.result_id());
        // Without an element type, an untyped `let` or an open `Any` context keeps `value` open
        // while still running whole joins on its own value.
        let open = element.is_none()
            && ((expected == Expectation::None && self.open_let_value(span))
                || expected.ty().is_some_and(|ty| {
                    let ty = self.table.resolve(ty);
                    self.table.is_open_any(self.one_layer(ty).unwrap_or(ty))
                }));
        let hint = match element {
            Some(element) => Expectation::Required(element, expected.origin()),
            None if matches!(expected, Expectation::Poisoned | Expectation::Member) => expected,
            None => Expectation::None,
        };
        let open_let = if open {
            Some(value.span)
        } else {
            self.table_state.open_let_span
        };
        // `operand`, split so the class rule runs between the check and the wrap.
        let close_mark = (hint != Expectation::Member).then(|| self.table.enter_close());
        let checked = self.with_open_let(open_let, |c| c.element_value_at(value, hint, span));
        let same = if self.none_written(value) {
            None
        } else {
            type_of(&checked).and_then(|ty| {
                let resolved = self.table.resolve(ty);
                if resolved.holds_infer() {
                    if self.may_have_move_only() {
                        self.record_copy_obligation(
                            super::generic::CopyObligation {
                                at: value.span,
                                on: resolved,
                                kind: super::generic::CopyObligationKind::ArrayFill {
                                    written: self.source.text(value.span).to_string(),
                                },
                                call: None,
                            },
                            resolved,
                        );
                    }
                    None
                } else if self.is_move_only(resolved) {
                    Some(self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                        ty: self.type_name(resolved),
                        at: value.span,
                        reason: crate::diagnostic::MoveOnlyReason::ArrayFill {
                            written: self.source.text(value.span).to_string(),
                        },
                    }))
                } else {
                    None
                }
            })
        };
        let (checked, mismatched) = match element {
            Some(_) => self.close(value, checked, hint),
            None => (checked, false),
        };
        if let Some(mark) = close_mark {
            self.table.close_held(mark);
        }
        let (len, len_mismatched) =
            self.operand(len, Expectation::Required(Type::I64, Origin::None));
        let failed = mismatched || same.is_some() || len_mismatched;
        let checked_ty = type_of(&checked);
        let ty = checked_ty.map(Type::array);
        match (checked, len, ty) {
            (Ok(value), Ok(len), Some(ty)) if !failed => {
                let fill = self.spilled(span, ty, vec![value, len], |operands| {
                    let (value, len) = pair(operands);
                    tir::ExprKind::ArrayFill { value, len }
                });
                // As for an array literal: `without_value` skips `Clean` and `Open` arrays.
                let status = self.array_branches(&fill);
                self.body.memos.array_branches.insert(span, status);
                Ok(fill)
            }
            (checked, len, ty) => {
                // Close non-local open roots when a failed fill will not bind its element type.
                if open && failed {
                    drop(self.close_open(checked, Expectation::None));
                    if let Some(ty) = checked_ty {
                        self.table.poison_any(ty);
                    }
                    let reported = len
                        .err()
                        .map(|part| part.reported())
                        .or(same)
                        .expect("a failed array fill should have a failed part");
                    return Err(Poisoned::untyped(reported));
                }
                if expected == Expectation::Member
                    && failed
                    && let Some(ty) = checked_ty
                {
                    self.table.poison_any(ty);
                }
                match (checked, len) {
                    (Err(part), _) | (_, Err(part)) => Err(Poisoned::new(
                        ty.filter(|_| !failed)
                            .map(|ty| self.table.default_non_local(ty)),
                        part.reported(),
                    )),
                    // Both parts check, so the class rule failed, and reported.
                    _ => Err(Poisoned::untyped(same.expect(
                        "an array fill whose parts check should fail by its class rule",
                    ))),
                }
            }
        }
    }

    /// `base[index]`: `base` is an array (taking `i64` or `Range<i64>`) or a string (taking
    /// `Range<i64>`).
    pub(super) fn index(&mut self, span: Span, base: &ast::Expr, index: &ast::Expr) -> Checked {
        if let ast::ExprKind::Range(range) = &index.kind {
            return self.range_index(span, base, range);
        }
        let (checked, optional) = self.with_expr_flags(
            |f| f.indexed = true,
            |c| {
                let checked = c.value_as(base, c.chain_use());
                // An optional array is reported, and its element goes on typed, but no code reads
                // it.
                let optional = type_of(&checked).is_some_and(is_optional_array);
                (checked, optional)
            },
        );
        let base_ty = type_of(&checked);
        let is_indexable_for_range =
            base_ty.is_some_and(|ty| ty == Type::STRING || matches!(ty.kind(), TypeKind::Array(_)));
        if is_indexable_for_range {
            let close_mark = self.table.enter_close();
            let (raw_index, raw_failed) = self.with_expr_flags(
                |f| {
                    f.indexed = false;
                    f.write_chain = None;
                },
                |c| {
                    let guide = (!matches!(index.kind, ast::ExprKind::Range(_))).then_some((
                        index.span,
                        Type::I64,
                        super::PickMode::Exact,
                    ));
                    let c_idx = c.with_pick_guide(guide, |c| c.value(index, Expectation::Member));
                    let mismatched = matches!(c_idx, Err(Poisoned { mismatch: true, .. }));
                    (c_idx, mismatched)
                },
            );
            if let Ok(idx_expr) = &raw_index
                && self.match_range_i64(idx_expr.ty)
                && let Some(ty) = base_ty
            {
                self.table.close_held(close_mark);
                return self.slice_by_range_value(span, (checked, ty), raw_index, false);
            }
            let (element, report) =
                self.element(base, (base_ty, checked.is_err()), IndexUsage::Read);
            let origin = if element.is_some() {
                Origin::Index
            } else {
                Origin::None
            };
            let (settled_index, mismatched) = if raw_failed {
                self.table.close_held(close_mark);
                (raw_index, true)
            } else {
                let settled = self.with_expr_flags(
                    |f| {
                        f.indexed = false;
                        f.write_chain = None;
                    },
                    |c| {
                        let want = Expectation::Required(Type::I64, origin);
                        c.settled(index, raw_index, want)
                    },
                );
                self.table.close_held(close_mark);
                settled
            };
            return self.finish_index(
                span,
                base,
                index,
                checked,
                settled_index,
                element,
                optional,
                mismatched,
                report,
            );
        }
        let (element, report) = self.element(base, (base_ty, checked.is_err()), IndexUsage::Read);
        // A base with no element, such as a string, takes no `i64` index either.
        let origin = if element.is_some() {
            Origin::Index
        } else {
            Origin::None
        };
        let (checked_index, mismatched) = self.with_expr_flags(
            |f| {
                // The index is not part of the chain that it ends.
                f.indexed = false;
                f.write_chain = None;
            },
            |c| c.operand(index, Expectation::Required(Type::I64, origin)),
        );
        self.finish_index(
            span,
            base,
            index,
            checked,
            checked_index,
            element,
            optional,
            mismatched,
            report,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "combines the resolved base, index, element, and error state of one indexing site"
    )]
    fn finish_index(
        &mut self,
        span: Span,
        base_ast: &ast::Expr,
        index_ast: &ast::Expr,
        checked: Checked,
        index: Checked,
        element: Option<Type>,
        optional: bool,
        mismatched: bool,
        report: Option<Reported>,
    ) -> Checked {
        match (checked, index, element) {
            (Ok(base), Ok(index), Some(element)) if !optional => {
                if let Some(reported) = self.check_negative_array_index(base_ast, index_ast) {
                    return Err(Poisoned::new(Some(element), reported));
                }
                Ok(self.index_expr(span, element, base, index))
            }
            // A failed index is untyped: a repair to an index differs from one to a range.
            (base, index, element) => {
                let ty = element.filter(|_| !mismatched && type_of(&index).is_some());
                let reported = match (base, index) {
                    (Err(part), _) | (_, Err(part)) => part.reported(),
                    // A base that checks and gives no element, or an optional one, is reported.
                    (Ok(_), Ok(_)) => {
                        report.expect("an index whose parts check should fail by its base's report")
                    }
                };
                Err(Poisoned::new(ty, reported))
            }
        }
    }

    /// Reports `E0132` when `index_ast` is a literal negative integer indexing an array.
    pub(super) fn check_negative_array_index(
        &mut self,
        base_ast: &ast::Expr,
        index_ast: &ast::Expr,
    ) -> Option<Reported> {
        let magnitude = match &index_ast.kind {
            ast::ExprKind::Int {
                magnitude: Some(m),
                negative: Some(_),
                ..
            } => *m,
            ast::ExprKind::Unary {
                op: ast::UnaryOp::Neg,
                operand,
            } => match operand.kind {
                ast::ExprKind::Int {
                    magnitude: Some(m),
                    negative: None,
                    ..
                } => m,
                _ => return None,
            },
            _ => return None,
        };
        if magnitude == 0 {
            return None;
        }
        let offset = i64::try_from(magnitude).is_ok().then_some(magnitude);
        let base = is_simple_place(base_ast)
            .then(|| self.source.quote(base_ast.span))
            .flatten();
        Some(self.error(DiagnosticKind::NegativeIndex {
            at: index_ast.span,
            base,
            offset,
        }))
    }

    /// `base[index]` of type `element`, spilled when `index` can exit so `base` stays in scope.
    pub(super) fn index_expr(
        &mut self,
        span: Span,
        element: Type,
        base: tir::Expr,
        index: tir::Expr,
    ) -> tir::Expr {
        self.spilled(span, element, vec![base, index], |operands| {
            let (base, index) = pair(operands);
            tir::ExprKind::Index { base, index }
        })
    }

    /// The element type of `base`, which is indexed and has type `ty` (`None` is `Error`). An
    /// optional array is reported and gives the element of its payload. A string, or a value that
    /// is no array, is reported and gives `Error`. With the proof of the report, when there is one.
    /// A base that `failed` under the chain of a write to a struct has reported that write.
    pub(super) fn element(
        &mut self,
        base: &ast::Expr,
        (ty, failed): (Option<Type>, bool),
        usage: IndexUsage,
    ) -> (Option<Type>, Option<Reported>) {
        let Some(ty) = ty else {
            return (None, None);
        };
        let d: Diagnostic = match ty.kind() {
            TypeKind::Array(element) => return (Some(element), None),
            TypeKind::Optional(payload) if matches!(payload.kind(), TypeKind::Array(_)) => {
                let element = optional_element(ty);
                let target_elem = element.map(|e| {
                    if self.body.hints.flags.indexed {
                        indexed_leaf(e)
                    } else {
                        innermost(e)
                    }
                });
                // A struct, enum, or generic element under a write chain after `?.`: part 1 cannot
                // write through `?.`, and an unwrap gives a copy.
                let on_struct = self
                    .body
                    .hints
                    .flags
                    .write_chain
                    .is_some_and(|(_, change)| match change {
                        Change::Receiver(_, true) => target_elem.is_some_and(|e| {
                            matches!(
                                e.kind(),
                                TypeKind::Struct(..)
                                    | TypeKind::Enum(..)
                                    | TypeKind::Param(..)
                                    | TypeKind::Assoc(..)
                            )
                        }),
                        _ => target_elem.is_some_and(is_struct),
                    });
                if on_struct && failed {
                    return (element, None);
                }
                let unwrap = if on_struct {
                    UnwrapHelp::Nothing
                } else {
                    UnwrapHelp::It
                };
                let reported = self.diagnostics.error(must_unwrap(base, unwrap));
                return (element, Some(reported));
            }
            TypeKind::Optional(payload) if self.table.is_open_any(payload) => {
                self.table.poison(ty);
                let reported = self.diagnostics.error(must_unwrap(base, UnwrapHelp::It));
                return (None, Some(reported));
            }
            _ if self.table.is_open_any(ty) => {
                let reported = self.report_open_use(base.span, ty);
                return (None, Some(reported));
            }
            _ if ty == Type::STRING => DiagnosticKind::StringIndex {
                at: base.span,
                base: self.source.quote(base.span),
                usage,
            }
            .into(),
            _ => {
                let shown = self.table.default_open(ty);
                if ty.holds_infer() {
                    self.table.poison(ty);
                }
                DiagnosticKind::CannotIndex {
                    ty: self.type_name(shown),
                    at: base.span,
                    range: false,
                }
                .into()
            }
        };
        (None, Some(self.diagnostics.error(d)))
    }

    /// `receiver.method(args)` on `receiver`, an array of type `ty`, when no block of the prelude
    /// gives `ty` the method: `len()`, which the compiler writes; a method of a block of the
    /// prelude whose bounds fail for `ty` (`unmet_block_bound`); or no method, which is E0069 when
    /// a block gives the method to another array type.
    pub(super) fn array_method(
        &mut self,
        span: Span,
        dot: super::call::Dot,
        (receiver, receiver_expr): (Checked, &ast::Expr),
        ty: Type,
        method: &ast::Ident,
        args: &[ast::Arg],
    ) -> Checked {
        let name = method.name.as_str();
        let built_in = METHODS
            .iter()
            .find(|(m, _)| *m == name && *m != "push" && *m != "pop");
        if built_in.is_none()
            && let Some(Declared::Known(func)) = self.own_method(ty, method.name)
        {
            return self.unmet_block_bound(span, func, ty, method, args);
        }
        let Some(&(_, arity)) = built_in else {
            if let Some(&reported) = self.rejected_methods.get(&method.name) {
                return self.call_of_rejected_method(method, args, reported);
            }
            let prelude = self.prelude_method_names(ty);
            debug_assert!(
                !prelude.contains(&name),
                "prelude methods on `ty` should be handled before `array_method` rejects a missing name"
            );
            let d = if self.is_numeric_iterable_method(method.name)
                && let TypeKind::Array(elem) = ty.kind()
            {
                DiagnosticKind::SumNeedsNumbers {
                    method: name.to_string(),
                    ty: self.type_name(elem),
                    at: method.span,
                    function: false,
                }
                .into()
            } else {
                let names = METHODS.iter().map(|&(m, _)| m).chain(prelude);
                let owner = self.type_name(dot.owner(ty));
                let (d, suggested) = no_member_suggested(Definition::Method, owner, method, names);
                // Known read-only suggestions (`len`) keep W0002; unknown methods (`append`)
                // treat the call as an attempted mutation on a place array to suppress false W0002.
                let target = suggested.unwrap_or_else(|| crate::symbol::Symbol::intern("push"));
                self.stamp_mutating_method(ty, receiver_expr, target);
                d
            };
            return self.rejected_lookup(d, method, args);
        };
        let ret = if name == "is_empty" {
            Type::BOOL
        } else {
            Type::I64
        };
        if args.len() != arity {
            let d = DiagnosticKind::ArgumentCount {
                name: self.method_name(ty, name),
                want: arity,
                want_max: None,
                found: args.len(),
                at: span,
                callee: None,
            };
            return self.rejected(d.into(), args, Some(ret));
        }
        let kind = receiver
            .map(|r| {
                let len = tir::ExprKind::Len(Box::new(r));
                if name == "is_empty" {
                    tir::ExprKind::Equal {
                        negated: false,
                        lhs: Box::new(tir::Expr::new(len, Type::I64, span)),
                        rhs: Box::new(tir::Expr::new(tir::ExprKind::Int(0), Type::I64, span)),
                    }
                } else {
                    len
                }
            })
            .map_err(|failed| failed.reported());
        typed(span, ret, false, kind)
    }

    /// A call at `span` of the method `func` of a block of the prelude that covers the array type
    /// `ty` and whose bounds fail for it: E0154 at the call, with no label in the prelude. A call
    /// with the wrong number of arguments is the call-count error. An argument that is not of the
    /// type the method wants is the mistake before the bound, as it is for `==`: a conformance
    /// would not make the program right. So is an argument that failed on its own, unless a type
    /// parameter is in what the method wants. The bound is reported after the arguments.
    fn unmet_block_bound(
        &mut self,
        span: Span,
        func: tir::FuncId,
        ty: Type,
        method: &ast::Ident,
        args: &[ast::Arg],
    ) -> Checked {
        let sig = &self.signatures[func.0];
        let params = sig.params.clone();
        let extension = sig
            .extension
            .expect("a method whose block bounds fail should have a block");
        self.labels(args);
        if params.len() != args.len() {
            let name = self.method_name(ty, method.name.as_str());
            let callee = Some(self.callee_signature(func, args.len()));
            return Err(Poisoned::untyped(self.wrong_count(
                span,
                name,
                params.len(),
                args,
                callee,
            )));
        }
        let stands = self.owner_args(func, ty).get().to_vec();
        let mut own_mistake = None;
        for (arg, param) in args.iter().zip(params) {
            let want = param.and_then(|param| self.subst(param, &stands));
            let (argument, mismatched) =
                self.operand(&arg.value, Expectation::or_poisoned(want, Origin::None));
            // An argument with no type has failed, but a type parameter keeps its report beside
            // the error of such an argument.
            let failed = type_of(&argument).is_none() && !want.is_some_and(Type::has_param);
            if mismatched || failed {
                own_mistake = own_mistake.or_else(|| argument.err().map(|part| part.reported()));
            }
        }
        let reported = match own_mistake {
            Some(reported) => reported,
            None => self.report_block_bound(extension, ty, span, method.name.as_str()),
        };
        Err(Poisoned::untyped(reported))
    }

    /// A call of the method `method` that a rejected `extend` block may have given (see
    /// `Checker.rejected_methods`): poisoned, with no report of its own. `reported` is the proof
    /// of the block's report.
    pub(super) fn call_of_rejected_method(
        &mut self,
        method: &ast::Ident,
        args: &[ast::Arg],
        reported: Reported,
    ) -> Checked {
        self.body.memos.rejected_calls.insert(method.span);
        self.labels(args);
        self.stray(args);
        Err(Poisoned::untyped(reported))
    }

    /// Reports `d` for a method call that cannot be checked, and its arguments' own errors. `ret`
    /// is the type of the call when its method fixes it.
    pub(super) fn rejected(
        &mut self,
        d: Diagnostic,
        args: &[ast::Arg],
        ret: Option<Type>,
    ) -> Checked {
        let reported = self.diagnostics.error(d);
        self.labels(args);
        self.stray(args);
        Err(Poisoned::new(ret, reported))
    }
}

/// "`m` may be `None`", at the optional `base` that an index, a `for` or a write through a class
/// `?.` needs unwrapped. `unwrap` says what the help unwraps.
pub(super) fn must_unwrap(base: &ast::Expr, unwrap: UnwrapHelp) -> Diagnostic {
    DiagnosticKind::MayBeNone {
        value: path(base),
        at: base.span,
        access: None,
        write: false,
        peel: None,
        result_q: None,
        unwrap,
    }
    .into()
}

/// Whether `ty` is `[T]?`.
pub(super) fn is_optional_array(ty: Type) -> bool {
    optional_element(ty).is_some()
}

/// `T`, when `ty` is `[T]?`.
pub(super) fn optional_element(ty: Type) -> Option<Type> {
    let TypeKind::Optional(payload) = ty.kind() else {
        return None;
    };
    match payload.kind() {
        TypeKind::Array(element) => Some(element),
        _ => None,
    }
}

/// `E`, when `expected` is `[E]`, `[E]?`, or `[E] | Err`.
fn expected_element(
    expected: Option<Type>,
    table: &super::infer::Table,
    result: Option<tir::EnumId>,
) -> Option<Type> {
    let ty = table.resolve(expected?);
    let inner = super::one_layer_with(ty, result).map_or(ty, |inner| table.resolve(inner));
    match inner.kind() {
        TypeKind::Array(element) => Some(element),
        _ => None,
    }
}

/// The two operands `spilled` hands back for a node of two.
pub(super) fn pair(operands: Vec<tir::Expr>) -> (Box<tir::Expr>, Box<tir::Expr>) {
    let [a, b]: [tir::Expr; 2] = operands
        .try_into()
        .expect("`spilled` should hand its closure one operand per input, and there are two");
    (Box::new(a), Box::new(b))
}

/// `ty` with every leading optional layer taken off.
pub(super) fn innermost(ty: Type) -> Type {
    ty.without_optionals()
}

/// The leaf type inside nested array and optional layers of `ty`.
fn indexed_leaf(mut ty: Type) -> Type {
    while let TypeKind::Array(inner) | TypeKind::Optional(inner) = ty.kind() {
        ty = inner;
    }
    ty
}

/// Whether `expr` is a side-effect-free local or field chain suitable to repeat in help prose.
fn is_simple_place(mut expr: &ast::Expr) -> bool {
    loop {
        match &expr.kind {
            ast::ExprKind::Name(_) | ast::ExprKind::SelfValue => return true,
            ast::ExprKind::Field { base, .. } => expr = base,
            _ => return false,
        }
    }
}
