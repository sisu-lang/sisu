//! Top-level constants: the gate on what a value may hold, and folding it as run time would.
//! Each use of a constant lowers to its literal, so `tir` and codegen never see a constant. An
//! `f64` folds with Rust's `f64`, whose operators give the IEEE 754 results that LLVM's do, so
//! folding never fails on one.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::attribute::Deprecation;
use super::names::ConstantId;
use super::unused_names::{Owner, Used};
use super::{Body, BodyState, Checked, Checker, Declared, Expectation, Origin, Poisoned, type_of};
use crate::ast::{self, ExprKind};
use crate::diagnostic::{Diagnostic, DiagnosticKind, Panic, RangePlace, TypedLiteral};
use crate::number::{FloatType, IntType};
use crate::source::Span;
use crate::tir::{self, BinaryOp, CompareOp, Type, UnaryOp};

#[cfg(test)]
thread_local! {
    /// Total string bytes read through `Constant::str` on this thread.
    static STR_BYTES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn reset_str_bytes_read() {
    STR_BYTES_READ.set(0);
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
fn str_bytes_read() -> usize {
    STR_BYTES_READ.get()
}

/// A folded constant's value; the payload fixes the numeric width.
#[derive(Clone, PartialEq)]
enum Constant {
    Int(i128, IntType),
    /// Compared by the derived `PartialEq`, which is IEEE 754's `==`, as at run time.
    Float(f64, FloatType),
    Bool(bool),
    Char(char),
    Str(Arc<str>),
}

impl Constant {
    /// The integer `n` as a value of the type `ty`, or `None` when it does not fit its width or
    /// Unicode scalar range.
    fn of(n: i128, ty: Type) -> Option<Constant> {
        if let Some(int) = ty.int_type() {
            return int.contains(n).then_some(Constant::Int(n, int));
        }
        if ty == Type::CHAR {
            return u32::try_from(n)
                .ok()
                .and_then(char::from_u32)
                .map(Constant::Char);
        }
        None
    }

    fn ty(&self) -> Type {
        match self {
            Constant::Int(_, int) => int.ty(),
            Constant::Float(_, float) => float.ty(),
            Constant::Bool(_) => Type::BOOL,
            Constant::Char(_) => Type::CHAR,
            Constant::Str(_) => Type::STRING,
        }
    }

    /// The literal node that a use at `span` lowers to.
    fn lower(&self, span: Span) -> tir::Expr {
        let kind = match self {
            Constant::Int(n, _) => tir::ExprKind::Int(*n),
            Constant::Float(x, _) => tir::ExprKind::Float(*x),
            Constant::Bool(b) => tir::ExprKind::Bool(*b),
            Constant::Char(c) => tir::ExprKind::Char(*c),
            Constant::Str(s) => tir::ExprKind::Str(Arc::clone(s)),
        };
        tir::Expr::new(kind, self.ty(), span)
    }

    /// The value of an integer constant, or the code point of a `char`, which comparisons and
    /// integer conversions use.
    fn int(&self) -> i128 {
        match self {
            Constant::Int(n, _) => *n,
            Constant::Char(c) => i128::from(u32::from(*c)),
            Constant::Float(..) | Constant::Bool(_) | Constant::Str(_) => {
                unreachable!("the checker should give an integer operator integers")
            }
        }
    }

    fn float(&self) -> f64 {
        match self {
            Constant::Float(x, _) => *x,
            Constant::Int(..) | Constant::Bool(_) | Constant::Char(_) | Constant::Str(_) => {
                unreachable!("the checker should give a float operator floats")
            }
        }
    }

    fn bool(&self) -> bool {
        match self {
            Constant::Bool(b) => *b,
            Constant::Int(..) | Constant::Float(..) | Constant::Char(_) | Constant::Str(_) => {
                unreachable!("the checker should give a `bool` operator `bool`s")
            }
        }
    }

    fn str(&self) -> &str {
        match self {
            Constant::Str(s) => {
                #[cfg(test)]
                STR_BYTES_READ.set(STR_BYTES_READ.get() + s.len());
                s
            }
            Constant::Int(..) | Constant::Float(..) | Constant::Bool(_) | Constant::Char(_) => {
                unreachable!("the checker should give `+` over `string`s `string`s")
            }
        }
    }
}

pub(super) struct ConstInfo {
    /// The name's span, for "first defined here" and "declared with `const` here".
    pub(super) span: Span,
    /// The `: T` if given, else the folded value's type; `None` while unknown.
    pub(super) ty: Option<Type>,
    /// `None` until folded, and for good once folding fails.
    value: Option<Constant>,
    /// Its `@deprecated` attribute, if valid.
    pub(super) deprecated: Option<Deprecation>,
}

impl ConstInfo {
    /// The constant named at `span`, not yet folded.
    pub(super) fn new(span: Span, deprecated: Option<Deprecation>) -> Self {
        Self {
            span,
            ty: None,
            value: None,
            deprecated,
        }
    }
}

/// The constant whose value is being checked: `value` is that whole value, `name_end` the end of
/// its name, where `: T` goes, and `declared` its declared type, if it has one.
pub(super) struct ConstantSite {
    value: Span,
    name_end: usize,
    declared: Option<Type>,
}

impl ConstantSite {
    /// The literal that replaces the conversion `to(arg)` at `call`: only when the call is the
    /// whole value, any declared type is `to`, and `arg` converts to a value that a literal shows
    /// with no escape. An `f64` converts when it is a whole number in `i64`'s range.
    pub(super) fn literal(
        &self,
        call: Span,
        to: Type,
        mut arg: tir::Expr,
        table: &super::infer::Table,
    ) -> Option<TypedLiteral> {
        if call != self.value || self.declared.is_some_and(|ty| ty != to) {
            return None;
        }
        let mut has_infer = false;
        arg.each_type_mut(&mut |ty| {
            *ty = table.resolve(*ty);
            has_infer |= ty.holds_infer();
        });
        super::infer::float_literals(&mut arg, table);
        if has_infer {
            return None;
        }
        let n = match evaluate(&arg, &mut FxHashMap::default()).ok()? {
            Constant::Float(x, _) => whole(x)?,
            Constant::Str(_) => return None,
            value => value.int(),
        };
        let literal = match Constant::of(n, to)? {
            Constant::Char(c) if c.is_ascii_graphic() && !matches!(c, '\'' | '\\') => {
                format!("'{c}'")
            }
            Constant::Int(n, _) => n.to_string(),
            _ => return None,
        };
        Some(TypedLiteral {
            call,
            literal,
            annotate: self
                .declared
                .is_none()
                .then(|| (self.name_end, to.to_string())),
        })
    }
}

impl Checker<'_> {
    /// Folds every constant in source order.
    pub(super) fn fold_constants(&mut self, items: &[&ast::Item]) {
        let constants = items.iter().filter_map(|item| match item {
            ast::Item::Const(c) => Some(c),
            ast::Item::Function(_)
            | ast::Item::Struct(_)
            | ast::Item::Enum(_)
            | ast::Item::Alias(_)
            | ast::Item::Interface(_)
            | ast::Item::Extend(_) => None,
        });
        for (order, c) in constants.enumerate() {
            let (ty, value) = self.fold(c, order);
            // A duplicate is folded for its own errors only.
            if let Some(Declared::Known(id)) = self.names.constant(c.name.name)
                && id.0 == order
            {
                let info = &mut self.const_infos[order];
                info.ty = ty;
                info.value = value;
            }
        }
    }

    /// The type and value of `c`, the constant at `order`; each is `None` when not known. The
    /// first step that fails reports its errors, and the rest do not run.
    fn fold(&mut self, c: &ast::Const, order: usize) -> (Option<Type>, Option<Constant>) {
        let uses = self.aliases.uses;
        let declared = match &c.ty {
            None => None,
            Some(ty) => match self.resolve(ty) {
                Err(_) => return (None, None),
                Ok(resolved)
                    if resolved.is_number()
                        || matches!(resolved, Type::BOOL | Type::CHAR | Type::STRING) =>
                {
                    Some(resolved)
                }
                Ok(_) => {
                    self.error(DiagnosticKind::ConstantType { at: ty.span });
                    return (None, None);
                }
            },
        };
        let shown = c.ty.as_ref().and_then(|ty| self.shown_text(ty, uses));
        if !self.gate(&c.value, &c.name, order) {
            return (declared, None);
        }
        // The locals a `string` chain binds belong to no function, so the body is dropped.
        let site = ConstantSite {
            value: c.value.span,
            name_end: c.name.span.end(),
            declared,
        };
        let errors_before = self.diagnostics.errors();
        let (checked, _) = self.with_body_table(
            Body {
                state: BodyState {
                    owner: Some(Owner::Const(order)),
                    in_constant: Some(site),
                    ..BodyState::default()
                },
                ..Body::default()
            },
            |this| match c.ty.as_ref().zip(declared) {
                Some((written, ty)) => {
                    // The message and the label name an alias as the constant writes it.
                    if let Some(text) = &shown {
                        this.show(c.value.span, ty, text);
                        this.show(written.span, ty, text);
                    }
                    let origin = Origin::Declared {
                        at: written.span,
                        ty,
                    };
                    this.expect(&c.value, Expectation::Required(ty, origin))
                }
                None => this.value(&c.value, Expectation::None),
            },
        );
        let ty = declared.or_else(|| type_of(&checked));
        let Ok(checked) = checked else {
            return (ty, None);
        };
        if self.diagnostics.errors() > errors_before {
            return (ty, None);
        }
        match evaluate(&checked, &mut FxHashMap::default()) {
            Ok(value) => (ty, Some(value)),
            Err(d) => {
                self.diagnostics.error(d);
                (ty, None)
            }
        }
    }

    /// Whether `e`, in the value of the constant `user` at `order`, holds only literals,
    /// operators, conversions and names. Reports every part that does not, without entering it,
    /// and every use of `user` itself or of a constant below it.
    fn gate(&mut self, e: &ast::Expr, user: &ast::Ident, order: usize) -> bool {
        // Every part is gated, so that each one that is not known is reported.
        let all = |c: &mut Self, parts: &mut dyn Iterator<Item = &ast::Expr>| {
            parts.filter(|part| !c.gate(part, user, order)).count() == 0
        };
        match &e.kind {
            ExprKind::Int { .. }
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Byte(_)
            | ExprKind::Str(_) => true,
            ExprKind::Unary { operand, .. } => self.gate(operand, user, order),
            ExprKind::Binary { lhs, rhs, .. } => all(self, &mut [&**lhs, &**rhs].into_iter()),
            ExprKind::Compare { operands, .. } => all(self, &mut operands.iter()),
            // An alias that is `Error` has reported its error already.
            ExprKind::Call { callee, args, .. } if self.alias_error(callee.name) => {
                all(self, &mut args.iter().map(|arg| &arg.value));
                false
            }
            ExprKind::Field { base, .. } if matches!(&base.kind, ExprKind::Name(name) | ExprKind::Applied { name: ast::Ident { name, .. }, .. } if self.alias_error(*name)) => {
                false
            }
            ExprKind::Call { callee, args, .. }
                if self
                    .built_in_of(callee.name)
                    .is_some_and(|ty| ty.is_number() || ty == Type::CHAR)
                    || self
                        .alias_type(callee.name)
                        .is_some_and(|ty| ty.is_number() || ty == Type::CHAR) =>
            {
                all(self, &mut args.iter().map(|arg| &arg.value))
            }
            // `f64.pi` and `i64.max`; `f64.PI` passes too, and the checker reports it.
            ExprKind::Field { base, .. } if self.names_built_in(base) => true,
            ExprKind::Name(name) => {
                if matches!(self.names.function(*name), Some(Declared::Known(_))) {
                    self.error(DiagnosticKind::ConstantNotKnown {
                        at: e.span,
                        interpolation: false,
                    });
                    return false;
                }
                let declared = if *name == user.name {
                    user.span
                } else {
                    match self.names.constant(*name) {
                        Some(Declared::Known(id)) if id.0 > order => self.const_infos[id.0].span,
                        _ => return true,
                    }
                };
                self.error(DiagnosticKind::ConstantOrder {
                    name: name.to_string(),
                    user: user.name.to_string(),
                    at: e.span,
                    declared,
                    itself: *name == user.name,
                });
                false
            }
            ExprKind::Range(range) => {
                if range.start.is_some() && range.end.is_some() {
                    self.error(DiagnosticKind::ConstantNotKnown {
                        at: e.span,
                        interpolation: false,
                    });
                } else {
                    let d = Self::range_outside(range, RangePlace::Elsewhere);
                    self.diagnostics.error(d);
                }
                false
            }
            _ => {
                self.error(DiagnosticKind::ConstantNotKnown {
                    at: e.span,
                    interpolation: matches!(e.kind, ExprKind::Interpolate(_)),
                });
                false
            }
        }
    }

    /// A use of the constant `id` at `span`: its literal, or, if folding failed, `Poisoned` of
    /// its `ty`, with no diagnostic. The use is recorded.
    pub(super) fn constant_use(&mut self, id: ConstantId, span: Span) -> Checked {
        let checked = match &self.const_infos[id.0] {
            ConstInfo {
                value: Some(value), ..
            } => Ok(value.lower(span)),
            info => {
                let ty = info.ty;
                let reported = self.proof(span); // proof: declaration
                Err(Poisoned::new(ty, reported))
            }
        };
        self.record(Used::Const(id.0), span);
        checked
    }
}

/// Runs a block of a `string` chain: its `let`s, then its comparison.
fn evaluate_block(
    block: &tir::Block,
    locals: &mut FxHashMap<tir::LocalId, Constant>,
) -> Result<Constant, Diagnostic> {
    for stmt in &block.stmts {
        let tir::Stmt::Let { local, init } = stmt else {
            unreachable!("a `string` chain's blocks should hold only `let`s")
        };
        let value = evaluate(init, locals)?;
        locals.insert(*local, value);
    }
    let value = block
        .value
        .as_ref()
        .expect("a `string` chain's block should end in its comparison");
    evaluate(value, locals)
}

/// Flattens a `string` `+` chain left to right into one owned `String`.
fn evaluate_concat(
    lhs: &tir::Expr,
    rhs: &tir::Expr,
    locals: &mut FxHashMap<tir::LocalId, Constant>,
) -> Result<Constant, Diagnostic> {
    let mut stack = vec![rhs, lhs];
    let mut out = String::new();
    while let Some(part) = stack.pop() {
        if let tir::ExprKind::Concat { lhs, rhs } = &part.kind {
            stack.push(rhs);
            stack.push(lhs);
        } else {
            let value = evaluate(part, locals)?;
            out.push_str(value.str());
        }
    }
    Ok(Constant::Str(Arc::from(out)))
}

/// Runs a checked initializer as run time would: operands in order, `&&` and `||` and a
/// comparison chain stopping where run time stops, and a panic as the error at its node.
/// `locals` holds the values of the locals that a `string` chain binds.
#[expect(
    clippy::too_many_lines,
    reason = "one match over each constant expression kind keeps the evaluation rules together"
)]
fn evaluate(
    e: &tir::Expr,
    locals: &mut FxHashMap<tir::LocalId, Constant>,
) -> Result<Constant, Diagnostic> {
    let panic =
        |panic| -> Diagnostic { DiagnosticKind::ConstantPanics { panic, at: e.span }.into() };
    // An integer result in the node's type; one that does not fit overflows.
    let int = |n: Option<i128>| {
        n.and_then(|n| Constant::of(n, e.ty))
            .ok_or_else(|| panic(Panic::Overflow))
    };
    Ok(match &e.kind {
        tir::ExprKind::Int(n) => {
            Constant::of(*n, e.ty).expect("the checker should fit a literal in its type")
        }
        tir::ExprKind::Float(x) => match e.ty.float_type() {
            Some(float_ty) => Constant::Float(*x, float_ty),
            None => unreachable!("the checker should give a float literal a float type"),
        },
        tir::ExprKind::Bool(b) => Constant::Bool(*b),
        tir::ExprKind::Char(c) => Constant::Char(*c),
        tir::ExprKind::Str(s) => Constant::Str(Arc::clone(s)),
        tir::ExprKind::Concat { lhs, rhs } => evaluate_concat(lhs, rhs, locals)?,
        tir::ExprKind::Block(block) => evaluate_block(block, locals)?,
        tir::ExprKind::Local(local) => locals
            .get(local)
            .cloned()
            .expect("a `string` chain should bind each local before it reads it"),
        tir::ExprKind::Unary { op, operand } => {
            let operand = evaluate(operand, locals)?;
            match op {
                UnaryOp::Not => Constant::Bool(!operand.bool()),
                UnaryOp::BitNot => {
                    let int_ty =
                        e.ty.int_type()
                            .or_else(|| e.ty.holds_infer().then_some(IntType::I64))
                            .expect("the checker should give `~` an integer type");
                    Constant::Int(bit_not_int(operand.int(), int_ty), int_ty)
                }
                UnaryOp::Neg => match e.ty.float_type() {
                    Some(FloatType::F32) =>
                    {
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "the operand is stored as a widened `f32`"
                        )]
                        Constant::Float(f64::from(-(operand.float() as f32)), FloatType::F32)
                    }
                    Some(FloatType::F64) => Constant::Float(-operand.float(), FloatType::F64),
                    None => int(operand.int().checked_neg())?,
                },
            }
        }
        tir::ExprKind::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
            ..
        } => Constant::Bool(evaluate(lhs, locals)?.bool() && evaluate(rhs, locals)?.bool()),
        tir::ExprKind::Binary {
            op: BinaryOp::Or,
            lhs,
            rhs,
            ..
        } => Constant::Bool(evaluate(lhs, locals)?.bool() || evaluate(rhs, locals)?.bool()),
        tir::ExprKind::Binary { op, lhs, rhs, .. } if e.ty.is_float() => match e.ty.float_type() {
            Some(FloatType::F32) => {
                let l = evaluate(lhs, locals)?.float();
                let r = evaluate(rhs, locals)?.float();
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "both operands are stored as widened `f32` values"
                )]
                Constant::Float(
                    f64::from(float32_binary(*op, l as f32, r as f32)),
                    FloatType::F32,
                )
            }
            Some(FloatType::F64) => {
                let l = evaluate(lhs, locals)?.float();
                Constant::Float(
                    float_binary(*op, l, evaluate(rhs, locals)?.float()),
                    FloatType::F64,
                )
            }
            None => unreachable!("is_float should return a FloatType"),
        },
        tir::ExprKind::Binary { op, lhs, rhs, .. } => {
            let (l, r) = (evaluate(lhs, locals)?.int(), evaluate(rhs, locals)?.int());
            let int_ty =
                e.ty.int_type()
                    .or_else(|| e.ty.holds_infer().then_some(IntType::I64));
            if matches!(
                op,
                BinaryOp::Shl
                    | BinaryOp::ShlUnchecked
                    | BinaryOp::Shr
                    | BinaryOp::ShrUnchecked
                    | BinaryOp::ShrZero
                    | BinaryOp::ShrZeroUnchecked
            ) {
                let int_ty = int_ty.expect("a shift should have an integer type");
                let width = i128::from(int_ty.bytes() * 8);
                if r < 0 || r >= width {
                    return Err(DiagnosticKind::ShiftOutOfRange {
                        at: rhs.span,
                        amount: r,
                        ty: int_ty.name(),
                        max: u8::try_from(width - 1).expect("bit width should fit in u8"),
                    }
                    .into());
                }
                return Ok(Constant::Int(
                    fold_int_binary(*op, l, r, int_ty)
                        .expect("an in-range shift should always fold"),
                    int_ty,
                ));
            }
            if matches!(op, BinaryOp::Div | BinaryOp::Rem) && r == 0 {
                return Err(panic(Panic::DivisionByZero));
            }
            if let Some(int_ty) = int_ty
                && int_ty.is_signed()
                && matches!(op, BinaryOp::Div | BinaryOp::Rem)
                && l == int_ty.min()
                && r == -1
            {
                return Err(panic(Panic::Overflow));
            }
            int(match op {
                BinaryOp::Add => l.checked_add(r),
                BinaryOp::Sub => l.checked_sub(r),
                BinaryOp::Mul => l.checked_mul(r),
                BinaryOp::Div => l.checked_div(r),
                BinaryOp::Rem => l.checked_rem(r),
                BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                    let int_ty = int_ty.expect("a bitwise operator should have an integer type");
                    fold_int_binary(*op, l, r, int_ty)
                }
                BinaryOp::AddUnchecked => {
                    unreachable!(
                        "the checker should step only a for loop's counter, never a constant"
                    )
                }
                BinaryOp::And | BinaryOp::Or => {
                    unreachable!("`&&` and `||` should take the arms above")
                }
                BinaryOp::Shl
                | BinaryOp::ShlUnchecked
                | BinaryOp::Shr
                | BinaryOp::ShrUnchecked
                | BinaryOp::ShrZero
                | BinaryOp::ShrZeroUnchecked => {
                    unreachable!("shifts should take the arm above")
                }
            })?
        }
        tir::ExprKind::Compare { operands, ops, .. } => {
            let mut lhs = evaluate(&operands[0], locals)?;
            for (op, operand) in ops.iter().zip(&operands[1..]) {
                let rhs = evaluate(operand, locals)?;
                // A `string` orders by its bytes, as Rust's does, and an `f64` by IEEE 754: `nan`
                // is unordered, so every comparison with it is false.
                let order = match (&lhs, &rhs) {
                    (Constant::Str(l), Constant::Str(r)) => Some(l.cmp(r)),
                    (Constant::Float(l, _), Constant::Float(r, _)) => l.partial_cmp(r),
                    _ => Some(lhs.int().cmp(&rhs.int())),
                };
                let holds = order.is_some_and(|order| match op {
                    CompareOp::Lt => order.is_lt(),
                    CompareOp::Le => order.is_le(),
                    CompareOp::Gt => order.is_gt(),
                    CompareOp::Ge => order.is_ge(),
                });
                if !holds {
                    return Ok(Constant::Bool(false));
                }
                lhs = rhs;
            }
            Constant::Bool(true)
        }
        tir::ExprKind::Equal { negated, lhs, rhs } => {
            Constant::Bool((evaluate(lhs, locals)? == evaluate(rhs, locals)?) != *negated)
        }
        // A conversion that can fail is an error in a constant, so only infallible conversions
        // get here. `f64(n)` rounds to the nearest `f64`, as `sitofp`.
        tir::ExprKind::Convert { operand, wrapping } if *wrapping => {
            let int_ty =
                e.ty.int_type()
                    .expect("a wrapping conversion target should be an integer");
            Constant::Int(wrap_int(evaluate(operand, locals)?.int(), int_ty), int_ty)
        }
        tir::ExprKind::Convert { operand, .. } if e.ty.is_float() => {
            let value = evaluate(operand, locals)?;
            match e.ty.float_type() {
                Some(FloatType::F32) => {
                    let x = match value {
                        Constant::Int(n, _) => rounded_f32(n),
                        Constant::Float(x, _) => {
                            #[expect(
                                clippy::cast_possible_truncation,
                                reason = "`f32(x)` narrows to the nearest `f32`, as `fptrunc`"
                            )]
                            {
                                x as f32
                            }
                        }
                        Constant::Bool(_) | Constant::Char(_) | Constant::Str(_) => {
                            unreachable!("the checker should convert only numbers to `f32`")
                        }
                    };
                    Constant::Float(f64::from(x), FloatType::F32)
                }
                Some(FloatType::F64) => {
                    let x = match value {
                        Constant::Int(n, _) => rounded(n),
                        Constant::Float(x, _) => x,
                        Constant::Bool(_) | Constant::Char(_) | Constant::Str(_) => {
                            unreachable!("the checker should convert only numbers to `f64`")
                        }
                    };
                    Constant::Float(x, FloatType::F64)
                }
                None => unreachable!("is_float should return a FloatType"),
            }
        }
        tir::ExprKind::Convert { operand, .. } => {
            let int_ty =
                e.ty.int_type()
                    .expect("a constant conversion target should be an integer or float");
            Constant::Int(evaluate(operand, locals)?.int(), int_ty)
        }
        _ => unreachable!("the gate should let only literals, operators and conversions through"),
    })
}

