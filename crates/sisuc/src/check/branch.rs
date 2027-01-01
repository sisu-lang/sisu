//! Branches: `if`, `if let` and the join of branch types.

use super::expr::{fits, takes_unit};
use super::generic::{Ahead, PickWait, cond_clauses_span};
use super::infer::Kind;
use super::join::{Heading, JoinForm, JoinMember, Place};
use super::pattern::LetPattern;
use super::reports::Reported;
use super::{
    Checked, CheckedBlock, Checker, Expectation, Misfit, Origin, Poisoned, as_optional, block_type,
    is_failed_some, is_jumped, value_span,
};
use crate::ast;
use crate::diagnostic::{DiagnosticKind, Plain, Unwrap};
use crate::source::Span;
use crate::tir::{self, Type, TypeKind};
use rustc_hash::FxHashMap;

/// `span`, the span of an `if` with no `else`, when its `then` block has a value: such an `if` has
/// none (see `Poisoned::valueless`). `if_let` says that it is an `if let`, and goes with it.
fn valueless_join(
    (span, if_let): (Span, bool),
    else_block: Option<&ast::Block>,
    then: &CheckedBlock,
) -> Option<(Span, bool)> {
    let value = block_type(then).is_some_and(|ty| !matches!(ty, Type::UNIT | Type::NEVER));
    (else_block.is_none() && value).then_some((span, if_let))
}

/// The proof of the first failed branch among `blocks`, of a join that failed by a branch.
fn failed_branch<T>(blocks: &[Result<T, Poisoned>]) -> Reported {
    (blocks.iter().find_map(|block| block.as_ref().err()))
        .expect("a join that fails by a branch should have a failed branch")
        .reported()
}

/// Wraps a checked block in a `tir::ExprKind::Block` so `pick_type_from_members` can inspect it.
pub(super) fn block_to_expr(block: CheckedBlock, label: Span) -> Checked {
    block.map(|b| {
        let ty = b.ty;
        tir::Expr::new(tir::ExprKind::Block(b), ty, label)
    })
}

/// Unwraps a `tir::ExprKind::Block` created by `block_to_expr` back into a `CheckedBlock`.
pub(super) fn expr_to_block(expr: Checked) -> CheckedBlock {
    expr.map(|e| {
        let tir::ExprKind::Block(block) = e.kind else {
            panic!("`pick_type_from_members` should leave a block expression as a block");
        };
        block
    })
}

/// Counts leading `Optional` layers on `ty`.
fn optional_depth(mut ty: Type) -> usize {
    let mut depth = 0;
    while let TypeKind::Optional(inner) = ty.kind() {
        depth += 1;
        ty = inner;
    }
    depth
}

/// Wraps `ty` in `Optional` layers until its depth matches `raw`.
fn match_optional_depth(mut ty: Type, raw: Type) -> Type {
    for _ in 0..optional_depth(raw).saturating_sub(optional_depth(ty)) {
        ty = Type::optional(ty);
    }
    ty
}

/// Chooses the effective `(guide_type, mode)` from an early member pick and an outer guide.
/// When `early` is open with a closed fallback, matches its optional depth and downgrades
/// `PreferOptional`.
pub(super) fn effective_pick_guide(
    early: Option<(Type, Option<Type>)>,
    outer_guide: Option<(Type, super::PickMode)>,
) -> Option<(Type, super::PickMode)> {
    match early {
        Some((raw, closed)) if !raw.holds_infer() => closed
            .map(|ty| (ty, super::PickMode::AllowOptional))
            .or(outer_guide),
        Some((raw, Some(closed))) => outer_guide
            .map(|(ty, mode)| (match_optional_depth(ty, raw), mode.inside_container()))
            .or(Some((closed, super::PickMode::AllowOptional))),
        Some((_, None)) | None => outer_guide,
    }
}

