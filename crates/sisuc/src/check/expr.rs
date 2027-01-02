//! Expressions, checked bottom-up and lowered to `tir`.

use std::ops::Range;
use std::sync::Arc;

use super::any::Conversion;
use super::generic::{Site, mismatch_poison};
use super::infer::{Kind, LiteralCheck};
use super::names::{self, Resolved};
use super::reports::Reported;
use super::stmt::optional_unit;
use super::use_kind::Use;
use super::{Checked, CheckedBlock, Checker, Expectation, Origin, Poisoned, SelfType, type_of};
use crate::ast::{self, ExprKind, UnaryOp};
use crate::conformance::ensure_stack;
use crate::diagnostic::{
    Code, Definition, Diagnostic, DiagnosticKind, Expected, IntegerFitHelp, Literal, NegatedHelp,
    NoValueCause, RangePlace, suggestion,
};
use crate::lexer;
use crate::number::{FloatType, IntType};
use crate::source::Span;
use crate::symbol::Symbol;
use crate::tir::{self, Type, TypeKind};
use crate::types::{HOLE_INDEX, REJECTED_INDEX};

#[cfg(test)]
thread_local! {
    /// How many `Int` variables `int_variable` has made, on this thread.
    pub(super) static INT_VARIABLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A jump that failed where its value is read is `Error`, not a `never`: its own diagnostic is
/// the one report of the mistake, and a `never` would also fail every place that needs a value
/// with E0043. A jump statement keeps the `never`, so the code after it is still unreachable.
fn failed_jump(checked: Checked) -> Checked {
    checked.map_err(|poisoned| Poisoned {
        ty: None,
        jumped: false,
        ..poisoned
    })
}

/// A `never` that only a failed jump gives is `Error` where a value is read: the rule of
/// `failed_jump`, for a value that the jump ends. The jump has its own report, and a `never` would
/// also fail the place that needs a value with E0043, E0138 or E0061.
pub(super) fn read_jump(checked: Checked) -> Checked {
    checked.map_err(|poisoned| {
        if poisoned.jumped {
            Poisoned {
                ty: None,
                jumped: false,
                ..poisoned
            }
        } else {
            poisoned
        }
    })
}

/// For an `if` or `if let` whose chain of `else if` ends with no `else`: whether that last one
/// is an `if let`.
fn missing_else(mut e: &ast::Expr) -> Option<bool> {
    loop {
        let (if_let, else_block) = match &e.kind {
            ExprKind::If {
                clauses,
                else_block,
                ..
            } => (
                clauses
                    .iter()
                    .any(|c| matches!(c, ast::CondClause::Let { .. })),
                else_block,
            ),
            _ => return None,
        };
        let Some(block) = else_block else {
            return Some(if_let);
        };
        // `else if` is an `else` block that holds the inner `if`, and nothing else, with the span
        // of that `if`. A block in braces has its braces in its span: the `else` it belongs to
        // is there, so the outer `if` has an `else`.
        let [
            ast::Stmt {
                kind: ast::StmtKind::Expr(inner),
                ..
            },
        ] = block.stmts.as_slice()
        else {
            return None;
        };
        if block.span != inner.span {
            return None;
        }
        e = inner;
    }
}

/// The function that the call `value` calls, through the block and the `MutCall` that a call with
/// `mut` arguments becomes. `Checker::mut_call` (`check/mut_args.rs`) owns these forms: a change
/// there checks this function.
pub(super) fn callee(value: &tir::Expr) -> Option<tir::FuncId> {
    match &value.kind {
        tir::ExprKind::Call { func, .. } => Some(*func),
        tir::ExprKind::MutCall { call, .. } => callee(call),
        tir::ExprKind::Block(block) => block.value.as_deref().and_then(callee),
        _ => None,
    }
}

impl Checker<'_> {
    /// `expected` is the type the context wants, `Expectation::None` when it wants none. It only
    /// types a `None`, a `[]` and an integer literal. It flows into `if` and `if let` branches, a
    /// block's value, array elements, arithmetic and unary `-`; it never wraps.
    pub(super) fn expr(&mut self, e: &ast::Expr, expected: Expectation) -> Checked {
        self.expr_as(e, Use::Read(expected))
    }

    /// Resolves any already-settled inference variable inside `expected`.
    fn resolve_expectation(&self, expected: Expectation) -> Expectation {
        match expected {
            Expectation::Required(ty, origin) => Expectation::Required(self.resolved(ty), origin),
            other => other,
        }
    }

    /// Resolves any already-settled inference variable inside `use_`'s expectation.
    fn resolve_use(&self, use_: Use) -> Use {
        match use_ {
            Use::Read(expected) => Use::Read(self.resolve_expectation(expected)),
            Use::ToAny(expected) => Use::ToAny(self.resolve_expectation(expected)),
            other => other,
        }
    }

    /// `expr` for `e` in the position `use_`. Only a bare name reads its position: any other
    /// expression takes the expectation of `use_`.
    pub(super) fn expr_as(&mut self, e: &ast::Expr, use_: Use) -> Checked {
        let use_ = self.resolve_use(use_);
        let expected = use_.expectation();
        #[cfg(test)]
        super::EXPR_CHECKS.set(super::EXPR_CHECKS.get() + 1);
        let close_mark = (expected != Expectation::Member).then(|| self.table.enter_close());
        let is_mut_value =
            !self.body.memos.mut_values.is_empty() && self.body.memos.mut_values.contains(&e.span);
        let mut checked = self.with_expr_flags(
            |f| {
                // The chain that an index ends runs only through field bases, method receivers and
                // indexed bases; any other expression inside it is an ordinary read.
                f.indexed |= is_mut_value;
                f.indexed &= matches!(
                    e.kind,
                    ExprKind::Field { .. } | ExprKind::MethodCall { .. } | ExprKind::Index { .. }
                );
                // The chain of a write runs only through field bases and indexed bases.
                if !matches!(e.kind, ExprKind::Field { .. } | ExprKind::Index { .. }) {
                    f.write_chain = None;
                }
            },
            |c| {
                // Deep expressions nest up to the parser's limit, so grow the stack before the
                // dispatch.
                let checked = ensure_stack(|| c.expr_kind(e, expected, use_));
                if let Some(mark) = close_mark {
                    c.table.close_held(mark);
                }
                checked
            },
        );
        match &mut checked {
            Ok(expr) => expr.ty = self.resolved(expr.ty),
            Err(poisoned) => {
                if let Some(ty) = &mut poisoned.ty {
                    *ty = self.resolved(*ty);
                }
            }
        }
        if expected == Expectation::Poisoned
            && let Some(ty) = type_of(&checked)
        {
            self.table.poison_any(ty);
        }
        checked
    }

    /// Whether `e` is an integer literal, or `+ - * / %` and unary `-` over such operands only
    /// (spec rule 2). The answer for each operator is kept in `body.memos.int_literals`, so the
    /// nested operators of a chain walk their operands once, not once for each level.
    pub(super) fn int_literal(&mut self, e: &ast::Expr) -> bool {
        let (op, lhs, rhs) = match &e.kind {
            ExprKind::Int { .. } => return true,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => (None, &**operand, None),
            ExprKind::Binary { op, lhs, rhs, .. } => (Some(*op), &**lhs, Some(&**rhs)),
            _ => return false,
        };
        if let Some(&known) = self.body.memos.int_literals.get(&e.span) {
            return known;
        }
        #[cfg(test)]
        super::INT_LITERAL_STEPS.set(super::INT_LITERAL_STEPS.get() + 1);
        let found = op.is_none_or(|op| operator(op).is_some_and(|(_, ty)| ty == Type::I64))
            && self.int_literal(lhs)
            && rhs.is_none_or(|rhs| self.int_literal(rhs));
        self.body.memos.int_literals.insert(e.span, found);
        found
    }

    /// Formats an integer literal's text as written, prepending `-` when `negative` is set.
    pub(super) fn literal_text(&self, literal: Span, negative: Option<Span>) -> String {
        let digits = self.source.text(literal);
        if negative.is_some() {
            format!("-{digits}")
        } else {
            digits.to_string()
        }
    }

    /// Reports E0009 for an integer literal that no integer type holds.
    pub(super) fn report_integer_too_large(
        &mut self,
        at: Span,
        literal: Span,
        negative: Option<Span>,
        float_expected: Option<FloatType>,
    ) -> Reported {
        let digits = self.source.text(literal);
        let text = self.literal_text(literal, negative);
        let float_help = float_expected.is_some_and(|float| {
            let is_decimal = digits.bytes().all(|b| b.is_ascii_digit() || b == b'_');
            if !is_decimal {
                return false;
            }
            let clean = lexer::without_separators(digits);
            let candidate = format!("{clean}.0");
            match float {
                FloatType::F32 => candidate.parse::<f32>().is_ok_and(f32::is_finite),
                FloatType::F64 => candidate.parse::<f64>().is_ok_and(f64::is_finite),
            }
        });
        self.error(DiagnosticKind::IntegerTooLarge {
            text,
            at,
            negative: negative.is_some(),
            float_help,
        })
    }

    /// The integer literal `magnitude` at `at`, whose digits token is `literal` and optional `-`
    /// is `negative`, typed by `expected`.
    fn integer(
        &mut self,
        at: Span,
        magnitude: Option<u64>,
        literal: Span,
        negative: Option<Span>,
        expected: Expectation,
    ) -> Checked {
        let ty_for_help = expected.ty().map(|ty| self.one_layer(ty).unwrap_or(ty));
        let Some(value) = ast::signed_int(magnitude, negative) else {
            let float_expected = ty_for_help.and_then(Type::float_type);
            let reported = self.report_integer_too_large(at, literal, negative, float_expected);
            return Err(Poisoned {
                ty: ty_for_help,
                ..mismatch_poison(reported)
            });
        };
        // A member's literal is an `Int` variable: its fit waits for the type that the join gives.
        // So is the whole value of a `let` without a type, or a literal under an open variable.
        if matches!(expected, Expectation::Member)
            || (expected == Expectation::None && self.open_let_value(at))
            || expected.ty().is_some_and(|want| self.bare_variable(want))
        {
            let ty = self.int_variable(LiteralCheck {
                span: at,
                literal,
                value,
                negative,
            });
            return Ok(tir::Expr::new(tir::ExprKind::Int(value), ty, at));
        }
        let ty = self.literal_type(expected.ty());
        if let Some(float) = ty.float_type() {
            #[expect(
                clippy::cast_precision_loss,
                reason = "the cast produces the float literal or the nearest value for E0104"
            )]
            let x = match float {
                FloatType::F32 => f64::from(value as f32),
                FloatType::F64 => value as f64,
            };
            if !float.holds_value_exactly(value) {
                let mag = value.unsigned_abs();
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "the nearest float value is what the diagnostic prints"
                )]
                let nearest = match float {
                    FloatType::F32 => format!("{:?}", mag as f32),
                    FloatType::F64 => format!("{:?}", mag as f64),
                };
                let reported = self.error(DiagnosticKind::NotExactlyF64 {
                    text: self.source.text(literal).to_string(),
                    nearest,
                    ty: float.name(),
                    at: literal,
                });
                return Err(Poisoned {
                    ty: Some(ty),
                    ..mismatch_poison(reported)
                });
            }
            return Ok(tir::Expr::new(tir::ExprKind::Float(x), ty, at));
        }
        if let Some(int) = ty.int_type() {
            if negative.is_some() && !int.is_signed() {
                let reported = self.diagnostics.error(DiagnosticKind::NegatedU8 {
                    ty: int.name(),
                    max: int.max(),
                    at,
                    help: NegatedHelp::Range,
                    use_at: None,
                });
                return Err(Poisoned {
                    ty: Some(ty),
                    ..mismatch_poison(reported)
                });
            }
            if !int.contains(value) {
                let extra_help = Self::integer_fit_help(
                    self.source.text(literal),
                    int,
                    value,
                    negative.is_some(),
                    false,
                );
                let reported = self.diagnostics.error(DiagnosticKind::IntegerDoesNotFit {
                    text: self.literal_text(literal, negative),
                    ty: int.name(),
                    min: int.min(),
                    max: int.max(),
                    signed: int.is_signed(),
                    at,
                    use_at: None,
                    extra_help,
                });
                return Err(Poisoned {
                    ty: Some(ty),
                    ..mismatch_poison(reported)
                });
            }
        }
        Ok(tir::Expr::new(tir::ExprKind::Int(value), ty, at))
    }

    /// Extra E0040 help for literals above `i64::MAX` or narrow signed prefixed literals.
    pub(super) fn integer_fit_help(
        digits: &str,
        int: IntType,
        value: i128,
        negative: bool,
        in_pattern: bool,
    ) -> Option<IntegerFitHelp> {
        if int == IntType::I64 && value > int.max() {
            return Some(IntegerFitHelp::U64Holds);
        }
        let is_prefixed =
            digits.starts_with("0x") || digits.starts_with("0b") || digits.starts_with("0o");
        if int.is_signed() && !negative && is_prefixed && value < (1_i128 << (int.bytes() * 8)) {
            return Some(if in_pattern {
                IntegerFitHelp::PatternValue(value - (1_i128 << (int.bytes() * 8)))
            } else {
                IntegerFitHelp::Wrapping
            });
        }
        None
    }

    /// A new `Int` variable, made at the literal of `check`, whose fit waits for its type.
    pub(super) fn int_variable(&mut self, check: LiteralCheck) -> Type {
        #[cfg(test)]
        INT_VARIABLES.set(INT_VARIABLES.get() + 1);
        let ty = self.table.fresh(Kind::Int, check.span);
        self.table.literal(ty, check);
        ty
    }

    /// Checks a float literal against `expected`: open `Kind::Float` in member, open `let`, or
    /// bare variable contexts; otherwise single-rounded `f32` or `f64`.
    fn float_literal(&mut self, span: Span, lit: lexer::Float, expected: Expectation) -> Checked {
        if matches!(expected, Expectation::Member)
            || (expected == Expectation::None && self.open_let_value(span))
            || expected.ty().is_some_and(|want| self.bare_variable(want))
        {
            let var = self.table.fresh(Kind::Float, span);
            self.table.float_literal(var, span, lit.f32);
            return Ok(tir::Expr::new(tir::ExprKind::Float(lit.f64), var, span));
        }
        match expected
            .ty()
            .map(|ty| self.one_layer(ty).unwrap_or(ty))
            .and_then(Type::float_type)
        {
            Some(FloatType::F32) => {
                if !lit.f32.is_finite() {
                    let reported = self.error(DiagnosticKind::FloatOutOfRange {
                        ty: "f32",
                        at: span,
                        use_at: None,
                    });
                    return Err(Poisoned {
                        ty: Some(Type::F32),
                        ..mismatch_poison(reported)
                    });
                }
                Ok(tir::Expr::new(
                    tir::ExprKind::Float(f64::from(lit.f32)),
                    Type::F32,
                    span,
                ))
            }
            Some(FloatType::F64) | None => Ok(tir::Expr::new(
                tir::ExprKind::Float(lit.f64),
                Type::F64,
                span,
            )),
        }
    }

    /// `expr` for each kind of expression. `expected` is `use_.expectation()`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per node kind, so the dispatch reads in one place"
    )]
    fn expr_kind(&mut self, e: &ast::Expr, expected: Expectation, use_: Use) -> Checked {
        let node = |kind, ty| Ok(tir::Expr::new(kind, ty, e.span));
        match &e.kind {
            ExprKind::Int {
                magnitude,
                literal,
                negative,
            } => self.integer(e.span, *magnitude, *literal, *negative, expected),
            ExprKind::Float(lit) => self.float_literal(e.span, *lit, expected),
            ExprKind::Bool(b) => node(tir::ExprKind::Bool(*b), Type::BOOL),
            ExprKind::Char(c) => node(tir::ExprKind::Char(*c), Type::CHAR),
            ExprKind::Byte(b) => node(tir::ExprKind::Int(i128::from(*b)), Type::U8),
            ExprKind::ByteStr(bs) => node(
                tir::ExprKind::ByteStr(Arc::clone(bs)),
                Type::array(Type::U8),
            ),
            ExprKind::Str(s) => node(tir::ExprKind::Str(Arc::from(s.as_str())), Type::STRING),
            ExprKind::Interpolate(parts) => self.interpolate(e.span, parts),
            ExprKind::ArrayLit(elements) => self.array_lit(e.span, elements, expected),
            ExprKind::ArrayFill { value, len } => self.array_fill(e.span, value, len, expected),
            ExprKind::Index { base, index } => self.index(e.span, base, index),
            ExprKind::Range(range) => {
                if let (Some(start), Some(end)) = (&range.start, &range.end) {
                    self.range_value(e.span, range, start, end)
                } else {
                    let d = Self::range_outside(range, RangePlace::Elsewhere);
                    let reported = self.diagnostics.error(d);
                    // Only the diagnostics of the bounds matter. A bound can hold a `break` that
                    // uses a label.
                    for bound in [&range.start, &range.end].into_iter().flatten() {
                        drop(self.expr(bound, Expectation::Poisoned));
                    }
                    Err(Poisoned::untyped(reported))
                }
            }
            ExprKind::NoneLit => self.none(e.span, expected),
            ExprKind::DotVariant { dot, name, args } => {
                self.dot_variant(e.span, *dot, name, args.as_ref(), expected)
            }
            ExprKind::Name(name) => self.name(e.span, *name, &[], use_),
            ExprKind::Call {
                callee,
                types,
                angles,
                args,
            } => {
                self.stamp_marked(args);
                if let Some(value) = self.named_args(callee, types, *angles, true) {
                    self.stray(args);
                    return Err(value);
                }
                let site = Site {
                    name: callee,
                    written: types,
                    angles: *angles,
                    parens: None,
                    expected,
                };
                let checked = self.call(e.span, site, args);
                self.misread_unless_checked(e.span, types, &checked);
                checked
            }
            ExprKind::Applied {
                name,
                types,
                angles,
            } => {
                if let Some(value) = self.named_args(name, types, *angles, false) {
                    return Err(value);
                }
                let reported = self.diagnostics.mark();
                let checked = self.name(name.span, name.name, types, Use::Read(Expectation::None));
                // The type arguments follow the name, so `Holder.W<i64>` followed by `.` does not
                // parse: the fix of a bare variant would break the syntax.
                self.diagnostics
                    .strip_fixes_since(reported, Code::BareVariant);
                checked
            }
            ExprKind::Todo { keyword, args } => self.todo(e.span, *keyword, args),
            ExprKind::SelfValue => {
                if let Some((local, ty)) = self.resolve_capture_self(e.span) {
                    node(tir::ExprKind::Local(local), ty)
                } else {
                    match self.body.types.self_type {
                        SelfType::Known(ty) => node(tir::ExprKind::Local(tir::LocalId(0)), ty),
                        SelfType::Failed => {
                            Err(Poisoned::untyped(self.proof(e.span))) // proof: declaration
                        }
                        SelfType::Absent => {
                            let d = DiagnosticKind::SelfOutsideMethod { at: e.span };
                            Err(Poisoned::untyped(self.diagnostics.error(d)))
                        }
                    }
                }
            }
            ExprKind::Field { base, name, safe } => {
                if !safe
                    && let Some(checked) =
                        self.type_path(e.span, base, name, None, (expected, false))
                {
                    return checked;
                }
                self.member(e.span, *safe, base, name, |c, checked| {
                    c.field(e.span, checked, base, name)
                })
            }
            ExprKind::MethodCall {
                receiver,
                method,
                types,
                angles,
                args,
                parens,
                safe,
            } => {
                self.stamp_marked(args);
                let site = Site {
                    name: method,
                    written: types,
                    angles: *angles,
                    parens: Some(*parens),
                    expected,
                };
                // `report_unbound` reads it: the result of a safe call is optional.
                let checked = self.with_expr_flags(
                    |f| {
                        if *safe {
                            f.safe_call = Some(e.span);
                        }
                    },
                    |c| c.method_expr(e.span, *safe, receiver, site, args, *parens),
                );
                self.misread_unless_checked(e.span, types, &checked);
                checked
            }
            ExprKind::Coalesce { lhs, rhs, .. } => self.coalesce(e.span, (lhs, rhs), expected),
            ExprKind::Unary { op, operand } => {
                let (want, (operand, mismatched)) = match op {
                    UnaryOp::Neg => self.negated(e.span, operand, expected)?,
                    UnaryOp::BitNot => self.bit_not(e.span, operand, expected)?,
                    UnaryOp::Not => {
                        let checked = self.logical_not_operand(operand, expected);
                        (Type::BOOL, checked)
                    }
                };
                // The operand of `-` or `~` decides its type; a failed one gives no type.
                if let Err(failed) = &operand
                    && matches!(op, UnaryOp::Neg | UnaryOp::BitNot)
                    && failed.ty.is_none()
                {
                    return Err(Poisoned::untyped(failed.reported()));
                }
                typed(
                    e.span,
                    want,
                    mismatched,
                    operand
                        .map_err(|failed| failed.reported())
                        .map(|operand| match operand.kind {
                            // `-1.5` is one literal when already settled; keep open floats unfrozen
                            // so `float_literals` rewrites the inner literal at `operand.span`.
                            tir::ExprKind::Float(x) if !operand.ty.holds_infer() => {
                                let val = if operand.ty == Type::F32
                                    && let Some(f32_val) = self.table.open_f32(operand.span)
                                {
                                    f64::from(-f32_val)
                                } else {
                                    -x
                                };
                                tir::ExprKind::Float(val)
                            }
                            // An integer literal that the context types as a float is one too, as
                            // the write-back makes it (see `float_literals`).
                            #[expect(
                                clippy::cast_precision_loss,
                                reason = "E0104 has checked that the literal is exact"
                            )]
                            tir::ExprKind::Int(x) if *op == UnaryOp::Neg => {
                                match operand.ty.float_type() {
                                    Some(FloatType::F32) => {
                                        tir::ExprKind::Float(f64::from(-(x as f32)))
                                    }
                                    Some(FloatType::F64) => tir::ExprKind::Float(-(x as f64)),
                                    None => tir::ExprKind::Unary {
                                        op: *op,
                                        operand: Box::new(operand),
                                    },
                                }
                            }
                            _ => tir::ExprKind::Unary {
                                op: *op,
                                operand: Box::new(operand),
                            },
                        }),
                )
            }
            ExprKind::Move { operand, .. } => {
                if self.in_closure() {
                    let root = super::place::place_root(operand);
                    let cap_name = match root.kind {
                        ExprKind::Name(name)
                            if self.lookup(name).is_none()
                                && (self.current_capture_binding(name).is_some()
                                    || self.peek_enclosing_binding(name).is_some()) =>
                        {
                            Some(name.to_string())
                        }
                        ExprKind::SelfValue if self.body.types.self_type.known().is_some() => {
                            Some("self".to_string())
                        }
                        _ => None,
                    };
                    if let Some(name) = cap_name {
                        let reported = self.error(DiagnosticKind::CannotMove {
                            name,
                            at: e.span,
                            cause: crate::diagnostic::CannotMoveCause::Capture,
                        });
                        return Err(Poisoned::untyped(reported));
                    }
                }
                let operand = self.expr(operand, expected)?;
                let ty = operand.ty;
                Ok(tir::Expr::new(
                    tir::ExprKind::Move {
                        operand: Box::new(operand),
                    },
                    ty,
                    e.span,
                ))
            }
            ExprKind::Binary {
                op,
                op_span,
                lhs,
                rhs,
            } => self.binary(e.span, (*op, *op_span), lhs, rhs, expected, (false, None)),
            ExprKind::Compare { operands, ops, .. } => self.compare(e.span, operands, ops),
            ExprKind::If {
                clauses,
                then_block,
                else_block,
            } => self.if_expr(e.span, clauses, then_block, else_block.as_ref(), expected),
            ExprKind::Match {
                keyword,
                scrutinee,
                arms,
                close,
            } => self.match_expr(e.span, *keyword, *close, scrutinee, arms, expected),
            ExprKind::Is {
                scrutinee, pattern, ..
            } => self.is_expr(e.span, scrutinee, pattern),
            ExprKind::Loop {
                label,
                keyword,
                body,
                ..
            } => self.loop_expr(e.span, (*keyword, label.as_ref()), body, expected),
            ExprKind::Return { .. } | ExprKind::Break { .. } | ExprKind::Continue { .. } => {
                failed_jump(self.jump_expr(e))
            }
            ExprKind::Fail { keyword, operand } => self.check_fail(e.span, *keyword, operand),
            ExprKind::Try { question, operand } => self.check_try(e.span, *question, operand),
            ExprKind::Block(block) => {
                let checked = if e.span == block.span {
                    self.block(block, expected)
                } else {
                    let outer_open = self.table_state.open_let_span;
                    let open_let = if outer_open == Some(e.span) {
                        Some(block.span)
                    } else {
                        outer_open
                    };
                    let outer_some = self.body.hints.flags.some_payload;
                    if let Some((s, p)) = outer_some
                        && p == e.span
                    {
                        self.body.hints.flags.some_payload = Some((s, block.span));
                    }
                    let guide = self
                        .pick_guide(e.span)
                        .map(|(ty, allow)| (block.span, ty, allow));
                    let checked = self.with_open_let(open_let, |c| {
                        c.with_pick_guide(guide, |c| c.block(block, expected))
                    });
                    self.body.hints.flags.some_payload = outer_some;
                    checked
                };
                checked.map(|block| {
                    let ty = block.ty;
                    tir::Expr::new(tir::ExprKind::Block(block), ty, e.span)
                })
            }
            ExprKind::Closure(closure) => self.closure(closure, e.span, expected),
        }
    }

    /// A declared user or prelude function named as a value at `span`.
    pub(super) fn func_ref(
        &mut self,
        span: Span,
        func: tir::FuncId,
        expected: Expectation,
    ) -> Checked {
        if let Some(test) = &self.signatures[func.0].facts.test {
            let name = self.signatures[func.0].name.clone();
            let defined = test.attr;
            let reported = self.error(DiagnosticKind::CallToTest {
                name,
                at: span,
                defined,
            });
            return Err(Poisoned::untyped(reported));
        }
        self.record(super::unused_names::Used::Func(func), span);
        self.unused_mut.used_as_value.insert(func);
        // Always run `mono` so prelude `FuncRef` and `CallValue` modes are finalized.
        self.instantiates = true;
        self.deprecated_use(span, super::attribute::DeprecatedDecl::Func(func));
        let sig = &self.signatures[func.0];
        let params: Option<Vec<Type>> = sig.params.iter().copied().collect();
        let (Some(params), Some(ret)) = (params, sig.ret) else {
            return Err(Poisoned::untyped(self.proof(span))); // proof: declaration
        };
        let modes = sig.modes.clone();
        let declared = sig.type_params.clone();
        let bounds = sig.bounds.clone();
        let owner_name = sig.name.clone();
        let allow_add = !sig.span.in_prelude()
            && sig.conformance.is_none()
            && !self.named_for_requirement.contains(&func);
        let (types, param_types, ret_ty) = if declared.is_empty() {
            (tir::TypeArgs::NONE, params, ret)
        } else {
            let vars: Vec<Type> = declared
                .iter()
                .map(|_| self.table.fresh(Kind::Any, span))
                .collect();
            let param_types: Vec<Type> = params.iter().map(|&p| p.subst(&vars)).collect();
            let ret_ty = ret.subst(&vars);
            let mut waits = Vec::new();
            for (i, param_bounds) in bounds.iter().enumerate() {
                let help = self.plain_param_help(param_bounds, declared[i], &owner_name, allow_add);
                let _ = self.check_or_defer_copy(
                    span,
                    vars[i],
                    param_bounds,
                    declared[i],
                    owner_name.clone(),
                    help,
                    None,
                );
                for b in &param_bounds.list {
                    let applied = self.apply_bound(b, &vars);
                    waits.push(super::generic::OpenWait {
                        at: span,
                        on: vars[i],
                        bound: applied,
                        implied: None,
                    });
                }
            }
            self.record_open_waits(waits);
            (tir::TypeArgs::intern(&vars), param_types, ret_ty)
        };
        let fn_ty = Type::function(&param_types, ret_ty, &modes);
        if let Some(want) = expected.ty() {
            let want = self.table.resolve(want);
            let target = match self.one_layer(want) {
                Some(inner) if matches!(inner.kind(), TypeKind::Function(..)) => inner,
                _ => want,
            };
            if let TypeKind::Function(wp, wr, wm) = target.kind()
                && !types.get().is_empty()
                && wp.get().len() == param_types.len()
                && wm == crate::types::ModeList::intern(&modes)
            {
                for (&p, &ep) in param_types.iter().zip(wp.get()) {
                    let _ = self.unify_use(p, ep, span);
                }
                let _ = self.unify_use(ret_ty, wr, span);
            }
        }
        Ok(tir::Expr::new(
            tir::ExprKind::FuncRef { func, types },
            fn_ty,
            span,
        ))
    }

    /// The `return`, `break` or `continue` `e`, of type `never` even when it fails.
    pub(super) fn jump_expr(&mut self, e: &ast::Expr) -> Checked {
        match &e.kind {
            ExprKind::Return { value, .. } => self.return_expr(e.span, value.as_deref()),
            ExprKind::Break { label, value, .. } => {
                self.jump(e.span, "break", label.as_ref(), value.as_deref())
            }
            ExprKind::Continue { label } => self.jump(e.span, "continue", label.as_ref(), None),
            _ => unreachable!("`jump_expr` should be called on a jump"),
        }
    }

    /// A read of `name`: a local, a constant, or an unknown name, which is reported.
    fn name(&mut self, span: Span, name: Symbol, written: &[ast::TypeExpr], use_: Use) -> Checked {
        let quiet = self.body.hints.flags.quiet == Some(span);
        if self.in_closure()
            && self.lookup(name).is_none()
            && let Some((local, ty, _, _)) = self.resolve_capture(name, span, !quiet)
        {
            if let Some(ty) = ty {
                return Ok(tir::Expr::new(
                    tir::ExprKind::Local(local),
                    self.resolve_local(ty),
                    span,
                ));
            }
            return Err(Poisoned::untyped(self.untyped_binding(span)));
        }
        match self.resolve_name(
            name,
            names::Site::value(quiet),
            use_.converted(self.result_id()),
        ) {
            Resolved::Local { local, ty, .. } => {
                if let Some(ty) = ty {
                    return Ok(tir::Expr::new(tir::ExprKind::Local(local), ty, span));
                }
                // `Error`: its diagnostic was recorded where it was bound.
                Err(Poisoned::untyped(self.untyped_binding(span)))
            }
            Resolved::Item(names::ItemId::Function(func)) => {
                self.func_ref(span, func, use_.expectation())
            }
            Resolved::Constant(id) => {
                self.deprecated_use(span, super::attribute::DeprecatedDecl::Const(id, name));
                self.constant_use(id, span)
            }
            // The item's own error is reported.
            Resolved::Poisoned(_, reported) => {
                Err(Poisoned::untyped(self.poison_token(reported, span)))
            }
            Resolved::PreludeVariant => {
                // These variants of the prelude's enums are written without the enum, and
                // `Option` makes no enum for `bare_variant` to find.
                let reported = self.error(DiagnosticKind::VariantForm {
                    path: name.to_string(),
                    payload: true,
                    held: false,
                    at: span,
                });
                Err(Poisoned::untyped(reported))
            }
            _ => match self.bare_variant(name, span) {
                Some((d, variant)) => {
                    let reported = self.diagnostics.error(d);
                    let member = ast::Ident { name, span };
                    let site = Site {
                        name: &member,
                        written,
                        angles: span,
                        parens: None,
                        expected: use_.expectation(),
                    };
                    self.recover_bare_variant(span, variant, &member, None, site, reported)
                }
                None => Err(Poisoned::untyped(self.not_found(name, span))),
            },
        }
    }

    /// Runs `f`, and tells whether it made a `break` or `continue` outside a loop, which has its
    /// own report. Nested blocks leave the flag set, so an enclosing check sees it too.
    pub(super) fn jumps<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> (R, bool) {
        let outer_jump = std::mem::take(&mut self.body.state.invalid_jump);
        let result = f(self);
        let invalid_jump = self.body.state.invalid_jump;
        self.body.state.invalid_jump |= outer_jump;
        (result, invalid_jump)
    }

    /// Where the value at `span` is reported: at the first part of a string literal that is
    /// `never` because of a part, else at `span`. A `unit` value has no such part.
    pub(super) fn never_at(&self, span: Span) -> Span {
        self.body
            .state
            .never_part
            .filter(|&(literal, _)| literal == span)
            .map_or(span, |(_, at)| at)
    }

    /// An expression whose value is used: not `never`, and not `unit` where a value of another
    /// type is expected, nor an `if` without an `else` whose branch has a value.
    pub(super) fn value(&mut self, e: &ast::Expr, expected: Expectation) -> Checked {
        self.value_in(e, expected, false)
    }

    /// `value` of `e` in the position `use_`, which a bare name reads.
    pub(super) fn value_as(&mut self, e: &ast::Expr, use_: Use) -> Checked {
        let checked = read_jump(self.expr_as(e, use_));
        self.value_of(e, checked, use_.expectation(), false)
    }

    /// `value`; `returning` says that `e` is the value of a `return` in a function with no
    /// result. It changes the help of an `if` with no `else`.
    pub(super) fn value_in(
        &mut self,
        e: &ast::Expr,
        expected: Expectation,
        returning: bool,
    ) -> Checked {
        let checked = read_jump(self.expr(e, expected));
        self.value_of(e, checked, expected, returning)
    }

    /// `value_in` for `e`, already checked as `checked` against `expected`.
    pub(super) fn value_of(
        &mut self,
        e: &ast::Expr,
        checked: Checked,
        expected: Expectation,
        returning: bool,
    ) -> Checked {
        if type_of(&checked) == Some(Type::NEVER) {
            let at = self.never_at(e.span);
            return Err(Poisoned::untyped(self.no_value(at, NoValueCause::Never)));
        }
        self.refuse_unwanted(e, checked, expected, returning)
    }

    /// `checked`, the value of `e`, or E0043 when it is a `unit`: the context takes no `unit`, and
    /// has no expected type for `value` to hold `e` to.
    pub(super) fn refuse_unit(&mut self, e: &ast::Expr, checked: Checked) -> Checked {
        if type_of(&checked) == Some(Type::UNIT) {
            let cause = self.no_value_cause(e, checked.as_ref().ok(), (Type::UNIT, None), false);
            return Err(Poisoned::untyped(self.no_value(e.span, cause)));
        }
        checked
    }

    /// `checked`, the value of `e` in a context that expects `expected`, or E0043 when the context
    /// cannot take it (see `missing_value`). `returning` is as for `value_in`.
    pub(super) fn refuse_unwanted(
        &mut self,
        e: &ast::Expr,
        checked: Checked,
        expected: Expectation,
        returning: bool,
    ) -> Checked {
        match self.missing_value(e, &checked, expected, returning) {
            Some((at, cause)) => Err(Poisoned::untyped(self.no_value(at, cause))),
            None => checked,
        }
    }

    /// Where `checked`, the value of `e` in a context that expects `expected`, has no value that
    /// the context can take, and why. It is a valueless `if` at its tail (see `valueless`), or a
    /// `unit` where another type is expected. `returning` is as for `value_in`.
    pub(super) fn missing_value(
        &self,
        e: &ast::Expr,
        checked: &Checked,
        expected: Expectation,
        returning: bool,
    ) -> Option<(Span, NoValueCause)> {
        if let Some((at, if_let)) = self.valueless_value(checked) {
            return Some((at, NoValueCause::NoElse { if_let, returning }));
        }
        // An open `Any` variable takes the `unit`, as a type parameter does (`unit` is a value).
        // A `unit` is the success of a `unit | E`, as a plain value is the success of a result.
        let unwanted = type_of(checked) == Some(Type::UNIT)
            && expected.ty().is_some_and(|want| {
                let want = self.table.default_open(want);
                !takes_unit(want)
                    && !open_any(want)
                    && self
                        .one_layer(want)
                        .is_none_or(|ok| !takes_unit(ok) && !open_any(ok))
            });
        unwanted.then(|| {
            let value = checked.as_ref().ok();
            let cause = self.no_value_cause(e, value, (Type::UNIT, expected.ty()), returning);
            (e.span, cause)
        })
    }

    /// `missing_value` for the argument of `dbg`: checks for a valueless `if` without descending
    /// into already-checked nested `Dbg` nodes.
    pub(super) fn missing_dbg_value(&self, checked: &Checked) -> Option<(Span, NoValueCause)> {
        self.valueless_value(checked)
            .map(|(at, if_let)| (at, no_else(if_let)))
    }

    /// E0043 at the valueless `if` that gives the value of `checked`, a nested join whose type its
    /// outer join has settled (see `valueless`). Then `checked` is poisoned.
    pub(super) fn refuse_settled_valueless(&mut self, checked: &mut Checked) -> Option<Reported> {
        let e = checked.as_ref().ok()?;
        let (at, if_let) = self.valueless(e)?;
        let reported = self.no_value(at, no_else(if_let));
        *checked = Err(Poisoned::untyped(reported));
        Some(reported)
    }

    /// `checked`, or E0043 at the valueless `if` that gives its value (see `valueless`).
    pub(super) fn refuse_valueless(&mut self, checked: Checked) -> Checked {
        match self.valueless_value(&checked) {
            Some((at, if_let)) => Err(Poisoned::untyped(self.no_value(at, no_else(if_let)))),
            None => checked,
        }
    }

    /// Reports a value that is `unit` or `never`, used at `at`; `cause` says which (see
    /// `no_value_cause`).
    pub(super) fn no_value(&mut self, at: Span, cause: NoValueCause) -> Reported {
        self.error(DiagnosticKind::NoValue { at, cause })
    }

    /// Why `e`, whose checked form is `value`, has no value: an `if` or an `if let` that has no
    /// `else` at the end of its chain, or a call. A value of type `never` never finishes. `value`
    /// shows the callee, through the `mut` arguments of the call. `dbg` returns its argument, so
    /// the cause of `dbg(x)` is the cause of `x`.
    pub(super) fn no_value_cause(
        &self,
        e: &ast::Expr,
        value: Option<&tir::Expr>,
        (ty, want): (Type, Option<Type>),
        returning: bool,
    ) -> NoValueCause {
        if ty == Type::NEVER {
            return NoValueCause::Never;
        }
        if ty != Type::UNIT {
            return NoValueCause::Plain;
        }
        let name = match &e.kind {
            ExprKind::If { .. } => {
                // A branch with no value of its own gives the `if` the value `unit`. Where an
                // optional is wanted, an `if` without an `else` has no value (see `unlifted`).
                let optional =
                    want.is_some_and(|want| matches!(want.kind(), TypeKind::Optional(_)));
                return match missing_else(e) {
                    Some(if_let)
                        if !optional
                            && value.is_some_and(|value| self.valueless(value).is_none()) =>
                    {
                        NoValueCause::UnitIf {
                            if_let,
                            want: want.map(|want| self.type_name(want)),
                        }
                    }
                    Some(if_let) => NoValueCause::NoElse { if_let, returning },
                    None => NoValueCause::Plain,
                };
            }
            ExprKind::Call { callee, args, .. } if callee.name.as_str() == "dbg" => {
                if let [arg] = args.as_slice() {
                    let operand = value.and_then(|value| match &value.kind {
                        tir::ExprKind::Dbg { operand, .. } => Some(&**operand),
                        _ => None,
                    });
                    return self.no_value_cause(&arg.value, operand, (ty, want), returning);
                }
                callee
            }
            ExprKind::Call { callee, .. } => callee,
            ExprKind::MethodCall { method, .. } => method,
            _ => return NoValueCause::Plain,
        };
        let func = value
            .and_then(callee)
            .filter(|func| !self.signatures[func.0].span.in_prelude());
        NoValueCause::Call {
            name: name.name.to_string(),
            declared: func.map(|func| match self.written_ret(func) {
                Some((at, shown)) => (at, Some(shown)),
                None => (self.signatures[func.0].span, None),
            }),
        }
    }

    /// `e`, a `T`, wrapped to `want`, its optional or its result (see `wrap_payload`). A `unit`
    /// whose value an `if` without an `else` gives has no value to wrap: E0043 at that `if` (see
    /// `no_lift`), unless no code uses the value of the join being settled (see
    /// `ExprFlags::dropped_join`).
    pub(super) fn lift(&mut self, e: tir::Expr, want: Type) -> Checked {
        match self
            .no_lift(&e, want)
            .filter(|_| !self.body.hints.flags.dropped_join)
        {
            Some((at, if_let)) => Err(Poisoned::typed(want, self.no_value(at, no_else(if_let)))),
            None => Ok(self.wrap_payload(e, want)),
        }
    }

    /// `lift` for the value of `block`, a branch or a body. A block with no value gets a `unit`
    /// at `span` (see `wrap_block`).
    pub(super) fn lift_block(&mut self, block: &mut CheckedBlock, want: Type, span: Span) {
        let at = (block.as_ref().ok())
            .and_then(|block| block.value.as_deref())
            .and_then(|value| self.no_lift(value, want));
        match at {
            Some((at, if_let)) => {
                *block = Err(Poisoned::typed(want, self.no_value(at, no_else(if_let))));
            }
            None => self.wrap_block(block, want, span),
        }
    }

    /// A value of type `want`; `Poisoned` is `Error`, which every type matches. A `T` where
    /// `want` is a `T?` is wrapped.
    pub(super) fn expect(&mut self, e: &ast::Expr, want: Expectation) -> Checked {
        self.operand(e, want).0
    }

    /// Checks the operand of unary `!`, emitting tailored `E0032` label and help for integers.
    fn logical_not_operand(
        &mut self,
        operand: &ast::Expr,
        expected: Expectation,
    ) -> (Checked, bool) {
        let close_mark = self.table.enter_close();
        let checked = self.value(operand, Expectation::Required(Type::BOOL, Origin::None));
        if let Some(got) = type_of(&checked)
            .map(|ty| self.table.default_open(ty))
            .filter(|ty| ty.is_int())
        {
            if let Some(open) = type_of(&checked) {
                self.table.poison(open);
            }
            let expected_ty = expected.ty().map(|ty| self.table.default_open(ty));
            let help = if expected_ty == Some(Type::BOOL) {
                Some(match self.source.quote(operand.span) {
                    Some(quoted) => format!("to test for zero, write `{quoted} == 0`"),
                    None => "to test for zero, compare with `0`".to_string(),
                })
            } else if expected_ty.is_none() || expected_ty == Some(got) {
                Some(match self.source.quote(operand.span) {
                    Some(quoted) => {
                        format!("use `~` to invert the bits of an integer: `~{quoted}`")
                    }
                    None => "use `~` to invert the bits of an integer".to_string(),
                })
            } else {
                None
            };
            let reported = self.error(DiagnosticKind::Mismatch {
                want: Expected::Types(vec!["bool".to_string()]),
                got: self.type_name(got),
                at: operand.span,
                origin: Some(crate::diagnostic::MismatchOrigin::LogicalNot { help }),
                fix: None,
                optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            });
            self.table.close_held(close_mark);
            return (Err(Poisoned::untyped(reported)), true);
        }
        let settled = self.settled(
            operand,
            checked,
            Expectation::Required(Type::BOOL, Origin::None),
        );
        self.table.close_held(close_mark);
        settled
    }

    /// `expect`, and whether it reported a mismatch. A mismatch is the failure of the rule
    /// that wants `want`, so that rule's expression is `Error`.
    pub(super) fn operand(&mut self, e: &ast::Expr, want: Expectation) -> (Checked, bool) {
        let close_mark = (want != Expectation::Member).then(|| self.table.enter_close());
        let checked = self.value(e, want);
        let settled = self.settled(e, checked, want);
        if let Some(mark) = close_mark {
            self.table.close_held(mark);
        }
        settled
    }

    /// `operand` for `e`, already checked against `want`'s expectation.
    pub(super) fn settled(
        &mut self,
        e: &ast::Expr,
        checked: Checked,
        want: Expectation,
    ) -> (Checked, bool) {
        // `want` was rejected inside `e`, which `close` cannot tell from an `Error` operand.
        if matches!(checked, Err(Poisoned { mismatch: true, .. })) {
            return (checked, true);
        }
        self.close(e, checked, want)
    }

    /// Meets `checked`, the value of `e`, to `expected`, its context (see `settled`). A member
    /// keeps its variables open. A required type takes a value (or a typed failure) through the
    /// steps of `conversion`. Else it converts to an `any` type or reports a mismatch that names
    /// where `expected` came from. A value with no type to meet shows each `Int` as `i64`, and an
    /// open `Any` is E0050 at its first source. Each variable of a report is poisoned.
    #[expect(
        clippy::too_many_lines,
        reason = "meets a checked value against its expectation and reports mismatches in one place"
    )]
    pub(super) fn close(
        &mut self,
        e: &ast::Expr,
        checked: Checked,
        expected: Expectation,
    ) -> (Checked, bool) {
        if expected == Expectation::Member {
            return (checked, false);
        }
        let expected = self.resolve_expectation(expected);
        let write_target = self.active_write_target(e.span);
        let use_span = write_target.map_or(e.span, |target| target.value_span);
        let close_mark = self.table.enter_close();
        let closed = 'closed: {
            let checked = match (checked, expected) {
                (checked, Expectation::None | Expectation::Poisoned) => {
                    break 'closed (self.close_open(checked, expected), false);
                }
                (Ok(value), Expectation::Required(want, _)) if value.ty != want => {
                    match self.conversion_at(value.ty, want, use_span) {
                        Some(steps) => break 'closed (self.apply(value, &steps), false),
                        None => Ok(value),
                    }
                }
                (Err(failed), Expectation::Required(want, _))
                    if let Some(got) = failed.ty
                        && got != want =>
                {
                    let got = self.resolved(got);
                    match self.conversion_at(got, want, use_span) {
                        Some(steps) => {
                            let resolved_got = self.resolved(got);
                            for &step in &steps {
                                if let Conversion::ToAny(target) = step {
                                    self.converted_to_any(e.span, resolved_got, target);
                                }
                            }
                            break 'closed (
                                Err(Poisoned::typed(self.resolved(want), failed.reported())),
                                false,
                            );
                        }
                        None => Err(failed),
                    }
                }
                (checked, _) => checked,
            };
            let found = type_of(&checked);
            let raw_got = checked.as_ref().ok().and_then(|v| self.raw_expr_type(v));
            let (want, origin) = (expected.ty(), expected.origin());
            let (checked, reported) = 'meet: {
                if let (Some(want), Some(got)) = (want, found)
                    && want != got
                {
                    if let Ok(done) = self.any_conversion(e.span, checked, want, got, origin) {
                        break 'meet done;
                    }
                    if let Some(reported) = self.try_report_write_use_conflict(
                        use_span,
                        write_target,
                        raw_got,
                        got,
                        want,
                    ) {
                        break 'meet (Err(Poisoned::untyped(reported)), true);
                    }
                    // The report shows each open part of `got` that `want` knows (`shown_against`).
                    let shown = self.shown_against(got, want);
                    let d = self.mismatch(e.span, Some(e), want, shown, origin);
                    break 'meet (Err(Poisoned::untyped(self.diagnostics.error(d))), true);
                }
                if checked.is_err()
                    && found.is_none()
                    && let Some(want) = want
                    && want.holds_infer()
                {
                    self.table.poison(want);
                }
                // A generic call that cannot meet `want` is reported with the type it found, as a
                // concrete call is with its type.
                if let Some(want) = want
                    && let Some(found) = self.misfit_type(&checked).filter(|&found| found != want)
                {
                    if let Some(reported) = self.try_report_write_use_conflict(
                        use_span,
                        write_target,
                        None,
                        found,
                        want,
                    ) {
                        self.settle_misfit(&checked);
                        break 'meet (Err(Poisoned::untyped(reported)), true);
                    }
                    let found = self.shown_against(found, want);
                    let d = self.mismatch(e.span, Some(e), want, found, origin);
                    let reported = self.diagnostics.error(d);
                    self.settle_misfit(&checked);
                    break 'meet (Err(Poisoned::untyped(reported)), true);
                }
                (checked, false)
            };
            if reported {
                if let Some(found) = found
                    && !self.table.reported_open(found)
                {
                    self.table.poison(found);
                }
                if let Some(want) = want {
                    self.table.poison_any(want);
                }
            }
            (checked, reported)
        };
        self.table.close_held(close_mark);
        closed
    }

    /// `close` with no type to meet: the type of `checked` with each open `Int` as `i64`, or
    /// E0050 at the first source of each open `Any`. A call in it that waits with a held conflict
    /// reports that conflict in place of E0050. A failed context reports none: its own
    /// report covers it. A value that it leaves open fails with no type, as a `None` does there.
    pub(super) fn close_open(&mut self, checked: Checked, expected: Expectation) -> Checked {
        let Ok(value) = &checked else {
            return checked;
        };
        let within = value.span;
        self.close_open_in(checked, within, expected)
    }

    /// `close_open`, where the calls that wait inside `within` report their open parameters.
    pub(super) fn close_open_in(
        &mut self,
        checked: Checked,
        within: Span,
        expected: Expectation,
    ) -> Checked {
        let Ok(mut value) = checked else {
            return checked;
        };
        if !value.ty.holds_infer() {
            return Ok(value);
        }
        // A call that waits with a held conflict reports it, in place of E0050.
        if let Some(reported) = self.held_conflict_in(&mut value) {
            return Err(Poisoned::untyped(reported));
        }
        // A call that waits with a parameter left open reports it, in place of the `None` that
        // stands for the parameter.
        let waited = (expected != Expectation::Poisoned)
            .then(|| self.open_waits(value.ty, within))
            .flatten();
        let unsettled = self.table.unsettled_non_local(value.ty);
        if expected == Expectation::Poisoned {
            self.table.poison_any(value.ty);
            value.ty = self.table.default_non_local(value.ty);
            if !unsettled.is_empty() || self.table.holds_non_local(value.ty) {
                return Err(Poisoned::untyped(self.poisoned_context(value.span)));
            }
            return Ok(value);
        }
        let mut first = waited;
        for unsettled in unsettled {
            let reported = self.report_unsettled(unsettled);
            first.get_or_insert(reported);
        }
        if let Some(reported) = first {
            return Err(Poisoned::untyped(reported));
        }
        value.ty = self.table.default_non_local(value.ty);
        Ok(value)
    }

    /// A `None`, of the optional type `expected`.
    pub(super) fn none(&mut self, span: Span, expected: Expectation) -> Checked {
        let kind = match expected {
            // A member's `None` or an untyped `let`'s `None` is an `Any?`: a join or later use
            // gives its payload.
            Expectation::Member => {
                let ty = Type::optional(self.table.fresh_literal(Literal::None, span));
                return Ok(tir::Expr::new(tir::ExprKind::None, ty, span));
            }
            Expectation::None if self.open_let_value(span) => {
                let ty = Type::optional(self.table.fresh_literal(Literal::None, span));
                return Ok(tir::Expr::new(tir::ExprKind::None, ty, span));
            }
            Expectation::Poisoned => return Err(Poisoned::untyped(self.poisoned_context(span))),
            Expectation::Required(ty, _) if matches!(ty.kind(), TypeKind::Optional(_)) => {
                return Ok(tir::Expr::new(tir::ExprKind::None, ty, span));
            }
            // A `None` is the success of a `T? | E`: one wrapper, `Ok`.
            Expectation::Required(ty, _)
                if let Some(ok) = self.one_layer(ty)
                    && matches!(ok.kind(), TypeKind::Optional(_)) =>
            {
                let none = tir::Expr::new(tir::ExprKind::None, ok, span);
                return Ok(self.wrap_payload(none, ty));
            }
            Expectation::Required(ty, _)
                if self.table.is_open_any(self.one_layer(ty).unwrap_or(ty)) =>
            {
                let ty = Type::optional(self.table.fresh_literal(Literal::None, span));
                return Ok(tir::Expr::new(tir::ExprKind::None, ty, span));
            }
            Expectation::Required(ty, _) => DiagnosticKind::Mismatch {
                want: Expected::Types(vec![self.want_name(span, self.table.default_open(ty))]),
                got: "None".to_string(),
                at: span,
                origin: self.origin_fact(expected.origin()),
                fix: None,
                optional_unwrap: crate::diagnostic::OptionalUnwrap::None,
                layers: false,
                same_iterator_name: false,
            },
            Expectation::None => {
                return Err(Poisoned::untyped(
                    self.report_uninferred(Literal::None, span),
                ));
            }
        };
        Err(mismatch_poison(self.diagnostics.error(kind)))
    }

    /// Reports E0050 for the `None` or `[]` at `span`.
    pub(super) fn report_uninferred(&mut self, literal: Literal, span: Span) -> Reported {
        let binding = self
            .let_binding(span)
            .or_else(|| self.table_state.let_bindings.get(&span).cloned());
        self.error(DiagnosticKind::CannotInfer {
            literal,
            binding,
            at: span,
        })
    }

    /// Literal form of an untyped `let` initializer (`None` or `[]`), if it is a plain literal.
    pub(super) fn let_literal(init: &ast::Expr) -> Option<Literal> {
        if bare_none(init) {
            Some(Literal::None)
        } else if matches!(&init.kind, ExprKind::ArrayLit(elements) if elements.is_empty()) {
            Some(Literal::EmptyArray)
        } else {
            None
        }
    }

    /// Whether `span` is the whole value of an untyped named `let` or a `unit`-function `return`.
    /// There an open value keeps its variables open for later uses or `unit` unification.
    pub(super) fn open_let_value(&self, span: Span) -> bool {
        self.table_state.open_let_span == Some(span)
    }

    /// What the `let` whose whole initializer is at `span` writes before its type, if any.
    /// Returns the name, after `mut ` when mutable, or `None`.
    pub(super) fn let_binding(&self, span: Span) -> Option<String> {
        let (init, name, mutable, _) = self.body.hints.flags.let_init?;
        (init == span && name.as_str() != "_")
            .then(|| format!("{}{name}", if mutable { "mut " } else { "" }))
    }

    /// The name of a `let` without a type annotation whose whole initializer is at `span`, if any.
    /// A join fix writes its type after this span.
    pub(super) fn let_name(&self, span: Span) -> Option<Span> {
        let (init, name, _, at) = self.body.hints.flags.let_init?;
        at.filter(|_| init == span && name.as_str() != "_")
    }

    /// Whether a comment starts in one of the byte ranges `deleted`. The comment starts are in
    /// source order, so the first one at or after a range's start is the only one to test.
    pub(super) fn comment_in(&self, deleted: &[Range<usize>]) -> bool {
        let comments = self.source.comments;
        let read = |c: &usize| {
            #[cfg(test)]
            super::COMMENT_READS.set(super::COMMENT_READS.get() + 1);
            *c
        };
        deleted.iter().any(|d| {
            let first = comments.partition_point(|c| read(c) < d.start);
            comments.get(first).is_some_and(|c| read(c) < d.end)
        })
    }
}

