//! Statements, blocks and scopes.

use rustc_hash::{FxHashMap, FxHashSet};

use super::branch::{branch_expectation, whole_members};
use super::expectation::own_name;
use super::expr::local;
use super::generic::Ahead;
use super::join::{Heading, JoinForm};
use super::pattern::LetPattern;
use super::prelude::PRELUDE;
use super::reports::Reported;
use super::unused_names::{Owner, Pending};
use super::{
    Binding, BindingKind, BreakNode, BreakSlot, BreakStashKind, Checked, CheckedBlock, Checker,
    Declared, Expectation, LoopContext, LoopFrame, LoopKind, Origin, Poisoned, SelfType,
    block_expr, built_in_type, starts_in, tail, type_of,
};
use crate::ast::{self, StmtKind};
use crate::diagnostic::{
    ClashForm, ClashKind, Diagnostic, DiagnosticKind, NeverReassignedForm, NoReturn, RangePlace,
    Unwrap, closest,
};
use crate::lexer::{Token, TokenKind};
use crate::source::{Span, removal_end};
use crate::symbol::Symbol;
use crate::tir::{self, ExprKind, Type, TypeKind};
use std::slice::SliceIndex;

/// What `block_statements` has checked of a block, and what those statements leave.
pub(super) struct BlockSoFar {
    stmts: Vec<tir::Stmt>,
    /// `never` once a statement is, else the last statement's type; `None` is `Error`.
    ty: Option<Type>,
    /// The token of the first statement that failed.
    failed: Option<Reported>,
    /// Whether "unreachable code" is reported, or moot.
    warned: bool,
    /// The value, if it failed. It records whether the value rejected the type expected of it.
    /// It records what the value found and could not meet its context with (see `Misfit`).
    /// It records whether a generic call in it kept its E0050. A statement before it leaves none.
    value: Option<Poisoned>,
    /// How many of the block's statements are checked.
    done: usize,
    /// Whether the statement that ends the block with `never` is a failed `break` or `continue`
    /// outside a loop (see `Poisoned::jumped`).
    jumped: bool,
}

impl Default for BlockSoFar {
    fn default() -> Self {
        BlockSoFar {
            stmts: Vec::new(),
            ty: Some(Type::UNIT),
            failed: None,
            warned: false,
            value: None,
            done: 0,
            jumped: false,
        }
    }
}

/// The most values of one statement that share one fix.
// shortcut: past the cap the warnings offer no fix; store one fix per statement and share it if
// long `match` statements need fixes.
const SHARED_FIX_SITES: usize = 8;

/// Whether an unused value of type `ty` gets no W0004: `unit` and `never`, and `unit?`, which
/// `o?.notify()` makes as a statement.
fn is_silent(ty: Type) -> bool {
    matches!(ty, Type::UNIT | Type::NEVER) || optional_unit(ty)
}

/// Whether `ty` is `unit?`.
pub(super) fn optional_unit(ty: Type) -> bool {
    matches!(ty.kind(), TypeKind::Optional(payload) if payload == Type::UNIT)
}

