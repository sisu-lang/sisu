//! Float methods: an LLVM intrinsic each, except `hypot`, which is the one `libm` call.

use inkwell::FloatPredicate;
use inkwell::intrinsics::Intrinsic;
use inkwell::types::FloatType as LlvmFloatType;
use inkwell::values::{BasicValueEnum, FloatValue, FunctionValue, IntValue};

use super::{Codegen, POSITIONED};
use crate::tir::MathOp;

impl<'ctx> Codegen<'ctx, '_> {
    /// `operands[0].op(operands[1..])`, the operands evaluated left to right. `min`, `max` and
    /// `clamp` on floats are `minimumnum` and `maximumnum`, never `minnum` or `maxnum`: those
    /// leave the sign of a zero result unspecified, and LLVM picks it differently at `-O0` and
    /// `-O2`. With `lo` above `hi`, `clamp` gives `hi`, as `min(max(x, lo), hi)` does. The
    /// operands are floats: integer `min`, `max` and `clamp` are the prelude's.
    pub(super) fn math(
        &self,
        op: MathOp,
        operands: &[BasicValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        if operands[0].is_int_value() {
            return self.int_math(op, operands).into();
        }
        let x = operands[0].into_float_value();
        let float_type = x.get_type();
        let infinity = float_type.const_float(f64::INFINITY);
        match op {
            MathOp::Hypot => {
                let func = if float_type == self.context.f32_type() {
                    self.hypotf()
                } else {
                    self.hypot()
                };
                self.call_float(func, operands).into()
            }
            MathOp::Clamp => {
                let floor = self.intrinsic("maximumnum", float_type, &[x.into(), operands[1]]);
                self.intrinsic("minimumnum", float_type, &[floor.into(), operands[2]])
                    .into()
            }
            MathOp::IsNan => self.float_compare(FloatPredicate::UNO, x, x).into(),
            MathOp::IsFinite => {
                let magnitude = self.intrinsic("fabs", float_type, &[x.into()]);
                self.float_compare(FloatPredicate::OLT, magnitude, infinity) // spellchecker:disable-line
                    .into()
            }
            MathOp::IsInfinite => {
                let magnitude = self.intrinsic("fabs", float_type, &[x.into()]);
                self.float_compare(FloatPredicate::OEQ, magnitude, infinity)
                    .into()
            }
            MathOp::CountOnes
            | MathOp::LeadingZeros
            | MathOp::TrailingZeros
            | MathOp::RotateLeft
            | MathOp::RotateRight
            | MathOp::WrappingAdd
            | MathOp::WrappingSub
            | MathOp::WrappingMul => {
                unreachable!("integer math ops should take `int_math` above")
            }
            _ => {
                let name = match op {
                    MathOp::Abs => "fabs",
                    MathOp::Ln => "log",
                    MathOp::Min => "minimumnum",
                    MathOp::Max => "maximumnum",
                    op => op.name(),
                };
                self.intrinsic(name, float_type, operands).into()
            }
        }
    }

    /// Lowers integer bit-count, rotation, and wrapping arithmetic methods.
    fn int_math(&self, op: MathOp, operands: &[BasicValueEnum<'ctx>]) -> IntValue<'ctx> {
        let x = operands[0].into_int_value();
        let int_ty = x.get_type();
        let i64_ty = self.context.i64_type();
        let zext_i64 = |v: IntValue<'ctx>| {
            if int_ty.get_bit_width() < 64 {
                self.builder
                    .build_int_z_extend(v, i64_ty, "zext")
                    .expect(POSITIONED)
            } else {
                v
            }
        };
        let trunc_amt = |n: IntValue<'ctx>| {
            if int_ty.get_bit_width() < 64 {
                self.builder
                    .build_int_truncate(n, int_ty, "rotamt")
                    .expect(POSITIONED)
            } else {
                n
            }
        };
        let call_intrinsic = |name: &str, args: &[BasicValueEnum<'ctx>]| {
            let func = Intrinsic::find(name)
                .expect("LLVM should provide integer bit intrinsic")
                .get_declaration(&self.module, &[int_ty.into()])
                .expect("integer bit intrinsic should overload on int type");
            let mut buf = [args[0].into(); 3];
            for (slot, &arg) in buf.iter_mut().zip(args) {
                *slot = arg.into();
            }
            self.builder
                .build_call(func, &buf[..args.len()], "intmath")
                .expect(POSITIONED)
                .try_as_basic_value()
                .basic()
                .expect("integer bit intrinsic should return an int")
                .into_int_value()
        };
        match op {
            MathOp::CountOnes => zext_i64(call_intrinsic("llvm.ctpop", &[x.into()])),
            MathOp::LeadingZeros => {
                let is_zero_poison = self.context.bool_type().const_zero();
                zext_i64(call_intrinsic(
                    "llvm.ctlz",
                    &[x.into(), is_zero_poison.into()],
                ))
            }
            MathOp::TrailingZeros => {
                let is_zero_poison = self.context.bool_type().const_zero();
                zext_i64(call_intrinsic(
                    "llvm.cttz",
                    &[x.into(), is_zero_poison.into()],
                ))
            }
            MathOp::RotateLeft => {
                let amt = trunc_amt(operands[1].into_int_value());
                call_intrinsic("llvm.fshl", &[x.into(), x.into(), amt.into()])
            }
            MathOp::RotateRight => {
                let amt = trunc_amt(operands[1].into_int_value());
                call_intrinsic("llvm.fshr", &[x.into(), x.into(), amt.into()])
            }
            MathOp::WrappingAdd => self
                .builder
                .build_int_add(x, operands[1].into_int_value(), "wadd")
                .expect(POSITIONED),
            MathOp::WrappingSub => self
                .builder
                .build_int_sub(x, operands[1].into_int_value(), "wsub")
                .expect(POSITIONED),
            MathOp::WrappingMul => self
                .builder
                .build_int_mul(x, operands[1].into_int_value(), "wmul")
                .expect(POSITIONED),
            MathOp::Abs
            | MathOp::Sqrt
            | MathOp::Floor
            | MathOp::Ceil
            | MathOp::Trunc
            | MathOp::Round
            | MathOp::Sin
            | MathOp::Cos
            | MathOp::Tan
            | MathOp::Asin
            | MathOp::Acos
            | MathOp::Atan
            | MathOp::Atan2
            | MathOp::Exp
            | MathOp::Ln
            | MathOp::Log10
            | MathOp::Log2
            | MathOp::Pow
            | MathOp::Hypot
            | MathOp::Min
            | MathOp::Max
            | MathOp::Clamp
            | MathOp::IsNan
            | MathOp::IsFinite
            | MathOp::IsInfinite => unreachable!("only integer math ops should reach `int_math`"),
        }
    }

    /// The call of `llvm.<name>` on `float_type`.
    fn intrinsic(
        &self,
        name: &str,
        float_type: LlvmFloatType<'ctx>,
        args: &[BasicValueEnum<'ctx>],
    ) -> FloatValue<'ctx> {
        let function = Intrinsic::find(&format!("llvm.{name}"))
            .expect("LLVM should provide an intrinsic for each float method by name")
            .get_declaration(&self.module, &[float_type.into()])
            .expect("the math intrinsics should be overloaded on a float type");
        self.call_float(function, args)
    }

    fn call_float(
        &self,
        function: FunctionValue<'ctx>,
        args: &[BasicValueEnum<'ctx>],
    ) -> FloatValue<'ctx> {
        // The `f64` methods take at most two arguments, so the call needs no `Vec`.
        let mut buffer = [args[0].into(); 2];
        for (slot, &arg) in buffer.iter_mut().zip(args) {
            *slot = arg.into();
        }
        self.builder
            .build_call(function, &buffer[..args.len()], "math")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("a math function should return an `f64`")
            .into_float_value()
    }

    /// `float hypotf(float, float)` from `libm`, declared on first use.
    fn hypotf(&self) -> FunctionValue<'ctx> {
        self.module.get_function("hypotf").unwrap_or_else(|| {
            let f32_type = self.context.f32_type();
            let fn_type = f32_type.fn_type(&[f32_type.into(), f32_type.into()], false);
            self.module.add_function("hypotf", fn_type, None)
        })
    }

    /// `double hypot(double, double)` from `libm`, declared on first use.
    fn hypot(&self) -> FunctionValue<'ctx> {
        self.module.get_function("hypot").unwrap_or_else(|| {
            let f64_type = self.context.f64_type();
            let fn_type = f64_type.fn_type(&[f64_type.into(), f64_type.into()], false);
            self.module.add_function("hypot", fn_type, None)
        })
    }
}
