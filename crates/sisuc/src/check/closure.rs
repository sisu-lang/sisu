//! Closure checking, capture tracking, shared-table inference, and post-write-back lifting.

use rustc_hash::{FxHashMap, FxHashSet};

use super::infer::{Kind, Table, WriteBack};
use super::join::{Heading, JoinForm, JoinMember, Place};
use super::reports::Reported;
use super::{
    Binding, BindingKind, BodyState, Checker, Expectation, LoopContext, Origin, Poisoned, own_args,
    type_of,
};
use crate::ast::{self, ParamMode};
use crate::diagnostic::{ClosureMode, DiagnosticKind, MismatchFix, NoValueCause};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeArgs, TypeKind};

/// Checker-level closure ID allocation and lifted function storage.
#[derive(Default)]
pub(super) struct ClosureState {
    base_id: usize,
    next_id: usize,
    pub(super) lifted: Vec<Option<tir::Function>>,
}

impl ClosureState {
    /// Initializes closure ID allocation right after the declared function count.
    pub(super) fn reset(&mut self, declared_len: usize) {
        self.base_id = declared_len;
        self.next_id = declared_len;
        self.lifted.clear();
    }

    /// Allocates the next `FuncId` for a lifted closure.
    pub(super) fn alloc_id(&mut self) -> tir::FuncId {
        let id = tir::FuncId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Whether any closure expression was checked in this program.
    pub(super) fn has_closures(&self) -> bool {
        self.next_id > self.base_id
    }

    /// Stores a lifted closure function at its reserved ID slot.
    pub(super) fn store(&mut self, func_id: tir::FuncId, func: tir::Function) {
        let slot = func_id.0.saturating_sub(self.base_id);
        if self.lifted.len() <= slot {
            self.lifted.resize_with(slot + 1, || None);
        }
        self.lifted[slot] = Some(func);
    }
}

/// One outer variable captured by an active closure frame.
pub(super) struct CapturedBinding {
    pub(super) outer_local: tir::LocalId,
    pub(super) inner_local: tir::LocalId,
    pub(super) ty: Option<Type>,
    pub(super) first_span: Span,
}

/// Active enclosing scope frame pushed onto `TableState::capture_frames` while checking a closure.
pub(super) struct CaptureFrame {
    /// Outer function or enclosing closure scopes, moved in temporarily for zero-copy lookup.
    pub(super) outer_scopes: Vec<FxHashMap<Symbol, Binding>>,
    /// Outer closure's already-captured bindings, when nested inside another closure.
    pub(super) outer_captures: FxHashMap<Symbol, Binding>,
    /// Outer body's `locals`, moved in so intermediate nested captures allocate real `LocalId`s.
    pub(super) outer_locals: Vec<tir::Local>,
    /// Outer `self` type and mode when enclosing body is a method (`None` inside nested closures).
    pub(super) outer_self: Option<(Type, ParamMode)>,
    /// Whether a closure attempted to mutate outer `self` (suppresses false W0002 on `mut self`).
    pub(super) outer_self_written: bool,
    /// Span of this closure's parameter list through `=>`, used as secondary label on E0202.
    pub(super) closure_at: Span,
    /// Captures recorded by this closure frame, in first-read order.
    pub(super) captured: Vec<CapturedBinding>,
    /// Map from outer non-`self` `LocalId` to index in `captured`.
    pub(super) by_local: FxHashMap<tir::LocalId, usize>,
    /// Index in `captured` if `self` has been captured into this frame (separate from `by_local`).
    pub(super) captured_self: Option<usize>,
}

/// A `return` expression recorded while checking a closure whose return type is inferred.
pub(super) struct InferredReturn {
    pub(super) span: Span,
    pub(super) has_value: bool,
    pub(super) ok: bool,
}

/// A checked closure waiting for the enclosing function's `write_back` before lifting to TIR.
pub(super) struct PendingClosure {
    pub(super) func_id: tir::FuncId,
    pub(super) name: String,
    pub(super) span: Span,
    pub(super) body_span: Span,
    pub(super) type_params: Vec<String>,
    pub(super) owner_params: usize,
    pub(super) params: Vec<tir::LocalId>,
    pub(super) param_modes: Vec<ParamMode>,
    pub(super) param_spans: Vec<Span>,
    pub(super) ret: Type,
    pub(super) locals: Vec<tir::Local>,
    pub(super) body: tir::Block,
    pub(super) captures: Vec<CapturedBinding>,
    pub(super) for_iter_sources: FxHashMap<tir::LocalId, Symbol>,
    pub(super) has_no_copy_bounds: bool,
}

impl WriteBack for PendingClosure {
    fn is_ok(&self) -> bool {
        true
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        self.body.each_expr_mut(f);
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        for stmt in &mut self.body.stmts {
            f(stmt);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        f(&mut self.ret);
        for local in &mut self.locals {
            f(&mut local.ty);
        }
        for cap in &mut self.captures {
            if let Some(ty) = &mut cap.ty {
                f(ty);
            }
        }
        self.body.each_type_mut(f);
    }
}

/// Wrapper combining an enclosing body result with its pending closures for teardown passes.
pub(super) struct WithClosures<'a, R> {
    pub(super) result: &'a mut R,
    pub(super) closures: &'a mut [PendingClosure],
}

impl<R: WriteBack> WriteBack for WithClosures<'_, R> {
    fn walks_locals(&self) -> bool {
        self.result.walks_locals()
    }

    fn is_ok(&self) -> bool {
        self.result.is_ok()
    }

    fn each_root_mut(&mut self, f: &mut impl FnMut(&mut tir::Expr)) {
        self.result.each_root_mut(f);
        for pc in &mut *self.closures {
            pc.each_root_mut(f);
        }
    }

    fn each_stmt_mut(&mut self, f: &mut impl FnMut(&mut tir::Stmt)) {
        self.result.each_stmt_mut(f);
        for pc in &mut *self.closures {
            pc.each_stmt_mut(f);
        }
    }

    fn each_type_mut(&mut self, f: &mut impl FnMut(&mut Type)) {
        self.result.each_type_mut(f);
        for pc in &mut *self.closures {
            pc.each_type_mut(f);
        }
    }
}

/// Extracted expected function type components when checking a closure against a known target.
struct ExpectedFn {
    shown: String,
    params: TypeArgs,
    ret: Type,
    modes: crate::types::ModeList,
}

/// What contextual type a deferred join member needs from its parent or sibling expressions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextualNeed {
    /// A closure literal waiting for a function type.
    Fn,
    /// A `.Variant` (other than `.Some` / `.None`) waiting for an enum type.
    Enum,
    /// A `.Some` / `.None` (or a branch/match combining `Enum` and `OptionVariant`) waiting for
    /// an optional type.
    OptionVariant,
}

impl ContextualNeed {
    /// Combines two non-diverging branch or arm needs; `Enum` + `OptionVariant` becomes
    /// `OptionVariant`, while `Fn` cannot combine with variant needs.
    fn combine(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Fn, Self::Fn) => Some(Self::Fn),
            (Self::Enum, Self::Enum) => Some(Self::Enum),
            (Self::OptionVariant | Self::Enum, Self::OptionVariant)
            | (Self::OptionVariant, Self::Enum) => Some(Self::OptionVariant),
            _ => None,
        }
    }
}

/// Guide types collected in one linear pass over checked concrete siblings.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SiblingGuides {
    pub(super) function: Option<Type>,
    pub(super) enum_: Option<Type>,
    pub(super) optional: Option<Type>,
    optional_open: Option<Type>,
}