impl Checker<'_> {
    /// `never` once a statement is `never`, else the type of the last statement (`unit` when
    /// there is none). Warns "unreachable code" on the first statement after a `never` one.
    /// Every statement is checked, also after one fails. `expected` is for the block's value.
    pub(super) fn block(&mut self, block: &ast::Block, expected: Expectation) -> CheckedBlock {
        // Ranking an argument may have checked all but the block's value (see `tail_rank`).
        let (scope, so_far) = match self.kept(block.span, true) {
            Some((_, Ahead::Block(scope, so_far))) => (scope, so_far),
            _ => (FxHashMap::default(), BlockSoFar::default()),
        };
        self.body.state.scopes.push(scope);
        self.resume_block(block, expected, so_far)
    }

    /// `block`, in the scope just opened for it, which it closes.
    pub(super) fn scoped_block(
        &mut self,
        block: &ast::Block,
        expected: Expectation,
    ) -> CheckedBlock {
        self.resume_block(block, expected, BlockSoFar::default())
    }

    /// `scoped_block`, its statements before `so_far.done` checked already.
    pub(super) fn resume_block(
        &mut self,
        block: &ast::Block,
        expected: Expectation,
        mut so_far: BlockSoFar,
    ) -> CheckedBlock {
        self.block_statements(block, expected, &mut so_far, block.stmts.len());
        let BlockSoFar {
            mut stmts,
            ty,
            failed,
            value,
            jumped,
            ..
        } = so_far;
        self.pop_scope();
        // A failed block hands up no `tir`, so no join around it can settle its tail's join: the
        // tail settles it alone, as the one member of its join. A tail that failed has no `tir`
        // to settle (`value`), and the last statement is then another one.
        let ty = match (ty, &failed, tail(block)) {
            (Some(open), Some(_), Some(e))
                if expected == Expectation::Member
                    && value.is_none()
                    && self.table.resolve(open).holds_infer()
                    && let Some((form, head)) = self.own_join(e)
                    && let Some(tir::Stmt::Expr(value)) = stmts.pop() =>
            {
                let mut values = [Ok(value)];
                let joined =
                    self.join_operands(form, head, (&[e], &mut values), None, |_, _, _| None);
                let [value] = values;
                if let Ok(value) = value {
                    stmts.push(tir::Stmt::Expr(value));
                }
                joined.ok().map(|joined| self.table.resolve(joined))
            }
            _ => ty,
        };
        let ty = match (ty, failed) {
            (Some(ty), None) => ty,
            // A tail that rejected `expected` fails the block, unless a `never` came first: then
            // no code uses the tail's value, so its misfit is not handed up.
            (ty, failed) => {
                let value = (value.or_else(|| failed.map(Poisoned::untyped)))
                    .expect("a block with no type should have a failed statement");
                let none = ty.is_none();
                return Err(Poisoned {
                    ty,
                    mismatch: value.mismatch && none,
                    found: value.found.filter(|_| none),
                    failed_some: value.failed_some && none,
                    // The block is `never` exactly when `ty` is, and then `jumped` says why.
                    jumped,
                    // A `never` before the tail leaves its `if` unused.
                    valueless: value.valueless.filter(|_| ty == Some(Type::UNIT)),
                    reported: value.reported,
                });
            }
        };
        let ends_in_expr = tail(block).is_some();
        let value = match stmts.pop() {
            Some(tir::Stmt::Expr(e)) if ends_in_expr => Some(Box::new(e)),
            last => {
                stmts.extend(last);
                None
            }
        };
        Ok(tir::Block { stmts, value, ty })
    }

    /// Checks the statements of `block` from `so_far.done` up to `end`, at most its length, in
    /// its scope; `expected` is for its value.
    pub(super) fn block_statements(
        &mut self,
        block: &ast::Block,
        expected: Expectation,
        so_far: &mut BlockSoFar,
        end: usize,
    ) {
        let done = so_far.done;
        let dropped = self.body.hints.flags.dropped == Some(block.span);
        so_far.stmts.reserve(end - done);
        for (i, stmt) in (done..).zip(&block.stmts[done..end]) {
            if so_far.ty == Some(Type::NEVER) && !so_far.warned {
                self.warn(DiagnosticKind::UnreachableCode { at: stmt.span });
                so_far.warned = true;
            }
            let last = i + 1 == block.stmts.len();
            if let StmtKind::Expr(e) = &stmt.kind
                && (!last || dropped)
            {
                self.body.hints.flags.dropped = Some(e.span);
            }
            let want = if last { expected } else { Expectation::None };
            let open_let = if last
                && self.table_state.open_let_span == Some(block.span)
                && let StmtKind::Expr(e) = &stmt.kind
            {
                Some(e.span)
            } else {
                self.table_state.open_let_span
            };
            let outer_some = self.body.hints.flags.some_payload;
            if last
                && let Some((s, p)) = outer_some
                && p == block.span
                && let StmtKind::Expr(e) = &stmt.kind
            {
                self.body.hints.flags.some_payload = Some((s, e.span));
            }
            let (checked, invalid_jump) = self.with_open_let(open_let, |c| {
                if last
                    && let StmtKind::Expr(e) = &stmt.kind
                    && let Some((ty, allow)) = c.pick_guide(block.span)
                {
                    c.with_pick_guide(Some((e.span, ty, allow)), |c| {
                        c.jumps(|c| c.stmt(stmt, want))
                    })
                } else {
                    c.jumps(|c| c.stmt(stmt, want))
                }
            });
            self.body.hints.flags.some_payload = outer_some;
            let stmt_ty = match checked {
                Ok(lowered) => {
                    if !last
                        && let (StmtKind::Expr(source), tir::Stmt::Expr(e)) = (&stmt.kind, &lowered)
                    {
                        self.discard(source, e);
                    }
                    // `let _ = e` lowers to an expression, but a `let` has no value.
                    let ty = if matches!(stmt.kind, StmtKind::Let { .. }) {
                        Type::UNIT
                    } else {
                        stmt_type(&lowered)
                    };
                    so_far.stmts.push(lowered);
                    Some(ty)
                }
                Err(poisoned) => {
                    so_far.failed.get_or_insert(poisoned.reported);
                    let ty = poisoned.ty;
                    if ty == Some(Type::NEVER) && so_far.ty != Some(Type::NEVER) {
                        so_far.jumped = poisoned.jumped;
                    }
                    so_far.value = last.then_some(poisoned);
                    // An invalid jump made the block `never` only by error; what follows is no
                    // new news. Any other failed `never` statement still leaves the block.
                    so_far.warned |= invalid_jump && ty == Some(Type::NEVER);
                    ty
                }
            };
            if so_far.ty != Some(Type::NEVER) {
                so_far.ty = stmt_ty;
            }
        }
        so_far.done = end;
    }

    /// Warns "unused value" at `source`, whose checked form is `checked`, unless its type is
    /// `unit` or `never`. An `if`, an `if let`, a `match` or a block is not itself the value: the
    /// tail of each branch or arm is. The warnings of one statement share one fix, which drops
    /// all of its values: a branch with no value beside one with a value is an error.
    pub(super) fn discard(&mut self, source: &ast::Expr, checked: &tir::Expr) {
        let mut unused = Vec::new();
        self.collect(source, checked, false, &mut unused);
        self.report_unused(unused);
    }

    /// Each value under `source` that `discard` warns about, pushed to `unused` in source order.
    /// Only the roots, `discard` and `discard_tail`, report, so an inner `if` joins its statement's
    /// fix.
    fn collect(
        &mut self,
        source: &ast::Expr,
        checked: &tir::Expr,
        arm: bool,
        unused: &mut Vec<Unused>,
    ) {
        // A join wraps a whole branch value, an inner `if` too, in an optional or an `any`.
        let mut checked = checked;
        while let ExprKind::Wrap(inner) | ExprKind::ToAny(inner) = &checked.kind {
            checked = inner;
        }
        match (&source.kind, &checked.kind) {
            (
                ast::ExprKind::If {
                    then_block,
                    else_block,
                    ..
                },
                ExprKind::If {
                    then_block: then_checked,
                    else_block: else_checked,
                    ..
                },
            ) => {
                self.collect_tail(then_block, then_checked, unused);
                if let (Some(source), Some(checked)) = (else_block, else_checked) {
                    self.collect_tail(source, checked, unused);
                }
            }
            (ast::ExprKind::Match { arms: sources, .. }, ExprKind::Match { arms, .. }) => {
                for (source, arm) in sources.iter().zip(arms) {
                    if let ast::ExprKind::Block(source) = &source.body.kind {
                        self.collect_tail(source, &arm.body, unused);
                    } else {
                        let value = arm.body.value.as_ref();
                        let value = value.expect("an expression arm should keep its value");
                        self.collect(&source.body, value, true, unused);
                    }
                }
            }
            (ast::ExprKind::Block(source), ExprKind::Block(checked)) => {
                self.collect_tail(source, checked, unused);
            }
            // Its value comes from `break`s anywhere in its body, so the warning points at the
            // loop, from its loop label through `loop`.
            (ast::ExprKind::Loop { label, keyword, .. }, _) => {
                let ty = self.table.resolve(checked.ty);
                if !is_silent(ty) {
                    unused.push(Unused {
                        ty,
                        at: label.as_ref().map_or(*keyword, |l| l.span).to(*keyword),
                        site: source.span,
                        arm,
                        dbg: false,
                        call: None,
                        bare_method: false,
                        lazy: None,
                    });
                }
            }
            _ => {
                debug_assert!(
                    matches!(checked.kind, ExprKind::None)
                        | !matches!(
                            source.kind,
                            ast::ExprKind::If { .. } | ast::ExprKind::Match { .. }
                        ),
                    "the checker should lower an `if` to `If` and a `match` to `Match`"
                );
                // `dbg` is meant to be run, so its value may go unused unless it is a result.
                let dbg = matches!(checked.kind, ExprKind::Dbg { .. });
                // A member of a join has the type that the join settled, not its own variable.
                let ty = self.table.resolve(checked.ty);
                let result = self.result_args(ty).is_some();
                if (!dbg && !is_silent(ty)) || (dbg && (result || ty.holds_infer())) {
                    let (call, bare_method) = call_name(source, checked);
                    unused.push(Unused {
                        ty,
                        at: source.span,
                        site: source.span,
                        arm,
                        dbg,
                        call,
                        bare_method,
                        lazy: self.lazy_iterator_method(checked),
                    });
                }
            }
        }
    }

    /// `discard` of the value of `block`, whose checked form is `checked`, if it has one.
    pub(super) fn discard_tail(&mut self, block: &ast::Block, checked: &tir::Block) {
        let mut unused = Vec::new();
        if let (Some(source), Some(value)) = (tail(block), &checked.value) {
            self.collect(source, value, false, &mut unused);
        }
        self.report_unused(unused);
    }

    /// `discard` of an expression body (such as a `() -> unit` closure body). Uses the arm-style
    /// `{ let _ = ... }` fix because a bare `let _ =` cannot parse after `=>`.
    pub(super) fn discard_expr_body(&mut self, source: &ast::Expr, checked: &tir::Expr) {
        let mut unused = Vec::new();
        self.collect(source, checked, true, &mut unused);
        self.report_unused(unused);
    }

    /// `collect` of the value of `block`, a branch or an arm whose checked form is `checked`, if
    /// it has one. The tail of a `never` branch is unreachable: W0001 reports it, and the join
    /// does not take its value.
    fn collect_tail(&mut self, block: &ast::Block, checked: &tir::Block, unused: &mut Vec<Unused>) {
        if checked.ty != Type::NEVER
            && let (Some(source), Some(value)) = (tail(block), &checked.value)
        {
            self.collect(source, value, false, unused);
        }
    }

    /// Reports each of `unused`, one statement's values, with the fix that drops them all, unless
    /// there are more than `SHARED_FIX_SITES`: each fix lists every value, so N values cost N^2
    /// edits. Defers the batch until `write_back_with_locals` if any entry still holds a variable.
    fn report_unused(&mut self, unused: Vec<Unused>) {
        if unused.is_empty() {
            return;
        }
        if unused
            .iter()
            .any(|u| self.table.resolve(u.ty).holds_infer())
        {
            self.table_state.unused_values.push(unused);
            return;
        }
        self.emit_unused(&unused, Self::type_name);
    }

    /// Emits a deferred unused-value batch using the settled types in `table`.
    pub(super) fn report_deferred_unused(
        &mut self,
        table: &super::infer::Table,
        batch: Vec<Unused>,
    ) {
        let resolved: Vec<Unused> = batch
            .into_iter()
            .filter_map(|mut u| {
                let ty = self.normalize_concrete(table.default_open(u.ty));
                (!ty.holds_infer() && !is_silent(ty)).then(|| {
                    u.ty = ty;
                    u
                })
            })
            .collect();
        self.emit_unused(&resolved, Self::type_name);
    }

    fn lazy_iterator_method(&self, expr: &tir::Expr) -> Option<&'static str> {
        let ExprKind::Call { func, .. } = &expr.kind else {
            return None;
        };
        let sig = &self.signatures[func.0];
        if !sig.span.in_prelude() || sig.extension.is_none() {
            return None;
        }
        let ret = sig.ret?;
        if !self.is_hidden_iterator(ret) {
            return None;
        }
        match sig.name.rsplit('.').next()? {
            "map" => Some("map"),
            "filter" => Some("filter"),
            "take" => Some("take"),
            "take_while" => Some("take_while"),
            "filter_some" => Some("filter_some"),
            "iter" => Some("iter"),
            _ => None,
        }
    }

    fn hidden_iter_item_is_unit(&self, ty: Type) -> bool {
        matches!(
            ty.kind(),
            TypeKind::Struct(id, args)
                if self.is_hidden_struct(id) && args.get().first() == Some(&Type::UNIT)
        )
    }

    fn emit_unused(&mut self, unused: &[Unused], name: impl Fn(&Self, Type) -> String) {
        if unused.is_empty() {
            return;
        }
        #[cfg(test)]
        super::reached("Checker::emit_unused");
        let mut values = Vec::new();
        for u in unused {
            if self.result_args(u.ty).is_some() {
                let pass_up = self.would_pass_up(u.ty);
                self.error(DiagnosticKind::UnusedResult {
                    at: u.at,
                    call: u.call.clone(),
                    bare_method: u.bare_method,
                    pass_up,
                });
            } else if !u.dbg {
                values.push(u);
            }
        }
        if values.is_empty() {
            return;
        }
        let any_lazy = values.iter().any(|u| u.lazy.is_some());
        let sites: Vec<_> = if !any_lazy && values.len() <= SHARED_FIX_SITES {
            values.iter().map(|u| (u.site, u.arm)).collect()
        } else {
            Vec::new()
        };
        for &Unused {
            ty, at, arm, lazy, ..
        } in values
        {
            let lazy = lazy.map(|method| (method, self.hidden_iter_item_is_unit(ty)));
            self.warn(DiagnosticKind::UnusedValue {
                ty: name(self, ty),
                at,
                arm,
                sites: sites.clone(),
                lazy,
            });
        }
    }

    /// The statement, or its type when it failed. `expected` is for an expression statement.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per statement kind, so the dispatch reads in one place"
    )]
    fn stmt(&mut self, stmt: &ast::Stmt, expected: Expectation) -> Result<tir::Stmt, Poisoned> {
        let unit = |failed: Poisoned| Poisoned::typed(Type::UNIT, failed.reported);
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                init,
            } => {
                let uses = self.aliases.uses;
                let declared = ty.as_ref().map(|ty| self.resolve(ty).ok());
                let shown = ty.as_ref().and_then(|ty| self.shown_text(ty, uses));
                let init_expr = init;
                let open_let = (ty.is_none() && name.name.as_str() != "_").then_some(init.span);
                let close_mark = ty.is_none().then(|| self.table.enter_close());
                let (init, binding_text) = self.with_open_let(open_let, |c| {
                    c.with_expr_flags(
                        |f| {
                            f.let_init = Some((
                                init.span,
                                name.name,
                                mutable.is_some(),
                                ty.is_none().then_some(name.span),
                            ));
                            f.failed_let = matches!(declared, Some(None)).then_some(init.span);
                        },
                        |c| {
                            let init = match ty.as_ref().zip(declared) {
                                Some((ty, declared)) => {
                                    // The label at the written type names an alias as the
                                    // message does.
                                    if let (Some(want), Some(text)) = (declared, &shown) {
                                        c.show(init.span, want, text);
                                        c.show(ty.span, want, text);
                                    }
                                    let origin = declared.map_or(Origin::None, |declared| {
                                        Origin::Declared {
                                            at: ty.span,
                                            ty: declared,
                                        }
                                    });
                                    c.expect(init, Expectation::or_poisoned(declared, origin))
                                }
                                None => c.value(init, Expectation::None),
                            };
                            let binding_text = c.let_binding(init_expr.span);
                            (init, binding_text)
                        },
                    )
                });
                // `let _ = e` binds nothing: the value is an expression statement, which
                // codegen releases at once.
                if name.name.as_str() == "_" {
                    if let Some(mark) = close_mark {
                        self.table.close_held(mark);
                    }
                    return init.map(tir::Stmt::Expr).map_err(unit);
                }
                // A declared type that does not resolve (`Error`) binds no type. A declared
                // type binds its type also when the value failed, as for a `const`. So each
                // use of the name is still checked. Otherwise the name gets the type of the
                // initializer. A failed value keeps that type when it is still known (an `if`
                // with one failed branch).
                let ty = match (declared, &init) {
                    (Some(None), _) => None,
                    (Some(Some(declared)), Err(_)) => Some(declared),
                    _ => type_of(&init),
                };
                if let (Some(ty), Some(binding)) = (ty, binding_text)
                    && ty.holds_infer()
                {
                    self.table_state
                        .let_bindings
                        .insert(init_expr.span, binding.clone());
                    let info = super::use_report::LocalLetInfo {
                        binding,
                        literal: Self::let_literal(init_expr),
                    };
                    if self
                        .table_state
                        .local_lets
                        .insert(name.span, info)
                        .is_none()
                    {
                        self.table_state.local_let_log.push(name.span);
                    }
                }
                let kind = if mutable.is_some() {
                    BindingKind::Var
                } else {
                    BindingKind::Let
                };
                // The initializer names the root as it was before this `let`.
                let copy = mutable.and_then(|_| self.copy_of(init_expr, name.name));
                let local = self.declare(name, ty, kind, *mutable);
                if let Some(mark) = close_mark {
                    self.table.close_held(mark);
                }
                if let Some(binding) = self
                    .body
                    .state
                    .scopes
                    .last_mut()
                    .and_then(|s| s.get_mut(&name.name))
                {
                    binding.shown = shown;
                    binding.copy = copy;
                }
                Ok(tir::Stmt::Let {
                    local,
                    init: init.map_err(unit)?,
                })
            }
            StmtKind::LetElse {
                mutable,
                pattern,
                value,
                else_block,
            } => self.let_else(stmt.span, *mutable, pattern, value, else_block.as_ref()),
            StmtKind::While {
                label,
                keyword,
                clauses,
                body,
            } => {
                if let [ast::CondClause::Cond(cond_ast)] = clauses.as_slice() {
                    // Only the literal: the AST has no parenthesis node, so `(true)` is it too.
                    let endless = matches!(cond_ast.kind, ast::ExprKind::Bool(true));
                    // W0011 reads what changed from here to the end of the body.
                    let before = (
                        self.diagnostics.errors(),
                        self.body.state.writes,
                        self.body.state.exits,
                    );
                    let nans = self.body.state.nans;
                    let cond = self.in_header(*keyword, label.clone(), |c| {
                        c.expect(cond_ast, Expectation::Required(Type::BOOL, Origin::None))
                    });
                    // W0005 reports a comparison with `nan`; its fix changes the condition.
                    let nan = self.body.state.nans != nans;
                    let frame =
                        LoopFrame::new(LoopKind::While, *keyword, label.clone(), Expectation::None);
                    let body_ast_span = body.span;
                    let (checked, frame) = self.loop_body(frame, |c| {
                        c.body.hints.flags.dropped = Some(body.span);
                        c.block(body, Expectation::None)
                    });
                    let broken = frame.broken;
                    if endless {
                        // Replacing a failed loop with `loop` could hide its error.
                        // A safe fix may remove only its own diagnostic.
                        self.warn(DiagnosticKind::WhileTrue {
                            at: keyword.to(cond_ast.span),
                            fix: frame.failed.is_none(),
                        });
                    }
                    if let Ok(checked) = &checked {
                        self.discard_tail(body, checked);
                    }
                    let (cond, body) = match (cond, checked) {
                        (Ok(cond), Ok(body)) => (cond, body),
                        (cond, body) => {
                            // A failed loop (a failed jump, label or `break` value in it) has no
                            // type, so nothing after it reports.
                            if let Some(failed) = frame.failed {
                                return Err(Poisoned::untyped(failed));
                            }
                            let part = (cond.err().or_else(|| body.err()))
                                .expect("a `while` that fails should have a failed part");
                            let ty = if endless && !broken {
                                Type::NEVER
                            } else {
                                Type::UNIT
                            };
                            return Err(Poisoned::typed(ty, part.reported));
                        }
                    };
                    if endless {
                        // A bare `Loop`: `else Break` would give MIR an exit the checker denies.
                        let ty = if broken { Type::UNIT } else { Type::NEVER };
                        return Ok(tir::Stmt::Expr(tir::Expr::new(
                            ExprKind::Loop {
                                body,
                                crossed: false,
                                stashed: false,
                                cover: None,
                            },
                            ty,
                            stmt.span,
                        )));
                    }
                    // The checker does not see a parser error that the parser kept the loop with.
                    if !nan && !starts_in(&self.parse_errors, cond_ast.span.to(stmt.span)) {
                        self.unchanged_condition(cond_ast.span, &cond, before);
                    }
                    let loop_cover = Box::new(tir::LoopCover {
                        span: *keyword,
                        header_span: keyword.to(cond_ast.span),
                        body_span: body_ast_span,
                        body_id: None,
                        exit_id: None,
                    });
                    return Ok(tir::Stmt::Expr(lower_loop(
                        body,
                        stmt.span,
                        Some(loop_cover),
                        |then_block, exit| ExprKind::If {
                            clauses: vec![tir::CondClause::Cond {
                                expr: cond,
                                cover: None,
                            }],
                            then_block,
                            else_block: Some(Box::new(exit)),
                            cover: None,
                        },
                    )));
                }
                if let [ast::CondClause::Let { pattern, value, .. }] = clauses.as_slice() {
                    let (scrutinee, form, _) = self.in_header(*keyword, label.clone(), |c| {
                        c.let_value(Unwrap::WhileLet, pattern, value)
                    });
                    let frame = LoopFrame::new(
                        LoopKind::WhileLet,
                        *keyword,
                        label.clone(),
                        Expectation::None,
                    );
                    let body_ast_span = body.span;
                    let ((bound, checked), _) = self.loop_body(frame, |c| {
                        c.body.hints.flags.dropped = Some(body.span);
                        c.let_block(Unwrap::WhileLet, &form, pattern, body, Expectation::None)
                    });
                    if let Ok(checked) = &checked {
                        self.discard_tail(body, checked);
                    }
                    let (scrutinee, body) = match (scrutinee, checked) {
                        (Ok(scrutinee), Ok(body)) => (scrutinee, body),
                        (Err(failed), _) | (_, Err(failed)) => return Err(unit(failed)),
                    };
                    let loop_cover = Box::new(tir::LoopCover {
                        span: *keyword,
                        header_span: keyword.to(value.span),
                        body_span: body_ast_span,
                        body_id: None,
                        exit_id: None,
                    });
                    let clause = match bound {
                        LetPattern::Some { bind } => tir::CondClause::LetSome {
                            bind,
                            scrutinee,
                            cover: None,
                        },
                        LetPattern::Match {
                            pattern: Ok((pattern, bindings)),
                        } => tir::CondClause::LetPattern {
                            pattern,
                            bindings,
                            scrutinee,
                            irrefutable: false,
                            cover: None,
                        },
                        // The scrutinee did not fail, so the pattern failed by its own error.
                        LetPattern::Match { pattern: Err(own) } => {
                            let own =
                                own.expect("a pattern at a typed position should fail by itself");
                            return Err(Poisoned::typed(Type::UNIT, own));
                        }
                    };
                    return Ok(tir::Stmt::Expr(lower_loop(
                        body,
                        stmt.span,
                        Some(loop_cover),
                        |then_block, exit| ExprKind::If {
                            clauses: vec![clause],
                            then_block,
                            else_block: Some(Box::new(exit)),
                            cover: None,
                        },
                    )));
                }
                let has_let = clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. }));
                let (checked_clauses, header_scopes, head_part) =
                    self.in_header(*keyword, label.clone(), |c| {
                        c.check_cond_clauses(clauses, true)
                    });
                let frame = LoopFrame::new(
                    if has_let {
                        LoopKind::WhileLet
                    } else {
                        LoopKind::While
                    },
                    *keyword,
                    label.clone(),
                    Expectation::None,
                );
                let body_ast_span = body.span;
                let header_end = clauses
                    .last()
                    .expect("a condition should have at least one clause")
                    .expr()
                    .span;
                let (checked, frame) = self.loop_body(frame, |c| {
                    let count = header_scopes.len();
                    for scope in header_scopes {
                        c.body.state.scopes.push(scope);
                    }
                    c.body.hints.flags.dropped = Some(body.span);
                    let block = c.block(body, Expectation::None);
                    for _ in 0..count {
                        c.pop_scope();
                    }
                    block
                });
                if let Ok(checked) = &checked {
                    self.discard_tail(body, checked);
                }
                let (checked_clauses, body) = match (checked_clauses, checked) {
                    (Some(clauses), Ok(body)) => (clauses, body),
                    (_, body) => {
                        if let Some(failed) = frame.failed {
                            return Err(Poisoned::untyped(failed));
                        }
                        let part = head_part
                            .or_else(|| body.err().map(|p| p.reported))
                            .expect("a `while` chain that fails should have a failed part");
                        return Err(Poisoned::typed(Type::UNIT, part));
                    }
                };
                let loop_cover = Box::new(tir::LoopCover {
                    span: *keyword,
                    header_span: keyword.to(header_end),
                    body_span: body_ast_span,
                    body_id: None,
                    exit_id: None,
                });
                Ok(tir::Stmt::Expr(lower_loop(
                    body,
                    stmt.span,
                    Some(loop_cover),
                    |then_block, exit| ExprKind::If {
                        clauses: checked_clauses,
                        then_block,
                        else_block: Some(Box::new(exit)),
                        cover: None,
                    },
                )))
            }
            StmtKind::For {
                label,
                keyword,
                name,
                source,
                body,
            } => self.for_loop(stmt.span, (*keyword, label.as_ref()), name, source, body),
            StmtKind::Assign { target, value } => self.assign(stmt.span, target, value),
            StmtKind::CompoundAssign {
                op,
                op_span,
                target,
                value,
            } => {
                let close_mark = self.table.enter_close();
                let checked = self.compound_assign(stmt.span, (*op, *op_span), target, value);
                self.table.close_held(close_mark);
                checked
            }
            StmtKind::Expr(e) if e.is_jump() => self.jump_expr(e).map(tir::Stmt::Expr),
            StmtKind::Expr(e) => self.expr(e, expected).map(tir::Stmt::Expr),
        }
    }

    /// `let pattern = value else { else_block }`. The value and the pattern go through the code
    /// of `if let`. The block is checked in its own scope, before the pattern binds anything, so
    /// it cannot read the names, and it must not finish. The names go in the enclosing scope.
    /// A failed block or value fails the statement, but the names are bound all the same, so
    /// the lines after it report nothing of them. Without an `else_block`, `let_without_else`
    /// checks the statement.
    fn let_else(
        &mut self,
        stmt_span: Span,
        mutable: Option<Span>,
        pattern: &ast::Pattern,
        value: &ast::Expr,
        else_block: Option<&ast::Block>,
    ) -> Result<tir::Stmt, Poisoned> {
        let unit = |reported| Poisoned::typed(Type::UNIT, reported);
        let Some(else_block) = else_block else {
            return self.let_without_else(pattern, value);
        };
        let else_ast_span = else_block.span;
        let word = Unwrap::LetElse;
        let (scrutinee, form, _) = self.let_value(word, pattern, value);
        let before = self.diagnostics.len();
        let block = self.block(else_block, Expectation::None);
        if let Ok(block) = &block
            && block.ty != Type::NEVER
        {
            let close = else_block.span.end();
            let in_result = self
                .body
                .state
                .ret
                .is_some_and(|ret| self.result_args(self.table.resolve(ret)).is_some());
            self.error(DiagnosticKind::LetElseCanFinish {
                at: Span::new(close - 1, close),
                in_result,
            });
        }
        let removal = Span::new(value.span.end(), else_block.span.end());
        // A `;` anywhere in the removed text, also one in a `';'` literal, makes the fix unsafe.
        let safe = mutable.is_none()
            && is_plain_exit(else_block)
            && self.diagnostics.len() == before
            && !self.comment_in(&[removal.range()])
            && !self.source.text(removal).contains(';');
        let (bound, _) = self.bind_pattern_as(
            Some(word),
            mutable,
            Some((removal, safe)),
            &form,
            pattern,
            None,
        );
        if let (
            Some(keyword),
            LetPattern::Match {
                pattern: Ok((_, bindings)),
            },
        ) = (mutable, &bound)
            && bindings.is_empty()
        {
            self.error(DiagnosticKind::Expected {
                what: "a pattern".to_string(),
                found: "`mut`".to_string(),
                at: keyword,
            });
        }
        let (scrutinee, else_block) = match (scrutinee, block) {
            (Ok(scrutinee), Ok(else_block)) => (scrutinee, else_block),
            (Err(failed), _) | (_, Err(failed)) => return Err(unit(failed.reported)),
        };
        let test = match bound {
            LetPattern::Some { bind } => tir::LetElseTest::Some { bind },
            LetPattern::Match {
                pattern: Ok((pattern, bindings)),
            } => tir::LetElseTest::Match {
                temp: self.fresh(scrutinee.ty),
                pattern,
                bindings,
            },
            // The scrutinee did not fail, so the pattern failed by its own error.
            LetPattern::Match { pattern: Err(own) } => {
                return Err(unit(
                    own.expect("a pattern at a typed position should fail by itself"),
                ));
            }
        };
        let let_kw = self.source.head(stmt_span, "let".len());
        let else_kw = self
            .source
            .token_in_gap(Span::new(value.span.end(), else_ast_span.start()), "else");
        let cover = Some(Box::new(tir::BranchCover {
            origin: tir::CoverOrigin::LetElse,
            then_span: let_kw,
            then_body: Some(let_kw.to(value.span)),
            else_span: else_kw,
            else_body: Some(else_ast_span),
            header_span: Some(let_kw.to(value.span)),
            then_id: None,
            else_id: None,
        }));
        Ok(tir::Stmt::LetElse {
            scrutinee,
            test,
            else_block,
            cover,
        })
    }

    /// `let pattern = value` with a pattern that is not a name and no `else`: always an error.
    /// The value and the pattern are checked as in `let_else`. Then E0174 says that the pattern
    /// always matches (the help is `match`) or can fail (the help is an `else`). A value that is
    /// no enum or optional (E0051) and a pattern with an error of its own report that error
    /// alone. A value with no type keeps its error and adds E0174. The names stay bound.
    fn let_without_else(
        &mut self,
        pattern: &ast::Pattern,
        value: &ast::Expr,
    ) -> Result<tir::Stmt, Poisoned> {
        let (scrutinee, form, mismatched) = self.let_value(Unwrap::Let, pattern, value);
        let ty = type_of(&scrutinee);
        let (bound, _) = self.bind_pattern_as(Some(Unwrap::Let), None, None, &form, pattern, None);
        // A value with no type leaves `always` false.
        let always = match (mismatched, ty) {
            (true, _) => None,
            (false, None) => Some(false),
            (false, Some(ty)) => match &bound {
                LetPattern::Match { pattern: Err(_) } => None,
                LetPattern::Match {
                    pattern: Ok((checked, _)),
                } => {
                    let ty = self.table.default_open(ty);
                    Some(!self.table.is_open_var(ty) && self.always_matches(ty, checked))
                }
                LetPattern::Some { .. } => Some(false),
            },
        };
        let reported = match (always, &bound) {
            (Some(always), _) => self.error(DiagnosticKind::RefutablePattern {
                at: pattern.span,
                shown: self.source.text(pattern.span).to_string(),
                always,
            }),
            // E0051 fails the value; any other pattern failed by its own error.
            (None, LetPattern::Match { pattern: Err(own) }) => (scrutinee.err())
                .map(|failed| failed.reported)
                .or(*own)
                .expect("a pattern with no error of its own should be at an `Error` position"),
            (None, _) => unreachable!("only a failed pattern leaves `always` unknown"),
        };
        Err(Poisoned::typed(Type::UNIT, reported))
    }

    /// `for`, lowered to a `Loop` as in the spec's table: over an array `s` through `s[i]`
    /// with `i < s.len()`, over a range through `i < end`, and over `start..=end` through a
    /// flag, cleared on the last value, so `end` may be `i64::MAX`. The locals are the source's,
    /// the fresh ones, then the loop variable.
    #[expect(
        clippy::too_many_lines,
        reason = "lowers range loops with inclusive overflow guard and loop coverage metadata"
    )]
    fn for_loop(
        &mut self,
        span: Span,
        (keyword, label): (Span, Option<&ast::Ident>),
        name: &ast::Ident,
        source: &ast::ForSource,
        body: &ast::Block,
    ) -> Result<tir::Stmt, Poisoned> {
        let expr = |kind, ty| tir::Expr::new(kind, ty, span);
        if let ast::ForSource::Array(e) = source {
            return self.for_iterable(span, (keyword, label), name, e, body);
        }
        let ast::ForSource::Range(range) = source else {
            unreachable!("array `for` loops return `Stmt::ForArray` above");
        };
        let (header, bound) = self.in_header(keyword, label.cloned(), |c| c.for_range(span, range));
        let frame = LoopFrame::new(LoopKind::For, keyword, label.cloned(), Expectation::None);
        let for_body_span = body.span;
        let ((x, checked), _) = self.loop_body(frame, |c| {
            c.body.hints.flags.dropped = Some(body.span);
            c.unwrapping_block("for", name, bound, body, Expectation::None)
        });
        if let Ok(checked) = &checked {
            self.discard_tail(body, checked);
        }
        let (header, body) = match (header, checked) {
            (Ok(header), Ok(body)) => (header, body),
            (Err(reported), _) | (_, Err(Poisoned { reported, .. })) => {
                return Err(Poisoned::typed(Type::UNIT, reported));
            }
        };
        // The body keeps its own type, so codegen releases a counted tail value.
        let body_ty = body.ty;
        let ForHeader {
            mut stmts,
            counter,
            limit,
            go,
            item,
        } = header;
        let at = |local_id| local(local_id, Type::I64, span);
        // The step runs only while the counter is below `limit`, or not yet at it over `..=`,
        // so it cannot overflow and needs no check, which would keep `-O2` from folding a loop.
        let next = ExprKind::Binary {
            op: tir::BinaryOp::AddUnchecked,
            lhs: Box::new(at(counter)),
            rhs: Box::new(expr(ExprKind::Int(1), Type::I64)),
            cover: None,
        };
        let step = tir::Stmt::Assign {
            place: tir::Place::Local(counter),
            value: expr(next, Type::I64),
            span,
            cover: Vec::new(),
        };
        let block = |stmts| tir::Block {
            stmts,
            value: None,
            ty: Type::UNIT,
        };
        // The counter moves on before the body runs, so `continue` needs nothing more. Over
        // `..=`, it stays at the last value, which `i64::MAX + 1` would overflow.
        let (moves, cond) = if let Some(go) = go {
            let last = ExprKind::Equal {
                negated: true,
                lhs: Box::new(at(counter)),
                rhs: Box::new(at(limit)),
            };
            let flag = || local(go, Type::BOOL, span);
            let moves = vec![
                tir::Stmt::Assign {
                    place: tir::Place::Local(go),
                    value: expr(last, Type::BOOL),
                    span,
                    cover: Vec::new(),
                },
                tir::Stmt::Expr(expr(
                    ExprKind::If {
                        clauses: vec![tir::CondClause::Cond {
                            expr: flag(),
                            cover: None,
                        }],
                        then_block: block(vec![step]),
                        else_block: None,
                        cover: None,
                    },
                    Type::UNIT,
                )),
            ];
            (moves, flag().kind)
        } else {
            let cond = ExprKind::Compare {
                operands: vec![at(counter), at(limit)],
                ops: vec![tir::CompareOp::Lt],
                cover: Vec::new(),
            };
            (vec![step], cond)
        };
        let mut then_stmts = vec![tir::Stmt::Let {
            local: x,
            init: item,
        }];
        then_stmts.extend(moves);
        then_stmts.push(tir::Stmt::Expr(expr(ExprKind::Block(body), body_ty)));
        let then_block = block(then_stmts);
        let source_end = match source {
            ast::ForSource::Array(e) => e.span.end(),
            ast::ForSource::Range(range) => range.span.end(),
        };
        let loop_cover = Box::new(tir::LoopCover {
            span: keyword,
            header_span: Span::new(keyword.start(), source_end),
            body_span: for_body_span,
            body_id: None,
            exit_id: None,
        });
        stmts.push(tir::Stmt::Expr(lower_loop(
            then_block,
            span,
            Some(loop_cover),
            |then_block, exit| ExprKind::If {
                clauses: vec![tir::CondClause::Cond {
                    expr: expr(cond, Type::BOOL),
                    cover: None,
                }],
                then_block,
                else_block: Some(Box::new(exit)),
                cover: None,
            },
        )));
        Ok(tir::Stmt::Expr(block_expr(stmts, None, Type::UNIT, span)))
    }

    /// The header of `for x in start..end`, or `start..=end` when `inclusive`, and the type of
    /// `x`, `i64`.
    fn for_range(
        &mut self,
        span: Span,
        range: &ast::Range,
    ) -> (Result<ForHeader, Reported>, Option<Type>) {
        let inclusive = range.inclusive;
        let (Some(start), Some(end)) = (&range.start, &range.end) else {
            // A bound is missing: one report, and the bound that is there checks itself.
            let d = Self::range_outside(range, RangePlace::ForSource);
            let reported = self.diagnostics.error(d);
            for bound in [&range.start, &range.end].into_iter().flatten() {
                drop(self.expect(bound, Expectation::Required(Type::I64, Origin::None)));
            }
            return (Err(reported), Some(Type::I64));
        };
        let start = self.expect(start, Expectation::Required(Type::I64, Origin::None));
        let end = self.expect(end, Expectation::Required(Type::I64, Origin::None));
        let counter = self.fresh_var(Type::I64);
        let limit = self.fresh(Type::I64);
        let go = inclusive.then(|| self.fresh_var(Type::BOOL));
        let (start, end) = match (start, end) {
            (Ok(start), Ok(end)) => (start, end),
            (Err(failed), _) | (_, Err(failed)) => return (Err(failed.reported), Some(Type::I64)),
        };
        let mut stmts = vec![
            tir::Stmt::Let {
                local: counter,
                init: start,
            },
            tir::Stmt::Let {
                local: limit,
                init: end,
            },
        ];
        if let Some(go) = go {
            let at = |local_id| local(local_id, Type::I64, span);
            let some = ExprKind::Compare {
                operands: vec![at(counter), at(limit)],
                ops: vec![tir::CompareOp::Le],
                cover: Vec::new(),
            };
            stmts.push(tir::Stmt::Let {
                local: go,
                init: tir::Expr::new(some, Type::BOOL, span),
            });
        }
        let item = local(counter, Type::I64, span);
        let header = ForHeader {
            stmts,
            counter,
            limit,
            go,
            item,
        };
        (Ok(header), Some(Type::I64))
    }

    /// `return`, of type `never` even when it fails.
    #[expect(
        clippy::too_many_lines,
        reason = "handles inferred closure returns and checked function returns together"
    )]
    pub(super) fn return_expr(&mut self, span: Span, value: Option<&ast::Expr>) -> Checked {
        self.body.state.exits += 1;
        let never = |reported| Poisoned::typed(Type::NEVER, reported);
        if self.body.state.infer_returns.is_some() {
            let expr = match value {
                None => {
                    if let Some(returns) = &mut self.body.state.infer_returns {
                        returns.push(super::closure::InferredReturn {
                            span,
                            has_value: false,
                            ok: true,
                        });
                    }
                    None
                }
                Some(value) => {
                    let checked = self.expr(value, Expectation::Member);
                    match checked {
                        Ok(expr) => {
                            if let Some(returns) = &mut self.body.state.infer_returns {
                                returns.push(super::closure::InferredReturn {
                                    span,
                                    has_value: true,
                                    ok: true,
                                });
                            }
                            Some(Box::new(expr))
                        }
                        Err(failed) => {
                            if let Some(returns) = &mut self.body.state.infer_returns {
                                returns.push(super::closure::InferredReturn {
                                    span,
                                    has_value: true,
                                    ok: false,
                                });
                            }
                            return Err(never(failed.reported()));
                        }
                    }
                }
            };
            return Ok(tir::Expr::new(ExprKind::Return(expr), Type::NEVER, span));
        }
        let value = match value {
            None => match self.body.state.ret {
                // A bare `return` in a `unit | E` function succeeds.
                Some(ret)
                    if matches!(ret.kind(), TypeKind::Enum(..))
                        && self.one_layer(ret) == Some(Type::UNIT) =>
                {
                    let unit = tir::Expr::new(ExprKind::Unit, Type::UNIT, span);
                    Some(Box::new(self.wrap_payload(unit, ret)))
                }
                Some(ret) if ret != Type::UNIT => {
                    let want = self.type_name(ret);
                    let reported = self.error(DiagnosticKind::ReturnNeedsValue { want, at: span });
                    return Err(never(reported));
                }
                _ => None,
            },
            Some(value) if self.body.state.ret == Some(Type::UNIT) => {
                let checked = self.with_open_let(Some(value.span), |c| {
                    c.with_pick_guide(
                        Some((value.span, Type::UNIT, super::PickMode::Exact)),
                        |c| c.value_in(value, Expectation::None, true),
                    )
                });
                match checked {
                    Ok(mut expr) if self.unify_unit_return(expr.ty, value.span) => {
                        expr.ty = Type::UNIT;
                        Some(Box::new(expr))
                    }
                    Ok(expr) => {
                        let expr = match self.close_open(Ok(expr), Expectation::None) {
                            Ok(expr) => expr,
                            Err(failed) => return Err(never(failed.reported())),
                        };
                        let function = self.no_return(expr.ty);
                        let reported = self.error(DiagnosticKind::UnexpectedReturnValue {
                            at: value.span,
                            function,
                        });
                        return Err(never(reported));
                    }
                    Err(failed) => {
                        let reported = match failed.ty {
                            Some(ty)
                                if {
                                    let ty = self.table.default_open(ty);
                                    !ty.holds_infer() && ty != Type::UNIT
                                } =>
                            {
                                let function = self.no_return(ty);
                                self.error(DiagnosticKind::UnexpectedReturnValue {
                                    at: value.span,
                                    function,
                                })
                            }
                            _ => failed.reported(),
                        };
                        return Err(never(reported));
                    }
                }
            }
            Some(value) => {
                if let (Some(want), Some(text)) =
                    (self.body.state.ret, self.body.state.ret_shown.clone())
                {
                    self.show(value.span, want, &text);
                }
                let value = self
                    .expect(
                        value,
                        Expectation::or_poisoned(self.body.state.ret, self.returns()),
                    )
                    .map_err(|failed| never(failed.reported))?;
                Some(Box::new(value))
            }
        };
        Ok(tir::Expr::new(ExprKind::Return(value), Type::NEVER, span))
    }

    /// Whether `ty` is `unit`, or an open inference variable that unifies with `unit` at `at`.
    pub(super) fn unify_unit_return(&mut self, ty: Type, at: Span) -> bool {
        #[cfg(test)]
        super::reached("unify_unit_return");
        let ty = self.table.resolve(ty);
        ty == Type::UNIT
            || (self.table.is_open_var(ty) && self.unify_use(ty, Type::UNIT, at).is_ok())
    }

    /// The function whose body returns a value of type `ty` though it returns `unit`: it declares
    /// no return type, or writes one that is `unit`. It has the offset of its `{`, so that a fix
    /// adds the type there, or the written type, which the fix replaces. `main` has none: a type
    /// there is wrong. A method for a requirement has none: the type makes it fail E0152. A type
    /// that `whole_type_name` rejects has none: the fix would not parse.
    fn no_return(&self, ty: Type) -> Option<NoReturn> {
        if self.in_closure() {
            return None;
        }
        let ty = self.table.default_open(ty);
        debug_assert_ne!(
            ty,
            Type::UNIT,
            "return of `unit` should not call `no_return`"
        );
        let Some(Owner::Func(f)) = self.body.state.owner else {
            return None;
        };
        let sig = &self.signatures[f.0];
        let main = match self.names.function(Symbol::intern("main")) {
            Some(Declared::Known(id)) => id == f,
            // After a clash it is not known which function is `main`.
            Some(Declared::Poisoned(_)) => true,
            None => false,
        };
        let free = !main && sig.facts.test.is_none() && !self.named_for_requirement.contains(&f);
        Some(NoReturn {
            name: own_name(&sig.name).to_owned(),
            at: sig.span,
            written: self.written_ret(f),
            add: free
                .then(|| self.whole_type_name(ty))
                .flatten()
                .map(|name| (sig.header.end(), name)),
        })
    }

    /// `f`, inside the header of the loop whose keyword is `keyword` and loop label `label`.
    pub(super) fn in_header<T>(
        &mut self,
        keyword: Span,
        label: Option<ast::Ident>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.body
            .state
            .loops
            .push(LoopContext::Header { keyword, label });
        let checked = f(self);
        self.body.state.loops.pop();
        checked
    }

    /// `f`, inside the body of `frame`'s loop, and the frame as the `break`s left it. The loop's
    /// loop label opens for the body even when an enclosing loop has it already, which is an
    /// error, and is reported when no jump names it.
    pub(super) fn loop_body<T>(
        &mut self,
        frame: LoopFrame,
        f: impl FnOnce(&mut Self) -> T,
    ) -> (T, LoopFrame) {
        let outer = frame.label.as_ref().and_then(|l| self.open_label(l.name));
        let mut frame = frame;
        if let (Some(label), Some((at, outer))) = (&frame.label, outer) {
            // Deleting either loop label would fix the error, so neither warns as unused, and
            // neither loop gets a type: their jumps may have meant the other one.
            self.body.state.failed_labels.extend([outer, label.span]);
            let reported = self.error(DiagnosticKind::LabelReused {
                name: label.name.to_string(),
                at: label.span,
                outer,
            });
            self.fail_loops(at..=at, reported);
            frame.failed = Some(reported);
        }
        self.body.state.loops.push(LoopContext::Body(frame));
        let checked = f(self);
        let Some(LoopContext::Body(frame)) = self.body.state.loops.pop() else {
            unreachable!("a loop's body should pop the frame it pushed");
        };
        if let Some(label) = &frame.label
            && !frame.label_used
            && !self.body.state.failed_labels.contains(&label.span)
        {
            self.warn(DiagnosticKind::UnusedLabel {
                name: label.name.to_string(),
                at: label.span,
                remove: Span::new(
                    label.span.start(),
                    removal_end(
                        self.source.comments,
                        label.span.end(),
                        frame.keyword.start(),
                    ),
                ),
            });
        }
        (checked, frame)
    }

    /// The loop labels open around the code being checked, innermost last.
    pub(super) fn open_labels(&self) -> impl DoubleEndedIterator<Item = &ast::Ident> {
        (0..self.body.state.loops.len()).filter_map(|at| self.open_labels_at(at))
    }

    /// The loop label of the loop context at `at` in `body.state.loops`, if it has one.
    fn open_labels_at(&self, at: usize) -> Option<&ast::Ident> {
        match &self.body.state.loops[at] {
            LoopContext::Body(frame) => frame.label.as_ref(),
            LoopContext::Header { label, .. } => label.as_ref(),
            LoopContext::Closure { .. } => None,
        }
    }

    /// Where in `body.state.loops` the innermost open loop label `name` is, and its span.
    fn open_label(&self, name: Symbol) -> Option<(usize, Span)> {
        (0..self.body.state.loops.len()).rev().find_map(|at| {
            let label = self.open_labels_at(at)?;
            (label.name == name).then_some((at, label.span))
        })
    }

    /// Fails the loop bodies in `range` of `body.state.loops` by the error `reported`: they get no
    /// type, so the code after them reports nothing more.
    fn fail_loops(
        &mut self,
        range: impl SliceIndex<[LoopContext], Output = [LoopContext]>,
        reported: Reported,
    ) {
        for context in &mut self.body.state.loops[range] {
            if let LoopContext::Body(frame) = context {
                frame.failed.get_or_insert(reported);
            }
        }
    }

    /// Records that a failed jump named the innermost open loop label `name`, so it is not
    /// reported unused. Returns that label's index in `body.state.loops`.
    fn named_by_failed_jump(&mut self, name: Symbol) -> usize {
        let (at, span) = self
            .open_label(name)
            .expect("a failed jump should name an open loop label");
        self.body.state.failed_labels.insert(span);
        at
    }

    /// Records that the `break` with the misspelled loop label `name` meant the open loop label
    /// `suggested`, by the error `reported`: that loop and the loops inside it get no type, and
    /// `suggested` is not reported unused.
    pub(super) fn break_meant(&mut self, suggested: &str, reported: Reported) {
        let at = self.named_by_failed_jump(Symbol::intern(suggested));
        self.fail_loops(at.., reported);
    }

    /// Skips the `break` value at `value`, which is not checked, by the error `reported`: a jump in
    /// it may name any open loop label, so no open loop label is reported unused. Only the loops
    /// that a `break` in the value may give a value get no type, as for a misspelled loop label. A
    /// `continue` gives no loop a value. A `break` with an open loop label fails that loop and the
    /// loops inside it. Any other `break` may be the innermost open loop's, so that loop fails with
    /// the loops inside it. This holds even when the `break` names a loop inside the value. A label
    /// inside the value that shadows an open label (`break (outer: loop { break outer 2 })`) also
    /// fails the open loop: a missed error, never a false one. The target of the `break` that holds
    /// the value fails already, and an open loop header cannot hold such a `break` (E0082).
    fn skip_value(&mut self, value: Span, reported: Reported) {
        let labels: Vec<Span> = self.open_labels().map(|l| l.span).collect();
        self.body.state.failed_labels.extend(labels);
        // A parsed value has balanced brackets, so `lex` cannot fail here; if it does, any loop
        // may be named.
        let Ok(lexed) = crate::lexer::lex(self.source.text(value)) else {
            self.fail_loops(.., reported);
            return;
        };
        let innermost = self
            .body
            .state
            .loops
            .iter()
            .rposition(|context| matches!(context, LoopContext::Body(_)));
        for (at, token) in lexed.tokens.iter().enumerate() {
            #[cfg(test)]
            super::SKIP_TOKEN_STEPS.set(super::SKIP_TOKEN_STEPS.get() + 1);
            if token.kind != TokenKind::Break {
                continue;
            }
            let named = match lexed.tokens.get(at + 1) {
                Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) => self.open_label(*name).map(|(open, _)| open),
                _ => None,
            };
            if let Some(open) = named.or(innermost) {
                self.fail_loops(open.., reported);
            }
        }
    }

    /// "no loop label `name`" for `name` after `keyword`, offering the closest open loop label,
    /// which counts as named. `break_start` is the start of the `break`, for the parentheses that
    /// its fix may need (see `wrap_break`); a `continue` takes no value, so it has none.
    fn missing_label(
        &mut self,
        name: &ast::Ident,
        keyword: &'static str,
        break_start: Option<usize>,
    ) -> Reported {
        let suggestion = closest(
            name.name.as_str(),
            self.open_labels().map(|l| l.name.as_str()),
        )
        .map(str::to_string);
        let wrap = break_start.and_then(|start| {
            suggestion
                .as_ref()
                .and_then(|_| self.wrap_break(name.span, start))
        });
        let reported = self.error(DiagnosticKind::MissingLabel {
            name: name.name.to_string(),
            keyword,
            at: name.span,
            suggestion: suggestion.clone(),
            wrap,
        });
        if let Some(label) = &suggestion {
            if keyword == "break" {
                self.break_meant(label, reported);
            } else {
                self.named_by_failed_jump(Symbol::intern(label));
            }
        }
        reported
    }

    /// What `name` is when a value or a type of that spelling is in scope: a binding, a
    /// function (the prelude's included), a constant, a class, an enum, an interface or a
    /// built-in type, and where it is declared, when that is in the source.
    fn in_scope(&self, name: Symbol) -> Option<(ClashKind, Option<Span>)> {
        // A broken item's declaration is not known.
        fn at<T>(declared: Declared<T>, span: impl FnOnce(T) -> Span) -> Option<Span> {
            match declared {
                Declared::Known(item) => Some(span(item)),
                Declared::Poisoned(_) => None,
            }
        }
        if let Some(binding) = self
            .body
            .state
            .scopes
            .iter()
            .rev()
            .find_map(|s| s.get(&name))
        {
            // A local that hides a poisoned name is no binding, and the poisoned item gives no
            // clash.
            return (!binding.hides_name).then_some((ClashKind::Binding, Some(binding.span)));
        }
        if let Some(id) = self.names.function(name) {
            let span = at(id, |id| self.signatures[id.0].span);
            return Some((ClashKind::Function, span));
        }
        if PRELUDE.contains(&name.as_str()) {
            return Some((ClashKind::Function, None));
        }
        if let Some(constant) = self.names.constant(name) {
            return Some((
                ClashKind::Constant,
                at(constant, |id| self.const_infos[id.0].span),
            ));
        }
        if let Some(id) = self.names.struct_id(name) {
            let span = at(id, |id| self.structs[id.0].name.span);
            return Some((ClashKind::Struct, span));
        }
        if let Some(id) = self.names.enum_id(name) {
            let span = at(id, |id| self.enums[id.0].name.span);
            return Some((ClashKind::Enum, span));
        }
        if let Some(id) = self.names.interface(name) {
            let span = at(id, |id| self.interfaces[id.0].name.span);
            return Some((ClashKind::Interface, span));
        }
        if let Some(id) = self.names.alias(name) {
            let span = at(id, |id| self.aliases.infos[id].name.span);
            return Some((ClashKind::Alias, span));
        }
        built_in_type(name.as_str()).map(|_| (ClashKind::BuiltInType, None))
    }

    /// `break` or `continue`, of type `never` even outside a loop, and `break`'s `value`. In a
    /// loop header it is `Error`, so the condition or source around it reports nothing more.
    pub(super) fn jump(
        &mut self,
        span: Span,
        keyword: &'static str,
        label: Option<&ast::Ident>,
        value: Option<&ast::Expr>,
    ) -> Checked {
        self.body.state.exits += 1;
        let (target, depth) = self.target(span, keyword, label)?;
        if let Some(label) = label
            && let Some((kind, declared)) = self.in_scope(label.name)
        {
            let at = self.frame(target).label.as_ref().map(|l| l.span);
            let reported = self.error(DiagnosticKind::LabelClash {
                name: label.name.to_string(),
                at: label.span,
                declared: at.expect("a jump's loop label should be its target's"),
                form: ClashForm::Name { kind, declared },
            });
            // The loop label may have meant the name, so the loop gets no type, and the value
            // is not checked.
            self.frame(target).failed.get_or_insert(reported);
            if let Some(v) = value {
                self.skip_value(v.span, reported);
            }
            return Err(Poisoned::untyped(reported));
        }
        // Only a bare name right after an unlabeled `break` may be a misspelled loop label; a
        // parenthesized name spans its parentheses.
        let typo = value.and_then(|v| match v.kind {
            ast::ExprKind::Name(name)
                if label.is_none() && v.span.range().len() == name.as_str().len() =>
            {
                Some(ast::Ident { name, span: v.span })
            }
            _ => None,
        });
        if keyword == "break" && self.frame(target).kind == LoopKind::Loop {
            if let Some(&node) = self.body.state.break_stashes.active.last() {
                self.frame(target).stashed.push(node);
            }
            self.body.state.break_stashes.record_ahead_break(target);
        }
        let value = value
            .map(|v| {
                let start = label.is_none().then(|| v.span.start());
                let checked = self.with_expr_flags(
                    |f| f.break_start = start,
                    |c| c.break_value(span, target, v, typo.as_ref()),
                );
                checked.map(Box::new)
            })
            .transpose()
            // `break_value` gave the loop what it needs. The `break` is still `never`, as a failed
            // `return` is, so a branch beside it with no value is no error.
            .map_err(|failed| Poisoned::typed(Type::NEVER, failed.reported))?;
        let frame = self.frame(target);
        if value.is_none() && keyword == "break" && frame.kind == LoopKind::Loop {
            frame.bare.get_or_insert(span);
        }
        let kind = if keyword == "break" {
            ExprKind::Break { depth, value }
        } else {
            ExprKind::Continue { depth }
        };
        Ok(tir::Expr::new(kind, Type::NEVER, span))
    }

    /// The loop the jump at `span` acts on, the one with its loop `label` or else the innermost:
    /// its index in `body.state.loops`, and how many loop bodies lie between them. A `break` marks
    /// it broken, and a label marks it used. A loop header on the way, the target's own included,
    /// would be left, so the jump is E0082 there.
    fn target(
        &mut self,
        span: Span,
        keyword: &'static str,
        label: Option<&ast::Ident>,
    ) -> Result<(usize, usize), Poisoned> {
        let named = |own: Option<Symbol>| label.is_none_or(|label| own == Some(label.name));
        let mut header = None;
        let mut found = None;
        let mut in_closure = false;
        let mut depth = 0;
        for at in (0..self.body.state.loops.len()).rev() {
            match &mut self.body.state.loops[at] {
                LoopContext::Closure { has_loop } => {
                    in_closure = *has_loop;
                    break;
                }
                LoopContext::Header {
                    keyword: loop_at,
                    label: own,
                } => {
                    header.get_or_insert(*loop_at);
                    // Only a loop label reaches the loop whose header holds the jump.
                    if label.is_some_and(|label| own.as_ref().is_some_and(|l| l.name == label.name))
                    {
                        found = Some(at);
                        break;
                    }
                }
                LoopContext::Body(frame) if named(frame.label.as_ref().map(|l| l.name)) => {
                    if header.is_some() {
                        found = Some(at);
                        break;
                    }
                    frame.broken |= keyword == "break";
                    frame.crossed |= keyword == "break" && depth > 0;
                    frame.label_used |= label.is_some();
                    return Ok((at, depth));
                }
                LoopContext::Body(_) => depth += 1,
            }
        }
        match header {
            // Without a loop label, a header with no loop body around it is the target's too.
            Some(loop_at) if found.is_some() || label.is_none() => {
                // The loops the jump would leave, its target included, get no type, so neither
                // the header nor the code after the target reports more.
                if let Some(label) = label {
                    self.named_by_failed_jump(label.name);
                }
                let reported = self.error(DiagnosticKind::JumpInLoopHeader {
                    keyword,
                    at: span,
                    loop_at,
                });
                self.fail_loops(found.unwrap_or(0).., reported);
                Err(Poisoned::untyped(reported))
            }
            // Only `continue` takes a name that is no open loop label; outside a loop, the
            // jump is the error.
            _ => {
                let has_inner_loop = self
                    .body
                    .state
                    .loops
                    .iter()
                    .rev()
                    .take_while(|c| !matches!(c, LoopContext::Closure { .. }))
                    .any(|c| matches!(c, LoopContext::Body(_) | LoopContext::Header { .. }));
                match label {
                    Some(label) if has_inner_loop => Err(Poisoned::untyped(
                        self.missing_label(label, "continue", None),
                    )),
                    _ => {
                        let reported = self.error(DiagnosticKind::JumpOutsideLoop {
                            keyword,
                            at: span,
                            in_closure,
                        });
                        self.body.state.invalid_jump = true;
                        Err(Poisoned {
                            jumped: true,
                            ..Poisoned::typed(Type::NEVER, reported)
                        })
                    }
                }
            }
        }
    }

    /// `loop { body }` at `span`, of the type its `break`s give it. The values of its `break`s
    /// are the members of its join (`JoinForm::Loop`). The join settles them when the body is
    /// checked, and puts each back in its `break` (see `put_back_breaks`). A loop with a bare
    /// `break` is a `unit`: its join requires a `unit` of each value, else it is E0043 (Q42).
    #[expect(
        clippy::too_many_lines,
        reason = "loop frame setup, body check, break join and lowering read in one sequence"
    )]
    pub(super) fn loop_expr(
        &mut self,
        span: Span,
        (keyword, label): (Span, Option<&ast::Ident>),
        body: &ast::Block,
        expected: Expectation,
    ) -> Checked {
        let dropped = self.body.hints.flags.dropped == Some(span);
        let frame = LoopFrame::new(LoopKind::Loop, keyword, label.cloned(), expected);
        let (mut checked, mut frame) = self.loop_body(frame, |c| {
            c.body.hints.flags.dropped = Some(body.span);
            c.block(body, Expectation::None)
        });
        if let Ok(checked) = &checked {
            self.discard_tail(body, checked);
        }
        let target = self.body.state.loops.len();
        let inner_depth = 1 + body_depth(&self.body.state.loops);
        let has_stashed = self.has_live_stashed(&frame.stashed, target, inner_depth);
        // shortcut: a stashed-break loop settles under Expectation::None instead of joining
        // literals or None with an outer join, upgrade if outer joins walk stashed breaks.
        let join_expected = if has_stashed && frame.expected == Expectation::Member {
            Expectation::None
        } else {
            frame.expected
        };
        let (labels, mut values): (Vec<Span>, Vec<Checked>) = std::mem::take(&mut frame.values)
            .into_iter()
            .filter_map(|slot| match slot {
                BreakSlot::Value(at, value) => Some((at, value)),
                BreakSlot::Empty | BreakSlot::Inline => None,
            })
            .unzip();
        let heading = Heading {
            head: keyword,
            whole: span,
            returns: None,
        };
        #[cfg(test)]
        let converted_before: Vec<bool> = values.iter().map(converted).collect();
        let mut ty = if frame.failed.is_some() {
            for value in &values {
                if let Some(ty) = type_of(value) {
                    self.table.poison_any(ty);
                }
            }
            None
        } else if values.is_empty() {
            Some(Ok(if frame.bare.is_some() {
                Type::UNIT
            } else {
                Type::NEVER
            }))
        } else if let Some(at) = frame.bare {
            // The values join in the loop, in every position: each must be a `unit`.
            let errors = self.diagnostics.errors();
            let mut members = whole_members(&mut values, &labels);
            let required = Expectation::Required(Type::UNIT, Origin::BareBreak { at });
            let joined = self.with_expr_flags(
                |f| f.dropped_join = dropped,
                |c| c.join_form(JoinForm::Loop, heading, &mut members, required, None),
            );
            match joined {
                Err(poisoned) if self.diagnostics.errors() > errors => {
                    frame.failed = Some(poisoned.reported());
                    None
                }
                joined => Some(joined.map(|_| Type::UNIT)),
            }
        } else {
            if join_expected == Expectation::Member && !self.ambiguous_methods.is_empty() {
                let mut members = whole_members(&mut values, &labels);
                let raw = self.pick_type_from_members(&mut members).map(|(ty, _)| ty);
                self.record_pick_join_ty(span, raw);
            }
            // A body that failed has no tree to put the values back in: then the values join by
            // themselves, as the branches of a failed head do (see `join_blocks`).
            let binding = self.let_name(span);
            let open_let = if checked.is_err() {
                None
            } else {
                self.table_state.open_let_span
            };
            let joined = self.with_open_let(open_let, |c| {
                c.join_whole(
                    (JoinForm::Loop, heading, binding),
                    &mut values,
                    (&labels, dropped, checked.is_err()),
                    join_expected,
                )
            });
            Some(joined)
        };
        let settled = join_expected != Expectation::Member || frame.bare.is_some();
        if !dropped
            && settled
            && ty.as_ref().is_some_and(Result::is_ok)
            && let Some(reported) =
                (values.iter_mut()).find_map(|value| self.refuse_settled_valueless(value))
        {
            ty = Some(Err(Poisoned::untyped(reported)));
        }
        // Carried `break` entries join this loop's close segment after its own join runs.
        self.table.push_touched(std::mem::take(&mut frame.touched));
        #[cfg(test)]
        if !frame.crossed {
            let count = (values.iter().zip(converted_before))
                .filter(|(value, before)| !before && converted(value))
                .count();
            super::WIDENED_BREAKS.set(super::WIDENED_BREAKS.get() + count);
        }
        if settled && ty.as_ref().is_some_and(Result::is_ok) {
            let branches = super::expr::LoopBranches {
                valueless: dropped
                    .then(|| values.iter().flatten().find_map(|e| self.valueless(e)))
                    .flatten(),
                unlifted: values.iter().flatten().find_map(|e| self.unlifted(e)),
            };
            if !branches.is_empty() {
                self.body.memos.loop_branches.insert(span, branches);
            }
        }
        if let (Ok(body), Some(_)) = (&mut checked, &ty) {
            self.restore_loop_breaks(body, &mut frame, target, inner_depth, labels, values);
        }
        let body = match checked {
            Ok(body) => body,
            // A loop with a type failed by its body. A poisoned join keeps what it found, as a
            // generic call's misfit, for the code that uses the loop's value.
            Err(failed) => {
                return Err(match ty {
                    Some(Err(poisoned)) => poisoned,
                    ty => Poisoned::new(
                        ty.and_then(Result::ok),
                        frame.failed.unwrap_or(failed.reported),
                    ),
                });
            }
        };
        match ty {
            Some(Ok(ty)) => Ok(tir::Expr::new(
                ExprKind::Loop {
                    body,
                    crossed: frame.crossed,
                    stashed: has_stashed,
                    cover: None,
                },
                ty,
                span,
            )),
            Some(Err(poisoned)) => Err(poisoned),
            None => Err(Poisoned::untyped(
                frame
                    .failed
                    .expect("a loop with no type should have failed"),
            )),
        }
    }

    /// The loop body open at `at` in `self.body.state.loops`.
    fn frame(&mut self, at: usize) -> &mut LoopFrame {
        match &mut self.body.state.loops[at] {
            LoopContext::Body(frame) => frame,
            LoopContext::Header { .. } | LoopContext::Closure { .. } => {
                unreachable!("a jump's target should be a loop body")
            }
        }
    }

    /// Puts `values` back into `body` and into any stashed outer `break` values in `frame`.
    /// `frame` was popped from `self.body.state.loops`, so open outer loops have index `< target`.
    fn restore_loop_breaks(
        &mut self,
        body: &mut tir::Block,
        frame: &mut LoopFrame,
        target: usize,
        inner_depth: usize,
        labels: Vec<Span>,
        values: Vec<Checked>,
    ) {
        let mut values: FxHashMap<Span, tir::Expr> = (labels.into_iter().zip(values))
            .filter_map(|(at, value)| Some((at, value.ok()?)))
            .collect();
        if values.is_empty() {
            return;
        }
        let bare = frame.bare.is_some();
        let mut on_before = |e: &mut tir::Expr, depth: usize, nested: bool| {
            #[cfg(test)]
            {
                super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
                if nested {
                    super::WRAP_LOOPS.set(super::WRAP_LOOPS.get() + 1);
                }
            }
            let _ = nested;
            let span = e.span;
            if let ExprKind::Break {
                depth: target,
                value,
            } = &mut e.kind
                && *target == depth
            {
                match value {
                    Some(placeholder) if matches!(placeholder.kind, ExprKind::None) => {
                        if let Some(put) = values.remove(&span) {
                            **placeholder = put;
                        }
                    }
                    None if bare => {
                        *value = Some(Box::new(tir::Expr::new(ExprKind::Unit, Type::UNIT, span)));
                    }
                    _ => {}
                }
            }
        };
        let mut on_for_array = || {
            #[cfg(test)]
            super::WRAP_LOOPS.set(super::WRAP_LOOPS.get() + 1);
        };
        super::parts::each_loop_break_block_mut(
            body,
            0,
            frame.crossed,
            &mut on_before,
            &mut |_, _| {},
            &mut on_for_array,
        );
        let mut visited: FxHashSet<BreakStashKind> = FxHashSet::default();
        for node_id in std::mem::take(&mut frame.stashed) {
            #[cfg(test)]
            super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
            let Some(dest_id) = self.resolve_stashed(node_id, target, inner_depth) else {
                continue;
            };
            let dest = self.body.state.break_stashes.nodes[dest_id];
            if !visited.insert(dest.kind) {
                continue;
            }
            let expr = match dest.kind {
                BreakStashKind::Slot { owner, slot } => {
                    let BreakSlot::Value(_, Ok(expr)) = &mut self.frame(owner).values[slot] else {
                        unreachable!(
                            "`resolve_stashed` should return only a `BreakSlot::Value(_, Ok(_))` slot"
                        );
                    };
                    expr
                }
                BreakStashKind::Held { id: held_id } => self
                    .table
                    .held_expr_mut(held_id)
                    .expect("`resolve_stashed` should return only a live `Ok` held argument"),
            };
            super::parts::each_loop_break_expr_mut(
                expr,
                dest.depth - inner_depth,
                frame.crossed,
                &mut on_before,
                &mut |_, _| {},
                &mut on_for_array,
            );
        }
        debug_assert!(
            values.keys().all(|&span| self.is_dropped_held(span)),
            "each live `break` value should be put back"
        );
    }

    /// Whether any stashed node in `stashed` still resolves to a live outer stash above `target`.
    fn has_live_stashed(&mut self, stashed: &[usize], target: usize, inner_depth: usize) -> bool {
        stashed.iter().any(|&node_id| {
            #[cfg(test)]
            super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
            self.resolve_stashed(node_id, target, inner_depth).is_some()
        })
    }

    /// Follows `parent` links from `start` past closed loops, `Inline` slots, and settled held
    /// arguments to a live outer stash above `target`.
    fn resolve_stashed(
        &mut self,
        start: usize,
        target: usize,
        inner_depth: usize,
    ) -> Option<usize> {
        let mut cur = Some(start);
        let mut skipped = Vec::new();
        let mut stop = None;
        let dest = loop {
            let Some(id) = cur else {
                break None;
            };
            #[cfg(test)]
            super::join::VALUE_STEPS.set(super::join::VALUE_STEPS.get() + 1);
            let node = self.body.state.break_stashes.nodes[id];
            match node.kind {
                BreakStashKind::Slot { owner, slot } => {
                    if owner >= target {
                        skipped.push(id);
                        cur = node.parent;
                        continue;
                    }
                    match &self.frame(owner).values[slot] {
                        BreakSlot::Value(_, Ok(_)) => {
                            stop = Some(id);
                            break Some(id);
                        }
                        BreakSlot::Inline => {
                            skipped.push(id);
                            cur = node.parent;
                        }
                        BreakSlot::Empty => {
                            // Still-open enclosing break: keep `parent` pointing at it for outer
                            // loops.
                            stop = Some(id);
                            break None;
                        }
                        BreakSlot::Value(_, Err(_)) => break None,
                    }
                }
                BreakStashKind::Held { id: held_id } => {
                    if node.depth < inner_depth {
                        // Still-open enclosing held arg: keep `parent` intact for outer loops.
                        stop = Some(id);
                        break None;
                    }
                    match self.table.held_value(held_id) {
                        Some(Ok(_)) => {
                            stop = Some(id);
                            break Some(id);
                        }
                        Some(Err(_)) => break None,
                        None => {
                            skipped.push(id);
                            cur = node.parent;
                        }
                    }
                }
            }
        };
        for id in skipped {
            self.body.state.break_stashes.nodes[id].parent = stop;
        }
        dest
    }

    /// Pushes an open stashed expression onto `body.state.break_stashes` at the current depth.
    pub(super) fn push_break_node(&mut self, kind: BreakStashKind) {
        let depth = body_depth(&self.body.state.loops);
        let stashes = &mut self.body.state.break_stashes;
        let id = stashes.nodes.len();
        let parent = stashes.active.last().copied();
        stashes.nodes.push(BreakNode {
            kind,
            depth,
            parent,
        });
        stashes.active.push(id);
    }

    /// Pops the innermost open stashed expression from `body.state.break_stashes`.
    pub(super) fn pop_break_node(&mut self) {
        self.body.state.break_stashes.active.pop();
    }

    /// `v` is the value of the `break` at `span` that ends the loop body at `target`. It is
    /// checked as a member of the loop's join (see `loop_expr`): the value goes to its slot in the
    /// frame, and the `break` keeps a `never` placeholder, so that no other join reaches it. A
    /// failed value fails the loop. `typo` is `v` when it is a bare name right after an unlabeled
    /// `break`, which may be a misspelled loop label.
    fn break_value(
        &mut self,
        span: Span,
        target: usize,
        v: &ast::Expr,
        typo: Option<&ast::Ident>,
    ) -> Checked {
        let frame = self.frame(target);
        if frame.kind != LoopKind::Loop {
            let (keyword, loop_at) = (frame.kind.keyword(), frame.keyword);
            // `break outr`, a misspelled loop label, rather than a value.
            let reported = if let Some(name) = typo
                && self.in_scope(name.name).is_none()
                && closest(
                    name.name.as_str(),
                    self.open_labels().map(|l| l.name.as_str()),
                )
                .is_some()
            {
                self.missing_label(name, "break", Some(span.start()))
            } else {
                let reported = self.error(DiagnosticKind::BreakValueNotLoop {
                    keyword,
                    at: v.span,
                    loop_at,
                });
                self.skip_value(v.span, reported);
                reported
            };
            self.frame(target).failed.get_or_insert(reported);
            return Err(Poisoned::typed(Type::NEVER, reported));
        }
        // A failed loop has no type, so its values give it none: their mistakes wait for the
        // next run. Else the slot is kept first, so a `break` of this loop inside `v` comes after.
        let slot = frame.failed.is_none().then(|| {
            frame.values.push(BreakSlot::Empty);
            frame.values.len() - 1
        });
        let expected = match (slot, frame.expected) {
            (None, _) => Expectation::Poisoned,
            (_, expected) => branch_expectation(self.branches_expect(expected)),
        };
        let checked = self.with_expr_flags(
            |f| f.label_typo = typo.map(|name| (name.span, span.start())),
            |c| {
                if let Some(slot) = slot {
                    c.push_break_node(BreakStashKind::Slot {
                        owner: target,
                        slot,
                    });
                }
                let carry_mark = slot.map(|_| c.table.enter_close());
                let checked = c.expr(v, expected);
                if let Some(mark) = carry_mark {
                    let carried = c.table.take_touched(mark);
                    c.frame(target).touched.extend(carried);
                }
                if slot.is_some() {
                    c.pop_break_node();
                }
                checked
            },
        );
        let checked = self.refuse_unwanted(v, checked, expected, false);
        let Some(slot) = slot else {
            if let Some(ty) = type_of(&checked) {
                self.table.poison_any(ty);
            }
            return checked;
        };
        // An untyped failed value fails the loop, and gives it no type and no second report. A
        // typed poisoned value is a member of its type. A generic call's misfit is a member of
        // the type that it found, as a concrete call is of its type.
        let typed = type_of(&checked).is_some() || self.misfit_type(&checked).is_some();
        match checked {
            Ok(e) if e.ty == Type::NEVER => {
                self.frame(target).values[slot] = BreakSlot::Inline;
                Ok(e)
            }
            Ok(e) => {
                let placeholder = tir::Expr::new(ExprKind::None, Type::NEVER, e.span);
                self.frame(target).values[slot] = BreakSlot::Value(span, Ok(e));
                Ok(placeholder)
            }
            Err(poisoned) if typed => {
                let reported = poisoned.reported();
                self.frame(target).values[slot] = BreakSlot::Value(span, Err(poisoned));
                Err(Poisoned::untyped(reported))
            }
            Err(poisoned) => {
                self.frame(target).failed.get_or_insert(poisoned.reported);
                Err(poisoned)
            }
        }
    }

    /// `block`, its scope holding `name` bound to a `ty`, as `keyword` (`if let`, `while let` or
    /// `for`) binds it. The bound local, and the block.
    /// A `for _` binds a fresh unnamed local and declares no name.
    pub(super) fn unwrapping_block(
        &mut self,
        keyword: &'static str,
        name: &ast::Ident,
        ty: Option<Type>,
        block: &ast::Block,
        expected: Expectation,
    ) -> (tir::LocalId, CheckedBlock) {
        self.body.state.scopes.push(FxHashMap::default());
        let close_mark = self.table.enter_close();
        let bind = self.bind_unwrapped(keyword, name, ty);
        self.table.close_held(close_mark);
        (bind, self.scoped_block(block, expected))
    }

    /// `name` bound to a `ty` in the innermost scope, as `keyword` binds it, and its local.
    /// A `_` binds a fresh unnamed local and declares no name.
    pub(super) fn bind_unwrapped(
        &mut self,
        keyword: &'static str,
        name: &ast::Ident,
        ty: Option<Type>,
    ) -> tir::LocalId {
        if name.name.as_str() == "_" {
            self.fresh(ty.unwrap_or(Type::UNIT))
        } else {
            self.declare(name, ty, BindingKind::Unwrapped(keyword), None)
        }
    }

    /// A new local with no source name, for a value the lowering binds.
    pub(super) fn fresh(&mut self, ty: Type) -> tir::LocalId {
        self.fresh_local(ty, false)
    }

    /// `fresh`, mutable: a counter the lowering steps.
    pub(super) fn fresh_var(&mut self, ty: Type) -> tir::LocalId {
        self.fresh_local(ty, true)
    }

    fn fresh_local(&mut self, ty: Type, mutable: bool) -> tir::LocalId {
        let local = tir::LocalId(self.body.state.locals.len());
        self.body.state.locals.push(tir::Local {
            name: None,
            ty,
            mutable,
        });
        local
    }

    /// When an operand exits and one before it is counted, binds every operand through the
    /// last exiting one to a fresh local, in source order, so each read of them comes after
    /// every exit. The bindings, and the operands with those reads in place.
    pub(super) fn spill(&mut self, operands: Vec<tir::Expr>) -> (Vec<tir::Stmt>, Vec<tir::Expr>) {
        self.spill_inner(operands, false, true)
    }

    /// `spill` for a place write: skips `keep_move` so counted bases and exiting indexes bind.
    pub(super) fn spill_place(
        &mut self,
        operands: Vec<tir::Expr>,
    ) -> (Vec<tir::Stmt>, Vec<tir::Expr>) {
        self.spill_inner(operands, false, false)
    }

    /// `spill_place` for place operands that an expression after them follows, exiting when
    /// `later_exits`.
    pub(super) fn spill_place_before(
        &mut self,
        operands: Vec<tir::Expr>,
        later_exits: bool,
    ) -> (Vec<tir::Stmt>, Vec<tir::Expr>) {
        self.spill_inner(operands, later_exits, false)
    }

    /// `spill` of `operands` that an expression after them follows, which exits when
    /// `later_exits`: then each operand is bound if one of them is counted, as that expression is
    /// the last exit. The expression itself is not an operand and stays where it is.
    fn spill_inner(
        &mut self,
        operands: Vec<tir::Expr>,
        later_exits: bool,
        keep_move_reads: bool,
    ) -> (Vec<tir::Stmt>, Vec<tir::Expr>) {
        let Some(last_exit) = self.last_spilled(operands.iter(), later_exits) else {
            return (Vec::new(), operands);
        };
        let mut spills = Vec::new();
        let mut saw_move_only = false;
        let last_move = keep_move_reads
            .then(|| operands.iter().rposition(tir::Expr::has_move))
            .flatten();
        let operands = operands
            .into_iter()
            .enumerate()
            .map(|(i, operand)| {
                let keep_move = last_move.is_some_and(|lm| i < lm)
                    && is_place_read(self, &operand)
                    && operand
                        .ty
                        .may_be_counted(&self.lowered_enums, &self.lowered_structs);
                if is_move_only_place_read(self, &operand) || keep_move {
                    saw_move_only = true;
                    return operand;
                }
                if i > last_exit || saw_move_only {
                    return operand;
                }
                let bind = self.fresh(operand.ty);
                let read = local(bind, operand.ty, operand.span);
                spills.push(tir::Stmt::Let {
                    local: bind,
                    init: operand,
                });
                read
            })
            .collect();
        (spills, operands)
    }

    /// The last operand that `spill_before` binds, or `None` when it binds none.
    fn last_spilled<'e>(
        &self,
        operands: impl Iterator<Item = &'e tir::Expr>,
        later_exits: bool,
    ) -> Option<usize> {
        let (mut first_counted, mut last_exit, mut len) = (None, None, 0);
        for (i, e) in operands.enumerate() {
            if first_counted.is_none()
                && !is_move_only_place_read(self, e)
                && (e.ty).may_be_counted(&self.lowered_enums, &self.lowered_structs)
            {
                first_counted = Some(i);
            }
            if !later_exits && e.exits() {
                last_exit = Some(i);
            }
            len = i + 1;
        }
        let last_exit = if later_exits { Some(len) } else { last_exit };
        last_exit.filter(|&exit| first_counted.is_some_and(|c| c < exit))
    }

    /// Whether `spill` binds one of `operands`.
    pub(super) fn spills<'e>(&self, operands: impl Iterator<Item = &'e tir::Expr>) -> bool {
        self.last_spilled(operands, false).is_some()
    }

    /// Adds `name` to the innermost scope as a new local; `keyword` is the `mut` of a
    /// `let mut`. It replaces a binding of that name in the scope, except that a parameter whose
    /// name another parameter has is reported and poisoned. A name that milestone 8's prelude
    /// takes is reported, and so is a user's local that an intact enum takes. A poisoned enum
    /// does not exist, so it takes nothing. The binding still takes the name. A local of the
    /// prelude's own code may have an enum's name.
    pub(super) fn declare(
        &mut self,
        name: &ast::Ident,
        ty: Option<Type>,
        kind: BindingKind,
        keyword: Option<Span>,
    ) -> tir::LocalId {
        if name.name.as_str() == "_" && matches!(kind, BindingKind::Param | BindingKind::MoveParam)
        {
            let local = tir::LocalId(self.body.state.locals.len());
            self.body.state.locals.push(tir::Local {
                name: None,
                ty: ty.unwrap_or(Type::UNIT),
                mutable: false,
            });
            return local;
        }
        if !self.reserved(name)
            && !name.span.in_prelude()
            && (matches!(self.names.enum_id(name.name), Some(Declared::Known(_)))
                || self.alias_unhideable(name.name))
        {
            self.error(DiagnosticKind::EnumNamedLocal {
                name: name.name.to_string(),
                at: name.span,
                optional: self.alias_names_option(name.name),
            });
        }
        if let Some(ty) = ty {
            self.table.register_local(ty, name.name, name.span);
        }
        self.insert_local(name, ty, kind, keyword)
    }

    /// A `mut` parameter, which is a variable in the body: declared as a parameter, so that a
    /// repeated name is reported, then made a `Var` with no keyword, so that W0002's `let mut`
    /// form never names it.
    pub(super) fn declare_mut_param(
        &mut self,
        name: &ast::Ident,
        ty: Option<Type>,
    ) -> tir::LocalId {
        let local = self.declare(name, ty, BindingKind::Param, None);
        self.body.state.locals[local.0].mutable = true;
        if name.name.as_str() != "_"
            && let Some(b) = self.lookup(name.name)
        {
            b.kind = BindingKind::Var;
            b.mut_param = true;
        }
        local
    }

    /// `declare` without its checks of the name.
    pub(super) fn insert_local(
        &mut self,
        name: &ast::Ident,
        ty: Option<Type>,
        kind: BindingKind,
        keyword: Option<Span>,
    ) -> tir::LocalId {
        let local = tir::LocalId(self.body.state.locals.len());
        self.body.state.locals.push(tir::Local {
            name: Some(name.name.to_string()),
            // An `Error` local never reaches `tir`: the error behind it stops the program.
            ty: ty.unwrap_or(Type::UNIT),
            mutable: kind == BindingKind::Var,
        });
        let shadows_mut = self.lookup(name.name).is_some_and(|b| b.keyword.is_some());
        let scope = self
            .body
            .state
            .scopes
            .last_mut()
            .expect("a scope should be open while a block is checked");
        let mut binding = Binding {
            local,
            ty,
            kind,
            span: name.span,
            keyword,
            reassigned: false,
            shadows_mut,
            written: 0,
            loop_named: false,
            read: false,
            mut_param: false,
            mut_self_writers: Vec::new(),
            hides_name: false,
            also: Vec::new(),
            shown: None,
            copy: None,
        };
        if kind == BindingKind::Param
            && let Some(first) = scope.get_mut(&name.name)
        {
            self.diagnostics.error(DiagnosticKind::AlreadyDeclared {
                name: name.name.to_string(),
                at: name.span,
                first: first.span,
            });
            // A use after it may mean either parameter, so neither is judged: the name becomes
            // `Error` and can be assigned, which also keeps W0002 off a `mut` parameter.
            first.reassigned = true;
            binding = Binding {
                ty: None,
                kind: BindingKind::Var,
                reassigned: true,
                ..binding
            };
        }
        // Nothing can reassign the binding it replaces from here on.
        if let Some(old) = scope.insert(name.name, binding) {
            self.retire(name.name, old);
        }
        local
    }

    /// Closes the innermost scope, and retires each of its bindings.
    pub(super) fn pop_scope(&mut self) {
        let scope = self
            .body
            .state
            .scopes
            .pop()
            .expect("a scope should be open while a block is checked");
        for (name, b) in scope {
            self.retire(name, b);
        }
    }

    /// Judges `b`, which `name` can no longer reach. When nothing read it, its name does not
    /// start with `_` and it is a function's or a method's, it waits for the pass (W0014). A
    /// parameter of a body with a `todo` does not wait. Otherwise a `let mut` that was never
    /// reassigned gets W0002, and so does a `mut` parameter, unless a requirement spells its `mut`.
    fn retire(&mut self, name: Symbol, b: Binding) {
        let never = !b.reassigned && b.mut_self_writers.is_empty() && !b.loop_named;
        // The fix removes the `mut` and the white space up to the name, but not a comment.
        let remove = b.keyword.filter(|_| never).map(|k| {
            Span::new(
                k.start(),
                removal_end(self.source.comments, k.end(), b.span.start()),
            )
        });
        if let Some(Owner::Func(func)) = self.body.state.owner
            && !b.read
            && !b.mut_param
            && !name.as_str().starts_with('_')
        {
            let param = b.kind == BindingKind::Param;
            if param && self.body.state.todo {
                return;
            }
            // Only a `for` or pattern name can become `_`, in each place that binds it.
            let fix = match b.kind {
                BindingKind::Unwrapped(_) => std::iter::once(b.span)
                    .chain(b.also.iter().copied())
                    .collect(),
                _ => Vec::new(),
            };
            // The W0002 fix of a method that writes the binding makes its calls read it, so the
            // binding loses its W0014: the fix is unsafe.
            let needs = b.mut_self_writers;
            self.pending.push(Pending {
                func,
                param,
                name: name.to_string(),
                at: b.span,
                fix,
                remove,
                copy: b.copy,
                needs,
            });
            return;
        }
        let form = match remove {
            Some(remove) => Some(NeverReassignedForm::Let { remove }),
            None if never => self.never_reassigned_param(&b),
            None => None,
        };
        if let Some(form) = form {
            let is_param = matches!(form, NeverReassignedForm::Param);
            let d: Diagnostic = DiagnosticKind::NeverReassigned {
                name: name.to_string(),
                at: b.span,
                form,
            }
            .into();
            if is_param && let Some(Owner::Func(func)) = self.body.state.owner {
                self.unused_mut.params.push((func, d));
            } else {
                self.diagnostics.warn(d);
            }
        }
    }

    /// Keeps W0002 for the `mut self` of the method `func`, when nothing in its body wrote
    /// `self` or called a `mut self` method on it. Like a `mut` parameter, it gets none beside a
    /// `todo`, or for a requirement that spells its `mut`. `unused_mut_selves` reports it.
    pub(super) fn warn_unused_mut_self(
        &mut self,
        (func, name): (tir::FuncId, Symbol),
        mut_self: &ast::MutSelf,
    ) {
        if !self.body.state.self_mode.is_mut()
            || self.body.state.self_written != 0
            || self.body.state.todo
            || mut_self.annotation.is_some()
            || self.named_for_requirement.contains(&func)
        {
            return;
        }
        let remove = Span::new(
            mut_self.keyword.start(),
            removal_end(
                self.source.comments,
                mut_self.keyword.end(),
                mut_self.receiver.start(),
            ),
        );
        self.unused_mut
            .selves
            .push((func, name, mut_self.receiver, remove));
    }

    /// Emits W0002 for `mut` parameters of functions never used as values.
    pub(super) fn unused_mut_params(&mut self) -> Vec<Diagnostic> {
        let kept = std::mem::take(&mut self.unused_mut.params);
        kept.into_iter()
            .filter_map(|(func, d)| (!self.unused_mut.used_as_value.contains(&func)).then_some(d))
            .collect()
    }

    /// The W0002 of each `mut self` that `warn_unused_mut_self` kept, once every body is checked
    /// and the unused pass has run. Its fix is unsafe when a call of the method needs the `mut`.
    /// It is also unsafe when a generic call did not rank a call of its name (`call_shape`).
    pub(super) fn unused_mut_selves(&mut self) -> Vec<Diagnostic> {
        let kept = std::mem::take(&mut self.unused_mut.selves);
        kept.into_iter()
            .map(|(func, name, at, remove)| {
                let safe = !self.unused_mut.needs_mut_self.contains(&func)
                    && !self.unranked_mut_self.contains(&name);
                let form = NeverReassignedForm::SelfParam { remove, safe };
                let name = "self".to_string();
                DiagnosticKind::NeverReassigned { name, at, form }.into()
            })
            .collect()
    }

    /// The form of W0002 for `b`, which nothing reassigns, when it is a `mut` parameter that a
    /// `todo` body does not hide, and that is not a method's for a requirement: the requirement
    /// spells its `mut`, or E0152 reports it.
    fn never_reassigned_param(&self, b: &Binding) -> Option<NeverReassignedForm> {
        if !b.mut_param || self.body.state.todo {
            return None;
        }
        if let Some(Owner::Func(func)) = self.body.state.owner
            && self.named_for_requirement.contains(&func)
        {
            return None;
        }
        Some(NeverReassignedForm::Param)
    }

    /// Reports W0011 for the checked condition `cond` at `at` of a `while` whose body checked,
    /// when it reads a local, nothing since `before` (the error, write and exit counts at the
    /// start of the condition) wrote one, and nothing left the loop or reported an error.
    fn unchanged_condition(&mut self, at: Span, cond: &tir::Expr, before: (u32, u32, u32)) {
        let (errors, writes, exits) = before;
        if self.diagnostics.errors() != errors || self.body.state.exits != exits {
            return;
        }
        let Some(locals) = Self::condition_locals(cond).filter(|l| !l.is_empty()) else {
            return;
        };
        if !locals.iter().all(|&id| self.unchanged(id, writes)) {
            return;
        }
        let mut names = Vec::with_capacity(locals.len());
        let mut lets = Vec::new();
        for id in locals {
            let name = self.local_name(id);
            // `self` has no binding.
            if let Some(b) = self.lookup(name) {
                b.loop_named = true;
                if matches!(b.kind, BindingKind::Let | BindingKind::Var) {
                    lets.push(name.to_string());
                }
            }
            names.push(name.to_string());
        }
        self.warn(DiagnosticKind::UnchangedLoopCondition { at, names, lets });
    }

    /// The locals `cond` reads, each once, in source order; `None` when it holds a node that
    /// can see a change the body makes through an object or a function (W0011's rule 1).
    fn condition_locals(cond: &tir::Expr) -> Option<Vec<tir::LocalId>> {
        let mut locals = (Vec::new(), FxHashSet::default());
        Self::read_locals(cond, &mut locals).then_some(locals.0)
    }

    /// Adds the locals `e` reads to `locals`, in order and with the set of those already in it;
    /// false at a node rule 1 does not allow.
    fn read_locals(e: &tir::Expr, locals: &mut Locals) -> bool {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::ByteStr(_)
            | ExprKind::None => true,
            &ExprKind::Local(id) => {
                if locals.1.insert(id) {
                    locals.0.push(id);
                }
                true
            }
            ExprKind::Wrap(operand) | ExprKind::Unary { operand, .. } | ExprKind::Len(operand) => {
                Self::read_locals(operand, locals)
            }
            ExprKind::Equal { lhs, rhs, .. } => {
                Self::read_locals(lhs, locals) && Self::read_locals(rhs, locals)
            }
            ExprKind::Binary { lhs, rhs, .. }
            | ExprKind::Concat { lhs, rhs }
            | ExprKind::Index {
                base: lhs,
                index: rhs,
            } => Self::read_locals(lhs, locals) && Self::read_locals(rhs, locals),
            ExprKind::Slice {
                base, start, end, ..
            } => {
                Self::read_locals(base, locals)
                    && start
                        .iter()
                        .chain(end)
                        .all(|bound| Self::read_locals(bound, locals))
            }
            ExprKind::Compare { operands, .. } => operands
                .iter()
                .all(|operand| Self::read_locals(operand, locals)),
            _ => false,
        }
    }

    /// Whether the condition local `id` can be named by W0011: its type holds no poison, it is
    /// `self` or has a binding, and nothing wrote it after the write count `writes`.
    fn unchanged(&mut self, id: tir::LocalId, writes: u32) -> bool {
        if self.holds(self.local_type(id)).poison {
            return false;
        }
        if id.0 == 0 && self.body.types.self_type != SelfType::Absent {
            return self.body.state.self_written <= writes;
        }
        // A local with no name is a checker temporary, so it has no binding.
        let name = self.body.state.locals[id.0]
            .name
            .as_deref()
            .map(Symbol::intern);
        name.and_then(|name| self.lookup(name))
            .is_some_and(|b| b.local == id && b.written <= writes)
    }

    /// The name of the local `id`, which `unchanged` accepted.
    fn local_name(&self, id: tir::LocalId) -> Symbol {
        let name = self.body.state.locals[id.0].name.as_deref();
        Symbol::intern(name.expect("a local that `unchanged` accepts should have a name"))
    }

    pub(super) fn lookup(&mut self, name: Symbol) -> Option<&mut Binding> {
        self.body
            .state
            .scopes
            .iter_mut()
            .rev()
            .find_map(|scope| scope.get_mut(&name))
    }
}