/// The operator and the type it takes, for all but `==` and `!=`.
pub(super) fn operator(op: ast::BinaryOp) -> Option<(tir::BinaryOp, Type)> {
    Some(match op {
        ast::BinaryOp::Eq
        | ast::BinaryOp::Ne
        | ast::BinaryOp::BitAnd
        | ast::BinaryOp::BitOr
        | ast::BinaryOp::BitXor
        | ast::BinaryOp::Shl
        | ast::BinaryOp::Shr => return None,
        ast::BinaryOp::Add => (tir::BinaryOp::Add, Type::I64),
        ast::BinaryOp::Sub => (tir::BinaryOp::Sub, Type::I64),
        ast::BinaryOp::Mul => (tir::BinaryOp::Mul, Type::I64),
        ast::BinaryOp::Div => (tir::BinaryOp::Div, Type::I64),
        ast::BinaryOp::Rem => (tir::BinaryOp::Rem, Type::I64),
        ast::BinaryOp::And => (tir::BinaryOp::And, Type::BOOL),
        ast::BinaryOp::Or => (tir::BinaryOp::Or, Type::BOOL),
    })
}

impl Checker<'_> {
    /// The type literals take beside a value of type `ty`: the peeled payload when it is a
    /// numeric type, else `i64`.
    pub(super) fn literal_type(&self, ty: Option<Type>) -> Type {
        ty.map(|ty| self.one_layer(ty).unwrap_or(ty))
            .filter(|t| t.is_number())
            .unwrap_or(Type::I64)
    }
}

