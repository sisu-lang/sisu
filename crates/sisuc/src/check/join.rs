//! The join: the one type that the members of a form convert to. The forms are an `if`, a
//! `match`, an array literal, and a loop's `break` values. They are also the sides of `??` and
//! of an operator, and the arguments at one type parameter of a call. `join_form` is the one
//! entry. It picks the candidate that each member converts to, with the fewest wraps, and then
//! settles each member to it: it writes each `Wrap` and `ToAny` at the value positions of the
//! member, through `conversion` and `apply`.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use rustc_hash::{FxHashMap, FxHashSet};

mod join_report;

use super::any::Conversion;
use super::infer::{
    HeldReady, Table, can_fill_clash, has_multiple_hole_places, intern_nominal, leaf_fits,
    leaf_part, nominal, open_infer_mask, strip_optionals,
};
use super::reports::{Held, Reported};
use super::{Checked, Checker, Expectation, Poisoned, WaitKey, as_optional, is_failed_some};
use crate::conformance::ensure_stack;
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeArgs, TypeKind};
use crate::types::{HOLE_INDEX, MARK_INDEX};

#[cfg(test)]
thread_local! {
    /// How many waiting parameters `open_waits` has read, on this thread.
    pub(super) static WAITS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many candidates `join` has tested, on this thread.
    pub(super) static CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many value positions `settle` has settled, on this thread.
    pub(super) static SETTLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many nodes `value_positions` has visited, on this thread.
    pub(super) static VALUE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `nested_leaves` has put a position around a leaf, on this thread.
    pub(super) static LEAF_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many distinct types `fill` has filled, on this thread.
    pub(super) static FILLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `part_in` has compared a part of a place with a part of a type, on this
    /// thread.
    pub(super) static PART_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many value positions `converts_at` has visited, on this thread.
    pub(super) static CONVERTS_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `required_join` has walked the result of a call, on this thread.
    pub(super) static REQUIRED_JOINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many non-cached node visits `merge_skeleton`, `any_seed_key`, and `fill_clash` make.
    pub(super) static MERGE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many nodes `put_back` and `put_back_many` have visited, on this thread.
    pub(super) static PUT_BACK_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many `held_watch` wakes and `classify_held` calls `settle_final_held` made.
    pub(super) static HELD_FINAL_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many fallback heap push and pop operations `FinalKahn` made on this thread.
    pub(super) static FINAL_HEAP_OPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many candidates `FinalKahn` inspected in `pop_next` and retired checks.
    pub(super) static FINAL_POP_CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many members `pick_type_from_members` inspected on this thread, cache hits included.
    pub(super) static PICK_JOIN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The candidate of a join that took the fewest wraps so far, with that number.
type Fewest = Option<(usize, Type)>;

/// A member of a join: a checked value, where it stands, and the span of the label of an E0043
/// `BareBreak` (the `break` of a loop's member, else the value). A poisoned member takes part with
/// its type, or is left out when it has none.
pub(super) struct JoinMember<'a> {
    pub(super) value: &'a mut Checked,
    pub(super) at: Place,
    pub(super) label: Span,
}

/// Where a member stands in its join.
#[derive(Clone, Copy)]
pub(super) enum Place {
    /// The member is its own value: a branch's value, an element, a `break` value, an operand,
    /// or an argument at a bare `T`.
    Whole,
    /// An argument at a parameter of type `place`, which names the call's `T` inside it (`[T]`,
    /// `T?`, `Box<T>`). The member is the part of the argument at `T`, and `argument` is the
    /// argument's span.
    Part { place: Type, argument: Span },
    /// An argument at a place that names two or more parameters of the call, whose type unified
    /// with that place once, before its first join. The member is `part`, its part at `T`, which
    /// converts to a type of `T` only by unification. So a join of each parameter does not walk
    /// the whole argument again.
    Split { part: Type, argument: Span },
}

impl JoinMember<'_> {
    /// The type that the member takes part with: its part when it is split, else the type of its
    /// value.
    pub(super) fn ty(&self) -> Option<Type> {
        match self.at {
            Place::Split { part, .. } => Some(part),
            Place::Whole | Place::Part { .. } => member_type(self.value),
        }
    }
}

/// The form of a join, which its report names.
#[derive(Clone, Copy)]
pub(super) enum JoinForm {
    If,
    Match,
    Array,
    Loop,
    Coalesce,
    Operator,
    Compare,
    /// `+=`: the member at `assigned` is the place it writes to, which does not convert.
    Compound {
        assigned: usize,
    },
    /// The arguments at the places of the type parameter `param` of a call.
    Call {
        param: Symbol,
    },
}

/// What `join` found when no conflict stopped it.
enum Joined {
    /// Each member converts to this type.
    Typed(Type),
    /// An untyped poisoned member is left out, and no member that is left states a type.
    Untyped,
    /// Each member is `never`.
    Never,
}

/// How an enclosing join uses a settled expression's value, deciding which no-`else` `if`
/// expressions report E0043.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SettleDemand {
    /// The enclosing join is a dropped statement; a no-`else` `if` stays a statement.
    Dropped,
    /// The join requires a value (array element, `dbg` operand, or non-dropped join); a no-`else`
    /// `if` with a branch value reports E0043.
    Valued,
    /// Inside `Some(...)`; any no-`else` `if`, even one whose branch gives `unit`, reports E0043.
    SomePayload,
}

impl SettleDemand {
    fn from_dropped(dropped: bool) -> Self {
        if dropped { Self::Dropped } else { Self::Valued }
    }
}

/// How `settle_at_span_in` updates `SettleDemand` when it enters an expression's children.
#[derive(Clone, Copy)]
enum Descent {
    Forward,
    ArrayElement,
    WrapPayload,
}

/// The members of a join that has no candidate, in groups by type.
struct Conflict {
    groups: Vec<Group>,
    /// Each member that is a made part of its argument, at the argument's span, with its part's
    /// type. A call labels it as the argument that gives its type parameter that type.
    parts: Vec<(Span, Type)>,
    /// Whether a member has no part at the type parameter: it does not fit its place.
    misfit: bool,
}

/// The leaves of the members of a conflict that have one type, by their spans: a member of a
/// nested join is named at its own depth.
struct Group {
    ty: Type,
    leaves: Vec<Span>,
    /// The leaves that are a whole value, which a conversion can wrap: not the assigned side of a
    /// compound assignment, and not an `if` or a `match`.
    whole: Vec<Span>,
    /// The type and the value of each leaf that is an integer literal.
    literals: Vec<(Type, i128)>,
}

/// Where a join stands in the source.
#[derive(Clone, Copy)]
pub(super) struct Heading {
    /// The primary label of a conflict: the `if`, the `[` of an array, the call's name.
    pub(super) head: Span,
    /// The whole expression, which a report of the type of the join as a whole points at.
    pub(super) whole: Span,
    /// For a call, its return type with the type parameter of the join in it, when that is not the
    /// bare parameter: the type that a fix writes after a `let` is that type with the interface.
    pub(super) returns: Option<Type>,
}

/// What a join reports about: its form, where it stands, and how its members take part.
#[derive(Clone, Copy)]
struct Site {
    form: JoinForm,
    heading: Heading,
    /// The `T` of a call's `Place::Part` members.
    hole: Option<Symbol>,
    /// The member that converts by unification only.
    fixed: Option<usize>,
}

/// A value at the end of the value positions of a member, with its span and its type. `around` is
/// its type inside the positions around it (`[t]` for an element, `t?` for a `Some` payload).
/// `lifted` is its type with `?` added inside those positions (rule A).
struct Leaf {
    at: Span,
    ty: Type,
    around: Type,
    lifted: Type,
    /// Whether a `Some` stands around the leaf: then a nested member above it is optional.
    wrapped: bool,
    /// The number of elements and payloads around the leaf: the layers that `around` adds.
    depth: usize,
    /// The value of an integer literal that the leaf is.
    literal: Option<i128>,
}

impl Leaf {
    fn new(at: Span, ty: Type) -> Leaf {
        Leaf {
            at,
            ty,
            around: ty,
            lifted: Type::optional(ty),
            wrapped: false,
            depth: 0,
            literal: None,
        }
    }

    /// The leaf that the value `e` is.
    fn of(e: &tir::Expr) -> Leaf {
        let literal = match e.kind {
            ExprKind::Int(value) => Some(value),
            _ => None,
        };
        Leaf {
            literal,
            ..Leaf::new(e.span, e.ty)
        }
    }
}

/// Outcome of `join_form_holding`, including whether `one_part` returned without settling members
/// and whether `deferred` queued a `DeferredJoin`.
pub(super) struct JoinOutcome {
    pub(super) result: Result<Type, Poisoned>,
    pub(super) waiting: Option<Held>,
    pub(super) one_part: bool,
    pub(super) deferred: bool,
}

/// One held member of a deferred unannotated join.
struct DeferredJoinMember {
    placeholder_span: Span,
    expr: tir::Expr,
    at: Place,
    label: Span,
    was_block: bool,
}

/// A deferred unannotated join waiting for one or more open local associated types to settle.
pub(super) struct DeferredJoin {
    site: Site,
    binding: Option<Span>,
    dropped: bool,
    in_some: bool,
    pub(super) result_ty: Type,
    pub(super) tys: Vec<Type>,
    pub(super) pending: super::infer::PendingWatches,
    members: Option<Vec<DeferredJoinMember>>,
}

impl DeferredJoin {
    /// Returns the whole expression span of this deferred join for `FinalKahn` ordering.
    pub(super) fn whole_span(&self) -> Span {
        self.site.heading.whole
    }
}

enum SettleLeaf<'a> {
    Normal,
    DeferOpenAssoc {
        origin: super::Origin,
        deferred: &'a mut bool,
    },
}

impl Checker<'_> {
    /// The one entry of a join: the type of the members, each settled to it. Under a required type
    /// that is the only candidate. `heading` is where the form stands, and `binding` the name of a
    /// `let` without a type, which the fix of a conflict writes after. A conflict, or a required
    /// type that a member does not take, is reported here: a conflict is untyped poison (typed by
    /// a required type). When an untyped poisoned member is left out, a typed join is poison of its
    /// type (ADR 0049).
    pub(super) fn join_form(
        &mut self,
        form: JoinForm,
        heading: Heading,
        members: &mut [JoinMember<'_>],
        expected: Expectation,
        binding: Option<Span>,
    ) -> Result<Type, Poisoned> {
        let returns = |_: &mut Self| heading.returns;
        self.join_form_with(form, (heading, returns), members, expected, binding)
    }

    /// `join_form`, where `returns` gives the `returns` of the heading. It is called only for a
    /// report, so a call builds its result type only when its join fails.
    pub(super) fn join_form_with(
        &mut self,
        form: JoinForm,
        heading: (Heading, impl FnOnce(&mut Self) -> Option<Type>),
        members: &mut [JoinMember<'_>],
        expected: Expectation,
        binding: Option<Span>,
    ) -> Result<Type, Poisoned> {
        self.join_form_holding(form, heading, members, (expected, binding), false)
            .result
    }

    /// `join_form_with`. With `waits`, a join with no candidate and no type required gives its
    /// report as `Held`, out of the list. The call that waits keeps it (see `OpenEntry`).
    pub(super) fn join_form_holding(
        &mut self,
        form: JoinForm,
        heading: (Heading, impl FnOnce(&mut Self) -> Option<Type>),
        members: &mut [JoinMember<'_>],
        context: (Expectation, Option<Span>),
        waits: bool,
    ) -> JoinOutcome {
        self.join_form_holding_inner(form, heading, members, context, waits, true)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "coordinates join settlement, optional deferral, and conflict reporting in one place"
    )]
    fn join_form_holding_inner(
        &mut self,
        form: JoinForm,
        (heading, returns): (Heading, impl FnOnce(&mut Self) -> Option<Type>),
        members: &mut [JoinMember<'_>],
        (expected, binding): (Expectation, Option<Span>),
        waits: bool,
        allow_defer: bool,
    ) -> JoinOutcome {
        let hole = match form {
            JoinForm::Call { param } => Some(param),
            _ => None,
        };
        let fixed = match form {
            JoinForm::Compound { assigned } => Some(assigned),
            _ => None,
        };
        let mut site = Site {
            form,
            heading,
            hole,
            fixed,
        };
        // A required type that is an open join target, as the element of a `[]` beside the join,
        // is no candidate: the members join by themselves, and the context gives the variable
        // their type.
        let required = match expected {
            Expectation::Required(ty, _)
                if self.bare_variable(ty) && !self.optional_open_number(ty) =>
            {
                None
            }
            Expectation::Required(ty, origin) => Some((ty, origin)),
            Expectation::None | Expectation::Poisoned | Expectation::Member => None,
        };
        // The first member that is left out: untyped poison.
        let left_out = members.iter().find_map(|member| match &*member.value {
            Err(poisoned) if poisoned.ty.is_none() => Some(poisoned.reported()),
            _ => None,
        });
        // A left-out `Some` that failed makes a join with no required type optional.
        let left_some = members.iter().any(|member| is_failed_some(&*member.value));
        let outcome = match self.join_members_raw(members, hole, fixed, required.map(|(ty, _)| ty))
        {
            Ok(Joined::Typed(ty)) => {
                let bringer = required
                    .is_none()
                    .then(|| self.join_bringer_span(members))
                    .flatten();
                for (i, member) in members.iter_mut().enumerate() {
                    let target = target(member.at, hole, ty);
                    let at = bringer.unwrap_or_else(|| member_value_span(member));
                    self.settle_member(member, target, fixed == Some(i), at);
                }
                self.settle_held(site.heading.whole, &mut |at, value| {
                    for member in members.iter_mut() {
                        if let Ok(e) = &mut *member.value
                            && put_back(e, at, value)
                        {
                            return;
                        }
                    }
                });
                let ty = self.table.resolve(ty);
                let ty = self.normalize_open(ty).unwrap_or(ty);
                let result = match left_out {
                    Some(reported) if left_some && required.is_none() => {
                        Err(Poisoned::typed(as_optional(ty), reported))
                    }
                    Some(reported) => Err(Poisoned::typed(ty, reported)),
                    None => Ok(ty),
                };
                JoinOutcome {
                    result,
                    waiting: None,
                    one_part: false,
                    deferred: false,
                }
            }
            Ok(Joined::Never) => JoinOutcome {
                result: Ok(Type::NEVER),
                waiting: None,
                one_part: false,
                deferred: false,
            },
            Ok(Joined::Untyped) => {
                let reported = left_out.expect("an untyped join should have an untyped member");
                JoinOutcome {
                    result: Err(Poisoned {
                        failed_some: left_some,
                        ..Poisoned::untyped(reported)
                    }),
                    waiting: None,
                    one_part: false,
                    deferred: false,
                }
            }
            Err(taking) => {
                let mut returns = Some(returns);
                if allow_defer
                    && required.is_none()
                    && left_out.is_none()
                    && site.hole.is_none()
                    && matches!(
                        site.form,
                        JoinForm::If
                            | JoinForm::Match
                            | JoinForm::Array
                            | JoinForm::Loop
                            | JoinForm::Coalesce
                    )
                    && let Some(deferred) =
                        self.try_defer_join(&mut site, &mut returns, members, binding)
                {
                    deferred
                } else {
                    let conflict = self.conflict(members, &taking, hole, fixed);
                    self.join_conflict(
                        &mut site,
                        |c| returns.take().and_then(|f| f(c)),
                        members,
                        (required, binding, waits, allow_defer),
                        &conflict,
                    )
                }
            }
        };
        if left_out.is_some() {
            for member in members.iter() {
                if let Some(ty) = super::type_of(&*member.value) {
                    self.table.poison_any(ty);
                }
            }
        }
        outcome
    }

    /// Defers a failed unannotated non-operator join when its members hold an open local
    /// associated type and no conflicting `OpenEntry`.
    #[expect(
        clippy::too_many_lines,
        reason = "defers join members into placeholders and queues one obligation atomically"
    )]
    fn try_defer_join<F: FnOnce(&mut Self) -> Option<Type>>(
        &mut self,
        site: &mut Site,
        returns: &mut Option<F>,
        members: &mut [JoinMember<'_>],
        binding: Option<Span>,
    ) -> Option<JoinOutcome> {
        if members.iter().any(|m| {
            m.value.is_err()
                || matches!(m.at, Place::Split { .. })
                || matches!(m.at, Place::Part { place, .. } if self.table.resolve(place).holds_infer())
        }) {
            return None;
        }
        let in_closing_value_loop = matches!(site.form, JoinForm::Loop);
        let has_open_value_loop = in_closing_value_loop
            || self.body.state.loops.iter().any(|ctx| {
                matches!(
                    ctx,
                    super::LoopContext::Body(frame) if matches!(frame.kind, super::LoopKind::Loop)
                )
            });
        if has_open_value_loop
            && members.iter_mut().any(|m| {
                m.value.as_mut().is_ok_and(|e| {
                    has_outer_value_loop_break(e, &self.body.state.loops, in_closing_value_loop)
                })
            })
        {
            return None;
        }
        let mut leaf_tys: Vec<Type> = Vec::new();
        let mut any_optional = false;
        for member in members.iter_mut() {
            let expr = member
                .value
                .as_mut()
                .ok()
                .expect("try_defer_join should verify every member is `Ok` before deferring");
            let check_nested_opt = match (member.at, site.hole) {
                (Place::Part { place, .. }, Some(hole)) => {
                    let resolved_place = self.table.resolve(place);
                    let resolved_ty = self.table.resolve(expr.ty);
                    if let Some(part) = part_at(&self.table, resolved_place, hole, resolved_ty)
                        && matches!(self.table.resolve(part).kind(), TypeKind::Optional(_))
                    {
                        any_optional = true;
                    }
                    false
                }
                _ => true,
            };
            if !self.scan_deferred_join_member(
                expr,
                &mut leaf_tys,
                check_nested_opt,
                &mut any_optional,
            ) {
                return None;
            }
        }
        let mut pending = self.table.open_assocs_to_watch_slice(&leaf_tys);
        if !pending.has_local(&self.table) {
            return None;
        }
        let watch = pending.take_next(&self.table)?;
        if self.table.reported_open(watch) {
            return None;
        }
        site.heading.returns = returns.take().and_then(|f| f(self));
        let inner = self
            .table
            .fresh(super::infer::Kind::Any, site.heading.whole);
        self.table.mark_local(inner);
        let result_ty = if any_optional {
            Type::optional(inner)
        } else {
            inner
        };
        let mut held_members = Vec::with_capacity(members.len());
        for member in members.iter_mut() {
            let placeholder_span = member
                .value
                .as_ref()
                .ok()
                .expect("try_defer_join should verify every member is `Ok` before deferring")
                .span;
            let slot_ty = target(member.at, site.hole, result_ty);
            let dummy = Ok(tir::Expr::new(ExprKind::Unit, slot_ty, placeholder_span));
            let orig_expr = std::mem::replace(member.value, dummy)
                .ok()
                .expect("try_defer_join should verify every member is `Ok` before deferring");
            if super::stmt::is_move_only_place_read(self, &orig_expr)
                && self
                    .table_state
                    .deferred_move_only_reads
                    .insert(placeholder_span)
            {
                self.table_state
                    .deferred_move_only_log
                    .push(placeholder_span);
            }
            let exits = orig_expr.exits();
            let has_move = orig_expr.has_move();
            let was_block = matches!(orig_expr.kind, ExprKind::Block(_));
            let placeholder = tir::Expr::placeholder(slot_ty, placeholder_span, exits, has_move);
            *member.value = Ok(if was_block {
                tir::Expr::new(
                    ExprKind::Block(tir::Block {
                        stmts: Vec::new(),
                        value: Some(Box::new(placeholder)),
                        ty: slot_ty,
                    }),
                    slot_ty,
                    member.label,
                )
            } else {
                placeholder
            });
            held_members.push(DeferredJoinMember {
                placeholder_span,
                expr: orig_expr,
                at: member.at,
                label: member.label,
                was_block,
            });
        }
        let tys = dedup_deferred_join_types(leaf_tys, result_ty);
        let in_some = self.body.hints.flags.some_payload.is_some_and(|(s, p)| {
            (matches!(site.form, JoinForm::Call { .. }) && site.heading.whole == s)
                || (matches!(
                    site.form,
                    JoinForm::If | JoinForm::Match | JoinForm::Loop | JoinForm::Coalesce
                ) && site.heading.whole == p)
        });
        let id = super::infer::ObligationId(self.table_state.obligations.len());
        self.table_state
            .obligations
            .push(super::generic::DeferredCheck::Join(DeferredJoin {
                site: *site,
                binding,
                dropped: self.body.hints.flags.dropped_join,
                in_some,
                result_ty,
                tys,
                pending,
                members: Some(held_members),
            }));
        let snapshot = self.table.snapshot();
        self.table.obligation(watch, id);
        self.keep_snapshot(snapshot);
        Some(JoinOutcome {
            result: Ok(result_ty),
            waiting: None,
            one_part: false,
            deferred: true,
        })
    }

    /// Scans one member in one linear `ensure_stack`-guarded pass, rejecting conflicting
    /// `OpenEntry` calls while collecting leaf types and top-level optionality.
    pub(super) fn scan_deferred_join_member(
        &self,
        e: &mut tir::Expr,
        leaf_tys: &mut Vec<Type>,
        check_nested_opt: bool,
        any_optional: &mut bool,
    ) -> bool {
        if self
            .table
            .open_call(e)
            .is_some_and(|call| self.table.open_entry(call).conflicts())
        {
            return false;
        }
        let ty = self.table.resolve(e.ty);
        if ty.holds_infer() {
            leaf_tys.push(ty);
        }
        if check_nested_opt && matches!(ty.kind(), TypeKind::Optional(_)) {
            *any_optional = true;
        }
        let child_opt = check_nested_opt
            && !matches!(
                e.kind,
                ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. } | ExprKind::Wrap(_)
            );
        let mut ok = true;
        ensure_stack(|| {
            value_positions(e, &mut |child| {
                if ok && !self.scan_deferred_join_member(child, leaf_tys, child_opt, any_optional) {
                    ok = false;
                }
            });
        });
        ok
    }

    /// Collects resolved open types from `e` and its nested value positions for re-watch checks.
    fn collect_deferred_join_types(
        &self,
        e: &mut tir::Expr,
        out: &mut Vec<Type>,
        seen: &mut FxHashSet<Type>,
    ) {
        let ty = self.table.resolve(e.ty);
        if ty.holds_infer() && seen.insert(ty) {
            out.push(ty);
        }
        ensure_stack(|| {
            value_positions(e, &mut |child| {
                self.collect_deferred_join_types(child, out, seen);
            });
        });
    }

    /// Resolves and open-normalizes `ty` using shared per-wakeup caches.
    fn resolve_and_normalize_deferred_type(
        &self,
        ty: Type,
        resolve_memo: &mut FxHashMap<Type, Type>,
        norm_memo: &mut FxHashMap<Type, Type>,
    ) -> Type {
        if !ty.holds_infer() && !ty.has_assoc() {
            return ty;
        }
        if let Some(&cached) = resolve_memo.get(&ty) {
            return cached;
        }
        let resolved = self.table.resolve(ty);
        let out = if resolved.has_assoc() {
            self.normalize_open_with_memo(resolved, norm_memo)
                .unwrap_or(resolved)
        } else {
            resolved
        };
        resolve_memo.insert(ty, out);
        out
    }

    /// Re-runs a deferred unannotated join once its watched open local associated types settle.
    #[expect(
        clippy::too_many_lines,
        reason = "deferred join settlement coordinates re-watch, join replay, and placement"
    )]
    pub(super) fn report_deferred_join(&mut self, id: super::infer::ObligationId) {
        #[cfg(test)]
        super::mut_args::DEFERRED_CHECK_STEPS.set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
        if self.advance_deferred_watches(id) {
            return;
        }
        let (site, binding, dropped, in_some, result_ty, entry_tys) =
            match self.table_state.obligations.get(id.0) {
                Some(super::generic::DeferredCheck::Join(entry)) => {
                    if entry.members.is_none() {
                        return;
                    }
                    (
                        entry.site,
                        entry.binding,
                        entry.dropped,
                        entry.in_some,
                        entry.result_ty,
                        entry.tys.clone(),
                    )
                }
                Some(
                    super::generic::DeferredCheck::Bound(_)
                    | super::generic::DeferredCheck::Copy(_)
                    | super::generic::DeferredCheck::Display(_)
                    | super::generic::DeferredCheck::MutArg(_)
                    | super::generic::DeferredCheck::TiedArg(_)
                    | super::generic::DeferredCheck::BinaryOp(_)
                    | super::generic::DeferredCheck::Compare(_)
                    | super::generic::DeferredCheck::Equal(_),
                )
                | None => return,
            };
        let mut resolve_memo: FxHashMap<Type, Type> = FxHashMap::default();
        let mut norm_memo: FxHashMap<Type, Type> = FxHashMap::default();
        let resolved_res =
            self.resolve_and_normalize_deferred_type(result_ty, &mut resolve_memo, &mut norm_memo);
        let res_reported = self.table.reported_open(resolved_res);
        let mut member_watch_seen: FxHashSet<Type> = FxHashSet::default();
        let mut member_watch_tys: Vec<Type> = Vec::with_capacity(entry_tys.len());
        for &ty in &entry_tys {
            if ty == result_ty {
                continue;
            }
            let norm =
                self.resolve_and_normalize_deferred_type(ty, &mut resolve_memo, &mut norm_memo);
            if norm.holds_infer() && member_watch_seen.insert(norm) {
                member_watch_tys.push(norm);
            }
        }
        let mut watch_tys = member_watch_tys.clone();
        if !res_reported && resolved_res.holds_infer() && member_watch_seen.insert(resolved_res) {
            watch_tys.push(resolved_res);
        }
        let mut pending = self.table.open_assocs_to_watch_slice(&watch_tys);
        if let Some(watch) = pending.take_next(&self.table) {
            if self.table.slice_reported_open(&member_watch_tys) {
                if let Some(super::generic::DeferredCheck::Join(stored)) =
                    self.table_state.obligations.get_mut(id.0)
                {
                    stored.members = None;
                }
                self.table.poison(result_ty);
                return;
            }
            let new_tys = dedup_deferred_join_types(watch_tys, result_ty);
            if let Some(super::generic::DeferredCheck::Join(stored)) =
                self.table_state.obligations.get_mut(id.0)
            {
                stored.tys = new_tys;
                stored.pending = pending;
            }
            let snapshot = self.table.snapshot();
            self.table.obligation(watch, id);
            self.keep_snapshot(snapshot);
            return;
        }
        if self.table.slice_reported_open(&member_watch_tys) {
            if let Some(super::generic::DeferredCheck::Join(stored)) =
                self.table_state.obligations.get_mut(id.0)
            {
                stored.members = None;
            }
            self.table.poison(result_ty);
            return;
        }
        let mut members = match self.table_state.obligations.get_mut(id.0) {
            Some(super::generic::DeferredCheck::Join(entry)) => {
                let Some(members) = entry.members.take() else {
                    return;
                };
                members
            }
            Some(
                super::generic::DeferredCheck::Bound(_)
                | super::generic::DeferredCheck::Copy(_)
                | super::generic::DeferredCheck::Display(_)
                | super::generic::DeferredCheck::MutArg(_)
                | super::generic::DeferredCheck::TiedArg(_)
                | super::generic::DeferredCheck::BinaryOp(_)
                | super::generic::DeferredCheck::Compare(_)
                | super::generic::DeferredCheck::Equal(_),
            )
            | None => return,
        };
        let mut leaf_seen: FxHashSet<Type> = FxHashSet::default();
        let mut leaf_tys: Vec<Type> = Vec::new();
        for member in &mut members {
            member.expr.each_type_mut(&mut |ty| {
                let next = self.resolve_and_normalize_deferred_type(
                    *ty,
                    &mut resolve_memo,
                    &mut norm_memo,
                );
                if next != *ty {
                    *ty = next;
                }
            });
            self.collect_deferred_join_types(&mut member.expr, &mut leaf_tys, &mut leaf_seen);
        }
        let mut all_leaf_tys = leaf_tys.clone();
        if !res_reported && resolved_res.holds_infer() && leaf_seen.insert(resolved_res) {
            all_leaf_tys.push(resolved_res);
        }
        let mut pending = self.table.open_assocs_to_watch_slice(&all_leaf_tys);
        if let Some(watch) = pending.take_next(&self.table) {
            if self.table.slice_reported_open(&leaf_tys) {
                self.table.poison(result_ty);
                return;
            }
            let new_tys = dedup_deferred_join_types(all_leaf_tys, result_ty);
            if let Some(super::generic::DeferredCheck::Join(stored)) =
                self.table_state.obligations.get_mut(id.0)
            {
                stored.tys = new_tys;
                stored.pending = pending;
                stored.members = Some(members);
            }
            let snapshot = self.table.snapshot();
            self.table.obligation(watch, id);
            self.keep_snapshot(snapshot);
            return;
        }
        if self.table.slice_reported_open(&leaf_tys) {
            self.table.poison(result_ty);
            return;
        }
        let mut metas: Vec<(Span, Place, Span, bool)> = Vec::with_capacity(members.len());
        let mut checked_values: Vec<Checked> = Vec::with_capacity(members.len());
        for member in members {
            metas.push((
                member.placeholder_span,
                member.at,
                member.label,
                member.was_block,
            ));
            checked_values.push(Ok(member.expr));
        }
        let mut join_members: Vec<JoinMember<'_>> = checked_values
            .iter_mut()
            .zip(&metas)
            .map(|(value, &(_, at, label, _))| JoinMember { value, at, label })
            .collect();
        let returns_ty = site.heading.returns;
        let outcome = self.with_expr_flags(
            |f| f.dropped_join = dropped,
            |c| {
                c.join_form_holding_inner(
                    site.form,
                    (site.heading, |_| returns_ty),
                    &mut join_members,
                    (Expectation::None, binding),
                    false,
                    false,
                )
            },
        );
        drop(join_members);
        if let Ok(joined) = outcome.result {
            let joined =
                self.resolve_and_normalize_deferred_type(joined, &mut resolve_memo, &mut norm_memo);
            if self
                .unify_use(result_ty, joined, site.heading.whole)
                .is_err()
            {
                if !res_reported
                    && self
                        .try_report_use_conflict(
                            site.heading.whole,
                            Some(joined),
                            Some(result_ty),
                            joined,
                            resolved_res,
                        )
                        .is_none()
                {
                    let want = self.table.default_open(resolved_res);
                    let got = self.shown_against(joined, want);
                    let d = self.mismatch(site.heading.whole, None, want, got, super::Origin::None);
                    self.diagnostics.error(d);
                }
                self.table.poison(result_ty);
                return;
            }
            if in_some
                && joined == Type::UNIT
                && let Some((at, if_let)) = checked_values
                    .iter()
                    .flatten()
                    .find_map(|e| self.unlifted(e))
            {
                self.no_value(at, super::expr::no_else(if_let));
                self.table.poison(result_ty);
                return;
            }
            if matches!(site.form, JoinForm::Loop)
                && !dropped
                && checked_values
                    .iter_mut()
                    .any(|value| self.refuse_settled_valueless(value).is_some())
            {
                self.table.poison(result_ty);
                return;
            }
            for ((placeholder_span, _, _, was_block), checked) in
                metas.into_iter().zip(checked_values)
            {
                if let Ok(mut settled_expr) = checked {
                    if was_block
                        && matches!(site.form, JoinForm::Array)
                        && let ExprKind::Block(ref mut block) = settled_expr.kind
                        && block.stmts.is_empty()
                        && let Some(inner) = block.value.take()
                    {
                        settled_expr = *inner;
                    }
                    self.table_state
                        .deferred_join_placed
                        .push((placeholder_span, settled_expr));
                }
            }
        } else {
            self.table.poison(result_ty);
            for ty in entry_tys {
                self.table.poison_non_local(ty);
            }
        }
    }

    /// Resolves a failed `join_members` conflict for `join_form_holding`.
    fn join_conflict(
        &mut self,
        site: &mut Site,
        returns: impl FnOnce(&mut Self) -> Option<Type>,
        members: &mut [JoinMember<'_>],
        (required, binding, waits, allow_defer): (
            Option<(Type, super::Origin)>,
            Option<Span>,
            bool,
            bool,
        ),
        conflict: &Conflict,
    ) -> JoinOutcome {
        // A call that waits with a held conflict reports it, and the join reports nothing more
        // (S26).
        let candidates: Vec<Type> = (conflict.groups.iter().map(|group| group.ty))
            .chain(required.map(|(ty, _)| ty))
            .collect();
        if let Some(reported) = self.held_conflicts(members, &candidates, site.hole) {
            let poisoned = match required {
                Some((ty, _)) => Poisoned::typed(ty, reported),
                None => Poisoned::untyped(reported),
            };
            return JoinOutcome {
                result: Err(poisoned),
                waiting: None,
                one_part: false,
                deferred: false,
            };
        }
        // Members that all give the parameter one type do not conflict at it: another part of
        // their place failed (`V` in `h(true, [Two.P(true, 1), Two.P(true, "s")])` with
        // `b: [Two<U, V>]`). The parameter takes that type, and the join of that part reports. A
        // member that failed may hold the conflict, and a place that names the parameter twice may
        // conflict in one member: both report below.
        let failed = members.iter().any(|member| {
            member.value.is_err()
                || match member.at {
                    Place::Part { place, .. } => site.hole.is_some_and(|hole| {
                        has_multiple_hole_places(self.table.resolve(place), hole)
                    }),
                    _ => false,
                }
        });
        if let Some(ty) = (site.hole.filter(|_| required.is_none() && !failed))
            .and_then(|_| self.one_part(conflict))
        {
            return JoinOutcome {
                result: Ok(ty),
                waiting: None,
                one_part: true,
                deferred: false,
            };
        }
        let mut returns = Some(returns);
        if allow_defer
            && required.is_none()
            && matches!(site.form, JoinForm::Call { .. })
            && let Some(deferred) = self.try_defer_join(site, &mut returns, members, binding)
        {
            return deferred;
        }
        site.heading.returns = returns.take().and_then(|f| f(self));
        if let Some((ty, origin)) = required {
            let reported = (self.report_required(*site, (ty, origin), members))
                .unwrap_or_else(|| self.report_conflict(*site, binding, members, conflict));
            JoinOutcome {
                result: Err(Poisoned::typed(ty, reported)),
                waiting: None,
                one_part: false,
                deferred: false,
            }
        } else {
            let mark = self.diagnostics.mark();
            let reported = self.report_conflict(*site, binding, members, conflict);
            let taken = waits.then(|| self.diagnostics.take_since(mark));
            JoinOutcome {
                result: Err(Poisoned::untyped(reported)),
                waiting: taken,
                one_part: false,
                deferred: false,
            }
        }
    }

    /// Computes `(raw_resolved, closed_if_pickable)` for a set of already-checked join members
    /// without mutating inference state. Uses `pick_join_tys` for open nested joins so multi-level
    /// chains stay linear.
    pub(super) fn pick_type_from_members(
        &mut self,
        members: &mut [JoinMember<'_>],
    ) -> Option<(Type, Option<Type>)> {
        let mut temps: Vec<Option<Checked>> = Vec::with_capacity(members.len());
        for member in members.iter() {
            #[cfg(test)]
            PICK_JOIN_STEPS.set(PICK_JOIN_STEPS.get() + 1);
            let cached = match &*member.value {
                Ok(e) => {
                    let mut inner = e;
                    // `true` marks `Wrap` (optional); `false` marks `ArrayFill` (array).
                    let mut wrappers: Vec<bool> = Vec::new();
                    loop {
                        if let ExprKind::Block(block) = &inner.kind
                            && let Some(val) = block.value.as_deref()
                        {
                            inner = val;
                        } else if let ExprKind::Dbg { operand, .. } = &inner.kind {
                            inner = operand;
                        } else if let ExprKind::Wrap(operand) = &inner.kind {
                            wrappers.push(true);
                            inner = operand;
                        } else if let ExprKind::ArrayFill { value, .. } = &inner.kind {
                            wrappers.push(false);
                            inner = value;
                        } else {
                            break;
                        }
                    }
                    self.table_state
                        .pick_join_tys
                        .get(&inner.span)
                        .copied()
                        .map(|mut ty| {
                            for is_opt in wrappers.into_iter().rev() {
                                ty = if is_opt {
                                    Type::optional(ty)
                                } else {
                                    Type::array(ty)
                                };
                            }
                            Ok(tir::Expr::new(ExprKind::Unit, ty, inner.span))
                        })
                }
                Err(_) => None,
            };
            temps.push(cached);
        }
        let mut scratch: Vec<JoinMember<'_>> = members
            .iter_mut()
            .zip(&mut temps)
            .map(|(m, temp)| JoinMember {
                value: temp.as_mut().unwrap_or(m.value),
                at: m.at,
                label: m.label,
            })
            .collect();
        let mark = self.candidate_snapshot();
        let Some(candidate) = self.join_type(&mut scratch, None, None) else {
            self.rollback_candidate(mark);
            return None;
        };
        for member in &mut scratch {
            if let Some(ty) = member.ty()
                && ty != Type::NEVER
            {
                let _ = self.member_converts(member, candidate, false);
            }
        }
        let raw = self.table.resolve(candidate);
        let closed = self.table.default_open(raw);
        self.rollback_candidate(mark);
        let closed_opt = (!closed.holds_infer() && closed != Type::UNIT).then_some(closed);
        Some((raw, closed_opt))
    }
}

/// Final-settlement classification for one held argument's resolved target type.
#[derive(Clone, Copy)]
enum FinalClass {
    /// Concrete target (`!holds_infer()`): settle before any defaulting.
    Concrete(Type),
    /// Non-associated target with only open integer roots: probe value before Kahn.
    NonAssoc(Type),
    /// Concrete unnormalizable target: drop and poison.
    Drop,
    /// Target waiting on open `Any` or an open associated type.
    Wait,
}

#[derive(Clone, Copy)]
struct HeldIdx(usize);

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum FallbackId {
    Check(super::infer::ObligationId),
    Held(usize),
}

#[derive(Default)]
struct RetiredSet(FxHashSet<FallbackId>);

impl RetiredSet {
    fn insert(&mut self, id: FallbackId) -> bool {
        self.0.insert(id)
    }
}

type FallbackHeapKey = Reverse<((usize, usize), u8, FallbackId)>;

/// Producer-ordered Kahn scheduler for `Int`-only deferred `mut` checks and held arguments.
#[derive(Default)]
struct FinalKahn {
    live_ob: FxHashMap<super::infer::ObligationId, usize>,
    registered_checks: FxHashSet<super::infer::ObligationId>,
    produced: FxHashMap<FallbackId, Vec<u32>>,
    producer_count: FxHashMap<u32, usize>,
    waiting_on_root: FxHashMap<u32, Vec<(FallbackId, u32)>>,
    blocked_roots: FxHashMap<FallbackId, usize>,
    watched_roots: FxHashMap<FallbackId, Vec<u32>>,
    promote_gen: FxHashMap<FallbackId, u32>,
    promote_epoch: FxHashMap<FallbackId, u32>,
    promoted: FxHashMap<FallbackId, ((usize, usize), u8)>,
    in_heap: FxHashSet<FallbackId>,
    unheaped: Vec<FallbackId>,
    retired: RetiredSet,
    union_epoch: u32,
    ready_checks: VecDeque<(super::infer::ObligationId, u32)>,
    ready_held: VecDeque<(usize, u32)>,
    ready_roots: VecDeque<u32>,
    heap: BinaryHeap<FallbackHeapKey>,
}

fn pick_watch_root_from(table: &Table, roots: &[u32]) -> Option<u32> {
    roots
        .iter()
        .copied()
        .find(|&root| table.default_numeric_ty(root).is_none())
        .or_else(|| roots.first().copied())
}

fn pick_held_watch_root(table: &Table, ty: Type) -> Option<u32> {
    let resolved = table.resolve(ty);
    let roots = table.open_roots(resolved);
    pick_watch_root_from(table, &roots)
}

fn ensure_cached_open_roots(
    table: &Table,
    cache: &mut FxHashMap<Type, Vec<u32>>,
    ty: Type,
) -> Type {
    let resolved = table.resolve(ty);
    cache
        .entry(resolved)
        .or_insert_with(|| table.open_roots(resolved));
    resolved
}

fn cached_open_roots<'a>(
    table: &Table,
    cache: &'a mut FxHashMap<Type, Vec<u32>>,
    ty: Type,
) -> &'a [u32] {
    let resolved = ensure_cached_open_roots(table, cache, ty);
    cache[&resolved].as_slice()
}

