//! Write-back passes that replace inference variables in checked `tir` trees.

use rustc_hash::FxHashSet;

#[cfg(test)]
use super::{DEDUP_UNSETTLED_STEPS, LITERAL_ORIGIN_FLUSH_STEPS};
use super::{Kind, LiteralEntry, LiteralOrigin, Root, Table, Unsettled, Waiting};
use crate::check::Poisoned;
use crate::number::FloatType;
use crate::tir::{self, ExprKind, Type};

/// What a walk over types calls for each type that it visits.
type Each<'a> = &'a mut dyn FnMut(&mut Type);

/// What the write-back of a function or a constant found, and the state that its walk shares. The
/// walk has two passes over the types. `settle` meets each distinct type once and deals with each
/// open variable in it. Then `put` rebuilds each type, with one memo, so a chain of types that
/// name each other costs a step for each link.
#[derive(Default)]
pub(in crate::check) struct Written {
    /// The `Any` variables that no type reached, once for each set, by origin in the source.
    pub(in crate::check) unsettled: Vec<Unsettled>,
    /// Waiting literal checks discharged when open `Int`/`Integer` roots default to `i64`.
    pub(in crate::check) waiting: Vec<Waiting>,
    /// A type still holds an inference variable.
    pub(in crate::check) open: bool,
    /// A visited type holds an associated type (`TypeKind::Assoc`).
    pub(in crate::check) has_assoc: bool,
    /// The types that `settle` has walked.
    seen: FxHashSet<Type>,
}

impl Written {
    /// Defaults each open `Int` or `Integer` to `i64` and each open `Float` to `f64`. Queues
    /// attached literal checks once. Reports the first origin of each unsettled `Any` set (E0050)
    /// unless a poisoned value or failed use reached it.
    pub(super) fn settle(&mut self, table: &mut Table, ty: Type) {
        if !ty.holds_infer() {
            return;
        }
        for root in table.open_roots_in(ty, &mut self.seen) {
            let known = table.sets.root(root);
            match known.kind {
                Kind::Int | Kind::Integer | Kind::Float => {
                    let default_ty = if known.kind == Kind::Float {
                        Type::F64
                    } else {
                        Type::I64
                    };
                    table.bind_raw(root, default_ty);
                    if !known.poisoned {
                        let mut node = root;
                        loop {
                            for &entry in &table.slots[node as usize].literals {
                                if let LiteralEntry::Literal(check) = entry {
                                    self.waiting.push(Waiting::Literal {
                                        check,
                                        ty: default_ty,
                                        use_at: None,
                                    });
                                }
                            }
                            node = table.slots[node as usize].next;
                            if node == root {
                                break;
                            }
                        }
                    }
                }
                Kind::Any => {
                    table.sets.set_root(
                        root,
                        Root {
                            reported: true,
                            ..known
                        },
                    );
                    if !known.poisoned && !known.reported {
                        self.unsettled.push(table.unsettled_entry(root, true));
                    }
                }
            }
        }
    }

    /// Puts the type of each variable in `ty` in its place: the pass after `settle`.
    pub(super) fn put(&mut self, table: &Table, ty: &mut Type) {
        if ty.holds_infer() {
            *ty = table.resolve(*ty);
            self.open |= ty.holds_infer();
        }
        self.has_assoc |= ty.has_assoc();
    }

    /// The two passes over what `walk` visits, each type once for each pass.
    pub(in crate::check) fn walk_types(
        table: &mut Table,
        walk: &mut dyn FnMut(Each<'_>),
    ) -> Written {
        let mut written = Written::default();
        walk(&mut |ty| written.settle(table, *ty));
        walk(&mut |ty| written.put(table, ty));
        dedup_unsettled(&mut written.unsettled);
        written
    }
}

fn span_u32(offset: usize) -> u32 {
    u32::try_from(offset).expect("a span offset is stored as u32, so it should fit in u32")
}

/// Sorts unsettled entries in source order and keeps one entry per span.
pub(in crate::check) fn dedup_unsettled(unsettled: &mut Vec<Unsettled>) {
    let mut tick = || {
        #[cfg(test)]
        DEDUP_UNSETTLED_STEPS.set(DEDUP_UNSETTLED_STEPS.get() + 1);
    };
    crate::source::radix_sort_u32(unsettled, |u| span_u32(u.origin.end()), &mut tick);
    crate::source::radix_sort_u32(unsettled, |u| span_u32(u.origin.start()), &mut tick);
    unsettled.dedup_by_key(|u| u.origin);
}

/// Sorts `work` in ascending `origin.span.start()` order in linear time with a 4-pass
/// byte radix sort so `flush_pending_literal_origins` stays O(n).
pub(super) fn sort_work_by_origin_start(work: &mut Vec<(Type, LiteralOrigin)>) {
    crate::source::radix_sort_u32(
        work,
        |(_, origin)| span_u32(origin.span.start()),
        || {
            #[cfg(test)]
            LITERAL_ORIGIN_FLUSH_STEPS.set(LITERAL_ORIGIN_FLUSH_STEPS.get() + 1);
        },
    );
}

/// A checked result whose types the write-back puts in place: each open `Int` is `i64`, and each
/// `Any` set that no type reached is E0050.
pub(in crate::check) trait WriteBack {
    /// Whether this result owns locals in `BodyState::locals` that write-back must walk.
    fn walks_locals(&self) -> bool {
        false
    }