/// Whether `e` is the empty optional, as `None`, `Option.None`, `Option<T>.None` or `.None`.
pub(super) fn none_literal(e: &ast::Expr) -> bool {
    matches!(e.kind, ExprKind::NoneLit)
        || matches!(&e.kind, ExprKind::DotVariant { name, args: None, .. } if name.name == Symbol::NONE)
        || option_none(e).is_some()
}

/// Whether `e` is the empty optional without a type argument: `None` or `Option.None`.
pub(super) fn bare_none(e: &ast::Expr) -> bool {
    matches!(e.kind, ExprKind::NoneLit) || option_none(e) == Some(false)
}

/// Whether `e` is `Option.None` or `Option<T>.None`, and if so, whether it writes a type
/// argument.
fn option_none(e: &ast::Expr) -> Option<bool> {
    match &e.kind {
        ExprKind::Field {
            base,
            name,
            safe: false,
        } if name.name == Symbol::NONE => option_written(base),
        _ => None,
    }
}

/// Whether `e` is `Option` or `Option<T>`, and if so, whether it writes a type argument. No item
/// can take the name `Option`, so the name alone tells.
pub(super) fn option_written(e: &ast::Expr) -> Option<bool> {
    match &e.kind {
        ExprKind::Name(name) if *name == Symbol::OPTION => Some(false),
        ExprKind::Applied { name, .. } if name.name == Symbol::OPTION => Some(true),
        _ => None,
    }
}

