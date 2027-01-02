//! Shared loop-break traversal and place-part lookup helpers used across the checker.

use rustc_hash::FxHashSet;

use super::infer::Table;
use crate::conformance::ensure_stack;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeKind};
use crate::types::{MARK_INDEX, same_nominal};

#[cfg(test)]
thread_local! {
    /// How many times `part_in` has compared a part of a place with a part of a type, on this
    /// thread.
    pub(super) static PART_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
            tir::Stmt::ForArray { iterable, body, .. }
            | tir::Stmt::ForIter { iterable, body, .. } => {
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
            clauses,
            then_block,
            else_block,
            ..
        } = &mut e.kind
        {
            for clause in clauses {
                each_loop_break_expr_mut(
                    clause.expr_mut(),
                    inner,
                    crossed,
                    on_before,
                    on_after,
                    on_for_array,
                );
            }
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
pub(super) fn optional_meets_open_any(table: &Table, place: Type, ty: Type) -> bool {
    let (ty_wraps, ty_base) = optional_prefix(table, ty);
    if !table.is_open_any(ty_base) {
        return false;
    }
    let (place_wraps, _) = optional_prefix(table, place);
    ty_wraps < place_wraps
}

/// The part of `ty`, an argument's type, at `hole` in its parameter's type `place`. The hole is
/// the join's mark, the `Param` of that name at `MARK_INDEX`. An argument with one fewer `?` or
/// `| E` than `place` wraps once at its top. An open `Any` payload at a deeper optional place
/// skips that peel.
pub(super) fn part_at(
    table: &Table,
    result: Option<tir::EnumId>,
    place: Type,
    hole: Symbol,
    ty: Type,
) -> Option<Type> {
    let mut misses = FxHashSet::default();
    if let Some(found) = part_in(place, hole, ty, &mut misses) {
        return Some(found);
    }
    if let Some(inner) = super::one_layer_with(place, result)
        && (!matches!(place.kind(), TypeKind::Optional(_))
            || !optional_meets_open_any(table, place, ty))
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
            (TypeKind::Struct(..) | TypeKind::Enum(..) | TypeKind::Any(..), _) => {
                same_nominal(place, ty)?
            }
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