/// The locals a condition reads, in source order, and the set of them.
type Locals = (Vec<tir::LocalId>, FxHashSet<tir::LocalId>);

/// What a `for` binds before its `Loop`: `stmts` bind the source and the counter, which runs
/// to `limit`, and `item` is the value of the loop variable for the current counter. Over
/// `..=`, `go` says whether a value is left, and the counter runs through `limit`.
struct ForHeader {
    stmts: Vec<tir::Stmt>,
    counter: tir::LocalId,
    limit: tir::LocalId,
    go: Option<tir::LocalId>,
    item: tir::Expr,
}

/// Whether `block` holds one statement that leaves and reports nothing else when it goes: a
/// `return` with no value or with a number, `bool` or `char` literal, or a `continue` with no
/// label. A `break` is not one: it gives its `loop` a type, and the errors of that type come
/// after the block.
fn is_plain_exit(block: &ast::Block) -> bool {
    let [stmt] = block.stmts.as_slice() else {
        return false;
    };
    let StmtKind::Expr(e) = &stmt.kind else {
        return false;
    };
    match &e.kind {
        ast::ExprKind::Return { value, .. } => value.as_ref().is_none_or(|v| {
            matches!(
                v.kind,
                ast::ExprKind::Int { .. }
                    | ast::ExprKind::Bool(_)
                    | ast::ExprKind::Char(_)
                    | ast::ExprKind::Byte(_)
            )
        }),
        ast::ExprKind::Continue { label } => label.is_none(),
        _ => false,
    }
}