/// A read of `local`, of type `ty`.
pub(super) fn local(local: tir::LocalId, ty: Type, span: Span) -> tir::Expr {
    tir::Expr::new(tir::ExprKind::Local(local), ty, span)
}

/// An `IfSome` over `scrutinee` whose blocks hold only `then` and `other`, of `then`'s type.
pub(super) fn if_some(
    origin: tir::IfSomeOrigin,
    bind: tir::LocalId,
    scrutinee: tir::Expr,
    then: tir::Expr,
    other: Option<tir::Expr>,
    span: Span,
    cover: Option<Box<tir::BranchCover>>,
) -> tir::Expr {
    let ty = then.ty;
    let block = |value: Option<tir::Expr>| tir::Block {
        stmts: Vec::new(),
        value: value.map(Box::new),
        ty,
    };
    let (then_block, else_block) = (block(Some(then)), Some(Box::new(block(other))));
    tir::Expr::new(
        tir::ExprKind::IfSome {
            origin: Box::new(origin),
            bind,
            scrutinee: Box::new(scrutinee),
            then_block,
            else_block,
            cover,
        },
        ty,
        span,
    )
}

impl Checker<'_> {
    /// The single argument of `dbg(x)`, `Some(x)`, `Option.Some(x)`, or an optional alias
    /// `A.Some(x)`, which shares its argument's join.
    pub(super) fn wrapped_arg<'a>(&self, e: &'a ast::Expr) -> Option<&'a ast::Expr> {
        match &e.kind {
            ExprKind::Call { callee, args, .. }
                if callee.name.as_str() == "dbg" || callee.name == Symbol::SOME =>
            {
                match args.as_slice() {
                    [arg] => Some(&arg.value),
                    _ => None,
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                types,
                args,
                safe: false,
                ..
            } if types.is_empty()
                && method.name == Symbol::SOME
                && (option_written(receiver) == Some(false)
                    || matches!(receiver.kind, ExprKind::Name(n) if self.alias_names_option(n))) =>
            {
                match args.as_slice() {
                    [arg] => Some(&arg.value),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `e` holds a join whose leaves the join around it settles. That is an `if` or an
    /// `if let` with an `else`, a `match`, a loop with `break`, or a non-empty array. It can be
    /// `e`, or the value of a block, a `dbg`, or a `Some`. Its type can leave open what its leaves
    /// decide, as `[None, Some(1)]` does.
    /// Walks the same join and wrapper forms as `generic::member_walk` and
    /// `join::{settle_at_span_in, value_positions}`.
    pub(super) fn nested_join(&self, e: &ast::Expr) -> bool {
        ensure_stack(|| {
            if let Some(arg) = self.wrapped_arg(e) {
                return self.nested_join(arg);
            }
            match &e.kind {
                ExprKind::ArrayLit(elements) => !elements.is_empty(),
                ExprKind::ArrayFill { .. }
                | ExprKind::Match { .. }
                | ExprKind::Loop { breaks: true, .. } => true,
                ExprKind::If { else_block, .. } => else_block.is_some(),
                ExprKind::Block(block) => {
                    super::tail(block).is_some_and(|tail| self.nested_join(tail))
                }
                _ => false,
            }
        })
    }
}

/// Whether a context that wants `want` takes a `unit`: it wants `unit` or an optional `unit`, or
/// a hole of a call, which the `unit` binds. A type parameter of the body that is checked is no
/// hole: a `unit` is no value of it.
pub(super) fn takes_unit(want: Type) -> bool {
    match want.kind() {
        TypeKind::Unit | TypeKind::Param(_, HOLE_INDEX | REJECTED_INDEX) => true,
        TypeKind::Optional(payload) => takes_unit(payload),
        _ => false,
    }
}

/// Whether `want`, after `default_open`, is an open `Any` variable or an optional of one.
pub(super) fn open_any(want: Type) -> bool {
    #[cfg(test)]
    super::reached("open_any");
    match want.kind() {
        TypeKind::Infer(_) => true,
        TypeKind::Optional(payload) => open_any(payload),
        _ => false,
    }
}

/// The cause of E0043 at a valueless `if` (see `valueless`); `if_let` says that it is an
/// `if let`.
pub(super) fn no_else(if_let: bool) -> NoValueCause {
    NoValueCause::NoElse {
        if_let,
        returning: false,
    }
}

/// How `without_value` walks a TIR expression: plain value positions, or a `unit` value lifted to
/// `unit?`.
#[derive(Clone, Copy)]
enum ValueWalk {
    Valued,
    Lifted,
}

/// First valueless and unlifted no-`else` `if` spans carried by a `loop`'s `break` values.
#[derive(Clone, Copy, Default)]
pub(super) struct LoopBranches {
    pub(super) valueless: Option<(Span, bool)>,
    pub(super) unlifted: Option<(Span, bool)>,
}

impl LoopBranches {
    fn for_mode(self, mode: ValueWalk) -> Option<(Span, bool)> {
        match mode {
            ValueWalk::Valued => self.valueless,
            ValueWalk::Lifted => self.unlifted,
        }
    }

    pub(super) fn is_empty(self) -> bool {
        self.valueless.is_none() && self.unlifted.is_none()
    }
}

impl Checker<'_> {
    /// `valueless` of `checked`, or the failed valueless `if` it is (see `Poisoned::valueless`).
    fn valueless_value(&self, checked: &Checked) -> Option<(Span, bool)> {
        self.valueless_in(checked, ValueWalk::Valued)
    }

    /// `without_value` of `checked` in `mode`, or `Poisoned::valueless` when `checked` failed.
    fn valueless_in(&self, checked: &Checked, mode: ValueWalk) -> Option<(Span, bool)> {
        checked
            .as_ref()
            .map_or_else(|failed| failed.valueless, |e| without_value(e, mode, self))
    }

    /// The span of the no-`else` `if` whose branch has a value, when `e` gives it through a
    /// block, branch, arm, wrap, loop, or array. Such an `if` has no value. Only `unit`, `unit?`,
    /// or an array can give one. The walk stops at other types, nested `dbg`, and settled `??`.
    /// The second part says whether the `if` is an `if let`. A nested join leaves an inference
    /// variable in its nodes, so each type is read through the table.
    pub(super) fn valueless(&self, e: &tir::Expr) -> Option<(Span, bool)> {
        without_value(e, ValueWalk::Valued, self)
    }

    /// `valueless` of `e`, a `unit` that lifts to `unit?`. There each `if` without an `else` has
    /// no value, whatever its branch has, as for an `i64?`.
    pub(super) fn unlifted(&self, e: &tir::Expr) -> Option<(Span, bool)> {
        without_value(e, ValueWalk::Lifted, self)
    }

    /// Where `e`, a value that `lift` wraps to `want`, has no value to wrap. Lifted to an optional,
    /// it is `unlifted`. Lifted to a result, it is `valueless`: no `None` stands beside the
    /// success, so an `if` without an `else` and with no value in its branch gives a `unit`.
    fn no_lift(&self, e: &tir::Expr, want: Type) -> Option<(Span, bool)> {
        if matches!(want.kind(), TypeKind::Optional(_)) {
            self.unlifted(e)
        } else {
            self.valueless(e)
        }
    }
}

/// The walk of `valueless`; under `ValueWalk::Lifted`, an `if` without an `else` has no value by
/// itself. Under `ValueWalk::Valued`, the walk stops at nested `Dbg` and settled `??` nodes
/// because each checks its own operand or sides. The table of `checker` gives the type of an
/// inference variable. Its body caches array branch status (see `array_branches`) and loop break
/// branches (see `LoopBranches`). Walks the same join and wrapper forms as `generic::member_walk`
/// and `join::{settle_at_span_in, value_positions}`.
#[expect(
    clippy::too_many_lines,
    reason = "exhaustive match over TIR expression kinds in one walk"
)]
fn without_value(e: &tir::Expr, mode: ValueWalk, checker: &Checker<'_>) -> Option<(Span, bool)> {
    let table = &checker.table;
    let lifted = matches!(mode, ValueWalk::Lifted);
    #[cfg(test)]
    super::VALUE_WALK_STEPS.set(super::VALUE_WALK_STEPS.get() + 1);
    // An element is a value of its own: the join of a nested array settles it late. So the walk
    // looks into the elements of an array of any type, unless no `if` is there to find.
    match &e.kind {
        tir::ExprKind::ArrayLit(_) | tir::ExprKind::ArrayFill { .. }
            if matches!(
                checker.body.memos.array_branches.get(&e.span),
                Some(ArrayBranches::Clean | ArrayBranches::Open)
            ) =>
        {
            return None;
        }
        tir::ExprKind::ArrayLit(elements) => {
            return (elements.iter())
                .find_map(|element| without_value(element, ValueWalk::Valued, checker));
        }
        tir::ExprKind::ArrayFill { value, .. } => {
            return without_value(value, ValueWalk::Valued, checker);
        }
        _ => {}
    }
    let ty = table.resolve(e.ty);
    let unit = ty == Type::UNIT;
    if !unit && !optional_unit(ty) && !matches!(ty.kind(), TypeKind::Array(_)) {
        return None;
    }
    // The tail of a `never` block is unreachable, so no code reads its value.
    let tail = |block: &tir::Block| {
        (block.value.as_deref())
            .filter(|_| block.ty != Type::NEVER)
            .and_then(|value| without_value(value, mode, checker))
    };
    // A branch with a value beside no `else`: an `if let` on an enum is a `match` of two arms.
    let has_value =
        |block: &tir::Block| !matches!(table.resolve(block.ty), Type::UNIT | Type::NEVER);
    match &e.kind {
        tir::ExprKind::IfSome { .. }
            if !lifted && checker.body.memos.settled_joins.contains(&e.span) =>
        {
            None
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
            if else_block.is_none() && (lifted || has_value(then_block)) {
                let if_let = if let tir::ExprKind::If { clauses, .. } = &e.kind {
                    clauses.iter().any(tir::CondClause::is_let)
                } else {
                    matches!(e.kind, tir::ExprKind::IfSome { .. })
                };
                return Some((e.span, if_let));
            }
            tail(then_block).or_else(|| else_block.as_deref().and_then(tail))
        }
        tir::ExprKind::Match { arms, .. } => {
            // A made arm is the missing `else` of an `if let` on an enum.
            if arms.iter().any(|arm| arm.made)
                && (lifted || arms.iter().any(|arm| has_value(&arm.body)))
            {
                return Some((e.span, true));
            }
            arms.iter().find_map(|arm| tail(&arm.body))
        }
        tir::ExprKind::Block(block) => tail(block),
        tir::ExprKind::Wrap(inner) => without_value(inner, mode, checker),
        tir::ExprKind::Dbg { operand, .. } if lifted => without_value(operand, mode, checker),
        tir::ExprKind::Loop { .. } => checker
            .body
            .memos
            .loop_branches
            .get(&e.span)
            .and_then(|branches| branches.for_mode(mode)),
        // Each of these gives its own value, which no `if` gives.
        tir::ExprKind::Int(_)
        | tir::ExprKind::Float(_)
        | tir::ExprKind::Bool(_)
        | tir::ExprKind::Char(_)
        | tir::ExprKind::Str(_)
        | tir::ExprKind::ByteStr(_)
        | tir::ExprKind::None
        | tir::ExprKind::Unit
        | tir::ExprKind::Local(_)
        | tir::ExprKind::FuncRef { .. }
        | tir::ExprKind::Closure { .. }
        | tir::ExprKind::Call { .. }
        | tir::ExprKind::CallValue { .. }
        | tir::ExprKind::InterfaceCall { .. }
        | tir::ExprKind::Variant { .. }
        | tir::ExprKind::Struct { .. }
        | tir::ExprKind::StructField { .. }
        | tir::ExprKind::ToAny(_)
        | tir::ExprKind::DynCall { .. }
        | tir::ExprKind::Convert { .. }
        | tir::ExprKind::Print { .. }
        | tir::ExprKind::Dbg { .. }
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
        | tir::ExprKind::Pop { .. }
        | tir::ExprKind::Binary { .. }
        | tir::ExprKind::Interpolate { .. }
        | tir::ExprKind::Concat { .. }
        | tir::ExprKind::Compare { .. }
        | tir::ExprKind::Equal { .. }
        | tir::ExprKind::Break { .. }
        | tir::ExprKind::Continue { .. }
        | tir::ExprKind::Return(_)
        | tir::ExprKind::MutCall { .. }
        | tir::ExprKind::Is { .. } => None,
    }
}