/// `l op r` on `f32`s, as LLVM's `fadd`, `fsub`, `fmul`, `fdiv` and `frem` give it.
fn float32_binary(op: BinaryOp, l: f32, r: f32) -> f32 {
    match op {
        BinaryOp::Add => l + r,
        BinaryOp::Sub => l - r,
        BinaryOp::Mul => l * r,
        BinaryOp::Div => l / r,
        // The remainder has the sign of `l`, as LLVM's `frem` and C's `fmodf`.
        BinaryOp::Rem => l % r,
        BinaryOp::AddUnchecked => unreachable!("the checker should step only `i64` counters"),
        BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::BitAnd
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::Shl
        | BinaryOp::ShlUnchecked
        | BinaryOp::Shr
        | BinaryOp::ShrUnchecked
        | BinaryOp::ShrZero
        | BinaryOp::ShrZeroUnchecked => {
            unreachable!("non-float binary operators should not reach `float32_binary`")
        }
    }
}

/// `l op r` on `f64`s, as LLVM's `fadd`, `fsub`, `fmul`, `fdiv` and `frem` give it.
fn float_binary(op: BinaryOp, l: f64, r: f64) -> f64 {
    match op {
        BinaryOp::Add => l + r,
        BinaryOp::Sub => l - r,
        BinaryOp::Mul => l * r,
        BinaryOp::Div => l / r,
        // The remainder has the sign of `l`, as LLVM's `frem` and C's `fmod`.
        BinaryOp::Rem => l % r,
        BinaryOp::AddUnchecked => unreachable!("the checker should step only `i64` counters"),
        BinaryOp::And
        | BinaryOp::Or
        | BinaryOp::BitAnd
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::Shl
        | BinaryOp::ShlUnchecked
        | BinaryOp::Shr
        | BinaryOp::ShrUnchecked
        | BinaryOp::ShrZero
        | BinaryOp::ShrZeroUnchecked => {
            unreachable!("non-float binary operators should not reach `float_binary`")
        }
    }
}