impl SiblingGuides {
    /// Records one checked sibling type into any unfilled guide slot. An `Option<?0>` whose
    /// payload is an open `Any` stays in `optional_open` so a concrete optional or enum wins.
    pub(super) fn record_type(&mut self, table: &Table, ty: Type) {
        let resolved = table.resolve(ty);
        let inner = super::payload(resolved);
        if self.function.is_none() && matches!(inner.kind(), TypeKind::Function(..)) {
            self.function = Some(inner);
        }
        if let TypeKind::Optional(payload) = resolved.kind() {
            let inner_resolved = table.resolve(payload);
            if table.is_open_any(inner_resolved) {
                if self.optional_open.is_none() {
                    self.optional_open = Some(resolved);
                }
            } else if self.optional.is_none() {
                self.optional = Some(resolved);
            }
        }
        if self.enum_.is_none() && matches!(inner.kind(), TypeKind::Enum(..)) {
            self.enum_ = Some(inner);
        }
    }

    /// Merges guide slots discovered in another sibling or held-back join.
    pub(super) fn merge(&mut self, other: Self) {
        if self.function.is_none() {
            self.function = other.function;
        }
        if self.enum_.is_none() {
            self.enum_ = other.enum_;
        }
        if self.optional.is_none() {
            self.optional = other.optional;
        }
        if self.optional_open.is_none() {
            self.optional_open = other.optional_open;
        }
    }

    /// Selects the expectation for a member with contextual `need`, or `fallback` if unguided.
    pub(super) fn expectation_for(
        self,
        need: ContextualNeed,
        fallback: Expectation,
    ) -> Expectation {
        let guide = match need {
            ContextualNeed::Fn => self.function,
            ContextualNeed::Enum => self.enum_,
            ContextualNeed::OptionVariant => self
                .optional
                .or_else(|| self.enum_.map(super::optional_of))
                .or(self.optional_open),
        };
        guide.map_or(fallback, |ty| Expectation::Required(ty, Origin::None))
    }

    fn is_full(self) -> bool {
        self.function.is_some() && self.enum_.is_some() && self.optional.is_some()
    }
}

fn expr_diverges(e: &ast::Expr) -> bool {
    match &e.kind {
        ast::ExprKind::Block(block) => block_diverges(block),
        _ => e.is_jump() || matches!(e.kind, ast::ExprKind::Todo { .. }),
    }
}

fn block_diverges(block: &ast::Block) -> bool {
    matches!(
        block.stmts.last(),
        Some(ast::Stmt {
            kind: ast::StmtKind::Expr(e),
            ..
        }) if expr_diverges(e)
    )
}

/// Collects live `return` values inside a closure expression, stopping at nested closures.
fn take_returns_in_expr(
    expr: &mut tir::Expr,
    live: &FxHashSet<Span>,
    out: &mut Vec<(Span, Option<super::Checked>)>,
) {
    if matches!(expr.kind, tir::ExprKind::Closure { .. }) {
        return;
    }
    if let tir::ExprKind::Return(slot) = &mut expr.kind {
        if let Some(inner) = slot {
            take_returns_in_expr(inner, live, out);
        }
        if live.contains(&expr.span) {
            match slot.take() {
                Some(inner) => {
                    let span = inner.span;
                    let placeholder = tir::Expr::placeholder(inner.ty, span, inner.exits(), false);
                    *slot = Some(Box::new(placeholder));
                    out.push((expr.span, Some(Ok(*inner))));
                }
                None => {
                    out.push((expr.span, None));
                }
            }
        }
        return;
    }
    expr.each_child_mut(&mut |child| take_returns_in_expr(child, live, out));
}

/// Restores joined `return` values back into a closure expression, stopping at nested closures.
fn put_returns_in_expr(expr: &mut tir::Expr, placed: &mut FxHashMap<Span, tir::Expr>) {
    if matches!(expr.kind, tir::ExprKind::Closure { .. }) {
        return;
    }
    if let tir::ExprKind::Return(slot) = &mut expr.kind {
        if let Some(replacement) = placed.remove(&expr.span) {
            *slot = Some(Box::new(replacement));
        }
        if let Some(inner) = slot {
            put_returns_in_expr(inner, placed);
        }
        expr.refresh_exits();
        return;
    }
    expr.each_child_mut(&mut |child| put_returns_in_expr(child, placed));
}