impl FinalKahn {
    fn is_promoted(&self, id: FallbackId) -> bool {
        self.promoted.contains_key(&id)
    }

    fn set_live_ob(&mut self, id: super::infer::ObligationId, ob_idx: usize) {
        self.live_ob.insert(id, ob_idx);
    }

    fn live_ob(&self, id: super::infer::ObligationId) -> Option<usize> {
        self.live_ob.get(&id).copied()
    }

    fn mark_registered(&mut self, id: super::infer::ObligationId) -> bool {
        self.registered_checks.insert(id)
    }

    fn next_gen(&mut self, id: FallbackId) -> u32 {
        let ver = self.promote_gen.entry(id).or_insert(0);
        *ver = ver.wrapping_add(1);
        *ver
    }

    fn push_ready(&mut self, id: FallbackId, ver: u32) {
        match id {
            FallbackId::Check(ob_id) => self.ready_checks.push_back((ob_id, ver)),
            FallbackId::Held(idx) => self.ready_held.push_back((idx, ver)),
        }
    }

    fn register_or_update_producer(
        &mut self,
        id: FallbackId,
        new_produced: Vec<u32>,
        table: &Table,
    ) {
        if self.retired.0.contains(&id) {
            return;
        }
        let old_produced = self.produced.remove(&id);
        for &root in &new_produced {
            let count = self.producer_count.entry(root).or_insert(0);
            if *count == 0 {
                self.union_epoch = self.union_epoch.wrapping_add(1);
            }
            *count += 1;
        }
        if !new_produced.is_empty() {
            self.produced.insert(id, new_produced);
        }
        if let Some(old) = old_produced {
            for raw_root in old {
                self.decrement_producer_root(raw_root, table);
            }
        }
    }

    fn merge_union(&mut self, small: u32, big: u32, table: &Table) {
        let target = table.find_root(big);
        debug_assert_ne!(
            small, target,
            "Table::union should merge only distinct roots"
        );
        if let Some(count) = self.producer_count.remove(&small) {
            *self.producer_count.entry(target).or_insert(0) += count;
        }
        if self.producer_count.get(&target).copied().unwrap_or(0) > 0 {
            self.union_epoch = self.union_epoch.wrapping_add(1);
        }
        if let Some(mut waiters) = self.waiting_on_root.remove(&small) {
            self.waiting_on_root
                .entry(target)
                .or_default()
                .append(&mut waiters);
        }
    }

    fn repromote(
        &mut self,
        id: FallbackId,
        watch_gate: Type,
        watched: Vec<u32>,
        at: Span,
        table: &Table,
    ) {
        if self.retired.0.contains(&id) {
            return;
        }
        self.promoted.remove(&id);
        let _ = self.next_gen(id);
        self.promote(id, watch_gate, watched, at, table);
    }

    fn promote(
        &mut self,
        id: FallbackId,
        watch_gate: Type,
        watched: Vec<u32>,
        at: Span,
        table: &Table,
    ) {
        if self.retired.0.contains(&id) || self.promoted.contains_key(&id) {
            return;
        }
        let resolved_gate = table.resolve(watch_gate);
        if table.holds_open_any(resolved_gate) {
            return;
        }
        let kind_tag = match id {
            FallbackId::Check(_) => 0,
            FallbackId::Held(_) => 1,
        };
        self.promoted.insert(id, ((at.start(), at.end()), kind_tag));
        let ver = self.next_gen(id);
        let mut blocked = 0usize;
        for &root in &watched {
            let root = table.find_root(root);
            if self.producer_count.get(&root).copied().unwrap_or(0) > 0 {
                blocked += 1;
                self.waiting_on_root
                    .entry(root)
                    .or_default()
                    .push((id, ver));
            }
        }
        self.watched_roots.insert(id, watched);
        self.blocked_roots.insert(id, blocked);
        self.promote_epoch.insert(id, self.union_epoch);
        if !self.in_heap.contains(&id) {
            self.unheaped.push(id);
        }
        if blocked == 0 {
            self.push_ready(id, ver);
        }
    }

    fn decrement_producer_root(&mut self, raw_root: u32, table: &Table) {
        let root = table.find_root(raw_root);
        let zero = match self.producer_count.get_mut(&root) {
            Some(count) => {
                *count -= 1;
                *count == 0
            }
            None => false,
        };
        if zero {
            self.producer_count.remove(&root);
            if self.waiting_on_root.contains_key(&root) {
                self.ready_roots.push_back(root);
            }
        }
    }

    fn suspend(&mut self, id: FallbackId, table: &Table) {
        self.promoted.remove(&id);
        self.watched_roots.remove(&id);
        self.blocked_roots.remove(&id);
        self.promote_epoch.remove(&id);
        let _ = self.next_gen(id);
        if let Some(roots) = self.produced.remove(&id) {
            for raw_root in roots {
                self.decrement_producer_root(raw_root, table);
            }
        }
    }

    fn retire(&mut self, id: FallbackId, table: &Table) {
        if !self.retired.insert(id) {
            return;
        }
        if let FallbackId::Check(ob_id) = id {
            self.live_ob.remove(&ob_id);
            self.registered_checks.remove(&ob_id);
        }
        self.suspend(id, table);
    }

    fn reblock_if_produced(&mut self, id: FallbackId, table: &Table) -> bool {
        let Some(watched) = self.watched_roots.get(&id) else {
            return false;
        };
        let mut blocked_set: FxHashSet<u32> = FxHashSet::default();
        for &raw_root in watched {
            let root = table.find_root(raw_root);
            if self.producer_count.get(&root).copied().unwrap_or(0) > 0 {
                blocked_set.insert(root);
            }
        }
        if blocked_set.is_empty() {
            return false;
        }
        let next_ver = self.next_gen(id);
        self.blocked_roots.insert(id, blocked_set.len());
        self.promote_epoch.insert(id, self.union_epoch);
        for root in blocked_set {
            self.waiting_on_root
                .entry(root)
                .or_default()
                .push((id, next_ver));
        }
        true
    }

    fn drain_ready_root(&mut self, raw_root: u32, table: &Table) {
        let root = table.find_root(raw_root);
        if self.producer_count.get(&root).copied().unwrap_or(0) > 0 {
            return;
        }
        let Some(waiters) = self.waiting_on_root.remove(&root) else {
            return;
        };
        for (consumer, ver) in waiters {
            if self.promote_gen.get(&consumer).copied() != Some(ver) {
                continue;
            }
            if let Some(rem) = self.blocked_roots.get_mut(&consumer) {
                *rem = rem.saturating_sub(1);
                if *rem == 0 {
                    self.push_ready(consumer, ver);
                }
            }
        }
    }

    fn pop_next(&mut self, table: &Table) -> Option<FallbackId> {
        loop {
            while let Some((ob_id, ver)) = self.ready_checks.pop_front() {
                let id = FallbackId::Check(ob_id);
                #[cfg(test)]
                FINAL_POP_CANDIDATES.set(FINAL_POP_CANDIDATES.get() + 1);
                if self.promote_gen.get(&id).copied() != Some(ver) {
                    continue;
                }
                if self.promote_epoch.get(&id).copied() != Some(self.union_epoch)
                    && self.reblock_if_produced(id, table)
                {
                    continue;
                }
                return Some(id);
            }
            while let Some((idx, ver)) = self.ready_held.pop_front() {
                let id = FallbackId::Held(idx);
                #[cfg(test)]
                FINAL_POP_CANDIDATES.set(FINAL_POP_CANDIDATES.get() + 1);
                if self.promote_gen.get(&id).copied() != Some(ver) {
                    continue;
                }
                if self.promote_epoch.get(&id).copied() != Some(self.union_epoch)
                    && self.reblock_if_produced(id, table)
                {
                    continue;
                }
                return Some(id);
            }
            if let Some(raw_root) = self.ready_roots.pop_front() {
                self.drain_ready_root(raw_root, table);
                continue;
            }
            if self.promoted.is_empty() {
                return None;
            }
            for id in self.unheaped.drain(..) {
                if !self.retired.0.contains(&id)
                    && let Some(&key) = self.promoted.get(&id)
                    && self.in_heap.insert(id)
                {
                    #[cfg(test)]
                    FINAL_HEAP_OPS.set(FINAL_HEAP_OPS.get() + 1);
                    self.heap.push(Reverse((key.0, key.1, id)));
                }
            }
            while let Some(Reverse((_, _, id))) = self.heap.pop() {
                #[cfg(test)]
                FINAL_HEAP_OPS.set(FINAL_HEAP_OPS.get() + 1);
                #[cfg(test)]
                FINAL_POP_CANDIDATES.set(FINAL_POP_CANDIDATES.get() + 1);
                self.in_heap.remove(&id);
                if self.promoted.contains_key(&id) {
                    return Some(id);
                }
            }
            return None;
        }
    }
}