/// Inverts the bits of `value` within `int_ty`'s width.
pub(crate) fn bit_not_int(value: i128, int_ty: IntType) -> i128 {
    wrap_int(!value, int_ty)
}

/// Folds a binary integer operation at `int_ty`'s exact width, returning `None` on overflow,
/// division by zero, or an out-of-range shift amount.
pub(crate) fn fold_int_binary(op: BinaryOp, l: i128, r: i128, int_ty: IntType) -> Option<i128> {
    let bits = int_ty.bytes() * 8;
    let width = i128::from(bits);
    let contains = |v: i128| int_ty.contains(v).then_some(v);
    match op {
        BinaryOp::Add | BinaryOp::AddUnchecked => l.checked_add(r).and_then(contains),
        BinaryOp::Sub => l.checked_sub(r).and_then(contains),
        BinaryOp::Mul => l.checked_mul(r).and_then(contains),
        BinaryOp::Div => {
            if r == 0 || (int_ty.is_signed() && l == int_ty.min() && r == -1) {
                return None;
            }
            l.checked_div(r).and_then(contains)
        }
        BinaryOp::Rem => {
            if r == 0 || (int_ty.is_signed() && l == int_ty.min() && r == -1) {
                return None;
            }
            l.checked_rem(r).and_then(contains)
        }
        BinaryOp::BitAnd => Some(wrap_int(l & r, int_ty)),
        BinaryOp::BitOr => Some(wrap_int(l | r, int_ty)),
        BinaryOp::BitXor => Some(wrap_int(l ^ r, int_ty)),
        BinaryOp::Shl | BinaryOp::ShlUnchecked => {
            if r < 0 || r >= width {
                return None;
            }
            Some(wrap_int(l << r, int_ty))
        }
        BinaryOp::Shr | BinaryOp::ShrUnchecked => {
            if r < 0 || r >= width {
                return None;
            }
            Some(wrap_int(wrap_int(l, int_ty) >> r, int_ty))
        }
        BinaryOp::ShrZero | BinaryOp::ShrZeroUnchecked => {
            if r < 0 || r >= width {
                return None;
            }
            let mask = (1_u128 << bits) - 1;
            #[expect(
                clippy::cast_sign_loss,
                reason = "logical shift right operates on masked two's-complement bits"
            )]
            let low = (l as u128) & mask;
            #[expect(
                clippy::cast_possible_wrap,
                reason = "target width is at most 64 bits, fitting in i128"
            )]
            Some(wrap_int((low >> r) as i128, int_ty))
        }
        BinaryOp::And | BinaryOp::Or => None,
    }
}

