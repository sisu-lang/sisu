//! Strings at run time. A string block is one heap block: a header of three `i64`s, the count,
//! the length and the capacity, then `cap` bytes. A string value is three words, `{ block, data,
//! len }`: the block, the first byte and the number of bytes (`layout.rs`, `make_value`). A value
//! that covers its whole block has `data` at the block's first byte and `len` equal to the
//! header's `len`; a substring has not. A literal's block is a deduplicated read-only global with
//! count `STATIC_STRING_COUNT`. Retain, release, fill, words, and trim skip static blocks, so no
//! helper modifies, frees, or reuses one. This module is the only one that reads a string header;
//! other modules get the length and the capacity from `string_len` and `string_cap`; `layout.rs`
//! owns the layout. This module owns the string nodes and the bodies of the string helpers, which
//! `define_helpers` reaches through `define_string_helper`.

use std::sync::Arc;

use inkwell::attributes::AttributeLoc;
use inkwell::basic_block::BasicBlock;
use inkwell::module::Linkage;
use inkwell::values::{
    BasicMetadataValueEnum, BasicValueEnum, FunctionValue, IntValue, PointerValue, UnnamedAddress,
};
use inkwell::{AddressSpace, IntPredicate};

use super::abi::{PAD_CENTER, PAD_LEFT, PAD_RIGHT, RC_FAULT_RELEASE, RC_FAULT_RETAIN};
use super::layout::{BYTES, CAP, HeapBlock, LEN};
use super::rc::{Helper, param};
use super::{Codegen, OptLevel, POSITIONED, zeroext};
use crate::number::FloatType;
use crate::source::Span;
use crate::tir::{Align, Format, Pad, Stream, Type, TypeKind};

/// Maximum `(start, end)` byte-offset pairs buffered on the stack by `@sisu_words` so short lines
/// scan in one pass with one runtime call.
const WORDS_SPAN_CAP: u64 = 16;

/// Reference count sentinel for a static string block in read-only memory.
pub(super) const STATIC_STRING_COUNT: u64 = i64::MIN.cast_unsigned();

