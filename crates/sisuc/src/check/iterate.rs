//! `for` loops over `Iterable` and `Iterator` values.
//! They lower to a hidden `let mut` iterator local and a `while let` loop.
//! Loop labels and early-exit drops (`break` and `return`) follow the existing loop rules.

use super::array::must_unwrap;
use super::expr::local;
use super::stmt::lower_loop;
use super::use_kind::Use;
use super::{Checker, Expectation, LoopFrame, LoopKind, Poisoned, block_expr, type_of};
use crate::ast;
use crate::diagnostic::{CannotMoveCause, DiagnosticKind, UnwrapHelp};
use crate::source::Span;
use crate::tir::{self, ExprKind, InterfaceId, Type, TypeArgs, TypeKind};

/// How a non-array `for` source iterates.
pub(super) enum IterKind {
    /// Conforms to `Iterator` (copyable or move-only): the source is the iterator directly.
    Iterator { item_ty: Type, next_method: u32 },
    /// Conforms only to `Iterable`: call `iter(self)` once into the hidden local, then `next()`.
    Iterable {
        item_ty: Type,
        iter_ty: Type,
        iter_method: u32,
        next_method: u32,
    },
}

impl Checker<'_> {
    /// The index of requirement `name` on `interface`.
    fn requirement_index(&self, interface: InterfaceId, name: &str) -> Option<u32> {
        let info = self.interfaces.get(interface.0)?;
        let pos = info
            .requirements
            .iter()
            .position(|r| r.name.name.as_str() == name)?;
        u32::try_from(pos).ok()
    }

    /// Normalizes `assoc` using `normalize_open` when it holds inference variables, or
    /// `normalize_concrete` otherwise.
    pub(super) fn normalize_iter_assoc(&self, assoc: Type) -> Type {
        if assoc.holds_infer() {
            self.normalize_open(assoc).unwrap_or(assoc)
        } else {
            self.normalize_concrete(assoc)
        }
    }

    /// Classifies `ty` as an `Iterator` or `Iterable` `for` source.
    /// Returns `None` when `ty` is a bare open inference variable or conforms to neither
    /// interface. Never caches keys with `holds_infer()` on `Checker` (ADR 0053).
    /// When `ty` still holds open inference variables, records a deferred bound obligation so
    /// conditional conformance and `NoCopy` rules are re-checked once `ty` settles.
    pub(super) fn classify_for_iterable(&mut self, ty: Type, span: Span) -> Option<IterKind> {
        let mut resolved = self.table.resolve(ty);
        if self.match_range_i64(resolved) {
            resolved = self.table.resolve(ty);
        }
        if self.table.is_open_var(resolved) {
            return None;
        }
        let iterator_id = self.lang.iterator;
        let iterable_id = self.lang.iterable;
        if self.is_iterator(iterator_id) && self.conforms(resolved, iterator_id, TypeArgs::NONE) {
            if resolved.holds_infer() {
                self.record_iter_obligation(iterator_id, resolved, span);
            }
            let next_method = self.requirement_index(iterator_id, "next")?;
            let item_assoc =
                Type::intern(TypeKind::Assoc(resolved, iterator_id, TypeArgs::NONE, 0));
            let item_ty = self.normalize_iter_assoc(item_assoc);
            return Some(IterKind::Iterator {
                item_ty,
                next_method,
            });
        }
        if self.is_iterable(iterable_id) && self.conforms(resolved, iterable_id, TypeArgs::NONE) {
            if resolved.holds_infer() {
                self.record_iter_obligation(iterable_id, resolved, span);
            }
            let iter_method = self.requirement_index(iterable_id, "iter")?;
            let next_method = self.requirement_index(iterator_id, "next")?;
            let item_assoc =
                Type::intern(TypeKind::Assoc(resolved, iterable_id, TypeArgs::NONE, 0));
            let iter_assoc =
                Type::intern(TypeKind::Assoc(resolved, iterable_id, TypeArgs::NONE, 1));
            let item_ty = self.normalize_iter_assoc(item_assoc);
            let iter_ty = self.normalize_iter_assoc(iter_assoc);
            return Some(IterKind::Iterable {
                item_ty,
                iter_ty,
                iter_method,
                next_method,
            });
        }
        None
    }

    fn record_iter_obligation(&mut self, interface: InterfaceId, on: Type, at: Span) {
        self.record_bound_obligation(
            super::generic::BoundObligation {
                at,
                bound: super::interface::AppliedBound::plain(interface, at),
                on,
                arg_cursor: std::cell::Cell::new(0),
                call: None,
                need_method: None,
                implied: None,
            },
            on,
        );
    }

    /// Checks `for name in e { body }` for an `Iterable` or `Iterator` source.
    /// Arrays keep `Stmt::ForArray`; optional arrays and non-iterables report their diagnostics.
    #[expect(
        clippy::too_many_lines,
        reason = "checks source classification, move rejection, iterator binding, and loop rewrite in one place"
    )]
    pub(super) fn for_iterable(
        &mut self,
        span: Span,
        (keyword, label): (Span, Option<&ast::Ident>),
        name: &ast::Ident,
        e: &ast::Expr,
        body: &ast::Block,
    ) -> Result<tir::Stmt, Poisoned> {
        let (checked, header_info) = self.in_header(keyword, label.cloned(), |c| {
            let checked = c.with_expr_flags(|f| f.indexed = true, |c| c.value_as(e, Use::Receiver));
            let Some(ty) = type_of(&checked) else {
                return (
                    Err(checked
                        .expect_err("a missing source type should come from an error")
                        .reported),
                    None,
                );
            };
            let ty = c.table.resolve(ty);
            if let TypeKind::Array(element) = ty.kind() {
                return (
                    checked.map_err(|f| f.reported),
                    Some(ForSourceKind::Array(element)),
                );
            }
            if matches!(ty.kind(), TypeKind::Optional(p) if matches!(p.kind(), TypeKind::Array(_)))
            {
                let reported = c.diagnostics.error(must_unwrap(e, UnwrapHelp::It));
                return (Err(reported), None);
            }
            if let TypeKind::Optional(payload) = ty.kind()
                && c.table.is_open_any(payload)
            {
                c.table.poison(ty);
                let reported = c.diagnostics.error(must_unwrap(e, UnwrapHelp::It));
                return (Err(reported), None);
            }
            if c.table.is_open_any(ty) {
                let reported = c.report_open_use(e.span, ty);
                return (Err(reported), None);
            }
            if let Some(kind) = c.classify_for_iterable(ty, e.span) {
                let resolved = c.table.resolve(ty);
                return match checked {
                    Ok(expr) => (Ok(expr), Some(ForSourceKind::Iter(resolved, kind))),
                    Err(failed) => (Err(failed.reported), None),
                };
            }
            let shown = c.table.default_open(ty);
            if ty.holds_infer() {
                c.table.poison(ty);
            }
            let found = c.type_name(shown);
            let from_zero = shown == Type::I64 && !c.source.text(e.span).starts_with('{');
            let reported = c.error(DiagnosticKind::ForNeedsArray {
                found,
                at: e.span,
                from_zero,
            });
            (Err(reported), None)
        });

        let element = match &header_info {
            Some(ForSourceKind::Array(element)) => Some(*element),
            Some(ForSourceKind::Iter(
                _,
                IterKind::Iterator { item_ty, .. } | IterKind::Iterable { item_ty, .. },
            )) => Some(*item_ty),
            None => None,
        };
        let frame = LoopFrame::new(LoopKind::For, keyword, label.cloned(), Expectation::None);
        let ((x, body_checked), _) = self.loop_body(frame, |c| {
            c.body.hints.flags.dropped = Some(body.span);
            c.unwrapping_block("for", name, element, body, Expectation::None)
        });
        if let Ok(body_checked) = &body_checked {
            self.discard_tail(body, body_checked);
        }
        let ast_body_span = body.span;
        let (source_expr, body) = match (checked, body_checked) {
            (Ok(source_expr), Ok(body)) => (source_expr, body),
            (Err(reported), _) | (_, Err(Poisoned { reported, .. })) => {
                return Err(Poisoned::typed(Type::UNIT, reported));
            }
        };
        let cover = Box::new(tir::LoopCover {
            span: keyword,
            header_span: keyword.to(e.span),
            body_span: ast_body_span,
            body_id: None,
            exit_id: None,
        });
        match header_info.expect("an Ok source should have a classified kind") {
            ForSourceKind::Array(_) => Ok(tir::Stmt::ForArray {
                item: x,
                iterable: source_expr,
                body,
                span,
                cover: Some(cover),
            }),
            ForSourceKind::Iter(source_ty, kind) => {
                // `InterfaceCall` nodes and `ForIter` require `mono` to run even in non-generic
                // programs.
                self.instantiates |= !span.in_prelude();
                let item_ty = element.expect("an iterator loop should have an element type");
                match kind {
                    IterKind::Iterator {
                        item_ty: _,
                        next_method,
                    } => {
                        let iter_local = self.fresh_var(source_ty);
                        self.body
                            .state
                            .for_iter_sources
                            .insert(iter_local, name.name);
                        let next_expr = self.iter_next_call(
                            iter_local,
                            source_ty,
                            item_ty,
                            next_method,
                            e.span,
                        );
                        let looped = lower_loop(body, span, Some(cover), |then_block, exit| {
                            ExprKind::IfSome {
                                origin: Box::new(tir::IfSomeOrigin::IfLet),
                                bind: x,
                                scrutinee: Box::new(next_expr),
                                then_block,
                                else_block: Some(Box::new(exit)),
                                cover: None,
                            }
                        });
                        let stmts = vec![tir::Stmt::Let {
                            local: iter_local,
                            init: source_expr,
                        }];
                        Ok(tir::Stmt::Expr(block_expr(
                            stmts,
                            Some(looped),
                            Type::UNIT,
                            span,
                        )))
                    }
                    IterKind::Iterable {
                        item_ty: _,
                        iter_ty,
                        iter_method,
                        next_method,
                    } => {
                        let receiver = if let ExprKind::Move { operand } = source_expr.kind {
                            let operand_span = operand.span;
                            let move_span = source_expr.span;
                            let name_text = self.source.text(operand_span).to_string();
                            let cause = if matches!(
                                operand.kind,
                                ExprKind::Local(_)
                                    | ExprKind::StructField { .. }
                                    | ExprKind::Index { .. }
                            ) {
                                CannotMoveCause::ForIterableOnly
                            } else {
                                CannotMoveCause::Temporary
                            };
                            self.error(DiagnosticKind::CannotMove {
                                name: name_text,
                                at: move_span,
                                cause,
                            });
                            *operand
                        } else {
                            source_expr
                        };
                        Ok(tir::Stmt::ForIter {
                            item: x,
                            iterable: receiver,
                            body,
                            spec: Box::new(tir::ForIterSpec {
                                item_ty,
                                iter_ty,
                                iterable_interface: self.lang.iterable,
                                iter_method,
                                iterator_interface: self.lang.iterator,
                                next_method,
                            }),
                            span,
                            cover: Some(cover),
                        })
                    }
                }
            }
        }
    }

    /// Builds `iter_local.next()` as a `MutCall` wrapping `InterfaceCall` to `Iterator.next`.
    fn iter_next_call(
        &mut self,
        iter_local: tir::LocalId,
        iter_ty: Type,
        item_ty: Type,
        next_method: u32,
        span: Span,
    ) -> tir::Expr {
        let temp = self.fresh(iter_ty);
        let opt_ty = Type::optional(item_ty);
        let call = tir::Expr::new(
            ExprKind::InterfaceCall {
                interface: self.lang.iterator,
                iargs: TypeArgs::intern(&[iter_ty]),
                method: next_method,
                types: TypeArgs::NONE,
                args: vec![local(temp, iter_ty, span)],
            },
            opt_ty,
            span,
        );
        let store_back = tir::Stmt::Assign {
            place: tir::Place::Local(iter_local),
            value: local(temp, iter_ty, span),
            span,
            cover: Vec::new(),
        };
        let back = tir::Block {
            stmts: vec![store_back],
            value: None,
            ty: Type::UNIT,
        };
        let mut_arg = tir::MutArg {
            setup: Vec::new(),
            temp,
            read: local(iter_local, iter_ty, span),
            mode: tir::MutArgMode::CopyIn,
            span,
        };
        tir::Expr::new(
            ExprKind::MutCall {
                call: Box::new(call),
                muts: vec![mut_arg],
                back: Box::new(back),
                apart: Vec::new(),
                safe: None,
            },
            opt_ty,
            span,
        )
    }
}

enum ForSourceKind {
    Array(Type),
    Iter(Type, IterKind),
}
