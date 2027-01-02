//! Reports open-local use conflicts (E0032), open-use errors (E0050), and occurs checks.
//!
//! Each open local root records the earliest local in source order that holds it. It also records
//! the first use that settled its type or narrowed it to an integer. When a later use disagrees,
//! this module emits one `UsesDisagree` diagnostic and marks the root conflicted. Later
//! non-settling uses stay quiet, and later settling uses with new types append labels to the same
//! diagnostic.

#[cfg(test)]
use std::cell::Cell;

use rustc_hash::{FxHashMap, FxHashSet};

use super::Checker;
use super::infer::{LiteralCheck, LocalOwner};
use super::join::{JoinMember, Place};
use super::reports::Reported;
use crate::conformance::ensure_stack;
use crate::diagnostic::{CannotInferUseHelp, Code, Diagnostic, DiagnosticKind, Literal};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeKind};

/// Metadata for an untyped `let` declaration, used for E0050-at-use help text and unsafe fixes.
#[derive(Clone)]
pub(super) struct LocalLetInfo {
    /// Text after `let ` before `:`, such as `v` or `mut v`.
    pub(super) binding: String,
    /// Literal form of the initializer (`None` or `[]`), if it was one.
    pub(super) literal: Option<Literal>,
}

/// Pending E0050-at-use diagnostic that upgrades to an unsafe fix if a later use settles the local.
pub(super) struct PendingOpenUse {
    pub(super) expr: Option<String>,
    pub(super) owner: LocalOwner,
    pub(super) at: Span,
    pub(super) diag_idx: usize,
}

#[cfg(test)]
thread_local! {
    /// Work done checking and emitting `UsesDisagree` conflict records.
    pub(super) static CONFLICT_APPEND_WORK: Cell<usize> = const { Cell::new(0) };
}

/// State of one `UsesDisagree` diagnostic so further disagreeing uses append labels to it.
pub(super) struct UseConflictRecord {
    pub(super) name: Symbol,
    pub(super) at: Span,
    pub(super) ty: String,
    pub(super) others: Vec<(Span, String)>,
    pub(super) seen: FxHashSet<String>,
    pub(super) diag_idx: usize,
    pub(super) emitted_others: usize,
}

impl UseConflictRecord {
    fn to_diagnostic(&self) -> Diagnostic {
        #[cfg(test)]
        CONFLICT_APPEND_WORK.set(CONFLICT_APPEND_WORK.get() + self.others.len());
        DiagnosticKind::UsesDisagree {
            name: self.name.to_string(),
            at: self.at,
            ty: self.ty.clone(),
            others: self.others.clone(),
        }
        .into()
    }

    fn into_diagnostic(self) -> Diagnostic {
        #[cfg(test)]
        CONFLICT_APPEND_WORK.set(CONFLICT_APPEND_WORK.get() + self.others.len());
        DiagnosticKind::UsesDisagree {
            name: self.name.to_string(),
            at: self.at,
            ty: self.ty,
            others: self.others,
        }
        .into()
    }
}

/// Active write target (`x = value` or `v.push(arg)`). Carries the raw target type and whole
/// written expression span so inner `Some(...)` checks keep the local's variable and whole span.
#[derive(Clone, Copy)]
pub(super) struct WriteTarget {
    pub(super) raw_ty: Type,
    pub(super) expr_span: Span,
    pub(super) value_span: Span,
    /// Number of `Some(...)` wrappers stripped past `raw_ty` when peeling crossed a bound root.
    pub(super) wrap_depth: usize,
}

impl WriteTarget {
    /// Wraps `ty` in `Optional` `wrap_depth` times so inner `Some(...)` mismatches match `raw_ty`.
    pub(super) fn wrap(self, mut ty: Type) -> Type {
        for _ in 0..self.wrap_depth {
            ty = Type::optional(ty);
        }
        ty
    }
}