#[cfg(test)]
thread_local! {
    /// How many times `len_words` has run on this thread.
    pub(crate) static LEN_WORDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'ctx> Codegen<'ctx, '_> {
    /// The `i64` header field `index` of `string`.
    fn load_string_field(&self, string: PointerValue<'ctx>, index: u32) -> IntValue<'ctx> {
        self.builder
            .build_load(
                self.context.i64_type(),
                self.string_field(string, index),
                "field",
            )
            .expect(POSITIONED)
            .into_int_value()
    }

    /// The length in the header of the block `string`: the bytes in use, which a substring of it
    /// may not all cover.
    pub(super) fn string_len(&self, string: PointerValue<'ctx>) -> IntValue<'ctx> {
        self.load_string_field(string, LEN)
    }

    /// The capacity of the block `string`: the number of bytes it has room for, at least its
    /// length.
    pub(super) fn string_cap(&self, string: PointerValue<'ctx>) -> IntValue<'ctx> {
        self.load_string_field(string, CAP)
    }

    /// The string value of a literal `text`: the static global of `string_global` and its bytes.
    pub(super) fn string_const(&self, text: &Arc<str>) -> BasicValueEnum<'ctx> {
        let block = self.string_global(text);
        let len = self.context.i64_type().const_int(
            u64::try_from(text.len()).expect("a literal should be shorter than 2^64 bytes"),
            false,
        );
        self.make_value(block, self.string_field(block, BYTES), len)
    }

    /// A deduplicated private read-only global holding `text` with `STATIC_STRING_COUNT`.
    pub(super) fn string_global(&self, text: &Arc<str>) -> PointerValue<'ctx> {
        if let Some(&ptr) = self.string_globals.borrow().get(text.as_ref()) {
            return ptr;
        }
        let layout = self.string_layout();
        let i64_type = self.context.i64_type();
        let len = i64_type.const_int(
            u64::try_from(text.len()).expect("a literal should be shorter than 2^64 bytes"),
            false,
        );
        let block = self.context.const_struct(
            &[
                i64_type.const_int(STATIC_STRING_COUNT, false).into(),
                len.into(),
                len.into(),
                self.context.const_string(text.as_bytes(), false).into(),
            ],
            false,
        );
        let global = self.module.add_global(block.get_type(), None, "str");
        global.set_initializer(&block);
        global.set_constant(true);
        global.set_unnamed_address(UnnamedAddress::Global);
        global.set_alignment(layout.align);
        global.set_linkage(Linkage::Private);
        let ptr = global.as_pointer_value();
        self.string_globals
            .borrow_mut()
            .insert(Arc::clone(text), ptr);
        ptr
    }

    /// The address of byte `offset` of the bytes that start at `bytes`, the `data` of a value or
    /// the first byte of a block: it is within the block, one past its last byte at most.
    #[expect(
        unsafe_code,
        reason = "inkwell marks GEP unsafe for a wrong index list; this GEP takes one `i64` index"
    )]
    pub(super) fn string_byte(
        &self,
        bytes: PointerValue<'ctx>,
        offset: IntValue<'ctx>,
    ) -> PointerValue<'ctx> {
        // SAFETY: the one `i64` index steps over `i8`s, so the index list is valid for its
        // pointee type. `inbounds` is sound because the block holds `cap` bytes after the
        // header, and every caller passes a `bytes` and an `offset` whose sum stays in those
        // bytes: `data + offset` is at most one past the last of them. The `data` of a value can
        // be inside the block, so the bound is on that sum and not on `offset` alone.
        unsafe {
            self.builder
                .build_in_bounds_gep(self.context.i8_type(), bytes, &[offset], "byte")
                .expect(POSITIONED)
        }
    }

    /// `sisu_realloc(ptr, old_size, align, new_size) -> ptr` from the runtime, declared on
    /// first use, so that a module without `+` stays as it was.
    pub(super) fn realloc(&self) -> FunctionValue<'ctx> {
        self.runtime("sisu_realloc")
    }

    /// `lhs + rhs`, which takes both owned references and returns an owned one. The ways of the
    /// join are in the helper `@sisu_rc.concat.string(lhs, rhs_len)`, which `define_string_concat`
    /// writes: one call for each `+`, so that the `phi` nodes of the ways do not chain through the
    /// joins of a function (#633). This caller reads the two lengths, calls the helper, copies the
    /// bytes of `rhs` to where the helper says, and releases `rhs`. At `-O0` it returns the
    /// value of the call. Above `-O0`, it builds the result from the block and the data of the
    /// call. The length is the sum of the two lengths, so that LLVM sees it.
    ///
    /// The helper makes room for `rhs_len` more bytes and stores the new length in the header.
    /// `lhs` has a block with a header `len` of set bytes, and `needed` is
    /// `lhs.len() + rhs.len()`. There are three ways, as for a `push`:
    /// 1. The count is 1, `lhs` ends at the block's last set byte (`data + len` is where the
    ///    header's `len` ends), and the header's `len + rhs.len()` is at most the capacity: the
    ///    bytes of `rhs` go in place.
    /// 2. The count is 1, `lhs` covers its block, and the block is full: the block is
    ///    reallocated to `max(needed, 2 * cap)` bytes, and the bytes of `rhs` go in place.
    /// 3. Otherwise a new block receives the bytes of `lhs`, and `lhs` is released. The capacity
    ///    is `needed` when `lhs` covers its shared block, else `2 * needed`. So an `lhs` that
    ///    does not cover its block, such as a substring, takes path 1 on the appends that
    ///    follow. The bytes of `rhs` go after them.
    ///
    /// Either way `rhs` is released last. No way writes over a byte that another value can see.
    /// The result starts where `lhs` did in paths 1 and 2, and at the start of the new block in
    /// path 3.
    ///
    /// The helper releases `lhs` on path 3 before the caller reads `rhs`. `rhs` is an owned
    /// reference, so its block stays alive when it is the block of `lhs` (`s + s`). On paths 1
    /// and 2 the count of `lhs` is 1, so `lhs` is not the block of `rhs`. A grow leaves `rhs` in
    /// place. Nothing runs between the store of the new length and the copy of the bytes.
    pub(super) fn concat(
        &self,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (lhs_len, rhs_len) = (self.value_len(lhs), self.value_len(rhs));
        let mut args = self.split(Type::STRING, lhs);
        args.push(rhs_len.into());
        let joined = self
            .builder
            .build_call(self.helper(Helper::Concat, Type::STRING), &args, "joined")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`@sisu_rc.concat.string` should return the value, as `helper` declares it");
        let data = self.value_data(joined);
        self.copy_bytes(
            self.string_byte(data, lhs_len),
            self.value_data(rhs),
            rhs_len,
        );
        self.release(rhs, Type::STRING);
        // At `-O0` no pass reads the sum. A chain of sums in one block makes the DAG combiner
        // superlinear (`string left`), so `-O0` keeps the length of the call.
        if self.level == OptLevel::O0 {
            return joined;
        }
        // The length is the sum here and not the one in `joined`, so that LLVM sees it: a length
        // read from the result of the call is opaque. The sum cannot wrap signed or unsigned, as
        // in the helper; `nsw` keeps signed bounds checks on non-negative indices foldable.
        let len = self
            .builder
            .build_int_nsw_add(lhs_len, rhs_len, "needed")
            .expect(POSITIONED);
        self.make_value(self.value_block(joined), data, len)
    }

    /// `@sisu_rc.concat.string(lhs, rhs_len)`: the three ways of `concat`. It returns the bytes of
    /// `lhs` in a block with room for `rhs_len` more, and stores the new length in that block's
    /// header. The returned value has the new length, `lhs.len() + rhs_len`. The caller writes
    /// its last `rhs_len` bytes. The call consumes `lhs`.
    #[expect(
        clippy::too_many_lines,
        reason = "the three ways of a join read best in one place"
    )]
    fn define_string_concat(&self, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let lhs_value = self.joined_params(function, 0, &[Type::STRING])[0];
        let rhs_len = function
            .get_last_param()
            .expect("the join helper should have a parameter for the length of `rhs`")
            .into_int_value();
        let i64_type = self.context.i64_type();
        let lhs = self.value_block(lhs_value);
        let (data, len) = (self.value_data(lhs_value), self.value_len(lhs_value));
        // Both strings exist in memory, which on every host Sisu supports is below 2^57 bytes,
        // so no length, capacity or block size here can overflow.
        let needed = self
            .builder
            .build_int_nuw_add(len, rhs_len, "needed")
            .expect(POSITIONED);
        let held = self.load_string_field(lhs, LEN);
        let first = self.string_field(lhs, BYTES);
        let raised = self
            .builder
            .build_int_nuw_add(held, rhs_len, "held")
            .expect(POSITIONED);
        let function = self.current_function();
        let block = |name| self.context.append_basic_block(function, name);
        let (alone, ends, full, grow, copy, join) = (
            block("alone"),
            block("ends"),
            block("full"),
            block("grow"),
            block("copy"),
            block("join"),
        );
        let count = self.load_string_count(lhs, "count");
        // `STATIC_STRING_COUNT` is negative, so `count == 1` sends static blocks to `copy`.
        let one = self.int_compare(IntPredicate::EQ, count, i64_type.const_int(1, false));
        self.builder
            .build_conditional_branch(one, alone, copy)
            .expect(POSITIONED);

        // Both operands are owned references, so with a count of 1 `lhs` is not `rhs`'s block:
        // reallocating it leaves `rhs` in place. Path 1 needs `lhs` to end at the last set byte.
        self.builder.position_at_end(alone);
        let value_end = self.string_byte(data, len);
        let block_end = self.string_byte(first, held);
        let at_end = self
            .builder
            .build_int_compare(IntPredicate::EQ, value_end, block_end, "at.end")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(at_end, ends, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(ends);
        let cap = self.load_string_field(lhs, CAP);
        let room = self.int_compare(IntPredicate::ULE, raised, cap);
        self.builder
            .build_conditional_branch(room, join, full)
            .expect(POSITIONED);

        // Path 2 needs `lhs` to cover its block, which it ends already.
        self.builder.position_at_end(full);
        let starts = self
            .builder
            .build_int_compare(IntPredicate::EQ, data, first, "at.start")
            .expect(POSITIONED);
        self.builder
            .build_conditional_branch(starts, grow, copy)
            .expect(POSITIONED);

        self.builder.position_at_end(grow);
        let double = self
            .builder
            .build_int_nuw_mul(cap, i64_type.const_int(2, false), "double")
            .expect(POSITIONED);
        let more = self.int_compare(IntPredicate::UGT, needed, double);
        let new_cap = self
            .builder
            .build_select(more, needed, double, "cap")
            .expect(POSITIONED)
            .into_int_value();
        let (old_size, align) = self.heap_size(&HeapBlock::String { cap });
        let (new_size, _) = self.heap_size(&HeapBlock::String { cap: new_cap });
        let grown = self
            .builder
            .build_call(
                self.realloc(),
                &[lhs.into(), old_size.into(), align.into(), new_size.into()],
                "grown",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_realloc` should return a pointer, as the runtime declares it")
            .into_pointer_value();
        self.store(self.string_field(grown, CAP), new_cap.into());
        let grown_bytes = self.string_field(grown, BYTES);
        self.branch_to(join);

        self.builder.position_at_end(copy);
        // A value that covers its block gets room for `rhs` alone, as a copy always did. One that
        // does not gets room to grow in, so that the appends that follow take path 1.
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
        let doubled = self
            .builder
            .build_int_nuw_mul(needed, i64_type.const_int(2, false), "doubled")
            .expect(POSITIONED);
        let room = self
            .builder
            .build_select(covers, needed, doubled, "room")
            .expect(POSITIONED)
            .into_int_value();
        let fresh = self.new_string(room);
        let fresh_bytes = self.string_field(fresh, BYTES);
        self.copy_bytes(fresh_bytes, data, len);
        self.release(lhs_value, Type::STRING);
        let copied = self.current_block();
        self.branch_to(join);

        self.builder.position_at_end(join);
        let pointer = self.context.ptr_type(AddressSpace::default());
        let result = self.builder.build_phi(pointer, "string").expect(POSITIONED);
        result.add_incoming(&[(&lhs, ends), (&grown, grow), (&fresh, copied)]);
        // Where the bytes of `lhs` start, in the block that holds them now.
        let start = self.builder.build_phi(pointer, "start").expect(POSITIONED);
        start.add_incoming(&[(&data, ends), (&grown_bytes, grow), (&fresh_bytes, copied)]);
        // The set bytes: a copy holds only `lhs`'s and `rhs`'s.
        let set = self.builder.build_phi(i64_type, "set").expect(POSITIONED);
        set.add_incoming(&[(&raised, ends), (&raised, grow), (&needed, copied)]);
        let start = start.as_basic_value().into_pointer_value();
        self.store(
            self.string_field(result.as_basic_value().into_pointer_value(), LEN),
            set.as_basic_value(),
        );
        let joined = self.make_value(result.as_basic_value().into_pointer_value(), start, needed);
        self.builder.build_return(Some(&joined)).expect(POSITIONED);
    }

    /// A new string holding a copy of the `len` bytes at `bytes`, which are valid UTF-8.
    pub(super) fn string_from_bytes(
        &self,
        bytes: PointerValue<'ctx>,
        len: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let string = self.new_string(len);
        let first = self.string_field(string, BYTES);
        self.builder
            .build_memcpy(first, 1, bytes, 1, len)
            .expect("an alignment of 1 should be a power of two");
        self.store(self.string_field(string, LEN), len.into());
        self.make_value(string, first, len)
    }

    /// A new block with count 1 and capacity `cap`, whose length is not yet stored. The caller
    /// stores it, and makes the value that covers the block.
    fn new_string(&self, cap: IntValue<'ctx>) -> PointerValue<'ctx> {
        let (size, align) = self.heap_size(&HeapBlock::String { cap });
        let string = self.emit_alloc(size, align, "string");
        self.init_count(string);
        self.store(self.string_field(string, CAP), cap.into());
        string
    }

    /// The string of the evaluated `parts`, each with its type, in one pass. It allocates one
    /// block with room for the most text each part can give. It writes each part where the
    /// last part ended, and pads it there when its format has a width. Then it stores the
    /// length written. Each writer returns the end of its text. The next part starts there. So
    /// no part has an offset that sums the parts before it. The result keeps none of the parts:
    /// the mir releases the ones it owns.
    #[expect(
        clippy::too_many_lines,
        reason = "size calculation and text emission share the same per-type dispatch"
    )]
    pub(super) fn interpolate(
        &self,
        parts: &[(BasicValueEnum<'ctx>, Type)],
        formats: &[Format],
    ) -> BasicValueEnum<'ctx> {
        let i64_type = self.context.i64_type();
        let add = |a, b| {
            self.builder
                .build_int_nuw_add(a, b, "len")
                .expect(POSITIONED)
        };
        let address = |pointer| {
            self.builder
                .build_ptr_to_int(pointer, i64_type, "address")
                .expect(POSITIONED)
        };
        let distance = |end, start| {
            self.builder
                .build_int_nuw_sub(address(end), address(start), "written")
                .expect(POSITIONED)
        };
        // The formats are in part order, so one pass over them meets each in turn.
        let mut formats_in_order = formats.iter().peekable();
        let bound = |bytes| i64_type.const_int(bytes, false);
        // The most bytes each part's text takes: see `sisu_write_int`, `_f64`, `_f64_fixed`,
        // `_bool` and `_char`, plus the width when it is padded.
        // shortcut: each string is below 2^57 bytes on every host Sisu supports, but one string
        // in 128 holes could overflow the `nuw` sum; check these adds if memory ever allows it.
        let cap = parts
            .iter()
            .enumerate()
            .fold(i64_type.const_zero(), |cap, (i, &(value, ty))| {
                self.cut_long_block();
                let format = formats_in_order.next_if(|format| format.part == i);
                let precision = format.and_then(|format| format.precision);
                let text = match ty.kind() {
                    TypeKind::String => self.value_len(value),
                    TypeKind::Int(int) => bound(int.decimal_bound()),
                    TypeKind::Bool => bound(5),
                    TypeKind::Char => bound(4),
                    TypeKind::Float(float) => bound(precision.map_or_else(
                        || float.shortest_bound(),
                        |precision| float.fixed_bound(precision),
                    )),
                    _ => unreachable!(
                        "the checker should accept only text, numbers, `bool` and `char`"
                    ),
                };
                let cap = add(cap, text);
                match format.and_then(|format| format.pad) {
                    Some(pad) => add(cap, bound(u64::from(pad.width))),
                    None => cap,
                }
            });
        let result = self.new_string(cap);
        let bytes = self.string_field(result, BYTES);
        let mut formats_in_order = formats.iter().peekable();
        let mut at = bytes;
        for (i, &(value, ty)) in parts.iter().enumerate() {
            self.cut_long_block();
            let format = formats_in_order.next_if(|format| format.part == i);
            let end = match ty.kind() {
                TypeKind::String => {
                    let args = [
                        self.value_data(value).into(),
                        self.value_len(value).into(),
                        at.into(),
                    ];
                    self.write_text("sisu_write_str", &args)
                }
                TypeKind::Int(int) => {
                    let (unsigned, arg) = self.int_print_arg(int, value.into_int_value());
                    let name = if unsigned {
                        "sisu_write_u64"
                    } else {
                        "sisu_write_int"
                    };
                    self.write_text(name, &[arg.into(), at.into()])
                }
                TypeKind::Float(float) => match (float, format.and_then(|format| format.precision))
                {
                    (FloatType::F32, Some(precision)) => {
                        let widened = self
                            .builder
                            .build_float_ext(
                                value.into_float_value(),
                                self.context.f64_type(),
                                "widened",
                            )
                            .expect(POSITIONED);
                        let precision = self.context.i8_type().const_int(precision.into(), false);
                        let args = [widened.into(), precision.into(), at.into()];
                        self.write_text("sisu_write_f64_fixed", &args)
                    }
                    (FloatType::F32, None) => {
                        self.write_text("sisu_write_f32", &[value, at.into()])
                    }
                    (FloatType::F64, Some(precision)) => {
                        let precision = self.context.i8_type().const_int(precision.into(), false);
                        let args = [value, precision.into(), at.into()];
                        self.write_text("sisu_write_f64_fixed", &args)
                    }
                    (FloatType::F64, None) => {
                        self.write_text("sisu_write_f64", &[value, at.into()])
                    }
                },
                TypeKind::Bool => self.write_text("sisu_write_bool", &[value, at.into()]),
                _ => self.write_text("sisu_write_char", &[value, at.into()]),
            };
            at = match format.and_then(|format| format.pad) {
                Some(Pad { align, width, .. }) => {
                    let align = match align {
                        Align::Left => PAD_LEFT,
                        Align::Right => PAD_RIGHT,
                        Align::Center => PAD_CENTER,
                    };
                    let args = [
                        at.into(),
                        distance(end, at).into(),
                        bound(width.into()).into(),
                        self.context.i8_type().const_int(align, false).into(),
                    ];
                    self.write_text("sisu_pad", &args)
                }
                None => end,
            };
        }
        let len = distance(at, bytes);
        self.store(self.string_field(result, LEN), len.into());
        self.make_value(result, bytes, len)
    }

    /// The `[char]` of `string`.
    pub(super) fn chars(&self, string: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let (bytes, len) = (self.value_data(string), self.value_len(string));
        let count = self.utf8_size("sisu_utf8_count", bytes, len);
        let array = self.alloc_array(Type::CHAR, count);
        let first = self.array_data(Type::CHAR, array);
        self.utf8_fill("sisu_utf8_decode", bytes, len, first);
        self.make_value(array, first, count)
    }

    /// The `[u8]` of `string`.
    pub(super) fn bytes(&self, string: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let len = self.value_len(string);
        let array = self.alloc_array(Type::U8, len);
        let first = self.array_data(Type::U8, array);
        self.copy_bytes(first, self.value_data(string), len);
        self.make_value(array, first, len)
    }

    /// The number of words in `string`.
    pub(super) fn len_words(&self, string: BasicValueEnum<'ctx>) -> IntValue<'ctx> {
        #[cfg(test)]
        LEN_WORDS.set(LEN_WORDS.get() + 1);
        let (bytes, len) = (self.value_data(string), self.value_len(string));
        self.call_word_function("sisu_words_count", &[bytes.into(), len.into()])
    }

    /// The number of lines in `string`.
    pub(super) fn len_lines(&self, string: BasicValueEnum<'ctx>) -> IntValue<'ctx> {
        let (bytes, len) = (self.value_data(string), self.value_len(string));
        self.builder
            .build_call(
                self.runtime("sisu_lines_count"),
                &[bytes.into(), len.into()],
                "lines.len",
            )
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_lines_count` should return an `i64`")
            .into_int_value()
    }

    /// The `[string]` of the lines of `string`, each a slice sharing `string`'s block.
    pub(super) fn lines(&self, string: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let args = self.split(Type::STRING, string);
        self.builder
            .build_call(self.helper(Helper::Lines, Type::STRING), &args, "lines")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`@sisu_lines` should return an array value")
    }

    /// `@sisu_lines(value)`: counts lines with `sisu_lines_count`, allocates `[string]`, retains
    /// `value`'s block once by `count`, and fills slices via `sisu_line_next`.
    fn define_string_lines(&self, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let i64_type = self.context.i64_type();
        let string = self.joined_params(function, 0, &[Type::STRING])[0];
        let (block, bytes, len) = (
            self.value_block(string),
            self.value_data(string),
            self.value_len(string),
        );
        let count = self.len_lines(string);
        let array = self.alloc_array(Type::STRING, count);
        let data = self.array_data(Type::STRING, array);
        let zero = self.int_compare(IntPredicate::EQ, count, i64_type.const_zero());
        let retain = self.context.append_basic_block(function, "lines.retain");
        let retained = self.context.append_basic_block(function, "lines.retained");
        self.branch_on(zero, retained, retain);
        self.builder.position_at_end(retain);
        self.share_string_filler(block, count, retained);
        self.builder.position_at_end(retained);
        let at = self.entry_alloca(i64_type.into(), "at");
        let out_len = self.entry_alloca(i64_type.into(), "line.len");
        self.store(at, i64_type.const_zero().into());
        let line_next = self.runtime("sisu_line_next");
        self.count_loop(count, |index| {
            let line_ptr = self
                .builder
                .build_call(
                    line_next,
                    &[bytes.into(), len.into(), at.into(), out_len.into()],
                    "line.ptr",
                )
                .expect(POSITIONED)
                .try_as_basic_value()
                .basic()
                .expect("`sisu_line_next` should return a pointer")
                .into_pointer_value();
            let line_len = self.load(i64_type.into(), out_len).into_int_value();
            let line = self.make_value(block, line_ptr, line_len);
            let slot = self.element_ptr(Type::STRING, data, index);
            self.store(slot, line);
        });
        let result = self.make_value(array, data, count);
        self.builder.build_return(Some(&result)).expect(POSITIONED);
    }

    /// The `[string]` of the words of `string`, each a slice sharing `string`'s block.
    pub(super) fn words(&self, string: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let args = self.split(Type::STRING, string);
        self.builder
            .build_call(self.helper(Helper::Words, Type::STRING), &args, "words")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`@sisu_words` should return an array value")
    }

    /// `@sisu_words(value)`: scans words into a stack span buffer on one pass and allocates the
    /// `[string]`. It retains `value`'s block once by `count`, fills slices from the buffer, and
    /// calls `sisu_word_next` past `WORDS_SPAN_CAP`.
    fn define_string_words(&self, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let i64_type = self.context.i64_type();
        let string = self.joined_params(function, 0, &[Type::STRING])[0];
        let (block, bytes, len) = (
            self.value_block(string),
            self.value_data(string),
            self.value_len(string),
        );
        let cap_u32 =
            u32::try_from(WORDS_SPAN_CAP * 2).expect("`WORDS_SPAN_CAP * 2` should fit in `u32`");
        let spans = self.entry_alloca(i64_type.array_type(cap_u32).into(), "spans");
        let cap = i64_type.const_int(WORDS_SPAN_CAP, false);
        let count = self.call_word_function(
            "sisu_words_scan",
            &[bytes.into(), len.into(), spans.into(), cap.into()],
        );
        let array = self.alloc_array(Type::STRING, count);
        let data = self.array_data(Type::STRING, array);
        // Each word shares `block`, so retain `block` once by `count` when there is at least one
        // word; static string blocks are skipped.
        let zero = self.int_compare(IntPredicate::EQ, count, i64_type.const_zero());
        let retain = self.context.append_basic_block(function, "words.retain");
        let retained = self.context.append_basic_block(function, "words.retained");
        self.branch_on(zero, retained, retain);
        self.builder.position_at_end(retain);
        self.share_string_filler(block, count, retained);
        self.builder.position_at_end(retained);

        let within = self.int_compare(IntPredicate::ULT, count, cap);
        let buffered = self
            .builder
            .build_select(within, count, cap, "words.buffered")
            .expect(POSITIONED)
            .into_int_value();
        let two = i64_type.const_int(2, false);
        let one = i64_type.const_int(1, false);
        self.count_loop(buffered, |index| {
            let base = self
                .builder
                .build_int_nuw_mul(index, two, "span.base")
                .expect(POSITIONED);
            let next = self
                .builder
                .build_int_nuw_add(base, one, "span.next")
                .expect(POSITIONED);
            let first = self
                .load(i64_type.into(), self.element_ptr(Type::I64, spans, base))
                .into_int_value();
            let end = self
                .load(i64_type.into(), self.element_ptr(Type::I64, spans, next))
                .into_int_value();
            let word_len = self
                .builder
                .build_int_nuw_sub(end, first, "word_len")
                .expect(POSITIONED);
            let word = self.make_value(block, self.string_byte(bytes, first), word_len);
            let slot = self.element_ptr(Type::STRING, data, index);
            self.store(slot, word);
        });

        let has_more = self.int_compare(IntPredicate::UGT, count, cap);
        let more = self.context.append_basic_block(function, "words.more");
        let done = self.context.append_basic_block(function, "words.done");
        self.branch_on(has_more, more, done);
        self.builder.position_at_end(more);
        let from = self.entry_alloca(i64_type.into(), "from");
        let start = self.entry_alloca(i64_type.into(), "start");
        let last_end_index = i64_type.const_int(WORDS_SPAN_CAP * 2 - 1, false);
        let last_end = self.load(
            i64_type.into(),
            self.element_ptr(Type::I64, spans, last_end_index),
        );
        self.store(from, last_end);
        let rest = self
            .builder
            .build_int_nuw_sub(count, cap, "words.rest")
            .expect(POSITIONED);
        self.count_loop(rest, |offset| {
            let args = [
                bytes.into(),
                len.into(),
                self.load(i64_type.into(), from).into(),
                start.into(),
            ];
            let end = self.call_word_function("sisu_word_next", &args);
            let first = self.load(i64_type.into(), start).into_int_value();
            let word_len = self
                .builder
                .build_int_nuw_sub(end, first, "word_len")
                .expect(POSITIONED);
            let word = self.make_value(block, self.string_byte(bytes, first), word_len);
            let index = self
                .builder
                .build_int_nuw_add(offset, cap, "word.index")
                .expect(POSITIONED);
            let slot = self.element_ptr(Type::STRING, data, index);
            self.store(slot, word);
            self.store(from, end.into());
        });
        self.branch_to(done);
        self.builder.position_at_end(done);
        let result = self.make_value(array, data, count);
        self.builder.build_return(Some(&result)).expect(POSITIONED);
    }

    /// A call of the runtime's `name`, which returns an `i64`: `sisu_words_count(bytes, len)`,
    /// `sisu_words_scan(bytes, len, out, cap)`, or `sisu_word_next(bytes, len, from, start)`.
    /// Declared on first use; `sisu_words_count` only reads the memory behind its arguments, and
    /// the others also write their output pointer.
    fn call_word_function(
        &self,
        name: &str,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) -> IntValue<'ctx> {
        self.builder
            .build_call(self.runtime(name), args, "word")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("a `sisu_word*` function should return an `i64`, as the runtime declares it")
            .into_int_value()
    }

    /// The string of the `[char]` `array`.
    pub(super) fn string_from_chars(&self, array: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let (chars, count) = (self.value_data(array), self.value_len(array));
        let len = self.utf8_size("sisu_utf8_len", chars, count);
        let string = self.new_string(len);
        let bytes = self.string_field(string, BYTES);
        self.utf8_fill("sisu_utf8_encode", chars, count, bytes);
        self.store(self.string_field(string, LEN), len.into());
        self.make_value(string, bytes, len)
    }

    /// A call of the runtime's `name(text, n) -> i64`, which sizes the `n` units at `text`;
    /// declared on first use, so that a module without these nodes stays as it was.
    fn utf8_size(&self, name: &str, text: PointerValue<'ctx>, n: IntValue<'ctx>) -> IntValue<'ctx> {
        self.builder
            .build_call(self.runtime(name), &[text.into(), n.into()], "size")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("a `sisu_utf8_*` sizing function should return an `i64`, as the runtime declares it")
            .into_int_value()
    }

    /// A call of the runtime's `name(text, n, out)`, which converts the `n` units at `text` into
    /// `out`; declared on first use, as `utf8_size` is.
    fn utf8_fill(
        &self,
        name: &str,
        text: PointerValue<'ctx>,
        n: IntValue<'ctx>,
        out: PointerValue<'ctx>,
    ) {
        self.call(self.runtime(name), &[text.into(), n.into(), out.into()]);
    }

    /// A call of the runtime's `name(args) -> end`, such as `sisu_write_int(value, out)`, which
    /// writes text at `out` and returns the end of the text; declared on first use, so that a
    /// module without interpolation stays as it was.
    fn write_text(&self, name: &str, args: &[BasicValueEnum<'ctx>]) -> PointerValue<'ctx> {
        // The C ABI extends a `bool` or a `u8` argument to 32 bits and the callee may read all
        // of them, so the caller extends it with zeros, as for `sisu_print_bool`.
        let narrow = || {
            (0..).zip(args).filter_map(|(i, arg)| {
                matches!(arg, BasicValueEnum::IntValue(int) if int.get_type().get_bit_width() < 32)
                    .then_some(i)
            })
        };
        let function = self.runtime(name);
        let values: Vec<BasicMetadataValueEnum<'_>> = args.iter().map(|&arg| arg.into()).collect();
        let call = self
            .builder
            .build_call(function, &values, "end")
            .expect(POSITIONED);
        for i in narrow() {
            call.add_attribute(AttributeLoc::Param(i), zeroext(self.context));
        }
        call.try_as_basic_value()
            .basic()
            .expect("a `sisu_write_*` or `sisu_pad` function should return a pointer, as the runtime declares it")
            .into_pointer_value()
    }

    /// Copies the `len` bytes at `from` to `to`.
    pub(super) fn copy_bytes(
        &self,
        to: PointerValue<'ctx>,
        from: PointerValue<'ctx>,
        len: IntValue<'ctx>,
    ) {
        self.builder
            .build_memcpy(to, 1, from, 1, len)
            .expect("an alignment of 1 should be a power of two");
    }

    /// `sisu_str_compare` on the bytes of the strings `a` and `b`: -1, 0 or 1.
    pub(super) fn str_compare(
        &self,
        a: BasicValueEnum<'ctx>,
        b: BasicValueEnum<'ctx>,
    ) -> IntValue<'ctx> {
        let args = [
            self.value_data(a).into(),
            self.value_len(a).into(),
            self.value_data(b).into(),
            self.value_len(b).into(),
        ];
        self.builder
            .build_call(self.str_compare, &args, "order")
            .expect(POSITIONED)
            .try_as_basic_value()
            .basic()
            .expect("`sisu_str_compare` should return an `i64`, as the runtime declares it")
            .into_int_value()
    }

    /// `print` or `eprint` of a string: `sisu_print_str(bytes, len)`, or `sisu_eprint_str`.
    pub(super) fn print_string(&self, stream: Stream, string: BasicValueEnum<'ctx>) {
        self.call(
            self.printers[stream.index()].str,
            &[
                self.value_data(string).into(),
                self.value_len(string).into(),
            ],
        );
    }

    /// `panic(message)` at `span`: `sisu_panic_message(at, at_len, bytes, len)`, then
    /// `unreachable`. The message is not released: the process exits.
    pub(super) fn panic_value(&self, string: BasicValueEnum<'ctx>, span: Span) {
        let (at, at_len) = self.report_site(span);
        self.call(
            self.panic_message,
            &[
                at.into(),
                at_len.into(),
                self.value_data(string).into(),
                self.value_len(string).into(),
            ],
        );
        self.builder.build_unreachable().expect(POSITIONED);
    }

    /// Loads the count of string block `object` and branches to `done` when the block is static.
    /// Leaves the builder in a fresh `"heap"` block and returns the loaded count.
    pub(super) fn branch_if_static_string(
        &self,
        object: PointerValue<'ctx>,
        done: BasicBlock<'ctx>,
    ) -> IntValue<'ctx> {
        let i64_type = self.context.i64_type();
        let count = self.load_string_count(object, "count");
        let is_static = if self.rc_fault.is_some() {
            self.int_compare(
                IntPredicate::EQ,
                count,
                i64_type.const_int(STATIC_STRING_COUNT, false),
            )
        } else {
            self.int_compare(IntPredicate::SLT, count, i64_type.const_zero())
        };
        let heap = self
            .context
            .append_basic_block(self.current_function(), "heap");
        self.builder
            .build_conditional_branch(is_static, done, heap)
            .expect(POSITIONED);
        self.builder.position_at_end(heap);
        count
    }

    /// Adds `extra` references to string block `object` unless it is static, then branches to
    /// `done`.
    pub(super) fn share_string_filler(
        &self,
        object: PointerValue<'ctx>,
        extra: IntValue<'ctx>,
        done: BasicBlock<'ctx>,
    ) {
        let count = self.branch_if_static_string(object, done);
        self.check_loaded_count(count, RC_FAULT_RETAIN);
        let next = self
            .builder
            .build_int_add(count, extra, "count")
            .expect(POSITIONED);
        self.store_count(object, next);
        self.branch_to(done);
    }

    /// The body of a string's helper that `define_helpers` routes here.
    pub(super) fn define_string_helper(&self, kind: Helper, function: FunctionValue<'ctx>) {
        match kind {
            Helper::Retain => self.define_string_retain(function),
            Helper::Release => self.define_string_release(function),
            Helper::Drop => self.define_string_drop(function),
            Helper::Eq => self.define_string_eq(function),
            Helper::Trim => self.define_string_trim(function),
            Helper::Concat => self.define_string_concat(function),
            Helper::Words => self.define_string_words(function),
            Helper::Lines => self.define_string_lines(function),
            Helper::Show => {
                unreachable!("`define_helpers` should define every `show` helper itself")
            }
            Helper::Unique
            | Helper::Fill
            | Helper::Pop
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
                    "`helper` should queue for a string only a helper that `define_string_helper` defines"
                )
            }
        }
    }

    /// `@sisu_rc.retain.string`: skips `null` and static string blocks, then adds 1 to the count.
    fn define_string_retain(&self, function: FunctionValue<'ctx>) {
        let (object, done) = self.helper_entry(function);
        self.share_string_filler(object, self.context.i64_type().const_int(1, false), done);
    }

    /// `@sisu_rc.release.string`: skips `null` and static string blocks, subtracts 1, and drops at
    /// 0.
    fn define_string_release(&self, function: FunctionValue<'ctx>) {
        let i64_type = self.context.i64_type();
        let (object, done) = self.helper_entry(function);
        let count = self.branch_if_static_string(object, done);
        self.check_loaded_count(count, RC_FAULT_RELEASE);
        let minus_one = i64_type.const_int((-1_i64).cast_unsigned(), false);
        let next = self
            .builder
            .build_int_add(count, minus_one, "count")
            .expect(POSITIONED);
        self.store_count(object, next);
        let zero = self.int_compare(IntPredicate::EQ, next, i64_type.const_zero());
        let drop_block = self.context.append_basic_block(function, "drop");
        self.builder
            .build_conditional_branch(zero, drop_block, done)
            .expect(POSITIONED);
        self.builder.position_at_end(drop_block);
        self.call(self.helper(Helper::Drop, Type::STRING), &[object.into()]);
        self.branch_to(done);
    }

    /// `@sisu_rc.drop.string`: frees the block, whose size is the header's plus the capacity.
    fn define_string_drop(&self, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let string = param(function);
        let cap = self.load_string_field(string, CAP);
        let (size, align) = self.heap_size(&HeapBlock::String { cap });
        self.emit_free(string, size, align);
        self.builder.build_return(None).expect(POSITIONED);
    }

    /// `@sisu_rc.trim.string(value)`: returns the string as it is when its block is static or
    /// `trim_keeps` says so. Otherwise it returns a string in a new block of exactly its length,
    /// with the bytes copied. The call consumes the value: the old block loses its reference, and
    /// is freed when that was its last.
    fn define_string_trim(&self, function: FunctionValue<'ctx>) {
        self.builder
            .position_at_end(self.context.append_basic_block(function, "entry"));
        let old = self.joined_params(function, 0, &[Type::STRING])[0];
        let block = self.value_block(old);
        let done = self.context.append_basic_block(function, "keep");
        self.branch_if_static_string(block, done);
        let cap = self.string_cap(block);
        let keep = self.trim_keeps(self.value_len(old), cap, std::num::NonZeroU64::MIN);
        let copying = self.context.append_basic_block(function, "copy");
        self.branch_on(keep, done, copying);
        self.builder.position_at_end(done);
        self.builder.build_return(Some(&old)).expect(POSITIONED);

        self.builder.position_at_end(copying);
        let copy = self.string_from_bytes(self.value_data(old), self.value_len(old));
        self.release(old, Type::STRING);
        self.builder.build_return(Some(&copy)).expect(POSITIONED);
    }

    /// `@sisu_rc.eq.string(a, b)`: see `eq_entry` for the same block and `null`; otherwise
    /// the lengths, then the bytes by `memcmp`.
    fn define_string_eq(&self, function: FunctionValue<'ctx>) {
        let (a, b, equal, unequal) = self.eq_entry(function, Type::STRING, true);
        let len = self.value_len(a);
        let same_len = self.int_compare(IntPredicate::EQ, len, self.value_len(b));
        let bytes = self.context.append_basic_block(function, "bytes");
        self.builder
            .build_conditional_branch(same_len, bytes, unequal)
            .expect(POSITIONED);
        self.builder.position_at_end(bytes);
        let memcmp = super::abi::declare_memcmp(&self.module);
        let order = self
            .builder
            .build_call(
                memcmp,
                &[
                    self.value_data(a).into(),
                    self.value_data(b).into(),
                    len.into(),
                ],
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
    }
}
