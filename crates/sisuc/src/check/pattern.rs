//! Patterns, `match`, and the patterns of `if let` and `while let`.

use std::collections::hash_map::Entry;
use std::iter;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::alias::{Through, Via};
use super::branch::branch_expectation;
use super::exhaust::{self, Neighbours, Report, Row};
use super::generic::{Ahead, PickWait, type_meets};
use super::join::{Heading, JoinForm};
use super::names::{self, Position, Resolved};
use super::reports::Reported;
use super::stmt::BlockSoFar;
use super::use_kind::Use;
use super::{Checked, CheckedBlock, Checker, Declared, Expectation, Origin, Poisoned, type_of};
use crate::ast;
use crate::diagnostic::{
    BadRange, Definition, DiagnosticKind, Expected, GuardHelp, LowerName, MismatchOrigin,
    NegatedHelp, OptionalUnwrap, Plain, Unwrap, suggestion,
};
use crate::lexer::{self, TokenKind};
use crate::source::{Span, removal_end};
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};

/// The span that the fix of W0006 removes for the unreached alternative `at`. It removes the `|`
/// before the alternative, unless a comment lies between them and another alternative follows: then
/// it removes the alternative and the `|` after it, up to a comment, so that the comment stays.
/// That cut works only when the `|` comes before the comment: `after_gap` is the text from the end
/// of `at` to the start of the alternative after it. Else the span runs to the next alternative,
/// or starts at the end of the alternative before. A span that holds a comment is one text: the
/// caller splits it at the comments (`Source::removal_parts`), where a kept comment is safe.
fn alternative_removal(
    comments: &[usize],
    at: Span,
    neighbours: Neighbours,
    after_gap: &str,
) -> Span {
    match (neighbours.before, neighbours.after) {
        (Some(before), after)
            if after.is_none() || removal_end(comments, before, at.start()) == at.start() =>
        {
            Span::new(before, at.end())
        }
        (before, Some(after)) => {
            let end = removal_end(comments, at.end(), after);
            if after_gap[..end - at.end()].contains('|') {
                Span::new(at.start(), end)
            } else {
                match before {
                    Some(before) => Span::new(before, at.end()),
                    None => Span::new(at.start(), after),
                }
            }
        }
        // An `|` joins two alternatives or more, so each one has a neighbour.
        (_, None) => at,
    }
}

/// Whether `at` is an alternative of the `|` that makes the pattern of `arm`, not one inside
/// brackets.
fn top_alternative(arm: &ast::Arm, at: Span) -> bool {
    matches!(
        &arm.pattern.kind,
        ast::PatternKind::Or(alternatives) if alternatives.iter().any(|alt| alt.span == at)
    )
}

/// The names one pattern binds, at `top`, as its check goes; `arm` is the `match` arm it
/// starts, if any.
struct Bound<'a> {
    top: Span,
    /// Span of the enclosing arm or `|` alternative, used as the settling-use label span.
    use_span: Span,
    arm: Option<&'a ast::Arm>,
    /// The `mut` of a `let mut` whose one name this pattern binds: it is a variable, not a
    /// name `keyword` unwrapped.
    mutable: Option<Span>,
    /// Each name bound so far on the way through the pattern, where, and its local; an `|`
    /// counts as its first alternative once it is checked.
    names: FxHashMap<Symbol, (Span, tir::LocalId)>,
    /// The names of `names` in the order they were bound.
    order: Vec<Symbol>,
    /// The pattern's locals in order, each once.
    locals: Vec<tir::LocalId>,
    /// For each `|` whose later alternatives are being checked, innermost last: the locals of
    /// its first alternative, which the later ones bind again.
    alternatives: Vec<Alternatives>,
    /// Whether this pattern site permits binding new names (`false` for `is` expressions).
    allow_bindings: bool,
}

impl Bound<'_> {
    /// How the pattern's names are declared: as variables of the `let mut` that `mutable` holds,
    /// else as names that `keyword` unwrapped. The second is the keyword of a `let mut`.
    fn binding_kind(&self, keyword: &'static str) -> (super::BindingKind, Option<Span>) {
        match self.mutable {
            Some(_) => (super::BindingKind::Var, self.mutable),
            None => (super::BindingKind::Unwrapped(keyword), None),
        }
    }
}

/// The names the first alternative of an `|` binds, and the first name a later alternative
/// binds that it does not.
struct Alternatives {
    first: FxHashMap<Symbol, tir::LocalId>,
    extra: Option<Symbol>,
}

/// What `if let` or `while let` does with its value, as `let_value` decides.
#[derive(Clone)]
pub(super) enum LetValue {
    /// Unwraps an optional, binding `name` to its payload, of type `bound` (`None` is `Error`).
    Unwrap {
        name: ast::Ident,
        bound: Option<Type>,
    },
    /// Tests the value, of type `ty` (`None` is `Error`), against the pattern. `raw_ty` preserves
    /// inference variables from the scrutinee local. `open_at` holds the scrutinee span when `ty`
    /// started as a bare open `Any`. `operand` is the span of the tested value, and
    /// `operand_postfix` is true when `?` can follow it without parentheses.
    Match {
        ty: Option<Type>,
        raw_ty: Option<Type>,
        open_at: Option<Span>,
        operand: Span,
        operand_postfix: bool,
    },
}

/// The checked pattern of an `if let`, a `while let` or a `match` arm, from `bind_pattern`.
pub(super) enum LetPattern {
    /// An optional's payload bound to `bind`, as `IfSome` binds it.
    Some { bind: tir::LocalId },
    /// An enum tested against `pattern`, which binds `bindings`. When it failed, the token of
    /// its own error, or `None` at an `Error` position, whose token is the value's.
    Match {
        pattern: Result<(tir::Pattern, Vec<tir::LocalId>), Option<Reported>>,
    },
}

/// Whether `ty` is one `match` takes.
pub(super) fn matchable(ty: Type) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Enum(..)
            | TypeKind::Int(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Optional(_)
    )
}

/// Whether `name` is a variant of the enum inside `ty`, under any layers of optional.
fn variant_inside(enums: &[super::EnumInfo], ty: Type, name: Symbol) -> bool {
    match ty.kind() {
        TypeKind::Optional(payload) => variant_inside(enums, payload, name),
        TypeKind::Enum(id, _) => enums[id.0].index.contains_key(&name),
        _ => false,
    }
}

/// The key under which ranking keeps the branch of `arm` (see `Ahead::Bound`). A block is kept
/// under its own span. A block in parentheses has a body that starts at `(`, so the key is the
/// block's span, not the body's.
pub(super) fn arm_key(arm: &ast::Arm) -> Span {
    match &arm.body.kind {
        ast::ExprKind::Block(block) => block.span,
        _ => arm.body.span,
    }
}