/// How many open loop bodies lie in `loops`.
fn body_depth(loops: &[LoopContext]) -> usize {
    loops
        .iter()
        .filter(|entry| matches!(entry, LoopContext::Body(_)))
        .count()
}

/// Whether `value` is a conversion: a wrap to an optional, a box to `any` or a number
/// conversion. A test counts the `break` values that the loop's join converted.
#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn converted(value: &Checked) -> bool {
    (value.as_ref()).is_ok_and(|e| {
        matches!(
            e.kind,
            ExprKind::Wrap(_) | ExprKind::ToAny(_) | ExprKind::Convert { .. }
        )
    })
}

/// The type a statement gives its block when it comes last.
fn stmt_type(stmt: &tir::Stmt) -> Type {
    match stmt {
        tir::Stmt::Let { .. }
        | tir::Stmt::Assign { .. }
        | tir::Stmt::Append { .. }
        | tir::Stmt::Push { .. }
        | tir::Stmt::Compound { .. }
        | tir::Stmt::LetElse { .. }
        | tir::Stmt::ForArray { .. }
        | tir::Stmt::ForIter { .. } => Type::UNIT,
        tir::Stmt::Expr(e) => e.ty,
    }
}

/// `while c { b }` is `Loop { If c { b } else { Break } }`, and `while let` the same with an
/// `IfSome`: `branch` makes that node of the body and the `Break` block.
pub(super) fn lower_loop(
    body: tir::Block,
    span: Span,
    cover: Option<Box<tir::LoopCover>>,
    branch: impl FnOnce(tir::Block, tir::Block) -> ExprKind,
) -> tir::Expr {
    let expr = |kind, ty| tir::Expr::new(kind, ty, span);
    let exit = tir::Block {
        stmts: vec![tir::Stmt::Expr(expr(
            ExprKind::Break {
                depth: 0,
                value: None,
            },
            Type::NEVER,
        ))],
        value: None,
        ty: Type::NEVER,
    };
    // The `else` branch is `never`, so the branch has the body's type.
    let ty = body.ty;
    let branch = expr(branch(body, exit), ty);
    let looped = tir::Block {
        stmts: Vec::new(),
        value: Some(Box::new(branch)),
        ty,
    };
    // No `break` of a `while` has a value, so no walk for its values enters its nested loops.
    let loop_kind = ExprKind::Loop {
        body: looped,
        crossed: false,
        stashed: false,
        cover,
    };
    expr(loop_kind, Type::UNIT)
}

