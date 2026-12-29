//! The methods on `i64` and `f64`, the constants on `f64`, the math written another way, and the
//! warning for a comparison with `f64.nan`.

use std::f64::consts;

use super::alias::Via;
use super::expr::{no_member, postfix, typed, unlabeled};
use super::generic::Site;
use super::names::{self, ItemId, Position, Resolved};
use super::reports::Reported;
use super::{Checked, Checker, Expectation, Origin, Poisoned};
use crate::ast;
use crate::diagnostic::{Definition, DiagnosticKind, MathFix, NanFix};
use crate::number::{FloatType, IntType, NumberType};
use crate::source::Span;
use crate::tir::{self, MathOp, Type, TypeKind};

/// Which numeric receiver types support a compiler-provided method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceiverClass {
    Float,
    AnyInt,
}

impl ReceiverClass {
    fn matches(self, ty: Type) -> bool {
        match self {
            ReceiverClass::Float => ty.is_float(),
            ReceiverClass::AnyInt => ty.is_int(),
        }
    }
}

/// Expected type of each argument passed to a compiler-provided method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParamType {
    Receiver,
    I64,
}

impl ParamType {
    fn resolve(self, receiver: Type) -> Type {
        match self {
            ParamType::Receiver => receiver,
            ParamType::I64 => Type::I64,
        }
    }
}

/// Result type of a compiler-provided method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultType {
    Receiver,
    I64,
    Bool,
}

impl ResultType {
    fn resolve(self, receiver: Type) -> Type {
        match self {
            ResultType::Receiver => receiver,
            ResultType::I64 => Type::I64,
            ResultType::Bool => Type::BOOL,
        }
    }
}

/// Compiler-provided `MathOp` methods for floats and integers. `shift_right_zero` is handled
/// alongside this table because it lowers to `tir::BinaryOp::ShrZero`.
const METHODS: &[(MathOp, ReceiverClass, usize, ParamType, ResultType)] = &[
    (
        MathOp::Abs,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Sqrt,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Floor,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Ceil,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Trunc,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Round,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Sin,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Cos,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Tan,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Asin,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Acos,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Atan,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Atan2,
        ReceiverClass::Float,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Exp,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Ln,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Log10,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Log2,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Pow,
        ReceiverClass::Float,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Hypot,
        ReceiverClass::Float,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Min,
        ReceiverClass::Float,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Max,
        ReceiverClass::Float,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::Clamp,
        ReceiverClass::Float,
        2,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::IsNan,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Bool,
    ),
    (
        MathOp::IsFinite,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Bool,
    ),
    (
        MathOp::IsInfinite,
        ReceiverClass::Float,
        0,
        ParamType::Receiver,
        ResultType::Bool,
    ),
    (
        MathOp::CountOnes,
        ReceiverClass::AnyInt,
        0,
        ParamType::Receiver,
        ResultType::I64,
    ),
    (
        MathOp::LeadingZeros,
        ReceiverClass::AnyInt,
        0,
        ParamType::Receiver,
        ResultType::I64,
    ),
    (
        MathOp::TrailingZeros,
        ReceiverClass::AnyInt,
        0,
        ParamType::Receiver,
        ResultType::I64,
    ),
    (
        MathOp::RotateLeft,
        ReceiverClass::AnyInt,
        1,
        ParamType::I64,
        ResultType::Receiver,
    ),
    (
        MathOp::RotateRight,
        ReceiverClass::AnyInt,
        1,
        ParamType::I64,
        ResultType::Receiver,
    ),
    (
        MathOp::WrappingAdd,
        ReceiverClass::AnyInt,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::WrappingSub,
        ReceiverClass::AnyInt,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
    (
        MathOp::WrappingMul,
        ReceiverClass::AnyInt,
        1,
        ParamType::Receiver,
        ResultType::Receiver,
    ),
];

/// The constants on `f32`: `f32.pi` is `f32::consts::PI`.
const CONSTANTS_F32: &[(&str, f32)] = &[
    ("pi", std::f32::consts::PI),
    ("tau", std::f32::consts::TAU),
    ("e", std::f32::consts::E),
    ("infinity", f32::INFINITY),
    ("nan", f32::NAN),
    ("max", f32::MAX),
    ("min_positive", f32::MIN_POSITIVE),
    ("epsilon", f32::EPSILON),
];

const SHIFT_RIGHT_ZERO: &str = "shift_right_zero";

fn is_shift_right_zero(ty: Type, name: &str) -> bool {
    name == SHIFT_RIGHT_ZERO && ty.int_type().is_some_and(IntType::is_signed)
}

/// The constants on `f64`: `f64.pi` is `PI`.
const CONSTANTS: &[(&str, f64)] = &[
    ("pi", consts::PI),
    ("tau", consts::TAU),
    ("e", consts::E),
    ("infinity", f64::INFINITY),
    ("nan", f64::NAN),
    ("max", f64::MAX),
    ("min_positive", f64::MIN_POSITIVE),
    ("epsilon", f64::EPSILON),
];

/// The name of the float method `name` for `math.` and `Math.` idioms.
pub(super) fn method_name(name: &str) -> Option<&'static str> {
    METHODS
        .iter()
        .filter(|(_, class, ..)| *class == ReceiverClass::Float)
        .map(|(op, ..)| op.name())
        .find(|op| *op == name)
}

