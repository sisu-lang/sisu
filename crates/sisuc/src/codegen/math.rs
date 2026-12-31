//! Float methods: an LLVM intrinsic each, except `hypot`, which is the one `libm` call.

use inkwell::intrinsics::Intrinsic;
use inkwell::module::Linkage;
use inkwell::targets::ByteOrdering;
use inkwell::types::{BasicType, FloatType as LlvmFloatType};
use inkwell::values::{BasicValue, BasicValueEnum, FloatValue, FunctionValue, IntValue};
use inkwell::{FloatPredicate, IntPredicate};

use super::{Codegen, POSITIONED};
use crate::number::{FloatType, IntType, NumberType};
use crate::tir::{Endian, MathOp, Type};

impl<'ctx> Codegen<'ctx, '_> {
    /// `operands[0].op(operands[1..])`, the operands evaluated left to right. `min`, `max` and
    /// `clamp` on floats are `minimumnum` and `maximumnum`, never `minnum` or `maxnum`: those
    /// leave the sign of a zero result unspecified, and LLVM picks it differently at `-O0` and
    /// `-O2`. With `lo` above `hi`, `clamp` gives `hi`, as `min(max(x, lo), hi)` does. The
    /// operands are floats: integer `min`, `max` and `clamp` are the prelude's.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive match over every MathOp variant keeps dispatch in one place"
    )]
    pub(super) fn math(
        &self,
        op: MathOp,
        operand_ty: Type,
        result_ty: Type,
        operands: &[BasicValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        if op == MathOp::FromBits {
            let float_ty = self
                .llvm_type(result_ty)
                .expect("from_bits should return a float type");
            return self
                .builder
                .build_bit_cast(operands[0], float_ty, "from_bits")
                .expect(POSITIONED);
        }
        if let Some(int) = operand_ty.int_type() {
            return self.int_math(op, int, result_ty, operands);
        }
        let x = operands[0].into_float_value();
        let float_type = x.get_type();
        let infinity = float_type.const_float(f64::INFINITY);
        match op {
            MathOp::ToBits => {
                let int_ty = self
                    .llvm_type(result_ty)
                    .expect("to_bits should return an integer type");
                self.builder
                    .build_bit_cast(operands[0], int_ty, "to_bits")
                    .expect(POSITIONED)
            }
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
            MathOp::Abs => self.intrinsic("fabs", float_type, operands).into(),
            MathOp::Ln => self.intrinsic("log", float_type, operands).into(),
            MathOp::Min => self.intrinsic("minimumnum", float_type, operands).into(),
            MathOp::Max => self.intrinsic("maximumnum", float_type, operands).into(),
            MathOp::Sqrt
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
            | MathOp::Log10
            | MathOp::Log2
            | MathOp::Pow => self.intrinsic(op.name(), float_type, operands).into(),
            MathOp::CountOnes
            | MathOp::LeadingZeros
            | MathOp::TrailingZeros
            | MathOp::RotateLeft
            | MathOp::RotateRight
            | MathOp::WrappingAdd
            | MathOp::WrappingSub
            | MathOp::WrappingMul
            | MathOp::CheckedAdd
            | MathOp::CheckedSub
            | MathOp::CheckedMul
            | MathOp::CheckedDiv
            | MathOp::CheckedRem
            | MathOp::CheckedShl
            | MathOp::CheckedShr
            | MathOp::CheckedNeg
            | MathOp::CheckedAbs
            | MathOp::SaturatingAdd
            | MathOp::SaturatingSub
            | MathOp::SaturatingMul
            | MathOp::SaturatingNeg
            | MathOp::SaturatingAbs
            | MathOp::WrappingNeg
            | MathOp::WrappingAbs
            | MathOp::WrappingShl
            | MathOp::WrappingShr
            | MathOp::CountZeros
            | MathOp::LeadingOnes
            | MathOp::TrailingOnes
            | MathOp::SwapBytes
            | MathOp::ReverseBits
            | MathOp::FromBits => {
                unreachable!("non-float math ops should be handled above")
            }
        }
    }

    /// Lowers integer checked, saturating, wrapping, rotation, and bit methods branchlessly.
    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per integer math op keeps the branchless lowerings together"
    )]
    fn int_math(
        &self,
        op: MathOp,
        int: IntType,
        result_ty: Type,
        operands: &[BasicValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        let x = operands[0].into_int_value();
        let int_ty = x.get_type();
        let bit_width = int_ty.get_bit_width();
        let width_u64 = u64::from(bit_width);
        let signed = int.is_signed();
        let i64_ty = self.context.i64_type();
        let false_i1 = self.context.bool_type().const_zero();
        let zero = int_ty.const_zero();
        let one = int_ty.const_int(1, false);
        let all_ones = int_ty.const_all_ones();
        let smin = int_ty.const_int(1_u64 << (bit_width - 1), false);
        let smax = int_ty.const_int((1_u64 << (bit_width - 1)) - 1, false);
        let zext_i64 = |v: IntValue<'ctx>| {
            if bit_width < 64 {
                self.builder
                    .build_int_z_extend(v, i64_ty, "zext")
                    .expect(POSITIONED)
            } else {
                v
            }
        };
        let trunc_amt = |n: IntValue<'ctx>| {
            if bit_width < 64 {
                self.builder
                    .build_int_truncate(n, int_ty, "shamt")
                    .expect(POSITIONED)
            } else {
                n
            }
        };
        let shift_mask = |n: IntValue<'ctx>| {
            let mask = i64_ty.const_int(width_u64 - 1, false);
            let masked = self.builder.build_and(n, mask, "shmask").expect(POSITIONED);
            trunc_amt(masked)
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
        let checked_ovf = |intrinsic: &str, lhs: IntValue<'ctx>, rhs: IntValue<'ctx>| {
            let (val, ovf) = self.overflowing(intrinsic, lhs, rhs);
            let ok = self.builder.build_not(ovf, "ok").expect(POSITIONED);
            self.optional(result_ty, ok, val.into())
        };
        match op {
            MathOp::CountOnes => zext_i64(call_intrinsic("llvm.ctpop", &[x.into()])).into(),
            MathOp::CountZeros => {
                let inv = self.builder.build_not(x, "inv").expect(POSITIONED);
                zext_i64(call_intrinsic("llvm.ctpop", &[inv.into()])).into()
            }
            MathOp::LeadingZeros => {
                zext_i64(call_intrinsic("llvm.ctlz", &[x.into(), false_i1.into()])).into()
            }
            MathOp::LeadingOnes => {
                let inv = self.builder.build_not(x, "inv").expect(POSITIONED);
                zext_i64(call_intrinsic("llvm.ctlz", &[inv.into(), false_i1.into()])).into()
            }
            MathOp::TrailingZeros => {
                zext_i64(call_intrinsic("llvm.cttz", &[x.into(), false_i1.into()])).into()
            }
            MathOp::TrailingOnes => {
                let inv = self.builder.build_not(x, "inv").expect(POSITIONED);
                zext_i64(call_intrinsic("llvm.cttz", &[inv.into(), false_i1.into()])).into()
            }
            MathOp::SwapBytes => {
                if bit_width == 8 {
                    x.into()
                } else {
                    call_intrinsic("llvm.bswap", &[x.into()]).into()
                }
            }
            MathOp::ReverseBits => call_intrinsic("llvm.bitreverse", &[x.into()]).into(),
            MathOp::RotateLeft => {
                let amt = trunc_amt(operands[1].into_int_value());
                call_intrinsic("llvm.fshl", &[x.into(), x.into(), amt.into()]).into()
            }
            MathOp::RotateRight => {
                let amt = trunc_amt(operands[1].into_int_value());
                call_intrinsic("llvm.fshr", &[x.into(), x.into(), amt.into()]).into()
            }
            MathOp::WrappingAdd => self
                .builder
                .build_int_add(x, operands[1].into_int_value(), "wadd")
                .expect(POSITIONED)
                .into(),
            MathOp::WrappingSub => self
                .builder
                .build_int_sub(x, operands[1].into_int_value(), "wsub")
                .expect(POSITIONED)
                .into(),
            MathOp::WrappingMul => self
                .builder
                .build_int_mul(x, operands[1].into_int_value(), "wmul")
                .expect(POSITIONED)
                .into(),
            MathOp::WrappingNeg => self
                .builder
                .build_int_sub(zero, x, "wneg")
                .expect(POSITIONED)
                .into(),
            MathOp::WrappingAbs => call_intrinsic("llvm.abs", &[x.into(), false_i1.into()]).into(),
            MathOp::WrappingShl => {
                let amt = shift_mask(operands[1].into_int_value());
                self.builder
                    .build_left_shift(x, amt, "wshl")
                    .expect(POSITIONED)
                    .into()
            }
            MathOp::WrappingShr => {
                let amt = shift_mask(operands[1].into_int_value());
                self.builder
                    .build_right_shift(x, amt, signed, "wshr")
                    .expect(POSITIONED)
                    .into()
            }
            MathOp::SaturatingAdd => {
                let name = if signed {
                    "llvm.sadd.sat"
                } else {
                    "llvm.uadd.sat"
                };
                call_intrinsic(name, &[x.into(), operands[1]]).into()
            }
            MathOp::SaturatingSub => {
                let name = if signed {
                    "llvm.ssub.sat"
                } else {
                    "llvm.usub.sat"
                };
                call_intrinsic(name, &[x.into(), operands[1]]).into()
            }
            MathOp::SaturatingMul => {
                let rhs = operands[1].into_int_value();
                let name = if signed {
                    "llvm.smul.with.overflow"
                } else {
                    "llvm.umul.with.overflow"
                };
                let (val, ovf) = self.overflowing(name, x, rhs);
                let limit = if signed {
                    let xor = self.builder.build_xor(x, rhs, "sign").expect(POSITIONED);
                    let neg = self
                        .builder
                        .build_int_compare(IntPredicate::SLT, xor, zero, "neg")
                        .expect(POSITIONED);
                    self.builder
                        .build_select(neg, smin, smax, "limit")
                        .expect(POSITIONED)
                        .into_int_value()
                } else {
                    all_ones
                };
                self.builder
                    .build_select(ovf, limit, val, "smul_sat")
                    .expect(POSITIONED)
            }
            MathOp::SaturatingNeg => {
                call_intrinsic("llvm.ssub.sat", &[zero.into(), x.into()]).into()
            }
            MathOp::SaturatingAbs => {
                let neg = self
                    .builder
                    .build_int_compare(IntPredicate::SLT, x, zero, "neg")
                    .expect(POSITIONED);
                let sat_neg = call_intrinsic("llvm.ssub.sat", &[zero.into(), x.into()]);
                self.builder
                    .build_select(neg, sat_neg, x, "sabs_sat")
                    .expect(POSITIONED)
            }
            MathOp::CheckedAdd => checked_ovf(
                if signed {
                    "llvm.sadd.with.overflow"
                } else {
                    "llvm.uadd.with.overflow"
                },
                x,
                operands[1].into_int_value(),
            ),
            MathOp::CheckedSub => checked_ovf(
                if signed {
                    "llvm.ssub.with.overflow"
                } else {
                    "llvm.usub.with.overflow"
                },
                x,
                operands[1].into_int_value(),
            ),
            MathOp::CheckedMul => checked_ovf(
                if signed {
                    "llvm.smul.with.overflow"
                } else {
                    "llvm.umul.with.overflow"
                },
                x,
                operands[1].into_int_value(),
            ),
            MathOp::CheckedDiv | MathOp::CheckedRem => {
                let rhs = operands[1].into_int_value();
                let is_zero = self
                    .builder
                    .build_int_compare(IntPredicate::EQ, rhs, zero, "divzero")
                    .expect(POSITIONED);
                let bad = if signed {
                    let is_min = self
                        .builder
                        .build_int_compare(IntPredicate::EQ, x, smin, "ismin")
                        .expect(POSITIONED);
                    let is_neg_one = self
                        .builder
                        .build_int_compare(IntPredicate::EQ, rhs, all_ones, "isneg1")
                        .expect(POSITIONED);
                    let ovf = self
                        .builder
                        .build_and(is_min, is_neg_one, "divovf")
                        .expect(POSITIONED);
                    self.builder
                        .build_or(is_zero, ovf, "bad")
                        .expect(POSITIONED)
                } else {
                    is_zero
                };
                let safe_rhs = self
                    .builder
                    .build_select(bad, one, rhs, "saferhs")
                    .expect(POSITIONED)
                    .into_int_value();
                let res = match (op == MathOp::CheckedDiv, signed) {
                    (true, true) => self.builder.build_int_signed_div(x, safe_rhs, "cdiv"),
                    (true, false) => self.builder.build_int_unsigned_div(x, safe_rhs, "cdiv"),
                    (false, true) => self.builder.build_int_signed_rem(x, safe_rhs, "crem"),
                    (false, false) => self.builder.build_int_unsigned_rem(x, safe_rhs, "crem"),
                }
                .expect(POSITIONED);
                let ok = self.builder.build_not(bad, "ok").expect(POSITIONED);
                self.optional(result_ty, ok, res.into())
            }
            MathOp::CheckedNeg => checked_ovf("llvm.ssub.with.overflow", zero, x),
            MathOp::CheckedAbs => {
                let ovf = self
                    .builder
                    .build_int_compare(IntPredicate::EQ, x, smin, "ismin")
                    .expect(POSITIONED);
                let val = call_intrinsic("llvm.abs", &[x.into(), false_i1.into()]);
                let ok = self.builder.build_not(ovf, "ok").expect(POSITIONED);
                self.optional(result_ty, ok, val.into())
            }
            MathOp::CheckedShl | MathOp::CheckedShr => {
                let n = operands[1].into_int_value();
                let width_val = i64_ty.const_int(width_u64, false);
                let ok = self
                    .builder
                    .build_int_compare(IntPredicate::ULT, n, width_val, "shok")
                    .expect(POSITIONED);
                let safe_n = shift_mask(n);
                let val = if op == MathOp::CheckedShl {
                    self.builder
                        .build_left_shift(x, safe_n, "cshl")
                        .expect(POSITIONED)
                } else {
                    self.builder
                        .build_right_shift(x, safe_n, signed, "cshr")
                        .expect(POSITIONED)
                };
                self.optional(result_ty, ok, val.into())
            }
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
            | MathOp::IsInfinite
            | MathOp::ToBits
            | MathOp::FromBits => unreachable!("only integer math ops should reach `int_math`"),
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

    /// Resolves `Endian::Native` against the target's byte ordering.
    fn resolve_endian(&self, endian: Endian) -> Endian {
        match endian {
            Endian::Little => Endian::Little,
            Endian::Big => Endian::Big,
            Endian::Native => match self.target_data.get_byte_ordering() {
                ByteOrdering::LittleEndian => Endian::Little,
                ByteOrdering::BigEndian => Endian::Big,
            },
        }
    }

    /// Returns whether converting `width`-byte values with `endian` needs `llvm.bswap`.
    fn needs_swap(&self, endian: Endian, width: u64) -> bool {
        if width <= 1 {
            return false;
        }
        let target = self.target_data.get_byte_ordering();
        match endian {
            Endian::Little => target != ByteOrdering::LittleEndian,
            Endian::Big => target != ByteOrdering::BigEndian,
            Endian::Native => unreachable!("resolved endian should never be Native"),
        }
    }

    /// Calls `llvm.bswap` on `val` when `needs_swap` is true.
    fn maybe_bswap(&self, val: IntValue<'ctx>, endian: Endian, width: u64) -> IntValue<'ctx> {
        if !self.needs_swap(endian, width) {
            return val;
        }
        let int_ty = val.get_type();
        let func = Intrinsic::find("llvm.bswap")
            .expect("LLVM should provide llvm.bswap")
            .get_declaration(&self.module, &[int_ty.into()])
            .expect("llvm.bswap should overload on int type");
        self.builder
            .build_call(func, &[val.into()], "bswap")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("llvm.bswap should return an int")
            .into_int_value()
    }

    /// Lowers `value.to_{le,be,ne}_bytes()` inline so `-O2` can elide short-lived `[u8]`.
    pub(super) fn to_bytes(
        &self,
        value: BasicValueEnum<'ctx>,
        ty: Type,
        endian: Endian,
    ) -> BasicValueEnum<'ctx> {
        let num = ty
            .number_type()
            .expect("to_bytes should take a numeric type");
        let resolved = self.resolve_endian(endian);
        let (width, int_val) = match num {
            NumberType::Int(int) => (int.bytes(), value.into_int_value()),
            NumberType::Float(float) => {
                let int_ty = match float {
                    FloatType::F32 => self.context.i32_type(),
                    FloatType::F64 => self.context.i64_type(),
                };
                let bits = self
                    .builder
                    .build_bit_cast(value, int_ty, "fbits")
                    .expect(POSITIONED)
                    .into_int_value();
                (float.bytes(), bits)
            }
        };
        let ordered = self.maybe_bswap(int_val, resolved, width);
        let len = self.context.i64_type().const_int(width, false);
        let array = self.alloc_array(Type::U8, len, None);
        let first = self.array_data(Type::U8, array);
        let store = self.builder.build_store(first, ordered).expect(POSITIONED);
        store
            .set_alignment(1)
            .expect("byte-conversion store should accept alignment 1");
        self.make_value(array, first, len)
    }

    /// Lowers `T.from_{le,be,ne}_bytes(bytes)` through an internal `noinline` helper.
    pub(super) fn decode_bytes(
        &self,
        bytes: BasicValueEnum<'ctx>,
        target: NumberType,
        endian: Endian,
    ) -> BasicValueEnum<'ctx> {
        let resolved = self.resolve_endian(endian);
        let helper = self.decode_bytes_helper(target, resolved);
        let args = self.split(Type::array(Type::U8), bytes);
        self.builder
            .build_call(helper, &args, "from_bytes")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("from_bytes helper should return an optional number")
    }

    /// Looks up or emits `@sisu.from_bytes.{le,be}.{name}` as an internal `noinline` helper.
    fn decode_bytes_helper(&self, target: NumberType, endian: Endian) -> FunctionValue<'ctx> {
        let symbol = format!("sisu.from_bytes.{}.{}", endian.suffix(), target.name());
        if let Some(existing) = self.module.get_function(&symbol) {
            return existing;
        }
        let bytes_ty = Type::array(Type::U8);
        let opt_ty = Type::optional(target.ty());
        let params = self.param_types(bytes_ty);
        let ret_ty = self
            .llvm_type(opt_ty)
            .expect("optional number should have an LLVM type");
        let func = self.module.add_function(
            &symbol,
            ret_ty.fn_type(&params, false),
            Some(Linkage::Internal),
        );
        self.mark_noinline(func);

        let saved = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(func, "entry");
        let none_bb = self.context.append_basic_block(func, "none");
        let ok_bb = self.context.append_basic_block(func, "ok");

        let (width, int_ty, float_ty) = match target {
            NumberType::Int(int) => (int.bytes(), self.int_llvm_type(int), None),
            NumberType::Float(float) => match float {
                FloatType::F32 => (
                    float.bytes(),
                    self.context.i32_type(),
                    Some(self.context.f32_type()),
                ),
                FloatType::F64 => (
                    float.bytes(),
                    self.context.i64_type(),
                    Some(self.context.f64_type()),
                ),
            },
        };

        self.builder.position_at_end(entry);
        let bytes = self.joined_params(func, 0, &[bytes_ty])[0];
        let len = self.value_len(bytes);
        let want_len = self.context.i64_type().const_int(width, false);
        let matches = self
            .builder
            .build_int_compare(IntPredicate::EQ, len, want_len, "len_ok")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(matches, ok_bb, none_bb)
            .expect(POSITIONED);

        self.builder.position_at_end(none_bb);
        let zero: BasicValueEnum<'ctx> = match float_ty {
            Some(ft) => ft.const_zero().into(),
            None => int_ty.const_zero().into(),
        };
        let none_val = self.optional(opt_ty, self.context.bool_type().const_zero(), zero);
        self.builder
            .build_return(Some(&none_val))
            .expect(POSITIONED);

        self.builder.position_at_end(ok_bb);
        let ptr = self.value_data(bytes);
        let load = self
            .builder
            .build_load(int_ty, ptr, "raw")
            .expect(POSITIONED);
        load.as_instruction_value()
            .expect("build_load should produce a load instruction")
            .set_alignment(1)
            .expect("byte-conversion load should accept alignment 1");
        let ordered = self.maybe_bswap(load.into_int_value(), endian, width);
        let payload: BasicValueEnum<'ctx> = match float_ty {
            Some(ft) => self
                .builder
                .build_bit_cast(ordered, ft, "fbits")
                .expect(POSITIONED),
            None => ordered.into(),
        };
        let some_val = self.optional(opt_ty, self.context.bool_type().const_all_ones(), payload);
        self.builder
            .build_return(Some(&some_val))
            .expect(POSITIONED);

        if let Some(bb) = saved {
            self.builder.position_at_end(bb);
        }
        func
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
