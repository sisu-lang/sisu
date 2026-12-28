//! Float methods: an LLVM intrinsic each, except `hypot`, which is the one `libm` call.

use inkwell::FloatPredicate;
use inkwell::intrinsics::Intrinsic;
use inkwell::types::FloatType as LlvmFloatType;
use inkwell::values::{BasicValueEnum, FloatValue, FunctionValue};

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