    #[cfg(test)]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn write_back_all(&mut self, table: &mut Table) -> Written {
        self.write_back_with_locals(table, &mut [])
    }

    fn write_back_with_locals(&mut self, table: &mut Table, locals: &mut [tir::Local]) -> Written {
        let walk_locals = self.walks_locals();
        let written = Written::walk_types(table, &mut |each| {
            if walk_locals {
                for local in locals.iter_mut() {
                    each(&mut local.ty);
                }
            }
            self.each_type_mut(&mut |ty| each(ty));
        });
        self.each_root_mut(&mut |e| float_literals(e, table));
        written
    }

    /// Calls `f` on each expression at the top of the result.
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr));
    /// Calls `f` on every statement nested inside the result.
    fn each_stmt_mut(&mut self, _f: &mut impl FnMut(&mut tir::Stmt)) {}
    /// Calls `f` on each type in the result.
    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type));
    /// Whether the result kept its checked TIR tree (so held arguments can be put back into it).
    fn is_ok(&self) -> bool {
        true
    }
}

/// Each `Int` node typed `f32` or `f64` becomes a `Float`, and each settled open `f32` float
/// literal uses its single-rounded value recorded on `table`.
pub(in crate::check) fn float_literals(e: &mut tir::Expr, table: &Table) {
    if let ExprKind::Int(value) = e.kind
        && let Some(float) = e.ty.float_type()
    {
        #[expect(
            clippy::cast_precision_loss,
            reason = "E0104 has checked that the literal is exact when its variable settled"
        )]
        let x = match float {
            FloatType::F32 => f64::from(value as f32),
            FloatType::F64 => value as f64,
        };
        e.kind = ExprKind::Float(x);
    } else if matches!(e.kind, ExprKind::Float(_))
        && e.ty == Type::F32
        && let Some(f32_val) = table.open_f32(e.span)
    {
        e.kind = ExprKind::Float(f64::from(f32_val));
    }
    e.each_child_mut(&mut |child| float_literals(child, table));
    if let ExprKind::Unary {
        op: crate::ast::UnaryOp::Neg,
        operand,
    } = &e.kind
        && let ExprKind::Float(x) = operand.kind
    {
        e.kind = ExprKind::Float(-x);
    }
}

impl WriteBack for tir::Expr {
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        f(self);
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        tir::Expr::each_stmt_mut(self, f);
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        tir::Expr::each_type_mut(self, f);
    }
}

impl WriteBack for tir::Block {
    fn walks_locals(&self) -> bool {
        true
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        self.each_expr_mut(f);
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        tir::Block::each_stmt_mut(self, f);
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        tir::Block::each_type_mut(self, f);
    }
}

impl<T: WriteBack> WriteBack for Option<T> {
    fn walks_locals(&self) -> bool {
        self.as_ref().is_some_and(WriteBack::walks_locals)
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        if let Some(inner) = self {
            inner.each_root_mut(f);
        }
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        if let Some(inner) = self {
            inner.each_stmt_mut(f);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        if let Some(inner) = self {
            inner.each_type_mut(f);
        }
    }

    fn is_ok(&self) -> bool {
        self.is_some()
    }
}

/// A failed value holds the types it kept, which can hold a variable too.
impl WriteBack for Result<tir::Expr, Poisoned> {
    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        if let Ok(expr) = self {
            f(expr);
        }
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        if let Ok(expr) = self {
            expr.each_stmt_mut(f);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        match self {
            Ok(expr) => expr.each_type_mut(f),
            Err(poisoned) => {
                if let Some(ty) = &mut poisoned.ty {
                    f(ty);
                }
                if let Some(misfit) = &mut poisoned.found {
                    f(&mut misfit.ty);
                }
            }
        }
    }

    fn is_ok(&self) -> bool {
        Result::is_ok(self)
    }
}