/// Branch status of an array literal or array fill for `without_value` in `Valued` mode.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ArrayBranches {
    /// Every element is branch-free or settled and clean for `Valued`; `without_value` skips it.
    Clean,
    /// An element holds an open branch that no outer join has settled yet. `without_value` skips
    /// it until `settle_at_span_in` updates its status.
    Open,
    /// A settled element still needs `without_value`, either when built or after settlement in
    /// `settle_at_span_in`.
    NeedsWalk,
}

fn block_branches(block: &tir::Block, checker: &Checker<'_>) -> ArrayBranches {
    if block.ty == Type::NEVER {
        ArrayBranches::Clean
    } else {
        (block.value.as_deref()).map_or(ArrayBranches::Clean, |value| checker.array_branches(value))
    }
}

fn no_else_branches<'a>(
    blocks: impl IntoIterator<Item = &'a tir::Block>,
    checker: &Checker<'_>,
) -> ArrayBranches {
    let mut status = ArrayBranches::Clean;
    for block in blocks {
        if !matches!(checker.table.resolve(block.ty), Type::UNIT | Type::NEVER) {
            return ArrayBranches::NeedsWalk;
        }
        status = status.max(block_branches(block, checker));
    }
    status
}

fn joined_branches<'a>(
    raw_ty: Type,
    blocks: impl IntoIterator<Item = &'a tir::Block>,
    checker: &Checker<'_>,
) -> ArrayBranches {
    let ty = checker.table.resolve(raw_ty);
    if ty.holds_infer() {
        ArrayBranches::Open
    } else if ty != Type::UNIT && !optional_unit(ty) && !matches!(ty.kind(), TypeKind::Array(_)) {
        ArrayBranches::Clean
    } else {
        blocks.into_iter().fold(ArrayBranches::Clean, |acc, block| {
            acc.max(block_branches(block, checker))
        })
    }
}