impl Checker<'_> {
    /// Tries to unify a held argument's open `Kind::Int` target `want` against `value`, returning
    /// the resolved target type.
    fn resolve_held_want(&mut self, at: Span, want: Type, value: &Checked) -> Type {
        if !want.holds_infer() {
            return want;
        }
        if let Ok(e) = value {
            let snap = self.table.snapshot();
            if self.conversion_at(e.ty, want, at).is_some() {
                self.keep_snapshot(snap);
            } else {
                self.table.rollback(snap);
            }
        }
        self.table.resolve(want)
    }

    /// Joins one held argument `value` against its settled target `want`.
    fn join_held_member(&mut self, at: Span, want: Type, mut value: Checked) -> Option<tir::Expr> {
        let heading = Heading {
            head: at,
            whole: at,
            returns: None,
        };
        let mut member = [JoinMember {
            value: &mut value,
            at: Place::Whole,
            label: at,
        }];
        let required = Expectation::Required(want, super::Origin::None);
        // A value that does not take `want` reports here, and its call keeps the `None`.
        // One member under a required type has no conflict, so the form names nothing:
        // each form gives the same report, and `Loop` is one with no fields.
        if self
            .join_form(JoinForm::Loop, heading, &mut member, required, None)
            .is_err()
        {
            return None;
        }
        value.ok()
    }

    /// Classifies one held argument's resolved target type for join or final settlement.
    fn classify_held_final(
        conformances: &tir::Conformances,
        interfaces: &[super::interface::InterfaceInfo],
        scope_bounds: &[super::interface::Bounds],
        loops: &std::cell::RefCell<super::StuckChoices>,
        table: &Table,
        resolved: Type,
    ) -> FinalClass {
        let normal = if resolved.has_assoc() {
            match super::assoc::normalize_unify_with(
                conformances,
                interfaces,
                scope_bounds,
                loops,
                resolved,
            ) {
                Some(done) => done,
                None if !resolved.holds_infer() => return FinalClass::Drop,
                None => resolved,
            }
        } else {
            resolved
        };
        if !normal.holds_infer() {
            return FinalClass::Concrete(normal);
        }
        if table.holds_open_any(normal) {
            return FinalClass::Wait;
        }
        if table.open_assoc_to_watch(normal).is_none() {
            // Keep defaultable open integer roots open so a concrete held value binds them first.
            FinalClass::NonAssoc(normal)
        } else {
            FinalClass::Wait
        }
    }

    /// Settles held arguments inside `within` after a join, passing each settled value to `put`
    /// and re-holding any value that stays open or unplaced.
    pub(super) fn settle_held(
        &mut self,
        within: Span,
        put: &mut dyn FnMut(Span, &mut Option<tir::Expr>),
    ) {
        let mut unplaced_join: Vec<(Span, Type, Checked)> = Vec::new();
        loop {
            let conformances = &self.conformances;
            let interfaces = &self.interfaces;
            let scope_bounds = &self.body.types.bounds;
            let loops = &self.loops;
            let (batch, dropped) = self.table.take_held_ready(Some(within), |table, resolved| {
                match Self::classify_held_final(
                    conformances,
                    interfaces,
                    scope_bounds,
                    loops,
                    table,
                    resolved,
                ) {
                    FinalClass::Concrete(want) | FinalClass::NonAssoc(want) => {
                        HeldReady::Ready(want)
                    }
                    FinalClass::Drop => HeldReady::Drop,
                    FinalClass::Wait => HeldReady::Wait,
                }
            });
            if batch.is_empty() && dropped.is_empty() {
                break;
            }
            for held in dropped {
                self.record_dropped_held(held.at);
                if let Ok(e) = &held.value {
                    self.table.poison_any(e.ty);
                }
            }
            for super::infer::HeldArgument { at, want, value } in batch {
                let want = self.resolve_held_want(at, want, &value);
                if want.holds_infer() {
                    unplaced_join.push((at, want, value));
                    continue;
                }
                let Some(value) = self.join_held_member(at, want, value) else {
                    continue;
                };
                let mut value = Some(value);
                put(at, &mut value);
                if let Some(value) = value {
                    unplaced_join.push((at, want, Ok(value)));
                }
            }
        }
        for (at, want, value) in unplaced_join {
            self.table.hold(at, want, value);
        }
    }

    /// Settles one held argument during final settlement and records the result in `placed`.
    fn settle_one_held_final(
        &mut self,
        held: super::infer::HeldArgument,
        ok: bool,
        placed: &mut FxHashMap<Span, VecDeque<tir::Expr>>,
    ) {
        let super::infer::HeldArgument { at, want, value } = held;
        let resolved = self.resolve_held_want(at, want, &value);
        let want = if resolved.holds_infer() {
            if value.is_ok() {
                let _ = self.commit_default_ints(resolved);
                self.table.resolve(resolved)
            } else {
                self.table.default_open(resolved)
            }
        } else {
            resolved
        };
        let Some(value) = self.join_held_member(at, want, value) else {
            return;
        };
        if ok {
            placed.entry(at).or_default().push_back(value);
        }
    }

    /// Drops one live held slot, poisons its value's `Any` roots, and retires it from `kahn`.
    fn drop_held_slot(
        &mut self,
        idx: usize,
        held_slots: &mut [Option<super::infer::HeldArgument>],
        kahn: &mut FinalKahn,
    ) {
        let held = held_slots[idx]
            .take()
            .expect("slot should hold a live held argument");
        self.record_dropped_held(held.at);
        if let Ok(e) = &held.value {
            self.table.poison_any(e.ty);
        }
        kahn.retire(FallbackId::Held(idx), &self.table);
    }

    /// Merges pending table unions into `kahn` before reading or decrementing producer roots.
    fn drain_final_unions(&mut self, kahn: &mut FinalKahn) {
        for (small, big) in self.table.take_final_unions() {
            kahn.merge_union(small, big, &self.table);
        }
    }

    /// Settles one live held slot and retires it from `kahn`.
    fn settle_held_slot(
        &mut self,
        idx: usize,
        held_slots: &mut [Option<super::infer::HeldArgument>],
        ok: bool,
        placed: &mut FxHashMap<Span, VecDeque<tir::Expr>>,
        kahn: &mut FinalKahn,
    ) {
        let held = held_slots[idx]
            .take()
            .expect("slot should hold a live held argument");
        self.settle_one_held_final(held, ok, placed);
        self.drain_final_unions(kahn);
        kahn.retire(FallbackId::Held(idx), &self.table);
    }

    /// Registers or updates the outside producer roots for `held` in `kahn`, returning `watched`.
    fn register_held_producer(
        &self,
        idx: usize,
        held: &super::infer::HeldArgument,
        kahn: &mut FinalKahn,
    ) -> Vec<u32> {
        let one;
        let other: &[Type] = match &held.value {
            Ok(e) => {
                one = [e.ty];
                &one
            }
            Err(_) => &[],
        };
        let (watched, outside) = self.table.held_watched_and_outside(held.want, other);
        kahn.register_or_update_producer(FallbackId::Held(idx), outside, &self.table);
        watched
    }

    /// Syncs a live deferred value obligation into `kahn`, optionally re-promoting it.
    fn sync_final_check(
        &self,
        id: super::infer::ObligationId,
        watch: Type,
        repromote: bool,
        kahn: &mut FinalKahn,
    ) {
        let Some((arg_span, entry_tys)) = self
            .table_state
            .obligations
            .get(id.0)
            .and_then(super::generic::DeferredCheck::deferred_types)
        else {
            return;
        };
        let watched = if kahn.mark_registered(id) {
            let resolved: Vec<Type> = entry_tys.iter().map(|&ty| self.table.resolve(ty)).collect();
            let (inside, outside) = self.table.assoc_and_outside_roots(&resolved);
            kahn.register_or_update_producer(FallbackId::Check(id), outside, &self.table);
            inside
        } else {
            self.table.open_roots(watch)
        };
        if repromote {
            kahn.repromote(FallbackId::Check(id), watch, watched, arg_span, &self.table);
        } else {
            kahn.promote(FallbackId::Check(id), watch, watched, arg_span, &self.table);
        }
    }

    /// Drains table unions, added and completed obligations, bound nodes, and newly `Int`-watching
    /// obligations recorded during `settle_final_held_in`.
    fn drain_final_events(
        &mut self,
        held_slots: &mut [Option<super::infer::HeldArgument>],
        held_watch: &mut FxHashMap<u32, Vec<usize>>,
        concrete_ready: &mut VecDeque<HeldIdx>,
        non_assoc_ready: &mut VecDeque<HeldIdx>,
        kahn: &mut FinalKahn,
    ) {
        self.drain_final_unions(kahn);
        for ob_idx in self.table.take_final_added() {
            let Some((id, watch, done)) = self.table.obligation_info(ob_idx) else {
                continue;
            };
            if self
                .table_state
                .obligations
                .get(id.0)
                .and_then(super::generic::DeferredCheck::deferred_types)
                .is_none()
            {
                continue;
            }
            kahn.set_live_ob(id, ob_idx);
            if !done {
                self.sync_final_check(id, watch, true, kahn);
            }
        }
        for ob_idx in self.table.take_final_done() {
            let Some((id, _, _)) = self.table.obligation_info(ob_idx) else {
                continue;
            };
            if kahn.live_ob(id) == Some(ob_idx) {
                kahn.retire(FallbackId::Check(id), &self.table);
            }
        }
        for node in self.table.take_final_bound() {
            let Some(indices) = held_watch.remove(&node) else {
                continue;
            };
            for idx in indices {
                #[cfg(test)]
                HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
                let Some(held) = held_slots[idx].as_mut() else {
                    continue;
                };
                let resolved = self.table.resolve(held.want);
                #[cfg(test)]
                HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
                match Self::classify_held_final(
                    &self.conformances,
                    &self.interfaces,
                    &self.body.types.bounds,
                    &self.loops,
                    &self.table,
                    resolved,
                ) {
                    FinalClass::Concrete(want) => {
                        held.want = want;
                        concrete_ready.push_back(HeldIdx(idx));
                    }
                    FinalClass::NonAssoc(want) => {
                        held.want = want;
                        non_assoc_ready.push_back(HeldIdx(idx));
                    }
                    FinalClass::Drop => self.drop_held_slot(idx, held_slots, kahn),
                    FinalClass::Wait => {
                        if let Some(root) = pick_held_watch_root(&self.table, resolved) {
                            held_watch.entry(root).or_default().push(idx);
                        }
                        if !self.table.holds_open_any(resolved)
                            && !kahn.is_promoted(FallbackId::Held(idx))
                        {
                            let watched = self.register_held_producer(idx, held, kahn);
                            kahn.promote(
                                FallbackId::Held(idx),
                                resolved,
                                watched,
                                held.at,
                                &self.table,
                            );
                        }
                    }
                }
            }
        }
        for ob_idx in self.table.take_int_woken() {
            let Some((id, watch, _)) = self.table.obligation_info(ob_idx) else {
                continue;
            };
            if kahn.live_ob(id) != Some(ob_idx) {
                continue;
            }
            self.sync_final_check(id, watch, false, kahn);
        }
    }

    /// Drops failed defaults and cascades poison across remaining held slots in linear time.
    fn drop_failed_held_final(
        &mut self,
        held_slots: &mut [Option<super::infer::HeldArgument>],
    ) -> Vec<super::infer::HeldArgument> {
        let mut target_waiters: FxHashMap<Type, Vec<usize>> = FxHashMap::default();
        let mut drop_queue: VecDeque<usize> = VecDeque::new();
        for (idx, slot) in held_slots.iter().enumerate() {
            let Some(held) = slot else { continue };
            let resolved = self.table.resolve(held.want);
            #[cfg(test)]
            HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
            target_waiters.entry(resolved).or_default().push(idx);
        }

        let mut live_dag = super::infer::LiveAnyDag::default();
        let mut dead_targets: Vec<Type> = Vec::new();
        for &target in target_waiters.keys() {
            if !live_dag.register(&self.table, target) {
                dead_targets.push(target);
            }
        }
        for target in dead_targets {
            let waiters = target_waiters
                .remove(&target)
                .expect("dead target should exist in target_waiters");
            drop_queue.extend(waiters);
        }

        let mut poison_seen: FxHashSet<Type> = FxHashSet::default();
        let mut dead_types: VecDeque<Type> = VecDeque::new();
        while let Some(idx) = drop_queue.pop_front() {
            let held = held_slots[idx]
                .take()
                .expect("queued drop slot should be live");
            #[cfg(test)]
            HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
            self.record_dropped_held(held.at);
            if let Ok(e) = &held.value {
                self.table.poison_any_in(e.ty, &mut poison_seen, |root| {
                    live_dag.poison_root(root, &mut dead_types);
                });
                while let Some(dead) = dead_types.pop_front() {
                    if let Some(waiters) = target_waiters.remove(&dead) {
                        drop_queue.extend(waiters);
                    }
                    live_dag.propagate_dead(dead, &mut dead_types);
                }
            }
        }

        held_slots.iter_mut().filter_map(Option::take).collect()
    }

    /// Linear, producer-ordered final settlement for held arguments and deferred value checks.
    #[expect(
        clippy::too_many_lines,
        reason = "three-step final settlement coordinates concrete held, Kahn fallback, and drop"
    )]
    pub(super) fn settle_final_held_in(
        &mut self,
        ok: bool,
        placed: &mut FxHashMap<Span, VecDeque<tir::Expr>>,
    ) {
        self.table.set_track_final(true);
        let mut held_slots: Vec<Option<super::infer::HeldArgument>> =
            self.table.drain_held().into_iter().map(Some).collect();
        let mut held_watch: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
        let mut concrete_ready: VecDeque<HeldIdx> = VecDeque::new();
        let mut non_assoc_ready: VecDeque<HeldIdx> = VecDeque::new();
        let mut initial_held: Vec<(usize, Type, Span)> = Vec::new();
        let mut kahn = FinalKahn::default();
        let mut roots_cache: FxHashMap<Type, Vec<u32>> = FxHashMap::default();
        let mut class_cache: FxHashMap<Type, (FinalClass, bool)> = FxHashMap::default();
        let mut defaulting_cache = super::infer::DefaultingCache::default();

        for (idx, slot) in held_slots.iter_mut().enumerate() {
            let Some(held) = slot.as_mut() else { continue };
            let resolved = self.table.resolve(held.want);
            #[cfg(test)]
            HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
            let (class, has_open_any) = *class_cache.entry(resolved).or_insert_with(|| {
                let class = Self::classify_held_final(
                    &self.conformances,
                    &self.interfaces,
                    &self.body.types.bounds,
                    &self.loops,
                    &self.table,
                    resolved,
                );
                let has_open_any =
                    matches!(class, FinalClass::Wait) && self.table.holds_open_any(resolved);
                (class, has_open_any)
            });
            match class {
                FinalClass::Concrete(want) => {
                    held.want = want;
                    concrete_ready.push_back(HeldIdx(idx));
                }
                FinalClass::NonAssoc(want) => {
                    held.want = want;
                    non_assoc_ready.push_back(HeldIdx(idx));
                }
                FinalClass::Drop => {
                    let held = slot.take().expect("slot should hold a live held argument");
                    self.record_dropped_held(held.at);
                    if let Ok(e) = &held.value {
                        self.table.poison_any(e.ty);
                    }
                }
                FinalClass::Wait => {
                    let roots = cached_open_roots(&self.table, &mut roots_cache, resolved);
                    let root = pick_watch_root_from(&self.table, roots)
                        .expect("waiting held target should have an open root");
                    held_watch.entry(root).or_default().push(idx);
                    if !has_open_any {
                        initial_held.push((idx, resolved, held.at));
                    }
                }
            }
        }
        drop(class_cache);

        // Seed unified Kahn producer counts from every live waiting deferred check and `Held`
        // entry (including `Any`-watching items) before promoting `Int`-only items.
        let mut initial_checks: Vec<(super::infer::ObligationId, Type, Vec<u32>, Span)> =
            Vec::new();
        for (ob_idx, id, watch) in self.table.active_obligations() {
            let Some((arg_span, entry_tys)) = self
                .table_state
                .obligations
                .get(id.0)
                .and_then(super::generic::DeferredCheck::deferred_types)
            else {
                continue;
            };
            kahn.set_live_ob(id, ob_idx);
            kahn.mark_registered(id);
            let resolved: Vec<Type> = entry_tys.iter().map(|&ty| self.table.resolve(ty)).collect();
            let (inside, outside) = self.table.assoc_and_outside_roots(&resolved);
            kahn.register_or_update_producer(FallbackId::Check(id), outside, &self.table);
            initial_checks.push((id, watch, inside, arg_span));
        }
        for (idx, slot) in held_slots.iter().enumerate() {
            let Some(held) = slot else { continue };
            let Ok(e) = &held.value else { continue };
            let val_key = ensure_cached_open_roots(&self.table, &mut roots_cache, e.ty);
            if roots_cache[&val_key].is_empty() {
                continue;
            }
            let want_key = ensure_cached_open_roots(&self.table, &mut roots_cache, held.want);
            let outside =
                super::infer::outside_roots(&roots_cache[&want_key], &roots_cache[&val_key]);
            kahn.register_or_update_producer(FallbackId::Held(idx), outside, &self.table);
        }
        for (id, check_watch, inside, at) in initial_checks {
            kahn.promote(FallbackId::Check(id), check_watch, inside, at, &self.table);
        }
        for (idx, resolved, at) in initial_held {
            let watched = cached_open_roots(&self.table, &mut roots_cache, resolved).to_vec();
            kahn.promote(FallbackId::Held(idx), resolved, watched, at, &self.table);
        }
        drop(roots_cache);

        loop {
            while let Some(HeldIdx(idx)) = concrete_ready.pop_front() {
                if held_slots[idx].is_none() {
                    continue;
                }
                self.settle_held_slot(idx, &mut held_slots, ok, placed, &mut kahn);
                self.drain_final_events(
                    &mut held_slots,
                    &mut held_watch,
                    &mut concrete_ready,
                    &mut non_assoc_ready,
                    &mut kahn,
                );
            }
            if let Some(HeldIdx(idx)) = non_assoc_ready.pop_front() {
                if let Some(held) = held_slots[idx].as_mut() {
                    let current = self.table.resolve(held.want);
                    let resolved = self.resolve_held_want(held.at, current, &held.value);
                    held.want = resolved;
                    self.drain_final_unions(&mut kahn);
                    if resolved.holds_infer() {
                        debug_assert!(
                            !self.table.holds_open_any(resolved),
                            "non-assoc ready held target should never gain an open Any root"
                        );
                        let root = pick_held_watch_root(&self.table, resolved)
                            .expect("open held target should have a watch root");
                        held_watch.entry(root).or_default().push(idx);
                        let watched = self.register_held_producer(idx, held, &mut kahn);
                        kahn.repromote(
                            FallbackId::Held(idx),
                            resolved,
                            watched,
                            held.at,
                            &self.table,
                        );
                    } else {
                        self.settle_held_slot(idx, &mut held_slots, ok, placed, &mut kahn);
                    }
                    self.drain_final_events(
                        &mut held_slots,
                        &mut held_watch,
                        &mut concrete_ready,
                        &mut non_assoc_ready,
                        &mut kahn,
                    );
                }
                continue;
            }
            let Some(next) = kahn.pop_next(&self.table) else {
                break;
            };
            match next {
                FallbackId::Check(id) => {
                    let Some(ob_idx) = kahn.live_ob(id) else {
                        kahn.retire(FallbackId::Check(id), &self.table);
                        continue;
                    };
                    let Some((_, watch, done)) = self.table.obligation_info(ob_idx) else {
                        kahn.retire(FallbackId::Check(id), &self.table);
                        continue;
                    };
                    if done {
                        kahn.retire(FallbackId::Check(id), &self.table);
                        continue;
                    }
                    if self
                        .table_state
                        .obligations
                        .get(id.0)
                        .and_then(super::generic::DeferredCheck::deferred_types)
                        .is_none()
                    {
                        kahn.retire(FallbackId::Check(id), &self.table);
                        continue;
                    }
                    #[cfg(test)]
                    super::mut_args::DEFERRED_CHECK_STEPS
                        .set(super::mut_args::DEFERRED_CHECK_STEPS.get() + 1);
                    let resolved_watch = self.table.resolve(watch);
                    if self.table.holds_open_any(resolved_watch) {
                        self.table.mark_obligation_done(ob_idx);
                        self.report_deferred_check(id);
                    } else {
                        let _bound = self.commit_default_ints(resolved_watch);
                        if !self.table.obligation_info(ob_idx).is_none_or(|(_, _, d)| d) {
                            self.table.mark_obligation_done(ob_idx);
                            self.report_deferred_check(id);
                        }
                    }
                    self.drain_deferred_join_placed(placed);
                    self.drain_final_events(
                        &mut held_slots,
                        &mut held_watch,
                        &mut concrete_ready,
                        &mut non_assoc_ready,
                        &mut kahn,
                    );
                }
                FallbackId::Held(idx) => {
                    let Some(held) = held_slots[idx].as_mut() else {
                        kahn.retire(FallbackId::Held(idx), &self.table);
                        continue;
                    };
                    let resolved = self.table.resolve(held.want);
                    debug_assert!(
                        !self.table.holds_open_any(resolved),
                        "FinalKahn should promote only Int-only held arguments"
                    );
                    #[cfg(test)]
                    HELD_FINAL_STEPS.set(HELD_FINAL_STEPS.get() + 1);
                    if self.table.open_assoc_to_watch(resolved).is_none() {
                        self.settle_held_slot(idx, &mut held_slots, ok, placed, &mut kahn);
                        self.drain_final_events(
                            &mut held_slots,
                            &mut held_watch,
                            &mut concrete_ready,
                            &mut non_assoc_ready,
                            &mut kahn,
                        );
                    } else if let Some((normalized, used_default_roots)) =
                        self.table.normalize_open_defaulting_with(
                            &self.conformances,
                            &self.loops,
                            resolved,
                            &mut defaulting_cache,
                        )
                    {
                        if held.value.is_err() {
                            held.want = normalized;
                            self.settle_held_slot(idx, &mut held_slots, ok, placed, &mut kahn);
                            self.drain_final_events(
                                &mut held_slots,
                                &mut held_watch,
                                &mut concrete_ready,
                                &mut non_assoc_ready,
                                &mut kahn,
                            );
                            continue;
                        }
                        let bound_any = self.commit_default_int_roots(&used_default_roots);
                        let _ = bound_any;
                        self.drain_final_unions(&mut kahn);
                        let after = self.table.resolve(held.want);
                        debug_assert!(
                            after.has_assoc(),
                            "defaulting roots cannot remove an associated type before normalization"
                        );
                        let normal = super::assoc::normalize_unify_with(
                            &self.conformances,
                            &self.interfaces,
                            &self.body.types.bounds,
                            &self.loops,
                            after,
                        );
                        match normal {
                            Some(want) if !want.holds_infer() => {
                                held.want = want;
                                self.settle_held_slot(idx, &mut held_slots, ok, placed, &mut kahn);
                            }
                            Some(want) if self.table.open_assoc_to_watch(want).is_none() => {
                                debug_assert!(
                                    !self.table.holds_open_any(want),
                                    "numeric-only defaulting should not produce an open Any target"
                                );
                                held.want = want;
                                non_assoc_ready.push_back(HeldIdx(idx));
                            }
                            None if !after.holds_infer() => {
                                self.drop_held_slot(idx, &mut held_slots, &mut kahn);
                            }
                            other => {
                                let want = other.unwrap_or(after);
                                debug_assert!(
                                    bound_any
                                        && want.holds_infer()
                                        && !self.table.holds_open_any(want),
                                    "shifted defaulting target should stay open numeric-only after binding a root"
                                );
                                held.want = want;
                                let root = pick_held_watch_root(&self.table, want)
                                    .expect("shifted open held target should have a watch root");
                                held_watch.entry(root).or_default().push(idx);
                                let watched = self.register_held_producer(idx, held, &mut kahn);
                                kahn.repromote(
                                    FallbackId::Held(idx),
                                    want,
                                    watched,
                                    held.at,
                                    &self.table,
                                );
                            }
                        }
                        self.drain_final_events(
                            &mut held_slots,
                            &mut held_watch,
                            &mut concrete_ready,
                            &mut non_assoc_ready,
                            &mut kahn,
                        );
                    } else {
                        for root in self.table.open_roots(resolved) {
                            held_watch.entry(root).or_default().push(idx);
                        }
                        kahn.suspend(FallbackId::Held(idx), &self.table);
                    }
                }
            }
        }

        let remaining = self.drop_failed_held_final(&mut held_slots);
        self.table.restore_held(remaining);
        self.table.set_track_final(false);
    }

    /// The type that the join of `members` takes, with no report and no bind: `None` when it has
    /// no candidate, no type or no value. Under `required`, that type when each member takes it.
    pub(super) fn join_type(
        &mut self,
        members: &mut [JoinMember<'_>],
        hole: Option<Symbol>,
        required: Option<Type>,
    ) -> Option<Type> {
        match self.join_members(members, hole, None, required) {
            Ok(Joined::Typed(ty)) => Some(ty),
            Ok(Joined::Untyped | Joined::Never) | Err(_) => None,
        }
    }

    /// The one type that the groups and the made parts of `conflict` give its parameter, when
    /// they all unify: an open literal takes the type of a sibling, as in `[1, t]`.
    fn one_part(&mut self, conflict: &Conflict) -> Option<Type> {
        let groups = conflict.groups.iter().map(|group| group.ty);
        let types: Vec<Type> = groups
            .chain(conflict.parts.iter().map(|&(_, ty)| ty))
            .collect();
        let (&first, rest) = types.split_first().filter(|_| !conflict.misfit)?;
        let snapshot = self.table.snapshot();
        let one = rest.iter().all(|&ty| {
            self.table
                .unify_use_with(
                    first,
                    ty,
                    Span::new(0, 0),
                    |t| {
                        super::assoc::normalize_unify_with(
                            &self.conformances,
                            &self.interfaces,
                            &self.body.types.bounds,
                            &self.loops,
                            t,
                        )
                    },
                    |base, iface, args| {
                        super::assoc::assoc_may_normalize_open(
                            &self.conformances,
                            base,
                            iface,
                            args,
                        )
                    },
                )
                .is_ok()
        });
        self.table.rollback(snapshot);
        let known = types
            .iter()
            .map(|&ty| self.table.resolve(ty))
            .find(|ty| !ty.holds_infer());
        one.then(|| known.unwrap_or(first))
    }

    /// Reports the held conflict of each call in `members` that waits with one (see
    /// `OpenEntry`), and gives the first report. A call that one of `candidates`, the types of the
    /// failed join, opens is no mistake: its held conflict is dropped, and the join reports. A
    /// member at a part of its parameter takes a candidate at its place (`hole`).
    fn held_conflicts(
        &mut self,
        members: &mut [JoinMember<'_>],
        candidates: &[Type],
        hole: Option<Symbol>,
    ) -> Option<Reported> {
        for member in members.iter_mut() {
            let at: Vec<Type> = (candidates.iter())
                .map(|&ty| target(member.at, hole, ty))
                .collect();
            if let Ok(e) = &mut *member.value {
                self.drop_opened(e, &at);
            }
        }
        let mut first = None;
        for member in members.iter_mut() {
            if let Ok(e) = &mut *member.value
                && let Some(reported) = self.held_conflict_in(e)
            {
                first.get_or_insert(reported);
            }
        }
        first
    }

    /// Whether a call at a value position of `e` waits with a held conflict: then `e` fits only
    /// where the open form of that call fits, which a bare variable does not show.
    pub(super) fn holds_conflict(&self, e: &mut tir::Expr) -> bool {
        if (self.table.open_call(e)).is_some_and(|call| self.table.open_entry(call).conflicts()) {
            return true;
        }
        let mut found = false;
        ensure_stack(|| {
            value_positions(e, &mut |child| found = found || self.holds_conflict(child));
        });
        found
    }

    /// Drops the held conflict of each call at a value position of `e` that one of `candidates`
    /// opens. Each test runs under a snapshot, which it rolls back.
    fn drop_opened(&mut self, e: &mut tir::Expr, candidates: &[Type]) {
        if let Some(call) = self.table.open_call(e) {
            self.drop_held_if_opened(call, e, candidates);
        }
        // An element converts to the element type of a candidate, not to the candidate.
        let elements: Vec<Type>;
        let candidates = if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. }) {
            elements = (candidates.iter())
                .filter_map(|&ty| match self.table.resolve(ty).kind() {
                    TypeKind::Array(element) => Some(element),
                    _ => None,
                })
                .collect();
            &elements
        } else {
            candidates
        };
        ensure_stack(|| value_positions(e, &mut |child| self.drop_opened(child, candidates)));
    }

    /// Reports the held conflict of each call at a value position of `e` that waits with one, and
    /// poisons its type. It gives the first report.
    pub(super) fn held_conflict_in(&mut self, e: &mut tir::Expr) -> Option<Reported> {
        if let Some(call) = self.table.open_call(e)
            && let Some(reported) = self.report_held(call)
        {
            self.table.poison(e.ty);
            return Some(reported);
        }
        let mut first = None;
        ensure_stack(|| {
            value_positions(e, &mut |child| {
                if let Some(reported) = self.held_conflict_in(child) {
                    first.get_or_insert(reported);
                }
            });
        });
        first
    }

    /// E0050 at each call inside `within` that waits with a parameter that `ty` leaves open with
    /// no type, as on `main`: `cannot infer` that parameter, not the type of a `None`. The outer
    /// call reports first, then the calls in source order. A report poisons the open type, so a
    /// call inside it that shares the type reports nothing. It gives the first report. A call
    /// that reports, or that has no open parameter left, leaves `waits`: each call is reported
    /// once, and a later value does not read it again.
    pub(super) fn open_waits(&mut self, ty: Type, within: Span) -> Option<Reported> {
        let mut roots = self.table.unsettled_non_local_roots(ty);
        if roots.is_empty() {
            return None;
        }
        let (start, end) = (within.start(), within.end());
        let keys: Vec<WaitKey> = (self.table_state.waits.range((start, Reverse(usize::MAX))..))
            .map(|(&key, _)| key)
            .take_while(|&(at, _)| at < end)
            .filter(|&(_, Reverse(to))| to <= end)
            .collect();
        let mut first = None;
        for key in keys {
            let Some(mut waits) = self.table_state.waits.remove(&key) else {
                continue;
            };
            let mut reported_call = false;
            waits.retain(|&(var, ref open)| {
                #[cfg(test)]
                WAITS_READ.set(WAITS_READ.get() + 1);
                let open_here = self.table.open_roots(var);
                if !reported_call && open_here.iter().any(|r| roots.contains(r)) {
                    let reported = self.error(open.kind(true));
                    self.table.poison_non_local(var);
                    roots.retain(|r| !open_here.contains(r));
                    first.get_or_insert(reported);
                    reported_call = true;
                    return false;
                }
                !open_here.is_empty()
            });
            if reported_call {
                for (var, _) in waits {
                    let open_here = self.table.open_roots(var);
                    self.table.poison_non_local(var);
                    roots.retain(|r| !open_here.contains(r));
                }
            } else if !waits.is_empty() {
                self.table_state.waits.insert(key, waits);
            }
        }
        first
    }

    /// The candidate that each member takes with the fewest wraps. Each test runs under a
    /// snapshot, which it rolls back: the join binds nothing. A required type decides the join
    /// also when a member is left out. `hole` is the `T` of a call's
    /// `Place::Part` members, and the member at `fixed` converts by unification only.
    fn join_members(
        &mut self,
        members: &mut [JoinMember<'_>],
        hole: Option<Symbol>,
        fixed: Option<usize>,
        required: Option<Type>,
    ) -> Result<Joined, Conflict> {
        self.join_members_raw(members, hole, fixed, required)
            .map_err(|taking| self.conflict(members, &taking, hole, fixed))
    }

    fn join_members_raw(
        &mut self,
        members: &mut [JoinMember<'_>],
        hole: Option<Symbol>,
        fixed: Option<usize>,
        required: Option<Type>,
    ) -> Result<Joined, Vec<usize>> {
        let mut taking = Vec::new();
        let mut left_out = false;
        for (i, member) in members.iter().enumerate() {
            match member_type(member.value) {
                Some(Type::NEVER) => {}
                Some(_) => taking.push(i),
                None => left_out = true,
            }
        }
        if taking.is_empty() && !left_out {
            return Ok(Joined::Never);
        }
        // Without its poisoned member, a join needs a required type or a member with a stated
        // type. An open `Kind::Float` literal counts as stated.
        let stated = |c: &Self, i: usize| {
            member_type(members[i].value).is_some_and(|ty| {
                let resolved = c.table.resolve(ty);
                !resolved.holds_infer() || c.table.is_open_float(resolved)
            })
        };
        if required.is_none() && left_out && !taking.iter().any(|&i| stated(self, i)) {
            return Ok(Joined::Untyped);
        }
        // The first candidate is the top of the first member. When it holds with no wrap, no
        // later candidate is chosen, so the join tests it before it finds the others: the leaves
        // of a nested array cost one step for each layer above them.
        let first = match required {
            Some(ty) => Some(ty),
            None => self.first_candidate(members, &taking, hole),
        };
        let mut best: Fewest = None;
        // The best candidate that breaks only a bound of a closed call: when no candidate holds,
        // the join takes it, and the bound reports (E0154).
        let mut broken: Fewest = None;
        if let Some(first) = first {
            self.test_candidate(
                members,
                (&taking, hole, fixed, required),
                first,
                (&mut best, &mut broken),
            );
        }
        if required.is_none() && !matches!(best, Some((0, _))) {
            let candidates = self.candidates(members, &taking, hole);
            debug_assert!(
                first.is_none_or(|first| candidates.first() == Some(&first)),
                "the first candidate should be the top of the first member"
            );
            for candidate in candidates.into_iter().skip(usize::from(first.is_some())) {
                self.test_candidate(
                    members,
                    (&taking, hole, fixed, required),
                    candidate,
                    (&mut best, &mut broken),
                );
                // No later candidate takes fewer wraps.
                if matches!(best, Some((0, _))) {
                    break;
                }
            }
        }
        match best.or(broken) {
            Some((_, ty)) => Ok(Joined::Typed(ty)),
            None => Err(taking),
        }
    }

    /// Whether `e` is an unsettled nested join whose open `Any` placeholder should be skipped.
    /// Uses `shallow` to stay linear on open structs.
    fn open_join_placeholder(&self, hole: Option<Symbol>, at: Place, e: &tir::Expr) -> bool {
        if self.settled_coalesce(e) || (hole.is_some() && !matches!(at, Place::Part { .. })) {
            return false;
        }
        let mut ty = self.table.shallow(e.ty);
        while let TypeKind::Optional(inner) = ty.kind() {
            ty = self.table.shallow(inner);
        }
        self.table.is_open_any(ty) && self.enter(e, e.ty).is_some()
    }

    /// The first candidate of `candidates`: the top of the first member that takes part, found
    /// without the leaves inside it. `None` when that top gives no candidate.
    fn first_candidate(
        &self,
        members: &[JoinMember<'_>],
        taking: &[usize],
        hole: Option<Symbol>,
    ) -> Option<Type> {
        let member = &members[*taking.first()?];
        if let Ok(e) = &*member.value
            && self.open_join_placeholder(hole, member.at, e)
        {
            return None;
        }
        match member.at {
            Place::Split { part, .. } => Some(self.table.resolve(part)),
            Place::Whole => member_type(member.value),
            Place::Part { place, .. } => {
                let ty = self.table.resolve(member_type(member.value)?);
                hole.and_then(|hole| part_at(&self.table, self.table.resolve(place), hole, ty))
            }
        }
    }

    /// Tests `candidate` for the join of `members`, and keeps it in `best` or `broken` when it
    /// takes fewer wraps. `taking`, `hole`, `fixed` and `required` are as in `join_members`.
    fn test_candidate(
        &mut self,
        members: &mut [JoinMember<'_>],
        (taking, hole, fixed, required): (&[usize], Option<Symbol>, Option<usize>, Option<Type>),
        candidate: Type,
        (best, broken): (&mut Fewest, &mut Fewest),
    ) {
        #[cfg(test)]
        CANDIDATES.set(CANDIDATES.get() + 1);
        let mark = self.candidate_snapshot();
        let mut wraps = Some(0);
        for &i in taking {
            let target = target(members[i].at, hole, candidate);
            let Some(more) = self.member_converts(&mut members[i], target, fixed == Some(i)) else {
                wraps = None;
                break;
            };
            wraps = wraps.map(|n| n + more);
        }
        // A bound of an open form that the candidate closes can fail. Then the candidate fails,
        // so the result does not depend on the order of the members. A bound of a closed call that
        // the candidate breaks makes the candidate the last choice. So the call's result wraps at
        // another candidate if one holds. Under a required type the bound reports (E0154).
        if !self.candidate_bounds_hold(mark.bounds) {
            wraps = None;
        }
        let holds = required.is_some() || self.ready_bounds_hold(mark.table);
        self.rollback_candidate(mark);
        let choice = if holds { best } else { broken };
        if let Some(wraps) = wraps
            && choice.is_none_or(|(least, _)| wraps < least)
        {
            *choice = Some((wraps, candidate));
        }
    }

    /// The candidates of a join, one per key (`Table::key`): the type of each member, and of each
    /// nested member (a leaf) inside the positions around it. A nested member is a member. So
    /// when a member is optional, each other member's type with `?` added at its position is a
    /// candidate too (rule A). For a `Place::Part` member, each is its part at `hole`.
    fn candidates(
        &self,
        members: &mut [JoinMember<'_>],
        taking: &[usize],
        hole: Option<Symbol>,
    ) -> Vec<Type> {
        enum Lifted {
            Ready(Type),
            At(Place, Type),
        }
        let optional =
            |c: &Self, ty: Type| matches!(c.table.resolve(ty).kind(), TypeKind::Optional(_));
        // Each member's top, then its nested members: the candidate, its lifted form (resolved
        // lazily when another member is optional), and whether the member's own type is optional.
        let mut found: Vec<(Type, Lifted, bool)> = Vec::new();
        for &i in taking {
            let member = &mut members[i];
            // A split member is one top: its part, which has no nested member.
            if let Place::Split { part, .. } = member.at {
                let part = self.table.resolve(part);
                found.push((
                    part,
                    Lifted::Ready(Type::optional(part)),
                    optional(self, part),
                ));
                continue;
            }
            let (leaves, has_top) = self.candidate_leaves(member, hole);
            let at = member.at;
            for (k, leaf) in leaves.into_iter().enumerate() {
                let is_top = has_top && k == 0;
                // A nested member that is no optional at an optional place converts at its top, as
                // a top does: its part is then its own type (`1` in `[1]` at `[T?]` gives `i64`).
                let Some(around) = (match at {
                    Place::Part { place, .. } => hole.and_then(|hole| {
                        let (place, ty) =
                            (self.table.resolve(place), self.table.resolve(leaf.around));
                        leaf_part(&self.table, place, hole, ty, leaf.depth)
                    }),
                    Place::Whole | Place::Split { .. } => Some(leaf.around),
                }) else {
                    continue;
                };
                // A top is optional by its part at `hole`. A nested member is optional by its own
                // type or by a `Some` around it, as the leaf `x` of a branch `Some(x)`. The `?` of
                // a top goes on its part, as `?` added at `[T]` has no part at `T`.
                let (own, lifted) = if is_top {
                    (
                        optional(self, around),
                        Lifted::Ready(Type::optional(around)),
                    )
                } else {
                    (
                        leaf.wrapped || optional(self, leaf.ty),
                        Lifted::At(at, leaf.lifted),
                    )
                };
                found.push((around, lifted, own));
            }
        }
        let optionals = found.iter().filter(|&&(.., own)| own).count();
        let mut keys = FxHashSet::default();
        let mut candidates = Vec::new();
        let mut add = |c: &Self, ty: Type| {
            if keys.insert(c.table.key(ty)) {
                candidates.push(ty);
            }
        };
        for &(around, ref lifted, own) in &found {
            add(self, around);
            if optionals > usize::from(own) {
                let lifted = match *lifted {
                    Lifted::Ready(ty) | Lifted::At(Place::Whole, ty) => Some(ty),
                    Lifted::At(Place::Part { place, .. }, ty) => {
                        let (place, ty) = (self.table.resolve(place), self.table.resolve(ty));
                        hole.and_then(|hole| part_at(&self.table, place, hole, ty))
                    }
                    Lifted::At(Place::Split { part, .. }, _) => Some(part),
                };
                if let Some(lifted) = lifted {
                    add(self, lifted);
                }
                // The `?` added at the top of the member too: a nested member in an element gives
                // `[t?]` inside and `[t]?` at the top. For other positions the two are one type.
                add(self, Type::optional(around));
            }
        }
        // Each candidate above adds at most one `?`. Optional leaves at more depths, as in
        // `[[[1, None], None], None]`, need a `?` at each: the merge of all the leaves has them.
        // Without it, the open top of the first member decides, by the order of its leaves.
        if optionals > 1
            && let Some(first) = found.first().map(|&(around, ..)| around)
        {
            let mut clashed = false;
            let mut memo = FxHashMap::default();
            let skeleton = found[1..].iter().fold(first, |acc, &(around, ..)| {
                self.merge_skeleton_memo(acc, around, &mut clashed, &mut memo)
            });
            if clashed {
                self.add_clashed_candidates(
                    found.iter().map(|&(around, ..)| around),
                    skeleton,
                    &mut |filled| add(self, filled),
                );
            } else {
                add(self, skeleton);
            }
        }
        candidates
    }

    /// Groups conflicting `any`-bearing candidate types by shape and fills `clash()` holes in
    /// `skeleton` with each merged seed.
    fn add_clashed_candidates(
        &self,
        arounds: impl Iterator<Item = Type>,
        skeleton: Type,
        add: &mut impl FnMut(Type),
    ) {
        #[derive(Default)]
        struct SeedBucket {
            closed: FxHashMap<Type, Type>,
            open: FxHashMap<Type, FxHashMap<Type, Type>>,
        }
        let hole = clash();
        let mut grouped: FxHashMap<Type, SeedBucket> = FxHashMap::default();
        let mut key_memo = FxHashMap::default();
        let mut strip_closed_memo = FxHashMap::default();
        let mut strip_open_memo = FxHashMap::default();
        let mut mask_memo = FxHashMap::default();
        let mut can_fill_memo = FxHashMap::default();
        let mut fill_memo = FxHashMap::default();
        for around in arounds {
            let resolved = self.table.resolve(around);
            if !resolved.holds_any()
                || !can_fill_clash(&self.table, resolved, skeleton, hole, &mut can_fill_memo)
            {
                continue;
            }
            let key = any_seed_key_memo(resolved, &mut key_memo);
            let bucket = grouped.entry(key).or_default();
            if !resolved.holds_infer() {
                // Two closed seeds merge only when identical up to `?` layers.
                let closed_key = strip_optionals(resolved, None, &mut strip_closed_memo);
                if let Some(existing) = bucket.closed.get_mut(&closed_key) {
                    if let Some(merged) = self.merge(*existing, resolved) {
                        *existing = merged;
                    }
                } else {
                    bucket.closed.insert(closed_key, resolved);
                }
                continue;
            }
            // Open seeds with the same infer mask merge only when their concrete heads agree.
            let mask = open_infer_mask(resolved, hole, &mut mask_memo);
            let open_key = strip_optionals(resolved, Some(hole), &mut strip_open_memo);
            let by_key = bucket.open.entry(mask).or_default();
            if let Some(existing) = by_key.get_mut(&open_key) {
                if let Some(merged) = self.merge(*existing, resolved) {
                    *existing = merged;
                }
            } else {
                by_key.insert(open_key, resolved);
            }
        }
        for bucket in grouped.into_values() {
            let merged_open: Vec<Type> = if bucket.open.len() <= 1 {
                bucket
                    .open
                    .into_values()
                    .flat_map(FxHashMap::into_values)
                    .collect()
            } else {
                let mut merged: Vec<Type> = Vec::new();
                for seed in bucket.open.into_values().flat_map(FxHashMap::into_values) {
                    let mut merged_into = false;
                    for existing in &mut merged {
                        if let Some(m) = self.merge(*existing, seed) {
                            *existing = m;
                            merged_into = true;
                            break;
                        }
                    }
                    if !merged_into {
                        merged.push(seed);
                    }
                }
                merged
            };
            for seed in bucket.closed.into_values().chain(merged_open) {
                if let Some(filled) = self.fill_clash_memo(seed, skeleton, &mut fill_memo) {
                    add(filled);
                }
            }
        }
    }

    /// Collects the candidate leaves of `member` and whether index 0 is the member's own top.
    /// An unsettled nested join holds an open `Any` placeholder at its top, so candidates come
    /// from its leaves unless it has no value leaves.
    fn candidate_leaves(
        &self,
        member: &mut JoinMember<'_>,
        hole: Option<Symbol>,
    ) -> (Vec<Leaf>, bool) {
        let mut leaves = Vec::new();
        let mut has_top = true;
        match &mut *member.value {
            Ok(e) => {
                if self.open_join_placeholder(hole, member.at, e) {
                    nested_leaves(e, &mut leaves);
                    if leaves.is_empty() {
                        leaves.insert(0, Leaf::of(e));
                    } else {
                        has_top = false;
                    }
                } else {
                    leaves.push(Leaf::of(e));
                    if !self.settled_coalesce(e) {
                        nested_leaves(e, &mut leaves);
                    }
                }
            }
            Err(poisoned) => leaves.extend(poisoned.ty.map(|ty| Leaf::new(member.label, ty))),
        }
        (leaves, has_top)
    }

    /// The type that has each `?` of `a` and of `b`, at the same positions, or `None` when their
    /// shapes differ. An open variable takes the shape of the other side. It binds nothing.
    fn merge(&self, a: Type, b: Type) -> Option<Type> {
        let mut clashed = false;
        let mut memo = FxHashMap::default();
        let ty = self.merge_skeleton_memo(a, b, &mut clashed, &mut memo);
        (!clashed).then_some(ty)
    }

    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn merge_skeleton(&self, a: Type, b: Type, clashed: &mut bool) -> Type {
        self.merge_skeleton_memo(a, b, clashed, &mut FxHashMap::default())
    }

    /// Like `merge`, but replaces differing concrete or interface heads with `clash()` and sets
    /// `clashed` instead of returning `None`.
    fn merge_skeleton_memo(
        &self,
        a: Type,
        b: Type,
        clashed: &mut bool,
        memo: &mut FxHashMap<(Type, Type), (Type, bool)>,
    ) -> Type {
        let (a, b) = (self.table.shallow(a), self.table.shallow(b));
        if let Some(&(cached, entry_clashed)) = memo.get(&(a, b)) {
            *clashed |= entry_clashed;
            return cached;
        }
        #[cfg(test)]
        MERGE_STEPS.set(MERGE_STEPS.get() + 1);
        let mut local_clashed = false;
        let out = if !self.table.is_open_var(a) && self.table.is_open_var(b) {
            a
        } else {
            ensure_stack(|| match (a.kind(), b.kind()) {
                (TypeKind::Infer(_), _) => b,
                (TypeKind::Optional(x), TypeKind::Optional(y)) => {
                    Type::optional(self.merge_skeleton_memo(x, y, &mut local_clashed, memo))
                }
                (TypeKind::Optional(x), _) => {
                    Type::optional(self.merge_skeleton_memo(x, b, &mut local_clashed, memo))
                }
                (_, TypeKind::Optional(y)) => {
                    Type::optional(self.merge_skeleton_memo(a, y, &mut local_clashed, memo))
                }
                (TypeKind::Array(x), TypeKind::Array(y)) => {
                    Type::array(self.merge_skeleton_memo(x, y, &mut local_clashed, memo))
                }
                (TypeKind::Function(px, rx, mx), TypeKind::Function(py, ry, my))
                    if mx == my && px.get().len() == py.get().len() =>
                {
                    let params = self.merge_skeleton_args(px, py, &mut local_clashed, memo);
                    let ret = self.merge_skeleton_memo(rx, ry, &mut local_clashed, memo);
                    Type::intern(TypeKind::Function(params, ret, mx))
                }
                (TypeKind::Assoc(bx, iface_a, xs, kx), TypeKind::Assoc(by, iface_b, ys, ky))
                    if iface_a == iface_b && kx == ky =>
                {
                    Type::intern(TypeKind::Assoc(
                        self.merge_skeleton_memo(bx, by, &mut local_clashed, memo),
                        iface_a,
                        self.merge_skeleton_args(xs, ys, &mut local_clashed, memo),
                        kx,
                    ))
                }
                _ if a == b => a,
                // A nominal type of one name merges its type arguments pair by pair, as an array
                // merges its element: `P<?a>` and `P<i64>` are `P<i64>`.
                (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                    if let (Some((h1, xs)), Some((h2, ys))) = (nominal(a), nominal(b))
                        && h1 == h2
                    {
                        intern_nominal(
                            h1,
                            self.merge_skeleton_args(xs, ys, &mut local_clashed, memo),
                        )
                    } else {
                        local_clashed = true;
                        clash()
                    }
                }
                (
                    TypeKind::Int(_)
                    | TypeKind::Float(_)
                    | TypeKind::Bool
                    | TypeKind::Char
                    | TypeKind::String
                    | TypeKind::Unit
                    | TypeKind::Never
                    | TypeKind::Param(..)
                    | TypeKind::Array(..)
                    | TypeKind::Function(..)
                    | TypeKind::Assoc(..),
                    _,
                ) => {
                    local_clashed = true;
                    clash()
                }
            })
        };
        *clashed |= local_clashed;
        memo.insert((a, b), (out, local_clashed));
        out
    }

    /// `merge_skeleton_memo` of each pair of the type arguments `xs` and `ys` of one nominal type.
    fn merge_skeleton_args(
        &self,
        xs: TypeArgs,
        ys: TypeArgs,
        clashed: &mut bool,
        memo: &mut FxHashMap<(Type, Type), (Type, bool)>,
    ) -> TypeArgs {
        let merged: Vec<_> = (xs.get().iter().zip(ys.get()))
            .map(|(&x, &y)| self.merge_skeleton_memo(x, y, clashed, memo))
            .collect();
        TypeArgs::intern(&merged)
    }

    /// Fills each `clash()` in `skeleton` with an `any` position from `seed`, preserving nested
    /// `?` layers and rejecting concrete heads at `clash()`.
    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn fill_clash(&self, seed: Type, skeleton: Type) -> Option<Type> {
        self.fill_clash_memo(seed, skeleton, &mut FxHashMap::default())
    }

    fn fill_clash_memo(
        &self,
        seed: Type,
        skeleton: Type,
        memo: &mut FxHashMap<(Type, Type), Option<Type>>,
    ) -> Option<Type> {
        let (seed, skeleton) = (self.table.shallow(seed), self.table.shallow(skeleton));
        if let Some(&cached) = memo.get(&(seed, skeleton)) {
            return cached;
        }
        #[cfg(test)]
        MERGE_STEPS.set(MERGE_STEPS.get() + 1);
        let out = ensure_stack(|| match (seed.kind(), skeleton.kind()) {
            (TypeKind::Optional(x), TypeKind::Optional(y)) => {
                Some(Type::optional(self.fill_clash_memo(x, y, memo)?))
            }
            (TypeKind::Optional(x), _) => {
                Some(Type::optional(self.fill_clash_memo(x, skeleton, memo)?))
            }
            (_, TypeKind::Optional(y)) => {
                Some(Type::optional(self.fill_clash_memo(seed, y, memo)?))
            }
            (TypeKind::Any(..), _) if skeleton == clash() => Some(seed),
            (TypeKind::Infer(_), _) => (!skeleton.holds_hole()).then_some(skeleton),
            (TypeKind::Array(x), TypeKind::Array(y)) => {
                Some(Type::array(self.fill_clash_memo(x, y, memo)?))
            }
            (TypeKind::Function(px, rx, mx), TypeKind::Function(py, ry, my))
                if mx == my && px.get().len() == py.get().len() =>
            {
                Some(Type::intern(TypeKind::Function(
                    self.fill_clash_args(px, py, memo)?,
                    self.fill_clash_memo(rx, ry, memo)?,
                    mx,
                )))
            }
            (TypeKind::Assoc(bx, iface_a, xs, kx), TypeKind::Assoc(by, iface_b, ys, ky))
                if iface_a == iface_b && kx == ky =>
            {
                Some(Type::intern(TypeKind::Assoc(
                    self.fill_clash_memo(bx, by, memo)?,
                    iface_a,
                    self.fill_clash_args(xs, ys, memo)?,
                    kx,
                )))
            }
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _)
                if let (Some((h1, xs)), Some((h2, ys))) = (nominal(seed), nominal(skeleton))
                    && h1 == h2 =>
            {
                Some(intern_nominal(h1, self.fill_clash_args(xs, ys, memo)?))
            }
            (
                TypeKind::Int(_)
                | TypeKind::Float(_)
                | TypeKind::Bool
                | TypeKind::Char
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Param(..)
                | TypeKind::Array(_)
                | TypeKind::Function(..)
                | TypeKind::Assoc(..)
                | TypeKind::Struct(..)
                | TypeKind::Enum(..)
                | TypeKind::Any(..),
                _,
            ) => (seed == skeleton).then_some(seed),
        });
        memo.insert((seed, skeleton), out);
        out
    }

    /// `fill_clash_memo` of each pair of the type arguments `xs` and `ys`.
    fn fill_clash_args(
        &self,
        xs: TypeArgs,
        ys: TypeArgs,
        memo: &mut FxHashMap<(Type, Type), Option<Type>>,
    ) -> Option<TypeArgs> {
        let filled = (xs.get().iter().zip(ys.get()))
            .map(|(&x, &y)| self.fill_clash_memo(x, y, memo))
            .collect::<Option<Vec<_>>>()?;
        Some(TypeArgs::intern(&filled))
    }

    /// Whether a leaf of `value`, an argument at `place`, has a part at `hole`: then the argument
    /// gives `hole` a candidate (see `candidates`). A nested join whose leaves all have none, as
    /// `[[]]` at `[[Two<T, i64>]]`, decides nothing of `hole`.
    pub(super) fn leaves_decide(&self, value: &mut Checked, place: Type, hole: Symbol) -> bool {
        let label = Span::new(0, 0);
        let mut member = [JoinMember {
            value,
            at: Place::Part {
                place,
                argument: label,
            },
            label,
        }];
        !self.candidates(&mut member, &[0], Some(hole)).is_empty()
    }

    /// `converts` for `member`, whose target is `target`. A split member only unifies its part.
    pub(super) fn member_converts(
        &mut self,
        member: &mut JoinMember<'_>,
        target: Type,
        fixed: bool,
    ) -> Option<usize> {
        match member.at {
            Place::Split { part, .. } => self.unify(part, target).then_some(0),
            Place::Whole | Place::Part { .. } => self.converts(member.value, target, fixed),
        }
    }

    /// Whether `e` converts to `target` only at its top: it has no value position.
    pub(super) fn converts_at_top(&self, e: &mut tir::Expr, target: Type) -> bool {
        let mut inner = false;
        value_positions(e, &mut |_| inner = true);
        !inner && self.enter(e, target).is_none()
    }

    /// The wraps that `value` takes to convert to `target`, or `None`. It binds what it unifies:
    /// `join` calls it under a snapshot. The member at a `fixed` place only unifies.
    pub(super) fn converts(
        &mut self,
        value: &mut Checked,
        target: Type,
        fixed: bool,
    ) -> Option<usize> {
        match value {
            Ok(e) if fixed => self.unify(e.ty, target).then_some(0),
            Ok(e) => self.converts_at(e, target),
            Err(poisoned) => {
                let ty = poisoned.ty?;
                if fixed {
                    self.unify(ty, target).then_some(0)
                } else {
                    self.conversion(ty, target).map(|steps| steps.len())
                }
            }
        }
    }

    /// `converts` for the value position `e`: a made value converts at its top, and a value that
    /// has value positions converts at each of them. It unifies what `settle_at` unifies, in the
    /// same order, so that `settle_at` takes the steps that this counts.
    pub(super) fn converts_at(&mut self, e: &mut tir::Expr, target: Type) -> Option<usize> {
        self.converts_at_ty(e, target).map(|(wraps, _, _)| wraps)
    }

    fn converts_at_ty(&mut self, e: &mut tir::Expr, target: Type) -> Option<(usize, Type, bool)> {
        #[cfg(test)]
        CONVERTS_STEPS.set(CONVERTS_STEPS.get() + 1);
        if e.ty == Type::NEVER || self.settled_as(e, target) || self.settled_join(e, target) {
            return Some((0, self.table.resolve(e.ty), false));
        }
        self.open_target(e, target);
        ensure_stack(|| match self.enter(e, target) {
            Some((part, wrapped, descent)) => {
                let own = if wrapped { Type::array(part) } else { target };
                let opened = if matches!(e.kind, ExprKind::Wrap(_))
                    && !self.closed_wrap_converts(e, part, own)
                {
                    self.open_wrap_if_needed(e, own, WrapWaitMode::Candidate)?;
                    true
                } else {
                    false
                };
                let mut wraps = Some(usize::from(wrapped));
                let mut first_child: Option<Type> = None;
                let mut assoc_differ = false;
                value_positions(e, &mut |child| {
                    let Some(n) = wraps else {
                        return;
                    };
                    let Some((w, child_ty, child_differ)) = self.converts_at_ty(child, part) else {
                        wraps = None;
                        return;
                    };
                    assoc_differ |= child_differ;
                    if part.holds_assoc_wild() && child_ty != Type::NEVER && !assoc_differ {
                        if let Some(prev) = first_child {
                            let snap = self.table.snapshot();
                            if self.unify(prev, child_ty) {
                                self.keep_snapshot(snap);
                            } else {
                                self.table.rollback(snap);
                                if self.table.open_assoc_to_watch(prev).is_some()
                                    || self.table.open_assoc_to_watch(child_ty).is_some()
                                {
                                    assoc_differ = true;
                                } else {
                                    wraps = None;
                                    return;
                                }
                            }
                        } else {
                            first_child = Some(child_ty);
                        }
                    }
                    wraps = Some(n + w);
                });
                let wraps = wraps?;
                let own_ty = if assoc_differ {
                    self.table.resolve(e.ty)
                } else {
                    self.resolve_own_ty(own, e.ty, first_child, descent)
                };
                if !opened {
                    self.unify(e.ty, own_ty);
                }
                let result_ty = if wrapped {
                    Type::optional(own_ty)
                } else {
                    own_ty
                };
                Some((wraps, result_ty, assoc_differ))
            }
            None => match self.table.open_call(e) {
                // An open call converts as its closed form when it can, else at the candidate.
                Some(call) => {
                    // A call with a held conflict has no closed form: its open variable would
                    // take any type.
                    if !self.table.open_entry(call).conflicts() {
                        let snapshot = self.table.snapshot();
                        if let Some(steps) = self.conversion(e.ty, target) {
                            self.keep_snapshot(snapshot);
                            let ty = applied_type(self.table.resolve(e.ty), &steps);
                            return Some((steps.len(), ty, false));
                        }
                        self.table.rollback(snapshot);
                    }
                    self.open_at_ty(call, e, target)
                        .map(|(w, ty)| (w, ty, false))
                }
                None => self.conversion(e.ty, target).map(|steps| {
                    let ty = applied_type(self.table.resolve(e.ty), &steps);
                    (steps.len(), ty, false)
                }),
            },
        })
    }

    /// Finds the first leaf of a failing nested-join expression that does not convert to `target`,
    /// returning `(leaf_span, resolved_target, resolved_leaf_ty)` for occurs-conflict reporting.
    pub(super) fn find_nested_occurs(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
    ) -> Option<(Span, Type, Type)> {
        if e.ty == Type::NEVER {
            return None;
        }
        ensure_stack(|| {
            if matches!(e.kind, ExprKind::Wrap(_)) {
                let mark = self.candidate_snapshot();
                if self.converts_at(e, target).is_some() {
                    self.keep_candidate(mark);
                    return None;
                }
                self.rollback_candidate(mark);
            }
            self.open_target(e, target);
            if let Some((part, _, _)) = self.enter(e, target) {
                let mut found = None;
                value_positions(e, &mut |child| {
                    if found.is_none() {
                        found = self.find_nested_occurs(child, part);
                    }
                });
                return found;
            }
            let mark = self.candidate_snapshot();
            if self.converts_at(e, target).is_some() {
                self.keep_candidate(mark);
                return None;
            }
            self.rollback_candidate(mark);
            Some((e.span, self.table.resolve(target), self.table.resolve(e.ty)))
        })
    }

    /// Span of the member that brings a concrete or non-`Any` type to a join with no required
    /// type. Records which expression settled an open local.
    fn join_bringer_span(&self, members: &[JoinMember<'_>]) -> Option<Span> {
        let bringer_ty = |m: &JoinMember<'_>| match m.at {
            Place::Whole => member_type(m.value),
            Place::Split { part, .. } => Some(part),
            Place::Part { .. } => member_type(m.value).filter(|ty| !ty.holds_infer()),
        };
        let concrete = members.iter().find_map(|m| {
            let m_ty = bringer_ty(m)?;
            if m_ty == Type::NEVER {
                return None;
            }
            if !m_ty.holds_infer() || !self.table.resolve(m_ty).holds_infer() {
                return Some(member_value_span(m));
            }
            None
        });
        concrete.or_else(|| {
            members.iter().find_map(|m| {
                let m_ty = bringer_ty(m)?;
                (m_ty != Type::NEVER
                    && !self.table.holds_local_any(m_ty)
                    && !self.table.is_open_any(m_ty))
                .then_some(member_value_span(m))
            })
        })
    }

    /// Changes the value of `member` to `target`, which `join` chose. A member with no value to
    /// lift becomes a value poisoned by its E0043, of the type `target`. A split member only
    /// unifies its part.
    fn settle_member(&mut self, member: &mut JoinMember<'_>, target: Type, fixed: bool, at: Span) {
        if let Place::Split { part, .. } = member.at {
            let _ = self.unify_use(part, target, at);
            return;
        }
        let value = &mut *member.value;
        match value {
            Ok(e) if fixed => {
                let _ = self.unify_use(e.ty, target, at);
            }
            Ok(e) => {
                if target.holds_assoc_wild() {
                    let mark = self.candidate_snapshot();
                    let defer = matches!(self.converts_at_ty(e, target), Some((_, _, true)));
                    self.rollback_candidate(mark);
                    if defer {
                        return;
                    }
                }
                if let Err(reported) = self.settle_at_span(e, target, at) {
                    let resolved = self.table.resolve(target);
                    *value = Err(if resolved.holds_assoc_wild() {
                        Poisoned::untyped(reported)
                    } else {
                        Poisoned::typed(resolved, reported)
                    });
                }
            }
            Err(poisoned) => {
                if let Some(ty) = poisoned.ty
                    && ty != Type::NEVER
                {
                    if fixed {
                        let _ = self.unify_use(ty, target, at);
                    } else {
                        self.conversion_at(ty, target, at);
                    }
                    if !target.holds_assoc_wild() {
                        poisoned.ty = Some(target);
                    }
                }
            }
        }
    }

    /// Settles the value position `e` to `target`: it adds each `Wrap` and `ToAny` at the position
    /// where it applies, and gives each value position on the way its type. `Err` holds the proof
    /// of an E0043.
    pub(super) fn settle_at(&mut self, e: &mut tir::Expr, target: Type) -> Result<(), Reported> {
        let at = e.span;
        self.settle_at_span(e, target, at)
    }

    fn settle_at_span(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
        at: Span,
    ) -> Result<(), Reported> {
        let demand = SettleDemand::from_dropped(self.body.hints.flags.dropped_join);
        self.settle_at_span_in(e, target, at, demand, &mut SettleLeaf::Normal)
    }

    /// Settles a nested join expression against `target`, masking and deferring leaves that hold
    /// open associated types while settling concrete leaves directly.
    pub(super) fn settle_nested_open_assoc(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
        origin: super::Origin,
        at: Span,
    ) -> Result<bool, Reported> {
        let demand = SettleDemand::from_dropped(self.body.hints.flags.dropped_join);
        let mut deferred = false;
        let mut mode = SettleLeaf::DeferOpenAssoc {
            origin,
            deferred: &mut deferred,
        };
        self.settle_at_span_in(e, target, at, demand, &mut mode)?;
        Ok(deferred)
    }

    fn settle_nested_open_assoc_leaf(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
        origin: super::Origin,
        at: Span,
        demand: SettleDemand,
    ) -> Result<bool, Reported> {
        let leaf_ty = self.table.resolve(e.ty);
        if self.table.open_assoc_to_watch(leaf_ty).is_some() {
            let mut masked = self.mask_place_for_open_assoc(target, &[leaf_ty]);
            if target.has_assoc() {
                masked = super::generic::assoc_open(masked);
            }
            let mark = self.candidate_snapshot();
            let fits = self.converts_at(e, masked).is_some();
            self.rollback_candidate(mark);
            if !fits {
                let shown_want = self.table.default_open(target);
                let found = self.shown_against(leaf_ty, shown_want);
                let d = self.mismatch(e.span, None, shown_want, found, origin);
                return Err(self.diagnostics.error(d));
            }
            self.settle_at_span_in(e, masked, at, demand, &mut SettleLeaf::Normal)?;
            let Some(settled_ty) = self.normalize_for_deferred(e.ty) else {
                return Ok(false);
            };
            let mut pending = self.table.open_assocs_to_watch(target, settled_ty);
            if let Some(watch) = pending.take_next(&self.table) {
                if !self.table.pair_reported_open(target, settled_ty) {
                    self.defer_tied_arg(
                        watch,
                        super::generic::TiedArgCheck {
                            at: e.span,
                            tys: [target, settled_ty],
                            origin,
                            wrapped: false,
                            pending,
                        },
                    );
                    return Ok(true);
                }
                return Ok(false);
            }
            if self.unify_use(target, settled_ty, e.span).is_err() {
                let shown_want = self.table.default_open(target);
                let found = self.shown_against(settled_ty, shown_want);
                let d = self.mismatch(e.span, None, shown_want, found, origin);
                return Err(self.diagnostics.error(d));
            }
            Ok(false)
        } else {
            let mark = self.candidate_snapshot();
            let fits = self.converts_at(e, target).is_some();
            self.rollback_candidate(mark);
            if !fits {
                let found_ty = self.normalize_open(leaf_ty).unwrap_or(leaf_ty);
                let shown_want = self.table.default_open(target);
                let found = self.shown_against(found_ty, shown_want);
                let d = self.mismatch(e.span, None, shown_want, found, origin);
                return Err(self.diagnostics.error(d));
            }
            self.settle_at_span_in(e, target, at, demand, &mut SettleLeaf::Normal)?;
            Ok(false)
        }
    }

    /// Enforces `demand` on a settled expression `e`. On the fast path, already-settled joins
    /// and wrappers stop in `O(1)`; only no-`else` `if` nodes (through blocks) check `Valued`.
    fn enforce_settle_demand(
        &mut self,
        e: &tir::Expr,
        demand: SettleDemand,
        settled_fast_path: bool,
    ) -> Result<(), Reported> {
        match demand {
            SettleDemand::Dropped => Ok(()),
            SettleDemand::SomePayload => {
                if self.table.resolve(e.ty) == Type::UNIT
                    && let Some((at, if_let)) = self.unlifted(e)
                {
                    return Err(self.no_value(at, super::expr::no_else(if_let)));
                }
                Ok(())
            }
            SettleDemand::Valued => {
                if settled_fast_path {
                    let mut cur = e;
                    while let ExprKind::Block(block) = &cur.kind {
                        let Some(value) = block.value.as_deref() else {
                            return Ok(());
                        };
                        cur = value;
                    }
                    let is_no_else = matches!(
                        cur.kind,
                        ExprKind::If {
                            else_block: None,
                            ..
                        } | ExprKind::IfSome {
                            else_block: None,
                            ..
                        }
                    ) || matches!(
                        &cur.kind,
                        ExprKind::Match { arms, .. } if arms.iter().any(|arm| arm.made)
                    );
                    if !is_no_else {
                        return Ok(());
                    }
                    if let Some((at, if_let)) = self.valueless(cur) {
                        return Err(self.no_value(at, super::expr::no_else(if_let)));
                    }
                    return Ok(());
                }
                if let Some((at, if_let)) = self.valueless(e) {
                    return Err(self.no_value(at, super::expr::no_else(if_let)));
                }
                Ok(())
            }
        }
    }

    fn resolve_own_ty(
        &self,
        own: Type,
        e_ty: Type,
        first_child: Option<Type>,
        descent: Descent,
    ) -> Type {
        if !own.holds_assoc_wild() {
            return own;
        }
        first_child.map_or_else(
            || self.table.resolve(e_ty),
            |ty| wrap_descent(self.table.resolve(ty), descent),
        )
    }

    /// Walks the same join and wrapper forms as `generic::member_walk` and
    /// `expr::{nested_join, without_value}`.
    fn settle_at_span_in(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
        at: Span,
        demand: SettleDemand,
        leaf_mode: &mut SettleLeaf<'_>,
    ) -> Result<(), Reported> {
        #[cfg(test)]
        SETTLED.set(SETTLED.get() + 1);
        if e.ty == Type::NEVER {
            return Ok(());
        }
        if matches!(leaf_mode, SettleLeaf::Normal)
            && (self.settled_as(e, target) || self.settled_join(e, target))
        {
            return self.enforce_settle_demand(e, demand, true);
        }
        self.open_target_at(e, target, at);
        ensure_stack(|| {
            if let Some((part, wrapped, descent)) = self.enter(e, target) {
                let own = if wrapped { Type::array(part) } else { target };
                let opened = matches!(e.kind, ExprKind::Wrap(_))
                    && !self.closed_wrap_converts(e, part, own)
                    && self
                        .open_wrap_if_needed(e, own, WrapWaitMode::Settle)
                        .is_some();
                let child_demand = match descent {
                    Descent::WrapPayload => SettleDemand::SomePayload,
                    Descent::ArrayElement => SettleDemand::Valued,
                    Descent::Forward if matches!(e.kind, ExprKind::Dbg { .. }) => {
                        demand.max(SettleDemand::Valued)
                    }
                    Descent::Forward => demand,
                };
                let is_loop = matches!(e.kind, ExprKind::Loop { .. });
                let mut loop_branches = super::expr::LoopBranches::default();
                let mut first_child: Option<Type> = None;
                let mut failed = Ok(());
                self.with_expr_flags(
                    |f| f.dropped_join = child_demand == SettleDemand::Dropped,
                    |c| {
                        value_positions(e, &mut |child| {
                            let settled =
                                c.settle_at_span_in(child, part, at, child_demand, leaf_mode);
                            failed = failed.and(settled);
                            if part.holds_assoc_wild() && child.ty != Type::NEVER {
                                if let Some(prev) = first_child {
                                    let _ = c.unify_use(prev, child.ty, at);
                                } else {
                                    first_child = Some(child.ty);
                                }
                            }
                            if is_loop && failed.is_ok() {
                                if child_demand == SettleDemand::Dropped
                                    && loop_branches.valueless.is_none()
                                {
                                    loop_branches.valueless = c.valueless(child);
                                }
                                if loop_branches.unlifted.is_none() {
                                    loop_branches.unlifted = c.unlifted(child);
                                }
                            }
                        });
                    },
                );
                let own_ty = self.resolve_own_ty(own, e.ty, first_child, descent);
                if !opened {
                    let _ = self.unify_use(e.ty, own_ty, at);
                }
                debug_assert!(
                    !own_ty.holds_assoc_wild(),
                    "ASSOC_WILD should never leak into TIR"
                );
                e.ty = own_ty;
                failed?;
                if !loop_branches.is_empty() {
                    self.body.memos.loop_branches.insert(e.span, loop_branches);
                }
                if matches!(descent, Descent::ArrayElement)
                    && self.body.memos.array_branches.get(&e.span)
                        == Some(&super::expr::ArrayBranches::Open)
                {
                    self.body.memos.array_branches.remove(&e.span);
                    let status = self.array_branches(e);
                    self.body.memos.array_branches.insert(e.span, status);
                }
                if wrapped {
                    self.convert_in_place(e, &[Conversion::Wrap])?;
                }
                Ok(())
            } else {
                match leaf_mode {
                    SettleLeaf::Normal => self.settle_leaf(e, target, at, demand),
                    SettleLeaf::DeferOpenAssoc { origin, deferred } => {
                        let child_deferred =
                            self.settle_nested_open_assoc_leaf(e, target, *origin, at, demand)?;
                        **deferred |= child_deferred;
                        Ok(())
                    }
                }
            }
        })
    }

    fn settle_leaf(
        &mut self,
        e: &mut tir::Expr,
        target: Type,
        at: Span,
        demand: SettleDemand,
    ) -> Result<(), Reported> {
        match self.table.open_call(e) {
            // As `converts_at`: the closed form when it converts, else the open form.
            Some(call) => {
                if !self.table.open_entry(call).conflicts() {
                    let snapshot = self.table.snapshot();
                    if let Some(steps) = self.conversion_at(e.ty, target, at) {
                        self.keep_snapshot(snapshot);
                        return self.convert_in_place(e, &steps);
                    }
                    self.table.rollback(snapshot);
                }
                self.settle_open(call, e, target)
            }
            None => match self.conversion_at(e.ty, target, at) {
                Some(steps) => {
                    self.convert_in_place(e, &steps)?;
                    self.enforce_settle_demand(e, demand, false)
                }
                // `converts_at` took this value under the same bindings, so no value gets here.
                None => Err(self.proof(e.span)),
            },
        }
    }

    /// Whether an `ExprKind::Wrap` with an `OpenEntry` keeps its closed form. Holds when it has
    /// no held conflict and unifies with `own` or converts its payload to `part`.
    fn closed_wrap_converts(&mut self, e: &tir::Expr, part: Type, own: Type) -> bool {
        let Some(call) = self.table.open_at_span(e.span) else {
            return true;
        };
        if self.table.open_entry(call).conflicts() {
            return false;
        }
        let snapshot = self.table.snapshot();
        let mark = self.diagnostics.mark();
        let ok = self.unify(e.ty, own)
            || matches!(
                self.table.shallow(e.ty).kind(),
                TypeKind::Optional(inner) if self.conversion(inner, part).is_some()
            );
        let quiet = self.diagnostics.take_since(mark).is_empty();
        self.table.rollback(snapshot);
        ok && quiet
    }

    /// Opens an `ExprKind::Wrap` expression's `OpenEntry` against `own`, marks it settled, and
    /// routes any remaining open waits to `candidate_bounds` or `obligations`.
    fn open_wrap_if_needed(&mut self, e: &tir::Expr, own: Type, mode: WrapWaitMode) -> Option<()> {
        let call = self.table.open_at_span(e.span)?;
        let (_, waits) = self.open_types(call, e.ty, e.span, own)?;
        self.table.settle(e.span);
        match mode {
            WrapWaitMode::Candidate => {
                for wait in waits {
                    self.body.hints.candidate_bounds.push((wait.on, wait.bound));
                }
            }
            WrapWaitMode::Settle => self.record_open_waits(waits),
        }
        Some(())
    }

    /// Gives the open variable of `target` the type of `e`, an array or a `Some`, so that the
    /// walk enters `e`: the element `X` of a nested array, `[X]`, is open until its elements
    /// settle to it. An array takes the variable under the optionals of `target` too, as it is no
    /// optional itself: `[X]` meets `V?` as `V = [X]`, with one wrap. It binds: under
    /// `converts_at` the caller holds a snapshot (the test of a candidate, `fails`,
    /// `settled_type`, `closed_takes`, `drop_held_if_opened`), and `settle_at` keeps the bind.
    fn open_target(&mut self, e: &tir::Expr, target: Type) {
        self.open_target_at(e, target, Span::new(0, 0));
    }

    fn open_target_at(&mut self, e: &tir::Expr, target: Type, at: Span) {
        // Only the head of `target` counts, so each layer of a nested array reads one layer.
        let mut open = match e.kind {
            ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. } | ExprKind::Wrap(_) => {
                self.table.shallow(target)
            }
            _ => return,
        };
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. }) {
            while let TypeKind::Optional(payload) = open.kind() {
                open = self.table.shallow(payload);
            }
        }
        if self.table.is_open_var(open) {
            // A variable that does not take `e` stays open: the conversion fails at the top.
            let _ = self.unify_use(open, e.ty, at);
        }
    }

    /// Whether `e` has the type `target` already, with no variable in it: the join of `e` has
    /// settled its members to it, so a walk into `e` finds nothing to do. This keeps an `else if`
    /// chain under a required type linear, as each level settles the chain under it. A variable
    /// that the outer join bound does not count: the members under it are not settled yet.
    fn settled_as(&self, e: &tir::Expr, target: Type) -> bool {
        !e.ty.holds_infer() && e.ty == self.table.resolve(target)
    }

    /// Whether `e` is a `??` whose own join settled its sides to its type, and that type takes
    /// `target` as it is: then it binds that type to `target`, and each side has the type with
    /// no walk into `e`. This keeps a chain of `??` with an open type linear, as
    /// `Some(1) ?? (Some(1) ?? 2)`. A type that takes `target` only through a conversion converts
    /// at the sides.
    fn settled_join(&mut self, e: &tir::Expr, target: Type) -> bool {
        if !self.settled_coalesce(e) {
            return false;
        }
        let snapshot = self.table.snapshot();
        let as_it_is = (self.conversion(e.ty, target)).is_some_and(|steps| steps.is_empty());
        if as_it_is {
            self.keep_snapshot(snapshot);
        } else {
            self.table.rollback(snapshot);
        }
        as_it_is
    }

    /// Whether a conversion fix can wrap the text of `e`, a leaf of a join. An `if`, a `??` or a
    /// `match` converts at its leaves. The read of a value that the checker made, as the payload
    /// that `??` reads, has no text of its own: a conversion around its text takes the optional.
    pub(super) fn wraps_text(&self, e: &tir::Expr) -> bool {
        match e.kind {
            ExprKind::If { .. } | ExprKind::IfSome { .. } | ExprKind::Match { .. } => false,
            ExprKind::Local(local) => self.body.state.locals[local.0].name.is_some(),
            _ => true,
        }
    }

    /// Whether `e` is a `??` whose own join settled each side to its type.
    fn settled_coalesce(&self, e: &tir::Expr) -> bool {
        matches!(e.kind, ExprKind::IfSome { .. }) && self.body.memos.settled_joins.contains(&e.span)
    }

    /// Applies `steps` to `e` in place.
    fn convert_in_place(
        &mut self,
        e: &mut tir::Expr,
        steps: &[Conversion],
    ) -> Result<(), Reported> {
        if steps.is_empty() {
            return Ok(());
        }
        let placeholder = tir::Expr::new(ExprKind::Unit, Type::UNIT, e.span);
        let taken = std::mem::replace(e, placeholder);
        *e = self
            .apply(taken, steps)
            .map_err(|poisoned| poisoned.reported())?;
        Ok(())
    }

    /// The part of `target` at the value positions of `e`, whether `e` wraps, and how
    /// `SettleDemand` descends. Returns `None` when `e` converts at its top.
    fn enter(&self, e: &tir::Expr, target: Type) -> Option<(Type, bool, Descent)> {
        // Only the head of `target` counts: the part is the rest, as it stands.
        let target = self.table.shallow(target);
        match &e.kind {
            ExprKind::If {
                else_block: Some(_),
                ..
            }
            | ExprKind::IfSome {
                else_block: Some(_),
                ..
            }
            | ExprKind::Block(_)
            | ExprKind::Loop { .. }
            | ExprKind::Dbg { .. } => Some((target, false, Descent::Forward)),
            ExprKind::Match { arms, .. } if !arms.iter().any(|arm| arm.made) => {
                Some((target, false, Descent::Forward))
            }
            ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. } => match target.kind() {
                TypeKind::Array(element) => Some((element, false, Descent::ArrayElement)),
                TypeKind::Optional(payload) => match self.table.shallow(payload).kind() {
                    TypeKind::Array(element) => Some((element, true, Descent::ArrayElement)),
                    _ => None,
                },
                _ => None,
            },
            ExprKind::Wrap(_) => match target.kind() {
                TypeKind::Optional(payload) => Some((payload, false, Descent::WrapPayload)),
                _ => None,
            },
            // No value position: the value converts at its top. Each kind is named, so that a new
            // kind is put on one side or the other.
            ExprKind::If { .. }
            | ExprKind::IfSome { .. }
            | ExprKind::Match { .. }
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Call { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::InterfaceCall { .. }
            | ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::StructField { .. }
            | ExprKind::ToAny(_)
            | ExprKind::DynCall { .. }
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Panic(_)
            | ExprKind::ReadLine
            | ExprKind::TypeName(_)
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::Words(_)
            | ExprKind::FromChars(_)
            | ExprKind::Math { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Move { .. }
            | ExprKind::Pop { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Concat { .. }
            | ExprKind::Compare { .. }
            | ExprKind::Equal { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. }
            | ExprKind::Assert { .. } => None,
        }
    }

    /// The groups of the leaves of the taking members, by type. A leaf has the type that it has
    /// inside the positions around it (`[i64]` for the literal `1` in `[1]`). A member that is a
    /// made part of its argument is no leaf: it is in `parts`, with the type of its part.
    fn conflict(
        &mut self,
        members: &mut [JoinMember<'_>],
        taking: &[usize],
        hole: Option<Symbol>,
        fixed: Option<usize>,
    ) -> Conflict {
        let mut groups: Vec<Group> = Vec::new();
        let (mut parts, mut misfit) = (Vec::new(), false);
        let mut index: FxHashMap<Type, usize> = FxHashMap::default();
        for &i in taking {
            let member = &mut members[i];
            // A split member is a made part of its argument, as a `Place::Part` top.
            if let Place::Split { part, argument } = member.at {
                if hole.is_some() {
                    parts.push((argument, self.table.resolve(part)));
                }
                continue;
            }
            let mut leaves = Vec::new();
            // Whether the one leaf is the member's own value, and a conversion can wrap it.
            let (mut top, mut whole) = (false, false);
            match &mut *member.value {
                Ok(e) if e.ty != Type::NEVER => {
                    let e = given(e);
                    top = !nested_leaves(e, &mut leaves);
                    if top {
                        leaves.push(Leaf::of(e));
                        whole = fixed != Some(i) && self.wraps_text(e);
                    }
                }
                Ok(_) => {}
                Err(poisoned) => {
                    top = true;
                    leaves.extend(poisoned.ty.map(|ty| Leaf::new(member.label, ty)));
                }
            }
            for leaf in leaves {
                let ty = self.table.resolve(leaf.around);
                let ty = match (member.at, hole) {
                    (Place::Part { place, .. }, Some(hole)) => {
                        let place = self.table.resolve(place);
                        // An open part that meets a known part of the place shows it, as `X` of
                        // `Two<X, Two<X, Y>>` takes `i64` from `Two<T, Two<i64, U>>`.
                        let ty = if top && ty.holds_infer() {
                            self.shown_against(ty, place)
                        } else {
                            ty
                        };
                        // A nested member converts at its top, as in `candidates`. A nested leaf
                        // with no part at the hole that can fit the place, as `None` at
                        // `[Two<U, V>?]`, gives it no type. One that cannot, as `0` at `[T]`, does
                        // not fit.
                        let part = leaf_part(&self.table, place, hole, ty, leaf.depth);
                        match part {
                            Some(part) => part,
                            None if !top
                                && leaf_fits(place, self.table.default_open(ty), leaf.depth) =>
                            {
                                continue;
                            }
                            None => {
                                misfit = true;
                                ty
                            }
                        }
                    }
                    // The left side of `??` is at its payload.
                    (Place::Part { .. } | Place::Split { .. }, None) => match ty.kind() {
                        TypeKind::Optional(payload) => payload,
                        _ => ty,
                    },
                    _ => ty,
                };
                // Only a call labels an argument that gives its type parameter a type.
                if let (Place::Part { argument, .. }, true, true) = (member.at, top, hole.is_some())
                {
                    parts.push((argument, ty));
                    continue;
                }
                let at = *index.entry(ty).or_insert_with(|| {
                    groups.push(Group {
                        ty,
                        leaves: Vec::new(),
                        whole: Vec::new(),
                        literals: Vec::new(),
                    });
                    groups.len() - 1
                });
                groups[at].leaves.push(leaf.at);
                if whole && matches!(member.at, Place::Whole) {
                    groups[at].whole.push(leaf.at);
                }
                if let Some(value) = leaf.literal {
                    groups[at]
                        .literals
                        .push((self.table.resolve(leaf.ty), value));
                }
            }
        }
        Conflict {
            groups,
            parts,
            misfit,
        }
    }
}

/// The value that `e` gives: the value of a block that has one, as a branch of an `if` or an arm
/// of a `match` is the member itself.
fn given(e: &mut tir::Expr) -> &mut tir::Expr {
    if !matches!(&e.kind, ExprKind::Block(block) if block.value.is_some()) {
        return e;
    }
    match &mut e.kind {
        ExprKind::Block(tir::Block {
            value: Some(value), ..
        }) => given(value),
        _ => unreachable!("`e` should be a block with a value"),
    }
}

/// The type of a member that takes part: its value's, or its poison's when that is typed.
/// Span of the expression that `member` holds, or its fallback label span when poisoned.
fn member_value_span(member: &JoinMember<'_>) -> Span {
    match &*member.value {
        Ok(e) => e.span,
        Err(_) => member.label,
    }
}

pub(super) fn member_type(value: &Checked) -> Option<Type> {
    match value {
        Ok(e) => Some(e.ty),
        Err(poisoned) => poisoned.ty,
    }
}

/// The type that a member at `at` converts to when the join is `ty`: `ty` itself, or the type of
/// its parameter with `hole` replaced by `ty`. A split member is its part, so it converts to `ty`.
pub(super) fn target(at: Place, hole: Option<Symbol>, ty: Type) -> Type {
    match (at, hole) {
        (Place::Part { place, .. }, Some(hole)) => fill(place, hole, ty),
        (Place::Part { .. } | Place::Whole | Place::Split { .. }, _) => ty,
    }
}

/// Each leaf at the value positions of `e`, which is `e` itself when it has none.
fn collect_leaves(e: &mut tir::Expr, out: &mut Vec<Leaf>) {
    if e.ty != Type::NEVER && !nested_leaves(e, out) {
        out.push(Leaf::of(e));
    }
}

/// The leaves at the value positions inside `e`, each with the positions of `e` around it.
/// `false` when `e` has no value position. Only an element and a payload change the type around
/// a leaf, so a leaf costs one step per array or `Some` above it: the depth of its type.
fn nested_leaves(e: &mut tir::Expr, out: &mut Vec<Leaf>) -> bool {
    let start = out.len();
    let mut inner = false;
    ensure_stack(|| {
        value_positions(e, &mut |child| {
            inner = true;
            collect_leaves(child, out);
        });
    });
    let (around, wrapped): (fn(Type) -> Type, bool) = match e.kind {
        ExprKind::ArrayLit(_) | ExprKind::ArrayFill { .. } => (Type::array, false),
        ExprKind::Wrap(_) => (Type::optional, true),
        _ => return inner,
    };
    for leaf in &mut out[start..] {
        #[cfg(test)]
        LEAF_STEPS.set(LEAF_STEPS.get() + 1);
        leaf.around = around(leaf.around);
        leaf.lifted = around(leaf.lifted);
        leaf.wrapped |= wrapped;
        leaf.depth += 1;
    }
    inner
}

/// Whether `e`, or a value at a value position inside it, is a call whose type holds an open
/// variable of `ty`: a generic call that waits for the context of the call around it.
pub(super) fn waiting_call(table: &Table, e: &mut tir::Expr, ty: Type) -> bool {
    fn waits(table: &Table, e: &mut tir::Expr, roots: &[u32]) -> bool {
        if matches!(e.kind, ExprKind::Call { .. })
            && (table.open_roots(e.ty).iter()).any(|root| roots.contains(root))
        {
            return true;
        }
        let mut found = false;
        value_positions(e, &mut |inner| found = found || waits(table, inner, roots));
        found
    }
    waits(table, e, &table.non_local_open_roots(ty))
}

/// Puts `value` in place of the `None` that a held argument at `at` left in `e` (see
/// `Table::hold`). Returns whether it found that place, entering only nodes whose spans hold `at`.
pub(super) fn put_back(e: &mut tir::Expr, at: Span, value: &mut Option<tir::Expr>) -> bool {
    #[cfg(test)]
    super::reached("put_back");
    if value.is_none() {
        return true;
    }
    #[cfg(test)]
    PUT_BACK_STEPS.set(PUT_BACK_STEPS.get() + 1);
    if !(e.span.start() <= at.start() && at.end() <= e.span.end()) {
        return false;
    }
    if e.span == at && matches!(e.kind, ExprKind::None) {
        *e = value.take().expect("the value should not be put back yet");
        return true;
    }
    e.each_child_mut(&mut |child| {
        put_back(child, at, value);
    });
    value.is_none()
}

/// Whether `e` contains a `break` targeting an enclosing `LoopKind::Loop` frame in `loops` or
/// the closing `Loop` frame when `in_closing_value_loop` is true.
fn has_outer_value_loop_break(
    e: &mut tir::Expr,
    loops: &[super::LoopContext],
    in_closing_value_loop: bool,
) -> bool {
    let mut found = false;
    each_loop_break_expr_mut(
        e,
        0,
        true,
        &mut |node, local_depth, _| {
            if !found
                && let ExprKind::Break { depth, .. } = node.kind
                && let Some(outer_depth) = depth.checked_sub(local_depth)
            {
                let targets_value_loop = if in_closing_value_loop && outer_depth == 0 {
                    true
                } else {
                    let idx = if in_closing_value_loop {
                        outer_depth - 1
                    } else {
                        outer_depth
                    };
                    loops
                        .iter()
                        .rev()
                        .filter_map(|ctx| match ctx {
                            super::LoopContext::Body(frame) => Some(frame.kind),
                            super::LoopContext::Header { .. } => None,
                        })
                        .nth(idx)
                        == Some(super::LoopKind::Loop)
                };
                if targets_value_loop {
                    found = true;
                }
            }
        },
        &mut |_, _| {},
        &mut || {},
    );
    found
}

/// Deduplicates leaf types plus `result_ty` for `DeferredJoin::tys`.
fn dedup_deferred_join_types(leaf_tys: Vec<Type>, result_ty: Type) -> Vec<Type> {
    let mut seen: FxHashSet<Type> = FxHashSet::default();
    let mut out = Vec::with_capacity(leaf_tys.len() + 1);
    for ty in leaf_tys {
        if seen.insert(ty) {
            out.push(ty);
        }
    }
    if seen.insert(result_ty) {
        out.push(result_ty);
    }
    out
}

/// Puts every settled held argument and deferred-join member in `pending` back in place of its
/// `None` placeholder in `e` in one `ensure_stack`-guarded walk.
pub(super) fn put_back_many(e: &mut tir::Expr, pending: &mut FxHashMap<Span, VecDeque<tir::Expr>>) {
    if pending.is_empty() {
        return;
    }
    ensure_stack(|| {
        #[cfg(test)]
        PUT_BACK_STEPS.set(PUT_BACK_STEPS.get() + 1);
        while matches!(e.kind, ExprKind::None)
            && let Some(queue) = pending.get_mut(&e.span)
            && let Some(value) = queue.pop_front()
        {
            let span = e.span;
            if queue.is_empty() {
                pending.remove(&span);
            }
            *e = value;
        }
        e.each_child_mut(&mut |child| put_back_many(child, pending));
    });
}

/// Calls `f` on each value position directly in `e`. These are each branch's value of an `if` or
/// an `if let` with an `else` and of a `match`, and a block's value. They are also each element
/// of an array literal, the fill value of `[v; n]`, the payload of a `Some` and the operand of
/// `dbg`. In a loop, they are each `break` value that ends that loop. A block with no value gives
/// `f` a `unit` at the span of `e`, which the block keeps only when `f` changes it. A `match`
/// with the made arm of an `if let` without an `else` has no value, so it has no value position.
/// Walks the same join and wrapper forms as `generic::member_walk` and
/// `expr::{nested_join, without_value}`.
#[expect(
    clippy::too_many_lines,
    reason = "matches every value-producing expression shape alongside loop-break walking"
)]
pub(super) fn value_positions(e: &mut tir::Expr, f: &mut impl FnMut(&mut tir::Expr)) {
    #[cfg(test)]
    VALUE_STEPS.set(VALUE_STEPS.get() + 1);
    let span = e.span;
    match &mut e.kind {
        ExprKind::If {
            then_block,
            else_block: Some(else_block),
            ..
        }
        | ExprKind::IfSome {
            then_block,
            else_block: Some(else_block),
            ..
        } => {
            block_positions(then_block, span, f);
            block_positions(else_block, span, f);
        }
        ExprKind::Match { arms, .. } if !arms.iter().any(|arm| arm.made) => {
            for arm in arms {
                block_positions(&mut arm.body, span, f);
            }
        }
        ExprKind::Block(block) => block_positions(block, span, f),
        ExprKind::ArrayLit(elements) => {
            for element in elements {
                f(element);
            }
        }
        ExprKind::ArrayFill { value, .. }
        | ExprKind::Wrap(value)
        | ExprKind::Dbg { operand: value, .. } => f(value),
        ExprKind::Loop { body, crossed, .. } => {
            let crossed = *crossed;
            each_loop_break_block_mut(
                body,
                0,
                crossed,
                &mut |e, depth, _nested| {
                    #[cfg(test)]
                    VALUE_STEPS.set(VALUE_STEPS.get() + 1);
                    let _ = (e, depth);
                },
                &mut |e, depth| {
                    let span = e.span;
                    if let ExprKind::Break {
                        depth: target,
                        value,
                    } = &mut e.kind
                        && *target == depth
                    {
                        if let Some(value) = value {
                            f(value);
                        } else {
                            let mut unit = tir::Expr::new(ExprKind::Unit, Type::UNIT, span);
                            f(&mut unit);
                            if !matches!(unit.kind, ExprKind::Unit) {
                                *value = Some(Box::new(unit));
                            }
                        }
                    }
                },
                &mut || {},
            );
        }
        // No value position: the value converts at its top. Each kind is named, so that a new
        // kind is put on one side or the other.
        ExprKind::If { .. }
        | ExprKind::IfSome { .. }
        | ExprKind::Match { .. }
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::None
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::FuncRef { .. }
        | ExprKind::Call { .. }
        | ExprKind::CallValue { .. }
        | ExprKind::InterfaceCall { .. }
        | ExprKind::Variant { .. }
        | ExprKind::Struct { .. }
        | ExprKind::StructField { .. }
        | ExprKind::ToAny(_)
        | ExprKind::DynCall { .. }
        | ExprKind::Convert { .. }
        | ExprKind::Print { .. }
        | ExprKind::Panic(_)
        | ExprKind::ReadLine
        | ExprKind::TypeName(_)
        | ExprKind::Index { .. }
        | ExprKind::Slice { .. }
        | ExprKind::Len(_)
        | ExprKind::Chars(_)
        | ExprKind::Bytes(_)
        | ExprKind::Words(_)
        | ExprKind::FromChars(_)
        | ExprKind::Math { .. }
        | ExprKind::Unary { .. }
        | ExprKind::Move { .. }
        | ExprKind::Pop { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Interpolate { .. }
        | ExprKind::Concat { .. }
        | ExprKind::Compare { .. }
        | ExprKind::Equal { .. }
        | ExprKind::Assert { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Return(_)
        | ExprKind::MutCall { .. } => {}
    }
}

/// `value_positions` for the value of `block`, in an expression at `span`. A `never` block has no
/// value. The block takes the type that `f` gives its value.
fn block_positions(block: &mut tir::Block, span: Span, f: &mut impl FnMut(&mut tir::Expr)) {
    if block.ty == Type::NEVER {
        return;
    }
    if let Some(value) = &mut block.value {
        f(value);
        block.ty = value.ty;
    } else {
        let mut unit = tir::Expr::new(ExprKind::Unit, Type::UNIT, span);
        f(&mut unit);
        if !matches!(unit.kind, ExprKind::Unit) {
            block.ty = unit.ty;
            block.value = Some(Box::new(unit));
        }
    }
}

/// Calls `f` on each `break` value in `body` that exits the enclosing loop, without recording
/// `VALUE_STEPS` or synthesizing `unit` nodes for bare `break`s.
pub(super) fn loop_break_values(
    body: &mut tir::Block,
    crossed: bool,
    f: &mut impl FnMut(&mut tir::Expr),
) {
    each_loop_break_block_mut(
        body,
        0,
        crossed,
        &mut |_, _, _| {},
        &mut |e, depth| {
            if let ExprKind::Break {
                depth: target,
                value: Some(val),
            } = &mut e.kind
                && *target == depth
            {
                f(val);
            }
        },
        &mut || {},
    );
}

/// Walks `block` tracking loop depth across both `ExprKind::Loop` and `Stmt::ForArray`.
/// Enters nested loops only when `crossed` is true.
pub(super) fn each_loop_break_block_mut(
    block: &mut tir::Block,
    depth: usize,
    crossed: bool,
    on_before: &mut impl FnMut(&mut tir::Expr, usize, bool),
    on_after: &mut impl FnMut(&mut tir::Expr, usize),
    on_for_array: &mut impl FnMut(),
) {
    for stmt in &mut block.stmts {
        match stmt {
            tir::Stmt::Let { init: e, .. } | tir::Stmt::Expr(e) => {
                each_loop_break_expr_mut(e, depth, crossed, on_before, on_after, on_for_array);
            }
            tir::Stmt::Assign { place, value, .. }
            | tir::Stmt::Append { place, value, .. }
            | tir::Stmt::Push { place, value, .. }
            | tir::Stmt::Compound { place, value, .. } => {
                place.each_expr_mut(&mut |e| {
                    each_loop_break_expr_mut(e, depth, crossed, on_before, on_after, on_for_array);
                });
                each_loop_break_expr_mut(value, depth, crossed, on_before, on_after, on_for_array);
            }
            tir::Stmt::LetElse {
                scrutinee,
                else_block,
                ..
            } => {
                each_loop_break_expr_mut(
                    scrutinee,
                    depth,
                    crossed,
                    on_before,
                    on_after,
                    on_for_array,
                );
                each_loop_break_block_mut(
                    else_block,
                    depth,
                    crossed,
                    on_before,
                    on_after,
                    on_for_array,
                );
            }
            tir::Stmt::ForArray { iterable, body, .. } => {
                each_loop_break_expr_mut(
                    iterable,
                    depth,
                    crossed,
                    on_before,
                    on_after,
                    on_for_array,
                );
                if crossed {
                    on_for_array();
                    each_loop_break_block_mut(
                        body,
                        depth + 1,
                        crossed,
                        on_before,
                        on_after,
                        on_for_array,
                    );
                }
            }
        }
    }
    if let Some(value) = &mut block.value {
        each_loop_break_expr_mut(value, depth, crossed, on_before, on_after, on_for_array);
    }
}

pub(super) fn each_loop_break_expr_mut(
    e: &mut tir::Expr,
    depth: usize,
    crossed: bool,
    on_before: &mut impl FnMut(&mut tir::Expr, usize, bool),
    on_after: &mut impl FnMut(&mut tir::Expr, usize),
    on_for_array: &mut impl FnMut(),
) {
    let nested = matches!(e.kind, ExprKind::Loop { .. });
    if nested && !crossed {
        return;
    }
    on_before(e, depth, nested);
    let inner = depth + usize::from(nested);
    ensure_stack(|| {
        if let ExprKind::Block(block) | ExprKind::Loop { body: block, .. } = &mut e.kind {
            each_loop_break_block_mut(block, inner, crossed, on_before, on_after, on_for_array);
        } else if let ExprKind::If {
            cond,
            then_block,
            else_block,
            ..
        } = &mut e.kind
        {
            each_loop_break_expr_mut(cond, inner, crossed, on_before, on_after, on_for_array);
            each_loop_break_block_mut(
                then_block,
                inner,
                crossed,
                on_before,
                on_after,
                on_for_array,
            );
            if let Some(eb) = else_block {
                each_loop_break_block_mut(eb, inner, crossed, on_before, on_after, on_for_array);
            }
        } else if let ExprKind::IfSome {
            scrutinee,
            then_block,
            else_block,
            ..
        } = &mut e.kind
        {
            each_loop_break_expr_mut(scrutinee, inner, crossed, on_before, on_after, on_for_array);
            each_loop_break_block_mut(
                then_block,
                inner,
                crossed,
                on_before,
                on_after,
                on_for_array,
            );
            if let Some(eb) = else_block {
                each_loop_break_block_mut(eb, inner, crossed, on_before, on_after, on_for_array);
            }
        } else if let ExprKind::Match {
            scrutinee, arms, ..
        } = &mut e.kind
        {
            each_loop_break_expr_mut(scrutinee, inner, crossed, on_before, on_after, on_for_array);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    each_loop_break_expr_mut(g, inner, crossed, on_before, on_after, on_for_array);
                }
                each_loop_break_block_mut(
                    &mut arm.body,
                    inner,
                    crossed,
                    on_before,
                    on_after,
                    on_for_array,
                );
            }
        } else {
            e.each_child_mut(&mut |child| {
                each_loop_break_expr_mut(child, inner, crossed, on_before, on_after, on_for_array);
            });
        }
    });
    on_after(e, depth);
}

fn applied_type(mut ty: Type, steps: &[Conversion]) -> Type {
    for &step in steps {
        ty = match step {
            Conversion::Wrap => Type::optional(ty),
            Conversion::ToAny(target) => target,
        };
    }
    ty
}

fn wrap_descent(ty: Type, descent: Descent) -> Type {
    match descent {
        Descent::WrapPayload => Type::optional(ty),
        Descent::ArrayElement => Type::array(ty),
        Descent::Forward => ty,
    }
}

/// `place` with each `hole` replaced by `with`. The hole is the join's mark, the `Param` of that
/// name at `MARK_INDEX`: a parameter of the caller with the same name stays. Each distinct type
/// inside `place` is filled once, however many paths lead to it.
fn fill(place: Type, hole: Symbol, with: Type) -> Type {
    fill_in(place, hole, with, &mut FxHashMap::default())
}

/// `fill`, with `memo` holding each type that the walk has already filled.
fn fill_in(place: Type, hole: Symbol, with: Type, memo: &mut FxHashMap<Type, Type>) -> Type {
    if !place.has_param() {
        return place;
    }
    if let Some(&done) = memo.get(&place) {
        return done;
    }
    #[cfg(test)]
    FILLED.set(FILLED.get() + 1);
    let done = ensure_stack(|| {
        let args = |list: TypeArgs, memo: &mut FxHashMap<Type, Type>| {
            let filled: Vec<Type> = (list.get().iter())
                .map(|&arg| fill_in(arg, hole, with, memo))
                .collect();
            TypeArgs::intern(&filled)
        };
        match place.kind() {
            TypeKind::Param(name, MARK_INDEX) if name == hole => with,
            TypeKind::Array(inner) => Type::array(fill_in(inner, hole, with, memo)),
            TypeKind::Optional(inner) => Type::optional(fill_in(inner, hole, with, memo)),
            TypeKind::Struct(id, list) => Type::intern(TypeKind::Struct(id, args(list, memo))),
            TypeKind::Enum(id, list) => Type::intern(TypeKind::Enum(id, args(list, memo))),
            TypeKind::Any(id, list) => Type::intern(TypeKind::Any(id, args(list, memo))),
            TypeKind::Assoc(base, interface, list, k) => {
                let base = fill_in(base, hole, with, memo);
                Type::intern(TypeKind::Assoc(base, interface, args(list, memo), k))
            }
            TypeKind::Function(params, ret, modes) => Type::intern(TypeKind::Function(
                args(params, memo),
                fill_in(ret, hole, with, memo),
                modes,
            )),
            _ => place,
        }
    });
    memo.insert(place, done);
    done
}

/// The part of `ty` at `hole` in `place` without peeling an optional layer from `place`.
pub(super) fn exact_part_at(place: Type, hole: Symbol, ty: Type) -> Option<Type> {
    let mut misses = FxHashSet::default();
    part_in(place, hole, ty, &mut misses)
}

/// Counts leading optional layers around `ty`, stepping through bound inference variables.
fn optional_prefix(table: &Table, mut ty: Type) -> (u32, Type) {
    let mut wraps = 0;
    loop {
        let base = ty.without_optionals();
        wraps += ty.depth() - base.depth();
        let next = table.shallow(base);
        if next == base {
            return (wraps, base);
        }
        ty = next;
    }
}

/// Whether `ty` has an open `Any` payload inside fewer optional layers than `place`.
fn optional_meets_open_any(table: &Table, place: Type, ty: Type) -> bool {
    let (ty_wraps, ty_base) = optional_prefix(table, ty);
    if !table.is_open_any(ty_base) {
        return false;
    }
    let (place_wraps, _) = optional_prefix(table, place);
    ty_wraps < place_wraps
}

/// The part of `ty`, an argument's type, at `hole` in its parameter's type `place`. The hole is
/// the join's mark, as in `fill`. An argument with one fewer `?` than `place` wraps once at its
/// top. An open `Any` payload at a deeper optional place skips that peel.
pub(super) fn part_at(table: &Table, place: Type, hole: Symbol, ty: Type) -> Option<Type> {
    let mut misses = FxHashSet::default();
    if let Some(found) = part_in(place, hole, ty, &mut misses) {
        return Some(found);
    }
    if let TypeKind::Optional(inner) = place.kind()
        && !optional_meets_open_any(table, place, ty)
    {
        return part_in(inner, hole, ty, &mut misses);
    }
    None
}

/// `part_at` below the top. `misses` holds each pair of a place and a type that gave `None`. So a
/// type with shared parts is walked once for each distinct pair, not for each path.
fn part_in(
    place: Type,
    hole: Symbol,
    ty: Type,
    misses: &mut FxHashSet<(Type, Type)>,
) -> Option<Type> {
    #[cfg(test)]
    PART_STEPS.set(PART_STEPS.get() + 1);
    if !place.has_param() || misses.contains(&(place, ty)) {
        return None;
    }
    let found = ensure_stack(|| {
        let lists = match (place.kind(), ty.kind()) {
            (TypeKind::Param(name, MARK_INDEX), _) if name == hole => return Some(ty),
            (TypeKind::Array(ours), TypeKind::Array(theirs)) => {
                return part_in(ours, hole, theirs, misses);
            }
            (TypeKind::Optional(_), TypeKind::Optional(_)) => {
                let p_base = place.without_optionals();
                let t_base = ty.without_optionals();
                let p_wraps = place.depth() - p_base.depth();
                let t_wraps = ty.depth() - t_base.depth();
                if p_wraps == t_wraps {
                    return part_in(p_base, hole, t_base, misses);
                }
                if p_wraps < t_wraps
                    && matches!(p_base.kind(), TypeKind::Param(name, MARK_INDEX) if name == hole)
                {
                    if p_wraps <= t_wraps - p_wraps {
                        let mut out = ty;
                        for _ in 0..p_wraps {
                            #[cfg(test)]
                            PART_STEPS.set(PART_STEPS.get() + 1);
                            let TypeKind::Optional(inner) = out.kind() else {
                                unreachable!(
                                    "`p_wraps < t_wraps` should leave a leading `Optional` in `ty`"
                                );
                            };
                            out = inner;
                        }
                        return Some(out);
                    }
                    let mut out = t_base;
                    for _ in 0..(t_wraps - p_wraps) {
                        #[cfg(test)]
                        PART_STEPS.set(PART_STEPS.get() + 1);
                        out = Type::optional(out);
                    }
                    return Some(out);
                }
                return None;
            }
            (TypeKind::Struct(a, ours), TypeKind::Struct(b, theirs)) if a == b => (ours, theirs),
            (TypeKind::Enum(a, ours), TypeKind::Enum(b, theirs)) if a == b => (ours, theirs),
            (TypeKind::Any(a, ours), TypeKind::Any(b, theirs)) if a == b => (ours, theirs),
            (TypeKind::Function(op, or, om), TypeKind::Function(tp, tr, tm))
                if om == tm && op.get().len() == tp.get().len() =>
            {
                if let Some(found) = part_in(or, hole, tr, misses) {
                    return Some(found);
                }
                (op, tp)
            }
            _ => return None,
        };
        (lists.0.get().iter().zip(lists.1.get()))
            .find_map(|(&ours, &theirs)| part_in(ours, hole, theirs, misses))
    });
    if found.is_none() {
        misses.insert((place, ty));
    }
    found
}

/// How `open_wrap_if_needed` routes remaining open waits from an opened `Wrap` call.
#[derive(Clone, Copy)]
enum WrapWaitMode {
    Candidate,
    Settle,
}

/// Interns `head` with `args` back into a `Type`.
/// Sentinel type marking a clash position in `merge_skeleton` and `fill_clash`.
fn clash() -> Type {
    Type::intern(TypeKind::Param(Symbol::intern(""), HOLE_INDEX))
}

/// Shape key for grouping `any`-bearing seeds: strips `?` layers, keeps `Any`, `Array`, and
/// nominal/associated heads holding `any`, and replaces other parts with `clash()`.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn any_seed_key(ty: Type) -> Type {
    any_seed_key_memo(ty, &mut FxHashMap::default())
}