/// The `MathOp` and parameter count of the method `name` on a receiver of type `ty`.
pub(super) fn method(ty: Type, name: &str) -> Option<(MathOp, usize)> {
    METHODS
        .iter()
        .find(|(op, class, ..)| class.matches(ty) && op.name() == name)
        .map(|&(op, _, params, ..)| (op, params))
}

/// The parameter count and parameter type of any compiler-provided method on `ty`, including
/// `shift_right_zero` on signed integers.
pub(super) fn has_method(ty: Type, name: &str) -> Option<(usize, ParamType)> {
    if is_shift_right_zero(ty, name) {
        return Some((1, ParamType::I64));
    }
    METHODS
        .iter()
        .find(|(op, class, ..)| class.matches(ty) && op.name() == name)
        .map(|&(_, _, params, param_ty, _)| (params, param_ty))
}

/// The constant that another language's name means: `PI`, `Infinity` and `inf` are `pi` and
/// `infinity`.
pub(super) fn constant_named(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let lower = if lower == "inf" { "infinity" } else { &lower };
    CONSTANTS
        .iter()
        .map(|(constant, _)| *constant)
        .find(|constant| *constant == lower)
}

impl Checker<'_> {
    /// `base.member`, or `base.member(args)` when `call` gives the arguments and the span of their
    /// parentheses, where `base` names an enum, whatever local tried to take its name: the enum's
    /// variant `member`, or an error. Where `base` names a struct, or an alias of one, that has the
    /// method `member`: the error of a method named through its type. Otherwise, where `base`
    /// names no local:
    /// - a built-in type: the `f64` constant `member`, or, for any other member, an error whose
    ///   candidates are that type's constants (only `f64` has any);
    /// - `math` or `Math`, or `f64` in a call: the math idiom of another language, reported.
    ///
    /// `None` when `base` is no such name, or `member` is no constant or method of the idiom.
    /// `typed` is whether the member is written with type arguments, as `Tree.m<T>(x)`.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per kind of base, so the rules read in one place"
    )]
    pub(super) fn type_path(
        &mut self,
        span: Span,
        base: &ast::Expr,
        member: &ast::Ident,
        call: Option<(&[ast::Arg], Span)>,
        (expected, typed): (Expectation, bool),
    ) -> Option<Checked> {
        let (ident, written, angles) = match &base.kind {
            ast::ExprKind::Name(name) => (
                ast::Ident {
                    name: *name,
                    span: base.span,
                },
                &[][..],
                None,
            ),
            ast::ExprKind::Applied {
                name,
                types,
                angles,
            } => (name.clone(), &types[..], Some(*angles)),
            _ => return None,
        };
        let name = ident.name;
        let site = Site {
            name: &ident,
            written,
            angles: angles.unwrap_or(base.span),
            parens: None,
            expected,
        };
        let at = if call.is_some() {
            Position::PathCall
        } else {
            Position::Path
        };
        let mut alias = None;
        match self.meaning(name, names::Site::new(at, angles.is_some())) {
            Resolved::Item(ItemId::Enum(id)) => {
                self.deprecated_use(ident.span, super::attribute::DeprecatedDecl::Enum(id));
                let generic = !self.enums[id.0].type_params.is_empty();
                if let Some(angles) = angles.filter(|_| !generic) {
                    self.not_generic(name, angles);
                }
                return Some(self.enum_path(span, id, member, call, (site, typed), None));
            }
            Resolved::Poisoned(_, reported) => {
                self.stray(call.map_or(&[], |(args, _)| args));
                let reported = self.poison_token(reported, span);
                return Some(Err(Poisoned::untyped(reported)));
            }
            Resolved::OptionType => {
                return Some(self.option_path(span, site, member, call, None));
            }
            // An alias is the type that it names, unless a local takes the name.
            Resolved::Item(ItemId::Alias(id)) => {
                if let Some(checked) = self.alias_path(span, site, member, call, typed) {
                    self.deprecated_use(ident.span, super::attribute::DeprecatedDecl::Alias(id));
                    return Some(checked);
                }
                alias = Some(id);
            }
            // A struct's method named through the struct is no value. A struct with no type
            // parameters takes no type arguments, as an enum does: that error comes first.
            Resolved::Item(ItemId::Struct(id))
                if self.structs[id.0].methods.contains_key(&member.name) =>
            {
                self.deprecated_use(ident.span, super::attribute::DeprecatedDecl::Struct(id));
                let generic = !self.structs[id.0].type_params.is_empty();
                if let Some(angles) = angles.filter(|_| !generic) {
                    self.not_generic(name, angles);
                }
                return self.struct_path(id, member, call, (site, typed));
            }
            // The base is a value: the value check reports it.
            Resolved::Local { .. }
            | Resolved::Constant(_)
            | Resolved::Item(ItemId::Struct(_) | ItemId::Function(_) | ItemId::Interface(_)) => {
                return None;
            }
            _ => {}
        }
        // Any other base with type arguments is checked as a value, which reports them. An alias
        // of a built-in type took them above, and they fit.
        let applied = self.names.alias(name).is_some() && self.built_in_of(name).is_some();
        if angles.is_some() && !applied {
            return None;
        }
        let written = base.span.to(member.span);
        // An item with the name has returned above, but an alias that did not take the path.
        let declared = self.names.alias(name).is_some();
        if matches!(name.as_str(), "math" | "Math") && !declared {
            if let Some((args, _)) = call {
                return self.math_call(written, member, args, None);
            }
            // A bare method has no value to write; a constant's name maps to `f64`'s.
            let fix = match method_name(member.name.as_str()) {
                Some(_) => None,
                None => Some(MathFix::Constant {
                    name: constant_named(member.name.as_str())?,
                }),
            };
            return Some(Err(Poisoned::untyped(self.report_math(written, fix))));
        }
        let ty = self.built_in_of(name)?;
        if let Some((args, _)) = call {
            if !ty.is_number() || self.built_in_arity(ty, member.name.as_str()).is_none() {
                return None;
            }
            let checked = self.math_call(written, member, args, Some(ty))?;
            if let Some(id) = alias {
                self.deprecated_use(ident.span, super::attribute::DeprecatedDecl::Alias(id));
            }
            return Some(checked);
        }
        if let Some(id) = alias {
            self.deprecated_use(ident.span, super::attribute::DeprecatedDecl::Alias(id));
        }
        let expr = match ty.number_type() {
            Some(NumberType::Int(int)) => {
                let value = match member.name.as_str() {
                    "min" => int.min(),
                    "max" => int.max(),
                    _ => {
                        let d =
                            no_member(Definition::Constant, ty.to_string(), member, ["min", "max"]);
                        return Some(Err(Poisoned::untyped(self.diagnostics.error(d))));
                    }
                };
                tir::Expr::new(tir::ExprKind::Int(value), int.ty(), span)
            }
            Some(NumberType::Float(float)) => {
                let found = match float {
                    FloatType::F32 => CONSTANTS_F32
                        .iter()
                        .find(|(constant, _)| *constant == member.name.as_str())
                        .map(|&(_, v)| f64::from(v)),
                    FloatType::F64 => CONSTANTS
                        .iter()
                        .find(|(constant, _)| *constant == member.name.as_str())
                        .map(|&(_, v)| v),
                };
                let Some(x) = found else {
                    let names = CONSTANTS.iter().map(|(constant, _)| *constant);
                    let d = no_member(Definition::Constant, ty.to_string(), member, names);
                    return Some(Err(Poisoned::untyped(self.diagnostics.error(d))));
                };
                tir::Expr::new(tir::ExprKind::Float(x), ty, span)
            }
            None => {
                let d = no_member(Definition::Constant, ty.to_string(), member, []);
                return Some(Err(Poisoned::untyped(self.diagnostics.error(d))));
            }
        };
        // An alias of a number type with a parameter that its constant does not bind (E0050).
        if angles.is_none()
            && let Via::To(through) = self.through(name)
            && !through.params.is_empty()
        {
            let reported = self.report_unbound_alias(site, &through, Some((member, false)));
            return Some(Err(Poisoned::untyped(reported)));
        }
        Some(Ok(expr))
    }

    /// Reports the math idiom written at `written`, with `fix` if it has one.
    fn report_math(&mut self, written: Span, fix: Option<MathFix>) -> Reported {
        self.error(DiagnosticKind::MathIdiom { written, fix })
    }

    /// `written(args)`, where `written` is `math.member`, `Math.member` or `<T>.member`. Reports
    /// the math idiom when `member` is a method of the number type, else returns `None`.
    /// Shows `receiver.member(rest)` when the first argument has `target` and the method, and the
    /// other arguments fit its parameters.
    fn math_call(
        &mut self,
        written: Span,
        member: &ast::Ident,
        args: &[ast::Arg],
        target: Option<Type>,
    ) -> Option<Checked> {
        let name = match target {
            Some(ty) => {
                if is_shift_right_zero(ty, member.name.as_str()) {
                    SHIFT_RIGHT_ZERO
                } else if let Some((op, _)) = method(ty, member.name.as_str()) {
                    op.name()
                } else if self.built_in_arity(ty, member.name.as_str()).is_some() {
                    member.name.as_str()
                } else {
                    return None;
                }
            }
            None => method_name(member.name.as_str())?,
        };
        let fix = self.method_fix(name, args, target);
        Some(Err(Poisoned::untyped(self.report_math(written, fix))))
    }

    /// The help of a call to `name` with `args`, or `None` where it is no sure rewrite.
    /// Checks each argument once.
    fn method_fix(
        &mut self,
        name: &str,
        args: &[ast::Arg],
        target: Option<Type>,
    ) -> Option<MathFix> {
        let labeled = args.iter().any(|arg| arg.label.is_some());
        let Some((first, rest)) = args.split_first().filter(|_| !labeled) else {
            self.stray(args);
            return None;
        };
        let receiver = self.expr(&first.value, Expectation::Poisoned);
        let Some((ty, params)) = receiver.ok().and_then(|r| {
            let ty = self.table.default_open(r.ty);
            if target.is_some_and(|want| ty != want) {
                return None;
            }
            Some((ty, self.built_in_arity(ty, name)?))
        }) else {
            self.stray(rest);
            return None;
        };
        let receiver = first.value.span;
        if !self.number_arguments(
            ty,
            params,
            has_method(ty, name).map_or(ParamType::Receiver, |(_, p)| p),
            rest,
        ) {
            return None;
        }
        let wrap = !postfix(&first.value);
        let (open, close) = if wrap { ("(", ")") } else { ("", "") };
        let text = self.source.quote(receiver)?;
        let tail = match rest.last() {
            Some(last) => self
                .source
                .quote(Span::new(rest[0].value.span.start(), last.value.span.end()))?,
            None => String::new(),
        };
        Some(MathFix::Method {
            form: format!("{open}{text}{close}.{name}({tail})"),
        })
    }

    /// Checks `rest`, the arguments after a receiver of type `ty` of a method with `params`
    /// parameters of type `param_ty`, each once.
    pub(super) fn number_arguments(
        &mut self,
        ty: Type,
        params: usize,
        param_ty: ParamType,
        rest: &[ast::Arg],
    ) -> bool {
        let want = param_ty.resolve(ty);
        let checked: Vec<_> = rest
            .iter()
            .map(|arg| self.expr(&arg.value, Expectation::Required(want, Origin::None)))
            .collect();
        rest.len() == params
            && checked.iter().all(|checked| {
                checked
                    .as_ref()
                    .is_ok_and(|checked| self.table.default_open(checked.ty) == want)
            })
    }

    /// Warns about `lhs == rhs`, or `!=` when `negated`, when a side is `f32.nan` or `f64.nan`:
    /// no number equals it, so the answer is fixed. Each side is its source and its checked form.
    /// A float on the other side is tested with `is_nan()`; an optional float is not, as the call
    /// would not check it. A side that failed, or has another type, is reported elsewhere.
    pub(super) fn nan_comparison(
        &mut self,
        negated: bool,
        lhs: (&ast::Expr, &Checked),
        rhs: (&ast::Expr, &Checked),
    ) {
        // `f32.nan` and `f64.nan` are the only members that check to a `nan`. Beside an optional
        // float the join wraps it.
        let nan_float = |(e, checked): (&ast::Expr, &Checked)| -> Option<FloatType> {
            if !matches!(e.kind, ast::ExprKind::Field { .. }) {
                return None;
            }
            let checked = checked.as_ref().ok()?;
            let (kind, ty) = match &checked.kind {
                tir::ExprKind::Wrap(inner) => (&inner.kind, inner.ty),
                kind => (kind, checked.ty),
            };
            matches!(kind, tir::ExprKind::Float(x) if x.is_nan())
                .then_some(ty.float_type())
                .flatten()
        };
        let (nan_ty, other) = if let Some(ty) = nan_float(lhs) {
            (ty, rhs)
        } else if let Some(ty) = nan_float(rhs) {
            (ty, lhs)
        } else {
            return;
        };
        let fix = match other.1.as_ref().ok().map(|checked| checked.ty) {
            Some(ty) if ty.float_type() == Some(nan_ty) => Some(NanFix {
                other: other.0.span,
                wrap: !postfix(other.0),
            }),
            Some(ty) if matches!(ty.kind(), TypeKind::Optional(inner) if inner.float_type() == Some(nan_ty)) => {
                None
            }
            _ => return,
        };
        let at = lhs.0.span.to(rhs.0.span);
        self.body.state.nans += 1;
        self.diagnostics.warn(DiagnosticKind::NanComparison {
            ty: nan_ty.name(),
            at,
            negated,
            fix,
        });
    }

    /// `receiver.method(args)` on an `f32` or `f64`, or on an integer type that the prelude gives
    /// no method of that name.
    pub(super) fn number_method(
        &mut self,
        span: Span,
        receiver: Checked,
        ty: Type,
        method: &ast::Ident,
        args: &[ast::Arg],
    ) -> Checked {
        if is_shift_right_zero(ty, method.name.as_str()) {
            if args.len() != 1 {
                let d = DiagnosticKind::ArgumentCount {
                    name: self.method_name(ty, method.name.as_str()),
                    want: 1,
                    want_max: None,
                    found: args.len(),
                    at: span,
                };
                return self.rejected(d.into(), args, Some(ty));
            }
            let labeled = self.labels(args);
            let (rhs, mismatched) = self.operand(
                &args[0].value,
                Expectation::Required(Type::I64, Origin::ShiftAmount),
            );
            let kind =
                unlabeled(receiver.and_then(|l| rhs.map(|r| (l, r))), labeled).map(|(lhs, rhs)| {
                    let op = self.check_shift_amount(tir::BinaryOp::ShrZero, span, ty, &rhs);
                    tir::ExprKind::Binary {
                        op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                        cover: None,
                    }
                });
            return typed(span, ty, mismatched, kind);
        }
        let Some(&(op, _, params, param_ty, result_ty)) = METHODS
            .iter()
            .find(|(op, class, ..)| class.matches(ty) && op.name() == method.name.as_str())
        else {
            if let Some(&reported) = self.rejected_methods.get(&method.name) {
                return self.call_of_rejected_method(method, args, reported);
            }
            let owner = self.type_name(ty);
            let mut names: Vec<&str> = METHODS
                .iter()
                .filter(|(_, class, ..)| class.matches(ty))
                .map(|(op, ..)| op.name())
                .collect();
            if ty.int_type().is_some_and(IntType::is_signed) {
                names.push(SHIFT_RIGHT_ZERO);
            }
            if ty.is_int() {
                names.extend(self.prelude_method_names(ty));
            }
            let d = no_member(Definition::Method, owner, method, names);
            return self.rejected_lookup(d, method, args);
        };
        let result = result_ty.resolve(ty);
        if args.len() != params {
            let d = DiagnosticKind::ArgumentCount {
                name: self.method_name(ty, method.name.as_str()),
                want: params,
                want_max: None,
                found: args.len(),
                at: span,
            };
            return self.rejected(d.into(), args, Some(result));
        }
        let labeled = self.labels(args);
        let want = param_ty.resolve(ty);
        // A mismatched operand is a failed one.
        let checked: Vec<_> = args
            .iter()
            .map(|arg| {
                self.operand(&arg.value, Expectation::Required(want, Origin::None))
                    .0
            })
            .collect();
        let operands: Result<Vec<_>, Poisoned> = std::iter::once(receiver).chain(checked).collect();
        // Never an owned reference, so no operand needs `spill`.
        let kind =
            unlabeled(operands, labeled).map(|operands| tir::ExprKind::Math { op, operands });
        typed(span, result, false, kind)
    }
}