/// Keeps the low bits of `value` for `to`, sign-extending when `to` is signed.
pub(super) fn wrap_int(value: i128, to: IntType) -> i128 {
    let bits = to.bytes() * 8;
    let mask = (1_u128 << bits) - 1;
    #[expect(
        clippy::cast_sign_loss,
        reason = "two's-complement bits are masked to the target width"
    )]
    let low = (value as u128) & mask;
    if to.is_signed() {
        let sign = 1_u128 << (bits - 1);
        #[expect(
            clippy::cast_possible_wrap,
            reason = "sign-extending into i128 fits the target signed width"
        )]
        if low & sign != 0 {
            (low | !mask) as i128
        } else {
            low as i128
        }
    } else {
        #[expect(
            clippy::cast_possible_wrap,
            reason = "target unsigned width is at most 64 bits, fitting in i128"
        )]
        {
            low as i128
        }
    }
}

/// `f32(n)`: the `f32` nearest `n`, as `sitofp` or `uitofp` gives it.
fn rounded_f32(n: i128) -> f32 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "`f32(n)` rounds to the nearest `f32`, as the language defines it"
    )]
    let x = n as f32;
    x
}

/// `f64(n)`: the `f64` nearest `n`, as `sitofp` gives it.
fn rounded(n: i128) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "`f64(n)` rounds to the nearest `f64`, as the language defines it"
    )]
    let x = n as f64;
    x
}