/// Whether `literal` is a value that `==` compares with a value of type `kind`: a literal of that
/// type, and for an unsigned integer one inside its range with no `-`.
fn literal_fits(literal: &ast::Literal, kind: TypeKind) -> bool {
    match (literal, kind) {
        (ast::Literal::Bool(_), TypeKind::Bool)
        | (ast::Literal::Str(_), TypeKind::String)
        | (ast::Literal::Char(_), TypeKind::Char)
        | (ast::Literal::Byte(_), TypeKind::Int(crate::number::IntType::U8)) => true,
        (
            ast::Literal::Int {
                magnitude,
                negative,
                ..
            },
            TypeKind::Int(int),
        ) => {
            if let Some(value) = ast::signed_int(*magnitude, *negative) {
                if int.is_signed() {
                    int.contains(value)
                } else {
                    negative.is_none() && int.contains(value)
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

/// The path of a variant pattern as written: `Num` or `Expr.Num`.
fn written(qualifier: Option<&ast::Ident>, name: &ast::Ident) -> String {
    match qualifier {
        Some(q) => format!("{}.{}", q.name, name.name),
        None => name.name.to_string(),
    }
}

/// Where the value of `arm` is: its body, or the value of its block (see `value_span`).
fn arm_value_span(arm: &ast::Arm) -> Span {
    match &arm.body.kind {
        ast::ExprKind::Block(block) => super::value_span(block),
        _ => arm.body.span,
    }
}

impl Checker<'_> {
    /// `match scrutinee { arms }`, whose keyword is at `keyword` and `}` at `close`. Each arm is
    /// checked in a scope that holds its bindings, and the arms join as an `if`'s branches do
    /// (`join`). When every pattern checked, the arms are checked for coverage and reachability.
    #[expect(
        clippy::too_many_lines,
        reason = "the scrutinee, the arms, the coverage and the result read in order in one place"
    )]
    pub(super) fn match_expr(
        &mut self,
        span: Span,
        keyword: Span,
        close: Span,
        scrutinee: &ast::Expr,
        arms: &[ast::Arm],
        expected: Expectation,
    ) -> Checked {
        let dropped = self.body.hints.flags.dropped == Some(span);
        let whole = expected;
        let checked = self.value_kept(scrutinee, Use::Scrutinee);
        let raw_scrutinee = checked.as_ref().ok().and_then(|e| self.raw_expr_type(e));
        let mut position = type_of(&checked);
        let cannot = position
            .take_if(|&mut ty| {
                !matchable(ty) && (!self.table.is_open_var(ty) || self.table.is_open_float(ty))
            })
            .map(|ty| {
                let shown = self.table.default_open(ty);
                if self.table.is_open_float(ty) {
                    self.table.poison(ty);
                }
                let ty = self.type_name(shown);
                self.error(DiagnosticKind::CannotMatch {
                    ty,
                    at: scrutinee.span,
                })
            });
        // The token of an `Error` position: the scrutinee's, or the error that it cannot match.
        let unmatched = checked.as_ref().err().map(Poisoned::reported).or(cannot);
        let mut patterns: Vec<_> = arms.iter().map(|_| None).collect();
        let mut guards: Vec<_> = arms.iter().map(|_| None).collect();
        let form = LetValue::Match {
            ty: position,
            raw_ty: raw_scrutinee,
            open_at: None,
            operand: scrutinee.span,
            operand_postfix: super::expr::postfix(scrutinee),
        };
        let mut check_arm = |c: &mut Self, i: usize, expected: Expectation| {
            let arm = &arms[i];
            let (bound, guard, so_far) = c.bound_branch(arm_key(arm), |c| {
                c.bind_pattern(None, &form, &arm.pattern, Some(arm))
            });
            let LetPattern::Match { pattern } = bound else {
                panic!("a `match` arm should test its value, which `bind_pattern` never unwraps");
            };
            patterns[i] = Some(pattern);
            guards[i] = guard;
            if let ast::ExprKind::Block(block) = &arm.body.kind {
                c.body.hints.flags.dropped = dropped.then_some(block.span);
                return c.resume_block(block, expected, so_far);
            }
            c.body.hints.flags.dropped = dropped.then_some(arm.body.span);
            let value = c.expr(&arm.body, expected);
            c.pop_scope();
            value.map(|value| tir::Block {
                stmts: Vec::new(),
                ty: value.ty,
                value: Some(Box::new(value)),
            })
        };
        let inner = self.branches_expect(whole);
        let member_exp = branch_expectation(inner);
        let (blocks, ty) = {
            let binding = self.let_name(span);
            let outer_guide = self.pick_guide(span);
            let guide_ctx =
                self.should_guide_contextual_members(member_exp, arms.iter().map(|arm| &arm.body));
            let mut blocks: Vec<CheckedBlock> = if self.ambiguous_methods.is_empty()
                || matches!(member_exp, Expectation::Required(ty, _) if !self.table.resolve(ty).holds_infer())
            {
                if guide_ctx {
                    let mut slots: Vec<Option<CheckedBlock>> =
                        (0..arms.len()).map(|_| None).collect();
                    let mut deferred = Vec::new();
                    for (i, arm) in arms.iter().enumerate() {
                        if let Some(need) = self
                            .contextual_need(&arm.body)
                            .filter(|&n| !self.has_concrete_contextual_expectation(member_exp, n))
                        {
                            deferred.push((i, need));
                        } else {
                            slots[i] = Some(check_arm(self, i, member_exp));
                        }
                    }
                    let mut guides = super::closure::SiblingGuides::default();
                    for slot in &mut slots {
                        if let Some(block) = slot.as_mut() {
                            guides.merge(self.peek_sibling_guides_block(block));
                        }
                    }
                    for (i, need) in deferred {
                        let ctx_exp = guides.expectation_for(need, member_exp);
                        slots[i] = Some(check_arm(self, i, ctx_exp));
                    }
                    slots
                        .into_iter()
                        .map(|slot| slot.expect("each match arm should be checked"))
                        .collect()
                } else {
                    (0..arms.len())
                        .map(|i| check_arm(self, i, member_exp))
                        .collect()
                }
            } else {
                let wait_exp = if matches!(member_exp, Expectation::Required(..)) {
                    member_exp
                } else {
                    Expectation::Member
                };
                self.ranked(|c| {
                    let mut slots: Vec<Option<CheckedBlock>> =
                        (0..arms.len()).map(|_| None).collect();
                    let mut early_indices: Vec<usize> = Vec::new();
                    let mut self_settling: Vec<usize> = Vec::new();
                    let mut pure_waiting: Vec<usize> = Vec::new();
                    let mut deferred: Vec<(usize, super::closure::ContextualNeed)> = Vec::new();
                    for i in 0..arms.len() {
                        if guide_ctx
                            && let Some(need) = c
                                .contextual_need(&arms[i].body)
                                .filter(|&n| !c.has_concrete_contextual_expectation(member_exp, n))
                        {
                            deferred.push((i, need));
                            continue;
                        }
                        match c.arm_pick_wait(&form, &arms[i]) {
                            PickWait::Ready => {
                                slots[i] = Some(check_arm(c, i, member_exp));
                                early_indices.push(i);
                            }
                            PickWait::SelfSettling => self_settling.push(i),
                            PickWait::PureWaiting => pure_waiting.push(i),
                        }
                    }
                    let pick_early =
                        |c: &mut Self,
                         slots: &mut [Option<CheckedBlock>],
                         early_indices: &[usize]| {
                            if early_indices.is_empty() {
                                return None;
                            }
                            let mut exprs: Vec<Checked> = early_indices
                                .iter()
                                .map(|&i| {
                                    super::branch::block_to_expr(
                                        slots[i].take().expect("an early arm should be checked"),
                                        arm_value_span(&arms[i]),
                                    )
                                })
                                .collect();
                            let early_spans: Vec<Span> = early_indices
                                .iter()
                                .map(|&i| arm_value_span(&arms[i]))
                                .collect();
                            let mut members =
                                super::branch::whole_members(&mut exprs, &early_spans);
                            let picked = c.pick_type_from_members(&mut members);
                            for (&i, expr) in early_indices.iter().zip(exprs) {
                                slots[i] = Some(super::branch::expr_to_block(expr));
                            }
                            picked
                        };
                    for group in [self_settling, pure_waiting] {
                        if group.is_empty() {
                            continue;
                        }
                        let early = pick_early(c, &mut slots, &early_indices);
                        let effective = super::branch::effective_pick_guide(early, outer_guide);
                        for &i in &group {
                            let guide = effective.map(|(ty, allow)| (arm_key(&arms[i]), ty, allow));
                            slots[i] =
                                Some(c.with_pick_guide(guide, |c| check_arm(c, i, wait_exp)));
                        }
                        early_indices.extend(group);
                    }
                    if !deferred.is_empty() {
                        let early = pick_early(c, &mut slots, &early_indices);
                        let effective = super::branch::effective_pick_guide(early, outer_guide);
                        let mut guides = super::closure::SiblingGuides::default();
                        for &i in &early_indices {
                            if let Some(block) = slots[i].as_mut() {
                                guides.merge(c.peek_sibling_guides_block(block));
                            }
                        }
                        guides.merge(c.collect_sibling_guides([early.map(|(raw, _)| raw)]));
                        for (i, need) in deferred {
                            let ctx_exp = guides.expectation_for(need, wait_exp);
                            let guide = effective.map(|(ty, allow)| (arm_key(&arms[i]), ty, allow));
                            slots[i] = Some(c.with_pick_guide(guide, |c| check_arm(c, i, ctx_exp)));
                        }
                    }
                    slots
                        .into_iter()
                        .map(|slot| slot.expect("each match arm should be checked"))
                        .collect()
                })
            };
            let spans: Vec<Span> = arms.iter().map(arm_value_span).collect();
            if whole == Expectation::Member && !self.ambiguous_methods.is_empty() {
                let mut exprs: Vec<Checked> = blocks
                    .into_iter()
                    .zip(&spans)
                    .map(|(block, &label)| super::branch::block_to_expr(block, label))
                    .collect();
                let mut members = super::branch::whole_members(&mut exprs, &spans);
                let raw = self.pick_type_from_members(&mut members).map(|(ty, _)| ty);
                self.record_pick_join_ty(span, raw);
                blocks = exprs
                    .into_iter()
                    .map(super::branch::expr_to_block)
                    .collect();
            }
            let heading = Heading {
                head: keyword,
                whole: span,
                returns: None,
            };
            self.join_blocks(
                (JoinForm::Match, heading, binding),
                blocks,
                (&spans, dropped, unmatched.is_some()),
                whole,
            )
        };
        let open_scrutinee = position.and_then(|ty| {
            let resolved = self.table.default_open(ty);
            if self.table.is_open_any(resolved) {
                Some(self.report_open_use(scrutinee.span, ty))
            } else if !matchable(resolved) {
                let name = self.type_name(resolved);
                Some(self.error(DiagnosticKind::CannotMatch {
                    ty: name,
                    at: scrutinee.span,
                }))
            } else {
                None
            }
        });
        if open_scrutinee.is_some() {
            position = None;
        }
        let cannot = cannot.or(open_scrutinee);
        // A scrutinee `match` cannot take fails the `match`, as a failed condition fails an `if`.
        // With no arms, only a scrutinee of a known type makes it `never`.
        let ty = match (ty, cannot, unmatched) {
            (Ok(Type::NEVER), Some(cannot), _) if !arms.is_empty() => {
                Err(Poisoned::typed(Type::NEVER, cannot))
            }
            (Ok(_), Some(cannot), _) => Err(Poisoned::untyped(cannot)),
            (Ok(_), None, Some(scrutinee)) if arms.is_empty() && position.is_none() => {
                Err(Poisoned::untyped(scrutinee))
            }
            (ty, ..) => ty,
        };
        let mut reachable = vec![true; arms.len()];
        if let Some(ty) = position {
            let rows: Option<Vec<_>> = patterns
                .iter()
                .zip(arms)
                .map(|(p, arm)| {
                    let (pattern, _) = p.as_ref()?.as_ref().ok()?;
                    Some(Row {
                        pattern,
                        guarded: arm.guard.is_some(),
                    })
                })
                .collect();
            if let Some(rows) = rows {
                let ty = self.table.default_open(ty);
                if !self.table.is_open_var(ty) {
                    let report = exhaust::check(
                        &self.lowered_enums,
                        &self.conformances,
                        &self.interfaces,
                        &self.body.types.bounds,
                        ty,
                        &rows,
                    );
                    self.report_coverage(keyword, close, arms, report, &mut reachable);
                }
            }
        }
        let arms: Result<Vec<_>, Reported> = patterns
            .into_iter()
            .zip(guards)
            .zip(blocks)
            .zip(reachable)
            .zip(arms.iter())
            .map(|((((pattern, guard), body), reachable), arm_ast)| {
                let pattern = pattern.expect("`join` should bind the pattern of every arm");
                let (pattern, bindings) = pattern.map_err(|own| {
                    own.or(unmatched).expect(
                        "a pattern with no error of its own should be at an `Error` position",
                    )
                })?;
                let cover_guard_if = arm_ast.guard.as_ref().map(|g| {
                    self.source
                        .token_in_gap(Span::new(arm_ast.pattern.span.end(), g.span.start()), "if")
                });
                Ok(tir::Arm {
                    pattern,
                    bindings,
                    guard: guard.transpose().map_err(|p| p.reported())?,
                    body: body.map_err(|p| p.reported())?,
                    reachable,
                    made: false,
                    cover_arm: None,
                    cover_guard_false: None,
                    cover_span: Some(arm_ast.pattern.span.to(arm_ast.body.span)),
                    cover_guard_if,
                })
            })
            .collect();
        let scrutinee_span = scrutinee.span;
        match (checked, arms, ty) {
            (Ok(scrutinee), Ok(arms), Ok(ty)) => Ok(tir::Expr::new(
                tir::ExprKind::Match {
                    temp: self.fresh(scrutinee.ty),
                    scrutinee: Box::new(scrutinee),
                    arms,
                    cover: None,
                    cover_header: Some(keyword.to(scrutinee_span)),
                },
                ty,
                span,
            )),
            (checked, arms, ty) => self.failed_join(
                ty,
                checked.err().map(|p| p.reported()).or_else(|| arms.err()),
            ),
        }
    }

    /// Reports what `report` found on the `arms` of the `match` whose keyword is at `keyword`
    /// and `}` at `close`, and clears `reachable` for each arm that no value reaches.
    #[expect(
        clippy::too_many_lines,
        reason = "reports unreachable arms and non-exhaustive missing variants for one match"
    )]
    fn report_coverage(
        &mut self,
        keyword: Span,
        close: Span,
        arms: &[ast::Arm],
        report: Report,
        reachable: &mut [bool],
    ) {
        let source = self.source.holding(close.start());
        // The offsets are absolute: the prelude's text starts at `PRELUDE_BASE`, not at 0.
        let base = source.start();
        let line_start = |at: usize| {
            source
                .slice(base..at)
                .rfind('\n')
                .map_or(base, |n| base + n + 1)
        };
        // Each entry is an arm's pattern or an alternative in it, in arm order.
        let mut rest = arms.iter().enumerate();
        let mut current = rest.next();
        for found in report.unreachable {
            let within = |arm: &ast::Arm| {
                let pattern = arm.pattern.span;
                pattern.start() <= found.at.start() && found.at.end() <= pattern.end()
            };
            while current.is_some_and(|(_, arm)| !within(arm)) {
                current = rest.next();
            }
            let Some((index, arm)) = current else {
                break;
            };
            reachable[index] &= found.alternative.is_some();
            let whole_arm = || {
                // Arms are separated by a line break or a `;` (ADR 0028), so an arm may share
                // its line. The first arm is always reached, so a previous arm exists.
                let start = arm.pattern.span.start();
                let end = arm.body.span.end();
                let next = arms.get(index + 1).map(|next| next.pattern.span.start());
                if !source.slice(line_start(start)..start).trim().is_empty() {
                    // The arm follows another on its line: take the `;` before it too.
                    let previous = index.checked_sub(1).and_then(|i| arms.get(i));
                    let previous = previous.expect("an unreachable arm should follow an arm");
                    return Span::new(previous.body.span.end(), end);
                }
                if let Some(next) = next.filter(|&next| line_start(next) == line_start(end)) {
                    // The next arm starts on the line where this body ends: take this arm up
                    // to it, so the fix leaves the next arm in place.
                    return Span::new(start, next);
                }
                // This arm starts its line and the next starts its own. The fix takes the
                // whole line, a comment after the body too, unless the `match`'s `}` ends it:
                // then from the line break before the arm through the body, so the `}` stays.
                let line_end = source
                    .rest(end)
                    .find('\n')
                    .map_or_else(|| source.end(), |n| end + n);
                if close.start() < line_end {
                    Span::new(line_start(start) - 1, end)
                } else {
                    Span::new(line_start(start), (line_end + 1).min(source.end()))
                }
            };
            let end = found.at.end();
            let remove = match found.alternative {
                Some(neighbours) => {
                    let span = alternative_removal(
                        self.source.comments,
                        found.at,
                        neighbours,
                        source.slice(end..neighbours.after.unwrap_or(end)),
                    );
                    // At the top of an arm, a kept comment would put its line break before the
                    // `=>`, which ends the pattern there. So the span goes whole.
                    if top_alternative(arm, found.at) {
                        vec![span]
                    } else {
                        self.source.removal_parts(span)
                    }
                }
                None => vec![whole_arm()],
            };
            self.warn(DiagnosticKind::UnreachableArm {
                at: found.at,
                alternative: found.alternative.is_some(),
                covered_by: found.covered_by,
                remove,
            });
        }
        let Some(missing) = report.missing else {
            return;
        };
        // What comes before `at` on its line, when that is only whitespace.
        let blank =
            |at: usize| Some(source.slice(line_start(at)..at)).filter(|s| s.trim().is_empty());
        let line = source.slice(line_start(keyword.start())..keyword.start());
        let match_indent = &line[..line.len() - line.trim_start().len()];
        let close = close.start();
        let indent = match arms.first().and_then(|arm| blank(arm.pattern.span.start())) {
            Some(indent) => indent.to_string(),
            None => format!("{match_indent}    "),
        };
        // A `}` on a line of its own keeps it; one after the last arm moves to a new line, and
        // the fix replaces the space before it.
        let (insert, close) = if blank(close).is_some() {
            (Span::new(line_start(close), line_start(close)), None)
        } else {
            let start = arms.last().map_or(close, |arm| arm.body.span.end());
            (Span::new(start, close), Some(match_indent.to_string()))
        };
        // A line break after an open range does not end the arm: the new arm would become the
        // range's end. So the report gets no fix.
        let open = arms.last().is_some_and(|arm| {
            let body = source.slice(arm.body.span.start()..arm.body.span.end());
            body.ends_with("..") || body.ends_with("..=")
        });
        self.error(DiagnosticKind::NonExhaustive {
            missing: missing.patterns,
            more: missing.more,
            partly: missing.partly,
            guarded: missing.guarded,
            gap: missing.gap,
            at: keyword,
            insert: (!open).then_some(insert),
            indent,
            close,
        });
    }

    /// `value`, which `keyword` tests against `pattern`, and what it does with it: unwraps an
    /// optional when `pattern` is `_` or a name that is no variant of the enum inside, else
    /// matches it. A value that is neither an enum nor optional is reported, as the `bool`
    /// says, and becomes `Error`; the pattern is then checked at an `Error` position, so its
    /// names are poisoned.
    pub(super) fn let_value(
        &mut self,
        keyword: Unwrap,
        pattern: &ast::Pattern,
        value: &ast::Expr,
    ) -> (Checked, LetValue, bool) {
        let checked = self.value_as(value, Use::Scrutinee);
        let raw_ty = checked.as_ref().ok().and_then(|e| self.raw_expr_type(e));
        let ty = type_of(&checked);
        let name = match &pattern.kind {
            // A variant of the enum inside matches that value, as in `match`.
            ast::PatternKind::Name(name)
                if ty.is_some_and(|ty| variant_inside(&self.enums, ty, name.name)) =>
            {
                None
            }
            ast::PatternKind::Name(name) => Some(name.clone()),
            ast::PatternKind::Wild => Some(ast::Ident {
                name: Symbol::intern("_"),
                span: pattern.span,
            }),
            ast::PatternKind::None
            | ast::PatternKind::Variant { .. }
            | ast::PatternKind::Literal(_)
            | ast::PatternKind::Range { .. }
            | ast::PatternKind::Or(_) => None,
        };
        match (ty.map(|ty| (ty, ty.kind())), name) {
            (Some((_, TypeKind::Optional(payload))), Some(name)) => {
                let bound = Some(payload);
                (checked, LetValue::Unwrap { name, bound }, false)
            }
            (Some((open, _)), Some(name)) if self.table.is_open_any(open) => {
                let payload = self.table.fresh(super::infer::Kind::Any, value.span);
                let opt = Type::optional(payload);
                let _ = self.unify_use(open, opt, value.span);
                (
                    checked,
                    LetValue::Unwrap {
                        name,
                        bound: Some(payload),
                    },
                    false,
                )
            }
            (Some((open, _)), None) if self.table.is_open_any(open) => (
                checked,
                LetValue::Match {
                    ty: Some(open),
                    raw_ty,
                    open_at: Some(value.span),
                    operand: value.span,
                    operand_postfix: super::expr::postfix(value),
                },
                false,
            ),
            (Some((_, TypeKind::Optional(_) | TypeKind::Enum(..))) | None, _) => (
                checked,
                LetValue::Match {
                    ty,
                    raw_ty,
                    open_at: None,
                    operand: value.span,
                    operand_postfix: super::expr::postfix(value),
                },
                false,
            ),
            (Some((ty, _)), _) => {
                let shown = self.table.default_open(ty);
                if ty.holds_infer() {
                    self.table.poison(ty);
                }
                let compare = matches!(
                    &pattern.kind,
                    ast::PatternKind::Literal(literal) if literal_fits(literal, shown.kind())
                );
                let found = self.type_name(shown);
                let reported = self.error(DiagnosticKind::UnwrapNeedsOptional {
                    keyword,
                    found,
                    at: value.span,
                    compare,
                });
                (
                    Err(Poisoned::untyped(reported)),
                    LetValue::Match {
                        ty: None,
                        raw_ty: None,
                        open_at: None,
                        operand: value.span,
                        operand_postfix: false,
                    },
                    true,
                )
            }
        }
    }

    /// `block`, in a scope holding what `pattern` binds as `let_value` decided, for `keyword`.
    pub(super) fn let_block(
        &mut self,
        keyword: Unwrap,
        value: &LetValue,
        pattern: &ast::Pattern,
        block: &ast::Block,
        expected: Expectation,
    ) -> (LetPattern, CheckedBlock) {
        let (bound, _, so_far) = self.bound_branch(block.span, |c| {
            c.bind_pattern(Some(keyword), value, pattern, None)
        });
        (bound, self.resume_block(block, expected, so_far))
    }

    /// The branch at `key` with its pattern bound, in its scope, now open: as ranking kept it
    /// (see `Ahead::Bound`), else by `bind` in a fresh scope. What the pattern bound, the
    /// branch's checked guard, and its statements checked so far.
    pub(super) fn bound_branch(
        &mut self,
        key: Span,
        bind: impl FnOnce(&mut Self) -> (LetPattern, Option<Checked>),
    ) -> (LetPattern, Option<Checked>, BlockSoFar) {
        if let Some((_, Ahead::Bound(bound, guard, scope, so_far))) = self.kept(key, true) {
            self.body.state.scopes.push(scope);
            return (bound, guard, so_far);
        }
        self.body.state.scopes.push(FxHashMap::default());
        let (bound, guard) = bind(self);
        (bound, guard, BlockSoFar::default())
    }

    /// What `pattern` binds of `value`, declared in the scope just opened, and the checked
    /// guard of `arm`, the `match` arm it starts, if any. `keyword` is the `if let` or
    /// `while let` that tests `value`, and reports a pattern that always matches; it is `None`
    /// for an arm. The guard is checked here, before the body, so it sees no name the body
    /// declares.
    pub(super) fn bind_pattern(
        &mut self,
        keyword: Option<Unwrap>,
        value: &LetValue,
        pattern: &ast::Pattern,
        arm: Option<&ast::Arm>,
    ) -> (LetPattern, Option<Checked>) {
        self.bind_pattern_as(keyword, None, None, value, pattern, arm)
    }

    /// `bind_pattern`, where `mutable`, the `mut` of a `let ... else`, makes the one name a
    /// `let mut` variable. `else_removal` is what E0131 removes from a `let ... else`: the span
    /// of its `else` block and whether the removal is safe.
    pub(super) fn bind_pattern_as(
        &mut self,
        keyword: Option<Unwrap>,
        mutable: Option<Span>,
        else_removal: Option<(Span, bool)>,
        value: &LetValue,
        pattern: &ast::Pattern,
        arm: Option<&ast::Arm>,
    ) -> (LetPattern, Option<Checked>) {
        let word = keyword.map_or("match", Unwrap::word);
        let close_mark = self.table.enter_close();
        let bound = match value {
            LetValue::Unwrap { name, bound } => LetPattern::Some {
                bind: match mutable {
                    Some(_) => self.declare(name, *bound, super::BindingKind::Var, mutable),
                    None => self.bind_unwrapped(word, name, *bound),
                },
            },
            &LetValue::Match {
                ty,
                raw_ty,
                open_at,
                operand,
                operand_postfix,
            } => {
                let snapshot = open_at.map(|_| self.table.snapshot());
                let mut checked =
                    self.pattern_in_scope(pattern, ty, raw_ty, word, arm, mutable, true);
                if let (Some(keyword), Some(ty), Some(at), Some(snapshot), Ok(_)) =
                    (keyword, ty, open_at, snapshot, &checked)
                {
                    let resolved = self.table.default_open(ty);
                    if self.table.is_open_any(resolved) {
                        self.table.rollback(snapshot);
                        let reported = self.report_open_use(at, ty);
                        checked = Err(Some(reported));
                    } else if !matches!(resolved.kind(), TypeKind::Optional(_) | TypeKind::Enum(..))
                    {
                        self.table.rollback(snapshot);
                        self.table.poison(ty);
                        let compare = matches!(
                            &pattern.kind,
                            ast::PatternKind::Literal(literal) if literal_fits(literal, resolved.kind())
                        );
                        let found = self.type_name(resolved);
                        let reported = self.error(DiagnosticKind::UnwrapNeedsOptional {
                            keyword,
                            found,
                            at,
                            compare,
                        });
                        checked = Err(Some(reported));
                    } else {
                        self.keep_snapshot(snapshot);
                    }
                } else if let Some(snapshot) = snapshot {
                    self.keep_snapshot(snapshot);
                }
                // A `let` with no `else` reports its own error, which needs the same test.
                // Multi-clause `let`-chains check non-`Result` irrefutability across the whole
                // chain, but still reject bare or wildcard `Result` bindings per clause.
                if let (Some(keyword), Some(ty), Ok((pattern, _))) = (keyword, ty, &checked)
                    && !matches!(keyword, Unwrap::Let)
                    && let ty = self.table.default_open(ty)
                    && !self.table.is_open_var(ty)
                    && self.always_matches(ty, pattern)
                {
                    let short = matches!(
                        pattern.kind,
                        tir::PatternKind::Bind(_) | tir::PatternKind::Wild
                    );
                    let result_plain = short && self.result_args(ty).is_some();
                    if result_plain || !matches!(keyword, Unwrap::LetChain { .. }) {
                        let plain = if result_plain {
                            self.plain_result(
                                ty,
                                keyword,
                                (operand, operand_postfix),
                                pattern.span,
                                mutable,
                            )
                        } else if short {
                            // A name or `_` takes nothing apart, so a plain `let` does the same. A
                            // bare variant is a name in the `ast` and a variant here.
                            match else_removal {
                                Some((span, safe)) => Plain::RemoveElse { span, safe },
                                None => Plain::Let,
                            }
                        } else {
                            Plain::No
                        };
                        let reported = self.error(DiagnosticKind::AlwaysMatches {
                            keyword,
                            at: pattern.span,
                            plain,
                        });
                        if matches!(keyword, Unwrap::LetChain { .. }) {
                            checked = Err(Some(reported));
                        }
                    }
                }
                LetPattern::Match { pattern: checked }
            }
        };
        self.table.close_held(close_mark);
        let guard = arm
            .and_then(|arm| arm.guard.as_ref())
            .map(|guard| self.expect(guard, Expectation::Required(Type::BOOL, Origin::None)));
        (bound, guard)
    }

    /// Builds `Plain::Result` for a short pattern on a result value, adding the `?` help text
    /// when passing the failure up type-checks in the enclosing function.
    fn plain_result(
        &mut self,
        ty: Type,
        keyword: Unwrap,
        (operand, operand_postfix): (Span, bool),
        pattern_span: Span,
        mutable: Option<Span>,
    ) -> Plain {
        let Some((ok, _)) = self.result_args(ty) else {
            unreachable!("caller checked that `ty` is a result");
        };
        let optional = matches!(self.table.resolve(ok).kind(), TypeKind::Optional(_));
        let pass_up =
            if (optional || !matches!(keyword, Unwrap::WhileLet)) && self.would_pass_up(ty) {
                self.source.quote(operand).map(|text| {
                    if operand_postfix {
                        format!("{text}?")
                    } else {
                        format!("({text})?")
                    }
                })
            } else {
                None
            };
        Plain::Result {
            ty: self.type_name(ty),
            operand,
            name: self.source.text(pattern_span).to_string(),
            optional,
            mutable: mutable.is_some(),
            pass_up,
        }
    }

    /// Returns whether a checked `LetPattern` always matches `value`.
    pub(super) fn pattern_always_matches(&self, value: &LetValue, bound: &LetPattern) -> bool {
        let (
            LetValue::Match { ty: Some(ty), .. },
            LetPattern::Match {
                pattern: Ok((pat, _)),
            },
        ) = (value, bound)
        else {
            return false;
        };
        let ty = self.table.default_open(*ty);
        !self.table.is_open_var(ty) && self.always_matches(ty, pat)
    }

    /// Whether `pattern`, checked at a position of the enum or optional type `ty`, matches every
    /// value of it. `_`, or a name that is no variant inside, unwraps an optional instead, never
    /// here.
    pub(super) fn always_matches(&self, ty: Type, pattern: &tir::Pattern) -> bool {
        let rows = [Row {
            pattern,
            guarded: false,
        }];
        exhaust::covers(
            &self.lowered_enums,
            &self.conformances,
            &self.interfaces,
            &self.body.types.bounds,
            ty,
            &rows,
        )
    }

    /// Checks an `is` pattern expression, guarding unparenthesized `!x is P` and forbidding
    /// bindings and irrefutable patterns.
    pub(super) fn is_expr(
        &mut self,
        span: Span,
        scrutinee: &ast::Expr,
        pattern: &ast::Pattern,
    ) -> Checked {
        let scrut_checked = if let ast::ExprKind::Unary {
            op: ast::UnaryOp::Not,
            operand,
        } = &scrutinee.kind
            && scrutinee.span.end() == operand.span.end()
        {
            let inner = self.value_kept(operand, Use::Scrutinee);
            let inner_ty = match &inner {
                Ok(e) => Some(self.resolved(e.ty)),
                Err(p) => p.ty.map(|t| self.resolved(t)),
            };
            if let Some(ty) = inner_ty {
                if ty == Type::BOOL || self.table.is_open_any(ty) {
                    if self.table.is_open_any(ty) {
                        drop(self.table.unify(ty, Type::BOOL));
                    }
                    match inner {
                        Ok(op_expr) => Ok(tir::Expr::new(
                            tir::ExprKind::Unary {
                                op: ast::UnaryOp::Not,
                                operand: Box::new(op_expr),
                            },
                            Type::BOOL,
                            scrutinee.span,
                        )),
                        Err(p) => Err(p),
                    }
                } else {
                    let reported = self.error(DiagnosticKind::Mismatch {
                        want: Expected::Types(vec!["bool".to_string()]),
                        got: self.type_name(self.table.default_open(ty)),
                        at: operand.span,
                        origin: Some(MismatchOrigin::NegatedIs {
                            open: Span::new(operand.span.start(), operand.span.start()),
                            close: Span::new(pattern.span.end(), pattern.span.end()),
                        }),
                        fix: None,
                        optional_unwrap: OptionalUnwrap::None,
                        layers: false,
                        same_iterator_name: false,
                    });
                    return Err(Poisoned::typed(Type::BOOL, reported));
                }
            } else {
                match inner {
                    Ok(_) => unreachable!("checked ok value always has a type"),
                    Err(p) => return Err(Poisoned::typed(Type::BOOL, p.reported)),
                }
            }
        } else {
            self.value_kept(scrutinee, Use::Scrutinee)
        };
        let scrut_expr = match scrut_checked {
            Ok(e) => e,
            Err(p) => return Err(Poisoned::typed(Type::BOOL, p.reported)),
        };
        let scrut_ty = self.resolved(scrut_expr.ty);
        let open = self.table.is_open_var(scrut_ty) && !self.table.is_open_float(scrut_ty);
        if !matchable(scrut_ty) && !open {
            let reported = self.error(DiagnosticKind::CannotMatch {
                ty: self.type_name(self.table.default_open(scrut_ty)),
                at: scrutinee.span,
            });
            return Err(Poisoned::typed(Type::BOOL, reported));
        }
        let tir_pattern = match self.pattern_in_scope(
            pattern,
            Some(scrut_ty),
            Some(scrut_expr.ty),
            "is",
            None,
            None,
            false,
        ) {
            Ok((pat, _)) => pat,
            Err(Some(reported)) => return Err(Poisoned::typed(Type::BOOL, reported)),
            Err(None) => unreachable!("`is_expr` always passes `Some(scrut_ty)`"),
        };
        let resolved_ty = self.table.default_open(self.resolved(scrut_expr.ty));
        if !self.table.is_open_var(resolved_ty) && self.always_matches(resolved_ty, &tir_pattern) {
            let reported = self.error(DiagnosticKind::AlwaysMatches {
                keyword: Unwrap::Is,
                at: pattern.span,
                plain: Plain::No,
            });
            return Err(Poisoned::typed(Type::BOOL, reported));
        }
        Ok(tir::Expr::new(
            tir::ExprKind::Is {
                scrutinee: Box::new(scrut_expr),
                pattern: Box::new(tir_pattern),
            },
            Type::BOOL,
            span,
        ))
    }

    /// `pattern` at a position of type `ty` (`None` is `Error`), its names declared in the
    /// innermost scope as `keyword` binds them; `arm` is the `match` arm it starts, if any.
    /// When it failed, the token of its own error, or `None` at an `Error` position.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards site metadata including allow_bindings without an extra wrapper struct"
    )]
    fn pattern_in_scope(
        &mut self,
        pattern: &ast::Pattern,
        ty: Option<Type>,
        raw_ty: Option<Type>,
        keyword: &'static str,
        arm: Option<&ast::Arm>,
        mutable: Option<Span>,
        allow_bindings: bool,
    ) -> Result<(tir::Pattern, Vec<tir::LocalId>), Option<Reported>> {
        let mut bound = Bound {
            top: pattern.span,
            use_span: pattern.span,
            arm,
            mutable,
            names: FxHashMap::default(),
            order: Vec::new(),
            locals: Vec::new(),
            alternatives: Vec::new(),
            allow_bindings,
        };
        // An `Error` position matches anything; its own error is reported.
        let Some(ty) = ty else {
            self.poison(pattern, keyword, &mut bound);
            return Err(None);
        };
        let pattern = self.pattern(pattern, ty, raw_ty, keyword, &mut bound)?;
        Ok((pattern, bound.locals))
    }

    /// `p` at a position of type `ty`; see `pattern_in_scope`. A failed pattern still declares
    /// its names, poisoned, so the arm's body does not report them.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per pattern form keeps the scrutinee rules in one dispatch"
    )]
    fn pattern(
        &mut self,
        p: &ast::Pattern,
        ty: Type,
        raw_ty: Option<Type>,
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<tir::Pattern, Reported> {
        let pattern = |kind| tir::Pattern { kind, span: p.span };
        let mut ty = self.resolved(ty);
        if let TypeKind::Optional(payload) = ty.kind() {
            return self.optional_pattern(p, ty, payload, raw_ty, keyword, bound);
        }
        let open = self.table.is_open_var(ty) && !self.table.is_open_float(ty);
        let names_only = !matchable(ty) && !open;
        if names_only
            && matches!(
                p.kind,
                ast::PatternKind::None
                    | ast::PatternKind::Literal(_)
                    | ast::PatternKind::Range { .. }
            )
        {
            return Err(self.only_names(ty, p.span));
        }
        match &p.kind {
            ast::PatternKind::Literal(literal) => {
                if open {
                    let target = match literal {
                        ast::Literal::Int { .. } => Type::I64,
                        ast::Literal::Char(_) => Type::CHAR,
                        ast::Literal::Byte(_) => Type::U8,
                        ast::Literal::Bool(_) => Type::BOOL,
                        ast::Literal::Str(_) => Type::STRING,
                    };
                    if self.unify_use(ty, target, bound.use_span).is_ok() {
                        ty = target;
                    } else {
                        if let Some(reported) = self.try_report_use_conflict(
                            bound.use_span,
                            None,
                            raw_ty.or(Some(ty)),
                            target,
                            ty,
                        ) {
                            return Err(reported);
                        }
                        let shown = self.table.default_open(ty);
                        self.table.poison(ty);
                        return Err(self.pattern_mismatch(shown, p.span));
                    }
                }
                self.literal_pattern(literal, p.span, ty, raw_ty, bound.use_span)
                    .map(pattern)
            }
            ast::PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                if open {
                    let target = match (start, end) {
                        (ast::Bound::Literal(ast::Literal::Byte(_)), _)
                        | (_, ast::Bound::Literal(ast::Literal::Byte(_))) => Some(Type::U8),
                        (ast::Bound::Literal(ast::Literal::Int { .. }), _)
                        | (_, ast::Bound::Literal(ast::Literal::Int { .. })) => Some(Type::I64),
                        (ast::Bound::Literal(ast::Literal::Char(_)), _)
                        | (_, ast::Bound::Literal(ast::Literal::Char(_))) => Some(Type::CHAR),
                        _ => None,
                    };
                    if let Some(target) = target {
                        if self.unify_use(ty, target, bound.use_span).is_ok() {
                            ty = target;
                        } else {
                            if let Some(reported) = self.try_report_use_conflict(
                                bound.use_span,
                                None,
                                raw_ty.or(Some(ty)),
                                target,
                                ty,
                            ) {
                                return Err(reported);
                            }
                            let shown = self.table.default_open(ty);
                            self.table.poison(ty);
                            return Err(self.pattern_mismatch(shown, p.span));
                        }
                    } else {
                        ty = self.table.default_open(ty);
                    }
                }
                self.range_pattern(p.span, start, end, *inclusive, ty, (raw_ty, bound.use_span))
                    .map(pattern)
            }
            ast::PatternKind::Or(alternatives) if names_only => {
                let reported = self.only_names(ty, p.span);
                for alternative in alternatives {
                    self.poison(alternative, keyword, bound);
                }
                Err(reported)
            }
            ast::PatternKind::Or(alternatives) => self
                .alternatives(alternatives, ty, raw_ty, keyword, bound)
                .map(pattern),
            ast::PatternKind::Wild => Ok(pattern(tir::PatternKind::Wild)),
            ast::PatternKind::Name(name) => {
                self.name_pattern(name, ty, keyword, bound).map(pattern)
            }
            ast::PatternKind::None => {
                if self.table.is_open_any(ty) {
                    let opt = Type::optional(self.table.fresh(super::infer::Kind::Any, p.span));
                    self.unify_open_pattern(ty, opt, raw_ty, &[], keyword, bound)?;
                    return Ok(pattern(tir::PatternKind::None));
                }
                let shown = self.table.default_open(ty);
                if ty.holds_infer() {
                    self.table.poison(ty);
                }
                let want = self.type_name(shown);
                Err(self.error(DiagnosticKind::PatternMismatch {
                    want,
                    found: "None".to_string(),
                    at: p.span,
                }))
            }
            ast::PatternKind::Variant {
                qualifier,
                name,
                fields,
                parens,
            } => {
                if open && self.table.is_open_any(ty) {
                    if qualifier.is_none() && name.name == Symbol::SOME {
                        let payload = self.table.fresh(super::infer::Kind::Any, p.span);
                        let opt = Type::optional(payload);
                        self.unify_open_pattern(ty, opt, raw_ty, fields, keyword, bound)?;
                        return self.optional_pattern(
                            p,
                            opt,
                            payload,
                            raw_ty.or(Some(ty)),
                            keyword,
                            bound,
                        );
                    }
                    let Some(q) = qualifier else {
                        let reported = self.report_open_use(name.span, ty);
                        for field in fields {
                            self.poison(field, keyword, bound);
                        }
                        return Err(reported);
                    };
                    if let Some(Declared::Known(id)) = self.names.enum_id(q.name) {
                        let count = self.enums[id.0].type_params.len();
                        let args: Vec<Type> = (0..count)
                            .map(|_| self.table.fresh(super::infer::Kind::Any, p.span))
                            .collect();
                        let enum_ty = Type::intern(TypeKind::Enum(id, TypeArgs::intern(&args)));
                        self.unify_open_pattern(ty, enum_ty, raw_ty, fields, keyword, bound)?;
                        let _ = self.check_applied(enum_ty, vec![p.span; count]);
                        ty = enum_ty;
                    } else if let Via::To(through) = self.through(q.name) {
                        let fresh: Vec<Type> = (0..through.params.len())
                            .map(|_| self.table.fresh(super::infer::Kind::Any, p.span))
                            .collect();
                        let resolved = through.ty.subst(&fresh);
                        if let TypeKind::Optional(payload) = resolved.kind() {
                            self.unify_open_pattern(ty, resolved, raw_ty, fields, keyword, bound)?;
                            let _ =
                                self.use_checks(&through.checks, TypeArgs::intern(&fresh), p.span);
                            return self.optional_pattern(
                                p,
                                resolved,
                                payload,
                                raw_ty.or(Some(ty)),
                                keyword,
                                bound,
                            );
                        } else if matches!(resolved.kind(), TypeKind::Enum(..)) {
                            self.unify_open_pattern(ty, resolved, raw_ty, fields, keyword, bound)?;
                            let _ =
                                self.use_checks(&through.checks, TypeArgs::intern(&fresh), p.span);
                            ty = resolved;
                        }
                    } else if q.name == Symbol::OPTION {
                        let payload = self.table.fresh(super::infer::Kind::Any, p.span);
                        let opt = Type::optional(payload);
                        self.unify_open_pattern(ty, opt, raw_ty, fields, keyword, bound)?;
                        return self.optional_pattern(
                            p,
                            opt,
                            payload,
                            raw_ty.or(Some(ty)),
                            keyword,
                            bound,
                        );
                    }
                } else if open {
                    let shown = self.table.default_open(ty);
                    self.table.poison(ty);
                    ty = shown;
                }
                let kind = if names_only {
                    // A poisoned name, or an alias that is `Error`, gives no error beside the
                    // first one.
                    let poison = match qualifier {
                        None => self.use_poison(name.name, name.span),
                        Some(q) => matches!(self.through(q.name), Via::Error)
                            .then(|| self.failed_alias_token(q.span)),
                    };
                    Err(poison.unwrap_or_else(|| self.only_names(ty, p.span)))
                } else {
                    self.variant_pattern(
                        p.span,
                        ty,
                        raw_ty,
                        bound.use_span,
                        qualifier.as_ref(),
                        name,
                        fields,
                        *parens,
                    )
                };
                let (enum_id, variant, types) = match kind {
                    Ok(kind) => kind,
                    Err(reported) => {
                        for field in fields {
                            self.poison(field, keyword, bound);
                        }
                        return Err(reported);
                    }
                };
                let raw_enum_args = raw_ty
                    .or(Some(ty))
                    .and_then(|t| self.table.peel_enum_raw(t))
                    .filter(|&(id, _)| id.0 == enum_id)
                    .map(|(_, args)| args);
                // Every field is checked, so the names after a failed one are still bound.
                let fields: Vec<_> = fields
                    .iter()
                    .zip(&types)
                    .enumerate()
                    .map(|(i, (field, &ty))| {
                        if let Some(ty) = ty {
                            let raw_field = raw_enum_args.and_then(|args| {
                                self.enums[enum_id].variants[variant].fields[i]
                                    .map(|decl_ty| decl_ty.subst(args.get()))
                                    .filter(|t| t.holds_infer())
                            });
                            self.pattern(field, ty, raw_field, keyword, bound)
                        } else {
                            // An `Error` field matches anything; its declaration's error is
                            // reported.
                            self.poison(field, keyword, bound);
                            Err(self.proof(field.span)) // proof: declaration
                        }
                    })
                    .collect();
                Ok(pattern(tir::PatternKind::Variant {
                    variant,
                    fields: fields.into_iter().collect::<Result<_, _>>()?,
                }))
            }
        }
    }

    /// Unifies an open `Any` pattern scrutinee `ty` with a fresh `target`. On conflict, reports
    /// the use conflict and poisons `fields`.
    fn unify_open_pattern(
        &mut self,
        ty: Type,
        target: Type,
        raw_ty: Option<Type>,
        fields: &[ast::Pattern],
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<(), Reported> {
        if self.unify_use(ty, target, bound.use_span).is_ok() {
            return Ok(());
        }
        let reported = self
            .try_report_use_conflict(bound.use_span, None, raw_ty.or(Some(ty)), target, ty)
            .unwrap_or_else(|| self.proof(bound.use_span));
        for field in fields {
            self.poison(field, keyword, bound);
        }
        Err(reported)
    }

    /// `p` at a position of the optional type `ty`, whose payload is `payload`. `Some(p)` and
    /// `None` match the optional itself, a variant, literal or range pattern matches the value
    /// inside, each alternative of an `|` takes this rule, and a name or `_` covers the whole
    /// optional. See `pattern`.
    fn optional_pattern(
        &mut self,
        p: &ast::Pattern,
        ty: Type,
        payload: Type,
        raw_ty: Option<Type>,
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<tir::Pattern, Reported> {
        let pattern = |kind| tir::Pattern { kind, span: p.span };
        let some = |inner: Result<_, _>| Ok(pattern(tir::PatternKind::Some(Box::new(inner?))));
        let raw_payload = raw_ty.and_then(|t| self.table.peel_optional_raw(t));
        match &p.kind {
            ast::PatternKind::Wild => Ok(pattern(tir::PatternKind::Wild)),
            ast::PatternKind::None => Ok(pattern(tir::PatternKind::None)),
            ast::PatternKind::Name(name) if variant_inside(&self.enums, payload, name.name) => {
                some(self.pattern(p, payload, raw_payload, keyword, bound))
            }
            ast::PatternKind::Name(name) if name.name == Symbol::SOME => {
                Err(self.error(DiagnosticKind::VariantForm {
                    path: "Some".to_string(),
                    payload: true,
                    held: false,
                    at: name.span,
                }))
            }
            ast::PatternKind::Name(name) => {
                self.name_pattern(name, ty, keyword, bound).map(pattern)
            }
            ast::PatternKind::Or(alternatives) => self
                .alternatives(alternatives, ty, raw_ty, keyword, bound)
                .map(pattern),
            ast::PatternKind::Variant {
                qualifier,
                name,
                fields,
                parens,
            } if qualifier
                .as_ref()
                .map_or(name.name == Symbol::SOME, |q| self.names_option(q.name)) =>
            {
                let payload = if let Some(q) = qualifier {
                    match self.match_option_qualifier(q, name, p.span, ty, raw_ty, bound.use_span) {
                        Ok(settled) => crate::types::expect_optional(settled),
                        Err(reported) => {
                            self.poison(p, keyword, bound);
                            return Err(reported);
                        }
                    }
                } else {
                    payload
                };
                if name.name == Symbol::SOME {
                    let kind = match (parens, &fields[..]) {
                        (Some(_), [field]) => {
                            return some(self.pattern(field, payload, raw_payload, keyword, bound));
                        }
                        (None, _) => DiagnosticKind::VariantForm {
                            path: written(qualifier.as_ref(), name),
                            payload: true,
                            held: false,
                            at: name.span,
                        },
                        (Some(_), _) => DiagnosticKind::SubpatternCount {
                            variant: name.name.to_string(),
                            fields: 1,
                            found: fields.len(),
                            at: p.span,
                        },
                    };
                    let reported = self.error(kind);
                    self.poison(p, keyword, bound);
                    Err(reported)
                } else {
                    let Some(q) = qualifier else {
                        unreachable!("an unqualified option pattern should be `Some`");
                    };
                    if name.name == Symbol::NONE {
                        let Some(parens) = parens else {
                            return Ok(pattern(tir::PatternKind::None));
                        };
                        let reported = self.error(DiagnosticKind::VariantForm {
                            path: written(Some(q), name),
                            payload: false,
                            held: !fields.is_empty() || self.comment_in(&[parens.range()]),
                            at: *parens,
                        });
                        self.poison(p, keyword, bound);
                        Err(reported)
                    } else {
                        let variants =
                            [("None", Definition::Variant), ("Some", Definition::Variant)];
                        let reported = self.error(DiagnosticKind::UnknownVariant {
                            enum_name: q.name.to_string(),
                            name: name.name.to_string(),
                            at: name.span,
                            suggestion: suggestion(name.name.as_str(), variants),
                        });
                        self.poison(p, keyword, bound);
                        Err(reported)
                    }
                }
            }
            ast::PatternKind::Variant { .. }
            | ast::PatternKind::Literal(_)
            | ast::PatternKind::Range { .. } => {
                some(self.pattern(p, payload, raw_payload, keyword, bound))
            }
        }
    }

    /// Checks an `Option` or optional-alias qualifier `q` against the optional scrutinee `ty`.
    /// When `ty` holds an inference variable, it unifies open arguments and runs alias checks.
    /// Returns the settled optional type, or reports a conflict or pattern mismatch.
    fn match_option_qualifier(
        &mut self,
        q: &ast::Ident,
        name: &ast::Ident,
        span: Span,
        ty: Type,
        raw_ty: Option<Type>,
        use_span: Span,
    ) -> Result<Type, Reported> {
        if q.name == Symbol::OPTION {
            return Ok(ty);
        }
        let Via::To(through) = self.through(q.name) else {
            unreachable!("`names_option` should accept only `Option` or an optional alias");
        };
        if let Some(settled) = self.unify_alias_qualifier(&through, ty, raw_ty, span, use_span)? {
            return Ok(settled);
        }
        if !ty.holds_infer()
            && through.params.is_empty()
            && raw_ty.is_some_and(Type::holds_infer)
            && let Some(reported) =
                self.try_report_use_conflict(use_span, None, raw_ty, through.ty, ty)
        {
            return Err(reported);
        }
        let shown = self.table.default_open(ty);
        if ty.holds_infer() {
            self.table.poison(ty);
        }
        let want = self.type_name(shown);
        Err(self.error(DiagnosticKind::PatternMismatch {
            want,
            found: written(Some(q), name),
            at: span,
        }))
    }

    /// Matches a resolved alias qualifier `through` against `ty`, settling open inference
    /// variables when `ty` holds any. Returns `Ok(Some(settled))` on match, `Ok(None)` on
    /// mismatch without a use conflict, or `Err(reported)` after reporting a use conflict.
    fn unify_alias_qualifier(
        &mut self,
        through: &Through,
        ty: Type,
        raw_ty: Option<Type>,
        span: Span,
        use_span: Span,
    ) -> Result<Option<Type>, Reported> {
        let ty = self.resolved(ty);
        if type_meets(through.params.len(), through.ty, ty) {
            return Ok(Some(ty));
        }
        if !ty.holds_infer() {
            return Ok(None);
        }
        let fresh: Vec<Type> = (0..through.params.len())
            .map(|_| self.table.fresh(super::infer::Kind::Any, span))
            .collect();
        let resolved = through.ty.subst(&fresh);
        if self.unify_use(ty, resolved, use_span).is_ok() {
            let _ = self.use_checks(&through.checks, TypeArgs::intern(&fresh), span);
            return Ok(Some(self.resolved(ty)));
        }
        if let Some(reported) =
            self.try_report_use_conflict(use_span, None, raw_ty.or(Some(ty)), resolved, ty)
        {
            return Err(reported);
        }
        Ok(None)
    }

    /// The name pattern `name` at a position of type `ty`: a variant of `ty`'s enum, else a
    /// binding, unless it is a constant or an upper-case name, which `ty` has no variant of. Such
    /// a name that is poisoned gives no error and hides any outer local of that name.
    #[expect(
        clippy::too_many_lines,
        reason = "handles variant lookup, binding rejection in `is`, and upper-case diagnostics in one flow"
    )]
    fn name_pattern(
        &mut self,
        name: &ast::Ident,
        ty: Type,
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<tir::PatternKind, Reported> {
        let text = name.name.as_str();
        let enum_id = match ty.kind() {
            TypeKind::Enum(id, _) => Some(id.0),
            _ => None,
        };
        if let Some(id) = enum_id
            && let Some(&variant) = self.enums[id].index.get(&name.name)
        {
            if self.enums[id].variants[variant].fields.is_empty() {
                return Ok(tir::PatternKind::Variant {
                    variant,
                    fields: Vec::new(),
                });
            }
            return Err(self.error(DiagnosticKind::VariantForm {
                path: text.to_string(),
                payload: true,
                held: false,
                at: name.span,
            }));
        }
        if !bound.allow_bindings {
            let suggest_enum = enum_id.or_else(|| {
                if let TypeKind::Optional(inner) = ty.kind()
                    && let TypeKind::Enum(id, _) = self.resolved(inner).kind()
                {
                    Some(id.0)
                } else {
                    None
                }
            });
            let hint = suggest_enum.and_then(|id| {
                let variants = self.enums[id]
                    .variants
                    .iter()
                    .map(|v| (v.name.name.as_str(), Definition::Variant));
                suggestion(text, variants)
            });
            return Err(self.error(DiagnosticKind::BindingInIs {
                name: text.to_string(),
                at: name.span,
                suggestion: hint,
            }));
        }
        let answer = self.meaning(name.name, names::Site::new(Position::Pattern, false));
        // A lowercase binding in the prelude never resolves to a user constant.
        let check_item = !name.span.in_prelude() || text.starts_with(char::is_uppercase);
        // A name the prelude takes is a binding, which `declare` reports.
        if check_item && !matches!(answer, Resolved::PreludeVariant) {
            // A poisoned name gives no error.
            if let Resolved::Poisoned(_, reported) = answer {
                self.hide_local(name);
                return Err(self.poison_token(reported, name.span));
            }
            if matches!(answer, Resolved::Constant(_)) {
                let candidates =
                    iter::once("n".to_string()).chain((2..).map(|n: u32| format!("n{n}")));
                // Bound in one alternative of an `|`, the name would be missing from the others.
                let guard = if bound.arm.is_some_and(|arm| has_or(&arm.pattern)) {
                    Some(GuardHelp::InWords)
                } else {
                    self.guard_help(bound, candidates).map(|(fresh, own)| {
                        GuardHelp::Rewritten(format!("{fresh} if {fresh} == {text}{own}"))
                    })
                };
                return Err(self.error(DiagnosticKind::ConstantInPattern {
                    name: text.to_string(),
                    at: name.span,
                    guard,
                }));
            }
            if text.starts_with(char::is_uppercase) {
                if self.table.is_open_any(ty) {
                    return Err(self.report_open_use(name.span, ty));
                }
                let kind = if let Some(id) = enum_id {
                    let info = &self.enums[id];
                    let variants = info
                        .variants
                        .iter()
                        .map(|v| (v.name.name.as_str(), Definition::Variant));
                    DiagnosticKind::UnknownVariant {
                        enum_name: info.name.name.to_string(),
                        name: text.to_string(),
                        at: name.span,
                        suggestion: suggestion(text, variants),
                    }
                } else {
                    // Read as the binding the fix makes it, so the body does not cascade. The
                    // name is not checked as a binding's: this error is the one it gets.
                    let (kind, mutable) = bound.binding_kind(keyword);
                    if let Entry::Vacant(entry) = bound.names.entry(name.name) {
                        let local = self.insert_local(name, None, kind, mutable);
                        entry.insert((name.span, local));
                        bound.order.push(name.name);
                        bound.locals.push(local);
                    }
                    // A name that is not a variant here starts with an upper-case letter.
                    let mut lower = text.to_string();
                    if let Some(first) = text.chars().next() {
                        lower.replace_range(..first.len_utf8(), &first.to_lowercase().to_string());
                    }
                    // Another keyword is no binding, so the fix would not parse. `true` and `false`
                    // are patterns: `True` on a `bool` is likely one of them.
                    let lower = match lexer::keyword(&lower) {
                        None | Some(TokenKind::True | TokenKind::False) => {
                            LowerName::Binding(lower)
                        }
                        Some(TokenKind::Reserved(_)) => LowerName::Reserved(lower),
                        Some(_) => LowerName::Keyword(lower),
                    };
                    DiagnosticKind::NotVariantHere {
                        name: text.to_string(),
                        lower,
                        at: name.span,
                    }
                };
                return Err(self.error(kind));
            }
        }
        self.bind(name, Some(ty), keyword, bound)
            .map(tir::PatternKind::Bind)
    }

    /// The literal `literal`, at `at`, at a position of type `ty`, which takes more than names:
    /// an integer at `i64` or `u8`, else a literal of the position's own type.
    fn literal_pattern(
        &mut self,
        literal: &ast::Literal,
        at: Span,
        ty: Type,
        raw_ty: Option<Type>,
        use_span: Span,
    ) -> Result<tir::PatternKind, Reported> {
        match (literal, ty) {
            (
                &ast::Literal::Int {
                    magnitude,
                    text,
                    negative,
                },
                ty,
            ) if ty.is_int() => {
                let value = self.int_value(magnitude, text, negative, ty)?;
                Ok(tir::PatternKind::Range {
                    lo: value,
                    hi: value,
                })
            }
            (&ast::Literal::Char(c), Type::CHAR) => {
                let value = i128::from(u32::from(c));
                Ok(tir::PatternKind::Range {
                    lo: value,
                    hi: value,
                })
            }
            (&ast::Literal::Byte(b), Type::U8) => {
                let value = i128::from(b);
                Ok(tir::PatternKind::Range {
                    lo: value,
                    hi: value,
                })
            }
            (&ast::Literal::Bool(value), Type::BOOL) => Ok(tir::PatternKind::Bool(value)),
            (ast::Literal::Str(text), Type::STRING) => {
                Ok(tir::PatternKind::Str(Arc::from(text.as_str())))
            }
            _ => {
                let lit_ty = match literal {
                    ast::Literal::Int { .. } => Type::I64,
                    ast::Literal::Char(_) => Type::CHAR,
                    ast::Literal::Byte(_) => Type::U8,
                    ast::Literal::Bool(_) => Type::BOOL,
                    ast::Literal::Str(_) => Type::STRING,
                };
                if let Some(reported) =
                    self.try_report_use_conflict(use_span, None, raw_ty, lit_ty, ty)
                {
                    return Err(reported);
                }
                Err(self.pattern_mismatch(ty, at))
            }
        }
    }

    /// The integer `magnitude`, its digits at `text` after the `-` at `negative`, at a position of
    /// integer type `ty`; returns the error token when `ty` cannot hold it.
    fn int_value(
        &mut self,
        magnitude: Option<u64>,
        text: Span,
        negative: Option<Span>,
        ty: Type,
    ) -> Result<i128, Reported> {
        let int = ty
            .int_type()
            .expect("pattern int_value should receive an integer type");
        let whole = negative.unwrap_or(text).to(text);
        let Some(value) = ast::signed_int(magnitude, negative) else {
            return Err(self.report_integer_too_large(whole, text, negative, None));
        };
        if negative.is_some() && !int.is_signed() {
            return Err(self.error(DiagnosticKind::NegatedU8 {
                ty: int.name(),
                max: int.max(),
                at: whole,
                help: NegatedHelp::Range,
                use_at: None,
            }));
        }
        if !int.contains(value) {
            let extra_help = Self::integer_fit_help(
                self.source.text(text),
                int,
                value,
                negative.is_some(),
                true,
            );
            return Err(self.error(DiagnosticKind::IntegerDoesNotFit {
                text: self.literal_text(text, negative),
                ty: int.name(),
                min: int.min(),
                max: int.max(),
                signed: int.is_signed(),
                at: whole,
                use_at: None,
                extra_help,
            }));
        }
        Ok(value)
    }

    /// The range `start..end`, or `start..=end` when `inclusive`, at `at`, at a position of
    /// type `ty`, which takes more than names: two literals of `ty`, which is `i64`, `u8` or
    /// `char`, with at least one value between them. It becomes the inclusive range.
    #[expect(
        clippy::too_many_lines,
        reason = "handles bound validation, mixed byte/int ranges, and conflict type selection together"
    )]
    fn range_pattern(
        &mut self,
        at: Span,
        start: &ast::Bound,
        end: &ast::Bound,
        inclusive: bool,
        ty: Type,
        (raw_ty, use_span): (Option<Type>, Span),
    ) -> Result<tir::PatternKind, Reported> {
        let mut named = None;
        for bound in [start, end] {
            let ast::Bound::Name(name) = bound else {
                continue;
            };
            if let Some(reported) = self.use_poison(name.name, name.span) {
                named.get_or_insert(reported);
            } else {
                // `n == LIMIT` would test one value, not the range, so the help would mislead.
                let kind = if self.names.constant(name.name).is_some() {
                    DiagnosticKind::ConstantInPattern {
                        name: name.name.to_string(),
                        at: name.span,
                        guard: None,
                    }
                } else {
                    DiagnosticKind::Expected {
                        what: "a literal".to_string(),
                        found: format!("`{}`", name.name),
                        at: name.span,
                    }
                };
                let reported = self.error(kind);
                named.get_or_insert(reported);
            }
        }
        let (ast::Bound::Literal(lo), ast::Bound::Literal(hi)) = (start, end) else {
            return Err(named.expect("a bound that is a name should be reported or poisoned"));
        };
        let text = |literal: &ast::Literal| {
            matches!(literal, ast::Literal::Str(_) | ast::Literal::Bool(_))
        };
        if !(ty.is_int() || ty == Type::CHAR) || text(lo) || text(hi) {
            return Err(self.error(DiagnosticKind::BadRange {
                form: BadRange::Type,
                at,
            }));
        }
        let (lo, hi) = match (lo, hi, ty) {
            (
                &ast::Literal::Int {
                    magnitude: lo,
                    text: lo_text,
                    negative: lo_negative,
                },
                &ast::Literal::Int {
                    magnitude: hi,
                    text: hi_text,
                    negative: hi_negative,
                },
                ty,
            ) if ty.is_int() => {
                // Both bounds are checked, so each one that `ty` cannot hold is reported.
                let lo = self.int_value(lo, lo_text, lo_negative, ty);
                let hi = self.int_value(hi, hi_text, hi_negative, ty);
                (lo?, hi?)
            }
            (&ast::Literal::Char(lo), &ast::Literal::Char(hi), Type::CHAR) => {
                (i128::from(u32::from(lo)), i128::from(u32::from(hi)))
            }
            (&ast::Literal::Byte(lo), &ast::Literal::Byte(hi), Type::U8) => {
                (i128::from(lo), i128::from(hi))
            }
            (
                &ast::Literal::Byte(lo),
                &ast::Literal::Int {
                    magnitude: hi,
                    text: hi_text,
                    negative: hi_negative,
                },
                Type::U8,
            ) => (
                i128::from(lo),
                self.int_value(hi, hi_text, hi_negative, ty)?,
            ),
            (
                &ast::Literal::Int {
                    magnitude: lo,
                    text: lo_text,
                    negative: lo_negative,
                },
                &ast::Literal::Byte(hi),
                Type::U8,
            ) => (
                self.int_value(lo, lo_text, lo_negative, ty)?,
                i128::from(hi),
            ),
            _ => {
                let bound_ty = |lit: &ast::Literal| match lit {
                    ast::Literal::Byte(_) => Type::U8,
                    ast::Literal::Char(_) => Type::CHAR,
                    ast::Literal::Int { .. } => Type::I64,
                    ast::Literal::Bool(_) => Type::BOOL,
                    ast::Literal::Str(_) => Type::STRING,
                };
                let (lo_ty, hi_ty) = (bound_ty(lo), bound_ty(hi));
                let range_ty = if lo_ty != ty && hi_ty != ty {
                    if lo_ty == Type::U8 || hi_ty == Type::U8 {
                        Type::U8
                    } else {
                        lo_ty
                    }
                } else if lo_ty != ty {
                    lo_ty
                } else {
                    hi_ty
                };
                if let Some(reported) =
                    self.try_report_use_conflict(use_span, None, raw_ty, range_ty, ty)
                {
                    return Err(reported);
                }
                return Err(self.pattern_mismatch(ty, at));
            }
        };
        if lo > hi || (lo == hi && !inclusive) {
            return Err(self.error(DiagnosticKind::BadRange {
                form: BadRange::Empty,
                at,
            }));
        }
        // Not empty, so `hi - 1` cannot overflow.
        let hi = match (inclusive, ty) {
            (true, _) => hi,
            // One below `'\u{E000}'` is a surrogate, which no `char` is.
            (false, Type::CHAR) if hi == 0xE000 => 0xD7FF,
            (false, _) => hi - 1,
        };
        Ok(tir::PatternKind::Range { lo, hi })
    }

    /// "expected a pattern for `ty`", for the pattern at `at` as written.
    fn pattern_mismatch(&mut self, ty: Type, at: Span) -> Reported {
        let want = self.type_name(ty);
        self.error(DiagnosticKind::PatternMismatch {
            want,
            found: self.source.text(at).to_string(),
            at,
        })
    }

    /// The alternatives of an `|` at a position of type `ty`, which takes more than names. Each
    /// binds the names of the first, with the same types, so each name is one local, which
    /// every alternative binds. A name of the first that an alternative lacks is reported there;
    /// a name only later alternatives bind is reported once, at the first.
    fn alternatives(
        &mut self,
        alternatives: &[ast::Pattern],
        ty: Type,
        raw_ty: Option<Type>,
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<tir::PatternKind, Reported> {
        let mark = bound.order.len();
        let outer_span = bound.use_span;
        bound.use_span = alternatives[0].span;
        let first = self.pattern(&alternatives[0], ty, raw_ty, keyword, bound);
        let named: Vec<_> = bound
            .order
            .drain(mark..)
            .map(|name| {
                let entry = bound.names.remove(&name);
                (name, entry.expect("a name in `order` should be in `names`"))
            })
            .collect();
        bound.alternatives.push(Alternatives {
            first: named
                .iter()
                .map(|&(name, (_, local))| (name, local))
                .collect(),
            extra: None,
        });
        let mut checked = vec![first];
        // The token of the first name that the alternatives do not agree on.
        let mut lacks = None;
        // The names only a later alternative binds, each reported once, at the first.
        let mut later_only = FxHashSet::default();
        for alternative in &alternatives[1..] {
            bound.use_span = alternative.span;
            checked.push(self.pattern(alternative, ty, raw_ty, keyword, bound));
            let here: FxHashSet<_> = bound.order.drain(mark..).collect();
            for name in &here {
                bound.names.remove(name);
            }
            let extra = bound
                .alternatives
                .last_mut()
                .and_then(|alternatives| alternatives.extra.take());
            let missing = named.iter().find(|(name, _)| !here.contains(name));
            let lacking = match (missing, extra) {
                (Some(&(name, _)), _) => Some((name, alternative.span)),
                // A name reported at the first already gave its token.
                (None, Some(name)) => later_only
                    .insert(name)
                    .then_some((name, alternatives[0].span)),
                (None, None) => None,
            };
            if let Some((name, at)) = lacking {
                let reported = self.error(DiagnosticKind::AlternativeBindings {
                    name: name.to_string(),
                    at,
                });
                lacks.get_or_insert(reported);
            }
        }
        bound.use_span = outer_span;
        bound.alternatives.pop();
        // From here on the `|` binds what its first alternative does.
        for (name, entry) in named {
            bound.names.insert(name, entry);
            bound.order.push(name);
        }
        let checked: Result<Vec<_>, _> = checked.into_iter().collect();
        if let Some(reported) = lacks {
            return Err(reported);
        }
        Ok(tir::PatternKind::Or(checked?))
    }

    /// For a guard a help suggests in place of what the pattern `bound` checks cannot test: the
    /// first of `candidates` that no word of the `match` arm uses, a name to bind, and the arm's
    /// own guard as the suffix ` && <guard>`, empty without one. `None` outside a `match` arm.
    fn guard_help(
        &self,
        bound: &Bound<'_>,
        mut candidates: impl Iterator<Item = String>,
    ) -> Option<(String, String)> {
        let arm = bound.arm?;
        let source = self.source;
        let read = iter::once(arm.pattern.span)
            .chain(arm.guard.iter().map(|guard| guard.span))
            .chain([arm.body.span]);
        let words: FxHashSet<_> = read
            .flat_map(|span| {
                source
                    .text(span)
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            })
            .collect();
        let fresh = candidates
            .find(|candidate| !words.contains(candidate.as_str()))
            .expect("some numbered name should be free");
        let own = match &arm.guard {
            None => String::new(),
            // `&&` binds tighter than `||`, which the guard's own text would then lose.
            Some(
                guard @ ast::Expr {
                    kind:
                        ast::ExprKind::Binary {
                            op: ast::BinaryOp::Or,
                            ..
                        },
                    ..
                },
            ) => format!(" && ({})", source.text(guard.span)),
            Some(guard) => format!(" && {}", source.text(guard.span)),
        };
        Some((fresh, own))
    }

    /// The variant that `qualifier.name(fields)` (`parens` is `None` without parentheses)
    /// names at a position of type `ty`, an enum or a type `==` compares, and its field types;
    /// the token of its error when it was reported, or of the poison when the name is poisoned.
    #[expect(
        clippy::too_many_arguments,
        reason = "checks one variant pattern with its scrutinee raw type and use span"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "checks qualifier, enum match, variant lookup, and payload arity in one pass"
    )]
    fn variant_pattern(
        &mut self,
        span: Span,
        ty: Type,
        raw_ty: Option<Type>,
        use_span: Span,
        qualifier: Option<&ast::Ident>,
        name: &ast::Ident,
        fields: &[ast::Pattern],
        parens: Option<Span>,
    ) -> Result<(usize, usize, Vec<Option<Type>>), Reported> {
        // A poisoned name gives no error, unless `ty` has a variant of that name.
        if qualifier.is_none()
            && !variant_inside(&self.enums, ty, name.name)
            && let Some(reported) = self.use_poison(name.name, name.span)
        {
            return Err(reported);
        }
        let path = written(qualifier, name);
        // A qualifier names an enum, whatever arguments `ty` gives it, as an enum path does in
        // an expression; any other type it names is resolved for its own errors, and fits no
        // enum.
        let mut ty = ty;
        let fits = match qualifier {
            None => true,
            Some(q) if let Some(Declared::Known(named)) = self.names.enum_id(q.name) => {
                matches!(ty.kind(), TypeKind::Enum(id, _) if id == named)
            }
            Some(q) => match self.through(q.name) {
                // An alias of an enum is the type that it names, whose fixed arguments hold.
                Via::To(through) if matches!(through.ty.kind(), TypeKind::Enum(..)) => {
                    if let Some(settled) =
                        self.unify_alias_qualifier(&through, ty, raw_ty, span, use_span)?
                    {
                        ty = settled;
                        true
                    } else {
                        false
                    }
                }
                Via::Error => return Err(self.failed_alias_token(q.span)),
                _ => {
                    self.resolve(&ast::TypeExpr {
                        kind: ast::TypeKind::Name(q.name),
                        optional: 0,
                        span: q.span,
                        bare: q.span,
                    })?;
                    false
                }
            },
        };
        let (id, args) = match ty.kind() {
            TypeKind::Enum(id, args) if fits => (id.0, args),
            _ => {
                if let Some(q) = qualifier
                    && let Some(enum_ty) =
                        self.qualifier_conflict_type(q, name, fields, parens, raw_ty)
                    && let Some(reported) =
                        self.try_report_use_conflict(use_span, None, raw_ty, enum_ty, ty)
                {
                    return Err(reported);
                }
                let shown = self.table.default_open(ty);
                if ty.holds_infer() {
                    self.table.poison(ty);
                }
                let want = self.type_name(shown);
                return Err(self.error(DiagnosticKind::PatternMismatch {
                    want,
                    found: path,
                    at: span,
                }));
            }
        };
        let info = &self.enums[id];
        let Some(&variant) = info.index.get(&name.name) else {
            let variants = info
                .variants
                .iter()
                .map(|v| (v.name.name.as_str(), Definition::Variant));
            let kind = DiagnosticKind::UnknownVariant {
                // As written: an alias of the enum names itself.
                enum_name: qualifier.map_or(info.name.name, |q| q.name).to_string(),
                name: name.name.to_string(),
                at: name.span,
                suggestion: suggestion(name.name.as_str(), variants),
            };
            return Err(self.error(kind));
        };
        // Counted, not cloned: a wide variant's malformed patterns must not each copy its fields.
        let count = info.variants[variant].fields.len();
        let kind = match parens {
            None if count != 0 => DiagnosticKind::VariantForm {
                path,
                payload: true,
                held: false,
                at: name.span,
            },
            // The fix deletes the parentheses, so what they hold (even a comment) makes it unsafe.
            Some(parens) if count == 0 => DiagnosticKind::VariantForm {
                path,
                payload: false,
                held: !fields.is_empty() || self.comment_in(&[parens.range()]),
                at: parens,
            },
            _ if fields.len() != count => DiagnosticKind::SubpatternCount {
                variant: name.name.to_string(),
                fields: count,
                found: fields.len(),
                at: span,
            },
            _ => {
                let fields = &info.variants[variant].fields;
                let fields = fields
                    .iter()
                    .map(|ty| ty.and_then(|ty| self.subst_open(ty, args.get())));
                return Ok((id, variant, fields.collect()));
            }
        };
        Err(self.error(kind))
    }

    /// Infers the concrete enum type of a qualified variant pattern for use-conflict reporting
    /// when it disagrees with `raw_ty`. Handles non-generic enums, type aliases, and generic enums.
    fn qualifier_conflict_type(
        &mut self,
        q: &ast::Ident,
        name: &ast::Ident,
        fields: &[ast::Pattern],
        parens: Option<Span>,
        raw_ty: Option<Type>,
    ) -> Option<Type> {
        let (enum_id, param_count, alias_ty) =
            if let Some(Declared::Known(named)) = self.names.enum_id(q.name) {
                (named, self.enums[named.0].type_params.len(), None)
            } else if let Via::To(through) = self.through(q.name)
                && let TypeKind::Enum(named, _) = through.ty.kind()
            {
                (named, through.params.len(), Some(through.ty))
            } else {
                return None;
            };
        if param_count == 0 {
            return Some(
                alias_ty.unwrap_or_else(|| Type::intern(TypeKind::Enum(enum_id, TypeArgs::NONE))),
            );
        }
        if !raw_ty.is_some_and(Type::holds_infer) {
            return None;
        }
        let &variant = self.enums[enum_id.0].index.get(&name.name)?;
        let field_count = self.enums[enum_id.0].variants[variant].fields.len();
        if fields.len() != field_count || parens.is_some() != (field_count != 0) {
            return None;
        }
        // Speculatively match payload subpatterns to settle the generic enum's type arguments.
        let concrete = self.speculate(|c| {
            c.body.state.scopes.push(FxHashMap::default());
            let fresh: Vec<Type> = (0..param_count)
                .map(|_| c.table.fresh(super::infer::Kind::Any, q.span))
                .collect();
            let enum_ty = match alias_ty {
                Some(base_ty) => base_ty.subst(&fresh),
                None => Type::intern(TypeKind::Enum(enum_id, TypeArgs::intern(&fresh))),
            };
            let (_, args) = crate::types::nominal_of(enum_ty);
            let mut scratch = Bound {
                top: q.span,
                use_span: q.span,
                arm: None,
                mutable: None,
                names: FxHashMap::default(),
                order: Vec::new(),
                locals: Vec::new(),
                alternatives: Vec::new(),
                allow_bindings: true,
            };
            for (i, field) in fields.iter().enumerate() {
                if let Some(decl_ty) = c.enums[enum_id.0].variants[variant].fields[i]
                    && let Some(field_ty) = c.subst(decl_ty, args.get())
                {
                    drop(c.pattern(field, field_ty, None, "match", &mut scratch));
                }
            }
            let concrete = c.table.default_open(enum_ty);
            c.body.state.scopes.pop();
            concrete
        });
        Some(concrete)
    }

    /// "a `ty` position takes only a name or `_`", at `at`.
    fn only_names(&mut self, ty: Type, at: Span) -> Reported {
        let shown = self.table.default_open(ty);
        if self.table.is_open_float(ty) {
            self.table.poison(ty);
        }
        let ty = self.type_name(shown);
        self.error(DiagnosticKind::OnlyNamePosition { ty, at })
    }

    /// Declares `name`, of type `ty`, as `keyword` binds it, unless this pattern binds it
    /// already, which is reported. In a later alternative of an `|`, it is the first
    /// alternative's local, which must have the same type; a name the first lacks is recorded,
    /// and declared as `Error`.
    fn bind(
        &mut self,
        name: &ast::Ident,
        ty: Option<Type>,
        keyword: &'static str,
        bound: &mut Bound<'_>,
    ) -> Result<tir::LocalId, Reported> {
        if let Some(&(first, _)) = bound.names.get(&name.name) {
            let written = name.name.as_str();
            let next = match written.as_bytes() {
                &[c @ b'a'..=b'y'] => Some(char::from(c + 1).to_string()),
                _ => None,
            };
            let candidates = next
                .into_iter()
                .chain((2..).map(|n: u32| format!("{written}{n}")));
            // Renamed in one alternative of an `|`, the name would be missing from the others.
            let guard = if bound.arm.is_some_and(|arm| has_or(&arm.pattern)) {
                Some(GuardHelp::InWords)
            } else {
                self.guard_help(bound, candidates).map(|(fresh, own)| {
                    let pattern = self.source.text(bound.top);
                    let start = name.span.start() - bound.top.start();
                    let end = name.span.end() - bound.top.start();
                    GuardHelp::Rewritten(format!(
                        "{}{fresh}{} if {written} == {fresh}{own}",
                        &pattern[..start],
                        &pattern[end..]
                    ))
                })
            };
            return Err(self.error(DiagnosticKind::BoundTwice {
                name: name.name.to_string(),
                at: name.span,
                first,
                guard,
            }));
        }
        let (kind, mutable) = bound.binding_kind(keyword);
        // A later alternative binds the first's local; its type must agree, but the name is
        // bound either way, so no alternative is reported as lacking it.
        let mut misfit = None;
        let local = if let Some(alternatives) = bound.alternatives.last_mut() {
            if let Some(&local) = alternatives.first.get(&name.name) {
                let earlier = self.lookup(name.name).map(|b| {
                    b.also.push(name.span);
                    (b.ty, b.span)
                });
                let earlier = earlier.map(|(ty, at)| (ty.map(|ty| self.resolve_local(ty)), at));
                if let (Some((Some(want), earlier)), Some(got)) = (earlier, ty)
                    && let got = self.resolve_local(got)
                    && want != got
                    && self.unify_use(got, want, name.span).is_err()
                {
                    if want.holds_infer() {
                        self.table.poison(want);
                    }
                    if got.holds_infer() {
                        self.table.poison(got);
                    }
                    let (want_ty, got_ty) =
                        (self.table.default_open(want), self.table.default_open(got));
                    let (want, got) = (self.type_name(want_ty), self.type_name(got_ty));
                    let same_iterator_name = self.same_iterator_name(want_ty, got_ty, &want, &got);
                    misfit = Some(self.error(DiagnosticKind::Mismatch {
                        want: Expected::Types(vec![want]),
                        got,
                        at: name.span,
                        origin: Some(MismatchOrigin::Alternative {
                            name: name.name.to_string(),
                            at: earlier,
                        }),
                        fix: None,
                        optional_unwrap: OptionalUnwrap::None,
                        layers: false,
                        same_iterator_name,
                    }));
                }
                local
            } else {
                alternatives.extra.get_or_insert(name.name);
                self.declare(name, None, kind, mutable)
            }
        } else {
            let local = self.declare(name, ty, kind, mutable);
            bound.locals.push(local);
            local
        };
        bound.names.insert(name.name, (name.span, local));
        bound.order.push(name.name);
        misfit.map_or(Ok(local), Err)
    }

    /// Hides any outer local of the poisoned name `name` from the reads and writes in its scope.
    /// `bound` does not hold it, so an alternative of an `|` that lacks the name is good.
    fn hide_local(&mut self, name: &ast::Ident) {
        self.insert_local(name, None, super::BindingKind::Var, None);
        if let Some(b) = self.lookup(name.name) {
            b.hides_name = true;
        }
    }

    /// Declares the names in `p`, a pattern that failed, as `Error`, so that uses of them
    /// report nothing more. An upper-case name is taken for a variant and binds nothing. A
    /// poisoned one, or a poisoned constant, hides any outer local of that name.
    fn poison(&mut self, p: &ast::Pattern, keyword: &'static str, bound: &mut Bound<'_>) {
        if !bound.allow_bindings {
            return;
        }
        match &p.kind {
            ast::PatternKind::Name(name)
                if (self.names.constant(name.name).is_some()
                    || name.name.as_str().starts_with(char::is_uppercase))
                    && self.poisoned_use(name.name) =>
            {
                self.hide_local(name);
            }
            ast::PatternKind::Name(name)
                if !name.name.as_str().starts_with(char::is_uppercase)
                    && !bound.names.contains_key(&name.name) =>
            {
                // The pattern's own failure is the error: a name with no type binds as `Error`.
                let _ = self.bind(name, None, keyword, bound);
            }
            ast::PatternKind::Variant { fields, .. } => {
                for field in fields {
                    self.poison(field, keyword, bound);
                }
            }
            ast::PatternKind::Or(alternatives) => {
                for alternative in alternatives {
                    self.poison(alternative, keyword, bound);
                }
            }
            _ => {}
        }
    }
}

/// Whether `pattern` holds an `|`.
fn has_or(pattern: &ast::Pattern) -> bool {
    match &pattern.kind {
        ast::PatternKind::Or(_) => true,
        ast::PatternKind::Variant { fields, .. } => fields.iter().any(has_or),
        _ => false,
    }
}