impl Checker<'_> {
    /// Branch status of `e` for `without_value` in `Valued` mode. Reads cached child arrays and
    /// loop branches in constant time so nested arrays stay linear.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over TIR expression kinds in one walk"
    )]
    pub(super) fn array_branches(&self, e: &tir::Expr) -> ArrayBranches {
        ensure_stack(|| {
            #[cfg(test)]
            super::BRANCH_FREE_STEPS.set(super::BRANCH_FREE_STEPS.get() + 1);
            match &e.kind {
                tir::ExprKind::ArrayLit(elements) => self
                    .body
                    .memos
                    .array_branches
                    .get(&e.span)
                    .copied()
                    .unwrap_or_else(|| {
                        elements.iter().fold(ArrayBranches::Clean, |acc, element| {
                            acc.max(self.array_branches(element))
                        })
                    }),
                tir::ExprKind::ArrayFill { value, .. } => self
                    .body
                    .memos
                    .array_branches
                    .get(&e.span)
                    .copied()
                    .unwrap_or_else(|| self.array_branches(value)),
                tir::ExprKind::Wrap(value) | tir::ExprKind::Dbg { operand: value, .. } => {
                    self.array_branches(value)
                }
                tir::ExprKind::Block(block) => block_branches(block, self),
                tir::ExprKind::If {
                    then_block,
                    else_block,
                    ..
                }
                | tir::ExprKind::IfSome {
                    then_block,
                    else_block,
                    ..
                } => match else_block {
                    None => no_else_branches([then_block], self),
                    Some(else_block) => joined_branches(e.ty, [then_block, else_block], self),
                },
                tir::ExprKind::Match { arms, .. } => {
                    if arms.iter().any(|arm| arm.made) {
                        no_else_branches(arms.iter().map(|arm| &arm.body), self)
                    } else {
                        joined_branches(e.ty, arms.iter().map(|arm| &arm.body), self)
                    }
                }
                tir::ExprKind::Loop { .. } => {
                    let ty = self.table.resolve(e.ty);
                    if ty.holds_infer() {
                        ArrayBranches::Open
                    } else if self
                        .body
                        .memos
                        .loop_branches
                        .get(&e.span)
                        .is_some_and(|branches| branches.valueless.is_some())
                    {
                        ArrayBranches::NeedsWalk
                    } else {
                        ArrayBranches::Clean
                    }
                }
                // The nodes that `without_value` does not enter: each gives its own value.
                tir::ExprKind::Int(_)
                | tir::ExprKind::Float(_)
                | tir::ExprKind::Bool(_)
                | tir::ExprKind::Char(_)
                | tir::ExprKind::Str(_)
                | tir::ExprKind::ByteStr(_)
                | tir::ExprKind::None
                | tir::ExprKind::Unit
                | tir::ExprKind::Local(_)
                | tir::ExprKind::FuncRef { .. }
                | tir::ExprKind::Closure { .. }
                | tir::ExprKind::Call { .. }
                | tir::ExprKind::CallValue { .. }
                | tir::ExprKind::InterfaceCall { .. }
                | tir::ExprKind::Variant { .. }
                | tir::ExprKind::Struct { .. }
                | tir::ExprKind::StructField { .. }
                | tir::ExprKind::ToAny(_)
                | tir::ExprKind::DynCall { .. }
                | tir::ExprKind::Convert { .. }
                | tir::ExprKind::Print { .. }
                | tir::ExprKind::Panic(_)
                | tir::ExprKind::ReadLine
                | tir::ExprKind::MainFailed { .. }
                | tir::ExprKind::TypeName(_)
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
                | tir::ExprKind::Pop { .. }
                | tir::ExprKind::Binary { .. }
                | tir::ExprKind::Interpolate { .. }
                | tir::ExprKind::Concat { .. }
                | tir::ExprKind::Compare { .. }
                | tir::ExprKind::Equal { .. }
                | tir::ExprKind::Break { .. }
                | tir::ExprKind::Continue { .. }
                | tir::ExprKind::Return(_)
                | tir::ExprKind::MutCall { .. }
                | tir::ExprKind::Is { .. }
                | tir::ExprKind::Assert { .. } => ArrayBranches::Clean,
            }
        })
    }
}