/// `x` as an `i128` when it is a whole number in `i64`'s range, as `i64(x)` gives at run time.
fn whole(x: f64) -> Option<i128> {
    // -2^63 and 2^63, exact as `f64`s; `nan` fails both comparisons.
    let bound = 9_223_372_036_854_775_808.0;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "`x` is whole and in range, so the cast is exact"
    )]
    (x >= -bound && x < bound && x.fract() == 0.0).then_some(x as i128)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use std::fmt::Write as _;

    use super::{Constant, evaluate, reset_str_bytes_read, str_bytes_read};
    use crate::diagnostic::Code;
    use crate::number::IntType;
    use crate::source::Span;
    use crate::tir::{self, BinaryOp};
    use rustc_hash::FxHashMap;

    #[test]
    fn constant_concat_should_read_string_bytes_in_linear_time() {
        let prefix = "a".repeat(4096);
        for n in [64usize, 128] {
            let mut src = format!("const S: string = \"{prefix}\"");
            for _ in 0..n {
                src.push_str(" + \"b\"");
            }
            writeln!(src, "\nfn main() {{\n    print(S.len())\n}}")
                .expect("writing to a `String` should succeed");

            reset_str_bytes_read();
            let (program, diagnostics) = crate::front_end::checked(&src);
            assert!(diagnostics.is_empty(), "n={n}: {diagnostics:?}");
            let program = program.expect("constant concat program should check");
            assert_eq!(
                str_bytes_read(),
                4096 + n,
                "n={n}: constant concat should read each operand byte once"
            );

            let expected = format!("{prefix}{}", "b".repeat(n));
            let mut folded = None;
            for f in &program.functions {
                if f.name == "main" {
                    f.body.visit_nodes(&mut |node| {
                        if let tir::Node::Expr(e) = node
                            && let tir::ExprKind::Str(s) = &e.kind
                        {
                            folded = Some(s.as_ref().to_string());
                        }
                    });
                }
            }
            assert_eq!(folded.as_deref(), Some(expected.as_str()), "n={n}");
        }
    }

    #[test]
    fn constant_of_and_arithmetic_should_check_each_int_type_range() {
        // GIVEN integer width boundaries and binary expressions at span 1..2
        let span = Span::new(1, 2);
        let u64_max = i128::from(u64::MAX);
        let bin = |op: BinaryOp, int: IntType, lhs: i128, rhs: i128| {
            let ty = int.ty();
            tir::Expr::new(
                tir::ExprKind::Binary {
                    op,
                    lhs: Box::new(tir::Expr::new(tir::ExprKind::Int(lhs), ty, span)),
                    rhs: Box::new(tir::Expr::new(tir::ExprKind::Int(rhs), ty, span)),
                    cover: None,
                },
                ty,
                span,
            )
        };

        // WHEN Constant::of checks range limits
        // THEN values outside each width return None and limits return Some
        assert!(Constant::of(128, IntType::I8.ty()).is_none());
        assert!(Constant::of(-128, IntType::I8.ty()).is_some());
        assert!(Constant::of(u64_max, IntType::U64.ty()).is_some());
        assert!(Constant::of(u64_max + 1, IntType::U64.ty()).is_none());

        // WHEN evaluate runs overflowing operations across integer widths
        let cases = [
            ("i8 127 + 1", bin(BinaryOp::Add, IntType::I8, 127, 1)),
            ("u8 0 - 1", bin(BinaryOp::Sub, IntType::U8, 0, 1)),
            ("u64 max + 1", bin(BinaryOp::Add, IntType::U64, u64_max, 1)),
            (
                "i64 min / -1",
                bin(BinaryOp::Div, IntType::I64, i128::from(i64::MIN), -1),
            ),
            (
                "i64 min % -1",
                bin(BinaryOp::Rem, IntType::I64, i128::from(i64::MIN), -1),
            ),
            (
                "i8 min % -1",
                bin(BinaryOp::Rem, IntType::I8, i128::from(i8::MIN), -1),
            ),
        ];

        // THEN every overflowing operation fails with E0088 at its span
        for (label, expr) in cases {
            let Err(err) = evaluate(&expr, &mut FxHashMap::default()) else {
                panic!("{label} should overflow");
            };
            assert_eq!(err.code(), Code::ConstantPanics, "{label}");
            assert_eq!(err.span(), span, "{label}");
        }

        // WHEN evaluate folds i64::MAX + 1 in u64
        let folded = evaluate(
            &bin(BinaryOp::Add, IntType::U64, i128::from(i64::MAX), 1),
            &mut FxHashMap::default(),
        );
        // THEN the result fits in u64 as 9_223_372_036_854_775_808
        assert!(matches!(
            folded,
            Ok(Constant::Int(9_223_372_036_854_775_808, IntType::U64))
        ));
    }

    #[test]
    fn fold_int_binary_and_shift_out_of_range_should_handle_edge_cases() {
        use super::fold_int_binary;

        // GIVEN an out-of-range shift expression for i64
        let rhs_span = Span::new(5, 7);
        let expr = tir::Expr::new(
            tir::ExprKind::Binary {
                op: BinaryOp::Shl,
                lhs: Box::new(tir::Expr::new(
                    tir::ExprKind::Int(1),
                    IntType::I64.ty(),
                    Span::new(0, 1),
                )),
                rhs: Box::new(tir::Expr::new(
                    tir::ExprKind::Int(64),
                    IntType::I64.ty(),
                    rhs_span,
                )),
                cover: None,
            },
            IntType::I64.ty(),
            Span::new(0, 7),
        );

        // WHEN evaluate runs on the shift
        let Err(err) = evaluate(&expr, &mut FxHashMap::default()) else {
            panic!("shift by 64 should fail");
        };
        // THEN it reports ShiftOutOfRange at the amount span
        assert_eq!(err.code(), Code::ShiftOutOfRange);
        assert_eq!(err.span(), rhs_span);

        // WHEN fold_int_binary receives division, remainder, shift, or logical guards
        // THEN each invalid case returns None and valid shifts fold
        assert_eq!(fold_int_binary(BinaryOp::Div, 1, 0, IntType::I8), None);
        assert_eq!(fold_int_binary(BinaryOp::Div, -128, -1, IntType::I8), None);
        assert_eq!(
            fold_int_binary(BinaryOp::Div, -128, 2, IntType::I8),
            Some(-64)
        );
        assert_eq!(fold_int_binary(BinaryOp::Div, 10, 2, IntType::U8), Some(5));
        assert_eq!(fold_int_binary(BinaryOp::Rem, 1, 0, IntType::I8), None);
        assert_eq!(fold_int_binary(BinaryOp::Rem, -128, -1, IntType::I8), None);
        assert_eq!(
            fold_int_binary(BinaryOp::Rem, -128, 3, IntType::I8),
            Some(-2)
        );
        assert_eq!(fold_int_binary(BinaryOp::Rem, 10, 3, IntType::U8), Some(1));
        assert_eq!(fold_int_binary(BinaryOp::Shl, 1, -1, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::Shl, 1, 8, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::Shr, 1, -1, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::Shr, 1, 8, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::ShrZero, 1, -1, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::ShrZero, 1, 8, IntType::U8), None);
        assert_eq!(fold_int_binary(BinaryOp::And, 1, 1, IntType::I64), None);
        assert_eq!(fold_int_binary(BinaryOp::Or, 1, 1, IntType::I64), None);
        assert_eq!(
            fold_int_binary(BinaryOp::Shr, -16, 2, IntType::I8),
            Some(-4)
        );
        assert_eq!(
            fold_int_binary(BinaryOp::ShrZero, -1, 4, IntType::I8),
            Some(15)
        );

        // Negative shift amount in `evaluate` also reports `ShiftOutOfRange`.
        let neg_shift = tir::Expr::new(
            tir::ExprKind::Binary {
                op: BinaryOp::Shl,
                lhs: Box::new(tir::Expr::new(
                    tir::ExprKind::Int(1),
                    IntType::I64.ty(),
                    Span::new(0, 1),
                )),
                rhs: Box::new(tir::Expr::new(
                    tir::ExprKind::Int(-1),
                    IntType::I64.ty(),
                    rhs_span,
                )),
                cover: None,
            },
            IntType::I64.ty(),
            Span::new(0, 7),
        );
        let Err(neg_err) = evaluate(&neg_shift, &mut FxHashMap::default()) else {
            panic!("negative shift should fail");
        };
        assert_eq!(neg_err.code(), Code::ShiftOutOfRange);

        // Constant `char` values round-trip through `const` declarations.
        let (prog, ds) = crate::front_end::checked("const C: char = 'a'\nfn main() { print(C) }\n");
        assert!(ds.is_empty(), "{ds:?}");
        assert!(prog.is_some());
    }
}
