//! Arrays at run time. An array block is one heap block: a header of three `i64`s, the count,
//! the length and the capacity, then the elements. An array value is three words, `{ block,
//! data, len }`: the block, the first element and the number of elements (`layout.rs`,
//! `make_value`). A value that covers its whole block has `data` at the block's first element
//! and `len` equal to the header's `len`. `layout.rs` owns the layout; this module owns the array
//! nodes and the bodies of the array helpers, which `define_helpers` reaches through
//! `define_array_helper`.

use inkwell::intrinsics::Intrinsic;
use inkwell::module::Linkage;
use inkwell::values::{BasicValueEnum, FunctionValue, IntValue, PointerValue, UnnamedAddress};
use inkwell::{AddressSpace, IntPredicate};

use super::abi::{
    RANGE_END_PAST_LENGTH, RANGE_HAS_END, RANGE_INCLUSIVE, RANGE_INSIDE_CHARACTER,
    RANGE_NEGATIVE_START, RANGE_START_PAST_END, RANGE_STRING, RC_FAULT_RELEASE, RC_FAULT_RETAIN,
};
use super::layout::{BYTES, HeapBlock};
use super::rc::{Helper, counted_core, param};
use super::{Codegen, POSITIONED};
use crate::number::FloatType;
use crate::source::Span;
use crate::tir::{Type, TypeKind};

/// The element type of `ty`, an array type.
pub(super) fn element_of(ty: Type) -> Type {
    let TypeKind::Array(element) = ty.kind() else {
        unreachable!("the checker should give an array node an array type")
    };
    element
}