/// Whether `e` reads a place or projection directly, or wraps one in a spill block.
pub(super) fn is_place_read(checker: &Checker<'_>, e: &tir::Expr) -> bool {
    if matches!(
        e.kind,
        ExprKind::Local(_) | ExprKind::StructField { .. } | ExprKind::Index { .. }
    ) {
        return true;
    }
    if let ExprKind::Block(block) = &e.kind
        && !block.stmts.is_empty()
        && block.stmts.iter().all(|s| {
            matches!(
                s,
                tir::Stmt::Let { local, .. }
                    if checker.body.state.locals.get(local.0).is_some_and(|l| l.name.is_none())
            )
        })
        && let Some(val) = &block.value
        && val.span == e.span
    {
        return is_place_read(checker, val);
    }
    false
}

/// Whether `e` reads a move-only place or projection directly, or wraps one in a spill block.
/// These reads must stay inline instead of being hoisted into a value-copying `Stmt::Let`.
pub(super) fn is_move_only_place_read(checker: &Checker<'_>, e: &tir::Expr) -> bool {
    if matches!(e.kind, ExprKind::None)
        && checker
            .table_state
            .deferred_move_only_reads
            .contains(&e.span)
    {
        return true;
    }
    checker.is_move_only(e.ty) && is_place_read(checker, e)
}