/// Whether a branch of type `ty` fits the expected `want`: as is, or as its payload.
pub(super) fn fits(want: Type, ty: Type) -> bool {
    want == ty || matches!(want.kind(), TypeKind::Optional(payload) if payload == ty)
}

/// A name, `self`, or a chain of `.` and `?.` fields over one, as written.
pub(super) fn path(e: &ast::Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(name) => Some(name.to_string()),
        ExprKind::SelfValue => Some("self".to_owned()),
        ExprKind::Field { base, name, safe } => {
            Some(format!("{}{}{}", path(base)?, ast::dot(*safe), name.name))
        }
        _ => None,
    }
}

/// Whether `expr` takes a `.method()` as written, without parentheses around it.
pub(super) fn postfix(expr: &ast::Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Name(_)
            | ExprKind::SelfValue
            | ExprKind::Field { .. }
            | ExprKind::Call { .. }
            | ExprKind::MethodCall { .. }
            | ExprKind::Index { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::ArrayFill { .. }
    )
}

/// "`P` has no field `z`": `owner` is the type's name, `members` are its members of `kind`, and
/// the symbol is the nearest suggested name when one qualifies.
pub(super) fn no_member_suggested<'a>(
    kind: Definition,
    owner: String,
    name: &ast::Ident,
    members: impl IntoIterator<Item = &'a str>,
) -> (Diagnostic, Option<Symbol>) {
    let found = suggestion(
        name.name.as_str(),
        members.into_iter().map(|member| (member, kind)),
    );
    let suggested = found.as_ref().map(|s| Symbol::intern(&s.name));
    let d = DiagnosticKind::NoMember {
        owner,
        kind,
        name: name.name.to_string(),
        at: name.span,
        suggestion: found,
        add: None,
        static_call: None,
    }
    .into();
    (d, suggested)
}