impl<'ctx> Codegen<'ctx, '_> {
    /// The ABI size in bytes of one element of type `element`.
    fn element_size(&self, element: Type) -> u64 {
        let ty = self
            .llvm_type(element)
            .expect("the checker should give an array element a value type, never `never`");
        self.target_data.get_abi_size(&ty)
    }

    /// Allocates a block with count 1, and length and capacity `len`; `array_value` makes the
    /// value that covers it. Each caller passes a length `<= layout.largest()`. Literals pass a
    /// constant length. `array_unique`, `define_array_trim`, `array_pop`, and `array_push` pass a
    /// checked or existing length. `chars()`, `bytes()`, `words()`, `args`, and byte encoding pass
    /// a bounded run-time length.
    pub(super) fn alloc_array(&self, element: Type, len: IntValue<'ctx>) -> PointerValue<'ctx> {
        let layout = self.array_layout(element);
        let (size, align) = self.heap_size(&HeapBlock::Array {
            layout: &layout,
            cap: len,
        });
        let array = self.emit_alloc(size, align, "array");
        self.init_array_header(array, len);
        array
    }

    /// Writes the initial header (`count = 1`, `len`, `cap = len`) of a freshly allocated array.
    fn init_array_header(&self, array: PointerValue<'ctx>, len: IntValue<'ctx>) {
        // Tagged like every array count, length and capacity (see `header_tag`).
        self.store_count(array, self.context.i64_type().const_int(1, false));
        self.store_tagged(self.len_ptr(array), len.into(), self.header_tag);
        self.store_tagged(self.cap_ptr(array), len.into(), self.header_tag);
    }

    /// The length in the header of the block `array` of `element`s, marked
    /// `!range [0, largest() + 1)` and `!noundef`. `init_array_header` (called by `alloc_array`
    /// and `define_array_fill`), `array_push`, and `array_pop` are the only writers of a length,
    /// in a header or in a value. None writes a negative length or one past `largest()`.
    /// `array_push` stores `len + 1` only after it checks that this many elements fit, and
    /// `array_pop` stores `len - 1` only when `len > 0`. A new write of a length must keep this
    /// true.
    pub(super) fn header_len(&self, element: Type, array: PointerValue<'ctx>) -> IntValue<'ctx> {
        let len = self
            .load_tagged(
                self.context.i64_type().into(),
                self.len_ptr(array),
                "len",
                self.header_tag,
            )
            .into_int_value();
        self.mark_len_range(len, self.array_layout(element).largest());
        len
    }

    /// The first element of the block `array` of `element`s: where the elements start.
    #[expect(
        unsafe_code,
        reason = "inkwell marks GEP unsafe for a wrong index list; this GEP takes one `i64` index"
    )]
    pub(super) fn array_data(
        &self,
        element: Type,
        array: PointerValue<'ctx>,
    ) -> PointerValue<'ctx> {
        let offset = self
            .context
            .i64_type()
            .const_int(self.array_layout(element).offset, false);
        // SAFETY: the GEP takes one `i64` index, which steps over whole `i8` values and never
        // indexes into an aggregate, so the index list is valid for its pointee type.
        // `inbounds` is sound because the block holds the header and then its elements, and
        // `offset` is where the elements start, which is at most one past the block's end.
        unsafe {
            self.builder
                .build_in_bounds_gep(self.context.i8_type(), array, &[offset], "data")
                .expect(POSITIONED)
        }
    }

    /// The capacity of `array`: the number of elements its block has room for, which is at
    /// least the length.
    fn array_cap(&self, array: PointerValue<'ctx>) -> IntValue<'ctx> {
        self.load_tagged(
            self.context.i64_type().into(),
            self.cap_ptr(array),
            "cap",
            self.header_tag,
        )
        .into_int_value()
    }

    /// The address of element `index` of the elements that start at `data`.
    #[expect(
        unsafe_code,
        reason = "inkwell marks GEP unsafe for a wrong index list; this GEP takes one `i64` index"
    )]
    pub(super) fn element_ptr(
        &self,
        element: Type,
        data: PointerValue<'ctx>,
        index: IntValue<'ctx>,
    ) -> PointerValue<'ctx> {
        let layout = self.array_layout(element);
        // SAFETY: the GEP takes one `i64` index, which steps over whole element values and
        // never indexes into an aggregate, so the index list is valid for its pointee type.
        // `inbounds` is sound because every caller passes an index below the length:
        // `check_bounds` proved it, a loop counts up to it, or `array_lit` stores at the
        // constant indexes `0..n` of a block it just sized to `n`. A caller may pass 0, whose
        // address is at most one past the block's end, which `inbounds` allows.
        unsafe {
            self.builder
                .build_in_bounds_gep(layout.element, data, &[index], "element")
                .expect(POSITIONED)
        }
    }

    /// The element at `index` of the elements that start at `data`, without retaining it.
    pub(super) fn load_element(
        &self,
        element: Type,
        data: PointerValue<'ctx>,
        index: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        self.load_live_place(
            element,
            self.element_ptr(element, data, index),
            "element",
            Some(self.element_tag),
        )
    }

    /// Panics at `span` with `sisu_panic_bounds` when `index` falls outside `0..len`.
    /// Uses a signed compare when `non_neg` guarantees `index >= 0`, else an unsigned compare.
    pub(super) fn check_bounds(
        &self,
        len: IntValue<'ctx>,
        index: IntValue<'ctx>,
        non_neg: bool,
        span: Span,
    ) {
        let pred = if non_neg {
            IntPredicate::SGE
        } else {
            IntPredicate::UGE
        };
        let outside = self.int_compare(pred, index, len);
        self.panic_with(outside, |codegen| {
            let (at, at_len) = codegen.report_site(span);
            (
                codegen.panic_bounds,
                vec![at.into(), at_len.into(), index.into(), len.into()],
            )
        });
    }

    /// Runs `body` for each index from 0 up to `len`, which is not negative. `body` may leave
    /// the builder in another block; the loop goes on from there.
    pub(super) fn count_loop(&self, len: IntValue<'ctx>, mut body: impl FnMut(IntValue<'ctx>)) {
        let function = self.current_function();
        let before = self.current_block();
        let head = self.context.append_basic_block(function, "array.head");
        let step = self.context.append_basic_block(function, "array.body");
        let done = self.context.append_basic_block(function, "array.done");
        self.branch_to(head);
        self.builder.position_at_end(head);
        let i64_type = self.context.i64_type();
        let phi = self.builder.build_phi(i64_type, "i").expect(POSITIONED);
        phi.add_incoming(&[(&i64_type.const_zero(), before)]);
        let index = phi.as_basic_value().into_int_value();
        let more = self.int_compare(IntPredicate::ULT, index, len);
        self.builder
            .build_conditional_branch(more, step, done)
            .expect(POSITIONED);
        self.builder.position_at_end(step);
        body(index);
        let next = self
            .builder
            .build_int_nuw_add(index, i64_type.const_int(1, false), "next")
            .expect(POSITIONED);
        phi.add_incoming(&[(&next, self.current_block())]);
        self.branch_to(head);
        self.builder.position_at_end(done);
    }

    /// `base[start..end]`, or `..=` with `inclusive`, of the array or string `base` of type `ty`:
    /// the value with the same block, `data` moved to the start, and the length of the range. It
    /// takes `base`'s reference, so the block's count does not change, and it allocates nothing.
    /// A missing bound is `None`. With `s` the start (0 when missing) and `e` the end (the length
    /// when missing), the checks run in this order, and the first that fails panics at `span` with
    /// `sisu_panic_range`: `s < 0`; `e > len`, or for `..=` `b >= len`, compared before any
    /// `+ 1` so that `i64::MAX` does not overflow; `s > e`, where `e` is `b + 1` for `..=`; and on
    /// a string, the byte at `s` and then at `e`, each when below `len`: a continuation byte
    /// would cut a character. With `safe`, which gives the optional of `ty`, a check that fails
    /// releases `base` and gives `None`, and the value is `Some`, which holds the value itself.
    #[expect(
        clippy::too_many_lines,
        reason = "the checks of a range, in their order, read best in one place"
    )]
    pub(super) fn slice(
        &self,
        (base, ty): (BasicValueEnum<'ctx>, Type),
        (start, end): (Option<IntValue<'ctx>>, Option<IntValue<'ctx>>),
        (inclusive, safe): (bool, bool),
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        let string = ty == Type::STRING;
        let i64_type = self.context.i64_type();
        let (block, data, len) = (
            self.value_block(base),
            self.value_data(base),
            self.value_len(base),
        );
        let kind = |check: u64| {
            let flags = [
                (inclusive, RANGE_INCLUSIVE),
                (end.is_some(), RANGE_HAS_END),
                (string, RANGE_STRING),
            ];
            let bits = flags
                .into_iter()
                .filter_map(|(on, bit)| on.then_some(bit))
                .fold(check, |kind, bit| kind | bit);
            i64_type.const_int(bits, false)
        };
        let from = start.unwrap_or_else(|| i64_type.const_zero());
        // What the program wrote as the end, for the text of the panic.
        let written = end.unwrap_or(len);
        // The stop for a failed check: a `safe` slice goes to `none`, any other panics at `span`.
        let function = self.current_function();
        let none = safe.then(|| self.context.append_basic_block(function, "slice.none"));
        let fail = |fails: IntValue<'ctx>, check: u64, first: IntValue<'ctx>| {
            if let Some(none) = none {
                let ok = self.context.append_basic_block(function, "slice.ok");
                self.branch_on(fails, none, ok);
                self.builder.position_at_end(ok);
                return;
            }
            self.panic_with(fails, |codegen| {
                let (at, at_len) = codegen.report_site(span);
                (
                    codegen.panic_range,
                    vec![
                        at.into(),
                        at_len.into(),
                        kind(check).into(),
                        first.into(),
                        written.into(),
                        len.into(),
                    ],
                )
            });
        };
        if start.is_some() {
            let negative = self.int_compare(IntPredicate::SLT, from, i64_type.const_zero());
            fail(negative, RANGE_NEGATIVE_START, from);
        }
        if let Some(end) = end {
            let predicate = if inclusive {
                IntPredicate::SGE
            } else {
                IntPredicate::SGT
            };
            let past = self.int_compare(predicate, end, len);
            fail(past, RANGE_END_PAST_LENGTH, from);
        }
        // `b < len` here for `..=`, so `b + 1` cannot overflow.
        let to = match end {
            Some(end) if inclusive => self
                .builder
                .build_int_nsw_add(end, i64_type.const_int(1, false), "end")
                .expect(POSITIONED),
            Some(end) => end,
            None => len,
        };
        let inverted = self.int_compare(IntPredicate::SGT, from, to);
        fail(inverted, RANGE_START_PAST_END, from);
        if string {
            // A missing bound is 0 or `len`, which are on a boundary. A position at `len` is too.
            for position in [start.map(|_| from), end.map(|_| to)].into_iter().flatten() {
                let peek = self.context.append_basic_block(function, "boundary.peek");
                let next = self.context.append_basic_block(function, "boundary.next");
                let below = self.int_compare(IntPredicate::ULT, position, len);
                self.branch_on(below, peek, next);
                self.builder.position_at_end(peek);
                let byte = self
                    .load(
                        self.context.i8_type().into(),
                        self.string_byte(data, position),
                    )
                    .into_int_value();
                // A continuation byte is `0b10xx_xxxx`.
                let top = self
                    .builder
                    .build_and(byte, self.context.i8_type().const_int(0xC0, false), "top")
                    .expect(POSITIONED);
                let cuts = self.int_compare(
                    IntPredicate::EQ,
                    top,
                    self.context.i8_type().const_int(0x80, false),
                );
                fail(cuts, RANGE_INSIDE_CHARACTER, position);
                self.branch_to(next);
                self.builder.position_at_end(next);
            }
        }
        let slice_len = self
            .builder
            .build_int_nuw_sub(to, from, "slice.len")
            .expect(POSITIONED);
        let first = if string {
            self.string_byte(data, from)
        } else {
            self.element_ptr(element_of(ty), data, from)
        };
        let value = self.make_value(block, first, slice_len);
        let Some(none) = none else {
            return value;
        };
        // `Some(value)` holds the value itself; `None` is the empty value of the optional.
        let some = self.current_block();
        let join = self.context.append_basic_block(function, "slice.join");
        self.branch_to(join);
        self.builder.position_at_end(none);
        self.release(base, ty);
        let gone = self.current_block();
        let empty = self.empty(Type::optional(ty));
        self.branch_to(join);
        self.builder.position_at_end(join);
        self.phi(self.value_type(), &[(value, some), (empty, gone)])
    }

    /// `Rvalue::Trim`: `value`, of the array or string type `ty` or one inside `?` at any depth,
    /// as it is stored inside another value. A zero-sized element array holds no element bytes, so
    /// it returns as it is. A `None` needs no check, and a layer of `?` is looked through, so the
    /// check runs on the array or string inside (see `trim_words`).
    pub(super) fn trim(&self, ty: Type, value: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        if let TypeKind::Array(element) = ty.without_optionals().kind()
            && self.element_size(element) == 0
        {
            return value;
        }
        self.trim_optional(ty, value)
    }

    /// Looks through one `?` layer of `ty` when present, or trims the inner array or string via
    /// `trim_words`.
    fn trim_optional(&self, ty: Type, value: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let TypeKind::Optional(payload) = ty.kind() else {
            return self.trim_words(ty, value);
        };
        let function = self.current_function();
        let (some, join) = (
            self.context.append_basic_block(function, "trim.some"),
            self.context.append_basic_block(function, "trim.join"),
        );
        let before = self.current_block();
        let present = self.has_value(ty, value, "present");
        self.branch_on(present, some, join);
        self.builder.position_at_end(some);
        let inner = self.optional_value(ty, value, "inner");
        let inner = self.trim_optional(payload, inner);
        let wrapped = self.optional(ty, self.context.bool_type().const_all_ones(), inner);
        let placed = self.current_block();
        self.branch_to(join);
        self.builder.position_at_end(join);
        self.phi(value.get_type(), &[(value, before), (wrapped, placed)])
    }

    /// The trim of the array or string `value` of type `ty`, which has a block. It skips the call
    /// when `value` covers its block (`data` at the first element and `len` equal to the header's),
    /// or when `len > (cap >> 2)`. Otherwise `@sisu_rc.trim.[T]` or `@sisu_rc.trim.string` decides
    /// (static literal, small block, or copy; see `define_array_trim`).
    fn trim_words(&self, ty: Type, value: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let (block, data, len) = (
            self.value_block(value),
            self.value_data(value),
            self.value_len(value),
        );
        // The string arm gives the same offset and length today, because every element alignment
        // is at most 8; a type with a larger alignment needs a trim test.
        let first = if let TypeKind::Array(element) = ty.kind() {
            self.array_data(element, block)
        } else {
            self.string_field(block, BYTES)
        };
        let function = self.current_function();
        let named = |name| self.context.append_basic_block(function, name);
        let (whole, quarter, call, join) = (
            named("trim.whole"),
            named("trim.quarter"),
            named("trim.call"),
            named("trim.join"),
        );
        let starts = self
            .builder
            .build_int_compare(IntPredicate::EQ, data, first, "at.start")
            .expect(POSITIONED);
        self.branch_on(starts, whole, quarter);

        self.builder.position_at_end(whole);
        let held = if let TypeKind::Array(element) = ty.kind() {
            self.header_len(element, block)
        } else {
            self.string_len(block)
        };
        let covers = self.int_compare(IntPredicate::EQ, len, held);
        self.branch_on(covers, join, quarter);

        self.builder.position_at_end(quarter);
        let cap = if let TypeKind::Array(_) = ty.kind() {
            self.array_cap(block)
        } else {
            self.string_cap(block)
        };
        let big = self.trim_over_quarter(len, cap);
        self.branch_on(big, join, call);

        self.builder.position_at_end(call);
        let trimmed = self
            .builder
            .build_call(
                self.helper(Helper::Trim, ty),
                &self.split(ty, value),
                "trimmed",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`@sisu_rc.trim.[T]` should return the value, as `helper` declares it");
        self.assume_len(ty, trimmed);
        let trimmed_block = self.value_block(trimmed);
        let trimmed_data = self.value_data(trimmed);
        self.branch_to(join);

        self.builder.position_at_end(join);
        // `trim` never changes `len`; keep the caller's `len` so loops keep its bounds and range.
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let out_block = self
            .phi(
                ptr_ty,
                &[(block, whole), (block, quarter), (trimmed_block, call)],
            )
            .into_pointer_value();
        let out_data = self
            .phi(
                ptr_ty,
                &[(data, whole), (data, quarter), (trimmed_data, call)],
            )
            .into_pointer_value();
        self.make_value(out_block, out_data, len)
    }

    /// Whether `len` is more than a quarter of `cap` (`len > (cap >> 2)`). The element size
    /// cancels, so the test is the same for arrays and strings.
    fn trim_over_quarter(&self, len: IntValue<'ctx>, cap: IntValue<'ctx>) -> IntValue<'ctx> {
        let quarter = self
            .builder
            .build_right_shift(
                cap,
                self.context.i64_type().const_int(2, false),
                false,
                "quarter",
            )
            .expect(POSITIONED);
        self.int_compare(IntPredicate::UGT, len, quarter)
    }

    /// The `keep` test of `@sisu_rc.trim.[T]` and `@sisu_rc.trim.string` for a value of `len`
    /// elements of `size` bytes in a block of capacity `cap`. The value is kept when its bytes
    /// are more than a quarter of the block's capacity in bytes, or that capacity is below 256
    /// bytes. The element size cancels in the first test: `len * 4 > cap`.
    pub(super) fn trim_keeps(
        &self,
        len: IntValue<'ctx>,
        cap: IntValue<'ctx>,
        size: std::num::NonZeroU64,
    ) -> IntValue<'ctx> {
        // A block below this many bytes is kept: it holds too little to be worth a copy.
        const SMALL_BLOCK: u64 = 256;
        let i64_type = self.context.i64_type();
        // `cap * size < 256` is `cap < ceil(256 / size)`, with no multiplication to overflow.
        let few = i64_type.const_int(SMALL_BLOCK.div_ceil(size.get()), false);
        let small = self.int_compare(IntPredicate::ULT, cap, few);
        let big = self.trim_over_quarter(len, cap);
        self.builder.build_or(small, big, "keep").expect(POSITIONED)
    }

    /// `@sisu_rc.trim.[T](value)`: returns the value as it is when `trim_keeps` says so.
    /// Otherwise it returns the array whose block holds exactly the value's elements, copied with
    /// `llvm.memcpy` and each counted one retained. The call consumes the value: the old block
    /// loses its reference, and is freed with its elements when that was its last.
    fn define_array_trim(&self, element: Type, function: FunctionValue<'ctx>) {
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let ty = Type::array(element);
        let old = self.joined_params(function, 0, &[ty])[0];
        let (data, len) = (self.value_data(old), self.value_len(old));
        let cap = self.array_cap(self.value_block(old));
        let size = std::num::NonZeroU64::new(self.element_size(element))
            .expect("`trim` should skip zero-sized arrays before `define_array_trim` runs");
        let keep = self.trim_keeps(len, cap, size);
        let (done, copying) = (
            self.context.append_basic_block(function, "keep"),
            self.context.append_basic_block(function, "copy"),
        );
        self.branch_on(keep, done, copying);
        self.builder.position_at_end(done);
        self.builder.build_return(Some(&old)).expect(POSITIONED);

        self.builder.position_at_end(copying);
        let copy = self.alloc_array(element, len);
        let copy_data = self.array_data(element, copy);
        self.copy_elements(element, data, copy_data, len);
        let trimmed = self.make_value(copy, copy_data, len);
        self.release(old, ty);
        self.builder.build_return(Some(&trimmed)).expect(POSITIONED);
    }

    /// `slot.push(value)`: appends `value`, which it consumes, to the array of type `ty` that
    /// `slot` holds. The value in `slot` has the block `array`, its `data` and its `len`, and the
    /// block has a header `len` of set elements and a capacity. There are three ways:
    /// 1. The count is 1, the value ends at the block's last set element (`data + len` is where
    ///    the header's `len` ends), and the header's `len` is below the capacity: the element
    ///    goes in place. Zero-sized elements compare `len` with `held` because every element sits
    ///    at `first`.
    /// 2. The count is 1, the value covers its block, and the block is full: the block is
    ///    reallocated to `max(len + 1, min(2 * cap, largest))` elements.
    /// 3. Otherwise the value is copied into a new block, and the old block is released. The new
    ///    block has `len + 1` elements of room when the value covers its old block, else
    ///    `max(len + 1, min(2 * (len + 1), largest))`, so that a queue that drops its front
    ///    and pushes at its back copies once in about `len` steps.
    ///
    /// Every way, the header's `len` is raised by one and ends equal to the set elements, and the
    /// value in `slot` ends one element longer. A block that has `largest` elements cannot take
    /// another: that panics at `span`. No way writes over an element that another value can see.
    #[expect(
        clippy::too_many_lines,
        reason = "the three paths of a push read best in one place"
    )]
    pub(super) fn array_push(
        &self,
        slot: PointerValue<'ctx>,
        ty: Type,
        value: BasicValueEnum<'ctx>,
        span: Span,
    ) {
        let element = element_of(ty);
        let i64_type = self.context.i64_type();
        let layout = self.array_layout(element);
        let largest = i64_type.const_int(layout.largest(), false);
        let old = self.load_live_place(ty, slot, "old", None);
        let (array, data, len) = (
            self.value_block(old),
            self.value_data(old),
            self.value_len(old),
        );
        // A dead block, count below 1, would otherwise pass for a shared one and be copied.
        self.check_count(array, RC_FAULT_RELEASE);
        let held = self.header_len(element, array);
        let first = self.array_data(element, array);
        // The set elements after the push: the header's `len` and one, or for a copy, which holds
        // only the value's elements, the value's `len` and one.
        let one = i64_type.const_int(1, false);
        let raised = self
            .builder
            .build_int_nuw_add(held, one, "held")
            .expect(POSITIONED);
        let new_len = self
            .builder
            .build_int_nuw_add(len, one, "len")
            .expect(POSITIONED);
        let function = self.current_function();
        let block = |name| self.context.append_basic_block(function, name);
        let (alone, ends, full, resize, copy, join) = (
            block("alone"),
            block("ends"),
            block("full"),
            block("resize"),
            block("copy"),
            block("join"),
        );
        let count = self.load_count(array, "count");
        let one = self.int_compare(IntPredicate::EQ, count, i64_type.const_int(1, false));
        self.builder
            .build_conditional_branch(one, alone, copy)
            .expect(POSITIONED);

        // Path 1 needs the value to end at the block's last set element.
        self.builder.position_at_end(alone);
        let at_end = if layout.size == 0 {
            self.int_compare(IntPredicate::EQ, len, held)
        } else {
            let value_end = self.element_ptr(element, data, len);
            let block_end = self.element_ptr(element, first, held);
            self.builder
                .build_int_compare(IntPredicate::EQ, value_end, block_end, "at.end")
                .expect(POSITIONED)
        };
        self.builder
            .build_conditional_branch(at_end, ends, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(ends);
        let cap = self.array_cap(array);
        let room = self.int_compare(IntPredicate::ULT, held, cap);
        self.builder
            .build_conditional_branch(room, join, full)
            .expect(POSITIONED);

        // Path 2 needs the value to cover its block, which it ends already.
        self.builder.position_at_end(full);
        let starts = self
            .builder
            .build_int_compare(IntPredicate::EQ, data, first, "at.start")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(starts, resize, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(resize);
        let too_large = self.int_compare(IntPredicate::UGE, len, largest);
        self.panic_if(too_large, span, "array is too large");
        let needed = self
            .builder
            .build_int_nuw_add(len, i64_type.const_int(1, false), "needed")
            .expect(POSITIONED);
        // `cap` is at most `largest`, which is below 2^63, so the double fits.
        let double = self
            .builder
            .build_int_nuw_mul(cap, i64_type.const_int(2, false), "double")
            .expect(POSITIONED);
        let doubled = self.int_extreme("llvm.umin", double, largest);
        let new_cap = self.int_extreme("llvm.umax", doubled, needed);
        let (old_size, align) = self.heap_size(&HeapBlock::Array {
            layout: &layout,
            cap,
        });
        let (new_size, _) = self.heap_size(&HeapBlock::Array {
            layout: &layout,
            cap: new_cap,
        });
        let grown = self
            .builder
            .build_call(
                self.realloc(),
                &[array.into(), old_size.into(), align.into(), new_size.into()],
                "grown",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_realloc` should return a pointer, as the runtime declares it")
            .into_pointer_value();
        self.store_tagged(self.cap_ptr(grown), new_cap.into(), self.header_tag);
        self.store_block(slot, element, grown);
        let grown_data = self.array_data(element, grown);
        let grew = self.current_block();
        self.branch_to(join);

        self.builder.position_at_end(copy);
        let too_large = self.int_compare(IntPredicate::UGE, len, largest);
        self.panic_if(too_large, span, "array is too large");
        let needed = self
            .builder
            .build_int_nuw_add(len, i64_type.const_int(1, false), "needed")
            .expect(POSITIONED);
        // A value that covers its block gets room for one element, as a copy always did. One that
        // does not gets room to grow in, up to twice its length, so that its pushes take path 1.
        let covers = self
            .builder
            .build_and(
                self.builder
                    .build_int_compare(IntPredicate::EQ, data, first, "at.start")
                    .expect(POSITIONED),
                self.int_compare(IntPredicate::EQ, len, held),
                "covers",
            )
            .expect(POSITIONED);
        // `needed` is at most `largest`, which is below 2^63, so the double fits.
        let double = self
            .builder
            .build_int_nuw_mul(needed, i64_type.const_int(2, false), "double")
            .expect(POSITIONED);
        let doubled = self.int_extreme("llvm.umin", double, largest);
        let roomy = self.int_extreme("llvm.umax", doubled, needed);
        let room = self
            .builder
            .build_select(covers, needed, roomy, "room")
            .expect(POSITIONED)
            .into_int_value();
        let fresh = self.alloc_array(element, room);
        let fresh_data = self.array_data(element, fresh);
        self.copy_elements(element, data, fresh_data, len);
        self.store_block(slot, element, fresh);
        // The copy holds its own references to the elements. The old block loses the slot's, and
        // is freed, with its elements, when that was its last.
        self.release(old, ty);
        let copied = self.current_block();
        self.branch_to(join);

        self.builder.position_at_end(join);
        let pointer = self.context.ptr_type(AddressSpace::default());
        let result = self.builder.build_phi(pointer, "array").expect(POSITIONED);
        result.add_incoming(&[(&array, ends), (&grown, grew), (&fresh, copied)]);
        // Where the value's elements start, in the block that now holds them.
        let start = self.builder.build_phi(pointer, "start").expect(POSITIONED);
        start.add_incoming(&[(&data, ends), (&grown_data, grew), (&fresh_data, copied)]);
        let set = self.builder.build_phi(i64_type, "set").expect(POSITIONED);
        set.add_incoming(&[(&raised, ends), (&raised, grew), (&new_len, copied)]);
        // The element goes after the value's last.
        self.store_tagged(
            self.element_ptr(element, start.as_basic_value().into_pointer_value(), len),
            value,
            self.element_tag,
        );
        self.store_tagged(
            self.len_ptr(result.as_basic_value().into_pointer_value()),
            set.as_basic_value(),
            self.header_tag,
        );
        self.store(self.words_ptr(slot, 2), new_len.into());
    }

    /// Calls the out-of-line `@sisu_rc.pop.[T](slot, dest)` helper so repeated `pop()` calls
    /// compile linearly at `-O2`.
    pub(super) fn array_pop(
        &self,
        slot: PointerValue<'ctx>,
        ty: Type,
        dest_slot: PointerValue<'ctx>,
        _dest_ty: Type,
    ) {
        self.builder
            .build_call(
                self.helper(Helper::Pop, ty),
                &[slot.into(), dest_slot.into()],
                "",
            )
            .expect(POSITIONED);
    }

    /// `@sisu_rc.pop.[T](slot, dest)`: returns `None` without calling `unique` when empty.
    /// Shrinks in place when the block has count 1 and the value ends at the header length;
    /// otherwise copies `0..len - 1` and retains the popped element before releasing the old
    /// block.
    fn define_array_pop(&self, element: Type, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let ty = Type::intern(TypeKind::Array(element));
        let dest_ty = Type::intern(TypeKind::Optional(element));
        let slot = function
            .get_nth_param(0)
            .expect("`@sisu_rc.pop` should take the array slot pointer")
            .into_pointer_value();
        let dest_slot = function
            .get_nth_param(1)
            .expect("`@sisu_rc.pop` should take the destination slot pointer")
            .into_pointer_value();
        let i64_type = self.context.i64_type();
        let layout = self.array_layout(element);
        let old = self.load_place(ty, slot, "old", None);
        let (array, data, len) = (
            self.value_block(old),
            self.value_data(old),
            self.value_len(old),
        );
        let zero = i64_type.const_int(0, false);
        let is_empty = self.int_compare(IntPredicate::EQ, len, zero);
        let block = |name| self.context.append_basic_block(function, name);
        let (empty, non_empty, alone, inplace, copy, done) = (
            block("pop.empty"),
            block("pop.nonempty"),
            block("pop.alone"),
            block("pop.inplace"),
            block("pop.copy"),
            block("pop.done"),
        );
        self.builder
            .build_conditional_branch(is_empty, empty, non_empty)
            .expect(POSITIONED);

        // Return `None` without calling `unique` or touching the block header.
        self.builder.position_at_end(empty);
        self.store(dest_slot, self.empty(dest_ty));
        self.branch_to(done);

        self.builder.position_at_end(non_empty);
        self.check_count(array, RC_FAULT_RELEASE);
        let one = i64_type.const_int(1, false);
        let new_len = self
            .builder
            .build_int_nuw_sub(len, one, "len")
            .expect(POSITIONED);
        let popped = self.load_element(element, data, new_len);
        let held = self.header_len(element, array);
        let first = self.array_data(element, array);
        let count = self.load_count(array, "count");
        let is_alone = self.int_compare(IntPredicate::EQ, count, one);
        self.builder
            .build_conditional_branch(is_alone, alone, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(alone);
        let at_end = if layout.size == 0 {
            self.int_compare(IntPredicate::EQ, len, held)
        } else {
            let value_end = self.element_ptr(element, data, len);
            let block_end = self.element_ptr(element, first, held);
            self.builder
                .build_int_compare(IntPredicate::EQ, value_end, block_end, "at.end")
                .expect(POSITIONED)
        };
        self.builder
            .build_conditional_branch(at_end, inplace, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(inplace);
        // Copy out before shrinking so `by_memory` structs read from a live slot with no retain.
        self.store(dest_slot, self.wrap(dest_ty, popped));
        let new_held = self
            .builder
            .build_int_nuw_sub(held, one, "held")
            .expect(POSITIONED);
        self.store_tagged(self.len_ptr(array), new_held.into(), self.header_tag);
        self.store(self.words_ptr(slot, 2), new_len.into());
        self.branch_to(done);

        self.builder.position_at_end(copy);
        // Retain and copy out before `release(old)` frees a non-tail count-1 slice.
        if element.is_counted(&self.program.enums, &self.program.structs) {
            self.retain(popped, element);
        }
        self.store(dest_slot, self.wrap(dest_ty, popped));
        let fresh = self.alloc_array(element, new_len);
        let fresh_data = self.array_data(element, fresh);
        self.copy_elements(element, data, fresh_data, new_len);
        self.store(slot, self.make_value(fresh, fresh_data, new_len));
        self.release(old, ty);
        self.branch_to(done);

        self.builder.position_at_end(done);
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// Stores the block `array` and its first element into the array value at `slot`. The length
    /// word stays: the caller stores it.
    fn store_block(&self, slot: PointerValue<'ctx>, element: Type, array: PointerValue<'ctx>) {
        self.store(self.words_ptr(slot, 0), array.into());
        self.store(
            self.words_ptr(slot, 1),
            self.array_data(element, array).into(),
        );
    }

    /// `intrinsic` (`llvm.umin` or `llvm.umax`) of the `i64`s `a` and `b`.
    fn int_extreme(&self, intrinsic: &str, a: IntValue<'ctx>, b: IntValue<'ctx>) -> IntValue<'ctx> {
        let function = Intrinsic::find(intrinsic)
            .expect("LLVM should provide `llvm.umin` and `llvm.umax` by name")
            .get_declaration(&self.module, &[a.get_type().into()])
            .expect("the integer extreme intrinsics should be overloaded on any integer width");
        self.builder
            .build_call(function, &[a.into(), b.into()], "extreme")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("the integer extreme intrinsics should return an integer")
            .into_int_value()
    }

    /// The array literal of type `ty`, which takes each of the evaluated `values`.
    pub(super) fn array_lit(
        &self,
        ty: Type,
        values: &[BasicValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        let element = element_of(ty);
        let i64_type = self.context.i64_type();
        let len = u64::try_from(values.len())
            .expect("an array literal should have fewer than 2^64 elements");
        let len = i64_type.const_int(len, false);
        let array = self.alloc_array(element, len);
        let data = self.array_data(element, array);
        for (index, value) in (0..).zip(values) {
            self.cut_long_block();
            let slot = self.element_ptr(element, data, i64_type.const_int(index, false));
            self.store_tagged(slot, *value, self.element_tag);
        }
        self.make_value(array, data, len)
    }

    /// The byte string literal `bytes` as an independent RC=1 `[u8]` value.
    pub(super) fn bytes_lit(&self, bytes: &[u8]) -> BasicValueEnum<'ctx> {
        let i64_type = self.context.i64_type();
        let len = u64::try_from(bytes.len())
            .expect("a byte string literal should have fewer than 2^64 bytes");
        let len_const = i64_type.const_int(len, false);
        let array = self.alloc_array(Type::U8, len_const);
        let data = self.array_data(Type::U8, array);
        if !bytes.is_empty() {
            let init = self.context.const_string(bytes, false);
            let global = self.module.add_global(init.get_type(), None, "bytes");
            global.set_initializer(&init);
            global.set_constant(true);
            global.set_unnamed_address(UnnamedAddress::Global);
            global.set_alignment(1);
            global.set_linkage(Linkage::Private);
            self.copy_bytes(data, global.as_pointer_value(), len_const);
        }
        self.make_value(array, data, len_const)
    }

    /// `[filler; count]` of type `ty`; a negative or oversized `count` panics at `span`. Every
    /// element type calls the out-of-line `@sisu_rc.fill.[T]` helper so repeated fills stay linear
    /// at `-O2`.
    pub(super) fn array_fill(
        &self,
        filler: BasicValueEnum<'ctx>,
        count: IntValue<'ctx>,
        ty: Type,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        let element = element_of(ty);
        let (at, at_len) = self.report_site(span);
        let mut args = self.split(element, filler);
        args.push(count.into());
        args.push(at.into());
        args.push(at_len.into());
        let result = self
            .builder
            .build_call(self.helper(Helper::Fill, ty), &args, "filled")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`@sisu_rc.fill.[T]` should return the value, as `helper` declares it");
        // `@sisu_rc.fill.[T]` panics when `count < 0` or `count > layout.largest()`. Keep `count`
        // as the single length SSA value and assume its exact range.
        self.assume_len_value(ty, count);
        self.make_value(self.value_block(result), self.value_data(result), count)
    }

    /// `@sisu_rc.fill.[T](filler, count, at, at_len)`: allocates and fills an array of `count`
    /// copies of `filler`. Zero-sized elements skip the loop, and `bool` stores a byte so `-O2`
    /// turns the loop into `memset`. Without `--rc-checks`, a zero scalar filler (not `-0.0`)
    /// aligned to at most 8 bytes uses `sisu_alloc_zeroed` at 128 KiB or more. It then skips the
    /// fill loop. A counted pointer `filler` gains `count - 1`
    /// references in one step, or releases its one when `count` is 0. Any other counted `filler`
    /// is retained once per slot, then released.
    fn define_array_fill(&self, element: Type, function: FunctionValue<'ctx>) {
        // Matches glibc `M_MMAP_THRESHOLD` and the measured reused-block crossover vs `memset`.
        const ZEROED_FILL_THRESHOLD: u64 = 128 * 1024;
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let filler = self.joined_params(function, 0, &[element])[0];
        let first = u32::try_from(self.param_types(element).len())
            .expect("an element should take few parameters");
        let count = function
            .get_nth_param(first)
            .expect("`@sisu_rc.fill.[T]` should take `count` after `filler`")
            .into_int_value();
        let at = function
            .get_nth_param(first + 1)
            .expect("`@sisu_rc.fill.[T]` should take the caller location pointer")
            .into_pointer_value();
        let at_len = function
            .get_nth_param(first + 2)
            .expect("`@sisu_rc.fill.[T]` should take the caller location length")
            .into_int_value();
        self.caller.set(Some((at, at_len)));
        // `panic_if` reads `caller` first, so the dummy span never reaches a baked location.
        let layout = self.array_layout(element);
        let (size, align) = self.checked_array_size(&layout, count, Span::new(0, 0));
        self.caller.set(None);
        if self.element_size(element) == 0 {
            let array = self.emit_alloc(size, align, "array");
            self.init_array_header(array, count);
            let data = self.array_data(element, array);
            let value = self.make_value(array, data, count);
            self.builder.build_return(Some(&value)).expect(POSITIONED);
            return;
        }
        if self.uses_fast_alloc(align)
            && let Some(is_zero) = self.scalar_zero_flag(element, filler)
        {
            let threshold = self
                .context
                .i64_type()
                .const_int(ZEROED_FILL_THRESHOLD, false);
            let is_large = self.int_compare(IntPredicate::UGE, size, threshold);
            let use_zeroed = self
                .builder
                .build_and(is_zero, is_large, "fill.use_zeroed")
                .expect(POSITIONED);
            let zero_block = self.context.append_basic_block(function, "fill.zero");
            let nonzero_block = self.context.append_basic_block(function, "fill.nonzero");
            self.builder
                .build_conditional_branch(use_zeroed, zero_block, nonzero_block)
                .expect(POSITIONED);

            self.builder.position_at_end(zero_block);
            let zero_array = self.emit_alloc_zeroed(size, "array");
            self.init_array_header(zero_array, count);
            let zero_data = self.array_data(element, zero_array);
            let zero_value = self.make_value(zero_array, zero_data, count);
            self.builder
                .build_return(Some(&zero_value))
                .expect(POSITIONED);

            self.builder.position_at_end(nonzero_block);
        }
        let array = self.emit_alloc(size, align, "array");
        self.init_array_header(array, count);
        let data = self.array_data(element, array);
        // LLVM's loop-idiom pass turns a byte store loop into `memset`, not an `i1` store loop.
        let stored = if element == Type::BOOL {
            self.builder
                .build_int_z_extend(filler.into_int_value(), self.context.i8_type(), "fill.byte")
                .expect(POSITIONED)
                .into()
        } else {
            filler
        };
        self.count_loop(count, |index| {
            self.store_tagged(
                self.element_ptr(element, data, index),
                stored,
                self.element_tag,
            );
        });
        if element.is_counted(&self.program.enums, &self.program.structs) {
            if counted_core(element).is_some() {
                self.share_filler(filler, element, count);
            } else {
                self.count_loop(count, |_| self.retain(filler, element));
                self.release(filler, element);
            }
        }
        let value = self.make_value(array, data, count);
        self.builder.build_return(Some(&value)).expect(POSITIONED);
    }

    /// Returns an `i1` flag that is true when `filler` has all-zero bits for a scalar `element`
    /// type, or `None` when `element` is not a scalar. Floats bitcast to an integer so `+0.0`
    /// matches while `-0.0` keeps its sign bit.
    fn scalar_zero_flag(
        &self,
        element: Type,
        filler: BasicValueEnum<'ctx>,
    ) -> Option<IntValue<'ctx>> {
        let bits = match element.kind() {
            TypeKind::Float(FloatType::F32) => self
                .builder
                .build_bit_cast(filler, self.context.i32_type(), "fill.bits")
                .expect(POSITIONED)
                .into_int_value(),
            TypeKind::Float(FloatType::F64) => self
                .builder
                .build_bit_cast(filler, self.context.i64_type(), "fill.bits")
                .expect(POSITIONED)
                .into_int_value(),
            TypeKind::Int(_) | TypeKind::Bool | TypeKind::Char => filler.into_int_value(),
            TypeKind::String
            | TypeKind::Unit
            | TypeKind::Never
            | TypeKind::Struct(_, _)
            | TypeKind::Enum(_, _)
            | TypeKind::Param(_, _)
            | TypeKind::Array(_)
            | TypeKind::Optional(_)
            | TypeKind::Assoc(_, _, _, _)
            | TypeKind::Any(_, _)
            | TypeKind::Function(_, _, _) => return None,
            TypeKind::Infer(_) => {
                unreachable!("the checker's write_back should leave no inference variable")
            }
        };
        Some(self.int_compare(IntPredicate::EQ, bits, bits.get_type().const_zero()))
    }

    /// Gives `filler`, stored into `count` slots, one reference per slot. Adds `count - 1` when
    /// `count > 0`, skipping static string blocks, or releases `filler` when `count` is 0.
    fn share_filler(&self, filler: BasicValueEnum<'ctx>, ty: Type, count: IntValue<'ctx>) {
        let i64_type = self.context.i64_type();
        let function = self.current_function();
        let block = |name| self.context.append_basic_block(function, name);
        let (empty, nonzero, shared, done) = (
            block("fill.empty"),
            block("fill.nonzero"),
            block("fill.share"),
            block("fill.done"),
        );
        let zero = self.int_compare(IntPredicate::EQ, count, i64_type.const_zero());
        self.builder
            .build_conditional_branch(zero, empty, nonzero)
            .expect(POSITIONED);
        self.builder.position_at_end(empty);
        self.release(filler, ty);
        self.branch_to(done);
        self.builder.position_at_end(nonzero);
        let object = self.counted_pointer(ty, filler);
        let null = self
            .builder
            .build_is_null(object, "null")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(null, done, shared)
            .expect(POSITIONED);
        self.builder.position_at_end(shared);
        if counted_core(ty) == Some(Type::STRING) {
            let extra = self
                .builder
                .build_int_sub(count, i64_type.const_int(1, false), "extra")
                .expect(POSITIONED);
            self.share_string_filler(object, extra, done);
        } else {
            self.check_count(object, RC_FAULT_RETAIN);
            let extra = self
                .builder
                .build_int_sub(count, i64_type.const_int(1, false), "extra")
                .expect(POSITIONED);
            self.add_to_count(object, extra);
            self.branch_to(done);
        }
        self.builder.position_at_end(done);
    }

    /// The body of a helper of an array of `element` that `define_helpers` routes here.
    pub(super) fn define_array_helper(
        &self,
        kind: Helper,
        element: Type,
        function: FunctionValue<'ctx>,
    ) {
        match kind {
            Helper::Drop => self.define_array_drop(element, function),
            Helper::Eq => self.define_array_eq(element, function),
            Helper::Unique => self.define_array_unique(element, function),
            Helper::Trim => self.define_array_trim(element, function),
            Helper::Fill => self.define_array_fill(element, function),
            Helper::Pop => self.define_array_pop(element, function),
            Helper::Release | Helper::Show => {
                unreachable!(
                    "`define_helpers` should define every `release` and `show` helper itself"
                )
            }
            Helper::Retain
            | Helper::Concat
            | Helper::Words
            | Helper::Lines
            | Helper::Walk
            | Helper::Drain
            | Helper::EqComponent
            | Helper::ShowComponent
            | Helper::AssertFormat
            | Helper::Unbox
            | Helper::Free
            | Helper::Reuse
            | Helper::UniqueBox
            | Helper::DropBox => {
                unreachable!(
                    "`helper` should queue for an array only a helper that `define_array_helper` defines"
                )
            }
        }
    }

    /// `@sisu_rc.drop.[T]`: releases each counted element in order, over the header's length from
    /// the block's first element, then frees the block, its size recomputed from the capacity.
    fn define_array_drop(&self, element: Type, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let exit = self.begin_drop(function, Type::intern(TypeKind::Array(element)));
        let array = param(function);
        if element.is_counted(&self.program.enums, &self.program.structs) {
            let data = self.array_data(element, array);
            self.count_loop(self.header_len(element, array), |index| {
                // A move-only element may have been zeroed by `MoveOut`, so do not mark `!nonnull`.
                let value = self.load_place(
                    element,
                    self.element_ptr(element, data, index),
                    "element",
                    Some(self.element_tag),
                );
                self.release(value, element);
            });
        }
        let layout = self.array_layout(element);
        let (size, align) = self.heap_size(&HeapBlock::Array {
            layout: &layout,
            cap: self.array_cap(array),
        });
        self.emit_free(array, size, align);
        self.end_drop(exit);
    }

    /// `@sisu_rc.eq.[T](a, b)`: see `eq_entry` for the same block and `null`; otherwise the
    /// lengths, then each pair of elements by `T`'s `==`, up to the first difference. Zero-sized
    /// reflexive elements stop at equal lengths. Flat integer-like scalars compare their bytes
    /// with `memcmp`.
    fn define_array_eq(&self, element: Type, function: FunctionValue<'ctx>) {
        let function = if self.grows_stack(element) {
            self.on_stack_with_room(function)
        } else {
            function
        };
        let reflexive = self.reflexive(element);
        let (a, b, equal, unequal) =
            self.eq_entry(function, Type::intern(TypeKind::Array(element)), reflexive);
        let len = self.value_len(a);
        let same_len = self.int_compare(IntPredicate::EQ, len, self.value_len(b));
        if self.element_size(element) == 0 && reflexive {
            self.builder
                .build_conditional_branch(same_len, equal, unequal)
                .expect(POSITIONED);
            return;
        }
        let elements = self.context.append_basic_block(function, "elements");
        self.builder
            .build_conditional_branch(same_len, elements, unequal)
            .expect(POSITIONED);
        self.builder.position_at_end(elements);
        let (data_a, data_b) = (self.value_data(a), self.value_data(b));
        if super::is_bitwise_eq_scalar(element) {
            let size = self.element_size(element);
            let bytes = if size == 1 {
                len
            } else {
                let elem_size = self.context.i64_type().const_int(size, false);
                self.builder
                    .build_int_nuw_mul(len, elem_size, "bytes")
                    .expect(POSITIONED)
            };
            let memcmp = super::abi::declare_memcmp(&self.module);
            let order = self
                .builder
                .build_call(
                    memcmp,
                    &[data_a.into(), data_b.into(), bytes.into()],
                    "order",
                )
                .expect(POSITIONED)
                .try_as_basic_value()
                .basic()
                .expect("`memcmp` should return an `i32`")
                .into_int_value();
            let same = self.int_compare(
                IntPredicate::EQ,
                order,
                self.context.i32_type().const_zero(),
            );
            self.builder
                .build_conditional_branch(same, equal, unequal)
                .expect(POSITIONED);
            return;
        }
        self.count_loop(len, |index| {
            let pair_equal = self.equal(
                element,
                self.load_element(element, data_a, index),
                self.load_element(element, data_b, index),
            );
            let next = self.context.append_basic_block(function, "next");
            self.builder
                .build_conditional_branch(pair_equal, next, unequal)
                .expect(POSITIONED);
            self.builder.position_at_end(next);
        });
        self.branch_to(equal);
    }

    /// `@sisu_rc.unique.[T](slot)`: leaves in `slot` an array whose block has count 1. When the
    /// count of the block is 1 already, that is the array. Otherwise the old block is released,
    /// and the value's elements go into a new block with count 1, the elements copied with
    /// `llvm.memcpy` and each counted one retained; the value in `slot` is then the one that
    /// covers the new block. It has no `null` early return: the slot is an `alloca`, a field
    /// address or an element address.
    fn define_array_unique(&self, element: Type, function: FunctionValue<'ctx>) {
        let block = |name| self.context.append_basic_block(function, name);
        let (entry, only, shared) = (block("entry"), block("only"), block("shared"));
        self.builder.position_at_end(entry);
        let slot = param(function);
        let i64_type = self.context.i64_type();
        let array = self.load_pointer(slot);
        // A dead block, count below 1, would otherwise pass for a shared one and be copied.
        self.check_count(array, RC_FAULT_RELEASE);
        let count = self.load_count(array, "count");
        let one = self.int_compare(IntPredicate::EQ, count, i64_type.const_int(1, false));
        self.builder
            .build_conditional_branch(one, only, shared)
            .expect(POSITIONED);
        self.builder.position_at_end(only);
        self.builder.build_return(None).expect(POSITIONED);
        self.builder.position_at_end(shared);
        let ty = Type::intern(TypeKind::Array(element));
        let old = self.load_live_place(ty, slot, "old", None);
        let (data, len) = (self.value_data(old), self.value_len(old));
        // The slot's reference moves to the copy. Releasing it never frees the old block: its
        // count was above 1. Releasing it before the copy exists, not after, leaves the copy's
        // count, length and capacity as the last stores, so that LLVM can forward them past an
        // inlined `unique` instead of loading them again. With the TBAA tags, that drops the
        // second count and bounds checks of a swap; see
        // `a_barred_partition_should_make_its_array_unique_once`.
        self.add_to_count(array, i64_type.const_int((-1_i64).cast_unsigned(), false));
        // The length fit once, so the new block needs no size check.
        let copy = self.alloc_array(element, len);
        let copy_data = self.array_data(element, copy);
        self.copy_elements(element, data, copy_data, len);
        self.store(slot, self.make_value(copy, copy_data, len));
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// Copies the first `len` elements that start at `from` to `to`, which has room for them,
    /// with `llvm.memcpy`, and retains each counted one.
    fn copy_elements(
        &self,
        element: Type,
        from: PointerValue<'ctx>,
        to: PointerValue<'ctx>,
        len: IntValue<'ctx>,
    ) {
        let i64_type = self.context.i64_type();
        let layout = self.array_layout(element);
        let bytes = self
            .builder
            .build_int_nuw_mul(len, i64_type.const_int(layout.size, false), "bytes")
            .expect(POSITIONED);
        // `from` and `to` each point at an element, so each is aligned as an element is.
        let align = self.target_data.get_abi_alignment(&layout.element);
        self.builder
            .build_memcpy(to, align, from, align, bytes)
            .expect("an element's alignment should be a power of two, as each ABI alignment is");
        if element.is_counted(&self.program.enums, &self.program.structs) {
            self.count_loop(len, |index| {
                self.retain(self.load_element(element, to, index), element);
            });
        }
    }
}
