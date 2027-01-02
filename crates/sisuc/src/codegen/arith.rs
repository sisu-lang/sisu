//! Checked integer operations: arithmetic that panics on overflow or a zero divisor, and
//! comparisons.

use inkwell::AddressSpace;
use inkwell::intrinsics::Intrinsic;
use inkwell::module::Linkage;
use inkwell::values::{BasicValueEnum, FloatValue, FunctionValue, IntValue};
use inkwell::{FloatPredicate, IntPredicate};

use super::{Codegen, POSITIONED, abi};
use crate::diagnostic::Panic;
use crate::number::{FloatType, IntType, NumberType};
use crate::source::Span;
use crate::tir::{BinaryOp, CompareOp, Type, TypeKind};

/// Shift instruction emitted by an internal `noinline` shift helper.
#[derive(Clone, Copy)]
enum ShiftKind {
    Shl,
    Ashr,
    Lshr,
}

impl ShiftKind {
    fn name(self) -> &'static str {
        match self {
            ShiftKind::Shl => "shl",
            ShiftKind::Ashr => "ashr",
            ShiftKind::Lshr => "lshr",
        }
    }
}

impl<'ctx> Codegen<'ctx, '_> {
    /// Emits `lhs op rhs` for two evaluated operands of type `ty`.
    /// Integer ops panic at `span` on overflow or a zero divisor.
    /// Float ops follow IEEE 754 with no fast-math flag.
    /// `&&` and `||` are eager on two `bool` values.
    pub(super) fn binary(
        &self,
        op: BinaryOp,
        ty: Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        match op {
            BinaryOp::And => {
                return self
                    .builder
                    .build_and(lhs.into_int_value(), rhs.into_int_value(), "and")
                    .expect(POSITIONED)
                    .into();
            }
            BinaryOp::Or => {
                return self
                    .builder
                    .build_or(lhs.into_int_value(), rhs.into_int_value(), "or")
                    .expect(POSITIONED)
                    .into();
            }
            BinaryOp::Add
            | BinaryOp::AddUnchecked
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::ShlUnchecked
            | BinaryOp::Shr
            | BinaryOp::ShrUnchecked
            | BinaryOp::ShrZero
            | BinaryOp::ShrZeroUnchecked => {}
        }
        let int = match ty
            .number_type()
            .expect("the checker should emit binary arithmetic only on numbers")
        {
            NumberType::Float(_) => {
                return self
                    .float_binary(op, lhs.into_float_value(), rhs.into_float_value())
                    .into();
            }
            NumberType::Int(int) => int,
        };
        let (l, r) = (lhs.into_int_value(), rhs.into_int_value());
        let signed = int.is_signed();
        let intrinsic = |name| {
            format!(
                "llvm.{}{name}.with.overflow",
                if signed { 's' } else { 'u' }
            )
        };
        match op {
            BinaryOp::Add => self.checked(&intrinsic("add"), l, r, span),
            BinaryOp::AddUnchecked => self
                .builder
                .build_int_nsw_add(l, r, "step")
                .expect(POSITIONED),
            BinaryOp::Sub => self.checked(&intrinsic("sub"), l, r, span),
            BinaryOp::Mul => self.checked(&intrinsic("mul"), l, r, span),
            BinaryOp::Div | BinaryOp::Rem => self.division(op == BinaryOp::Rem, signed, l, r, span),
            BinaryOp::BitAnd => self.builder.build_and(l, r, "band").expect(POSITIONED),
            BinaryOp::BitOr => self.builder.build_or(l, r, "bor").expect(POSITIONED),
            BinaryOp::BitXor => self.builder.build_xor(l, r, "bxor").expect(POSITIONED),
            BinaryOp::ShlUnchecked => {
                let amt = self.trunc_shift_amount(r, int);
                self.builder
                    .build_left_shift(l, amt, "shl")
                    .expect(POSITIONED)
            }
            BinaryOp::ShrUnchecked => {
                let amt = self.trunc_shift_amount(r, int);
                self.builder
                    .build_right_shift(l, amt, signed, "shr")
                    .expect(POSITIONED)
            }
            BinaryOp::ShrZeroUnchecked => {
                let amt = self.trunc_shift_amount(r, int);
                self.builder
                    .build_right_shift(l, amt, false, "lshr")
                    .expect(POSITIONED)
            }
            BinaryOp::Shl => self.call_shift_helper(ShiftKind::Shl, int, l, r, span),
            BinaryOp::Shr => self.call_shift_helper(
                if signed {
                    ShiftKind::Ashr
                } else {
                    ShiftKind::Lshr
                },
                int,
                l,
                r,
                span,
            ),
            BinaryOp::ShrZero => self.call_shift_helper(ShiftKind::Lshr, int, l, r, span),
            BinaryOp::And | BinaryOp::Or => {
                unreachable!("`&&` and `||` should be handled above")
            }
        }
        .into()
    }

    /// Truncates an `i64` shift amount to `int`'s LLVM integer width when narrower than 64 bits.
    fn trunc_shift_amount(&self, amount: IntValue<'ctx>, int: IntType) -> IntValue<'ctx> {
        let target = self.int_llvm_type(int);
        if int.bytes() < 8 {
            self.builder
                .build_int_truncate(amount, target, "shamt")
                .expect(POSITIONED)
        } else {
            amount
        }
    }

    /// Calls the internal `noinline` shift helper for `(kind, int)` with the panic site of `span`.
    fn call_shift_helper(
        &self,
        kind: ShiftKind,
        int: IntType,
        lhs: IntValue<'ctx>,
        rhs: IntValue<'ctx>,
        span: Span,
    ) -> IntValue<'ctx> {
        let helper = self.shift_helper(kind, int);
        let (loc_ptr, loc_len) = match self.caller.get() {
            Some(caller) => caller,
            None => self.text(&self.location(span)),
        };
        self.builder
            .build_call(
                helper,
                &[lhs.into(), rhs.into(), loc_ptr.into(), loc_len.into()],
                "shift",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("shift helper should return an integer")
            .into_int_value()
    }

    /// Looks up or emits `@sisu.shift.{shl,ashr,lshr}.{name}` as an internal `noinline` helper.
    fn shift_helper(&self, kind: ShiftKind, int: IntType) -> FunctionValue<'ctx> {
        let symbol = format!("sisu.shift.{}.{}", kind.name(), int.name());
        if let Some(existing) = self.module.get_function(&symbol) {
            return existing;
        }
        let int_ty = self.int_llvm_type(int);
        let i64_ty = self.context.i64_type();
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let fn_ty = int_ty.fn_type(
            &[int_ty.into(), i64_ty.into(), ptr_ty.into(), i64_ty.into()],
            false,
        );
        let func = self
            .module
            .add_function(&symbol, fn_ty, Some(Linkage::Internal));
        self.mark_noinline(func);

        let saved = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(func, "entry");
        let panic_bb = self.context.append_basic_block(func, "panic");
        let ok_bb = self.context.append_basic_block(func, "ok");

        let x = func
            .get_nth_param(0)
            .expect("shift helper should take param 0")
            .into_int_value();
        let n = func
            .get_nth_param(1)
            .expect("shift helper should take param 1")
            .into_int_value();
        let loc_ptr = func
            .get_nth_param(2)
            .expect("shift helper should take param 2")
            .into_pointer_value();
        let loc_len = func
            .get_nth_param(3)
            .expect("shift helper should take param 3")
            .into_int_value();

        self.builder.position_at_end(entry);
        let width = i64_ty.const_int(int.bytes() * 8, false);
        let oob = self
            .builder
            .build_int_compare(IntPredicate::UGE, n, width, "oob")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(oob, panic_bb, ok_bb)
            .expect(POSITIONED);

        self.builder.position_at_end(panic_bb);
        let panic_fn = self
            .module
            .get_function("sisu_panic_shift")
            .unwrap_or_else(|| abi::declare(&self.module, abi::row("sisu_panic_shift")));
        let (ty_ptr, ty_len) = self.text(int.name());
        self.builder
            .build_call(
                panic_fn,
                &[
                    loc_ptr.into(),
                    loc_len.into(),
                    n.into(),
                    ty_ptr.into(),
                    ty_len.into(),
                ],
                "",
            )
            .expect(POSITIONED);
        self.builder.build_unreachable().expect(POSITIONED);

        self.builder.position_at_end(ok_bb);
        let amt = self.trunc_shift_amount(n, int);
        let res = match kind {
            ShiftKind::Shl => self.builder.build_left_shift(x, amt, "shl"),
            ShiftKind::Ashr => self.builder.build_right_shift(x, amt, true, "ashr"),
            ShiftKind::Lshr => self.builder.build_right_shift(x, amt, false, "lshr"),
        }
        .expect(POSITIONED);
        self.builder.build_return(Some(&res)).expect(POSITIONED);

        if let Some(block) = saved {
            self.builder.position_at_end(block);
        }
        func
    }

    /// `lhs op rhs` on `f64`s, to IEEE 754: no overflow or zero divisor check, and no fast-math
    /// flag. `%` is `frem`, whose result has the sign of `lhs`, as C's `fmod`.
    fn float_binary(
        &self,
        op: BinaryOp,
        l: FloatValue<'ctx>,
        r: FloatValue<'ctx>,
    ) -> FloatValue<'ctx> {
        let b = &self.builder;
        match op {
            BinaryOp::Add => b.build_float_add(l, r, "sum"),
            BinaryOp::Sub => b.build_float_sub(l, r, "difference"),
            BinaryOp::Mul => b.build_float_mul(l, r, "product"),
            BinaryOp::Div => b.build_float_div(l, r, "quotient"),
            BinaryOp::Rem => b.build_float_rem(l, r, "remainder"),
            BinaryOp::AddUnchecked => {
                unreachable!("the checker should step only `i64` counters, never `f64`")
            }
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
        .expect(POSITIONED)
    }

    pub(super) fn float_compare(
        &self,
        predicate: FloatPredicate,
        lhs: FloatValue<'ctx>,
        rhs: FloatValue<'ctx>,
    ) -> IntValue<'ctx> {
        self.builder
            .build_float_compare(predicate, lhs, rhs, "cmp")
            .expect(POSITIONED)
    }

    /// `lhs predicate rhs`. `==` and `!=` on `i1` are `xor`, not `icmp`, because `FastISel` on
    /// x86-64 does not select `icmp` on `i1`. `bool` has no other predicate.
    pub(super) fn int_compare(
        &self,
        predicate: IntPredicate,
        lhs: IntValue<'ctx>,
        rhs: IntValue<'ctx>,
    ) -> IntValue<'ctx> {
        if lhs.get_type().get_bit_width() == 1 {
            let differ = self
                .builder
                .build_xor(lhs, rhs, "differ")
                .expect(POSITIONED);
            return match predicate {
                IntPredicate::NE => differ,
                IntPredicate::EQ => self.builder.build_not(differ, "same").expect(POSITIONED),
                _ => unreachable!("`bool` should have only `==` and `!=`"),
            };
        }
        self.builder
            .build_int_compare(predicate, lhs, rhs, "cmp")
            .expect(POSITIONED)
    }

    /// `lhs op rhs` through `intrinsic`, an `llvm.{s,u}*.with.overflow` overloaded on the
    /// operands' width; the overflow flag branches to an "integer overflow" panic.
    pub(super) fn checked(
        &self,
        intrinsic: &str,
        lhs: IntValue<'ctx>,
        rhs: IntValue<'ctx>,
        span: Span,
    ) -> IntValue<'ctx> {
        let (result, overflow) = self.overflowing(intrinsic, lhs, rhs);
        self.panic_if(overflow, span, Panic::Overflow.message());
        result
    }

    /// `lhs op rhs` through `intrinsic`, as for `checked`: the wrapped result and the
    /// overflow flag.
    pub(super) fn overflowing(
        &self,
        intrinsic: &str,
        lhs: IntValue<'ctx>,
        rhs: IntValue<'ctx>,
    ) -> (IntValue<'ctx>, IntValue<'ctx>) {
        let function = Intrinsic::find(intrinsic)
            .expect("LLVM should provide the `llvm.*.with.overflow` intrinsics by name")
            .get_declaration(&self.module, &[lhs.get_type().into()])
            .expect("the overflow intrinsics should be overloaded on any integer width");
        let pair = self
            .builder
            .build_call(function, &[lhs.into(), rhs.into()], "checked")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("an overflow intrinsic should return a `{ value, overflow }` pair")
            .into_struct_value();
        let field = |index, name| {
            self.builder
                .build_extract_value(pair, index, name)
                .expect("the overflow pair should have a value at index 0 and a flag at index 1")
                .into_int_value()
        };
        (field(0, "result"), field(1, "overflow"))
    }

    /// `lhs / rhs` or `lhs % rhs`: panics on a zero divisor, then, when `signed`, on
    /// `MIN / -1`, whose quotient does not fit (`sdiv` and `srem` are undefined for both).
    /// An unsigned division has no other failure.
    fn division(
        &self,
        rem: bool,
        signed: bool,
        lhs: IntValue<'ctx>,
        rhs: IntValue<'ctx>,
        span: Span,
    ) -> IntValue<'ctx> {
        let int_type = lhs.get_type();
        let zero = self.int_compare(IntPredicate::EQ, rhs, rhs.get_type().const_zero());
        self.panic_if(zero, span, Panic::DivisionByZero.message());
        if !signed {
            return if rem {
                self.builder.build_int_unsigned_rem(lhs, rhs, "rem")
            } else {
                self.builder.build_int_unsigned_div(lhs, rhs, "div")
            }
            .expect(POSITIONED);
        }
        let width = int_type.get_bit_width();
        let min = int_type.const_int(1_u64 << (width - 1), false);
        let minus_one = int_type.const_int(u64::MAX, false);
        let overflow = self
            .builder
            .build_and(
                self.int_compare(IntPredicate::EQ, lhs, min),
                self.int_compare(IntPredicate::EQ, rhs, minus_one),
                "overflow",
            )
            .expect(POSITIONED);
        self.panic_if(overflow, span, Panic::Overflow.message());
        if rem {
            self.builder.build_int_signed_rem(lhs, rhs, "rem")
        } else {
            self.builder.build_int_signed_div(lhs, rhs, "div")
        }
        .expect(POSITIONED)
    }

    /// One step of a comparison chain: `lhs op rhs` on two evaluated operands of type `ty`. On
    /// two strings it is `sisu_str_compare`'s result against 0 under `op`'s signed predicate.
    pub(super) fn compare(
        &self,
        op: CompareOp,
        ty: Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        if ty == Type::UNIT {
            // All `unit` values are equal, so `<=` and `>=` hold and `<` and `>` do not.
            let holds = matches!(op, CompareOp::Le | CompareOp::Ge);
            return self.context.bool_type().const_int(u64::from(holds), false);
        }
        if ty == Type::STRING {
            let order = self.str_compare(lhs, rhs);
            let zero = self.context.i64_type().const_zero();
            return self.compare_pair(op, true, order.into(), zero.into());
        }
        self.compare_pair(op, ty.int_type().is_some_and(IntType::is_signed), lhs, rhs)
    }

    /// `lhs op rhs` on two integers, `signed` or not, or on two `f64`s, ordered: false beside a
    /// NaN.
    pub(super) fn compare_pair(
        &self,
        op: CompareOp,
        signed: bool,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        if let (BasicValueEnum::FloatValue(lhs), BasicValueEnum::FloatValue(rhs)) = (lhs, rhs) {
            let predicate = match op {
                CompareOp::Lt => FloatPredicate::OLT, // spellchecker:disable-line
                CompareOp::Le => FloatPredicate::OLE,
                CompareOp::Gt => FloatPredicate::OGT,
                CompareOp::Ge => FloatPredicate::OGE,
            };
            return self.float_compare(predicate, lhs, rhs);
        }
        let predicate = match (op, signed) {
            (CompareOp::Lt, true) => IntPredicate::SLT,
            (CompareOp::Le, true) => IntPredicate::SLE,
            (CompareOp::Gt, true) => IntPredicate::SGT,
            (CompareOp::Ge, true) => IntPredicate::SGE,
            (CompareOp::Lt, false) => IntPredicate::ULT,
            (CompareOp::Le, false) => IntPredicate::ULE,
            (CompareOp::Gt, false) => IntPredicate::UGT,
            (CompareOp::Ge, false) => IntPredicate::UGE,
        };
        self.int_compare(predicate, lhs.into_int_value(), rhs.into_int_value())
    }

    /// Converts `value` from `from` to `to` for active integer, float, and `char` pairs.
    /// Fallible targets return an optional with no branch.
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive scalar conversion dispatch keeps every pair in one match"
    )]
    pub(super) fn convert(
        &self,
        from: Type,
        to: Type,
        value: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (fits, payload) = match (from.kind(), to.kind()) {
            (TypeKind::Float(_), TypeKind::Optional(inner)) => {
                if let Some(to_int) = inner.int_type() {
                    let (fits, n) = self.float_to_int(value.into_float_value(), to_int);
                    return self.optional(to, fits, n.into());
                }
                unreachable!("the checker should give no conversion from `{from}` to `{to}`");
            }
            (TypeKind::String, TypeKind::Optional(inner)) => {
                if let Some(to_int) = inner.int_type() {
                    return self.parse_int(value, to_int, to);
                }
                unreachable!("the checker should give no conversion from `{from}` to `{to}`");
            }
            (TypeKind::Int(from_int), TypeKind::Float(to_float)) => {
                let int_value = value.into_int_value();
                let float_type = match to_float {
                    FloatType::F32 => self.context.f32_type(),
                    FloatType::F64 => self.context.f64_type(),
                };
                return if from_int.is_signed() {
                    self.builder
                        .build_signed_int_to_float(int_value, float_type, "float")
                } else {
                    self.builder
                        .build_unsigned_int_to_float(int_value, float_type, "float")
                }
                .expect(POSITIONED)
                .into();
            }
            (TypeKind::Float(FloatType::F32), TypeKind::Float(FloatType::F64)) => {
                return self
                    .builder
                    .build_float_ext(value.into_float_value(), self.context.f64_type(), "widened")
                    .expect(POSITIONED)
                    .into();
            }
            (TypeKind::Float(FloatType::F64), TypeKind::Float(FloatType::F32)) => {
                return self
                    .builder
                    .build_float_trunc(
                        value.into_float_value(),
                        self.context.f32_type(),
                        "narrowed",
                    )
                    .expect(POSITIONED)
                    .into();
            }
            (TypeKind::Char, TypeKind::Int(IntType::I64)) => {
                return self
                    .builder
                    .build_int_z_extend(value.into_int_value(), self.context.i64_type(), "widened")
                    .expect(POSITIONED)
                    .into();
            }
            (TypeKind::Int(from_int), TypeKind::Int(to_int)) => {
                debug_assert!(
                    from_int.min() >= to_int.min() && from_int.max() <= to_int.max(),
                    "infallible conversion from `{from}` to `{to}` should be exact"
                );
                let converted = self.resize_int(
                    from_int,
                    to_int,
                    value.into_int_value(),
                    "widened",
                    "widened",
                );
                return converted.into();
            }
            (TypeKind::Int(IntType::I64), TypeKind::Optional(inner)) if inner == Type::CHAR => {
                (self.scalar(value.into_int_value()), self.context.i32_type())
            }
            (TypeKind::Int(from_int), TypeKind::Optional(inner)) => {
                let Some(to_int) = inner.int_type() else {
                    unreachable!("the checker should give no conversion from `{from}` to `{to}`");
                };
                return self.int_to_int_fallible(from_int, to_int, to, value.into_int_value());
            }
            (
                TypeKind::Char,
                TypeKind::Int(_) | TypeKind::Optional(_) | TypeKind::Char | TypeKind::Float(_),
            )
            | (TypeKind::Int(_) | TypeKind::Float(_), TypeKind::Char)
            | (TypeKind::Float(_), TypeKind::Int(_))
            | (TypeKind::Float(FloatType::F32), TypeKind::Float(FloatType::F32))
            | (TypeKind::Float(FloatType::F64), TypeKind::Float(FloatType::F64)) => {
                unreachable!("the checker should give no conversion from `{from}` to `{to}`")
            }
            (TypeKind::Infer(_), _)
            | (TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Char, TypeKind::Infer(_)) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
            (
                TypeKind::Bool
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Struct(..)
                | TypeKind::Array(_)
                | TypeKind::Enum(..)
                | TypeKind::Optional(_)
                | TypeKind::Any(..)
                | TypeKind::Param(..)
                | TypeKind::Assoc(..)
                | TypeKind::Function(..),
                _,
            )
            | (
                TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Char,
                TypeKind::Bool
                | TypeKind::String
                | TypeKind::Unit
                | TypeKind::Never
                | TypeKind::Struct(..)
                | TypeKind::Array(_)
                | TypeKind::Enum(..)
                | TypeKind::Any(..)
                | TypeKind::Param(..)
                | TypeKind::Assoc(..)
                | TypeKind::Function(..),
            ) => unreachable!("the checker should give no conversion from `{from}` to `{to}`"),
        };
        let narrowed = self
            .builder
            .build_int_truncate(value.into_int_value(), payload, "narrowed")
            .expect(POSITIONED);
        self.optional(to, fits, narrowed.into())
    }

    /// Parses `string` into `optional_ty` (`to_int?`) via `sisu_parse_i64` or `sisu_parse_u64`.
    /// Narrower targets range-check the parsed 64-bit value before truncating.
    fn parse_int(
        &self,
        string: BasicValueEnum<'ctx>,
        to_int: IntType,
        optional_ty: Type,
    ) -> BasicValueEnum<'ctx> {
        let i64_type = self.context.i64_type();
        let slot = self.entry_alloca(i64_type.into(), "parsed");
        self.store(slot, i64_type.const_zero().into());
        let (fn_name, wide) = if to_int.is_signed() {
            ("sisu_parse_i64", IntType::I64)
        } else {
            ("sisu_parse_u64", IntType::U64)
        };
        let ok = self
            .builder
            .build_call(
                self.runtime(fn_name),
                &[
                    self.value_data(string).into(),
                    self.value_len(string).into(),
                    slot.into(),
                ],
                "parsed.ok",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_parse_*` should return a `bool`")
            .into_int_value();
        let value = self.load(i64_type.into(), slot).into_int_value();
        if to_int == wide {
            return self.optional(optional_ty, ok, value.into());
        }
        let max = u64::try_from(to_int.max()).expect("integer max should fit in u64");
        let max_val = i64_type.const_int(max, false);
        let in_range = if to_int.is_signed() {
            let min = i64::try_from(to_int.min()).expect("signed min should fit in i64");
            let fits_min = self.int_compare(
                IntPredicate::SGE,
                value,
                i64_type.const_int(min.cast_unsigned(), true),
            );
            let fits_max = self.int_compare(IntPredicate::SLE, value, max_val);
            self.builder
                .build_and(fits_min, fits_max, "in_range")
                .expect(POSITIONED)
        } else {
            self.int_compare(IntPredicate::ULE, value, max_val)
        };
        let fits = self
            .builder
            .build_and(ok, in_range, "fits")
            .expect(POSITIONED);
        let narrowed = self
            .builder
            .build_int_truncate(value, self.int_llvm_type(to_int), "narrowed")
            .expect(POSITIONED);
        self.optional(optional_ty, fits, narrowed.into())
    }

    fn int_to_int_fallible(
        &self,
        from_int: IntType,
        to_int: IntType,
        optional_ty: Type,
        int_value: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let from_llvm = int_value.get_type();
        let mut fits: Option<IntValue<'ctx>> = None;
        if from_int.min() < to_int.min() {
            let min_i64 =
                i64::try_from(to_int.min()).expect("target integer min should fit in i64");
            let min = from_llvm.const_int(min_i64.cast_unsigned(), true);
            fits = Some(self.int_compare(IntPredicate::SGE, int_value, min));
        }
        if from_int.max() > to_int.max() {
            let max_u64 =
                u64::try_from(to_int.max()).expect("target integer max should fit in u64");
            let max = from_llvm.const_int(max_u64, false);
            let pred = if from_int.is_signed() {
                IntPredicate::SLE
            } else {
                IntPredicate::ULE
            };
            let below = self.int_compare(pred, int_value, max);
            fits = Some(match fits {
                Some(above) => self
                    .builder
                    .build_and(above, below, "fits")
                    .expect(POSITIONED),
                None => below,
            });
        }
        let fits = fits.expect("fallible int-to-int conversion should check a bound");
        let converted = self.resize_int(from_int, to_int, int_value, "widened", "narrowed");
        self.optional(optional_ty, fits, converted.into())
    }

    /// Reinterprets `value` as `to` by truncating, extending, or keeping the low bits.
    pub(super) fn wrap_convert(
        &self,
        from: Type,
        to: Type,
        value: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (Some(from_int), Some(to_int)) = (from.int_type(), to.int_type()) else {
            unreachable!("the checker should allow `wrapping:` only between integer types");
        };
        self.resize_int(
            from_int,
            to_int,
            value.into_int_value(),
            "wrapped",
            "wrapped",
        )
        .into()
    }

    /// Truncates, sign-extends, zero-extends, or passes through `int_value` to `to_int`.
    fn resize_int(
        &self,
        from_int: IntType,
        to_int: IntType,
        int_value: IntValue<'ctx>,
        extend_name: &str,
        trunc_name: &str,
    ) -> IntValue<'ctx> {
        let to_llvm = self.int_llvm_type(to_int);
        match to_int.bytes().cmp(&from_int.bytes()) {
            std::cmp::Ordering::Less => self
                .builder
                .build_int_truncate(int_value, to_llvm, trunc_name)
                .expect(POSITIONED),
            std::cmp::Ordering::Greater if from_int.is_signed() => self
                .builder
                .build_int_s_extend(int_value, to_llvm, extend_name)
                .expect(POSITIONED),
            std::cmp::Ordering::Greater => self
                .builder
                .build_int_z_extend(int_value, to_llvm, extend_name)
                .expect(POSITIONED),
            std::cmp::Ordering::Equal => int_value,
        }
    }

    /// Whether `x` is a whole number in `target`'s range, and that number, with no branch.
    /// Saturating `fptosi`/`fptoui` avoids poison on NaN and out-of-range inputs; the range
    /// compares reject NaN and out-of-range values, and converting back rejects fractions.
    #[expect(
        clippy::cast_precision_loss,
        reason = "powers of two up to 2^64 are exact in f64"
    )]
    fn float_to_int(
        &self,
        x: FloatValue<'ctx>,
        target: IntType,
    ) -> (IntValue<'ctx>, IntValue<'ctx>) {
        let target_type = self.int_llvm_type(target);
        let float_type = x.get_type();
        let bits = target.bytes() * 8;
        let (lo, hi, intrinsic) = if target.is_signed() {
            let bound = (1_u128 << (bits - 1)) as f64;
            (-bound, bound, "llvm.fptosi.sat")
        } else {
            let bound = (1_u128 << bits) as f64;
            (0.0, bound, "llvm.fptoui.sat")
        };
        let above = self.float_compare(FloatPredicate::OGE, x, float_type.const_float(lo));
        let below = self.float_compare(FloatPredicate::OLT, x, float_type.const_float(hi)); // spellchecker:disable-line
        let saturating = Intrinsic::find(intrinsic)
            .expect("LLVM should provide `llvm.fpto*i.sat` by name")
            .get_declaration(&self.module, &[target_type.into(), float_type.into()])
            .expect("`llvm.fpto*i.sat` should be overloaded on its result and operand types");
        let n = self
            .builder
            .build_call(saturating, &[x.into()], "truncated")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`llvm.fpto*i.sat` should return an integer")
            .into_int_value();
        let back = if target.is_signed() {
            self.builder
                .build_signed_int_to_float(n, float_type, "back")
        } else {
            self.builder
                .build_unsigned_int_to_float(n, float_type, "back")
        }
        .expect(POSITIONED);
        let whole = self.float_compare(FloatPredicate::OEQ, back, x);
        let b = &self.builder;
        let in_range = b.build_and(above, below, "in_range").expect(POSITIONED);
        let fits = b.build_and(in_range, whole, "fits").expect(POSITIONED);
        (fits, n)
    }

    /// Whether the `i64` `value` is a Unicode scalar value: at most `0x10FFFF`, and not a
    /// surrogate.
    fn scalar(&self, value: IntValue<'ctx>) -> IntValue<'ctx> {
        let i64_type = value.get_type();
        let in_range = self.int_compare(
            IntPredicate::ULE,
            value,
            i64_type.const_int(u64::from(char::MAX), false),
        );
        // `value - 0xD800` is below `0x800` exactly for the surrogates.
        let shifted = self
            .builder
            .build_int_sub(value, i64_type.const_int(0xD800, false), "shifted")
            .expect(POSITIONED);
        let not_surrogate =
            self.int_compare(IntPredicate::UGE, shifted, i64_type.const_int(0x800, false));
        self.builder
            .build_and(in_range, not_surrogate, "scalar")
            .expect(POSITIONED)
    }
}