impl Checker<'_> {
    /// Whether the code currently being checked is inside a closure body.
    pub(super) fn in_closure(&self) -> bool {
        !self.table_state.capture_frames.is_empty()
    }

    /// Span of the innermost active closure header (`params =>`), if inside a closure.
    pub(super) fn active_closure_at(&self) -> Option<Span> {
        self.table_state.capture_frames.last().map(|f| f.closure_at)
    }

    /// Looks up a binding in active enclosing capture frames without recording a capture.
    pub(super) fn peek_enclosing_binding(&self, name: Symbol) -> Option<&Binding> {
        for frame in self.table_state.capture_frames.iter().rev() {
            if let Some(b) = frame.outer_scopes.iter().rev().find_map(|s| s.get(&name)) {
                return Some(b);
            }
            if let Some(b) = frame.outer_captures.get(&name) {
                return Some(b);
            }
        }
        None
    }

    /// Checks whether `name` is already captured by the innermost closure frame.
    pub(super) fn current_capture_binding(&self, name: Symbol) -> Option<&Binding> {
        self.body.state.captures.get(&name)
    }

    /// Marks the enclosing binding of `name` as reassigned after a rejected closure write. This
    /// keeps W0002 off the binding alongside E0202.
    pub(super) fn mark_capture_written(&mut self, name: Symbol) {
        for frame in self.table_state.capture_frames.iter_mut().rev() {
            if let Some(b) = frame
                .outer_scopes
                .iter_mut()
                .rev()
                .find_map(|s| s.get_mut(&name))
            {
                b.reassigned |= b.kind == BindingKind::Var || b.mut_param;
                return;
            }
        }
    }

    /// Marks the enclosing method's `mut self` as written after a rejected closure write. This
    /// keeps W0002 off `mut self` alongside E0202.
    pub(super) fn mark_capture_self_written(&mut self) {
        self.table_state
            .capture_frames
            .iter_mut()
            .rev()
            .find(|frame| frame.outer_self.is_some())
            .expect("resolve_capture_self should have found an enclosing self frame")
            .outer_self_written = true;
    }

    /// Looks up `name` in enclosing capture frames. Captures it into each intermediate frame on
    /// first read using real `LocalId`s. Returns the innermost closure's `Binding` info if found.
    pub(super) fn resolve_capture(
        &mut self,
        name: Symbol,
        span: Span,
        read: bool,
    ) -> Option<(tir::LocalId, Option<Type>, bool, Span)> {
        if let Some(b) = self.body.state.captures.get(&name) {
            return Some((b.local, b.ty, b.hides_name, b.span));
        }
        let depth = self.table_state.capture_frames.len();
        if depth == 0 {
            return None;
        }
        let mut found_at = None;
        let mut found_info = None;
        for idx in (0..depth).rev() {
            let frame = &mut self.table_state.capture_frames[idx];
            if let Some(b) = frame
                .outer_scopes
                .iter_mut()
                .rev()
                .find_map(|s| s.get_mut(&name))
            {
                if read {
                    b.read = true;
                }
                found_at = Some(idx);
                found_info = Some((b.local, b.ty, b.hides_name, b.span));
                break;
            }
            if let Some(b) = frame.outer_captures.get_mut(&name) {
                if read {
                    b.read = true;
                }
                found_at = Some(idx);
                found_info = Some((b.local, b.ty, b.hides_name, b.span));
                break;
            }
        }
        let (owner_idx, (mut outer_local, ty, hides_name, decl_span)) = (found_at?, found_info?);
        let closure_at = self.table_state.capture_frames[depth - 1].closure_at;
        for idx in owner_idx..depth {
            let is_innermost = idx + 1 == depth;
            let inner_local = {
                let frame = &mut self.table_state.capture_frames[idx];
                let cap_idx = if let Some(&existing) = frame.by_local.get(&outer_local) {
                    existing
                } else {
                    let next_local = if is_innermost {
                        let id = tir::LocalId(self.body.state.locals.len());
                        self.body.state.locals.push(tir::Local {
                            name: Some(name.to_string()),
                            ty: ty.unwrap_or(Type::UNIT),
                            mutable: false,
                        });
                        id
                    } else {
                        let next_frame = &mut self.table_state.capture_frames[idx + 1];
                        let id = tir::LocalId(next_frame.outer_locals.len());
                        next_frame.outer_locals.push(tir::Local {
                            name: Some(name.to_string()),
                            ty: ty.unwrap_or(Type::UNIT),
                            mutable: false,
                        });
                        id
                    };
                    let frame = &mut self.table_state.capture_frames[idx];
                    let slot = frame.captured.len();
                    frame.captured.push(CapturedBinding {
                        outer_local,
                        inner_local: next_local,
                        ty,
                        first_span: span,
                    });
                    frame.by_local.insert(outer_local, slot);
                    slot
                };
                self.table_state.capture_frames[idx].captured[cap_idx].inner_local
            };
            outer_local = inner_local;
        }
        let binding = Binding {
            local: outer_local,
            ty,
            kind: BindingKind::Capture { closure_at },
            span: decl_span,
            keyword: None,
            reassigned: false,
            shadows_mut: false,
            written: 0,
            loop_named: false,
            read: true,
            mut_param: false,
            mut_self_writers: Vec::new(),
            hides_name,
            also: Vec::new(),
            shown: None,
            copy: None,
        };
        self.body.state.captures.insert(name, binding);
        Some((outer_local, ty, hides_name, decl_span))
    }

    /// Captures outer `self` into the active closure frame(s) using real `LocalId`s and returns
    /// the inner local id and `self`'s type.
    pub(super) fn resolve_capture_self(&mut self, span: Span) -> Option<(tir::LocalId, Type)> {
        let depth = self.table_state.capture_frames.len();
        if depth == 0 {
            return None;
        }
        let (owner_idx, self_ty) = (0..depth).rev().find_map(|idx| {
            self.table_state.capture_frames[idx]
                .outer_self
                .map(|(ty, _)| (idx, ty))
        })?;
        let mut outer_local = tir::LocalId(0);
        for idx in owner_idx..depth {
            let is_innermost = idx + 1 == depth;
            let inner_local = {
                let existing = self.table_state.capture_frames[idx].captured_self;
                let cap_idx = if let Some(slot) = existing {
                    slot
                } else {
                    let next_local = if is_innermost {
                        let id = tir::LocalId(self.body.state.locals.len());
                        self.body.state.locals.push(tir::Local {
                            name: Some("self".into()),
                            ty: self_ty,
                            mutable: false,
                        });
                        id
                    } else {
                        let next_frame = &mut self.table_state.capture_frames[idx + 1];
                        let id = tir::LocalId(next_frame.outer_locals.len());
                        next_frame.outer_locals.push(tir::Local {
                            name: Some("self".into()),
                            ty: self_ty,
                            mutable: false,
                        });
                        id
                    };
                    let frame = &mut self.table_state.capture_frames[idx];
                    let slot = frame.captured.len();
                    frame.captured.push(CapturedBinding {
                        outer_local,
                        inner_local: next_local,
                        ty: Some(self_ty),
                        first_span: span,
                    });
                    frame.captured_self = Some(slot);
                    slot
                };
                self.table_state.capture_frames[idx].captured[cap_idx].inner_local
            };
            outer_local = inner_local;
        }
        Some((outer_local, self_ty))
    }

    /// Checks a closure expression inside the enclosing function's inference table and records it
    /// for lifting after `write_back` completes.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over a closure: expected type, parameters, body, return join, and capture frame"
    )]
    pub(super) fn closure(
        &mut self,
        closure: &ast::Closure,
        span: Span,
        expected: Expectation,
    ) -> super::Checked {
        let expected_fn = self.expected_fn_type(expected);
        let closure_at = closure.params_span.to(closure.arrow);
        let func_id = self.closures.alloc_id();
        let (enclosing_name, owner_params) = self.enclosing_func_info();
        let closure_index = self.table_state.next_closure_num;
        self.table_state.next_closure_num += 1;
        let func_name = format!("{enclosing_name}.closure.{closure_index}");
        let type_params: Vec<String> = self
            .body
            .types
            .type_params
            .iter()
            .map(Symbol::to_string)
            .collect();
        let identity_args = if self.body.types.type_params.is_empty() {
            TypeArgs::NONE
        } else {
            own_args(&self.body.types.type_params)
        };

        let outer_has_loop = self.body.state.loops.iter().any(|ctx| match ctx {
            LoopContext::Body(_) | LoopContext::Header { .. } => true,
            LoopContext::Closure { has_loop } => *has_loop,
        });
        let outer_self = (!self.in_closure())
            .then(|| {
                self.body
                    .types
                    .self_type
                    .known()
                    .map(|ty| (ty, self.body.state.self_mode))
            })
            .flatten();
        let outer_scopes = std::mem::take(&mut self.body.state.scopes);
        let outer_captures = std::mem::take(&mut self.body.state.captures);
        let outer_locals = std::mem::take(&mut self.body.state.locals);
        self.table_state.capture_frames.push(CaptureFrame {
            outer_scopes,
            outer_captures,
            outer_locals,
            outer_self,
            outer_self_written: false,
            closure_at,
            captured: Vec::new(),
            by_local: FxHashMap::default(),
            captured_self: None,
        });

        let fresh_state = BodyState {
            owner: self.body.state.owner,
            loops: vec![LoopContext::Closure {
                has_loop: outer_has_loop,
            }],
            ret: expected_fn.as_ref().map(|e| e.ret),
            ..BodyState::default()
        };
        let mut count_mismatch = None;
        let mut param_ids = Vec::with_capacity(closure.params.len());
        let mut param_types = Vec::with_capacity(closure.params.len());
        let mut param_modes = Vec::with_capacity(closure.params.len());
        let mut param_spans = Vec::with_capacity(closure.params.len());
        let mut inferred_ret = None;

        let (body_res, inner_state) = self.with_inner_body(fresh_state, |c| {
            c.body.state.scopes.push(FxHashMap::default());
            if let Some(exp) = &expected_fn
                && closure.params.len() != exp.params.get().len()
            {
                let reported = c.error(DiagnosticKind::ClosureParamCount {
                    got: closure.params.len(),
                    expected_ty: exp.shown.clone(),
                    want: exp.params.get().len(),
                    at: closure.params_span,
                });
                count_mismatch = Some(reported);
            }
            for (i, p) in closure.params.iter().enumerate() {
                param_spans.push(p.name.span);
                let is_wild = p.name.name.as_str() == "_";
                let expected_mode = expected_fn
                    .as_ref()
                    .filter(|_| count_mismatch.is_none())
                    .and_then(|exp| exp.modes.get().get(i).copied());
                if let Some(want_mode) = expected_mode
                    && p.mode != want_mode
                {
                    let exp_shown = expected_fn
                        .as_ref()
                        .map_or_else(String::new, |e| e.shown.clone());
                    let to_diag_mode = |m: ParamMode| match m {
                        ParamMode::Plain => ClosureMode::Plain,
                        ParamMode::Mut => ClosureMode::Mut,
                        ParamMode::Move => ClosureMode::Move,
                    };
                    c.error(DiagnosticKind::ClosureParamMode {
                        index: i + 1,
                        actual: to_diag_mode(p.mode),
                        expected: to_diag_mode(want_mode),
                        expected_ty: exp_shown,
                        at: p.name.span,
                    });
                }
                let expected_param_ty = expected_fn
                    .as_ref()
                    .filter(|_| count_mismatch.is_none())
                    .and_then(|exp| exp.params.get().get(i).copied());
                let written_ty =
                    p.ty.as_ref()
                        .and_then(|ty_expr| c.resolve_type(ty_expr).ok());
                let param_ty = match (written_ty, expected_param_ty) {
                    (Some(w), Some(e)) => {
                        let e_res = c.table.resolve(e);
                        if e_res.holds_infer() {
                            let _ = c.unify(e_res, w);
                        }
                        Some(w)
                    }
                    (Some(w), None) => Some(w),
                    (None, Some(e)) => {
                        let e_res = c.table.resolve(e);
                        if c.table.is_open_any(e_res) {
                            c.table.register_local(e_res, p.name.name, p.name.span);
                            c.table_state
                                .closure_params
                                .insert(p.name.span, p.name.name);
                        }
                        Some(e_res)
                    }
                    (None, None) => {
                        let var = c.table.fresh(Kind::Any, p.name.span);
                        c.table.register_local(var, p.name.name, p.name.span);
                        c.table_state
                            .closure_params
                            .insert(p.name.span, p.name.name);
                        Some(var)
                    }
                };
                let effective_mode = expected_mode.unwrap_or(p.mode);
                param_modes.push(effective_mode);
                let local_id = if effective_mode.is_mut() {
                    c.declare_mut_param(&p.name, param_ty)
                } else if effective_mode.is_move() {
                    c.declare(&p.name, param_ty, BindingKind::MoveParam, None)
                } else {
                    c.declare(&p.name, param_ty, BindingKind::Param, None)
                };
                // Closure `mut` params fixed by expected type never emit W0002.
                if expected_mode.is_some()
                    && effective_mode.is_mut()
                    && !is_wild
                    && let Some(b) = c.lookup(p.name.name)
                {
                    b.reassigned = true;
                }
                param_ids.push(local_id);
                param_types.push(param_ty.unwrap_or(Type::UNIT));
            }

            let body_res = if let Some(exp) = &expected_fn
                && count_mismatch.is_none()
            {
                let want_ret = c.table.resolve(exp.ret);
                if c.table.is_open_var(want_ret) {
                    c.body.state.ret = None;
                    c.body.state.infer_returns = Some(Vec::new());
                    let mut res = c.check_closure_body_expr(&closure.body, Expectation::Member);
                    let returns = c.body.state.infer_returns.take().unwrap_or_default();
                    inferred_ret = Some(c.infer_closure_return(
                        &closure.body,
                        closure.arrow,
                        &mut res,
                        &returns,
                        Some(want_ret),
                    ));
                    res
                } else {
                    c.body.state.ret = Some(want_ret);
                    c.check_closure_body_with_expected(&closure.body, want_ret)
                }
            } else if count_mismatch.is_some() {
                c.check_closure_body_expr(&closure.body, Expectation::Poisoned)
            } else {
                c.body.state.infer_returns = Some(Vec::new());
                let mut res = c.check_closure_body_expr(&closure.body, Expectation::Member);
                let returns = c.body.state.infer_returns.take().unwrap_or_default();
                inferred_ret = Some(c.infer_closure_return(
                    &closure.body,
                    closure.arrow,
                    &mut res,
                    &returns,
                    None,
                ));
                res
            };
            c.pop_scope();
            body_res
        });

        let frame = self
            .table_state
            .capture_frames
            .pop()
            .expect("closure capture frame should balance");
        self.body.state.scopes = frame.outer_scopes;
        self.body.state.captures = frame.outer_captures;
        self.body.state.locals = frame.outer_locals;
        if frame.outer_self_written {
            self.body.state.self_written = self.write_stamp();
        }

        let captures: Vec<tir::Capture> = frame
            .captured
            .iter()
            .map(|cap| tir::Capture {
                local: cap.outer_local,
                span: cap.first_span,
            })
            .collect();

        if let Some(reported) = count_mismatch {
            return Err(Poisoned::untyped(reported));
        }

        let ret_ty = match inferred_ret {
            Some(Ok(ty)) => self.table.resolve(ty),
            Some(Err(reported)) => return Err(Poisoned::untyped(reported)),
            None => expected_fn
                .as_ref()
                .map_or(Type::UNIT, |exp| self.table.resolve(exp.ret)),
        };
        let fn_ty = Type::intern(TypeKind::Function(
            TypeArgs::intern(&param_types),
            ret_ty,
            crate::types::ModeList::intern(&param_modes),
        ));

        let body_expr = match body_res {
            Ok(expr) => expr,
            Err(failed) => return Err(Poisoned::typed(fn_ty, failed.reported())),
        };
        let body_block = if let tir::ExprKind::Block(block) = body_expr.kind {
            block
        } else {
            let ty = body_expr.ty;
            tir::Block {
                stmts: Vec::new(),
                value: Some(Box::new(body_expr)),
                ty,
            }
        };

        let has_no_copy_bounds = self.body.types.bounds.iter().any(|b| b.no_copy);
        self.table_state.pending_closures.push(PendingClosure {
            func_id,
            name: func_name,
            span: closure.arrow,
            body_span: closure.body.span,
            type_params,
            owner_params,
            params: param_ids,
            param_modes,
            param_spans,
            ret: ret_ty,
            locals: inner_state.state.locals,
            body: body_block,
            captures: frame.captured,
            for_iter_sources: inner_state.state.for_iter_sources,
            has_no_copy_bounds,
        });

        Ok(tir::Expr::new(
            tir::ExprKind::Closure {
                func: func_id,
                types: identity_args,
                captures,
            },
            fn_ty,
            span,
        ))
    }

    /// Extracts an expected function type from `expected`, if one is present.
    fn expected_fn_type(&self, expected: Expectation) -> Option<ExpectedFn> {
        let ty = match expected {
            Expectation::Required(ty, _) => self.table.resolve(ty),
            _ => return None,
        };
        let inner = super::payload(ty);
        if let TypeKind::Function(params, ret, modes) = inner.kind() {
            Some(ExpectedFn {
                shown: self.type_name(inner),
                params,
                ret,
                modes,
            })
        } else {
            None
        }
    }

    /// Whether `expected` already supplies a concrete (infer-free) type for `need`.
    pub(super) fn has_concrete_contextual_expectation(
        &self,
        expected: Expectation,
        need: ContextualNeed,
    ) -> bool {
        let Expectation::Required(ty, _) = expected else {
            return false;
        };
        let resolved = self.table.resolve(ty);
        if resolved.holds_infer() {
            return false;
        }
        match need {
            ContextualNeed::Fn => matches!(super::payload(resolved).kind(), TypeKind::Function(..)),
            ContextualNeed::Enum => matches!(super::payload(resolved).kind(), TypeKind::Enum(..)),
            ContextualNeed::OptionVariant => matches!(resolved.kind(), TypeKind::Optional(_)),
        }
    }

    /// Whether `expr` needs a contextual type from its parent or siblings. Covers closures,
    /// `.Variant`, `.Some`, `.None`, and `Block`/`If`/`Match` propagation with diverging branches
    /// treated as neutral. Memoized by span.
    pub(super) fn contextual_need(&mut self, expr: &ast::Expr) -> Option<ContextualNeed> {
        if let Some(&cached) = self.body.memos.contextual_needs.get(&expr.span) {
            return cached;
        }
        #[cfg(test)]
        super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
        let result = match &expr.kind {
            ast::ExprKind::Closure(_) => Some(ContextualNeed::Fn),
            ast::ExprKind::DotVariant { name, .. } => {
                if matches!(name.name, Symbol::SOME | Symbol::NONE) {
                    Some(ContextualNeed::OptionVariant)
                } else {
                    Some(ContextualNeed::Enum)
                }
            }
            ast::ExprKind::Block(block) => self.block_contextual_need(block),
            ast::ExprKind::If {
                then_block,
                else_block: Some(else_block),
                ..
            } => {
                let mut combined: Option<ContextualNeed> = None;
                let mut ok = true;
                for block in [then_block, else_block] {
                    if block_diverges(block) {
                        continue;
                    }
                    let Some(need) = self.block_contextual_need(block) else {
                        ok = false;
                        break;
                    };
                    combined = match combined {
                        None => Some(need),
                        Some(prev) => {
                            let Some(next) = prev.combine(need) else {
                                ok = false;
                                break;
                            };
                            Some(next)
                        }
                    };
                }
                if ok { combined } else { None }
            }
            ast::ExprKind::Match { arms, .. } => {
                let mut combined: Option<ContextualNeed> = None;
                let mut ok = true;
                for arm in arms {
                    if expr_diverges(&arm.body) {
                        continue;
                    }
                    let Some(need) = self.contextual_need(&arm.body) else {
                        ok = false;
                        break;
                    };
                    combined = match combined {
                        None => Some(need),
                        Some(prev) => {
                            let Some(next) = prev.combine(need) else {
                                ok = false;
                                break;
                            };
                            Some(next)
                        }
                    };
                }
                if ok { combined } else { None }
            }
            _ => None,
        };
        self.body.memos.contextual_needs.insert(expr.span, result);
        result
    }

    /// What contextual type `block` needs from its siblings, if any.
    pub(super) fn block_contextual_need(&mut self, block: &ast::Block) -> Option<ContextualNeed> {
        super::tail(block).and_then(|e| self.contextual_need(e))
    }

    /// Whether a join with expectation `expected` mixes contextual and non-contextual members
    /// where at least one contextual member still lacks a concrete expectation.
    pub(super) fn should_guide_contextual_members<'a>(
        &mut self,
        expected: Expectation,
        items: impl IntoIterator<Item = &'a ast::Expr>,
    ) -> bool {
        let mut has_need = false;
        let mut has_non = false;
        for expr in items {
            if let Some(need) = self.contextual_need(expr) {
                if self.has_concrete_contextual_expectation(expected, need) {
                    has_non = true;
                } else {
                    has_need = true;
                }
            } else {
                has_non = true;
            }
            if has_need && has_non {
                return true;
            }
        }
        false
    }

    /// Collects `SiblingGuides` from checked non-contextual `Option<Type>`s in one pass.
    pub(super) fn collect_sibling_guides(
        &self,
        tys: impl IntoIterator<Item = Option<Type>>,
    ) -> SiblingGuides {
        let mut guides = SiblingGuides::default();
        for ty in tys.into_iter().flatten() {
            guides.record_type(&self.table, ty);
            if guides.is_full() {
                break;
            }
        }
        guides
    }

    /// Peeks `SiblingGuides` from one checked join member expression.
    pub(super) fn peek_sibling_guides_member(
        &mut self,
        value: &mut super::Checked,
    ) -> SiblingGuides {
        value
            .as_mut()
            .ok()
            .map_or_else(SiblingGuides::default, |expr| {
                self.peek_sibling_guides_expr(expr)
            })
    }

    /// Peeks `SiblingGuides` from one checked block.
    pub(super) fn peek_sibling_guides_block(
        &mut self,
        block: &mut super::CheckedBlock,
    ) -> SiblingGuides {
        block
            .as_mut()
            .ok()
            .map_or_else(SiblingGuides::default, |b| {
                self.peek_sibling_guides_tir_block(b)
            })
    }

    /// Peeks `SiblingGuides` from `expr` through held-back join forms (`Block`, `Dbg`, `Wrap`,
    /// `If`, `IfSome`, `Match`, `Loop`). Span memoization keeps each expression at one visit.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive ExprKind match for contextual sibling join peeking"
    )]
    fn peek_sibling_guides_expr(&mut self, expr: &mut tir::Expr) -> SiblingGuides {
        let mut guides = SiblingGuides::default();
        let resolved = self.table.resolve(expr.ty);
        guides.record_type(&self.table, resolved);
        if !self.table.is_open_var(super::payload(resolved)) {
            return guides;
        }
        if let Some(&cached) = self.body.memos.sibling_guides.get(&expr.span) {
            guides.merge(cached);
            return guides;
        }
        #[cfg(test)]
        super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
        let mut inner_guides = SiblingGuides::default();
        match &mut expr.kind {
            tir::ExprKind::Block(block) => {
                inner_guides.merge(self.peek_sibling_guides_tir_block(block));
            }
            tir::ExprKind::Dbg { operand, .. } | tir::ExprKind::Wrap(operand) => {
                inner_guides.merge(self.peek_sibling_guides_expr(operand));
            }
            tir::ExprKind::If {
                then_block,
                else_block,
                ..
            }
            | tir::ExprKind::IfSome {
                then_block,
                else_block,
                ..
            } => {
                inner_guides.merge(self.peek_sibling_guides_tir_block(then_block));
                if !inner_guides.is_full()
                    && let Some(else_block) = else_block.as_deref_mut()
                {
                    inner_guides.merge(self.peek_sibling_guides_tir_block(else_block));
                }
            }
            tir::ExprKind::Match { arms, .. } => {
                for arm in arms {
                    inner_guides.merge(self.peek_sibling_guides_tir_block(&mut arm.body));
                    if inner_guides.is_full() {
                        break;
                    }
                }
            }
            tir::ExprKind::Loop {
                body,
                crossed,
                stashed: false,
                ..
            } => {
                super::parts::loop_break_values(body, *crossed, &mut |val| {
                    if !inner_guides.is_full() {
                        inner_guides.merge(self.peek_sibling_guides_expr(val));
                    }
                });
            }
            tir::ExprKind::Loop { stashed: true, .. }
            | tir::ExprKind::Int(_)
            | tir::ExprKind::Float(_)
            | tir::ExprKind::Bool(_)
            | tir::ExprKind::Char(_)
            | tir::ExprKind::Str(_)
            | tir::ExprKind::None
            | tir::ExprKind::Unit
            | tir::ExprKind::Local(_)
            | tir::ExprKind::Call { .. }
            | tir::ExprKind::InterfaceCall { .. }
            | tir::ExprKind::Variant { .. }
            | tir::ExprKind::Struct { .. }
            | tir::ExprKind::StructField { .. }
            | tir::ExprKind::ToAny(_)
            | tir::ExprKind::FuncRef { .. }
            | tir::ExprKind::Closure { .. }
            | tir::ExprKind::CallValue { .. }
            | tir::ExprKind::DynCall { .. }
            | tir::ExprKind::Convert { .. }
            | tir::ExprKind::Print { .. }
            | tir::ExprKind::Panic(_)
            | tir::ExprKind::Assert { .. }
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
            | tir::ExprKind::Unary { .. }
            | tir::ExprKind::Move { .. }
            | tir::ExprKind::Binary { .. }
            | tir::ExprKind::Interpolate { .. }
            | tir::ExprKind::Concat { .. }
            | tir::ExprKind::Compare { .. }
            | tir::ExprKind::Equal { .. }
            | tir::ExprKind::Break { .. }
            | tir::ExprKind::Continue { .. }
            | tir::ExprKind::Return(_)
            | tir::ExprKind::Pop { .. }
            | tir::ExprKind::MutCall { .. }
            | tir::ExprKind::Is { .. }
            | tir::ExprKind::ByteStr(_) => {}
        }
        self.body
            .memos
            .sibling_guides
            .insert(expr.span, inner_guides);
        guides.merge(inner_guides);
        guides
    }

    /// Peeks `SiblingGuides` from a checked TIR block's tail expression.
    fn peek_sibling_guides_tir_block(&mut self, block: &mut tir::Block) -> SiblingGuides {
        let mut guides = SiblingGuides::default();
        let resolved = self.table.resolve(block.ty);
        guides.record_type(&self.table, resolved);
        if !self.table.is_open_var(super::payload(resolved)) {
            return guides;
        }
        if let Some(val) = block.value.as_deref_mut() {
            guides.merge(self.peek_sibling_guides_expr(val));
        }
        guides
    }

    /// Name and `owner_params` of the enclosing declaration for `<enclosing>.closure.<n>`.
    fn enclosing_func_info(&self) -> (String, usize) {
        match self.body.state.owner {
            Some(super::unused_names::Owner::Func(id)) => {
                let sig = &self.signatures[id.0];
                let name = if let Some((interface, args)) = sig.conformance
                    && let Some((owner, method)) = sig.name.rsplit_once('.')
                {
                    let mut out = String::with_capacity(sig.name.len() + 16);
                    out.push_str(owner);
                    out.push('.');
                    out.push_str(self.interfaces[interface.0].name.name.as_str());
                    let cut =
                        crate::types::write_args(&mut out, args.get(), |head| self.head(head));
                    out.push('.');
                    out.push_str(method);
                    if cut {
                        out.push('#');
                        out.push_str(&id.0.to_string());
                    }
                    out
                } else {
                    sig.name.clone()
                };
                (name, sig.type_params.len() - sig.own)
            }
            Some(super::unused_names::Owner::Const(id)) => (format!("const_{id}"), 0),
            Some(super::unused_names::Owner::Block(id)) => (format!("block_{id}"), 0),
            None => ("anon".to_string(), 0),
        }
    }

    /// Checks a closure body expression, treating a `{ }` block with block rules.
    fn check_closure_body_expr(
        &mut self,
        body: &ast::Expr,
        expected: Expectation,
    ) -> super::Checked {
        match &body.kind {
            ast::ExprKind::Block(block) => self.block(block, expected).map(|b| {
                let ty = b.ty;
                tir::Expr::new(tir::ExprKind::Block(b), ty, body.span)
            }),
            _ => self.expr(body, expected),
        }
    }

    /// Checks a closure body against an expected return type `want_ret`.
    fn check_closure_body_with_expected(
        &mut self,
        body: &ast::Expr,
        want_ret: Type,
    ) -> super::Checked {
        if want_ret == Type::UNIT {
            let checked = self.with_expr_flags(
                |f| f.dropped = Some(body.span),
                |c| c.check_closure_body_expr(body, Expectation::None),
            );
            if let Ok(ref expr) = checked {
                if let tir::ExprKind::Block(ref block) = expr.kind
                    && let ast::ExprKind::Block(ast_block) = &body.kind
                {
                    self.discard_tail(ast_block, block);
                } else {
                    self.discard_expr_body(body, expr);
                }
            }
            return checked;
        }
        let target = self.table.resolve(want_ret);
        let checked =
            self.check_closure_body_expr(body, Expectation::Required(target, Origin::None));
        match checked {
            Ok(expr) => {
                let target_ret = self.table.resolve(want_ret);
                self.close_closure_body_expr(body, expr, target_ret)
            }
            Err(failed) => Err(failed),
        }
    }

    /// Whether a `unit` closure body ends in a value-bearing expression that can lift to `unit?`.
    fn body_has_unit_value_tail(body: &ast::Expr, expr: &tir::Expr) -> bool {
        if let ast::ExprKind::Block(ast_block) = &body.kind {
            let has_value = matches!(&expr.kind, tir::ExprKind::Block(b) if b.value.is_some());
            has_value && super::tail(ast_block).is_some_and(|e| !super::without_else(e))
        } else {
            !super::without_else(body)
        }
    }

    /// Span used by `BodyHasNoValue` for a closure body: the closing `}` of a block, else the body.
    fn closure_no_value_span(&self, body: &ast::Expr) -> Span {
        match &body.kind {
            ast::ExprKind::Block(b) if self.source.text(b.span).ends_with('}') => {
                Span::new(b.span.end() - 1, b.span.end())
            }
            _ => body.span,
        }
    }

    /// Closes a checked closure body expression against a concrete non-`unit` `target_ret`.
    fn close_closure_body_expr(
        &mut self,
        body: &ast::Expr,
        mut expr: tir::Expr,
        target_ret: Type,
    ) -> super::Checked {
        let got = self.resolved(expr.ty);
        if got != target_ret && got != Type::NEVER {
            if got == Type::UNIT {
                let is_result_unit = self
                    .result_args(target_ret)
                    .is_some_and(|(ok, _)| ok == Type::UNIT);
                let lift_unit = if is_result_unit {
                    // Annotated `() -> unit | E` closures accept statement-only block tails too.
                    true
                } else if let TypeKind::Optional(payload) = target_ret.kind()
                    && payload == Type::UNIT
                {
                    if let Some((at, if_let)) = self.valueless(&expr) {
                        return Err(Poisoned::untyped(
                            self.no_value(at, super::expr::no_else(if_let)),
                        ));
                    }
                    Self::body_has_unit_value_tail(body, &expr)
                } else {
                    false
                };
                if lift_unit {
                    expr = self.lift(expr, target_ret)?;
                } else {
                    let reported = self.error(DiagnosticKind::BodyHasNoValue {
                        function: "closure".to_string(),
                        want: self.type_name(target_ret),
                        at: self.closure_no_value_span(body),
                        tail: None,
                    });
                    return Err(Poisoned::untyped(reported));
                }
            } else {
                expr = self
                    .close(
                        body,
                        Ok(expr),
                        Expectation::Required(target_ret, Origin::None),
                    )
                    .0?;
            }
        }
        Ok(expr)
    }

    /// Settles a held-back `Expectation::Member` closure return or tail expression through
    /// `join_form` before checking it against `Type::UNIT`.
    fn settle_unit_closure_member(
        &mut self,
        arrow: Span,
        slot: &mut super::Checked,
        dropped: bool,
    ) -> Result<Type, Reported> {
        let span = slot.as_ref().map_or(arrow, |e| e.span);
        let heading = Heading {
            head: arrow,
            whole: span,
            returns: None,
        };
        let mut members = [JoinMember {
            value: slot,
            at: Place::Whole,
            label: span,
        }];
        self.with_expr_flags(
            |f| f.dropped_join = dropped,
            |c| {
                c.join_form(
                    JoinForm::Closure,
                    heading,
                    &mut members,
                    Expectation::None,
                    None,
                )
            },
        )
        .map_err(|p| p.reported())
    }

    /// Checks extracted returns and discards the tail when an open expected return resolves to
    /// `unit`.
    fn finish_unit_closure_returns(
        &mut self,
        body: &ast::Expr,
        arrow: Span,
        tail_res: &mut super::Checked,
        extracted: Vec<(Span, Option<super::Checked>)>,
        has_failed_return: bool,
    ) -> Result<Type, Reported> {
        let mut placed: FxHashMap<Span, tir::Expr> = FxHashMap::default();
        let mut failed: Option<Reported> = None;
        for (ret_span, value) in extracted {
            match value {
                None => {}
                Some(mut checked) => {
                    if checked.is_ok()
                        && let Err(reported) =
                            self.settle_unit_closure_member(arrow, &mut checked, false)
                    {
                        failed.get_or_insert(reported);
                        continue;
                    }
                    match checked {
                        Ok(mut expr) => {
                            if self.unify_unit_return(expr.ty, expr.span) {
                                expr.ty = Type::UNIT;
                                placed.insert(ret_span, expr);
                            } else {
                                self.table.poison_any(expr.ty);
                                let reported = self.error(DiagnosticKind::UnexpectedReturnValue {
                                    at: expr.span,
                                    function: None,
                                });
                                failed.get_or_insert(reported);
                            }
                        }
                        Err(poisoned) => {
                            failed.get_or_insert_with(|| poisoned.reported());
                        }
                    }
                }
            }
        }
        if let Some(reported) = failed {
            if let Some(ty) = type_of(tail_res) {
                self.table.poison_any(ty);
            }
            return Err(reported);
        }
        if has_failed_return {
            if let Some(ty) = type_of(tail_res) {
                self.table.poison_any(ty);
            }
            return Err(self.proof(body.span)); // proof: failed return already reported
        }
        if let Err(poisoned) = tail_res {
            return Err(poisoned.reported());
        }
        if !placed.is_empty()
            && let Ok(tail_expr) = tail_res.as_mut()
        {
            put_returns_in_expr(tail_expr, &mut placed);
            debug_assert!(
                placed.is_empty(),
                "all taken return payloads should be restored"
            );
        }
        self.settle_unit_closure_member(arrow, tail_res, true)?;
        if let Ok(expr) = tail_res.as_ref() {
            if let tir::ExprKind::Block(block) = &expr.kind
                && let ast::ExprKind::Block(ast_block) = &body.kind
            {
                self.discard_tail(ast_block, block);
            } else {
                self.discard_expr_body(body, expr);
            }
        }
        Ok(Type::UNIT)
    }

    /// Infers the return type of a closure by joining its `return` sites and tail value through
    /// `check/join.rs` and applying each resulting conversion in place.
    #[expect(
        clippy::too_many_lines,
        reason = "joins extracted closure returns and tail against open or settled target in one pass"
    )]
    fn infer_closure_return(
        &mut self,
        body: &ast::Expr,
        arrow: Span,
        tail_res: &mut super::Checked,
        returns: &[InferredReturn],
        want_ret: Option<Type>,
    ) -> Result<Type, Reported> {
        let poison_want = |c: &mut Self| {
            if let Some(w) = want_ret {
                c.table.poison(w);
            }
        };
        if let Err(failed) = tail_res
            && failed.jumped
        {
            poison_want(self);
            return Err(failed.reported());
        }
        let has_failed_return = returns.iter().any(|r| !r.ok);
        let live_spans: FxHashSet<Span> = returns.iter().filter(|r| r.ok).map(|r| r.span).collect();
        let mut extracted: Vec<(Span, Option<super::Checked>)> = Vec::new();
        if let Ok(tail_expr) = tail_res.as_mut()
            && !live_spans.is_empty()
        {
            take_returns_in_expr(tail_expr, &live_spans, &mut extracted);
        }
        let target = want_ret.map(|w| self.table.resolve(w));
        let settled_target = target.filter(|&t| !self.table.is_open_var(t));
        if settled_target == Some(Type::UNIT) {
            return self.finish_unit_closure_returns(
                body,
                arrow,
                tail_res,
                extracted,
                has_failed_return,
            );
        }

        let live_bare_return = returns
            .iter()
            .find(|r| r.ok && !r.has_value)
            .map(|r| r.span);
        let tail_ty = type_of(tail_res).map(|t| self.table.resolve(t));
        let tail_is_never = tail_ty == Some(Type::NEVER);
        let include_tail = !tail_is_never && tail_res.is_ok();
        let total_members = extracted.len() + usize::from(include_tail);
        if total_members == 0 {
            if has_failed_return || tail_res.is_err() {
                poison_want(self);
                return Err(tail_res
                    .as_ref()
                    .err()
                    .map_or_else(|| self.proof(body.span), Poisoned::reported)); // proof: failed return or tail already reported
            }
            if let Some(target_ret) = target {
                return Ok(target_ret);
            }
            return Err(self.no_value(body.span, NoValueCause::Never));
        }

        if let Some(bare_span) = live_bare_return {
            if let Some(target_ret) = settled_target {
                for (_, value) in &extracted {
                    if let Some(checked) = value
                        && let Some(ty) = type_of(checked)
                    {
                        self.table.poison_any(self.table.resolve(ty));
                    }
                }
                if include_tail && let Some(ty) = tail_ty {
                    self.table.poison_any(ty);
                }
                let reported = self.error(DiagnosticKind::ReturnNeedsValue {
                    want: self.type_name(target_ret),
                    at: bare_span,
                });
                return Err(reported);
            }
            let mut member_tys = Vec::new();
            let mut settle_failed: Option<Reported> = None;
            let mut placed: FxHashMap<Span, tir::Expr> = FxHashMap::default();
            for (ret_span, value) in extracted {
                if let Some(mut checked) = value {
                    match self.settle_unit_closure_member(arrow, &mut checked, false) {
                        Ok(ty) => {
                            member_tys.push(self.table.resolve(ty));
                            if let Ok(expr) = checked {
                                placed.insert(ret_span, expr);
                            }
                        }
                        Err(reported) => {
                            settle_failed.get_or_insert(reported);
                        }
                    }
                }
            }
            if include_tail {
                match self.settle_unit_closure_member(arrow, tail_res, false) {
                    Ok(ty) => member_tys.push(self.table.resolve(ty)),
                    Err(reported) => {
                        settle_failed.get_or_insert(reported);
                    }
                }
            }
            if let Some(reported) = settle_failed {
                for ty in member_tys {
                    self.table.poison_any(ty);
                }
                poison_want(self);
                return Err(reported);
            }
            // A bare `return` fixes the closure's return type to `unit`. Any non-`unit` return or
            // tail (including `None`) reports E0043 instead of wrapping `return` into `unit?`.
            let mut has_value_member = false;
            for &ty in &member_tys {
                let resolved = self.table.resolve(ty);
                if resolved != Type::UNIT
                    && resolved != Type::NEVER
                    && !(self.table.is_open_any(resolved) && self.unify(resolved, Type::UNIT))
                {
                    has_value_member = true;
                }
            }
            if has_value_member {
                for ty in member_tys {
                    self.table.poison_any(ty);
                }
                poison_want(self);
                return Err(self.no_value(bare_span, NoValueCause::Plain));
            }
            if !placed.is_empty()
                && let Ok(tail_expr) = tail_res.as_mut()
            {
                put_returns_in_expr(tail_expr, &mut placed);
                debug_assert!(
                    placed.is_empty(),
                    "all taken return payloads should be restored"
                );
            }
            if let Some(open_ret) = target {
                let open_ret = self.table.resolve(open_ret);
                if !self.unify(open_ret, Type::UNIT) {
                    let d =
                        self.mismatch(body.span, Some(body), open_ret, Type::UNIT, Origin::None);
                    self.table.poison(open_ret);
                    return Err(self.diagnostics.error(d));
                }
            }
            return Ok(Type::UNIT);
        }

        let mut slots: Vec<super::Checked> = Vec::with_capacity(total_members);
        let mut labels: Vec<Span> = Vec::with_capacity(total_members);
        let mut ret_slot_spans: Vec<Option<Span>> = Vec::with_capacity(total_members);
        for (ret_span, value) in extracted {
            if let Some(checked) = value {
                let lbl = checked.as_ref().map_or(ret_span, |e| e.span);
                slots.push(checked);
                labels.push(lbl);
                ret_slot_spans.push(Some(ret_span));
            }
        }
        let has_tail_slot = include_tail;
        if has_tail_slot {
            let moved = std::mem::replace(
                tail_res,
                Ok(tir::Expr::new(tir::ExprKind::Unit, Type::UNIT, body.span)),
            );
            let lbl = moved.as_ref().map_or(body.span, |e| e.span);
            labels.push(lbl);
            slots.push(moved);
            ret_slot_spans.push(None);
        }

        // Reject a valueless `unit` tail before joining so `unit?` does not wrap an empty or
        // statement-only block tail and non-`unit` targets still report E0031.
        if let Some(target_ret) = settled_target
            && has_tail_slot
            && tail_ty == Some(Type::UNIT)
            && let Some(Ok(tail_expr)) = slots.last()
        {
            let opt_unit = matches!(target_ret.kind(), TypeKind::Optional(p) if p == Type::UNIT);
            let result_unit = self
                .result_args(target_ret)
                .is_some_and(|(ok, _)| ok == Type::UNIT);
            if opt_unit && let Some((at, if_let)) = self.valueless(tail_expr) {
                for slot in &slots {
                    if let Some(ty) = type_of(slot) {
                        self.table.poison_any(ty);
                    }
                }
                return Err(self.no_value(at, super::expr::no_else(if_let)));
            }
            if !result_unit && (!opt_unit || !Self::body_has_unit_value_tail(body, tail_expr)) {
                for slot in &slots {
                    if let Some(ty) = type_of(slot) {
                        self.table.poison_any(ty);
                    }
                }
                let reported = self.error(DiagnosticKind::BodyHasNoValue {
                    function: "closure".to_string(),
                    want: self.type_name(target_ret),
                    at: self.closure_no_value_span(body),
                    tail: None,
                });
                return Err(reported);
            }
        }

        let expected = match settled_target {
            Some(target_ret) => Expectation::Required(target_ret, Origin::None),
            None => Expectation::None,
        };
        let mut members: Vec<JoinMember<'_>> = slots
            .iter_mut()
            .zip(labels.iter().copied())
            .map(|(value, label)| JoinMember {
                value,
                at: Place::Whole,
                label,
            })
            .collect();
        let heading = Heading {
            head: arrow,
            whole: body.span,
            returns: None,
        };
        let joined = self
            .join_form(JoinForm::Closure, heading, &mut members, expected, None)
            .map_err(|p| p.reported());

        let mut placed: FxHashMap<Span, tir::Expr> = FxHashMap::default();
        let mut failed_slot: Option<Reported> = None;
        for (slot, ret_span) in slots.into_iter().zip(ret_slot_spans) {
            if let Some(span) = ret_span {
                match slot {
                    Ok(expr) => {
                        placed.insert(span, expr);
                    }
                    Err(poisoned) => {
                        failed_slot.get_or_insert_with(|| poisoned.reported());
                    }
                }
            } else if has_tail_slot {
                if let Err(poisoned) = &slot {
                    failed_slot.get_or_insert_with(|| poisoned.reported());
                }
                *tail_res = slot;
            }
        }
        let ty = match (joined, failed_slot) {
            (Ok(ty), None) => ty,
            (Err(r), _) | (_, Some(r)) => {
                poison_want(self);
                return Err(r);
            }
        };
        if !placed.is_empty()
            && let Ok(tail_expr) = tail_res.as_mut()
        {
            put_returns_in_expr(tail_expr, &mut placed);
            debug_assert!(
                placed.is_empty(),
                "all taken return payloads should be restored"
            );
        }

        let joined_ty = self.table.resolve(ty);
        if settled_target.is_none()
            && let Some(open_ret) = target
        {
            let open_ret = self.table.resolve(open_ret);
            if self.unify(open_ret, joined_ty) {
                return Ok(self.table.resolve(open_ret));
            }
            let shown = self.shown_against(joined_ty, open_ret);
            let d = self.mismatch(body.span, Some(body), open_ret, shown, Origin::None);
            self.table.poison(joined_ty);
            self.table.poison(open_ret);
            return Err(self.diagnostics.error(d));
        }
        Ok(joined_ty)
    }

    /// Checks captured values for move-only types after write-back, lifts pending closures into
    /// `tir::Function`s, and runs `check::moves` on each closure independently.
    pub(super) fn finish_pending_closures(&mut self, table: &Table, pending: Vec<PendingClosure>) {
        if pending.is_empty() {
            return;
        }
        let mut reported_move_only = FxHashSet::default();
        for pc in pending {
            // Check move-only captures AFTER write-back while `self.body.types.bounds` is live so
            // open locals (`let mut v = []` later pushed with `File`) and `<T: NoCopy>` params are
            // rejected as E0187.
            let mut env = Vec::with_capacity(pc.captures.len());
            for cap in &pc.captures {
                let raw = cap.ty.unwrap_or(Type::UNIT);
                let ty = self.normalize_concrete(table.default_open(table.resolve(raw)));
                if !ty.holds_infer()
                    && self.is_move_only(ty)
                    && reported_move_only.insert(cap.first_span)
                {
                    self.error(DiagnosticKind::MoveOnlyNeedsCopy {
                        ty: self.type_name(ty),
                        at: cap.first_span,
                        reason: crate::diagnostic::MoveOnlyReason::ClosureCapture,
                    });
                }
                env.push(tir::EnvSlot {
                    ty,
                    local: cap.inner_local,
                });
            }

            let needs_move_check = pc.param_modes.iter().any(|m| m.is_move())
                || self.holds_table.has_no_copy_structs
                || pc.has_no_copy_bounds
                || tir::block_has_move(&pc.body);
            let move_params: Vec<bool> = pc.param_modes.iter().map(|m| m.is_move()).collect();
            let cover_body = (!pc.span.in_prelude()).then_some(pc.body_span);
            let func = tir::Function {
                name: pc.name,
                span: pc.span,
                owner: None,
                conformance: None,
                method: None,
                type_params: pc.type_params,
                owner_params: pc.owner_params,
                prelude: false,
                inlining: tir::Inlining::Default,
                test: None,
                cover_entry: None,
                cover_header: None,
                cover_body,
                params: pc.params,
                ret: pc.ret,
                locals: pc.locals,
                body: pc.body,
                needs_move_check,
                move_params,
                env,
                is_closure: true,
            };
            if func.needs_move_check {
                self.check_moves_closure(
                    pc.func_id,
                    &func,
                    &pc.param_modes,
                    &pc.param_spans,
                    pc.body_span.end(),
                    &pc.for_iter_sources,
                );
            }
            self.closures.store(pc.func_id, func);
        }
    }

    /// Checks whether a mismatch between `got` and `want` allows wrapping a named function in a
    /// closure such as `x => f(x)`.
    pub(super) fn wrap_in_closure_help(
        &mut self,
        source: Option<&ast::Expr>,
        want: Type,
        got: Type,
    ) -> Option<MismatchFix> {
        let ast::ExprKind::Name(name) = source?.kind else {
            return None;
        };
        if !matches!(
            self.meaning(name, super::names::Site::value(false)),
            super::names::Resolved::Item(super::names::ItemId::Function(_))
        ) {
            return None;
        }
        let (
            TypeKind::Function(want_params, want_ret, want_modes),
            TypeKind::Function(got_params, got_ret, got_modes),
        ) = (want.kind(), got.kind())
        else {
            return None;
        };
        if want_params.get().len() != got_params.get().len() {
            return None;
        }
        let params_ok = want_params
            .get()
            .iter()
            .zip(got_params.get())
            .zip(want_modes.get().iter().zip(got_modes.get().iter()))
            .all(|((&w, &g), (&wm, &gm))| {
                wm == gm
                    && (w == g
                        || (wm != ParamMode::Mut
                            && (wm == ParamMode::Move || !self.is_move_only(w))
                            && matches!(g.kind(), TypeKind::Optional(p) if p == w)))
            });
        let ret_ok = want_ret == got_ret
            || matches!(want_ret.kind(), TypeKind::Optional(p) if p == got_ret)
            || super::any::any_target(want_ret, self.result_id()).is_some_and(|(target, _)| {
                if let TypeKind::Any(iface, iargs) = target.kind() {
                    super::any::can_convert(got_ret)
                        && !self.is_move_only(got_ret)
                        && self.conforms(got_ret, iface, iargs)
                } else {
                    false
                }
            });
        if !params_ok || !ret_ok {
            return None;
        }
        let fn_name = name.as_str();
        let candidates = ["x", "y", "z", "a", "b", "c"];
        let count = want_params.get().len();
        let mut vars = Vec::with_capacity(count);
        let mut next_fallback = 0usize;
        for &candidate in &candidates {
            if vars.len() == count {
                break;
            }
            if candidate != fn_name {
                vars.push(candidate.to_string());
            }
        }
        while vars.len() < count {
            let candidate = format!("p{next_fallback}");
            next_fallback += 1;
            if candidate != fn_name {
                vars.push(candidate);
            }
        }
        let want_mode_slice = want_modes.get();
        let header = match vars.as_slice() {
            [] => "()".to_string(),
            [one] if want_mode_slice.first().copied() == Some(ParamMode::Plain) => one.clone(),
            _ => {
                let items: Vec<String> = vars
                    .iter()
                    .enumerate()
                    .map(|(i, v)| match want_mode_slice.get(i).copied() {
                        Some(ParamMode::Mut) => format!("mut {v}"),
                        Some(ParamMode::Move) => format!("move {v}"),
                        _ => v.clone(),
                    })
                    .collect();
                format!("({})", items.join(", "))
            }
        };
        let args: Vec<String> = vars
            .iter()
            .enumerate()
            .map(|(i, v)| match want_mode_slice.get(i).copied() {
                Some(ParamMode::Mut) => format!("mut {v}"),
                Some(ParamMode::Move) => format!("move {v}"),
                _ => v.clone(),
            })
            .collect();
        Some(MismatchFix::WrapInClosure(format!(
            "{header} => {name}({})",
            args.join(", ")
        )))
    }
}