/// The callee name when `source` is a call, unwrapping `dbg(...)` so `dbg(save())` names `save`.
/// Includes the receiver path on method calls (`s.save`); sets the flag when a method call's
/// receiver is not a simple path.
fn call_name(source: &ast::Expr, checked: &tir::Expr) -> (Option<String>, bool) {
    let mut source = source;
    let mut checked = checked;
    while let ExprKind::Wrap(inner) | ExprKind::ToAny(inner) = &checked.kind {
        checked = inner;
    }
    if let ExprKind::Dbg { .. } = &checked.kind
        && let ast::ExprKind::Call { args, .. } = &source.kind
        && let [arg] = args.as_slice()
    {
        source = &arg.value;
    }
    match &source.kind {
        ast::ExprKind::Call { callee, .. } => (Some(callee.name.to_string()), false),
        ast::ExprKind::MethodCall {
            receiver,
            safe,
            method,
            ..
        } => match super::expr::path(receiver) {
            Some(recv) => (
                Some(format!("{recv}{}{}", ast::dot(*safe), method.name)),
                false,
            ),
            None => (Some(method.name.to_string()), true),
        },
        _ => (None, false),
    }
}

/// A value that `discard` reports. It holds the type, reported span, fix span, and arm flag.
/// It also stores `dbg`, call text, the bare-method flag, and any lazy iterator method name.
pub(super) struct Unused {
    ty: Type,
    at: Span,
    site: Span,
    arm: bool,
    dbg: bool,
    call: Option<String>,
    bare_method: bool,
    lazy: Option<&'static str>,
}