fn any_seed_key_memo(mut ty: Type, memo: &mut FxHashMap<Type, Type>) -> Type {
    while let TypeKind::Optional(inner) = ty.kind() {
        ty = inner;
    }
    if !ty.holds_any() {
        return clash();
    }
    if let Some(&cached) = memo.get(&ty) {
        return cached;
    }
    #[cfg(test)]
    MERGE_STEPS.set(MERGE_STEPS.get() + 1);
    let out = ensure_stack(|| match nominal(ty) {
        Some((head, args)) => {
            let args: Vec<_> = args
                .get()
                .iter()
                .map(|&a| any_seed_key_memo(a, memo))
                .collect();
            intern_nominal(head, TypeArgs::intern(&args))
        }
        None => match ty.kind() {
            TypeKind::Array(element) => Type::array(any_seed_key_memo(element, memo)),
            TypeKind::Function(params, ret, modes) => {
                let args: Vec<_> = params
                    .get()
                    .iter()
                    .map(|&a| any_seed_key_memo(a, memo))
                    .collect();
                Type::intern(TypeKind::Function(
                    TypeArgs::intern(&args),
                    any_seed_key_memo(ret, memo),
                    modes,
                ))
            }
            TypeKind::Assoc(base, interface, args, k) => {
                let args: Vec<_> = args
                    .get()
                    .iter()
                    .map(|&a| any_seed_key_memo(a, memo))
                    .collect();
                Type::intern(TypeKind::Assoc(
                    any_seed_key_memo(base, memo),
                    interface,
                    TypeArgs::intern(&args),
                    k,
                ))
            }
            TypeKind::Int(_)
            | TypeKind::Float(_)
            | TypeKind::Bool
            | TypeKind::Char
            | TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Param(..)
            | TypeKind::Infer(_)
            | TypeKind::Optional(_)
            | TypeKind::Struct(..)
            | TypeKind::Enum(..)
            | TypeKind::Any(..) => {
                unreachable!(
                    "any_seed_key_memo should strip Optional and handle nominal types before matching ty.kind()"
                )
            }
        },
    });
    memo.insert(ty, out);
    out
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;
    use crate::check::expectation::Origin;
    use crate::check::infer::{Kind, LiteralCheck, ObligationId};
    use crate::check::tests::joins::with_params;
    use crate::diagnostic::Code;
    use crate::mir::tests::assert_near_linear;
    use crate::tir::{Block, EnumId, InterfaceId, LocalId, StructId};

    /// An interface, and a struct that conforms to it.
    pub(super) const SEEN: &str = "interface Seen {\n    fn seen(self) -> i64\n}\nstruct Eye: Seen {\n    v: i64\n    fn seen(self) -> i64 { self.v }\n}\n";

    pub(super) fn at(n: usize) -> Span {
        Span::new(n, n + 1)
    }

    /// The heading of a join whose head is the whole expression, and which is no call.
    pub(super) fn heading(head: Span) -> Heading {
        Heading {
            head,
            whole: head,
            returns: None,
        }
    }

    /// The integer literal `value`, whose type is open.
    pub(super) fn int(c: &mut Checker<'_>, value: u64, n: usize) -> tir::Expr {
        let ty = c.table.fresh(Kind::Int, at(n));
        let value = i128::from(value);
        let check = LiteralCheck {
            span: at(n),
            literal: at(n),
            value,
            negative: None,
        };
        c.table.literal(ty, check);
        tir::Expr::new(ExprKind::Int(value), ty, at(n))
    }

    /// `None`, whose payload is open.
    pub(super) fn none(c: &mut Checker<'_>, n: usize) -> tir::Expr {
        let payload = c.table.fresh(Kind::Any, at(n));
        tir::Expr::new(ExprKind::None, Type::optional(payload), at(n))
    }

    pub(super) fn local(ty: Type, n: usize) -> tir::Expr {
        tir::Expr::new(ExprKind::Local(LocalId(n)), ty, at(n))
    }

    pub(super) fn some(payload: tir::Expr) -> tir::Expr {
        let (ty, span) = (Type::optional(payload.ty), payload.span);
        tir::Expr::new(ExprKind::Wrap(Box::new(payload)), ty, span)
    }

    pub(super) fn array(elements: Vec<tir::Expr>, element: Type, n: usize) -> tir::Expr {
        tir::Expr::new(ExprKind::ArrayLit(elements), Type::array(element), at(n))
    }

    fn block(value: tir::Expr) -> Block {
        let ty = value.ty;
        Block {
            stmts: Vec::new(),
            value: Some(Box::new(value)),
            ty,
        }
    }

    /// `if true { then } else { other }`, of the type `ty`.
    pub(super) fn if_else(then: tir::Expr, other: tir::Expr, ty: Type, n: usize) -> tir::Expr {
        let kind = ExprKind::If {
            cond: Box::new(tir::Expr::new(ExprKind::Bool(true), Type::BOOL, at(n))),
            then_block: block(then),
            else_block: Some(Box::new(block(other))),
            cover: None,
        };
        tir::Expr::new(kind, ty, at(n))
    }

    /// `if true { print(0) }`, which has no `else`.
    pub(super) fn if_without_else(n: usize) -> tir::Expr {
        let operand = tir::Expr::new(ExprKind::Int(0), Type::I64, at(n));
        let print = ExprKind::Print {
            stream: tir::Stream::Stdout,
            operand: Box::new(operand),
        };
        let then_block = Block {
            stmts: vec![tir::Stmt::Expr(tir::Expr::new(print, Type::UNIT, at(n)))],
            value: None,
            ty: Type::UNIT,
        };
        let kind = ExprKind::If {
            cond: Box::new(tir::Expr::new(ExprKind::Bool(true), Type::BOOL, at(n))),
            then_block,
            else_block: None,
            cover: None,
        };
        tir::Expr::new(kind, Type::UNIT, at(n))
    }

    /// `Eye(v: 1)`, of the struct type `eye`.
    pub(super) fn eye(eye: Type, n: usize) -> tir::Expr {
        let TypeKind::Struct(id, _) = eye.kind() else {
            panic!("the type should be the struct `Eye`");
        };
        let id: StructId = id;
        let v = tir::Expr::new(ExprKind::Int(1), Type::I64, at(n));
        tir::Expr::new(ExprKind::Struct { id, args: vec![v] }, eye, at(n))
    }

    /// The join of `values`, each a whole member, with no expected type.
    fn join_all(
        c: &mut Checker<'_>,
        form: JoinForm,
        values: &mut [Checked],
    ) -> Result<Type, Poisoned> {
        join_under(c, form, values, Expectation::None)
    }

    /// `join_all` under the expectation `expected`.
    fn join_under(
        c: &mut Checker<'_>,
        form: JoinForm,
        values: &mut [Checked],
        expected: Expectation,
    ) -> Result<Type, Poisoned> {
        let mut members = whole(values);
        c.join_form(form, heading(at(0)), &mut members, expected, None)
    }

    /// Each of `values` as a whole member.
    fn whole(values: &mut [Checked]) -> Vec<JoinMember<'_>> {
        (values.iter_mut())
            .map(|value| JoinMember {
                value,
                at: Place::Whole,
                label: at(0),
            })
            .collect()
    }

    /// `e` with each type in it as its key, so that two runs compare. `each_type_mut` walks the
    /// whole tree.
    fn keyed(c: &Checker<'_>, e: &mut tir::Expr) {
        e.each_type_mut(&mut |ty| *ty = c.table.key(*ty));
    }

    /// The text of a member after its join, with each type as its key.
    fn shown(c: &Checker<'_>, value: &Checked) -> String {
        match value {
            Ok(e) => {
                let mut e = e.clone();
                keyed(c, &mut e);
                format!("{e:?}")
            }
            Err(poisoned) => format!("poisoned {:?}", poisoned.ty.map(|ty| c.table.key(ty))),
        }
    }

    /// Each order of `0..n`.
    pub(super) fn orders(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![Vec::new()];
        }
        let mut all = Vec::new();
        for shorter in orders(n - 1) {
            for i in 0..n {
                let mut order = shorter.clone();
                order.insert(i, n - 1);
                all.push(order);
            }
        }
        all
    }

    /// Joins the members that `build` makes, in each order, and asserts that each order gives the
    /// same type and the same members. Gives the type as its key, or `None` for poison.
    fn each_order(
        src: &str,
        params: &str,
        build: fn(&mut Checker<'_>, &[Type]) -> Vec<Checked>,
    ) -> Option<Type> {
        let count = with_params(src, params, |c, types| build(c, types).len());
        let mut first: Option<(Option<Type>, Vec<String>)> = None;
        for order in orders(count) {
            let run = with_params(src, params, |c, types| {
                let mut made: Vec<Option<Checked>> =
                    build(c, types).into_iter().map(Some).collect();
                let mut values: Vec<Checked> = (order.iter())
                    .map(|&i| made[i].take().expect("each index should come once"))
                    .collect();
                let ty = join_all(c, JoinForm::If, &mut values).ok();
                let mut shown_in_order = vec![String::new(); count];
                for (value, &i) in values.iter().zip(&order) {
                    shown_in_order[i] = shown(c, value);
                }
                (ty.map(|ty| c.table.key(ty)), shown_in_order)
            });
            match &first {
                Some(first) => assert!(
                    *first == run,
                    "the order {order:?} should give the same join"
                ),
                None => first = Some(run),
            }
        }
        first.and_then(|(ty, _)| ty)
    }

    #[test]
    fn join_should_take_the_type_that_each_member_converts_to() {
        // GIVEN the members `1` and `a: u8`
        // WHEN they join, in each order
        let ty = each_order("", "a: u8", |c, types| {
            vec![Ok(int(c, 1, 1)), Ok(local(types[0], 2))]
        });
        // THEN the join is `u8`
        assert_eq!(ty, Some(Type::U8));
    }

    #[test]
    fn join_should_unify_before_it_wraps() {
        // GIVEN the members `None` and `o: i64??`
        // WHEN they join, in each order
        let ty = each_order("", "", |c, _| {
            let twice = Type::optional(Type::optional(Type::I64));
            vec![Ok(none(c, 1)), Ok(local(twice, 2))]
        });
        // THEN the join is `i64??`: `None` takes the type by unification, with no wrap
        assert_eq!(ty, Some(Type::optional(Type::optional(Type::I64))));
        with_params("", "", |c, _| {
            let twice = Type::optional(Type::optional(Type::I64));
            let mut values = vec![Ok(none(c, 1)), Ok(local(twice, 2))];
            assert!(join_all(c, JoinForm::If, &mut values).is_ok());
            let Ok(first) = &values[0] else {
                panic!("`None` should stay a value");
            };
            assert!(matches!(first.kind, ExprKind::None));
            assert_eq!(c.table.resolve(first.ty), twice);
        });
    }

    #[test]
    fn join_should_add_the_optional_candidate() {
        // GIVEN the members `s: any Seen` and `Some(Eye(v: 1))`
        // WHEN they join, in each order
        let ty = each_order(SEEN, "s: any Seen, e: Eye", |_, types| {
            vec![Ok(local(types[0], 1)), Ok(some(eye(types[1], 2)))]
        });
        // THEN the join is `(any Seen)?`, which no member has: rule A adds it
        let seen = with_params(SEEN, "s: any Seen", |_, types| types[0]);
        assert_eq!(ty, Some(Type::optional(seen)));
    }

    #[test]
    fn join_should_convert_a_made_value_only_at_its_top() {
        // GIVEN the members `xs: [i64]` and `[m]`, where `m: i64?`
        with_params("", "", |c, _| {
            let optional = Type::optional(Type::I64);
            let mut values = vec![
                Ok(local(Type::array(Type::I64), 1)),
                Ok(array(vec![local(optional, 2)], optional, 3)),
            ];
            // WHEN they join
            let joined = join_all(c, JoinForm::Array, &mut values);
            // THEN no candidate takes both: `xs` is made, so its elements do not wrap
            let Err(poisoned) = joined else {
                panic!("the join should be a conflict");
            };
            assert_eq!(poisoned.ty, None);
        });
    }

    #[test]
    fn join_should_leave_out_never_and_untyped_poison() {
        with_params("", "a: u8", |c, types| {
            // GIVEN a `never` member and `a: u8`
            let mut values = vec![Ok(local(Type::NEVER, 1)), Ok(local(types[0], 2))];
            // WHEN they join, THEN the join is `u8`
            assert_eq!(join_all(c, JoinForm::If, &mut values).ok(), Some(Type::U8));
            // GIVEN only `never` members, THEN the join is `never`
            let mut values = vec![Ok(local(Type::NEVER, 1)), Ok(local(Type::NEVER, 2))];
            assert_eq!(
                join_all(c, JoinForm::If, &mut values).ok(),
                Some(Type::NEVER)
            );
            // GIVEN an untyped poisoned member and `a: u8`, THEN the join is poison of type `u8`
            let poisoned = Poisoned::untyped(c.proof(at(3)));
            let mut values = vec![Err(poisoned), Ok(local(types[0], 2))];
            let joined = join_all(c, JoinForm::If, &mut values);
            assert_eq!(
                joined.err().and_then(|poisoned| poisoned.ty),
                Some(Type::U8)
            );
            // GIVEN an untyped poisoned member and `1`, which states no type
            let poisoned = Poisoned::untyped(c.proof(at(3)));
            let mut values = vec![Err(poisoned), Ok(int(c, 1, 4))];
            // THEN the join is untyped poison, and the literal stays open
            let Err(poisoned) = join_all(c, JoinForm::If, &mut values) else {
                panic!("the join should be poisoned");
            };
            assert_eq!(poisoned.ty, None);
            let Ok(literal) = &values[1] else {
                panic!("the literal should stay a value");
            };
            assert!(c.table.resolve(literal.ty).holds_infer());
        });
    }

    /// The type of `T` when `first` is an argument at a parameter `[T]` and `second` an argument
    /// at a parameter `T`.
    fn join_at_array_place(
        src: &str,
        params: &str,
        build: fn(&mut Checker<'_>, &[Type]) -> (Checked, Checked),
    ) -> Option<Type> {
        with_params(src, params, |c, types| {
            let hole = Symbol::intern("T");
            let place = Type::array(Type::intern(TypeKind::Param(hole, MARK_INDEX)));
            let (mut first, mut second) = build(c, types);
            let mut members = [
                JoinMember {
                    value: &mut first,
                    at: Place::Part {
                        place,
                        argument: at(2),
                    },
                    label: at(2),
                },
                JoinMember {
                    value: &mut second,
                    at: Place::Whole,
                    label: at(3),
                },
            ];
            let form = JoinForm::Call { param: hole };
            let ty = c.join_form(form, heading(at(0)), &mut members, Expectation::None, None);
            ty.ok().map(|ty| c.table.resolve(ty))
        })
    }

    #[test]
    fn join_should_take_the_part_of_a_made_argument_as_a_candidate() {
        // GIVEN `opts: [u8?]` at a parameter `[T]` and the literal `3` at `T`
        // WHEN they join at `T`
        let ty = join_at_array_place("", "opts: [u8?]", |c, types| {
            (Ok(local(types[0], 2)), Ok(int(c, 3, 3)))
        });
        // THEN `T` is `u8?`, the part of the argument
        assert_eq!(ty, Some(Type::optional(Type::U8)));
        // GIVEN `es: [any Seen]` at `[T]` and `Eye(v: 1)` at `T`, THEN `T` is `any Seen`
        let ty = join_at_array_place(SEEN, "es: [any Seen], e: Eye", |_, types| {
            (Ok(local(types[0], 2)), Ok(eye(types[1], 3)))
        });
        let seen = with_params(SEEN, "s: any Seen", |_, types| types[0]);
        assert_eq!(ty, Some(seen));
    }

    #[test]
    fn join_should_take_the_part_of_an_argument() {
        with_params("", "a: u8", |c, types| {
            // GIVEN the arguments `[1]` at a parameter `[T]` and `a: u8` at a parameter `T`
            let hole = Symbol::intern("T");
            let place = Type::array(Type::intern(TypeKind::Param(hole, MARK_INDEX)));
            let literal = int(c, 1, 1);
            let element = literal.ty;
            let mut first = Ok(array(vec![literal], element, 2));
            let mut second = Ok(local(types[0], 3));
            let mut members = [
                JoinMember {
                    value: &mut first,
                    at: Place::Part {
                        place,
                        argument: at(2),
                    },
                    label: at(2),
                },
                JoinMember {
                    value: &mut second,
                    at: Place::Whole,
                    label: at(3),
                },
            ];
            // WHEN they join at `T`
            let form = JoinForm::Call { param: hole };
            let ty = c.join_form(form, heading(at(0)), &mut members, Expectation::None, None);
            // THEN `T` is `u8`, and the element of the array is `u8`
            assert_eq!(ty.ok(), Some(Type::U8));
            assert_eq!(c.table.resolve(element), Type::U8);
        });
    }

    #[test]
    fn rejected_candidate_should_leave_no_binding() {
        with_params("", "s: string", |c, types| {
            // GIVEN the members `None`, `s: string` and `t: i64?`, which no candidate takes: a
            // candidate binds the payload of `None` before a later member rejects it
            let mut values = vec![
                Ok(none(c, 1)),
                Ok(local(types[0], 2)),
                Ok(local(Type::optional(Type::I64), 3)),
            ];
            // WHEN they join
            let joined = join_all(c, JoinForm::If, &mut values);
            // THEN the join is a conflict, and the payload of `None` is still open
            assert!(joined.is_err());
            let Ok(first) = &values[0] else {
                panic!("`None` should stay a value");
            };
            assert!(c.table.resolve(first.ty).holds_infer());
        });
    }

    #[test]
    fn join_should_test_one_candidate_per_distinct_type() {
        with_params("", "a: u8", |c, types| {
            // GIVEN 1000 members `a: u8` and one `None`
            let mut values: Vec<Checked> = (0..1000).map(|n| Ok(local(types[0], n))).collect();
            values.push(Ok(none(c, 1000)));
            CANDIDATES.set(0);
            SETTLED.set(0);
            // WHEN they join
            let ty = join_all(c, JoinForm::Array, &mut values);
            // THEN the join is `u8?`, it tests `u8`, `u8?` and the type of `None` once each, and
            // it settles each member once
            assert_eq!(ty.ok(), Some(Type::optional(Type::U8)));
            assert!(
                CANDIDATES.get() <= 3,
                "the join tested {} candidates",
                CANDIDATES.get()
            );
            assert_eq!(SETTLED.get(), 1001);
        });
    }

    /// The steps of the join of `[if true { a } else { b }, ...]`, `n` times, with `ys: [i64?]`,
    /// and how many value positions it settled.
    fn ifs_in_an_array(n: usize) -> (usize, usize) {
        with_params("", "", |c, _| {
            let ifs: Vec<tir::Expr> = (0..n)
                .map(|i| if_else(local(Type::I64, i), local(Type::I64, i), Type::I64, i))
                .collect();
            let optional = Type::optional(Type::I64);
            let mut values = vec![
                Ok(array(ifs, Type::I64, n)),
                Ok(local(Type::array(optional), n + 1)),
            ];
            VALUE_STEPS.set(0);
            SETTLED.set(0);
            let ty = join_all(c, JoinForm::Array, &mut values);
            assert_eq!(ty.ok(), Some(Type::array(optional)));
            (VALUE_STEPS.get(), SETTLED.get())
        })
    }

    #[test]
    fn settle_should_visit_each_value_position_once() {
        // GIVEN an array of `n` ifs whose branches are `i64`, and `ys: [i64?]`
        // WHEN they join to `[i64?]`
        let runs = [
            ifs_in_an_array(100),
            ifs_in_an_array(200),
            ifs_in_an_array(300),
        ];
        // THEN the settle takes the array, each `if`, each branch and `ys` once
        for (run, n) in runs.iter().zip([100, 200, 300]) {
            assert_eq!(run.1, 3 * n + 2);
        }
        // AND the walk of the value positions is linear
        assert_near_linear(runs[0].0, runs[1].0, runs[2].0);
    }

    #[test]
    fn settle_should_wrap_at_the_value_position() {
        with_params("", "", |c, _| {
            // GIVEN the members `[m]`, where `m: i64?`, and `[1]`
            let optional = Type::optional(Type::I64);
            let literal = int(c, 1, 3);
            let element = literal.ty;
            let mut values = vec![
                Ok(array(vec![local(optional, 1)], optional, 2)),
                Ok(array(vec![literal], element, 4)),
            ];
            // WHEN they join
            let ty = join_all(c, JoinForm::Array, &mut values);
            // THEN the join is `[i64?]`, and the `1` in the array is wrapped where it stands
            assert_eq!(ty.ok(), Some(Type::array(optional)));
            let Ok(second) = &values[1] else {
                panic!("the array should stay a value");
            };
            assert_eq!(c.table.resolve(second.ty), Type::array(optional));
            let ExprKind::ArrayLit(elements) = &second.kind else {
                panic!("the member should stay an array literal");
            };
            let ExprKind::Wrap(inner) = &elements[0].kind else {
                panic!("the element should be wrapped");
            };
            assert_eq!(c.table.resolve(elements[0].ty), optional);
            assert!(matches!(inner.kind, ExprKind::Int(1)));
            assert_eq!(c.table.resolve(inner.ty), Type::I64);
        });
    }

    #[test]
    fn apply_should_report_e0043_for_an_if_with_no_else() {
        with_params("", "", |c, _| {
            // GIVEN the members `if true { print(0) }`, with no `else`, and `o: unit?`
            let optional = Type::optional(Type::UNIT);
            let mut values = vec![Ok(if_without_else(1)), Ok(local(optional, 2))];
            // WHEN they join to `unit?`, which wraps the `if`
            let ty = join_all(c, JoinForm::If, &mut values);
            // THEN the `if` has no value to wrap: E0043 at the `if`, and the member is poison of
            // the join's type
            assert_eq!(ty.ok(), Some(optional));
            let found: Vec<(Code, Span)> = (c.diagnostics.iter())
                .map(|d| (d.code(), d.span()))
                .collect();
            assert_eq!(found, vec![(Code::NoValue, at(1))]);
            let Err(poisoned) = &values[0] else {
                panic!("the `if` should be poisoned");
            };
            assert_eq!(poisoned.ty, Some(optional));
        });
    }

    /// The spans of the diagnostics of the unused names of `SEEN`, after `f` runs in `main`.
    fn unused_after(f: fn(&mut Checker<'_>, &[Type])) -> Vec<Span> {
        with_params(SEEN, "s: any Seen, e: Eye", |c, types| {
            f(c, types);
            c.unused()
                .iter()
                .map(crate::diagnostic::Diagnostic::span)
                .collect()
        })
    }

    #[test]
    fn apply_should_record_the_used_interface() {
        let seen = SEEN.find("Seen").expect("SEEN should name `Seen`");
        let seen = Span::new(seen, seen + "Seen".len());
        // GIVEN `main`, which uses no name, THEN `Seen` is unused
        assert!(unused_after(|_, _| {}).contains(&seen));
        // GIVEN `main`, with the join of `s: any Seen` and `Eye(v: 1)`, which converts `Eye`
        // WHEN the unused names are found
        let spans = unused_after(|c, types| {
            let mut values = vec![Ok(local(types[0], 1)), Ok(eye(types[1], 2))];
            let ty = join_all(c, JoinForm::If, &mut values);
            assert_eq!(ty.ok(), Some(types[0]));
        });
        // THEN `Seen` is used
        assert!(!spans.contains(&seen));
    }

    #[test]
    fn required_type_should_decide_a_join_with_untyped_poison() {
        with_params("", "", |c, _| {
            // GIVEN untyped poison (`nope`) and the literal `300`, under the required type `u8`
            let poisoned = Poisoned::untyped(c.proof(at(1)));
            let mut values = vec![Err(poisoned), Ok(int(c, 300, 2))];
            // WHEN they join
            let required = Expectation::Required(Type::U8, Origin::None);
            let joined = join_under(c, JoinForm::If, &mut values, required);
            // THEN the literal meets `u8`: E0040 at `300`, and the join is poison of type `u8`
            let Err(poisoned) = joined else {
                panic!("the join should be poisoned");
            };
            assert_eq!(poisoned.ty, Some(Type::U8));
            let found: Vec<(Code, Span)> = (c.diagnostics.iter())
                .map(|d| (d.code(), d.span()))
                .collect();
            assert_eq!(found, vec![(Code::IntegerDoesNotFit, at(2))]);
        });
    }

    #[test]
    fn join_should_add_the_optional_candidate_of_a_nested_member() {
        // GIVEN the members `Some(Eye(v: 1))` and `if d { s } else { Eye(v: 1) }`, with
        // `s: any Seen`
        // WHEN they join, in each order
        let ty = each_order(SEEN, "s: any Seen, e: Eye", |c, types| {
            let open = c.table.fresh(Kind::Any, at(3));
            let nested = if_else(local(types[0], 3), eye(types[1], 4), open, 5);
            vec![Ok(some(eye(types[1], 1))), Ok(nested)]
        });
        // THEN the join is `(any Seen)?`: the nested member `s` gives `?`-added candidate
        let seen = with_params(SEEN, "s: any Seen", |_, types| types[0]);
        assert_eq!(ty, Some(Type::optional(seen)));
    }

    #[test]
    fn apply_should_report_e0043_for_a_nested_if_with_no_else() {
        with_params("", "", |c, _| {
            // GIVEN the members `if c { None } else { if d { print(0) } }` and `o: unit?`
            let optional = Type::optional(Type::UNIT);
            let open = c.table.fresh(Kind::Any, at(3));
            let outer = if_else(none(c, 1), if_without_else(2), open, 3);
            let mut values = vec![Ok(outer), Ok(local(optional, 4))];
            // WHEN they join to `unit?`, which wraps the inner `if`
            let ty = join_all(c, JoinForm::If, &mut values);
            // THEN one E0043 at the inner `if`, and the outer member is poison of type `unit?`
            assert_eq!(ty.ok(), Some(optional));
            let found: Vec<(Code, Span)> = (c.diagnostics.iter())
                .map(|d| (d.code(), d.span()))
                .collect();
            assert_eq!(found, vec![(Code::NoValue, at(2))]);
            let Err(poisoned) = &values[0] else {
                panic!("the outer `if` should be poisoned");
            };
            assert_eq!(poisoned.ty, Some(optional));
        });
    }

    /// `Some(1)`, `a: u8` and `None`.
    fn some_a_none(c: &mut Checker<'_>, types: &[Type]) -> Vec<Checked> {
        vec![
            Ok(some(int(c, 1, 1))),
            Ok(local(types[0], 2)),
            Ok(none(c, 3)),
        ]
    }

    #[test]
    fn candidate_tests_should_leave_the_table_as_it_was() {
        // GIVEN the members `Some(1)`, `a: u8` and `None`
        // WHEN they join, in each order
        let ty = each_order("", "a: u8", some_a_none);
        // THEN the join is `u8?`
        assert_eq!(ty, Some(Type::optional(Type::U8)));
        with_params("", "a: u8", |c, types| {
            let mut values = some_a_none(c, types);
            let before: Vec<String> = values.iter().map(|value| shown(c, value)).collect();
            // WHEN only the candidates are tested
            let mut members = whole(&mut values);
            let joined = c.join_members(&mut members, None, None, None);
            assert!(matches!(joined, Ok(Joined::Typed(_))));
            // THEN each type in the members is as it was: no test left a binding
            let after: Vec<String> = values.iter().map(|value| shown(c, value)).collect();
            assert_eq!(before, after);
        });
    }

    /// The steps of the leaves and value positions of the join of `[c]`, where `c` is an `else if`
    /// chain of `n` branches, with `xs: [i64]`.
    fn else_if_chain(n: usize) -> usize {
        with_params("", "", |c, _| {
            let mut chain = local(Type::I64, 0);
            for i in 1..n {
                chain = if_else(local(Type::I64, i), chain, Type::I64, i);
            }
            let mut values = vec![
                Ok(array(vec![chain], Type::I64, n)),
                Ok(local(Type::optional(Type::array(Type::I64)), n + 1)),
            ];
            LEAF_STEPS.set(0);
            VALUE_STEPS.set(0);
            let ty = join_all(c, JoinForm::Array, &mut values);
            assert_eq!(ty.ok(), Some(Type::optional(Type::array(Type::I64))));
            LEAF_STEPS.get() + VALUE_STEPS.get()
        })
    }

    #[test]
    fn leaves_of_an_else_if_chain_should_cost_linear_steps() {
        // GIVEN an `else if` chain of n, 2n and 3n branches in an array, beside `xs: [i64]?`
        // AND so the first top does not hold, and the join finds each candidate
        // WHEN each joins
        let steps = [else_if_chain(100), else_if_chain(200), else_if_chain(300)];
        // THEN the leaves cost one step per array around them, so the steps grow linearly
        assert_near_linear(steps[0], steps[1], steps[2]);
    }

    /// How many types `fill` fills in `P_level<T>`, where `P_0<T>` is `T` and `P_n<T>` is
    /// `Two<P_(n-1)<T>, P_(n-1)<T>>`.
    fn filled_at(level: usize) -> usize {
        let two = "struct Two<A, B> {\n    a: A\n    b: B\n}\n";
        with_params(two, "t: Two<i64, i64>", |_, types| {
            let TypeKind::Struct(two, _) = types[0].kind() else {
                panic!("the parameter should be the struct `Two`");
            };
            let hole = Symbol::intern("T");
            let mut place = Type::intern(TypeKind::Param(hole, MARK_INDEX));
            for _ in 0..level {
                place = Type::intern(TypeKind::Struct(two, TypeArgs::intern(&[place, place])));
            }
            FILLED.set(0);
            let filled = fill(place, hole, Type::I64);
            assert!(!filled.has_param());
            FILLED.get()
        })
    }

    #[test]
    fn fill_should_fill_each_distinct_type_once() {
        // GIVEN `P_n<T>`, which holds n + 1 distinct types and 2^n paths to `T`
        // WHEN `fill` puts `i64` for `T` at levels 10 and 12
        // THEN it fills each distinct type once
        assert_eq!(filled_at(10), 11);
        assert_eq!(filled_at(12), 13);
    }

    /// The type of a struct or an enum of id `n` that takes the one argument `arg`.
    /// The ids name no declaration: the functions under test only compare them.
    const NOMINALS: [fn(usize, Type) -> Type; 2] = [
        |n, arg| Type::intern(TypeKind::Struct(StructId(n), TypeArgs::intern(&[arg]))),
        |n, arg| Type::intern(TypeKind::Enum(EnumId(n), TypeArgs::intern(&[arg]))),
    ];

    /// The mark `T`, and a parameter `U` that the join does not mark.
    fn marks() -> (Symbol, Type, Type) {
        let hole = Symbol::intern("T");
        let mark = |name| Type::intern(TypeKind::Param(Symbol::intern(name), MARK_INDEX));
        (hole, mark("T"), mark("U"))
    }

    #[test]
    fn merge_should_join_the_arguments_of_one_nominal_type_only() {
        with_params("", "", |c, _| {
            let open = c.table.fresh(Kind::Any, at(0));
            for nominal in NOMINALS {
                // GIVEN a nominal type with an open argument, and the same type with `i64`
                // WHEN they merge
                // THEN the open argument takes `i64`
                let merged = c.merge(nominal(0, open), nominal(0, Type::I64));
                assert_eq!(merged, Some(nominal(0, Type::I64)));
                // GIVEN two nominal types of two names
                // WHEN they merge
                // THEN they do not
                assert_eq!(c.merge(nominal(0, Type::I64), nominal(1, Type::I64)), None);
            }
            // GIVEN two types that are no array, no optional and no nominal type
            // THEN they merge when they are one type
            assert_eq!(c.merge(Type::I64, Type::I64), Some(Type::I64));
            assert_eq!(c.merge(Type::I64, Type::U8), None);
        });
    }

    #[test]
    fn leaf_fits_should_match_the_shape_of_its_place() {
        let (_, param, _) = marks();
        for nominal in NOMINALS {
            // GIVEN a place of a nominal type that names a parameter
            let place = nominal(0, param);
            // THEN a leaf of that nominal type fits, and one of another name does not
            assert!(leaf_fits(place, nominal(0, Type::I64), 0));
            assert!(!leaf_fits(place, nominal(1, Type::I64), 0));
        }
        // GIVEN an optional place, THEN a leaf that is no optional fits it as its payload
        assert!(leaf_fits(Type::optional(param), Type::I64, 0));
    }

    #[test]
    fn hole_places_should_count_the_places_of_the_hole_only() {
        let (hole, param, other) = marks();
        // GIVEN a place that names `T` once and another parameter once
        let place = NOMINALS[0](0, param);
        let two = Type::intern(TypeKind::Struct(
            StructId(1),
            TypeArgs::intern(&[param, other]),
        ));
        let dup = Type::intern(TypeKind::Struct(
            StructId(1),
            TypeArgs::intern(&[param, param]),
        ));
        // THEN single-place types return false and duplicate-place types return true
        assert!(!has_multiple_hole_places(place, hole));
        assert!(!has_multiple_hole_places(two, hole));
        assert!(!has_multiple_hole_places(other, hole));
        assert!(has_multiple_hole_places(dup, hole));
    }

    #[test]
    fn fill_should_replace_the_hole_only_also_inside_an_associated_type() {
        let (hole, param, other) = marks();
        let assoc = |base| Type::intern(TypeKind::Assoc(base, InterfaceId(0), TypeArgs::NONE, 0));
        // GIVEN `T` beside another parameter, and `T` as the base of an associated type
        // WHEN `T` is filled with `i64`
        let two = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[param, other]),
        ));
        // THEN the other parameter stays, and the base of the associated type is filled
        let filled = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[Type::I64, other]),
        ));
        assert_eq!(fill(two, hole, Type::I64), filled);
        assert_eq!(fill(assoc(param), hole, Type::I64), assoc(Type::I64));
    }

    #[test]
    fn leaf_part_should_find_the_hole_only() {
        let (hole, param, other) = marks();
        with_params("", "", |c, _| {
            // GIVEN a leaf with one array around it
            // THEN its part is the leaf at `T`, and a parameter that is not `T` has no part
            assert_eq!(
                leaf_part(
                    &c.table,
                    Type::array(param),
                    hole,
                    Type::array(Type::I64),
                    1
                ),
                Some(Type::I64)
            );
            assert_eq!(
                leaf_part(&c.table, param, hole, Type::I64, 1),
                Some(Type::I64)
            );
            assert_eq!(leaf_part(&c.table, other, hole, Type::I64, 1), None);
        });
    }

    #[test]
    fn part_at_should_not_find_a_part_in_a_type_of_another_name() {
        let (hole, param, _) = marks();
        let any: fn(usize, Type) -> Type =
            |n, arg| Type::intern(TypeKind::Any(InterfaceId(n), TypeArgs::intern(&[arg])));
        let kinds = [NOMINALS[0], NOMINALS[1], any];
        with_params("", "", |c, _| {
            for kind in kinds {
                // GIVEN a place of a type that names `T`
                // THEN the part at `T` of the type of one name is found, and not of another name
                let place = kind(0, param);
                assert_eq!(
                    part_at(&c.table, place, hole, kind(0, Type::I64)),
                    Some(Type::I64)
                );
                assert_eq!(part_at(&c.table, place, hole, kind(1, Type::I64)), None);
            }
        });
    }

    #[test]
    fn part_at_should_peel_at_most_one_optional_and_skip_open_any() {
        let (hole, param, _) = marks();
        let opt1 = Type::optional(param);
        let opt2 = Type::optional(opt1);
        let opt3 = Type::optional(opt2);
        with_params("", "", |c, _| {
            let open_any = c.table.fresh(Kind::Any, at(0));
            let open_int = c.table.fresh(Kind::Int, at(0));
            assert_eq!(
                part_at(&c.table, opt2, hole, Type::optional(Type::I64)),
                Some(Type::I64)
            );
            assert_eq!(
                part_at(
                    &c.table,
                    opt3,
                    hole,
                    Type::optional(Type::optional(Type::I64))
                ),
                Some(Type::I64)
            );
            assert_eq!(part_at(&c.table, opt2, hole, Type::I64), None);
            assert_eq!(
                part_at(&c.table, opt3, hole, Type::optional(Type::I64)),
                None
            );
            assert_eq!(
                part_at(&c.table, opt2, hole, Type::optional(open_any)),
                None
            );
            assert_eq!(
                part_at(
                    &c.table,
                    opt3,
                    hole,
                    Type::optional(Type::optional(open_any))
                ),
                None
            );
            assert_eq!(
                part_at(&c.table, opt2, hole, Type::optional(open_int)),
                Some(open_int)
            );
        });
    }

    #[test]
    fn exact_part_at_should_not_peel_optional_layers() {
        let (hole, param, _) = marks();
        let opt1 = Type::optional(param);
        let opt2 = Type::optional(opt1);
        assert_eq!(exact_part_at(opt1, hole, Type::I64), None);
        assert_eq!(exact_part_at(opt2, hole, Type::optional(Type::I64)), None);
        assert_eq!(
            exact_part_at(opt2, hole, Type::optional(Type::optional(Type::I64))),
            Some(Type::I64)
        );
    }

    #[test]
    fn leaf_part_should_cap_optional_peels_to_one_per_array_level() {
        let (hole, param, _) = marks();
        let arr_opt1 = Type::optional(Type::array(param));
        let arr_opt2 = Type::optional(arr_opt1);
        let arr_opt3 = Type::optional(arr_opt2);
        let elem_opt_arr_opt = Type::optional(Type::array(Type::optional(param)));
        with_params("", "", |c, _| {
            assert_eq!(
                leaf_part(&c.table, arr_opt1, hole, Type::array(Type::I64), 1),
                Some(Type::I64)
            );
            assert_eq!(
                leaf_part(&c.table, arr_opt2, hole, Type::array(Type::I64), 1),
                None
            );
            assert_eq!(
                leaf_part(
                    &c.table,
                    arr_opt3,
                    hole,
                    Type::optional(Type::array(Type::I64)),
                    2
                ),
                None
            );
            assert_eq!(
                leaf_part(&c.table, elem_opt_arr_opt, hole, Type::array(Type::I64), 1),
                Some(Type::I64)
            );
        });
    }

    #[test]
    fn leaf_fits_should_cap_optional_peels_to_one_per_conversion_point() {
        let (_, param, _) = marks();
        let opt2 = Type::optional(Type::optional(param));
        let opt3 = Type::optional(opt2);
        let arr_opt1 = Type::optional(Type::array(param));
        let arr_opt2 = Type::optional(arr_opt1);
        let arr_opt3 = Type::optional(arr_opt2);
        assert!(!leaf_fits(opt2, Type::I64, 0));
        assert!(leaf_fits(opt2, Type::optional(Type::I64), 0));
        assert!(!leaf_fits(opt3, Type::optional(Type::I64), 1));
        assert!(leaf_fits(arr_opt1, Type::array(Type::I64), 1));
        assert!(!leaf_fits(arr_opt2, Type::array(Type::I64), 1));
        assert!(!leaf_fits(
            arr_opt3,
            Type::optional(Type::array(Type::I64)),
            2
        ));
    }

    #[test]
    fn part_at_and_optional_meets_open_any_should_jump_optional_prefixes() {
        let (hole, param, other) = marks();
        let opt2 = Type::optional(Type::optional(param));
        let opt3 = Type::optional(opt2);
        let box_opt1 = Type::optional(NOMINALS[0](0, param));
        let box_opt2 = Type::optional(Type::optional(NOMINALS[0](0, Type::I64)));
        let arr_opt2 = Type::optional(Type::optional(Type::array(param)));
        let nested_arr_opt2 = Type::optional(Type::optional(Type::array(Type::array(Type::I64))));
        with_params("", "", |c, _| {
            assert_eq!(
                part_at(
                    &c.table,
                    opt2,
                    hole,
                    Type::optional(Type::optional(Type::optional(Type::I64)))
                ),
                Some(Type::optional(Type::I64))
            );
            assert_eq!(
                part_at(
                    &c.table,
                    Type::optional(param),
                    hole,
                    Type::optional(Type::optional(Type::I64))
                ),
                Some(Type::optional(Type::I64))
            );
            assert_eq!(
                part_at(
                    &c.table,
                    Type::optional(other),
                    hole,
                    Type::optional(Type::optional(Type::I64))
                ),
                None
            );
            let i64_opt2 = Type::optional(Type::optional(Type::I64));
            let i64_opt3 = Type::optional(i64_opt2);
            let i64_opt5 = Type::optional(Type::optional(i64_opt3));
            assert_eq!(part_at(&c.table, opt2, hole, i64_opt5), Some(i64_opt3));
            assert_eq!(part_at(&c.table, opt3, hole, i64_opt5), Some(i64_opt2));
            assert_eq!(part_at(&c.table, box_opt1, hole, box_opt2), None);
            assert_eq!(
                part_at(&c.table, arr_opt2, hole, nested_arr_opt2),
                Some(Type::array(Type::I64))
            );

            let v0 = c.table.fresh(Kind::Any, at(0));
            let v1 = c.table.fresh(Kind::Any, at(1));
            assert!(c.unify(v0, Type::optional(v1)));
            assert!(!optional_meets_open_any(&c.table, opt2, Type::optional(v0)));
            assert!(optional_meets_open_any(&c.table, opt3, Type::optional(v0)));
            assert!(!optional_meets_open_any(
                &c.table,
                arr_opt2,
                Type::optional(v0)
            ));
        });
    }

    #[test]
    fn has_multiple_hole_places_should_memoize_and_cap_at_two() {
        let (hole, param, other) = marks();
        // Depth 24 creates 2^25 (> 33M) paths without memoization while staying under the
        // nesting limit, so `< 100` steps proves memoization.
        let mut dag_other = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[other, other]),
        ));
        for _ in 0..24 {
            dag_other = Type::intern(TypeKind::Struct(
                StructId(0),
                TypeArgs::intern(&[dag_other, dag_other]),
            ));
        }
        let place = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[dag_other, param]),
        ));
        crate::check::infer::HOLE_PLACES_STEPS.set(0);
        assert!(!has_multiple_hole_places(place, hole));
        let steps = crate::check::infer::HOLE_PLACES_STEPS.get();
        assert!(steps < 100, "memoized DAG walk should stay linear: {steps}");

        let mut dag_hole = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[param, param]),
        ));
        for _ in 0..24 {
            dag_hole = Type::intern(TypeKind::Struct(
                StructId(0),
                TypeArgs::intern(&[dag_hole, dag_hole]),
            ));
        }
        crate::check::infer::HOLE_PLACES_STEPS.set(0);
        assert!(has_multiple_hole_places(dag_hole, hole));
        let cap_steps = crate::check::infer::HOLE_PLACES_STEPS.get();
        assert!(
            cap_steps < 100,
            "capped DAG walk should stop once count reaches 2: {cap_steps}"
        );

        // 32 distinct trailing args take 3 steps with early break vs 67 without, separating
        // short-circuiting from memoization alone.
        let mut wide_args = vec![param, param];
        for id in 1..=32 {
            wide_args.push(NOMINALS[0](id, other));
        }
        let wide = Type::intern(TypeKind::Struct(StructId(0), TypeArgs::intern(&wide_args)));
        crate::check::infer::HOLE_PLACES_STEPS.set(0);
        assert!(has_multiple_hole_places(wide, hole));
        let wide_steps = crate::check::infer::HOLE_PLACES_STEPS.get();
        assert!(
            wide_steps < 10,
            "early break at count 2 should skip trailing args: {wide_steps}"
        );
    }

    #[test]
    fn put_back_many_should_replace_only_the_none_of_the_held_argument() {
        // GIVEN an array of two `None`, whose second is the place of a held argument
        let none = |n| tir::Expr::new(ExprKind::None, Type::optional(Type::I64), at(n));
        let optional = Type::optional(Type::I64);
        let mut e = array(vec![none(1), none(2)], optional, 3);
        let mut pending = FxHashMap::default();
        pending.insert(
            at(2),
            VecDeque::from([tir::Expr::new(ExprKind::Int(7), Type::I64, at(2))]),
        );
        // WHEN `put_back_many` walks the whole tree
        put_back_many(&mut e, &mut pending);
        // THEN the second `None` holds it, the first stays `None`, and `pending` is empty
        assert!(pending.is_empty());
        let ExprKind::ArrayLit(elements) = &e.kind else {
            panic!("the expression should be an array");
        };
        assert!(matches!(elements[0].kind, ExprKind::None));
        assert!(matches!(elements[1].kind, ExprKind::Int(7)));
    }

    #[test]
    fn join_of_untyped_poison_and_open_literal_should_keep_the_mark_of_a_failed_some() {
        with_params("", "", |c, _| {
            // GIVEN an untyped `Some` that failed, and `1`, which states no type
            let failed = Poisoned {
                failed_some: true,
                ..Poisoned::untyped(c.proof(at(3)))
            };
            let mut values = vec![Err(failed), Ok(int(c, 1, 4))];
            // WHEN they join
            let Err(poisoned) = join_all(c, JoinForm::If, &mut values) else {
                panic!("the join should be poisoned");
            };
            // THEN the join is untyped poison that holds the mark of the failed `Some`
            assert_eq!(poisoned.ty, None);
            assert!(poisoned.failed_some);
        });
    }

    #[test]
    fn conflict_should_leave_out_a_never_member() {
        with_params("", "a: u8", |c, types| {
            // GIVEN a `never` member and `a: u8`, both given as taking
            let mut values = vec![Ok(local(Type::NEVER, 1)), Ok(local(types[0], 2))];
            let mut members = whole(&mut values);
            // WHEN the conflict is made
            let conflict = c.conflict(&mut members, &[0, 1], None, None);
            // THEN its one group is `u8`: the `never` member has no leaf
            assert_eq!(conflict.groups.len(), 1);
            assert_eq!(conflict.groups[0].ty, Type::U8);
        });
    }

    #[test]
    fn member_at_a_fixed_place_should_only_unify() {
        with_params("", "a: u8", |c, types| {
            // GIVEN an `if` of two `u8`, as the member at a fixed place, and the type `u8?`
            let branch = if_else(local(types[0], 1), local(types[0], 2), types[0], 3);
            let mut value: Checked = Ok(branch);
            let before = shown(c, &value);
            let target = Type::optional(types[0]);
            // THEN it does not convert to `u8?`: no wrap is counted
            assert_eq!(c.converts(&mut value, target, true), None);
            assert_eq!(c.converts(&mut value, types[0], true), Some(0));
            // WHEN the member is settled to `u8?`
            let mut member = JoinMember {
                value: &mut value,
                at: Place::Whole,
                label: at(0),
            };
            c.settle_member(&mut member, target, true, at(0));
            // THEN no wrap is added: the value is as it was
            assert_eq!(shown(c, &value), before);
        });
    }

    #[test]
    fn converts_at_top_should_refuse_a_value_with_a_value_position() {
        with_params("", "a: u8", |c, types| {
            let u8_array = Type::array(types[0]);
            // GIVEN an array literal, and a target that is no array
            let mut literal = array(vec![local(types[0], 1)], types[0], 2);
            // THEN it converts at its top to no type: its element is a value position
            assert!(!c.converts_at_top(&mut literal, Type::I64));
            // GIVEN an `if` and its own type
            let mut branch = if_else(local(types[0], 3), local(types[0], 4), types[0], 5);
            assert!(!c.converts_at_top(&mut branch, types[0]));
            // GIVEN a made value at its own type, THEN it converts at its top
            let mut made = local(u8_array, 6);
            assert!(c.converts_at_top(&mut made, u8_array));
        });
    }

    #[test]
    fn merge_should_join_any_arguments_and_clash_skeleton() {
        let src = "interface I<T> {\n    fn get(self) -> T\n}\ninterface J {\n    fn j(self) -> i64\n}\ninterface K {\n    fn k(self) -> i64\n}\nstruct C: J {\n    fn j(self) -> i64 { 1 }\n}\nstruct D: K {\n    fn k(self) -> i64 { 1 }\n}\nstruct Pair<A, B> {\n    a: A\n    b: B\n}\nstruct Box<T> {\n    v: T\n}\n";
        let params = "iu8: any I<u8>, j: any J, k: any K, oj: (any J)?, c: C, d: D, pj: Pair<any J, D>, pk: Pair<C, any K>, bj: Box<any J>, bc: Box<C>";
        with_params(src, params, |c, types| {
            let (iu8, any_j, any_k, opt_j, conc_c, _conc_d, pj, pk, bj, bc) = (
                types[0], types[1], types[2], types[3], types[4], types[5], types[6], types[7],
                types[8], types[9],
            );
            let TypeKind::Any(i_id, _) = iu8.kind() else {
                panic!("`iu8` should be an `any` type");
            };
            let open_var = c.table.fresh(Kind::Any, at(1));
            let open_any_i = Type::intern(TypeKind::Any(i_id, TypeArgs::intern(&[open_var])));

            // GIVEN `any I<?a>` and `any I<u8>`
            // WHEN `merge` joins them in either order
            // THEN both produce `any I<u8>`, and distinct interfaces return `None`
            assert_eq!(c.merge(open_any_i, iu8), Some(iu8));
            assert_eq!(c.merge(iu8, open_any_i), Some(iu8));
            assert_eq!(c.merge(any_j, any_k), None);
            assert_eq!(c.merge(any_j, conc_c), None);

            // GIVEN `[[oj]]` (`[[(any J)?]]`) and `[[c], None]` (`[[C]?]`)
            let nested_opt_j = array(
                vec![array(vec![local(opt_j, 1)], opt_j, 2)],
                Type::array(opt_j),
                3,
            );
            let nested_c_none = array(
                vec![array(vec![local(conc_c, 4)], conc_c, 5), none(c, 6)],
                Type::optional(Type::array(conc_c)),
                7,
            );
            let mut values = [Ok(nested_opt_j), Ok(nested_c_none)];
            let mut members = whole(&mut values);
            let found = c.candidates(&mut members, &[0, 1], None);
            let want_opt_j = Type::array(Type::optional(Type::array(opt_j)));
            assert!(
                found
                    .iter()
                    .any(|&ty| c.table.key(ty) == c.table.key(want_opt_j)),
                "candidates should include `[[(any J)?]?]` from `fill_clash`, got {found:?}"
            );

            // GIVEN `[[Pair(any J, D)], None]` and `[[Pair(C, any K)]]`
            let pair_left = array(
                vec![array(vec![local(pj, 8)], pj, 9), none(c, 10)],
                Type::optional(Type::array(pj)),
                11,
            );
            let pair_right = array(
                vec![array(vec![local(pk, 12)], pk, 13)],
                Type::array(pk),
                14,
            );
            let mut chimera_values = [Ok(pair_left), Ok(pair_right)];
            let mut chimera_members = whole(&mut chimera_values);
            let chimera_found = c.candidates(&mut chimera_members, &[0, 1], None);
            let TypeKind::Struct(pair_id, _) = pj.kind() else {
                panic!("`pj` should be `Pair`");
            };
            let chimera =
                Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[any_j, any_k])));
            let nested_chimera = Type::array(Type::optional(Type::array(chimera)));
            assert!(
                !chimera_found
                    .iter()
                    .any(|&ty| c.table.key(ty) == c.table.key(nested_chimera)),
                "concrete heads must reject `clash()` without forming a chimera"
            );

            // GIVEN `[[Box<any J>], None]` and `[[Box<C>]]`
            let box_any = array(
                vec![array(vec![local(bj, 15)], bj, 16), none(c, 17)],
                Type::optional(Type::array(bj)),
                18,
            );
            let box_conc = array(
                vec![array(vec![local(bc, 19)], bc, 20)],
                Type::array(bc),
                21,
            );
            let mut box_values = [Ok(box_any), Ok(box_conc)];
            let mut box_members = whole(&mut box_values);
            let box_found = c.candidates(&mut box_members, &[0, 1], None);
            let want_box = Type::array(Type::optional(Type::array(bj)));
            assert!(
                box_found
                    .iter()
                    .any(|&ty| c.table.key(ty) == c.table.key(want_box)),
                "outer nominal holding `any` should keep `[[Box<any J>]?]`"
            );
        });
    }

    #[test]
    fn fill_clash_should_fill_open_infer_and_assoc_from_skeleton() {
        with_params("", "", |c, _| {
            let item = 0;
            let i0 = InterfaceId(0);
            let i1 = InterfaceId(1);
            let any_j = Type::intern(TypeKind::Any(i0, TypeArgs::NONE));
            let open_infer = c.table.fresh(Kind::Any, at(1));

            let any_i_u8 = Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[Type::U8])));
            let any_i_i64 = Type::intern(TypeKind::Any(i0, TypeArgs::intern(&[Type::I64])));
            assert_eq!(c.fill_clash(any_i_u8, any_i_i64), None);

            // GIVEN an open infer variable and a concrete skeleton with no hole
            // WHEN `fill_clash` fills it
            // THEN the open infer takes the skeleton, while `clash()` rejects it
            let concrete = Type::array(Type::I64);
            assert_eq!(c.fill_clash(open_infer, concrete), Some(concrete));
            assert_eq!(c.fill_clash(open_infer, clash()), None);
            assert_eq!(c.fill_clash(Type::STRING, Type::I64), None);

            // GIVEN two associated types on the same interface item with distinct bases
            let assoc_any = Type::intern(TypeKind::Assoc(any_j, i0, TypeArgs::NONE, item));
            let assoc_i64 = Type::intern(TypeKind::Assoc(Type::I64, i0, TypeArgs::NONE, item));
            let assoc_other = Type::intern(TypeKind::Assoc(any_j, i1, TypeArgs::NONE, item));
            let assoc_other_item = Type::intern(TypeKind::Assoc(any_j, i0, TypeArgs::NONE, 1));

            let mut clashed = false;
            let same_item = c.merge_skeleton(assoc_any, assoc_i64, &mut clashed);
            assert!(clashed);
            assert_eq!(
                same_item,
                Type::intern(TypeKind::Assoc(clash(), i0, TypeArgs::NONE, item))
            );
            assert_eq!(c.fill_clash(assoc_any, same_item), Some(assoc_any));
            assert_eq!(c.fill_clash(assoc_any, assoc_other), None);
            assert_eq!(c.fill_clash(assoc_any, assoc_other_item), None);

            let mut item_clashed = false;
            assert_eq!(
                c.merge_skeleton(assoc_any, assoc_other, &mut item_clashed),
                clash()
            );
            assert!(item_clashed);

            // GIVEN an optional-wrapped `any` seed against `clash()` and a nominal type holding
            // both concrete and `any` arguments
            // WHEN `fill_clash` and `any_seed_key` run on them
            // THEN the optional layer stays, matching nominal heads recurse, and `any_seed_key`
            // keeps `any`-bearing associated and nominal heads while erasing non-`any` parts
            let opt_any = Type::optional(any_j);
            assert_eq!(c.fill_clash(opt_any, clash()), Some(opt_any));

            let pair_id = StructId(0);
            let pair_seed = Type::intern(TypeKind::Struct(
                pair_id,
                TypeArgs::intern(&[Type::I64, any_j]),
            ));
            let pair_skel = Type::intern(TypeKind::Struct(
                pair_id,
                TypeArgs::intern(&[Type::I64, clash()]),
            ));
            assert_eq!(c.fill_clash(open_infer, pair_skel), None);
            assert_eq!(c.fill_clash(pair_seed, pair_skel), Some(pair_seed));
            assert_eq!(
                any_seed_key(pair_seed),
                Type::intern(TypeKind::Struct(
                    pair_id,
                    TypeArgs::intern(&[clash(), any_j]),
                ))
            );
            assert_eq!(
                any_seed_key(assoc_any),
                Type::intern(TypeKind::Assoc(any_j, i0, TypeArgs::NONE, item))
            );
        });
    }

    fn dag_alias_steps(depth: usize) -> usize {
        use std::fmt::Write as _;
        let mut src = String::from(
            "interface J {\n    fn j(self) -> i64\n}\nstruct C: J {\n    fn j(self) -> i64 { 1 }\n}\nstruct Pair<A, B> {\n    _a: A\n    _b: B\n}\ntype D1<T> = Pair<T, T>\n",
        );
        for k in 2..=depth {
            writeln!(src, "type D{k}<T> = Pair<D{}<T>, D{}<T>>", k - 1, k - 1)
                .expect("writing to a string should not fail");
        }
        writeln!(
            src,
            "fn check_dag(x: D{depth}<any J>, y: D{depth}<C>) {{\n    let _z = if true {{ [[x], None] }} else {{ [[y, None]] }}\n}}\nfn main() {{}}"
        )
        .expect("writing to a string should not fail");
        MERGE_STEPS.set(0);
        let (_, ds) = crate::front_end::checked_with("", &src);
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "depth {depth} should report E0032 for invariant Pair<any J, _> vs Pair<C, _>"
        );
        MERGE_STEPS.get()
    }

    #[test]
    fn dag_alias_joins_should_cost_linear_merge_steps() {
        // GIVEN chained `Pair<T, T>` alias DAGs of depth 8, 16, and 24 in a multi-depth optional
        //       join
        // WHEN checked with `D_d<any J>` against `D_d<C>`
        // THEN `MERGE_STEPS` grows linearly with `d`, not exponentially
        assert_near_linear(dag_alias_steps(8), dag_alias_steps(16), dag_alias_steps(24));
    }

    #[test]
    fn merge_skeleton_should_keep_clashed_flag_across_cached_clean_pairs() {
        // GIVEN a 3-argument struct whose first and third args are equal (`i64`) and whose middle
        //       arg clashes (`i64` vs `string`)
        with_params("", "", |c, _| {
            let triple_id = StructId(0);
            let left = Type::intern(TypeKind::Struct(
                triple_id,
                TypeArgs::intern(&[Type::I64, Type::I64, Type::I64]),
            ));
            let right = Type::intern(TypeKind::Struct(
                triple_id,
                TypeArgs::intern(&[Type::I64, Type::STRING, Type::I64]),
            ));

            // WHEN `merge_skeleton` merges both types (third arg hits cached clean `(i64, i64)`)
            let mut clashed = false;
            let skel = c.merge_skeleton(left, right, &mut clashed);

            // THEN `clashed` stays `true` and the middle slot is `clash()`
            assert!(clashed);
            assert_eq!(
                skel,
                Type::intern(TypeKind::Struct(
                    triple_id,
                    TypeArgs::intern(&[Type::I64, clash(), Type::I64]),
                ))
            );
        });
    }

    fn clashed_bucket_steps(n: usize) -> usize {
        use std::fmt::Write as _;
        let mut src = String::from(
            "interface J {\n    fn j(self) -> i64\n}\nstruct C: J {\n    fn j(self) -> i64 { 1 }\n}\nstruct Pair<A, B> {\n    _a: A\n    _b: B\n}\n",
        );
        for k in 1..=n {
            writeln!(src, "struct S{k} {{}}").expect("writing to a string should not fail");
        }
        src.push_str("fn check_many(j: any J) {\n    let _z = [\n");
        for k in 1..=n {
            writeln!(src, "        Some(Some(Pair(_a: j, _b: S{k}()))),")
                .expect("writing to a string should not fail");
        }
        src.push_str(
            "        Some(Some(Pair(_a: C(), _b: S1()))),\n        Some(None),\n        None,\n    ]\n}\nfn main() {}\n",
        );
        MERGE_STEPS.set(0);
        let (_, ds) = crate::front_end::checked_with("", &src);
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "n={n} should report E0032 for distinct S1..S{n}"
        );
        MERGE_STEPS.get()
    }

    #[test]
    fn clashed_any_seed_buckets_should_cost_linear_merge_steps() {
        // GIVEN 20, 40, and 60 distinct `Pair<any J, Sk>` members in a multi-depth optional join
        // WHEN `add_clashed_candidates` groups their seeds
        // THEN `MERGE_STEPS` grows linearly with member count, not quadratically
        assert_near_linear(
            clashed_bucket_steps(20),
            clashed_bucket_steps(40),
            clashed_bucket_steps(60),
        );
    }

    fn clashed_open_bucket_steps(n: usize) -> usize {
        use std::fmt::Write as _;
        let mut src = String::from(
            "interface J {\n    fn j(self) -> i64\n}\nstruct C: J {\n    fn j(self) -> i64 { 1 }\n}\nstruct Pair<A, B> {\n    _a: A\n    _b: B\n}\n",
        );
        for k in 1..=n {
            writeln!(src, "struct S{k} {{}}").expect("writing to a string should not fail");
        }
        src.push_str("fn check_many_open(j: any J) {\n    let _z = [\n");
        for k in 1..=n {
            writeln!(
                src,
                "        Some(Some(Pair(_a: j, _b: Pair(_a: S{k}(), _b: [])))),"
            )
            .expect("writing to a string should not fail");
        }
        src.push_str(
            "        Some(Some(Pair(_a: C(), _b: Pair(_a: S1(), _b: [1])))),\n        Some(None),\n        None,\n    ]\n}\nfn main() {}\n",
        );
        MERGE_STEPS.set(0);
        let (_, ds) = crate::front_end::checked_with("", &src);
        assert!(
            ds.iter().any(|d| d.code() == Code::Mismatch),
            "n={n} should report E0032 for distinct open seeds S1..S{n}"
        );
        MERGE_STEPS.get()
    }

    #[test]
    fn clashed_open_any_seed_buckets_should_cost_linear_merge_steps() {
        // GIVEN 20, 40, and 60 distinct open `Pair<any J, Pair<Sk, [?a]>>` members
        // WHEN `add_clashed_candidates` filters and groups their seeds
        // THEN `MERGE_STEPS` grows linearly with member count, not quadratically
        assert_near_linear(
            clashed_open_bucket_steps(20),
            clashed_open_bucket_steps(40),
            clashed_open_bucket_steps(60),
        );
    }

    #[test]
    fn put_back_should_replace_placeholder_and_skip_disjoint_sibling_spans() {
        // GIVEN expressions whose spans lie before, around, and after a held placeholder span
        // WHEN `put_back` searches each tree for that placeholder
        // THEN disjoint trees return false in one step without descending, and the enclosing tree
        // replaces the placeholder
        let target = Span::new(12, 15);
        let replacement = tir::Expr::new(ExprKind::Int(7), Type::I64, target);

        let before_child = tir::Expr::new(ExprKind::Int(1), Type::I64, Span::new(2, 5));
        let mut before = tir::Expr::new(
            ExprKind::Wrap(Box::new(before_child)),
            Type::optional(Type::I64),
            Span::new(0, 10),
        );
        let mut value = Some(replacement);
        PUT_BACK_STEPS.set(0);
        assert!(!put_back(&mut before, target, &mut value));
        assert_eq!(PUT_BACK_STEPS.get(), 1);
        assert!(value.is_some());

        let after_child = tir::Expr::new(ExprKind::Int(2), Type::I64, Span::new(22, 25));
        let mut after = tir::Expr::new(
            ExprKind::Wrap(Box::new(after_child)),
            Type::optional(Type::I64),
            Span::new(20, 30),
        );
        PUT_BACK_STEPS.set(0);
        assert!(!put_back(&mut after, target, &mut value));
        assert_eq!(PUT_BACK_STEPS.get(), 1);
        assert!(value.is_some());

        let placeholder = tir::Expr::new(ExprKind::None, Type::I64, target);
        let mut around = tir::Expr::new(
            ExprKind::Wrap(Box::new(placeholder)),
            Type::optional(Type::I64),
            Span::new(10, 20),
        );
        PUT_BACK_STEPS.set(0);
        assert!(put_back(&mut around, target, &mut value));
        assert_eq!(PUT_BACK_STEPS.get(), 2);
        assert!(value.is_none());
        let ExprKind::Wrap(inner) = &around.kind else {
            panic!("expected wrap around replaced placeholder");
        };
        assert!(matches!(inner.kind, ExprKind::Int(7)));
    }

    /// GIVEN an open type that holds both an integer variable and a general variable
    /// WHEN `pick_held_watch_root` selects a watch root
    /// THEN it picks the non-integer root, falls back to the integer root, and returns `None` for
    ///   concrete types
    #[test]
    fn pick_held_watch_root_should_prefer_non_int_root() {
        let mut table = Table::default();
        let int_ty = table.fresh(Kind::Int, at(0));
        let any_ty = table.fresh(Kind::Any, at(1));
        let int_root = table.open_roots(int_ty)[0];
        let any_root = table.open_roots(any_ty)[0];
        let pair = Type::intern(TypeKind::Struct(
            StructId(0),
            TypeArgs::intern(&[int_ty, any_ty]),
        ));

        assert_eq!(pick_held_watch_root(&table, pair), Some(any_root));
        assert_eq!(pick_held_watch_root(&table, int_ty), Some(int_root));
        assert_eq!(pick_held_watch_root(&table, Type::I64), None);
    }

    /// GIVEN two producers on one root and an earlier-span consumer watching that root
    /// WHEN producers retire one by one or clear their produced roots
    /// THEN the consumer wakes only after the last producer leaves the root
    #[test]
    fn final_kahn_should_order_consumer_after_multiple_producers() {
        let mut table = Table::default();
        let t1 = table.fresh(Kind::Int, at(0));
        let r1 = table.open_roots(t1)[0];
        let p1 = FallbackId::Held(0);
        let p2 = FallbackId::Held(1);
        let consumer = FallbackId::Check(ObligationId(0));

        let t_other = table.fresh(Kind::Int, at(1));
        let r_other = table.open_roots(t_other)[0];
        let p_other = FallbackId::Held(9);
        let earlier_blocked = FallbackId::Check(ObligationId(9));

        let mut kahn = FinalKahn::default();
        let epoch_before = kahn.union_epoch;
        kahn.register_or_update_producer(p1, vec![r1], &table);
        let epoch_after_first = kahn.union_epoch;
        assert_ne!(epoch_after_first, epoch_before);
        kahn.register_or_update_producer(p2, vec![r1], &table);
        assert_eq!(kahn.union_epoch, epoch_after_first);
        kahn.register_or_update_producer(p_other, vec![r_other], &table);
        kahn.promote(p1, Type::I64, Vec::new(), at(10), &table);
        kahn.promote(p2, Type::I64, Vec::new(), at(20), &table);
        kahn.promote(earlier_blocked, t_other, vec![r_other], at(0), &table);
        kahn.promote(consumer, t1, vec![r1], at(5), &table);

        assert!(kahn.pop_next(&table) == Some(p1));
        kahn.retire(p1, &table);
        assert_eq!(kahn.producer_count.get(&r1), Some(&1));
        assert!(kahn.pop_next(&table) == Some(p2));

        kahn.retire(p2, &table);
        assert_eq!(kahn.producer_count.get(&r1), None);
        assert!(kahn.pop_next(&table) == Some(consumer));
        kahn.retire(consumer, &table);
        kahn.retire(earlier_blocked, &table);
        kahn.retire(p_other, &table);
        assert!(kahn.pop_next(&table).is_none());

        let t2 = table.fresh(Kind::Int, at(30));
        let r2 = table.open_roots(t2)[0];
        let p3 = FallbackId::Held(2);
        let c2 = FallbackId::Check(ObligationId(1));
        kahn.register_or_update_producer(p3, vec![r2], &table);
        kahn.promote(c2, t2, vec![r2], at(31), &table);
        kahn.register_or_update_producer(p3, Vec::new(), &table);
        assert!(!kahn.produced.contains_key(&p3));
        assert!(kahn.pop_next(&table) == Some(c2));
    }

    /// GIVEN ready check and held entries whose watched roots later merge into a produced root
    /// WHEN `merge_union` records the merge and `pop_next` runs
    /// THEN a zero-producer merge keeps `union_epoch` steady, and a produced merge reblocks both
    ///   consumers behind the producer
    #[test]
    fn final_kahn_should_reblock_ready_check_and_held_after_union() {
        let mut table = Table::default();
        table.set_track_final(true);
        let mut kahn = FinalKahn::default();

        let z1 = table.fresh(Kind::Int, at(0));
        let z2 = table.fresh(Kind::Int, at(1));
        let epoch_before = kahn.union_epoch;
        assert!(table.unify(z1, z2).is_some());
        for (small, big) in table.take_final_unions() {
            kahn.merge_union(small, big, &table);
        }
        assert_eq!(kahn.union_epoch, epoch_before);

        let t1 = table.fresh(Kind::Int, at(10));
        let t2 = table.fresh(Kind::Int, at(11));
        let t3 = table.fresh(Kind::Int, at(12));
        let r1 = table.open_roots(t1)[0];
        let r2 = table.open_roots(t2)[0];
        let r3 = table.open_roots(t3)[0];
        let chk = FallbackId::Check(ObligationId(0));
        let held = FallbackId::Held(0);
        let prod = FallbackId::Held(1);

        kahn.promote(chk, t1, vec![r1], at(10), &table);
        kahn.promote(held, t2, vec![r2], at(11), &table);
        kahn.register_or_update_producer(prod, vec![r3], &table);
        kahn.promote(prod, Type::I64, Vec::new(), at(12), &table);

        let epoch_before_merge = kahn.union_epoch;
        assert!(table.unify(t1, t3).is_some());
        assert!(table.unify(t2, t3).is_some());
        for (small, big) in table.take_final_unions() {
            kahn.merge_union(small, big, &table);
        }
        assert_ne!(kahn.union_epoch, epoch_before_merge);

        assert!(kahn.pop_next(&table) == Some(prod));
        kahn.retire(prod, &table);
        assert!(kahn.pop_next(&table) == Some(chk));
        assert!(kahn.pop_next(&table) == Some(held));
    }

    /// GIVEN retired, suspended, repromoted, and newly re-produced entries in `FinalKahn`
    /// WHEN `retire`, `promote`, `drain_ready_root`, and `pop_next` run
    /// THEN each method ignores duplicate, retired, suspended, and stale-generation entries
    #[test]
    fn final_kahn_should_skip_retired_suspended_and_stale_generation_entries() {
        let mut table = Table::default();
        let mut kahn = FinalKahn::default();

        // Double `retire` and `promote` on retired or already-promoted entries do nothing.
        let p_dup = FallbackId::Held(10);
        kahn.promote(p_dup, Type::I64, Vec::new(), at(10), &table);
        kahn.retire(p_dup, &table);
        let gen_after_first = kahn.promote_gen.get(&p_dup).copied();
        kahn.retire(p_dup, &table);
        assert_eq!(kahn.promote_gen.get(&p_dup).copied(), gen_after_first);
        kahn.promote(p_dup, Type::I64, Vec::new(), at(10), &table);
        assert!(!kahn.promoted.contains_key(&p_dup));

        let c_once = FallbackId::Check(ObligationId(20));
        kahn.promote(c_once, Type::I64, Vec::new(), at(20), &table);
        let gen_once = kahn.promote_gen.get(&c_once).copied();
        let ready_before = kahn.ready_checks.len();
        kahn.promote(c_once, Type::I64, Vec::new(), at(20), &table);
        assert_eq!(kahn.promote_gen.get(&c_once).copied(), gen_once);
        assert_eq!(kahn.ready_checks.len(), ready_before);
        kahn.retire(c_once, &table);

        // `drain_ready_root` returns early when new producers register before the drain runs.
        let t_reprod = table.fresh(Kind::Int, at(21));
        let r_reprod = table.open_roots(t_reprod)[0];
        let p_reprod1 = FallbackId::Held(21);
        let p_reprod2 = FallbackId::Held(22);
        let p_reprod3 = FallbackId::Held(23);
        let w_reprod = FallbackId::Check(ObligationId(21));
        kahn.register_or_update_producer(p_reprod1, vec![r_reprod], &table);
        kahn.promote(w_reprod, t_reprod, vec![r_reprod], at(21), &table);
        kahn.retire(p_reprod1, &table);
        kahn.register_or_update_producer(p_reprod2, vec![r_reprod], &table);
        kahn.register_or_update_producer(p_reprod3, vec![r_reprod], &table);
        kahn.drain_ready_root(r_reprod, &table);
        assert!(kahn.waiting_on_root.contains_key(&r_reprod));
        kahn.retire(p_reprod2, &table);
        kahn.retire(p_reprod3, &table);
        kahn.retire(w_reprod, &table);

        // `drain_ready_root` skips retired, suspended, and stale-generation waiters.
        let t_a = table.fresh(Kind::Int, at(30));
        let t_b = table.fresh(Kind::Int, at(31));
        let r_a = table.open_roots(t_a)[0];
        let r_b = table.open_roots(t_b)[0];
        let p_a = FallbackId::Held(30);
        let p_b = FallbackId::Held(31);
        let w_ret = FallbackId::Check(ObligationId(30));
        let w_susp = FallbackId::Check(ObligationId(31));
        let w_stale = FallbackId::Check(ObligationId(32));
        kahn.register_or_update_producer(p_a, vec![r_a], &table);
        kahn.register_or_update_producer(p_b, vec![r_b], &table);
        kahn.promote(w_ret, t_a, vec![r_a], at(30), &table);
        kahn.promote(w_susp, t_a, vec![r_a], at(31), &table);
        kahn.promote(w_stale, t_a, vec![r_a, r_b], at(32), &table);
        kahn.retire(w_ret, &table);
        kahn.suspend(w_susp, &table);
        kahn.repromote(w_stale, t_a, vec![r_a, r_b], at(32), &table);
        kahn.repromote(w_stale, t_a, vec![r_a, r_b], at(32), &table);
        kahn.retire(p_a, &table);
        kahn.drain_ready_root(r_a, &table);
        assert_eq!(kahn.blocked_roots.get(&w_stale), Some(&1));
        assert!(
            !kahn
                .ready_checks
                .iter()
                .any(|&(id, _)| { matches!(id, ObligationId(30..=32)) })
        );

        // `pop_next` skips retired, suspended, and stale entries in every queue and the heap.
        let mut kahn2 = FinalKahn::default();
        let t_blk = table.fresh(Kind::Int, at(40));
        let r_blk = table.open_roots(t_blk)[0];
        kahn2.register_or_update_producer(FallbackId::Held(99), vec![r_blk], &table);

        let c_ret = FallbackId::Check(ObligationId(40));
        let c_susp = FallbackId::Check(ObligationId(41));
        let c_stale = FallbackId::Check(ObligationId(42));
        let c_ok = FallbackId::Check(ObligationId(43));
        kahn2.promote(c_ret, Type::I64, Vec::new(), at(40), &table);
        kahn2.promote(c_susp, Type::I64, Vec::new(), at(41), &table);
        kahn2.promote(c_stale, Type::I64, Vec::new(), at(50), &table);
        kahn2.promote(c_ok, Type::I64, Vec::new(), at(55), &table);
        kahn2.retire(c_ret, &table);
        kahn2.suspend(c_susp, &table);
        kahn2.repromote(c_stale, t_blk, vec![r_blk], at(50), &table);

        let h_ret = FallbackId::Held(40);
        let h_susp = FallbackId::Held(41);
        let h_stale = FallbackId::Held(42);
        let h_ok = FallbackId::Held(43);
        kahn2.promote(h_ret, Type::I64, Vec::new(), at(44), &table);
        kahn2.promote(h_susp, Type::I64, Vec::new(), at(45), &table);
        kahn2.promote(h_stale, Type::I64, Vec::new(), at(51), &table);
        kahn2.promote(h_ok, Type::I64, Vec::new(), at(56), &table);
        kahn2.retire(h_ret, &table);
        kahn2.suspend(h_susp, &table);
        kahn2.repromote(h_stale, t_blk, vec![r_blk], at(51), &table);

        let f_ret = FallbackId::Held(44);
        let f_susp = FallbackId::Held(45);
        let f_ok = FallbackId::Held(46);
        kahn2.promote(f_ret, t_blk, vec![r_blk], at(1), &table);
        kahn2.promote(f_susp, t_blk, vec![r_blk], at(2), &table);
        kahn2.promote(f_ok, t_blk, vec![r_blk], at(3), &table);
        kahn2.retire(f_ret, &table);
        kahn2.suspend(f_susp, &table);

        assert!(kahn2.pop_next(&table) == Some(c_ok));
        assert!(kahn2.pop_next(&table) == Some(h_ok));
        assert!(kahn2.pop_next(&table) == Some(f_ok));
    }

    #[test]
    fn drop_failed_held_final_should_cascade_poison_in_reverse_order() {
        with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
            let s_only = StructId(0);
            let iface = InterfaceId(10);
            let a = c.table.fresh(Kind::Any, at(1));
            let b = c.table.fresh(Kind::Any, at(2));
            let x = c.table.fresh(Kind::Int, at(3));
            let target_only = Type::intern(TypeKind::Assoc(
                Type::intern(TypeKind::Struct(s_only, TypeArgs::intern(&[x]))),
                iface,
                TypeArgs::NONE,
                0,
            ));

            // Earlier slot watches `a` and carries `b`; later failed slot poisons `a`.
            c.table.hold(at(10), a, Ok(local(b, 10)));
            c.table.hold(at(20), target_only, Ok(local(a, 20)));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(false, &mut placed);

            assert!(
                c.table.held_empty(),
                "reverse poison cascade should drop both slots"
            );
            assert!(
                c.table.reported_open(a),
                "dropped failed slot should poison `a`"
            );
            assert!(
                c.table.reported_open(b),
                "cascaded drop of earlier slot should poison `b`"
            );
        });
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers linear scaling across final held shapes"
    )]
    fn final_held_settlement_should_scale_linearly() {
        use std::fmt::Write as _;

        use crate::check::infer::WALKED;
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;
        use crate::mir::tests::assert_near_linear_for_at;

        let measure_src = |src: &str| -> (usize, usize) {
            HELD_FINAL_STEPS.set(0);
            WALKED.set(0);
            let (program, ds) = checked(src);
            assert!(
                program.is_some() && ds.iter().all(|d| d.code().severity() != Severity::Error),
                "scaling input should check clean: {ds:?}"
            );
            (HELD_FINAL_STEPS.get(), WALKED.get())
        };

        let assert_shape_at =
            |name: &str, base: usize, mut f: Box<dyn FnMut(usize) -> (usize, usize)>| {
                let mut walked_by_size: FxHashMap<usize, usize> = FxHashMap::default();
                assert_near_linear_for_at(&format!("{name} (HELD_FINAL_STEPS): "), base, |size| {
                    let (s, w) = f(size);
                    walked_by_size.insert(size, w);
                    s
                });
                if walked_by_size.values().any(|&w| w > 0) {
                    assert_near_linear_for_at(&format!("{name} (WALKED): "), base, |size| {
                        walked_by_size[&size]
                    });
                }
            };

        let independent_default_assoc_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item: Display }\n\
                 struct Clash<T> { v: T }\n\
                 extend Clash<i64>: Source { type Item = i64 }\n\
                 extend Clash<u8>: Source { type Item = string }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n\
                 fn main() {\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    let _a{i} = [put(42), Some(Clash(v: x{i}))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let reverse_chain_held_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item: Display }\n\
                 struct Step<T> { v: T }\n\
                 extend Step<u8>: Source { type Item = u8 }\n\
                 struct Hop<T> { v: T }\n\
                 extend Hop<i64>: Source { type Item = u8 }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n\
                 fn main() {\n",
            );
            for i in 0..=n {
                writeln!(src, "    let x{i} = 1").expect("writing to a string should not fail");
            }
            for i in 0..n {
                writeln!(
                    src,
                    "    let _s{i} = [put(x{i}), Some(Step(v: x{}))]",
                    i + 1
                )
                .expect("writing to a string should not fail");
            }
            writeln!(
                src,
                "    let w = 1\n    let _end = [put(x{n}), Some(Hop(v: w))]\n}}"
            )
            .expect("writing to a string should not fail");
            src
        };

        let wide_non_assoc_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item: Display }\n\
                 struct Wrap<T> { v: T }\n\
                 extend<T: Display> Wrap<T>: Source { type Item = T }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n\
                 fn main() {\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    let _a{i} = [put(42), Some(Wrap(v: x{i}))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let independent_wait_beside_default_assoc_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item: Display }\n\
                 struct OnlyU8<T> { v: T }\n\
                 extend OnlyU8<u8>: Source { type Item = u8 }\n\
                 struct Hop<T> { v: T }\n\
                 extend Hop<i64>: Source { type Item = u8 }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n\
                 fn main() {\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "    let w{i} = 1\n    let _u{i} = [put(1), Some(OnlyU8(v: w{i}))]"
                )
                .expect("writing to a string should not fail");
            }
            for i in 0..n {
                writeln!(
                    src,
                    "    let d{i} = 1\n    let _h{i} = [put(w{i}), Some(Hop(v: d{i}))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let same_pair_shared_dag_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item }\n\
                 struct Pair<A, B> { a: A\n b: B }\n\
                 extend<T> Pair<T, T>: Source { type Item = i64 }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n\
                 fn dup<T>(x: T) -> Pair<T, T> { Pair(a: x, b: x) }\n\
                 fn main() {\n    let a0 = 1\n    let b0 = 2\n",
            );
            for i in 1..=n {
                writeln!(
                    src,
                    "    let a{i} = dup(a{})\n    let b{i} = dup(b{})",
                    i - 1,
                    i - 1
                )
                .expect("writing to a string should not fail");
            }
            writeln!(
                src,
                "    let _x = [put(42), Some(Pair(a: a{n}, b: b{n}))]\n}}"
            )
            .expect("writing to a string should not fail");
            src
        };

        let exact_conformance_wide_holder_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item }\n\
                 struct Holder<T> { v: T }\n\
                 extend Holder<i64>: Source { type Item = i64 }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "struct A{i} {{}}\nextend Holder<A{i}>: Source {{ type Item = i64 }}"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("fn main() {\n");
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    let _a{i} = [put(42), Some(Holder(v: x{i}))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let exact_conformance_shared_dag_src = |depth: usize, competing: bool| {
            let mut src = String::from(
                "interface Source { type Item: Display }\n\
                 interface Feed { type Out }\n\
                 struct Pair<A, B> { a: A; b: B }\n\
                 struct Hop<T> { v: T }\n\
                 type P0 = i64\n",
            );
            for i in 1..=depth {
                writeln!(src, "type P{i} = Pair<P{}, P{}>", i - 1, i - 1)
                    .expect("writing to a string should not fail");
            }
            let prev = depth - 1;
            if competing {
                src.push_str("type Q0 = u8\n");
                for i in 1..=depth {
                    writeln!(src, "type Q{i} = Pair<Q{}, Q{}>", i - 1, i - 1)
                        .expect("writing to a string should not fail");
                }
                writeln!(
                    src,
                    "extend P{depth}: Source {{ type Item = string }}\n\
                     extend Q{depth}: Source {{ type Item = u8 }}\n\
                     extend Hop<i64>: Feed {{ type Out = Q{prev} }}\n\
                     fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
                     fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
                     fn mk<T>(_x: T) -> Pair<Q{prev}, T>? {{ None }}\n\
                     fn main() {{\n\
                     \x20   let opt = None\n\
                     \x20   let w = 1\n\
                     \x20   if let Some(v) = opt {{\n\
                     \x20       let _a = [put(1), mk(v)]\n\
                     \x20       let _b = [feed(v), Some(Hop(v: w))]\n\
                     \x20   }}\n\
                     }}"
                )
                .expect("writing to a string should not fail");
            } else {
                writeln!(
                    src,
                    "extend P{depth}: Source {{ type Item = u8 }}\n\
                     extend Hop<i64>: Feed {{ type Out = P{prev} }}\n\
                     fn put<S: Source>(_v: S.Item) -> S? {{ None }}\n\
                     fn feed<F: Feed>(_v: F.Out) -> F? {{ None }}\n\
                     fn mk<T>(_x: T) -> Pair<P{prev}, T>? {{ None }}\n\
                     fn main() {{\n\
                     \x20   let opt = None\n\
                     \x20   let w = 1\n\
                     \x20   if let Some(v) = opt {{\n\
                     \x20       let _a = [put(1), mk(v)]\n\
                     \x20       let _b = [feed(v), Some(Hop(v: w))]\n\
                     \x20   }}\n\
                     }}"
                )
                .expect("writing to a string should not fail");
            }
            src
        };

        let measure_shared_target_drop_failed = |n: usize| -> (usize, usize) {
            with_params("", "", |c, _| {
                let pair_id = StructId(0);
                let mut target = Type::I64;
                for i in 0..n {
                    let v = c.table.fresh(Kind::Any, at(i + 1));
                    target =
                        Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[v, target])));
                }
                for i in 0..n {
                    let span = Span::new(1000 + i * 2, 1000 + i * 2 + 1);
                    c.table
                        .hold(span, target, Ok(local(Type::I64, 1000 + i * 2)));
                }
                HELD_FINAL_STEPS.set(0);
                WALKED.set(0);
                let mut placed = FxHashMap::default();
                c.settle_final_held_in(false, &mut placed);
                assert_eq!(c.table.held_len(), n);
                drop(c.table.drain_held());
                (HELD_FINAL_STEPS.get(), WALKED.get())
            })
        };

        let measure_shared_dropped_values_drop_failed = |n: usize| -> (usize, usize) {
            with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
                let only_id = StructId(0);
                let iface = InterfaceId(10);
                let mut val_dag = c.table.fresh(Kind::Any, at(1));
                for _ in 0..n {
                    val_dag = Type::optional(val_dag);
                }
                let open_wait = Type::optional(c.table.fresh(Kind::Int, at(2)));
                let target_open = Type::intern(TypeKind::Assoc(
                    Type::intern(TypeKind::Struct(only_id, TypeArgs::intern(&[open_wait]))),
                    iface,
                    TypeArgs::NONE,
                    0,
                ));
                for i in 0..n {
                    let span = Span::new(1000 + i * 2, 1000 + i * 2 + 1);
                    c.table
                        .hold(span, target_open, Ok(local(val_dag, 1000 + i * 2)));
                }
                HELD_FINAL_STEPS.set(0);
                WALKED.set(0);
                let mut placed = FxHashMap::default();
                c.settle_final_held_in(false, &mut placed);
                assert!(c.table.held_empty());
                (HELD_FINAL_STEPS.get(), WALKED.get())
            })
        };

        let measure_staggered_poison_shared_target_drop_failed = |n: usize| -> (usize, usize) {
            with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
                let pair_id = StructId(0);
                let only_id = StructId(1);
                let iface = InterfaceId(10);
                let mut target = Type::I64;
                let mut roots = Vec::with_capacity(n);
                for i in 0..n {
                    let v = c.table.fresh(Kind::Any, at(i + 1));
                    roots.push(v);
                    target =
                        Type::intern(TypeKind::Struct(pair_id, TypeArgs::intern(&[v, target])));
                }
                for i in 0..n {
                    let span = Span::new(1000 + i * 2, 1000 + i * 2 + 1);
                    c.table
                        .hold(span, target, Ok(local(Type::I64, 1000 + i * 2)));
                }
                for (i, &root) in roots.iter().enumerate() {
                    let k = c.table.fresh(Kind::Int, at(500 + i));
                    let target_open = Type::intern(TypeKind::Assoc(
                        Type::intern(TypeKind::Struct(only_id, TypeArgs::intern(&[k]))),
                        iface,
                        TypeArgs::NONE,
                        0,
                    ));
                    let span = Span::new(4000 + i * 2, 4000 + i * 2 + 1);
                    c.table
                        .hold(span, target_open, Ok(local(root, 4000 + i * 2)));
                }
                HELD_FINAL_STEPS.set(0);
                WALKED.set(0);
                let mut placed = FxHashMap::default();
                c.settle_final_held_in(false, &mut placed);
                assert!(c.table.held_empty());
                (HELD_FINAL_STEPS.get(), WALKED.get())
            })
        };

        let wide_generic_defaulting_same_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item }\n\
                 struct Pair<A, B> { a: A; b: B }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "struct M{i} {{}}\n\
                     extend<T> Pair<M{i}, T>: Source {{ type Item = string }}"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str(
                "extend<T> Pair<i64, T>: Source { type Item = i64 }\n\
                 fn main() {\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    let _a{i} = [put(42), Some(Pair(a: x{i}, b: true))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let wide_generic_defaulting_distinct_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item }\n\
                 struct Pair<A, B> { a: A; b: B }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "struct M{i} {{}}\n\
                     struct B{i} {{}}\n\
                     extend<T> Pair<M{i}, T>: Source {{ type Item = string }}"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str(
                "extend<T> Pair<i64, T>: Source { type Item = i64 }\n\
                 fn main() {\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    let _a{i} = [put(42), Some(Pair(a: x{i}, b: B{i}()))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        let wide_generic_defaulting_wild_prefix_src = |n: usize| {
            let mut src = String::from(
                "interface Source { type Item }\n\
                 struct Triple<A, B, C> { a: A; b: B; c: C }\n\
                 fn put<S: Source>(_v: S.Item) -> S? { None }\n",
            );
            for i in 0..n {
                writeln!(
                    src,
                    "struct M{i} {{}}\n\
                     struct B{i} {{}}\n\
                     extend<T> Triple<T, i64, M{i}>: Source {{ type Item = i64 }}"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("fn main() {\n");
            for i in 0..n {
                writeln!(
                    src,
                    "    let x{i} = 1\n    \
                     let _a{i} = [put(42), Some(Triple(a: B{i}(), b: x{i}, c: M{i}()))]"
                )
                .expect("writing to a string should not fail");
            }
            src.push_str("}\n");
            src
        };

        assert_shape_at(
            "independent_default_assoc",
            32,
            Box::new(|n| measure_src(&independent_default_assoc_src(n))),
        );
        assert_shape_at(
            "reverse_chain_held",
            32,
            Box::new(|n| measure_src(&reverse_chain_held_src(n))),
        );
        assert_shape_at(
            "wide_non_assoc",
            32,
            Box::new(|n| measure_src(&wide_non_assoc_src(n))),
        );
        assert_shape_at(
            "independent_wait_beside_default_assoc",
            32,
            Box::new(|n| measure_src(&independent_wait_beside_default_assoc_src(n))),
        );
        assert_shape_at(
            "same_pair_shared_dag",
            16,
            Box::new(|n| measure_src(&same_pair_shared_dag_src(n))),
        );
        assert_shape_at(
            "exact_conformance_wide_holder",
            32,
            Box::new(|n| measure_src(&exact_conformance_wide_holder_src(n))),
        );
        assert_shape_at(
            "shared_target_drop_failed",
            32,
            Box::new(measure_shared_target_drop_failed),
        );
        assert_shape_at(
            "shared_dropped_values_drop_failed",
            32,
            Box::new(measure_shared_dropped_values_drop_failed),
        );
        assert_shape_at(
            "exact_conformance_shared_dag_single",
            4,
            Box::new(|d| measure_src(&exact_conformance_shared_dag_src(d, false))),
        );
        assert_shape_at(
            "exact_conformance_shared_dag_competing",
            4,
            Box::new(|d| measure_src(&exact_conformance_shared_dag_src(d, true))),
        );
        assert_shape_at(
            "staggered_poison_shared_target_drop_failed",
            16,
            Box::new(measure_staggered_poison_shared_target_drop_failed),
        );
        assert_shape_at(
            "wide_generic_defaulting_same",
            16,
            Box::new(|n| measure_src(&wide_generic_defaulting_same_src(n))),
        );
        assert_shape_at(
            "wide_generic_defaulting_distinct",
            16,
            Box::new(|n| measure_src(&wide_generic_defaulting_distinct_src(n))),
        );
        assert_shape_at(
            "wide_generic_defaulting_wild_prefix",
            16,
            Box::new(|n| measure_src(&wide_generic_defaulting_wild_prefix_src(n))),
        );
    }

    #[test]
    fn drop_failed_held_final_should_advance_waiter_across_multiple_open_any_roots() {
        // One poisoned root advances the waiter to its second open `Any` root and keeps it live.
        with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
            let s_pair = StructId(0);
            let s_only = StructId(1);
            let iface = InterfaceId(10);
            let a = c.table.fresh(Kind::Any, at(1));
            let b = c.table.fresh(Kind::Any, at(2));
            let out = c.table.fresh(Kind::Any, at(3));
            let x = c.table.fresh(Kind::Int, at(4));
            let pair_ab = Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
            let target_only = Type::intern(TypeKind::Assoc(
                Type::intern(TypeKind::Struct(s_only, TypeArgs::intern(&[x]))),
                iface,
                TypeArgs::NONE,
                0,
            ));

            c.table.hold(at(10), pair_ab, Ok(local(out, 10)));
            // Poisoning `b` leaves `a` live in `LiveAnyDag`, so the waiter stays live.
            c.table.hold(at(20), target_only, Ok(local(b, 20)));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(false, &mut placed);

            assert_eq!(c.table.held_len(), 1);
            assert!(!c.table.reported_open(a));
            assert!(c.table.reported_open(b));
            assert!(!c.table.reported_open(out));
            drop(c.table.drain_held());
        });

        // Poisoning both open `Any` roots drops the waiter and poisons its carried value.
        with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
            let s_pair = StructId(0);
            let s_only = StructId(1);
            let iface = InterfaceId(10);
            let a = c.table.fresh(Kind::Any, at(1));
            let b = c.table.fresh(Kind::Any, at(2));
            let out = c.table.fresh(Kind::Any, at(3));
            let x = c.table.fresh(Kind::Int, at(4));
            let pair_ab = Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
            let target_only = Type::intern(TypeKind::Assoc(
                Type::intern(TypeKind::Struct(s_only, TypeArgs::intern(&[x]))),
                iface,
                TypeArgs::NONE,
                0,
            ));

            c.table.hold(at(10), pair_ab, Ok(local(out, 10)));
            c.table.hold(at(20), target_only, Ok(local(b, 20)));
            c.table.hold(at(30), target_only, Ok(local(a, 30)));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(false, &mut placed);

            assert!(c.table.held_empty());
            assert!(c.table.reported_open(a));
            assert!(c.table.reported_open(b));
            assert!(c.table.reported_open(out));
        });
    }

    #[test]
    fn drop_held_slot_should_drop_err_value_when_target_becomes_unnormalizable() {
        with_params("fn dup() {}\nfn dup() {}\n", "", |c, _| {
            let s_box = StructId(0);
            let iface = InterfaceId(10);
            let x = c.table.fresh(Kind::Any, at(1));
            let target_assoc = Type::intern(TypeKind::Assoc(
                Type::intern(TypeKind::Struct(s_box, TypeArgs::intern(&[x]))),
                iface,
                TypeArgs::NONE,
                0,
            ));

            let poisoned = Poisoned::untyped(c.proof(at(20)));
            c.table.hold(at(10), Type::U8, Ok(local(x, 10)));
            c.table.hold(at(20), target_assoc, Err(poisoned));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(true, &mut placed);

            assert_eq!(c.table.resolve(x), Type::U8);
            assert_eq!(
                placed
                    .get(&at(10))
                    .and_then(VecDeque::front)
                    .map(|e| c.table.resolve(e.ty)),
                Some(Type::U8)
            );
            assert!(!placed.contains_key(&at(20)));
            assert!(c.table.held_empty());
        });
    }

    #[test]
    fn non_assoc_ready_should_skip_slot_already_settled_on_earlier_wakeup() {
        with_params("", "", |c, _| {
            let s_pair = StructId(0);
            let s_wrap = StructId(1);
            let iface = InterfaceId(10);
            let p0 = Type::intern(TypeKind::Param(Symbol::intern("T"), 0));
            let pair_of = |a, b| Type::intern(TypeKind::Struct(s_pair, TypeArgs::intern(&[a, b])));
            let wrap_of = |t| Type::intern(TypeKind::Struct(s_wrap, TypeArgs::intern(&[t])));

            c.conformances.add(
                iface,
                tir::Conformance {
                    type_params: 1,
                    target: pair_of(p0, Type::U8),
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc: vec![Some(p0)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );
            c.conformances.add(
                iface,
                tir::Conformance {
                    type_params: 0,
                    target: wrap_of(Type::I64),
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc: vec![Some(Type::U8)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );

            let a = c.table.fresh(Kind::Int, at(1));
            let b = c.table.fresh(Kind::Int, at(2));
            let v = c.table.fresh(Kind::Int, at(3));
            let pair_assoc = Type::intern(TypeKind::Assoc(pair_of(a, b), iface, TypeArgs::NONE, 0));
            let wrap_assoc = Type::intern(TypeKind::Assoc(wrap_of(v), iface, TypeArgs::NONE, 0));

            // Cyclic producers force slot 0 to fail defaulting first and register `b` twice.
            c.table.hold(at(10), pair_assoc, Ok(local(v, 10)));
            c.table.hold(at(20), wrap_assoc, Ok(local(b, 20)));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(true, &mut placed);

            assert_eq!(c.table.resolve(a), Type::I64);
            assert_eq!(c.table.resolve(b), Type::U8);
            assert_eq!(c.table.resolve(v), Type::I64);
            assert_eq!(
                placed
                    .get(&at(10))
                    .and_then(VecDeque::front)
                    .map(|e| c.table.resolve(e.ty)),
                Some(Type::I64)
            );
            assert_eq!(
                placed
                    .get(&at(20))
                    .and_then(VecDeque::front)
                    .map(|e| c.table.resolve(e.ty)),
                Some(Type::U8)
            );
            assert!(c.table.held_empty());
        });
    }

    #[test]
    fn drain_final_events_should_keep_waiting_with_open_any_and_promote_when_int_only() {
        with_params("", "", |c, _| {
            let s_triple = StructId(0);
            let iface = InterfaceId(10);
            let triple_of =
                |a, b, n| Type::intern(TypeKind::Struct(s_triple, TypeArgs::intern(&[a, b, n])));
            c.conformances.add(
                iface,
                tir::Conformance {
                    type_params: 0,
                    target: triple_of(Type::I64, Type::I64, Type::I64),
                    args: TypeArgs::NONE,
                    methods: Vec::new(),
                    assoc: vec![Some(Type::U8)],
                    bounds: Vec::new(),
                    no_copy: Vec::new(),
                },
            );

            let a = c.table.fresh(Kind::Any, at(1));
            let b = c.table.fresh(Kind::Any, at(2));
            let n = c.table.fresh(Kind::Int, at(3));
            let triple_assoc = Type::intern(TypeKind::Assoc(
                triple_of(a, b, n),
                iface,
                TypeArgs::NONE,
                0,
            ));

            // `open_roots` watches `b` first, so settling `b` keeps slot 1 waiting on `a`.
            c.table.hold(at(10), Type::I64, Ok(local(b, 10)));
            c.table.hold(at(20), triple_assoc, Ok(local(Type::U8, 20)));
            c.table.hold(at(30), Type::I64, Ok(local(a, 30)));

            let mut placed = FxHashMap::default();
            c.settle_final_held_in(true, &mut placed);

            assert_eq!(c.table.resolve(a), Type::I64);
            assert_eq!(c.table.resolve(b), Type::I64);
            assert_eq!(c.table.resolve(n), Type::I64);
            assert_eq!(
                placed.get(&at(20)).and_then(VecDeque::front).map(|e| e.ty),
                Some(Type::U8)
            );
            assert!(c.table.held_empty());
        });
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "four inline Sisu programs cover each post-defaulting match arm"
    )]
    fn defaulting_held_slot_should_drop_or_suspend_when_side_effect_binds_sibling_root() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let error_codes = |ds: &[crate::diagnostic::Diagnostic]| -> Vec<Code> {
            ds.iter()
                .filter(|d| d.code().severity() == Severity::Error)
                .map(crate::diagnostic::Diagnostic::code)
                .collect()
        };

        let drop_src = "\
interface Side { type Out }
interface Source { type Item }
struct Box<T> { v: T }
struct Wrap<T> { v: T }
struct Pair<A, B> { a: A; b: B }
extend Box<i64>: Side { type Out = u8 }
extend Pair<i64, i64>: Source { type Item = u8 }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let _p = [put(c), Some(Pair(a: b, b: a))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
}
";
        let (program, ds) = checked(drop_src);
        assert!(program.is_none());
        assert_eq!(error_codes(&ds), vec![Code::NotConform]);

        let suspend_src = "\
interface Side { type Out }
interface Source { type Item }
struct Box<T> { v: T }
struct Wrap<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: d))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
}
";
        let (program, ds) = checked(suspend_src);
        assert!(program.is_none());
        assert_eq!(error_codes(&ds), vec![Code::NotConform]);

        let partial_normalize_src = "\
interface Side { type Out }
interface Source { type Item }
struct Box<T> { v: T }
struct Tail<T> { v: T }
struct Wrap<T> { v: T }
struct Other<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend Tail<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend<T: Source> Triple<i64, u8, T>: Source { type Item = T.Item }
extend Other<u8>: Source { type Item = i64 }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let mut d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: Other(v: d)))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
    link(Tail(v: c), mut d)
}
";
        let (program, ds) = checked(partial_normalize_src);
        assert!(
            program.is_some(),
            "partial normalization to Other<d>.Item should settle once d binds to u8: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());

        let suspend_then_settle_src = "\
interface Side { type Out }
interface Source { type Item }
struct Box<T> { v: T }
struct Tail<T> { v: T }
struct Wrap<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend Tail<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend Triple<i64, u8, u8>: Source { type Item = i64 }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let mut d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: d))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
    link(Tail(v: c), mut d)
}
";
        let (program, ds) = checked(suspend_then_settle_src);
        assert!(
            program.is_some(),
            "suspended held slot should settle once d binds to u8: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());
        let printed = program
            .expect("clean program should produce TIR")
            .to_string();
        assert!(
            printed.contains("(call put<Triple<i64, u8, u8>> c#"),
            "settled held slot should place c back into its put call:\n{printed}"
        );
    }

    #[test]
    fn final_kahn_is_promoted_should_track_promote_suspend_and_retire() {
        let mut table = Table::default();
        let n = table.fresh(Kind::Int, at(1));
        let root_n = table.open_roots(n)[0];
        let mut kahn = FinalKahn::default();
        let id = FallbackId::Held(0);

        assert!(!kahn.is_promoted(id));
        kahn.promote(id, n, vec![root_n], Span::new(1, 2), &table);
        assert!(kahn.is_promoted(id));

        kahn.suspend(id, &table);
        assert!(!kahn.is_promoted(id));

        kahn.promote(id, n, vec![root_n], Span::new(1, 2), &table);
        assert!(kahn.is_promoted(id));

        kahn.retire(id, &table);
        assert!(!kahn.is_promoted(id));
    }

    #[test]
    fn non_assoc_held_should_wait_for_later_held_producer() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        // Three dummy open integers push `n1` past roots 0 and 1.
        // The third held call keeps the second blocked so a broken `watched` list pops `_c1` early.
        let src = "\
interface Id { type Item }
interface Source { type Item }
struct Identity<T> { v: T }
struct Pair<A, B> { a: A; b: B }
struct Wrap<T> { v: T }
extend<T> Identity<T>: Id { type Item = T }
extend Pair<i64, i64>: Source { type Item = u8 }
extend Wrap<i64>: Source { type Item = i64 }
fn take_id<S: Id>(_x: S.Item) -> S? { None }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let _d0 = 1
    let _d1 = 2
    let _d2 = 3
    let n1 = 4
    let n2 = 5
    let n3 = 6
    let n4 = 7
    let _c1 = [take_id(n1), Some(Identity(v: n1))]
    let _c2 = [put(n1), Some(Pair(a: n2, b: n4))]
    let _c3 = [put(n2), Some(Wrap(v: n3))]
}
";
        let (program, ds) = checked(src);
        let errors: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(crate::diagnostic::Diagnostic::code)
            .collect();
        assert!(
            program.is_some(),
            "non-assoc held argument should wait for its later held producer: {ds:?}"
        );
        assert_eq!(errors, Vec::<Code>::new());
        let printed = program
            .expect("clean program should produce TIR")
            .to_string();
        assert!(
            printed.contains("(call take_id<Identity<u8>> n1#"),
            "held argument should settle to u8 after producer binds n1:\n{printed}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers shifted generic, exact, and optional-wrap open-assoc repromotion"
    )]
    fn defaulting_side_effect_should_repromote_shifted_defaultable_assoc() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let error_codes = |ds: &[crate::diagnostic::Diagnostic]| -> Vec<Code> {
            ds.iter()
                .filter(|d| d.code().severity() == Severity::Error)
                .map(crate::diagnostic::Diagnostic::code)
                .collect()
        };

        // Shifted target normalizes to `Other<?d>.Item` (`other = Some(...)`).
        let shifted_generic_src = "\
interface Side { type Out }
interface Source { type Item: Display }
struct Box<T> { v: T }
struct Wrap<T> { v: T }
struct Other<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend<T: Source> Triple<i64, u8, T>: Source { type Item = T.Item }
extend Other<i64>: Source { type Item = i64 }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: Other(v: d)))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
}
";
        let (program, ds) = checked(shifted_generic_src);
        assert!(
            program.is_some(),
            "shifted open defaultable assoc should repromote and settle: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());
        let printed = program
            .expect("clean program should produce TIR")
            .to_string();
        assert!(
            printed.contains("(call put<Triple<i64, u8, Other<i64>>> c#"),
            "repromoted held argument should place c back into put:\n{printed}"
        );

        // Shifted target has only an exact conformance on `Other<i64>` (`other = None`).
        let shifted_exact_src = "\
interface Side { type Out }
interface Source { type Item: Display }
struct Box<T> { v: T }
struct Wrap<T> { v: T }
struct Other<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend Triple<i64, u8, Other<i64>>: Source { type Item = i64 }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: Other(v: d)))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: c))]
}
";
        let (program, ds) = checked(shifted_exact_src);
        assert!(
            program.is_some(),
            "shifted exact-conformance assoc should repromote and settle: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());
        let printed = program
            .expect("clean program should produce TIR")
            .to_string();
        assert!(
            printed.contains("(call put<Triple<i64, u8, Other<i64>>> c#"),
            "repromoted held argument should place c back into put:\n{printed}"
        );

        // Shifted open assoc `Other<?d>.Item` must repromote instead of entering `non_assoc_ready`;
        // running `resolve_held_want` early binds `e` (`Kind::Any`) to `Other<?d>.Item` (`i64?`),
        // which then conflicts when `_g` binds `e` to `i64` instead of letting `put` wrap `e`.
        let shifted_optional_src = "\
interface Side { type Out }
interface Source { type Item }
struct Box<T> { v: T }
struct Wrap<T> { v: T }
struct Other<T> { v: T }
struct Gate<A, F> { a: A; f: F }
struct Pair<A, B> { a: A; b: B }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend Gate<u8, i64>: Source { type Item = Pair<i64, i64> }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
extend<T: Source> Triple<i64, u8, T>: Source { type Item = T.Item }
extend Other<i64>: Source { type Item = i64? }
extend Wrap<i64>: Source { type Item = i64 }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn fresh<T>() -> T { loop {} }
fn main() {
    let a = 1
    let mut b = 2
    let d = 4
    let f = 5
    let e = fresh()
    let _p = [put(e), Some(Triple(a: a, b: b, c: Other(v: d)))]
    link(Box(v: a), mut b)
    let _w = [put(a), Some(Wrap(v: e))]
    let _g = [put(Pair(a: d, b: e)), Some(Gate(a: b, f: f))]
}
";
        let (program, ds) = checked(shifted_optional_src);
        assert!(
            program.is_some(),
            "shifted open assoc should wait for _g to bind d and e before wrapping e to i64?: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());
    }

    #[test]
    fn non_assoc_and_concrete_settlement_should_merge_unions_before_retiring() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let src = "\
interface GateIface { type Item }
interface Source { type Item: Display }
struct Gate<T, G> { v: T; g: G }
struct Hop<T> { v: T }
struct Clash<T> { v: T }
extend<T> Gate<T, u8>: GateIface { type Item = T }
extend Hop<i64>: Source { type Item = u8 }
extend Clash<i64>: Source { type Item = i64 }
extend Clash<u8>: Source { type Item = string }
fn put_gate<S: GateIface>(_x: S.Item) -> S? { None }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let n1 = 1
    let n1_alias = 2
    let _same = [n1, n1_alias]
    let n2 = 3
    let k = 4
    let g = 5
    let w = 6
    let _very_early = [put(\"hi\"), Some(Clash(v: k))]
    let _early = [put(k), Some(Hop(v: n2))]
    let _a = [put_gate(n2), Some(Gate(v: n1, g: g))]
    let _wake = [put(g), Some(Hop(v: w))]
}
";
        let (program, ds) = checked(src);
        let errors: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(crate::diagnostic::Diagnostic::code)
            .collect();
        assert!(
            program.is_some(),
            "merging unions before retiring should keep producer counts balanced: {ds:?}"
        );
        assert_eq!(errors, Vec::<Code>::new());

        // `settle_held_slot` (used by `concrete_ready`) merges pending unions before retiring.
        with_params("", "", |c, _| {
            c.table.set_track_final(true);
            let n1 = c.table.fresh(Kind::Int, at(1));
            let n2 = c.table.fresh(Kind::Int, at(2));
            let n2_alias = c.table.fresh(Kind::Int, at(3));
            let v = c.table.fresh(Kind::Int, at(4));
            assert!(c.table.unify(n2, n2_alias).is_some());
            drop(c.table.take_final_unions());
            let root_n1 = c.table.open_roots(n1)[0];
            let root_n2 = c.table.open_roots(n2)[0];

            let mut kahn = FinalKahn::default();
            kahn.register_or_update_producer(FallbackId::Held(0), vec![root_n1], &c.table);
            kahn.promote(FallbackId::Held(1), n2, vec![root_n2], at(20), &c.table);
            assert!(c.table.unify(n1, n2).is_some());

            let mut held_slots = vec![Some(crate::check::infer::HeldArgument {
                at: at(10),
                want: Type::I64,
                value: Ok(local(v, 10)),
            })];
            let mut placed = FxHashMap::default();
            c.settle_held_slot(0, &mut held_slots, true, &mut placed, &mut kahn);

            assert_eq!(c.table.take_final_unions(), Vec::<(u32, u32)>::new());
            assert!(kahn.producer_count.is_empty());
            assert!(matches!(kahn.pop_next(&c.table), Some(FallbackId::Held(1))));
            c.table.set_track_final(false);
        });
    }

    #[test]
    fn defaulted_generic_assoc_should_route_open_non_assoc_through_non_assoc_ready() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let error_codes = |ds: &[crate::diagnostic::Diagnostic]| -> Vec<Code> {
            ds.iter()
                .filter(|d| d.code().severity() == Severity::Error)
                .map(crate::diagnostic::Diagnostic::code)
                .collect()
        };

        let pair_src = "\
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<K, T, U> { k: K; t: T; u: U }
struct OnlyU8<T> { v: T }
struct Clash<T> { v: T }
extend<T, U> Wrap<i64, T, U>: Source { type Item = Pair<T, U> }
extend OnlyU8<u8>: Source { type Item = u8 }
extend Clash<i64>: Source { type Item = i64 }
extend Clash<u8>: Source { type Item = string }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let t = 2
    let u = 3
    let x: u8 = 4
    let z = 5
    let _p = [put(Pair(a: x, b: z)), Some(Wrap(k: k, t: t, u: u))]
    let _q = [put(u), Some(OnlyU8(v: t))]
    let _r = [put(\"hi\"), Some(Clash(v: u))]
}
";
        let (program, ds) = checked(pair_src);
        assert!(
            program.is_some(),
            "open Pair<T, U> target should route through non_assoc_ready before defaulting U: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());

        let any_boxed_src = "\
interface Boxed<T> { fn get(self) -> T }
interface Side { type Out }
interface Source { type Item }
struct Carry<T> { v: T }
extend<T> Carry<T>: Boxed<u8> { fn get(self) -> u8 { 7 } }
struct Box<K> { k: K }
struct Wrap<K, T> { k: K; t: T }
struct Gate<M> { m: M }
struct OnlyU8<T> { v: T }
extend Box<i64>: Side { type Out = u8 }
extend<T> Wrap<i64, T>: Source { type Item = any Boxed<T> }
extend Gate<i64>: Source { type Item = i64 }
extend OnlyU8<u8>: Source { type Item = u8 }
fn link<S: Side>(_x: S, mut _y: S.Out) {}
fn put<X: Source>(_v: X.Item) -> X? { None }
fn main() {
    let k = 1
    let t = 2
    let m = 3
    let mut z = 4
    let _p = [put(Carry(v: m)), Some(Wrap(k: k, t: t))]
    let _q = [put(t), Some(OnlyU8(v: z))]
    let _k_prod = [put(k), Some(Gate(m: m))]
    link(Box(k: k), mut z)
}
";
        let (program, ds) = checked(any_boxed_src);
        assert!(
            program.is_some(),
            "open any Boxed<T> target should let _q bind T to u8 before defaulting: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());

        // Control: when `u` has no later binder, `Pair<T, U>` still defaults `u` to `i64`.
        let unbound_u_src = "\
interface Source { type Item: Display }
struct Pair<A, B> { a: A; b: B }
struct Wrap<K, T, U> { k: K; t: T; u: U }
extend<T, U> Wrap<i64, T, U>: Source { type Item = Pair<T, U> }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let k = 1
    let t = 2
    let u = 3
    let x: u8 = 4
    let z = 5
    let _p = [put(Pair(a: x, b: z)), Some(Wrap(k: k, t: t, u: u))]
}
";
        let (program, ds) = checked(unbound_u_src);
        assert!(
            program.is_some(),
            "unbound U after open Pair<T, U> routing should still default to i64: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());
    }

    #[test]
    fn concrete_defaulted_assoc_should_settle_before_woken_any_display_sibling() {
        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let src = "\
interface Source { type Item }
struct Pair<A, B> { a: A; b: B }
struct Gate<T> { v: T }
extend<T> Pair<i64, T>: Source { type Item = u8 }
extend Gate<i64>: Source { type Item = any Display }
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let b = 2
    let x = 3
    let _p = [put(x), Some(Pair(a: a, b: b))]
    let _q = [put(x), Some(Gate(v: a))]
}
";
        let (program, ds) = checked(src);
        let errors: Vec<Code> = ds
            .iter()
            .filter(|d| d.code().severity() == Severity::Error)
            .map(crate::diagnostic::Diagnostic::code)
            .collect();
        assert!(
            program.is_some(),
            "concrete u8 target should settle x before woken any Display sibling: {ds:?}"
        );
        assert_eq!(errors, Vec::<Code>::new());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers Q20 DAG, compound trie shapes, and un-normalizable controls"
    )]
    fn generic_defaulting_trie_should_handle_deep_alias_dag_and_compound_patterns() {
        use std::fmt::Write as _;

        use crate::check::tests::checked;
        use crate::diagnostic::Severity;

        let error_codes = |ds: &[crate::diagnostic::Diagnostic]| -> Vec<Code> {
            ds.iter()
                .filter(|d| d.code().severity() == Severity::Error)
                .map(crate::diagnostic::Diagnostic::code)
                .collect()
        };

        // Deep parametric alias DAG `Q20<T>` stays bounded under `MAX_PAT_TRIE_NODES`.
        let mut q20_src = String::from(
            "interface Source { type Item }\n\
             struct Pair<A, B> { a: A; b: B }\n\
             type Q0<T> = T\n",
        );
        for i in 1..=20 {
            writeln!(q20_src, "type Q{i}<T> = Pair<Q{}<T>, Q{}<T>>", i - 1, i - 1)
                .expect("writing to a string should not fail");
        }
        q20_src.push_str(
            "extend<T> Q20<T>: Source { type Item = T }\n\
             fn put<S: Source>(_v: S.Item) -> S? { None }\n\
             fn dup<T>(x: T) -> Pair<T, T> { Pair(a: x, b: x) }\n\
             fn main() {\n    let x0 = 1\n",
        );
        for i in 1..=20 {
            writeln!(q20_src, "    let x{i} = dup(x{})", i - 1)
                .expect("writing to a string should not fail");
        }
        q20_src.push_str("    let _a = [put(42), Some(x20)]\n}\n");
        let (program, ds) = checked(&q20_src);
        assert!(
            program.is_some(),
            "Q20<T> generic defaulting conformance should stay bounded and check clean: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());

        // Valid generic trie shapes with distinct losing `type Item = string`.
        let compound_src = "\
interface Source<Arg> { type Item }
struct Pair<A, B> { a: A; b: B }
struct Box<T> { v: T }
struct M0 {}
extend<T> Pair<[M0], T>: Source<bool> { type Item = string }
extend<T> Pair<[i64], T>: Source<bool> { type Item = i64 }
extend<T> Pair<M0?, T>: Source<bool> { type Item = string }
extend<T> Pair<i64?, T>: Source<bool> { type Item = i64 }
extend<T> Pair<Box<M0>, T>: Source<bool> { type Item = string }
extend<T> Pair<Box<i64>, T>: Source<bool> { type Item = i64 }
struct IArg<T> { v: T }
extend<T> IArg<T>: Source<M0> { type Item = string }
extend<T> IArg<T>: Source<i64> { type Item = i64 }
fn put<A, S: Source<A>>(_a: A, _v: S.Item) -> S? { None }
fn main() {
    let x1 = 1
    let x2 = 2
    let x3 = 3
    let x4 = 4
    let _a1 = [put(true, 10), Some(Pair(a: [x1], b: true))]
    let _a2 = [put(true, 20), Some(Pair(a: Some(x2), b: true))]
    let _a3 = [put(true, 30), Some(Pair(a: Box(v: x3), b: true))]
    let _a4 = [put(x4, 40), Some(IArg(v: true))]
}
";
        let (program, ds) = checked(compound_src);
        assert!(
            program.is_some(),
            "array, optional, nested nominal, and interface-arg generic tries should pass: {ds:?}"
        );
        assert_eq!(error_codes(&ds), Vec::<Code>::new());

        // Un-normalizable shifted targets drop cleanly with `NotConform` (no panic or loop).
        let unnorm_open_src = "\
interface Side { type Out }
interface Source { type Item: Display }
struct Box<T> { v: T }
struct Other<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let d = 4
    let _p = [put(c), Some(Triple(a: a, b: b, c: Other(v: d)))]
    link(Box(v: a), mut b)
}
";
        let (program, ds) = checked(unnorm_open_src);
        assert!(program.is_none());
        assert_eq!(error_codes(&ds), vec![Code::NotConform]);

        let unnorm_concrete_src = "\
interface Side { type Out }
interface Source { type Item: Display }
struct Box<T> { v: T }
struct Triple<A, B, C> { a: A; b: B; c: C }
extend Box<i64>: Side { type Out = u8 }
extend<T> Triple<i64, i64, T>: Source { type Item = T }
fn link<T: Side>(_x: T, mut _y: T.Out) {}
fn put<S: Source>(_v: S.Item) -> S? { None }
fn main() {
    let a = 1
    let mut b = 2
    let c = 3
    let _p = [put(c), Some(Triple(a: a, b: b, c: true))]
    link(Box(v: a), mut b)
}
";
        let (program, ds) = checked(unnorm_concrete_src);
        assert!(program.is_none());
        assert_eq!(error_codes(&ds), vec![Code::NotConform]);
    }

    #[test]
    fn function_types_should_work_in_join_seed_and_clash_helpers() {
        use crate::ast::ParamMode;
        use crate::tir::InterfaceId;
        // GIVEN function types holding an `any` interface type
        let any_i = Type::intern(TypeKind::Any(InterfaceId(0), TypeArgs::NONE));
        let fn_any = Type::function(&[any_i], any_i, &[ParamMode::Plain]);
        // WHEN turned into seed keys
        let seed = any_seed_key_memo(fn_any, &mut FxHashMap::default());
        // THEN the function shape is preserved
        assert!(matches!(seed.kind(), TypeKind::Function(..)));
    }

    #[test]
    fn report_deferred_check_should_dispatch_join() {
        use super::super::generic::DeferredCheck;
        use super::super::infer::{Kind, ObligationId, PendingWatches};

        // GIVEN a deferred join obligation queued directly in `table_state.obligations`
        let src = "fn main() {}\n";
        let program = crate::parser::parse(
            crate::lexer::lex(src).expect("empty main should lex"),
            false,
        )
        .program;
        let mut checker = Checker::new(&program, src, "");
        let span = Span::new(0, 2);
        let result_ty = checker.table.fresh(Kind::Any, span);
        let left = tir::Expr::new(ExprKind::Str("hi".into()), Type::STRING, Span::new(0, 1));
        let right = tir::Expr::new(ExprKind::Int(1), Type::I64, Span::new(1, 2));
        let join_id = ObligationId(checker.table_state.obligations.len());
        checker
            .table_state
            .obligations
            .push(DeferredCheck::Join(DeferredJoin {
                site: Site {
                    form: JoinForm::If,
                    heading: Heading {
                        head: span,
                        whole: span,
                        returns: None,
                    },
                    hole: None,
                    fixed: None,
                },
                binding: None,
                dropped: false,
                in_some: false,
                result_ty,
                tys: vec![left.ty, right.ty, result_ty],
                pending: PendingWatches::default(),
                members: Some(vec![
                    DeferredJoinMember {
                        placeholder_span: left.span,
                        label: left.span,
                        expr: left,
                        at: Place::Whole,
                        was_block: false,
                    },
                    DeferredJoinMember {
                        placeholder_span: right.span,
                        label: right.span,
                        expr: right,
                        at: Place::Whole,
                        was_block: false,
                    },
                ]),
            }));
        // WHEN `report_deferred_check` dispatches the join obligation
        checker.report_deferred_check(join_id);
        // THEN the mismatch is reported
        assert_eq!(checker.diagnostics.errors(), 1);
    }
}