impl Checker<'_> {
    /// Pushes an active write target when `raw_ty` holds an inference variable. Returns whether
    /// an entry was pushed.
    pub(super) fn push_write_target(
        &mut self,
        raw_ty: Option<Type>,
        expr_span: Span,
        value_span: Span,
    ) -> bool {
        let Some(raw_ty) = raw_ty.filter(|ty| ty.holds_infer()) else {
            return false;
        };
        self.table_state.write_targets.push(WriteTarget {
            raw_ty,
            expr_span,
            value_span,
            wrap_depth: 0,
        });
        true
    }

    /// Pushes an inner `Some(...)` write target that keeps the enclosing root and increments
    /// `wrap_depth`.
    pub(super) fn push_wrapped_write_target(
        &mut self,
        target: WriteTarget,
        expr_span: Span,
    ) -> bool {
        self.table_state.write_targets.push(WriteTarget {
            expr_span,
            wrap_depth: target.wrap_depth + 1,
            ..target
        });
        true
    }

    /// Pops a write target if `pushed` is true.
    pub(super) fn pop_write_target(&mut self, pushed: bool) {
        if pushed {
            self.table_state.write_targets.pop();
        }
    }

    /// If the expression at `expr_span` matches the top write target, returns its raw target type
    /// and the whole written expression span.
    pub(super) fn active_write_target(&self, expr_span: Span) -> Option<WriteTarget> {
        self.table_state
            .write_targets
            .last()
            .copied()
            .filter(|target| target.expr_span == expr_span)
    }

    /// If the top write target is an enclosing array write around `expr_span`, returns its peeled
    /// element target keeping the outer write's `value_span`.
    pub(super) fn active_enclosing_array_write_target(
        &self,
        expr_span: Span,
    ) -> Option<WriteTarget> {
        let outer = self.table_state.write_targets.last().copied()?;
        if outer.wrap_depth != 0 {
            return None;
        }
        let inner = self.table.peel_array_raw(outer.raw_ty)?;
        inner.holds_infer().then_some(WriteTarget {
            raw_ty: inner,
            expr_span,
            value_span: outer.value_span,
            wrap_depth: 0,
        })
    }

    /// Recovers the un-resolved type (still carrying inference variables) of a checked expression
    /// when it reads or projects an open local.
    pub(super) fn raw_expr_type(&self, e: &tir::Expr) -> Option<Type> {
        let ty = match &e.kind {
            ExprKind::Local(id) => self.body.state.locals.get(id.0).map(|local| local.ty),
            ExprKind::Index { base, .. } => self
                .raw_expr_type(base)
                .and_then(|ty| self.table.peel_array_raw(ty)),
            ExprKind::Wrap(inner) => self.raw_expr_type(inner).map(Type::optional),
            ExprKind::Unary {
                op: tir::UnaryOp::Neg,
                operand,
            } => self.raw_expr_type(operand),
            ExprKind::Block(block) => block
                .value
                .as_deref()
                .and_then(|value| self.raw_expr_type(value)),
            ExprKind::StructField { base, index } => self.raw_expr_type(base).and_then(|ty| {
                if let TypeKind::Struct(id, args) = self.table.shallow(ty).kind() {
                    self.structs[id.0].fields[*index]
                        .ty
                        .map(|field_ty| field_ty.subst(args.get()))
                } else {
                    None
                }
            }),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Call { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::InterfaceCall { .. }
            | ExprKind::Variant { .. }
            | ExprKind::Struct { .. }
            | ExprKind::ToAny(_)
            | ExprKind::DynCall { .. }
            | ExprKind::Convert { .. }
            | ExprKind::Print { .. }
            | ExprKind::Dbg { .. }
            | ExprKind::Panic(_)
            | ExprKind::Assert { .. }
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::Lines(_)
            | ExprKind::File { .. }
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
            | ExprKind::If { .. }
            | ExprKind::IfSome { .. }
            | ExprKind::Match { .. }
            | ExprKind::Is { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. } => None,
        };
        ty.filter(|ty| ty.holds_infer())
            .or_else(|| e.ty.holds_infer().then_some(e.ty))
    }

    /// Reports a `UsesDisagree` conflict for a checked write target, applying any stripped `Some`
    /// wrap depth before calling `try_report_use_conflict`.
    pub(super) fn try_report_write_use_conflict(
        &mut self,
        at: Span,
        write_target: Option<WriteTarget>,
        raw_got: Option<Type>,
        got: Type,
        want: Type,
    ) -> Option<Reported> {
        let raw_want = write_target.map(|wt| wt.raw_ty);
        let (got, raw_got, want) = match write_target {
            Some(wt) => (wt.wrap(got), raw_got.map(|t| wt.wrap(t)), wt.wrap(want)),
            None => (got, raw_got, want),
        };
        self.try_report_use_conflict(at, raw_got, raw_want, got, want)
    }

    /// Reports a `UsesDisagree` conflict (or appends to an existing one) when `raw_got` and
    /// `raw_want` disagree on an open local settled by an earlier use. Returns `None` when the
    /// mismatch should fall back to a directed E0032.
    pub(super) fn try_report_use_conflict(
        &mut self,
        at: Span,
        raw_got: Option<Type>,
        raw_want: Option<Type>,
        got: Type,
        want: Type,
    ) -> Option<Reported> {
        let want_side = raw_want.unwrap_or(want);
        let got_side = raw_got.unwrap_or(got);
        if !want_side.holds_infer() && !got_side.holds_infer() {
            return None;
        }
        let found = self
            .table
            .find_mismatch_var(want_side, got_side)
            .or_else(|| {
                let peeled = self.table.peel_optional_raw(want_side)?;
                if matches!(self.table.resolve(got).kind(), TypeKind::Optional(_)) {
                    return None;
                }
                self.table.find_mismatch_var(peeled, got_side)
            });
        if let Some((root, new_part_ty)) = found
            && let Some(reported) = self.record_or_append_conflict(root, at, new_part_ty)
        {
            return Some(reported);
        }
        if let Some(reported) = self.report_occurs_conflict(at, want_side, got_side) {
            return Some(reported);
        }
        if self.table.first_conflict_in(want_side).is_some()
            || self.table.first_conflict_in(got_side).is_some()
        {
            return Some(self.proof(at)); // proof: quiet reader after conflict
        }
        None
    }

    /// Reports E0032 `TypeContainsItself` at `at` when pairing `want_side` with `got_side` fails
    /// the occurs check, including across one automatic optional wrap on `want_side`.
    pub(super) fn report_occurs_conflict(
        &mut self,
        at: Span,
        want_side: Type,
        got_side: Type,
    ) -> Option<Reported> {
        let root = self
            .table
            .find_occurs_var(want_side, got_side)
            .or_else(|| {
                let mut w = want_side;
                let mut g = got_side;
                while let (Some(w_in), Some(g_in)) = (
                    self.table.peel_optional_raw(w),
                    self.table.peel_optional_raw(g),
                ) {
                    w = w_in;
                    g = g_in;
                }
                let peeled = self.table.peel_optional_raw(w)?;
                if matches!(self.table.resolve(g).kind(), TypeKind::Optional(_)) {
                    return None;
                }
                self.table.find_occurs_var(peeled, g)
            })?;
        if self.table.is_root_poisoned(root) {
            return Some(self.proof(at)); // proof: quiet reader after occurs error
        }
        let name = self.table.root_owner(root).map(|o| o.name.to_string());
        self.table.poison(want_side);
        self.table.poison(got_side);
        Some(self.error(DiagnosticKind::TypeContainsItself { name, at }))
    }

    /// Reports E0050 at `at` for a use that needs the type of an open `Any` value at once, or
    /// stays quiet when already reported. Marks open `Any` roots reported without poisoning them,
    /// so later settling uses can still settle the local and add an unsafe fix.
    pub(super) fn report_open_use(&mut self, at: Span, ty: Type) -> Reported {
        if self.table.reported_open(ty) {
            return self.proof(at); // proof: quiet reader
        }
        let expr = self.source.quote(at);
        let owner = self.table.first_open_any_owner(ty);
        self.table.mark_reported(ty);
        if let Some((_, owner)) = owner {
            if self.table_state.closure_params.contains_key(&owner.decl) {
                self.table.poison(ty);
                return self.error(DiagnosticKind::ClosureParamType {
                    name: owner.name.to_string(),
                    at: owner.decl,
                });
            }
            let let_info = self.table_state.local_lets.get(&owner.decl).cloned();
            let help = let_info.as_ref().map(|info| match info.literal {
                Some(literal) => CannotInferUseHelp::Literal {
                    binding: info.binding.clone(),
                    literal,
                },
                None => CannotInferUseHelp::Binding {
                    binding: info.binding.clone(),
                    placeholder: self.table.open_placeholder(owner.ty),
                },
            });
            let diag_idx = self.diagnostics.len();
            let reported = self.error(DiagnosticKind::CannotInferAtUse {
                expr: expr.clone(),
                local: Some(owner.name.to_string()),
                help,
                fix: None,
                at,
            });
            if let_info.is_some() {
                self.table_state.open_uses.push(PendingOpenUse {
                    expr,
                    owner,
                    at,
                    diag_idx,
                });
            }
            return reported;
        }
        let help = self
            .table
            .open_literal_hint(ty)
            .map(CannotInferUseHelp::Value);
        self.error(DiagnosticKind::CannotInferAtUse {
            expr,
            local: None,
            help,
            fix: None,
            at,
        })
    }

    /// Upgrades pending E0050-at-use diagnostics with an unsafe `: <T>` fix when a later use
    /// settled the local to a concrete type.
    pub(super) fn flush_open_uses(&mut self, table: &super::infer::Table) {
        let records = std::mem::take(&mut self.table_state.open_uses);
        if records.is_empty() {
            return;
        }
        let mut by_span: Option<FxHashMap<Span, usize>> = None;
        for record in records {
            let resolved = table.default_open(record.owner.ty);
            let Some(ty_str) = self.whole_type_name(resolved) else {
                continue;
            };
            let idx = self.find_diagnostic_index(
                Code::CannotInfer,
                record.diag_idx,
                record.at,
                &mut by_span,
            );
            if let Some(idx) = idx {
                self.diagnostics.rewrite(
                    idx,
                    DiagnosticKind::CannotInferAtUse {
                        expr: record.expr,
                        local: Some(record.owner.name.to_string()),
                        help: None,
                        fix: Some((record.owner.decl, ty_str)),
                        at: record.at,
                    }
                    .into(),
                );
            }
        }
    }

    /// Emits a new `UsesDisagree` diagnostic for `root` or appends `(at, new_part_ty)` to its
    /// existing record, flushed once when `with_table` finishes.
    pub(super) fn record_or_append_conflict(
        &mut self,
        root: u32,
        at: Span,
        new_part_ty: Type,
    ) -> Option<Reported> {
        let owner = self.table.root_owner(root)?;
        let new_part_ty = self.table.default_open(new_part_ty);
        if new_part_ty.holds_infer() {
            return self.table.root_conflict(root).map(|_| self.proof(at)); // proof: quiet reader after conflict
        }
        let new_whole_ty =
            self.normalize_concrete(self.table.substitute_root(owner.ty, root, new_part_ty));
        if new_whole_ty.holds_infer() {
            return self.table.root_conflict(root).map(|_| self.proof(at)); // proof: quiet reader after conflict
        }
        let new_name = self.type_name(new_whole_ty);
        if let Some(id) = self.table.root_conflict(root) {
            #[cfg(test)]
            CONFLICT_APPEND_WORK.set(CONFLICT_APPEND_WORK.get() + 1);
            let idx = id as usize;
            let record = &mut self.table_state.use_conflicts[idx];
            if !record.seen.contains(&new_name) {
                record.seen.insert(new_name.clone());
                record.others.push((at, new_name));
                self.table_state.conflict_appends.push(idx);
            }
            return Some(self.proof(at)); // proof: merged into existing UsesDisagree
        }
        let first_at = self.table.root_first_use(root)?;
        let first_whole_ty = self.normalize_concrete(self.table.default_open(owner.ty));
        if first_whole_ty.holds_infer() || first_whole_ty == new_whole_ty {
            return None;
        }
        let first_name = self.type_name(first_whole_ty);
        let mut seen = FxHashSet::default();
        seen.insert(new_name.clone());
        seen.insert(first_name.clone());
        let diag_idx = self.diagnostics.len();
        let record = UseConflictRecord {
            name: owner.name,
            at,
            ty: new_name,
            others: vec![(first_at, first_name)],
            seen,
            diag_idx,
            emitted_others: 1,
        };
        let reported = self.diagnostics.error(record.to_diagnostic());
        let id = u32::try_from(self.table_state.use_conflicts.len())
            .expect("conflict count should fit in u32");
        self.table_state.use_conflicts.push(record);
        self.table.set_conflict(root, id);
        Some(reported)
    }

    /// Rewrites each `UsesDisagree` diagnostic that received later labels, once per conflict.
    pub(super) fn flush_use_conflicts(&mut self) {
        let records = std::mem::take(&mut self.table_state.use_conflicts);
        self.table_state.conflict_appends.clear();
        let mut by_span: Option<FxHashMap<Span, usize>> = None;
        for record in records {
            if record.others.len() <= record.emitted_others {
                continue;
            }
            let idx = self.find_diagnostic_index(
                Code::Mismatch,
                record.diag_idx,
                record.at,
                &mut by_span,
            );
            if let Some(idx) = idx {
                self.diagnostics.rewrite(idx, record.into_diagnostic());
            }
        }
    }

    /// Returns the index of the diagnostic with `code` and span `at`, checking `diag_idx` first
    /// and falling back to a lazy span index in `by_span`.
    fn find_diagnostic_index(
        &self,
        code: Code,
        diag_idx: usize,
        at: Span,
        by_span: &mut Option<FxHashMap<Span, usize>>,
    ) -> Option<usize> {
        if self
            .diagnostics
            .get(diag_idx)
            .is_some_and(|d| d.code() == code && d.span() == at)
        {
            return Some(diag_idx);
        }
        let map = by_span.get_or_insert_with(|| {
            let mut map = FxHashMap::default();
            for (i, d) in self.diagnostics.iter().enumerate() {
                if d.code() == code {
                    map.insert(d.span(), i);
                }
            }
            map
        });
        map.get(&at).copied()
    }

    /// Earlier settling uses of open locals named by `members` that occur before `whole` and do
    /// not duplicate spans already in `leaves`.
    pub(super) fn join_earlier_uses(
        &self,
        members: &[JoinMember<'_>],
        leaves: &[Span],
        whole: Span,
    ) -> Vec<(Span, String)> {
        let mut seen: FxHashSet<Span> = leaves.iter().copied().collect();
        let mut out = Vec::new();
        for member in members {
            let Ok(expr) = &*member.value else {
                continue;
            };
            let Some(raw) = self.raw_expr_type(expr) else {
                continue;
            };
            for (at, ty) in self.table.local_settled_uses(raw) {
                if at.end() <= whole.start() && !ty.holds_infer() && seen.insert(at) {
                    out.push((at, self.type_name(ty)));
                }
            }
        }
        out
    }

    /// Closed integer literal of a local in `members` that sits before `whole`, with an optional
    /// unsafe float-literal rewrite when the token is plain decimal.
    pub(super) fn join_closed_int_literal(
        &self,
        members: &[JoinMember<'_>],
        _leaves: &[Span],
        whole: Span,
    ) -> Option<(Span, Option<(Span, String)>)> {
        for member in members {
            let Ok(expr) = &*member.value else {
                continue;
            };
            let Some(raw) = self.raw_expr_type(expr) else {
                continue;
            };
            let Some(check) = self.table.closed_int_literal(raw) else {
                continue;
            };
            let label = check
                .negative
                .map_or(check.span, |neg| neg.to(check.literal));
            if label.end() <= whole.start() {
                return Some((label, self.decimal_float_fix(check)));
            }
        }
        None
    }

    /// Replaces a plain decimal integer literal with its `.0` float form, skipping prefixed bases
    /// such as `0xff`, `0b1010`, and `0o77`.
    fn decimal_float_fix(&self, check: LiteralCheck) -> Option<(Span, String)> {
        let lit = self.source.text(check.literal);
        let digits = lit.strip_prefix('-').unwrap_or(lit);
        if !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
            return None;
        }
        if let Some(neg) = check.negative {
            return Some((neg.to(check.literal), format!("-{lit}.0")));
        }
        Some((check.literal, format!("{lit}.0")))
    }

    /// Recovers the concrete type of a join member, looking through nested `Member`-checked array
    /// and `Some` literals whose own `ty` holds an unsettled element variable.
    fn member_concrete_type(&self, e: &tir::Expr) -> Option<Type> {
        let ty = self.table.default_open(e.ty);
        if !ty.holds_infer() {
            return Some(ty);
        }
        ensure_stack(|| match &e.kind {
            ExprKind::Block(block) => block
                .value
                .as_deref()
                .and_then(|value| self.member_concrete_type(value)),
            ExprKind::Wrap(inner) => self.member_concrete_type(inner).map(Type::optional),
            ExprKind::ArrayLit(elements) => {
                let first = elements.first()?;
                let elem = self.member_concrete_type(first)?;
                if elements
                    .iter()
                    .skip(1)
                    .all(|el| self.member_concrete_type(el) == Some(elem))
                {
                    Some(Type::array(elem))
                } else {
                    None
                }
            }
            ExprKind::ArrayFill { value, .. } => self.member_concrete_type(value).map(Type::array),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::FuncRef { .. }
            | ExprKind::Closure { .. }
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
            | ExprKind::Dbg { .. }
            | ExprKind::Panic(_)
            | ExprKind::Assert { .. }
            | ExprKind::ReadLine
            | ExprKind::MainFailed { .. }
            | ExprKind::TypeName(_)
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Len(_)
            | ExprKind::Chars(_)
            | ExprKind::Bytes(_)
            | ExprKind::ToBytes { .. }
            | ExprKind::FromBytes { .. }
            | ExprKind::Words(_)
            | ExprKind::Lines(_)
            | ExprKind::File { .. }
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
            | ExprKind::If { .. }
            | ExprKind::IfSome { .. }
            | ExprKind::Match { .. }
            | ExprKind::Is { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Break { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Return(_)
            | ExprKind::MutCall { .. } => None,
        })
    }

    /// Suppresses a join conflict when a member already holds a conflicted local root. Appends
    /// each new concrete sibling part that matches that root.
    pub(super) fn suppress_conflicted_join(
        &mut self,
        members: &[JoinMember<'_>],
    ) -> Option<Reported> {
        let (ci, ci_raw_ty, root) = members.iter().enumerate().find_map(|(i, member)| {
            let ty = match &*member.value {
                Ok(e) => self.raw_expr_type(e).unwrap_or(e.ty),
                Err(p) => p.ty?,
            };
            let (root, _) = self.table.first_conflict_in(ty)?;
            Some((i, ty, root))
        })?;
        for (j, member) in members.iter().enumerate() {
            if j == ci {
                continue;
            }
            let sib_ty = match member.at {
                Place::Split { part, .. } => {
                    let shown = self.table.default_open(part);
                    (!shown.holds_infer()).then_some(shown)
                }
                Place::Whole | Place::Part { .. } => match &*member.value {
                    Ok(e) => self.member_concrete_type(e),
                    Err(p) => {
                        p.ty.map(|t| self.table.default_open(t))
                            .filter(|t| !t.holds_infer())
                    }
                },
            };
            let Some(sib_ty) = sib_ty else {
                continue;
            };
            let found = self.table.find_mismatch_var(ci_raw_ty, sib_ty).or_else(|| {
                if !matches!(sib_ty.kind(), TypeKind::Optional(_))
                    && let Some(peeled) = self.table.peel_optional_raw(ci_raw_ty)
                {
                    return self.table.find_mismatch_var(peeled, sib_ty);
                }
                if let TypeKind::Optional(sib_payload) = sib_ty.kind()
                    && self.table.peel_optional_raw(ci_raw_ty).is_none()
                {
                    return self.table.find_mismatch_var(ci_raw_ty, sib_payload);
                }
                None
            });
            if let Some((found_root, part_ty)) = found
                && found_root == root
            {
                let _ = self.record_or_append_conflict(root, member.label, part_ty);
            }
        }
        Some(self.proof(members[ci].label)) // proof: quiet reader after conflict
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::fmt::Write;

    use super::*;
    use crate::check::infer::Kind;
    use crate::check::{Body, WriteBack, tests};
    use crate::diagnostic::Severity;

    struct Nothing;

    impl WriteBack for Nothing {
        fn each_root_mut(&mut self, _f: &mut impl FnMut(&mut tir::Expr)) {}

        fn each_type_mut(&mut self, _f: &mut impl FnMut(&mut Type)) {}
    }

    #[test]
    fn record_or_append_conflict_should_scale_linearly_in_distinct_types() {
        let measure = |n: usize| {
            let mut src = String::new();
            for i in 0..n {
                let _ = writeln!(src, "struct S{i} {{\n    n: i64\n}}");
            }
            src.push_str("fn main() {\n    let mut v = []\n");
            for i in 0..n {
                let _ = writeln!(src, "    v.push(S{i}(n: 1))");
            }
            src.push_str("}\n");
            CONFLICT_APPEND_WORK.set(0);
            let (_, ds) = tests::checked(&src);
            let errors: Vec<_> = ds
                .iter()
                .filter(|d| d.code().severity() == Severity::Error)
                .collect();
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].code(), Code::Mismatch);
            assert_eq!(errors[0].secondary().len(), n - 1);
            CONFLICT_APPEND_WORK.get()
        };
        let (a, b, c) = (measure(20), measure(40), measure(60));
        crate::mir::tests::assert_near_linear_for("conflict append work: ", a, b, c);
    }

    #[test]
    fn table_state_restore_should_undo_appends_to_preexisting_use_conflict() {
        let src = "fn main() {}\n";
        let program = crate::parser::parse_ok(src);
        let mut checker = Checker::new(&program, src, "");
        let items: Vec<&crate::ast::Item> = program.items.iter().collect();
        checker.collect_names(&items, items.len(), &program.broken);
        checker.interface_signatures(&items);
        checker.with_body_table(Body::default(), |c| {
            let x = c.table.fresh(Kind::Any, Span::new(0, 1));
            let root = c.table.open_roots(x)[0];
            c.table
                .register_local(Type::optional(x), Symbol::intern("x"), Span::new(0, 1));
            assert!(c.table.unify_use(x, Type::STRING, Span::new(1, 2)).is_ok());
            assert!(
                c.record_or_append_conflict(root, Span::new(2, 3), Type::I64)
                    .is_some()
            );

            // Speculative snapshot appends a third type, then rolls back cleanly.
            let snap = c.table.snapshot();
            let dmark = c.diagnostics.mark();
            let smark = c.table_state.take_for_speculation();
            assert!(
                c.record_or_append_conflict(root, Span::new(3, 4), Type::BOOL)
                    .is_some()
            );
            c.table.rollback(snap);
            c.diagnostics.drop_since(dmark);
            c.table_state.restore(smark);

            // Appending `f64` after rollback succeeds, and `bool` is not leaked into `seen`.
            assert!(
                c.record_or_append_conflict(root, Span::new(4, 5), Type::F64)
                    .is_some()
            );
            assert!(
                c.record_or_append_conflict(root, Span::new(5, 6), Type::BOOL)
                    .is_some()
            );
            Nothing
        });
        let ds = checker.diagnostics.finish();
        assert_eq!(ds.len(), 1);
        let secondary_spans: Vec<Span> = ds[0].secondary().iter().map(|(s, _)| *s).collect();
        assert_eq!(
            secondary_spans,
            vec![Span::new(1, 2), Span::new(4, 5), Span::new(5, 6)]
        );
    }

    #[test]
    fn table_state_restore_should_undo_pending_open_uses_and_local_lets() {
        let src = "fn main() {}\n";
        let program = crate::parser::parse_ok(src);
        let mut checker = Checker::new(&program, src, "");
        let items: Vec<&crate::ast::Item> = program.items.iter().collect();
        checker.collect_names(&items, items.len(), &program.broken);
        checker.interface_signatures(&items);
        checker.with_body_table(Body::default(), |c| {
            let v = c.table.fresh(Kind::Any, Span::new(0, 1));
            let decl = Span::new(0, 1);
            c.table
                .register_local(Type::array(v), Symbol::intern("v"), decl);
            c.table_state.local_lets.insert(
                decl,
                LocalLetInfo {
                    binding: "mut v".to_string(),
                    literal: Some(Literal::EmptyArray),
                },
            );
            c.table_state.local_let_log.push(decl);

            let snap = c.table.snapshot();
            let dmark = c.diagnostics.mark();
            let smark = c.table_state.take_for_speculation();
            let spec_decl = Span::new(3, 4);
            c.table_state.local_lets.insert(
                spec_decl,
                LocalLetInfo {
                    binding: "w".to_string(),
                    literal: Some(Literal::None),
                },
            );
            c.table_state.local_let_log.push(spec_decl);
            let _ = c.report_open_use(Span::new(5, 6), v);
            assert!(c.table.reported_open(v));
            assert_eq!(c.table_state.open_uses.len(), 1);

            c.table.rollback(snap);
            c.diagnostics.drop_since(dmark);
            c.table_state.restore(smark);

            assert!(!c.table.reported_open(v));
            assert!(c.table_state.open_uses.is_empty());
            assert!(c.table_state.local_lets.contains_key(&decl));
            assert!(!c.table_state.local_lets.contains_key(&spec_decl));
            assert!(c.table.unify_use(v, Type::STRING, Span::new(7, 8)).is_ok());
            Nothing
        });
        assert_eq!(checker.diagnostics.finish(), []);
    }

    #[test]
    fn record_dropped_held_should_keep_maximal_disjoint_spans() {
        let src = "fn main() {}\n";
        let program = crate::parser::parse_ok(src);
        let mut checker = Checker::new(&program, src, "");
        // Ignore a sub-interval; a wider interval subsumes inner intervals; disjoint intervals
        // stay, including an adjacent interval starting at `at.end()`.
        checker.record_dropped_held(Span::new(10, 20));
        checker.record_dropped_held(Span::new(12, 18));
        assert_eq!(checker.table_state.dropped_held.len(), 1);
        assert!(checker.is_dropped_held(Span::new(12, 18)));

        checker.record_dropped_held(Span::new(25, 40));
        assert_eq!(checker.table_state.dropped_held.len(), 2);
        assert!(checker.is_dropped_held(Span::new(10, 20)));
        assert!(checker.is_dropped_held(Span::new(28, 38)));
        assert!(!checker.is_dropped_held(Span::new(21, 24)));

        checker.record_dropped_held(Span::new(5, 25));
        assert_eq!(checker.table_state.dropped_held.len(), 2);
        assert!(checker.is_dropped_held(Span::new(5, 25)));
        assert!(checker.is_dropped_held(Span::new(10, 20)));
        assert!(checker.is_dropped_held(Span::new(25, 40)));
        assert!(!checker.is_dropped_held(Span::new(4, 25)));
        assert_eq!(checker.diagnostics.finish(), []);
    }

    #[test]
    fn table_state_restore_should_undo_dropped_held_spans() {
        let src = "fn main() {}\n";
        let program = crate::parser::parse_ok(src);
        let mut checker = Checker::new(&program, src, "");
        checker.record_dropped_held(Span::new(10, 20));
        checker.record_dropped_held(Span::new(30, 40));

        let smark = checker.table_state.take_for_speculation();
        assert!(!checker.is_dropped_held(Span::new(10, 20)));
        checker.record_dropped_held(Span::new(50, 60));
        assert!(checker.is_dropped_held(Span::new(52, 58)));

        checker.table_state.restore(smark);
        assert!(checker.is_dropped_held(Span::new(10, 20)));
        assert!(checker.is_dropped_held(Span::new(30, 40)));
        assert!(!checker.is_dropped_held(Span::new(52, 58)));
        assert_eq!(checker.diagnostics.finish(), []);
    }

    #[test]
    fn use_report_helpers_should_cover_fallback_lookup_and_wrap_depth_edges() {
        let src = "fn main() {}\n";
        let program = crate::parser::parse_ok(src);
        let mut checker = Checker::new(&program, src, "");

        // `active_enclosing_array_write_target` returns `None` when `wrap_depth != 0`.
        checker.table_state.write_targets.push(WriteTarget {
            raw_ty: Type::array(Type::I64),
            expr_span: Span::new(0, 1),
            value_span: Span::new(0, 1),
            wrap_depth: 1,
        });
        assert!(
            checker
                .active_enclosing_array_write_target(Span::new(0, 1))
                .is_none()
        );
        checker.table_state.write_targets.pop();

        // `find_diagnostic_index`: cache hit, fallback scan with non-matching code, and miss.
        let at0 = Span::new(0, 1);
        let at1 = Span::new(2, 3);
        let _ = checker.no_value(at0, crate::diagnostic::NoValueCause::Plain);
        let open_v = checker.table.fresh(Kind::Any, at1);
        let _ = checker.report_open_use(at1, open_v);
        let mut by_span = None;
        assert_eq!(
            checker.find_diagnostic_index(Code::CannotInfer, 1, at1, &mut by_span),
            Some(1)
        );
        assert!(by_span.is_none());
        // Stale index triggers fallback scan, skipping the different-code diagnostic at index 0.
        assert_eq!(
            checker.find_diagnostic_index(Code::CannotInfer, 99, at1, &mut by_span),
            Some(1)
        );
        assert_eq!(
            checker.find_diagnostic_index(Code::CannotInfer, 99, Span::new(5, 6), &mut by_span),
            None
        );

        // `flush_open_uses` and `flush_use_conflicts` skip missing diagnostics cleanly.
        let missing = Span::new(7, 8);
        let v = checker.table.fresh(Kind::Any, missing);
        drop(checker.table.unify(v, Type::I64));
        checker.table_state.open_uses.push(PendingOpenUse {
            expr: Some("x".to_string()),
            owner: LocalOwner {
                name: Symbol::intern("x"),
                decl: missing,
                ty: v,
            },
            at: missing,
            diag_idx: 99,
        });
        let table = std::mem::take(&mut checker.table);
        checker.flush_open_uses(&table);
        checker.table = table;

        checker.table_state.use_conflicts.push(UseConflictRecord {
            name: Symbol::intern("x"),
            at: missing,
            ty: "i64".to_string(),
            others: vec![(at0, "bool".to_string()), (at1, "string".to_string())],
            seen: FxHashSet::default(),
            diag_idx: 99,
            emitted_others: 1,
        });
        checker.flush_use_conflicts();
        drop(checker.diagnostics.finish());
    }
}