impl Checker<'_> {
    /// The failed `if` or `match` whose join is `ty`: as typed as the join is. A join with a type
    /// fails by a failed part, whose proof is `part`. The open variables of that type report
    /// nothing more, as a nested join leaves its type open.
    pub(super) fn failed_join(
        &mut self,
        ty: Result<Type, Poisoned>,
        part: Option<Reported>,
    ) -> Checked {
        Err(match ty {
            Err(poisoned) => poisoned,
            Ok(ty) => {
                self.table.poison(ty);
                Poisoned::typed(
                    ty,
                    part.expect("a join with a type should fail by a failed part"),
                )
            }
        })
    }

    /// Checks an `if` or `if let` chain expression over `clauses`. Without an `else`, its type is
    /// `unit`. With one, the branches join (see `branches`), also when a header clause failed.
    pub(super) fn if_expr(
        &mut self,
        span: Span,
        clauses: &[ast::CondClause],
        then_block: &ast::Block,
        else_block: Option<&ast::Block>,
        expected: Expectation,
    ) -> Checked {
        if let [ast::CondClause::Cond(cond)] = clauses {
            return self.if_cond_single(span, cond, then_block, else_block, expected);
        }
        if let [ast::CondClause::Let { pattern, value, .. }] = clauses {
            return self.if_let_single(span, pattern, value, then_block, else_block, expected);
        }
        let dropped = self.body.hints.flags.dropped == Some(span);
        let has_let = clauses
            .iter()
            .any(|c| matches!(c, ast::CondClause::Let { .. }));
        let (checked_clauses, mut header_scopes, head_part) =
            if let Some((_, Ahead::Clauses(checked, scopes, err))) =
                self.kept(cond_clauses_span(clauses), true)
            {
                (checked, scopes, err)
            } else {
                self.check_cond_clauses(clauses, false)
            };
        let (then, other, ty) = self.branches(
            span,
            (then_block, else_block),
            (expected, dropped, head_part.is_some()),
            &mut header_scopes,
            |_| None,
            |c, expected| c.block(then_block, expected),
        );
        for scope in header_scopes {
            self.body.state.scopes.push(scope);
            self.pop_scope();
        }
        let valueless = valueless_join((span, has_let), else_block, &then);
        let part = head_part
            .or_else(|| then.as_ref().err().map(Poisoned::reported))
            .or_else(|| {
                other
                    .as_ref()
                    .and_then(|o| o.as_ref().err().map(Poisoned::reported))
            });
        match (checked_clauses, then, other.transpose(), ty) {
            (Some(clauses), Ok(then_block), Ok(else_block), Ok(ty)) => Ok(tir::Expr::new(
                tir::ExprKind::If {
                    clauses,
                    then_block,
                    else_block: else_block.map(Box::new),
                    cover: None,
                },
                ty,
                span,
            )),
            (.., ty) => self.failed_join(ty, part).map_err(|failed| Poisoned {
                valueless,
                ..failed
            }),
        }
    }

    /// Checks a single-clause boolean `if cond { ... }`.
    fn if_cond_single(
        &mut self,
        span: Span,
        cond: &ast::Expr,
        then_block: &ast::Block,
        else_block: Option<&ast::Block>,
        expected: Expectation,
    ) -> Checked {
        let dropped = self.body.hints.flags.dropped == Some(span);
        let cond_span = cond.span;
        let then_ast_span = then_block.span;
        let else_ast_span = else_block.map(|eb| eb.span);
        let cond = if let Some((_, Ahead::Cond(checked))) = self.kept(cond.span, false) {
            checked
        } else {
            self.operand(cond, Expectation::Required(Type::BOOL, Origin::Condition))
                .0
        };
        let (then, other, ty) = self.branches(
            span,
            (then_block, else_block),
            (expected, dropped, cond.is_err()),
            &mut Vec::new(),
            |_| None,
            |c, expected| c.block(then_block, expected),
        );
        let valueless = valueless_join((span, false), else_block, &then);
        let part = (cond.as_ref().err())
            .or_else(|| then.as_ref().err())
            .or_else(|| other.as_ref().and_then(|other| other.as_ref().err()))
            .map(Poisoned::reported);
        match (cond, then, other.transpose(), ty) {
            (Ok(cond), Ok(then_block), Ok(else_block), Ok(ty)) => {
                let if_kw = self.source.head(span, "if".len());
                let else_span = else_ast_span.map_or(if_kw, |eb| {
                    self.source
                        .token_in_gap(Span::new(then_ast_span.end(), eb.start()), "else")
                });
                let cover = Some(Box::new(tir::BranchCover {
                    origin: tir::CoverOrigin::If,
                    then_span: if_kw,
                    then_body: Some(then_ast_span),
                    else_span,
                    else_body: else_ast_span,
                    header_span: Some(if_kw.to(cond_span)),
                    then_id: None,
                    else_id: None,
                }));
                Ok(tir::Expr::new(
                    tir::ExprKind::If {
                        clauses: vec![tir::CondClause::Cond {
                            expr: cond,
                            cover: None,
                        }],
                        then_block,
                        else_block: else_block.map(Box::new),
                        cover,
                    },
                    ty,
                    span,
                ))
            }
            (.., ty) => self.failed_join(ty, part).map_err(|failed| Poisoned {
                valueless,
                ..failed
            }),
        }
    }

    /// Checks a single-clause `if let pattern = value { ... }`, producing a unified
    /// `tir::ExprKind::If` with one `LetSome` or `LetPattern` clause.
    fn if_let_single(
        &mut self,
        span: Span,
        pattern: &ast::Pattern,
        value: &ast::Expr,
        then_block: &ast::Block,
        else_block: Option<&ast::Block>,
        expected: Expectation,
    ) -> Checked {
        let dropped = self.body.hints.flags.dropped == Some(span);
        // Ranking the `if let` for context may have checked its value (see `rank_value`).
        let (scrutinee, form) =
            if let Some((_, Ahead::Let(checked, form))) = self.kept(value.span, false) {
                (checked, form)
            } else {
                let (checked, form, _) = self.let_value(Unwrap::IfLet, pattern, value);
                (checked, form)
            };
        let value_expr_span = value.span;
        let then_ast_span = then_block.span;
        let else_ast_span = else_block.map(|eb| eb.span);
        let mut checked = None;
        let (then, other, ty) = self.branches(
            span,
            (then_block, else_block),
            (expected, dropped, scrutinee.is_err()),
            &mut Vec::new(),
            |c| Some(c.bind_pattern(Some(Unwrap::IfLet), &form, pattern, None)),
            |c, expected| {
                let (bound, block) =
                    c.let_block(Unwrap::IfLet, &form, pattern, then_block, expected);
                checked = Some(bound);
                block
            },
        );
        let bound = checked.expect("`branches` should check the first block, which sets it");
        let ty = ty?;
        let valueless = valueless_join((span, true), else_block, &then);
        let if_kw = self.source.head(span, "if".len());
        let else_span = else_ast_span.map_or(if_kw, |eb| {
            self.source
                .token_in_gap(Span::new(then_ast_span.end(), eb.start()), "else")
        });
        let cover = Some(Box::new(tir::BranchCover {
            origin: tir::CoverOrigin::If,
            then_span: if_kw,
            then_body: Some(then_ast_span),
            else_span,
            else_body: else_ast_span,
            header_span: Some(if_kw.to(value_expr_span)),
            then_id: None,
            else_id: None,
        }));
        let kind = match (scrutinee, then, other.transpose(), bound) {
            (Ok(scrutinee), Ok(then_block), Ok(else_block), LetPattern::Some { bind }) => {
                tir::ExprKind::If {
                    clauses: vec![tir::CondClause::LetSome {
                        bind,
                        scrutinee,
                        cover: None,
                    }],
                    then_block,
                    else_block: else_block.map(Box::new),
                    cover,
                }
            }
            (
                Ok(scrutinee),
                Ok(then_block),
                Ok(else_block),
                LetPattern::Match {
                    pattern: Ok((pattern, bindings)),
                },
            ) => tir::ExprKind::If {
                clauses: vec![tir::CondClause::LetPattern {
                    pattern,
                    bindings,
                    scrutinee,
                    irrefutable: false,
                    cover: None,
                }],
                then_block,
                else_block: else_block.map(Box::new),
                cover,
            },
            (scrutinee, then, other, bound) => {
                // A pattern at an `Error` position fails with the scrutinee, which comes first.
                let pattern = match bound {
                    LetPattern::Match { pattern: Err(own) } => own,
                    LetPattern::Match { pattern: Ok(_) } | LetPattern::Some { .. } => None,
                };
                let part = (scrutinee.err().map(|p| p.reported()))
                    .or_else(|| then.err().map(|p| p.reported()))
                    .or_else(|| other.err().map(|p| p.reported()))
                    .or(pattern)
                    .expect("a failed `if let` should have a failed part");
                self.table.poison(ty);
                return Err(Poisoned {
                    valueless,
                    ..Poisoned::typed(ty, part)
                });
            }
        };
        Ok(tir::Expr::new(kind, ty, span))
    }

    /// Checks multi-clause `clauses` left to right. Returns the checked clauses when none failed,
    /// the scopes pushed for `let` clauses, and the first failure proof.
    #[expect(
        clippy::type_complexity,
        reason = "returns checked clauses, header scopes, and optional first error for if/while callers"
    )]
    pub(super) fn check_cond_clauses(
        &mut self,
        clauses: &[ast::CondClause],
        is_while: bool,
    ) -> (
        Option<Vec<tir::CondClause>>,
        Vec<FxHashMap<crate::symbol::Symbol, super::Binding>>,
        Option<Reported>,
    ) {
        let mut out = Vec::with_capacity(clauses.len());
        let mut scopes = 0usize;
        let mut first_err = None;
        let mut all_irrefutable = clauses.len() > 1;
        let mut pat_span: Option<Span> = None;
        let keyword = Unwrap::LetChain { is_while };
        for clause in clauses {
            match clause {
                ast::CondClause::Cond(expr) => {
                    all_irrefutable = false;
                    let checked = if clauses.len() > 1 && expr.is_jump() {
                        self.expr(expr, Expectation::Required(Type::BOOL, Origin::Condition))
                    } else {
                        self.operand(expr, Expectation::Required(Type::BOOL, Origin::Condition))
                            .0
                    };
                    match checked {
                        Ok(expr) => out.push(tir::CondClause::Cond { expr, cover: None }),
                        Err(failed) => {
                            first_err.get_or_insert_with(|| failed.reported());
                        }
                    }
                }
                ast::CondClause::Let { pattern, value, .. } => {
                    pat_span = Some(match pat_span {
                        None => pattern.span,
                        Some(prev) => prev.to(pattern.span),
                    });
                    let (scrutinee, form) = if let Some((_, Ahead::Let(checked, form))) =
                        self.kept(value.span, false)
                    {
                        (checked, form)
                    } else {
                        let (checked, form, _) = self.let_value(keyword, pattern, value);
                        (checked, form)
                    };
                    self.body.state.scopes.push(FxHashMap::default());
                    let (bound, _) = self.bind_pattern(Some(keyword), &form, pattern, None);
                    // Keep the scope active for subsequent clauses; count how many were pushed.
                    scopes += 1;
                    let irrefutable = self.pattern_always_matches(&form, &bound);
                    if !irrefutable {
                        all_irrefutable = false;
                    }
                    match (scrutinee, bound) {
                        (Ok(scrutinee), LetPattern::Some { bind }) => {
                            out.push(tir::CondClause::LetSome {
                                bind,
                                scrutinee,
                                cover: None,
                            });
                        }
                        (
                            Ok(scrutinee),
                            LetPattern::Match {
                                pattern: Ok((pattern, bindings)),
                            },
                        ) => {
                            out.push(tir::CondClause::LetPattern {
                                pattern,
                                bindings,
                                scrutinee,
                                irrefutable,
                                cover: None,
                            });
                        }
                        (scrutinee, bound) => {
                            let pat_err = match bound {
                                LetPattern::Match { pattern: Err(own) } => own,
                                LetPattern::Match { pattern: Ok(_) } | LetPattern::Some { .. } => {
                                    None
                                }
                            };
                            let err = scrutinee.err().map(|p| p.reported()).or(pat_err);
                            if let Some(err) = err {
                                first_err.get_or_insert(err);
                            }
                        }
                    }
                }
            }
        }
        let header_scopes = self
            .body
            .state
            .scopes
            .drain(self.body.state.scopes.len() - scopes..)
            .collect();
        if first_err.is_none()
            && all_irrefutable
            && let Some(at) = pat_span
        {
            let reported = self.error(DiagnosticKind::AlwaysMatches {
                keyword,
                at,
                plain: Plain::No,
            });
            first_err = Some(reported);
        }
        let checked = if first_err.is_none() { Some(out) } else { None };
        (checked, header_scopes, first_err)
    }

    /// Pushes `header_scopes` while running `f`, then restores them into `header_scopes`.
    fn with_header_scopes<R>(
        &mut self,
        header_scopes: &mut Vec<FxHashMap<crate::symbol::Symbol, super::Binding>>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let count = header_scopes.len();
        if count == 0 {
            return f(self);
        }
        self.body.state.scopes.append(header_scopes);
        let result = f(self);
        header_scopes.extend(
            self.body
                .state
                .scopes
                .drain(self.body.state.scopes.len() - count..),
        );
        result
    }

    /// The blocks of the `if` or `if let` at `span`, `then` checking the first, and their type:
    /// `unit` without an `else`; else their join (see `join_blocks`). With `dropped`, no code uses
    /// the value (see `ExprFlags::dropped`). `head_failed` says that the condition or the value of
    /// an `if let` failed (see `join_blocks`).
    fn branches(
        &mut self,
        span: Span,
        (then_block, else_block): (&ast::Block, Option<&ast::Block>),
        (expected, dropped, head_failed): (Expectation, bool, bool),
        header_scopes: &mut Vec<FxHashMap<crate::symbol::Symbol, super::Binding>>,
        bind_then: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
        then: impl FnOnce(&mut Self, Expectation) -> CheckedBlock,
    ) -> (CheckedBlock, Option<CheckedBlock>, Result<Type, Poisoned>) {
        let Some(else_block) = else_block else {
            // Without an `else`, no code uses the value of the `then` block.
            self.body.hints.flags.dropped = Some(then_block.span);
            return (
                self.with_header_scopes(header_scopes, |c| then(c, Expectation::None)),
                None,
                Ok(Type::UNIT),
            );
        };
        let inner = self.branches_expect(expected);
        let member_exp = branch_expectation(inner);
        let binding = self.let_name(span);
        let (mut first, mut other) = self.check_two_branches(
            span,
            (then_block, else_block),
            (member_exp, dropped),
            header_scopes,
            bind_then,
            then,
        );
        if expected == Expectation::Member && !self.ambiguous_methods.is_empty() {
            let mut exprs = [
                block_to_expr(first, value_span(then_block)),
                block_to_expr(other, value_span(else_block)),
            ];
            let spans = [value_span(then_block), value_span(else_block)];
            let mut members = whole_members(&mut exprs, &spans);
            let raw = self.pick_type_from_members(&mut members).map(|(ty, _)| ty);
            self.record_pick_join_ty(span, raw);
            let [a, b] = exprs;
            first = expr_to_block(a);
            other = expr_to_block(b);
        }
        let heading = Heading {
            head: self.source.head(span, "if".len()),
            whole: span,
            returns: None,
        };
        let spans = [value_span(then_block), value_span(else_block)];
        let (blocks, ty) = self.join_blocks(
            (JoinForm::If, heading, binding),
            vec![first, other],
            (&spans, dropped, head_failed),
            expected,
        );
        let [first, other] =
            <[_; 2]>::try_from(blocks).unwrap_or_else(|_| panic!("a join should give two blocks"));
        (first, Some(other), ty)
    }

    /// Checks the `then` and `else` blocks, deferring any branch that waits for a context pick
    /// or contextual-member guidance.
    #[expect(
        clippy::too_many_lines,
        reason = "fast path, contextual-guided branch order, and pick-wait branch order live together"
    )]
    fn check_two_branches(
        &mut self,
        span: Span,
        (then_block, else_block): (&ast::Block, &ast::Block),
        (member_exp, dropped): (Expectation, bool),
        header_scopes: &mut Vec<FxHashMap<crate::symbol::Symbol, super::Binding>>,
        bind_then: impl FnOnce(&mut Self) -> Option<(LetPattern, Option<Checked>)>,
        then: impl FnOnce(&mut Self, Expectation) -> CheckedBlock,
    ) -> (CheckedBlock, CheckedBlock) {
        let outer_guide = self.pick_guide(span);
        let then_need = self
            .block_contextual_need(then_block)
            .filter(|&n| !self.has_concrete_contextual_expectation(member_exp, n));
        let else_need = self
            .block_contextual_need(else_block)
            .filter(|&n| !self.has_concrete_contextual_expectation(member_exp, n));
        let guide_need = match (then_need, else_need) {
            (Some(need), None) => Some((true, need)),
            (None, Some(need)) => Some((false, need)),
            _ => None,
        };
        if self.ambiguous_methods.is_empty()
            || matches!(member_exp, Expectation::Required(ty, _) if !self.table.resolve(ty).holds_infer())
        {
            if let Some((then_waits, need)) = guide_need {
                if then_waits {
                    self.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let mut other = self.block(else_block, member_exp);
                    let guides = self.peek_sibling_guides_block(&mut other);
                    let ctx_exp = guides.expectation_for(need, member_exp);
                    self.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = self.with_header_scopes(header_scopes, |c| then(c, ctx_exp));
                    return (first, other);
                }
                self.body.hints.flags.dropped = dropped.then_some(then_block.span);
                let mut first = self.with_header_scopes(header_scopes, |c| then(c, member_exp));
                let guides = self.peek_sibling_guides_block(&mut first);
                let else_exp = guides.expectation_for(need, member_exp);
                self.body.hints.flags.dropped = dropped.then_some(else_block.span);
                let other = self.block(else_block, else_exp);
                return (first, other);
            }
            self.body.hints.flags.dropped = dropped.then_some(then_block.span);
            let first = self.with_header_scopes(header_scopes, |c| then(c, member_exp));
            self.body.hints.flags.dropped = dropped.then_some(else_block.span);
            let other = self.block(else_block, member_exp);
            return (first, other);
        }
        let wait_exp = if matches!(member_exp, Expectation::Required(..)) {
            member_exp
        } else {
            Expectation::Member
        };
        let pick_from = |c: &mut Self, block: CheckedBlock, label: Span| {
            let mut expr = block_to_expr(block, label);
            let mut member = [JoinMember {
                value: &mut expr,
                at: Place::Whole,
                label,
            }];
            let early = c.pick_type_from_members(&mut member);
            (expr_to_block(expr), early)
        };
        let then_guide = outer_guide.map(|(ty, allow)| (then_block.span, ty, allow));
        let else_guide = outer_guide.map(|(ty, allow)| (else_block.span, ty, allow));
        if let Some((then_waits, need)) = guide_need {
            return self.ranked(|c| {
                if then_waits {
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(else_guide, |c| c.block(else_block, member_exp));
                    let (mut other, early) = pick_from(c, other, value_span(else_block));
                    let guide = effective_pick_guide(early, outer_guide)
                        .map(|(ty, allow)| (then_block.span, ty, allow));
                    let mut guides = c.peek_sibling_guides_block(&mut other);
                    guides.merge(
                        c.collect_sibling_guides([block_type(&other), early.map(|(raw, _)| raw)]),
                    );
                    let ctx_exp = guides.expectation_for(need, wait_exp);
                    c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = c.with_pick_guide(guide, |c| {
                        c.with_header_scopes(header_scopes, |c| then(c, ctx_exp))
                    });
                    (first, other)
                } else {
                    c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = c.with_pick_guide(then_guide, |c| {
                        c.with_header_scopes(header_scopes, |c| then(c, member_exp))
                    });
                    let (mut first, early) = pick_from(c, first, value_span(then_block));
                    let guide = effective_pick_guide(early, outer_guide)
                        .map(|(ty, allow)| (else_block.span, ty, allow));
                    let mut guides = c.peek_sibling_guides_block(&mut first);
                    guides.merge(
                        c.collect_sibling_guides([block_type(&first), early.map(|(raw, _)| raw)]),
                    );
                    let ctx_exp = guides.expectation_for(need, wait_exp);
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(guide, |c| c.block(else_block, ctx_exp));
                    (first, other)
                }
            });
        }
        self.ranked(|c| {
            let then_wait =
                c.with_header_scopes(header_scopes, |c| c.block_pick_wait(then_block, bind_then));
            if then_wait == PickWait::Ready {
                c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                let first = c.with_pick_guide(then_guide, |c| {
                    c.with_header_scopes(header_scopes, |c| then(c, member_exp))
                });
                let else_wait = c.block_pick_wait(else_block, |_| None);
                if else_wait == PickWait::Ready {
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(else_guide, |c| c.block(else_block, member_exp));
                    (first, other)
                } else {
                    let (first, early) = pick_from(c, first, value_span(then_block));
                    let guide = effective_pick_guide(early, outer_guide)
                        .map(|(ty, allow)| (else_block.span, ty, allow));
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(guide, |c| c.block(else_block, wait_exp));
                    (first, other)
                }
            } else {
                let else_wait = c.block_pick_wait(else_block, |_| None);
                if else_wait < then_wait {
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(else_guide, |c| c.block(else_block, member_exp));
                    let (other, early) = pick_from(c, other, value_span(else_block));
                    let guide = effective_pick_guide(early, outer_guide)
                        .map(|(ty, allow)| (then_block.span, ty, allow));
                    c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = c.with_pick_guide(guide, |c| {
                        c.with_header_scopes(header_scopes, |c| then(c, wait_exp))
                    });
                    (first, other)
                } else if then_wait == PickWait::SelfSettling {
                    c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = c.with_pick_guide(then_guide, |c| {
                        c.with_header_scopes(header_scopes, |c| then(c, member_exp))
                    });
                    let (first, early) = pick_from(c, first, value_span(then_block));
                    let guide = effective_pick_guide(early, outer_guide)
                        .map(|(ty, allow)| (else_block.span, ty, allow));
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(guide, |c| c.block(else_block, wait_exp));
                    (first, other)
                } else {
                    c.body.hints.flags.dropped = dropped.then_some(then_block.span);
                    let first = c.with_pick_guide(then_guide, |c| {
                        c.with_header_scopes(header_scopes, |c| then(c, member_exp))
                    });
                    c.body.hints.flags.dropped = dropped.then_some(else_block.span);
                    let other = c.with_pick_guide(else_guide, |c| c.block(else_block, member_exp));
                    (first, other)
                }
            }
        })
    }

    /// What the branches of a join under `expected` take. A required type that is a bare variable
    /// or holds an open local variable is no type to meet member by member: the branches are
    /// members, and the join gives the variable their type (see `join_blocks`). An optional
    /// wrapping an open numeric variable still meets and wraps bare values.
    pub(super) fn branches_expect(&self, expected: Expectation) -> Expectation {
        match expected {
            Expectation::Required(want, _)
                if !self.optional_open_number(want)
                    && !self.enum_or_optional_enum(want)
                    && (self.bare_variable(want) || self.table.holds_local(want)) =>
            {
                Expectation::None
            }
            _ => expected,
        }
    }

    /// Whether `ty` resolves to an enum or a one-layer optional enum (even with open type args).
    fn enum_or_optional_enum(&self, ty: Type) -> bool {
        let resolved = self.table.resolve(ty);
        let inner = if let TypeKind::Optional(inner) = resolved.kind() {
            self.table.resolve(inner)
        } else {
            resolved
        };
        matches!(inner.kind(), TypeKind::Enum(..))
    }

    /// Whether `ty` is an inference variable with no type yet, or wrapped layers around one.
    pub(super) fn bare_variable(&self, ty: Type) -> bool {
        let mut ty = self.table.resolve(ty);
        while let Some(inner) = self.one_layer(ty) {
            ty = self.table.resolve(inner);
        }
        matches!(ty.kind(), TypeKind::Infer(_))
    }

    /// Whether `ty` is an optional or result wrapping an open numeric variable (`Int`, `Integer`,
    /// or `Float`). Only an open `Any` under a wrapper opts out of meeting and wrapping.
    pub(super) fn optional_open_number(&self, ty: Type) -> bool {
        let mut ty = self.table.resolve(ty);
        let mut wrapped = false;
        while let Some(inner) = self.one_layer(ty) {
            wrapped = true;
            ty = self.table.resolve(inner);
        }
        wrapped && self.table.is_open_var(ty) && !self.table.is_open_any(ty)
    }

    /// Whether `ty` is an array spine ending at a bare open local variable with no optional layer.
    fn open_array_local(&self, mut ty: Type) -> bool {
        let mut array = false;
        loop {
            ty = self.table.resolve(ty);
            if let TypeKind::Array(inner) = ty.kind() {
                array = true;
                ty = inner;
            } else {
                return array && self.table.is_open_var(ty) && self.table.holds_local(ty);
            }
        }
    }

    /// The join of the values of `blocks`, the branches of an `if` or the arms of a `match`, whose
    /// values are at `spans`: `join_form` with the `form`, its `heading` and the name `binding` of
    /// the `let` it is the value of. With `dropped`, no code uses the value (see
    /// `ExprFlags::dropped_join`). Under `Member` it is a nested join, which has no type of its
    /// own: its branches are members of the join around it, which settles them. With `head_failed`,
    /// a failed condition or scrutinee makes the nested join a poisoned member, which the join
    /// around it does not settle. So its branches join by themselves in a failed context, and their
    /// conflict is reported. Its type is not closed: a literal keeps an open type, which the
    /// poison silences, and the join around it gives no report for it (ADR 0049). A join with no
    /// type to meet closes its open variables (see `close_join`). A join of `never` branches of
    /// which one is a failed `break` or `continue` keeps that mark (see `Poisoned::jumped`).
    pub(super) fn join_blocks(
        &mut self,
        (form, heading, binding): (JoinForm, Heading, Option<Span>),
        blocks: Vec<CheckedBlock>,
        (spans, dropped, head_failed): (&[Span], bool, bool),
        expected: Expectation,
    ) -> (Vec<CheckedBlock>, Result<Type, Poisoned>) {
        let mut values: Vec<Checked> = (blocks.into_iter().zip(spans))
            .map(|(block, &at)| {
                block.map(|mut block| {
                    let ty = block.ty;
                    // A nested branch with no value keeps where it ends, so that the join around
                    // it reports its `unit` there, not at the whole `if`.
                    if expected == Expectation::Member && block.value.is_none() && ty == Type::UNIT
                    {
                        block.value = Some(Box::new(tir::Expr::new(tir::ExprKind::Unit, ty, at)));
                    }
                    tir::Expr::new(tir::ExprKind::Block(block), ty, at)
                })
            })
            .collect();
        let ty = self.join_whole(
            (form, heading, binding),
            &mut values,
            (spans, dropped, head_failed),
            expected,
        );
        let blocks = (values.into_iter())
            .map(|value| {
                value.map(|e| match e.kind {
                    tir::ExprKind::Block(block) => block,
                    _ => panic!("a join should settle a block as a block"),
                })
            })
            .collect();
        (blocks, ty)
    }

    /// `join_blocks` for `values`, the members of a join that are each its own value: the value of
    /// a branch, or of a `break` (see `Checker::loop_expr`), labeled by the span in `spans`.
    pub(super) fn join_whole(
        &mut self,
        (form, heading, binding): (JoinForm, Heading, Option<Span>),
        values: &mut [Checked],
        (spans, dropped, head_failed): (&[Span], bool, bool),
        expected: Expectation,
    ) -> Result<Type, Poisoned> {
        let ty = if expected == Expectation::Member {
            let never = (values.iter()).all(|v| v.as_ref().is_ok_and(|e| e.ty == Type::NEVER));
            if never {
                Ok(Type::NEVER)
            } else if head_failed {
                let mut members = whole_members(values, spans);
                let ty = self.with_expr_flags(
                    |f| f.dropped_join = dropped,
                    |c| c.join_form(form, heading, &mut members, Expectation::Poisoned, binding),
                );
                ty.map_err(Some)
            } else if values.iter().all(Result::is_ok)
                && matches!(form, JoinForm::Array)
                && self.spills(values.iter().flatten())
            {
                // The array reads a spilled element from a local, which hides the element's value
                // positions from the join around the array. So the elements join now, and their
                // type stays open for that join.
                let mut members = whole_members(values, spans);
                let ty = self.with_expr_flags(
                    |f| f.dropped_join = dropped,
                    |c| c.join_form(form, heading, &mut members, Expectation::None, binding),
                );
                ty.map_err(Some)
            } else if values.iter().all(Result::is_ok) {
                Ok(self.table.fresh(Kind::Any, heading.whole))
            } else {
                // A failed branch makes the nested join poison, typed as its members join, else
                // untyped by that branch (`None`).
                let some = values.iter().any(is_failed_some);
                let mut members = whole_members(values, spans);
                let ty = self.join_type(&mut members, None, None);
                // A `Some` that failed makes the join optional, as `join_form` does.
                ty.map(|ty| if some { as_optional(ty) } else { ty })
                    .ok_or(None)
            }
        } else {
            // A branch whose generic call found a type that cannot meet its context joins by that
            // type, as its concrete twin does (see `Misfit`). The whole stays `Error`.
            for value in values.iter_mut() {
                if self.misfit_type(value).is_some()
                    && let Err(poisoned @ Poisoned { found: Some(_), .. }) = value
                {
                    poisoned.ty = poisoned.found.map(|misfit| misfit.ty);
                }
            }
            let mut members = whole_members(values, spans);
            // An array does not lift, and reports each `unit` element: its join meets the
            // required element type (see `agreed_kind`).
            let whole = !matches!(form, JoinForm::Array);
            let expected = match expected {
                Expectation::Required(want, _)
                    if whole
                        && ((self.bare_variable(want) && !self.optional_open_number(want))
                            || self.open_array_local(want)
                            || self.lifted_whole(&members, want)
                            || self.agreed_whole(&members, want)
                            || self.unit_whole(&members, want)) =>
                {
                    Expectation::None
                }
                _ => expected,
            };
            let ty = self.with_expr_flags(
                |f| f.dropped_join = dropped,
                |c| c.join_form(form, heading, &mut members, expected, binding),
            );
            ty.map_err(Some)
        };
        let ty = ty.map_err(|p| {
            p.unwrap_or_else(|| Poisoned {
                failed_some: values.iter().any(is_failed_some),
                ..Poisoned::untyped(failed_branch(values))
            })
        });
        let ty = self.misfit_join(values, ty);
        self.poison_open_branches(values);
        let ty = match ty {
            // A failed branch has reported: the close is silent, as in a failed context.
            Ok(ty) if self.table.resolve(ty).holds_infer() => {
                let close = match expected {
                    Expectation::None if values.iter().any(Result::is_err) => Expectation::Poisoned,
                    expected => expected,
                };
                self.close_join(ty, (heading.whole, heading.whole), close)
            }
            ty => ty,
        };
        match ty {
            Ok(Type::NEVER) if values.iter().any(is_jumped) => Err(Poisoned {
                jumped: true,
                ..Poisoned::typed(Type::NEVER, failed_branch(values))
            }),
            Ok(ty) => Ok(ty),
            // A join that fails with a type required, with no failed branch, rejected that type.
            Err(poisoned) => {
                let mismatch = poisoned.mismatch
                    || matches!(expected, Expectation::Required(..))
                        && values.iter().all(Result::is_ok)
                    || (values.iter()).any(|b| matches!(b, Err(Poisoned { mismatch: true, .. })));
                Err(Poisoned {
                    // A join that rejected its type is `Error`, as a value that does: no type
                    // outlives its report (ADR 0049).
                    ty: poisoned.ty.filter(|_| !mismatch),
                    mismatch,
                    ..poisoned
                })
            }
        }
    }

    /// Poisons open `Any` variables in sibling branches when a branch failed with no type.
    fn poison_open_branches(&mut self, values: &[Checked]) {
        if values
            .iter()
            .any(|v| matches!(v, Err(poisoned) if poisoned.ty.is_none()))
        {
            for value in values {
                if let Some(ty) = super::type_of(value) {
                    self.table.poison_any(ty);
                }
            }
        }
    }

    /// `ty`, the join of `blocks`, with each misfit branch untyped again. A join that failed has
    /// reported each misfit. Else the first misfit carries the joined type to the code that uses
    /// the value, which reports it, and the whole is `Error`.
    fn misfit_join<T>(
        &mut self,
        blocks: &mut [Result<T, Poisoned>],
        ty: Result<Type, Poisoned>,
    ) -> Result<Type, Poisoned> {
        let mut carried = None;
        for block in blocks.iter_mut() {
            let Err(poisoned) = block else {
                continue;
            };
            let (Some(found), Some(_)) = (poisoned.found, poisoned.ty) else {
                continue;
            };
            poisoned.ty = None;
            match (&carried, &ty) {
                (None, Ok(joined)) => {
                    let found = Misfit {
                        ty: *joined,
                        ..found
                    };
                    carried = Some((found, poisoned.reported()));
                }
                _ => self.settle_misfit(block),
            }
        }
        match carried {
            Some((found, reported)) => Err(Poisoned {
                found: Some(found),
                ..Poisoned::untyped(reported)
            }),
            None => ty,
        }
    }

    /// Whether `members` all have one type that `want`, a required optional, lifts: then they
    /// keep that type, as the value of a block does, and the context lifts the whole value.
    pub(super) fn lifted_whole(&self, members: &[JoinMember<'_>], want: Type) -> bool {
        let mut types = (members.iter())
            .filter_map(JoinMember::ty)
            .map(|ty| self.table.resolve(ty))
            .filter(|&ty| ty != Type::NEVER);
        let Some(own) = types.next() else {
            return false;
        };
        own != want && fits(want, own) && types.all(|ty| ty == own)
    }

    /// Whether `members` all have one known type other than `want`. Then they keep that type, as
    /// the value of a block does. The context reports the whole value once, with its own code
    /// (E0094 for a `char` in arithmetic). A misfit counts with the type it found.
    pub(super) fn agreed_whole(&self, members: &[JoinMember<'_>], want: Type) -> bool {
        // A failed member has reported, so the members do not agree. A misfit has not.
        if (members.iter()).any(|member| matches!(member.value, Err(Poisoned { found: None, .. })))
        {
            return false;
        }
        let mut types = (members.iter())
            .filter_map(JoinMember::ty)
            .map(|ty| self.table.resolve(ty))
            .filter(|&ty| ty != Type::NEVER);
        let Some(own) = types.next() else {
            return false;
        };
        own != want && !own.holds_infer() && types.all(|ty| ty == own)
    }

    /// Whether each of `members` is `unit` or `never`, one at least `unit`, and `want` takes no
    /// `unit`. Then the context reports the whole join once, with the cause of its `unit`.
    fn unit_whole(&self, members: &[JoinMember<'_>], want: Type) -> bool {
        let mut types = (members.iter()).map(|m| m.ty().map(|ty| self.table.resolve(ty)));
        !takes_unit(want)
            && types.all(|ty| matches!(ty, Some(Type::UNIT | Type::NEVER)))
            && (members.iter()).any(|m| m.ty().map(|ty| self.table.resolve(ty)) == Some(Type::UNIT))
    }

    /// Closes the open variables of `ty`, the type of a join at `at` that is no member. A value
    /// with no type to meet closes them so (see `close_open`). Each variable that the close
    /// defaults is bound to its default. `whole` is the span of the join's members: a call inside
    /// it that waits reports there.
    pub(super) fn close_join(
        &mut self,
        ty: Type,
        (at, whole): (Span, Span),
        expected: Expectation,
    ) -> Result<Type, Poisoned> {
        match expected {
            Expectation::Member | Expectation::Required(..) => return Ok(ty),
            Expectation::None if self.open_let_value(whole) => return Ok(self.table.resolve(ty)),
            Expectation::None | Expectation::Poisoned => {}
        }
        let open_ty = self.table.resolve(ty);
        let open = tir::Expr::new(tir::ExprKind::Unit, open_ty, at);
        let closed = self.close_open_in(Ok(open), whole, expected)?.ty;
        self.unify(ty, closed);
        Ok(closed)
    }
}
/// What a member of a join expects, when the join expects `expected`: a required type as it is,
/// else it is a member. The members are the branches of an `if`, the arms of a
/// `match`, the elements of an array and the `break` values of a loop.
pub(super) fn branch_expectation(expected: Expectation) -> Expectation {
    match expected {
        Expectation::Required(..) => expected,
        Expectation::None | Expectation::Poisoned | Expectation::Member => Expectation::Member,
    }
}

/// Each of `values`, the value of the branch at its span in `spans`, as a whole member of a join.
pub(super) fn whole_members<'a>(values: &'a mut [Checked], spans: &[Span]) -> Vec<JoinMember<'a>> {
    (values.iter_mut().zip(spans))
        .map(|(value, &label)| JoinMember {
            value,
            at: Place::Whole,
            label,
        })
        .collect()
}