/// "`x` has no method `from_bits`", directing the caller to the static form on the type.
pub(super) fn no_member_static(
    kind: Definition,
    owner: String,
    name: &ast::Ident,
    call_hint: String,
) -> Diagnostic {
    DiagnosticKind::NoMember {
        owner,
        kind,
        name: name.name.to_string(),
        at: name.span,
        suggestion: None,
        add: None,
        static_call: Some(call_hint),
    }
    .into()
}

/// "`P` has no field `z`": `owner` is the type's name, and `members` are its members of `kind`.
pub(super) fn no_member<'a>(
    kind: Definition,
    owner: String,
    name: &ast::Ident,
    members: impl IntoIterator<Item = &'a str>,
) -> Diagnostic {
    no_member_suggested(kind, owner, name, members).0
}
/// The node `kind` makes, of type `ty`. `kind` is the proof of a report when an operand failed;
/// the node keeps `ty`, which its rule fixes whatever its operands are, unless the rule itself
/// reported a `mismatched` operand: a rule that failed makes its expression `Error`.
pub(super) fn typed(
    span: Span,
    ty: Type,
    mismatched: bool,
    kind: Result<tir::ExprKind, Reported>,
) -> Checked {
    kind.map(|kind| tir::Expr::new(kind, ty, span))
        .map_err(|reported| Poisoned::new((!mismatched).then_some(ty), reported))
}

/// The value of `checked`, or the proof of the report that failed it: its own, else the one of a
/// label in its call, `labeled`.
pub(super) fn unlabeled<T>(
    checked: Result<T, Poisoned>,
    labeled: Option<Reported>,
) -> Result<T, Reported> {
    let value = checked.map_err(|failed| failed.reported())?;
    labeled.map_or(Ok(value), Err)
}
